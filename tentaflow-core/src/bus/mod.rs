// =============================================================================
// File: bus/mod.rs - TentaBus M1: production single-node service layer
// =============================================================================
//
// Singleton wired exactly like `sync/runtime.rs` (`OnceLock<Arc<..>>` +
// `init`/`global`), sitting on top of the M0 log engine (`tentaflow-bus`
// crate) added as a path dependency. Public surface follows PLAN.md §6.1
// verbatim: `publish`/`open_consumer`/`fetch`/`commit`, all taking
// `BusCallContext` (org_id/actor/correlation_id/origin - the same fields as
// `flow_engine::node_adapter::ExecutionContext`, so provenance flows into
// the record's system headers without extra plumbing).
//
// `BusInitConfig::bus_dir` is a plain, already-resolved `PathBuf` - the
// caller resolves it from the owning instance's OWN data directory
// (plan-app-platform §7 W4: `<instance data dir>/log/`, one per
// `BusInstanceId`, via the addon platform's per-instance storage - there is
// no process-wide `paths::StorageCategory` for the bus anymore, unlike M1).
// This module deliberately does not depend on `paths` directly. There is no
// `bus::global()` singleton anymore (deleted in W8, once its last production
// caller was threaded onto the per-instance registry); `bus::init` is a thin
// wrapper that just delegates to `init_instance` (this module's doc right
// above its definition), and every caller resolves a specific engine by
// `BusInstanceId` through `instance`/`running_instances`. Real per-instance
// wiring (choosing where in the startup sequence, resolving `bus_dir`,
// wiring `BusAuthorizer` to the permission matrix) is `bus::native`'s job.
//
// COORDINATION (tor P/D, RBAC + dispatch): authorization is a trait
// (`BusAuthorizer`) injected at `init()`, never implemented here - this
// module has no opinion on roles/permissions, only on WHERE the check
// happens (PLAN §8.1: session open, i.e. `publish`/`open_consumer`, not per
// message, PLUS revalidation on every `fetch`/`commit` - see
// `BusAuthorizer::generation`'s doc). See `BusAuthorizer`'s own doc for the
// full list of what a production implementation must enforce (DLQ
// self-produce, generation bumping).
//
// BLOCKING: `BusService::publish` and `ConsumerHandle::fetch` are both fully
// synchronous - `publish` calls `Partition::append_batch` (`blocking_recv`
// on an internal channel) and `fetch` calls `PartitionReader::
// fetch_from_offset` plus a bounded `std::thread::sleep` long-poll. Neither
// has an async counterpart wired up at this layer (the engine's own
// `append_batch_async` exists but nothing here uses it). Any caller on an
// async executor (Tokio) MUST invoke these through `spawn_blocking` -
// calling them directly from an `async fn` blocks that worker thread for
// the call's full duration, including the long-poll wait.
//
// DELETING: a topic goes by its row, an organization by its status
// (`services::org::repo::delete_organization`), both replicated. Every node then
// removes what it keeps of it by itself, without a restart and, when it was off,
// at its next start (`bus::erasure`, `services::org::erasure`).
// `BusService::purge_org` is the bus part of the latter.
//
// PARTITION HANDLE LIFETIME (M1): `open_consumer` opens and keeps a full
// `Partition` (writer thread + directory flock included, not a read-only
// handle) for every partition of every topic it subscribes to, for as long
// as the returned `ConsumerHandle` lives - literally: `ConsumerPartition`
// stores its OWN `tentaflow_bus::Partition` clone (`Arc`-backed) alongside
// the `PartitionReader` it fetches through, not just the reader. This is
// deliberate for M1's single-node shape, where the same process both
// produces and consumes - the handle is already open for writing via
// `publish`'s own `partition_handle`, so consuming from it too costs
// nothing extra. An LRU/reaper that closes idle partition handles is
// explicitly DEFERRED to M2, whose replication design needs a different
// partition lifecycle anyway (a partition handle that can be closed and
// reopened while other nodes keep serving it).
//
// `run_retention_sweep` is the one thing that ever removes an entry from
// `BusService::partitions` outside of `delete_topic`/`purge_org`: it closes
// any MAP entry it opened for itself that was not already present before
// the sweep started, so a periodic system-wide sweep never permanently
// accumulates a writer thread/flock per partition on a node nobody is
// otherwise consuming from. It leaves an entry somebody else holds by then
// (`BusService::close_if_unused`): `purge_org`/`delete_topic`'s `detach()` must
// reach every handle that lives - a replica's and a producer's, not only a
// consumer's - because one that was missed would write its files over those of
// a topic made again under the name.

mod binary_projection;
pub mod bridge;
pub mod codec;
pub mod correlation;
pub mod db;
pub mod dedup;
pub mod dlq;
pub mod erasure;
pub mod evidence;
pub mod field_hash_key;
pub mod field_policies;
pub mod groups;
pub mod instance;
pub mod key_audit;
pub mod lag_history;
pub mod leader_balance;
mod leader_balance_plan;
pub mod leader_return;
pub mod native;
pub mod payload_format;
pub(crate) mod privacy;
pub mod producer;
pub mod quota;
pub mod reactor;
pub mod replication;
pub mod retention;
pub mod schema_registry;
pub mod takeout;
pub mod topics;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use dashmap::DashMap;
use tentaflow_protocol::bus::TF_CORRELATION_ID_HEADER;
use tentaflow_protocol::environment::NodeEnvironment;

use crate::auth::actor::ActorKind;
use crate::db::DbPool;
use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::expr;
use crate::metrics::traffic::{self, StatsCell};
use instance::BusInstanceId;
use replication::forward::{
    ForeignGroup, ForwardJob, ForwardTotals, ForwardUnavailable, PublishSource,
};
use replication::frames::{
    CommitForward, CommitForwardReply, ConsumeForward, ConsumeForwardReply, ProduceForward,
    ProduceForwardReply, StatsQueryForward, StatsQueryReply,
};

/// plan-app-platform §7 W4 finding 3: `bus::init`/`bus::global` are a
/// TEMPORARY single-instance compatibility shim over the `BUS_INSTANCES`
/// registry below, kept only because `dispatch::bus`, `addon::
/// host_functions::bus`, `api::bus_rest`, the flow-engine bus nodes and
/// `services::metrics_export` (W7/W8 scope, not W4) still resolve "the" bus
/// through it instead of a specific `BusInstanceId`. The wave that threads a
/// real instance id through every one of those call sites (W7/W8) is what
/// removes this shim entirely - until then, `global()` derives its answer
/// from the registry itself (`running_instances().len() == 1`) rather than
/// trusting this cell in isolation, so the day a SECOND instance is enabled
/// these callers fail closed (`NotInitialized`) instead of one of them
/// silently winning. `RwLock<Option<..>>` (not the OnceLock this used to be)
/// because it must be CLEARABLE: `stop_instance` clears it when the entry it
/// held is the one being stopped, and `init_instance` (re)sets it on every
/// successful call - a `OnceLock` can only ever be set once per process, so
/// after a stop/re-enable cycle it kept serving the dead engine forever
/// (finding 3).
static BUS_SERVICE: parking_lot::RwLock<Option<Arc<BusService>>> = parking_lot::RwLock::new(None);

/// Per-instance engine registry (plan-app-platform §7 W4): every currently
/// running `BusService`, keyed by its own `BusInstanceId`. `init_instance`
/// inserts (idempotent - returns the existing entry rather than building a
/// second engine over the same on-disk state), `instance` looks up,
/// `stop_instance` removes and shuts the sweeper down, `running_instances`
/// lists every entry for shutdown/reconcile. `bus::init`/`bus::global` (the
/// pre-W4 process-global singleton) are now a thin compatibility shim over
/// this registry, kept only because `dispatch::bus`, `addon::host_functions::
/// bus`, `api::bus_rest`, the flow-engine bus nodes and `services::
/// metrics_export` (W7/W8 scope, not W4) still resolve "the" bus through it
/// - the registry is the real, multi-instance-capable API those callers
/// migrate to.
static BUS_INSTANCES: OnceLock<DashMap<BusInstanceId, Arc<BusService>>> = OnceLock::new();

fn instances() -> &'static DashMap<BusInstanceId, Arc<BusService>> {
    BUS_INSTANCES.get_or_init(DashMap::new)
}

/// plan-app-platform §7 W4 finding 5: serializes the WHOLE check-then-
/// construct-then-insert sequence in `init_instance`, so two concurrent
/// callers for the SAME instance id can never both pass the "not yet in the
/// registry" check, both open a second `fjall::Database` over the identical
/// on-disk directory, and both spawn a duplicate audit-flush
/// timer for the loser's now-orphaned `BusService` (reachable in W6: the
/// boot pass over enabled instances and `reconcile_synced_addon` can both
/// fire for the same instance). A single process-wide lock rather than a
/// per-id table: instance start/stop is rare (install/enable/disable time),
/// never the publish/consume hot path, so serializing it globally costs
/// nothing worth a per-id bookkeeping structure.
static INIT_INSTANCE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Starts (or returns the already-running) engine for `cfg.instance_id`.
/// Idempotent per instance - a second call for an instance already in the
/// registry returns the existing `Arc` and does not construct a new
/// `BusService` (mirrors `bus::init`'s own single-instance idempotency).
pub fn init_instance(cfg: BusInitConfig) -> Result<Arc<BusService>, BusServiceError> {
    let id = cfg.instance_id.clone();
    let _construction_guard = INIT_INSTANCE_LOCK.lock();
    if let Some(existing) = instances().get(&id) {
        let existing = existing.clone();
        *BUS_SERVICE.write() = Some(existing.clone());
        return Ok(existing);
    }
    let retention_interval = cfg.retention_interval;
    let service = Arc::new(BusService::new(cfg)?);
    // Before the engine is reachable: on a node with a mesh configured, the
    // mesh and its coordinator come up after the engines, and nothing may be
    // served from these copies in between (`ReplicationState::Awaiting`).
    if replication::router::mesh_expected() {
        service.await_replication();
    }
    instances().insert(id, service.clone());
    if let Some(interval) = retention_interval {
        spawn_background_sweeper(Arc::clone(&service), interval);
    }
    spawn_audit_flush_timer(Arc::clone(&service));
    spawn_lag_history_sampler(Arc::clone(&service));
    *BUS_SERVICE.write() = Some(service.clone());
    Ok(service)
}

/// Registry lookup - `None` when no engine is running for `id` on this node
/// (not installed, disabled, or never enabled).
pub fn instance(id: &BusInstanceId) -> Option<Arc<BusService>> {
    instances().get(id).map(|e| e.clone())
}

/// Stops and removes the engine for `id` (`disable_semantics = "stop"`,
/// §7 W6's `native_on_disable`). Idempotent: stopping an instance that is
/// not running is a no-op. plan-app-platform §1.2 (review finding F1):
/// removes the registry's own strong `Arc<BusService>` reference FIRST,
/// then calls `BusService::shutdown()` on the value that removal returned
/// - cancels this engine's three background threads, eagerly drops every
/// cached partition handle (and, through it, its flock), and clears the
/// hot-path caches, so the engine's own resources are released
/// deterministically rather than relying on every OTHER `Arc<BusService>`
/// clone in the process happening to reach zero on its own. Replication
/// teardown (stopping the `ReplicationManager`, unregistering it from
/// `replication::router`) is still the caller's own job (`bus::native::
/// native_on_disable`), same as before - this function only ever owns the
/// engine itself.
///
/// plan-app-platform §7 W4 finding 3: also clears `BUS_SERVICE` when it is
/// THIS instance's engine being stopped, so `bus::global()`/`bus::init`
/// (the single-instance shim) never keeps serving a stopped engine - the
/// bug that made every WS handler, `api/bus_rest.rs`,
/// `addon/host_functions/bus.rs` and the flow-engine bus nodes keep reading
/// and WRITING a disabled instance forever.
pub fn stop_instance(id: &BusInstanceId) {
    if let Some((_, service)) = instances().remove(id) {
        service.shutdown();
    }
    let mut slot = BUS_SERVICE.write();
    if slot
        .as_ref()
        .is_some_and(|s| s.instance_id() == id.as_str())
    {
        *slot = None;
    }
}

/// Every engine currently running on this node - `tentaflow/src/main.rs`
/// shutdown iterates this instead of the single legacy `bus::global()`.
pub fn running_instances() -> Vec<Arc<BusService>> {
    instances().iter().map(|e| e.value().clone()).collect()
}

/// This node was said to be a deliberate single node
/// (`replication::router::set_mesh_expected(false)`): every engine still
/// waiting for its coordinator serves its partitions alone. A configured mesh
/// that failed to start never gets here (`router::note_mesh_start_failed`):
/// its engines keep refusing. Under `INIT_INSTANCE_LOCK`, so an
/// engine `init_instance` is constructing either is in the registry by now or
/// reads the mesh as not expected.
pub fn release_replication_waits() {
    let _construction_guard = INIT_INSTANCE_LOCK.lock();
    for service in running_instances() {
        service.release_replication_wait();
    }
}

/// Any incoming header using this prefix is silently STRIPPED before the
/// broker's own provenance headers (`tf.org`/`tf.actor`/
/// `tf.correlation_id`/`tf.origin`/`tf.content_type`/`tf.env`) are stamped.
/// A consumer/UI reading `tf.*` needs the guarantee that it was never
/// caller-controllable - without this, `record.headers` was appended
/// FIRST, then the broker's own `tf.*` pushed again, so a forged
/// `tf.actor` from the wire sat right next to the real one with no
/// deduplication; whichever a reader happened to pick first on a
/// duplicate-key lookup could be the forged value.
///
/// The one nuance is `tf.correlation_id`: it means "validated,
/// caller-asserted". The broker derives it from the record's input
/// `correlation-id` header (else `BusCallContext::correlation_id`) after
/// `correlation::validate`, so it is a label the caller chose, never proof of
/// identity (attribution is `tf.actor`/`tf.org`).
///
/// STRIP rather than REJECT (the task's other option) because `publish` is
/// also used internally to re-thread an already-published record forward -
/// `dlq_retry` (this file) and `note_delivery_failure` (`dlq.rs`'s
/// `build_dlq_record`/`build_retry_record`) both copy a previously fetched
/// record's headers, `tf.*` included, into a new `PublishRecord` before
/// calling `publish` again. Rejecting outright would make every DLQ
/// send/retry fail; stripping cleanly discards the stale copy and lets the
/// fresh, correct stamp win - matching the FIRST bullet's actual security
/// property, since no code path here forwards a caller-uncontrollable
/// header we can't already trust.
const RESERVED_HEADER_PREFIX: &str = "tf.";
/// The content type the topic had when the record was written.
pub(crate) const CONTENT_TYPE_HEADER: &str = "tf.content_type";

/// Window size for `AuditWindows` : "one `audit_log`
/// entry per (org, event kind) per 60 s window".
const AUDIT_WINDOW: Duration = Duration::from_secs(60);

/// `group_id` of the now-retired ephemeral "how much is on this partition"
/// probe consumer `dispatch/bus.rs` used to open under a fixed, reused
/// group name before `BusService::partition_stats` existed (M1-R2 review
/// N-1/N-7, coordinator decision 3). Nothing in this codebase opens a
/// consumer under this name anymore, but a row could already exist in
/// `bus_groups` from before this change shipped (every real "probe" is a
/// consumer that DID commit an offset once, so it left a durable row like
/// any other group) - `BusService::new` deletes any such leftover row
/// outright on every startup so it can never resurface in `GroupList`/KPI
/// counts even before `dispatch/bus.rs`'s own `tf-`-prefix filter (defense
/// in depth) gets a chance to hide it.
const LEGACY_PROBE_GROUP_ID: &str = "tf-system-probe";

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Shared by `BusService::is_group_paused` and `ConsumerHandle::fetch`
/// - a `ConsumerHandle` has its own `DbPool` clone but no
/// `&BusService`, so this lives as a free function rather than an
/// `impl BusService` method both call sites would need a service reference
/// for.
fn group_paused(
    db: &DbPool,
    org_id: &str,
    group: &str,
    topic: &str,
) -> Result<bool, BusServiceError> {
    Ok(
        crate::db::repository::bus_group_get(db, org_id, group, topic)?
            .map(|g| g.paused)
            .unwrap_or(false),
    )
}

/// Builds standardized `audit_log` `details` text (task: every bus audit
/// entry must carry `org_id`, since two orgs sharing a topic/group name are
/// otherwise indistinguishable in a shared `audit_log`) - leads with
/// `org_id=<org>`, then appends `extra` verbatim (each call site formats
/// its own `topic=…/group=…/partition=…/offset=…` tail with `format!`,
/// since the set of fields that apply differs per action).
fn audit_details(org_id: &str, extra: Option<&str>) -> String {
    match extra {
        Some(e) if !e.is_empty() => format!("org_id={org_id} {e}"),
        _ => format!("org_id={org_id}"),
    }
}

/// One in-memory bucket per (org, audit action), counting occurrences
/// within the current window : a producer stuck in a
/// retry loop against `QuotaExceeded`/`PermissionDenied` used to write one
/// `audit_log` row per rejected request, which floods the platform's
/// shared, hash-chained `audit_log` writer. Applied to `bus.quota.exceeded`,
/// `bus.produce.denied`, and `bus.consume.denied` - the three actions PLAN
/// §8.2 lists that a caller can trigger once per request on a hot path.
///
/// Behavior: the FIRST occurrence in a fresh window is written to
/// `audit_log` immediately (so an isolated denial is never silently
/// invisible), with `count=1`. Every subsequent occurrence within the same
/// window is only counted in memory, never written. Once the window has
/// elapsed, the NEXT occurrence starts a new window and its own
/// `audit_log` row folds in ("flushes") however many occurrences were
/// suppressed since the last write, so no occurrence is ever permanently
/// lost from the audit trail, even though most of them are never charged an
/// individual row.
/// One flushed bucket's worth of data (`AuditWindows::drain_suppressed`):
/// `(org_id, kind, suppressed_count, resource, actor)`.
type AuditFlushEntry = (String, &'static str, u32, Option<String>, Option<String>);

struct AuditWindows {
    buckets: DashMap<(String, &'static str), AuditWindowBucket>,
    /// Długość okna w milisekundach; ustawiana raz przy konstrukcji.
    window_ms: AtomicU64,
}

struct AuditWindowBucket {
    window_start: Instant,
    /// Occurrences seen since `window_start` that have NOT yet been written
    /// to `audit_log` - i.e. everything after the first one, which is
    /// written synchronously by `record` itself.
    suppressed: u32,
    /// Resource/actor of the MOST RECENT occurrence recorded in this
    /// bucket, kept so a later flush (`drain_suppressed`, which has no
    /// per-call context of its own) can still write a meaningful
    /// `resource`/`actor` for the suppressed tail instead of `None`/`None`.
    last_resource: Option<String>,
    last_actor: Option<String>,
}

impl AuditWindows {
    fn new(window: Duration) -> Self {
        Self {
            buckets: DashMap::new(),
            window_ms: AtomicU64::new(window.as_millis() as u64),
        }
    }

    fn window(&self) -> Duration {
        Duration::from_millis(self.window_ms.load(Ordering::Relaxed))
    }

    /// Records one occurrence of `kind` for `org_id`. Returns `Some(count)`
    /// when THIS occurrence must be written to `audit_log` (see the struct
    /// doc) - `count` is how many occurrences that one row represents
    /// (`1` for a fresh window's first occurrence, or `suppressed + 1` when
    /// flushing a just-elapsed window). Returns `None` when this occurrence
    /// falls inside an already-opened window and was only counted.
    ///
    /// `resource`/`actor` are stashed on the bucket on EVERY call (not just
    /// suppressed ones) so a later `drain_suppressed` flush always has
    /// something to report, even though the immediate (non-suppressed)
    /// write below uses its own `resource`/`actor` parameters directly
    /// rather than reading them back off the bucket.
    fn record(
        &self,
        org_id: &str,
        kind: &'static str,
        resource: Option<&str>,
        actor: Option<&str>,
    ) -> Option<u32> {
        let now = Instant::now();
        let key = (org_id.to_string(), kind);
        let mut created = false;
        let mut bucket = self.buckets.entry(key).or_insert_with(|| {
            created = true;
            AuditWindowBucket {
                window_start: now,
                suppressed: 0,
                last_resource: resource.map(str::to_string),
                last_actor: actor.map(str::to_string),
            }
        });
        if created {
            return Some(1);
        }
        bucket.last_resource = resource.map(str::to_string);
        bucket.last_actor = actor.map(str::to_string);
        if now.duration_since(bucket.window_start) >= self.window() {
            let carried = bucket.suppressed + 1;
            bucket.window_start = now;
            bucket.suppressed = 0;
            Some(carried)
        } else {
            bucket.suppressed += 1;
            None
        }
    }

    /// Force-flushes every bucket, regardless of whether its window has
    /// elapsed, returning `(org_id, kind, suppressed_count, resource,
    /// actor)` for every bucket that actually had a suppressed occurrence
    /// pending - called by `bus::init`'s periodic timer (and `Drop`/
    /// `shutdown`) so a burst that stops mid-window still
    /// gets its tail count written eventually, instead of only ever
    /// surfacing if some future occurrence happens to arrive and trigger
    /// the lazy flush in `record`.
    ///
    /// EVERY bucket is removed here, whether or not it had anything
    /// suppressed: an unbounded `(org, kind)` bucket map that only ever
    /// grows is its own resource leak on a long-running node. A bucket
    /// with nothing suppressed costs nothing to recreate (the next
    /// occurrence is treated as a fresh window's first, written
    /// immediately, same as if this bucket had never existed) - the only
    /// observable difference is that a flush can occasionally end a
    /// window earlier than a full `window()` would have.
    fn drain_suppressed(&self) -> Vec<AuditFlushEntry> {
        let keys: Vec<(String, &'static str)> = self
            .buckets
            .iter()
            .map(|entry| entry.key().clone())
            .collect();
        let mut out = Vec::new();
        for key in keys {
            if let Some((_, bucket)) = self.buckets.remove(&key) {
                if bucket.suppressed > 0 {
                    out.push((
                        key.0,
                        key.1,
                        bucket.suppressed,
                        bucket.last_resource,
                        bucket.last_actor,
                    ));
                }
            }
        }
        out
    }

    /// GDPR/RODO org purge (`BusService::purge_org`): drops every bucket
    /// belonging to `org_id` so a purged org's denial/quota history does
    /// not linger in this in-memory map (or get flushed to `audit_log`
    /// under an org_id nothing else in the system has any record of
    /// anymore) after the purge.
    fn remove_org(&self, org_id: &str) {
        self.buckets.retain(|(o, _), _| o != org_id);
    }
}

/// `(org, group, topic) -> paused` cache backing `ConsumerHandle::fetch`'s
/// pause check. `fetch` used to run `bus_group_get` (SQLite) once per
/// distinct topic on EVERY call - a long-poll consumer with a short
/// `max_wait_ms` turns that into hundreds-to-thousands of queries/second
/// against the same shared application database `publish`'s own
/// `topic_config_cache` was specifically added to stay off. Filled lazily
/// on the first `fetch` that touches a given (group, topic); invalidated by
/// `BusService::set_group_paused` (covers `pause_group`/`resume_group`) and
/// by an org purge/topic delete, exactly mirroring `topic_config_cache`'s
/// own invalidation shape.
struct GroupStateCache {
    cache: DashMap<(String, String, String), bool>,
    /// Counts only cache MISSES (real `bus_groups` reads) - the same kind
    /// of metric hook `BusService::topic_config_db_loads` provides for the
    /// publish-side cache.
    db_loads: AtomicU64,
}

impl GroupStateCache {
    fn new() -> Self {
        Self {
            cache: DashMap::new(),
            db_loads: AtomicU64::new(0),
        }
    }

    fn paused(
        &self,
        db: &DbPool,
        org_id: &str,
        group: &str,
        topic: &str,
    ) -> Result<bool, BusServiceError> {
        let key = (org_id.to_string(), group.to_string(), topic.to_string());
        if let Some(cached) = self.cache.get(&key) {
            return Ok(*cached);
        }
        self.db_loads.fetch_add(1, Ordering::Relaxed);
        let paused = group_paused(db, org_id, group, topic)?;
        self.cache.insert(key, paused);
        Ok(paused)
    }

    fn invalidate(&self, org_id: &str, group: &str, topic: &str) {
        self.cache
            .remove(&(org_id.to_string(), group.to_string(), topic.to_string()));
    }

    /// `BusService::delete_topic`: drops every group's cached state for
    /// this one topic (the topic itself is gone, regardless of which
    /// groups had ever subscribed to it).
    fn remove_topic(&self, org_id: &str, topic: &str) {
        self.cache
            .retain(|(o, _, t), _| !(o == org_id && t == topic));
    }

    /// `BusService::purge_org`: drops every entry for the whole org.
    fn remove_org(&self, org_id: &str) {
        self.cache.retain(|(o, _, _), _| o != org_id);
    }
}

/// Writes the consumer-group rows a leader replicates into this node's
/// `bus_groups` and drops what `fetch` cached about them, so a promoted
/// replica serves the group's pause from its first fetch.
struct GroupRowApplier {
    db: DbPool,
    group_state: Arc<GroupStateCache>,
}

impl replication::follower::GroupRowSink for GroupRowApplier {
    fn apply(
        &self,
        org_id: &str,
        topic: &str,
        leader_epoch: u32,
        rows: &[replication::frames::ReplGroup],
    ) -> Result<(), BusServiceError> {
        for row in rows {
            // The group name reaches a table key; a leader's row is held to
            // the rule a local one is.
            validate_group_name(&row.group)?;
            let written = crate::db::repository::bus_group_apply_replicated(
                &self.db,
                &crate::db::repository::DbBusGroup {
                    org_id: org_id.to_string(),
                    group_id: row.group.clone(),
                    topic: topic.to_string(),
                    commit_mode: row.commit_mode.clone(),
                    paused: row.paused,
                    created_at_ms: row.created_at_ms,
                    updated_at_ms: row.updated_at_ms,
                },
                leader_epoch,
            )?;
            if written {
                self.group_state.invalidate(org_id, &row.group, topic);
            }
        }
        Ok(())
    }
}

/// Shared by `BusService::audit_windowed` and `ConsumerHandle::revalidate`
/// (the latter has no `&BusService` to call a method on) - writes exactly
/// one `audit_log` row when `windows.record` says this occurrence is not
/// suppressed, doing nothing otherwise.
#[allow(clippy::too_many_arguments)]
fn write_windowed_audit(
    db: &DbPool,
    windows: &AuditWindows,
    actor: Option<&str>,
    org_id: &str,
    kind: &'static str,
    resource: Option<&str>,
    extra: Option<&str>,
) {
    if let Some(count) = windows.record(org_id, kind, resource, actor) {
        let _ = crate::db::repository::log_audit(
            db,
            actor,
            None,
            kind,
            resource,
            Some(&format!("{} count={count}", audit_details(org_id, extra))),
            None,
            None,
        );
    }
}

/// Stable per-record partition hash: the first 8
/// bytes of `blake3(key)`, read little-endian, modulo the topic's partition
/// count.
///
/// WIRE-COMPATIBILITY INVARIANT: once any record has been routed under this
/// mapping, this function's output for a given `(key, partitions)` pair
/// must never change - a future edit that alters it silently remaps every
/// existing key to a different partition, breaking "same key → same
/// partition" for all data already on disk. This replaced M1's original
/// choice, `rustc-hash`'s `FxHasher`: `rustc-hash` documents
/// its hash as an implementation detail that has already changed across
/// major versions, so a routine `cargo update` could have remapped live
/// data. `blake3` has no such disclaimer and is exercised here purely as a
/// fixed bit-mixing function, not for any cryptographic property.
pub(crate) fn partition_for_key(key: &[u8], partitions: u32) -> u32 {
    let hash = blake3::hash(key);
    let mut first8 = [0u8; 8];
    first8.copy_from_slice(&hash.as_bytes()[..8]);
    (u64::from_le_bytes(first8) % partitions as u64) as u32
}

/// How long placing a topic asks peers never heard from what they accept, all
/// of them together.
const PLACEMENT_PROBE_BUDGET: Duration = Duration::from_secs(1);

/// The inputs of a placement decision: this node and which same-environment
/// peers are available to lead or follow. Returned by
/// `BusService::resolve_topic_placement`; `local_node_id` is empty when the
/// coordinator has no identity of its own (a test fake), which every caller
/// treats as "propose nothing".
struct TopicPlacement {
    local_node_id: String,
    same_env: Vec<String>,
    /// Same-environment peers this node knows of and left out because they
    /// are not reachable now: a topic placed without them has fewer replicas
    /// than the cluster could give it.
    unreachable: Vec<String>,
}

/// M2 (PLAN-M2 §1e): `create_topic`'s initial replica set for one
/// partition - always `[leader, ..up to rf-1 nodes from others]`. The leader
/// is the node the topic's placement chose (`choose_topic_leader`), and its
/// position 0 is the PREFERRED leader: elections, removals of a copy and
/// `transfer_leader` keep the order of `replicas`, so the node a topic was
/// placed on stays recognizable after leadership has moved. A later
/// election/`transfer_leader` can move leadership; this is only the STARTING
/// placement. `others` is spread round-robin across partitions (offset by
/// `partition`) rather than every partition getting the identical replica
/// set, so a topic with more partitions than `rf-1` distributes replication
/// load across the whole same-environment pool instead of concentrating it
/// on the first `rf-1` nodes alphabetically. `others` must exclude the
/// leader and be in a STABLE order (`placement_pool` sorts it) - the
/// round-robin offset below is only reproducible if the pool's order does
/// not change between calls.
fn build_replica_set(
    leader: &str,
    others: &[String],
    replication_factor: u32,
    partition: u32,
) -> Vec<String> {
    let mut replicas = vec![leader.to_string()];
    if replication_factor <= 1 || others.is_empty() {
        return replicas;
    }
    let need = (replication_factor - 1) as usize;
    let start = (partition as usize) % others.len();
    for i in 0..need.min(others.len()) {
        let idx = (start + i) % others.len();
        replicas.push(others[idx].clone());
    }
    replicas
}

/// The nodes other than `leader` that may hold the topic's replicas: this
/// node and the same-environment peers, in a stable (sorted) order.
fn placement_pool(local_node_id: &str, same_env: &[String], leader: &str) -> Vec<String> {
    let mut pool: Vec<String> = std::iter::once(local_node_id.to_string())
        .chain(same_env.iter().cloned())
        .filter(|node| node != leader)
        .collect();
    pool.sort();
    pool
}

/// The leader of a new topic (TB-04 K4): the node among `local_node_id` and
/// `peers` that leads the fewest partitions of the instance (`leader_counts`;
/// a node absent from it leads none). A tie goes to the first of the tied
/// nodes in the sorted ring, read from the position `hash(topic) mod n`, so
/// the same cluster state always gives the same answer and different topics
/// do not all fall on the same node of a tie. `peers` must already be
/// limited to the nodes allowed to lead from the spread.
fn choose_topic_leader(
    topic: &str,
    local_node_id: &str,
    peers: &[String],
    counts: &std::collections::HashMap<String, u32>,
) -> String {
    let mut ring: Vec<&str> = std::iter::once(local_node_id)
        .chain(peers.iter().map(String::as_str))
        .collect();
    ring.sort_unstable();
    ring.dedup();
    let start = partition_for_key(topic.as_bytes(), ring.len() as u32) as usize;
    let mut chosen = ring[start];
    let mut fewest = counts.get(chosen).copied().unwrap_or(0);
    for offset in 1..ring.len() {
        let node = ring[(start + offset) % ring.len()];
        let led = counts.get(node).copied().unwrap_or(0);
        if led < fewest {
            chosen = node;
            fewest = led;
        }
    }
    chosen.to_string()
}

/// What the partitions a topic gains (`update_topic`), or a dead-letter
/// topic's partitions without a counterpart, are placed like (TB-04 K4): one
/// of its existing `rows`, so that the topic has ONE leader however its
/// partitions are placed. The leader is the node leading most of the rows
/// NOW, and the replica set is that of the lowest partition it leads whose
/// preferred node (`replicas[0]`) is the one most of its partitions prefer,
/// so a node that took partitions over in a failover leads the new ones too
/// while their preferred node stays the original. Reachability plays no
/// part: a leader that is down is recovered by the election together with
/// the rest of the topic, and a topic must not be split by what a node could
/// reach at the moment. A tie goes to the lower node id. `None` for no rows.
fn majority_template(
    rows: &[replication::assignment::PartitionAssignment],
) -> Option<(String, Vec<String>)> {
    fn most_common<'a>(nodes: impl Iterator<Item = &'a str>) -> Option<&'a str> {
        let mut counted: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
        for node in nodes {
            *counted.entry(node).or_insert(0) += 1;
        }
        counted
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
            .map(|(node, _)| node)
    }
    let leader = most_common(rows.iter().map(|row| row.leader_node_id.as_str()))?;
    let led: Vec<_> = rows
        .iter()
        .filter(|row| row.leader_node_id == leader)
        .collect();
    let preferred = most_common(
        led.iter()
            .filter_map(|row| row.replicas.first().map(String::as_str)),
    );
    let template = led
        .iter()
        .filter(|row| row.replicas.first().map(String::as_str) == preferred)
        .min_by_key(|row| row.partition)?;
    Some((leader.to_string(), template.replicas.clone()))
}

#[derive(Debug, thiserror::Error)]
pub enum BusServiceError {
    #[error("bus service not initialized")]
    NotInitialized,
    #[error("database error: {0}")]
    Db(String),
    #[error("fjall error: {0}")]
    Fjall(String),
    #[error("codec error: {0}")]
    Codec(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("engine error: {0}")]
    Engine(#[from] tentaflow_bus::BusError),
    #[error("invalid topic name '{name}': {reason}")]
    InvalidTopicName { name: String, reason: &'static str },
    #[error("invalid topic config: {reason}")]
    InvalidTopicConfig { reason: String },
    #[error("topic '{name}' row is corrupt: field {field} has unrecognized value '{value}'")]
    CorruptTopicRow {
        name: String,
        field: &'static str,
        value: String,
    },
    #[error("topic '{name}' already exists")]
    TopicAlreadyExists { name: String },
    #[error("topic '{name}' not found")]
    TopicNotFound { name: String },
    /// The organization is deleted (replicated status): every node refuses its
    /// publishes, reads and new topics, the automatic ones included, before
    /// and while its data is cleared (`services::org::erasure`).
    #[error("organization '{org_id}' is deleted")]
    OrganizationDeleted { org_id: String },
    #[error("permission denied: {action} on topic '{topic}'")]
    PermissionDenied { action: &'static str, topic: String },
    #[error("org quota exceeded, retry after {retry_after_ms} ms")]
    QuotaExceeded { retry_after_ms: u32 },
    /// A single request's `amount` of `unit` is larger than the bucket's
    /// capacity (capacity == the configured rate, `quota.rs`'s
    /// `TokenBucket`), so no amount of waiting would ever let it through -
    /// unlike `QuotaExceeded`, this must never carry a `retry_after_ms`,
    /// because that would tell the caller to retry a request that can never
    /// succeed, producing an infinite retry loop instead of a signal to
    /// shrink the batch or raise the org's quota.
    #[error(
        "publish request of {amount} {unit} exceeds the org quota's rate limit of {capacity} {unit}/s; this can never succeed via retry (reduce the batch size or raise the org's quota)"
    )]
    QuotaRequestTooLarge {
        unit: &'static str,
        amount: u64,
        capacity: u64,
    },
    #[error(
        "org '{org_id}' has reached its max_topics quota ({max}); {current} topics already exist"
    )]
    MaxTopicsExceeded {
        org_id: String,
        max: u32,
        current: u32,
    },
    #[error(
        "org '{org_id}' max_partitions quota ({max}) would be exceeded: {current} existing + {requested} requested"
    )]
    MaxPartitionsExceeded {
        org_id: String,
        max: u32,
        current: u32,
        requested: u32,
    },
    /// PLAN §7.1 `max_bytes`: the org's stored log bytes plus this publish's
    /// payload would cross its `max_bytes_total` ceiling. Same
    /// resource-quota class as `MaxTopicsExceeded`/`MaxPartitionsExceeded`
    /// (and mapped alongside them by every error mapper), NOT the retryable
    /// `QuotaExceeded`: waiting does not free disk, so this must never carry
    /// a `retry_after_ms` - the producer has to stop, retention has to
    /// reclaim, or the ceiling has to be raised.
    #[error(
        "org '{org_id}' max_bytes_total quota ({max}) would be exceeded: {current} bytes stored + {requested} requested"
    )]
    MaxBytesTotalExceeded {
        org_id: String,
        max: u64,
        current: u64,
        requested: u64,
    },
    /// PLAN §7.2: a publish named a topic that does not exist and the caller
    /// opted into auto-creation (`create_if_missing`), but the org's
    /// `bus.autocreate` setting is off - the default outside Dev. An
    /// org-wide ceiling in the same family as `MaxTopicsExceeded` above, not
    /// a second per-call switch: the opt-in only decides whether to ask.
    /// Distinct from `TopicNotFound` on purpose, so the caller learns which
    /// knob to turn instead of being told the topic merely does not exist.
    ///
    /// The message names BOTH keys `autocreate_enabled` reads and the order
    /// it reads them in: the org-scoped row wins, so an operator who
    /// followed a message naming only the node-wide key would flip that key
    /// and hit this identical refusal again.
    #[error(
        "topic '{topic}' does not exist and auto-creation is off for org '{org_id}' (off by default outside Dev); create the topic explicitly, or set setting '{}:{org_id}' to 'on' - that org-scoped key is read before the node-wide '{}' key, so changing only the node-wide key has no effect for an org that has a row of its own",
        AUTOCREATE_SETTING_KEY,
        AUTOCREATE_SETTING_KEY
    )]
    AutocreateDisabled { org_id: String, topic: String },
    #[error("producer throttled, retry after {retry_after_ms} ms")]
    Throttled { retry_after_ms: u32 },
    #[error(
        "payload of {len} bytes exceeds max_inline_bytes ({max_inline_bytes}); use a BlobRef (PLAN §2.4) instead"
    )]
    PayloadTooLarge { len: usize, max_inline_bytes: usize },
    /// A topic's `idempotency_key` CEL expression did not produce a usable
    /// dedup key for a given record - `compute_idempotency_dedup_key`'s
    /// doc lists every case that lands here (evaluation failure, or a
    /// non-scalar/null result), which since `idempotency-key-cel` is no
    /// longer only "the record carried no routing key" (the old M1
    /// placeholder's one failure mode, which the error text still
    /// describes as the common case: `idempotency_key = "key"` reproduces
    /// exactly that placeholder behaviour).
    #[error("topic '{topic}' requires a record key for idempotency-key dedup")]
    DedupKeyRequired { topic: String },
    #[error("producer epoch fenced: current epoch is {current_epoch}")]
    ProducerFenced { current_epoch: u32 },
    #[error("the topic belongs to the environment {topic_env} and this node runs in {node_env}")]
    EnvironmentMismatch {
        topic_env: NodeEnvironment,
        node_env: NodeEnvironment,
    },
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// A hard delete of a message pattern topics are bound to. `topics` are
    /// all of them when the registry answers; a surface passes the refusal
    /// through [`BusServiceError::naming_only`] before it reaches a caller,
    /// and `unnamed` then says that some were left out.
    #[error("invalid argument: {}", schema_in_use_text(.subject, .topics, *.unnamed))]
    SchemaInUse {
        subject: String,
        topics: Vec<String>,
        unnamed: bool,
    },
    /// A new version of a pattern without a field that a write rule of a topic
    /// bound to it requires. `topic` is `None` once `naming_only` left it out.
    #[error("invalid argument: {}", schema_drops_field_text(.field, .topic.as_deref()))]
    SchemaDropsRequiredField {
        field: String,
        topic: Option<String>,
    },
    /// plan-app-platform §7 W4 finding 1: `ctx.instance_id` does not match
    /// the engine `check_instance` ran on. The last-line defence for
    /// "nothing may ever mix" - even a caller that resolved the wrong
    /// engine (a stale `bus::instance()` lookup, a mis-wired dispatch gate,
    /// a forged/copy-pasted `BusCallContext`) cannot write into or read
    /// from an engine addressed with someone else's instance id.
    #[error(
        "bus call context addresses instance '{ctx_instance}' but this engine serves '{engine_instance}'"
    )]
    InstanceMismatch {
        engine_instance: String,
        ctx_instance: String,
    },
    /// plan-app-platform §7 W4 finding 4: `BusInitConfig::authorizer.
    /// instance_id()` disagrees with `BusInitConfig::instance_id` at
    /// `BusService::new` time. A mis-wired enable loop that hands instance
    /// B's engine an authorizer built for instance A's matrix/ACL rows
    /// would otherwise silently evaluate every check against the wrong
    /// instance - refused at construction instead.
    #[error(
        "bus authorizer is wired for instance '{authorizer_instance}' but the engine is instance '{engine_instance}'"
    )]
    AuthorizerInstanceMismatch {
        engine_instance: String,
        authorizer_instance: String,
    },
    /// `(topic, partition)` is not part of the `ConsumerHandle`'s own
    /// subscription set. Rejected before any fjall write so a handle for
    /// group `billing` can never move group `billing`'s (or anyone else's)
    /// offset on a topic it never opened.
    #[error(
        "cannot commit offset for '{topic}'/{partition}: not part of this consumer's subscription"
    )]
    NotSubscribed { topic: String, partition: u32 },
    /// `offset` is behind the currently committed offset. A downward
    /// move is only ever legitimate through `BusService::reset_offset`
    /// (`bus.admin` + audited `bus.offset.reset`), never through a
    /// consumer's own `commit`.
    #[error(
        "cannot commit offset {requested} for '{topic}'/{partition}: behind the committed offset {committed}"
    )]
    OffsetRegression {
        topic: String,
        partition: u32,
        requested: u64,
        committed: u64,
    },
    /// retention already deleted the segment holding `requested` -
    /// propagated from the engine's `BusError::OffsetOutOfRange` with
    /// `topic`/`partition` context attached so the caller can act on it
    /// (see `ConsumerHandle::seek_to_earliest`) instead of the fetch silently
    /// rebasing to whatever is now the oldest surviving offset.
    #[error(
        "requested offset {requested} for '{topic}'/{partition} is below the earliest retained offset {earliest} (latest {latest})"
    )]
    OffsetOutOfRange {
        topic: String,
        partition: u32,
        requested: u64,
        earliest: u64,
        latest: u64,
    },
    /// `fetch` refuses to serve a group that an admin has paused
    /// (`pause_group`) rather than silently returning an empty batch, so a
    /// caller polling in a loop gets an explicit signal to stop instead of
    /// mistaking "paused" for "caught up".
    #[error("group '{group}' is paused on topic '{topic}'")]
    GroupPaused { group: String, topic: String },
    /// An admin action (`pause_group`/`resume_group`/`reset_offset`) named a
    /// group that has no `bus_groups` row on the topic - no consumer of it
    /// ever opened a session here. Refused rather than acted on, so an
    /// admin action never creates a phantom group past the `max_groups`
    /// quota `open_consumer` enforces.
    #[error("group '{group}' not found on topic '{topic}'")]
    GroupNotFound { group: String, topic: String },
    /// a DLQ topic (`__dlq.<x>`) can never itself have a DLQ - M1 has
    /// no "poison of poison" escalation path. Distinct from
    /// `InvalidTopicName` (which `__dlq.__dlq.x` would otherwise hit via
    /// `validate_internal_topic_name`'s underscore rejection) because that
    /// message talks about character classes, not the actual rule being
    /// enforced.
    #[error("'{topic}' is already a DLQ topic; a DLQ-of-a-DLQ is not allowed")]
    DlqOfDlqNotAllowed { topic: String },
    /// `delete_topic` refused: a route of a bridge to an external system
    /// names the topic, so deleting it would leave the route pointing at
    /// nothing. The route is removed first.
    #[error("topic '{topic}' is used by a route of bridge '{bridge}'; remove the route first")]
    TopicUsedByBridge { topic: String, bridge: String },
    /// `delete_topic` refused: the topic the caller saw is gone already and
    /// another one was made under the name since.
    #[error("topic '{name}' was created again since; nothing was deleted")]
    TopicCreatedAgain { name: String },
    /// `dlq_retry`/`dlq_discard` of a DLQ record that was already retried
    /// or discarded, or that a retry is republishing right now. Refused
    /// instead of acted on again: every republish is a new message that
    /// every consumer of the source topic receives.
    #[error("DLQ record {partition}/{offset} of '{topic}' was already retried or discarded")]
    DlqRecordHandled {
        topic: String,
        partition: u32,
        offset: u64,
    },
    /// `dlq_retry`: the source topic's idempotency key dropped the
    /// republish as a duplicate of the original, still inside its dedup
    /// window. The DLQ record stays listed.
    #[error("DLQ record {partition}/{offset} of '{topic}' was dropped by the source topic's idempotency key; retry after its dedup window")]
    DlqRetryDeduplicated {
        topic: String,
        partition: u32,
        offset: u64,
    },
    /// `dlq_retry`: the source topic's validation rejected the republish
    /// again and its new quarantine copy could not be written (logged and
    /// counted by `publish`). The DLQ record stays listed.
    #[error("DLQ record {partition}/{offset} of '{topic}' was rejected again and its new DLQ copy could not be written")]
    DlqRetryRequarantineFailed {
        topic: String,
        partition: u32,
        offset: u64,
    },
    /// `dlq_retry`: this node leads the DLQ partition but not the source
    /// partition the record goes back to, and a write cannot be forwarded.
    #[error("partition {partition} of '{topic}' is led by {leader_node_id:?}, not this node; retry there")]
    DlqRetrySourceNotLeader {
        topic: String,
        partition: u32,
        leader_node_id: Option<String>,
    },
    /// `tentaflow_bus::BusError::PartitionPoisoned`: a group-commit fsync
    /// failed after that group had already rolled to a new segment, so the
    /// partition's writer thread refuses every further append until the
    /// directory is reopened (see the engine's own doc on that variant).
    /// Given its own variant rather than folded into the generic `Engine`
    /// wrapper because a caller needs to distinguish "this exact write
    /// failed" (`Engine`/most other errors) from "this whole partition is
    /// now permanently closed for writing" - the latter is not worth
    /// retrying at all until an operator reopens it.
    #[error(
        "partition '{topic}'/{partition} is poisoned by a group-commit fsync failure and accepts no further writes until it is reopened"
    )]
    PartitionPoisoned { topic: String, partition: u32 },
    /// A `publish` failed partway, after a partition group of the call was
    /// written or may have been, or after records of it were diverted to the
    /// dead-letter topic.
    ///
    /// `acked` lists the groups whose write met the topic's `acks`: in the
    /// leader's log and confirmed by the replicas `acks` requires (including
    /// a partition where a later bookkeeping step, e.g.
    /// `producer_seq.record`, failed after that). `uncertain` lists the
    /// partitions that may hold their records without that confirmation: the
    /// replica wait failed or timed out after the append, or a write handed
    /// to another leader got no answer. Neither the dedup keys nor the
    /// producer sequence of an uncertain group were recorded, so a resend
    /// with the same idempotency key can store it twice. Every other
    /// partition of the call holds none of its records. Both lists name
    /// partitions of the call's topic only, never of its dead-letter topic.
    ///
    /// `records` is what became of each record of the call, by its position
    /// in the call (`record_states` tells a client); empty in the error a
    /// forwarded leader's frame is read into, until the node that forwarded
    /// the call fills in its own. With nothing in `acked` and no record
    /// diverted, an unknown outcome (`AckTimeout`, `ForwardOutcomeUnknown`)
    /// is returned on its own: it already says the call may have landed. See
    /// `PublishResult`'s doc for how narrow "a retry is safe" is without a
    /// producer identity or dedup.
    #[error("publish partially applied before failing: {source}")]
    PartialPublish {
        acked: Vec<PartitionAck>,
        uncertain: Vec<u32>,
        records: Vec<RecordPlace>,
        #[source]
        source: Box<BusServiceError>,
    },
    /// WHY: replaces the earlier `InvalidArgument(MAX_GROUPS_EXCEEDED_PREFIX)`
    /// workaround (follow-up toru P, task 6) - `dispatch/bus.rs`'s
    /// `map_bus_error` is no longer under concurrent edit, so this can be a
    /// real variant mapped to its own stable `bus.max_groups_exceeded` error
    /// code instead of a free-form string a caller had to prefix-match.
    #[error(
        "org '{org_id}' has reached its max_groups quota ({max}); {current} groups already exist"
    )]
    MaxGroupsExceeded {
        org_id: String,
        max: u32,
        current: u32,
    },
    /// M2 (PLAN-M2 §1e): this node is not the leader for the target
    /// partition - `publish`/`open_consumer`/`fetch`/`commit` are all
    /// leader-only in M2 (consumption from a follower's `hw` is out of
    /// scope, PLAN-M2 §0). `leader_node_id` is `None` when the
    /// coordinator itself does not know the current leader (e.g. mid
    /// election).
    #[error(
        "not the leader for this partition (leader_node_id={leader_node_id:?}, leader_epoch={leader_epoch})"
    )]
    NotLeader {
        leader_node_id: Option<String>,
        leader_epoch: u32,
    },
    /// K-M2-2: `|ISR| < min_isr = floor(RF/2)+1` - `publish` refuses
    /// outright rather than silently degrading `acks=quorum` to
    /// `acks=leader`. No "unclean leader election" mode.
    #[error("not enough in-sync replicas: isr={isr}, required={required}")]
    NotEnoughReplicas { isr: u32, required: u32 },
    /// R3: this node runs with no mesh (`ReplicationState::Alone`), so it
    /// holds the one copy there is, and `topic` asks for `copies`. A topic
    /// of two or more copies is not made here, not raised to them, and not
    /// written: a write acknowledged on one disk is lost with it.
    #[error("'{topic}' needs {copies} copies and this node runs without a mesh, so it holds one")]
    ReplicationNeedsMesh { topic: String, copies: u32 },
    /// R3: a dead-letter topic acknowledges a write only on a majority of
    /// its copies (`dlq::dlq_topic_options`); an update that would weaken
    /// its guarantee or `acks` is refused.
    #[error("the write guarantee of the dead-letter topic '{topic}' cannot be weakened")]
    DlqGuaranteeFixed { topic: String },
    /// `await_acks` timed out waiting for enough replicas before
    /// `publish_ack_timeout_ms` elapsed. The record IS already durable on
    /// this (leader) node's disk - same semantics as `PartialPublish`: a
    /// blind retry may duplicate.
    #[error("timed out waiting for replica acks: acked={acked}, required={required}")]
    AckTimeout { acked: u32, required: u32 },
    /// A write was handed to the partition leader `leader_node_id` and no
    /// answer came back (the stream was reset, the reply timed out, or the
    /// leader was lost while it was working). The leader may or may not have
    /// appended the records, so - like `AckTimeout` - a blind retry can
    /// write them twice; a producer that needs exactly-once sets a dedup key
    /// or producer sequence.
    #[error("the request was sent to leader '{leader_node_id}' but no answer arrived; it may or may not have taken effect")]
    ForwardOutcomeUnknown { leader_node_id: String },
    /// The partition cannot currently serve the request for a reason that
    /// is neither "not leader" nor "not enough replicas" specifically
    /// (e.g. no assignment yet, mid-reassignment). `reason` is meant to be
    /// shown directly in the UI (PLAN-M2 §1e: "partycja niedostępna - …").
    #[error("partition unavailable: {reason}")]
    PartitionUnavailable { reason: String },
    /// The partition leader failed on its own side (storage, engine) while
    /// serving a forwarded request. The leader's message can name tables or
    /// paths and stays in its log, so nothing of it is carried here; unlike
    /// `PartitionUnavailable` this is not a state that passes, and a caller
    /// must not retry it as if it were.
    #[error("the partition leader failed while serving the request")]
    RemoteFailure,
    /// A write-direction field policy (SUM/tentabus/POLITYKI-POL.md) rejects
    /// the whole batch: at least one record carries a top-level JSON field
    /// not in the resolved policy's allow-list (`mode=reject`, the only
    /// mode the client chose - no field-stripping fallback). Checked before
    /// partition resolution/dedup/quota so a rejected batch pays none of
    /// that cost.
    #[error("field(s) {fields:?} are not allowed by the write policy on topic '{topic}'")]
    FieldNotAllowed { topic: String, fields: Vec<String> },
    /// A write-direction field policy declares `required_fields_json` and
    /// at least one record is missing one of them.
    #[error("required field(s) {fields:?} are missing for the write policy on topic '{topic}'")]
    RequiredFieldMissing { topic: String, fields: Vec<String> },
    /// A field policy exists for `topic` but the payload does not parse
    /// under the topic's resolved wire format (`bus::payload_format`,
    /// SUM/tentabus/POLITYKI-POL-FORMATY.md), so neither the write
    /// allow-list nor the read projection can be applied. `format` names
    /// which format was expected - useful once more than JSON is
    /// implemented.
    #[error("topic '{topic}' has a field policy but the payload does not parse as {format}")]
    FieldPolicyPayloadMalformed { topic: String, format: &'static str },
    /// A data-hiding rule write named the rule it expected to find (absent,
    /// or last changed at a given time) and the stored rule is another one:
    /// a second administrator changed it since this one read it.
    #[error("the data-hiding rule on topic '{topic}' changed since it was read")]
    FieldPolicyChanged { topic: String },
    /// Package K: a general API key meets only the topic-wide data-hiding
    /// rule, and `topic` has rules for this direction but not that one -
    /// letting the key through would read or write past rules written for
    /// the people and addons it is not. Refused until an administrator
    /// writes the topic-wide rule.
    #[error("topic '{topic}' hides data by {direction} rules for chosen subjects only; an API key needs a rule for everyone")]
    KeyNeedsTopicWideRule {
        topic: String,
        direction: &'static str,
    },
    /// TB-05 decision 12: a message journal route writes content through the
    /// read rule of the bridge key, and that rule hides, masks and hashes
    /// nothing on `topic` - the content would go in whole. Needs the route's
    /// explicit "store the full content" (`store_full_content_topic`).
    #[error("the read rule of the bridge key on topic '{topic}' hides, masks and hashes nothing; confirm 'store the full content' on the route")]
    JournalRuleConcealsNothing { topic: String },
    /// F4 B7: the organization has no hash key yet - no rule of it ever
    /// hashed a field, so there is nothing to rotate.
    #[error("organization '{org_id}' has no field hash key")]
    FieldHashKeyNotFound { org_id: String },
    /// F4 B7: the key is no longer the version the rotation named - another
    /// administrator rotated it (or a peer's newer key arrived) since the
    /// confirmation was shown.
    #[error("the field hash key of organization '{org_id}' changed since it was read")]
    FieldHashKeyChanged { org_id: String },
    /// SUM/tentabus/PLAN-F3.md §4: a record failed schema validation and no
    /// per-record disposition (`warn` accept, `dlq` quarantine) applied -
    /// reserved for a `SchemaError` variant `publish`'s validation loop does
    /// not otherwise expect (`Invalid`/`Unsupported` surfacing mid-publish,
    /// which should never happen for an already-compiled validator but is
    /// not worth a `panic!` over).
    #[error("schema violation on topic '{topic}' (subject '{subject}' v{version}): {detail}")]
    SchemaViolation {
        topic: String,
        subject: String,
        version: u32,
        detail: String,
    },
    /// A topic's `schema_id` names a subject that does not exist (or has
    /// no version at all - a deprecated subject still resolves)
    /// at the moment `publish` needed to validate against it: a bound-but-
    /// vanished schema must be loud, never silently treated as `off`.
    #[error("schema subject '{subject}' not found")]
    SchemaNotFound { subject: String },
    #[error("schema subject '{subject}' has no version {version}")]
    SchemaVersionNotFound { subject: String, version: u32 },
    /// `bus::schema_registry::registry::register`: the new schema text is
    /// not compatible with the subject's latest version under its stored
    /// `mode`.
    #[error("schema '{subject}' change is not compatible under mode '{mode}': {detail}")]
    SchemaIncompatible {
        subject: String,
        mode: &'static str,
        detail: String,
    },
    /// `registry::register`: the comparison with the subject's latest version
    /// gave up (work budget, nesting depth) without proving the change
    /// compatible or incompatible. Distinct from `SchemaIncompatible`, which
    /// is a proven difference.
    #[error("schema '{subject}' change cannot be compared under mode '{mode}': {detail}")]
    SchemaCompareTooComplex {
        subject: String,
        mode: &'static str,
        detail: String,
    },
    /// `bus_schema_versions`' `UNIQUE(org_id, schema_ref_id)` index rejected
    /// a registration - the ~1e-9 content-hash collision PLAN-F3 §2.1
    /// documents as a loud failure rather than silent corruption.
    #[error("schema_ref_id collision registering subject '{subject}' version {version}")]
    SchemaRefIdCollision { subject: String, version: u32 },
}

impl From<anyhow::Error> for BusServiceError {
    fn from(e: anyhow::Error) -> Self {
        match e.downcast::<crate::db::repository::OrganizationDeleted>() {
            Ok(deleted) => BusServiceError::OrganizationDeleted { org_id: deleted.0 },
            Err(e) => BusServiceError::Db(e.to_string()),
        }
    }
}
impl From<fjall::Error> for BusServiceError {
    fn from(e: fjall::Error) -> Self {
        BusServiceError::Fjall(e.to_string())
    }
}
impl From<std::io::Error> for BusServiceError {
    fn from(e: std::io::Error) -> Self {
        BusServiceError::Io(e.to_string())
    }
}

// ---- Call context, authorization ---------------------------------------

/// Same fields as `flow_engine::node_adapter::ExecutionContext` (PLAN §6.1)
/// so provenance carries straight into a record's `tf.*` system headers.
#[derive(Debug, Clone)]
pub struct BusCallContext {
    /// plan-app-platform §7 W4 finding 1 / §1.7: the instance this call
    /// addresses. `BusService::check_instance` asserts this matches the
    /// engine's own id as the FIRST statement of every public method that
    /// takes a `BusCallContext` - the last-line defence for "nothing may
    /// ever mix" even when a caller resolved the wrong engine.
    pub instance_id: BusInstanceId,
    pub org_id: String,
    pub actor: Option<String>,
    /// What `actor` names, as the entry point that authenticated it decided
    /// (dashboard/REST: a user, the addon host functions: an addon, a flow:
    /// its run's actor kind, broker-internal work: the system). The topic ACL
    /// and the data-hiding rules match `actor` only against rows of this
    /// kind, so it must never be derived from `origin`, a free-text label.
    pub actor_kind: ActorKind,
    pub correlation_id: Option<String>,
    pub origin: String,
}

/// `audit_log.user_id` prefix of a call made by an API key - the spelling
/// every reader of those rows already understands (`dispatch/bus.rs`'s
/// `SubjectLabels::actor`, the schema registry's `created_by`), so a key's
/// uid is never mistaken for a user's id.
pub const API_KEY_AUDIT_ACTOR_PREFIX: &str = "api_key:";

impl BusCallContext {
    /// Who an `audit_log` row written for this call names: the actor as is,
    /// except an API key, written as `api_key:<uid>`.
    pub fn audit_actor(&self) -> Option<String> {
        let actor = self.actor.as_deref()?;
        Some(match self.actor_kind {
            ActorKind::ApiKey => format!("{API_KEY_AUDIT_ACTOR_PREFIX}{actor}"),
            _ => actor.to_string(),
        })
    }
}

/// The `origin` value `addon::host_functions::bus::call_context` stamps on
/// every `BusCallContext` it builds - the SOLE entry point through which an
/// addon's wasm code reaches `BusService`. A provenance label for audit rows
/// and record headers only: what KIND of caller a call carries is
/// `BusCallContext::actor_kind`, never this string - a flow run started by an
/// addon still acts for whoever its actor is.
pub const ADDON_ORIGIN: &str = "addon";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusAction {
    Produce,
    Consume,
    Admin,
}

impl BusAction {
    pub fn as_str(self) -> &'static str {
        match self {
            BusAction::Produce => "produce",
            BusAction::Consume => "consume",
            BusAction::Admin => "admin",
        }
    }
}

/// Injected authorization callback (PLAN §8.1: checked at session open -
/// `publish`/`open_consumer`/admin calls - never per message). Implemented
/// by tor P/D against real RBAC (`bus.read`/`bus.write`/`bus.admin` +
/// `resource_permissions` with `resource_type = "topic"`); this module only
/// defines the seam.
///
/// A PRODUCTION implementation MUST:
/// - allow a caller with consume/admin rights on a source topic to
///   implicitly produce to its own `__dlq.<topic>` (see
///   `note_delivery_failure`, which calls `publish` re-using the caller's
///   `BusCallContext`) - either by special-casing `__dlq.*` writes or by
///   granting `bus.write` on them alongside `bus.read`/`bus.admin` on the
///   source topic;
/// - bump the value `generation()` returns on EVERY permission change
///   (grant, revoke, role edit) that could affect ANY caller - `fetch`/
///   `commit` compare it on every call (PLAN §8.1) and skip
///   re-authorization when it has not moved, so a stale/constant value
///   defeats revocation silently, not loudly.
pub trait BusAuthorizer: Send + Sync {
    fn authorize(
        &self,
        ctx: &BusCallContext,
        action: BusAction,
        topic: &str,
    ) -> Result<(), BusServiceError>;

    /// Group-scoped variant of `authorize`, used by the two call sites that
    /// mint or touch a `(group, topic)` commit-offset pair:
    /// `open_consumer` and `note_delivery_failure`. A production authorizer that has no separate
    /// per-group ACL concept (PLAN §8.1's RBAC model is topic-scoped, not
    /// group-scoped, as of M1) can implement this as a thin delegate to
    /// `self.authorize(ctx, action, topic)` - but MUST still perform that
    /// check; there is no default implementation here specifically so a
    /// production `BusAuthorizer` cannot forget to wire this call at all.
    fn authorize_group(
        &self,
        ctx: &BusCallContext,
        action: BusAction,
        topic: &str,
        group: &str,
    ) -> Result<(), BusServiceError>;

    /// Monotonically increasing permission-generation counter (PLAN §8.1,
    /// ). `ConsumerHandle` snapshots this at `open_consumer`
    /// time and re-authorizes whenever a later `fetch`/`commit` observes a
    /// different value, so a revoked permission takes effect within one
    /// fetch cycle instead of only at the next `open_consumer`. No default
    /// impl: a constant return value (most obviously `0`) silently defeats
    /// revocation and there is no value that is safe to default to.
    fn generation(&self) -> u64;

    /// plan-app-platform §7 W4 finding 4: the `BusInstanceId` this
    /// authorizer was built for, when it knows one. `BusService::new`
    /// asserts this matches `BusInitConfig::instance_id` and refuses to
    /// start otherwise - a mis-wired enable loop must not silently hand
    /// instance B's engine an authorizer whose matrix/ACL checks resolve
    /// against instance A. Defaults to `None` so test fakes and any future
    /// authorizer with no instance concept (there is none today) are not
    /// forced to implement this.
    fn instance_id(&self) -> Option<&str> {
        None
    }
}

/// PLAN-F3 §5.3: `derived_schema_cache`'s key - `(org_id, subject, version,
/// content_hash, blake3(allowed fields joined by a NUL separator))`. The
/// digest disallows two field sets that differ only in ordering from
/// colliding into the same string (a `BTreeSet` iterates sorted, so callers
/// passing the same SET, not just the same sequence, always agree).
///
/// Review finding #7: `content_hash` was originally left out - `version`
/// alone was assumed to identify a version's content uniquely. It does not:
/// the materializer's documented divergence case (two nodes registering
/// DIFFERENT content that both land as, say, "version 3" of the same
/// subject after a mesh conflict) means the same `(org_id, subject,
/// version)` triple can legitimately name different `schema_text` on
/// different nodes at different times. Without `content_hash` in the key, a
/// derived-schema call made before such a divergence resolves could keep
/// serving a stale projection forever after - this cache has no generation
/// tracking to catch that (its own doc: "a pure function of two durable
/// inputs" was true only as long as the key actually captured both).
fn derived_cache_key(
    org_id: &str,
    subject: &str,
    version: u32,
    content_hash: &str,
    allowed: &std::collections::BTreeSet<String>,
) -> (String, String, u32, String, [u8; 32]) {
    let mut hasher = blake3::Hasher::new();
    for f in allowed {
        hasher.update(f.as_bytes());
        hasher.update(&[0]);
    }
    (
        org_id.to_string(),
        subject.to_string(),
        version,
        content_hash.to_string(),
        *hasher.finalize().as_bytes(),
    )
}

/// A stored schema version that failed to compile, and the sentence for it.
struct FailedCompile {
    content_hash: String,
    generation: u64,
    error: String,
}

/// What a publish (or peek) says when the version a topic validates with was
/// stored under looser rules and no longer compiles: register a corrected
/// version. Stable text, pinned by a test.
pub const STORED_SCHEMA_UNREADABLE: &str =
    "the stored schema cannot be compiled under the current rules of its format; register a corrected version";

/// `SchemaError` (a lower-level, `BusServiceError`-agnostic type -
/// `bus::schema_registry` sits below this module) surfaced from a
/// `SchemaKindOps` call this file made directly (`schema_derived_get`'s
/// `derive_subschema`): it collapses to `InvalidArgument` with `subject`
/// folded into the message for context.
fn schema_error_to_service_error(
    subject: &str,
    e: schema_registry::SchemaError,
) -> BusServiceError {
    BusServiceError::InvalidArgument(format!("subject '{subject}': {e}"))
}

/// The refusal to delete a pattern in use. The dashboard recognizes both
/// phrases (`schema-windows.js` `boundTopics`, `schemas.js` `busRefusalText`):
/// reword them together.
pub(crate) fn schema_in_use_text(subject: &str, topics: &[String], unnamed: bool) -> String {
    let named = format!("is bound by topics: {}", topics.join(", "));
    let hidden = "is bound by topics the caller may not see";
    match (unnamed, topics.is_empty()) {
        (false, _) => format!("schema subject '{subject}' {named}"),
        (true, true) => format!("schema subject '{subject}' {hidden}"),
        (true, false) => format!("schema subject '{subject}' {hidden}, and {named}"),
    }
}

/// The refusal of a version that drops a required field; the dashboard
/// recognizes it (`schemas.js` `busRefusalText`).
pub(crate) fn schema_drops_field_text(field: &str, topic: Option<&str>) -> String {
    let topic = match topic {
        Some(topic) => format!("topic '{topic}'"),
        None => "a topic the caller may not see".to_string(),
    };
    format!(
        "{}: field '{field}' is required by a write rule of {topic}; change the rule first",
        schema_registry::registry::VERSION_DROPS_REQUIRED_FIELD
    )
}

impl BusServiceError {
    /// The refusal as a caller that may know about only some topics gets it:
    /// the topics `known` refuses are left out, the fact that they exist stays,
    /// because the caller has to learn why its change was refused.
    pub fn naming_only(self, known: impl Fn(&str) -> bool) -> Self {
        match self {
            Self::SchemaInUse {
                subject,
                mut topics,
                unnamed,
            } => {
                let all = topics.len();
                topics.retain(|topic| known(topic));
                Self::SchemaInUse {
                    unnamed: unnamed || topics.len() < all,
                    subject,
                    topics,
                }
            }
            Self::SchemaDropsRequiredField { field, topic } => Self::SchemaDropsRequiredField {
                field,
                topic: topic.filter(|topic| known(topic)),
            },
            other => other,
        }
    }
}

fn deny(action: BusAction, topic: &str) -> BusServiceError {
    BusServiceError::PermissionDenied {
        action: action.as_str(),
        topic: topic.to_string(),
    }
}

/// Stable error code (`dispatch/bus.rs`'s `map_bus_error`) for
/// `BusServiceError::MaxGroupsExceeded` - kept as a named constant (rather
/// than a string literal duplicated at both ends) so the two files agree on
/// the exact code without either one importing the other's error type.
pub const MAX_GROUPS_EXCEEDED_PREFIX: &str = "bus.max_groups_exceeded";

/// `settings` key carrying PLAN §7.2's `bus.autocreate` switch: may a
/// publish to a topic that does not exist create it with defaults?
///
/// This platform has no per-org settings store, so the org-scoped value
/// lives under `bus.autocreate:<org_id>` (`autocreate_setting_key`) in the
/// same generic key-value table `services::environment` reads the node's own
/// environment identity from - the `<key>:<id>` shape `mesh::security`
/// already writes there for `pending_pubkey:<node_id>`. This bare key is the
/// node-wide fallback for every org with no row of its own; with neither
/// present, `autocreate_default_for` decides.
pub const AUTOCREATE_SETTING_KEY: &str = "bus.autocreate";

/// The org-scoped `settings` key for `org_id` - see `AUTOCREATE_SETTING_KEY`.
fn autocreate_setting_key(org_id: &str) -> String {
    format!("{AUTOCREATE_SETTING_KEY}:{org_id}")
}

/// PLAN §7.2's environment defaults when neither `bus.autocreate` key is
/// set: on in Dev, off in Test and Prod. Auto-creation is a convenience for
/// a developer iterating on a flow; a Test or Prod node must not grow its
/// topic set behind an operator's back.
fn autocreate_default_for(env: NodeEnvironment) -> bool {
    matches!(env, NodeEnvironment::Dev)
}

/// PLAN §7.2's own `on`/`off` spellings plus the `"1"`/`"true"` and
/// `"0"`/`"false"` pair `mesh::network_interfaces::parse_bool` accepts -
/// case-insensitively and ignoring surrounding whitespace. There is no one
/// spelling shared by every boolean `settings` row (`services::environment::
/// is_isolation_strict` accepts only `"1"`), so this accepts the union of
/// both shapes an operator plausibly typed for THIS key.
///
/// `None` means "present but unrecognized" and is not the same as an absent
/// row: `autocreate_enabled` refuses on it instead of consulting a level
/// this org's operator did not write, so a typo in an explicit opt-out
/// cannot read as an opt-in.
fn parse_autocreate_setting(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// `BusService::open_consumer` would create at least one brand-new
/// `bus_groups` row and doing so would exceed `QuotaManager::
/// max_groups(org_id)` - a caller with only `bus.read`/consume rights (no
/// `bus.admin`) could otherwise loop `open_consumer` with a fresh,
/// caller-controlled group name and grow `bus_groups` (and this process's
/// `GroupStateCache`/`commit_locks`) without bound.
fn max_groups_exceeded(org_id: &str, max: u32, current: u32) -> BusServiceError {
    BusServiceError::MaxGroupsExceeded {
        org_id: org_id.to_string(),
        max,
        current,
    }
}

/// Translates an engine-level `tentaflow_bus::BusError` into the
/// service-level error a caller should actually see, attaching the
/// `topic`/`partition` context the engine error itself does not carry.
/// `PartitionDetached` becomes `TopicNotFound` (a detached partition's
/// topic/org has just been deleted or purged out from under this handle -
/// from the caller's point of view it no longer exists, which is exactly
/// what `TopicNotFound` already communicates, rather than inventing a
/// second "gone" error the caller would have to handle identically) and
/// `PartitionPoisoned` becomes the dedicated `BusServiceError::
/// PartitionPoisoned` (a distinct, non-retryable-without-operator-action
/// condition on an OTHERWISE-live partition, unlike `TopicNotFound`).
/// `Throttled` keeps its existing translation (dropping the returned batch
/// bytes, which every caller of this function already owns a copy of).
/// Every other variant passes through as `Engine`.
/// Whether a failed write may nevertheless be in the log: a forwarded write
/// that got no answer, one whose replicas did not acknowledge in time, or a
/// partly applied one. `PartialPublish` is only made once a group or a
/// quarantine copy of the call was appended or may have been, or a record
/// was found a duplicate of one already stored (`partial_publish`), and the
/// failure it carries may itself come after the append: a replica wait that
/// ended `NotEnoughReplicas` because the copies went away under the written
/// record.
fn write_may_have_landed(e: &BusServiceError) -> bool {
    matches!(
        e,
        BusServiceError::ForwardOutcomeUnknown { .. }
            | BusServiceError::AckTimeout { .. }
            | BusServiceError::PartialPublish { .. }
    )
}

/// `source`, met after the groups of `uncertain` partitions may have been
/// written: carried as a `PartialPublish` with nothing in `acked` until the
/// publish that wrote the rest of its call adds what it holds
/// (`partial_publish`).
fn in_doubt(uncertain: Vec<u32>, source: BusServiceError) -> BusServiceError {
    if uncertain.is_empty() {
        return source;
    }
    BusServiceError::PartialPublish {
        acked: Vec::new(),
        uncertain,
        records: Vec::new(),
        source: Box::new(source),
    }
}

/// The error a publish answers for `err`, met once the groups in `acks` were
/// written and with `records` the fate of each record of its call. Wrapped in
/// `PartialPublish` once a group landed, may have (the `uncertain` an error
/// carries, `in_doubt`), a record was diverted to the dead-letter topic or
/// one was dropped as a duplicate: a caller must be able to tell "nothing
/// happened" from "some of this happened", and which of its records went
/// where, and must not repeat a call whose dead letters were written, nor
/// send a duplicate again, which a leader whose dedup store does not know
/// its key would store. Passed through unchanged when nothing landed
/// anywhere and nothing was found a duplicate: a failure before any write
/// keeps its own, simpler type, and so does an unknown outcome with nothing
/// acked and nothing diverted, which says itself that the call may have
/// landed.
fn partial_publish(
    acks: &[PartitionAck],
    records: &[RecordPlace],
    err: BusServiceError,
) -> BusServiceError {
    let (uncertain, source) = match err {
        BusServiceError::PartialPublish {
            uncertain, source, ..
        } => (uncertain, *source),
        other => (Vec::new(), other),
    };
    if acks.is_empty()
        && !records
            .iter()
            .any(|fate| diverted_somewhere(fate) || *fate == RecordPlace::Duplicate)
        && (uncertain.is_empty() || write_may_have_landed(&source))
    {
        source
    } else {
        BusServiceError::PartialPublish {
            acked: acks.to_vec(),
            uncertain,
            records: records.to_vec(),
            source: Box::new(source),
        }
    }
}

/// The refusal at the root of `err`, without the partitions a
/// `PartialPublish` around it names.
fn root_cause(err: BusServiceError) -> BusServiceError {
    match err {
        BusServiceError::PartialPublish { source, .. } => root_cause(*source),
        other => other,
    }
}

/// What became of each of the `count` quarantine copies a dead-letter
/// publish that failed with `err` was writing, by position: written
/// (`Quarantined`), not written (`Dropped`) or not known (`Unknown`). The
/// dead-letter topic is never validated and has no idempotency key, so a
/// copy is never diverted again nor dropped as a duplicate; one that seems
/// to be is not known.
fn quarantine_copy_fates(err: &BusServiceError, count: usize) -> Vec<RecordPlace> {
    match err {
        BusServiceError::PartialPublish {
            acked,
            uncertain,
            records,
            ..
        } if records.len() == count => record_states(acked, uncertain, records)
            .into_iter()
            .map(|state| match state {
                RecordState::Stored => RecordPlace::Quarantined,
                RecordState::NotStored => RecordPlace::Dropped,
                RecordState::Uncertain | RecordState::Dlq | RecordState::Duplicate => {
                    RecordPlace::Unknown
                }
            })
            .collect(),
        // Some copies landed or may have, and which is not said.
        BusServiceError::PartialPublish { .. } => vec![RecordPlace::Unknown; count],
        e if write_may_have_landed(e) => vec![RecordPlace::Unknown; count],
        _ => vec![RecordPlace::Dropped; count],
    }
}

/// Whether a `dlq_retry` put the record back into its source topic: appended
/// now, or found already appended by an earlier attempt (`duplicate` - the
/// record's producer identity, `dlq::retry_producer_id`). A record the
/// topic's validation rejected again was sent back to the DLQ as a new
/// record instead (`schema_rejected`), which is not a retry that happened.
pub fn dlq_republished(result: &PublishResult) -> bool {
    result.accepted > 0 || result.duplicate
}

/// Whether a `dlq_retry` publish left the record somewhere: back in its
/// topic (`dlq_republished`) or in the DLQ again as a new record, WRITTEN
/// (`schema_rejected` counts only a quarantine copy that landed). Only then
/// is the original marked handled; anything else - the topic's idempotency
/// key dropped it, or its new quarantine copy failed to write - would lose
/// it.
fn dlq_retry_settled(result: &PublishResult) -> bool {
    dlq_republished(result) || result.schema_rejected > 0
}

/// How a topic's records are read through a rule: as text of one of the
/// payload formats, or - for a topic checked with an Avro, Protobuf or Thrift
/// pattern - re-encoded under a sub-schema (`binary_projection`).
enum ReadCodec {
    Text(payload_format::PayloadFormat),
    Binary(binary_projection::BinaryRead),
}

/// What `ReadProjection::resolve` needs to know of the topic whose records are
/// read: the two fields that decide what its messages are.
struct ReadTopicInfo {
    content_type: String,
    schema_id: Option<String>,
}

impl From<&topics::TopicConfig> for ReadTopicInfo {
    fn from(cfg: &topics::TopicConfig) -> ReadTopicInfo {
        ReadTopicInfo {
            content_type: cfg.content_type.clone(),
            schema_id: cfg.schema_id.clone(),
        }
    }
}

/// A reader's field-policy READ projection (`BusService::read_projection`),
/// resolved once per read and applied record by record.
struct ReadProjection {
    policy: field_policies::FieldPolicy,
    codec: ReadCodec,
    dlq: bool,
    /// The organization's key, resolved once when the policy hashes a field.
    hash_key: Option<Arc<field_hash_key::FieldHashKey>>,
}

impl ReadProjection {
    /// The reader's projection of `topic`, `None` when no rule restricts this
    /// reader (one indexed point lookup). A DLQ topic is created without its
    /// source's content type (`dlq_topic_options`), and its policy IS the
    /// source's (`field_policies::resolve`): the payload is read in the
    /// source's format, or an HL7 or XML record would be parsed as JSON and
    /// come back empty. `topic_info_of` names the topic whose format applies
    /// (the source for a DLQ topic). Its error text falls under the same rule
    /// (`dlq::hide_error_message`).
    #[allow(clippy::too_many_arguments)]
    fn resolve(
        db: &DbPool,
        hash_keys: &field_hash_key::FieldHashKeys,
        projector: &Arc<binary_projection::BinaryProjector>,
        instance_id: &str,
        org_id: &str,
        actor_kind: crate::auth::actor::ActorKind,
        actor: &str,
        topic: &str,
        topic_info_of: impl FnOnce(&str) -> Result<ReadTopicInfo, BusServiceError>,
    ) -> Result<Option<ReadProjection>, BusServiceError> {
        let Some(policy) = field_policies::resolve(
            db,
            instance_id,
            org_id,
            topic,
            field_policies::PolicySubject::Actor(actor_kind, actor),
            field_policies::Direction::Read,
        )?
        else {
            return Ok(None);
        };
        let dlq_source = topic.strip_prefix(dlq::DLQ_TOPIC_PREFIX);
        let info = topic_info_of(dlq_source.unwrap_or(topic))?;
        let hash_key = policy.hash_key(hash_keys, org_id);
        let codec = match field_policies::topic_kind(
            db,
            instance_id,
            org_id,
            &info.content_type,
            info.schema_id.as_deref(),
        )? {
            field_policies::TopicKind::Binary { subject, .. } => ReadCodec::Binary(
                binary_projection::BinaryRead::new(Arc::clone(projector), org_id, subject),
            ),
            field_policies::TopicKind::Text(format) => ReadCodec::Text(format),
            // A rule cannot be written for such a topic (`set_policy`); one
            // that is there anyway reads binary records as JSON, which fails
            // closed (nothing parses).
            field_policies::TopicKind::BinaryUnbound => {
                ReadCodec::Text(payload_format::PayloadFormat::Json)
            }
        };
        Ok(Some(ReadProjection {
            policy,
            codec,
            dlq: dlq_source.is_some(),
            hash_key,
        }))
    }

    fn apply(&self, rec: &mut FetchedRecordMeta) {
        match &self.codec {
            ReadCodec::Text(format) => {
                rec.payload = field_policies::project_read(
                    &self.policy,
                    *format,
                    &rec.payload,
                    self.hash_key.as_deref(),
                );
            }
            ReadCodec::Binary(binary) => {
                // Mask and hash replace text: a binary record shows a field
                // whole or not at all (a rule cannot carry them, and one that
                // does - a peer's - hides those fields).
                let visible: std::collections::BTreeSet<String> = self
                    .policy
                    .fields
                    .iter()
                    .filter(|f| {
                        !self.policy.masked_fields.contains(*f)
                            && !self.policy.hashed_fields.contains(*f)
                    })
                    .cloned()
                    .collect();
                let (payload, schema_id) = binary.project(&visible, rec.schema_id, &rec.payload);
                rec.payload = payload;
                rec.schema_id = schema_id;
            }
        }
        self.hide_error_text(rec);
    }

    /// The rule applied to one payload alone (a row of a message journal shown
    /// to a reader). A topic of binary messages has no text a rule could
    /// project: `None`.
    fn project_bytes(&self, payload: &Bytes) -> Option<Bytes> {
        match &self.codec {
            ReadCodec::Text(format) => Some(field_policies::project_read(
                &self.policy,
                *format,
                payload,
                self.hash_key.as_deref(),
            )),
            ReadCodec::Binary(_) => None,
        }
    }

    /// What the rule does to a record whose payload is not kept: its headers,
    /// and the id of the full pattern a binary record was written under (it
    /// names a schema the reader may not be allowed to know).
    fn apply_headers(&self, rec: &mut FetchedRecordMeta) {
        if matches!(self.codec, ReadCodec::Binary(_)) {
            rec.schema_id = 0;
        }
        self.hide_error_text(rec);
    }

    fn hide_error_text(&self, rec: &mut FetchedRecordMeta) {
        if self.dlq {
            dlq::hide_error_message(&mut rec.headers);
        }
    }
}

/// One engine record of `view` as the `FetchedRecordMeta` a stateless read
/// (`BusService::peek`, `BusService::peek_runs`) returns.
fn fetched_record(
    topic: &str,
    partition: u32,
    view: &tentaflow_bus::BatchView,
    rv: tentaflow_bus::RecordView,
) -> FetchedRecordMeta {
    FetchedRecordMeta {
        topic: topic.to_string(),
        partition,
        offset: view.header().base_offset + rv.offset_delta as u64,
        timestamp_ms: view.header().base_timestamp_ms + rv.ts_delta_ms as i64,
        key: rv.key,
        headers: rv.headers.into_iter().collect(),
        payload: rv.payload,
        schema_id: rv.schema_id,
    }
}

fn map_engine_error(err: tentaflow_bus::BusError, topic: &str, partition: u32) -> BusServiceError {
    match err {
        tentaflow_bus::BusError::PartitionDetached => BusServiceError::TopicNotFound {
            name: topic.to_string(),
        },
        tentaflow_bus::BusError::PartitionPoisoned => BusServiceError::PartitionPoisoned {
            topic: topic.to_string(),
            partition,
        },
        tentaflow_bus::BusError::Throttled { retry_after_ms, .. } => {
            BusServiceError::Throttled { retry_after_ms }
        }
        // A leader that is handing the partition over has closed its writes:
        // the write was refused before it landed, and the producer asks again
        // (the forwarding path retries a `NotLeader` that names no leader).
        tentaflow_bus::BusError::LeaderWritesClosed => BusServiceError::NotLeader {
            leader_node_id: None,
            leader_epoch: 0,
        },
        other => BusServiceError::Engine(other),
    }
}

/// M2 (PLAN-M2 §1e): translates a `PartitionRole` that is not `Leader` into
/// the `BusServiceError::NotLeader` a `publish`/`open_consumer`/`fetch`/
/// `commit`/`peek` call site returns. `Unavailable` also becomes `NotLeader`
/// (not `PartitionUnavailable`) here specifically because every caller of
/// this helper already knows a coordinator IS installed and has already
/// established this node is not currently allowed to lead - "no assignment
/// yet"/"fenced"/"no ISR" are all still "you are not talking to a leader",
/// which is the signal a producer/consumer needs to redirect itself;
/// `PartitionUnavailable` is reserved for `preflight`'s own richer errors
/// (`map_repl_error`), which run only on the publish path and only after
/// this same role check has already passed.
fn role_not_leader_error(role: PartitionRole) -> BusServiceError {
    match role {
        PartitionRole::Leader { .. } => {
            unreachable!("role_not_leader_error must only be called for a non-Leader role")
        }
        PartitionRole::Follower {
            leader_node_id,
            epoch,
        } => BusServiceError::NotLeader {
            leader_node_id: known_leader(leader_node_id),
            leader_epoch: epoch,
        },
        PartitionRole::Unavailable { .. } => BusServiceError::NotLeader {
            leader_node_id: None,
            leader_epoch: 0,
        },
    }
}

/// M2 (PLAN-M2 §1e): translates `ReplicationCoordinator::preflight`'s
/// narrower `ReplError` into the richer `BusServiceError` variant `publish`
/// actually returns. `NoAssignment`/`NotAReplica`/`EpochFenced` all mean
/// "this node cannot currently lead this partition" - re-queries `role()`
/// for the current leader (if the coordinator knows one) so the caller
/// gets a useful `leader_node_id` instead of a bare rejection, via the
/// SAME `role_not_leader_error` helper `check_leader_role` uses for the
/// consume path, so `publish` and `open_consumer`/`fetch`/`commit`/`peek`
/// report the identical `NotLeader` for the identical condition instead of
/// the asymmetry T1's finding (3) reported (`preflight` returns
/// `NoAssignment` for EVERY non-leader role - there is no dedicated "not a
/// replica"/"is a follower" `ReplError` variant - which this function used
/// to turn into `PartitionUnavailable` instead of `NotLeader`). A
/// coordinator that itself does not know the leader (mid-election) reports
/// `None`, exactly matching `NotLeader`'s own doc. `Internal` is the only
/// variant still mapped to `PartitionUnavailable`: a genuine coordinator-
/// side failure, not a role/assignment condition.
fn map_repl_error(
    coordinator: &Arc<dyn ReplicationCoordinator>,
    org: &str,
    topic: &str,
    partition: u32,
    err: ReplError,
) -> BusServiceError {
    match err {
        ReplError::NotEnoughReplicas { isr, required, .. } => {
            BusServiceError::NotEnoughReplicas { isr, required }
        }
        ReplError::Internal(_)
        | ReplError::TransferTargetBehind { .. }
        | ReplError::TransferBlocked { .. }
        | ReplError::TransferOutcomeUnknown { .. }
        | ReplError::TransferRefused { .. }
        | ReplError::NodeWithoutForwarding { .. }
        | ReplError::ReplicaPlanStale { .. }
        | ReplError::ReplicaRemovalUnsupported { .. }
        | ReplError::ReplicaAddTooMany { .. }
        | ReplError::ReplicaAddCopiesNotReady { .. }
        | ReplError::ReplicaAddNodeOutdated { .. }
        | ReplError::ReplicaAddUnconfirmed { .. } => BusServiceError::PartitionUnavailable {
            reason: err.to_string(),
        },
        ReplError::NoAssignment { .. }
        | ReplError::NotAReplica { .. }
        | ReplError::NotPartitionLeader { .. }
        | ReplError::EpochFenced { .. } => match coordinator.role(org, topic, partition) {
            PartitionRole::Leader { epoch } => {
                // Raced: the coordinator says Leader now even though
                // `preflight` just refused - report our own last-known
                // epoch rather than fabricate a peer node id.
                BusServiceError::NotLeader {
                    leader_node_id: None,
                    leader_epoch: epoch,
                }
            }
            other => role_not_leader_error(other),
        },
    }
}

/// Who decides this node's role for a partition (`BusService::replication`).
#[derive(Clone)]
pub(crate) enum ReplicationState {
    /// No mesh is configured on this node: every partition it holds is led
    /// here, alone (RF=1, M1's path).
    Alone,
    /// A mesh is configured and its coordinator is not installed yet: at boot
    /// the engines start before the mesh (`bootstrap.rs`). The copies on this
    /// disk may be replicas of partitions another node leads, so nothing is
    /// appended to, read from or committed on them until the coordinator says
    /// what this node is. Served as a single node instead, a write lands as a
    /// record no leader wrote, stamped with the epoch the copy last followed,
    /// and its own append moves the committed offset (`HwTracking::FollowLeo`,
    /// the open default) to the new log end: the replica then refuses the
    /// leader's `Truncate` for good, or, where the leader's log is longer,
    /// keeps the foreign record beside the leader's chain without anyone
    /// noticing.
    Awaiting,
    Installed(Arc<dyn ReplicationCoordinator>),
}

impl ReplicationState {
    fn coordinator(&self) -> Option<&Arc<dyn ReplicationCoordinator>> {
        match self {
            Self::Installed(coordinator) => Some(coordinator),
            Self::Alone | Self::Awaiting => None,
        }
    }
}

/// The refusal while the coordinator is not installed: retryable, no leader
/// known yet - what a partition mid-election answers.
fn awaiting_replication_error() -> BusServiceError {
    BusServiceError::NotLeader {
        leader_node_id: None,
        leader_epoch: 0,
    }
}

/// M2 (PLAN-M2 §1e): consumption is leader-only - `open_consumer`/`fetch`/
/// `commit` (and every state-changing admin call) refuse with `NotLeader`
/// when a coordinator is installed and this node's `role()` for `(org, topic,
/// partition)` is not `Leader`. The read-only views (`peek`, `group_lag`)
/// use `check_readable_role` instead. A free function, not a method, so both
/// `BusService` (`open_consumer`) and `ConsumerHandle` (`fetch`, `commit`) - two
/// different `self` types with no relationship to each other - share the
/// exact same check. `Alone` is always `Ok(())`: RF=1's consume path is
/// unaffected; `Awaiting` refuses everything.
fn check_leader_role(
    replication: &ReplicationState,
    org: &str,
    topic: &str,
    partition: u32,
) -> Result<(), BusServiceError> {
    let coordinator = match replication {
        ReplicationState::Alone => return Ok(()),
        ReplicationState::Awaiting => return Err(awaiting_replication_error()),
        ReplicationState::Installed(coordinator) => coordinator,
    };
    match coordinator.role(org, topic, partition) {
        PartitionRole::Leader { .. } => Ok(()),
        other => Err(role_not_leader_error(other)),
    }
}

/// A leader id the coordinator reports as an empty string means "no leader
/// known" (a stale ex-leader that stepped down), not a node called "".
fn known_leader(leader_node_id: String) -> Option<String> {
    (!leader_node_id.is_empty()).then_some(leader_node_id)
}

/// The node leading most of the partitions `roles` describe that this node
/// does not lead (a follower names its leader); the smallest id on a tie.
fn majority_leader(roles: impl IntoIterator<Item = PartitionRole>) -> Option<String> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for role in roles {
        if let PartitionRole::Follower { leader_node_id, .. } = role {
            if let Some(leader) = known_leader(leader_node_id) {
                *counts.entry(leader).or_default() += 1;
            }
        }
    }
    // `BTreeMap` iterates by id, and `max_by_key` keeps the last of equal
    // keys, so the count is reversed in favour of the smaller id.
    counts
        .into_iter()
        .rev()
        .max_by_key(|(_, count)| *count)
        .map(|(leader, _)| leader)
}

/// Who answers a read-only view of a partition from this node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadServedBy {
    /// This node leads the partition (or serves it alone, with no mesh).
    Leader,
    /// This node holds a replica; what it shows is bounded by its own high
    /// watermark and can trail the leader.
    Replica,
}

/// TB-04 K7: the role rule of the read-only views (`peek`, `peek_runs`,
/// `group_lag`, lag sampling). A replica serves them too, because its local
/// high watermark is the leader's committed one (`follower.rs` applies the
/// `hw` of every batch and heartbeat, `Manual` tracking, never past the local
/// log end) and its group offsets arrive through `ReplOffsets`. Anything that
/// changes state keeps `check_leader_role`. A node with no replica of the
/// partition still answers `NotLeader`, and so does a follower that names no
/// leader (a stale ex-leader), whose log may be a branch nobody else holds.
///
/// A replica authorizes and projects with ITS copy of the ledger: topic ACLs
/// and field policies are as fresh as that copy, so a right revoked on the
/// leader can still read here until the change reaches this node.
fn check_readable_role(
    replication: &ReplicationState,
    org: &str,
    topic: &str,
    partition: u32,
) -> Result<ReadServedBy, BusServiceError> {
    let coordinator = match replication {
        ReplicationState::Alone => return Ok(ReadServedBy::Leader),
        ReplicationState::Awaiting => return Err(awaiting_replication_error()),
        ReplicationState::Installed(coordinator) => coordinator,
    };
    match coordinator.role(org, topic, partition) {
        PartitionRole::Leader { .. } => Ok(ReadServedBy::Leader),
        PartitionRole::Follower { leader_node_id, .. } if !leader_node_id.is_empty() => {
            Ok(ReadServedBy::Replica)
        }
        other => Err(role_not_leader_error(other)),
    }
}

/// The offset a read stops at. A leader shows what its high watermark
/// covers. A replica shows less: under `acks=leader` (and at RF=2) the
/// leader's watermark runs ahead of any majority, while a replica can be cut
/// back to its `committed_offset` (`kept_end_in`), so only what is below that is
/// certain to survive a failover.
fn served_by_of(replica: bool) -> ReadServedBy {
    if replica {
        ReadServedBy::Replica
    } else {
        ReadServedBy::Leader
    }
}

/// How far before a route's creation time a new group looks for its first
/// record. The time comes from the node that took the request and the record
/// times from the nodes that published, so a publisher whose clock is behind
/// would otherwise lose its first seconds for good; a few seconds of records
/// read twice (a duplicate) is the better mistake.
pub const NEW_ROUTE_SKEW_MS: i64 = 5_000;

/// Start offsets already looked up for groups that never committed, by
/// `(org, topic, partition, from_ms)`. Only a found offset is kept (it does
/// not move once found); "nothing at or after" is asked again.
pub type NewGroupStarts = HashMap<(String, String, u32, i64), u64>;

/// Where a group that has never committed on a partition starts reading: the
/// first batch whose base timestamp is at or after `created_at_ms` minus
/// `NEW_ROUTE_SKEW_MS`, or the end of the log when the route has no time or
/// no batch qualifies. Never the earliest offset. The time is the batch's, so
/// a batch that began before the moment but holds newer records is read only
/// if it began within the skew margin.
fn first_offset_of_new_group(
    reader: &tentaflow_bus::PartitionReader,
    created_at_ms: Option<i64>,
    org_id: &str,
    topic: &str,
    partition: u32,
    cache: Option<&mut NewGroupStarts>,
) -> Result<u64, BusServiceError> {
    let Some(created_ms) = created_at_ms else {
        return Ok(reader.high_watermark());
    };
    let from_ms = created_ms.saturating_sub(NEW_ROUTE_SKEW_MS);
    let key = (org_id.to_string(), topic.to_string(), partition, from_ms);
    if let Some(found) = cache.as_ref().and_then(|c| c.get(&key)) {
        return Ok(*found);
    }
    match reader
        .offset_for_timestamp(from_ms)
        .map_err(|e| map_engine_error(e, topic, partition))?
    {
        Some(offset) => {
            if let Some(cache) = cache {
                cache.insert(key, offset);
            }
            Ok(offset)
        }
        None => Ok(reader.high_watermark()),
    }
}

fn read_bound(
    part: &tentaflow_bus::Partition,
    reader: &tentaflow_bus::PartitionReader,
    served_by: ReadServedBy,
) -> u64 {
    let hw = reader.high_watermark();
    match served_by {
        ReadServedBy::Leader => hw,
        ReadServedBy::Replica => hw.min(part.committed_offset()),
    }
}

/// Runs a read, and on a replica reruns it once when the log was cut back
/// while it ran (a page must not mix records from before and after a
/// truncation); a second cut refuses the read.
fn read_stable<T>(
    part: &tentaflow_bus::Partition,
    served_by: ReadServedBy,
    mut read: impl FnMut() -> Result<T, BusServiceError>,
) -> Result<T, BusServiceError> {
    if served_by == ReadServedBy::Leader {
        return read();
    }
    for _ in 0..2 {
        let cuts = part.truncation_count();
        let out = read();
        if part.truncation_count() == cuts {
            return out;
        }
    }
    Err(BusServiceError::PartitionUnavailable {
        reason: "the replica was cut back while it was read; try again".to_string(),
    })
}

/// Validates a consumer group name against the same charset PLAN §7.1 uses
/// for topic names - the group name flows straight into a fjall key
/// and a `bus_groups` PK, so it needs the same "no path-unsafe or control
/// characters" guarantee a topic name gets, not a bespoke second regex.
/// Re-wraps `InvalidTopicName` as `InvalidArgument` so the error message
/// talks about a group, not a topic.
///
/// A general API key consumes under groups of its own
/// (`API_KEY_GROUP_PREFIX`): `k:<key uid>` or `k:<key uid>.<name>`. The `:`
/// lies outside the ordinary charset, so no ordinary group can take that
/// shape; who may consume under it is the authorizer's decision
/// (`services::bus_authorizer::api_key_owns_group`).
fn validate_group_name(group: &str) -> Result<(), BusServiceError> {
    let invalid = |reason: &str| {
        BusServiceError::InvalidArgument(format!("invalid group name '{group}': {reason}"))
    };
    if let Some(rest) = group.strip_prefix(API_KEY_GROUP_PREFIX) {
        let (uid, name) = match rest.split_once('.') {
            Some((uid, name)) => (uid, Some(name)),
            None => (rest, None),
        };
        let canonical_uuid =
            uuid::Uuid::parse_str(uid).is_ok_and(|u| u.hyphenated().to_string() == uid);
        if !canonical_uuid {
            return Err(invalid(
                "an API key group names the key by its lowercase uid",
            ));
        }
        return match name {
            None => Ok(()),
            Some(name) => topics::validate_user_topic_name(name).map_err(|e| match e {
                BusServiceError::InvalidTopicName { reason, .. } => invalid(reason),
                other => other,
            }),
        };
    }
    topics::validate_user_topic_name(group).map_err(|e| match e {
        BusServiceError::InvalidTopicName { name, reason } => {
            BusServiceError::InvalidArgument(format!("invalid group name '{name}': {reason}"))
        }
        other => other,
    })
}

/// Prefix of the consumer groups a general API key consumes under
/// (`validate_group_name`).
pub const API_KEY_GROUP_PREFIX: &str = "k:";

// ---- Publish/consume data types (PLAN §6.1) ----------------------------

#[derive(Debug, Clone)]
pub struct PublishRecord {
    pub key: Option<Bytes>,
    pub headers: Vec<(String, Bytes)>,
    pub payload: Bytes,
    pub timestamp_ms: i64,
    pub schema_id: u32,
    /// The record's number in its source stream (a bridge's source offset),
    /// for exact per-record deduplication (PLAN-M5 18.5, variant B). Honored
    /// only together with `PublishBatch::producer`: a partition group then
    /// drops every record numbered at or below the mark the stream already
    /// has there. `None`: the record is written unconditionally.
    pub seq: Option<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct PublishBatch {
    /// Explicit target partition: forces the WHOLE batch onto one
    /// partition, for callers that need strict ordering across every
    /// record. `None` routes each record INDEPENDENTLY: a keyed record hashes to its own partition (see
    /// `partition_for_key`), a keyless one is round-robined.
    pub partition: Option<u32>,
    pub producer: Option<producer::ProducerIdentity>,
    pub records: Vec<PublishRecord>,
}

/// Evaluates a topic's `idempotency_key` CEL expression (PLAN §3.1 layer 2,
/// `idempotency-key-cel`, SUM/tentabus/DECYZJE-2026-09-22.md) against one
/// record, returning the canonical dedup-key bytes fed into
/// `dedup::MmapDedupStore`. This is the real integration the placeholder
/// `publish` code used to substitute `r.key` bytes for (see the removed
/// SCOPE NOTE this replaces) - `topics::reject_idempotency_key` only
/// validates the expression's CEL SYNTAX at bind time; every runtime
/// outcome (a field the expression references being absent from a given
/// record, a non-scalar result) is necessarily decided per record, here.
///
/// Scope: `payload` is the record body, bound as `FlowValue::Json` when it
/// parses as JSON (so `payload.patient_id` addresses a field directly) or
/// as `FlowValue::Text` otherwise (lossy UTF-8) - the expression still has
/// something to evaluate against rather than failing before it even runs.
/// `key` (the record's own routing key as a UTF-8 string, or CEL `null`
/// when absent) and `headers` (a map of header name to UTF-8 value) are
/// bound alongside it as top-level extras - an operator who already
/// partitions by a routing key can write `idempotency_key = "key"` and get
/// the OLD M1 placeholder behaviour back, now for real instead of by
/// accident (see `bus/mod.rs`'s dedup tests, which do exactly this).
///
/// The computed value must be a JSON string or number to be usable as a key
/// - `null`, `bool`, an object, an array, or an evaluation failure (an
/// undeclared reference, a type error, a timeout) all report
/// `BusServiceError::DedupKeyRequired`: none of those give this record a
/// usable identity for dedup, the same outcome a genuinely keyless record
/// produced under the old placeholder. A field the payload does not have is
/// such a failure too (`expr::evaluate`), so malformed records never share
/// one key and disappear as each other's duplicates.
fn compute_idempotency_dedup_key(
    expr_text: &str,
    r: &PublishRecord,
    topic: &str,
) -> Result<Bytes, BusServiceError> {
    let payload_value = serde_json::from_slice::<serde_json::Value>(&r.payload)
        .map(FlowValue::Json)
        .unwrap_or_else(|_| FlowValue::Text(String::from_utf8_lossy(&r.payload).into_owned()));
    let key_extra = match &r.key {
        Some(k) => serde_json::Value::String(String::from_utf8_lossy(k).into_owned()),
        None => serde_json::Value::Null,
    };
    let headers_extra = serde_json::Value::Object(
        r.headers
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    serde_json::Value::String(String::from_utf8_lossy(v).into_owned()),
                )
            })
            .collect(),
    );
    let vars = std::collections::BTreeMap::new();
    let artifacts = std::collections::HashMap::new();
    let meta = std::collections::BTreeMap::new();
    let extras: [(&str, serde_json::Value); 2] = [("key", key_extra), ("headers", headers_extra)];
    let scope = expr::ExprScope {
        vars: &vars,
        payload: &payload_value,
        artifacts: &artifacts,
        meta: &meta,
        extras: &extras,
    };
    let dedup_key_required = || BusServiceError::DedupKeyRequired {
        topic: topic.to_string(),
    };
    let result = expr::evaluate(expr_text, &scope, None).map_err(|_| dedup_key_required())?;
    match result {
        serde_json::Value::String(s) => Ok(Bytes::from(s.into_bytes())),
        serde_json::Value::Number(n) => Ok(Bytes::from(n.to_string().into_bytes())),
        // A bool tells two records apart at best: not an identity.
        _ => Err(dedup_key_required()),
    }
}

/// Per-partition outcome of a `publish` call - one entry per distinct
/// partition that any record in the batch landed on or replayed against
/// (partitioning is per record, not per whole batch, so a single `publish` call can touch more than one partition).
#[derive(Debug, Clone, Copy)]
pub struct PartitionAck {
    pub partition: u32,
    /// First offset of the sub-batch appended to this partition, OR - when
    /// every record routed here was a producer-sequence replay
    /// (`accepted == 0`) - the LAST offset `producer_seq` has on record for
    /// this (org, topic, partition, producer). The store only
    /// remembers the single most recent `(seq, offset)` pair (PLAN §3.1:
    /// "ostatni przyjęty seq"), so on an out-of-order replay this is not
    /// necessarily the offset of the exact stale batch being replayed -
    /// only a well-behaved producer retrying its most recent unacked batch
    /// gets a reliable offset here.
    pub base_offset: u64,
    /// Records actually appended to this partition (0 for a pure replay).
    pub accepted: u32,
}

/// What became of one record of a `publish` call, by its position in the
/// call (`PublishResult::records`, `BusServiceError::PartialPublish`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordPlace {
    /// Routed to this partition of the topic: stored once the partition is
    /// acknowledged, in doubt while it is uncertain, not written otherwise.
    Partition(u32),
    /// Diverted by the topic's schema validation, with its quarantine copy
    /// written to the dead-letter topic. It never goes to the topic itself,
    /// and sending it again writes a second copy.
    Quarantined,
    /// Diverted by the topic's schema validation, with its quarantine copy
    /// not written (`PublishResult::schema_dropped`): stored nowhere.
    Dropped,
    /// Not known: diverted with a quarantine copy that may or may not have
    /// been written, or handed to a leader that does not say what became of
    /// its records although it may have diverted some.
    Unknown,
    /// Dropped by the topic's idempotency key (`dedup.rs`): its key is
    /// already in the dedup store, or an earlier record of the same call
    /// carries it and stands for it. Not written by this call, and never to
    /// be sent again: on a topic whose partitions have several leaders a
    /// resend can land at one whose store does not know the key and be
    /// stored a second time.
    Duplicate,
}

/// The state a client is told of one record of a partly applied publish
/// (`record_states`), derived from its `RecordPlace` and the partitions that
/// were acknowledged or are in doubt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordState {
    /// In the topic, confirmed as its `acks` requires.
    Stored,
    /// Written nowhere: it may be sent again.
    NotStored,
    /// Maybe written, maybe not: sending it again may store it twice.
    Uncertain,
    /// Its quarantine copy is in the dead-letter topic.
    Dlq,
    /// Dropped as a duplicate of a record already stored or of an earlier
    /// record of the same call, which has its own state: never sent again.
    Duplicate,
}

impl RecordState {
    pub fn as_str(self) -> &'static str {
        match self {
            RecordState::Stored => "stored",
            RecordState::NotStored => "not_stored",
            RecordState::Uncertain => "uncertain",
            RecordState::Dlq => "dlq",
            RecordState::Duplicate => "duplicate",
        }
    }
}

/// The state of each record of a partly applied publish. A partition both
/// acknowledged and uncertain counts as uncertain: a record is never called
/// stored on a guess.
pub fn record_states(
    acked: &[PartitionAck],
    uncertain: &[u32],
    records: &[RecordPlace],
) -> Vec<RecordState> {
    records
        .iter()
        .map(|fate| match *fate {
            RecordPlace::Partition(p) if uncertain.contains(&p) => RecordState::Uncertain,
            RecordPlace::Partition(p) if acked.iter().any(|a| a.partition == p) => {
                RecordState::Stored
            }
            RecordPlace::Partition(_) | RecordPlace::Dropped => RecordState::NotStored,
            RecordPlace::Quarantined => RecordState::Dlq,
            RecordPlace::Unknown => RecordState::Uncertain,
            RecordPlace::Duplicate => RecordState::Duplicate,
        })
        .collect()
}

/// Whether a record of this fate was written somewhere, or may have been,
/// outside the source topic: a call holding one must never be repeated
/// whole, even with nothing acknowledged in the topic.
fn diverted_somewhere(fate: &RecordPlace) -> bool {
    matches!(fate, RecordPlace::Quarantined | RecordPlace::Unknown)
}

/// Result of a `publish` call (PLAN §6.1).
///
/// A batch can span more than one partition (per-record routing, decision
/// 8) and each resulting partition group is appended/replay-checked
/// independently - there is no cross-partition atomicity, matching Kafka's
/// own per-partition produce semantics: if one group's append fails, the
/// caller gets an `Err` for the whole call, but earlier groups in the same
/// call may already have landed durably (see `BusServiceError::
/// PartialPublish`).
///
/// A retry is idempotent ONLY when the caller supplies a producer identity
/// (`PublishBatch::producer`, layer 1: `producer_seq` recognizes an
/// already-recorded `(seq, offset)` and reports `CheckOutcome::Duplicate`
/// instead of re-appending) OR the topic has `idempotency_key`/dedup
/// enabled (layer 2: `dedup_store` recognizes an already-committed key).
/// WITHOUT either of those - the default for a fresh topic and a caller
/// that never sets `producer` - a retry after any failure (including a
/// `PartialPublish`) blindly re-appends every record the caller resends,
/// producing DUPLICATES in the log, not idempotent no-ops. In that default
/// configuration, `PartialPublish.acked`, `uncertain` and `records` are the
/// ONLY source of truth for "what already landed"; they must be inspected
/// before deciding what (if anything) is safe to resend. Neither layer covers
/// an `uncertain` partition: its keys and sequence are recorded only once its
/// replicas confirmed the write.
#[derive(Debug, Clone)]
pub struct PublishResult {
    /// `true` only when the ENTIRE request was a producer-sequence replay
    /// (PLAN §3.1 layer 1) - nothing new was appended to ANY partition. A
    /// batch that is fresh on some partitions and a replay on others
    /// reports `false` here; inspect `partitions` for the per-partition
    /// breakdown. Never set by per-record idempotency-key dedup (layer 2)
    /// - see `deduplicated` for that.
    pub duplicate: bool,
    /// Total records actually appended to the log, summed across every
    /// partition this batch touched.
    pub accepted: u32,
    /// Total records dropped by per-record idempotency-key dedup (layer 2,
    /// `dedup.rs`). A batch that is entirely deduplicated has
    /// `accepted == 0` and an empty `partitions` - unlike M1's initial
    /// version, there is no "borrowed" `log_end_offset` to report for a
    /// record that was never appended anywhere.
    pub deduplicated: u32,
    /// One entry per distinct partition that received or replayed at least
    /// one record. Empty iff every record in the batch was deduplicated by
    /// layer 2.
    pub partitions: Vec<PartitionAck>,
    /// PLAN-F3 §4.5: records diverted to `__dlq.<topic>` by
    /// `validation = dlq` schema enforcement and written there - 0 for
    /// `off`/`warn` (a `warn` violation is counted in
    /// `schema_violations_total`, not here: it was still ACCEPTED). A
    /// violation whose quarantine write failed is dropped, not diverted: it
    /// is counted in `schema_dropped` (and `schema_dlq_write_failures_total`,
    /// and audited), not here. A batch that was entirely diverted returns
    /// `Ok(PublishResult { accepted: 0, schema_rejected: N, .. })`, not an
    /// error - quarantine is a per-record data-quality decision, never a
    /// whole-batch rejection (unlike a field-policy violation).
    pub schema_rejected: u32,
    /// Records of `validation = dlq` that failed validation AND whose
    /// quarantine copy could not be written: neither appended nor in the
    /// DLQ - lost. Reported so no caller mistakes a lost record for one
    /// that landed somewhere.
    pub schema_dropped: u32,
    /// Records of a per-record producer stream (`PublishRecord::seq`) that
    /// were dropped because the stream has a newer epoch on their partition:
    /// a stale writer after a deliberate move of the source position. Neither
    /// written nor dead-lettered, and not an error, so the caller
    /// acknowledges them to its source.
    pub fenced: u32,
    /// What became of each record of the call, by its position in it: the
    /// partition it was routed to, its quarantine, or its drop as a
    /// duplicate. A leader that took a forwarded call reports the diverted
    /// and the duplicate ones to the node that forwarded it, which may still
    /// fail the call and must then say where they went.
    pub records: Vec<RecordPlace>,
}

impl PublishResult {
    /// Ergonomic accessor for the common case (explicit `partition:
    /// Some(p)`, or a batch whose keys all hashed to the same partition):
    /// `Some` iff exactly one partition is present in `partitions`. Returns
    /// `None` both when the batch spread across multiple partitions (read
    /// `partitions` directly) and when it was entirely deduplicated.
    pub fn single_partition(&self) -> Option<PartitionAck> {
        match self.partitions.as_slice() {
            [only] => Some(*only),
            _ => None,
        }
    }
}

/// What `BusService::publish_each_quarantining` did with one record.
#[derive(Debug, Clone)]
pub enum RecordFate {
    /// Appended (or already there as a duplicate): safe to acknowledge.
    Accepted,
    /// Refused by the topic and written to `__dlq.<topic>`: safe to acknowledge.
    Quarantined,
    /// Refused by the topic and dropped by the route's choice: safe to acknowledge.
    Dropped,
    /// Not written; the source must not be told it was.
    Failed(Arc<BusServiceError>),
    /// Not tried because an earlier record failed.
    NotAttempted,
}

impl RecordFate {
    fn failed(error: BusServiceError) -> Self {
        RecordFate::Failed(Arc::new(error))
    }

    /// Whether the source may be told this record is handled.
    pub fn is_resolved(&self) -> bool {
        matches!(
            self,
            RecordFate::Accepted | RecordFate::Quarantined | RecordFate::Dropped
        )
    }
}

/// What `BusService::publish_each_quarantining` did with a run of records.
#[derive(Debug, Clone)]
pub struct BridgeWrite {
    /// One fate per record, in order.
    pub fates: Vec<RecordFate>,
    /// How many of the `Accepted` records were not written because their
    /// source stream has a newer epoch (`PublishResult::fenced`). They are
    /// safe to acknowledge; the route counts them apart from the written.
    pub fenced: u32,
    /// How many of the `Accepted` records were not written because the topic
    /// already had them (`PublishResult::deduplicated`: a replayed source
    /// number or a repeated dedup key). Counted apart from the written.
    pub deduplicated: u32,
}

/// The records of one source stream, of one epoch, in a batch for
/// `BusService::publish_lanes_whole`.
#[derive(Debug, Clone)]
pub struct StreamRun {
    pub records: Vec<PublishRecord>,
    /// The stream the records' `seq` numbers belong to (`None`: unnumbered).
    pub producer: Option<producer::ProducerIdentity>,
}

/// What `BusService::publish_lanes_whole` made of one run.
#[derive(Debug)]
pub enum LaneOutcome {
    /// Every record is in the topic or was skipped by the stream's marks.
    Written { fenced: u32, deduplicated: u32 },
    /// The topic refused a record of the run before it wrote anything: the
    /// run is handed back to be walked record by record.
    Refused(Vec<PublishRecord>),
    /// The write failed; part of it may be written and marked.
    Failed(BusServiceError),
    /// An earlier run of the lane did not finish, so this one was not tried;
    /// its records come back.
    NotAttempted(Vec<PublishRecord>),
}

/// The most threads, beyond the callers' own, that all calls of
/// `publish_lanes_whole` in the process use at one time.
const MAX_LANE_THREADS: usize = 8;

/// Threads of `publish_lanes_whole` that run now. A call gets what is free
/// and does the rest of its lanes on its own thread, so a busy process never
/// waits for a thread and never spawns more than the cap.
static LANE_THREADS: AtomicUsize = AtomicUsize::new(0);

struct LaneThreads(usize);

impl LaneThreads {
    /// Gives back the threads that could not be started.
    fn keep(&mut self, started: usize) {
        LANE_THREADS.fetch_sub(self.0 - started, Ordering::AcqRel);
        self.0 = started;
    }

    fn take(wanted: usize) -> Self {
        let mut taken = 0;
        let _ = LANE_THREADS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |busy| {
            taken = wanted.min(MAX_LANE_THREADS.saturating_sub(busy));
            Some(busy + taken)
        });
        Self(taken)
    }
}

impl Drop for LaneThreads {
    fn drop(&mut self) {
        LANE_THREADS.fetch_sub(self.0, Ordering::AcqRel);
    }
}

/// What a bridge does with a message of an external system the topic refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectMode {
    Quarantine,
    Drop,
}

/// The stable code of a refusal `is_record_refusal` accepts.
fn refusal_code(error: &BusServiceError) -> &'static str {
    match error {
        BusServiceError::FieldNotAllowed { .. }
        | BusServiceError::RequiredFieldMissing { .. }
        | BusServiceError::FieldPolicyPayloadMalformed { .. } => "field_policy",
        BusServiceError::PayloadTooLarge { .. } => "payload_too_large",
        BusServiceError::DedupKeyRequired { .. } => "dedup_key_required",
        _ => "rejected",
    }
}

/// The refusals that belong to one record rather than to the batch or the
/// node: a field-policy rule, size, a missing dedup key.
fn is_record_refusal(error: &BusServiceError) -> bool {
    matches!(
        error,
        BusServiceError::FieldNotAllowed { .. }
            | BusServiceError::RequiredFieldMissing { .. }
            | BusServiceError::FieldPolicyPayloadMalformed { .. }
            | BusServiceError::PayloadTooLarge { .. }
            | BusServiceError::DedupKeyRequired { .. }
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TopicPartition {
    pub topic: String,
    pub partition: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct ConsumerConfig {
    pub commit_mode: groups::CommitMode,
}

#[derive(Debug, Clone)]
pub struct FetchedRecordMeta {
    pub topic: String,
    pub partition: u32,
    pub offset: u64,
    pub timestamp_ms: i64,
    pub key: Option<Bytes>,
    /// Header keys stay raw `Bytes` (never validated/decoded as UTF-8) to
    /// avoid an allocating `String::from_utf8_lossy(..).into_owned()` per
    /// header per record on `fetch`'s hot path - the engine's own
    /// `HeaderPair` is already `(Bytes, Bytes)`, so this is a plain clone
    /// of what `tentaflow_bus` hands back, not a new allocation. A caller
    /// that wants a `&str` key can call `std::str::from_utf8`/
    /// `String::from_utf8_lossy` itself, paying that cost only where it
    /// actually needs the string.
    pub headers: Vec<(Bytes, Bytes)>,
    pub payload: Bytes,
    pub schema_id: u32,
}

/// `BusService::preview_binary_record`'s answer.
#[derive(Debug, Clone)]
pub struct BinaryPreview {
    pub payload: Bytes,
    /// Id of the schema the payload is written under; `0` with an empty
    /// payload = the record could not be projected.
    pub schema_id: u32,
    /// The fields the record sets, with whether the preview shows each.
    pub fields: Vec<(String, bool)>,
    /// The record sets a field the CALLER's own read rule withholds, so
    /// `fields` leaves it out. Independent of the subject's rule: it holds
    /// even when subject and caller see exactly the same fields.
    pub caller_withheld: bool,
}

/// `BusService::schema_for_reader`'s answer.
#[derive(Debug, Clone)]
pub struct ReaderSchema {
    pub subject: String,
    pub schema_type: schema_registry::SchemaType,
    /// The version the record was written under (for a sub-schema: the
    /// version it was derived from).
    pub version: u32,
    /// The id the record carries and this schema answers to.
    pub schema_ref_id: u32,
    /// `true` when `schema_text` is the sub-schema of a reader whose rule
    /// hides fields, not a registered version.
    pub derived: bool,
    pub schema_text: String,
}

#[derive(Debug, Clone, Default)]
pub struct FetchedBatch {
    pub records: Vec<FetchedRecordMeta>,
    /// Only for a journal read (`JournalRead`): the size of every record's
    /// payload as it was written, in the order of `records`, also when the
    /// payload itself was left out or projected. Empty for any other read.
    pub payload_sizes: Vec<u32>,
    /// Only for `JournalRead::ContentFull`: the topics of this batch whose
    /// payload left the bus with nothing hidden, masked or hashed.
    pub unconcealed_topics: HashSet<String>,
}

/// How a message journal reads a topic (PLAN-TB05-STATYSTYKI-DZIENNIK 3.9 and
/// 3.13). In both modes the key of a record leaves the bus only as its keyed
/// hash (`ConsumerHandle::fetch_up_to`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalRead {
    /// Metadata only: the payload is cut off here, at the bus, together with
    /// the headers that are not `tf.*` (only their sizes are kept). Nothing of
    /// the content leaves the bus, so no read rule of the key is needed (and a
    /// topic whose other readers have rules does not refuse the key:
    /// `KeyNeedsTopicWideRule` is about content, and there is none).
    Metadata,
    /// The payload as the read rule of the key shows it (hidden, masked or
    /// hashed fields). The read is refused when the key has no rule on the
    /// topic: content is never journaled unprojected. The headers that are not
    /// `tf.*` are cut off as in the metadata mode (a rule covers the payload
    /// only). The rule must also hide, mask or hash at least one field
    /// (`field_policies::conceals_anything`): a rule that shows everything lets
    /// the full content through, which only `ContentFull` may do. A topic of
    /// binary messages has no readable content here: the payload is left out
    /// (`omitted_binary`) and only its size stays.
    Content,
    /// The administrator confirmed "store the full content" for the route
    /// (decision 12): the rule of the key, when there is one, still applies and
    /// still needs no concealing field; a topic without any rule is read as it
    /// is. A key that is refused for the topic (`KeyNeedsTopicWideRule`) stays
    /// refused, and binary topics are left out as in `Content`.
    ContentFull,
}

/// Where `BusService::read_bridge_cursor` starts reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeLogFrom {
    /// The newest `n` records.
    Last(usize),
    /// The records at and after this offset.
    Offset(u64),
    /// The `count` records before offset `end`: the next older page of a scan
    /// backwards.
    Before { end: u64, count: usize },
}

/// What `BusService::read_bridge_cursor` read: the records of the asked
/// range (oldest first), and where the retained part of the topic begins and
/// ends.
#[derive(Debug, Clone, Default)]
pub struct BridgeLogWindow {
    pub records: Vec<FetchedRecordMeta>,
    pub earliest_offset: u64,
    pub high_watermark: u64,
    /// The incarnation of the topic the window was read from
    /// (`TopicConfig::generation`): a topic made again has another.
    pub generation: u64,
    /// When that incarnation was made (ms).
    pub created_at_ms: i64,
}

/// Result of `BusService::peek` - a stateless, one-shot read for a UI
/// preview (message browser, DLQ list), never a real consumer session:
/// unlike `ConsumerHandle::fetch`, nothing here is backed by a `bus_groups`
/// row, a committed offset, or any other durable state. `high_watermark`/
/// `earliest_offset` are read from the SAME partition snapshot `records`
/// came from, so a caller can render "N of M" / detect a retention gap
/// without a second round trip.
#[derive(Debug, Clone, Default)]
pub struct PeekResult {
    pub records: Vec<FetchedRecordMeta>,
    pub high_watermark: u64,
    pub earliest_offset: u64,
    /// `Some` only for a correlation-filtered read (`peek_filtered`): the
    /// offset after the last record EXAMINED, which is where the next page
    /// resumes. The scan is bounded, so it can end well before the page is
    /// full or the partition is exhausted.
    pub next_offset: Option<u64>,
    /// The partition was read on a replica that does not lead it: `records`
    /// and `high_watermark` are that replica's, and can trail the leader.
    pub from_replica: bool,
}

/// A correlation-filtered read examines at most this many records per
/// request (all partitions together).
pub const PEEK_FILTER_SCAN_MAX_RECORDS: usize = 10_000;

/// A correlation-filtered read examines at most this many bytes of record
/// payload and headers per request (all partitions together).
pub const PEEK_FILTER_SCAN_MAX_BYTES: usize = 8 * 1024 * 1024;

/// What is left of a correlation-filtered read's scan allowance. One budget
/// is shared by every partition a request walks, so a topic with many
/// partitions cannot multiply the work a single request may cause.
#[derive(Debug, Clone, Copy)]
pub struct ScanBudget {
    pub records: usize,
    pub bytes: usize,
}

impl Default for ScanBudget {
    fn default() -> Self {
        Self {
            records: PEEK_FILTER_SCAN_MAX_RECORDS,
            bytes: PEEK_FILTER_SCAN_MAX_BYTES,
        }
    }
}

impl ScanBudget {
    pub fn is_spent(&self) -> bool {
        self.records == 0 || self.bytes == 0
    }
}

/// `peek`'s hard ceiling on records per call, regardless of what a caller
/// requests - a UI preview has no business reading more than a page at a
/// time, and this is a stateless read with no backpressure/quota mechanism
/// of its own (unlike `publish`, which has `QuotaManager`) to fall back on.
pub const PEEK_MAX_RECORDS: usize = 100;

/// How many of the newest records of the bridge status topic a status read
/// looks at: a few rounds of every bridge of every node, with room to spare.
const BRIDGE_STATUS_READ_RECORDS: usize = 300;
/// Largest window a status read takes, whatever the number of reporters.
const BRIDGE_STATUS_READ_RECORDS_MAX: usize = 50_000;
/// A node publishes one record per bridge about every 5 s; the window holds
/// the last few rounds of every `(bridge, node)` pair, so a status read never
/// sees only the busy ones and shows a quiet bridge as unreported.
const BRIDGE_STATUS_ROUNDS: usize = 6;

/// Records to read back for `expected_reporters` `(bridge, node)` pairs.
fn bridge_status_window(expected_reporters: usize) -> usize {
    expected_reporters
        .saturating_mul(BRIDGE_STATUS_ROUNDS)
        .clamp(BRIDGE_STATUS_READ_RECORDS, BRIDGE_STATUS_READ_RECORDS_MAX)
}

/// `peek`'s hard ceiling on total payload bytes per call - see
/// `PEEK_MAX_RECORDS`'s doc.
pub const PEEK_MAX_BYTES: usize = 1024 * 1024;

// ===== M2 replication contract (PLAN-M2 §1e) =========================
//
// Frozen wave 0 (coordinator): `bus/mod.rs` calls through
// `ReplicationCoordinator` instead of depending on `bus::replication`
// directly, breaking the `bus` <-> `bus::replication` cycle and letting
// this crate test `BusService` with a stub coordinator. `set_replication`
// is called in production by `bus::replication::init` (once a real
// `ReplicationManager` has been built for the instance), and by
// `dispatch::environment`'s `SetKind` handler, which reads it back through the
// public `replication()` getter below to take this node's copies out of their
// replica sets before it changes its environment. `BusService::
// replication` stays `None` - a no-op for every `ReplicationCoordinator`
// call site - for any instance that never had replication wired up (RF=1,
// no mesh), matching the original "no behaviour change" M1 baseline.

/// A partition's role as this node's `ReplicationCoordinator` currently
/// sees it (PLAN-M2 §1e). `role()` is queried by `publish`/`open_consumer`/
/// `fetch`/`commit` (wave 2, agent S) to fail fast with `NotLeader` before
/// touching the engine at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionRole {
    Leader { epoch: u32 },
    Follower { leader_node_id: String, epoch: u32 },
    Unavailable { reason: UnavailableReason },
}

/// Why `role()` reports `PartitionRole::Unavailable` - mirrors the three
/// causes PLAN-M2 §1e calls out: no assignment was ever made for this
/// partition, the assignment exists but this node has no epoch to serve
/// under (fenced out by a newer election), or the partition genuinely has
/// no usable ISR right now (K-M2-2: `|ISR| < min_isr` refuses writes
/// outright, no "unclean" mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    NoAssignment,
    EpochFenced,
    NoIsr,
}

/// Outcome of `ReplicationCoordinator::await_acks` (PLAN-M2 §1e): how many
/// replicas (this node included) had acknowledged the requested offset by
/// the time the call returned, versus how many `acks` required, and the
/// resulting high watermark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AckOutcome {
    pub acked_nodes: u32,
    pub required: u32,
    pub hw: u64,
}

/// The term a write was admitted under (`ReplicationCoordinator::
/// preflight_rule`), carried by the publish from its admission through its
/// append to its replica wait (`await_acks_rule`). The append lands only
/// while the partition still recognizes `epoch`; the wait counts
/// acknowledgements only while the coordinator can prove the log it counts
/// them in is the one the append went into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteTerm {
    /// The leader epoch the append is stamped with and checked against.
    pub epoch: u32,
    /// Coordinator-private mark of one unbroken stretch of this node's
    /// leadership of the partition; `0` from a coordinator that keeps none.
    pub leadership: u64,
    /// The local log's truncation count when the write was admitted: a log
    /// cut since then may hold another record at the offset waited on.
    pub truncations: u64,
}

impl WriteTerm {
    /// A term known only by its epoch: what a coordinator that keeps no
    /// continuity marks admits a write under.
    pub fn at_epoch(epoch: u32) -> Self {
        Self {
            epoch,
            leadership: 0,
            truncations: 0,
        }
    }
}

/// Error surface for `ReplicationCoordinator` methods (PLAN-M2 §1e).
/// Deliberately narrower than `BusServiceError`: this trait lives in
/// `bus/mod.rs` so `bus::replication` (wave 1) can implement it without
/// `bus` depending back on it, and its errors get mapped up into the
/// richer `BusServiceError::{NotLeader,NotEnoughReplicas,AckTimeout,
/// PartitionUnavailable}` variants by the wave-2 call sites in `publish`/
/// `open_consumer`/`fetch`/`commit`, not surfaced to callers directly.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ReplError {
    #[error("no partition assignment for '{topic}'/{partition}")]
    NoAssignment { topic: String, partition: u32 },
    #[error("'{topic}'/{partition}: isr size {isr} below required {required}")]
    NotEnoughReplicas {
        topic: String,
        partition: u32,
        isr: u32,
        required: u32,
    },
    #[error("node '{node_id}' is not a replica of '{topic}'/{partition}")]
    NotAReplica {
        topic: String,
        partition: u32,
        node_id: String,
    },
    #[error("leader epoch fenced: this node is at {have}, request carries {requested}")]
    EpochFenced { have: u32, requested: u32 },
    /// A change only the partition's leader may make - adding a node to its
    /// replica set, which hands that node an epoch slot - was asked of
    /// another node.
    #[error("bus.not_leader: leader_node_id={leader} leader_epoch={leader_epoch}")]
    NotPartitionLeader {
        topic: String,
        partition: u32,
        /// Empty when none is known (a transfer in flight).
        leader: String,
        /// The epoch of the row that names `leader`.
        leader_epoch: u32,
    },
    /// A leadership transfer was refused because the target is in the live
    /// ISR but has not caught up with the leader's log, and did not within the
    /// short hold a transfer allows itself: it would have to take over a log
    /// that lacks acknowledged records.
    #[error("'{node_id}' has not caught up with the leader of '{topic}'/{partition}")]
    TransferTargetBehind {
        topic: String,
        partition: u32,
        node_id: String,
    },
    /// A leadership transfer was refused for a reason of the topic, not of
    /// the target: `reason` is a stable machine value (`consumer_group_paused`).
    #[error("leadership of '{topic}' cannot be moved now: {reason}")]
    TransferBlocked { topic: String, reason: String },
    /// A transfer was handed to the leader and no answer came back, or the
    /// leader's own admission of it did not complete: the partition may
    /// already be led by the target. The caller must read the row again
    /// before it does anything else with the partition.
    #[error(
        "the outcome of moving '{topic}'/{partition} is not known; check where it is led \
         before asking again"
    )]
    TransferOutcomeUnknown { topic: String, partition: u32 },
    /// The leader refused to take a forwarded transfer from this node: it is
    /// of another instance or another environment, or the leader shuts down.
    #[error("the leader refused the transfer: {reason}")]
    TransferRefused { reason: String },
    /// The target does not understand forwarded requests (a build from before
    /// them), so a partition moved to it could not be written through any
    /// other node.
    #[error("node '{node_id}' does not take forwarded requests; leadership cannot move to it")]
    NodeWithoutForwarding { node_id: String },
    /// A change of a partition's copies was planned against the row of
    /// `expected_epoch` and the row has changed since: what was planned may
    /// no longer hold.
    #[error(
        "the copies of '{topic}'/{partition} changed since the plan was made (planned at leader \
         epoch {expected_epoch}, now {leader_epoch})"
    )]
    ReplicaPlanStale {
        topic: String,
        partition: u32,
        expected_epoch: u32,
        leader_epoch: u32,
    },
    /// A change of a partition's copies would drop `node_id`, which holds
    /// one: refused, a copy is only ever added.
    #[error("the change would remove the copy of '{topic}'/{partition} on '{node_id}'")]
    ReplicaRemovalUnsupported {
        topic: String,
        partition: u32,
        node_id: String,
    },
    /// An addition of more than one copy at once was refused: the old set has
    /// to agree to each step before the next one starts. Nothing was changed.
    #[error(
        "copies of '{topic}'/{partition} are added one at a time, so it can have at most \
         {max_copies} copies now"
    )]
    ReplicaAddTooMany {
        topic: String,
        partition: u32,
        max_copies: u32,
    },
    /// Adding a copy or taking one out was refused: of the copies there are
    /// now only `ready` (the leader among them) answer and hold every record
    /// the change needs them for, out of `needed`. Without them the cut-off
    /// part of the old set could go on beside the new one. Nothing was changed.
    #[error(
        "only {ready} of the {needed} present copies of '{topic}'/{partition} needed to change \
         the set are reachable and caught up"
    )]
    ReplicaAddCopiesNotReady {
        topic: String,
        partition: u32,
        ready: u32,
        needed: u32,
    },
    /// Adding a copy or taking one out was refused: `node_id` holds a copy now
    /// and runs a build that cannot take part in changing the set. Nothing was
    /// changed.
    #[error(
        "the copies of '{topic}'/{partition} cannot be changed: node '{node_id}', which holds \
         one, runs a version that does not support it"
    )]
    ReplicaAddNodeOutdated {
        topic: String,
        partition: u32,
        node_id: String,
    },
    /// Adding a copy or taking one out was begun and did not complete here. The
    /// copies settle between themselves whether it happens; the caller must
    /// read the row again before it asks for anything else.
    #[error(
        "a change of the copies of '{topic}'/{partition} was not confirmed; check them before \
         asking again"
    )]
    ReplicaAddUnconfirmed { topic: String, partition: u32 },
    #[error("replication coordinator internal error: {0}")]
    Internal(String),
}

/// What became of a node's copies when it left its replica sets
/// (`ReplicationCoordinator::leave_replica_sets`).
#[derive(Debug, Clone, Default)]
pub struct Departure {
    /// How many partitions go on without this node's copy.
    pub left: u32,
    /// The partitions whose set still counts it.
    pub kept: Vec<KeptCopy>,
}

/// A copy that stays in its replica set although its node is leaving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptCopy {
    pub org_id: String,
    pub topic: String,
    pub partition: u32,
    pub reason: String,
}

/// One node's replication-relevant state for the M06 UI (mirrors the wire
/// shape `BusReplicaNodeWire` will carry, PLAN-M2 §1f) - node cards
/// (leader/follower/ISR counts, reachability, last heartbeat).
#[derive(Debug, Clone)]
pub struct ReplicaNodeInfo {
    pub node_id: String,
    pub label: String,
    pub environment: NodeEnvironment,
    pub is_local: bool,
    pub reachable: bool,
    pub last_heartbeat_ms_ago: Option<u64>,
    pub leader_count: u32,
    pub follower_count: u32,
    pub isr_count: u32,
}

/// One replica's lag behind the leader (mirrors `BusReplicaLagWire`,
/// PLAN-M2 §1f) - e.g. "lag 87 MiB > 64 MiB" in the role matrix.
#[derive(Debug, Clone)]
pub struct ReplicaLagInfo {
    pub node_id: String,
    pub lag_bytes: u64,
    pub lag_ms: u64,
    pub reason: String,
}

/// One partition's replica/role snapshot (mirrors `BusPartitionReplicaWire`,
/// PLAN-M2 §1f) - the role matrix's per-partition row.
#[derive(Debug, Clone)]
pub struct PartitionReplicaInfo {
    pub topic: String,
    pub partition: u32,
    pub leader_node_id: Option<String>,
    pub leader_epoch: u32,
    pub replicas: Vec<String>,
    pub isr: Vec<String>,
    pub lagging: Vec<ReplicaLagInfo>,
    pub high_watermark: u64,
    pub log_end_offset: u64,
    pub unavailable_reason: Option<UnavailableReason>,
}

/// One failover event (mirrors `BusFailoverEventWire`, PLAN-M2 §1f) - the
/// M06 timeline, sourced from `audit_log`'s `bus.leader.failover` entries,
/// no dedicated table.
#[derive(Debug, Clone)]
pub struct FailoverEventInfo {
    pub org_id: String,
    pub topic: String,
    pub partition: u32,
    pub from_node_id: Option<String>,
    pub to_node_id: String,
    pub from_epoch: u32,
    pub to_epoch: u32,
    pub duration_ms: u64,
    pub at_ms: i64,
}

/// Snapshot for the M06 "Partycje i repliki" view (PLAN-M2 §1e/§1f).
/// Empty-but-typed in this wave: `ReplicationCoordinator::snapshot`'s only
/// implementor is wave 1's `ReplicationManager` (agent EL); nothing in
/// this build ever produces a non-empty one yet.
#[derive(Debug, Clone, Default)]
pub struct ReplicationSnapshot {
    pub nodes: Vec<ReplicaNodeInfo>,
    pub partitions: Vec<PartitionReplicaInfo>,
    pub failovers: Vec<FailoverEventInfo>,
}

/// The row of a partition as a caller read it: the leader and the epoch the
/// leader stood at (`ReplicationCoordinator::transfer_leader_expecting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedLeader {
    pub node_id: String,
    pub epoch: u32,
}

/// What a peer is known to accept (`ReplicationCoordinator::node_forwarding`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeForwarding {
    /// It advertises both kinds of forwarding.
    Capable,
    /// It answered, and its build predates forwarding.
    Lacking,
    /// It answered that it hosts no such instance: no member of it, which is
    /// not an old build.
    NotAMember,
    /// It did not answer in time, or was not asked.
    Unknown,
}

/// Injected replication backend (PLAN-M2 §1e). `BusService` holds at most
/// one, set via `BusService::set_replication` after mesh startup -
/// `None` (the default) means M1 behavior: single-node, `hw == leo`,
/// every write leader-local. Implemented by `bus::replication::
/// ReplicationManager` (wave 1, agent EL); nothing in this build
/// implements it yet.
pub trait ReplicationCoordinator: Send + Sync {
    /// This node's current role for `(org, topic, partition)`.
    fn role(&self, org: &str, topic: &str, partition: u32) -> PartitionRole;
    /// Called before a `publish` touches the engine: validates this node
    /// is leader with enough ISR for `acks`, returning the epoch to stamp
    /// the write with, or the specific `ReplError` (`NoAssignment`/
    /// `NotEnoughReplicas`/`EpochFenced`) that explains why not.
    fn preflight(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        acks: topics::Acks,
    ) -> Result<u32, ReplError>;
    /// R3: `preflight` under the topic's whole write rule (`acks`, its
    /// `AckGuarantee`, its configured replication factor), returning the
    /// term the write is admitted under. The default judges `acks` alone;
    /// the replication manager enforces the guarantee.
    fn preflight_rule(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        rule: topics::WriteRule,
    ) -> Result<WriteTerm, ReplError> {
        self.preflight(org, topic, partition, rule.acks)
            .map(WriteTerm::at_epoch)
    }
    /// Blocks (up to `timeout`) until `next_offset` has been acknowledged by
    /// enough replicas to satisfy the topic's write rule (see
    /// `preflight_rule`), or returns `AckOutcome` reporting how far it got.
    /// `term` is what `preflight_rule` admitted the append under: when the
    /// coordinator cannot show that the log it counts acknowledgements in
    /// still holds that append at `next_offset`, the outcome falls short of
    /// `required` - unknown, never a success.
    #[allow(clippy::too_many_arguments)]
    fn await_acks_rule(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        next_offset: u64,
        rule: topics::WriteRule,
        term: WriteTerm,
        timeout: Duration,
    ) -> Result<AckOutcome, ReplError>;
    /// K-M2-5: records a consumer group's offset commit so it can be
    /// replicated (`ReplOffsets`) and survive a failover with bounded
    /// redelivery instead of resetting.
    fn note_offset_commit(
        &self,
        org: &str,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        attempts: u32,
    );
    /// Records that the DLQ record at `(partition, offset)` of `dlq_topic`
    /// was retried or discarded, so the partition's other copies stop
    /// listing it too. It rides the `ReplOffsets` stream of that DLQ
    /// partition itself - whose followers are exactly the nodes holding a
    /// copy of the record - and a follower stream (re)started later is
    /// first sent every marker of the partition, so one that was away when
    /// the marker was written still receives it.
    fn note_dlq_handled(&self, org: &str, dlq_topic: &str, partition: u32, offset: u64);
    /// A consumer-group row (`bus_groups`: commit mode, pause flag) of
    /// `topic` was written on this node. The replica streams of every
    /// partition of it that this node leads send the rows again, so the
    /// replicas list the group and a promoted one keeps its pause.
    fn note_group_rows_changed(&self, org: &str, topic: &str) {
        let _ = (org, topic);
    }
    /// Stops everything this node replicates of `topic` up to the incarnation
    /// `through_generation`, without proposing a row: the topic is deleted and
    /// its rows are gone or going. A later incarnation is left alone. Returns
    /// once nothing of it writes here any more.
    fn forget_topic(&self, org: &str, topic: &str, through_generation: u64) {
        let _ = (org, topic, through_generation);
    }
    /// Takes this node's copies out of every replica set that has another
    /// one, before the node changes its environment (PLAN §4.4): from the
    /// change on it cannot be reached by the copies it leaves. Each set goes
    /// on without it only once the set itself agreed to that
    /// (`bus::replication::set_change`); where it cannot agree within `budget`
    /// the copy stays in it and `Departure::kept` says why. Blocking. An error
    /// means a set is in the middle of a change this node is needed for, or the
    /// copies it leaves have not received the outcome of one: it must not go
    /// now.
    fn leave_replica_sets(&self, budget: Duration) -> Result<Departure, ReplError>;
    /// Admin-triggered leader transfer of one partition; returns the new
    /// leader epoch. It runs on the CURRENT leader, to which a request that
    /// lands on another node is forwarded: only the leader knows its live ISR
    /// and how far the target is behind. A target that is behind is waited
    /// for briefly, with new writes held, and refused with
    /// `ReplError::TransferTargetBehind` when it does not catch up. A move
    /// that is not a return to the preferred node (`replicas[0]`) makes the
    /// target the preferred node.
    fn transfer_leader(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<u32, ReplError>;
    /// `transfer_leader`, except that the replica set afterwards is
    /// `replicas` (when it holds the same nodes as now) rather than what the
    /// rule gives: how a rollback of a move puts the order back exactly as it
    /// was. Defaulted to the plain transfer.
    fn transfer_leader_restoring(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
    ) -> Result<u32, ReplError> {
        let _ = replicas;
        self.transfer_leader(org, topic, partition, target)
    }
    /// `transfer_leader_restoring` (or the plain transfer when `replicas` is
    /// empty), refused with `ReplError::NotPartitionLeader` when the row of
    /// the partition is no longer the one the caller read: led by someone
    /// else, or at another epoch. A move planned from a read that has gone
    /// stale (another admin, the automatic return, an election) therefore
    /// cannot undo what happened since. Defaulted to the unchecked transfer.
    fn transfer_leader_expecting(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
        expected: &ExpectedLeader,
    ) -> Result<u32, ReplError> {
        let _ = expected;
        if replicas.is_empty() {
            self.transfer_leader(org, topic, partition, target)
        } else {
            self.transfer_leader_restoring(org, topic, partition, target, replicas)
        }
    }
    /// How many records the replica `node` is behind the log end of this
    /// node's leader of the partition; `None` when this node does not lead it
    /// or has no progress of the replica yet.
    fn replica_record_gap(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        node: &str,
    ) -> Option<u64> {
        let _ = (org, topic, partition, node);
        None
    }
    /// What `transfer_leader` would refuse on, without changing anything: the
    /// target must be in the leader's LIVE ISR and close enough behind it to
    /// catch up within the hold a transfer allows itself. Asked of the leader
    /// of the partition, wherever it is. Defaulted to `Ok`, a coordinator
    /// with no view of its replicas having nothing to refuse on.
    fn check_transfer(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<(), ReplError> {
        let _ = (org, topic, partition, target);
        Ok(())
    }
    /// Admin-triggered addition of copies to one partition (R1, "Uzupełnij
    /// kopie"): `replicas` is the whole new set, planned against the row of
    /// `expected_epoch`, and must hold every node that has a copy now. A plan
    /// made against another row is refused (`ReplicaPlanStale`), and so is
    /// one that drops a copy (`ReplicaRemovalUnsupported`): a copy removed
    /// before the new ones hold the acknowledged writes could leave a
    /// majority without them. One copy is added at a time
    /// (`ReplicaAddTooMany`), and only once enough of the copies there now
    /// answer, hold the leader's whole log and have agreed to leave the old
    /// set (`bus::replication::set_change`); otherwise the change is refused
    /// with nothing changed (`ReplicaAddCopiesNotReady`,
    /// `ReplicaAddNodeOutdated`) or, once it was begun, reported as not
    /// confirmed (`ReplicaAddUnconfirmed`). Runs on the partition's leader;
    /// returns `1` when the new set runs, `0` when the set already held every
    /// node.
    fn add_replicas(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        expected_epoch: u32,
        replicas: &[String],
    ) -> Result<u32, ReplError>;
    /// Rewrites only the ORDER of the replicas of one partition this node
    /// leads; its leader and their epoch stay. It does nothing, and says so
    /// with `Ok(None)`, unless the row now held has the same set of nodes
    /// as `order` and is still at `expected_epoch` (the epoch the caller
    /// planned from): a copy taken out or a move made since is not undone.
    /// `Ok(Some(epoch))` is the epoch of the row with the new order.
    fn reorder_replicas(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        expected_epoch: u32,
        order: &[String],
    ) -> Result<Option<u32>, ReplError> {
        let _ = (org, topic, partition, expected_epoch, order);
        Ok(None)
    }
    /// Snapshot for the M06 UI/`ReplicaListResponse` (`topic: None` means
    /// every topic in `org`).
    fn snapshot(&self, org: &str, topic: Option<&str>) -> ReplicationSnapshot;
    /// This node's own identity - independent of `snapshot()`, whose
    /// `nodes` list is populated ENTIRELY from existing partition
    /// assignments (`registry`'s own `replicas` lists). `create_topic`
    /// used to derive its own node id by searching `snapshot(org, None)
    /// .nodes` for `is_local`, which is circular: a fresh org (or, as a
    /// live krytyk pass on a real cluster found, ANY org where nothing has
    /// ever successfully proposed an assignment) has an empty registry, so
    /// `is_local` is never found, `create_topic` silently proposes NO
    /// assignment for ANY topic, forever - the registry can never
    /// bootstrap its own first entry. Defaulted to `""` (matching
    /// `isr_shrink_total`'s precedent) so a test fake that never exercises
    /// `create_topic`'s placement path keeps compiling unchanged;
    /// `ReplicationManager` is the only override that matters. Returns an
    /// owned `String` (not `&str`) so a test double can keep this behind a
    /// `Mutex` - this is only ever called once per `create_topic`, never a
    /// hot path.
    fn local_node_id(&self) -> String {
        String::new()
    }
    /// M2 (PLAN §8.4): running total of ISR-membership shrinks this
    /// coordinator has observed across every partition it manages - feeds
    /// `tentaflow_bus_isr_shrink_total`. Defaulted to `0` so every existing
    /// test fake implementing this trait keeps compiling unchanged;
    /// `replication::ReplicationManager` is the only override.
    fn isr_shrink_total(&self) -> u64 {
        0
    }
    /// Whether this coordinator can hand a publish to another node
    /// (`forward_publish`). `publish` forwards a write for a partition led
    /// elsewhere only when it can; otherwise it answers `NotLeader`, as a
    /// build without forwarding does.
    fn can_forward_publish(&self) -> bool {
        false
    }
    /// Hands `request` to `target`, the leader of its partitions, and waits
    /// up to `timeout` for the leader's answer. Blocking: the caller is a
    /// blocking thread, like every `publish` caller. `Err` means no leader
    /// answered at all, which the caller reports as the `NotLeader` it would
    /// have returned without forwarding.
    ///
    /// `still_valid` says whether `target` still is the leader the caller
    /// means to reach and still answers; the implementation polls it while
    /// it waits and ends the wait early once it turns false (a leader that
    /// crashed must not hold the caller for the whole `timeout`).
    fn forward_publish(
        &self,
        target: &str,
        request: ProduceForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<ProduceForwardReply, ForwardUnavailable> {
        let _ = (target, request, timeout, still_valid);
        Err(ForwardUnavailable::Unsupported)
    }
    /// Hands the stateless read `request` to `target`, the leader of its
    /// topic, and waits up to `timeout` for the leader's answer (the records
    /// it fetched and committed). Same contract as `forward_publish`,
    /// including `still_valid`; `Err` means nothing usable came back.
    fn forward_consume(
        &self,
        target: &str,
        request: ConsumeForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<ConsumeForwardReply, ForwardUnavailable> {
        let _ = (target, request, timeout, still_valid);
        Err(ForwardUnavailable::Unsupported)
    }
    /// Hands the offsets of a manual read to `target`, the leader of their
    /// partitions, and waits up to `timeout` for the leader's answer (the
    /// offsets the group stands at afterwards). Same contract as
    /// `forward_consume`. A commit is idempotent, so unlike a publish a caller
    /// may repeat it whatever became of the first attempt.
    fn forward_commit(
        &self,
        target: &str,
        request: CommitForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<CommitForwardReply, ForwardUnavailable> {
        let _ = (target, request, timeout, still_valid);
        Err(ForwardUnavailable::Unsupported)
    }
    /// Hands a statistics question to `target` and waits up to `timeout` for
    /// its answer (TB-05 S3). Read-only, so a caller may repeat it. Same
    /// contract as `forward_commit`.
    fn forward_stats_query(
        &self,
        target: &str,
        request: StatsQueryForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<StatsQueryReply, ForwardUnavailable> {
        let _ = (target, request, timeout, still_valid);
        Err(ForwardUnavailable::Unsupported)
    }
    /// The leader and epoch the cluster-wide assignment of a partition
    /// names, for a node that holds no replica of it (`role` is then
    /// `Unavailable` and says nothing about who leads).
    fn assigned_leader(&self, org_id: &str, topic: &str, partition: u32) -> Option<(String, u32)> {
        let _ = (org_id, topic, partition);
        None
    }
    /// `assigned_leader`, but a failed read of the assignment is `Err`, not
    /// an absent row.
    fn assigned_leader_read(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Option<(String, u32)>, ()> {
        Ok(self.assigned_leader(org_id, topic, partition))
    }
    /// A counter that moves whenever an assignment or role of this node
    /// changes; pair with `wait_for_assignment_change`.
    fn assignment_generation(&self) -> u64 {
        0
    }
    /// Blocks up to `timeout` until `assignment_generation` differs from
    /// `seen`; `false` when it did not. The default never waits.
    fn wait_for_assignment_change(&self, seen: u64, timeout: Duration) -> bool {
        let _ = (seen, timeout);
        false
    }
    /// Whether `node_id` currently answers: a live mesh connection, or a
    /// replication frame from it recently. Defaulted to `true` for a
    /// coordinator that has no view of its peers.
    fn node_reachable(&self, node_id: &str) -> bool {
        let _ = node_id;
        true
    }
    /// What each of `nodes` is known to accept: forwarding of writes and
    /// reads (`frames::BUS_FEATURES_FORWARDING`), lacking it, or no part of
    /// this instance at all. A node never heard from is asked, all of them at
    /// once, for at most `probe_within` in all; with a zero budget nothing is
    /// asked and only what is already known is reported. The answer is in
    /// the order of `nodes`. Defaulted to `Unknown` for everything, so a
    /// coordinator with no view of its peers keeps every topic on the node
    /// that creates it.
    fn node_forwarding(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
        let _ = probe_within;
        vec![NodeForwarding::Unknown; nodes.len()]
    }
    /// Whether each of `nodes` advertises bridge support
    /// (`frames::BUS_FEATURE_BRIDGES`): `Capable` when it does (this node
    /// always does), `Lacking` when it answered and does not (an older build),
    /// `NotAMember` when it hosts no such instance and `Unknown` when it did
    /// not answer in time. A node never heard from is asked for at most
    /// `probe_within` in all. Defaulted to `Unknown` for everything, so a
    /// coordinator with no view of its peers vouches for none of them.
    fn node_bridge_support(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
        let _ = probe_within;
        vec![NodeForwarding::Unknown; nodes.len()]
    }
    /// Like `node_bridge_support` for any other `frames::BUS_FEATURE_*` bit
    /// (`feature`), e.g. `BUS_FEATURE_MESSAGE_LOG`: a bridge kind a node has to
    /// know before the bridge reaches it. Defaulted to `Unknown` for everything.
    fn node_feature_support(
        &self,
        nodes: &[String],
        probe_within: Duration,
        feature: u32,
    ) -> Vec<NodeForwarding> {
        let _ = (probe_within, feature);
        vec![NodeForwarding::Unknown; nodes.len()]
    }
    /// How many partitions of this instance each node is the PREFERRED
    /// leader of (position 0 of `replicas`), according to the cluster-wide
    /// assignments; a node preferred nowhere is absent. The measure
    /// `create_topic` balances (owner decision P5). It counts the preferred
    /// node, not the current leader, so that a node that took partitions over
    /// in a failover is not also given the new topics, while its own return
    /// to them is still to come. Defaulted to empty, as `isr_shrink_total`
    /// defaults to `0`.
    fn leader_counts(&self) -> std::collections::HashMap<String, u32> {
        std::collections::HashMap::new()
    }
    /// Every assignment of this instance, ordered by organisation, topic and
    /// partition: the cluster-wide picture the planning of leaders starts
    /// from. Defaulted to empty, so a coordinator that does not report it
    /// plans nothing.
    fn instance_assignments(
        &self,
    ) -> Result<Vec<replication::assignment::PartitionAssignment>, ReplError> {
        Ok(Vec::new())
    }
}

/// Read-only, no-consumer-session partition metadata for `StatsSnapshot`/
/// `TopicDetail`'s per-partition KPIs (PLAN §6.2, follow-up toru P task 3) -
/// the same "cheap introspection without opening a real consumer" spirit as
/// What `BusService::read_window` reports.
#[derive(Debug, Clone, Copy)]
pub struct ReadWindow {
    pub earliest_offset: u64,
    pub high_watermark: u64,
    pub from_replica: bool,
}

/// `peek`, but for sizes/offsets rather than record bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct PartitionStats {
    pub earliest_offset: u64,
    pub high_watermark: u64,
    /// M2 (PLAN-M2 §1e): the engine's real append point (`Partition::
    /// log_end_offset`), separate from `high_watermark` now that RF>=1 can
    /// make the two diverge (K-M2-1: `high_watermark` only ever advances
    /// once enough replicas have acknowledged). Before this field existed,
    /// the UI's "log_end_offset" was quietly `high_watermark` under a
    /// different name - harmless at RF=1 (M1: the two are always equal),
    /// but a lie once a leader can have unacknowledged records past `hw`.
    pub log_end_offset: u64,
    /// Every SEALED segment's on-disk length (`Partition::sealed_segments`)
    /// PLUS the still-growing ACTIVE segment's current length
    /// (`Partition::active_segment_len`) - an exact figure, not a lower
    /// bound. Until `active_segment_len` was added to the engine (M1-R2
    /// review N-6), this only summed sealed segments, which made
    /// `size_bytes` structurally always `0` for any partition below its
    /// first roll (1 GiB at the old default) regardless of how much data it
    /// actually held.
    pub size_bytes: u64,
    /// Total segment FILES on disk for this partition, sealed + the one
    /// active segment - a partition always has exactly one active segment
    /// (`Partition::open`'s own invariant), so this is never `0` even for a
    /// brand-new, empty partition (the old `sealed_segments()`-only count
    /// used to report `0` there, which is not what "Segmenty" on disk
    /// actually was - the file exists from the first write).
    pub segments: u32,
}

/// How a call of `publish` is counted in the traffic statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counting {
    /// As its source decides (`PublishSource::counts_call`): a call this node
    /// accepted from its caller.
    BySource,
    /// Whatever the source: a call of an operator that is no forwarded half
    /// (`dlq_retry`).
    Always,
    /// Not at all: a write inside a walk that is counted once as a whole
    /// (`publish_each_quarantining`).
    Never,
    /// Unless the topic refused the records themselves: the run of a lane that
    /// the caller walks record by record afterwards, and counts there.
    UnlessRefused,
}

/// What a call of `publish` collects for the traffic statistics: the topic's
/// cell once it is known, what the caller sent, and the sizes of it, which are
/// added to the cell only when the call is taken (a refused call leaves no
/// trace in the size histogram). One meter covers the whole call, including its
/// retry after a leader transfer.
struct PublishMeter {
    counting: bool,
    skip_refusals: bool,
    started: Option<Instant>,
    cell: Option<Arc<StatsCell>>,
    records: u64,
    bytes: u64,
    sizes: traffic::SizeTally,
}

impl PublishMeter {
    fn start(mode: Counting, source: PublishSource<'_>) -> Self {
        let counts = match mode {
            Counting::BySource => source.counts_call(),
            Counting::Always | Counting::UnlessRefused => true,
            Counting::Never => false,
        };
        let counting = counts && traffic::enabled();
        Self {
            counting,
            skip_refusals: mode == Counting::UnlessRefused,
            started: counting.then(Instant::now),
            cell: None,
            records: 0,
            bytes: 0,
            sizes: traffic::SizeTally::new(),
        }
    }

    /// What one attempt of the call carries, as the caller sent it.
    fn note_batch(&mut self, records: &[PublishRecord]) {
        if !self.counting {
            return;
        }
        self.sizes.clear();
        self.bytes = 0;
        for r in records {
            let len = r.payload.len() as u64;
            self.sizes.add(len);
            self.bytes += len;
        }
        self.records = records.len() as u64;
    }

    /// Ends the call: one call, the records and bytes the caller sent, failed
    /// when the call was refused or when records of it were diverted to the
    /// dead-letter topic. A call refused before its topic was known has no key
    /// and is not counted.
    fn finish(self, result: &Result<PublishResult, BusServiceError>) {
        let (Some(started), Some(cell)) = (self.started, self.cell) else {
            return;
        };
        let dur_us = traffic::elapsed_us(started);
        match result {
            Ok(done) => {
                cell.record_sizes(&self.sizes);
                let diverted = done.schema_rejected > 0 || done.schema_dropped > 0;
                cell.record_call(self.records, self.bytes, Some(dur_us), diverted);
            }
            Err(e) if self.skip_refusals && is_record_refusal(e) => {}
            Err(_) => cell.record_call(self.records, self.bytes, Some(dur_us), true),
        }
    }
}

// ---- BusService ----------------------------------------------------------

pub struct BusInitConfig {
    /// plan-app-platform §7 W4: the TentaBus instance this engine serves.
    /// The trust boundary for the value - `BusInstanceId::parse`'s shape
    /// check - already ran wherever the caller obtained this (the addon
    /// lifecycle's instance row, or a test's own parsed constant), so this
    /// struct only carries the validated newtype through to `BusService`.
    pub instance_id: BusInstanceId,
    /// Root directory for on-disk topic data (PLAN §2.2), specific to THIS
    /// instance - `<instance data dir>/log/` once a real caller wires
    /// `native_on_enable` (§7 W6); every existing caller in this file's own
    /// tests uses its own temp dir per instance for the same reason.
    pub bus_dir: PathBuf,
    /// The shared platform database (`tentaflow.db`) - `bus_topics`,
    /// `bus_partition_assignments`, `bus_field_policies`, the schema
    /// registry and per-topic ACLs all live here, keyed by `instance_id`.
    pub db: DbPool,
    /// This instance's own `tentabus.db` (`bus::db::migrate`,
    /// plan-app-platform §1.4/§5.5) - consumer-group state (`bus_groups`:
    /// commit mode, pause flag) only. Node-local by construction, never
    /// synced, one file per instance so two instances of the same topic
    /// name never share a group row.
    pub local_db: DbPool,
    pub authorizer: Arc<dyn BusAuthorizer>,
    /// Interval between automatic retention sweeps (`run_retention_sweep`),
    /// run on a background thread `init` spawns. `None` disables the
    /// background thread entirely - the default for anything that wants
    /// full control over exactly when a sweep runs (unit tests, an operator
    /// tool driving `run_retention_sweep`/`flush_audit_windows` by hand).
    /// PLAN's own default once wired into real startup is 5 minutes.
    pub retention_interval: Option<Duration>,
    /// Node-wide expected sustained publish rate fed into every dedup
    /// store's `dedup::DedupConfig::expected_rate_per_sec` (see that
    /// field's doc for the capacity math). This is deliberately a NODE
    /// setting, not per-topic - M1 has no per-topic plumbing for it (every
    /// dedup-enabled topic on a node shares the same assumed rate);
    /// per-topic tuning is deferred to M5's schema/advanced-config
    /// registry. PLAN's own default (and what an operator leaving this
    /// unset should get) is 10,000 msg/s.
    pub dedup_expected_rate_per_sec: u64,
    /// M2 (PLAN-M2 §1e, A9 debt from REVIEW-M1-R3): caps how many
    /// partition handles (`partitions`, `consumer_partitions`) stay open
    /// at once, evicting least-recently-used ones once the count is
    /// exceeded (`maybe_evict_lru_partition_handles`, which never touches
    /// a partition with a live replication stream or `ConsumerHandle`).
    /// `None` disables the LRU entirely - M1's actual behavior, unbounded,
    /// and what EVERY construction of this struct passes today, production
    /// included. `bus::native`'s only non-test site documents the two
    /// preconditions that have to be met before a cap can be armed.
    pub partition_handle_lru: Option<usize>,
    /// M2 (PLAN-M2 §1e): how long `publish` blocks in `await_acks` for a
    /// target partition's `acks` policy to be satisfied before returning
    /// `BusServiceError::AckTimeout` (wrapped in `PartialPublish`, with the
    /// partition in `uncertain`, when another group of the call landed - see
    /// `publish`'s own comment on that call site). Unused whenever no
    /// coordinator is installed (`replication` is `None`) - RF=1's publish
    /// path never calls `await_acks` at all. PLAN-M2's own default is 30 s
    /// (`DEFAULT_PUBLISH_ACK_TIMEOUT`); every test in this file that never
    /// installs a coordinator can pass that constant without it affecting
    /// anything it exercises.
    pub publish_ack_timeout: Duration,
    /// Seals the organization's field hash key (`field_hash_key`): the node's
    /// own settings cipher, the one the mesh uses, or `None` when the node
    /// has none to give. Only used by a rule that hashes a field; without it
    /// such a rule hides the hashed fields and nothing else changes.
    pub settings_cipher: Option<Arc<crate::crypto::SettingsCipher>>,
}

/// PLAN-M2 §1e's own default for `BusInitConfig::publish_ack_timeout`.
pub const DEFAULT_PUBLISH_ACK_TIMEOUT: Duration = Duration::from_secs(30);

type PartitionKey = (String, String, u32);
type TopicKey = (String, String);
/// Per-(org, group) `commit` mutexes - see `BusService::commit_locks`'s doc.
type CommitLocks = Arc<DashMap<(String, String), Arc<parking_lot::Mutex<()>>>>;

/// `(org, group, topic, partition)` of one admin offset reset.
type OffsetResetKey = (String, String, String, u32);

/// Admin offset resets (`BusService::reset_offset`) as seen by OPEN consumer
/// sessions. A `ConsumerHandle` keeps its fetch cursor in memory, so without
/// this it would ignore a reset: after a backward move its next commit of a
/// higher offset silently undoes the reset, and after a forward move its
/// next commit of a lower offset fails with `OffsetRegression`. What a
/// handle does with a reset: `ConsumerCursor` and `ConsumerHandle::commit`.
///
/// `generation` moves on every reset anywhere, so a handle whose remembered
/// generation still matches pays one atomic load on `fetch`/`commit` and no
/// map lookup. `seqs` holds, per reset partition, the generation of its
/// latest reset - what each `ConsumerPartition` compares against the one it
/// last applied.
#[derive(Default)]
struct OffsetResets {
    generation: AtomicU64,
    seqs: DashMap<OffsetResetKey, u64>,
}

impl OffsetResets {
    /// Records a reset of `key`. The map entry is held while the generation
    /// moves, so a handle that observes the new generation and then looks the
    /// key up waits for the entry and reads the new seq - it can never store
    /// the new generation as applied while still reading the old seq.
    fn note(&self, key: OffsetResetKey) {
        let mut entry = self.seqs.entry(key).or_insert(0);
        *entry = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn seq(&self, org: &str, group: &str, topic: &str, partition: u32) -> u64 {
        self.seqs
            .get(&(
                org.to_string(),
                group.to_string(),
                topic.to_string(),
                partition,
            ))
            .map(|seq| *seq)
            .unwrap_or(0)
    }

    /// Drops the seqs of a deleted topic. A handle still subscribed to it
    /// then sees seq 0 and reloads a cursor its detached partition can no
    /// longer serve anyway; a handle opened on a re-created topic of the
    /// same name starts at seq 0 like on any never-reset partition.
    fn remove_topic(&self, org_id: &str, topic: &str) {
        self.seqs
            .retain(|(org, _, t, _), _| !(org == org_id && t == topic));
    }

    fn remove_org(&self, org_id: &str) {
        self.seqs.retain(|(org, _, _, _), _| org != org_id);
    }
}

/// How `ConsumerHandle::commit_with` treats an offset that does not move the
/// group forward or points past what can be read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommitStyle {
    /// The engine's own commit: a lower offset is `OffsetRegression`.
    Strict,
    /// The REST commit of a manual read: see `ConsumerHandle::commit_idempotent`.
    Idempotent,
}

/// A `ConsumerPartition`'s fetch position plus what `commit` needs to tell
/// a pre-reset acknowledgement from a current one. Behind one mutex so a
/// reset reload and a fetch advancing the cursor can never interleave.
struct ConsumerCursor {
    /// Next offset `fetch` reads from.
    next: u64,
    /// Seq (`OffsetResets::seqs`) of the latest admin reset `next` reflects.
    applied_reset: u64,
    /// Where the latest applied reset moved `next`. The handle has fetched
    /// nothing below it since, so a lower commit acknowledges records
    /// fetched before the reset. 0 when never reset.
    reset_floor: u64,
    /// The highest position this handle had fetched to before the latest
    /// applied reset. While `next` is below it the handle is replaying, and
    /// a commit above `next` can only acknowledge a pre-reset batch.
    stale_hi: u64,
}

impl ConsumerCursor {
    fn new(next: u64, applied_reset: u64) -> Self {
        Self {
            next,
            applied_reset,
            reset_floor: 0,
            stale_hi: 0,
        }
    }

    /// Moves the cursor to a reset's `committed` offset. `stale_hi` keeps
    /// the higher of the old position and any replay still in progress, so
    /// two resets in a row do not forget batches fetched before the first.
    fn reload(&mut self, committed: u64, seq: u64) {
        self.stale_hi = self.stale_hi.max(self.next);
        self.next = committed;
        self.reset_floor = committed;
        self.applied_reset = seq;
    }

    /// Moves the cursor from `from` to `new_next` after a fetch read
    /// `[from, new_next)`. `false` when the cursor is no longer at `from`
    /// - a reset reloaded it while those records were read.
    fn advance(&mut self, from: u64, new_next: u64) -> bool {
        if self.next != from {
            return false;
        }
        self.next = new_next;
        true
    }

    /// Whether `commit` may write `offset`: not below the latest reset's
    /// target, and - while replaying below the pre-reset position - not
    /// above what the handle has fetched since the reset.
    fn accepts(&self, offset: u64) -> bool {
        offset >= self.reset_floor && (offset <= self.next || self.next >= self.stale_hi)
    }
}

/// PLAN-F3 §4.2: one `BusService::schema_cache` entry - a subject's
/// currently-effective version, compiled once at resolve time, plus the
/// bookkeeping `resolve_validator` needs to know whether it is still
/// current. `CompiledSchema` is `Send + Sync` (the JSON Schema tree is
/// `Arc`-linked and read-only after `compile`), so the compiled form lives
/// here and `publish` never compiles anything.
struct ResolvedSchema {
    version: u32,
    schema_ref_id: u32,
    /// Hash of the stored text this was compiled from; with `version`,
    /// `schema_ref_id` and `schema_type` it is the identity of the compile.
    content_hash: String,
    /// `schema_registry::generation()` at the moment this was resolved (or
    /// last confirmed unchanged) - still valid iff it matches the CURRENT
    /// value when looked up. Re-stamped in place when a global bump proves
    /// this subject's effective schema did not change.
    generation: AtomicU64,
    schema_type: schema_registry::SchemaType,
    compiled: schema_registry::CompiledSchema,
    /// Estimated resident bytes (`SCHEMA_CACHE_LIMITS` accounting).
    weight: usize,
    /// `BusService::schema_cache_clock` at the last lookup; the oldest entry
    /// is evicted first.
    last_used: AtomicU64,
}

/// `schema_cache` bounds: entries, and estimated resident bytes of the
/// compiled schemas. A registry may hold far more subjects than a node ever
/// publishes to, and one XSD alone can carry up to its 16 MiB pattern budget.
///
/// The cache is shared by every org, so each org also has a share of it: an
/// org over its share evicts its own oldest entries, and when the whole cache
/// is over its bounds the org using the most evicts first, so one tenant
/// registering many large schemas cannot push the others out.
struct SchemaCacheLimits {
    entries: usize,
    bytes: usize,
    org_entries: usize,
    org_bytes: usize,
}

const SCHEMA_CACHE_LIMITS: SchemaCacheLimits = SchemaCacheLimits {
    entries: 1024,
    bytes: 256 * 1024 * 1024,
    org_entries: 128,
    org_bytes: 64 * 1024 * 1024,
};

pub struct BusService {
    /// plan-app-platform §7 W4: the TentaBus instance every table this
    /// service touches (`bus_topics`, `bus_partition_assignments`,
    /// `bus_field_policies`, `bus_schema_subjects`, `bus_schema_versions`,
    /// and every per-topic ACL row via `services::bus_authorizer::
    /// topic_acl_resource_id`) is scoped to. Kept as `String` rather than
    /// `BusInstanceId` here - every internal call site expects `&str` and
    /// `BusInstanceId` has no `Deref<Target = str>` - but the value is
    /// always a validated id: it comes straight from `BusInitConfig::
    /// instance_id`, which is the newtype.
    instance_id: String,
    bus_dir: PathBuf,
    db: DbPool,
    /// plan-app-platform §7 W4: this instance's own `tentabus.db`
    /// (`BusInitConfig::local_db`'s doc) - every `bus_groups` read/write in
    /// this file goes through this pool, never `db` (the shared platform
    /// database). Two instances therefore never share a consumer-group row
    /// even when they have the same org/topic/group names.
    local_db: DbPool,
    authorizer: Arc<dyn BusAuthorizer>,
    // Kept alive for the service's lifetime; every keyspace below borrows
    // from it. Never touched directly outside `new`.
    _fjall_db: fjall::Database,
    offsets: Arc<groups::GroupOffsetStore>,
    producer_seq: Arc<producer::ProducerSeqStore>,
    /// Durable set of DLQ records marked "handled" via `dlq_discard` - see
    /// `dlq::DiscardStore`'s doc (M1-R2 review N-5, coordinator decision 2).
    discarded: Arc<dlq::DiscardStore>,
    /// DLQ records a retry or a discard is acting on right now.
    dlq_retrying: dlq::RetryClaims,
    partitions: DashMap<PartitionKey, tentaflow_bus::Partition>,
    /// Serializes every read-check-purge-write of a topic's incarnation
    /// marker with `delete_topic`'s own purge: two partitions of one
    /// re-created topic open concurrently, and the second must not purge
    /// the directory the first just stamped. Rare (placement changes and
    /// deletes only), so one lock for all topics.
    topic_incarnation_lock: parking_lot::Mutex<()>,
    /// The incarnation each topic's log was last checked or stamped at by
    /// `ensure_topic_incarnation` in this process - the in-memory mirror of
    /// the on-disk markers, so `partition_handle` compares one map entry on
    /// every call instead of reading a file. Every call, not only on a cache
    /// miss: a handle opened for a deleted incarnation stays cached until
    /// something drops it, and a re-created topic must not be handed it.
    topic_incarnations: DashMap<TopicKey, u64>,
    round_robin: DashMap<TopicKey, AtomicU32>,
    dedup_stores: DashMap<TopicKey, Arc<dedup::MmapDedupStore>>,
    quota: quota::QuotaManager,
    /// Per-org total of stored LOG-SEGMENT bytes, backing PLAN §7.1's
    /// `max_bytes_total` ceiling. `publish` reads it as one `DashMap`
    /// lookup plus one atomic load and measures nothing itself - the hot
    /// path never touches the filesystem for this figure.
    ///
    /// ONE unit on every side: the bytes `Partition::append_batch` actually
    /// wrote into the active segment file, i.e. the length of the batch
    /// buffer `publish` handed it (batch header and per-record framing
    /// included). That is the same quantity `Partition::sealed_segments()`
    /// reports as `SealedSegmentInfo::len` and `active_segment_len()`
    /// reports for the open one - so the same quantity
    /// `retention::sweep_partition` hands back as `deleted_bytes`, and the
    /// same one `partition_stats` publishes as `PartitionStats::size_bytes`.
    /// Credits and debits therefore cancel exactly; charging payload bytes
    /// in and segment bytes out would make a topic with a rolling retention
    /// window converge on zero and quietly stop enforcing anything.
    ///
    /// Segment `.log` files only. The `.oidx`/`.tidx` indexes next to them
    /// and a dedup-enabled topic's `dedup.bin` are deliberately NOT counted:
    /// `dedup::MmapDedupStore::open` preallocates `dedup.bin` to its full
    /// derived capacity (up to `MAX_DERIVED_CAPACITY` slots), so counting it
    /// would charge a brand-new topic holding no messages hundreds of
    /// megabytes against a ceiling an operator sets to cap STORED MESSAGES.
    ///
    /// Exactly four places move it:
    /// - `seed_org_stored_bytes` (once, from `BusService::new`) measures
    ///   every org that already has topics, through the engine's own
    ///   per-partition accounting;
    /// - `publish` adds each batch it appended durably;
    /// - `run_retention_sweep` subtracts what it unlinked, once per org;
    /// - `delete_topic` subtracts the topic's own segment bytes before the
    ///   directory is removed, and `purge_org` drops the entry.
    ///
    /// A missing entry means ZERO, not "unknown": the startup seed covers
    /// every org that has topics, and an org created afterwards genuinely
    /// has no segments yet.
    ///
    /// Known blind spot: bytes a REPLICATION FOLLOWER appends
    /// (`bus::replication::follower` calls `Partition::append_replicated_
    /// async` directly, never `publish`) are not credited here, so a node
    /// that only follows a partition under-counts it until the next
    /// restart's seed picks those segments up. Every write this engine
    /// admits itself is exact.
    org_stored_bytes: DashMap<String, AtomicU64>,
    /// `publish`'s hot path must not touch SQLite once warm - one query per
    /// message at any real throughput would serialize on the single shared
    /// application database. Invalidated (removed) by `update_topic`/
    /// `delete_topic` so a config change is visible on the very next
    /// `publish`, never stale-forever. Each entry also carries the
    /// `topics::config_generation()` read before it was loaded: a change
    /// another node made, applied here by the sync materializer, moves that
    /// counter and retires every entry at once.
    ///
    /// The third element is the topic's publish statistics cell, set the
    /// first time `publish` asks for it (`topic_config_with_stats`) and by
    /// nothing else: it lives here so that `publish`, which looks the config up
    /// anyway, reaches its counters without a second lookup or an allocation,
    /// and a topic that is only read never gets one.
    topic_config_cache:
        DashMap<TopicKey, (u64, Arc<topics::TopicConfig>, OnceLock<Arc<StatsCell>>)>,
    /// PLAN-F3 §4.2: compiled-validator cache, keyed `(org_id, subject)`.
    /// `resolve_validator` re-reads the subject as soon as its captured
    /// `ResolvedSchema::generation` no longer matches
    /// `schema_registry::generation()` - bumped by every local registry
    /// write AND by `sync::core_materializer` applying a replicated one -
    /// and recompiles only when that subject's effective version or content
    /// actually changed, so a compile never happens on the publish hot path
    /// for a topic whose schema hasn't changed. Bounded by
    /// `SCHEMA_CACHE_LIMITS` (overall and per org), least recently used
    /// first. Purged for an org by `purge_org`, same as
    /// `topic_config_cache`.
    schema_cache: DashMap<TopicKey, Arc<ResolvedSchema>>,
    /// Source of `ResolvedSchema::last_used` stamps.
    schema_cache_clock: AtomicU64,
    /// One lock per subject being compiled, so concurrent misses on the same
    /// subject wait for one compile instead of each running their own.
    schema_flights: DashMap<TopicKey, Arc<std::sync::Mutex<()>>>,
    /// The refusal of a stored version that does not compile, kept for the
    /// content and registry generation it was produced for: every publish to
    /// such a topic would otherwise parse up to 256 KiB again just to fail.
    schema_failures: DashMap<TopicKey, FailedCompile>,
    schema_compiles_total: AtomicU64,
    /// PLAN-F3 §4.3: total records that failed schema validation across
    /// every mode (`warn` counts and keeps the record; `dlq` counts and
    /// quarantines it) - the schema-registry counterpart to
    /// `throttled_total`, next to it below.
    schema_violations_total: AtomicU64,
    /// Records whose schema check gave up (work budget, nesting depth)
    /// without finding them invalid; counted apart from
    /// `schema_violations_total` because they are not known to be invalid.
    schema_check_too_complex_total: AtomicU64,
    /// Records of a per-record stream dropped because a number did not rise
    /// within one call (a source that rewinds without a new epoch).
    stream_seq_regressions_total: AtomicU64,
    /// Count of failures to write a `dlq`-mode quarantine copy to
    /// `__dlq.<topic>` (topic creation or the nested `publish` call itself
    /// failing - e.g. the DLQ topic's own `max_inline_bytes`/quota). This is
    /// NOT a batch-fatal condition: the violating record is simply dropped
    /// (logged at `error`, audited) while every already-validated record in
    /// `kept` still publishes - see the DLQ-quarantine block in `publish`.
    schema_dlq_write_failures_total: AtomicU64,
    /// PLAN-F3 §5.3: memoized `SchemaKindOps::derive_subschema` output for
    /// `schema_derived_get`, keyed `(org_id, subject, version, content_hash,
    /// blake3(allowed fields joined by 0x00))` (`content_hash` added by
    /// review finding #7 - see `derived_cache_key`'s doc). A pure function
    /// of two durable inputs (the stored schema text, the stored field
    /// policy) - never persisted, capacity-bounded LRU eviction only, no
    /// generation tracking needed: a cache key already encodes every input
    /// that could change the output, so a stale entry can never exist under
    /// a different key from a fresh one.
    derived_schema_cache:
        parking_lot::Mutex<lru::LruCache<(String, String, u32, String, [u8; 32]), Arc<String>>>,
    /// Counts only cache MISSES (i.e. actual `bus_topics` reads) - a metric
    /// hook a test (or an operator dashboard) can use to prove the cache is
    /// doing its job, rather than asserting on SQLite query counts
    /// directly.
    topic_config_db_loads: AtomicU64,
    /// M2 (PLAN §8.4): total records ever accepted by `publish` across every
    /// call - feeds the Zabbix exporter's `tentaflow_bus_publish_msgs_total`.
    publish_msgs_total: AtomicU64,
    /// M2 (PLAN §8.4): total payload bytes ever accepted by `publish` -
    /// feeds `tentaflow_bus_publish_bytes_total`.
    publish_bytes_total: AtomicU64,
    /// M2 (PLAN §8.4): total records ever returned by `ConsumerHandle::
    /// fetch` - feeds `tentaflow_bus_consume_msgs_total`. Wrapped in its own
    /// `Arc` (same pattern as `group_state`/`audit_windows` below) so every
    /// `ConsumerHandle` this service opens can bump the SAME counter:
    /// `fetch` itself is a `ConsumerHandle` method, not a `BusService` one.
    consume_msgs_total: Arc<AtomicU64>,
    /// M2 (PLAN §8.4): total `publish` calls rejected by the org's quota
    /// (`QuotaExceeded`/`QuotaRequestTooLarge`) - feeds
    /// `tentaflow_bus_throttled_total`. Counts rejected CALLS, not records.
    throttled_total: AtomicU64,
    /// Cached at `new()`; refreshed only by `invalidate_environment_cache`.
    /// Removes the second per-`publish` SQLite read
    /// (`settings.node_environment`) that a naive implementation would do
    /// on every call. Encoded as `u8` (0=Dev/1=Test/2=Prod) so the
    /// read/write is a single atomic op with no lock. A change of the node's
    /// environment invalidates it on every running instance
    /// (`dispatch/environment.rs`).
    node_environment_cache: Arc<AtomicU8>,
    /// Shared with every `ConsumerHandle` this service opens (`Arc::clone`
    /// at `open_consumer` time) - the windowed quota/denial audit
    /// mechanism (`AuditWindows`'s doc) needs one shared set of counters
    /// regardless of whether the rejection happened inside a `BusService`
    /// method or a `ConsumerHandle` one.
    audit_windows: Arc<AuditWindows>,
    /// Set by `shutdown` to ask the retention/audit-flush
    /// thread `bus::init` spawned (if any) to exit at its next wake-up -
    /// checked once per tick, not preemptively, so a sweep already running
    /// always finishes.
    sweeper_shutdown: Arc<AtomicBool>,
    /// Shared with every `ConsumerHandle` this service opens - backs
    /// `fetch`'s paused-group check (see `GroupStateCache`'s doc).
    group_state: Arc<GroupStateCache>,
    /// Serializes `ConsumerHandle::commit` calls for the SAME (org, group)
    /// across different handle instances (two independent `open_consumer`
    /// calls for the same group, or two threads sharing one handle) -
    /// `commit`'s own doc used to promise "validate everything, then write
    /// everything" as an atomic unit, but the validation loop and the write
    /// loop are two separate passes with no lock between them, so a second
    /// `commit` racing in between could see stale `committed_offset` reads
    /// and interleave its own writes. A `parking_lot::Mutex` per (org,
    /// group) - not one global lock - keeps unrelated groups fully
    /// concurrent; the `Arc` lets a caller clone the lock out of the
    /// `DashMap` and drop the map's own shard guard immediately, rather
    /// than holding it for `commit`'s whole duration.
    commit_locks: CommitLocks,
    /// Shared with every `ConsumerHandle` this service opens - see
    /// `OffsetResets`' doc.
    offset_resets: Arc<OffsetResets>,
    /// `org_id -> purge count`, bumped by `block_org`. A `ConsumerHandle`
    /// snapshots the current count for its org at `open_consumer` time; if
    /// a later `commit`/`seek_to_earliest` observes a different count, the
    /// whole org was purged (GDPR/RODO) after this handle was opened, and
    /// the call must refuse to write rather than silently re-creating a
    /// fjall offset key for data `purge_org` already erased everywhere
    /// else (`GroupOffsetStore::commit`/`force_commit` have no notion of
    /// "this org was purged" on their own - they would just insert the key
    /// again). `fetch`'s own read-then-write path is separately protected
    /// by `purge_org` detaching every partition it touches (see
    /// `map_engine_error`), so it does not need this check too.
    purged_orgs: Arc<DashMap<String, u64>>,
    /// `leadership_stable`: `(org, topic, partition)` -> the epoch this node
    /// was last seen leading it under, and since when.
    leader_since: DashMap<(String, String, u32), (u32, Instant)>,
    /// Copied from `BusInitConfig::dedup_expected_rate_per_sec` at `new()`;
    /// fed into every `dedup::DedupConfig` this service builds in
    /// `dedup_store`.
    dedup_expected_rate_per_sec: u64,
    /// Side registry of every `Partition` clone a LIVE `ConsumerHandle` is
    /// holding (`ConsumerPartition::partition`), stored as a
    /// `tentaflow_bus::WeakPartition` so this map is never itself a strong
    /// owner - only the `ConsumerHandle` (and, while it is present, this
    /// service's own `partitions` map) keep the writer thread/flock alive.
    /// Populated in `open_consumer`'s phase 2, one entry appended per
    /// `(org, topic, partition)` key.
    ///
    /// Makes `delete_topic`/`purge_org`'s `detach()` reach a consumer's clone
    /// whatever became of that key in `partitions` - a consumer they miss
    /// would silently serve a deleted/purged org's data. Entries are pruned
    /// opportunistically: every push first drops dead (already-upgraded-to-
    /// `None`) weak refs for that key, so this never accumulates one entry
    /// per HISTORICAL `open_consumer` call, only one per still-live handle.
    consumer_partitions: Arc<DashMap<PartitionKey, Vec<tentaflow_bus::WeakPartition>>>,
    /// M2 (PLAN-M2 §1e): injected replication backend, set once via
    /// `set_replication` after mesh startup. `Alone` (the default) means M1
    /// behavior: every `publish`/`open_consumer`/`fetch`/`commit` call runs
    /// exactly as it did before M2; `Awaiting` refuses them until the
    /// coordinator is installed (see `ReplicationState`). `parking_lot::RwLock`
    /// rather than `ArcSwapOption`: `arc_swap::RefCnt` is only implemented for
    /// `Arc<T>` with `T: Sized` (`arc-swap` 1.7's `ref_cnt.rs`), so it cannot
    /// hold `Arc<dyn ReplicationCoordinator>` at all; a swap here happens at
    /// most once per process lifetime, so an uncontended `RwLock` read on the
    /// hot path costs nothing worth avoiding that for.
    ///
    /// Wrapped in its own `Arc` (wave 2, agent S) - not just the inner
    /// `RwLock` - so `open_consumer` can hand every `ConsumerHandle` a clone
    /// of the SAME lock (`Arc::clone`, the identical pattern
    /// `node_environment_cache` already uses): a coordinator installed or
    /// swapped after a handle was opened must be visible to that handle's
    /// next `fetch`/`commit` `role()` check immediately, not only to a
    /// freshly opened one.
    replication: Arc<parking_lot::RwLock<ReplicationState>>,
    /// M2 (PLAN-M2 §1e, `create_topic`'s replica placement / `delete_topic`'s
    /// cleanup): the ledger-backed assignment store, set once via
    /// `set_assignment_store` - separate from `replication` because a node
    /// can propose/read assignments (a SQLite+ledger concern, `assignment.
    /// rs`) before it has a live `ReplicationCoordinator` wired (a mesh+
    /// election concern, `manager.rs`), and because `ReplicationCoordinator`
    /// itself has no `place_topic`/assignment-write method (frozen wave-0
    /// contract) - see `create_topic`'s doc for why this file goes around
    /// that trait for placement instead of through it. `None` (the default)
    /// means `create_topic` never proposes any assignment, matching every
    /// other M1 behavior guarantee in this file: nothing observable changes
    /// until something explicitly wires this up.
    assignment_store:
        parking_lot::RwLock<Option<Arc<replication::assignment::SqliteLedgerAssignmentStore>>>,
    /// Held for the whole of a leader rebalance or the one-off spread
    /// (`leader_balance`): one at a time per instance on this node. Another
    /// node's run is not excluded; the plan is re-read and compared
    /// (`bus.plan_changed`) instead.
    leader_balance_run: parking_lot::Mutex<()>,
    /// The clocks and timings of the automatic return of topics to their
    /// preferred leaders (`leader_return`).
    leader_return: leader_return::LeaderReturnState,
    /// M2 (PLAN-M2 §1e, A9 debt): counts every `partition_handle` call
    /// (hit or miss) with a monotonically increasing sequence number, so
    /// `maybe_evict_lru_partition_handles` can find the truly
    /// least-recently-USED entries in `self.partitions` without touching a
    /// wall clock on the hot path. A plain `u64` counter (not per-key
    /// timestamps) is enough: eviction only ever needs a strict ORDER
    /// between keys, not an actual duration.
    partition_access: DashMap<PartitionKey, u64>,
    /// Feeds `partition_access`'s sequence numbers - `fetch_add` under no
    /// lock, since ties (two threads getting the same value) only cost a
    /// coin-flip in eviction order, never correctness.
    partition_access_clock: AtomicU64,
    /// Copied from `BusInitConfig::partition_handle_lru` at `new()` - `None`
    /// disables the eviction check in `partition_handle` entirely (M1's
    /// actual behavior, unbounded) - which is what every engine, production
    /// included, runs with today.
    partition_handle_lru: Option<usize>,
    /// Copied from `BusInitConfig::publish_ack_timeout` at `new()` - see
    /// that field's doc.
    publish_ack_timeout: Duration,
    /// The organizations' keys of hashed fields, shared with every
    /// `ConsumerHandle` this service opens.
    field_hash_keys: Arc<field_hash_key::FieldHashKeys>,
    /// The compiled writer versions and derived sub-schemas behind the read
    /// projection of Avro, Protobuf and Thrift records (`binary_projection`),
    /// shared with every `ConsumerHandle` this service opens.
    binary_projector: Arc<binary_projection::BinaryProjector>,
    /// `lag_history::TrendState` per (org, group, topic): rebuilt from the
    /// persisted samples once when the sampler starts (so a restarted node
    /// reports its trend straight away), then advanced by each new sample -
    /// neither `StatsSnapshot` (polled every few seconds) nor the per-minute
    /// sampler re-reads a day of rows per group.
    lag_trends: DashMap<(String, String, String), lag_history::TrendState>,
    /// Serializes the sampler's "is the topic still there → write its rows"
    /// step against `delete_topic`'s history delete, so a round that
    /// measured a topic just before it was deleted cannot write rows back
    /// after the delete removed them.
    lag_history_lock: parking_lot::Mutex<()>,
    /// What the other nodes last said about their bridges, per org (TB-05).
    stats_peer_bridges: replication::stats_forward::PeerBridgeCache,
    /// Test-only synchronization point: if set, taken and invoked exactly
    /// once, right after `open_consumer`'s phase 1 completes (before phase
    /// 2's side effects and the purge-epoch re-check) - lets a test
    /// deterministically land a `purge_org` call in the EXACT window the
    /// re-check exists to catch, instead of relying on real thread
    /// scheduling to reproduce a race. Always `None` outside tests.
    #[cfg(test)]
    test_open_consumer_after_phase1: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Test-only: taken and run once inside `sample_lag_history`, after the
    /// round measured its topics and before it takes `lag_history_lock` -
    /// the window a concurrent `delete_topic` must not be able to exploit.
    #[cfg(test)]
    test_sampler_after_measure: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

/// Healthy same-environment nodes counting this one: the local node always
/// counts as a replica even when the snapshot has no OTHER same-env peer yet
/// (a brand-new single-node mesh).
fn healthy_node_count(same_env_peers: usize) -> u32 {
    u32::try_from(same_env_peers)
        .unwrap_or(u32::MAX)
        .saturating_add(1)
}

/// Owner decision `9l-a-rf-default`: RF = min(3, nodes in the environment).
fn default_rf_for_nodes(nodes: u32) -> u32 {
    nodes.min(3)
}

fn check_partition_in_range(
    topic: &str,
    partition: u32,
    cfg: &topics::TopicConfig,
) -> Result<(), BusServiceError> {
    if partition >= cfg.partitions {
        return Err(BusServiceError::InvalidArgument(format!(
            "partition {partition} out of range for topic '{topic}' ({} partition(s))",
            cfg.partitions
        )));
    }
    Ok(())
}

/// One partition of a consumer group's position, read WITHOUT a consumer
/// session - see `BusService::group_lag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupPartitionLag {
    pub partition: u32,
    pub committed_offset: u64,
    pub high_watermark: u64,
    pub lag: u64,
}

/// Records still waiting in one DLQ partition - see `BusService::dlq_recency`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DlqRecency {
    /// Retained records minus the discarded ones.
    pub waiting: u64,
    /// Of `waiting`, how many arrived at or after the requested instant.
    pub arrived_since: u64,
    /// Arrival time of the newest waiting record.
    pub last_arrival_ms: Option<i64>,
}

/// Timestamp and DLQ arrival time of one stored record.
struct RecordStamp {
    timestamp_ms: i64,
    arrival_ms: i64,
}

/// Reads the record at `offset` (the first record at or after it - offsets
/// within a partition are contiguous) straight from the engine. No
/// authorization, audit or field-policy projection: callers only take
/// timestamps from it, never payload bytes. `None` past the high watermark.
fn read_record_stamp(
    reader: &tentaflow_bus::PartitionReader,
    offset: u64,
    topic: &str,
    partition: u32,
) -> Result<Option<RecordStamp>, BusServiceError> {
    let batches = reader
        .fetch_from_offset(offset, 1)
        .map_err(|e| map_engine_error(e, topic, partition))?;
    for view in &batches {
        if let Some(rv) = view.records_from(offset).next() {
            let rv = rv?;
            let timestamp_ms = view.header().base_timestamp_ms + i64::from(rv.ts_delta_ms);
            return Ok(Some(RecordStamp {
                timestamp_ms,
                arrival_ms: dlq::arrival_ms(&rv.headers, timestamp_ms),
            }));
        }
    }
    Ok(None)
}

fn environment_to_u8(env: NodeEnvironment) -> u8 {
    match env {
        NodeEnvironment::Dev => 0,
        NodeEnvironment::Test => 1,
        NodeEnvironment::Prod => 2,
    }
}

fn environment_from_u8(v: u8) -> NodeEnvironment {
    match v {
        0 => NodeEnvironment::Dev,
        1 => NodeEnvironment::Test,
        _ => NodeEnvironment::Prod,
    }
}

/// What `BusService::purge_local_topic_state` removed, for the audit line,
/// and whether the log directory really went.
struct LocalTopicPurge {
    offset_keys_purged: usize,
    producer_seq_keys_purged: usize,
    discarded_keys_purged: usize,
    groups_purged: usize,
    log_removed: std::io::Result<()>,
}

/// Whether `dir` looks like a topic's log directory: it holds a partition
/// directory (`pNNNN`) or an incarnation marker. Only a missing directory
/// holds nothing: one that cannot be read is an error.
fn holds_a_topic_log(dir: &std::path::Path) -> std::io::Result<bool> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name == TOPIC_INCARNATION_FILE
            || (name
                .strip_prefix('p')
                .is_some_and(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()))
                && entry.file_type()?.is_dir())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `<topic_dir>/incarnation`: the `topic_generation` of the incarnation the
/// directory's log belongs to (`BusService::ensure_topic_incarnation`).
const TOPIC_INCARNATION_FILE: &str = "incarnation";

/// A missing marker is incarnation 0: every log written before markers
/// existed, and every name that was never deleted.
fn read_topic_incarnation(
    bus_dir: &std::path::Path,
    org_id: &str,
    topic: &str,
) -> Result<u64, BusServiceError> {
    let path = topics::topic_dir(bus_dir, org_id, topic).join(TOPIC_INCARNATION_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => text
            .trim()
            .parse()
            .map_err(|_| BusServiceError::PartitionUnavailable {
                reason: format!("unreadable incarnation marker {}", path.display()),
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(BusServiceError::PartitionUnavailable {
            reason: format!("reading incarnation marker {}: {e}", path.display()),
        }),
    }
}

/// Written through a synced temporary file and a rename, so a crash leaves
/// either the previous marker or the new one - never a torn number that
/// would make the next open refuse the topic.
fn write_topic_incarnation(
    bus_dir: &std::path::Path,
    org_id: &str,
    topic: &str,
    topic_generation: u64,
) -> std::io::Result<()> {
    use std::io::Write;
    let dir = topics::topic_dir(bus_dir, org_id, topic);
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{TOPIC_INCARNATION_FILE}.tmp"));
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(topic_generation.to_string().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, dir.join(TOPIC_INCARNATION_FILE))?;
    std::fs::File::open(&dir)?.sync_all()
}

/// One partition's stored log bytes, read straight out of the engine's own
/// segment bookkeeping: every sealed segment's length plus the still-growing
/// active one's. Both accessors read an in-memory `RwLock`ed descriptor list
/// and an `AtomicU64` - no `stat()`, no `read_dir` - and both report the
/// segments' LOGICAL length, the exact quantity `Partition::append_batch`
/// grows by and `retention::sweep_partition` reports as `deleted_bytes`.
///
/// The same expression `partition_stats` builds `PartitionStats::size_bytes`
/// from; index files and `dedup.bin` are not segments and are not included
/// (see `BusService::org_stored_bytes`'s field doc for why that matters to a
/// user-facing byte ceiling).
fn partition_stored_bytes(part: &tentaflow_bus::Partition) -> u64 {
    let sealed: u64 = part.sealed_segments().iter().map(|s| s.len).sum();
    sealed.saturating_add(part.active_segment_len())
}

thread_local! {
    /// Set by a publish refused at `preflight` on this thread, read by
    /// `BusService::publish` to tell that refusal from a refused forward.
    static PREFLIGHT_REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl BusService {
    pub fn new(cfg: BusInitConfig) -> Result<Self, BusServiceError> {
        // plan-app-platform §7 W4 finding 4: refuse to start an engine whose
        // authorizer was wired for a DIFFERENT instance. Checked before any
        // on-disk state is touched - a mis-wired enable loop must fail
        // loudly, not open `bus_dir` for the wrong instance first.
        if let Some(authorizer_instance) = cfg.authorizer.instance_id() {
            if authorizer_instance != cfg.instance_id.as_str() {
                return Err(BusServiceError::AuthorizerInstanceMismatch {
                    engine_instance: cfg.instance_id.to_string(),
                    authorizer_instance: authorizer_instance.to_string(),
                });
            }
        }
        std::fs::create_dir_all(&cfg.bus_dir)?;
        let meta_dir = cfg.bus_dir.join("_meta");
        let fjall_db = fjall::Database::builder(&meta_dir).open()?;
        let offsets = Arc::new(groups::GroupOffsetStore::open(&fjall_db)?);
        let producer_seq = Arc::new(producer::ProducerSeqStore::open(&fjall_db)?);
        let discarded = Arc::new(dlq::DiscardStore::open(&fjall_db)?);
        let node_environment_cache = Arc::new(AtomicU8::new(environment_to_u8(
            crate::services::environment::get_node_environment(&cfg.db),
        )));
        // M1-R2 review N-1/N-7, coordinator decision 3: delete any leftover
        // `bus_groups` row for the now-retired ephemeral probe group
        // outright, on every startup - `dispatch/bus.rs`'s own `tf-`-prefix
        // filter already hides it from `GroupList`/KPI counts as defense in
        // depth, but a row that no code path can ever create again should
        // not just sit there forever either. Best-effort: a failure here
        // (e.g. `bus_groups` not migrated in yet on some unusual startup
        // ordering) must not prevent the bus service itself from starting.
        match crate::db::repository::bus_groups_delete_by_group_id(
            &cfg.local_db,
            LEGACY_PROBE_GROUP_ID,
        ) {
            Ok(0) => {}
            Ok(n) => tracing::info!(
                group_id = LEGACY_PROBE_GROUP_ID,
                rows_deleted = n,
                "bus init: purged leftover legacy probe group row(s)"
            ),
            Err(e) => tracing::warn!(
                group_id = LEGACY_PROBE_GROUP_ID,
                error = %e,
                "bus init: failed to purge leftover legacy probe group row(s)"
            ),
        }
        // Owner decision B follow-up (`SUM/tentabus/KRYTYK-M1-R5.md` b.8,
        // R5-8) used to repair any `__dlq.*` row created before `dlq::
        // dlq_topic_options` started pinning `DurabilityClass::Standard` -
        // `migrate_legacy_dlq_durability`, removed by plan-app-platform
        // §1.4/W3: that sweep read/wrote `bus_topics.durability_class`,
        // the column migration v143 (`bus_topics_add_durability_class_
        // column`) used to add. That migration was ITSELF deleted from the
        // ladder rather than repaired when `bus_topics` was rewritten for
        // multi-instance (the bus ladder never shipped, so there was no
        // live pre-fix data to protect) - with no column to ever carry a
        // "legacy critical, needs repair" signal again, this sweep's
        // premise can no longer be satisfied by any row, so it is dead
        // code rather than a sweep that would just always find zero rows.

        // PLAN §7.1 durability (`bus_org_quotas`, migration v154): a
        // `QuotaManager` starts empty, so without this replay every org an
        // operator ever configured silently falls back to
        // `QuotaConfig::default()` on restart. Best-effort and logged, like
        // the probe-group cleanup above: a database that cannot be read here
        // must not stop the engine from starting, and the defaults it falls
        // back to are the same ones it would have had anyway.
        let quota = quota::QuotaManager::new();
        match quota::load_persisted_quotas(&cfg.db, cfg.instance_id.as_str(), &quota) {
            Ok(0) => {}
            Ok(n) => tracing::info!(
                instance_id = %cfg.instance_id,
                orgs = n,
                "bus init: restored persisted org quota(s)"
            ),
            Err(e) => tracing::warn!(
                instance_id = %cfg.instance_id,
                error = %e,
                "bus init: failed to restore persisted org quotas; orgs fall back to defaults"
            ),
        }
        let field_hash_keys = Arc::new(field_hash_key::FieldHashKeys::with_cipher(
            cfg.db.clone(),
            cfg.settings_cipher.clone(),
        ));
        let binary_projector = Arc::new(binary_projection::BinaryProjector::new(
            cfg.db.clone(),
            cfg.instance_id.to_string(),
        ));
        let svc = Self {
            instance_id: cfg.instance_id.to_string(),
            bus_dir: cfg.bus_dir,
            db: cfg.db,
            local_db: cfg.local_db,
            authorizer: cfg.authorizer,
            _fjall_db: fjall_db,
            offsets,
            producer_seq,
            discarded,
            dlq_retrying: dlq::RetryClaims::default(),
            partitions: DashMap::new(),
            topic_incarnation_lock: parking_lot::Mutex::new(()),
            topic_incarnations: DashMap::new(),
            round_robin: DashMap::new(),
            dedup_stores: DashMap::new(),
            quota,
            org_stored_bytes: DashMap::new(),
            topic_config_cache: DashMap::new(),
            schema_cache: DashMap::new(),
            schema_cache_clock: AtomicU64::new(0),
            schema_flights: DashMap::new(),
            schema_failures: DashMap::new(),
            schema_compiles_total: AtomicU64::new(0),
            schema_violations_total: AtomicU64::new(0),
            schema_check_too_complex_total: AtomicU64::new(0),
            stream_seq_regressions_total: AtomicU64::new(0),
            schema_dlq_write_failures_total: AtomicU64::new(0),
            derived_schema_cache: parking_lot::Mutex::new(lru::LruCache::new(
                std::num::NonZeroUsize::new(256).expect("256 is nonzero"),
            )),
            topic_config_db_loads: AtomicU64::new(0),
            publish_msgs_total: AtomicU64::new(0),
            publish_bytes_total: AtomicU64::new(0),
            consume_msgs_total: Arc::new(AtomicU64::new(0)),
            throttled_total: AtomicU64::new(0),
            node_environment_cache,
            audit_windows: Arc::new(AuditWindows::new(AUDIT_WINDOW)),
            sweeper_shutdown: Arc::new(AtomicBool::new(false)),
            group_state: Arc::new(GroupStateCache::new()),
            commit_locks: Arc::new(DashMap::new()),
            offset_resets: Arc::new(OffsetResets::default()),
            purged_orgs: Arc::new(DashMap::new()),
            leader_since: DashMap::new(),
            dedup_expected_rate_per_sec: cfg.dedup_expected_rate_per_sec,
            consumer_partitions: Arc::new(DashMap::new()),
            replication: Arc::new(parking_lot::RwLock::new(ReplicationState::Alone)),
            assignment_store: parking_lot::RwLock::new(None),
            leader_balance_run: parking_lot::Mutex::new(()),
            leader_return: leader_return::LeaderReturnState::default(),
            partition_access: DashMap::new(),
            partition_access_clock: AtomicU64::new(0),
            partition_handle_lru: cfg.partition_handle_lru,
            publish_ack_timeout: cfg.publish_ack_timeout,
            field_hash_keys,
            binary_projector,
            lag_trends: DashMap::new(),
            lag_history_lock: parking_lot::Mutex::new(()),
            stats_peer_bridges: Default::default(),
            #[cfg(test)]
            test_open_consumer_after_phase1: std::sync::Mutex::new(None),
            #[cfg(test)]
            test_sampler_after_measure: std::sync::Mutex::new(None),
        };
        // PLAN §7.1 `max_bytes`: measure what is already on disk before the
        // first publish can be admitted. `publish` reads `org_stored_bytes`
        // as a plain map lookup and treats a missing entry as zero, so
        // WITHOUT this a restarted engine would let every org re-publish its
        // entire ceiling before the counter caught up. Best-effort and off
        // any request path - see `seed_org_stored_bytes`'s own doc.
        svc.sweep_orphan_topic_dirs();
        svc.seed_org_stored_bytes();
        Ok(svc)
    }

    /// Removes the local state of every topic directory whose topic is known to
    /// be deleted. Builds before v239 left such directories behind whenever a
    /// delete reached a node through the ledger. Runs before anything can open
    /// a partition, so no handle exists yet.
    ///
    /// A missing row is no proof: a `tentaflow.db` that was restored, replaced
    /// or has not caught up yet lists no topic either. A directory goes only
    /// when this node recorded the delete of the incarnation it belongs to
    /// (`core_materializer::topic_deleted_through`); any other one stays and
    /// is named in the log. So does one whose name is not a valid org or topic
    /// name, or that holds neither a partition directory nor an incarnation
    /// marker. An organization that is deleted is cleared as a whole
    /// (`services::org::erasure`).
    fn sweep_orphan_topic_dirs(&self) {
        let Ok(orgs) = std::fs::read_dir(&self.bus_dir) else {
            return;
        };
        for org in orgs.flatten() {
            if !org.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Some(org_id) = org.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if topics::validate_org_id(&org_id).is_err() {
                continue;
            }
            if !matches!(
                crate::db::repository::erasures::org_is_deleted(&self.db, &org_id),
                Ok(false)
            ) {
                continue;
            }
            let Ok(topic_dirs) = std::fs::read_dir(org.path()) else {
                continue;
            };
            for topic_dir in topic_dirs.flatten() {
                if !topic_dir.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let Some(name) = topic_dir.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if topics::validate_user_topic_name(&name).is_err()
                    && topics::validate_internal_topic_name(&name).is_err()
                {
                    continue;
                }
                if !holds_a_topic_log(&topic_dir.path()).unwrap_or(false) {
                    continue;
                }
                match self.log_of_a_deleted_topic(&org_id, &name) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        tracing::warn!(
                            org_id, topic = %name, error = %e,
                            "bus init: the topic of a log directory cannot be read; \
                             the directory is left alone"
                        );
                        continue;
                    }
                }
                let _incarnation = self.topic_incarnation_lock.lock();
                match self.purge_local_topic_state(&org_id, &name) {
                    Ok(LocalTopicPurge {
                        log_removed: Ok(()),
                        offset_keys_purged,
                        groups_purged,
                        ..
                    }) => tracing::info!(
                        org_id, topic = %name, offset_keys_purged, groups_purged,
                        "bus init: removed the log of a topic this node knows is deleted"
                    ),
                    Ok(LocalTopicPurge {
                        log_removed: Err(e),
                        ..
                    }) => tracing::warn!(
                        org_id, topic = %name, error = %e,
                        "bus init: log directory of a deleted topic not removed"
                    ),
                    Err(e) => tracing::warn!(
                        org_id, topic = %name, error = %e,
                        "bus init: state of a deleted topic not purged"
                    ),
                }
            }
        }
    }

    /// Whether the log directory of `name` belongs to an incarnation this node
    /// recorded the delete of. `false` for a topic that exists and for one
    /// nothing is known about.
    fn log_of_a_deleted_topic(&self, org_id: &str, name: &str) -> Result<bool, BusServiceError> {
        if crate::db::repository::bus_topic_get(&self.db, &self.instance_id, org_id, name)?
            .is_some()
        {
            return Ok(false);
        }
        let deleted_through = crate::sync::core_materializer::topic_deleted_through(
            &self.db,
            &self.instance_id,
            org_id,
            name,
        )
        .map_err(|e| BusServiceError::Db(e.to_string()))?;
        let local = read_topic_incarnation(&self.bus_dir, org_id, name)?;
        if deleted_through.is_some_and(|deleted| local <= deleted) {
            return Ok(true);
        }
        tracing::warn!(
            org_id,
            topic = %name,
            generation = local,
            "bus init: a log directory belongs to no topic this node knows, and no delete of it \
             is recorded here; it is left alone"
        );
        Ok(false)
    }

    /// The TentaBus instance every table this service touches is scoped to.
    /// `dispatch/bus.rs` reads this rather than hardcoding its own copy.
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// `self.instance_id` re-parsed as a `BusInstanceId` - used only by the
    /// handful of call sites INSIDE this file that build their own
    /// `BusCallContext` for a broker-internal call (`publish_bridge_status`)
    /// rather than reusing a caller-supplied one. `expect` is safe:
    /// `self.instance_id` is always `BusInitConfig::instance_id.to_string()`
    /// (`new()`, above), itself already a validated `BusInstanceId`.
    fn typed_instance_id(&self) -> BusInstanceId {
        BusInstanceId::parse(&self.instance_id)
            .expect("self.instance_id was validated as a BusInstanceId at construction")
    }

    /// plan-app-platform §7 W4 finding 1 / §1.7: the last-line defence for
    /// "nothing may ever mix" - called as the FIRST statement of every
    /// public method that takes a `BusCallContext`, so a caller that
    /// resolved the wrong engine (stale `bus::instance()` lookup, mis-wired
    /// gate, forged/copy-pasted context) can never write into or read from
    /// an engine addressed with someone else's instance id, even before any
    /// authorization check runs.
    fn check_instance(&self, ctx: &BusCallContext) -> Result<(), BusServiceError> {
        if ctx.instance_id.as_str() != self.instance_id {
            return Err(BusServiceError::InstanceMismatch {
                engine_instance: self.instance_id.clone(),
                ctx_instance: ctx.instance_id.to_string(),
            });
        }
        Ok(())
    }

    /// This instance's own `tentabus.db` pool (`bus_groups` only) - see
    /// `BusInitConfig::local_db`'s doc. Exposed so callers that still reach
    /// this engine through the pre-W4 `bus::global()` shim (`dispatch/
    /// bus.rs`'s consumer-group handlers) can read/write the right pool
    /// without a second lookup path.
    pub fn local_db(&self) -> &DbPool {
        &self.local_db
    }

    /// The shared platform `tentaflow.db` pool this engine was started
    /// with (`BusInitConfig::db`) - review finding F2's boot-time
    /// replication re-arm (`bus::native::start_replication_for_already_
    /// enabled_instances`) needs it and only ever holds an `Arc<BusService>`
    /// from `bus::running_instances()`, never the original `NativeAppContext`
    /// that first started this engine.
    pub fn db(&self) -> &DbPool {
        &self.db
    }

    /// The organizations' keys of hashed fields (`field_hash_key`): a read
    /// through a rule that hashes needs one, and an administrator's preview,
    /// key information and rotation act on it.
    pub fn field_hash_keys(&self) -> &Arc<field_hash_key::FieldHashKeys> {
        &self.field_hash_keys
    }

    /// This instance's on-disk log root (`<instance data dir>/log/` once a
    /// real caller wires §7 W6's `native_on_enable`) - backs
    /// `services::metrics_export`'s per-instance `tentaflow_bus_disk_bytes`.
    pub fn bus_dir(&self) -> &std::path::Path {
        &self.bus_dir
    }

    /// M2 (PLAN-M2 §1e): installs the replication backend. Called once,
    /// from `main.rs`, AFTER the mesh is up (`bus::replication::init`,
    /// PLAN-M2 §2) - never from `bus::init` itself, since the coordinator
    /// needs a live `IrohMeshManager` to dial/accept `ALPN_BUS` streams.
    /// Overwrites any previously set coordinator (a plain `store`, not a
    /// compare-and-swap): this build never calls it more than once, and a
    /// future re-election-driven reconfiguration replacing the coordinator
    /// wholesale is not a scenario PLAN-M2 describes.
    ///
    /// Wave 2 (agent S): `publish`/`open_consumer`/`fetch`/`commit`/`peek`
    /// now read `self.replication` - see `role_check`/`preflight_publish`/
    /// `await_publish_acks` below. Never called on a node with no mesh
    /// (`ReplicationState::Alone`), every one of those call paths stays
    /// byte-for-byte identical to M1 (PLAN-M2 §4.1 A1).
    pub fn set_replication(&self, coordinator: Arc<dyn ReplicationCoordinator>) {
        *self.replication.write() = ReplicationState::Installed(coordinator);
    }

    /// This engine's partitions wait for the coordinator: a mesh is configured
    /// and replication is not installed yet (`ReplicationState::Awaiting`).
    /// Leaves an installed coordinator in place.
    pub fn await_replication(&self) {
        let mut state = self.replication.write();
        if matches!(*state, ReplicationState::Alone) {
            *state = ReplicationState::Awaiting;
        }
    }

    /// No coordinator is coming because this node is a deliberate single node
    /// (`replication::router::set_mesh_expected(false)`): this engine serves
    /// its partitions alone again. Never called for a configured mesh that
    /// failed to start.
    pub fn release_replication_wait(&self) {
        let mut state = self.replication.write();
        if matches!(*state, ReplicationState::Awaiting) {
            *state = ReplicationState::Alone;
        }
    }

    /// M2 (PLAN-M2 §1f): the ONE read accessor `dispatch/bus.rs`'s
    /// `ReplicaList`/`Reassign`/`LeaderTransfer` handlers need to reach the
    /// injected coordinator - `None` means no coordinator is installed (RF=1,
    /// `hw == leo`, or one still awaited), which those handlers fall back to
    /// with an honest single-node snapshot instead of erroring. A cheap
    /// `Arc` clone under an uncontended read lock, same cost profile as
    /// every other `self.replication.read()` this file adds in wave 2.
    pub fn replication(&self) -> Option<Arc<dyn ReplicationCoordinator>> {
        self.replication.read().coordinator().cloned()
    }

    /// Whether this engine refuses its partitions because its coordinator is
    /// still awaited (`ReplicationState::Awaiting`): the diagnostics say so
    /// instead of showing the engine as a single node.
    pub fn awaits_replication(&self) -> bool {
        matches!(*self.replication.read(), ReplicationState::Awaiting)
    }

    /// Who decides this node's role, for the role checks: unlike
    /// `replication`, it tells a node with no mesh from one whose coordinator
    /// is still awaited.
    fn replication_state(&self) -> ReplicationState {
        self.replication.read().clone()
    }

    /// M2 (PLAN-M2 §1c/§1e): installs the ledger-backed assignment store
    /// `create_topic`'s replica placement and `delete_topic`/`purge_org`'s
    /// cleanup use - see `assignment_store`'s field doc for why this is
    /// separate from `set_replication`. Called once, alongside
    /// `set_replication`, from wherever wires `bus::replication::init`.
    pub fn set_assignment_store(
        &self,
        store: Arc<replication::assignment::SqliteLedgerAssignmentStore>,
    ) {
        *self.assignment_store.write() = Some(store);
    }

    /// `None` until `set_assignment_store` is called (M1 behavior: no
    /// placement, no assignment cleanup - every existing call path is
    /// unaffected).
    fn assignment_store(
        &self,
    ) -> Option<Arc<replication::assignment::SqliteLedgerAssignmentStore>> {
        self.assignment_store.read().clone()
    }

    /// Registers a `ConsumerPartition`'s `Partition` clone in
    /// `consumer_partitions` (see that field's doc) so `delete_topic`/
    /// `purge_org` can still `detach()` it even if `run_retention_sweep`
    /// has since removed the SAME key from the main `partitions` map.
    /// Prunes every already-dead weak reference for this key first, so this
    /// map's memory tracks live handles, not every `open_consumer` call
    /// this service has ever served.
    fn register_consumer_partition(&self, key: PartitionKey, part: &tentaflow_bus::Partition) {
        let mut entry = self.consumer_partitions.entry(key).or_default();
        entry.retain(|w| w.upgrade().is_some());
        entry.push(part.downgrade());
    }

    /// Detaches every still-live `Partition` this service knows a
    /// `ConsumerHandle` is holding for `org_id` (optionally further
    /// narrowed to one `topic`) - the counterpart of `partitions.retain`'s
    /// own `detach()` loop in `delete_topic`/`purge_org`, reaching handles
    /// the sweeper already dropped from the main map. Dead entries are
    /// dropped as they are found; the whole `(org[, topic])` slice of the
    /// registry is removed afterward regardless of whether anything was
    /// still live, exactly like `partitions.retain` above it.
    fn detach_consumer_partitions(&self, org_id: &str, topic: Option<&str>) {
        self.consumer_partitions.retain(|key, weak_parts| {
            if key.0 != org_id || topic.is_some_and(|t| key.1 != t) {
                return true;
            }
            for w in weak_parts.iter() {
                if let Some(part) = w.upgrade() {
                    part.detach();
                }
            }
            false
        });
    }

    /// Closes every still-live `Partition` this service knows ANY
    /// `ConsumerHandle` is holding, across every org - `shutdown`'s own use
    /// (review finding F1/F3): unlike `detach_consumer_partitions` above
    /// (scoped to one org, used by `delete_topic`/`purge_org`), a full
    /// engine shutdown must reach every entry regardless of which org it
    /// belongs to, and the directories stay (`Partition::close`).
    fn close_all_consumer_partitions(&self) {
        self.consumer_partitions.retain(|_, weak_parts| {
            for w in weak_parts.iter() {
                if let Some(part) = w.upgrade() {
                    part.close();
                }
            }
            false
        });
    }

    /// Writes one `audit_log` row per (org, action) bucket whose window has
    /// suppressed at least one occurrence (`AuditWindows::drain_suppressed`)
    /// - called by `init`'s background sweeper thread so a burst of
    /// rejections that stops mid-window still gets its tail count recorded
    /// even if no further occurrence ever arrives to trigger the lazy flush
    /// in `audit_windowed`. Also callable directly (tests, an operator
    /// tool) to flush deterministically without waiting for the window.
    pub fn flush_audit_windows(&self) {
        // The records REST's per-key windows are process-wide; this engine
        // flushes the ones written to its database, which is what writes
        // their tail on the shutdown path too (`shutdown` ends in this call).
        key_audit::flush_for(&self.db);
        for (org_id, kind, count, resource, actor) in self.audit_windows.drain_suppressed() {
            let _ = crate::db::repository::log_audit(
                &self.db,
                actor.as_deref(),
                None,
                kind,
                resource.as_deref(),
                Some(&format!("{} count={count}", audit_details(&org_id, None))),
                None,
                None,
            );
        }
    }

    /// Records one occurrence of a windowed audit `kind` for `ctx.org_id`
    /// and writes it to `audit_log` immediately if `AuditWindows::record`
    /// says this occurrence is not suppressed  - the
    /// single call site every `bus.quota.exceeded`/`bus.produce.denied`/
    /// `bus.consume.denied` emission in `BusService` goes through
    /// (`ConsumerHandle::revalidate`'s own `bus.consume.denied` uses the
    /// same underlying `write_windowed_audit`, since it has no `&BusService`
    /// to call this method on), so the windowing behavior lives in exactly
    /// one place.
    fn audit_windowed(
        &self,
        ctx: &BusCallContext,
        kind: &'static str,
        resource: Option<&str>,
        extra: Option<&str>,
    ) {
        write_windowed_audit(
            &self.db,
            &self.audit_windows,
            ctx.audit_actor().as_deref(),
            &ctx.org_id,
            kind,
            resource,
            extra,
        );
    }

    /// plan-app-platform §1.2 (review round F1 remediation): asks the
    /// background sweeper thread `init` spawned (if any) to stop at its
    /// next wake-up (a no-op if no `retention_interval` was configured -
    /// no thread was ever spawned), flushes any pending windowed audit
    /// occurrences immediately rather than waiting for that wake-up (or the
    /// independent audit-flush timer's own tick) to get around to it, and
    /// - the part this method gained when it was renamed from
    /// `stop_background_sweeper` - eagerly releases every OTHER resource
    /// this service can reach through `&self`: every cached partition
    /// handle this node opened for `publish`/`open_consumer` (`partitions`
    /// - each carries its own writer thread + flock; `Partition::close` writes
    /// the last of its small files, since a handle somebody still holds writes
    /// nothing after it), every partition a still-
    /// open `ConsumerHandle` is separately holding (`consumer_partitions`,
    /// weak-tracked precisely so this reaches handles the sweeper already
    /// dropped from `partitions` - see that field's doc), and the hot-path
    /// caches (`dedup_stores`, `round_robin`, `topic_config_cache`,
    /// `schema_cache`) so nothing here can serve a stale entry to whatever
    /// opens next over the same `bus_dir`. Called once, by `stop_instance`,
    /// right before the registry drops its own strong `Arc<BusService>`
    /// reference. Idempotent - clearing an already-empty map, or detaching
    /// an already-detached partition, is a documented no-op on both sides.
    ///
    /// Cannot (from `&self`) literally drop `_fjall_db`/`offsets`/
    /// `producer_seq`/`discarded` - `fjall::Database` is
    /// `Arc<DatabaseInner>` internally (the OS-level advisory lock over
    /// `<bus_dir>/_meta/.lock` lives on the LAST clone standing, not on any
    /// ONE of the four fields here that each hold their own clone), and
    /// re-plumbing those fields behind `Option`/interior mutability to
    /// allow an explicit `&self` drop would touch nearly every method in
    /// this 14k-line file for a lock that already releases correctly once
    /// every STRONG `Arc<BusService>` reference is gone. That is this
    /// method's real job together with `stop_instance`'s own registry
    /// removal: `bus::replication::glue`'s `Weak<dyn PartitionProvider>`
    /// fix (review finding F1a) is what makes "every strong reference is
    /// gone" actually achievable - before it, `GlueLeaderFactory`/
    /// `GlueFollowerFactory` held a STRONG clone of this exact
    /// `Arc<BusService>` (as `Arc<dyn PartitionProvider>`) inside the very
    /// `ReplicationManager` this service's own `replication` field also
    /// strongly holds (`set_replication`), a self-contained cycle no amount
    /// of external cleanup could ever have broken.
    ///
    /// Review finding F3 (closed, NOT by this method): a `ConsumerHandle`
    /// opened through the WASM host-function surface (`addon::
    /// host_functions::bus`'s `CONSUMERS` registry, keyed by the WASM addon
    /// that opened it, not by this instance) holds its OWN `offsets:
    /// Arc<groups::GroupOffsetStore>` clone, independent of the
    /// `partitions`/`consumer_partitions` maps THIS method clears - left
    /// alone, that clone could keep the SAME `_meta` fjall lock alive for
    /// up to that module's own `CONSUMER_IDLE_TIMEOUT` (300 s) after this
    /// method returns. This method does not and cannot reach that registry
    /// (it lives in a different module, keyed by addon rather than
    /// instance); the caller closes it instead - `bus::native::native_on_
    /// disable` calls `addon::host_functions::bus::close_consumers_for_
    /// instance` BEFORE `bus::stop_instance` (which is what calls this
    /// method), so every one of this instance's own open WASM consumer
    /// handles is already gone from that registry by the time this method
    /// ever runs.
    pub fn shutdown(&self) {
        self.sweeper_shutdown.store(true, Ordering::Release);
        self.flush_audit_windows();
        self.partitions.retain(|_, v| {
            v.close();
            false
        });
        self.close_all_consumer_partitions();
        self.dedup_stores.clear();
        self.round_robin.clear();
        self.topic_config_cache.clear();
        self.schema_cache.clear();
        self.schema_failures.clear();
    }

    pub fn quota(&self) -> &quota::QuotaManager {
        &self.quota
    }

    /// Log-segment bytes this org currently stores (see `org_stored_bytes`'s
    /// field doc). A `DashMap` lookup plus one atomic load - it measures
    /// nothing and touches no file, which is what makes it safe to call
    /// from `publish`. An org with no entry stores nothing.
    pub fn org_stored_bytes(&self, org_id: &str) -> u64 {
        self.org_stored_bytes
            .get(org_id)
            .map(|e| e.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    /// Adds `bytes` that were just appended to a segment, creating the org's
    /// entry if this is its first ever write (a missing entry means zero,
    /// not "unknown" - the startup seed already covered every org that had
    /// topics when this process began).
    fn add_org_stored_bytes(&self, org_id: &str, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.org_stored_bytes
            .entry(org_id.to_string())
            .or_insert_with(|| AtomicU64::new(0))
            .fetch_add(bytes, Ordering::Relaxed);
    }

    /// Subtracts segment bytes that no longer exist (a retention sweep's
    /// reclaim, a deleted topic's logs). `saturating_sub` is a floor against
    /// the one accounting hole the field doc names - segments a replication
    /// FOLLOWER appended were never credited here, so a sweep that deletes
    /// them can report more than this counter was ever told about. It is not
    /// a unit mismatch: credits and debits are both segment bytes.
    fn sub_org_stored_bytes(&self, org_id: &str, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if let Some(entry) = self.org_stored_bytes.get(org_id) {
            let _ = entry.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(current.saturating_sub(bytes))
            });
        }
    }

    /// Drops `org_id`'s entry, which - since a missing entry reads as zero -
    /// means "this org now stores nothing". Only `purge_org` may use it: it
    /// removes the org's WHOLE log tree, so zero is the exact answer. A
    /// partial deletion (`delete_topic`) subtracts what it removed instead,
    /// because dropping the entry there would forgive every OTHER topic's
    /// bytes as well.
    fn clear_org_stored_bytes(&self, org_id: &str) {
        self.org_stored_bytes.remove(org_id);
    }

    /// One-shot startup measurement of `org_stored_bytes` for every org that
    /// already has topics, called at the end of `BusService::new`. Without
    /// it a restarted engine would believe every org stores zero bytes and
    /// `max_bytes_total` would not bite again until the org had re-published
    /// its whole ceiling.
    ///
    /// Measures through the engine, not the filesystem: one
    /// `Partition::open` per partition directory that actually exists, then
    /// `partition_stored_bytes`. Partitions whose directory has never been
    /// created hold nothing and are skipped without opening (which also
    /// keeps this from creating log directories for topics nobody has
    /// published to yet). The handles are local to this function and dropped
    /// as it goes, so nothing is left in `self.partitions` - `new` runs
    /// before any caller can hold a handle, so there is no live partition to
    /// rejoin or disturb here.
    ///
    /// Cost is O(partitions with data) partition opens, once per process -
    /// the same work `run_retention_sweep` already does on every tick - and
    /// it is entirely off the publish path. Best-effort: every failure is
    /// logged and skipped, because an unmeasurable org must start the engine
    /// under-counted, never refuse to start.
    ///
    /// Orgs come from `list_all_org_ids` (the `organizations` table), exactly
    /// as `run_retention_sweep` enumerates them: an org with `bus_topics`
    /// rows but no `organizations` row is neither seeded here nor swept
    /// there, and starts this process at zero.
    fn seed_org_stored_bytes(&self) {
        let org_ids = match crate::db::repository::list_all_org_ids(&self.db) {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!(error = %e, "bus init: failed to list orgs for the storage-quota seed; every org starts at 0 bytes");
                return;
            }
        };
        for org_id in &org_ids {
            if topics::validate_org_id(org_id).is_err() {
                continue;
            }
            let topic_rows = match crate::db::repository::bus_topic_list(
                &self.db,
                &self.instance_id,
                org_id,
            ) {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::warn!(org_id, error = %e, "bus init: failed to list topics for the storage-quota seed");
                    continue;
                }
            };
            let mut total: u64 = 0;
            for row in topic_rows {
                let topic_name = row.name.clone();
                let cfg = match topics::TopicConfig::try_from(row) {
                    Ok(cfg) => cfg,
                    Err(e) => {
                        tracing::warn!(org_id, topic = %topic_name, error = %e, "bus init: corrupt topic row, skipped by the storage-quota seed");
                        continue;
                    }
                };
                for p in 0..cfg.partitions {
                    let dir = topics::partition_dir(&self.bus_dir, org_id, &cfg.name, p);
                    if !dir.is_dir() {
                        continue;
                    }
                    match tentaflow_bus::Partition::open(
                        &dir,
                        tentaflow_bus::RollPolicy::default(),
                        cfg.durability.to_engine(),
                        256,
                    ) {
                        Ok(part) => total = total.saturating_add(partition_stored_bytes(&part)),
                        Err(e) => tracing::warn!(
                            org_id, topic = %cfg.name, partition = p, error = %e,
                            "bus init: partition unreadable; its bytes are missing from the storage-quota seed"
                        ),
                    }
                }
            }
            if total > 0 {
                self.org_stored_bytes
                    .insert(org_id.clone(), AtomicU64::new(total));
            }
        }
    }

    /// Number of times `topic_config` actually hit SQLite (as opposed to
    /// the in-memory cache) since this service started - a test/metric hook
    /// for the "zero SQLite queries on the publish hot path after
    /// warm-up" requirement.
    pub fn topic_config_db_loads(&self) -> u64 {
        self.topic_config_db_loads.load(Ordering::Relaxed)
    }

    /// Number of times `ConsumerHandle::fetch`'s pause check actually hit
    /// SQLite (as opposed to `GroupStateCache`) since this service started
    /// - the consumption-side counterpart to `topic_config_db_loads`.
    pub fn group_state_db_loads(&self) -> u64 {
        self.group_state.db_loads.load(Ordering::Relaxed)
    }

    /// Snapshot of this service's PLAN §8.4 bus-level counters -
    /// `(publish_msgs_total, publish_bytes_total, consume_msgs_total,
    /// throttled_total)`. Feeds the Zabbix exporter's
    /// `tentaflow_bus_publish_msgs_total`/`bus_publish_bytes_total`/
    /// `bus_consume_msgs_total`/`bus_throttled_total` keys. All `Relaxed`
    /// loads - approximate under concurrent traffic, which is what a
    /// scrape-interval counter needs, not a linearizable read.
    pub fn bus_metrics_snapshot(&self) -> (u64, u64, u64, u64) {
        (
            self.publish_msgs_total.load(Ordering::Relaxed),
            self.publish_bytes_total.load(Ordering::Relaxed),
            self.consume_msgs_total.load(Ordering::Relaxed),
            self.throttled_total.load(Ordering::Relaxed),
        )
    }

    /// PLAN-F3 §4.3: total records that failed schema validation across
    /// every `warn`/`dlq` topic since this service started - the
    /// schema-registry counterpart to `bus_metrics_snapshot`'s
    /// `throttled_total`, kept as its own accessor (not folded into that
    /// tuple) since the Zabbix `tentaflow_bus_*` rollup this repo already
    /// ships (`services::metrics_export`) is a frozen 16-metric contract
    /// this task does not own; a future metrics-export change can read this
    /// the same way it reads `bus_metrics_snapshot` today.
    pub fn schema_violations_total(&self) -> u64 {
        self.schema_violations_total.load(Ordering::Relaxed)
    }

    /// Records the schema check gave up on since this service started; not
    /// part of `schema_violations_total`.
    /// Schema compiles the validator cache ran (misses that paid for one).
    pub fn schema_compiles_total(&self) -> u64 {
        self.schema_compiles_total.load(Ordering::Relaxed)
    }

    /// The highest epoch among the deduplication marks that the in route
    /// `route_id` left on `topic` (`0`: none). See `CursorStore::mark_epoch`.
    pub fn stream_mark_epoch(
        &self,
        org_id: &str,
        topic: &str,
        route_id: &str,
    ) -> Result<u32, BusServiceError> {
        self.producer_seq
            .max_epoch(org_id, topic, &bridge::stream_id_prefix(route_id))
    }

    /// Records dropped because their source number did not rise within one
    /// call (`PublishRecord::seq`): a source that goes back without a new
    /// epoch.
    pub fn stream_seq_regressions_total(&self) -> u64 {
        self.stream_seq_regressions_total.load(Ordering::Relaxed)
    }

    pub fn schema_check_too_complex_total(&self) -> u64 {
        self.schema_check_too_complex_total.load(Ordering::Relaxed)
    }

    /// Count of `dlq`-mode quarantine writes that themselves failed (see the
    /// field doc). Distinct from `schema_violations_total`: every violation
    /// increments that counter regardless of mode, while this one only ever
    /// increments when a `dlq`-mode quarantine copy could not be written.
    pub fn schema_dlq_write_failures_total(&self) -> u64 {
        self.schema_dlq_write_failures_total.load(Ordering::Relaxed)
    }

    /// Engine hot-path p99 latencies in microseconds - `(append_p99_us,
    /// fsync_p99_us)`. Delegates to the process-wide reservoirs in
    /// `tentaflow_bus::metrics` (PLAN §8.4). A free function rather than a
    /// method: those reservoirs are process-wide, not scoped to any one
    /// `BusService`/partition.
    pub fn bus_engine_p99_us() -> (u64, u64) {
        (
            tentaflow_bus::metrics::append_p99_us(),
            tentaflow_bus::metrics::fsync_p99_us(),
        )
    }

    /// Committed offset for one consumer group's (topic, partition)
    /// subscription - a thin passthrough to `self.offsets` (fjall) so the
    /// Zabbix exporter's `bus_consumer_lag_max`/`bus_consumer_lag_sum`
    /// computation (PLAN §8.4) never needs to reach into this module's
    /// private fields directly. `0` (earliest) if the group has never
    /// committed here, same as `GroupOffsetStore::committed_offset`.
    pub fn group_committed_offset(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
    ) -> Result<u64, BusServiceError> {
        self.offsets
            .committed_offset(org_id, group, topic, partition)
    }

    /// Re-reads `settings.node_environment` and refreshes the cache
    /// `publish`/`check_environment` consult. Must be
    /// called by whatever calls `sync::runtime::switch_node_environment`
    /// (tor P's dispatch hook) - this service has no way to observe that
    /// change on its own.
    pub fn invalidate_environment_cache(&self) {
        let fresh = crate::services::environment::get_node_environment(&self.db);
        self.node_environment_cache
            .store(environment_to_u8(fresh), Ordering::Release);
    }

    fn cached_environment(&self) -> NodeEnvironment {
        environment_from_u8(self.node_environment_cache.load(Ordering::Acquire))
    }

    /// Fail-closed Z12 environment fencing: a topic stamped with
    /// one environment must never accept traffic from a node currently
    /// declaring a different one (e.g. after `switch_node_environment`
    /// Test→Prod). Exposed as its own method - not inlined into `publish`
    /// - so the consumer-side agent's `open_consumer`/`fetch` work can call
    /// the exact same check.
    pub fn check_environment(&self, cfg: &topics::TopicConfig) -> Result<(), BusServiceError> {
        let node_env = self.cached_environment();
        if cfg.environment != node_env {
            return Err(BusServiceError::EnvironmentMismatch {
                topic_env: cfg.environment,
                node_env,
            });
        }
        Ok(())
    }

    /// Reads a topic's config, serving from `topic_config_cache` when
    /// possible. Returns an owned `TopicConfig` (cloned from the
    /// cached `Arc` on a hit) rather than the `Arc` itself, so every
    /// existing call site's `&TopicConfig` usage keeps working unchanged.
    /// The largest payload `publish` takes for `topic` (its `max_inline_bytes`),
    /// for callers that must not hand the engine, or the dead letters of the
    /// topic (which inherit the limit), what they would refuse.
    pub fn topic_max_inline_bytes(
        &self,
        org_id: &str,
        topic: &str,
    ) -> Result<usize, BusServiceError> {
        self.topic_config(org_id, topic).map(|c| c.max_inline_bytes)
    }

    /// What the records of `topic` are written in.
    pub fn topic_payload_format(
        &self,
        org_id: &str,
        topic: &str,
    ) -> Result<payload_format::PayloadFormat, BusServiceError> {
        let config = self.topic_config(org_id, topic)?;
        Ok(payload_format::PayloadFormat::from_content_type(
            &config.content_type,
        ))
    }

    /// The environment `topic` was created for; `None` when it cannot be read
    /// (no such topic, or the database is not answering).
    pub fn topic_environment(&self, org_id: &str, topic: &str) -> Option<NodeEnvironment> {
        self.topic_config(org_id, topic).ok().map(|c| c.environment)
    }

    fn topic_config(
        &self,
        org_id: &str,
        topic: &str,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        self.cached_topic(org_id, topic, false).map(|(cfg, _)| cfg)
    }

    /// `topic_config`, with the topic's publish statistics cell. For the
    /// publish path only: a topic that is merely looked at (a read, the admin
    /// screens) must not get a key in the recorder.
    fn topic_config_with_stats(
        &self,
        org_id: &str,
        topic: &str,
    ) -> Result<(topics::TopicConfig, Arc<StatsCell>), BusServiceError> {
        self.cached_topic(org_id, topic, true)
            .map(|(cfg, cell)| (cfg, cell.expect("the cell was asked for")))
    }

    fn cached_topic(
        &self,
        org_id: &str,
        topic: &str,
        want_cell: bool,
    ) -> Result<(topics::TopicConfig, Option<Arc<StatsCell>>), BusServiceError> {
        let key = (org_id.to_string(), topic.to_string());
        let cell_of = || traffic::recorder().topic_cell(&self.instance_id, org_id, topic);
        // Read before the row: a replicated change committed after this load
        // bumps past it, so the entry cached below is retired on the next call.
        let generation = topics::config_generation();
        if let Some(cached) = self.topic_config_cache.get(&key) {
            if cached.0 == generation {
                let cell = want_cell.then(|| cached.2.get_or_init(cell_of).clone());
                return Ok(((*cached.1).clone(), cell));
            }
        }
        self.topic_config_db_loads.fetch_add(1, Ordering::Relaxed);
        // A deleted organization is refused from the moment its status is here,
        // whether or not its topic rows are gone yet. Every publish, read and
        // look at a topic passes here, and a status that arrives retires the
        // cached entries, so the hot path asks nothing.
        if crate::db::repository::erasures::org_is_deleted(&self.db, org_id)? {
            return Err(BusServiceError::OrganizationDeleted {
                org_id: org_id.to_string(),
            });
        }
        let cfg =
            topics::get_topic(&self.db, &self.instance_id, org_id, topic)?.ok_or_else(|| {
                BusServiceError::TopicNotFound {
                    name: topic.to_string(),
                }
            })?;
        let slot = OnceLock::new();
        let cell = want_cell.then(|| slot.get_or_init(cell_of).clone());
        self.topic_config_cache
            .insert(key, (generation, Arc::new(cfg.clone()), slot));
        Ok((cfg, cell))
    }

    /// Removes `topic`'s cached config, if any, so the next `topic_config`
    /// call re-reads SQLite. Called from `update_topic`/`delete_topic`
    /// - the only two admin paths that change what `bus_topics`
    /// holds for an existing topic.
    ///
    /// Removing the entry alone is not enough: a concurrent `topic_config`
    /// that read the old row before the change committed would insert it
    /// back after this removal. Bumping the generation retires that
    /// late-inserted entry too, since it carries the generation it read.
    fn invalidate_topic_config_cache(&self, org_id: &str, topic: &str) {
        topics::bump_config_generation();
        self.topic_config_cache
            .remove(&(org_id.to_string(), topic.to_string()));
    }

    /// Everything this node keeps for one topic OUTSIDE the platform
    /// database: open partition handles, the log directory, dedup stores,
    /// cached config, consumer-group state, committed offsets, producer
    /// sequences, DLQ discard markers and `bus_groups` rows. Shared by
    /// `delete_topic` (the author of a delete) and
    /// `ensure_topic_incarnation` (every other replica, which learns of the
    /// delete only through the ledger and must not carry the old log, its
    /// leader epoch or its consumer offsets into a re-created topic of the
    /// same name) - and by the startup sweep of log directories whose topic
    /// row is gone (`sweep_orphan_topic_dirs`). Callers hold
    /// `topic_incarnation_lock`.
    ///
    /// The log directory is removed LAST and its failure is returned (a
    /// directory that does not exist is not one): a caller about to reuse
    /// the name must not stamp a new incarnation over a log it could not
    /// remove - on Windows an open file handle is enough to keep it.
    fn purge_local_topic_state(
        &self,
        org_id: &str,
        name: &str,
    ) -> Result<LocalTopicPurge, BusServiceError> {
        self.topic_incarnations
            .remove(&(org_id.to_string(), name.to_string()));
        self.partitions.retain(|k, v| {
            if k.0 == org_id && k.1 == name {
                v.detach();
                false
            } else {
                true
            }
        });
        self.detach_consumer_partitions(org_id, Some(name));
        self.wait_for_commits(org_id);
        // Dedup stores are mmapped: dropping the `Arc` here unmaps the file
        // before it is unlinked below, rather than leaving the mapping open
        // against a deleted inode.
        self.dedup_stores
            .remove(&(org_id.to_string(), name.to_string()));
        self.invalidate_topic_config_cache(org_id, name);
        self.round_robin
            .remove(&(org_id.to_string(), name.to_string()));
        self.group_state.remove_topic(org_id, name);
        self.offset_resets.remove_topic(org_id, name);
        let offset_keys_purged = self.offsets.purge_topic(org_id, name)?;
        let producer_seq_keys_purged = self.producer_seq.purge_topic(org_id, name)?;
        // A no-op scan (0 rows) when `name` never had any discard markers
        // (i.e. it is not a DLQ topic, or is one nobody ever discarded a
        // record on) - mirrors `offsets`/`producer_seq` above, which pay
        // the same harmless empty-prefix-scan cost for every non-DLQ topic
        // deleted (M1-R2 review N-5, coordinator decision 2).
        let discarded_keys_purged = self.discarded.purge_topic(org_id, name)?;
        let groups_purged =
            crate::db::repository::bus_groups_delete_by_topic(&self.local_db, org_id, name)?;
        // Best-effort: stale history of a deleted topic only ever shows up in
        // a re-created topic of the same name, which pruning clears in 24 h.
        // Under `lag_history_lock`, after the `bus_topics` row is gone: a
        // sampling round either wrote before this delete or sees the topic
        // missing and drops its rows (`sample_lag_history`).
        {
            let _history = self.lag_history_lock.lock();
            if let Err(e) = lag_history::delete_topic(&self.local_db, org_id, name) {
                tracing::warn!(topic = %name, error = %e, "lag history: delete for topic failed");
            }
        }
        self.lag_trends
            .retain(|(org, _, topic), _| !(org == org_id && topic == name));
        let dir = topics::topic_dir(&self.bus_dir, org_id, name);
        let log_removed = match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
        Ok(LocalTopicPurge {
            offset_keys_purged,
            producer_seq_keys_purged,
            discarded_keys_purged,
            groups_purged,
            log_removed,
        })
    }

    /// Waits out every commit of `org_id` that is being written. A commit checks
    /// under its group's mutex that its partition is still attached, so after
    /// the partitions are detached and this returns no commit can write an
    /// offset of the deleted topic behind the purge - a topic created again
    /// under the name would start its groups there and skip records.
    fn wait_for_commits(&self, org_id: &str) {
        let locks: Vec<_> = self
            .commit_locks
            .iter()
            .filter(|e| e.key().0 == org_id)
            .map(|e| Arc::clone(e.value()))
            .collect();
        for lock in locks {
            drop(lock.lock());
        }
    }

    /// Makes sure the local log of `topic` belongs to incarnation
    /// `topic_generation` before any handle is opened on it from disk -
    /// every such open goes through `partition_handle`, whichever path asks
    /// (a replication handle for a placement, a local publish, the creator's
    /// own first write).
    ///
    /// A delete that reaches this node through the ledger removes the
    /// topic row and its placements, but not the log: that lives in this
    /// process, not in the database the materializer writes. Without this
    /// check a re-created topic would reopen the deleted incarnation's
    /// segments - its records, and its persisted leader epoch, which then
    /// refuses the new incarnation's epoch-1 leader as stale - on a replica
    /// and on the node that re-creates it alike.
    ///
    /// Older local incarnation: purged, then the new one is recorded - only
    /// once the purge really removed the old log. Newer local incarnation
    /// than asked for: refused, with the cached config dropped, since a
    /// stale cached config is how a caller ends up asking for an old one.
    pub(crate) fn ensure_topic_incarnation(
        &self,
        org_id: &str,
        topic: &str,
        topic_generation: u64,
    ) -> Result<(), BusServiceError> {
        let _incarnation = self.topic_incarnation_lock.lock();
        // A call that read the topic before its delete reached this node gets
        // here after the data was removed: without this it would make the
        // directory of a deleted topic again, with nothing left to remove it.
        // Asked under the lock the removal holds, and only on the first open
        // of a topic.
        match crate::db::repository::bus_topic_get(&self.db, &self.instance_id, org_id, topic)? {
            Some(row) if row.generation == topic_generation => {}
            // Made again meanwhile: stamping the asked one would claim the name
            // for an incarnation that is gone.
            Some(row) if row.generation > topic_generation => {
                self.invalidate_topic_config_cache(org_id, topic);
                return Err(BusServiceError::PartitionUnavailable {
                    reason: format!(
                        "topic '{topic}' was asked for incarnation {topic_generation}, \
                         the topic is at {}",
                        row.generation
                    ),
                });
            }
            _ => {
                return Err(BusServiceError::TopicNotFound {
                    name: topic.to_string(),
                })
            }
        }
        let local = read_topic_incarnation(&self.bus_dir, org_id, topic)?;
        if local == topic_generation {
            self.topic_incarnations
                .insert((org_id.to_string(), topic.to_string()), local);
            return Ok(());
        }
        // No marker and no log: nothing of an older incarnation is here -
        // this is the topic's first open on this node. Only stamped: purging
        // now would take what the current incarnation already keeps outside
        // the log (a consumer group opened before the first write, a dedup
        // store) with it.
        let topic_dir = topics::topic_dir(&self.bus_dir, org_id, topic);
        let first_open = local == 0
            && !holds_a_topic_log(&topic_dir).map_err(|e| BusServiceError::PartitionUnavailable {
                reason: format!("reading the log directory {}: {e}", topic_dir.display()),
            })?;
        if first_open {
            write_topic_incarnation(&self.bus_dir, org_id, topic, topic_generation).map_err(
                |e| BusServiceError::PartitionUnavailable {
                    reason: format!("recording the incarnation of topic '{topic}': {e}"),
                },
            )?;
            self.topic_incarnations
                .insert((org_id.to_string(), topic.to_string()), topic_generation);
            return Ok(());
        }
        if local > topic_generation {
            self.invalidate_topic_config_cache(org_id, topic);
            return Err(BusServiceError::PartitionUnavailable {
                reason: format!(
                    "topic '{topic}' was asked for incarnation {topic_generation}, \
                     older than the local log's {local}"
                ),
            });
        }
        let released_bytes = self.topic_log_bytes(org_id, topic);
        let purged = self.purge_local_topic_state(org_id, topic)?;
        if let Err(e) = purged.log_removed {
            // The handles and the per-topic state are gone, the files are
            // not. Not stamped and the bytes stay counted: the next open
            // retries the purge and releases them then.
            return Err(BusServiceError::PartitionUnavailable {
                reason: format!(
                    "the log of a deleted incarnation of topic '{topic}' could not be removed: {e}"
                ),
            });
        }
        self.sub_org_stored_bytes(org_id, released_bytes);
        write_topic_incarnation(&self.bus_dir, org_id, topic, topic_generation).map_err(|e| {
            BusServiceError::PartitionUnavailable {
                reason: format!("recording the incarnation of topic '{topic}': {e}"),
            }
        })?;
        self.topic_incarnations
            .insert((org_id.to_string(), topic.to_string()), topic_generation);
        tracing::info!(
            org_id,
            topic,
            previous_generation = local,
            topic_generation,
            released_bytes,
            offset_keys_purged = purged.offset_keys_purged,
            producer_seq_keys_purged = purged.producer_seq_keys_purged,
            groups_purged = purged.groups_purged,
            "bus: dropped the local log of a deleted topic incarnation"
        );
        Ok(())
    }

    /// A removal of the topic's data that ran between the incarnation check of
    /// `partition_handle` and its open took every handle there was, not the one
    /// that open then made - which would keep a directory of the deleted topic,
    /// without a marker and with nothing left to remove it. The removal drops
    /// the incarnation this process recorded, so a record that no longer names
    /// `topic_generation` says it ran; the fresh handle goes then, and with it
    /// the directory, unless a later incarnation already claimed the name.
    fn drop_handle_of_a_removed_incarnation(
        &self,
        key: &(String, String, u32),
        topic_generation: u64,
    ) -> Result<(), BusServiceError> {
        let (org_id, topic, _) = key;
        let recorded = |service: &Self| {
            service
                .topic_incarnations
                .get(&(org_id.clone(), topic.clone()))
                .map(|g| *g)
        };
        if recorded(self) == Some(topic_generation) {
            return Ok(());
        }
        let _incarnation = self.topic_incarnation_lock.lock();
        let now = recorded(self);
        if now == Some(topic_generation) {
            return Ok(());
        }
        if let Some((_, part)) = self.partitions.remove(key) {
            part.detach();
        }
        let dir = topics::topic_dir(&self.bus_dir, org_id, topic);
        if now.is_none() && !dir.join(TOPIC_INCARNATION_FILE).exists() {
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(org_id, topic, error = %e, "bus: a directory opened for a deleted topic was not removed");
                }
            }
        }
        Err(BusServiceError::TopicNotFound {
            name: topic.clone(),
        })
    }

    /// Stored bytes of every partition this topic has on disk, in the unit
    /// the org's counter uses (`partition_stored_bytes`: logical segment
    /// lengths - the files themselves can be preallocated past them). Read
    /// from each partition directory that EXISTS rather than from the topic
    /// row, which after a re-creation describes the new incarnation and may
    /// have another partition count; an open handle is read in place, any
    /// other directory is opened just long enough to read it.
    fn topic_log_bytes(&self, org_id: &str, topic: &str) -> u64 {
        let Ok(entries) = std::fs::read_dir(topics::topic_dir(&self.bus_dir, org_id, topic)) else {
            return 0;
        };
        let mut total: u64 = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(p) = name
                .to_str()
                .and_then(|n| n.strip_prefix('p'))
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let key = (org_id.to_string(), topic.to_string(), p);
            let open = self
                .partitions
                .get(&key)
                .map(|part| part.clone())
                .or_else(|| {
                    self.consumer_partitions
                        .get(&key)
                        .and_then(|weak_parts| weak_parts.iter().find_map(|w| w.upgrade()))
                });
            let bytes = match open {
                Some(part) => partition_stored_bytes(&part),
                None => match tentaflow_bus::Partition::open(
                    &entry.path(),
                    tentaflow_bus::RollPolicy::default(),
                    tentaflow_bus::Durability::Os,
                    256,
                ) {
                    Ok(part) => partition_stored_bytes(&part),
                    Err(e) => {
                        tracing::warn!(
                            org_id, topic, partition = p, error = %e,
                            "bus: partition unreadable; its bytes stay on the org's storage counter"
                        );
                        0
                    }
                },
            };
            total = total.saturating_add(bytes);
        }
        total
    }

    /// Opens (or returns the already-open) `Partition` for `(org, topic,
    /// partition)`. Uses `DashMap::entry(..).or_try_insert_with`
    /// instead of a separate `get` + `insert` so two threads racing to
    /// first-open the SAME fresh partition serialize on that entry's shard
    /// lock rather than both calling `Partition::open` concurrently - the
    /// second of which would otherwise fail with `PartitionLocked` purely
    /// from `flock`'s well-known same-process, different-fd contention,
    /// not any real conflict.
    ///
    /// On a cache MISS, first checks `consumer_partitions` (see that
    /// field's doc) for a still-live `Partition` a `ConsumerHandle` is
    /// already holding for this exact key before opening a fresh one from
    /// disk: a second `Partition::open` on the same directory fails with
    /// `PartitionLocked` (a real outage) for as long as the first handle
    /// lives. An entry somebody holds does not leave `self.partitions` in the
    /// first place (`close_if_unused`).
    fn partition_handle(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        cfg: &topics::TopicConfig,
    ) -> Result<tentaflow_bus::Partition, BusServiceError> {
        let key = (org_id.to_string(), topic.to_string(), partition);
        // Before the entry below is taken: the purge this may run walks
        // `self.partitions` itself.
        let checked = self
            .topic_incarnations
            .get(&(org_id.to_string(), topic.to_string()))
            .map(|g| *g);
        if checked != Some(cfg.generation) {
            self.ensure_topic_incarnation(org_id, topic, cfg.generation)?;
        }
        let mut opened = false;
        let part = {
            let entry = self.partitions.entry(key.clone()).or_try_insert_with(|| {
                if let Some(live) = self
                    .consumer_partitions
                    .get(&key)
                    .and_then(|weak_parts| weak_parts.iter().find_map(|w| w.upgrade()))
                {
                    return Ok(live);
                }
                let dir = topics::partition_dir(&self.bus_dir, org_id, topic, partition);
                opened = true;
                tentaflow_bus::Partition::open(
                    &dir,
                    tentaflow_bus::RollPolicy::default(),
                    cfg.durability.to_engine(),
                    256,
                )
            })?;
            entry.clone()
        };
        if opened {
            self.drop_handle_of_a_removed_incarnation(&key, cfg.generation)?;
        }
        // M2 (PLAN-M2 §1e, A9 debt): record this access and, if
        // `partition_handle_lru` is configured, evict idle handles above
        // the cap. `None` - which is every construction in the tree,
        // `native_on_enable` included - skips both entirely, leaving M1's
        // unbounded behavior.
        if let Some(cap) = self.partition_handle_lru {
            self.partition_access.insert(
                key.clone(),
                self.partition_access_clock.fetch_add(1, Ordering::Relaxed),
            );
            self.maybe_evict_lru_partition_handles(cap, &key);
        }
        Ok(part)
    }

    /// See `partition_handle_lru`'s field doc and `partition_access`'s. Only
    /// ever called with `self.partition_handle_lru == Some(cap)`. Never
    /// evicts `keep` (the key the caller that triggered this pass is about
    /// to use), a key a live `ConsumerHandle` still references
    /// (`consumer_partitions`), or a key the coordinator currently reports
    /// as `Leader`/`Follower` (an active replication stream, not an idle
    /// handle - `role()` doubles as the "is this handle idle" oracle here).
    /// Best-effort: a handle this pass cannot safely evict just stays open
    /// past `cap` until a later call finds it evictable.
    fn maybe_evict_lru_partition_handles(&self, cap: usize, keep: &PartitionKey) {
        let len = self.partitions.len();
        if len <= cap {
            return;
        }
        let coordinator = self.replication();
        let mut candidates: Vec<(PartitionKey, u64)> = self
            .partition_access
            .iter()
            .filter(|e| e.key() != keep)
            .map(|e| (e.key().clone(), *e.value()))
            .collect();
        candidates.sort_by_key(|(_, seq)| *seq);
        let mut to_evict = len - cap;
        for (key, _) in candidates {
            if to_evict == 0 {
                break;
            }
            if !self.partitions.contains_key(&key) {
                continue;
            }
            let has_live_consumer = self
                .consumer_partitions
                .get(&key)
                .is_some_and(|weak_parts| weak_parts.iter().any(|w| w.upgrade().is_some()));
            if has_live_consumer {
                continue;
            }
            if let Some(coordinator) = &coordinator {
                match coordinator.role(&key.0, &key.1, key.2) {
                    PartitionRole::Leader { .. } | PartitionRole::Follower { .. } => continue,
                    PartitionRole::Unavailable { .. } => {}
                }
            }
            if self.close_if_unused(&key) {
                self.partition_access.remove(&key);
                to_evict -= 1;
            }
        }
    }

    /// Lets go of the handle of `key` unless somebody else holds it too - a
    /// replica, a publish, a consumer. The removal of a topic or an organization
    /// has to reach every handle that lives (`Partition::detach`), and the next
    /// caller must get that handle: its directory cannot be opened twice.
    fn close_if_unused(&self, key: &PartitionKey) -> bool {
        self.partitions
            .remove_if(key, |_, part| !part.is_shared())
            .is_some()
    }

    /// Opens (or returns the already-open) dedup store for `(org, topic)`.
    /// Uses `DashMap::entry(..).or_try_insert_with` - the same fix
    /// `partition_handle` applies for the identical race: two threads
    /// publishing concurrently to a freshly dedup-enabled topic used to
    /// both call `MmapDedupStore::open` on the same path, and the loser got
    /// `io::ErrorKind::WouldBlock` from the file's advisory lock (a false
    /// failure - there is no real conflict, just two opens racing the same
    /// first-open) instead of sharing the winner's handle.
    fn dedup_store(
        &self,
        org_id: &str,
        topic: &str,
        cfg: &topics::TopicConfig,
    ) -> Result<Arc<dedup::MmapDedupStore>, BusServiceError> {
        let key = (org_id.to_string(), topic.to_string());
        let entry = self.dedup_stores.entry(key).or_try_insert_with(|| {
            let dir = topics::topic_dir(&self.bus_dir, org_id, topic);
            std::fs::create_dir_all(&dir)?;
            let store = dedup::MmapDedupStore::open(
                &dir.join("dedup.bin"),
                dedup::DedupConfig {
                    ttl_ms: cfg.dedup_window_ms,
                    expected_rate_per_sec: self.dedup_expected_rate_per_sec,
                    ..Default::default()
                },
            )?;
            Ok::<_, std::io::Error>(Arc::new(store))
        })?;
        Ok(entry.clone())
    }

    // ---- SUM/tentabus/PLAN-F3.md §4: schema registry enforcement ---------

    /// Resolves and caches the effective subject/version, INCLUDING its
    /// compiled validator (see `ResolvedSchema`'s doc: the compiled form
    /// lives in the cache entry itself, so `publish` never compiles
    /// anything on the hot path - only a cache miss or a stale generation
    /// pays the recompile cost here), for `subject` (`schema_cache`, keyed
    /// `(org_id, subject)`).
    /// `None` means the subject does not currently resolve to an effective
    /// schema (missing or version-less; deprecated still resolves -
    /// `registry::resolve_effective`'s exact contract) - the caller
    /// (`publish`) turns that into a loud `SchemaNotFound`, never a silent
    /// "treat as off". A cache hit is only served when its captured
    /// `generation` still matches `schema_registry::generation()`'s CURRENT
    /// value - bumped by every local registry write and by the mesh
    /// materializer applying a replicated one (PLAN-F3 §4.2/R3), so a
    /// publisher on a different node than the one that just registered a
    /// new version still validates against a schema at most one lookup
    /// stale.
    fn resolve_validator(
        &self,
        org_id: &str,
        subject: &str,
    ) -> Result<Option<Arc<ResolvedSchema>>, BusServiceError> {
        let key: TopicKey = (org_id.to_string(), subject.to_string());
        let current_generation = schema_registry::generation();
        if let Some(entry) = self.schema_cache.get(&key) {
            if entry.generation.load(Ordering::Acquire) == current_generation {
                self.touch_schema(&entry);
                return Ok(Some(entry.clone()));
            }
        }
        let Some(effective) = schema_registry::registry::resolve_effective(
            &self.db,
            &self.instance_id,
            org_id,
            subject,
        )?
        else {
            self.schema_cache.remove(&key);
            self.schema_failures.remove(&key);
            return Ok(None);
        };
        let content_hash = schema_registry::content_hash(&effective.schema_text);
        // The generation is process-global, so it also moves for an
        // unrelated subject or org. Re-reading this subject's row is cheap;
        // recompiling every subject after each registry write is not.
        let unchanged = |entry: &ResolvedSchema| {
            entry.version == effective.version
                && entry.schema_ref_id == effective.schema_ref_id
                && entry.schema_type == effective.schema_type
                && entry.content_hash == content_hash
        };
        let confirm = |entry: &Arc<ResolvedSchema>| {
            entry
                .generation
                .store(current_generation, Ordering::Release);
            self.touch_schema(entry);
            entry.clone()
        };
        if let Some(entry) = self.schema_cache.get(&key) {
            if unchanged(&entry) {
                return Ok(Some(confirm(&entry)));
            }
        }
        // Concurrent misses on one subject wait here: the first compiles, the
        // rest find its entry. The map entry is created and cloned under the
        // shard lock, so removing an unused flight below cannot race a joiner.
        let flight = self.schema_flights.entry(key.clone()).or_default().clone();
        let outcome = {
            let _compiling = flight.lock().unwrap_or_else(|e| e.into_inner());
            match self.schema_cache.get(&key).filter(|e| unchanged(e)) {
                Some(entry) => Ok(confirm(&entry)),
                None => match self.schema_failures.get(&key).filter(|f| {
                    f.content_hash == content_hash && f.generation == current_generation
                }) {
                    Some(failed) => Err(BusServiceError::InvalidArgument(failed.error.clone())),
                    None => self.compile_schema(
                        &key,
                        subject,
                        effective,
                        content_hash,
                        current_generation,
                    ),
                },
            }
        };
        drop(flight);
        self.schema_flights
            .remove_if(&key, |_, f| Arc::strong_count(f) == 1);
        outcome.map(Some)
    }

    /// Compiles `effective` and caches it. Every schema that reached storage
    /// compiled once at registration, but a version stored under looser rules
    /// (an older parser, or a kind that was only stored) may not compile now:
    /// that fails with `STORED_SCHEMA_UNREADABLE` instead of a verdict.
    fn compile_schema(
        &self,
        key: &TopicKey,
        subject: &str,
        effective: schema_registry::registry::EffectiveSchema,
        content_hash: String,
        current_generation: u64,
    ) -> Result<Arc<ResolvedSchema>, BusServiceError> {
        self.schema_compiles_total.fetch_add(1, Ordering::Relaxed);
        let compiled = match effective.schema_type.ops().compile(&effective.schema_text) {
            Ok(compiled) => {
                self.schema_failures.remove(key);
                compiled
            }
            Err(e) => {
                let error = format!(
                    "subject '{subject}' v{}: {STORED_SCHEMA_UNREADABLE}: {e}",
                    effective.version
                );
                self.schema_failures.insert(
                    key.clone(),
                    FailedCompile {
                        content_hash,
                        generation: current_generation,
                        error: error.clone(),
                    },
                );
                return Err(BusServiceError::InvalidArgument(error));
            }
        };
        let weight = effective
            .schema_text
            .len()
            .saturating_mul(4)
            .saturating_add(compiled.extra_bytes());
        let resolved = Arc::new(ResolvedSchema {
            version: effective.version,
            schema_ref_id: effective.schema_ref_id,
            content_hash,
            generation: AtomicU64::new(current_generation),
            schema_type: effective.schema_type,
            compiled,
            weight,
            last_used: AtomicU64::new(self.schema_cache_clock.fetch_add(1, Ordering::Relaxed)),
        });
        self.schema_cache.insert(key.clone(), resolved.clone());
        self.evict_schema_cache(key, &SCHEMA_CACHE_LIMITS);
        Ok(resolved)
    }

    fn touch_schema(&self, entry: &ResolvedSchema) {
        entry.last_used.store(
            self.schema_cache_clock.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
    }

    /// Drops entries until the cache fits `limits`, never `keep` (the one
    /// just inserted). An org over its own share loses its least recently
    /// used entry first; when only the overall bounds are exceeded, the org
    /// holding the most loses its oldest entry. Runs only on a miss, which
    /// already paid for a compile, so a scan is affordable.
    fn evict_schema_cache(&self, keep: &TopicKey, limits: &SchemaCacheLimits) {
        loop {
            let mut total = (0usize, 0usize);
            let mut per_org: std::collections::HashMap<String, (usize, usize)> =
                std::collections::HashMap::new();
            let mut oldest: std::collections::HashMap<String, (u64, TopicKey)> =
                std::collections::HashMap::new();
            for entry in self.schema_cache.iter() {
                let weight = entry.value().weight;
                total = (total.0 + 1, total.1.saturating_add(weight));
                let used = per_org.entry(entry.key().0.clone()).or_default();
                *used = (used.0 + 1, used.1.saturating_add(weight));
                if entry.key() == keep {
                    continue;
                }
                let stamp = entry.value().last_used.load(Ordering::Relaxed);
                let slot = oldest.entry(entry.key().0.clone());
                match slot {
                    std::collections::hash_map::Entry::Occupied(mut o) if stamp < o.get().0 => {
                        o.insert((stamp, entry.key().clone()));
                    }
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert((stamp, entry.key().clone()));
                    }
                    std::collections::hash_map::Entry::Occupied(_) => {}
                }
            }
            let over_share = per_org
                .iter()
                .filter(|(org, (n, b))| {
                    oldest.contains_key(*org) && (*n > limits.org_entries || *b > limits.org_bytes)
                })
                .map(|(org, _)| org)
                .next();
            let victim_org = match over_share {
                Some(org) => org.clone(),
                None if total.0 > limits.entries || total.1 > limits.bytes => {
                    let by_bytes = total.1 > limits.bytes;
                    let heaviest = per_org
                        .iter()
                        .filter(|(org, _)| oldest.contains_key(*org))
                        .max_by_key(|(org, (n, b))| {
                            (if by_bytes { *b } else { *n }, (*org).clone())
                        });
                    match heaviest {
                        Some((org, _)) => org.clone(),
                        None => return,
                    }
                }
                None => return,
            };
            if let Some((_, victim)) = oldest.remove(&victim_org) {
                self.schema_cache.remove(&victim);
            }
        }
    }

    /// PLAN-F3 §5.4: derives the sub-schema `subject`/`version` (`None` =
    /// latest) projects to under the STORED field policy for
    /// `(topic, subject_type, subject_id, direction)` - never a raw
    /// `allowed_fields` list from the caller (a structure-enumeration
    /// attack the plan explicitly calls out: a caller with only read-tier
    /// access could otherwise binary-search a schema's shape field by
    /// field). `subject_type`/`subject_id` name the POLICY ROW to project
    /// against, not the caller's own identity - same two-tier addressing
    /// `bus_field_policies`' primary key already uses, resolved with a
    /// direct point lookup (`repository::bus_field_policy_get`) rather than
    /// `field_policies::resolve`'s actor-based precedence, since the caller
    /// here names the exact row explicitly instead of asking "what applies
    /// to me".
    pub fn schema_derived_get(
        &self,
        ctx: &BusCallContext,
        subject: &str,
        version: Option<u32>,
        topic: &str,
        subject_type: &str,
        subject_id: &str,
        direction: field_policies::Direction,
    ) -> Result<String, BusServiceError> {
        self.check_instance(ctx)?;
        let policy_row = crate::db::repository::bus_field_policy_get(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            topic,
            subject_type,
            subject_id,
            direction.as_str(),
        )?
        .ok_or_else(|| {
            BusServiceError::InvalidArgument(format!(
                "no {} field policy for subject_type='{subject_type}' subject_id='{subject_id}' \
                 on topic '{topic}'",
                direction.as_str()
            ))
        })?;
        let policy = field_policies::decode(policy_row, topic)?;

        let subject_row = crate::db::repository::bus_schema_subject_get(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            subject,
        )?
        .ok_or_else(|| BusServiceError::SchemaNotFound {
            subject: subject.to_string(),
        })?;
        let schema_type =
            schema_registry::SchemaType::parse(&subject_row.schema_type).ok_or_else(|| {
                BusServiceError::Db(format!(
                    "corrupt bus_schema_subjects.schema_type for subject '{subject}'"
                ))
            })?;
        let (info, schema_text) = schema_registry::registry::get(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            subject,
            version,
        )?;

        let cache_key = derived_cache_key(
            &ctx.org_id,
            subject,
            info.version,
            &info.content_hash,
            &policy.fields,
        );
        if let Some(hit) = {
            let mut cache = self.derived_schema_cache.lock();
            cache.get(&cache_key).cloned()
        } {
            return Ok((*hit).clone());
        }
        let derived = schema_type
            .ops()
            .derive_subschema(&schema_text, &policy.fields)
            .map_err(|e| schema_error_to_service_error(subject, e))?;
        self.derived_schema_cache
            .lock()
            .put(cache_key, Arc::new(derived.clone()));
        Ok(derived)
    }

    /// F4 B6: the schema a reader needs to decode a record it read from
    /// `topic` (`FetchedRecordMeta::schema_id` is `schema_ref_id`). For a
    /// reader whose read rule hides fields that is the SUB-SCHEMA of the
    /// version the record was written under, derived for the fields the rule
    /// shows (`derived: true`) - the same id the projection stamped; the full
    /// pattern is never served to such a reader, and a rule changed since the
    /// record was read answers `SchemaNotFound`. A reader no rule restricts gets
    /// the version whose id the record carries. Same authorization as
    /// reading the topic (`BusAction::Consume`); a DLQ topic answers for its
    /// source's pattern and rule.
    pub fn schema_for_reader(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        schema_ref_id: u32,
    ) -> Result<ReaderSchema, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .map_err(|_| {
                self.audit_windowed(
                    ctx,
                    "bus.consume.denied",
                    Some(topic),
                    Some("action=schema"),
                );
                deny(BusAction::Consume, topic)
            })?;
        let source = topic.strip_prefix(dlq::DLQ_TOPIC_PREFIX).unwrap_or(topic);
        let cfg = self.topic_config(&ctx.org_id, source)?;
        let not_found = || BusServiceError::SchemaNotFound {
            subject: String::new(),
        };
        let field_policies::TopicKind::Binary {
            subject,
            schema_type,
            ..
        } = field_policies::topic_kind(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            &cfg.content_type,
            cfg.schema_id.as_deref(),
        )?
        else {
            return Err(BusServiceError::InvalidArgument(format!(
                "topic '{source}' carries no binary messages checked with a message pattern"
            )));
        };
        let Some(policy) = field_policies::resolve(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            topic,
            field_policies::PolicySubject::Actor(
                ctx.actor_kind,
                ctx.actor.as_deref().unwrap_or(""),
            ),
            field_policies::Direction::Read,
        )?
        else {
            let version = self
                .binary_projector
                .writer_of(&ctx.org_id, &subject, schema_ref_id)?
                .filter(|_| schema_ref_id != 0)
                .ok_or_else(|| BusServiceError::SchemaNotFound {
                    subject: subject.clone(),
                })?;
            let (info, text) = schema_registry::registry::get(
                &self.db,
                &self.instance_id,
                &ctx.org_id,
                &subject,
                Some(version.version),
            )?;
            return Ok(ReaderSchema {
                subject,
                schema_type,
                version: info.version,
                schema_ref_id,
                derived: false,
                schema_text: text,
            });
        };
        let visible: std::collections::BTreeSet<String> = policy
            .fields
            .iter()
            .filter(|f| !policy.masked_fields.contains(*f) && !policy.hashed_fields.contains(*f))
            .cloned()
            .collect();
        let (version, derived) = self
            .binary_projector
            .derived_by_id(&ctx.org_id, &subject, &visible, schema_ref_id)?
            .filter(|_| schema_ref_id != 0)
            .ok_or_else(not_found)?;
        Ok(ReaderSchema {
            subject,
            schema_type,
            version: version.version,
            schema_ref_id,
            derived: true,
            schema_text: derived.text.clone(),
        })
    }

    /// F4 B6: the topics checked with the Avro, Protobuf or Thrift pattern
    /// `subject` on which a read rule applies to the caller. A caller with
    /// such a rule sees records through the sub-schema of what its rule shows
    /// (`schema_for_reader`); the whole pattern (the names, types and
    /// documentation of the fields the rule hides) is not served to it, so the
    /// registry's own readers (`SchemaGet`, `SchemaFieldsGet`) ask this first.
    /// Empty for a subject of another kind or one no topic uses.
    pub fn topics_hiding_pattern_from(
        &self,
        ctx: &BusCallContext,
        subject: &str,
    ) -> Result<Vec<String>, BusServiceError> {
        self.check_instance(ctx)?;
        let is_binary = crate::db::repository::bus_schema_subject_get(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            subject,
        )?
        .and_then(|row| schema_registry::SchemaType::parse(&row.schema_type))
        .is_some_and(|kind| kind.is_binary());
        if !is_binary {
            return Ok(Vec::new());
        }
        let mut used_by =
            schema_registry::registry::topics_by_subject(&self.db, &self.instance_id, &ctx.org_id)?;
        let mut hiding = Vec::new();
        for topic in used_by.remove(subject).unwrap_or_default() {
            let rule = field_policies::resolve(
                &self.db,
                &self.instance_id,
                &ctx.org_id,
                &topic,
                field_policies::PolicySubject::Actor(
                    ctx.actor_kind,
                    ctx.actor.as_deref().unwrap_or(""),
                ),
                field_policies::Direction::Read,
            )?;
            if rule.is_some() {
                hiding.push(topic);
            }
        }
        Ok(hiding)
    }

    /// F4 B6: one record of a binary topic as an administrator's "how does X
    /// see it" preview shows it. Read from the log as it is and projected
    /// through the subject's rule (`subject_visible`; `None` = no rule, every
    /// field) narrowed to what the CALLER may see (`caller_visible`; `None` =
    /// unrestricted), so a preview never shows the caller more than its own
    /// read would. The caller has peeked the record already (authorization,
    /// audit): this only reads it again without the caller's own projection.
    /// `fields` lists every field of the record's writer version the record
    /// sets, with whether the preview shows it.
    pub fn preview_binary_record(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        offset: u64,
        subject_visible: Option<&std::collections::BTreeSet<String>>,
        caller_visible: Option<&std::collections::BTreeSet<String>>,
    ) -> Result<BinaryPreview, BusServiceError> {
        self.check_instance(ctx)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .map_err(|_| deny(BusAction::Consume, topic))?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        let field_policies::TopicKind::Binary { subject, .. } = field_policies::topic_kind(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            &cfg.content_type,
            cfg.schema_id.as_deref(),
        )?
        else {
            return Err(BusServiceError::InvalidArgument(format!(
                "topic '{topic}' carries no binary messages checked with a message pattern"
            )));
        };
        let raw = self
            .raw_record(&ctx.org_id, topic, partition, offset, &cfg)?
            .ok_or_else(|| {
                BusServiceError::InvalidArgument(format!(
                    "partition {partition} has no record at offset {offset}"
                ))
            })?;
        let withheld = BinaryPreview {
            payload: Bytes::new(),
            schema_id: 0,
            fields: Vec::new(),
            caller_withheld: false,
        };
        let Some(version) =
            self.binary_projector
                .writer_of(&ctx.org_id, &subject, raw.schema_id)?
        else {
            return Ok(withheld);
        };
        if version.schema_type.field_format().is_none() {
            return Ok(withheld);
        }
        let shown = |name: &String| {
            subject_visible.is_none_or(|s| s.contains(name))
                && caller_visible.is_none_or(|c| c.contains(name))
        };
        let visible: std::collections::BTreeSet<String> = version
            .declared
            .iter()
            .filter(|n| shown(n))
            .cloned()
            .collect();
        let mut budget = schema_registry::ValidationBudget::for_batch(&ctx.org_id, 0);
        let Ok(present) = self
            .binary_projector
            .present_fields(&version, &raw.payload, &mut budget)
        else {
            return Ok(withheld);
        };
        // A field the CALLER may not see is not listed either, not even as one
        // the preview hides: its name would tell the record sets it.
        let present: Vec<String> = present
            .into_iter()
            .filter(|name| version.declared.contains(name))
            .collect();
        let caller_withheld = present
            .iter()
            .any(|name| !caller_visible.is_none_or(|c| c.contains(name)));
        let fields = present
            .into_iter()
            .filter(|name| caller_visible.is_none_or(|c| c.contains(name)))
            .map(|name| {
                let is_shown = shown(&name);
                (name, is_shown)
            })
            .collect();
        if subject_visible.is_none() && caller_visible.is_none() {
            return Ok(BinaryPreview {
                payload: raw.payload,
                schema_id: raw.schema_id,
                fields,
                caller_withheld,
            });
        }
        let read = binary_projection::BinaryRead::new(
            Arc::clone(&self.binary_projector),
            &ctx.org_id,
            subject,
        );
        let (payload, schema_id) = read.project(&visible, raw.schema_id, &raw.payload);
        Ok(BinaryPreview {
            payload,
            schema_id,
            fields,
            caller_withheld,
        })
    }

    fn next_round_robin(&self, org_id: &str, topic: &str, partitions: u32) -> u32 {
        let entry = self
            .round_robin
            .entry((org_id.to_string(), topic.to_string()))
            .or_insert_with(|| AtomicU32::new(0));
        entry.fetch_add(1, Ordering::Relaxed) % partitions
    }

    /// Assigns a partition to EVERY record in `batch` (an earlier draft routed the whole batch by the FIRST record's key,
    /// silently breaking "same key → same partition" for every other
    /// record in a multi-key batch). An explicit `batch.partition` still
    /// forces the whole batch onto one partition (a caller wanting strict
    /// batch-wide ordering asked for exactly that). Otherwise: a keyed
    /// record hashes via `partition_for_key`; a keyless one round-robins -
    /// chosen over "always partition 0" so a topic whose producers never
    /// set a key still spreads load across every partition, which is the
    /// common "just publish events" case.
    fn resolve_partitions(
        &self,
        org_id: &str,
        topic: &str,
        cfg: &topics::TopicConfig,
        batch: &PublishBatch,
    ) -> Vec<u32> {
        let partitions = cfg.partitions.max(1);
        if let Some(p) = batch.partition {
            let p = p % partitions;
            return vec![p; batch.records.len()];
        }
        batch
            .records
            .iter()
            .map(|r| match &r.key {
                Some(k) => partition_for_key(k, partitions),
                // A record of a source stream goes where its number says, so
                // a replay of it lands on the partition whose mark can
                // recognize it (a round-robin turn would not repeat).
                None => match r.seq {
                    Some(seq) if batch.producer.is_some() => (seq % u64::from(partitions)) as u32,
                    _ => self.next_round_robin(org_id, topic, partitions),
                },
            })
            .collect()
    }

    // ---- Admin: topic lifecycle (PLAN §8.2 audit actions) --------------

    /// Enforces the org-level `max_topics`/`max_partitions` ceilings (PLAN
    /// §7.1) before a new topic is persisted - counted from
    /// `bus_topics` itself rather than any in-memory cache, since topic
    /// creation is an admin-plane, low-frequency operation (unlike
    /// `publish`'s hot path, which the config cache keeps off SQLite entirely) where a
    /// direct, always-current count is worth the query.
    fn enforce_topic_resource_quota(
        &self,
        org_id: &str,
        opts: &topics::TopicOptions,
    ) -> Result<(), BusServiceError> {
        let existing = crate::db::repository::bus_topic_list(&self.db, &self.instance_id, org_id)?;
        let max_topics = self.quota.max_topics(org_id);
        let current_topics = existing.len() as u32;
        if current_topics >= max_topics {
            return Err(BusServiceError::MaxTopicsExceeded {
                org_id: org_id.to_string(),
                max: max_topics,
                current: current_topics,
            });
        }
        let requested_partitions = opts.partitions.unwrap_or(topics::DEFAULT_PARTITIONS);
        let current_partitions: u32 = existing.iter().map(|t| t.partitions).sum();
        let max_partitions = self.quota.max_partitions(org_id);
        if current_partitions.saturating_add(requested_partitions) > max_partitions {
            return Err(BusServiceError::MaxPartitionsExceeded {
                org_id: org_id.to_string(),
                max: max_partitions,
                current: current_partitions,
                requested: requested_partitions,
            });
        }
        Ok(())
    }

    /// Where a new topic's partitions go: this node as leader, plus every
    /// reachable same-environment peer the replication registry knows.
    /// `None` when this service has no coordinator at all (M1 behavior: no
    /// placement).
    ///
    /// `local_node_id` comes straight from the coordinator's own identity
    /// (`ReplicationCoordinator::local_node_id`), NOT by searching
    /// `snapshot(org, None).nodes` for `is_local` (the bug a live krytyk
    /// pass on M2 found): `snapshot()`'s `nodes` list is populated ENTIRELY
    /// from existing partition assignments, so a fresh org's empty registry
    /// can never contain an `is_local` entry to find - every `create_topic`
    /// call silently proposed zero assignments, forever, because the
    /// registry could never bootstrap its own first row.
    ///
    /// `same_env` normally comes from the snapshot too, but that has the
    /// same bootstrap problem ONE level up: a brand-new org/environment (or
    /// this node's very first topic) has no assignment yet for the snapshot
    /// to derive ANY peer from, so `same_env` used to come back empty and
    /// every topic settled for RF=1-on-this-node until a second node
    /// happened to receive an assignment some other way. `C11-first-topic-
    /// peer-discovery` (SUM/tentabus/OTWARTE-POZYCJE.md): when the snapshot
    /// yields nothing, fall back to the mesh TRUST registry
    /// (`db::repository::list_trusted_nodes`, ROADMAP Z12's per-peer
    /// `environment` column) for same-environment candidates instead. This
    /// is deliberately a FALLBACK, not a merge: once the registry has real
    /// assignments to report, the snapshot's actual `reachable` signal is
    /// strictly better than trust-pairing's "was reachable at handshake
    /// time" and takes over again on its own (the self-correcting half of
    /// this doc's previous note still holds). A node the snapshot reports
    /// unreachable is never offered, and the fallback skips trusted peers
    /// the coordinator knows to be down (`ReplicationCoordinator::
    /// node_reachable`).
    ///
    /// Residual, accepted limitation: a trusted peer is not necessarily
    /// running THIS TentaBus instance (`trusted_nodes` has no instance
    /// column - platform-wide pairing, not per-app membership). Padding
    /// `replicas`/`isr` with such a node would normally be a problem
    /// (`election::min_isr_required(rf) = floor(rf/2)+1` computed from the
    /// replica set, permanently raising the write quorum), but
    /// `propose_partition_assignments`'s existing best-effort handling
    /// already covers it: a partition whose peer never actually accepts the
    /// proposal just stays usable at RF=1 for that partition (its own doc,
    /// unchanged by this fix) rather than failing topic creation - the same
    /// degraded-but-working outcome this function already produced for
    /// every topic before the FIRST one, now extended to the first one too.
    fn resolve_topic_placement(
        &self,
        org_id: &str,
        env: NodeEnvironment,
    ) -> Option<TopicPlacement> {
        let coordinator = self.replication()?;
        let local_node_id = coordinator.local_node_id();
        let snapshot = coordinator.snapshot(org_id, None);
        let known_peers: Vec<&ReplicaNodeInfo> = snapshot
            .nodes
            .iter()
            .filter(|n| n.environment == env && n.node_id != local_node_id)
            .collect();
        let mut same_env: Vec<String> = known_peers
            .iter()
            .filter(|n| n.reachable)
            .map(|n| n.node_id.clone())
            .collect();
        let mut unreachable: Vec<String> = known_peers
            .iter()
            .filter(|n| !n.reachable)
            .map(|n| n.node_id.clone())
            .collect();
        // Only a snapshot that knows no peer at all falls back to the trust
        // registry. One whose peers are all down must not: the registry would
        // name those same dead nodes again.
        if known_peers.is_empty() {
            let trusted: Vec<_> = crate::db::repository::list_trusted_nodes(&self.db)
                .unwrap_or_else(|e| {
                    tracing::warn!(
                        org_id, error = %e,
                        "resolve_topic_placement: list_trusted_nodes failed, \
                         settling for RF=1 on this node"
                    );
                    Vec::new()
                })
                .into_iter()
                .filter(|n| n.is_active && n.node_id != local_node_id)
                .filter(|n| {
                    n.environment
                        .as_deref()
                        .and_then(NodeEnvironment::parse)
                        .unwrap_or_default()
                        == env
                })
                .map(|n| n.node_id)
                .collect();
            (same_env, unreachable) = trusted
                .into_iter()
                .partition(|node_id| coordinator.node_reachable(node_id));
        }
        same_env.sort();
        unreachable.sort();
        Some(TopicPlacement {
            local_node_id,
            same_env,
            unreachable,
        })
    }

    /// Proposes one assignment per entry of `partitions`, all led by
    /// `leader`, the other replicas taken from `others` (`placement_pool`).
    /// Returns `(placed, every distinct replica node)`, or `None`
    /// when there is no assignment store (M1 behavior: no placement, no
    /// cleanup).
    ///
    /// A topic with no assignment is not a cosmetic gap: `publish`'s
    /// preflight resolves the leader through the registry, so every write
    /// to an unplaced partition is refused with `NotLeader
    /// (leader_node_id=None)`.
    ///
    /// Every placement names the incarnation it is for (`cfg.generation`,
    /// `PartitionAssignment::topic_generation`): replicas admit it only
    /// against the same incarnation of the topic row. The leader need not be
    /// this node: it starts leading when the row reaches it, and a write that
    /// gets there first is forwarded to it.
    fn propose_partition_assignments(
        &self,
        org_id: &str,
        cfg: &topics::TopicConfig,
        partitions: &[u32],
        leader: &str,
        others: &[String],
    ) -> Option<(u32, Vec<String>)> {
        let store = self.assignment_store()?;
        let mut all_replicas: Vec<String> = Vec::new();
        let mut placed = 0u32;
        for &partition in partitions {
            let replicas = build_replica_set(leader, others, cfg.replication_factor, partition);
            for node in &replicas {
                if !all_replicas.contains(node) {
                    all_replicas.push(node.clone());
                }
            }
            if self.propose_assignment(&store, org_id, cfg, partition, leader, replicas) {
                placed += 1;
            }
        }
        // Placement order: the leader (the preferred node) first, then the
        // others as the partitions took them.
        Some((placed, all_replicas))
    }

    /// Proposes the genesis (epoch 1) assignment of one partition. `false`
    /// when the proposal failed: best-effort, a failed placement does not
    /// fail topic creation. The partition stays without a leader until it is
    /// placed again: `update_topic` places every unplaced partition, so the
    /// topic's next settings change does.
    fn propose_assignment(
        &self,
        store: &replication::assignment::SqliteLedgerAssignmentStore,
        org_id: &str,
        cfg: &topics::TopicConfig,
        partition: u32,
        leader: &str,
        replicas: Vec<String>,
    ) -> bool {
        let assignment = replication::assignment::PartitionAssignment {
            instance_id: self.instance_id.clone(),
            org_id: org_id.to_string(),
            topic: cfg.name.clone(),
            partition,
            leader_node_id: leader.to_string(),
            isr: replicas.clone(),
            replicas,
            leader_epoch: 1,
            updated_at_ms: now_ms(),
            topic_generation: cfg.generation,
            epoch_slots: Default::default(),
        };
        match store.propose(&assignment) {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(
                    org_id, topic = %cfg.name, partition, error = %e,
                    "failed to propose partition assignment"
                );
                false
            }
        }
    }

    /// The leader of a topic being created (TB-04 K4): the least-loaded node
    /// among this one and the same-environment peers that advertise
    /// forwarding.
    ///
    /// A peer that does not (a build from before it) would hand its producers
    /// a `NotLeader` for a topic led elsewhere, so while any exists, or one
    /// cannot be told apart from it, this node leads, as it always did. That
    /// holds for a peer that is down now too, once it is known (from an
    /// earlier Hello or probe) to lack forwarding, or not known at all: it
    /// comes back and must not find itself unable to write. A peer that
    /// answers that it hosts no such instance is no member of it, and counts
    /// neither as a candidate nor against the rest. Peers never heard from
    /// are asked in parallel within `PLACEMENT_PROBE_BUDGET` in all.
    fn pick_topic_leader(&self, topic: &str, placement: &TopicPlacement) -> String {
        let local = &placement.local_node_id;
        let Some(coordinator) = self.replication() else {
            return local.clone();
        };
        if placement.same_env.is_empty() {
            return local.clone();
        }
        let down_peers_known_to_forward = || {
            coordinator
                .node_forwarding(&placement.unreachable, Duration::ZERO)
                .iter()
                .all(|state| matches!(state, NodeForwarding::Capable | NodeForwarding::NotAMember))
        };
        let states = coordinator.node_forwarding(&placement.same_env, PLACEMENT_PROBE_BUDGET);
        let mut candidates = Vec::new();
        for (node, state) in placement.same_env.iter().zip(&states) {
            match state {
                NodeForwarding::Capable => candidates.push(node.clone()),
                NodeForwarding::NotAMember => {}
                NodeForwarding::Lacking | NodeForwarding::Unknown => return local.clone(),
            }
        }
        if !down_peers_known_to_forward() {
            return local.clone();
        }
        choose_topic_leader(topic, local, &candidates, &coordinator.leader_counts())
    }

    /// Get-or-create for a broker-owned internal topic (`__dlq.<topic>`,
    /// `__bus.bridge-status`) that ALSO places its partitions.
    ///
    /// `topics::create_internal_topic` only writes the topic row; the
    /// placement half lives in `BusService::create_topic`, which internal
    /// topics never went through. The result was a topic that existed and
    /// was listed in the UI but had zero rows in
    /// `bus_partition_assignments`, so `publish`'s preflight found no
    /// leader and refused every write with `NotLeader (leader_node_id=None,
    /// leader_epoch=0)`: the broker's own once-a-second writes failed forever,
    /// and every DLQ write - a consumer's delivery failure and a schema
    /// quarantine alike - landed in the non-fatal error branch instead of
    /// the DLQ. Found on a live node 06.09.2026, 450 refusals in five
    /// minutes.
    ///
    /// Placement is checked on the get-or-create path too, not just at
    /// creation: an instance whose internal topics predate this fix heals
    /// on the next call instead of staying broken forever. Only partitions
    /// with no assignment of their own are proposed, so a topic that is
    /// already placed (or partly placed, `create_topic`'s propose loop
    /// being best-effort per partition) costs one indexed lookup and
    /// nothing else.
    fn ensure_internal_topic(
        &self,
        ctx: &BusCallContext,
        name: &str,
        opts: topics::TopicOptions,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        let env = crate::services::environment::get_node_environment(&self.db);
        let cfg = topics::create_internal_topic(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            name,
            opts,
            env,
            now_ms(),
        )?;
        // Same reason as `create_topic_audited`: an existing incarnation
        // passes straight through, a new one drops a deleted one's log first.
        self.ensure_topic_incarnation(&ctx.org_id, name, cfg.generation)?;
        self.place_unplaced_partitions(&ctx.org_id, &cfg, env, true);
        Ok(cfg)
    }

    /// Proposes assignments for every partition of `cfg` that has none -
    /// a broker-internal topic's, the partitions `update_topic` added, or
    /// one whose proposal failed earlier.
    ///
    /// Who leads them follows the topic, not this node (TB-04 K4): the
    /// partition of a `__dlq.` topic is placed exactly where the same
    /// partition of its source topic is (leader and replicas), and any other
    /// partition takes the placement of the topic's own existing ones
    /// (`majority_template`; for a dead-letter partition with no counterpart,
    /// the source topic's). A topic is never split by this. Only a topic with
    /// nothing placed yet, such as a fresh internal topic, is led by this
    /// node.
    /// Best-effort and silent on success: the caller's own audit row (or,
    /// for an internal topic, none) carries what changed.
    ///
    /// `lead_unplaced: false` (the pass after replication starts,
    /// `place_unplaced_topics`) leaves a topic with nothing placed alone and
    /// returns `false` for it; otherwise returns `true`.
    fn place_unplaced_partitions(
        &self,
        org_id: &str,
        cfg: &topics::TopicConfig,
        env: NodeEnvironment,
        lead_unplaced: bool,
    ) -> bool {
        let Some(store) = self.assignment_store() else {
            return true;
        };
        let Some(placement) = self.resolve_topic_placement(org_id, env) else {
            return true;
        };
        if placement.local_node_id.is_empty() {
            return true;
        }
        let existing = match store.list_for_topic(&self.instance_id, org_id, &cfg.name) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(
                    org_id, topic = %cfg.name, error = %e,
                    "topic placement: cannot read existing partition assignments; \
                     leaving placement alone"
                );
                return true;
            }
        };
        let missing: Vec<u32> = (0..cfg.partitions)
            .filter(|p| !existing.iter().any(|a| a.partition == *p))
            .collect();
        if missing.is_empty() {
            return true;
        }
        let source_rows = cfg
            .name
            .strip_prefix(dlq::DLQ_TOPIC_PREFIX)
            .map(|source| store.list_for_topic(&self.instance_id, org_id, source))
            .transpose()
            .unwrap_or_else(|e| {
                tracing::warn!(
                    org_id, topic = %cfg.name, error = %e,
                    "topic placement: cannot read the source topic's partition \
                     assignments; placing the dead-letter topic on its own"
                );
                None
            });
        let is_dlq = source_rows.is_some();
        let source_rows = source_rows.unwrap_or_default();
        let (follow_source, own): (Vec<u32>, Vec<u32>) = missing
            .iter()
            .partition(|p| source_rows.iter().any(|a| a.partition == **p));
        let mut placed = 0u32;
        for partition in follow_source {
            if let Some(source) = source_rows.iter().find(|a| a.partition == partition) {
                placed += u32::from(self.propose_assignment(
                    &store,
                    org_id,
                    cfg,
                    partition,
                    &source.leader_node_id,
                    source.replicas.clone(),
                ));
            }
        }
        if !own.is_empty() {
            // The rows the rest of the topic is judged by: a dead-letter
            // topic's partitions without a counterpart follow the SOURCE
            // topic, not the dead-letter partitions that happen to exist.
            let template_rows = if is_dlq { &source_rows } else { &existing };
            match majority_template(template_rows) {
                Some((leader, replicas)) => {
                    for partition in own {
                        placed += u32::from(self.propose_assignment(
                            &store,
                            org_id,
                            cfg,
                            partition,
                            &leader,
                            replicas.clone(),
                        ));
                    }
                }
                None if !lead_unplaced => return false,
                None => {
                    let leader = &placement.local_node_id;
                    let others = placement_pool(leader, &placement.same_env, leader);
                    if let Some((own_placed, _)) =
                        self.propose_partition_assignments(org_id, cfg, &own, leader, &others)
                    {
                        placed += own_placed;
                    }
                }
            }
        }
        tracing::info!(
            org_id, topic = %cfg.name, placed, missing = missing.len(),
            "placed partitions that had no assignment"
        );
        true
    }

    /// The partitions of `cfg` that have no assignment row: no node holds a
    /// copy of them or leads them, as `place_unplaced_topics` leaves a topic
    /// with nothing placed. Short of every copy the topic is configured
    /// with, so the replica view and the alarm count them. `None` when it
    /// cannot be told: no assignment store (no mesh), or its rows could not
    /// be read.
    pub fn unplaced_partitions(&self, org_id: &str, cfg: &topics::TopicConfig) -> Option<Vec<u32>> {
        let store = self.assignment_store()?;
        let rows = match store.list_for_topic(&self.instance_id, org_id, &cfg.name) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(
                    org_id, topic = %cfg.name, error = %e,
                    "cannot read the partition assignments; partitions without one \
                     are not counted"
                );
                return None;
            }
        };
        Some(
            (0..cfg.partitions)
                .filter(|p| !rows.iter().any(|a| a.partition == *p))
                .collect(),
        )
    }

    /// W2: proposes an assignment for every partition of this engine's
    /// topics that has none, once the assignment store and the coordinator
    /// are installed (`replication::init`): partitions added or created while
    /// the engine waited for them, or whose proposal failed. Each follows the
    /// placement of its topic's other partitions (a dead-letter partition,
    /// its source's), as `place_unplaced_partitions` does. Idempotent.
    ///
    /// A topic with nothing placed at all is not led by this node here: its
    /// placement may still be on its way through the ledger from the node
    /// that made it, and a proposal that won over it could cut that node's
    /// copy. It is named in the log; any change of the topic's settings on
    /// the node that should lead it places it (`update_topic`). Returns the
    /// names of such topics.
    pub fn place_unplaced_topics(&self) -> Vec<String> {
        if self.assignment_store().is_none() {
            return Vec::new();
        }
        let env = crate::services::environment::get_node_environment(&self.db);
        let orgs = match crate::db::repository::bus_topic_org_ids(&self.db, &self.instance_id) {
            Ok(orgs) => orgs,
            Err(e) => {
                tracing::warn!(
                    instance = %self.instance_id, error = %e,
                    "topic placement: cannot list the organizations with topics; \
                     partitions without an assignment stay unplaced"
                );
                return Vec::new();
            }
        };
        let mut unplaced = Vec::new();
        for org_id in orgs {
            let configs = match topics::list_topics(&self.db, &self.instance_id, &org_id) {
                Ok(configs) => configs,
                Err(e) => {
                    tracing::warn!(
                        org_id, error = %e,
                        "topic placement: cannot list the topics; their partitions \
                         without an assignment stay unplaced"
                    );
                    continue;
                }
            };
            for cfg in configs {
                if !self.place_unplaced_partitions(&org_id, &cfg, env, false) {
                    tracing::warn!(
                        org_id, topic = %cfg.name,
                        "topic has no partition placed: not placed here, change its \
                         settings on the node that should lead it"
                    );
                    unplaced.push(format!("{org_id}/{}", cfg.name));
                }
            }
        }
        unplaced
    }

    /// Admin-plane topic creation, audited as `bus.topic.create`. The
    /// publish-time auto-creation path is `autocreate_topic` below: the same
    /// work under a different audit action and an extra org-level gate.
    pub fn create_topic(
        &self,
        ctx: &BusCallContext,
        name: &str,
        opts: topics::TopicOptions,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        self.create_topic_audited(ctx, name, opts, "bus.topic.create")
    }

    /// PLAN §7.2's auto-creation path: a publish named a topic that does not
    /// exist and the caller opted in (the `bus_publish` node's
    /// `create_if_missing`, the REST query/CBOR field of the same name, the
    /// addon SDK argument). The topic is created with defaults and audited
    /// as `bus.topic.autocreate` - never also as `bus.topic.create`, so the
    /// trail distinguishes a topic a producer conjured from one an operator
    /// deliberately provisioned.
    ///
    /// The org's `bus.autocreate` setting is a CEILING over that opt-in, not
    /// a second switch ANDed with it as an equal: the per-call flag only
    /// decides whether to ask at all, and can never take an org past what
    /// the setting allows. With the setting off (the default outside Dev)
    /// the publish fails with `AutocreateDisabled` rather than the plain
    /// `TopicNotFound` it would otherwise have got.
    ///
    /// Reserved `__`-prefixed topics never come through here - they are
    /// broker infrastructure created by `ensure_internal_topic`, and
    /// `topics::create_topic`'s user-name validation would reject them
    /// anyway - so this gate can never stop a DLQ or `__bus.bridge-status` write.
    pub fn autocreate_topic(
        &self,
        ctx: &BusCallContext,
        name: &str,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        self.check_instance(ctx)?;
        if !self.autocreate_enabled(&ctx.org_id) {
            return Err(BusServiceError::AutocreateDisabled {
                org_id: ctx.org_id.clone(),
                topic: name.to_string(),
            });
        }
        self.create_topic_audited(
            ctx,
            name,
            topics::TopicOptions::default(),
            "bus.topic.autocreate",
        )
    }

    /// Resolves `bus.autocreate` for `org_id`: the org's own `settings` row
    /// first, then the node-wide one, then `autocreate_default_for` on the
    /// node's declared environment. Read live rather than through
    /// `cached_environment` - this only ever runs on a publish that already
    /// missed its topic and is about to pay for a whole topic creation, so
    /// the reads are free by comparison and an operator who just flipped the
    /// setting does not have to restart the engine to see it take effect.
    ///
    /// Only an ABSENT row moves on to the next level. A row that is present
    /// but does not parse, and a `get_setting` that returns an error, both
    /// refuse here (after a `warn!`) instead of falling through: the levels
    /// below were not written for this org, and the chain ends in
    /// `autocreate_default_for`, which is on for a Dev node - so treating a
    /// typo or a transient `SQLITE_BUSY` as "no row" could widen a ceiling
    /// an operator had written down. Same fail-closed direction
    /// `services::environment::get_node_environment` takes when it reads an
    /// unreadable environment as Prod.
    fn autocreate_enabled(&self, org_id: &str) -> bool {
        let org_key = autocreate_setting_key(org_id);
        for key in [org_key.as_str(), AUTOCREATE_SETTING_KEY] {
            match crate::db::repository::get_setting(&self.db, key) {
                Ok(None) => continue,
                Ok(Some(raw)) => {
                    return parse_autocreate_setting(&raw).unwrap_or_else(|| {
                        tracing::warn!(
                            setting = key,
                            value = %raw,
                            "unrecognized bus.autocreate value; refusing auto-creation"
                        );
                        false
                    });
                }
                Err(e) => {
                    tracing::warn!(
                        setting = key,
                        error = %e,
                        "cannot read bus.autocreate; refusing auto-creation"
                    );
                    return false;
                }
            }
        }
        autocreate_default_for(crate::services::environment::get_node_environment(&self.db))
    }

    /// `(default_replication_factor, node_count)` a topic created right now
    /// without an explicit `replication_factor` would get - the resolution
    /// `create_topic_audited` applies, exposed so the UI states the real
    /// number instead of guessing it. Without a replication coordinator this
    /// node is the only replica: `(1, 1)`, `TopicConfig::from_options`' own
    /// default.
    pub fn default_replication(&self, org_id: &str) -> (u32, u32) {
        let env = crate::services::environment::get_node_environment(&self.db);
        match self.resolve_topic_placement(org_id, env) {
            Some(resolved) => {
                let nodes = healthy_node_count(resolved.same_env.len());
                (default_rf_for_nodes(nodes), nodes)
            }
            None => (1, 1),
        }
    }

    /// M2 (PLAN-M2 §1e): replica placement. `replication_factor` defaults
    /// to `min(3, healthy same-environment nodes)` - PLAN §7.1's own
    /// intended default, meaningless in M1 (no coordinator, no mesh) and
    /// left at a hard `1` by `topics::TopicConfig::from_options` for that
    /// reason (see that field's doc). This resolves it for real once a
    /// coordinator IS installed, using `ReplicationCoordinator::snapshot`'s
    /// `ReplicaNodeInfo.reachable`/`environment` - NOT a direct
    /// `db::repository::list_trusted_node_environments` query - because a
    /// trusted node with no live mesh connection is not "healthy" and must
    /// not inflate the default RF a fresh topic gets placed at.
    ///
    /// Placement itself does not go through `ReplicationCoordinator`: that
    /// trait is frozen (wave 0) with no `place_topic`/assignment-write
    /// method, and by design (K-M2-4) a `PartitionAssignment` is proposed
    /// straight through `assignment_store()` (`SqliteLedgerAssignmentStore::
    /// propose`, capture -> ledger -> materializer) - the same ledger path
    /// `ReplicationManager` itself uses. `assignment_store` unset (no
    /// coordinator wired yet) skips placement entirely: the topic row is
    /// still created with whatever `replication_factor` it resolved to,
    /// just with no assignments proposed for it yet.
    fn create_topic_audited(
        &self,
        ctx: &BusCallContext,
        name: &str,
        mut opts: topics::TopicOptions,
        audit_action: &'static str,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, name)
            .map_err(|_| deny(BusAction::Admin, name))?;
        self.enforce_topic_resource_quota(&ctx.org_id, &opts)?;
        // W2: while the coordinator is awaited no placement can be proposed,
        // and nothing would place the topic's partitions later: they would
        // stay without a leader, every write refused. Created once
        // replication runs instead (retryable).
        match self.replication_state() {
            ReplicationState::Awaiting => {
                return Err(BusServiceError::PartitionUnavailable {
                    reason: "replication on this node has not started yet; create the topic \
                             again once it runs"
                        .to_string(),
                });
            }
            // R3: a node with no mesh holds one copy of everything, so a
            // topic of more would be acknowledged on one disk.
            ReplicationState::Alone => {
                if let Some(copies) = opts.replication_factor.filter(|rf| *rf >= 2) {
                    return Err(BusServiceError::ReplicationNeedsMesh {
                        topic: name.to_string(),
                        copies: copies.min(topics::MAX_REPLICATION_FACTOR),
                    });
                }
            }
            ReplicationState::Installed(_) => {}
        }
        opts.created_by = ctx.actor.clone();
        let env = crate::services::environment::get_node_environment(&self.db);

        // Placement (who leads which partition) is resolved and proposed
        // through `resolve_topic_placement`/`propose_partition_assignments`
        // - see their docs. An empty `local_node_id` (a coordinator that
        // never overrides the trait's default, e.g. a test fake) leaves
        // `opts.replication_factor` exactly as the caller passed it and
        // proposes nothing, same as "no coordinator" would.
        let mut placement: Option<TopicPlacement> = None;
        // A known peer that is down when the topic is placed is left out for
        // good (placement is not revisited), so a shortfall against the
        // replication factor the cluster could have given is said out loud:
        // in the audit row and the log, never silently.
        let mut reduced_detail = String::new();
        if let Some(resolved) = self.resolve_topic_placement(&ctx.org_id, env) {
            let requested_rf = opts.replication_factor;
            if requested_rf.is_none() {
                // R1: the factor the cluster gives it, peers that are down
                // now included. Placement takes the reachable ones only
                // (`build_replica_set`), so a shortfall stays visible against
                // the stored factor - the console and Zabbix alarm on it and
                // "Uzupełnij kopie" adds the missing replicas - instead of the
                // factor being lowered to what was placed.
                opts.replication_factor = Some(default_rf_for_nodes(healthy_node_count(
                    resolved.same_env.len() + resolved.unreachable.len(),
                )));
            }
            if !resolved.local_node_id.is_empty() {
                if !resolved.unreachable.is_empty() {
                    let wanted = requested_rf.unwrap_or_else(|| {
                        default_rf_for_nodes(healthy_node_count(
                            resolved.same_env.len() + resolved.unreachable.len(),
                        ))
                    });
                    let given = wanted.min(1 + resolved.same_env.len() as u32);
                    if given < wanted {
                        tracing::warn!(
                            org_id = %ctx.org_id, topic = name, wanted, given,
                            unreachable = ?resolved.unreachable,
                            "topic placed with fewer replicas than the cluster could give it: \
                             peers that are not reachable now are left out"
                        );
                        reduced_detail = format!(
                            " replication_reduced wanted_rf={wanted} placed_rf={given} \
                             unreachable_peers={}",
                            resolved.unreachable.join(",")
                        );
                    }
                }
                placement = Some(resolved);
            }
        }

        let (cfg, removed_rules) = topics::create_topic(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            name,
            opts,
            env,
            now_ms(),
        )?;
        // Defensive: a delete+recreate of the same name must not resurrect a
        // stale cached config.
        self.invalidate_topic_config_cache(&ctx.org_id, name);
        // Before anything else can touch the new incarnation: a log this node
        // kept from a deleted one (it replicated it, and learned of the delete
        // only through the ledger) goes now, not at the first open - by then
        // a consumer group or a dedup store of the NEW incarnation may exist,
        // and the purge would take it along.
        self.ensure_topic_incarnation(&ctx.org_id, name, cfg.generation)?;

        let mut replicas_detail = String::new();
        if let Some(placement) = placement {
            // Only now: the name was validated and the topic is known not to
            // exist, so a refused creation has not asked a peer anything.
            let leader = self.pick_topic_leader(name, &placement);
            let others = placement_pool(&placement.local_node_id, &placement.same_env, &leader);
            let partitions: Vec<u32> = (0..cfg.partitions).collect();
            if let Some((placed, all_replicas)) =
                self.propose_partition_assignments(&ctx.org_id, &cfg, &partitions, &leader, &others)
            {
                replicas_detail = format!(
                    " leader={leader} leader_rf={} replicas={} partitions_placed={placed}/{}",
                    cfg.replication_factor,
                    all_replicas.join(","),
                    cfg.partitions
                );
            }
        }

        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            audit_action,
            Some(name),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!(
                    "partitions={} retention_ms={} environment={} durability={} \
                     durability_class={} durability_explicit={} replication_factor={}{replicas_detail}{reduced_detail} \
                     acl_entries_removed={} field_policies_removed={}",
                    cfg.partitions,
                    cfg.retention_ms,
                    cfg.environment.as_str(),
                    cfg.durability.to_wire_string(),
                    cfg.durability_class().as_str(),
                    cfg.durability_explicit(),
                    cfg.replication_factor,
                    removed_rules.acl_entries,
                    removed_rules.field_policies.len(),
                )),
            )),
            None,
            None,
        );
        Ok(cfg)
    }

    pub fn update_topic(
        &self,
        ctx: &BusCallContext,
        name: &str,
        opts: topics::TopicOptions,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, name)
            .map_err(|_| deny(BusAction::Admin, name))?;
        // Captured before the update lands so the audit row can report a
        // before->after diff for the durability fields (owner decision B
        // follow-up, `SUM/tentabus/KRYTYK-M1-R5.md` R5-5) - a failure to
        // read the "before" state (e.g. a concurrent delete racing this
        // call) must not block the update itself, it only degrades the
        // audit detail to the "after" value alone.
        let before = topics::get_topic(&self.db, &self.instance_id, &ctx.org_id, name)
            .ok()
            .flatten();
        // R3: a node with no mesh holds one copy, so it raises no topic to
        // more. A topic that has more from before keeps its setting.
        if matches!(self.replication_state(), ReplicationState::Alone) {
            if let Some(copies) = opts.replication_factor.filter(|rf| *rf >= 2) {
                let copies = copies.min(topics::MAX_REPLICATION_FACTOR);
                if before.as_ref().map(|b| b.replication_factor) != Some(copies) {
                    return Err(BusServiceError::ReplicationNeedsMesh {
                        topic: name.to_string(),
                        copies,
                    });
                }
            }
        }
        let cfg = topics::update_topic(
            &self.db,
            &self.instance_id,
            &ctx.org_id,
            name,
            opts,
            now_ms(),
        )?;
        // Must happen before the config is stale-read by a concurrent
        // `publish`: the cache holds the OLD config, not this one.
        self.invalidate_topic_config_cache(&ctx.org_id, name);
        // Every partition needs a leader: without an assignment `publish`'s
        // preflight refuses every write to it (`NotLeader`, no leader
        // known). Added partitions have none yet, and one whose proposal
        // failed when the topic was made has none either - any settings
        // change of the topic is the moment to place them all.
        let env = crate::services::environment::get_node_environment(&self.db);
        self.place_unplaced_partitions(&ctx.org_id, &cfg, env, true);
        let durability_detail = match before {
            Some(b) => format!(
                "partitions={}->{} durability={}->{} durability_class={}->{} \
                 durability_explicit={}->{} description_changed={} ack_guarantee={}->{}",
                b.partitions,
                cfg.partitions,
                b.durability.to_wire_string(),
                cfg.durability.to_wire_string(),
                b.durability_class().as_str(),
                cfg.durability_class().as_str(),
                b.durability_explicit(),
                cfg.durability_explicit(),
                b.description != cfg.description,
                b.ack_guarantee.as_str(),
                cfg.ack_guarantee.as_str(),
            ),
            None => format!(
                "durability={} durability_class={} durability_explicit={} ack_guarantee={}",
                cfg.durability.to_wire_string(),
                cfg.durability_class().as_str(),
                cfg.durability_explicit(),
                cfg.ack_guarantee.as_str(),
            ),
        };
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.topic.update",
            Some(name),
            Some(&audit_details(&ctx.org_id, Some(&durability_detail))),
            None,
            None,
        );
        Ok(cfg)
    }

    /// Deletes the topic, and of it what this node keeps. The rows go first, in
    /// one transaction that frees the name; what is on this node is then removed
    /// by the incarnation that went (`clear_deleted_topic`), never by the name: a
    /// flow that publishes meanwhile makes the topic again, and what it was
    /// acknowledged is the new topic's. `expected` is the incarnation the caller
    /// saw, if it says (`repository::bus_topic_delete`).
    ///
    /// Every partition handle this service holds for the topic - whether still
    /// in `self.partitions` or only reachable through a
    /// live `ConsumerHandle` via `consumer_partitions` (see that field's
    /// doc: `run_retention_sweep` can have removed the `self.partitions`
    /// entry already) - is `detach()`ed before the directory is removed, so
    /// EVERY handle opened before the delete, sweeper-touched or not, gets
    /// a prompt, permanent `BusServiceError::TopicNotFound` from its next
    /// `fetch` instead of racing `remove_dir_all` for a raw ENOENT (the bug
    /// that used to make `fetch` retry forever against a segment whose
    /// descriptor was never actually removed from the engine's own list)
    /// or silently serving stale data forever from an orphaned reader.
    ///
    /// Also purges the topic's SCOPE of the fjall-backed consumer-group
    /// state (committed offsets, delivery-attempt counters,
    /// `producer_seq`) and every `bus_groups` row for it - otherwise a
    /// later `create_topic` of the SAME name would silently inherit a
    /// stale committed offset (a consumer group "catches up" on a brand
    /// new log without ever seeing its first N records) or have its first
    /// batch rejected as a producer-sequence `Duplicate` from the deleted
    /// topic's previous incarnation.
    ///
    /// A source topic takes its dead-letter topic (`__dlq.<name>`) with it -
    /// the messages parked there belong to the deleted topic, and a topic
    /// re-created under the name must not start with them. It goes in the same
    /// transaction, and a delivery that runs out of attempts after it makes
    /// none (`repository::bus_dlq_topic_create`). The topic's access entries and
    /// data-hiding rules are removed with its row.
    pub fn delete_topic(
        &self,
        ctx: &BusCallContext,
        name: &str,
        expected: Option<u64>,
    ) -> Result<(), BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, name)
            .map_err(|_| deny(BusAction::Admin, name))?;
        // A route of a bridge to an external system names the topic: deleting
        // it would leave the route reading or writing nothing. Checked before
        // anything is removed, so the refusal changes nothing.
        if !name.starts_with(dlq::DLQ_TOPIC_PREFIX) {
            if let Some(bridge) =
                bridge::store::bridge_using_topic(&self.db, &self.instance_id, &ctx.org_id, name)
                    .map_err(|e| BusServiceError::Db(e.to_string()))?
            {
                return Err(BusServiceError::TopicUsedByBridge {
                    topic: name.to_string(),
                    bridge,
                });
            }
        }
        self.remove_topic(ctx, name, expected)
    }

    /// `delete_topic` after the caller has been authorized.
    fn remove_topic(
        &self,
        ctx: &BusCallContext,
        name: &str,
        expected: Option<u64>,
    ) -> Result<(), BusServiceError> {
        let deleted =
            topics::delete_topic(&self.db, &self.instance_id, &ctx.org_id, name, expected)?;
        #[cfg(test)]
        erasure::test_hooks::reach("topic_rows_deleted", &ctx.org_id, name);
        for topic in &deleted {
            self.clear_deleted_topic(ctx, topic);
        }
        erasure::wake();
        Ok(())
    }

    /// Moves `group`'s committed offset on `(topic, partition)` to `offset`,
    /// forward or backward - the admin "change reading place" action.
    ///
    /// Leader-only, like every other consumer-offset read and write: a
    /// follower's committed offsets are never read by a consumer, so a reset
    /// written there would be accepted and then do nothing. `offset` must lie
    /// in the partition's retained range `[earliest_offset, high_watermark]`.
    ///
    /// The group must exist on the topic (`bus_groups` row), else
    /// `GroupNotFound`.
    ///
    /// Open consumer sessions of the group honour the reset (see
    /// `OffsetResets`): their next `fetch` reads from the new place, and
    /// `ConsumerHandle::commit` drops an acknowledgement of records fetched
    /// before the reset (its doc states the exact rule). The move is replicated
    /// through `note_offset_commit`, but followers apply offsets
    /// monotonically (`apply_offsets`), so only a FORWARD move reaches them:
    /// after a backward reset and a leader change the group resumes from the
    /// followers' higher offset.
    pub fn reset_offset(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
    ) -> Result<(), BusServiceError> {
        // First: the name is part of NUL-separated fjall keys, so an
        // unvalidated one could address another group's offsets.
        validate_group_name(group)?;
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, topic)
            .map_err(|_| deny(BusAction::Admin, topic))?;
        // The topic must still exist, and this org must not have been
        // `purge_org`'d since - otherwise this would recreate a fjall
        // offset key for data that no longer has a corresponding topic row
        // (an admin re-issuing a stale reset request, or a UI action
        // replayed after the topic/org was already erased).
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        check_partition_in_range(topic, partition, &cfg)?;
        // Before the group row: a replica holds no row of a group it never
        // served, and "not found" would hide that the leader is elsewhere.
        check_leader_role(&self.replication_state(), &ctx.org_id, topic, partition)?;
        self.require_group_row(&ctx.org_id, group, topic)?;
        // Read straight off the partition: Admin is already authorized, and
        // `partition_stats` would additionally demand Consume.
        let stats = self.read_partition_stats(&ctx.org_id, topic, partition, &cfg)?;
        if offset < stats.earliest_offset || offset > stats.high_watermark {
            return Err(BusServiceError::InvalidArgument(format!(
                "offset {offset} is outside partition {partition} of topic '{topic}': \
                 the retained range is {}..={}",
                stats.earliest_offset, stats.high_watermark
            )));
        }
        // The group's commit mutex keeps a consumer `commit` from validating
        // against the old offset and writing after this reset.
        let lock = self
            .commit_locks
            .entry((ctx.org_id.clone(), group.to_string()))
            .or_insert_with(|| Arc::new(parking_lot::Mutex::new(())))
            .clone();
        let guard = lock.lock();
        // Again under the lock: leadership may have moved while this call
        // waited for it, and a follower's offset write is never read.
        let replication = self.replication_state();
        check_leader_role(&replication, &ctx.org_id, topic, partition)?;
        // And the topic: the removal of a deleted one waits this lock out after
        // the row is gone (`wait_for_commits`), so an offset is never written
        // behind it for a topic created again under the name.
        if crate::db::repository::bus_topic_get(&self.db, &self.instance_id, &ctx.org_id, topic)?
            .is_none_or(|row| row.generation != cfg.generation)
        {
            return Err(BusServiceError::TopicNotFound {
                name: topic.to_string(),
            });
        }
        // `force_commit`, not `commit`: this is the one legitimate
        // path allowed to move an offset BACKWARD, gated on `bus.admin` and
        // audited right below - `commit`'s own monotonicity guard exists
        // specifically to keep every other caller off this move.
        self.offsets
            .force_commit(&ctx.org_id, group, topic, partition, offset, now_ms())?;
        // After the write: a handle that sees the new seq must read the new
        // committed offset when it reloads its cursor.
        self.offset_resets.note((
            ctx.org_id.clone(),
            group.to_string(),
            topic.to_string(),
            partition,
        ));
        drop(guard);
        if let Some(coordinator) = replication.coordinator() {
            coordinator.note_offset_commit(&ctx.org_id, group, topic, partition, offset, 0);
        }
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.offset.reset",
            Some(topic),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!(
                    "group={group} partition={partition} offset={offset}"
                )),
            )),
            None,
            None,
        );
        Ok(())
    }

    // ---- Publish (PLAN §6.1) --------------------------------------------

    pub fn publish(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        batch: PublishBatch,
    ) -> Result<PublishResult, BusServiceError> {
        self.publish_counted(ctx, topic, batch, Counting::BySource)
    }

    /// `publish`, counted in the traffic statistics as `counting` says.
    fn publish_counted(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        batch: PublishBatch,
        counting: Counting,
    ) -> Result<PublishResult, BusServiceError> {
        // A write that waited out a leader transfer at `preflight` finds this
        // node a follower when it is let through, and is refused naming the
        // new leader before anything was appended: the one retry sends it
        // there, instead of answering `NotLeader` for a transfer that has
        // completed. Only a refusal made at `preflight` is retried (a refused
        // forward has had its own second attempt), and not when the new leader
        // is unreachable.
        //
        // The two attempts are ONE call in the statistics: one meter, timed
        // from the first attempt to the end of the second, and only the
        // outcome of the last one counts.
        let coordinator = self.replication();
        let retry = coordinator.as_ref().map(|_| batch.clone());
        let mut meter = PublishMeter::start(counting, PublishSource::Local);
        PREFLIGHT_REFUSED.with(|flag| flag.set(false));
        let first = self.publish_routed_body(
            ctx,
            topic,
            batch,
            None,
            false,
            PublishSource::Local,
            None,
            &mut meter,
        );
        let result = match (first, coordinator, retry) {
            (
                Err(BusServiceError::NotLeader {
                    leader_node_id: Some(leader),
                    ..
                }),
                Some(coordinator),
                Some(batch),
            ) if PREFLIGHT_REFUSED.with(|flag| flag.replace(false))
                && coordinator.node_reachable(&leader) =>
            {
                self.publish_routed_body(
                    ctx,
                    topic,
                    batch,
                    None,
                    false,
                    PublishSource::Local,
                    None,
                    &mut meter,
                )
            }
            (first, ..) => first,
        };
        meter.finish(&result);
        result
    }

    /// `publish` for a write the BROKER makes into `__dlq.<topic>` (the
    /// dead letter of a failed delivery, the quarantine of a rejected
    /// publish). Authorization is unchanged; only the field-policy write rule
    /// is skipped, see `publish_routed`. Never reachable from a public
    /// publish path.
    fn publish_dead_letter(
        &self,
        ctx: &BusCallContext,
        dlq_topic: &str,
        batch: PublishBatch,
        source: PublishSource<'_>,
    ) -> Result<PublishResult, BusServiceError> {
        self.publish_routed(ctx, dlq_topic, batch, None, true, source, None)
    }

    /// `publish`, with the partition of `__dlq.<topic>` a `validation = dlq`
    /// schema violation is quarantined to: `None` spreads them like any
    /// keyless write, `Some(p)` pins them to `p` - `dlq_retry` passes the
    /// DLQ partition it already leads, so a record its validation rejects
    /// again cannot fail to land for want of another partition's leader.
    ///
    /// `source` says how the call reached this node: records for partitions
    /// led elsewhere go to their leaders only for `PublishSource::Local`
    /// (`replication::forward`), and a refusal of a forwarded call names the
    /// forwarding peer in its audit row.
    ///
    /// `preassigned` is the partition of each record of `batch`, in order,
    /// chosen by the node that forwarded the call; `None` resolves them here.
    ///
    /// Records the call in the topic's publish statistics when this node is
    /// the one that accepted it from its caller (`PublishSource::counts_call`):
    /// a call forwarded here, or the local half of a forwarded one, is counted
    /// by the node that took it in, so the total over a cluster is exact. A
    /// call is what the caller sent: it counts the records and bytes it was
    /// given whether it was taken or refused, and is an error when it was
    /// refused (authorization of an existing topic included) or when records of
    /// it were diverted to the dead-letter topic. A refusal before the topic is
    /// known (no such topic) has no key to count under and is not recorded.
    #[allow(clippy::too_many_arguments)]
    fn publish_routed(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        batch: PublishBatch,
        quarantine_partition: Option<u32>,
        broker_dead_letter: bool,
        source: PublishSource<'_>,
        preassigned: Option<Vec<u32>>,
    ) -> Result<PublishResult, BusServiceError> {
        self.publish_routed_counted(
            ctx,
            topic,
            batch,
            quarantine_partition,
            broker_dead_letter,
            source,
            preassigned,
            Counting::BySource,
        )
    }

    /// `publish_routed`, counted in the traffic statistics as `counting` says.
    #[allow(clippy::too_many_arguments)]
    fn publish_routed_counted(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        batch: PublishBatch,
        quarantine_partition: Option<u32>,
        broker_dead_letter: bool,
        source: PublishSource<'_>,
        preassigned: Option<Vec<u32>>,
        counting: Counting,
    ) -> Result<PublishResult, BusServiceError> {
        let mut meter = PublishMeter::start(counting, source);
        let result = self.publish_routed_body(
            ctx,
            topic,
            batch,
            quarantine_partition,
            broker_dead_letter,
            source,
            preassigned,
            &mut meter,
        );
        meter.finish(&result);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_routed_body(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        mut batch: PublishBatch,
        quarantine_partition: Option<u32>,
        broker_dead_letter: bool,
        source: PublishSource<'_>,
        preassigned: Option<Vec<u32>>,
        meter: &mut PublishMeter,
    ) -> Result<PublishResult, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        meter.note_batch(&batch.records);
        let refusal_note = source.audit_note();
        self.authorizer
            .authorize(ctx, BusAction::Produce, topic)
            .map_err(|_| {
                self.audit_windowed(
                    ctx,
                    "bus.produce.denied",
                    Some(topic),
                    refusal_note.as_deref(),
                );
                // A refusal to publish to a topic that exists is an error of
                // that topic; one for a name that does not exist has no key.
                if meter.counting {
                    meter.cell = self
                        .topic_config_with_stats(&ctx.org_id, topic)
                        .ok()
                        .map(|(_, cell)| cell);
                }
                deny(BusAction::Produce, topic)
            })?;
        if batch.records.is_empty() {
            return Err(BusServiceError::InvalidArgument(
                "publish batch has no records".to_string(),
            ));
        }
        let (cfg, stats_cell) = self.topic_config_with_stats(&ctx.org_id, topic)?;
        meter.cell = Some(stats_cell);
        self.check_environment(&cfg)?;
        for r in &batch.records {
            if r.payload.len() > cfg.max_inline_bytes {
                return Err(BusServiceError::PayloadTooLarge {
                    len: r.payload.len(),
                    max_inline_bytes: cfg.max_inline_bytes,
                });
            }
        }
        // Field policy write check (SUM/tentabus/POLITYKI-POL.md,
        // `mode=reject`): resolved and validated for the WHOLE batch up
        // front, before partition resolution/dedup/quota, so a rejected
        // batch pays none of that cost and never partially lands. `None`
        // (the overwhelmingly common case - no policy row for this
        // topic/actor) costs one indexed point lookup and nothing else.
        //
        // A dead-letter topic is written by the broker (`note_delivery_failure`,
        // the quarantine of a rejected publish) on behalf of whoever consumed
        // or published the record, with the payload of the SOURCE topic: the
        // source's write rule judged the producer already, and applied to
        // the DLQ topic (`resolve` redirects it) it would read a binary
        // payload as the DLQ topic's own text format and refuse the dead
        // letter, leaving the delivery to be retried for ever. Only those
        // broker writes (`broker_dead_letter`, never derived from the topic
        // name) skip the rule. A public publish to `__dlq.<topic>` carries a
        // payload nobody can judge against the source's rule (it is a dead
        // letter envelope), yet `dlq_retry` would move it into the source
        // topic, so a producer the rule binds is refused instead.
        let write_policy = if broker_dead_letter {
            None
        } else {
            field_policies::resolve(
                &self.db,
                &self.instance_id,
                &ctx.org_id,
                topic,
                field_policies::PolicySubject::Actor(
                    ctx.actor_kind,
                    ctx.actor.as_deref().unwrap_or(""),
                ),
                field_policies::Direction::Write,
            )?
        };
        if write_policy.is_some() && topic.starts_with(dlq::DLQ_TOPIC_PREFIX) {
            self.audit_windowed(
                ctx,
                "bus.field_not_allowed",
                Some(topic),
                refusal_note.as_deref(),
            );
            return Err(deny(BusAction::Produce, topic));
        }
        if let Some(policy) = write_policy.as_ref() {
            match field_policies::topic_kind(
                &self.db,
                &self.instance_id,
                &ctx.org_id,
                &cfg.content_type,
                cfg.schema_id.as_deref(),
            )? {
                // F4 B6: the fields of an Avro, Protobuf or Thrift record are
                // read with the pattern the topic validates with.
                field_policies::TopicKind::Binary { subject, .. } => {
                    let resolved =
                        self.resolve_validator(&ctx.org_id, &subject)?
                            .ok_or_else(|| BusServiceError::SchemaNotFound {
                                subject: subject.clone(),
                            })?;
                    let mut work = schema_registry::ValidationBudget::for_batch(
                        &ctx.org_id,
                        batch.records.iter().map(|r| r.payload.len()).sum(),
                    );
                    for r in &batch.records {
                        if let Err(e) = field_policies::validate_write_binary(
                            policy,
                            resolved.schema_type,
                            &resolved.compiled,
                            &r.payload,
                            topic,
                            &mut work,
                        ) {
                            self.audit_windowed(
                                ctx,
                                "bus.field_not_allowed",
                                Some(topic),
                                refusal_note.as_deref(),
                            );
                            return Err(e);
                        }
                    }
                }
                kind => {
                    let format = match kind {
                        field_policies::TopicKind::Text(format) => format,
                        _ => payload_format::PayloadFormat::Json,
                    };
                    for r in &batch.records {
                        if let Err(e) =
                            field_policies::validate_write(policy, format, &r.payload, topic)
                        {
                            self.audit_windowed(
                                ctx,
                                "bus.field_not_allowed",
                                Some(topic),
                                refusal_note.as_deref(),
                            );
                            return Err(e);
                        }
                    }
                }
            }
        }
        // Partitions are chosen on the records as they arrive, and a call that
        // may be forwarded is split here, BEFORE the per-record checks below:
        // a record for a partition led elsewhere is checked, counted and
        // audited by its leader only, never twice. Whole-batch refusals
        // (authorization, size, field policy) have been made above, so such a
        // batch is still refused as a whole.
        //
        // A node still waiting for its coordinator appends nothing: the copy
        // here may be another leader's replica (`ReplicationState::Awaiting`).
        // Read once, with the coordinator used below, so a coordinator
        // installed meanwhile cannot let this call append with no preflight.
        let protected = self.protect_batch(ctx, &cfg, &mut batch, broker_dead_letter)?;
        if protected.is_some() {
            self.authorizer.authorize(ctx,BusAction::Produce,topic).map_err(|_|deny(BusAction::Produce,topic))?;
            if !broker_dead_letter {
                if let Some(permissions)=field_policies::resolve(
                    &self.db,&self.instance_id,&ctx.org_id,topic,
                    field_policies::PolicySubject::Actor(ctx.actor_kind,ctx.actor.as_deref().unwrap_or("")),
                    field_policies::Direction::Write,
                )?{
                    let format=payload_format::PayloadFormat::from_content_type(&cfg.content_type);
                    for record in &batch.records{
                        field_policies::validate_write(&permissions,format,&record.payload,topic)?;
                    }
                }
            }
        }
        let replication = self.replication_state();
        if matches!(replication, ReplicationState::Awaiting) {
            PREFLIGHT_REFUSED.with(|flag| flag.set(true));
            return Err(awaiting_replication_error());
        }
        // R3: with no mesh the one copy here is all there is, and a write
        // the topic acknowledges only on two or more would be acknowledged
        // on this disk alone.
        if matches!(replication, ReplicationState::Alone) {
            let copies = cfg.write_rule().copies_required();
            if copies >= 2 {
                return Err(BusServiceError::ReplicationNeedsMesh {
                    topic: topic.to_string(),
                    copies,
                });
            }
        }
        let coordinator = replication.coordinator().cloned();
        let mut tags: Option<Vec<u32>> = preassigned;
        let mut foreign: Vec<ForeignGroup> = Vec::new();
        // Where each record kept here sat in the batch as it arrived (a split
        // for forwarding shrinks the batch; fates are told per original record).
        let mut kept_index: Option<Vec<usize>> = None;
        // What became of each record of the call, by its position in the
        // call: a partly applied publish names it, so its caller can tell
        // which records were written and where (`PartialPublish::records`).
        // Every record gets its partition below before anything is written;
        // a record schema validation diverts is `Unknown` until its
        // quarantine copy is written or known not to be.
        let mut fates: Vec<RecordPlace> = vec![RecordPlace::Unknown; batch.records.len()];
        if tags.is_none() {
            if let Some(coordinator) = &coordinator {
                if source.may_forward() && coordinator.can_forward_publish() {
                    let assigned = self.resolve_partitions(&ctx.org_id, topic, &cfg, &batch);
                    let mut led_here: std::collections::HashMap<u32, bool> =
                        std::collections::HashMap::new();
                    let mut kept_records = Vec::with_capacity(batch.records.len());
                    let mut kept_tags = Vec::with_capacity(batch.records.len());
                    let mut kept_at = Vec::with_capacity(batch.records.len());
                    for (original, (record, partition)) in std::mem::take(&mut batch.records)
                        .into_iter()
                        .zip(assigned)
                        .enumerate()
                    {
                        fates[original] = RecordPlace::Partition(partition);
                        let here = *led_here.entry(partition).or_insert_with(|| {
                            matches!(
                                coordinator.role(&ctx.org_id, topic, partition),
                                PartitionRole::Leader { .. }
                            )
                        });
                        if here {
                            kept_records.push(record);
                            kept_tags.push(partition);
                            kept_at.push(original);
                        } else {
                            match foreign.iter_mut().find(|g| g.partition == partition) {
                                Some(group) => {
                                    group.records.push(record);
                                    group.at.push(original);
                                }
                                None => foreign.push(ForeignGroup {
                                    partition,
                                    records: vec![record],
                                    at: vec![original],
                                }),
                            }
                        }
                    }
                    batch.records = kept_records;
                    tags = Some(kept_tags);
                    kept_index = Some(kept_at);
                    replication::forward::ensure_forwardable(&foreign)?;
                }
            }
        }

        // SUM/tentabus/PLAN-F3.md §4: schema validation. `off` (the
        // default, and every pre-F3 topic's value) is a single enum
        // comparison and touches nothing else - P11/P12 structurally
        // unaffected. `warn`/`dlq` resolve the bound subject's compiled
        // validator (cached, invalidated by `schema_registry::generation()`)
        // and check every record's payload against it BEFORE partitioning/
        // dedup/quota, same up-front placement as the field-policy block
        // above (§3 rule 6: field policy first, schema second).
        let mut schema_rejected: u32 = 0;
        let mut schema_dropped: u32 = 0;
        let mut pending_quarantine: Vec<PublishRecord> = Vec::new();
        // The position in the call of each record in `pending_quarantine`.
        let mut quarantine_at: Vec<usize> = Vec::new();
        if cfg.validation != topics::ValidationMode::Off {
            let subject = cfg
                .schema_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .ok_or_else(|| BusServiceError::SchemaNotFound {
                    subject: String::new(),
                })?;
            let resolved = self
                .resolve_validator(&ctx.org_id, &subject)?
                .ok_or_else(|| BusServiceError::SchemaNotFound {
                    subject: subject.clone(),
                })?;
            let ops = resolved.schema_type.ops();
            let compiled = &resolved.compiled;
            let mut kept: Vec<PublishRecord> = Vec::with_capacity(batch.records.len());
            let mut kept_tags: Vec<u32> = Vec::new();
            let mut kept_at: Vec<usize> = Vec::with_capacity(batch.records.len());
            let record_tags = tags.take();
            let mut violations: Vec<PublishRecord> = Vec::new();
            let mut violation_at: Vec<usize> = Vec::new();
            // One allowance for the whole batch: per-record budgets would let
            // N hostile records cost N times the per-document cap.
            let mut work = schema_registry::ValidationBudget::for_batch(
                &ctx.org_id,
                batch.records.iter().map(|r| r.payload.len()).sum(),
            );
            for (index, mut r) in std::mem::take(&mut batch.records).into_iter().enumerate() {
                let tag = record_tags.as_ref().map(|t| t[index]);
                let original = kept_index.as_ref().map_or(index, |at| at[index]);
                // A document the check gave up on is quarantined or warned
                // about like a violation, but under its own reason: it is
                // not known to be invalid.
                let verdict = match ops.validate_metered(compiled, &r.payload, &mut work) {
                    Ok(()) => Ok(()),
                    Err(schema_registry::SchemaError::Violation(detail)) => {
                        Err((dlq::DlqReason::SchemaViolation, detail))
                    }
                    Err(schema_registry::SchemaError::LimitExceeded(detail)) => {
                        Err((dlq::DlqReason::SchemaCheckTooComplex, detail))
                    }
                    Err(other) => {
                        return Err(BusServiceError::SchemaViolation {
                            topic: topic.to_string(),
                            subject: subject.clone(),
                            version: resolved.version,
                            detail: other.to_string(),
                        });
                    }
                };
                match verdict {
                    Ok(()) => {
                        // Only a record that ran validation AND PASSED gets
                        // stamped - a `warn`-mode violation stays `0`
                        // (PLAN-F3 §4.6).
                        r.schema_id = resolved.schema_ref_id;
                        kept.push(r);
                        kept_tags.extend(tag);
                        kept_at.push(original);
                    }
                    Err((reason, detail)) => {
                        // A check that gave up is not a violation: it has
                        // its own counter and audit action so a dashboard
                        // rate of "invalid records" is not inflated by
                        // documents that may well be valid.
                        let (counter, action) = match reason {
                            dlq::DlqReason::SchemaCheckTooComplex => (
                                &self.schema_check_too_complex_total,
                                "bus.schema.check_too_complex",
                            ),
                            _ => (&self.schema_violations_total, "bus.schema.violation"),
                        };
                        counter.fetch_add(1, Ordering::Relaxed);
                        self.audit_windowed(
                            ctx,
                            action,
                            Some(topic),
                            Some(&format!(
                                "subject={subject} version={} reason={} {detail}",
                                resolved.version,
                                reason.as_str()
                            )),
                        );
                        match cfg.validation {
                            topics::ValidationMode::Warn => {
                                tracing::warn!(
                                    org_id = %ctx.org_id, topic, subject = %subject,
                                    version = resolved.version, detail = %detail,
                                    "schema violation (warn mode): record accepted unchanged"
                                );
                                kept.push(r);
                                kept_tags.extend(tag);
                                kept_at.push(original);
                            }
                            topics::ValidationMode::Dlq => {
                                tracing::warn!(
                                    org_id = %ctx.org_id, topic, subject = %subject,
                                    version = resolved.version, detail = %detail,
                                    "schema violation (dlq mode): record diverted to DLQ"
                                );
                                let mut copy = dlq::build_publish_violation_record(
                                    topic,
                                    reason.as_str(),
                                    &detail,
                                    ctx,
                                    &r,
                                );
                                if ctx.origin == bridge::BRIDGE_ORIGIN {
                                    let bridge_reason =
                                        if detail == schema_registry::PAYLOAD_NOT_JSON {
                                            "invalid_json"
                                        } else {
                                            reason.as_str()
                                        };
                                    dlq::mark_bridge_rejected(&mut copy, bridge_reason);
                                    dlq::note_bridge_rejection(original);
                                }
                                fates[original] = RecordPlace::Unknown;
                                violations.push(copy);
                                violation_at.push(original);
                            }
                            topics::ValidationMode::Off => {
                                unreachable!("guarded by the `cfg.validation != Off` check above")
                            }
                        }
                    }
                }
            }
            pending_quarantine = violations;
            quarantine_at = violation_at;
            batch.records = kept;
            tags = record_tags.map(|_| kept_tags);
            kept_index = Some(kept_at);
            if batch.records.is_empty() && foreign.is_empty() {
                // Nothing is left to append, so nothing to wait for first.
                if !pending_quarantine.is_empty() {
                    (schema_rejected, schema_dropped) = self.quarantine_violations(
                        ctx,
                        topic,
                        &cfg,
                        std::mem::take(&mut pending_quarantine),
                        &quarantine_at,
                        &mut fates,
                        quarantine_partition,
                        source,
                    )?;
                }
                return Ok(PublishResult {
                    duplicate: false,
                    accepted: 0,
                    deduplicated: 0,
                    partitions: Vec::new(),
                    schema_rejected,
                    schema_dropped,
                    fenced: 0,
                    records: fates,
                });
            }
        }

        // The dedup key is computed by evaluating `cfg.idempotency_key`'s
        // CEL expression per record (`compute_idempotency_dedup_key`) - a
        // per-record RUNTIME outcome (an absent field, a non-scalar
        // result), not something the WHOLE batch can fail on together the
        // way "every record carries a key" used to. Validated here up
        // front anyway (before any engine append) rather than lazily per
        // partition group below, for the same reason the old presence
        // check ran here: a batch that fans out across partitions must not
        // partially land before failing on a later record. The computed
        // key itself is intentionally NOT kept from this pass - it is
        // cheap to recompute (the CEL program is compiled once and cached
        // by `flow_engine::expr`, so this only re-runs the interpreter, not
        // the parser) and keeping it would require threading a second
        // value through every downstream per-partition-group structure
        // below for a feature that is opt-in per topic.
        if let Some(expr_text) = &cfg.idempotency_key {
            for r in batch
                .records
                .iter()
                .chain(foreign.iter().flat_map(|g| g.records.iter()))
            {
                compute_idempotency_dedup_key(expr_text, r, topic)?;
            }
        }

        // Per-record partitioning: group records by
        // their assigned partition, preserving relative order within each
        // group, then append/replay-check one engine batch per partition.
        // Resolved BEFORE the quota check below (M2, PLAN-M2 §1e) so a
        // `preflight` failure - this node not being leader, or not having
        // enough ISR, for one of the target partitions - is caught and
        // returned WITHOUT having already spent this call's quota tokens;
        // charging quota for a publish that never touches the engine would
        // be a real (if minor) resource leak for a producer that keeps
        // retrying against a partition it can never reach.
        let assigned = match tags {
            Some(tags) => tags,
            None => self.resolve_partitions(&ctx.org_id, topic, &cfg, &batch),
        };
        // Each group keeps the position in the call of each of its records:
        // a record the loop below drops as a duplicate is told as such by
        // that position, never as one of its partition.
        let mut groups: Vec<(u32, Vec<PublishRecord>, Vec<usize>)> = Vec::new();
        for (index, (record, partition)) in batch.records.into_iter().zip(assigned).enumerate() {
            let position = kept_index.as_ref().map_or(index, |at| at[index]);
            fates[position] = RecordPlace::Partition(partition);
            match groups.iter_mut().find(|(p, _, _)| *p == partition) {
                Some((_, recs, at)) => {
                    recs.push(record);
                    at.push(position);
                }
                None => groups.push((partition, vec![record], vec![position])),
            }
        }

        // M2 (PLAN-M2 §1e): fail fast, before any append, when this node is
        // not the leader (or lacks enough ISR) for a target partition.
        // `None` (a node with no mesh, refused above while one is awaited)
        // skips this entirely: RF=1's publish path is byte-for-byte the M1
        // path (PLAN-M2 §4.1 A1).
        //
        // The term each partition was admitted under travels to its append
        // (`Partition::append_batch_as_leader`) and on to its replica wait:
        // leadership can move during the earlier partitions' quorum waits,
        // and a write admitted in one term must not land in a log that
        // meanwhile belongs to the next, nor be confirmed by acknowledgements
        // of a log that took another record at its offset.
        let mut admitted_terms: Vec<(u32, WriteTerm)> = Vec::new();
        if let Some(coordinator) = &coordinator {
            for (partition, _, _) in &groups {
                let term = coordinator
                    .preflight_rule(&ctx.org_id, topic, *partition, cfg.write_rule())
                    .map_err(|e| {
                        PREFLIGHT_REFUSED.with(|flag| flag.set(true));
                        map_repl_error(coordinator, &ctx.org_id, topic, *partition, e)
                    })?;
                admitted_terms.push((*partition, term));
            }
        }

        let total_records: u32 = groups.iter().map(|(_, recs, _)| recs.len() as u32).sum();
        let total_bytes: u64 = groups
            .iter()
            .flat_map(|(_, recs, _)| recs.iter())
            .map(|r| r.payload.len() as u64)
            .sum();
        // PLAN §7.1 `max_bytes`: the org-wide STORAGE ceiling, checked
        // before the rate buckets below so a publish rejected for disk never
        // spends this call's rate tokens (the same reasoning that puts
        // `resolve_partitions`/`preflight` ahead of the quota check).
        //
        // `org_stored_bytes` is a map lookup plus an atomic load - no
        // filesystem access on this path at all (see its field doc). The
        // `requested` term is this call's PAYLOAD bytes, a lower bound on
        // the segment bytes the appends below would actually add (batch
        // header + per-record framing push the real figure higher, lz4 can
        // push it lower), so the check admits a batch that lands exactly on
        // the ceiling and may overshoot it by one batch's framing before the
        // NEXT publish is refused. Deliberate: the exact figure is only
        // known once the batches are built per partition group, and a coarse
        // "one org must not fill the node's disk" ceiling must not reject a
        // publish over framing bytes it cannot show the operator.
        let max_bytes_total = self.quota.max_bytes_total(&ctx.org_id);
        let stored_bytes = self.org_stored_bytes(&ctx.org_id);
        if total_records > 0 && stored_bytes.saturating_add(total_bytes) > max_bytes_total {
            self.audit_windowed(ctx, "bus.quota.exceeded", Some(topic), None);
            self.throttled_total.fetch_add(1, Ordering::Relaxed);
            return Err(BusServiceError::MaxBytesTotalExceeded {
                org_id: ctx.org_id.clone(),
                max: max_bytes_total,
                current: stored_bytes,
                requested: total_bytes,
            });
        }
        if let Err(e) = self
            .quota
            .try_consume(&ctx.org_id, total_records, total_bytes)
        {
            // Both the retryable `QuotaExceeded` and the hard
            // `QuotaRequestTooLarge` config error are audited the same way
            //: the action name is about "a publish was
            // rejected by the org's quota", not about which quota-error
            // subtype fired.
            self.audit_windowed(ctx, "bus.quota.exceeded", Some(topic), None);
            self.throttled_total.fetch_add(1, Ordering::Relaxed);
            return Err(e);
        }

        // Layer 2's persistent store is per-topic, not per-partition, so it
        // is opened once and shared across every group below. Opened before
        // the quarantine copies are written: a store that cannot be opened
        // fails the call with nothing written anywhere, never after a copy
        // landed in the DLQ with no word of it in the answer.
        let dedup_handle = if cfg.idempotency_key.is_some() {
            Some(self.dedup_store(&ctx.org_id, topic, &cfg)?)
        } else {
            None
        };

        // The append is admitted: the leader and the ISR are there and the
        // quota is paid. Only now do the violating records go to the DLQ, so
        // a call refused above never leaves quarantine copies behind that its
        // retry would write again.
        if !pending_quarantine.is_empty() {
            (schema_rejected, schema_dropped) = self.quarantine_violations(
                ctx,
                topic,
                &cfg,
                std::mem::take(&mut pending_quarantine),
                &quarantine_at,
                &mut fates,
                quarantine_partition,
                source,
            )?;
        }

        // Catches a duplicate key appearing MORE THAN ONCE within this same
        // call, across groups sharing the same dedup store: two-phase
        // dedup (see below) only commits a key to the persistent store
        // after a successful append, so without this the store alone would
        // not catch two copies of the same key landing in the same
        // request. Only within THIS call, though: two CONCURRENT `publish`
        // calls racing the same key each build their own `seen_this_call`
        // and each read `store.contains` before either has reached its own
        // `store.insert` (still deferred past the append, see the
        // TWO-PHASE comment below) - both can observe "not seen" and both
        // append, landing the same key twice. The direction is the safe
        // one for a dedup layer sitting in front of at-least-once delivery
        // (a false negative, never a false positive that drops a unique
        // record), but it is a real gap, not just a theoretical one; a
        // caller that needs exactly-once for concurrent producers of the
        // same key still needs `producer` identity (layer 1) on top of this.
        let mut seen_this_call: HashSet<Bytes> = HashSet::new();

        // Validated once per publish: an invalid ctx id is not stamped. A
        // protected topic takes only the id its check let through.
        let ctx_correlation_id = match &protected {
            Some(checked) => checked.correlation_id.as_deref(),
            None => ctx.correlation_id.as_deref().filter(|id| {
                let ok = correlation::validate(id);
                if !ok {
                    tracing::warn!("bus: ignoring invalid correlation id on the call context");
                }
                ok
            }),
        };
        let mut acks: Vec<PartitionAck> = Vec::with_capacity(groups.len());
        let mut total_accepted = 0u32;
        let mut total_accepted_bytes = 0u64;
        let mut total_deduplicated = 0u32;
        let mut total_fenced = 0u32;
        let mut any_replay = false;
        // An error met partway through the loop below goes through
        // `partial_publish`, with the groups written so far and the fate of
        // every record of the call.
        for (partition, mut records, mut at) in groups {
            // Layer 1, per-record mode (PLAN-M5 18.5, variant B): the records
            // of a bridge's source stream carry their source number, and the
            // group drops each one the stream's mark on THIS partition
            // already covers. Still one fjall lookup per partition group.
            //
            // Whole-call refusals (field policy, size, schema routing, dedup
            // key) were made above, before the groups were formed, so a call
            // is refused as a whole or its groups are written one by one;
            // no record is refused in between. A failure in between (not
            // the leader, quota, ack timeout) leaves the earlier groups
            // written and marked; the caller repeats the whole call and this
            // filter writes only what is missing. What it cannot prevent
            // (it is at-least-once at the edges): a group whose ack timed out
            // after the append is written again by the repeat, because its
            // mark is only saved after the acks; the same when saving the
            // mark fails; and two writers of one stream that overlap.
            let per_record = batch.producer.is_some()
                && records.first().is_some_and(|r| r.seq.is_some());
            if let (true, Some(identity)) = (per_record, &batch.producer) {
                match self
                    .producer_seq
                    .stream_state(&ctx.org_id, topic, partition, identity)
                    .map_err(|e| partial_publish(&acks, &fates, e))?
                {
                    producer::StreamState::Fenced { .. } => {
                        total_fenced += records.len() as u32;
                        continue;
                    }
                    producer::StreamState::Open {
                        last_seq,
                        offset,
                        partitions: saved_partitions,
                    } => {
                        if saved_partitions != 0 && saved_partitions != cfg.partitions {
                            tracing::warn!(
                                org_id = %ctx.org_id, topic, partition,
                                saved_partitions, partitions = cfg.partitions,
                                "the mark of a stream was saved under another partition count; \
                                 records may be written again"
                            );
                        }
                        // A record passes only if it is numbered above
                        // everything the stream has on this partition, the
                        // earlier records of this call included: a number
                        // that does not rise is a repeat of one written.
                        let mut high = last_seq;
                        let mut regressed = 0u64;
                        let before = records.len();
                        // `retain` visits the records once, in order: the
                        // positions of those kept are kept alongside.
                        let mut positions = at.iter();
                        let mut kept_at = Vec::with_capacity(at.len());
                        records.retain(|r| {
                            let position = positions.next().copied();
                            let keep = match r.seq {
                                Some(seq) if high.is_some_and(|high| seq <= high) => {
                                    regressed += u64::from(high != last_seq);
                                    false
                                }
                                Some(seq) => {
                                    high = Some(seq);
                                    true
                                }
                                None => true,
                            };
                            if keep {
                                kept_at.extend(position);
                            }
                            keep
                        });
                        at = kept_at;
                        if regressed > 0 {
                            self.stream_seq_regressions_total
                                .fetch_add(regressed, Ordering::Relaxed);
                            tracing::warn!(
                                org_id = %ctx.org_id, topic, partition, regressed,
                                "records of a stream were numbered below earlier ones of the same call"
                            );
                        }
                        let skipped = before - records.len();
                        if skipped > 0 {
                            any_replay = true;
                            total_deduplicated += skipped as u32;
                            if records.is_empty() {
                                acks.push(PartitionAck {
                                    partition,
                                    base_offset: offset,
                                    accepted: 0,
                                });
                                continue;
                            }
                        }
                    }
                }
            }

            // Layer 1: producer idempotency (PLAN §3.1), one fjall lookup
            // per PARTITION GROUP (not per record), checked before the
            // engine append so a duplicate never touches the log.
            // `producer_seq` is keyed by (org, topic, partition,
            // producer_id), so a batch that fans a single producer
            // identity across several partitions gets one independent
            // check per partition - a caller wanting one shared sequence
            // space must pass an explicit `partition` instead of relying
            // on per-record hashing.
            if let (false, Some(identity)) = (per_record, &batch.producer) {
                let outcome = self
                    .producer_seq
                    .check(&ctx.org_id, topic, partition, identity)
                    .map_err(|e| partial_publish(&acks, &fates, e))?;
                match outcome {
                    producer::CheckOutcome::Duplicate { original_offset } => {
                        any_replay = true;
                        acks.push(PartitionAck {
                            partition,
                            base_offset: original_offset,
                            accepted: 0,
                        });
                        continue;
                    }
                    producer::CheckOutcome::Fenced { current_epoch } => {
                        return Err(partial_publish(
                            &acks,
                            &fates,
                            BusServiceError::ProducerFenced { current_epoch },
                        ));
                    }
                    producer::CheckOutcome::Fresh => {}
                }
            }

            // Layer 2: per-record idempotency-key dedup (PLAN §3.1,
            // `dedup.rs` plan B). The dedup key is `cfg.idempotency_key`'s
            // CEL expression evaluated against each record
            // (`compute_idempotency_dedup_key`, `idempotency-key-cel`) -
            // already validated to succeed for every record in this batch
            // by the up-front pass above, so a miss here would mean that
            // pass and this one disagree, which is exactly the kind of
            // violated invariant that should fail the request rather than
            // panic the whole process via `.expect`.
            //
            // TWO-PHASE: `contains` only PROBES the persistent
            // store; nothing is written here. A matching key is filtered
            // out of `kept`, but its `insert` is deferred to
            // `pending_keys`, committed only after `append_batch` below
            // actually succeeds - so a failed/throttled append never
            // poisons the store against a record that never made it into
            // the log (the bug: insert-then-append meant a retry after a
            // transient append failure was rejected as a false-positive
            // duplicate).
            let mut pending_keys: Vec<Bytes> = Vec::new();
            let records = if let Some(store) = &dedup_handle {
                let now = now_ms();
                // `dedup_handle` is only ever `Some` when `cfg.idempotency_key`
                // is, so this always has an expression to evaluate.
                let expr_text = cfg
                    .idempotency_key
                    .as_deref()
                    .expect("dedup_handle implies cfg.idempotency_key is set");
                let mut kept = Vec::with_capacity(records.len());
                for (r, position) in records.into_iter().zip(at.iter().copied()) {
                    let key = match compute_idempotency_dedup_key(expr_text, &r, topic) {
                        Ok(k) => k,
                        Err(e) => {
                            return Err(partial_publish(&acks, &fates, e));
                        }
                    };
                    if seen_this_call.contains(&key) || store.contains(&key, now) {
                        // Told by its position, whatever becomes of the
                        // rest of its group: a duplicate is never one to
                        // send again (`RecordPlace::Duplicate`).
                        fates[position] = RecordPlace::Duplicate;
                        total_deduplicated += 1;
                    } else {
                        seen_this_call.insert(key.clone());
                        pending_keys.push(key);
                        kept.push(r);
                    }
                }
                kept
            } else {
                records
            };

            if records.is_empty() {
                // Every record routed to this partition was a duplicate;
                // nothing was appended, so there is no offset to report
                // for it (no more "borrowing" a foreign
                // `log_end_offset` for an empty append).
                continue;
            }

            let mut builder = tentaflow_bus::BatchBuilder::new(
                0,
                batch.producer.as_ref().map(|p| p.epoch).unwrap_or(0),
            )
            .with_codec(match cfg.compression {
                topics::CompressionPolicy::Lz4 => tentaflow_bus::Codec::Lz4,
                topics::CompressionPolicy::None => tentaflow_bus::Codec::None,
            });
            for r in &records {
                let mut rec = tentaflow_bus::RecordInput::new(r.payload.clone(), r.timestamp_ms)
                    .with_schema_id(r.schema_id);
                if let Some(k) = &r.key {
                    rec = rec.with_key(k.clone());
                }
                for (hk, hv) in &r.headers {
                    // Provenance boundary: a caller-supplied `tf.*`
                    // header (forged, or a stale copy re-threaded through
                    // an internal DLQ send/retry) is dropped here so it
                    // never sits next to the broker's own value below -
                    // see `RESERVED_HEADER_PREFIX`'s doc for why this
                    // strips instead of rejecting.
                    if hk.starts_with(RESERVED_HEADER_PREFIX) {
                        continue;
                    }
                    rec = rec.with_header(hk.clone(), hv.clone());
                }
                // Broker-written provenance headers (PLAN §2.3) - the only
                // `tf.*` values that can ever reach a consumer/UI now that
                // the loop above strips any caller-supplied copy.
                rec = rec.with_header("tf.org", ctx.org_id.clone());
                if let Some(actor) = &ctx.actor {
                    if protected.is_none() {
                        rec = rec.with_header("tf.actor", actor.clone());
                    }
                    // What `tf.actor` names - a key's uid and a user's id
                    // are both bare strings. It stays on a protected topic:
                    // the kind of an author names nobody.
                    rec = rec.with_header("tf.actor_kind", ctx.actor_kind.as_str());
                }
                // Record header wins over the ctx id; an invalid header
                // was never promoted (see `correlation::from_headers`).
                if let Some(cid) = correlation::from_headers(&r.headers).or(ctx_correlation_id) {
                    rec = rec.with_header(
                        tentaflow_protocol::bus::TF_CORRELATION_ID_HEADER,
                        cid.to_string(),
                    );
                }
                rec = rec.with_header("tf.origin", ctx.origin.clone());
                rec = rec.with_header(CONTENT_TYPE_HEADER, cfg.content_type.clone());
                // The environment `check_environment` let through, not a
                // second read of the node's: that one may have changed since.
                rec = rec.with_header("tf.env", cfg.environment.as_str());
                builder
                    .push(rec)
                    .map_err(|e| partial_publish(&acks, &fates, BusServiceError::Engine(e)))?;
            }
            let wire = builder
                .build()
                .map_err(|e| partial_publish(&acks, &fates, BusServiceError::Engine(e)))?;

            let part = self
                .partition_handle(&ctx.org_id, topic, partition, &cfg)
                .map_err(|e| partial_publish(&acks, &fates, e))?;
            // PLAN §7.1 `max_bytes`: the exact number of bytes this append
            // is about to add to the active segment file. `Partition::
            // append_batch` writes this buffer verbatim (the leader path's
            // `patch_base_offset` rewrites 8 header bytes in place and
            // returns the same length), and `Segment::append` advances the
            // segment's length by exactly the buffer's own length - so this
            // is the same unit `sealed_segments()`/`active_segment_len()`
            // report and the same unit `run_retention_sweep` subtracts.
            // Read before `wire` is moved into the append.
            let appended_segment_bytes = wire.len() as u64;
            let admitted_term = admitted_terms
                .iter()
                .find(|(p, _)| *p == partition)
                .map(|&(_, term)| term);
            let admitted = admitted_term.map(|term| term.epoch);
            // The mark a replica needs to keep the stream's deduplication
            // after a failover travels with the batch: noted by the writer
            // thread once the batch has landed and its group is durable,
            // just before the log end moves past it (so before a feeder can
            // see the batch, and never for a batch that failed), shipped as
            // `ReplProducerMark`.
            let group_mark_seq = batch.producer.as_ref().map(|identity| {
                if per_record {
                    records.iter().filter_map(|r| r.seq).max().unwrap_or(identity.base_seq)
                } else {
                    identity.base_seq
                }
            });
            let append = match (&batch.producer, group_mark_seq, coordinator.is_some()) {
                (Some(identity), Some(base_seq), true) => {
                    let ring = self.producer_seq.outbound_ring(&ctx.org_id, topic, partition);
                    let mut mark = replication::frames::ReplProducerMark {
                        producer_id: identity.producer_id.clone(),
                        epoch: identity.epoch,
                        base_offset: 0,
                        base_seq,
                    };
                    part.append_batch_hooked(
                        wire,
                        admitted,
                        Box::new(move |base_offset| {
                            mark.base_offset = base_offset;
                            producer::ProducerSeqStore::push_outbound(&ring, base_offset, mark);
                        }),
                    )
                }
                _ => match admitted {
                    Some(epoch) => part.append_batch_as_leader(wire, epoch),
                    None => part.append_batch(wire),
                },
            }
            .map_err(|e| partial_publish(&acks, &fates, map_engine_error(e, topic, partition)))?;
            // Credited HERE, not after the loop: these bytes are durably on
            // this leader's disk from this point on, so a later failure in
            // this same call (`await_acks`, the producer-sequence record)
            // must not make the org's storage counter forget them.
            self.add_org_stored_bytes(&ctx.org_id, appended_segment_bytes);

            // M2 (PLAN-M2 §1e): block until enough replicas have
            // acknowledged `next_offset` to satisfy `cfg.acks`. The group
            // goes into `acked` only once that holds: a wait that fails or
            // times out leaves the records on this leader's disk without the
            // confirmation `acks` promises, and without the dedup keys and
            // producer sequence recorded below, so a resend can store them
            // twice. Such a partition is reported as `uncertain` instead.
            // `None` (no coordinator) skips the wait - RF=1's publish path
            // never blocks here, exactly like M1.
            let accepted = records.len() as u32;
            if let Some(coordinator) = &coordinator {
                let next_offset = append.base_offset + accepted as u64;
                // Every group was admitted above once a coordinator is
                // installed. A term of no leadership proves no continuity, so
                // a missing one could only end the wait as unknown.
                let term = admitted_term.unwrap_or(WriteTerm::at_epoch(0));
                let outcome = coordinator
                    .await_acks_rule(
                        &ctx.org_id,
                        topic,
                        partition,
                        next_offset,
                        cfg.write_rule(),
                        term,
                        self.publish_ack_timeout,
                    )
                    .map_err(|e| {
                        partial_publish(
                            &acks,
                            &fates,
                            in_doubt(
                                vec![partition],
                                map_repl_error(coordinator, &ctx.org_id, topic, partition, e),
                            ),
                        )
                    })?;
                if outcome.acked_nodes < outcome.required {
                    return Err(partial_publish(
                        &acks,
                        &fates,
                        in_doubt(
                            vec![partition],
                            BusServiceError::AckTimeout {
                                acked: outcome.acked_nodes,
                                required: outcome.required,
                            },
                        ),
                    ));
                }
            }

            // Recorded before the dedup-key commit and the producer-sequence
            // record below: both can still fail, and a caller reading
            // `PartialPublish.acked` must see every partition whose write met
            // `acks`, not just the ones where every bookkeeping step after it
            // also succeeded.
            total_accepted += accepted;
            total_accepted_bytes += records.iter().map(|r| r.payload.len() as u64).sum::<u64>();
            acks.push(PartitionAck {
                partition,
                base_offset: append.base_offset,
                accepted,
            });

            // Only now, after the write met `acks`, commit the dedup keys and
            // the producer sequence: a key recorded for a write that may still
            // be lost would drop its resend as a repeat.
            if let Some(store) = &dedup_handle {
                if !pending_keys.is_empty() {
                    let now = now_ms();
                    for key in &pending_keys {
                        store.insert(key, now);
                    }
                }
            }
            if let Some(identity) = &batch.producer {
                if per_record {
                    // The mark is the highest source number written here, not
                    // the batch's `base_seq`.
                    if let Some(last_seq) = group_mark_seq {
                        self.producer_seq
                            .record_seq(
                                &ctx.org_id,
                                topic,
                                partition,
                                identity,
                                last_seq,
                                append.base_offset,
                                cfg.partitions,
                            )
                            .map_err(|e| partial_publish(&acks, &fates, e))?;
                    }
                } else {
                    self.producer_seq
                        .record(&ctx.org_id, topic, partition, identity, append.base_offset)
                        .map_err(|e| partial_publish(&acks, &fates, e))?;
                }
            }
        }

        // What the other leaders took is counted by them, with their own
        // rates and totals.
        let mut forwarded = ForwardTotals::default();
        if let Some(coordinator) = coordinator.as_ref().filter(|_| !foreign.is_empty()) {
            let job = ForwardJob {
                ctx,
                topic,
                producer: batch.producer.as_ref(),
                broker_dead_letter,
                deadline: source.deadline(),
                topic_generation: cfg.generation,
                partitions: cfg.partitions,
                diverts: cfg.validation == topics::ValidationMode::Dlq,
            };
            forwarded = self
                .forward_to_leaders(coordinator, &job, foreign, &mut acks, &mut fates)
                .map_err(|e| partial_publish(&acks, &fates, e))?;
        }

        // The rate of the topic is what its leader appended: records written
        // here (post-dedup, post-quarantine), whoever accepted the call. It
        // runs whether or not the statistics record.
        if total_accepted > 0 {
            if let Some(cell) = &meter.cell {
                cell.record_rate(now_ms(), total_accepted as u64, total_accepted_bytes);
            }
        }
        // M2 (PLAN §8.4): `total_records`/`total_bytes` are this whole
        // call's incoming record count/payload bytes (computed above for
        // the quota check, before per-group dedup filtering) - only reached
        // once every partition group in this call has already landed
        // durably, so a call that fails partway through (or is rejected by
        // quota, counted separately as `throttled_total` above) does not
        // also inflate this counter.
        self.publish_msgs_total
            .fetch_add(total_records as u64, Ordering::Relaxed);
        self.publish_bytes_total
            .fetch_add(total_bytes, Ordering::Relaxed);

        let accepted = total_accepted + forwarded.accepted;
        Ok(PublishResult {
            duplicate: (any_replay || forwarded.duplicate) && accepted == 0,
            accepted,
            deduplicated: total_deduplicated + forwarded.deduplicated,
            partitions: acks,
            schema_rejected: schema_rejected + forwarded.schema_rejected,
            schema_dropped: schema_dropped + forwarded.schema_dropped,
            fenced: total_fenced + forwarded.fenced,
            records: fates,
        })
    }

    /// Async twin of `publish` (PLAN-M2 §1e's frozen contract). `publish`
    /// itself stays fully synchronous end to end (this file's own module
    /// doc, BLOCKING section) - including, as of M2, its `await_acks` call,
    /// which blocks on `ReplicationCoordinator::await_acks` (a sync trait
    /// method; the frozen wave-0 contract does not offer an async variant,
    /// so making just that one call non-blocking would still leave the rest
    /// of `publish` - the engine's own `append_batch` - synchronous too).
    /// Rather than fork a second, ~300-line copy of `publish` against the
    /// engine's `append_batch_async` twin (a real duplication-of-truth risk
    /// this codebase explicitly avoids elsewhere, e.g. `commit`/
    /// `force_commit` sharing one attempt-clearing helper), this runs the
    /// existing synchronous `publish` through `tokio::task::
    /// block_in_place`: it lets the CURRENT worker thread block on
    /// `publish` (which itself awaits the engine's blocking channel recv
    /// AND, when a coordinator is installed, `await_acks`) while Tokio
    /// moves this thread's other runnable tasks onto different workers, so
    /// the runtime as a whole is not starved the way calling `publish`
    /// directly from an `async fn` would starve it.
    ///
    /// PANICS: like every `block_in_place` call, this requires a
    /// multi-threaded Tokio runtime - calling it from a current-thread
    /// runtime panics. Every caller in this repo (`tentaflow/src/main.rs`'s
    /// server) already runs multi-threaded.
    pub async fn publish_async(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        batch: PublishBatch,
    ) -> Result<PublishResult, BusServiceError> {
        tokio::task::block_in_place(|| self.publish(ctx, topic, batch))
    }

    /// Writes `records` of an external system in order, one fate per record
    /// (`RecordFate`): the whole batch goes in one `publish`; when it is
    /// refused for a reason that belongs to a record (a field-policy rule,
    /// size, a missing dedup key) the walk continues record by record, and a
    /// refused record is quarantined to `__dlq.<topic>` as `bridge_rejected`
    /// (or counted and dropped, `RejectMode::Drop`) while the others land.
    /// Anything else (not the leader, quota, ack timeout, ...) ends the walk
    /// at that record with `Failed`: the records after it are `NotAttempted`
    /// and nothing is acknowledged to the source for them. A quarantine copy
    /// that cannot be written is `Failed` too, never a silent loss.
    ///
    /// `producer` names the source stream the records come from, when their
    /// `PublishRecord::seq` carry its numbers: a record the stream already
    /// wrote is skipped (also when the call is repeated after a failure), so
    /// a replay after a restart writes nothing twice. The whole run goes in
    /// one call, which refuses it as a whole before the first partition
    /// group is written (field policy, size, dedup key, schema routing), so
    /// the walk record by record that follows a refusal starts from a run
    /// that wrote nothing, and its per-record publishes carry the numbers
    /// too.
    ///
    /// `origin` names the bridge route: the dead letters of the walk carry it
    /// (`dlq.bridge`, `dlq.bridge_id`, `dlq.bridge_route`,
    /// `dlq.bridge_direction`) next to `dlq.reason = bridge_rejected` and the
    /// underlying reason in `dlq.bridge_reason`. A record that schema
    /// validation (`validation = dlq`) diverted is `Quarantined` too, not
    /// `Accepted`.
    pub async fn publish_each_quarantining(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        records: Vec<PublishRecord>,
        producer: Option<producer::ProducerIdentity>,
        on_reject: RejectMode,
        origin: &dlq::BridgeDlqOrigin,
    ) -> BridgeWrite {
        tokio::task::block_in_place(|| {
            dlq::with_bridge_origin(origin, || {
                self.publish_each_quarantining_blocking(ctx, topic, records, producer, on_reject)
            })
        })
    }

    /// The records of several source streams written side by side, each run
    /// by ONE call of `publish`: the part of a bridge write that is safe to do
    /// concurrently. A lane is the runs of one producer (a run differs from
    /// the one before it in the epoch, which a call carries once); lanes touch
    /// different marks, and the runs of a lane go one after the other, so a
    /// stream is never written out of order. A run that is not `Written` ends
    /// its lane (the runs behind it are `NotAttempted`).
    ///
    /// Nothing here quarantines. A run the topic refuses is handed back
    /// (`Refused`) untouched, because a dead letter written now, behind a
    /// failure in another lane, would be written again when the caller
    /// repeats the batch: the caller walks the refused records in the order
    /// received and stops at the first failure.
    ///
    /// Only for a topic `lanes_may_overlap` allows.
    pub async fn publish_lanes_whole(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        lanes: Vec<Vec<StreamRun>>,
        origin: &dlq::BridgeDlqOrigin,
    ) -> Vec<Vec<LaneOutcome>> {
        tokio::task::block_in_place(|| {
            let lane_count = lanes.len();
            let slots: Vec<parking_lot::Mutex<Option<Vec<StreamRun>>>> = lanes
                .into_iter()
                .map(|lane| parking_lot::Mutex::new(Some(lane)))
                .collect();
            let written: Vec<parking_lot::Mutex<Vec<LaneOutcome>>> = (0..lane_count)
                .map(|_| parking_lot::Mutex::new(Vec::new()))
                .collect();
            let next = AtomicUsize::new(0);
            let runtime = tokio::runtime::Handle::try_current().ok();
            let span = tracing::Span::current();
            let work = || {
                let _in_span = span.enter();
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(slot) = slots.get(at) else {
                        break;
                    };
                    let Some(lane) = slot.lock().take() else {
                        continue;
                    };
                    *written[at].lock() = self.publish_lane_whole(ctx, topic, lane, origin);
                }
            };
            let mut helpers = LaneThreads::take(lane_count.saturating_sub(1));
            std::thread::scope(|scope| {
                let mut started = 0;
                for _ in 0..helpers.0 {
                    // A thread that cannot be started leaves its lanes to the
                    // others: the caller works through the lanes too.
                    let spawned = std::thread::Builder::new()
                        .name("tentabus-bridge-lane".to_string())
                        .spawn_scoped(scope, || {
                            let _entered = runtime.as_ref().map(|handle| handle.enter());
                            work();
                        });
                    if spawned.is_ok() {
                        started += 1;
                    }
                }
                helpers.keep(started);
                work();
            });
            drop(helpers);
            written.into_iter().map(|slot| slot.into_inner()).collect()
        })
    }

    /// Whether the writes of several lanes to `topic` may run side by side. A
    /// topic with an idempotency key does not: two lanes meet in the key store
    /// (a key is committed only after its append, so both would write it). A
    /// topic that diverts schema violations (`validation = dlq`) does not
    /// either: it writes its dead letters inside the publish, ahead of a
    /// failure in another lane that makes the caller repeat the batch.
    pub fn lanes_may_overlap(&self, ctx: &BusCallContext, topic: &str) -> bool {
        self.topic_config(&ctx.org_id, topic).is_ok_and(|cfg| {
            cfg.idempotency_key.is_none() && cfg.validation != topics::ValidationMode::Dlq
        })
    }

    /// The runs of one lane, in order, until one is not written.
    fn publish_lane_whole(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        lane: Vec<StreamRun>,
        origin: &dlq::BridgeDlqOrigin,
    ) -> Vec<LaneOutcome> {
        let mut outcomes: Vec<LaneOutcome> = Vec::with_capacity(lane.len());
        let mut ended = false;
        for run in lane {
            if ended {
                outcomes.push(LaneOutcome::NotAttempted(run.records));
                continue;
            }
            if run.records.is_empty() {
                outcomes.push(LaneOutcome::Written {
                    fenced: 0,
                    deduplicated: 0,
                });
                continue;
            }
            let answer = dlq::with_bridge_origin(origin, || {
                // A run the topic refuses is walked record by record by the
                // caller (`publish_each_quarantining`), which counts it.
                let answer = self.publish_counted(
                    ctx,
                    topic,
                    PublishBatch {
                        partition: None,
                        producer: run.producer.clone(),
                        records: run.records.clone(),
                    },
                    Counting::UnlessRefused,
                );
                let diverted = !dlq::take_bridge_rejections().is_empty();
                (answer, diverted)
            });
            let (answer, diverted) = answer;
            let outcome = match answer {
                // A topic whose validation changed since `lanes_may_overlap`
                // diverts records: that is a write behind a possible failure,
                // so it is not reported as written.
                Ok(result)
                    if diverted || result.schema_rejected > 0 || result.schema_dropped > 0 =>
                {
                    LaneOutcome::Failed(BusServiceError::PartitionUnavailable {
                        reason: "the topic's schema validation changed during the write"
                            .to_string(),
                    })
                }
                Ok(result) => LaneOutcome::Written {
                    fenced: result.fenced,
                    deduplicated: result.deduplicated,
                },
                Err(e) if is_record_refusal(&e) => LaneOutcome::Refused(run.records),
                Err(e) => LaneOutcome::Failed(e),
            };
            ended = !matches!(outcome, LaneOutcome::Written { .. });
            outcomes.push(outcome);
        }
        outcomes
    }

    /// `publish_each_quarantining_walk`, counted in the traffic statistics as
    /// ONE publish of the topic: the writes the walk makes (the whole batch and,
    /// after a refusal, each record) are no calls of their own.
    fn publish_each_quarantining_blocking(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        records: Vec<PublishRecord>,
        producer: Option<producer::ProducerIdentity>,
        on_reject: RejectMode,
    ) -> BridgeWrite {
        let counted = (traffic::enabled() && !records.is_empty()).then(|| {
            (
                Instant::now(),
                records
                    .iter()
                    .map(|r| r.payload.len() as u64)
                    .collect::<Vec<_>>(),
            )
        });
        let write = self.publish_each_quarantining_walk(ctx, topic, records, producer, on_reject);
        if let Some((started, lens)) = counted {
            // A topic that is not there has no key; nothing was written to it
            // either.
            if let Ok((_, cell)) = self.topic_config_with_stats(&ctx.org_id, topic) {
                let mut sizes = traffic::SizeTally::new();
                let mut failed = false;
                for (fate, len) in write.fates.iter().zip(&lens) {
                    match fate {
                        RecordFate::Accepted => sizes.add(*len),
                        _ => failed = true,
                    }
                }
                cell.record_sizes(&sizes);
                cell.record_call(
                    lens.len() as u64,
                    lens.iter().sum(),
                    Some(traffic::elapsed_us(started)),
                    failed,
                );
            }
        }
        write
    }

    fn publish_each_quarantining_walk(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        records: Vec<PublishRecord>,
        producer: Option<producer::ProducerIdentity>,
        on_reject: RejectMode,
    ) -> BridgeWrite {
        let total = records.len();
        let mut fenced = 0u32;
        let mut deduplicated = 0u32;
        let fail_at = |done: Vec<RecordFate>, fenced: u32, deduplicated: u32, error| {
            let mut fates = done;
            fates.push(RecordFate::failed(error));
            fates.resize_with(total, || RecordFate::NotAttempted);
            BridgeWrite {
                fates,
                fenced,
                deduplicated,
            }
        };
        if records.is_empty() {
            return BridgeWrite {
                fates: Vec::new(),
                fenced,
                deduplicated,
            };
        }
        match self.publish_counted(
            ctx,
            topic,
            PublishBatch {
                partition: None,
                producer: producer.clone(),
                records: records.clone(),
            },
            Counting::Never,
        ) {
            Ok(result) if result.schema_dropped > 0 => {
                return fail_at(
                    Vec::new(),
                    result.fenced,
                    result.deduplicated,
                    BusServiceError::PartitionUnavailable {
                        reason: "a schema violation could not be quarantined".to_string(),
                    },
                );
            }
            Ok(result) => {
                let mut fates = vec![RecordFate::Accepted; total];
                for index in dlq::take_bridge_rejections() {
                    if let Some(fate) = fates.get_mut(index) {
                        *fate = RecordFate::Quarantined;
                    }
                }
                return BridgeWrite {
                    fates,
                    fenced: result.fenced,
                    deduplicated: result.deduplicated,
                };
            }
            // A call that failed reports no counts: its records are all
            // `NotAttempted` (or the failed one) and are repeated, so what it
            // fenced or skipped is counted when the repeat does it.
            Err(e) if !is_record_refusal(&e) => return fail_at(Vec::new(), 0, 0, e),
            Err(_) => {}
        }
        let _ = dlq::take_bridge_rejections();
        let mut fates = Vec::with_capacity(total);
        for record in records {
            let _ = dlq::take_bridge_rejections();
            match self.publish_counted(
                ctx,
                topic,
                PublishBatch {
                    partition: None,
                    producer: producer.clone(),
                    records: vec![record.clone()],
                },
                Counting::Never,
            ) {
                Ok(result) if result.schema_dropped > 0 => {
                    return fail_at(
                        fates,
                        fenced + result.fenced,
                        deduplicated + result.deduplicated,
                        BusServiceError::PartitionUnavailable {
                            reason: "a schema violation could not be quarantined".to_string(),
                        },
                    );
                }
                Ok(result) if !dlq::take_bridge_rejections().is_empty() => {
                    fenced += result.fenced;
                    deduplicated += result.deduplicated;
                    fates.push(RecordFate::Quarantined)
                }
                Ok(result) => {
                    fenced += result.fenced;
                    deduplicated += result.deduplicated;
                    fates.push(RecordFate::Accepted)
                }
                Err(e) if is_record_refusal(&e) => match on_reject {
                    RejectMode::Drop => fates.push(RecordFate::Dropped),
                    RejectMode::Quarantine => match self.quarantine_rejected(
                        ctx,
                        topic,
                        refusal_code(&e),
                        &e.to_string(),
                        &record,
                    ) {
                        Ok(()) => fates.push(RecordFate::Quarantined),
                        Err(write_error) => {
                            return fail_at(fates, fenced, deduplicated, write_error)
                        }
                    },
                },
                Err(e) => return fail_at(fates, fenced, deduplicated, e),
            }
        }
        BridgeWrite {
            fates,
            fenced,
            deduplicated,
        }
    }

    /// The `bridge_rejected` copy of a record of an external system that
    /// cannot be written to `topic`, written like every other broker-made
    /// dead letter (`quarantine_violations`). `reason` is kept in
    /// `dlq.error_message`: a short sentence, never a secret.
    ///
    /// `underlying` is the stable code of why (`schema_violation`,
    /// `payload_too_large`, `field_policy`, `dedup_key`, `mapping`), kept in
    /// `dlq.bridge_reason`.
    pub fn quarantine_rejected(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        underlying: &str,
        reason: &str,
        record: &PublishRecord,
    ) -> Result<(), BusServiceError> {
        self.check_instance(ctx)?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        let dlq_cfg = self.ensure_dlq_topic(ctx, topic, &cfg)?;
        self.await_dlq_placement(&ctx.org_id, &dlq_cfg, None)?;
        let quarantine_ctx = BusCallContext {
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: ActorKind::System,
            ..ctx.clone()
        };
        let stripped;
        let (reason,record)=if self.private_topic(&ctx.org_id,topic) {
            stripped=PublishRecord{key:None,headers:vec![],payload:Bytes::new(),timestamp_ms:record.timestamp_ms,schema_id:0,seq:None};
            ("content withheld by data policy",&stripped)
        }else{(reason,record)};
        let mut copy = dlq::build_publish_violation_record(
            topic,
            dlq::DlqReason::BridgeRejected.as_str(),
            reason,
            ctx,
            record,
        );
        dlq::mark_bridge_rejected(&mut copy, underlying);
        self.publish_dead_letter(
            &quarantine_ctx,
            &dlq::dlq_topic_name(topic),
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![copy],
            },
            PublishSource::Local,
        )?;
        self.audit_windowed(
            ctx,
            "bus.bridge.rejected",
            Some(topic),
            Some(&format!("reason={reason}")),
        );
        Ok(())
    }

    /// Current publish rate for `(org_id, topic)` - `(msgs_per_sec,
    /// bytes_per_sec)` of the records appended to the topic's partitions THIS
    /// node leads, post-dedup and post-quarantine, as of the last whole second;
    /// `0` for a topic nobody published to (or idle for 2 s). The count is the
    /// leader's, taken when the records are written, whoever accepted the call
    /// and whether or not the statistics are recording: the Overview tiles show
    /// the rate of the topics this node leads, as they always have.
    /// `StatsSnapshot`'s per-topic KPI (PLAN §6.2, follow-up toru P task 3).
    pub fn topic_rates(&self, org_id: &str, topic: &str) -> (u64, u64) {
        traffic::recorder().publish_rates(&self.instance_id, org_id, topic, now_ms())
    }

    /// Read-only partition metadata (earliest/high-watermark offsets, sealed-
    /// segment bytes/count) with NO consumer session - see `PartitionStats`'
    /// doc. Requires `BusAction::Consume` on `topic`, same as `peek`.
    pub fn partition_stats(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
    ) -> Result<PartitionStats, BusServiceError> {
        let cfg = self.authorized_topic(ctx, topic, "partition_stats")?;
        check_partition_in_range(topic, partition, &cfg)?;
        self.read_partition_stats(&ctx.org_id, topic, partition, &cfg)
    }

    /// This node's own handle on one partition of `topic`, whatever its
    /// replication role, for reading the local replica's log directly -
    /// comparing replicas byte for byte needs exactly that, and `peek` is
    /// leader-only. Authorized like `partition_stats`. Opened through
    /// `partition_handle`, so it checks the local log belongs to the topic
    /// row's incarnation like every other open does.
    pub fn local_partition(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
    ) -> Result<tentaflow_bus::Partition, BusServiceError> {
        let cfg = self.authorized_topic(ctx, topic, "local_partition")?;
        check_partition_in_range(topic, partition, &cfg)?;
        self.partition_handle(&ctx.org_id, topic, partition, &cfg)
    }

    /// `partition_stats` for every partition of `topic`, authorized once -
    /// `StatsSnapshot` polls this per topic every few seconds.
    pub fn topic_partition_stats(
        &self,
        ctx: &BusCallContext,
        topic: &str,
    ) -> Result<Vec<PartitionStats>, BusServiceError> {
        let cfg = self.authorized_topic(ctx, topic, "partition_stats")?;
        (0..cfg.partitions)
            .map(|p| self.read_partition_stats(&ctx.org_id, topic, p, &cfg))
            .collect()
    }

    fn read_partition_stats(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        cfg: &topics::TopicConfig,
    ) -> Result<PartitionStats, BusServiceError> {
        let part = self.partition_handle(org_id, topic, partition, cfg)?;
        let reader = part.open_reader();
        let sealed = part.sealed_segments();
        let sealed_bytes: u64 = sealed.iter().map(|s| s.len).sum();
        let active_bytes = part.active_segment_len();
        Ok(PartitionStats {
            earliest_offset: reader.earliest_offset(),
            high_watermark: reader.high_watermark(),
            log_end_offset: part.log_end_offset(),
            size_bytes: sealed_bytes + active_bytes,
            // + 1: the active segment itself - always present, never listed
            // by `sealed_segments()`.
            segments: sealed.len() as u32 + 1,
        })
    }

    /// A consumer group's committed offset, high watermark and lag on every
    /// partition of `topic`, read WITHOUT opening a consumer session: no
    /// `bus_groups` upsert, so the `commit_mode` the group's own program
    /// chose (and `updated_at_ms`) are never touched by a dashboard poll.
    /// Same checks `open_consumer` runs before its side effects - Consume
    /// authorization (denial audited, windowed), Z12 environment fencing,
    /// and a replica of every partition - except that the right
    /// asked for is Consume on the TOPIC, not on the group: reading a lag
    /// neither consumes nor commits, so the group-scoped rules (an API key's
    /// `k:` groups belong to that key alone) have nothing to protect here,
    /// and an administrator reading a key's group must not be refused.
    ///
    /// TB-04 K7: a replica answers too. Its high watermark is the leader's
    /// committed one and its committed offset is the last `ReplOffsets` frame
    /// it applied, which the leader coalesces
    /// (`LeaderConfig::offsets_coalesce_interval`) and which only ever moves
    /// forward there (`follower::apply_offsets`). So a replica's lag can trail
    /// the leader's by about that window, and after a BACKWARD offset reset it
    /// keeps showing the old, lower lag until the group commits past it.
    pub fn group_lag(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
    ) -> Result<Vec<GroupPartitionLag>, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        validate_group_name(group)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .map_err(|_| {
                self.audit_windowed(
                    ctx,
                    "bus.consume.denied",
                    Some(topic),
                    Some(&format!("group={group} action=group_lag")),
                );
                deny(BusAction::Consume, topic)
            })?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        self.check_environment(&cfg)?;
        let replication = self.replication_state();
        let served_by = (0..cfg.partitions)
            .map(|p| check_readable_role(&replication, &ctx.org_id, topic, p))
            .collect::<Result<Vec<_>, _>>()?;
        self.read_group_lag(&ctx.org_id, group, topic, &cfg, &served_by)
    }

    /// Messages the group of an out route has not yet committed on the
    /// partitions of `topic` this node leads (a replica's copy counts nothing:
    /// the status of every node is summed, so each partition is counted once,
    /// by its leader), for a status read of this node: no actor is judged
    /// (the consumers tab shows the same number). The route may not have
    /// started yet: on a partition where the group has never committed, what
    /// counts is what the route would read once it starts (from
    /// `created_at_ms`), not the history of the topic.
    pub fn route_group_backlog(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        created_at_ms: Option<i64>,
        starts: &mut NewGroupStarts,
    ) -> Result<u64, BusServiceError> {
        let cfg = self.topic_config(org_id, topic)?;
        let mut total = 0u64;
        for partition in self.led_partitions(org_id, topic)? {
            let part = self.partition_handle(org_id, topic, partition, &cfg)?;
            let reader = part.open_reader();
            if reader.is_detached() {
                return Err(BusServiceError::TopicNotFound {
                    name: topic.to_string(),
                });
            }
            let high_watermark = reader.high_watermark();
            let from = if self
                .offsets
                .has_committed(org_id, group, topic, partition)?
            {
                self.offsets
                    .committed_offset(org_id, group, topic, partition)?
            } else {
                first_offset_of_new_group(
                    &reader,
                    created_at_ms,
                    org_id,
                    topic,
                    partition,
                    Some(starts),
                )?
                .min(high_watermark)
            };
            total = total.saturating_add(high_watermark.saturating_sub(from));
        }
        Ok(total)
    }

    fn read_group_lag(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        cfg: &topics::TopicConfig,
        served_by: &[ReadServedBy],
    ) -> Result<Vec<GroupPartitionLag>, BusServiceError> {
        (0..cfg.partitions)
            .map(|partition| {
                let part = self.partition_handle(org_id, topic, partition, cfg)?;
                let reader = part.open_reader();
                if reader.is_detached() {
                    return Err(BusServiceError::TopicNotFound {
                        name: topic.to_string(),
                    });
                }
                let high_watermark = read_bound(&part, &reader, served_by[partition as usize]);
                let committed_offset = self
                    .offsets
                    .committed_offset(org_id, group, topic, partition)?;
                Ok(GroupPartitionLag {
                    partition,
                    committed_offset,
                    high_watermark,
                    lag: high_watermark.saturating_sub(committed_offset),
                })
            })
            .collect()
    }

    /// Timestamp of the oldest retained record on `(topic, partition)`, or
    /// `None` for an empty partition. Same authorization as
    /// `partition_stats`; reads one batch, no audit row (no payload leaves
    /// this function).
    pub fn partition_earliest_timestamp(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
    ) -> Result<Option<i64>, BusServiceError> {
        let reader = self.authorized_reader(ctx, topic, partition, "earliest_timestamp")?;
        let earliest = reader.earliest_offset();
        Ok(read_record_stamp(&reader, earliest, topic, partition)?.map(|s| s.timestamp_ms))
    }

    /// How many records wait in DLQ `dlq_topic`, how
    /// many of them arrived at or after `since_ms`, and when the newest one
    /// arrived - discarded records (`dlq_discard`) excluded everywhere.
    /// Arrival is `dlq::arrival_ms`, which grows with the offset (records
    /// are appended as they fail), so the "since" boundary is found by a
    /// binary search over offsets: O(log n) single-batch reads, no scan.
    ///
    /// Summed over every partition of `dlq_topic`, authorized once.
    pub fn dlq_recency(
        &self,
        ctx: &BusCallContext,
        dlq_topic: &str,
        since_ms: i64,
    ) -> Result<DlqRecency, BusServiceError> {
        let cfg = self.authorized_topic(ctx, dlq_topic, "dlq_recency")?;
        let mut total = DlqRecency::default();
        for partition in 0..cfg.partitions {
            let reader = self
                .partition_handle(&ctx.org_id, dlq_topic, partition, &cfg)?
                .open_reader();
            let r = self.dlq_recency_on(&ctx.org_id, dlq_topic, partition, &reader, since_ms)?;
            total.waiting += r.waiting;
            total.arrived_since += r.arrived_since;
            total.last_arrival_ms = total.last_arrival_ms.max(r.last_arrival_ms);
        }
        Ok(total)
    }

    /// Retained, not discarded records of one DLQ partition between
    /// `earliest` and `high_watermark` - the part of `dlq_recency_on` the
    /// history sampler needs, without any record reads.
    fn dlq_waiting(
        &self,
        org_id: &str,
        dlq_topic: &str,
        partition: u32,
        earliest: u64,
        high_watermark: u64,
    ) -> Result<(u64, std::collections::HashSet<u64>), BusServiceError> {
        let discarded = self.handled_offsets(org_id, dlq_topic, partition, earliest)?;
        let discarded_live = discarded
            .iter()
            .filter(|&&o| o >= earliest && o < high_watermark)
            .count() as u64;
        Ok((
            high_watermark
                .saturating_sub(earliest)
                .saturating_sub(discarded_live),
            discarded,
        ))
    }

    fn dlq_recency_on(
        &self,
        org_id: &str,
        dlq_topic: &str,
        partition: u32,
        reader: &tentaflow_bus::PartitionReader,
        since_ms: i64,
    ) -> Result<DlqRecency, BusServiceError> {
        let earliest = reader.earliest_offset();
        let high_watermark = reader.high_watermark();
        let (waiting, discarded) =
            self.dlq_waiting(org_id, dlq_topic, partition, earliest, high_watermark)?;
        let discarded_in = |from: u64| {
            discarded
                .iter()
                .filter(|&&o| o >= from && o < high_watermark)
                .count() as u64
        };

        let mut last_arrival_ms = None;
        let mut offset = high_watermark;
        while offset > earliest {
            offset -= 1;
            if discarded.contains(&offset) {
                continue;
            }
            last_arrival_ms =
                read_record_stamp(reader, offset, dlq_topic, partition)?.map(|s| s.arrival_ms);
            break;
        }

        let (mut lo, mut hi) = (earliest, high_watermark);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let arrived = read_record_stamp(reader, mid, dlq_topic, partition)?
                .map(|s| s.arrival_ms)
                .unwrap_or(i64::MAX);
            if arrived < since_ms {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let arrived_since = high_watermark
            .saturating_sub(lo)
            .saturating_sub(discarded_in(lo));

        Ok(DlqRecency {
            waiting,
            arrived_since,
            last_arrival_ms,
        })
    }

    /// The Consume check + partition lookup `partition_stats` does, shared
    /// by the timestamp readers above.
    fn authorized_reader(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        action: &str,
    ) -> Result<tentaflow_bus::PartitionReader, BusServiceError> {
        let cfg = self.authorized_topic(ctx, topic, action)?;
        check_partition_in_range(topic, partition, &cfg)?;
        Ok(self
            .partition_handle(&ctx.org_id, topic, partition, &cfg)?
            .open_reader())
    }

    /// The Consume check (denial audited, windowed) + topic lookup + Z12
    /// fencing every metadata read of a topic starts with, done once so a
    /// caller walking all partitions does not repeat it per partition. A
    /// surface that judges a request by the topic's config asks this first:
    /// what it then refuses with must not tell the config to a caller that may
    /// not read the topic.
    pub(crate) fn authorized_topic(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        action: &str,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .map_err(|_| {
                self.audit_windowed(
                    ctx,
                    "bus.consume.denied",
                    Some(topic),
                    Some(&format!("action={action}")),
                );
                deny(BusAction::Consume, topic)
            })?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        self.check_environment(&cfg)?;
        Ok(cfg)
    }

    /// `(can_read, can_write, can_admin)` of the caller on `topic` per the
    /// topic ACL - the same `authorize` calls `peek`/`publish`/admin paths
    /// make, but a plain question: a `false` here is not a denied access
    /// attempt, so it writes no audit row.
    pub fn topic_access(&self, ctx: &BusCallContext, topic: &str) -> (bool, bool, bool) {
        if self.check_instance(ctx).is_err() {
            return (false, false, false);
        }
        let allowed = |action| self.authorizer.authorize(ctx, action, topic).is_ok();
        (
            allowed(BusAction::Consume),
            allowed(BusAction::Produce),
            allowed(BusAction::Admin),
        )
    }

    /// Last computed trend of `(group, topic)` - default (nothing known)
    /// until the sampler has seen two samples.
    pub fn lag_trend(&self, org_id: &str, group: &str, topic: &str) -> lag_history::LagTrend {
        self.lag_trends
            .get(&(org_id.to_string(), group.to_string(), topic.to_string()))
            .map(|state| state.trend())
            .unwrap_or_default()
    }

    /// Persisted history of the caller's org since `since_ms`, narrowed by
    /// `topic`/`group`. Series of a topic the caller may not consume are
    /// left out (a DLQ series is checked against the DLQ topic itself, the
    /// same check `DlqList` applies); a group filter returns no DLQ series.
    pub fn lag_history(
        &self,
        ctx: &BusCallContext,
        topic: Option<&str>,
        group: Option<&str>,
        since_ms: i64,
    ) -> Result<(Vec<lag_history::GroupSeries>, Vec<lag_history::DlqSeries>), BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        let readable = |t: &str| {
            self.authorizer
                .authorize(ctx, BusAction::Consume, t)
                .is_ok()
        };
        let groups =
            lag_history::group_series(&self.local_db, &ctx.org_id, since_ms, topic, group)?
                .into_iter()
                .filter(|s| readable(&s.topic))
                .collect();
        let dlqs = if group.is_some() {
            Vec::new()
        } else {
            lag_history::dlq_series(&self.local_db, &ctx.org_id, since_ms, topic)?
                .into_iter()
                .filter(|s| readable(&dlq::dlq_topic_name(&s.topic)))
                .collect()
        };
        Ok((groups, dlqs))
    }

    /// Rebuilds `lag_trends` for every registered subscription from the
    /// persisted samples - what the sampler thread does once at start, so a
    /// restart does not blank "rośnie od" until two new samples exist.
    fn refresh_lag_trends(&self) {
        let subscriptions = match crate::db::repository::bus_group_list_all(&self.local_db) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(instance_id = %self.instance_id, error = %e, "lag history: listing groups failed");
                return;
            }
        };
        let mut live = std::collections::HashSet::new();
        for row in subscriptions {
            let key = (row.org_id, row.group_id, row.topic);
            match lag_history::group_trend_state(&self.local_db, &key.0, &key.1, &key.2) {
                Ok(Some(state)) => {
                    self.lag_trends.insert(key.clone(), state);
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(instance_id = %self.instance_id, error = %e, "lag history: reading trend failed")
                }
            }
            live.insert(key);
        }
        self.lag_trends.retain(|k, _| live.contains(k));
    }

    /// `(earliest_offset, high_watermark)` of a partition read WITHOUT
    /// opening it: from the handle when a producer/consumer already holds one
    /// open, otherwise from what is on disk (`partition.meta`'s persisted
    /// high watermark, the lowest `<base_offset>.log` segment name -
    /// `tentaflow_bus::segment::log_path`'s naming). Never opens a writer or
    /// creates a directory, so the sampler cannot resurrect a deleted
    /// topic's files or hold a partition lock a producer then trips over.
    /// A partition with no directory has never been written: `(0, 0)`.
    /// The caller re-checks that the topic still exists before recording
    /// (`sample_lag_history`), which is what tells "never written" apart
    /// from "just deleted". `None` when a directory exists without a
    /// `partition.meta` (not flushed since M2 - the value is unknown) or
    /// with one that cannot be read, or the open handle is detached.
    fn passive_partition_offsets(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        replica: bool,
    ) -> Option<(u64, u64)> {
        let key = (org_id.to_string(), topic.to_string(), partition);
        let live = self
            .partitions
            .get(&key)
            .map(|entry| entry.value().clone())
            .or_else(|| {
                self.consumer_partitions
                    .get(&key)
                    .and_then(|weak_parts| weak_parts.iter().find_map(|w| w.upgrade()))
            });
        if let Some(part) = live {
            let reader = part.open_reader();
            if reader.is_detached() {
                return None;
            }
            return Some((
                reader.earliest_offset(),
                read_bound(&part, &reader, served_by_of(replica)),
            ));
        }
        let dir = topics::partition_dir(&self.bus_dir, org_id, topic, partition);
        if !dir.exists() {
            return Some((0, 0));
        }
        let meta = tentaflow_bus::meta::read_meta(&dir).ok().flatten()?;
        let earliest = std::fs::read_dir(&dir)
            .ok()?
            .filter_map(|entry| {
                let name = entry.ok()?.file_name();
                name.to_str()?.strip_suffix(".log")?.parse::<u64>().ok()
            })
            .min()
            .unwrap_or(meta.high_watermark);
        let bound = if replica {
            meta.high_watermark.min(meta.committed_offset.unwrap_or(0))
        } else {
            meta.high_watermark
        };
        Some((earliest.min(bound), bound))
    }

    /// One sampling round at `now_ms`: every registered (group, topic) whose
    /// partitions this node leads, and every source topic with a DLQ, then
    /// retention pruning and the trend update. Best-effort and logged - a
    /// failure here must never affect traffic. Offsets are read passively
    /// (`passive_partition_offsets`); a series with any partition that cannot
    /// be read that way is skipped this round rather than sampled partially.
    pub(crate) fn sample_lag_history(&self, now_ms: i64) {
        let replication = self.replication_state();
        let registered = match crate::db::repository::bus_group_list_all(&self.local_db) {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!(instance_id = %self.instance_id, error = %e, "lag history: listing groups failed");
                return;
            }
        };

        let mut group_samples = Vec::new();
        for row in &registered {
            let Ok(cfg) = self.topic_config(&row.org_id, &row.topic) else {
                continue;
            };
            if self.check_environment(&cfg).is_err()
                || (0..cfg.partitions)
                    .any(|p| check_readable_role(&replication, &row.org_id, &row.topic, p).is_err())
            {
                continue;
            }
            let mut lag_total = 0u64;
            let mut committed_total = 0u64;
            let mut complete = true;
            for p in 0..cfg.partitions {
                let committed =
                    self.offsets
                        .committed_offset(&row.org_id, &row.group_id, &row.topic, p);
                let replica = matches!(
                    check_readable_role(&replication, &row.org_id, &row.topic, p),
                    Ok(ReadServedBy::Replica)
                );
                match (
                    self.passive_partition_offsets(&row.org_id, &row.topic, p, replica),
                    committed,
                ) {
                    (Some((_, high_watermark)), Ok(committed)) => {
                        lag_total += high_watermark.saturating_sub(committed);
                        committed_total += committed;
                    }
                    _ => {
                        complete = false;
                        break;
                    }
                }
            }
            if complete {
                group_samples.push(lag_history::GroupSample {
                    org_id: row.org_id.clone(),
                    group_id: row.group_id.clone(),
                    topic: row.topic.clone(),
                    lag_total,
                    committed_total,
                });
            }
        }

        let mut dlq_samples = Vec::new();
        let org_ids = crate::db::repository::bus_topic_org_ids(&self.db, &self.instance_id)
            .unwrap_or_default();
        for org_id in &org_ids {
            if topics::validate_org_id(org_id).is_err() {
                continue;
            }
            let Ok(rows) =
                crate::db::repository::bus_topic_list(&self.db, &self.instance_id, org_id)
            else {
                continue;
            };
            for row in rows {
                let Some(source) = row.name.strip_prefix(dlq::DLQ_TOPIC_PREFIX) else {
                    continue;
                };
                let source = source.to_string();
                let Ok(cfg) = topics::TopicConfig::try_from(row) else {
                    continue;
                };
                if self.check_environment(&cfg).is_err() {
                    continue;
                }
                let mut depth = 0u64;
                let mut complete = true;
                for p in 0..cfg.partitions {
                    let replica = matches!(
                        check_readable_role(&replication, org_id, &cfg.name, p),
                        Ok(ReadServedBy::Replica)
                    );
                    let waiting = self
                        .passive_partition_offsets(org_id, &cfg.name, p, replica)
                        .and_then(|(earliest, high_watermark)| {
                            self.dlq_waiting(org_id, &cfg.name, p, earliest, high_watermark)
                                .ok()
                        });
                    match waiting {
                        Some((w, _)) => depth += w,
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                if complete {
                    dlq_samples.push(lag_history::DlqSample {
                        org_id: org_id.clone(),
                        topic: source,
                        dlq_depth: depth,
                    });
                }
            }
        }

        #[cfg(test)]
        if let Some(hook) = self.test_sampler_after_measure.lock().unwrap().take() {
            hook();
        }

        {
            // A topic deleted while this round measured it must not get rows
            // written back after `delete_topic` removed them: re-check which
            // topics exist (one list per org involved) and write under the
            // lock `delete_topic` takes for its history delete.
            let _history = self.lag_history_lock.lock();
            let mut live: std::collections::HashSet<(String, String)> =
                std::collections::HashSet::new();
            let orgs: std::collections::BTreeSet<&str> = group_samples
                .iter()
                .map(|g| g.org_id.as_str())
                .chain(dlq_samples.iter().map(|d| d.org_id.as_str()))
                .collect();
            for org in orgs {
                if let Ok(rows) =
                    crate::db::repository::bus_topic_list(&self.db, &self.instance_id, org)
                {
                    live.extend(rows.into_iter().map(|r| (org.to_string(), r.name)));
                }
            }
            group_samples.retain(|g| live.contains(&(g.org_id.clone(), g.topic.clone())));
            dlq_samples.retain(|d| {
                live.contains(&(d.org_id.clone(), d.topic.clone()))
                    && live.contains(&(d.org_id.clone(), dlq::dlq_topic_name(&d.topic)))
            });
            if let Err(e) =
                lag_history::record(&self.local_db, now_ms, &group_samples, &dlq_samples)
            {
                tracing::warn!(instance_id = %self.instance_id, error = %e, "lag history: writing samples failed");
                return;
            }
        }
        if let Err(e) = lag_history::prune(&self.local_db, now_ms - lag_history::RETENTION_MS) {
            tracing::warn!(instance_id = %self.instance_id, error = %e, "lag history: pruning failed");
        }

        for sample in &group_samples {
            let point = lag_history::LagPoint {
                at_ms: now_ms,
                lag_total: sample.lag_total,
                committed_total: sample.committed_total,
            };
            self.lag_trends
                .entry((
                    sample.org_id.clone(),
                    sample.group_id.clone(),
                    sample.topic.clone(),
                ))
                .and_modify(|state| state.push(point))
                .or_insert_with(|| lag_history::TrendState::start(point));
        }
        let registered: std::collections::HashSet<(String, String, String)> = registered
            .into_iter()
            .map(|r| (r.org_id, r.group_id, r.topic))
            .collect();
        self.lag_trends.retain(|key, _| registered.contains(key));
    }

    /// Resolves the first offset on `(topic, partition)` whose record
    /// timestamp is `>= ts_ms`, using the engine's `PartitionReader::
    /// fetch_from_timestamp` - `OffsetResetRequest`'s `Timestamp` mode
    /// (PLAN M04, follow-up toru P task 4). Returns `high_watermark` (the
    /// append point - "nothing at or after `ts_ms`") when no record
    /// qualifies, matching Kafka's `OffsetForTimes` "null means latest"
    /// convention rather than erroring. Does NOT move any group's committed
    /// offset itself - the caller (`dispatch/bus.rs`'s `OffsetReset` handler)
    /// still calls `reset_offset` with the resolved value, exactly as its
    /// `Earliest`/`Latest`/`Explicit` siblings already do.
    pub fn resolve_offset_for_timestamp(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        ts_ms: i64,
    ) -> Result<u64, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .map_err(|_| {
                self.audit_windowed(
                    ctx,
                    "bus.consume.denied",
                    Some(topic),
                    Some("action=resolve_offset_for_timestamp"),
                );
                deny(BusAction::Consume, topic)
            })?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        self.check_environment(&cfg)?;
        if partition >= cfg.partitions {
            return Err(BusServiceError::InvalidArgument(format!(
                "partition {partition} out of range for topic '{topic}' ({} partition(s))",
                cfg.partitions
            )));
        }
        let part = self.partition_handle(&ctx.org_id, topic, partition, &cfg)?;
        let reader = part.open_reader();
        let batches = reader
            .fetch_from_timestamp(ts_ms, PEEK_MAX_BYTES)
            .map_err(|e| map_engine_error(e, topic, partition))?;
        Ok(batches
            .first()
            .map(|view| view.header().base_offset)
            .unwrap_or_else(|| reader.high_watermark()))
    }

    // ---- Consume (PLAN §6.1) --------------------------------------------

    /// Opens a `ConsumerHandle` subscribed to every partition of every
    /// topic in `topics_in`.
    ///
    /// Authorization AND Z12 environment fencing are checked for EVERY
    /// requested topic BEFORE any side effect (`bus_groups` upsert,
    /// partition open) runs for ANY of them - a denial on the third topic
    /// in a five-topic request must leave the first two exactly as they
    /// were, not half-open a subscription the caller's `Err` return tells
    /// them never happened.
    pub fn open_consumer(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topics_in: &[String],
        cfg: ConsumerConfig,
    ) -> Result<ConsumerHandle, BusServiceError> {
        self.open_consumer_scoped(ctx, group, topics_in, cfg, None)
    }

    /// `open_consumer` over only `only` partitions of every topic (`None`: all
    /// of them). A stateless read of a topic whose partitions are led by
    /// several nodes opens one scoped consumer per leader, each on the
    /// partitions that node leads; leadership is required of those alone.
    pub(crate) fn open_consumer_scoped(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topics_in: &[String],
        cfg: ConsumerConfig,
        only: Option<&[u32]>,
    ) -> Result<ConsumerHandle, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        // an unvalidated group name is a free-form string that ends
        // up as part of the fjall offset key AND the `bus_groups` PK below
        // - reusing the topic-name charset closes off path-unsafe or
        // control-character group names without inventing a second regex.
        validate_group_name(group)?;

        // Snapshotted BEFORE phase 1, not after phase 2: a `purge_org` for
        // this org that starts and finishes anywhere in this call's
        // phase-1/phase-2 window must be visible to the re-check below.
        // Reading it only after phase 2 (the earlier bug) let a `purge_org`
        // that ran entirely inside this window record the NEW epoch here,
        // so the re-check below always passed and this handle carried on
        // committing against data `purge_org` had just erased.
        let purge_epoch_before = self.purged_orgs.get(&ctx.org_id).map(|e| *e).unwrap_or(0);

        // Phase 1: validate every topic - authorization, then Z12
        // environment fencing - with zero side effects. Any failure here
        // aborts the whole call before phase 2 below has touched anything.
        // Also reads (never writes) each topic's existing `bus_groups` row,
        // if any, both to preserve its `paused` flag in phase 2 below and
        // to know whether this call is about to CREATE a new row (the
        // `max_groups` quota check right after this loop only cares about
        // NEW rows - a group reconnecting to a topic it already subscribed
        // to must never count against it again).
        // M2 (PLAN-M2 §1e): consumption is leader-only. Read once up front
        // (not per topic/partition) - a coordinator swap mid-call would be
        // no different from one landing a moment before this call started.
        let replication = self.replication_state();

        let mut checked: Vec<(
            String,
            topics::TopicConfig,
            Option<crate::db::repository::DbBusGroup>,
        )> = Vec::with_capacity(topics_in.len());
        for topic in topics_in {
            // group-scoped authorization - see `BusAuthorizer::
            // authorize_group`'s doc for why this is a distinct call from
            // plain `authorize`.
            self.authorizer
                .authorize_group(ctx, BusAction::Consume, topic, group)
                .map_err(|_| {
                    self.audit_windowed(
                        ctx,
                        "bus.consume.denied",
                        Some(topic),
                        Some(&format!("group={group}")),
                    );
                    deny(BusAction::Consume, topic)
                })?;
            let topic_cfg = self.topic_config(&ctx.org_id, topic)?;
            // fail-closed Z12 fencing on the consume side too, not
            // just `publish`.
            self.check_environment(&topic_cfg)?;
            // Every partition of this topic must be led by THIS node before
            // phase 2 opens a single handle - checked here, in phase 1, so
            // a `NotLeader` on the topic's last partition leaves nothing
            // opened for any earlier one, same "validate everything, then
            // touch anything" guarantee this loop already gives
            // authorization/environment.
            if let Some(only) = only {
                if let Some(bad) = only.iter().find(|p| **p >= topic_cfg.partitions) {
                    return Err(BusServiceError::InvalidArgument(format!(
                        "partition {bad} is out of range for topic {topic}"
                    )));
                }
            }
            for p in 0..topic_cfg.partitions {
                if only.is_some_and(|only| !only.contains(&p)) {
                    continue;
                }
                check_leader_role(&replication, &ctx.org_id, topic, p)?;
            }
            let existing_row =
                crate::db::repository::bus_group_get(&self.local_db, &ctx.org_id, group, topic)?;
            checked.push((topic.clone(), topic_cfg, existing_row));
        }

        // Test-only: lets a test land a `purge_org` call deterministically
        // inside the exact window the `purge_epoch_before`/`purge_epoch_after`
        // re-check below exists to catch - see the field's doc.
        #[cfg(test)]
        if let Some(hook) = self.test_open_consumer_after_phase1.lock().unwrap().take() {
            hook();
        }

        // `max_groups` quota (defense against a caller looping
        // `open_consumer` with a fresh, caller-controlled group name to
        // grow `bus_groups`/`GroupStateCache`/`commit_locks` without
        // bound, PLAN §7.1-style): counted from `bus_groups` itself (the
        // admin plane, like `enforce_topic_resource_quota`), not from any
        // in-memory cache, and only against the rows THIS call is about to
        // newly create - checked before phase 2 below performs any write.
        let new_group_rows = checked.iter().filter(|(_, _, row)| row.is_none()).count() as u32;
        if new_group_rows > 0 {
            let current_groups =
                crate::db::repository::bus_group_list(&self.local_db, &ctx.org_id)?.len() as u32;
            let max_groups = self.quota.max_groups(&ctx.org_id);
            if current_groups.saturating_add(new_group_rows) > max_groups {
                return Err(max_groups_exceeded(&ctx.org_id, max_groups, current_groups));
            }
        }

        // Phase 2: every topic passed validation - now perform the actual
        // side effects (`bus_groups` upsert, partition open).
        // Before any per-partition seq is read, so a reset racing this call
        // leaves the handle's generation behind and gets picked up.
        let reset_generation = self.offset_resets.generation();
        let mut partitions = Vec::new();
        for (topic, topic_cfg, existing_row) in &checked {
            // register/refresh this group's `bus_groups` row so
            // group-listing UI reflects real, actively-consuming groups -
            // previously only `pause_group`/`resume_group` ever wrote one.
            // A pre-existing row's `paused` flag is preserved (an admin
            // pause must survive the consumer reconnecting).
            let now = now_ms();
            let existing_paused = existing_row.as_ref().map(|g| g.paused).unwrap_or(false);
            crate::db::repository::bus_group_upsert(
                &self.local_db,
                &crate::db::repository::DbBusGroup {
                    org_id: ctx.org_id.clone(),
                    group_id: group.to_string(),
                    topic: topic.clone(),
                    commit_mode: cfg.commit_mode.as_str().to_string(),
                    paused: existing_paused,
                    created_at_ms: now,
                    updated_at_ms: now,
                },
            )?;
            if let Some(coordinator) = self.replication() {
                coordinator.note_group_rows_changed(&ctx.org_id, topic);
            }
            let env_byte = environment_to_u8(topic_cfg.environment);
            for p in 0..topic_cfg.partitions {
                if only.is_some_and(|only| !only.contains(&p)) {
                    continue;
                }
                let part = self.partition_handle(&ctx.org_id, topic, p, topic_cfg)?;
                // Seq before the committed offset: a reset landing between
                // the two reads then shows up as a moved seq and reloads the
                // cursor, instead of being taken as already applied.
                let applied_reset = self.offset_resets.seq(&ctx.org_id, group, topic, p);
                let committed = self
                    .offsets
                    .committed_offset(&ctx.org_id, group, topic, p)?;
                // Registered in the side registry (not just held by this
                // handle) so `delete_topic`/`purge_org` can still reach and
                // `detach()` it even after `run_retention_sweep` removes
                // this same key from `self.partitions` - see
                // `consumer_partitions`'s doc.
                self.register_consumer_partition((ctx.org_id.clone(), topic.clone(), p), &part);
                partitions.push(ConsumerPartition {
                    topic: topic.clone(),
                    partition: p,
                    reader: part.open_reader(),
                    // Keeping this clone (not just the reader above) is
                    // what makes the module doc's PARTITION HANDLE LIFETIME
                    // promise true: as long as this `ConsumerHandle` lives,
                    // the writer thread and directory flock stay open
                    // regardless of whether `self.partitions` still has an
                    // entry for this key.
                    handle: part,
                    cursor: parking_lot::Mutex::new(ConsumerCursor::new(committed, applied_reset)),
                    environment: env_byte,
                    gap_audited: std::sync::atomic::AtomicBool::new(false),
                    topic_generation: topic_cfg.generation,
                    topic_created_at_ms: topic_cfg.created_at_ms,
                });
            }
        }

        // Re-check: if the epoch moved since the phase-1 snapshot above,
        // `purge_org` for this org ran somewhere inside this call's window
        // - reject rather than hand back a handle that could commit/seek
        // against data `purge_org` just erased. Side effects phase 2
        // performed for THIS call are undone: every partition this call
        // opened is force-`detach()`ed (the org WAS purged inside this
        // window, so nothing this call opened should stay live regardless
        // of whether the entry pre-existed) and the `bus_groups` rows for
        // each touched topic are removed again.
        let purge_epoch_after = self.purged_orgs.get(&ctx.org_id).map(|e| *e).unwrap_or(0);
        if purge_epoch_after != purge_epoch_before {
            for cp in &partitions {
                cp.handle.detach();
                // Also drop it from the shared map, not just detach it -
                // otherwise a LEGITIMATE `create_topic` + `publish` on this
                // same (org, topic, partition) after the race would keep
                // getting handed this same, now-permanently-detached
                // handle back by `partition_handle`'s `or_try_insert_with`
                // instead of opening a fresh one.
                self.partitions
                    .remove(&(ctx.org_id.clone(), cp.topic.clone(), cp.partition));
            }
            for (topic, _, _) in &checked {
                let _ = crate::db::repository::bus_groups_delete_by_topic(
                    &self.local_db,
                    &ctx.org_id,
                    topic,
                );
            }
            return Err(BusServiceError::TopicNotFound {
                name: topics_in.first().cloned().unwrap_or_default(),
            });
        }
        // Same for a single topic deleted inside this call's window: its data
        // was removed, the group row written above may have come after that.
        if let Some(gone) = partitions.iter().find(|cp| cp.reader.is_detached()) {
            let topic = gone.topic.clone();
            let _incarnation = self.topic_incarnation_lock.lock();
            if crate::db::repository::bus_topic_get(
                &self.db,
                &self.instance_id,
                &ctx.org_id,
                &topic,
            )?
            .is_none()
            {
                crate::db::repository::bus_groups_delete_by_topic(
                    &self.local_db,
                    &ctx.org_id,
                    &topic,
                )?;
            }
            return Err(BusServiceError::TopicNotFound { name: topic });
        }

        Ok(ConsumerHandle {
            instance_id: self.instance_id.clone(),
            org_id: ctx.org_id.clone(),
            group: group.to_string(),
            commit_mode: cfg.commit_mode,
            partitions,
            next_start: std::sync::atomic::AtomicUsize::new(0),
            offsets: Arc::clone(&self.offsets),
            db: self.db.clone(),
            local_db: self.local_db.clone(),
            authorizer: Arc::clone(&self.authorizer),
            ctx: ctx.clone(),
            generation: AtomicU64::new(self.authorizer.generation()),
            node_environment: Arc::clone(&self.node_environment_cache),
            audit_windows: Arc::clone(&self.audit_windows),
            group_state: Arc::clone(&self.group_state),
            commit_locks: Arc::clone(&self.commit_locks),
            offset_resets: Arc::clone(&self.offset_resets),
            reset_generation: AtomicU64::new(reset_generation),
            purged_orgs: Arc::clone(&self.purged_orgs),
            purge_epoch: purge_epoch_before,
            replication: Arc::clone(&self.replication),
            consume_msgs_total: Arc::clone(&self.consume_msgs_total),
            field_hash_keys: Arc::clone(&self.field_hash_keys),
            binary_projector: Arc::clone(&self.binary_projector),
            journal: None,
        })
    }

    /// `open_consumer_scoped` for a message journal: the handle reads as
    /// `read` says (`JournalRead`). The group, the commits and the leadership
    /// work exactly as for any consumer.
    pub(crate) fn open_consumer_journal(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topics_in: &[String],
        cfg: ConsumerConfig,
        only: Option<&[u32]>,
        read: JournalRead,
    ) -> Result<ConsumerHandle, BusServiceError> {
        let mut handle = self.open_consumer_scoped(ctx, group, topics_in, cfg, only)?;
        handle.journal = Some(read);
        Ok(handle)
    }

    /// TB-05 D3: the keyed hash a journal row of `org_id` carries for the key
    /// `key` (what `fetch_up_to` made of the key when the row was written), so
    /// the browser can look a message up by the key a person types without the
    /// key ever reaching a query. `None` while the organization has no hash
    /// key: no row has a key hash then.
    pub fn journal_key_hash(&self, org_id: &str, key: &[u8]) -> Option<[u8; 32]> {
        self.field_hash_keys
            .for_read(org_id)
            .map(|hash_key| hash_key.hash_bytes(key))
    }

    /// TB-05 D3: the topics whose journal rows the caller may see: every topic
    /// of the organisation the caller may consume (the check of a consumer,
    /// without the audit row of a denial), and its DLQ. A topic that is gone is
    /// not one of them: with its rights removed, nothing says who may read it.
    pub fn journal_readable_topics(
        &self,
        ctx: &BusCallContext,
    ) -> Result<Vec<String>, BusServiceError> {
        self.check_instance(ctx)?;
        let mut readable = Vec::new();
        for cfg in topics::list_topics(&self.db, &self.instance_id, &ctx.org_id)? {
            if cfg.name.starts_with(topics::RESERVED_PREFIX) {
                continue;
            }
            match self
                .authorizer
                .authorize(ctx, BusAction::Consume, &cfg.name)
            {
                Ok(()) => {
                    readable.push(dlq::dlq_topic_name(&cfg.name));
                    readable.push(cfg.name);
                }
                Err(BusServiceError::PermissionDenied { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(readable)
    }

    /// TB-05 D3: what the caller may read of the content of a journal row of
    /// `topic`: `None` when the caller has no right to read the topic or the
    /// topic is gone or binary; otherwise the payload as the journal holds it,
    /// passed once more through the caller's OWN read rule (a rule of the caller
    /// that hides more than the rule of the bridge key hides it here too). A
    /// payload the journal `cut` cannot be read through a rule, so a caller with
    /// a rule gets none of it.
    pub fn journal_content_view(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        payload: &[u8],
        cut: bool,
    ) -> Option<Bytes> {
        if self.check_instance(ctx).is_err() {
            return None;
        }
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .ok()?;
        let cfg = self.topic_config(&ctx.org_id, topic).ok()?;
        let payload = Bytes::copy_from_slice(payload);
        match self.read_projection(ctx, topic, &cfg) {
            Ok(Some(_)) if cut => None,
            Ok(Some(projection)) => projection.project_bytes(&payload),
            Ok(None) => Some(payload),
            // A rule that cannot be read hides the content.
            Err(_) => None,
        }
    }

    // ---- Peek: stateless UI preview read (PLAN §6.2) ----------------------

    /// Stateless, one-shot read of up to `max_records`/`max_bytes` (each
    /// further clamped to `PEEK_MAX_RECORDS`/`PEEK_MAX_BYTES`) starting at
    /// `from_offset` on one `(topic, partition)` - the read path a message
    /// browser/DLQ preview UI is meant to use INSTEAD OF `open_consumer` +
    /// `fetch` under a throwaway group name. Unlike a real consumer
    /// session, this creates NO `bus_groups` row, commits NOTHING, and does
    /// not long-poll: it is a single read of whatever is available right
    /// now, returned immediately (an empty `records` at `from_offset ==
    /// high_watermark` is a normal, non-error result, not something a
    /// caller should retry).
    ///
    /// Requires `BusAction::Consume` (`bus.read`) on `topic` - reading a
    /// record's payload is exactly the access that permission already
    /// governs for a real consumer, so this reuses it rather than adding a
    /// separate action a production `BusAuthorizer` would have to learn
    /// about. A call that actually reads at least one record writes an
    /// UNWINDOWED `bus.messages.browse` audit row (PLAN §6.2: message
    /// preview is a data-access event on potentially sensitive payloads,
    /// never suppressed/batched the way a routine denial or quota rejection
    /// is); a denial writes the same windowed `bus.consume.denied` row
    /// `open_consumer`/`fetch` use instead. A call that reaches the record
    /// loop but returns ZERO records (`from_offset == high_watermark`, or
    /// past it after retention moved the floor) writes NO audit row at all
    /// (P3-5 follow-up, `KRYTYK-M1-R3.md`, coordinator decision "Decyzje po
    /// R3": an empty read of a partition is not a data access) - this is
    /// what lets a multi-partition `MessagesBrowse`/`DlqList` walk every
    /// partition without an audit row per partition that had nothing to
    /// show, e.g. `count=0` on partitions 1..N while only partition 0 has
    /// data.
    pub fn peek(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        from_offset: u64,
        max_records: usize,
        max_bytes: usize,
    ) -> Result<PeekResult, BusServiceError> {
        self.peek_filtered(
            ctx,
            topic,
            partition,
            from_offset,
            max_records,
            max_bytes,
            None,
        )
    }

    /// `peek_filtered_within` with a fresh default `ScanBudget`: one
    /// partition, one budget.
    #[allow(clippy::too_many_arguments)]
    pub fn peek_filtered(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        from_offset: u64,
        max_records: usize,
        max_bytes: usize,
        correlation_id: Option<&str>,
    ) -> Result<PeekResult, BusServiceError> {
        self.peek_filtered_within(
            ctx,
            topic,
            partition,
            from_offset,
            max_records,
            max_bytes,
            correlation_id,
            &mut ScanBudget::default(),
        )
    }

    /// `peek` that keeps only the records stamped with `correlation_id`
    /// (`tf.correlation_id`; TB-02). There is no per-record index: the scan
    /// reads the log from `from_offset` and is BOUNDED by `budget`, which the
    /// scan spends down so a caller can share one budget across partitions.
    /// A page can come back short or empty well before the partition ends;
    /// `PeekResult::next_offset` says how far it got (`from_offset` when the
    /// budget was already spent). Authorization, replica rule, projection and
    /// audit are `peek`'s (the audit row is written only when at least one
    /// record is returned, and names the filter). `None` is exactly `peek`.
    #[allow(clippy::too_many_arguments)]
    pub fn peek_filtered_within(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        from_offset: u64,
        max_records: usize,
        max_bytes: usize,
        correlation_id: Option<&str>,
        budget: &mut ScanBudget,
    ) -> Result<PeekResult, BusServiceError> {
        let (cfg, part, served_by) = self.peek_partition(ctx, topic, partition)?;
        let entry_budget = *budget;
        let mut page = read_stable(&part, served_by, || {
            *budget = entry_budget;
            Self::peek_page(
                &part,
                served_by,
                topic,
                partition,
                from_offset,
                max_records,
                max_bytes,
                correlation_id,
                budget,
            )
        })?;
        let records = &mut page.records;
        if !records.is_empty() {
            let filter = correlation_id
                .map(|id| format!(" correlation_id={id}"))
                .unwrap_or_default();
            self.audit_browse(
                ctx,
                topic,
                &format!(
                    "partition={partition} from_offset={from_offset} count={}{filter}",
                    records.len()
                ),
            );
            // Field policy read projection (SUM/tentabus/POLITYKI-POL.md,
            // "hide only"): applied AFTER the audit above, so the browse
            // audit trail still reflects the real record count regardless of
            // what a policy later hides from the payload.
            if let Some(projection) = self.read_projection(ctx, topic, &cfg)? {
                for rec in records.iter_mut() {
                    projection.apply(rec);
                }
            }
        }
        Ok(page)
    }

    /// One attempt at the page `peek_filtered_within` returns.
    #[allow(clippy::too_many_arguments)]
    fn peek_page(
        part: &tentaflow_bus::Partition,
        served_by: ReadServedBy,
        topic: &str,
        partition: u32,
        from_offset: u64,
        max_records: usize,
        max_bytes: usize,
        correlation_id: Option<&str>,
        budget: &mut ScanBudget,
    ) -> Result<PeekResult, BusServiceError> {
        let max_records = max_records.min(PEEK_MAX_RECORDS);
        let max_bytes = max_bytes.min(PEEK_MAX_BYTES);

        let reader = part.open_reader();
        let high_watermark = read_bound(part, &reader, served_by);
        let earliest_offset = reader.earliest_offset();

        let mut records = Vec::new();
        let mut next_offset = None;
        match correlation_id {
            None => {
                let batches = reader
                    .fetch_from_offset(from_offset, max_bytes)
                    .map_err(|e| map_engine_error(e, topic, partition))?;
                'batches: for view in &batches {
                    for rv in view.records_from(from_offset) {
                        if records.len() >= max_records {
                            break 'batches;
                        }
                        let rv = rv?;
                        // A fetched batch is whole: a replica must not show
                        // the part of one that lies past its watermark.
                        if view.header().base_offset + rv.offset_delta as u64 >= high_watermark {
                            break 'batches;
                        }
                        records.push(fetched_record(topic, partition, view, rv));
                    }
                }
            }
            Some(_) if budget.is_spent() => next_offset = Some(from_offset),
            Some(wanted) => {
                let wanted = wanted.as_bytes();
                let mut cursor = from_offset;
                // The first fetch always runs, so an offset out of range
                // fails exactly like an unfiltered `peek`.
                'scan: loop {
                    let batches = reader
                        .fetch_from_offset(cursor, max_bytes)
                        .map_err(|e| map_engine_error(e, topic, partition))?;
                    let before = cursor;
                    for view in &batches {
                        for rv in view.records_from(cursor) {
                            let rv = rv?;
                            let offset = view.header().base_offset + rv.offset_delta as u64;
                            if offset >= high_watermark {
                                break 'scan;
                            }
                            cursor = offset + 1;
                            budget.records = budget.records.saturating_sub(1);
                            budget.bytes = budget.bytes.saturating_sub(
                                rv.payload.len()
                                    + rv.headers
                                        .iter()
                                        .map(|(k, v)| k.len() + v.len())
                                        .sum::<usize>(),
                            );
                            let matches = rv.headers.iter().any(|(k, v)| {
                                k.as_ref() == TF_CORRELATION_ID_HEADER.as_bytes()
                                    && v.as_ref() == wanted
                            });
                            if matches {
                                let mut rec = fetched_record(topic, partition, view, rv);
                                // Copied so the fetched batch is freed
                                // instead of pinned by a small match.
                                rec.payload = Bytes::copy_from_slice(&rec.payload);
                                records.push(rec);
                                if records.len() >= max_records {
                                    break 'scan;
                                }
                            }
                            if budget.is_spent() {
                                break 'scan;
                            }
                        }
                    }
                    if cursor == before || cursor >= high_watermark {
                        break;
                    }
                }
                next_offset = Some(cursor);
            }
        }

        Ok(PeekResult {
            records,
            high_watermark,
            earliest_offset,
            next_offset,
            from_replica: served_by == ReadServedBy::Replica,
        })
    }

    /// `peek` over several offset ranges of one partition at once: every
    /// record whose offset lies in one of `runs` (each `start..end`,
    /// ascending and disjoint), and nothing between them - the ranges are
    /// read directly, so the records between two ranges are never fetched.
    /// Unlike `peek` a range is read to its end (no record count cuts it
    /// short), so a caller bounds the work by the ranges it passes; what
    /// the result HOLDS is bounded by `payload_keep`: each payload is
    /// projected through the reader's field policy and then cut to at most
    /// `payload_keep` bytes (copied, so the fetched batch is freed), one
    /// record at a time - a DLQ list keeps a preview, "Ponów wszystkie" only
    /// the coordinates and headers. Same authorization, replica rule and
    /// audit (one `bus.messages.browse` row for the whole call) as `peek`.
    pub fn peek_runs(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
        runs: &[std::ops::Range<u64>],
        payload_keep: usize,
    ) -> Result<PeekResult, BusServiceError> {
        let (cfg, part, served_by) = self.peek_partition(ctx, topic, partition)?;
        let projection = self.read_projection(ctx, topic, &cfg)?;
        let (records, high_watermark, earliest_offset) = read_stable(&part, served_by, || {
            Self::read_runs(
                &part,
                served_by,
                topic,
                partition,
                runs,
                payload_keep,
                &projection,
            )
        })?;
        if !records.is_empty() {
            self.audit_browse(
                ctx,
                topic,
                &format!(
                    "partition={partition} ranges={} count={}",
                    runs.len(),
                    records.len()
                ),
            );
        }
        Ok(PeekResult {
            records,
            high_watermark,
            earliest_offset,
            next_offset: None,
            from_replica: served_by == ReadServedBy::Replica,
        })
    }

    /// One attempt at the records of `peek_runs`.
    fn read_runs(
        part: &tentaflow_bus::Partition,
        served_by: ReadServedBy,
        topic: &str,
        partition: u32,
        runs: &[std::ops::Range<u64>],
        payload_keep: usize,
        projection: &Option<ReadProjection>,
    ) -> Result<(Vec<FetchedRecordMeta>, u64, u64), BusServiceError> {
        let reader = part.open_reader();
        let high_watermark = read_bound(part, &reader, served_by);
        let earliest_offset = reader.earliest_offset();
        let mut records = Vec::new();
        for run in runs {
            let mut cursor = run.start.max(earliest_offset);
            let end = run.end.min(high_watermark);
            while cursor < end {
                let batches = reader
                    .fetch_from_offset(cursor, PEEK_MAX_BYTES)
                    .map_err(|e| map_engine_error(e, topic, partition))?;
                let before = cursor;
                'batches: for view in &batches {
                    for rv in view.records_from(cursor) {
                        let mut rec = fetched_record(topic, partition, view, rv?);
                        if rec.offset >= end {
                            break 'batches;
                        }
                        cursor = rec.offset + 1;
                        if let Some(projection) = projection {
                            // Nothing of the payload is kept at 0: the
                            // projection (parsing, hashing) would be thrown away.
                            if payload_keep == 0 {
                                projection.apply_headers(&mut rec);
                            } else {
                                projection.apply(&mut rec);
                            }
                        }
                        if rec.payload.len() > payload_keep {
                            rec.payload = Bytes::copy_from_slice(&rec.payload[..payload_keep]);
                        }
                        records.push(rec);
                    }
                }
                if cursor == before {
                    break;
                }
            }
        }
        Ok((records, high_watermark, earliest_offset))
    }

    /// The checks every stateless read makes before touching a partition
    /// (`peek`, `peek_runs`): `Consume` on the topic, its environment, the
    /// partition in range, and this node holding a replica of it (see
    /// `check_readable_role`).
    fn peek_partition(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
    ) -> Result<(topics::TopicConfig, tentaflow_bus::Partition, ReadServedBy), BusServiceError>
    {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, topic)
            .map_err(|_| {
                self.audit_windowed(ctx, "bus.consume.denied", Some(topic), Some("action=peek"));
                deny(BusAction::Consume, topic)
            })?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        self.check_environment(&cfg)?;
        if partition >= cfg.partitions {
            return Err(BusServiceError::InvalidArgument(format!(
                "partition {partition} out of range for topic '{topic}' ({} partition(s))",
                cfg.partitions
            )));
        }
        let served_by =
            check_readable_role(&self.replication_state(), &ctx.org_id, topic, partition)?;
        let part = self.partition_handle(&ctx.org_id, topic, partition, &cfg)?;
        Ok((cfg, part, served_by))
    }

    /// The `bus.messages.browse` row of a stateless read that returned
    /// records. P3-5 follow-up: a read that returned nothing is not a data
    /// access and writes no row (see `peek`'s doc).
    fn audit_browse(&self, ctx: &BusCallContext, topic: &str, detail: &str) {
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.messages.browse",
            Some(topic),
            Some(&audit_details(&ctx.org_id, Some(detail))),
            None,
            None,
        );
    }

    /// The reader's field-policy READ projection of `topic` (`ReadProjection::
    /// resolve`), `None` when no rule restricts this reader.
    fn read_projection(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        cfg: &topics::TopicConfig,
    ) -> Result<Option<ReadProjection>, BusServiceError> {
        ReadProjection::resolve(
            &self.db,
            &self.field_hash_keys,
            &self.binary_projector,
            &self.instance_id,
            &ctx.org_id,
            ctx.actor_kind,
            ctx.actor.as_deref().unwrap_or(""),
            topic,
            |named| {
                if named == topic {
                    Ok(ReadTopicInfo::from(cfg))
                } else {
                    Ok(ReadTopicInfo::from(&self.topic_config(&ctx.org_id, named)?))
                }
            },
        )
    }

    // ---- DLQ (PLAN §3.3) --------------------------------------------------

    /// Writes the quarantine copies of the records the schema of `topic`
    /// rejected (`validation = dlq`) to its dead-letter topic, sets the fate
    /// of each in `fates` (they sit at positions `at` of the call), and
    /// returns how many were diverted and how many were dropped.
    ///
    /// Called once the append of the valid records is admitted
    /// (`preflight`, quota), not before: a publish refused for its leader or
    /// its quota would otherwise leave copies behind that the retry writes
    /// again. An `Err` is the publish failing before anything of `topic` was
    /// written: as such when no copy was written either, as a
    /// `PartialPublish` naming every record's fate when a copy may have been.
    #[allow(clippy::too_many_arguments)]
    fn quarantine_violations(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        cfg: &topics::TopicConfig,
        violations: Vec<PublishRecord>,
        at: &[usize],
        fates: &mut [RecordPlace],
        quarantine_partition: Option<u32>,
        source: PublishSource<'_>,
    ) -> Result<(u32, u32), BusServiceError> {
        // Quarantine per record (PLAN-F3 §4.3), NOT an all-or-
        // nothing batch reject like the field-policy check above -
        // this is a data-quality decision, not an authorization
        // one. Reuses the same internal path `note_delivery_failure`
        // sends a consume-time DLQ copy through: a plain nested
        // `self.publish` call to `__dlq.<topic>`, auto-created on
        // first use. Safe against infinite recursion: the DLQ
        // topic's OWN `validation` is `Off` (nothing ever binds a
        // schema to a broker-internal `__dlq.*` topic - `topics`'
        // binding guard rejects that outright), so this
        // schema-validation block is a no-op the moment that nested
        // call re-enters `publish` for the DLQ topic itself.
        //
        // The nested call runs under a BROKER context, not the
        // producer's own: `resolve_check` in `bus_authorizer` maps
        // Produce on `__dlq.<topic>` to Consume on `<topic>`, so a
        // write-only producer's own `ctx` would get
        // `PermissionDenied` here - and because this whole block
        // runs before the valid records are appended, that would fail
        // the ENTIRE batch, including records that already passed
        // validation. `SYSTEM_ACTOR` is exactly the
        // documented bypass for broker-internal writes to a `__`
        // reserved topic (see its doc in `services::bus_authorizer`).
        //
        // A DLQ-write failure (topic creation, `PermissionDenied`
        // despite the bypass, `PayloadTooLarge` against the DLQ
        // topic's own `max_inline_bytes`, quota, ...) is deliberately
        // NON-FATAL for this batch: the violating records are
        // dropped (logged + counted + audited) but every valid record
        // still publishes. A schema-quality quarantine
        // mechanism failing must never be able to take down
        // already-valid traffic.
        let quarantine_ctx = BusCallContext {
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: crate::auth::actor::ActorKind::System,
            ..ctx.clone()
        };
        let dlq_topic = dlq::dlq_topic_name(topic);
        let violation_count = violations.len();
        // The copy is a write of its own, made by the broker: it goes to
        // the leader of the DLQ partition, which may be a third node, and
        // for a request forwarded here it is bound by the sender's own
        // deadline (`PublishSource::for_quarantine`).
        let quarantine_source = source.for_quarantine();
        // `ensure_dlq_topic` only PROPOSES the DLQ partitions'
        // assignments; the coordinator applies them asynchronously.
        // On a fresh topic the first quarantine write would meet
        // `NotLeader (leader_node_id=None)` and the record be lost,
        // so wait (bounded) for the assignments first. A DLQ
        // partition still unassigned after the wait fails the
        // publish - the caller retries, nothing is dropped. Any
        // other DLQ failure (a partition another node leads, too few
        // replicas, ...) keeps the non-fatal drop below, or every
        // batch with an invalid record would fail for good.
        let dlq_cfg = self.ensure_dlq_topic(ctx, topic, cfg);
        if let Ok(dlq_cfg) = &dlq_cfg {
            if let Err(e) =
                self.await_dlq_placement(&ctx.org_id, dlq_cfg, quarantine_source.deadline())
            {
                self.schema_dlq_write_failures_total
                    .fetch_add(1, Ordering::Relaxed);
                tracing::error!(
                    org_id = %ctx.org_id, topic, dlq_topic = %dlq_topic,
                    violation_count, error = %e,
                    "the DLQ has no partition assignment; failing the \
                     publish instead of dropping the schema-violating records"
                );
                return Err(e);
            }
        }
        let dlq_result = dlq_cfg.and_then(|_| {
            self.publish_dead_letter(
                &quarantine_ctx,
                &dlq_topic,
                PublishBatch {
                    partition: quarantine_partition,
                    producer: None,
                    records: violations,
                },
                quarantine_source,
            )
        });
        // Counted only once the quarantine copies are written: a record whose
        // copy failed was dropped, not diverted, and a caller (`dlq_retry`)
        // must be able to tell the two apart.
        let (copies, failure) = match dlq_result {
            Ok(_) => (vec![RecordPlace::Quarantined; violation_count], None),
            Err(e) => (quarantine_copy_fates(&e, violation_count), Some(e)),
        };
        let (mut rejected, mut dropped, mut unknown) = (0u32, 0u32, 0u32);
        for (&position, fate) in at.iter().zip(copies) {
            fates[position] = fate;
            match fate {
                RecordPlace::Quarantined => rejected += 1,
                RecordPlace::Dropped => dropped += 1,
                _ => unknown += 1,
            }
        }
        let Some(e) = failure else {
            return Ok((rejected, 0));
        };
        if unknown > 0 {
            // A copy may have landed: counting it as dropped would have the
            // caller resend what is already there, and counting it as
            // diverted would have `dlq_retry` settle a record that may exist
            // nowhere. The publish fails, with nothing of `topic` written yet,
            // naming the fate of each record; the partitions of the
            // dead-letter topic are not the topic's and stay out of it.
            tracing::error!(
                org_id = %ctx.org_id, topic, dlq_topic = %dlq_topic,
                violation_count, unknown, error = %e,
                "the quarantine copy of schema-violating records may or may not \
                 have been written; failing the publish"
            );
            self.audit_windowed(
                ctx,
                "bus.schema.dlq_write_unconfirmed",
                Some(topic),
                Some(&format!(
                    "dlq_topic={dlq_topic} violation_count={violation_count} \
                     unknown={unknown} error={e}"
                )),
            );
            return Err(BusServiceError::PartialPublish {
                acked: Vec::new(),
                uncertain: Vec::new(),
                records: fates.to_vec(),
                source: Box::new(root_cause(e)),
            });
        }
        if dropped > 0 {
            self.schema_dlq_write_failures_total
                .fetch_add(1, Ordering::Relaxed);
            tracing::error!(
                org_id = %ctx.org_id, topic, dlq_topic = %dlq_topic,
                violation_count, dropped, error = %e,
                "failed to write schema-violation records to DLQ; the \
                 violating records are dropped, valid records in this \
                 batch still publish"
            );
            self.audit_windowed(
                ctx,
                "bus.schema.dlq_write_failed",
                Some(topic),
                Some(&format!(
                    "dlq_topic={dlq_topic} violation_count={violation_count} \
                     dropped={dropped} error={e}"
                )),
            );
        }
        Ok((rejected, dropped))
    }

    /// Waits, up to `DLQ_PLACEMENT_WAIT`, until every partition of the DLQ
    /// topic has an assignment this node has applied. Only the "no
    /// assignment yet" state is waited out: a partition another node leads
    /// (or one without enough ISR) is not going to change within the wait.
    /// Returns the `NotLeader` error `publish` would have produced when a
    /// partition is still unassigned at the deadline; the only DLQ state
    /// that fails the publish itself. `limit` ends the wait earlier when the
    /// request this serves is only waited for so long.
    fn await_dlq_placement(
        &self,
        org_id: &str,
        dlq_cfg: &topics::TopicConfig,
        limit: Option<Instant>,
    ) -> Result<(), BusServiceError> {
        const DLQ_PLACEMENT_WAIT: Duration = Duration::from_secs(2);
        const DLQ_PLACEMENT_POLL: Duration = Duration::from_millis(10);
        let Some(coordinator) = self.replication() else {
            return Ok(());
        };
        let mut deadline = Instant::now() + DLQ_PLACEMENT_WAIT;
        if let Some(limit) = limit {
            deadline = deadline.min(limit);
        }
        for partition in 0..dlq_cfg.partitions {
            loop {
                let role = coordinator.role(org_id, &dlq_cfg.name, partition);
                // A node that holds no replica of the partition has no role
                // for it, but the cluster-wide assignment still names the
                // leader the write is forwarded to: that is placed.
                let unassigned = matches!(
                    role,
                    PartitionRole::Unavailable {
                        reason: UnavailableReason::NoAssignment
                    }
                ) && coordinator
                    .assigned_leader(org_id, &dlq_cfg.name, partition)
                    .is_none();
                if !unassigned {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(role_not_leader_error(role));
                }
                std::thread::sleep(DLQ_PLACEMENT_POLL);
            }
        }
        Ok(())
    }

    pub(crate) fn ensure_dlq_topic(
        &self,
        ctx: &BusCallContext,
        source_topic: &str,
        source_cfg: &topics::TopicConfig,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        let dlq_name = dlq::dlq_topic_name(source_topic);
        self.ensure_internal_topic(ctx, &dlq_name, dlq::dlq_topic_options(source_cfg))
    }

    /// Publishes `records` (key, payload) to `__bus.bridge-status` of `org_id`,
    /// creating the topic on first use. Broker-owned traffic, so it runs under
    /// `SYSTEM_ACTOR`; a node that does not lead the
    /// topic's one partition hands the records to the leader.
    pub fn publish_bridge_status(
        &self,
        org_id: &str,
        records: Vec<(String, Vec<u8>)>,
    ) -> Result<(), BusServiceError> {
        if records.is_empty() {
            return Ok(());
        }
        topics::validate_org_id(org_id)?;
        let ctx = BusCallContext {
            instance_id: self.typed_instance_id(),
            org_id: org_id.to_string(),
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: ActorKind::System,
            correlation_id: None,
            origin: "bus.bridge.status".to_string(),
        };
        self.ensure_internal_topic(
            &ctx,
            topics::BRIDGE_STATUS_TOPIC_NAME,
            topics::TopicOptions {
                partitions: Some(1),
                retention_ms: Some(topics::BRIDGE_STATUS_RETENTION_MS),
                durability_class: Some(topics::DurabilityClass::Standard),
                ..Default::default()
            },
        )?;
        let now = now_ms();
        let records = records
            .into_iter()
            .map(|(key, payload)| PublishRecord {
                key: Some(Bytes::from(key)),
                headers: Vec::new(),
                payload: Bytes::from(payload),
                timestamp_ms: now,
                schema_id: 0,
                seq: None,
            })
            .collect();
        self.publish(
            &ctx,
            topics::BRIDGE_STATUS_TOPIC_NAME,
            PublishBatch {
                partition: None,
                producer: None,
                records,
            },
        )?;
        Ok(())
    }

    /// The newest records of `__bus.bridge-status` of `org_id` as this node
    /// holds them: `(key, payload)` per record, oldest first, from the last
    /// `bridge_status_window` records (scaled by the expected reporters) of the
    /// topic's one partition. The
    /// topic is read as the broker itself (like the publish), straight from
    /// the local log or replica, so a status poll writes no browse audit row,
    /// and a node with no replica of the topic reads nothing. An org with no
    /// status topic yet reads as empty.
    pub fn read_bridge_status(
        &self,
        org_id: &str,
        expected_reporters: usize,
    ) -> Result<Vec<(String, Vec<u8>)>, BusServiceError> {
        topics::validate_org_id(org_id)?;
        if topics::get_topic(
            &self.db,
            self.instance_id(),
            org_id,
            topics::BRIDGE_STATUS_TOPIC_NAME,
        )?
        .is_none()
        {
            return Ok(Vec::new());
        }
        let ctx = BusCallContext {
            instance_id: self.typed_instance_id(),
            org_id: org_id.to_string(),
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: ActorKind::System,
            correlation_id: None,
            origin: "bus.bridge.status".to_string(),
        };
        let topic = topics::BRIDGE_STATUS_TOPIC_NAME;
        let (_, part, served_by) = self.peek_partition(&ctx, topic, 0)?;
        let mut out = Vec::new();
        let mut from = read_stable(&part, served_by, || {
            let reader = part.open_reader();
            let high = read_bound(&part, &reader, served_by);
            Ok(high
                .saturating_sub(bridge_status_window(expected_reporters) as u64)
                .max(reader.earliest_offset()))
        })?;
        loop {
            let page = read_stable(&part, served_by, || {
                Self::peek_page(
                    &part,
                    served_by,
                    topic,
                    0,
                    from,
                    PEEK_MAX_RECORDS,
                    PEEK_MAX_BYTES,
                    None,
                    &mut ScanBudget::default(),
                )
            })?;
            let Some(last) = page.records.last().map(|r| r.offset) else {
                break;
            };
            for record in page.records {
                if let Some(key) = record
                    .key
                    .as_deref()
                    .and_then(|k| std::str::from_utf8(k).ok())
                {
                    out.push((key.to_string(), record.payload.to_vec()));
                }
            }
            from = last + 1;
        }
        Ok(out)
    }

    /// The context the bridges' own internal topics are read and written
    /// under: the broker itself, so no browse audit row is written.
    fn bridge_internal_ctx(&self, org_id: &str, origin: &str) -> BusCallContext {
        BusCallContext {
            instance_id: self.typed_instance_id(),
            org_id: org_id.to_string(),
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: ActorKind::System,
            correlation_id: None,
            origin: origin.to_string(),
        }
    }

    /// The id of this node in the cluster, empty on a single node.
    pub fn local_node_label(&self) -> String {
        self.replication()
            .map(|c| c.local_node_id())
            .unwrap_or_default()
    }

    /// The name of the cursor topic of `bridge_id`, which must be a UUID in
    /// its canonical form: the name is built from it and nothing else.
    fn bridge_cursor_name(bridge_id: &str) -> Result<String, BusServiceError> {
        let canonical = uuid::Uuid::parse_str(bridge_id)
            .map(|id| id.hyphenated().to_string())
            .is_ok_and(|id| id == bridge_id);
        if !canonical {
            return Err(BusServiceError::InvalidArgument(
                "a bridge id is a UUID".to_string(),
            ));
        }
        Ok(topics::bridge_cursor_topic_name(bridge_id))
    }

    /// The cursor topic as this node has it, or `TopicNotFound`. It is never
    /// made here (the bridge store makes it with the first in route): a node
    /// whose copy of the topics lags would otherwise make a second
    /// incarnation of a topic that exists, and `ensure_topic_incarnation`
    /// would purge the log of the real one.
    fn existing_cursor_topic(
        &self,
        org_id: &str,
        name: &str,
    ) -> Result<topics::TopicConfig, BusServiceError> {
        topics::get_topic(&self.db, self.instance_id(), org_id, name)?.ok_or_else(|| {
            BusServiceError::TopicNotFound {
                name: name.to_string(),
            }
        })
    }

    /// Gives the one partition of the cursor topic its leader when it has
    /// none yet (the row was made without a placement).
    fn place_cursor_topic(
        &self,
        org_id: &str,
        cfg: &topics::TopicConfig,
    ) -> Result<(), BusServiceError> {
        self.ensure_topic_incarnation(org_id, &cfg.name, cfg.generation)?;
        let env = crate::services::environment::get_node_environment(&self.db);
        self.place_unplaced_partitions(org_id, cfg, env, true);
        Ok(())
    }

    /// Appends one record to the cursor topic of `bridge_id`
    /// (`__bridge.<id>.cursor`). The topic is made with the bridge's first in
    /// route; one that is not there fails the write (`TopicNotFound`). Its one
    /// partition is led by the node that placed it; a write from another node
    /// is handed to the leader.
    pub fn append_bridge_cursor(
        &self,
        org_id: &str,
        bridge_id: &str,
        key: &str,
        payload: Vec<u8>,
        timestamp_ms: i64,
    ) -> Result<(), BusServiceError> {
        topics::validate_org_id(org_id)?;
        let name = Self::bridge_cursor_name(bridge_id)?;
        let cfg = self.existing_cursor_topic(org_id, &name)?;
        self.place_cursor_topic(org_id, &cfg)?;
        let ctx = self.bridge_internal_ctx(org_id, "bus.bridge.cursor");
        self.publish(
            &ctx,
            &name,
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![PublishRecord {
                    key: Some(Bytes::from(key.to_string())),
                    headers: Vec::new(),
                    payload: Bytes::from(payload),
                    timestamp_ms,
                    schema_id: 0,
                    seq: None,
                }],
            },
        )?;
        Ok(())
    }

    /// A window of the cursor topic of `bridge_id` as this node holds it, or
    /// `None` when the topic does not exist (it was deleted: the topic is made
    /// with the bridge's first in route). A node that holds no replica of the
    /// topic fails with `NotLeader`: it must not read "empty". The records are
    /// the whole window; callers read a page at a time.
    pub fn read_bridge_cursor(
        &self,
        org_id: &str,
        bridge_id: &str,
        from: BridgeLogFrom,
    ) -> Result<Option<BridgeLogWindow>, BusServiceError> {
        topics::validate_org_id(org_id)?;
        let topic = Self::bridge_cursor_name(bridge_id)?;
        let Some(cfg) = topics::get_topic(&self.db, self.instance_id(), org_id, &topic)? else {
            return Ok(None);
        };
        self.place_cursor_topic(org_id, &cfg)?;
        let ctx = self.bridge_internal_ctx(org_id, "bus.bridge.cursor");
        let (_, part, served_by) = self.peek_partition(&ctx, &topic, 0)?;
        let (start, end, earliest_offset, high_watermark) = read_stable(&part, served_by, || {
            let reader = part.open_reader();
            let high = read_bound(&part, &reader, served_by);
            let earliest = reader.earliest_offset();
            let (start, end) = match from {
                BridgeLogFrom::Last(count) => (high.saturating_sub(count as u64), high),
                BridgeLogFrom::Offset(offset) => (offset, high),
                BridgeLogFrom::Before { end, count } => {
                    let end = end.min(high);
                    (end.saturating_sub(count as u64), end)
                }
            };
            Ok((start.max(earliest), end, earliest, high))
        })?;
        let mut at = start;
        let mut records = Vec::new();
        'pages: while at < end {
            let page = read_stable(&part, served_by, || {
                Self::peek_page(
                    &part,
                    served_by,
                    &topic,
                    0,
                    at,
                    PEEK_MAX_RECORDS,
                    PEEK_MAX_BYTES,
                    None,
                    &mut ScanBudget::default(),
                )
            })?;
            let Some(last) = page.records.last().map(|r| r.offset) else {
                break;
            };
            for record in page.records {
                if record.offset >= end {
                    break 'pages;
                }
                records.push(record);
            }
            at = last + 1;
        }
        Ok(Some(BridgeLogWindow {
            records,
            earliest_offset,
            high_watermark,
            generation: cfg.generation,
            created_at_ms: cfg.created_at_ms,
        }))
    }

    /// Deletes the cursor topic of `bridge_id` (the bridge is gone). `false`
    /// when there was none.
    pub fn delete_bridge_cursor(
        &self,
        org_id: &str,
        bridge_id: &str,
    ) -> Result<bool, BusServiceError> {
        topics::validate_org_id(org_id)?;
        let name = Self::bridge_cursor_name(bridge_id)?;
        if topics::get_topic(&self.db, self.instance_id(), org_id, &name)?.is_none() {
            return Ok(false);
        }
        let ctx = self.bridge_internal_ctx(org_id, "bus.bridge.cursor");
        self.remove_topic(&ctx, &name, None)?;
        Ok(true)
    }

    /// Whether the cursor topic of `bridge_id` exists on this node.
    pub fn has_bridge_cursor(
        &self,
        org_id: &str,
        bridge_id: &str,
    ) -> Result<bool, BusServiceError> {
        topics::validate_org_id(org_id)?;
        let name = Self::bridge_cursor_name(bridge_id)?;
        Ok(topics::get_topic(&self.db, self.instance_id(), org_id, &name)?.is_some())
    }

    /// Makes the cursor topic of `bridge_id` when it is not there; `true`
    /// when it had to be made. Reads and writes never do this (a node whose
    /// copy of the topics lags would make a second incarnation of a topic
    /// that exists): only the administrator's move of a read position does,
    /// as the explicit recovery of a cursor that was deleted.
    ///
    /// The topic row of this node is not proof the topic is gone: a node
    /// whose copy lags has no row of a topic whose placements it already
    /// holds. Any placement of the topic in the replicated assignments
    /// therefore refuses the call (`TopicAlreadyExists`), and so does
    /// assignments that cannot be read.
    pub fn ensure_bridge_cursor(
        &self,
        org_id: &str,
        bridge_id: &str,
    ) -> Result<bool, BusServiceError> {
        topics::validate_org_id(org_id)?;
        let name = Self::bridge_cursor_name(bridge_id)?;
        if topics::get_topic(&self.db, self.instance_id(), org_id, &name)?.is_some() {
            return Ok(false);
        }
        if let Some(coordinator) = self.replication() {
            let placed = coordinator
                .instance_assignments()
                .map_err(|e| BusServiceError::Db(format!("the assignments of the topic: {e}")))?
                .iter()
                .any(|a| a.org_id == org_id && a.topic == name);
            if placed {
                return Err(BusServiceError::TopicAlreadyExists { name });
            }
        }
        topics::create_internal_topic(
            &self.db,
            self.instance_id(),
            org_id,
            &name,
            topics::bridge_cursor_options(),
            crate::services::environment::get_node_environment(&self.db),
            now_ms(),
        )?;
        Ok(true)
    }

    /// Whether `handle` still matches this engine and its topics: the engine
    /// is running, and every topic the handle subscribed to still has the same
    /// incarnation and partition count it was opened with. `open_consumer`
    /// fixes the partition list, so a kept handle must be dropped once a topic
    /// grew partitions or was deleted and recreated (the new incarnation may
    /// carry different access rules). A topic that cannot be read counts as
    /// changed.
    pub fn consumer_is_current(&self, handle: &ConsumerHandle) -> bool {
        if self.sweeper_shutdown.load(Ordering::Acquire) {
            return false;
        }
        let mut checked: Vec<&str> = Vec::new();
        for cp in &handle.partitions {
            let topic = cp.topic.as_str();
            if checked.contains(&topic) {
                continue;
            }
            checked.push(topic);
            let Ok(cfg) = self.topic_config(&handle.org_id, topic) else {
                return false;
            };
            let opened = handle
                .partitions
                .iter()
                .filter(|other| other.topic == topic)
                .count();
            if cfg.generation != cp.topic_generation || cfg.partitions as usize != opened {
                return false;
            }
        }
        true
    }

    /// Whether `ctx` may consume `topic` under `group`: the instance, name and
    /// authorizer checks `open_consumer` makes, plus (for an API key) the
    /// field-policy lookup a fetch would fail on, with no side effect and no
    /// audit row. It does not cover what only opening can tell (the topic
    /// existing, the instance leading). For a supervisor that re-asks on a
    /// timer (the flow reactor's pre-start check) and must neither open a
    /// consumer nor fill the audit log.
    pub fn check_consume_access(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        group: &str,
    ) -> Result<(), BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        validate_group_name(group)?;
        self.authorizer
            .authorize_group(ctx, BusAction::Consume, topic, group)
            .map_err(|_| deny(BusAction::Consume, topic))?;
        // A key that meets data-hiding rules only for other subjects is
        // refused at fetch time (`KeyNeedsTopicWideRule`); asking here lets a
        // supervisor see it without opening a consumer.
        if ctx.actor_kind == crate::auth::actor::ActorKind::ApiKey {
            field_policies::resolve(
                &self.db,
                &self.instance_id,
                &ctx.org_id,
                topic,
                field_policies::PolicySubject::Actor(
                    ctx.actor_kind,
                    ctx.actor.as_deref().unwrap_or(""),
                ),
                field_policies::Direction::Read,
            )?;
        }
        Ok(())
    }

    /// Records one failed delivery attempt for (group, topic, partition,
    /// offset). Below `max_delivery_attempts` this only returns the retry
    /// backoff the caller should honor; at/above it, a copy of `record` is
    /// published to `__dlq.<topic>` (auto-created on first use) and the
    /// group's committed offset is advanced past the poison record so it
    /// stops being redelivered.
    #[allow(clippy::too_many_arguments)]
    pub fn note_delivery_failure(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        record: &FetchedRecordMeta,
        reason: dlq::DlqReason,
        error_message: &str,
    ) -> Result<dlq::DlqOutcome, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        // a DLQ topic can never itself have a DLQ.
        if topic.starts_with(dlq::DLQ_TOPIC_PREFIX) {
            return Err(BusServiceError::DlqOfDlqNotAllowed {
                topic: topic.to_string(),
            });
        }
        // this call can advance GROUP's committed offset on TOPIC -
        // exactly the access a caller must not get without holding consume
        // rights on the source topic for that group. Previously unchecked
        // entirely.
        self.authorizer
            .authorize_group(ctx, BusAction::Consume, topic, group)
            .map_err(|_| {
                self.audit_windowed(
                    ctx,
                    "bus.consume.denied",
                    Some(topic),
                    Some(&format!("group={group} action=note_delivery_failure")),
                );
                deny(BusAction::Consume, topic)
            })?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        let now = now_ms();
        let info = self.offsets.record_delivery_attempt(
            &ctx.org_id,
            group,
            topic,
            partition,
            offset,
            now,
        )?;
        // K-M2-5: the running attempts count for THIS offset just changed
        // locally (`record_delivery_attempt` above) - replicate it via the
        // same `note_offset_commit`/`ReplOffsets` path a real commit uses,
        // carrying the OFFSET that failed (not yet advanced) alongside the
        // new attempts count, so a follower promoted mid-retry-storm
        // resumes redelivery at the correct attempt number instead of
        // restarting from 1 (PLAN-M2 §1e's `GroupOffsetStore::
        // set_delivery_attempts` is the follower-side apply for exactly
        // this).
        if let Some(coordinator) = self.replication() {
            coordinator.note_offset_commit(
                &ctx.org_id,
                group,
                topic,
                partition,
                offset,
                info.attempts,
            );
        }
        if info.attempts < cfg.max_delivery_attempts {
            let backoff_ms = dlq::compute_backoff_ms(
                info.attempts,
                cfg.retry_backoff_ms,
                topics::DEFAULT_RETRY_BACKOFF_CAP_MS,
                (now as u64) ^ offset ^ (info.attempts as u64),
            );
            return Ok(dlq::DlqOutcome::Retry {
                attempts: info.attempts,
                backoff_ms,
            });
        }

        self.ensure_dlq_topic(ctx, topic, &cfg)?;
        // The DLQ keeps the record AS PUBLISHED. `record` is what a reader saw,
        // which a field-policy rule may have narrowed, masked or hashed (the
        // flow of the reactor reads through `ConsumerHandle::fetch`): written
        // as the original it would make `dlq_retry` republish a degraded
        // payload, and a DLQ read would mask or hash a value a second time.
        // So the record is read again from the log by its coordinates, as
        // `dlq_retry` does; only a record the log no longer holds (retention
        // moved past it) is taken from the caller.
        let original = match self.raw_record(&ctx.org_id, topic, partition, offset, &cfg)? {
            Some(raw) => raw,
            None => PublishRecord {
                key: record.key.clone(),
                // `PublishRecord::headers` keys are `String` (the public
                // publish-side API); `FetchedRecordMeta::headers` keys are raw
                // `Bytes` (fetch's hot path avoids the UTF-8 decode). This is
                // the DLQ-send path, not a hot one, so paying the decode here
                // is the right trade.
                headers: record
                    .headers
                    .iter()
                    .map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.clone()))
                    .collect(),
                payload: record.payload.clone(),
                timestamp_ms: record.timestamp_ms,
                schema_id: record.schema_id,
                seq: None,
            },
        };
        let mut dlq_record = dlq::build_dlq_record(
            topic,
            partition,
            offset,
            group,
            info.attempts,
            info.first_failed_at_ms,
            info.last_failed_at_ms,
            reason,
            error_message,
            &original,
        );
        if ctx.origin == bridge::BRIDGE_ORIGIN {
            dlq::mark_bridge_delivery(&mut dlq_record);
        }
        let dlq_topic_name = dlq::dlq_topic_name(topic);
        // The caller's Consume right on the source topic was verified above.
        // A general API key holds no right on a reserved `__dlq.*` topic
        // (`api_key_topic_allows` refuses every `__` topic), so the broker
        // writes the dead letter itself, under the same internal context as
        // the schema quarantine. It is a write to broker infrastructure that
        // exists only on the strength of the key's own read right; the
        // `bus.dlq.sent` audit row below still names the key.
        let dead_letter_ctx = match ctx.actor_kind {
            crate::auth::actor::ActorKind::ApiKey => BusCallContext {
                actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
                actor_kind: crate::auth::actor::ActorKind::System,
                ..ctx.clone()
            },
            _ => ctx.clone(),
        };
        self.publish_dead_letter(
            &dead_letter_ctx,
            &dlq_topic_name,
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![dlq_record],
            },
            PublishSource::Local,
        )?;
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.dlq.sent",
            Some(topic),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!(
                    "group={group} partition={partition} offset={offset} attempts={} dlq_topic={dlq_topic_name}",
                    info.attempts
                )),
            )),
            None,
            None,
        );

        // only advance the committed offset when `offset` IS the
        // group's current committed offset - advancing unconditionally
        // (the old behavior) would silently skip every offset between the
        // true committed offset and this one without a DLQ entry for any
        // of them, if an earlier record in the same batch had already
        // failed and claimed the advance.
        let committed = self
            .offsets
            .committed_offset(&ctx.org_id, group, topic, partition)?;
        if committed == offset {
            self.offsets
                .commit(&ctx.org_id, group, topic, partition, offset + 1, now)?;
            Ok(dlq::DlqOutcome::SentToDlq {
                attempts: info.attempts,
            })
        } else {
            Ok(dlq::DlqOutcome::SentToDlqOffsetMismatch {
                attempts: info.attempts,
                committed_offset: committed,
            })
        }
    }

    /// The record of `topic`/`partition` at `offset` exactly as the log holds
    /// it - no field-policy projection, no authorization: for the internal
    /// callers that have authorized already (`note_delivery_failure`). `None`
    /// when the log has no such record any more.
    fn raw_record(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        cfg: &topics::TopicConfig,
    ) -> Result<Option<PublishRecord>, BusServiceError> {
        if partition >= cfg.partitions {
            return Ok(None);
        }
        let part = self.partition_handle(org_id, topic, partition, cfg)?;
        let reader = part.open_reader();
        if offset < reader.earliest_offset() || offset >= reader.high_watermark() {
            return Ok(None);
        }
        let batches = reader
            .fetch_from_offset(offset, PEEK_MAX_BYTES)
            .map_err(|e| map_engine_error(e, topic, partition))?;
        let Some(view) = batches.first() else {
            return Ok(None);
        };
        let Some(rv) = view.records_from(offset).next() else {
            return Ok(None);
        };
        let rv = rv?;
        if view.header().base_offset + rv.offset_delta as u64 != offset {
            return Ok(None);
        }
        Ok(Some(PublishRecord {
            key: rv.key.clone(),
            headers: rv
                .headers
                .iter()
                .map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.clone()))
                .collect(),
            payload: rv.payload.clone(),
            timestamp_ms: view.header().base_timestamp_ms + rv.ts_delta_ms as i64,
            schema_id: rv.schema_id,
            seq: None,
        }))
    }

    /// Republishes a DLQ record to its source topic with `dlq.retry_of` set
    /// (PLAN §3.3 "Ponów") and marks the DLQ record handled.
    ///
    /// What the republish is: a NEW record appended at the end of the
    /// source topic (a new offset, after everything written since) so EVERY
    /// consumer group of the topic receives it - also the ones that
    /// processed the original - and a consumer that fails it again counts
    /// its attempts from zero. It lands on the partition its key hashes to,
    /// or - keyless - on the partition the original came from, so every
    /// attempt at republishing one record targets the same partition. A
    /// record rejected at write time goes through the topic's validation
    /// again and, still invalid, lands in the DLQ again as a new record
    /// (`PublishResult` then accepts nothing - `dlq_republished`).
    ///
    /// Leader-only, like every other change of a partition's state: the
    /// handled marker belongs to the DLQ partition, whose leader replicates
    /// it to the partition's other copies (`note_dlq_handled`), and the
    /// republish is a write to the source partition, which only its leader
    /// accepts. The bus has no forwarding of a write to another node (a
    /// producer redirects itself on `NotLeader`), so when the two partitions
    /// are led by different nodes the retry is refused with
    /// `DlqRetrySourceNotLeader`, naming the source partition's leader.
    ///
    /// The marker is written only when the message is back in its topic or
    /// was sent back to the DLQ as a new record by the topic's validation
    /// (`dlq_retry_settled`). A republish the topic's idempotency key drops
    /// as a duplicate of the original (still inside the dedup window) is
    /// refused with `DlqRetryDeduplicated` and the record stays listed:
    /// that rule is the topic owner's promise that one key is delivered
    /// once per window, and a retry is not exempt from it - it can be
    /// retried once the window has passed. A republish the validation
    /// rejects again goes to this same DLQ partition (`publish_routed`), and
    /// if that copy cannot be written the retry is refused with
    /// `DlqRetryRequarantineFailed`, the record again staying listed.
    ///
    /// Exactly-once against a failure in the middle: the republish carries
    /// the record's own producer identity (`dlq::retry_producer_id`), so a
    /// second republish of a record whose first one reached the log - a
    /// crash, or a failed marker write, between the append and the marker
    /// below - is answered `Duplicate` by the source partition instead of
    /// appended again, and only the marker is written then. The marker
    /// itself follows the republish (a failed republish leaves the record
    /// listed, never lost); a record already handled, or one another retry
    /// on this node is acting on right now, is refused with
    /// `DlqRecordHandled`.
    pub fn dlq_retry(
        &self,
        ctx: &BusCallContext,
        dlq_topic: &str,
        dlq_partition: u32,
        dlq_offset: u64,
    ) -> Result<PublishResult, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, dlq_topic)
            .map_err(|_| deny(BusAction::Admin, dlq_topic))?;
        let source_topic = dlq_topic
            .strip_prefix(dlq::DLQ_TOPIC_PREFIX)
            .ok_or_else(|| {
                BusServiceError::InvalidArgument(format!("'{dlq_topic}' is not a DLQ topic"))
            })?;
        check_leader_role(
            &self.replication_state(),
            &ctx.org_id,
            dlq_topic,
            dlq_partition,
        )?;
        let handled = || BusServiceError::DlqRecordHandled {
            topic: dlq_topic.to_string(),
            partition: dlq_partition,
            offset: dlq_offset,
        };
        let _claim = self
            .dlq_retrying
            .claim(&ctx.org_id, dlq_topic, dlq_partition, dlq_offset)
            .ok_or_else(handled)?;
        if self
            .discarded
            .is_discarded(&ctx.org_id, dlq_topic, dlq_partition, dlq_offset)?
        {
            return Err(handled());
        }
        let dlq_cfg = self.topic_config(&ctx.org_id, dlq_topic)?;
        let source_cfg = self.topic_config(&ctx.org_id, source_topic)?;
        let part = self.partition_handle(&ctx.org_id, dlq_topic, dlq_partition, &dlq_cfg)?;
        let reader = part.open_reader();
        let batches = reader.fetch_from_offset(dlq_offset, 8 * 1024 * 1024)?;
        let view = batches
            .first()
            .ok_or_else(|| BusServiceError::InvalidArgument("dlq offset not found".to_string()))?;
        let rv = view.records_from(dlq_offset).next().ok_or_else(|| {
            BusServiceError::InvalidArgument("dlq offset not found".to_string())
        })??;
        let original = PublishRecord {
            key: rv.key.clone(),
            headers: rv
                .headers
                .iter()
                .map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.clone()))
                .collect(),
            payload: rv.payload.clone(),
            timestamp_ms: view.header().base_timestamp_ms + rv.ts_delta_ms as i64,
            schema_id: rv.schema_id,
            seq: None,
        };
        let producer_id = dlq::retry_producer_id(dlq_cfg.generation, dlq_partition, dlq_offset);
        let target_partition = match &original.key {
            Some(key) => partition_for_key(key, source_cfg.partitions),
            None => original
                .headers
                .iter()
                .find(|(k, _)| k == "dlq.source_partition")
                .and_then(|(_, v)| std::str::from_utf8(v).ok()?.parse::<u32>().ok())
                .filter(|p| *p < source_cfg.partitions)
                .unwrap_or_else(|| {
                    partition_for_key(producer_id.as_bytes(), source_cfg.partitions)
                }),
        };
        if let Err(BusServiceError::NotLeader { leader_node_id, .. }) = check_leader_role(
            &self.replication_state(),
            &ctx.org_id,
            source_topic,
            target_partition,
        ) {
            return Err(BusServiceError::DlqRetrySourceNotLeader {
                topic: source_topic.to_string(),
                partition: target_partition,
                leader_node_id,
            });
        }
        let retry_record = dlq::build_retry_record(&original, dlq_topic, dlq_offset);
        let result = self.publish_routed_counted(
            ctx,
            source_topic,
            PublishBatch {
                partition: Some(target_partition),
                producer: Some(producer::ProducerIdentity {
                    producer_id,
                    epoch: 0,
                    base_seq: 0,
                }),
                records: vec![retry_record],
            },
            Some(dlq_partition),
            false,
            // This node leads the source partition (checked above); the
            // retry is never handed to another node. It is a call of the
            // operator, so it counts although it is not forwarded.
            PublishSource::LocalOnly,
            None,
            Counting::Always,
        )?;
        if !dlq_retry_settled(&result) {
            let (topic, partition, offset) = (dlq_topic.to_string(), dlq_partition, dlq_offset);
            return Err(if result.deduplicated > 0 {
                BusServiceError::DlqRetryDeduplicated {
                    topic,
                    partition,
                    offset,
                }
            } else {
                BusServiceError::DlqRetryRequarantineFailed {
                    topic,
                    partition,
                    offset,
                }
            });
        }
        self.mark_dlq_handled(ctx, dlq_topic, dlq_partition, dlq_offset)?;
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.dlq.retry",
            Some(source_topic),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!(
                    "dlq_topic={dlq_topic} dlq_partition={dlq_partition} dlq_offset={dlq_offset} \
                     republished={}",
                    dlq_republished(&result)
                )),
            )),
            None,
            None,
        );
        Ok(result)
    }

    /// Marks a DLQ record as handled (PLAN §3.3 "Odrzuć") - M1-R2 review
    /// N-5, coordinator decision 2.
    ///
    /// This STILL does not delete or tombstone anything in the log itself -
    /// M1's log engine has no per-record delete at all (that is the M5
    /// compaction engine's job), and the record's bytes remain physically
    /// present in the DLQ topic's log until normal retention (default 30
    /// days, `dlq_topic_options`) removes the whole segment holding them.
    /// Discarding writes a durable marker (`dlq::DiscardStore`) that every
    /// caller-facing DLQ surface honors - `dlq_list`'s dispatch-layer
    /// wrapper filters a discarded offset out of what it returns,
    /// `dlq_retry_all` and `dlq_retry` skip it, and `dlq_depth` (the
    /// `StatsSnapshot` KPI) no longer counts it. Leader-only, like
    /// `dlq_retry`.
    pub fn dlq_discard(
        &self,
        ctx: &BusCallContext,
        dlq_topic: &str,
        partition: u32,
        offset: u64,
    ) -> Result<(), BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, dlq_topic)
            .map_err(|_| deny(BusAction::Admin, dlq_topic))?;
        if !dlq_topic.starts_with(dlq::DLQ_TOPIC_PREFIX) {
            return Err(BusServiceError::InvalidArgument(format!(
                "'{dlq_topic}' is not a DLQ topic"
            )));
        }
        check_leader_role(&self.replication_state(), &ctx.org_id, dlq_topic, partition)?;
        // Refused like a second retry: a record already retried or discarded
        // - or being republished right now - is not discarded (and audited)
        // a second time.
        let handled = || BusServiceError::DlqRecordHandled {
            topic: dlq_topic.to_string(),
            partition,
            offset,
        };
        let _claim = self
            .dlq_retrying
            .claim(&ctx.org_id, dlq_topic, partition, offset)
            .ok_or_else(handled)?;
        if self
            .discarded
            .is_discarded(&ctx.org_id, dlq_topic, partition, offset)?
        {
            return Err(handled());
        }
        self.mark_dlq_handled(ctx, dlq_topic, partition, offset)?;
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.dlq.discard",
            Some(dlq_topic),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!("partition={partition} offset={offset}")),
            )),
            None,
            None,
        );
        Ok(())
    }

    /// `NotLeader` (naming the leader when known) unless this node leads
    /// `(topic, partition)`. For a caller that is about to act on what a
    /// read-only view (`peek_runs`) returns, such as "Ponów wszystkie": the
    /// view is served by any replica, the action only by the leader.
    pub fn require_partition_leader(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
    ) -> Result<(), BusServiceError> {
        self.check_instance(ctx)?;
        check_leader_role(&self.replication_state(), &ctx.org_id, topic, partition)
    }

    /// This node's role for one partition. With no mesh (RF=1) every
    /// partition is led here, as `check_leader_role` reads it; while the
    /// coordinator is awaited, none is.
    pub fn partition_role(&self, org_id: &str, topic: &str, partition: u32) -> PartitionRole {
        match self.replication_state() {
            ReplicationState::Installed(coordinator) => coordinator.role(org_id, topic, partition),
            ReplicationState::Alone => PartitionRole::Leader { epoch: 0 },
            ReplicationState::Awaiting => PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment,
            },
        }
    }

    /// Whether this node leads `(topic, partition)` right now.
    pub fn is_partition_leader(&self, org_id: &str, topic: &str, partition: u32) -> bool {
        matches!(
            self.partition_role(org_id, topic, partition),
            PartitionRole::Leader { .. }
        )
    }

    /// The partitions of `topic` this node leads, ascending.
    pub fn led_partitions(&self, org_id: &str, topic: &str) -> Result<Vec<u32>, BusServiceError> {
        let cfg = self.topic_config(org_id, topic)?;
        Ok((0..cfg.partitions)
            .filter(|p| self.is_partition_leader(org_id, topic, *p))
            .collect())
    }

    /// Whether this node has led `(topic, partition)` under one epoch for at
    /// least `min`. Every call is an observation: the clock starts at the
    /// first call that sees the lead, restarts when the epoch differs (an
    /// election in between) and is dropped as soon as the lead is not seen. A
    /// caller that polls (the bridge supervisor) therefore sees "stable" only
    /// after the lead has survived `min` between two of its own looks.
    pub fn leadership_stable(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        min: Duration,
    ) -> bool {
        let key = (org_id.to_string(), topic.to_string(), partition);
        match self.partition_role(org_id, topic, partition) {
            PartitionRole::Leader { epoch } => {
                let now = Instant::now();
                let mut seen = self.leader_since.entry(key).or_insert((epoch, now));
                if seen.0 != epoch {
                    *seen = (epoch, now);
                }
                now.saturating_duration_since(seen.1) >= min
            }
            _ => {
                self.leader_since.remove(&key);
                false
            }
        }
    }

    /// The environment this node declares (the cached value `check_environment`
    /// compares topics against).
    pub fn node_environment(&self) -> NodeEnvironment {
        self.cached_environment()
    }

    /// This node holds a replica, not the lead, of at least one partition of
    /// `topic`: the group figures it reads are its own and can trail the
    /// leader.
    pub fn reads_from_replica(&self, org_id: &str, topic: &str) -> bool {
        let Ok(cfg) = self.topic_config(org_id, topic) else {
            return false;
        };
        let replication = self.replication_state();
        (0..cfg.partitions).any(|partition| {
            matches!(
                check_readable_role(&replication, org_id, topic, partition),
                Ok(ReadServedBy::Replica)
            )
        })
    }

    /// The node a consumer of `topic` is waiting on when this node does not
    /// lead all of it: the one that leads most of the partitions this node
    /// does not, the smallest node id on a tie. `None` when no partition names
    /// a leader (an election, or no coordinator).
    pub fn topic_leader_hint(&self, org_id: &str, topic: &str) -> Option<String> {
        let coordinator = self.replication()?;
        let cfg = self.topic_config(org_id, topic).ok()?;
        majority_leader((0..cfg.partitions).map(|p| coordinator.role(org_id, topic, p)))
    }

    /// What a read-only view of one partition may show from this node: its
    /// earliest offset, the offset it reads up to (`peek`'s bound), and whether
    /// a replica answers. Authorized like `partition_stats`, but a node
    /// holding no replica is refused even when nothing is waiting.
    pub fn read_window(
        &self,
        ctx: &BusCallContext,
        topic: &str,
        partition: u32,
    ) -> Result<ReadWindow, BusServiceError> {
        let stats = self.partition_stats(ctx, topic, partition)?;
        let served_by =
            check_readable_role(&self.replication_state(), &ctx.org_id, topic, partition)?;
        let high_watermark = match served_by {
            ReadServedBy::Leader => stats.high_watermark,
            ReadServedBy::Replica => {
                let cfg = self.topic_config(&ctx.org_id, topic)?;
                let part = self.partition_handle(&ctx.org_id, topic, partition, &cfg)?;
                stats.high_watermark.min(part.committed_offset())
            }
        };
        Ok(ReadWindow {
            earliest_offset: stats.earliest_offset,
            high_watermark,
            from_replica: served_by == ReadServedBy::Replica,
        })
    }

    /// Writes the durable "handled" marker of one DLQ record and hands it to
    /// the DLQ partition's replication stream, so its other copies stop
    /// listing it too.
    fn mark_dlq_handled(
        &self,
        ctx: &BusCallContext,
        dlq_topic: &str,
        partition: u32,
        offset: u64,
    ) -> Result<(), BusServiceError> {
        self.discarded
            .mark(&ctx.org_id, dlq_topic, partition, offset, now_ms())?;
        if let Some(coordinator) = self.replication() {
            coordinator.note_dlq_handled(&ctx.org_id, dlq_topic, partition, offset);
        }
        Ok(())
    }

    /// Every offset currently marked discarded (`dlq_discard`) for
    /// `(dlq_topic, partition)`, with anything now behind `earliest_offset`
    /// already lazily pruned (`DiscardStore::discarded_offsets`'s doc). The
    /// dispatch layer's `DlqList`/`peek_topic` wrapper and `dlq_retry_all`
    /// both call this to filter a discarded record out of what they
    /// return/act on - `peek` itself stays pure (no discard-awareness), so
    /// every OTHER caller of `peek` (`MessagesBrowse`, which never reads a
    /// DLQ topic through this path) is unaffected.
    pub fn dlq_discarded_offsets(
        &self,
        ctx: &BusCallContext,
        dlq_topic: &str,
        partition: u32,
    ) -> Result<std::collections::HashSet<u64>, BusServiceError> {
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Consume, dlq_topic)
            .map_err(|_| deny(BusAction::Consume, dlq_topic))?;
        let earliest = self
            .partition_stats(ctx, dlq_topic, partition)
            .map(|s| s.earliest_offset)
            .unwrap_or(0);
        self.handled_offsets(&ctx.org_id, dlq_topic, partition, earliest)
    }

    /// The handled markers of one DLQ partition at or above `earliest`,
    /// after dropping those below it together with the retry producer
    /// identities (`dlq::retry_producer_id`) of the records they named:
    /// retention removed those records, so no retry of them can come again
    /// and their `producer_seq` entries would otherwise stay forever. A
    /// retry landed on one source partition, not known here, so each
    /// partition's entry is removed (a point delete each).
    fn handled_offsets(
        &self,
        org_id: &str,
        dlq_topic: &str,
        partition: u32,
        earliest: u64,
    ) -> Result<std::collections::HashSet<u64>, BusServiceError> {
        let pruned = self
            .discarded
            .prune_below(org_id, dlq_topic, partition, earliest)?;
        if !pruned.is_empty() {
            if let Some(source_topic) = dlq_topic.strip_prefix(dlq::DLQ_TOPIC_PREFIX) {
                let dlq_generation = self.topic_config(org_id, dlq_topic)?.generation;
                let source_partitions = self.topic_config(org_id, source_topic)?.partitions;
                for offset in pruned {
                    let producer_id = dlq::retry_producer_id(dlq_generation, partition, offset);
                    for source_partition in 0..source_partitions {
                        self.producer_seq.remove(
                            org_id,
                            source_topic,
                            source_partition,
                            &producer_id,
                        )?;
                    }
                }
            }
        }
        self.discarded
            .discarded_offsets(org_id, dlq_topic, partition, earliest)
    }

    // ---- Group administration (PLAN §8.2 `bus.group.pause`) --------------

    /// `group`'s `bus_groups` row on `topic`, or `GroupNotFound`.
    fn require_group_row(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
    ) -> Result<crate::db::repository::DbBusGroup, BusServiceError> {
        crate::db::repository::bus_group_get(&self.local_db, org_id, group, topic)?.ok_or_else(
            || BusServiceError::GroupNotFound {
                group: group.to_string(),
                topic: topic.to_string(),
            },
        )
    }

    /// Sets a group's paused flag (`bus_groups` table) and audits the
    /// change. `ConsumerHandle::fetch` consults it (via `GroupStateCache`,
    /// invalidated right below) and refuses to serve a paused group with
    /// `BusServiceError::GroupPaused`.
    ///
    /// The flag lives in THIS node's `tentabus.db`, and `fetch` runs on each
    /// partition's leader. So the call is refused with `NotLeader` unless
    /// this node leads EVERY partition of the topic - a flag written
    /// anywhere else would be accepted and then ignored by the node actually
    /// serving the group. The row is sent to the replicas
    /// (`note_group_rows_changed`, `ReplOffsets::groups`), so a replica
    /// promoted later keeps the pause; a pause that had not reached it yet
    /// (one coalescing window) is lost with the old leader.
    ///
    /// Only an existing group (a `bus_groups` row, written when a consumer
    /// opens a session) can be paused or resumed, else `GroupNotFound`.
    fn set_group_paused(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
        paused: bool,
    ) -> Result<(), BusServiceError> {
        validate_group_name(group)?;
        // `check_instance` here (not duplicated in `pause_group`/
        // `resume_group`) covers both public wrappers.
        self.check_instance(ctx)?;
        topics::validate_org_id(&ctx.org_id)?;
        self.authorizer
            .authorize(ctx, BusAction::Admin, topic)
            .map_err(|_| deny(BusAction::Admin, topic))?;
        let cfg = self.topic_config(&ctx.org_id, topic)?;
        let replication = self.replication_state();
        for partition in 0..cfg.partitions {
            check_leader_role(&replication, &ctx.org_id, topic, partition)?;
        }
        let row = self.require_group_row(&ctx.org_id, group, topic)?;
        crate::db::repository::bus_group_upsert(
            &self.local_db,
            &crate::db::repository::DbBusGroup {
                paused,
                updated_at_ms: now_ms(),
                ..row
            },
        )?;
        // Invalidate rather than update-in-place: simpler to reason about
        // (one code path, "next read reloads"), and this is an admin-plane
        // call, not `fetch`'s hot path - the one extra SQLite read on the
        // very next `fetch` is a non-issue.
        self.group_state.invalidate(&ctx.org_id, group, topic);
        if let Some(coordinator) = replication.coordinator() {
            coordinator.note_group_rows_changed(&ctx.org_id, topic);
        }
        let _ = crate::db::repository::log_audit(
            &self.db,
            ctx.audit_actor().as_deref(),
            None,
            "bus.group.pause",
            Some(topic),
            Some(&audit_details(
                &ctx.org_id,
                Some(&format!("group={group} paused={paused}")),
            )),
            None,
            None,
        );
        Ok(())
    }

    /// Deletes one consumer group of `org_id` for good: its `bus_groups` rows,
    /// committed offsets and attempt counters, cached state and lag history.
    /// For a group nobody consumes under any more (a removed bridge route); a
    /// live consumer would simply start again from the earliest offset.
    /// Returns how many `bus_groups` rows went.
    pub fn delete_group(&self, org_id: &str, group: &str) -> Result<usize, BusServiceError> {
        topics::validate_org_id(org_id)?;
        validate_group_name(group)?;
        self.offsets.purge_group(org_id, group)?;
        let rows =
            crate::db::repository::bus_groups_delete_by_org_group(&self.local_db, org_id, group)?;
        self.group_state
            .cache
            .retain(|(o, g, _), _| !(o == org_id && g == group));
        self.offset_resets
            .seqs
            .retain(|(o, g, _, _), _| !(o == org_id && g == group));
        self.lag_trends
            .retain(|(o, g, _), _| !(o == org_id && g == group));
        {
            let _history = self.lag_history_lock.lock();
            if let Err(e) = lag_history::delete_group(&self.local_db, org_id, group) {
                tracing::warn!(group = %group, error = %e, "lag history: delete for group failed");
            }
        }
        Ok(rows)
    }

    /// `(org_id, group_id, updated_at_ms)` of the groups on this node whose id
    /// starts with `prefix` (a literal prefix).
    pub fn group_rows_with_prefix(
        &self,
        prefix: &str,
    ) -> Result<Vec<(String, String, i64)>, BusServiceError> {
        Ok(crate::db::repository::bus_group_rows_with_prefix(
            &self.local_db,
            prefix,
        )?)
    }

    /// `(org_id, group_id)` of the groups on this node whose id starts with
    /// `prefix` (a literal prefix).
    pub fn group_ids_with_prefix(
        &self,
        prefix: &str,
    ) -> Result<Vec<(String, String)>, BusServiceError> {
        Ok(crate::db::repository::bus_group_ids_with_prefix(
            &self.local_db,
            prefix,
        )?)
    }

    pub fn pause_group(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
    ) -> Result<(), BusServiceError> {
        self.set_group_paused(ctx, group, topic, true)
    }

    pub fn resume_group(
        &self,
        ctx: &BusCallContext,
        group: &str,
        topic: &str,
    ) -> Result<(), BusServiceError> {
        self.set_group_paused(ctx, group, topic, false)
    }

    pub fn is_group_paused(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
    ) -> Result<bool, BusServiceError> {
        topics::validate_org_id(org_id)?;
        group_paused(&self.local_db, org_id, group, topic)
    }

    // ---- Retention (PLAN §2.5) --------------------------------------------

    /// `org_id`'s compliance retention floor for bus topics, in
    /// milliseconds - `retention::sweep_partition`'s `min_retention_ms`.
    /// `0` means "no floor": the topic's own `retention_ms` stands alone.
    ///
    /// The floor is the policy's `retention_days`, not its `minimum_days`.
    /// `retention_days` is the term the policy actually promises for the
    /// scope (the same field `events::retention` and `agents::
    /// retention_purge` sweep their own scopes on); `minimum_days` is a
    /// bound on the POLICY - how far an admin may lower `retention_days` -
    /// enforced by the table's own `CHECK(retention_days >= minimum_days)`,
    /// not a second retention term. Reading it as the floor would silently
    /// discard most of the promise (`general_default` is 365 days with
    /// `minimum_days = 0`).
    ///
    /// An unresolvable policy is NOT an error: it is the ordinary case for
    /// the whole fleet until the migration that adds `bus_topic` to
    /// `compliance_retention_policies.scope_kind`'s CHECK lands, so it is
    /// logged at debug rather than warning a sweeper thread's worth of
    /// noise every interval. The fallback is the safe direction anyway -
    /// a floor of `0` leaves each topic's own configured retention
    /// authoritative, exactly what this sweep did before the floor existed;
    /// compliance can only ever RAISE a topic's window, never shorten it.
    fn compliance_retention_floor_ms(&self, org_id: &str) -> i64 {
        let conn = match self.db.read() {
            Ok(conn) => conn,
            Err(e) => {
                tracing::warn!(org_id, error = %e, "bus retention sweep: failed to read the compliance retention floor, sweeping without one");
                return 0;
            }
        };
        match crate::compliance::repository::resolve_retention_policy(
            &conn,
            org_id,
            crate::compliance::models::RetentionScopeKind::BusTopic,
            None,
        ) {
            Ok(policy) => policy.retention_days.max(0).saturating_mul(86_400_000),
            Err(e) => {
                tracing::debug!(org_id, error = %e, "bus retention sweep: no bus_topic retention policy, no compliance floor applied");
                0
            }
        }
    }

    /// System-wide retention sweep (PLAN §2.5):
    /// iterates every org and every one of its topics/partitions itself and
    /// takes no `BusCallContext`/authorization - the ORIGINAL shape of this
    /// method (per-topic, `bus.admin`-gated) put a periodic sweeper thread
    /// in the position of having to forge a synthetic admin actor just to
    /// call it, which is the wrong shape for something that is fundamentally
    /// a system/maintenance operation, not a caller-initiated one. Meant to
    /// be invoked ONLY by `bus::init`'s background sweeper thread (or
    /// directly by an operator tool that already runs with full system
    /// privileges) - never by a per-request caller.
    ///
    /// `min_retention_ms` (the compliance floor `sweep_partition` takes) is
    /// resolved PER ORG from that org's `RetentionScopeKind::BusTopic`
    /// policy - one lookup per org per sweep, not per partition - so a
    /// compliance term always wins when it is longer than the topic's own
    /// `retention_ms`. An org with no such policy sweeps with a floor of
    /// `0`, i.e. on its topics' own configured retention alone; see
    /// `compliance_retention_floor_ms` for why that is both the ordinary
    /// case today and the safe fallback.
    ///
    /// Best-effort: a failure reading one org's topics, or opening/sweeping
    /// one partition, is logged and skipped rather than aborting the whole
    /// sweep - one corrupt row or locked partition must not stop every
    /// other org/topic from being swept.
    pub fn run_retention_sweep(&self) -> RetentionReport {
        let mut report = RetentionReport::default();
        let org_ids = match crate::db::repository::list_all_org_ids(&self.db) {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!(error = %e, "bus retention sweep: failed to list orgs");
                return report;
            }
        };
        let now = now_ms();
        // Partition handles this sweep itself opens (i.e. were NOT already
        // present in `self.partitions` before this call) are closed again
        // once the sweep is done - see the module doc's "PARTITION HANDLE
        // LIFETIME" note. Without this, a periodic system-wide sweep would
        // permanently accumulate one writer thread and one directory flock
        // per partition it ever touched, whether or not anything is
        // actually consuming/producing on it.
        let mut opened_by_this_sweep: Vec<PartitionKey> = Vec::new();
        for org_id in &org_ids {
            // Defense in depth: `bus_topics`' own `org_id` column should
            // always be a value this service itself once wrote via a
            // validated `ctx.org_id`, but a sweep iterates EVERY org in the
            // database, including rows this service never touched (a
            // different subsystem, a hand-edited row) - skip rather than
            // let an invalid value reach `bus_dir.join` deeper in this
            // loop.
            if let Err(e) = topics::validate_org_id(org_id) {
                tracing::warn!(org_id, error = %e, "bus retention sweep: skipping org with an invalid org_id");
                continue;
            }
            let topic_rows = match crate::db::repository::bus_topic_list(
                &self.db,
                &self.instance_id,
                org_id,
            ) {
                Ok(rows) => rows,
                Err(e) => {
                    tracing::warn!(org_id, error = %e, "bus retention sweep: failed to list topics");
                    continue;
                }
            };
            if topic_rows.is_empty() {
                continue;
            }
            report.orgs_swept += 1;
            // Once per org, not once per partition: every topic of an org
            // answers to the same compliance policy, and the lookup is a
            // main-database read the partition loop below has no reason to
            // repeat for each of an org's (up to `MAX_PARTITIONS` x
            // `max_topics`) partitions.
            let compliance_floor_ms = self.compliance_retention_floor_ms(org_id);
            // PLAN §7.1 `max_bytes`: reclaimed bytes have to come back off
            // this org's storage counter, or an org that publishes and
            // expires at a steady rate would drift up to its ceiling and
            // stay there forever. `RetentionOutcome::deleted_bytes` sums the
            // unlinked segments' `SealedSegmentInfo::len` - the same unit
            // `publish` credits (`bus/retention.rs`'s `sweep_partition`), so
            // this subtracts exactly what was added. Accumulated per org and
            // applied once, rather than per partition, so the counter is
            // touched once per sweep instead of once per (topic × partition).
            let mut reclaimed_bytes: u64 = 0;
            for row in topic_rows {
                let topic_name = row.name.clone();
                let cfg = match topics::TopicConfig::try_from(row) {
                    Ok(cfg) => cfg,
                    Err(e) => {
                        tracing::warn!(org_id, topic = %topic_name, error = %e, "bus retention sweep: corrupt topic row");
                        continue;
                    }
                };
                report.topics_swept += 1;
                for p in 0..cfg.partitions {
                    let key = (org_id.clone(), cfg.name.clone(), p);
                    let already_open = self.partitions.contains_key(&key);
                    let part = match self.partition_handle(org_id, &cfg.name, p, &cfg) {
                        Ok(part) => part,
                        Err(e) => {
                            tracing::warn!(org_id, topic = %cfg.name, partition = p, error = %e, "bus retention sweep: failed to open partition");
                            continue;
                        }
                    };
                    if !already_open {
                        opened_by_this_sweep.push(key);
                    }
                    match retention::sweep_partition(
                        &part,
                        cfg.retention_ms,
                        cfg.retention_bytes_per_partition,
                        compliance_floor_ms,
                        now,
                    ) {
                        Ok(outcome) => {
                            if outcome.deleted_segments > 0 {
                                let earliest = part.earliest_offset();
                                if let Err(e) =
                                    self.producer_seq.expire_singles(org_id, &cfg.name, p, earliest)
                                {
                                    tracing::warn!(org_id, topic = %cfg.name, partition = p, error = %e, "bus retention sweep: the marks of removed messages stay until the next sweep");
                                }
                            }
                            report.deleted_segments += outcome.deleted_segments;
                            report.deleted_bytes += outcome.deleted_bytes;
                            reclaimed_bytes = reclaimed_bytes.saturating_add(outcome.deleted_bytes);
                        }
                        Err(e) => {
                            tracing::warn!(org_id, topic = %cfg.name, partition = p, error = %e, "bus retention sweep: sweep_partition failed");
                        }
                    }
                }
            }
            self.sub_org_stored_bytes(org_id, reclaimed_bytes);
        }
        // Close every handle this sweep opened for itself (dropping the
        // last `Partition` clone stops its writer thread and releases its
        // directory flock - see the engine's `Drop for PartitionInner`).
        // A handle that was ALREADY open before this sweep (a live
        // producer/consumer) is left untouched, and so is one that somebody
        // took meanwhile.
        for key in opened_by_this_sweep {
            self.close_if_unused(&key);
        }
        // One summary row per sweep, only when something was actually
        // deleted - never per topic or per segment, so a
        // no-op sweep (the common case on a quiet system) never touches
        // `audit_log` at all.
        if report.deleted_segments > 0 {
            let _ = crate::db::repository::log_audit(
                &self.db,
                None,
                None,
                "bus.retention.sweep",
                None,
                Some(&format!(
                    "orgs={} topics={} deleted_segments={} deleted_bytes={}",
                    report.orgs_swept,
                    report.topics_swept,
                    report.deleted_segments,
                    report.deleted_bytes
                )),
                None,
                None,
            );
        }
        report
    }

    // ---- GDPR/RODO org purge ---------------------------------

    /// Ends everything that runs on `org_id` here, at once: every open reader
    /// and writer of it is refused from now on. What is opened after this is
    /// refused by the status of the organization (`cached_topic`); this reaches
    /// what was opened before it.
    pub(crate) fn block_org(&self, org_id: &str) {
        // Before the handles are detached (see `purged_orgs`).
        self.purged_orgs
            .entry(org_id.to_string())
            .and_modify(|e| *e += 1)
            .or_insert(1);
        self.partitions.retain(|k, v| {
            if k.0 == org_id {
                v.detach();
                false
            } else {
                true
            }
        });
        self.detach_consumer_partitions(org_id, None);
    }

    /// Hard-deletes everything TentaBus holds for `org_id`: in-memory caches
    /// (partition handles, dedup stores, topic config, round-robin
    /// counters), `bus_topics`/`bus_groups` rows, every fjall key under
    /// `_meta` scoped to this org (offsets, delivery attempts, producer
    /// sequences), and finally the org's whole on-disk directory
    /// (`<bus_dir>/<org_id>/`). System API - no `BusCallContext`/
    /// authorization, like `run_retention_sweep`: this is meant to be called
    /// by a hard-delete/compliance-erasure flow that already runs with full
    /// system privileges, not by a per-request caller.
    ///
    /// Called by the erasure of a deleted organization
    /// (`services::org::erasure`) on every node, for every instance installed
    /// there, and safe to repeat: an error means something may be left, and the
    /// erasure runs it again.
    ///
    /// The directory goes last; one that cannot be removed is an error. A missing
    /// one is not (`dir_removed = false`): an organization that never wrote has
    /// none.
    pub fn purge_org(&self, org_id: &str) -> Result<PurgeReport, BusServiceError> {
        // A traversal/reserved org_id must never reach `bus_dir.join` below
        // (`remove_dir_all` on an attacker-chosen path) or collide with the
        // `_meta` directory this service's own fjall keyspaces live under.
        topics::validate_org_id(org_id)?;

        // The bridges of the org go first: their pumps stop (they would read
        // and write the topics removed below), then each bridge is deleted
        // with its key, rights, per-key data-hiding rules and secrets, and
        // this node's local history goes with them - of every bridge that is
        // gone, so one whose row went in an attempt that was cut off here, or
        // with the purge of another node, is not left behind. The `br-` groups,
        // their offsets and the cursor topics follow with the generic removal
        // of groups, offsets and topics further down. This comes BEFORE the
        // `purged_orgs` bump on purpose: a failure here returns an error with
        // nothing else touched, and the purge can simply be run again.
        bridge::supervisor::stop_org(&self.instance_id, org_id);
        let removed = match crate::db::repository::bus_bridges::bus_bridge_delete_by_org(
            &self.db,
            &self.instance_id,
            org_id,
            None,
            None,
        ) {
            Ok(removed) => removed,
            Err(e) => {
                // Nothing was purged: the bridges that are still there run on.
                bridge::supervisor::resume_org(&self.instance_id, org_id);
                return Err(e.into());
            }
        };
        let bridges_deleted = removed.len() as u32;
        #[cfg(test)]
        erasure::test_hooks::reach("org_bridges_deleted", org_id, "");
        bridge::status::forget_deleted(&self.db, &self.instance_id, &self.local_db)?;
        self.leader_since.retain(|k, _| k.0 != org_id);

        // Before any topic data is touched, so a `ConsumerHandle` opened for this
        // org concurrently with (or racing right after) this call is on the
        // conservative side of the race: it either captured the OLD count
        // (and will be refused by its own epoch check on its next
        // `commit`/`seek_to_earliest`) or the NEW one (nothing to refuse,
        // since it was opened after the purge already happened). A live
        // producer or consumer gets a prompt `BusError::PartitionDetached`
        // instead of racing the `remove_dir_all` below for a raw ENOENT.
        self.block_org(org_id);

        let on_disk = topics::org_log_on_disk(&self.bus_dir, org_id);
        // By name: a topic may have its row only, not opened here yet, and
        // another its directory only, deleted with its row a moment ago.
        let mut names = on_disk.topics;
        names.extend(
            crate::db::repository::bus_topic_list(&self.db, &self.instance_id, org_id)?
                .into_iter()
                .map(|t| t.name),
        );
        // Replication ends before the directory goes, and before the incarnation
        // lock is taken: ending a replica waits for its writer, which may be
        // waiting for that lock to open a partition.
        if let Some(coordinator) = self.replication() {
            for name in &names {
                coordinator.forget_topic(org_id, name, u64::MAX);
            }
        }
        let assignments_deleted = crate::db::repository::bus_assignment_delete_by_org(
            &self.db,
            &self.instance_id,
            org_id,
        )? as u32;

        // Held until the directory is gone: every first open of a topic takes it
        // and reads the topic row under it, so none can make a directory behind
        // the removal.
        let _incarnation = self.topic_incarnation_lock.lock();
        crate::db::repository::bus_topics_delete_by_org(&self.db, &self.instance_id, org_id)?;
        // Once more: what was opened between the block above and the lock.
        self.block_org(org_id);
        self.wait_for_commits(org_id);
        self.dedup_stores.retain(|k, _| k.0 != org_id);
        self.topic_config_cache.retain(|k, _| k.0 != org_id);
        self.topic_incarnations.retain(|k, _| k.0 != org_id);
        self.round_robin.retain(|k, _| k.0 != org_id);
        traffic::recorder().remove_org(&self.instance_id, org_id);
        self.group_state.remove_org(org_id);
        self.offset_resets.remove_org(org_id);
        self.audit_windows.remove_org(org_id);
        self.commit_locks.retain(|k, _| k.0 != org_id);
        self.quota.remove_org(org_id);

        // The persisted quota row too (migration v154), not just the
        // in-memory buckets `remove_org` above dropped - otherwise the next
        // restart would replay a purged org's ceiling straight back into the
        // manager.
        crate::db::repository::bus_quota_delete_by_org(&self.db, &self.instance_id, org_id)?;
        let groups_deleted =
            crate::db::repository::bus_groups_delete_by_org(&self.local_db, org_id)? as u32;
        // The history names the org's groups and topics - erased with them.
        {
            let _history = self.lag_history_lock.lock();
            lag_history::delete_org(&self.local_db, org_id)?;
        }
        self.lag_trends.retain(|(org, _, _), _| org != org_id);
        // Review finding #9: the DB rows themselves (admin schema text,
        // `created_by` attribution) used to survive a purge - `bus_field_
        // policies` had the exact same gap (no delete-by-org function
        // existed at all before this fix); both are fixed the same way,
        // next to each other, best-effort like every other row-count in
        // this function (a capture-publish failure inside either call is
        // itself best-effort and already logged, never fatal to the purge).
        let field_policies_deleted = crate::db::repository::bus_field_policy_delete_by_org(
            &self.db,
            &self.instance_id,
            org_id,
        )? as u32;
        let schema_subjects_deleted = crate::db::repository::bus_schema_subject_delete_by_org(
            &self.db,
            &self.instance_id,
            org_id,
        )? as u32;
        // Review finding #4: the in-memory schema caches used to be cleared
        // BEFORE the DB rows above were deleted (next to `topic_config_cache`
        // near the top of this function) - a `publish`/`schema_derived_get`
        // call racing the purge could repopulate `schema_cache`/
        // `derived_schema_cache` from the still-present rows in that window
        // and never see it invalidated again (no later registry write ever
        // follows for a purged org to bump the generation). Clearing both
        // caches AFTER the row deletes, then bumping the generation once
        // more right after, closes that window: any entry a racing reader
        // manages to insert between the row delete and this retain is
        // caught by the retain itself; anything after the retain but before
        // this bump is invalidated by the bump.
        self.schema_cache.retain(|k, _| k.0 != org_id);
        self.schema_failures.retain(|k, _| k.0 != org_id);
        {
            let mut cache = self.derived_schema_cache.lock();
            let stale_keys: Vec<_> = cache
                .iter()
                .filter(|(k, _)| k.0 == org_id)
                .map(|(k, _)| k.clone())
                .collect();
            for key in stale_keys {
                cache.pop(&key);
            }
        }
        schema_registry::bump_generation();
        let offset_keys_deleted = self.offsets.purge_org(org_id)? as u32;
        let producer_seq_keys_deleted = self.producer_seq.purge_org(org_id)? as u32;
        let discarded_keys_deleted = self.discarded.purge_org(org_id)? as u32;

        let dir_removed = match std::fs::remove_dir_all(self.bus_dir.join(org_id)) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                return Err(BusServiceError::PartitionUnavailable {
                    reason: format!(
                        "the log directory of the organization could not be removed: {e}"
                    ),
                })
            }
        };
        // The org's whole log tree is gone, so zero is the exact new total, not
        // an "unknown" this would have to re-measure.
        self.clear_org_stored_bytes(org_id);
        // What the deleted topics left to do on this node is done with the rest.
        crate::db::repository::erasures::topic_erasures_forget(
            &self.db,
            &self.instance_id,
            Some(org_id),
        )?;

        let report = PurgeReport {
            topics_deleted: names
                .iter()
                .filter(|name| !topics::is_internal(name))
                .count() as u32,
            partitions_deleted: on_disk.partitions,
            bytes_deleted: on_disk.bytes,
            groups_deleted,
            offset_keys_deleted,
            producer_seq_keys_deleted,
            discarded_keys_deleted,
            dir_removed,
            assignments_deleted,
            field_policies_deleted,
            schema_subjects_deleted,
            bridges_deleted,
            at_least: on_disk.at_least,
        };
        // Run again after a failure or a restart it finds nothing and says nothing.
        if report == PurgeReport::default() {
            return Ok(report);
        }
        let _ = crate::db::repository::log_audit(
            &self.db,
            None,
            None,
            "bus.org.purged",
            None,
            Some(&audit_details(
                org_id,
                Some(&format!(
                    "topics_deleted={} partitions_deleted={} bytes_deleted={} groups_deleted={} offset_keys_deleted={} producer_seq_keys_deleted={} discarded_keys_deleted={} dir_removed={} assignments_deleted={} field_policies_deleted={} schema_subjects_deleted={} bridges_deleted={}",
                    report.topics_deleted,
                    report.partitions_deleted,
                    report.bytes_deleted,
                    report.groups_deleted,
                    report.offset_keys_deleted,
                    report.producer_seq_keys_deleted,
                    report.discarded_keys_deleted,
                    report.dir_removed,
                    report.assignments_deleted,
                    report.field_policies_deleted,
                    report.schema_subjects_deleted,
                    report.bridges_deleted
                )),
            )),
            None,
            None,
        );
        Ok(report)
    }
}

impl Drop for BusService {
    /// Last-resort flush: a process shutdown that never called
    /// `shutdown` (or an `init`-less `BusService::new` used
    /// directly, as every test does) would otherwise lose whatever
    /// `AuditWindows` was still holding suppressed at exit - the same
    /// "no occurrence is ever permanently lost" guarantee the windowing
    /// scheme promises, just triggered by the service going away instead
    /// of an explicit stop or the periodic timer.
    fn drop(&mut self) {
        self.flush_audit_windows();
    }
}

/// M2 (PLAN-M2 §1e/§2, contract with agent G's `replication/glue.rs`):
/// `BusService` IS the engine-handle/local-store bridge `bus::replication`
/// needs, kept as a separate `impl` block (rather than folded into the main
/// `impl BusService`) so this file's ownership of the trait contract is
/// visually obvious next to the inherent methods it reuses.
impl replication::glue::PartitionProvider for BusService {
    fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Reuses the exact same cached/LRU-tracked handle `publish`/
    /// `open_consumer` open - a replication feeder/follower is not a
    /// separate handle class from a producer/consumer's own (module doc's
    /// PARTITION HANDLE LIFETIME section, extended by M2's LRU: see
    /// `partition_handle`'s doc). Errors are collapsed to `ReplError::
    /// Internal` - `PartitionProvider`'s error surface is deliberately
    /// narrower than `BusServiceError` (mirrors `ReplError`'s own doc), and
    /// none of its current callers (`GlueLeaderFactory`/`GlueFollowerFactory
    /// ::spawn`) branch on WHICH `BusServiceError` variant failed, only on
    /// success vs failure.
    fn partition(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        topic_generation: u64,
    ) -> Result<tentaflow_bus::Partition, ReplError> {
        let mut cfg = self
            .topic_config(org, topic)
            .map_err(|e| ReplError::Internal(e.to_string()))?;
        if cfg.generation != topic_generation {
            // A cached config can predate a re-creation this node has since
            // materialized; the row is the reference, so read it again.
            self.invalidate_topic_config_cache(org, topic);
            cfg = self
                .topic_config(org, topic)
                .map_err(|e| ReplError::Internal(e.to_string()))?;
        }
        if cfg.generation != topic_generation {
            return Err(ReplError::Internal(format!(
                "placement of topic '{topic}' names incarnation {topic_generation}, \
                 the topic row here is incarnation {}",
                cfg.generation
            )));
        }
        self.partition_handle(org, topic, partition, &cfg)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }

    fn partition_dir(&self, org: &str, topic: &str, partition: u32) -> Option<std::path::PathBuf> {
        Some(topics::partition_dir(&self.bus_dir, org, topic, partition))
    }

    /// The SAME fjall-backed stores `publish`/`ConsumerHandle::commit`/
    /// `note_delivery_failure` already use - a follower stream applying
    /// `ReplOffsets`/a `Batch.producer` mark writes into the exact keyspace
    /// a local consumer/producer on THIS node would, so a promotion from
    /// follower to leader sees continuous state, not a second copy.
    fn follower_stores(&self) -> replication::follower::FollowerStores {
        replication::follower::FollowerStores {
            offsets: Arc::clone(&self.offsets),
            discarded: Arc::clone(&self.discarded),
            producer_seq: Arc::clone(&self.producer_seq),
            groups: Some(Arc::new(GroupRowApplier {
                db: self.local_db.clone(),
                group_state: Arc::clone(&self.group_state),
            })),
        }
    }

    fn group_rows(&self, org: &str, topic: &str) -> Vec<replication::frames::ReplGroup> {
        match crate::db::repository::bus_group_list(&self.local_db, org) {
            Ok(rows) => rows
                .into_iter()
                .filter(|row| row.topic == topic)
                .map(|row| replication::frames::ReplGroup {
                    group: row.group_id,
                    commit_mode: row.commit_mode,
                    paused: row.paused,
                    created_at_ms: row.created_at_ms,
                    updated_at_ms: row.updated_at_ms,
                })
                .collect(),
            Err(e) => {
                tracing::warn!(topic = %topic, error = %e, "replication: reading the consumer groups failed");
                Vec::new()
            }
        }
    }

    /// K-M2-6 (`ReplBatchHeader.producer`, PLAN-M2 §1b): the mark of the
    /// batch at `base_offset`, when it was appended with a producer identity
    /// by this node as the leader (`publish_routed` notes it from the
    /// partition's writer thread as the offset is assigned). `None` for a
    /// batch without a producer, one older than the last few of the
    /// partition, or one this node did not write itself; a follower then has
    /// no mark for it, which can only cause a repeat after a failover.
    fn producer_mark_for(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        base_offset: u64,
    ) -> Option<replication::frames::ReplProducerMark> {
        self.producer_seq
            .outbound_mark(org, topic, partition, base_offset)
    }

    /// `None` when the topic is unknown to this node - the caller (`Glue
    /// LeaderFactory::spawn`) already falls back to `Acks::Quorum` in that
    /// case (its own doc).
    fn topic_acks(&self, org: &str, topic: &str) -> Option<topics::Acks> {
        self.topic_config(org, topic).ok().map(|cfg| cfg.acks)
    }

    fn topic_write_rule(&self, org: &str, topic: &str) -> Option<topics::WriteRule> {
        self.topic_config(org, topic)
            .ok()
            .map(|cfg| cfg.write_rule())
    }
}

/// Result of one `BusService::purge_org` call (GDPR/RODO).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PurgeReport {
    pub topics_deleted: u32,
    /// Copies of partitions this node had, and the size of their log files.
    pub partitions_deleted: u32,
    pub bytes_deleted: u64,
    pub groups_deleted: u32,
    pub offset_keys_deleted: u32,
    pub producer_seq_keys_deleted: u32,
    pub discarded_keys_deleted: u32,
    pub dir_removed: bool,
    /// M2 (PLAN-M2 §1e): `bus_partition_assignments` rows deleted for this
    /// org. `0` whenever no `ReplicationCoordinator`/assignment store was
    /// ever wired - RF=1's `purge_org` path never had any to delete.
    pub assignments_deleted: u32,
    /// Review finding #9: `bus_field_policies` rows deleted for this org.
    pub field_policies_deleted: u32,
    /// Review finding #9: `bus_schema_subjects` rows deleted for this org
    /// (their `bus_schema_versions` rows cascade with them via FK, so are
    /// not counted separately here).
    pub schema_subjects_deleted: u32,
    /// Bridges to external systems deleted for this org, with their keys,
    /// rights, per-key rules and secrets.
    pub bridges_deleted: u32,
    /// Some of the log could not be read before it was removed: there was more
    /// than the topics, partitions and bytes above say.
    pub at_least: bool,
}

/// Aggregate result of one `run_retention_sweep` call, across every org and
/// topic it touched.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetentionReport {
    pub orgs_swept: u32,
    pub topics_swept: u32,
    pub deleted_segments: u32,
    pub deleted_bytes: u64,
}

// ---- ConsumerHandle (self-sufficient: fetch/commit/lag need no BusService) -

struct ConsumerPartition {
    topic: String,
    partition: u32,
    reader: tentaflow_bus::PartitionReader,
    /// The FULL `Partition` (writer thread + directory flock), not just
    /// `reader`'s shared read-only state - see the module doc's PARTITION
    /// HANDLE LIFETIME section. Never read directly on `fetch`'s hot path
    /// (that goes through `reader`); this field's only job is to be an
    /// `Arc` clone that outlives whatever `BusService::partitions` does
    /// with its own copy of the same key, so a `run_retention_sweep` that
    /// removes that map entry can never stop THIS handle's ability to keep
    /// reading/writing. Also passed to `BusService::register_consumer_partition`
    /// at `open_consumer` time so `delete_topic`/`purge_org` can `detach()`
    /// it even after the map entry is gone.
    handle: tentaflow_bus::Partition,
    /// Fetch position and admin-reset bookkeeping - see `ConsumerCursor`.
    /// Lock order: the group's commit mutex (`commit_locks`) first, when
    /// both are taken.
    cursor: parking_lot::Mutex<ConsumerCursor>,
    /// Snapshot of the topic's environment (PLAN §4.4 Z12) taken at
    /// `open_consumer` time, encoded via `environment_to_u8` - compared
    /// against the handle's `node_environment` on every `fetch`.
    environment: u8,
    /// Set once an `OffsetOutOfRange` gap has been audited for this
    /// partition's current position so a caller polling in a tight
    /// loop against a still-unresolved gap does not write one
    /// `bus.offset.gap` row per `fetch` call. Cleared by
    /// `seek_to_earliest`, since a later gap (a second retention pass) is a
    /// new occurrence worth auditing again.
    gap_audited: AtomicBool,
    /// `TopicConfig::generation` (the topic incarnation) this partition was
    /// opened under - compared by `BusService::consumer_is_current`.
    topic_generation: u64,
    /// `TopicConfig::created_at_ms` of the same incarnation: `evidence` names
    /// the topic by it, as `privacy` does for the messages coming in.
    topic_created_at_ms: i64,
}

pub struct ConsumerHandle {
    /// Shared with `BusService::instance_id` - see that field's doc.
    instance_id: String,
    pub org_id: String,
    pub group: String,
    pub commit_mode: groups::CommitMode,
    partitions: Vec<ConsumerPartition>,
    /// Where the next `fetch` call starts its partition scan, advanced by one
    /// per call so a backlog on one partition cannot starve the others.
    next_start: std::sync::atomic::AtomicUsize,
    offsets: Arc<groups::GroupOffsetStore>,
    /// The shared platform database - audit rows, field policies, topic
    /// config: everything except `bus_groups`. See `BusService::db`.
    db: DbPool,
    /// This instance's own `tentabus.db` - backs the paused-group check
    /// (`GroupStateCache::paused`) in `fetch`. See `BusService::local_db`.
    local_db: DbPool,
    /// kept so `fetch`/`commit` can re-authorize when
    /// `generation` has moved, instead of trusting the snapshot taken at
    /// `open_consumer` for the handle's entire lifetime.
    authorizer: Arc<dyn BusAuthorizer>,
    ctx: BusCallContext,
    /// Last permission-generation this handle successfully authorized
    /// against - see `BusAuthorizer::generation`'s doc.
    generation: AtomicU64,
    /// Shared with `BusService::node_environment_cache` - a node
    /// that changes environment mid-session is visible to every open
    /// handle immediately, not just to new `open_consumer` calls.
    node_environment: Arc<AtomicU8>,
    /// Shared with `BusService::audit_windows`  - so a
    /// `bus.consume.denied` raised here (`revalidate`) is windowed against
    /// the SAME per-(org, kind) counters `BusService::open_consumer`/
    /// `note_delivery_failure` use, not a separate, handle-local count.
    audit_windows: Arc<AuditWindows>,
    /// Shared with `BusService::group_state` - backs `fetch`'s paused-group
    /// check (see `GroupStateCache`'s doc).
    group_state: Arc<GroupStateCache>,
    /// Shared with `BusService::commit_locks` - see that field's doc.
    commit_locks: CommitLocks,
    /// Shared with `BusService::offset_resets` - see `OffsetResets`' doc.
    offset_resets: Arc<OffsetResets>,
    /// `OffsetResets::generation` this handle last applied to every one of
    /// its partitions.
    reset_generation: AtomicU64,
    /// Shared with `BusService::purged_orgs` - see that field's doc.
    purged_orgs: Arc<DashMap<String, u64>>,
    /// This handle's org's purge count at `open_consumer` time - compared
    /// against `purged_orgs`' live value in `commit`/`seek_to_earliest`.
    purge_epoch: u64,
    /// Shared with `BusService::replication` (`Arc::clone` of the SAME
    /// `RwLock`, not a snapshot) - see that field's doc for why. Backs
    /// `fetch`/`commit`'s `role() == Leader` check (PLAN-M2 §1e:
    /// consumption is leader-only in M2).
    replication: Arc<parking_lot::RwLock<ReplicationState>>,
    /// Shared with `BusService::consume_msgs_total` - see that field's doc.
    consume_msgs_total: Arc<AtomicU64>,
    /// Shared with `BusService::field_hash_keys`: `fetch` hashes with it when
    /// a read rule hashes a field.
    field_hash_keys: Arc<field_hash_key::FieldHashKeys>,
    /// Shared with `BusService::binary_projector`: `fetch` re-encodes a record
    /// of a binary topic under the reader's sub-schema with it.
    binary_projector: Arc<binary_projection::BinaryProjector>,
    /// `Some` for a message journal's reader (`open_consumer_journal`).
    journal: Option<JournalRead>,
}

/// Refuses a partition whose topic was deleted under the handle. For a write of
/// an offset, asked under the group's commit mutex: the removal detaches first
/// and then waits that mutex out (`BusService::wait_for_commits`), so no offset
/// of the deleted topic is written behind it.
fn check_attached(cp: &ConsumerPartition) -> Result<(), BusServiceError> {
    if cp.reader.is_detached() {
        return Err(BusServiceError::TopicNotFound {
            name: cp.topic.clone(),
        });
    }
    Ok(())
}

impl ConsumerHandle {
    /// The generation of `topic` this handle was opened on (a topic made again
    /// under the same name starts its offsets over under a new generation).
    pub fn topic_generation(&self, topic: &str) -> Option<u64> {
        self.partitions
            .iter()
            .find(|cp| cp.topic == topic)
            .map(|cp| cp.topic_generation)
    }

    /// Re-authorizes every subscribed topic when `self.authorizer`'s
    /// permission generation has moved since the last successful check
    /// (PLAN §8.1: "cofnięcie uprawnienia działa w granicach jednego
    /// fetcha"). A no-op (single atomic load) on the common path where
    /// nothing has changed.
    fn revalidate(&self) -> Result<(), BusServiceError> {
        let current = self.authorizer.generation();
        if self.generation.load(Ordering::Acquire) == current {
            return Ok(());
        }
        let mut checked: Vec<&str> = Vec::new();
        for cp in &self.partitions {
            let topic = cp.topic.as_str();
            if checked.contains(&topic) {
                continue;
            }
            checked.push(topic);
            if self
                .authorizer
                .authorize_group(&self.ctx, BusAction::Consume, topic, &self.group)
                .is_err()
            {
                write_windowed_audit(
                    &self.db,
                    &self.audit_windows,
                    self.ctx.audit_actor().as_deref(),
                    &self.org_id,
                    "bus.consume.denied",
                    Some(topic),
                    Some(&format!("group={} action=revalidate", self.group)),
                );
                return Err(deny(BusAction::Consume, topic));
            }
        }
        self.generation.store(current, Ordering::Release);
        Ok(())
    }

    /// Fail-closed Z12 environment check - mirrors
    /// `BusService::check_environment` but works off the snapshot each
    /// `ConsumerPartition` captured at `open_consumer` time, since a
    /// `ConsumerHandle` has no `TopicConfig` of its own to re-read.
    fn check_environment(&self, cp: &ConsumerPartition) -> Result<(), BusServiceError> {
        let node_env = self.node_environment.load(Ordering::Acquire);
        if cp.environment != node_env {
            return Err(BusServiceError::EnvironmentMismatch {
                topic_env: environment_from_u8(cp.environment),
                node_env: environment_from_u8(node_env),
            });
        }
        Ok(())
    }

    /// Refuses to proceed if `self.org_id` was `purge_org`'d after this
    /// handle was opened (see `BusService::purged_orgs`'s doc) - guards the
    /// two methods (`commit`, `seek_to_earliest`) that write a durable
    /// fjall offset, which would otherwise silently resurrect a key for an
    /// org GDPR/RODO erasure already removed everywhere else. `fetch` does
    /// not need this: `purge_org` detaches every partition it touches, so
    /// `fetch`'s own engine read already fails fast via `map_engine_error`.
    fn check_not_purged(&self, topic: &str) -> Result<(), BusServiceError> {
        let current = self.purged_orgs.get(&self.org_id).map(|e| *e).unwrap_or(0);
        if current != self.purge_epoch {
            return Err(BusServiceError::TopicNotFound {
                name: topic.to_string(),
            });
        }
        Ok(())
    }

    /// This group's commit mutex (see `BusService::commit_locks`), which
    /// `BusService::reset_offset` also holds while it moves an offset.
    fn commit_lock(&self) -> Arc<parking_lot::Mutex<()>> {
        self.commit_locks
            .entry((self.org_id.clone(), self.group.clone()))
            .or_insert_with(|| Arc::new(parking_lot::Mutex::new(())))
            .clone()
    }

    /// Whether an admin reset happened anywhere since this handle last
    /// applied resets - one atomic load, the no-reset fast path.
    fn resets_pending(&self) -> bool {
        self.reset_generation.load(Ordering::Acquire) != self.offset_resets.generation()
    }

    /// Applies admin offset resets made since this handle last looked:
    /// every partition whose reset seq moved reloads its cursor from the
    /// committed offset (`ConsumerCursor::reload`). The caller holds the
    /// group's commit mutex, so no reset is half-written while this reads.
    fn apply_offset_resets_locked(&self) -> Result<(), BusServiceError> {
        let generation = self.offset_resets.generation();
        if self.reset_generation.load(Ordering::Acquire) == generation {
            return Ok(());
        }
        for cp in &self.partitions {
            let seq = self
                .offset_resets
                .seq(&self.org_id, &self.group, &cp.topic, cp.partition);
            let mut cursor = cp.cursor.lock();
            if seq == cursor.applied_reset {
                continue;
            }
            let committed = self.offsets.committed_offset(
                &self.org_id,
                &self.group,
                &cp.topic,
                cp.partition,
            )?;
            cursor.reload(committed, seq);
            cp.gap_audited.store(false, Ordering::Release);
        }
        self.reset_generation.store(generation, Ordering::Release);
        Ok(())
    }

    /// Moves `cp`'s cursor past the records `fetch` just read from `from`
    /// up to `new_next`. `false` when a reset moved the cursor meanwhile:
    /// those records are then not delivered, and nothing is committed.
    ///
    /// `AtMostOnce` commits here, under the group's commit mutex and after
    /// applying pending resets under it: a reset that lands between reading
    /// the cursor and this commit is seen as a moved cursor, so the commit
    /// never overwrites it.
    fn advance_cursor(
        &self,
        cp: &ConsumerPartition,
        from: u64,
        new_next: u64,
    ) -> Result<bool, BusServiceError> {
        if self.commit_mode != groups::CommitMode::AtMostOnce {
            return Ok(cp.cursor.lock().advance(from, new_next));
        }
        let lock = self.commit_lock();
        let _guard = lock.lock();
        check_attached(cp)?;
        self.apply_offset_resets_locked()?;
        let mut cursor = cp.cursor.lock();
        if cursor.next != from {
            return Ok(false);
        }
        self.offsets.commit(
            &self.org_id,
            &self.group,
            &cp.topic,
            cp.partition,
            new_next,
            now_ms(),
        )?;
        Ok(cursor.advance(from, new_next))
    }

    /// Pull-based fetch (PLAN §5.3.7): polls every subscribed partition up
    /// to `max_bytes` total, starting each call one partition further along
    /// (round-robin ACROSS calls, so a backlog on one partition cannot
    /// starve the rest when a bound ends the scan early), long-polling up to
    /// `max_wait_ms` if nothing is available yet.
    ///
    /// BLOCKING: this calls `PartitionReader::fetch_from_offset`,
    /// which is a synchronous, potentially disk-I/O-bound call, and may
    /// additionally sleep for up to `max_wait_ms` in the long-poll loop
    /// below. A caller on a Tokio (or any async) executor MUST run this
    /// inside `spawn_blocking` - calling it directly from an async fn
    /// blocks that executor thread for the whole wait.
    pub fn fetch(
        &self,
        max_bytes: usize,
        max_wait_ms: u32,
    ) -> Result<FetchedBatch, BusServiceError> {
        self.fetch_up_to(max_bytes, usize::MAX, max_wait_ms)
    }

    /// `fetch` that also returns at most `max_records` records in total
    /// (across all subscribed partitions). The cursor advances only past the
    /// records returned, so the rest is read by the next fetch, and the
    /// engine read stops at about `max_records` instead of `max_bytes`.
    /// Same BLOCKING contract as `fetch`.
    pub fn fetch_up_to(
        &self,
        max_bytes: usize,
        max_records: usize,
        max_wait_ms: u32,
    ) -> Result<FetchedBatch, BusServiceError> {
        self.revalidate()?;
        // M2 (PLAN-M2 §1e): consumption is leader-only. Read once, not per
        // poll iteration below - a coordinator that flips mid-long-poll is
        // no different from one that flips a moment before this call.
        let coordinator = self.replication.read().clone();
        // a paused group must not silently keep returning empty
        // batches forever (indistinguishable from "caught up") - an
        // explicit error lets a poll loop tell the two apart. Checked once
        // per distinct topic, up front, so a paused subscription never
        // touches the engine at all.
        let mut checked_pause: Vec<&str> = Vec::new();
        for cp in &self.partitions {
            let topic = cp.topic.as_str();
            if checked_pause.contains(&topic) {
                continue;
            }
            checked_pause.push(topic);
            if self
                .group_state
                .paused(&self.local_db, &self.org_id, &self.group, topic)?
            {
                return Err(BusServiceError::GroupPaused {
                    group: self.group.clone(),
                    topic: topic.to_string(),
                });
            }
        }
        if self.resets_pending() {
            let lock = self.commit_lock();
            let _guard = lock.lock();
            self.apply_offset_resets_locked()?;
        }
        let deadline = Instant::now() + Duration::from_millis(max_wait_ms as u64);
        let partition_count = self.partitions.len().max(1);
        let start = self.next_start.fetch_add(1, Ordering::Relaxed) % partition_count;
        // The statistics show the work of a read, not its long poll: everything
        // from the end of the first empty pass to the start of the pass that
        // returns is waiting.
        let mut first_pass = true;
        loop {
            let pass_started = Instant::now();
            let mut records = Vec::new();
            let mut payload_sizes: Vec<u32> = Vec::new();
            let mut unconcealed_topics: HashSet<String> = HashSet::new();
            let mut consumed = 0usize;
            for offset in 0..self.partitions.len() {
                let cp = &self.partitions[(start + offset) % partition_count];
                if consumed >= max_bytes || records.len() >= max_records {
                    break;
                }
                let remaining = max_records - records.len();
                self.check_environment(cp)?;
                check_leader_role(&coordinator, &self.org_id, &cp.topic, cp.partition)?;
                let from = cp.cursor.lock().next;
                // Read before the fetch: a fetch returns whole batches, and a
                // record past the watermark is not replicated yet, so it may
                // still be truncated.
                let high_watermark = cp.reader.high_watermark();
                let batches = match cp.reader.fetch_from_offset_limited(
                    from,
                    max_bytes.saturating_sub(consumed),
                    remaining,
                ) {
                    Ok(b) => b,
                    Err(tentaflow_bus::BusError::OffsetOutOfRange {
                        requested,
                        earliest,
                        latest,
                    }) => {
                        // audited once per occurrence, not once per
                        // fetch - `seek_to_earliest` clears the flag so a
                        // LATER gap (another retention pass) is still
                        // reported.
                        if !cp.gap_audited.swap(true, Ordering::AcqRel) {
                            let _ = crate::db::repository::log_audit(
                                &self.db,
                                self.ctx.audit_actor().as_deref(),
                                None,
                                "bus.offset.gap",
                                Some(&cp.topic),
                                Some(&audit_details(
                                    &self.org_id,
                                    Some(&format!(
                                        "group={} partition={} requested={requested} earliest={earliest} latest={latest}",
                                        self.group, cp.partition
                                    )),
                                )),
                                None,
                                None,
                            );
                        }
                        return Err(BusServiceError::OffsetOutOfRange {
                            topic: cp.topic.clone(),
                            partition: cp.partition,
                            requested,
                            earliest,
                            latest,
                        });
                    }
                    Err(other) => return Err(map_engine_error(other, &cp.topic, cp.partition)),
                };
                let (records_before, consumed_before) = (records.len(), consumed);
                let mut new_next = from;
                'batches: for view in &batches {
                    for rv in view.records_from(from) {
                        let rv = rv?;
                        let offset = view.header().base_offset + rv.offset_delta as u64;
                        if offset >= high_watermark {
                            new_next = offset;
                            break 'batches;
                        }
                        if records.len() - records_before == remaining {
                            // Cut inside this batch: the cursor stops at the
                            // first record not returned.
                            new_next = offset;
                            break 'batches;
                        }
                        consumed += rv.payload.len();
                        records.push(FetchedRecordMeta {
                            topic: cp.topic.clone(),
                            partition: cp.partition,
                            offset,
                            timestamp_ms: view.header().base_timestamp_ms + rv.ts_delta_ms as i64,
                            key: rv.key.clone(),
                            // Cheap `Bytes` clones, not a UTF-8 decode +
                            // allocation per header - see
                            // `FetchedRecordMeta::headers`'s doc.
                            headers: rv.headers.iter().cloned().collect(),
                            payload: rv.payload.clone(),
                            schema_id: rv.schema_id,
                        });
                    }
                    new_next = new_next.max(view.header().next_offset());
                }
                if new_next > from && !self.advance_cursor(cp, from, new_next)? {
                    // An admin reset moved this partition while it was
                    // read: those records belong to the old position.
                    records.truncate(records_before);
                    consumed = consumed_before;
                }
            }
            if !records.is_empty() || Instant::now() >= deadline {
                if !records.is_empty() {
                    // M2 (PLAN §8.4): feeds `tentaflow_bus_consume_msgs_total`.
                    self.consume_msgs_total
                        .fetch_add(records.len() as u64, Ordering::Relaxed);
                    // Field policy read projection (SUM/tentabus/POLITYKI-POL.md),
                    // keyed per-record by ITS OWN topic - a single consumer can
                    // subscribe to more than one topic. Resolved once per
                    // distinct topic in this batch, not once per record, since a
                    // batch can hold many records from the same partition. The
                    // topic's `content_type` is only looked up when a policy
                    // actually exists - the common no-policy case pays for the
                    // policy lookup alone.
                    //
                    // A journal reader (`JournalRead`) takes the size first;
                    // in the metadata mode no rule is looked up at all.
                    let journal = self.journal;
                    if journal.is_some() {
                        payload_sizes = records
                            .iter()
                            .map(|r| u32::try_from(r.payload.len()).unwrap_or(u32::MAX))
                            .collect();
                    }
                    let mut projections: std::collections::HashMap<String, Option<ReadProjection>> =
                        std::collections::HashMap::new();
                    // What a topic is as far as its read rule goes. Looked up
                    // for a journal in a content mode only, once per topic.
                    let topic_info = |named: &str| -> Result<ReadTopicInfo, BusServiceError> {
                        Ok(
                            topics::get_topic(&self.db, &self.instance_id, &self.org_id, named)?
                                .map(|cfg| ReadTopicInfo::from(&cfg))
                                .unwrap_or(ReadTopicInfo {
                                    content_type: String::new(),
                                    schema_id: None,
                                }),
                        )
                    };
                    let content_mode = matches!(
                        journal,
                        Some(JournalRead::Content | JournalRead::ContentFull)
                    );
                    let mut binary_topics: std::collections::HashMap<String, bool> =
                        std::collections::HashMap::new();
                    for rec in &mut records {
                        if journal == Some(JournalRead::Metadata) {
                            rec.payload = Bytes::new();
                            rec.headers.retain(|(name, _)| name.starts_with(b"tf."));
                            continue;
                        }
                        if content_mode {
                            let binary = match binary_topics.get(&rec.topic) {
                                Some(binary) => *binary,
                                None => {
                                    let source = rec
                                        .topic
                                        .strip_prefix(dlq::DLQ_TOPIC_PREFIX)
                                        .unwrap_or(&rec.topic);
                                    let info = topic_info(source)?;
                                    let binary = matches!(
                                        field_policies::topic_kind(
                                            &self.db,
                                            &self.instance_id,
                                            &self.org_id,
                                            &info.content_type,
                                            info.schema_id.as_deref(),
                                        )?,
                                        field_policies::TopicKind::Binary { .. }
                                            | field_policies::TopicKind::BinaryUnbound
                                    );
                                    binary_topics.insert(rec.topic.clone(), binary);
                                    binary
                                }
                            };
                            if binary {
                                // Decision 13 (PLAN 3.13): a rule cannot mask
                                // or hash what has no text, so a binary record
                                // leaves only its metadata and its size
                                // (`omitted_binary`), never its payload.
                                rec.payload = Bytes::new();
                                rec.headers.retain(|(name, _)| name.starts_with(b"tf."));
                                continue;
                            }
                        }
                        if !projections.contains_key(&rec.topic) {
                            let resolved = ReadProjection::resolve(
                                &self.db,
                                &self.field_hash_keys,
                                &self.binary_projector,
                                &self.instance_id,
                                &self.org_id,
                                self.ctx.actor_kind,
                                self.ctx.actor.as_deref().unwrap_or(""),
                                &rec.topic,
                                topic_info,
                            )?;
                            if content_mode {
                                // Decision 12: the rule must hide, mask or hash
                                // something, or the route says it stores the
                                // full content (a rule that is changed to
                                // show everything stops the pump).
                                let conceals = match &resolved {
                                    Some(projection) => {
                                        let source = rec
                                            .topic
                                            .strip_prefix(dlq::DLQ_TOPIC_PREFIX)
                                            .unwrap_or(&rec.topic);
                                        let info = topic_info(source)?;
                                        field_policies::conceals_anything(
                                            &self.db,
                                            &self.instance_id,
                                            &self.org_id,
                                            &info.content_type,
                                            info.schema_id.as_deref(),
                                            &projection.policy,
                                        )?
                                    }
                                    None => false,
                                };
                                if !conceals {
                                    if journal == Some(JournalRead::ContentFull) {
                                        unconcealed_topics.insert(rec.topic.clone());
                                    } else if resolved.is_some() {
                                        return Err(BusServiceError::JournalRuleConcealsNothing {
                                            topic: rec.topic.clone(),
                                        });
                                    }
                                }
                            }
                            projections.insert(rec.topic.clone(), resolved);
                        }
                        match projections.get(&rec.topic).unwrap() {
                            Some(projection) => projection.apply(rec),
                            // Content into a journal is never unprojected,
                            // unless the route says it stores the full content.
                            None if journal == Some(JournalRead::Content) => {
                                return Err(BusServiceError::KeyNeedsTopicWideRule {
                                    topic: rec.topic.clone(),
                                    direction: "read",
                                });
                            }
                            None => {}
                        }
                        if content_mode {
                            // The rule projects the payload only: the headers
                            // of the user are never journaled, as in the
                            // metadata mode (only `tf.*` leaves the bus).
                            rec.headers.retain(|(name, _)| name.starts_with(b"tf."));
                        }
                    }
                    if journal.is_some() {
                        // The key leaves the bus as its keyed hash, or not at
                        // all while the organization has no hash key yet.
                        let hash_key = self.field_hash_keys.for_read(&self.org_id);
                        for rec in &mut records {
                            rec.key = match (rec.key.take(), &hash_key) {
                                (Some(key), Some(hash_key)) => {
                                    Some(Bytes::copy_from_slice(&hash_key.hash_bytes(&key)))
                                }
                                _ => None,
                            };
                        }
                    }
                }
                return Ok(FetchedBatch {
                    records,
                    payload_sizes,
                    unconcealed_topics,
                });
            }
            // no notification hook exists on `PartitionReader`/
            // `Partition` to wake this loop when new data lands (the
            // engine's own writer path uses an internal `oneshot` per
            // append, not a broadcast a reader could subscribe to) - a
            // bounded poll sleep is the only option available without
            // engine changes (out of this file's ownership).
            let waiting_since = if first_pass {
                Instant::now()
            } else {
                pass_started
            };
            std::thread::sleep(Duration::from_millis(max_wait_ms.clamp(1, 5) as u64));
            traffic::note_pull_wait(waiting_since.elapsed());
            first_pass = false;
        }
    }

    /// Durably advances the committed offset for each `(topic, partition)`
    /// (PLAN §3.2). Also raises the in-memory fetch cursor to at least the
    /// committed offset, so a caller committing ahead of its last fetch
    /// (batch processing, commit-at-end) never re-fetches already-handled
    /// records.
    ///
    /// every `(topic, partition)` is validated BEFORE any fjall
    /// write - an entry outside this handle's subscription set, an offset
    /// behind what is already committed, or an environment that no longer
    /// matches this node aborts the WHOLE call with nothing persisted,
    /// rather than partially committing the earlier entries in `offsets`
    /// and silently skipping the bad one. Concurrent `commit` calls for the
    /// SAME (org, group) - from two independent handles, or two threads
    /// sharing this one - are serialized on `commit_locks` for exactly
    /// this reason: without it, a second call's validation loop could read
    /// a `committed_offset` that a first call's write loop is
    /// concurrently about to move past, and the two writes could interleave
    /// even though each one individually validated cleanly.
    ///
    /// Admin offset resets (`BusService::reset_offset`): pending resets are
    /// applied first, under the same mutex `reset_offset` writes under, and
    /// an entry that can only acknowledge records fetched BEFORE the latest
    /// reset of its partition is DROPPED - not written, not an error, and
    /// the cursor is not raised by it. Exactly, per partition
    /// (`ConsumerCursor::accepts`):
    /// - an offset below the reset's target is dropped: this handle has
    ///   fetched nothing below it since the reset;
    /// - while the handle replays below the position it had reached before
    ///   the reset, an offset above what it has fetched since the reset is
    ///   dropped (a fetch-ahead batch committed after the move back).
    ///
    /// Everything else is validated and written as usual. Not
    /// distinguishable, hence accepted: a pre-reset acknowledgement at or
    /// below what the handle has already re-fetched, and - once the replay
    /// has passed the pre-reset position - any offset above it.
    pub fn commit(&self, offsets: &[(TopicPartition, u64)]) -> Result<(), BusServiceError> {
        self.commit_with(offsets, CommitStyle::Strict).map(|_| ())
    }

    /// The commit of the REST route of a manual read. Differs from `commit`
    /// in what it tolerates and what it refuses:
    ///
    /// - an offset at or below what the group has committed (a retry after a
    ///   lost reply, a late duplicate) is a no-op, not `OffsetRegression`,
    ///   checked before anything else. An offset the handle's cursor does not
    ///   accept (it acknowledges records fetched before an admin reset) is
    ///   dropped silently too. A reset does NOT fence a commit made later by
    ///   a still-running REST consumer, which can overwrite it: pause the
    ///   group before an offset reset;
    /// - an offset above what a consumer can read (the partition's high
    ///   watermark, the very bound `fetch` stops at) is refused, because a
    ///   commit past the end would skip records written later: with
    ///   `PartitionUnavailable` (retryable) while it lies within the log but
    ///   not yet visible, with `InvalidArgument` beyond the log's end;
    /// - a paused group is refused with `GroupPaused`, as its fetch is.
    ///
    /// All offsets are checked before any is written. Returns the offset the
    /// group stands at afterwards on each partition named, in the order given,
    /// so a caller sees when a commit changed nothing.
    pub fn commit_idempotent(
        &self,
        offsets: &[(TopicPartition, u64)],
    ) -> Result<Vec<(TopicPartition, u64)>, BusServiceError> {
        self.commit_with(offsets, CommitStyle::Idempotent)
    }

    fn commit_with(
        &self,
        offsets: &[(TopicPartition, u64)],
        style: CommitStyle,
    ) -> Result<Vec<(TopicPartition, u64)>, BusServiceError> {
        self.revalidate()?;
        // M2 (PLAN-M2 §1e): consumption is leader-only.
        let coordinator = self.replication.read().clone();
        let lock = self.commit_lock();
        let _guard = lock.lock();
        // Checked UNDER the group's commit mutex, not before acquiring
        // it: `purge_org` bumps `purged_orgs` and only then goes on to
        // detach/delete everything else, so a check taken before the lock
        // could observe the pre-purge epoch and still win the race to
        // write below - the mutex does not protect against `purge_org`
        // itself, but it does guarantee no OTHER `commit` call for this
        // (org, group) can slip a stale epoch read in between this check
        // and the writes further down.
        if let Some((tp, _)) = offsets.first() {
            self.check_not_purged(&tp.topic)?;
        }
        // Under the commit mutex, which `reset_offset` also holds while it
        // writes: no reset can land between this and the writes below.
        self.apply_offset_resets_locked()?;
        let mut accepted = Vec::with_capacity(offsets.len());
        for (tp, offset) in offsets {
            let cp = self
                .partitions
                .iter()
                .find(|p| p.topic == tp.topic && p.partition == tp.partition)
                .ok_or_else(|| BusServiceError::NotSubscribed {
                    topic: tp.topic.clone(),
                    partition: tp.partition,
                })?;
            check_attached(cp)?;
            self.check_environment(cp)?;
            check_leader_role(&coordinator, &self.org_id, &tp.topic, tp.partition)?;
            if style == CommitStyle::Idempotent {
                if self
                    .group_state
                    .paused(&self.local_db, &self.org_id, &self.group, &tp.topic)?
                {
                    return Err(BusServiceError::GroupPaused {
                        group: self.group.clone(),
                        topic: tp.topic.clone(),
                    });
                }
                // A commit at or below what the group already stands at is a
                // no-op whatever the partition's visible end is now (a lower
                // high watermark after a failover must not turn a retry into
                // an error).
                let committed_now = self.offsets.committed_offset(
                    &self.org_id,
                    &self.group,
                    &tp.topic,
                    tp.partition,
                )?;
                if *offset <= committed_now {
                    continue;
                }
                let readable_end = cp.reader.high_watermark();
                if *offset > readable_end {
                    if *offset <= cp.reader.log_end_offset() {
                        // Written here but not yet visible to consumers
                        // (not replicated to enough replicas): passes, so
                        // the caller may repeat the same commit.
                        return Err(BusServiceError::PartitionUnavailable {
                            reason: format!(
                                "offset {offset} of '{}'/{} is not yet readable (high watermark {readable_end})",
                                tp.topic, tp.partition
                            ),
                        });
                    }
                    return Err(BusServiceError::InvalidArgument(format!(
                        "offset {offset} of '{}'/{} is beyond the end of the partition ({})",
                        tp.topic,
                        tp.partition,
                        cp.reader.log_end_offset()
                    )));
                }
            }
            if !cp.cursor.lock().accepts(*offset) {
                tracing::debug!(
                    org_id = %self.org_id, group = %self.group, topic = %tp.topic,
                    partition = tp.partition, offset = *offset,
                    "commit dropped: it acknowledges records fetched before an admin offset reset"
                );
                continue;
            }
            let committed = self.offsets.committed_offset(
                &self.org_id,
                &self.group,
                &tp.topic,
                tp.partition,
            )?;
            if style == CommitStyle::Idempotent && *offset <= committed {
                continue;
            }
            if *offset < committed {
                return Err(BusServiceError::OffsetRegression {
                    topic: tp.topic.clone(),
                    partition: tp.partition,
                    requested: *offset,
                    committed,
                });
            }
            accepted.push((tp, *offset, cp));
        }
        let now = now_ms();
        for (tp, offset, cp) in accepted {
            self.offsets.commit(
                &self.org_id,
                &self.group,
                &tp.topic,
                tp.partition,
                offset,
                now,
            )?;
            // K-M2-5: replicate this offset commit so a failover redelivers
            // at most `ReplOffsets`' coalescing window, never resets. A
            // successful `commit` also means the group has moved past
            // whatever attempts this offset (or the ones behind it) had
            // accrued - `attempts: 0` here matches the local
            // `clear_attempts_in_range` a plain `commit` already performs
            // (see `GroupOffsetStore::commit`'s doc); `note_delivery_
            // failure`'s own call site (below) is the one that reports a
            // NON-zero running count.
            if let Some(coordinator) = coordinator.coordinator() {
                coordinator.note_offset_commit(
                    &self.org_id,
                    &self.group,
                    &tp.topic,
                    tp.partition,
                    offset,
                    0,
                );
            }
            let mut cursor = cp.cursor.lock();
            cursor.next = cursor.next.max(offset);
        }
        if style == CommitStyle::Strict {
            return Ok(Vec::new());
        }
        offsets
            .iter()
            .map(|(tp, _)| {
                let committed = self.offsets.committed_offset(
                    &self.org_id,
                    &self.group,
                    &tp.topic,
                    tp.partition,
                )?;
                Ok((tp.clone(), committed))
            })
            .collect()
    }

    /// The group's durable committed offset on one subscribed partition. For a
    /// caller that commits a position it computed itself and must not ask for
    /// one behind what is stored (a dead letter advances the store on its own).
    pub fn committed_offset(&self, topic: &str, partition: u32) -> Result<u64, BusServiceError> {
        self.offsets
            .committed_offset(&self.org_id, &self.group, topic, partition)
    }

    /// Whether this node still leads every subscribed partition (consumption
    /// and commits are leader-only). For a caller that paused after a fetch and
    /// must not hand the records out when the leadership moved meanwhile.
    pub fn check_leadership(&self) -> Result<(), BusServiceError> {
        let coordinator = self.replication.read().clone();
        for cp in &self.partitions {
            check_leader_role(&coordinator, &self.org_id, &cp.topic, cp.partition)?;
        }
        Ok(())
    }

    /// For a group that has never committed on a subscribed partition, sets
    /// where it starts (`first_offset_of_new_group`) and commits that, so
    /// the first fetch does not begin at the earliest offset of the log. A
    /// partition the group has a commit on is left exactly as it is.
    pub fn start_new_partitions_at(
        &self,
        created_at_ms: Option<i64>,
    ) -> Result<(), BusServiceError> {
        self.revalidate()?;
        let coordinator = self.replication.read().clone();
        // The same lock, leadership check and replication note as a commit: a
        // start that is not replicated would leave followers showing the whole
        // history as lag, and a failover before the first real commit would
        // start the new leader somewhere else.
        let lock = self.commit_lock();
        let _guard = lock.lock();
        for cp in &self.partitions {
            if self
                .offsets
                .has_committed(&self.org_id, &self.group, &cp.topic, cp.partition)?
            {
                continue;
            }
            self.check_not_purged(&cp.topic)?;
            self.check_environment(cp)?;
            check_leader_role(&coordinator, &self.org_id, &cp.topic, cp.partition)?;
            check_attached(cp)?;
            let start = first_offset_of_new_group(
                &cp.reader,
                created_at_ms,
                &self.org_id,
                &cp.topic,
                cp.partition,
                None,
            )?;
            self.offsets.commit(
                &self.org_id,
                &self.group,
                &cp.topic,
                cp.partition,
                start,
                now_ms(),
            )?;
            if let Some(coordinator) = coordinator.coordinator() {
                coordinator.note_offset_commit(
                    &self.org_id,
                    &self.group,
                    &cp.topic,
                    cp.partition,
                    start,
                    0,
                );
            }
            cp.cursor.lock().next = start;
        }
        Ok(())
    }

    /// Deliberate recovery from `OffsetOutOfRange`: jumps the fetch
    /// cursor AND the durable commit forward to `earliest_offset()` for
    /// `(topic, partition)`. This is always a FORWARD move (skipping a gap
    /// retention already created), so it goes through the normal
    /// monotonic-`commit` path - unlike an admin's downward
    /// `BusService::reset_offset`, no extra authorization is needed beyond
    /// what opened this handle. Returns the offset it seeked to.
    pub fn seek_to_earliest(&self, topic: &str, partition: u32) -> Result<u64, BusServiceError> {
        self.revalidate()?;
        self.check_not_purged(topic)?;
        let cp = self
            .partitions
            .iter()
            .find(|p| p.topic == topic && p.partition == partition)
            .ok_or_else(|| BusServiceError::NotSubscribed {
                topic: topic.to_string(),
                partition,
            })?;
        self.check_environment(cp)?;
        // `earliest_offset()` is an infallible read with no "detached"
        // signal of its own (see `PartitionReader::is_detached`'s doc) - a
        // detached partition (topic/org deleted/purged) would otherwise
        // report a stale `0`/last-known value here and this method would
        // happily commit forward against a log that no longer exists,
        // exactly the gap `check_not_purged` above does not cover (that
        // guards the ORG-purge race, not a `delete_topic` whose org was
        // never purged at all).
        let lock = self.commit_lock();
        let _guard = lock.lock();
        check_attached(cp)?;
        let earliest = cp.reader.earliest_offset();
        self.offsets.commit(
            &self.org_id,
            &self.group,
            topic,
            partition,
            earliest,
            now_ms(),
        )?;
        cp.cursor.lock().next = earliest;
        cp.gap_audited.store(false, Ordering::Release);
        Ok(earliest)
    }

    /// `high_watermark - committed_offset` per subscribed partition (PLAN
    /// §3.2), read from the durable commit - not the in-memory fetch
    /// cursor, since an uncommitted fetch is still "lag" from the group's
    /// point of view. Revalidates permission and checks Z12 environment
    /// fencing per partition, same as `fetch`/`commit` - `lag` used to skip
    /// both, so a handle whose permission had already been revoked (or
    /// whose topic environment no longer matches this node) could still be
    /// used to read a topic's lag/high-watermark.
    pub fn lag(&self) -> Result<Vec<(TopicPartition, u64)>, BusServiceError> {
        self.revalidate()?;
        let mut out = Vec::with_capacity(self.partitions.len());
        for cp in &self.partitions {
            self.check_environment(cp)?;
            // Same reasoning as `seek_to_earliest`: `high_watermark()` has
            // no "detached" signal of its own, so a deleted/purged
            // partition would otherwise report a frozen, stale watermark
            // instead of the `TopicNotFound` `fetch` already returns for
            // the same condition.
            check_attached(cp)?;
            let hw = cp.reader.high_watermark();
            let l = self
                .offsets
                .lag(&self.org_id, &self.group, &cp.topic, cp.partition, hw)?;
            out.push((
                TopicPartition {
                    topic: cp.topic.clone(),
                    partition: cp.partition,
                },
                l,
            ));
        }
        Ok(out)
    }
}

// ---- Per-instance registry + free-function API (PLAN §6.1) --------------
//
// plan-app-platform §7 W4 introduced the per-instance `BUS_INSTANCES`
// registry (`init_instance`/`instance`/`stop_instance`/`running_instances`,
// above); W8 finished the migration by deleting the single-instance
// `bus::global()` shim once its last production caller (`dispatch::bus`,
// `addon::host_functions::bus`, `api::bus_rest`, the flow-engine bus nodes
// and `services::metrics_export`) was rewired to resolve a specific
// `BusInstanceId` through the registry instead. `init` is kept only as a
// thin wrapper around `init_instance` (same registry, same idempotency) -
// there is no global/singleton resolution left anywhere in this file.

/// plan-app-platform §7 W4 finding 3: delegates straight to `init_instance`,
/// which is ALREADY idempotent per `cfg.instance_id` (early-returns the
/// existing engine, constructs nothing new) and sets `BUS_SERVICE` itself on
/// every successful call. The earlier version short-circuited on
/// `BUS_SERVICE` being set AT ALL, ignoring `cfg.instance_id` - so a second
/// `init()` call for a genuinely different instance silently returned the
/// FIRST instance's engine, and a call made after `stop_instance` cleared
/// `BUS_SERVICE` (the OnceLock this used to be could never be cleared) kept
/// returning a dead engine forever. Neither is possible now: `init_instance`
/// checks the REAL per-id registry, not this single-slot cell.
pub fn init(cfg: BusInitConfig) -> Result<Arc<BusService>, BusServiceError> {
    init_instance(cfg)
}

/// How often the independent audit-flush timer (`spawn_audit_flush_timer`)
/// wakes up. Deliberately not a `BusInitConfig` field: this is unconditional
/// node infrastructure, not a tunable - an operator who needs windowed
/// audit rows to appear faster should shrink `AUDIT_WINDOW` instead, which
/// controls how long an occurrence can be legitimately suppressed in the
/// first place.
const AUDIT_FLUSH_INTERVAL: Duration = Duration::from_secs(60);

/// Poll granularity for `interruptible_sleep`. plan-app-platform §7 W6:
/// `native_on_disable` calls `BusService::shutdown` and
/// promises the engine's fjall handles (and thus the `_meta` lock file
/// another process - or a re-`native_on_enable` of the SAME instance -
/// needs) become free promptly. Before this constant existed, every
/// background thread below blocked in a single `std::thread::sleep(interval)`
/// and only checked the shutdown flag once that FULL interval elapsed, so
/// the retention sweeper alone (interval up to several minutes, see
/// `native::DEFAULT_RETENTION_INTERVAL`) could keep its `Arc<BusService>`
/// clone - and therefore the last strong reference keeping the fjall
/// `Database` (and its lock file) open - alive for that entire interval
/// after `stop_instance` had already removed the engine from the registry.
/// A disable→enable cycle on the same `bus_dir` would then fail with a
/// fjall "Locked" error for up to that long. Splitting the sleep into short
/// polled chunks bounds shutdown-detection latency to one chunk per thread
/// regardless of the configured interval, without changing the normal-
/// operation tick cadence at all (an interval shorter than one chunk still
/// sleeps for exactly that interval on the first chunk, identically to the
/// old single-`sleep` behavior).
const SHUTDOWN_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Sleeps up to `total`, checking `service.sweeper_shutdown` every
/// `SHUTDOWN_POLL_INTERVAL` instead of blocking for the whole duration in a
/// single `thread::sleep` call. Returns `true` as soon as shutdown is
/// observed (the caller must not run its tick action and should exit its
/// loop), or `false` once the full `total` has elapsed with no shutdown
/// request (the caller should run its normal tick action, exactly as
/// before).
fn interruptible_sleep(service: &BusService, total: Duration) -> bool {
    let mut remaining = total;
    loop {
        let step = remaining.min(SHUTDOWN_POLL_INTERVAL);
        std::thread::sleep(step);
        if service.sweeper_shutdown.load(Ordering::Acquire) {
            return true;
        }
        remaining = remaining.saturating_sub(step);
        if remaining.is_zero() {
            return false;
        }
    }
}

/// Background thread started unconditionally by `bus::init`, independent of
/// the (optional) retention sweeper: periodically flushes any `AuditWindows`
/// buckets that still have a suppressed occurrence pending
/// (`flush_audit_windows`), so a burst of denials that goes quiet mid-window
/// still gets its tail count written even though nothing configured a
/// retention sweep at all. Stops within one `SHUTDOWN_POLL_INTERVAL` tick
/// after `BusService::shutdown` is called (shares that same
/// shutdown flag - one "ask every background thread to stop" signal, not
/// one per thread).
fn spawn_audit_flush_timer(service: Arc<BusService>) {
    std::thread::spawn(move || loop {
        if interruptible_sleep(&service, AUDIT_FLUSH_INTERVAL) {
            break;
        }
        service.flush_audit_windows();
    });
}

/// Background thread started by `init` when `BusInitConfig.retention_interval`
/// is `Some` : on each tick, runs a full
/// `run_retention_sweep` and then flushes any windowed audit buckets that
/// have suppressed occurrences waiting (`flush_audit_windows`) - piggy-backing
/// the audit flush on the same timer rather than running a second thread for
/// it, since both are "occasional system housekeeping", not latency-sensitive.
/// Stops within one `SHUTDOWN_POLL_INTERVAL` tick after
/// `BusService::shutdown` is called.
fn spawn_background_sweeper(service: Arc<BusService>, interval: Duration) {
    std::thread::spawn(move || loop {
        if interruptible_sleep(&service, interval) {
            break;
        }
        let report = service.run_retention_sweep();
        if report.deleted_segments > 0 {
            tracing::info!(
                orgs = report.orgs_swept,
                topics = report.topics_swept,
                deleted_segments = report.deleted_segments,
                deleted_bytes = report.deleted_bytes,
                "bus retention sweep completed"
            );
        }
        service.flush_audit_windows();
    });
}

/// Background thread started by `init_instance`: restores the trend cache
/// from the persisted history, then writes one `lag_history` sampling round
/// every `lag_history::SAMPLE_INTERVAL`. Same shutdown flag as every other
/// engine thread, so `stop_instance` releases its `Arc<BusService>` within
/// one `SHUTDOWN_POLL_INTERVAL`.
fn spawn_lag_history_sampler(service: Arc<BusService>) {
    std::thread::spawn(move || {
        service.refresh_lag_trends();
        loop {
            if interruptible_sleep(&service, lag_history::SAMPLE_INTERVAL) {
                break;
            }
            service.sample_lag_history(now_ms());
        }
    });
}

/// `bus::global()` USED TO LIVE HERE and was deleted in W8.
/// It answered `Some` only when exactly one instance was running, which made
/// it a silent cross-instance hazard: with instances A and B enabled,
/// disabling B made every caller that had asked about B start reading A.
/// Every surface now names the instance it means and resolves it through
/// `instance(&id)` - dispatch (`BusEnvelope.instance_id`), REST
/// (`/v1/bus/instances/{id}/...`), addon host functions (`instance_id` or
/// `sole_enabled_instance`), the flow nodes and reactor (`ConsumeConfig.
/// instance_id`) and metrics (one set of counters per running instance). Do not
/// reintroduce it; if a caller genuinely has no instance in hand, resolve
/// `app_gate::sole_enabled_instance` explicitly so the ambiguous case is an
/// error the caller must handle rather than a silent pick.

/// Module-level convenience wrapper. Resolves the engine from the caller's
/// OWN `ctx.instance_id` - it used to resolve `global()`, which answered
/// from "exactly one instance is running" and so could serve a caller that
/// had named a different instance entirely.
pub fn publish(
    ctx: &BusCallContext,
    topic: &str,
    batch: PublishBatch,
) -> Result<PublishResult, BusServiceError> {
    instance(&ctx.instance_id)
        .ok_or(BusServiceError::NotInitialized)?
        .publish(ctx, topic, batch)
}

/// See `publish`'s doc: resolves `ctx.instance_id`, never `global()`.
pub fn open_consumer(
    ctx: &BusCallContext,
    group: &str,
    topics_in: &[String],
    cfg: ConsumerConfig,
) -> Result<ConsumerHandle, BusServiceError> {
    instance(&ctx.instance_id)
        .ok_or(BusServiceError::NotInitialized)?
        .open_consumer(ctx, group, topics_in, cfg)
}

pub fn fetch(
    h: &ConsumerHandle,
    max_bytes: usize,
    max_wait_ms: u32,
) -> Result<FetchedBatch, BusServiceError> {
    h.fetch(max_bytes, max_wait_ms)
}

pub fn commit(
    h: &ConsumerHandle,
    offsets: &[(TopicPartition, u64)],
) -> Result<(), BusServiceError> {
    h.commit(offsets)
}

pub fn peek(
    ctx: &BusCallContext,
    topic: &str,
    partition: u32,
    from_offset: u64,
    max_records: usize,
    max_bytes: usize,
) -> Result<PeekResult, BusServiceError> {
    instance(&ctx.instance_id)
        .ok_or(BusServiceError::NotInitialized)?
        .peek(ctx, topic, partition, from_offset, max_records, max_bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    mod leader_balance_tests;
    mod leader_return_tests;
    mod privacy_tests;
    mod replica_read_tests;

    struct AllowAllAuthorizer;
    impl BusAuthorizer for AllowAllAuthorizer {
        fn authorize(
            &self,
            _ctx: &BusCallContext,
            _action: BusAction,
            _topic: &str,
        ) -> Result<(), BusServiceError> {
            Ok(())
        }
        fn authorize_group(
            &self,
            _ctx: &BusCallContext,
            _action: BusAction,
            _topic: &str,
            _group: &str,
        ) -> Result<(), BusServiceError> {
            Ok(())
        }
        fn generation(&self) -> u64 {
            0
        }
    }

    struct DenyAllAuthorizer;
    impl BusAuthorizer for DenyAllAuthorizer {
        fn authorize(
            &self,
            _ctx: &BusCallContext,
            action: BusAction,
            topic: &str,
        ) -> Result<(), BusServiceError> {
            Err(deny(action, topic))
        }
        fn authorize_group(
            &self,
            _ctx: &BusCallContext,
            action: BusAction,
            topic: &str,
            _group: &str,
        ) -> Result<(), BusServiceError> {
            Err(deny(action, topic))
        }
        fn generation(&self) -> u64 {
            0
        }
    }

    /// Test double: `allow` and `generation` can each be flipped
    /// mid-session (both `Ordering::SeqCst` for simplicity - tests never
    /// contend on them) so a test can open a `ConsumerHandle` while
    /// permission is granted, then revoke it and observe `fetch`/`commit`
    /// react without ever re-calling `open_consumer`.
    struct FlippableAuthorizer {
        allow: std::sync::atomic::AtomicBool,
        generation: AtomicU64,
    }
    impl FlippableAuthorizer {
        fn new() -> Self {
            Self {
                allow: std::sync::atomic::AtomicBool::new(true),
                generation: AtomicU64::new(1),
            }
        }
        fn revoke(&self) {
            self.allow.store(false, std::sync::atomic::Ordering::SeqCst);
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl BusAuthorizer for FlippableAuthorizer {
        fn authorize(
            &self,
            _ctx: &BusCallContext,
            action: BusAction,
            topic: &str,
        ) -> Result<(), BusServiceError> {
            if self.allow.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(())
            } else {
                Err(deny(action, topic))
            }
        }
        fn authorize_group(
            &self,
            ctx: &BusCallContext,
            action: BusAction,
            topic: &str,
            _group: &str,
        ) -> Result<(), BusServiceError> {
            self.authorize(ctx, action, topic)
        }
        fn generation(&self) -> u64 {
            self.generation.load(Ordering::SeqCst)
        }
    }

    /// Defaults to `test_instance_id()` (defined right below) - every test
    /// in this module that builds exactly ONE `BusService` uses this and
    /// never has to think about `instance_id` at all. Tests that build TWO
    /// services (the per-instance isolation tests, below) use `test_ctx_for`
    /// instead.
    fn test_ctx(org: &str) -> BusCallContext {
        test_ctx_for(test_instance_id(), org)
    }

    fn test_ctx_for(instance_id: BusInstanceId, org: &str) -> BusCallContext {
        test_ctx_as(instance_id, org, "tester")
    }

    /// Full control over BOTH `instance_id` and `actor` - needed to build a
    /// context that names one instance while acting as a user only granted
    /// on ANOTHER, the exact shape `two_instances_same_topic_name_are_
    /// isolated` needs to prove authorization isolation (as opposed to just
    /// instance-mismatch rejection).
    fn test_ctx_as(instance_id: BusInstanceId, org: &str, actor: &str) -> BusCallContext {
        BusCallContext {
            instance_id,
            org_id: org.to_string(),
            actor: Some(actor.to_string()),
            actor_kind: crate::auth::actor::ActorKind::User,
            correlation_id: Some("corr-1".to_string()),
            origin: "test".to_string(),
        }
    }

    /// plan-app-platform §7 W4: the instance id most `BusInitConfig` test
    /// fixtures stamp - a real (non-`LEGACY_SINGLE_INSTANCE`) shape-valid
    /// id, distinct from `two_instances_same_topic_name_are_isolated`'s
    /// SECOND instance (`test_instance_id_b`) so isolation actually has two
    /// different instances to isolate between.
    fn test_instance_id() -> BusInstanceId {
        BusInstanceId::parse("tentabus-00000001").expect("valid test instance id")
    }

    /// A second, distinct instance id - only `two_instances_same_topic_name_
    /// are_isolated` needs this; every other fixture uses `test_instance_id`.
    fn test_instance_id_b() -> BusInstanceId {
        BusInstanceId::parse("tentabus-00000002").expect("valid test instance id")
    }

    /// A fresh per-instance content database (`bus::db`'s schema - today
    /// just `bus_groups`), migrated exactly as `bus::native::open_db` opens
    /// one for a real instance. `:memory:`-backed and `DbPool::from_
    /// connection` (single connection, no read pool) - the same shape
    /// `addon::app_db::open_at` would give a real instance, just without
    /// the file on disk.
    fn test_local_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("open in-memory local db");
        crate::bus::db::migrate(&conn).expect("migrate local db");
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    /// Opens a fresh `BusService` in its own `tempfile::TempDir`, which is
    /// removed when the returned `TempDir` is dropped - callers must keep
    /// it alive (`let (_tmp, svc) = test_service();`) for as long as they
    /// use `svc`, mirroring `producer::tests::temp_db`/`groups::tests::
    /// temp_db`'s shape for the exact same reason (this used to leak a
    /// hand-rolled `std::env::temp_dir()` subdirectory per test run,
    /// forever).
    /// Same shape as `test_service`'s own `TempDir` use, for the handful of
    /// tests that need a bespoke `BusInitConfig` (a non-default
    /// authorizer, a specific `dedup_expected_rate_per_sec`, …) and so
    /// cannot go through `test_service()` itself.
    fn test_bus_dir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("create temp dir");
        let bus_dir = dir.path().join("bus");
        (dir, bus_dir)
    }

    fn test_service() -> (tempfile::TempDir, BusService) {
        test_service_with(Arc::new(AllowAllAuthorizer))
    }

    fn test_service_with(authorizer: Arc<dyn BusAuthorizer>) -> (tempfile::TempDir, BusService) {
        let dir = tempfile::tempdir().expect("create temp dir");
        let bus_dir = dir.path().join("bus");
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let svc = BusService::new(BusInitConfig {
            instance_id: test_instance_id(),
            local_db: test_local_db(),
            bus_dir,
            db,
            authorizer,
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("bus service");
        (dir, svc)
    }

    fn record(payload: &str) -> PublishRecord {
        PublishRecord {
            key: None,
            headers: vec![],
            payload: Bytes::from(payload.to_string()),
            timestamp_ms: now_ms(),
            schema_id: 0,
            seq: None,
        }
    }

    fn record_with_key(payload: &str, key: &str) -> PublishRecord {
        PublishRecord {
            key: Some(Bytes::from(key.to_string())),
            headers: vec![],
            payload: Bytes::from(payload.to_string()),
            timestamp_ms: now_ms(),
            schema_id: 0,
            seq: None,
        }
    }

    #[test]
    fn full_cycle_publish_fetch_commit_lag() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.created",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();

        for i in 0..5 {
            let r = svc
                .publish(
                    &ctx,
                    "orders.created",
                    PublishBatch {
                        partition: None,
                        producer: None,
                        records: vec![record(&format!("order-{i}"))],
                    },
                )
                .unwrap();
            assert_eq!(r.single_partition().unwrap().base_offset, i as u64);
            assert!(!r.duplicate);
        }

        let handle = svc
            .open_consumer(
                &ctx,
                "shipping",
                &["orders.created".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();

        // Lag before any consumption: 5 unread records.
        let lag = handle.lag().unwrap();
        assert_eq!(lag.len(), 1);
        assert_eq!(lag[0].1, 5);

        let batch = handle.fetch(1024 * 1024, 50).unwrap();
        assert_eq!(batch.records.len(), 5);
        assert_eq!(batch.records[0].payload, Bytes::from_static(b"order-0"));
        assert_eq!(batch.records[4].offset, 4);
        // System headers are present (PLAN §2.3).
        assert!(batch.records[0]
            .headers
            .iter()
            .any(|(k, v)| k == "tf.org" && v == "org-1"));

        // Lag is unchanged until commit (fetch alone does not advance it).
        let lag = handle.lag().unwrap();
        assert_eq!(lag[0].1, 5);

        handle
            .commit(&[(
                TopicPartition {
                    topic: "orders.created".to_string(),
                    partition: 0,
                },
                5,
            )])
            .unwrap();

        let lag = handle.lag().unwrap();
        assert_eq!(lag[0].1, 0);

        // A fresh consumer handle in the same group resumes from the commit.
        let handle2 = svc
            .open_consumer(
                &ctx,
                "shipping",
                &["orders.created".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let batch2 = handle2.fetch(1024, 20).unwrap();
        assert!(batch2.records.is_empty());
    }

    /// O-4 (TB-05): on a node with a mesh configured the engines start
    /// before the mesh, and a write served in between landed in the local copy
    /// as if this node were alone - a record no leader wrote, with the
    /// committed offset moved to it. Until the coordinator is installed the
    /// engine appends, reads and commits nothing, and answers like a partition
    /// mid-election - also after a failed mesh start (B1); only a node said to
    /// be a deliberate single node serves alone again.
    #[test]
    fn an_engine_awaiting_its_coordinator_appends_reads_and_commits_nothing() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let topic = "hl7.adt.ack";
        svc.create_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let publish_one = |payload: &str| {
            svc.publish(
                &ctx,
                topic,
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record(payload)],
                },
            )
        };
        publish_one("before").unwrap();
        let handle = svc
            .open_consumer(
                &ctx,
                "relay",
                &[topic.to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let part = svc.local_partition(&ctx, topic, 0).unwrap();
        assert_eq!((part.log_end_offset(), part.committed_offset()), (1, 1));

        svc.await_replication();

        let refused = |result: Result<(), BusServiceError>, what: &str| {
            assert!(
                matches!(
                    result,
                    Err(BusServiceError::NotLeader {
                        leader_node_id: None,
                        ..
                    })
                ),
                "{what} while the coordinator is awaited: {result:?}"
            );
        };
        refused(publish_one("in the window").map(|_| ()), "a publish");
        assert_eq!(
            (part.log_end_offset(), part.committed_offset()),
            (1, 1),
            "the local copy took a write before replication was installed"
        );
        refused(handle.fetch(1024 * 1024, 10).map(|_| ()), "a fetch");
        let first = TopicPartition {
            topic: topic.to_string(),
            partition: 0,
        };
        refused(handle.commit(&[(first, 1)]).map(|_| ()), "a commit");
        refused(
            svc.open_consumer(
                &ctx,
                "relay-2",
                &[topic.to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .map(|_| ()),
            "an open_consumer",
        );
        assert!(!svc.is_partition_leader("org-1", topic, 0));

        // B1: a configured mesh that fails to start is not a single node.
        // The router records the failure and asks for no release
        // (`MeshStateCell::note_start_failed`; a private cell, so the
        // engines of the other tests are not touched), and the engine keeps
        // refusing: a write taken now would sit at an offset the leader
        // fills with another record.
        let mesh = replication::router::MeshStateCell::new();
        assert!(
            !mesh.set_expected(true),
            "a configured mesh releases nothing"
        );
        assert_eq!(mesh.note_start_failed("QUIC bind failed", 1), 1);
        assert_eq!(mesh.note_start_failed("QUIC bind failed", 2), 2);
        assert!(mesh.get().expected(), "a failed mesh is still expected");
        refused(
            publish_one("after a failed mesh start").map(|_| ()),
            "a publish after a failed mesh start",
        );
        assert_eq!(part.log_end_offset(), 1);
        // W2: no topic is created meanwhile - nothing could place it.
        let created = svc.create_topic(
            &ctx,
            "hl7.adt.created-while-waiting",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        );
        assert!(
            matches!(created, Err(BusServiceError::PartitionUnavailable { .. })),
            "a topic created while the coordinator is awaited: {created:?}"
        );
        assert!(topics::get_topic(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "hl7.adt.created-while-waiting"
        )
        .unwrap()
        .is_none());

        // Only a node said to be a deliberate single node serves alone.
        assert!(
            mesh.set_expected(false),
            "a deliberate single node releases"
        );
        svc.release_replication_wait();
        publish_one("alone again").unwrap();
        assert_eq!(part.log_end_offset(), 2);
    }

    #[test]
    fn producer_idempotency_returns_original_offset_on_duplicate() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, "payments.charged", topics::TopicOptions::default())
            .unwrap();

        let identity = producer::ProducerIdentity {
            producer_id: "svc-a".to_string(),
            epoch: 1,
            base_seq: 0,
        };
        let batch = || PublishBatch {
            partition: Some(0),
            producer: Some(identity.clone()),
            records: vec![record("charge-1")],
        };
        let r1 = svc.publish(&ctx, "payments.charged", batch()).unwrap();
        assert!(!r1.duplicate);
        let r2 = svc.publish(&ctx, "payments.charged", batch()).unwrap();
        assert!(r2.duplicate);
        assert_eq!(r2.accepted, 0);
        assert_eq!(
            r2.single_partition().unwrap().base_offset,
            r1.single_partition().unwrap().base_offset
        );

        // Only one record actually landed in the log.
        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["payments.charged".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let fetched = handle.fetch(1024, 20).unwrap();
        assert_eq!(fetched.records.len(), 1);
    }

    // ---- Per-record source streams (PLAN-M5 18.5, variant B) -------------

    fn stream_records(seqs: std::ops::Range<u64>, keyed: bool) -> Vec<PublishRecord> {
        seqs.map(|seq| {
            let payload = format!("r{seq}");
            let mut r = if keyed {
                record_with_key(&payload, &format!("key-{}", seq % 7))
            } else {
                record(&payload)
            };
            r.seq = Some(seq);
            r
        })
        .collect()
    }

    fn stream_batch(epoch: u32, seqs: std::ops::Range<u64>, keyed: bool) -> PublishBatch {
        PublishBatch {
            partition: None,
            producer: Some(producer::ProducerIdentity {
                producer_id: "br:r-1:00ff:0".to_string(),
                epoch,
                base_seq: seqs.start,
            }),
            records: stream_records(seqs, keyed),
        }
    }

    /// Every payload in the topic, partition by partition, in log order.
    fn read_payloads(svc: &BusService, ctx: &BusCallContext, topic: &str) -> Vec<String> {
        let handle = svc
            .open_consumer(
                ctx,
                "stream-reader",
                &[topic.to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let mut out = Vec::new();
        loop {
            let batch = handle.fetch(1024 * 1024, 20).unwrap();
            if batch.records.is_empty() {
                return out;
            }
            out.extend(
                batch
                    .records
                    .iter()
                    .map(|r| String::from_utf8_lossy(&r.payload).into_owned()),
            );
        }
    }

    fn sorted_numbers(payloads: &[String]) -> Vec<u64> {
        let mut numbers: Vec<u64> = payloads
            .iter()
            .map(|p| p.trim_start_matches('r').parse().unwrap())
            .collect();
        numbers.sort_unstable();
        numbers
    }

    #[test]
    fn a_replayed_overlapping_run_writes_only_the_records_after_the_mark() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();

        let first = svc
            .publish(&ctx, "orders.stream", stream_batch(1, 0..5, false))
            .unwrap();
        assert_eq!((first.accepted, first.deduplicated, first.fenced), (5, 0, 0));

        // The run after a restart starts before the mark and goes past it.
        let overlap = svc
            .publish(&ctx, "orders.stream", stream_batch(1, 3..8, false))
            .unwrap();
        assert_eq!(
            (overlap.accepted, overlap.deduplicated, overlap.duplicate),
            (3, 2, false)
        );

        // A run that is entirely behind the mark writes nothing.
        let replay = svc
            .publish(&ctx, "orders.stream", stream_batch(1, 0..8, false))
            .unwrap();
        assert_eq!(
            (replay.accepted, replay.deduplicated, replay.duplicate),
            (0, 8, true)
        );

        let expected: Vec<String> = (0..8).map(|n| format!("r{n}")).collect();
        assert_eq!(read_payloads(&svc, &ctx, "orders.stream"), expected);
    }

    #[test]
    fn a_replay_across_several_target_partitions_writes_nothing_twice() {
        for keyed in [true, false] {
            let (_tmp, svc) = test_service();
            let ctx = test_ctx("org-1");
            svc.create_topic(
                &ctx,
                "orders.stream",
                topics::TopicOptions {
                    partitions: Some(3),
                    ..Default::default()
                },
            )
            .unwrap();

            let first = svc
                .publish(&ctx, "orders.stream", stream_batch(1, 0..30, keyed))
                .unwrap();
            assert_eq!(first.accepted, 30);
            assert!(first.partitions.len() > 1, "keyed={keyed}: spread out");

            // The restart reads from a cursor that is behind the writes.
            let replay = svc
                .publish(&ctx, "orders.stream", stream_batch(1, 12..45, keyed))
                .unwrap();
            assert_eq!(
                (replay.accepted, replay.deduplicated),
                (15, 18),
                "keyed={keyed}"
            );

            let stored = read_payloads(&svc, &ctx, "orders.stream");
            assert_eq!(
                sorted_numbers(&stored),
                (0..45).collect::<Vec<u64>>(),
                "keyed={keyed}: every record exactly once"
            );
        }
    }

    /// The groups of a call are written one after the other. A group that
    /// fails leaves the earlier ones written and marked; the repeat of the
    /// whole call writes only the groups that are missing.
    #[test]
    fn a_call_that_failed_between_two_partitions_is_completed_by_its_repeat() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(3),
                ..Default::default()
            },
        )
        .unwrap();
        let coord = FakeCoordinator::leader(1);
        coord.set_partition_role(
            1,
            PartitionRole::Follower {
                leader_node_id: "node-b".to_string(),
                epoch: 1,
            },
        );
        svc.set_replication(coord.clone());
        for partition in [0, 2] {
            open_leader_writes(&svc, &ctx, "orders.stream", partition);
        }

        let failed = svc.publish(&ctx, "orders.stream", stream_batch(1, 0..30, false));
        assert!(failed.is_err(), "partition 1 cannot be written here");
        let hw = svc
            .partition_stats(&ctx, "orders.stream", 0)
            .unwrap()
            .high_watermark;
        assert_eq!(hw, 10, "only partition 0 was written");

        coord.set_partition_role(1, PartitionRole::Leader { epoch: 1 });
        open_leader_writes(&svc, &ctx, "orders.stream", 1);
        let repeat = svc
            .publish(&ctx, "orders.stream", stream_batch(1, 0..30, false))
            .unwrap();
        assert_eq!((repeat.accepted, repeat.deduplicated), (20, 10));
        assert_eq!(
            sorted_numbers(&read_payloads(&svc, &ctx, "orders.stream")),
            (0..30).collect::<Vec<u64>>()
        );
    }

    /// Numbers that do not rise within one call are a source that went back
    /// without a new epoch: the records are dropped and counted.
    #[test]
    fn records_whose_numbers_do_not_rise_within_a_call_are_dropped_and_counted() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let mut batch = stream_batch(1, 0..4, false);
        batch.records.extend(stream_records(2..6, false));
        let result = svc.publish(&ctx, "orders.stream", batch).unwrap();
        assert_eq!((result.accepted, result.deduplicated), (6, 2));
        assert_eq!(svc.stream_seq_regressions_total(), 2);
        assert_eq!(
            sorted_numbers(&read_payloads(&svc, &ctx, "orders.stream")),
            (0..6).collect::<Vec<u64>>()
        );
    }

    /// A route whose cursor was lost and made again starts above the epoch
    /// its marks have, or what it writes would be fenced.
    #[test]
    fn the_epoch_of_a_routes_marks_is_found_by_its_producer_prefix() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(&ctx, "orders.stream", stream_batch(3, 0..2, false))
            .unwrap();
        assert_eq!(svc.stream_mark_epoch("org-1", "orders.stream", "r-1").unwrap(), 3);
        assert_eq!(svc.stream_mark_epoch("org-1", "orders.stream", "r-2").unwrap(), 0);
    }

    #[test]
    fn a_stream_that_is_moved_to_a_newer_epoch_passes_and_the_old_epoch_is_fenced() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(&ctx, "orders.stream", stream_batch(1, 0..5, false))
            .unwrap();

        // A rewind to the start under epoch + 1 is Fresh: it is meant to be
        // written again.
        let rewound = svc
            .publish(&ctx, "orders.stream", stream_batch(2, 0..5, false))
            .unwrap();
        assert_eq!((rewound.accepted, rewound.fenced), (5, 0));

        // The writer of the old position is late: dropped, not an error, and
        // not a dead letter.
        let late = svc
            .publish(&ctx, "orders.stream", stream_batch(1, 5..9, false))
            .unwrap();
        assert_eq!((late.accepted, late.fenced, late.duplicate), (0, 4, false));
        assert!(late.partitions.is_empty());

        // The new epoch goes on from its own mark.
        let next = svc
            .publish(&ctx, "orders.stream", stream_batch(2, 3..8, false))
            .unwrap();
        assert_eq!((next.accepted, next.deduplicated, next.fenced), (3, 2, 0));

        assert_eq!(read_payloads(&svc, &ctx, "orders.stream").len(), 5 + 5 + 3);
    }

    /// A leader writes a stream; the mark its replication feeder ships for
    /// each batch (`producer_mark_for`) is what a follower stores. After the
    /// follower takes over, a replay of the source writes nothing twice.
    #[test]
    fn a_follower_that_took_over_skips_what_the_old_leader_wrote() {
        let (_old_tmp, old) = test_service();
        let (_new_tmp, new) = test_service();
        let ctx = test_ctx("org-1");
        for svc in [&old, &new] {
            svc.create_topic(
                &ctx,
                "orders.stream",
                topics::TopicOptions {
                    partitions: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        old.set_replication(FakeCoordinator::leader(1));
        open_leader_writes(&old, &ctx, "orders.stream", 0);

        old.publish(&ctx, "orders.stream", stream_batch(1, 0..5, false))
            .unwrap();
        old.publish(&ctx, "orders.stream", stream_batch(1, 5..9, false))
            .unwrap();

        // What the feeder reads per batch, and the follower applies as in
        // `run_follower_stream` (`record` keyed by the mark's own numbers).
        for base_offset in [0u64, 5] {
            let mark = replication::glue::PartitionProvider::producer_mark_for(
                &old,
                "org-1",
                "orders.stream",
                0,
                base_offset,
            )
            .expect("the batch has a mark");
            new.producer_seq
                .record(
                    "org-1",
                    "orders.stream",
                    0,
                    &producer::ProducerIdentity {
                        producer_id: mark.producer_id,
                        epoch: mark.epoch,
                        base_seq: mark.base_seq,
                    },
                    mark.base_offset,
                )
                .unwrap();
        }
        assert!(replication::glue::PartitionProvider::producer_mark_for(
            &old,
            "org-1",
            "orders.stream",
            0,
            3
        )
        .is_none());

        let replay = new
            .publish(&ctx, "orders.stream", stream_batch(1, 3..12, false))
            .unwrap();
        assert_eq!((replay.accepted, replay.deduplicated), (3, 6));
        assert_eq!(read_payloads(&new, &ctx, "orders.stream"), ["r9", "r10", "r11"]);
    }

    /// A mark above a log that was cut back is retracted, so a replay writes
    /// the records the cut took away instead of skipping them.
    #[test]
    fn a_retracted_mark_lets_a_replay_write_the_cut_records_again() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(&ctx, "orders.stream", stream_batch(1, 0..3, false))
            .unwrap();
        svc.publish(&ctx, "orders.stream", stream_batch(1, 3..6, false))
            .unwrap();
        // The log is cut back to offset 3: the mark of the second batch goes.
        assert_eq!(svc.producer_seq.retract_to("org-1", "orders.stream", 0, 3).unwrap(), 1);
        let replay = svc
            .publish(&ctx, "orders.stream", stream_batch(1, 0..6, false))
            .unwrap();
        // There is one mark per stream and it pointed at the cut batch, so
        // it is gone: the replay repeats the records below the cut (a
        // repeat) and writes the ones above it (no loss).
        assert_eq!((replay.accepted, replay.deduplicated), (6, 0));
        let payloads = read_payloads(&svc, &ctx, "orders.stream");
        assert!(["r3", "r4", "r5"].iter().all(|r| payloads.contains(&r.to_string())));
    }

    #[test]
    fn two_streams_keep_separate_marks_on_the_same_partition() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.stream",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let mut other = stream_batch(1, 0..3, false);
        other.producer.as_mut().unwrap().producer_id = "br:r-1:00ff:1".to_string();
        svc.publish(&ctx, "orders.stream", stream_batch(1, 0..3, false))
            .unwrap();
        let written = svc.publish(&ctx, "orders.stream", other).unwrap();
        assert_eq!(written.accepted, 3, "another stream's mark does not apply");
    }

    /// Timing of the per-record filter on the publish path, for a bridge's
    /// batch: `cargo test --lib per_record_filter_timing -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing, not a check"]
    fn per_record_filter_timing() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        for topic in ["t.plain", "t.stream", "t.batch"] {
            svc.create_topic(
                &ctx,
                topic,
                topics::TopicOptions {
                    partitions: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        const BATCH: u64 = 256;
        const ROUNDS: u64 = 400;
        let payload = "x".repeat(256);
        let make = |first: u64| -> Vec<PublishRecord> {
            (first..first + BATCH)
                .map(|n| {
                    let mut r = record(&payload);
                    r.seq = Some(n);
                    r
                })
                .collect()
        };
        let time = |label: &str, topic: &str, producer: bool, per_record: bool, pass: u64| {
            let started = Instant::now();
            for round in 0..ROUNDS {
                let first = (pass * ROUNDS + round) * BATCH;
                let mut records = make(first);
                if !per_record {
                    records.iter_mut().for_each(|r| r.seq = None);
                }
                svc.publish(
                    &ctx,
                    topic,
                    PublishBatch {
                        partition: None,
                        producer: producer.then(|| producer::ProducerIdentity {
                            producer_id: "br:r-1:00ff:0".to_string(),
                            epoch: 1,
                            base_seq: first,
                        }),
                        records,
                    },
                )
                .unwrap();
            }
            let secs = started.elapsed().as_secs_f64();
            eprintln!(
                "{label}: {:.0} records/s ({:.1} us per batch of {BATCH})",
                (ROUNDS * BATCH) as f64 / secs,
                secs * 1e6 / ROUNDS as f64
            );
        };
        for pass in 0..3 {
            time("no producer      ", "t.plain", false, false, pass);
            time("per-record filter", "t.stream", true, true, pass);
            time("batch producer   ", "t.batch", true, false, pass);
        }
    }

    #[test]
    fn dlq_after_max_attempts_with_backoff() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "labs.results",
            topics::TopicOptions {
                partitions: Some(1),
                max_delivery_attempts: Some(3),
                retry_backoff_ms: Some(100),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(
            &ctx,
            "labs.results",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("poison-record")],
            },
        )
        .unwrap();

        let fetched_record = FetchedRecordMeta {
            topic: "labs.results".to_string(),
            partition: 0,
            offset: 0,
            timestamp_ms: now_ms(),
            key: None,
            headers: vec![],
            payload: Bytes::from_static(b"poison-record"),
            schema_id: 0,
        };

        let mut last_outcome = None;
        for _ in 0..3 {
            let outcome = svc
                .note_delivery_failure(
                    &ctx,
                    "consumer-group",
                    "labs.results",
                    0,
                    0,
                    &fetched_record,
                    dlq::DlqReason::ConsumerError,
                    "boom",
                )
                .unwrap();
            last_outcome = Some(outcome);
        }
        match last_outcome.unwrap() {
            dlq::DlqOutcome::SentToDlq { attempts } => assert_eq!(attempts, 3),
            other => panic!("expected SentToDlq after 3 attempts, got {other:?}"),
        }

        // The DLQ topic now holds a copy with the error envelope.
        let dlq_handle = svc
            .open_consumer(
                &ctx,
                "dlq-inspector",
                &["__dlq.labs.results".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let dlq_batch = dlq_handle.fetch(1024, 20).unwrap();
        assert_eq!(dlq_batch.records.len(), 1);
        let has_header = |name: &str, value: &str| {
            dlq_batch.records[0]
                .headers
                .iter()
                .any(|(k, v)| k == name && v == value)
        };
        assert!(has_header("dlq.source_topic", "labs.results"));
        assert!(has_header("dlq.attempts", "3"));
        assert!(has_header("dlq.reason", "consumer_error"));

        // The group's committed offset is past the poison record.
        let consumer_handle = svc
            .open_consumer(
                &ctx,
                "consumer-group",
                &["labs.results".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let lag = consumer_handle.lag().unwrap();
        assert_eq!(lag[0].1, 0);
    }

    #[test]
    fn quota_blocks_publish_when_exceeded() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, "throttled.topic", topics::TopicOptions::default())
            .unwrap();
        svc.quota().set_org_quota(
            "org-1",
            quota::QuotaConfig {
                produce_msgs_per_sec: 1,
                produce_bytes_per_sec: 1024,
                ..Default::default()
            },
        );
        let ok = svc.publish(
            &ctx,
            "throttled.topic",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("first")],
            },
        );
        assert!(ok.is_ok());
        // LOAD-ROBUST REFUSAL, not a wider tolerance: the bucket refills 1
        // token per full second, so the next publish is refused whenever
        // less than one second has passed since the accepted one - but a
        // scheduler stall longer than that legitimately refills a token,
        // and an unconditional "second publish must fail" assert turned
        // this test into a load flake (measured 386/2 vs 387/1 splits on a
        // loaded host). The property is never relaxed: EVERY accepted
        // publish must be justified by a measured >=1 s gap since the
        // previous accepted one (the refill math it exploits), and the
        // loop keeps publishing until the refusal appears, which it must
        // unless the host stalls a full second before every single
        // publish.
        let mut last_accepted = std::time::Instant::now();
        let mut refused = false;
        for attempt in 0..4 {
            match svc.publish(
                &ctx,
                "throttled.topic",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record("second")],
                },
            ) {
                Err(BusServiceError::QuotaExceeded { .. }) => {
                    refused = true;
                    break;
                }
                Err(other) => panic!("expected QuotaExceeded, got {other:?}"),
                Ok(_) => {
                    let gap_ms = last_accepted.elapsed().as_millis();
                    assert!(
                        gap_ms >= 1_000,
                        "publish {attempt} accepted only {gap_ms}ms after the previous \
                         accepted one - a 1/s bucket cannot refill that fast"
                    );
                    last_accepted = std::time::Instant::now();
                }
            }
        }
        assert!(
            refused,
            "the 1/s bucket never refused across 4 attempts - each accepted attempt \
             proved a >=1 s gap, so this is a pathologically stalled host, not a \
             quota bug"
        );
    }

    #[test]
    fn permission_denied_authorizer_blocks_publish_and_consume() {
        let (_tmp, bus_dir) = test_bus_dir();
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let svc = BusService::new(BusInitConfig {
            instance_id: test_instance_id(),
            local_db: test_local_db(),
            bus_dir,
            db,
            authorizer: Arc::new(DenyAllAuthorizer),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .unwrap();
        let ctx = test_ctx("org-1");

        // Admin (create_topic).
        let err = svc.create_topic(&ctx, "secret.topic", topics::TopicOptions::default());
        assert!(matches!(err, Err(BusServiceError::PermissionDenied { .. })));

        // Produce: denied before ever touching `bus_topics`/the engine, and
        // audited (PLAN §8.2, "Braki w testach": this test used to only
        // cover `create_topic` despite its name).
        let err = svc.publish(
            &ctx,
            "secret.topic",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("x")],
            },
        );
        assert!(matches!(err, Err(BusServiceError::PermissionDenied { .. })));
        let produce_logs = crate::db::repository::list_audit_logs(
            &svc.db,
            &crate::db::models::AuditLogFilters {
                action: Some("bus.produce.denied".to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .unwrap();
        assert_eq!(produce_logs.len(), 1);

        // Consume (open_consumer): same treatment.
        let err = svc.open_consumer(
            &ctx,
            "some-group",
            &["secret.topic".to_string()],
            ConsumerConfig {
                commit_mode: groups::CommitMode::Explicit,
            },
        );
        assert!(matches!(err, Err(BusServiceError::PermissionDenied { .. })));
        let consume_logs = crate::db::repository::list_audit_logs(
            &svc.db,
            &crate::db::models::AuditLogFilters {
                action: Some("bus.consume.denied".to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .unwrap();
        assert_eq!(consume_logs.len(), 1);
    }

    // ---- commit access control ---------------------------------------

    #[test]
    fn commit_rejects_foreign_topic_partition_and_persists_nothing() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.commit-acl",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.create_topic(
            &ctx,
            "labs.other-team",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let handle = svc
            .open_consumer(
                &ctx,
                "billing",
                &["orders.commit-acl".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();

        // `billing` never subscribed to `labs.other-team` - committing
        // against it must be rejected, and must not create an offset entry
        // some future `open_consumer("billing", ["labs.other-team"])`
        // would then read back as real progress.
        let err = handle.commit(&[(
            TopicPartition {
                topic: "labs.other-team".to_string(),
                partition: 0,
            },
            u64::MAX,
        )]);
        assert!(matches!(err, Err(BusServiceError::NotSubscribed { .. })));
        assert_eq!(
            svc.offsets
                .committed_offset("org-1", "billing", "labs.other-team", 0)
                .unwrap(),
            0,
            "the rejected commit must not have been persisted"
        );
    }

    // ---- permission generation revalidation on fetch/commit ---------

    #[test]
    fn fetch_revalidates_permission_generation_and_denies_after_revoke() {
        let (_tmp, bus_dir) = test_bus_dir();
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let authorizer = Arc::new(FlippableAuthorizer::new());
        let svc = BusService::new(BusInitConfig {
            instance_id: test_instance_id(),
            local_db: test_local_db(),
            bus_dir,
            db,
            authorizer: authorizer.clone(),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .unwrap();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.generation",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(
            &ctx,
            "orders.generation",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("x")],
            },
        )
        .unwrap();
        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["orders.generation".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        // Works while the generation is unchanged.
        assert_eq!(handle.fetch(1024, 20).unwrap().records.len(), 1);

        // Revoke mid-session: no new `open_consumer` call happens, only the
        // authorizer's own state changes.
        authorizer.revoke();
        let err = handle.fetch(1024, 20);
        assert!(matches!(err, Err(BusServiceError::PermissionDenied { .. })));
        let logs = crate::db::repository::list_audit_logs(
            &svc.db,
            &crate::db::models::AuditLogFilters {
                action: Some("bus.consume.denied".to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .unwrap();
        assert_eq!(logs.len(), 1);
    }

    // ---- Z12 environment fencing ---------------------

    #[test]
    fn open_consumer_and_fetch_reject_environment_mismatch() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, "events.env-consume", topics::TopicOptions::default())
            .unwrap();
        svc.publish(
            &ctx,
            "events.env-consume",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("x")],
            },
        )
        .unwrap();

        // Open the handle WHILE environments still match, so `fetch`'s own
        // check gets a real workout below - a handle opened AFTER the
        // mismatch already exists never reaches `ConsumerHandle::
        // check_environment` at all, which is exactly the gap the previous
        // version of this test had (its name promised "and fetch" but only
        // ever exercised `open_consumer`).
        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["events.env-consume".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        assert_eq!(handle.fetch(1024, 20).unwrap().records.len(), 1);

        // Flip the shared node-environment AtomicU8 AFTER the handle was
        // opened: its own per-partition snapshot is now stale relative to
        // what `check_environment` reads live.
        crate::services::environment::set_node_environment(&svc.db, NodeEnvironment::Dev).unwrap();
        svc.invalidate_environment_cache();

        let err = handle.fetch(1024, 20);
        assert!(
            matches!(err, Err(BusServiceError::EnvironmentMismatch { .. })),
            "an ALREADY-OPEN handle must also observe the mismatch on its next fetch, not just a fresh open_consumer call"
        );

        // A brand-new `open_consumer` call is rejected the same way.
        let err = svc.open_consumer(
            &ctx,
            "g2",
            &["events.env-consume".to_string()],
            ConsumerConfig {
                commit_mode: groups::CommitMode::Explicit,
            },
        );
        assert!(matches!(
            err,
            Err(BusServiceError::EnvironmentMismatch { .. })
        ));
    }

    // ---- two-phase dedup ------------------------------------------

    /// Reproduces the retry-poisoning failure: dedup used to `insert`
    /// a key BEFORE the engine append, so a transient append failure
    /// (`Throttled`, I/O, here simulated via a pre-locked partition
    /// directory) left the key marked seen even though the record never
    /// made it into the log - a retry of the SAME unique record was then
    /// rejected as a false-positive duplicate, silently losing it forever.
    #[test]
    fn two_phase_dedup_does_not_poison_store_on_failed_append() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let cfg = topics::create_topic(
            &svc.db,
            svc.instance_id(),
            &ctx.org_id,
            "labs.dedup.failed-append",
            topics::TopicOptions {
                partitions: Some(1),
                idempotency_key: Some("key".to_string()),
                ..Default::default()
            },
            NodeEnvironment::Prod,
            now_ms(),
        )
        .unwrap()
        .0;
        // What `BusService::create_topic` does next - see
        // `org_stored_bytes_is_seeded_from_the_engine_and_debited_in_the_same_unit`.
        write_topic_incarnation(
            &svc.bus_dir,
            &ctx.org_id,
            "labs.dedup.failed-append",
            cfg.generation,
        )
        .unwrap();

        // Partition 0 has never been opened by `svc` yet: pre-lock its
        // directory with an independent `Partition` handle so `svc`'s own
        // `partition_handle` fails with `PartitionLocked` - deterministic
        // because `flock` conflicts even between two fds in the same
        // process (the flock-per-fd mechanism).
        let dir = topics::partition_dir(&svc.bus_dir, &ctx.org_id, "labs.dedup.failed-append", 0);
        let lock_holder = tentaflow_bus::Partition::open(
            &dir,
            tentaflow_bus::RollPolicy::default(),
            tentaflow_bus::Durability::Os,
            8,
        )
        .unwrap();

        let batch = || PublishBatch {
            partition: None,
            producer: None,
            records: vec![record_with_key("payload-1", "unique-key")],
        };
        let err = svc
            .publish(&ctx, "labs.dedup.failed-append", batch())
            .unwrap_err();
        assert!(matches!(err, BusServiceError::Engine(_)));

        drop(lock_holder);

        // Same key, retried after the transient failure: must be accepted
        // as fresh, NOT reported as a duplicate.
        let ok = svc
            .publish(&ctx, "labs.dedup.failed-append", batch())
            .unwrap();
        assert_eq!(ok.accepted, 1);
        assert_eq!(ok.deduplicated, 0);
        assert!(!ok.duplicate);
    }

    // ---- v143: durability class/explicit surfaced in audit details -----

    #[test]
    fn records_without_the_field_of_the_dedup_key_do_not_share_a_key() {
        let mut broken = record("k");
        let key = |r: &PublishRecord| {
            let expr = "payload.id == '' ? 'none' : 'lab-' + payload.id";
            compute_idempotency_dedup_key(expr, r, "labs.results")
        };
        for payload in ["MSH|^~", "\"7\"", "null", "[1]", "{}"] {
            broken.payload = Bytes::from_static(payload.as_bytes());
            assert!(
                matches!(key(&broken), Err(BusServiceError::DedupKeyRequired { .. })),
                "{payload}"
            );
        }
        broken.payload = Bytes::from_static(b"{\"id\":\"7\"}");
        assert_eq!(key(&broken).unwrap(), Bytes::from_static(b"lab-7"));
    }

    #[test]
    fn publish_dedup_layer_requires_key_rejects_duplicate_and_handles_partial_batches() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        topics::create_topic(
            &svc.db,
            svc.instance_id(),
            &ctx.org_id,
            "labs.dedup2",
            topics::TopicOptions {
                partitions: Some(1),
                idempotency_key: Some("key".to_string()),
                ..Default::default()
            },
            NodeEnvironment::Prod,
            now_ms(),
        )
        .unwrap();

        // DedupKeyRequired: a keyless record on a dedup-enabled topic is
        // rejected up front, before anything is appended.
        let err = svc
            .publish(
                &ctx,
                "labs.dedup2",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record("no-key")],
                },
            )
            .unwrap_err();
        assert!(matches!(err, BusServiceError::DedupKeyRequired { .. }));

        // First publish of "k1": fresh, accepted.
        let r1 = svc
            .publish(
                &ctx,
                "labs.dedup2",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record_with_key("v1", "k1")],
                },
            )
            .unwrap();
        assert_eq!(r1.accepted, 1);
        assert_eq!(r1.deduplicated, 0);

        // Retrying the SAME key: fully deduplicated, nothing appended, and
        // no foreign offset is reported (`partitions` is empty
        // rather than borrowing some other record's `log_end_offset`).
        let r2 = svc
            .publish(
                &ctx,
                "labs.dedup2",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record_with_key("v1-retry", "k1")],
                },
            )
            .unwrap();
        assert_eq!(r2.accepted, 0);
        assert_eq!(r2.deduplicated, 1);
        assert!(r2.partitions.is_empty());
        assert!(!r2.duplicate, "layer-2 dedup never sets `duplicate`");

        // Partial dedup PLUS an intra-batch duplicate in one call: "k1" was
        // already seen on a previous call, and "k3" appears twice in THIS
        // SAME batch - it must only be appended once even though the
        // two-phase persistent store has not committed it yet when the
        // second copy is checked.
        let r3 = svc
            .publish(
                &ctx,
                "labs.dedup2",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![
                        record_with_key("v1-again", "k1"),
                        record_with_key("v3-a", "k3"),
                        record_with_key("v3-b", "k3"),
                    ],
                },
            )
            .unwrap();
        assert_eq!(r3.accepted, 1, "only the first 'k3' record lands");
        assert_eq!(r3.deduplicated, 2, "'k1' plus the intra-batch 'k3' repeat");
        assert_eq!(r3.single_partition().unwrap().accepted, 1);
    }

    // ---- a caller cannot forge `tf.*` headers -----------------------

    #[test]
    fn publish_strips_caller_supplied_tf_prefixed_headers() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "events.headers",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let mut r = record("payload");
        r.headers
            .push(("tf.actor".to_string(), Bytes::from_static(b"forged")));
        svc.publish(
            &ctx,
            "events.headers",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![r],
            },
        )
        .unwrap();

        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["events.headers".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let fetched = handle.fetch(1024, 20).unwrap();
        assert_eq!(fetched.records.len(), 1);
        let actor_headers: Vec<_> = fetched.records[0]
            .headers
            .iter()
            .filter(|(k, _)| k == "tf.actor")
            .collect();
        assert_eq!(
            actor_headers.len(),
            1,
            "the caller-supplied 'tf.actor' copy must be stripped, not just appended alongside"
        );
        assert_eq!(actor_headers[0].1, Bytes::from_static(b"tester"));
    }

    // ---- correlation id stamping (TB-02) ----------------------------

    /// Publishes `record` on a fresh one-partition topic under `ctx` and
    /// returns the `tf.correlation_id` values the stored record carries.
    fn stamped_correlation_ids(ctx: &BusCallContext, mut record: PublishRecord) -> Vec<Bytes> {
        let (_tmp, svc) = test_service();
        svc.create_topic(
            ctx,
            "events.corr",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        record.timestamp_ms = 1;
        svc.publish(
            ctx,
            "events.corr",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record],
            },
        )
        .unwrap();
        let handle = svc
            .open_consumer(
                ctx,
                "g1",
                &["events.corr".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let fetched = handle.fetch(1024, 20).unwrap();
        assert_eq!(fetched.records.len(), 1);
        fetched.records[0]
            .headers
            .iter()
            .filter(|(k, _)| k == "tf.correlation_id")
            .map(|(_, v)| v.clone())
            .collect()
    }

    fn with_header(mut r: PublishRecord, name: &str, value: &str) -> PublishRecord {
        r.headers
            .push((name.to_string(), Bytes::from(value.to_string())));
        r
    }

    #[test]
    fn a_forged_tf_correlation_id_is_still_stripped() {
        let mut ctx = test_ctx("org-1");
        ctx.correlation_id = None;
        let r = with_header(record("p"), "tf.correlation_id", "forged");
        assert!(stamped_correlation_ids(&ctx, r).is_empty());

        let mut ctx = test_ctx("org-1");
        ctx.correlation_id = Some("real".to_string());
        let r = with_header(record("p"), "tf.correlation_id", "forged");
        assert_eq!(
            stamped_correlation_ids(&ctx, r),
            vec![Bytes::from_static(b"real")],
            "exactly the broker's own value, never the forged copy beside it"
        );
    }

    // ---- Z12 environment fencing ------------------------------------

    /// `run_retention_sweep` enumerates orgs via `list_all_org_ids`, which
    /// reads the real `organizations` table - the bus test fixtures only
    /// create `bus_topics`/`bus_groups`, so a test exercising the sweep
    /// needs its org_id to actually exist there too.
    fn insert_test_org(db: &DbPool, org_id: &str) {
        db.write()
            .unwrap()
            .execute(
                "INSERT INTO organizations (org_id, name, slug, status, created_at) \
                 VALUES (?1, ?1, ?1, 'active', '2026-01-01T00:00:00Z')",
                rusqlite::params![org_id],
            )
            .unwrap();
    }

    // ---- system-wide retention sweep --------------------

    /// Inserts a `bus_topic` retention policy for `org_id`.
    ///
    /// `compliance_retention_policies.scope_kind` still carries a CHECK
    /// listing only the nine scopes that predate
    /// `RetentionScopeKind::BusTopic`; widening it is a schema migration
    /// this change deliberately does not write. Suspending CHECK
    /// enforcement on the writer connection for this one INSERT lets the
    /// production wiring under test - resolve the org's policy, apply its
    /// term as the sweep's floor - be exercised against a real row now,
    /// and the pragma becomes redundant the day that migration lands.
    fn insert_bus_topic_retention_policy(db: &DbPool, org_id: &str, retention_days: i64) {
        let conn = db.write().unwrap();
        conn.execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        conn.execute(
            "INSERT INTO compliance_retention_policies \
                (retention_policy_id, org_id, slug, name_translations, scope_kind, \
                 category_id, retention_days, minimum_days, action_after_retention, \
                 is_default, is_active) \
             VALUES (?1, ?2, 'bus_topic_default', '{}', 'bus_topic', NULL, ?3, 0, 'delete', 1, 1)",
            rusqlite::params![
                format!("{org_id}:ret-test-bus-topic"),
                org_id,
                retention_days
            ],
        )
        .unwrap();
        conn.execute_batch("PRAGMA ignore_check_constraints = OFF")
            .unwrap();
    }

    /// PLAN §2.5's compliance floor: an org's `RetentionScopeKind::BusTopic`
    /// policy must hold segments the topic's OWN `retention_ms` has already
    /// expired. The second sweep - same segments, policy removed - is what
    /// makes the first assertion mean something: it proves the fixture is
    /// genuinely over-age, so "nothing deleted" can only have come from the
    /// floor.
    #[test]
    fn run_retention_sweep_applies_the_compliance_retention_floor() {
        let (_tmp, svc) = test_service();
        insert_test_org(&svc.db, "org-1");
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "floor.topic",
            topics::TopicOptions {
                partitions: Some(1),
                retention_ms: Some(topics::MIN_RETENTION_MS),
                retention_bytes_per_partition: Some(topics::MAX_RETENTION_BYTES_PER_PARTITION),
                ..Default::default()
            },
        )
        .unwrap();

        // Four sealed segments, backdated two hours: past the topic's own
        // one-hour window, while the byte budget parked at its maximum
        // above can never fire. So AGE alone decides every deletion below,
        // which is the only path the compliance floor takes part in.
        // Backdating rather than sleeping keeps this deterministic -
        // retention reads the segment's mtime, not the write's wall-clock
        // distance from the sweep.
        let dir = topics::partition_dir(&svc.bus_dir, "org-1", "floor.topic", 0);
        {
            let policy = tentaflow_bus::RollPolicy {
                max_batches: 1,
                ..Default::default()
            };
            let part =
                tentaflow_bus::Partition::open(&dir, policy, tentaflow_bus::Durability::Os, 8)
                    .unwrap();
            for _ in 0..5 {
                let mut b = tentaflow_bus::BatchBuilder::new(0, 1);
                b.push(tentaflow_bus::RecordInput::new(
                    Bytes::from(vec![7u8; 256]),
                    now_ms(),
                ))
                .unwrap();
                part.append_batch(b.build().unwrap()).unwrap();
            }
            let sealed = part.sealed_segments();
            assert_eq!(sealed.len(), 4);
            let two_hours_ago =
                std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3_600);
            for seg in &sealed {
                let file = std::fs::File::options()
                    .write(true)
                    .open(&seg.log_path)
                    .unwrap();
                file.set_times(std::fs::FileTimes::new().set_modified(two_hours_ago))
                    .unwrap();
            }
        } // dropped: releases the directory flock before the sweep reopens it.

        insert_bus_topic_retention_policy(&svc.db, "org-1", 365);
        let held = svc.run_retention_sweep();
        assert_eq!(held.topics_swept, 1, "the topic was actually visited");
        assert_eq!(
            held.deleted_segments, 0,
            "a 365-day compliance floor must outrank the topic's own 1-hour retention"
        );
        assert_eq!(held.deleted_bytes, 0);

        svc.db
            .write()
            .unwrap()
            .execute(
                "DELETE FROM compliance_retention_policies \
                 WHERE org_id = ?1 AND scope_kind = 'bus_topic'",
                rusqlite::params!["org-1"],
            )
            .unwrap();
        let swept = svc.run_retention_sweep();
        assert_eq!(
            swept.deleted_segments, 4,
            "with the policy gone the same segments fall to the topic's own window"
        );
    }

    // ---- org_id validation (traversal / reserved names) --------------

    #[test]
    fn purge_org_rejects_invalid_org_id_and_touches_nothing() {
        let (_tmp, svc) = test_service();
        // A traversal org_id must never reach `remove_dir_all`.
        let err = svc.purge_org("../escape").unwrap_err();
        assert!(matches!(err, BusServiceError::InvalidArgument(_)));

        // Neither may the bus directory itself: it holds every organization.
        let other = topics::topic_dir(&svc.bus_dir, "org-2", "orders.new");
        std::fs::create_dir_all(&other).unwrap();
        let err = svc.purge_org(".");
        assert!(other.exists(), "the data of another organization is gone");
        assert!(matches!(err, Err(BusServiceError::InvalidArgument(_))));

        // `_meta` is reserved: it is the real fjall directory this
        // service's own offsets/producer-seq keyspaces live under.
        let err = svc.purge_org("_meta").unwrap_err();
        assert!(matches!(err, BusServiceError::InvalidArgument(_)));
        assert!(
            svc.bus_dir.join("_meta").exists(),
            "the service's own metadata directory must be untouched"
        );
    }

    #[test]
    fn publish_open_consumer_and_create_topic_reject_invalid_org_id() {
        let (_tmp, svc) = test_service();
        let bad_ctx = test_ctx("_meta");

        let err = svc.publish(
            &bad_ctx,
            "any.topic",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("x")],
            },
        );
        assert!(matches!(err, Err(BusServiceError::InvalidArgument(_))));

        let err = svc.open_consumer(
            &bad_ctx,
            "g1",
            &["any.topic".to_string()],
            ConsumerConfig {
                commit_mode: groups::CommitMode::Explicit,
            },
        );
        assert!(matches!(err, Err(BusServiceError::InvalidArgument(_))));

        let err = svc.create_topic(&bad_ctx, "any.topic", topics::TopicOptions::default());
        assert!(matches!(err, Err(BusServiceError::InvalidArgument(_))));
    }

    /// A one-partition topic holding five records and an open Explicit
    /// consumer of group `g1` on it.
    fn reset_fixture(svc: &BusService, ctx: &BusCallContext, topic: &str) -> ConsumerHandle {
        one_partition_topic(svc, ctx, topic);
        for i in 0..5 {
            svc.publish(
                ctx,
                topic,
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record(&format!("r-{i}"))],
                },
            )
            .unwrap();
        }
        svc.open_consumer(
            ctx,
            "g1",
            &[topic.to_string()],
            ConsumerConfig {
                commit_mode: groups::CommitMode::Explicit,
            },
        )
        .unwrap()
    }

    fn tp0(topic: &str) -> TopicPartition {
        TopicPartition {
            topic: topic.to_string(),
            partition: 0,
        }
    }

    #[test]
    fn a_commit_of_records_fetched_before_a_backward_reset_does_not_undo_it() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let handle = reset_fixture(&svc, &ctx, "orders.reset-stale-up");
        assert_eq!(handle.fetch(1 << 20, 0).unwrap().records.len(), 5);

        svc.reset_offset(&ctx, "g1", "orders.reset-stale-up", 0, 0)
            .unwrap();
        handle
            .commit(&[(tp0("orders.reset-stale-up"), 5)])
            .expect("a pre-reset acknowledgement is dropped, not an error");

        assert_eq!(
            svc.offsets
                .committed_offset("org-1", "g1", "orders.reset-stale-up", 0)
                .unwrap(),
            0,
            "the stale commit must not move the group past the reset"
        );
        assert_eq!(
            handle.fetch(1 << 20, 0).unwrap().records.len(),
            5,
            "the dropped commit also reloaded the cursor to the reset place"
        );
    }

    // ---- GDPR/RODO org purge -----------------------------

    #[test]
    fn purge_org_removes_dir_rows_and_fjall_keys_leaving_other_org_intact() {
        let (_tmp, svc) = test_service();
        let ctx_a = test_ctx("org-a");
        let ctx_b = test_ctx("org-b");
        svc.create_topic(
            &ctx_a,
            "orders.created",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.create_topic(
            &ctx_b,
            "orders.created",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(
            &ctx_a,
            "orders.created",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("a")],
            },
        )
        .unwrap();
        svc.publish(
            &ctx_b,
            "orders.created",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("b")],
            },
        )
        .unwrap();
        let handle_a = svc
            .open_consumer(
                &ctx_a,
                "g1",
                &["orders.created".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        handle_a.fetch(1024, 10).unwrap();
        handle_a
            .commit(&[(
                TopicPartition {
                    topic: "orders.created".to_string(),
                    partition: 0,
                },
                1,
            )])
            .unwrap();

        let dir_a = topics::topic_dir(&svc.bus_dir, "org-a", "orders.created");
        assert!(dir_a.exists());

        // Review finding #9: a field policy and a schema subject for BOTH
        // orgs, to assert org-a's are gone and org-b's survive the purge.
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            "org-a",
            "orders.created",
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Read,
            &set_field_set(&["id"]),
            &set_field_set(&[]),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            "org-b",
            "orders.created",
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Read,
            &set_field_set(&["id"]),
            &set_field_set(&[]),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();
        register_schema(&svc, "org-a", "orders", SCHEMA_V1_ID_REQUIRED);
        register_schema(&svc, "org-b", "orders", SCHEMA_V1_ID_REQUIRED);

        let report = svc.purge_org("org-a").unwrap();
        assert_eq!(report.topics_deleted, 1);
        assert_eq!(report.groups_deleted, 1);
        assert!(report.offset_keys_deleted >= 1);
        assert!(report.dir_removed);
        assert_eq!(report.field_policies_deleted, 1);
        assert_eq!(report.schema_subjects_deleted, 1);
        assert!(!dir_a.exists());

        assert!(
            topics::get_topic(&svc.db, svc.instance_id(), "org-a", "orders.created")
                .unwrap()
                .is_none()
        );
        assert!(
            topics::get_topic(&svc.db, svc.instance_id(), "org-b", "orders.created")
                .unwrap()
                .is_some()
        );

        assert!(field_policies::resolve(
            &svc.db,
            svc.instance_id(),
            "org-a",
            "orders.created",
            field_policies::PolicySubject::Actor(crate::auth::actor::ActorKind::User, "anyone"),
            field_policies::Direction::Read,
        )
        .unwrap()
        .is_none());
        assert!(schema_registry::registry::resolve_effective(
            &svc.db,
            svc.instance_id(),
            "org-a",
            "orders"
        )
        .unwrap()
        .is_none());
        assert!(
            field_policies::resolve(
                &svc.db,
                svc.instance_id(),
                "org-b",
                "orders.created",
                field_policies::PolicySubject::Actor(crate::auth::actor::ActorKind::User, "anyone"),
                field_policies::Direction::Read,
            )
            .unwrap()
            .is_some(),
            "org-b's field policy must survive purging org-a"
        );
        assert!(
            schema_registry::registry::resolve_effective(
                &svc.db,
                svc.instance_id(),
                "org-b",
                "orders"
            )
            .unwrap()
            .is_some(),
            "org-b's schema subject must survive purging org-a"
        );

        let err = svc.publish(
            &ctx_a,
            "orders.created",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("x")],
            },
        );
        assert!(matches!(err, Err(BusServiceError::TopicNotFound { .. })));

        // org-b is completely untouched.
        let ok = svc.publish(
            &ctx_b,
            "orders.created",
            PublishBatch {
                partition: None,
                producer: None,
                records: vec![record("still-here")],
            },
        );
        assert!(ok.is_ok());

        let logs = crate::db::repository::list_audit_logs(
            &svc.db,
            &crate::db::models::AuditLogFilters {
                action: Some("bus.org.purged".to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .unwrap();
        assert_eq!(logs.len(), 1);
    }

    // ---- fetch after delete_topic/purge_org must never loop forever -----

    /// `delete_topic` must purge the topic's scope of consumer-group state
    /// (committed offsets, `bus_groups` rows) and producer sequences -
    /// otherwise a `create_topic` of the SAME name inherits a stale
    /// committed offset from the deleted topic's previous incarnation and
    /// silently skips every record the new log's first consumer never
    /// actually saw.
    #[test]
    fn delete_topic_then_create_topic_of_the_same_name_starts_the_group_and_producer_seq_fresh() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders.reincarnated",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        for i in 0..500 {
            svc.publish(
                &ctx,
                "orders.reincarnated",
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![record(&format!("old-{i}"))],
                },
            )
            .unwrap();
        }
        let identity = producer::ProducerIdentity {
            producer_id: "producer-a".to_string(),
            epoch: 1,
            base_seq: 0,
        };
        svc.publish(
            &ctx,
            "orders.reincarnated",
            PublishBatch {
                partition: Some(0),
                producer: Some(identity.clone()),
                records: vec![record("old-producer-batch")],
            },
        )
        .unwrap();

        let handle = svc
            .open_consumer(
                &ctx,
                "workers",
                &["orders.reincarnated".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        handle
            .commit(&[(
                TopicPartition {
                    topic: "orders.reincarnated".to_string(),
                    partition: 0,
                },
                500,
            )])
            .unwrap();
        drop(handle);

        svc.delete_topic(&ctx, "orders.reincarnated", None).unwrap();
        svc.create_topic(
            &ctx,
            "orders.reincarnated",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.publish(
            &ctx,
            "orders.reincarnated",
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![record("new-0")],
            },
        )
        .unwrap();

        // The same group name, reopened on the recreated topic, must start
        // at offset 0 (fresh log) and see the FIRST record of the new
        // incarnation - not silently "caught up" from the deleted topic's
        // stale committed offset of 500.
        let handle = svc
            .open_consumer(
                &ctx,
                "workers",
                &["orders.reincarnated".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let batch = handle.fetch(1024 * 1024, 50).unwrap();
        assert_eq!(
            batch.records.len(),
            1,
            "the group's stale committed offset must not have survived delete_topic"
        );
        assert_eq!(batch.records[0].payload.as_ref(), b"new-0");
        assert_eq!(batch.records[0].offset, 0);

        // The old producer sequence must not report the fresh batch as a
        // `Duplicate` of the deleted topic's previous incarnation.
        let outcome = svc
            .producer_seq
            .check("org-1", "orders.reincarnated", 0, &identity)
            .unwrap();
        assert_eq!(outcome, producer::CheckOutcome::Fresh);
    }

    /// `test_service` with a topic of one partition, `records` published to it and
    /// a consumer of it.
    fn consumed_topic(
        topic: &str,
        records: usize,
    ) -> (tempfile::TempDir, BusService, ConsumerHandle) {
        let (tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, topic, one_partition()).unwrap();
        publish_to_first(&svc, topic, records);
        let consumer = svc
            .open_consumer(
                &ctx,
                "workers",
                &[topic.to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        (tmp, svc, consumer)
    }

    fn one_partition() -> topics::TopicOptions {
        topics::TopicOptions {
            partitions: Some(1),
            ..Default::default()
        }
    }

    fn publish_to_first(svc: &BusService, topic: &str, records: usize) {
        for i in 0..records {
            svc.publish(
                &test_ctx("org-1"),
                topic,
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![record(&format!("{i}"))],
                },
            )
            .unwrap();
        }
    }

    /// Regression (B3): a consumer of a deleted topic holds its partition, and
    /// the writer behind it wrote the epoch, the watermark and the agreement
    /// marker of the deleted log over those of the topic made again.
    #[test]
    fn a_topic_made_again_keeps_its_files_when_a_consumer_of_the_old_one_goes() {
        let topic = "orders.again";
        let (_tmp, svc, consumer) = consumed_topic(topic, 5);
        let ctx = test_ctx("org-1");
        let dir = topics::partition_dir(&svc.bus_dir, "org-1", topic, 0);
        let old = &consumer.partitions[0].handle;
        old.set_leader_epoch(4).unwrap();
        old.store_set_change(b"agreed").unwrap();

        svc.delete_topic(&ctx, topic, None).unwrap();
        svc.create_topic(&ctx, topic, one_partition()).unwrap();
        publish_to_first(&svc, topic, 2);
        let cfg = svc.topic_config("org-1", topic).unwrap();
        let new = svc.partition_handle("org-1", topic, 0, &cfg).unwrap();
        new.flush_meta().unwrap();
        let meta = || std::fs::read(dir.join("partition.meta")).unwrap();
        let before = meta();

        drop(consumer);
        assert_eq!(meta(), before);
        assert_eq!(
            tentaflow_bus::meta::read_set_change(&dir).unwrap(),
            None,
            "the topic made again never had a change of its set"
        );
    }

    /// The sweeper lets go of the partitions it opened, but not of one that
    /// somebody took meanwhile: a delete could not reach that handle, and nobody
    /// else could open the partition while it lives.
    #[test]
    fn a_partition_handle_in_use_stays_where_a_delete_finds_it() {
        let topic = "orders.swept";
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, topic, one_partition()).unwrap();
        let cfg = svc.topic_config("org-1", topic).unwrap();
        let key = ("org-1".to_string(), topic.to_string(), 0);
        let replica = svc.partition_handle("org-1", topic, 0, &cfg).unwrap();

        assert!(!svc.close_if_unused(&key));
        publish_to_first(&svc, topic, 1);
        assert_eq!(replica.log_end_offset(), 1);

        svc.delete_topic(&ctx, topic, None).unwrap();
        assert!(replica.open_reader().is_detached());

        svc.create_topic(&ctx, topic, one_partition()).unwrap();
        publish_to_first(&svc, topic, 1);
        assert!(svc.close_if_unused(&key));
        assert!(svc.partitions.is_empty());
    }

    /// A stop of the engine writes the last watermark itself: a consumer still
    /// open then holds the partition for as long as it likes, and nothing it does
    /// later reaches the files.
    #[test]
    fn a_stopped_engine_leaves_its_watermark_under_an_open_consumer() {
        let topic = "orders.stopped";
        let (_tmp, svc, consumer) = consumed_topic(topic, 3);
        let dir = topics::partition_dir(&svc.bus_dir, "org-1", topic, 0);
        svc.shutdown();
        let meta = tentaflow_bus::meta::read_meta(&dir).unwrap().unwrap();
        assert_eq!(meta.high_watermark, 3);

        std::fs::remove_file(dir.join("partition.meta")).unwrap();
        drop(consumer);
        assert!(!dir.join("partition.meta").exists());
    }

    /// A call that read the topic before its delete and opens a partition after
    /// the data was removed makes no directory nobody would remove, and does not
    /// claim the name back from a topic created again.
    #[test]
    fn a_call_that_read_a_topic_before_its_delete_opens_nothing_after_it() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let options = || topics::TopicOptions {
            partitions: Some(1),
            ..Default::default()
        };
        let publish = |payload: &str| {
            svc.publish(
                &ctx,
                "orders.created",
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![record(payload)],
                },
            )
        };
        let generation = || {
            topics::get_topic(&svc.db, svc.instance_id(), "org-1", "orders.created")
                .unwrap()
                .unwrap()
                .generation
        };
        svc.create_topic(&ctx, "orders.created", options()).unwrap();
        publish("old").unwrap();
        let old = generation();
        svc.delete_topic(&ctx, "orders.created", None).unwrap();

        assert!(matches!(
            svc.ensure_topic_incarnation("org-1", "orders.created", old),
            Err(BusServiceError::TopicNotFound { .. })
        ));
        assert!(!topics::topic_dir(&svc.bus_dir, "org-1", "orders.created").exists());

        svc.create_topic(&ctx, "orders.created", options()).unwrap();
        publish("new").unwrap();
        assert!(svc
            .ensure_topic_incarnation("org-1", "orders.created", old)
            .is_err());
        assert_eq!(
            read_topic_incarnation(&svc.bus_dir, "org-1", "orders.created").unwrap(),
            generation()
        );
        publish("newer").unwrap();
    }

    // =========================================================================
    // M2 replication (PLAN-M2 §1e) - wave 2, agent S
    // =========================================================================

    /// Configurable `ReplicationCoordinator` test double for THIS module's
    /// own tests - distinct from `dispatch/bus.rs`'s own `FakeCoordinator`
    /// (a different crate-internal module covering the admin RPC handlers
    /// instead of `BusService`'s own call sites). Fields are
    /// `parking_lot::Mutex`-guarded rather than fixed at construction since
    /// several tests below flip behavior (e.g. leader -> not-leader)
    /// mid-test.
    pub(in crate::bus) struct FakeCoordinator {
        role: parking_lot::Mutex<PartitionRole>,
        preflight_err: parking_lot::Mutex<Option<ReplError>>,
        /// Once: the next `preflight` refuses and the role becomes this one,
        /// as a leader does that hands the partition over while a write waits.
        preflight_hand_over: parking_lot::Mutex<Option<(ReplError, PartitionRole)>>,
        await_outcome: parking_lot::Mutex<AckOutcome>,
        /// Overrides `await_outcome` for single partitions.
        partition_awaits:
            parking_lot::Mutex<std::collections::HashMap<u32, Result<AckOutcome, ReplError>>>,
        /// Overrides `await_outcome` for every partition of one topic; wins
        /// over `partition_awaits`.
        topic_awaits:
            parking_lot::Mutex<std::collections::HashMap<String, Result<AckOutcome, ReplError>>>,
        /// Topics whose replica wait ends `NotEnoughReplicas` with this many
        /// copies in sync: a write appended, then refused for the copies
        /// that went away under it.
        await_short_of_copies: parking_lot::Mutex<std::collections::HashMap<String, u32>>,
        #[allow(clippy::type_complexity)]
        note_offset_commit_calls: parking_lot::Mutex<Vec<(String, String, String, u32, u64, u32)>>,
        note_dlq_handled_calls: parking_lot::Mutex<Vec<(String, String, u32, u64)>>,
        /// Every `note_group_rows_changed` call: organisation and topic.
        note_group_rows_calls: parking_lot::Mutex<Vec<(String, String)>>,
        snapshot: parking_lot::Mutex<ReplicationSnapshot>,
        local_node_id: parking_lot::Mutex<String>,
        /// Overrides `role` for single partitions.
        partition_roles: parking_lot::Mutex<std::collections::HashMap<u32, PartitionRole>>,
        /// Overrides `role` for every partition of one topic; wins over
        /// `partition_roles`.
        topic_roles: parking_lot::Mutex<std::collections::HashMap<String, PartitionRole>>,
        /// Overrides `role` - and `preflight` - for one partition of one
        /// topic; wins over the other overrides.
        topic_partition_roles:
            parking_lot::Mutex<std::collections::HashMap<(String, u32), PartitionRole>>,
        /// Nodes `node_reachable` reports as down.
        down_nodes: parking_lot::Mutex<std::collections::HashSet<String>>,
        /// Whether `can_forward_publish` is true.
        forwarding: std::sync::atomic::AtomicBool,
        /// Makes `assigned_leader_read` fail, as a ledger read error does,
        /// once this many `forward_publish` calls were made.
        assignment_read_fails_after_calls: std::sync::atomic::AtomicUsize,
        /// What `forward_publish` answers, in call order; `Unsupported` once
        /// empty.
        forward_script: parking_lot::Mutex<std::collections::VecDeque<ForwardStep>>,
        /// Every `forward_publish` call: target and request.
        forward_calls: parking_lot::Mutex<Vec<(String, ProduceForward)>>,
        /// Nodes `forward_publish` hands the request to, as the transport
        /// does, instead of following `forward_script`.
        forward_peers: parking_lot::Mutex<std::collections::HashMap<String, ForwardPeer>>,
        /// How long `forward_publish` keeps the reply pending, asking the
        /// caller's validity check as the real transport does; the call ends
        /// as outcome unknown when the check fails.
        forward_hold: parking_lot::Mutex<Duration>,
        assignment_gen: std::sync::atomic::AtomicU64,
        /// What `assigned_leader` names, per (topic, partition).
        assigned_leaders:
            parking_lot::Mutex<std::collections::HashMap<(String, u32), (String, u32)>>,
        /// Peers `node_forwarding` reports as advertising forwarding.
        forwarders: parking_lot::Mutex<std::collections::HashSet<String>>,
        /// Peers `node_forwarding` reports as hosting no such instance.
        unhosted: parking_lot::Mutex<std::collections::HashSet<String>>,
        /// Every `node_forwarding` call: the nodes asked and the budget.
        forwarding_asks: parking_lot::Mutex<Vec<(Vec<String>, Duration)>>,
        /// What `leader_counts` answers.
        led_counts: parking_lot::Mutex<std::collections::HashMap<String, u32>>,
    }

    /// The node a `forward_publish` to one target reaches.
    type ForwardPeer = Arc<dyn Fn(ProduceForward) -> ProduceForwardReply + Send + Sync>;

    /// One scripted `forward_publish` answer, plus the role changes (and the
    /// assignment-change wake-up) that follow it, as a leader move would.
    struct ForwardStep {
        reply: Result<ProduceForwardReply, ForwardUnavailable>,
        then_roles: Vec<(u32, PartitionRole)>,
    }

    impl FakeCoordinator {
        pub(in crate::bus) fn leader(epoch: u32) -> Arc<Self> {
            Arc::new(Self {
                partition_roles: parking_lot::Mutex::new(std::collections::HashMap::new()),
                topic_roles: parking_lot::Mutex::new(std::collections::HashMap::new()),
                topic_partition_roles: parking_lot::Mutex::new(std::collections::HashMap::new()),
                role: parking_lot::Mutex::new(PartitionRole::Leader { epoch }),
                preflight_err: parking_lot::Mutex::new(None),
                preflight_hand_over: parking_lot::Mutex::new(None),
                assignment_read_fails_after_calls: std::sync::atomic::AtomicUsize::new(usize::MAX),
                await_outcome: parking_lot::Mutex::new(AckOutcome {
                    acked_nodes: 1,
                    required: 1,
                    hw: 0,
                }),
                partition_awaits: parking_lot::Mutex::new(std::collections::HashMap::new()),
                topic_awaits: parking_lot::Mutex::new(std::collections::HashMap::new()),
                await_short_of_copies: parking_lot::Mutex::new(std::collections::HashMap::new()),
                note_offset_commit_calls: parking_lot::Mutex::new(Vec::new()),
                note_dlq_handled_calls: parking_lot::Mutex::new(Vec::new()),
                note_group_rows_calls: parking_lot::Mutex::new(Vec::new()),
                snapshot: parking_lot::Mutex::new(ReplicationSnapshot::default()),
                local_node_id: parking_lot::Mutex::new(String::new()),
                down_nodes: parking_lot::Mutex::new(std::collections::HashSet::new()),
                forwarding: std::sync::atomic::AtomicBool::new(false),
                forward_script: parking_lot::Mutex::new(std::collections::VecDeque::new()),
                forward_calls: parking_lot::Mutex::new(Vec::new()),
                forward_peers: parking_lot::Mutex::new(std::collections::HashMap::new()),
                forward_hold: parking_lot::Mutex::new(Duration::ZERO),
                assignment_gen: std::sync::atomic::AtomicU64::new(0),
                assigned_leaders: parking_lot::Mutex::new(std::collections::HashMap::new()),
                forwarders: parking_lot::Mutex::new(std::collections::HashSet::new()),
                unhosted: parking_lot::Mutex::new(std::collections::HashSet::new()),
                forwarding_asks: parking_lot::Mutex::new(Vec::new()),
                led_counts: parking_lot::Mutex::new(std::collections::HashMap::new()),
            })
        }
        /// Turns forwarding on and queues the answers `forward_publish` gives.
        fn script_forwarding(&self, steps: Vec<ForwardStep>) {
            self.forwarding
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.forward_script.lock().extend(steps);
        }
        fn bump_assignments(&self) {
            self.assignment_gen
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        pub(in crate::bus) fn set_role(&self, role: PartitionRole) {
            *self.role.lock() = role;
        }
        pub(in crate::bus) fn set_partition_role(&self, partition: u32, role: PartitionRole) {
            self.partition_roles.lock().insert(partition, role);
        }
        fn set_preflight_err(&self, err: Option<ReplError>) {
            *self.preflight_err.lock() = err;
        }
        fn set_partition_await(&self, partition: u32, outcome: Result<AckOutcome, ReplError>) {
            self.partition_awaits.lock().insert(partition, outcome);
        }
        fn set_topic_await(&self, topic: &str, outcome: Result<AckOutcome, ReplError>) {
            self.topic_awaits.lock().insert(topic.to_string(), outcome);
        }
        /// Turns forwarding on and has `node` answer what is forwarded to it.
        fn add_forward_peer(&self, node: &str, peer: ForwardPeer) {
            self.forwarding
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.forward_peers.lock().insert(node.to_string(), peer);
        }
        fn set_local_node_id(&self, id: &str) {
            *self.local_node_id.lock() = id.to_string();
        }
    }

    /// The cursor topic of a bridge is made by the bridge store with the
    /// first in route and by nothing else: a read of one that is not there
    /// says so (`None`), a write to it fails, and a read on a node that holds
    /// no replica of the one that is there fails instead of reading "empty".
    #[test]
    fn the_cursor_topic_of_a_bridge_is_never_made_by_a_read_or_a_write() {
        let (_tmp, svc) = test_service();
        let bridge = "0b7e5b9a-6d2c-4f1e-9a43-2f5a1c8d7e60";
        let org = "org-1";
        let window = || svc.read_bridge_cursor(org, bridge, BridgeLogFrom::Last(10));

        assert!(window().unwrap().is_none());
        let err = svc
            .append_bridge_cursor(org, bridge, "r1", b"x".to_vec(), 1)
            .unwrap_err();
        assert!(
            matches!(err, BusServiceError::TopicNotFound { .. }),
            "{err:?}"
        );
        assert!(
            topics::get_topic(
                &svc.db,
                svc.instance_id(),
                org,
                &topics::bridge_cursor_topic_name(bridge)
            )
            .unwrap()
            .is_none(),
            "a failed write left a topic"
        );

        topics::create_internal_topic(
            &svc.db,
            svc.instance_id(),
            org,
            &topics::bridge_cursor_topic_name(bridge),
            topics::bridge_cursor_options(),
            crate::services::environment::get_node_environment(&svc.db),
            now_ms(),
        )
        .unwrap();
        // Made and empty: a window with nothing in it, from offset 0.
        let empty = window().unwrap().expect("the topic is there");
        assert!(empty.records.is_empty());
        assert_eq!((empty.earliest_offset, empty.high_watermark), (0, 0));
        for n in 0..3 {
            svc.append_bridge_cursor(org, bridge, "r1", vec![n], 10 + i64::from(n))
                .unwrap();
        }
        // A page before an offset, and the tail from one.
        let page = svc
            .read_bridge_cursor(org, bridge, BridgeLogFrom::Before { end: 2, count: 5 })
            .unwrap()
            .unwrap();
        assert_eq!(
            page.records.iter().map(|r| r.offset).collect::<Vec<_>>(),
            vec![0, 1]
        );
        let tail = svc
            .read_bridge_cursor(org, bridge, BridgeLogFrom::Offset(2))
            .unwrap()
            .unwrap();
        assert_eq!(tail.records.len(), 1);
        assert_eq!(tail.high_watermark, 3);

        // A node with no replica of the partition does not read it as empty.
        let coord = FakeCoordinator::leader(1);
        coord.set_role(PartitionRole::Unavailable {
            reason: UnavailableReason::NoIsr,
        });
        svc.set_replication(coord);
        assert!(matches!(
            window().unwrap_err(),
            BusServiceError::NotLeader { .. }
        ));
    }

    /// What a real leader handle does when it takes a partition over
    /// (`Partition::open_leader_writes`): a `FakeCoordinator` admits writes
    /// as leader, so the partition must accept them.
    fn open_leader_writes(svc: &BusService, ctx: &BusCallContext, topic: &str, partition: u32) {
        svc.local_partition(ctx, topic, partition)
            .expect("partition")
            .open_leader_writes();
    }

    impl ReplicationCoordinator for FakeCoordinator {
        fn role(&self, _org: &str, topic: &str, partition: u32) -> PartitionRole {
            if let Some(role) = self
                .topic_partition_roles
                .lock()
                .get(&(topic.to_string(), partition))
            {
                return role.clone();
            }
            if let Some(role) = self.topic_roles.lock().get(topic) {
                return role.clone();
            }
            match self.partition_roles.lock().get(&partition) {
                Some(role) => role.clone(),
                None => self.role.lock().clone(),
            }
        }
        fn preflight(
            &self,
            _org: &str,
            topic: &str,
            partition: u32,
            _acks: topics::Acks,
        ) -> Result<u32, ReplError> {
            if let Some(e) = self.preflight_err.lock().clone() {
                return Err(e);
            }
            if let Some((err, role)) = self.preflight_hand_over.lock().take() {
                *self.role.lock() = role;
                return Err(err);
            }
            if let Some(role) = self
                .topic_partition_roles
                .lock()
                .get(&(topic.to_string(), partition))
            {
                return match role {
                    PartitionRole::Leader { epoch } => Ok(*epoch),
                    _ => Err(ReplError::NotAReplica {
                        topic: topic.to_string(),
                        partition,
                        node_id: "local".to_string(),
                    }),
                };
            }
            match &*self.role.lock() {
                PartitionRole::Leader { epoch } => Ok(*epoch),
                _ => Err(ReplError::NotAReplica {
                    topic: topic.to_string(),
                    partition,
                    node_id: "local".to_string(),
                }),
            }
        }
        fn await_acks_rule(
            &self,
            _org: &str,
            topic: &str,
            partition: u32,
            _next_offset: u64,
            _rule: topics::WriteRule,
            _term: WriteTerm,
            _timeout: Duration,
        ) -> Result<AckOutcome, ReplError> {
            if let Some(isr) = self.await_short_of_copies.lock().get(topic) {
                return Err(ReplError::NotEnoughReplicas {
                    topic: topic.to_string(),
                    partition,
                    isr: *isr,
                    required: isr + 1,
                });
            }
            if let Some(outcome) = self.topic_awaits.lock().get(topic) {
                return outcome.clone();
            }
            match self.partition_awaits.lock().get(&partition) {
                Some(outcome) => outcome.clone(),
                None => Ok(*self.await_outcome.lock()),
            }
        }
        fn note_offset_commit(
            &self,
            org: &str,
            group: &str,
            topic: &str,
            partition: u32,
            offset: u64,
            attempts: u32,
        ) {
            self.note_offset_commit_calls.lock().push((
                org.to_string(),
                group.to_string(),
                topic.to_string(),
                partition,
                offset,
                attempts,
            ));
        }
        fn note_group_rows_changed(&self, org: &str, topic: &str) {
            self.note_group_rows_calls
                .lock()
                .push((org.to_string(), topic.to_string()));
        }
        fn note_dlq_handled(&self, org: &str, dlq_topic: &str, partition: u32, offset: u64) {
            self.note_dlq_handled_calls.lock().push((
                org.to_string(),
                dlq_topic.to_string(),
                partition,
                offset,
            ));
        }
        fn leave_replica_sets(&self, _budget: Duration) -> Result<Departure, ReplError> {
            Ok(Departure::default())
        }
        fn transfer_leader(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _target: &str,
        ) -> Result<u32, ReplError> {
            Ok(0)
        }
        fn add_replicas(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _expected_epoch: u32,
            _replicas: &[String],
        ) -> Result<u32, ReplError> {
            Ok(0)
        }
        fn snapshot(&self, _org: &str, _topic: Option<&str>) -> ReplicationSnapshot {
            self.snapshot.lock().clone()
        }
        fn local_node_id(&self) -> String {
            self.local_node_id.lock().clone()
        }
        fn node_reachable(&self, node_id: &str) -> bool {
            !self.down_nodes.lock().contains(node_id)
        }
        fn node_forwarding(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
            self.forwarding_asks
                .lock()
                .push((nodes.to_vec(), probe_within));
            nodes
                .iter()
                .map(|node| {
                    if self.unhosted.lock().contains(node) {
                        NodeForwarding::NotAMember
                    } else if self.forwarders.lock().contains(node) {
                        NodeForwarding::Capable
                    } else {
                        NodeForwarding::Lacking
                    }
                })
                .collect()
        }
        fn leader_counts(&self) -> std::collections::HashMap<String, u32> {
            self.led_counts.lock().clone()
        }
        fn can_forward_publish(&self) -> bool {
            self.forwarding.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn assigned_leader(&self, org: &str, topic: &str, partition: u32) -> Option<(String, u32)> {
            // Through the same read, as the real manager does: a read error
            // shows as "no row" to every caller that cannot tell the two apart.
            self.assigned_leader_read(org, topic, partition)
                .ok()
                .flatten()
        }
        fn assigned_leader_read(
            &self,
            _org: &str,
            topic: &str,
            partition: u32,
        ) -> Result<Option<(String, u32)>, ()> {
            if self.forward_calls.lock().len()
                >= self
                    .assignment_read_fails_after_calls
                    .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(());
            }
            Ok(self
                .assigned_leaders
                .lock()
                .get(&(topic.to_string(), partition))
                .cloned())
        }
        fn forward_publish(
            &self,
            target: &str,
            request: ProduceForward,
            _timeout: Duration,
            still_valid: &dyn Fn() -> bool,
        ) -> Result<ProduceForwardReply, ForwardUnavailable> {
            self.forward_calls
                .lock()
                .push((target.to_string(), request.clone()));
            let peer = self.forward_peers.lock().get(target).cloned();
            if let Some(peer) = peer {
                return Ok(peer(request));
            }
            let Some(step) = self.forward_script.lock().pop_front() else {
                return Err(ForwardUnavailable::Unsupported);
            };
            let hold = *self.forward_hold.lock();
            let until = Instant::now() + hold;
            while Instant::now() < until {
                if !still_valid() {
                    return Err(ForwardUnavailable::OutcomeUnknown {
                        node: target.to_string(),
                        reason: "no longer the leader".to_string(),
                    });
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if !step.then_roles.is_empty() {
                for (partition, role) in step.then_roles {
                    self.set_partition_role(partition, role);
                }
                self.bump_assignments();
            }
            step.reply
        }
        fn assignment_generation(&self) -> u64 {
            self.assignment_gen
                .load(std::sync::atomic::Ordering::SeqCst)
        }
        fn wait_for_assignment_change(&self, seen: u64, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if self.assignment_generation() != seen {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }
    }

    fn one_partition_topic(svc: &BusService, ctx: &BusCallContext, name: &str) {
        svc.create_topic(
            ctx,
            name,
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    }

    /// The partition moved on to term 4 - a newer leader's Hello fenced it,
    /// or this node stepped down - after the coordinator admitted the
    /// publish as leader of term 3. The write must be refused, not land in
    /// a term-4 log stamped as if it belonged there.
    #[test]
    fn a_publish_admitted_in_an_older_term_than_the_partition_is_refused() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        one_partition_topic(&svc, &ctx, "orders.repl-fenced");
        let coord = FakeCoordinator::leader(3);
        svc.set_replication(coord);
        let part = svc
            .local_partition(&ctx, "orders.repl-fenced", 0)
            .expect("partition");
        part.open_leader_writes();
        part.set_leader_epoch(4).unwrap();

        let err = svc
            .publish(
                &ctx,
                "orders.repl-fenced",
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![record("stray")],
                },
            )
            .unwrap_err();
        assert!(
            format!("{err:?}").contains("LeaderEpochStale"),
            "unexpected error: {err:?}"
        );
        assert_eq!(part.log_end_offset(), 0);
    }

    /// A partition group is acknowledged only once its replicas confirmed it.
    /// One whose wait timed out or failed is on the leader's disk without that
    /// confirmation (and without its dedup keys and producer sequence): it is
    /// `uncertain`, never `acked`, so a caller does not count it as stored and
    /// a client is not told to skip it as stored. A failure of the wait is
    /// never passed on as the plain refusal it maps to, which says nothing was
    /// written. On its own, a timeout says the outcome is unknown.
    #[test]
    fn a_partition_is_acked_only_after_its_replicas_confirmed_it() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let topic = "orders.repl-ack-timeout";
        svc.create_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                partitions: Some(2),
                ..Default::default()
            },
        )
        .unwrap();
        open_leader_writes(&svc, &ctx, topic, 0);
        open_leader_writes(&svc, &ctx, topic, 1);
        let coord = FakeCoordinator::leader(1);
        coord.set_partition_await(
            1,
            Ok(AckOutcome {
                acked_nodes: 1,
                required: 2,
                hw: 0,
            }),
        );
        svc.set_replication(coord.clone());
        let publish = |partition: Option<u32>, count: usize| {
            svc.publish(
                &ctx,
                topic,
                PublishBatch {
                    partition,
                    producer: None,
                    records: (0..count).map(|n| record(&format!("r{n}"))).collect(),
                },
            )
            .unwrap_err()
        };
        let log_end = |partition| {
            svc.partition_stats(&ctx, topic, partition)
                .unwrap()
                .log_end_offset
        };

        // Keyless records take turns: 0, 1, 0. Partition 0 is confirmed,
        // partition 1 times out after its append.
        match publish(None, 3) {
            BusServiceError::PartialPublish {
                acked,
                uncertain,
                records,
                source,
            } => {
                assert_eq!(
                    acked
                        .iter()
                        .map(|a| (a.partition, a.base_offset, a.accepted))
                        .collect::<Vec<_>>(),
                    vec![(0, 0, 2)],
                    "only the confirmed partition is acked"
                );
                assert_eq!(uncertain, vec![1]);
                assert_eq!(
                    records,
                    vec![
                        RecordPlace::Partition(0),
                        RecordPlace::Partition(1),
                        RecordPlace::Partition(0)
                    ]
                );
                assert!(
                    matches!(
                        *source,
                        BusServiceError::AckTimeout {
                            acked: 1,
                            required: 2
                        }
                    ),
                    "unexpected source: {source:?}"
                );
            }
            other => panic!("expected PartialPublish{{AckTimeout}}, got {other:?}"),
        }
        assert_eq!(log_end(1), 1, "the uncertain record is on the leader's disk");

        // Alone, the timed-out partition is an unknown outcome as such.
        let alone = publish(Some(1), 1);
        assert!(
            matches!(
                alone,
                BusServiceError::AckTimeout {
                    acked: 1,
                    required: 2
                }
            ),
            "unexpected error: {alone:?}"
        );
        assert_eq!(log_end(1), 2);

        // A wait that fails maps to "not the leader", which on its own says
        // nothing was written: after the append it is uncertain instead.
        coord.set_partition_await(
            1,
            Err(ReplError::EpochFenced {
                have: 2,
                requested: 1,
            }),
        );
        match publish(Some(1), 1) {
            BusServiceError::PartialPublish {
                acked,
                uncertain,
                source,
                ..
            } => {
                assert!(acked.is_empty());
                assert_eq!(uncertain, vec![1]);
                assert!(
                    matches!(*source, BusServiceError::NotLeader { .. }),
                    "unexpected source: {source:?}"
                );
            }
            other => panic!("expected PartialPublish{{NotLeader}}, got {other:?}"),
        }
        assert_eq!(log_end(1), 3);
    }

    /// A `bus_groups` row as `open_consumer` would leave it, written
    /// directly: `open_consumer` refuses on a node that leads nothing.
    fn insert_group_row(svc: &BusService, org: &str, group: &str, topic: &str) {
        crate::db::repository::bus_group_upsert(
            &svc.local_db,
            &crate::db::repository::DbBusGroup {
                org_id: org.to_string(),
                group_id: group.to_string(),
                topic: topic.to_string(),
                commit_mode: groups::CommitMode::Explicit.as_str().to_string(),
                paused: false,
                created_at_ms: 0,
                updated_at_ms: 0,
            },
        )
        .unwrap();
    }

    // ---- K2: forwarding a write to the partition leader --------------------

    use replication::forward::ForwardedPublishHandler as _;

    fn follower_of(node: &str, epoch: u32) -> PartitionRole {
        PartitionRole::Follower {
            leader_node_id: node.to_string(),
            epoch,
        }
    }

    fn landed(partition: u32, base_offset: u64, accepted: u32) -> ForwardStep {
        ForwardStep {
            reply: Ok(ProduceForwardReply {
                result: Some(replication::frames::ForwardResult {
                    duplicate: false,
                    accepted,
                    deduplicated: 0,
                    partitions: vec![replication::frames::ForwardAck {
                        partition,
                        base_offset,
                        accepted,
                    }],
                    schema_rejected: 0,
                    schema_dropped: 0,
                    fenced: 0,
                    diverted: Some(Vec::new()),
                }),
                error: None,
            }),
            then_roles: Vec::new(),
        }
    }

    fn answered_with(error: &BusServiceError) -> ForwardStep {
        ForwardStep {
            reply: Ok(ProduceForwardReply {
                result: None,
                error: Some(replication::forward::error_to_wire(error)),
            }),
            then_roles: Vec::new(),
        }
    }

    /// The coordinator of a REST publish test (`api::bus_rest`): this node
    /// leads every partition in term 1 except `remote`, led by `node-b`, which
    /// answers what is handed to it with `answer`.
    pub(crate) fn rest_publish_coordinator(
        remote: &[u32],
        answer: &BusServiceError,
    ) -> Arc<dyn ReplicationCoordinator> {
        let coord = FakeCoordinator::leader(1);
        if !remote.is_empty() {
            for partition in remote {
                coord.set_partition_role(*partition, follower_of("node-b", 1));
            }
            coord.script_forwarding(vec![answered_with(answer)]);
        }
        coord
    }

    fn forwarding_service(topic: &str, partitions: u32) -> (tempfile::TempDir, BusService) {
        let (tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                partitions: Some(partitions),
                ..Default::default()
            },
        )
        .unwrap();
        (tmp, svc)
    }

    fn fwd_publish(
        svc: &BusService,
        topic: &str,
        partition: Option<u32>,
        records: Vec<PublishRecord>,
    ) -> Result<PublishResult, BusServiceError> {
        svc.publish(
            &test_ctx("org-1"),
            topic,
            PublishBatch {
                partition,
                producer: None,
                records,
            },
        )
    }

    #[test]
    fn a_leader_that_moved_mid_flight_gets_exactly_one_retry_at_the_new_leader() {
        let topic = "orders.fwd-moved";
        let (_tmp, svc) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        coord.set_role(follower_of("node-b", 2));
        let mut refused = answered_with(&BusServiceError::NotLeader {
            leader_node_id: Some("node-c".to_string()),
            leader_epoch: 3,
        });
        refused.then_roles = vec![(0, follower_of("node-c", 3))];
        coord.script_forwarding(vec![refused, landed(0, 40, 1)]);
        svc.set_replication(coord.clone());

        let result = fwd_publish(&svc, topic, Some(0), vec![record("x")]).unwrap();
        assert_eq!(result.accepted, 1);
        let calls = coord.forward_calls.lock();
        let targets: Vec<&str> = calls.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(targets, vec!["node-b", "node-c"]);
    }

    #[test]
    fn a_publish_forwarded_here_is_never_forwarded_again() {
        let topic = "orders.fwd-no-loop";
        let (_tmp, svc) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        coord.set_local_node_id("node-a");
        coord.set_role(follower_of("node-c", 9));
        coord.set_preflight_err(Some(ReplError::NoAssignment {
            topic: topic.to_string(),
            partition: 0,
        }));
        coord.script_forwarding(vec![landed(0, 1, 1)]);
        svc.set_replication(coord.clone());

        let reply = svc.publish_forwarded("node-b", forward_request_for(&svc, topic, "tester"));
        let error = reply.error.expect("the receiver is not the leader");
        assert!(
            matches!(
                replication::forward::error_from_wire(error),
                BusServiceError::NotLeader { .. }
            ),
            "must answer NotLeader"
        );
        assert!(coord.forward_calls.lock().is_empty(), "no second hop");
    }

    /// Two nodes of one cluster: the call a node took in and handed to the
    /// leader is counted by that node alone, so the cluster's total is the sum
    /// of what every node accepted from its own callers.
    #[test]
    fn a_publish_handed_to_the_leader_is_counted_once() {
        let topic = "orders.traffic-forwarded";
        let (_leader_dir, leader) = forwarding_service(topic, 1);
        leader.set_replication(FakeCoordinator::leader(1));
        open_leader_writes(&leader, &test_ctx("org-1"), topic, 0);
        let reply =
            leader.publish_forwarded("node-a", forward_request_for(&leader, topic, "tester"));
        assert!(reply.error.is_none(), "{:?}", reply.error);

        let (_entry_dir, entry) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        coord.set_local_node_id("node-a");
        coord.set_role(follower_of("node-b", 1));
        coord.script_forwarding(vec![ForwardStep {
            reply: Ok(reply),
            then_roles: Vec::new(),
        }]);
        entry.set_replication(coord);
        let landed = fwd_publish(&entry, topic, Some(0), vec![record("x")]).unwrap();
        assert_eq!(landed.accepted, 1);

        // Both services of this test run as one instance and organisation, so
        // they share the topic's cell: a leader that counted the forwarded
        // half too would show two calls.
        let counted: Vec<_> = traffic::recorder()
            .snapshot()
            .into_iter()
            .filter(|(key, _)| key.kind == traffic::TrafficKind::Publish && key.subject == topic)
            .collect();
        assert_eq!(counted.len(), 1);
        let sample = &counted[0].1;
        assert_eq!((sample.calls, sample.records, sample.errors), (1, 1, 0));
        assert_eq!(sample.bytes, 1);
        assert_eq!(sample.dur_hist.total(), 1);
    }

    /// A write that waited out a leader transfer is refused at `preflight` and
    /// sent once more to the new leader: for the statistics that is ONE call,
    /// timed over both attempts, and not a failed call followed by a good one.
    #[test]
    fn the_retry_after_a_leader_transfer_is_one_call_and_no_error() {
        let topic = "orders.traffic-retried";
        let (_tmp, svc) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        coord.set_local_node_id("node-a");
        *coord.preflight_hand_over.lock() = Some((
            ReplError::NoAssignment {
                topic: topic.to_string(),
                partition: 0,
            },
            follower_of("node-c", 3),
        ));
        coord.script_forwarding(vec![landed(0, 40, 1)]);
        svc.set_replication(coord.clone());

        let result = fwd_publish(&svc, topic, Some(0), vec![record("x")]).unwrap();
        assert_eq!(result.accepted, 1);
        assert_eq!(
            coord.forward_calls.lock().len(),
            1,
            "the retry went to the new leader"
        );

        let counted: Vec<_> = traffic::recorder()
            .snapshot()
            .into_iter()
            .filter(|(key, _)| key.kind == traffic::TrafficKind::Publish && key.subject == topic)
            .collect();
        assert_eq!(counted.len(), 1);
        let sample = &counted[0].1;
        assert_eq!((sample.calls, sample.records, sample.errors), (1, 1, 0));
    }

    fn forward_request_for(svc: &BusService, topic: &str, actor: &str) -> ProduceForward {
        ProduceForward {
            instance_id: svc.instance_id().to_string(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".to_string(),
            topic: topic.to_string(),
            actor: Some(actor.to_string()),
            actor_kind: "user".to_string(),
            correlation_id: None,
            origin: "test".to_string(),
            broker_dead_letter: false,
            producer: None,
            groups: vec![replication::frames::ForwardGroup {
                partition: 0,
                records: vec![replication::frames::ForwardRecord {
                    key: None,
                    headers: Vec::new(),
                    payload: serde_bytes::ByteBuf::from(b"x".to_vec()),
                    timestamp_ms: 1,
                    schema_id: 0,
                    seq: None,
                }],
            }],
            reply_within_ms: 0,
            topic_generation: 0,
            partitions: 0,
        }
    }

    fn forwarded_error(reply: ProduceForwardReply) -> BusServiceError {
        replication::forward::error_from_wire(reply.error.expect("the request is refused"))
    }

    // ---- what became of each record of a partly applied publish ----------

    /// `topic` of `partitions` partitions on `svc` with schema validation
    /// `dlq` (schema `orders`, `id` required) and its dead-letter topic made,
    /// taking writes as leader on `open` and on every DLQ partition.
    fn dlq_checked_topic(svc: &BusService, topic: &str, partitions: u32, open: &[u32]) {
        let ctx = test_ctx("org-1");
        register_schema(svc, "org-1", "orders", SCHEMA_V1_ID_REQUIRED);
        svc.create_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                partitions: Some(partitions),
                ..Default::default()
            },
        )
        .unwrap();
        svc.update_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                schema_id: Some("orders".to_string()),
                validation: Some(topics::ValidationMode::Dlq),
                ..Default::default()
            },
        )
        .unwrap();
        let cfg = topics::get_topic(&svc.db, svc.instance_id(), "org-1", topic)
            .unwrap()
            .unwrap();
        svc.ensure_dlq_topic(&ctx, topic, &cfg).unwrap();
        let system_ctx = BusCallContext {
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: crate::auth::actor::ActorKind::System,
            ..ctx.clone()
        };
        for partition in 0..partitions {
            open_leader_writes(svc, &system_ctx, &dlq::dlq_topic_name(topic), partition);
        }
        for partition in open {
            open_leader_writes(svc, &ctx, topic, *partition);
        }
    }

    /// Records in the logs of all partitions of `topic` on `svc`.
    fn records_in(svc: &BusService, topic: &str) -> u64 {
        let ctx = test_ctx("org-1");
        let partitions = svc.topic_config("org-1", topic).unwrap().partitions;
        (0..partitions)
            .map(|p| svc.local_partition(&ctx, topic, p).unwrap().log_end_offset())
            .sum()
    }

    /// Has `node` answer what `coord` forwards to it with `peer`, a real
    /// `BusService`, as the transport delivers it. The two services keep
    /// their own catalogs, so the incarnation of a topic differs between
    /// them: the request states none (`0`), as a sender predating the check.
    fn relay_to(coord: &FakeCoordinator, node: &str, peer: &Arc<BusService>) {
        let peer = Arc::clone(peer);
        coord.add_forward_peer(
            node,
            Arc::new(move |mut request: ProduceForward| {
                request.topic_generation = 0;
                request.partitions = 0;
                peer.publish_forwarded("node-a", request)
            }),
        );
    }

    /// The partitions of `acked` and the state of each record of a partly
    /// applied publish.
    fn partial_outcome(err: BusServiceError) -> (Vec<u32>, Vec<u32>, Vec<RecordState>) {
        match err {
            BusServiceError::PartialPublish {
                acked,
                uncertain,
                records,
                ..
            } => (
                acked.iter().map(|a| a.partition).collect(),
                uncertain.clone(),
                record_states(&acked, &uncertain, &records),
            ),
            other => panic!("expected a partly applied publish, got {other:?}"),
        }
    }

    /// Node A leads partition 0 and forwards partition 1 to B and partition
    /// 2 to C, in that order. B quarantines a record and stores the rest of
    /// its group, then C refuses. The record B diverted is in B's DLQ once
    /// and is reported as such, not as stored in the topic (B confirmed its
    /// partition) nor as one to send again.
    #[test]
    fn a_record_one_leader_quarantined_is_reported_as_dlq_when_the_next_leader_refuses() {
        let topic = "orders.events";
        let dlq_topic = dlq::dlq_topic_name(topic);
        let (_tmp_a, a) = test_service();
        let (_tmp_b, b) = test_service();
        let b = Arc::new(b);
        dlq_checked_topic(&a, topic, 3, &[0]);
        dlq_checked_topic(&b, topic, 3, &[1]);
        b.set_replication(FakeCoordinator::leader(1));
        let coord = FakeCoordinator::leader(1);
        coord.set_partition_role(1, follower_of("node-b", 1));
        coord.set_partition_role(2, follower_of("node-c", 1));
        relay_to(&coord, "node-b", &b);
        coord.script_forwarding(vec![answered_with(&BusServiceError::Throttled {
            retry_after_ms: 2000,
        })]);
        a.set_replication(coord.clone());

        // Keyless records take turns: partitions 0, 1, 2, 0, 1, 2.
        let err = fwd_publish(
            &a,
            topic,
            None,
            vec![
                record(r#"{"id":"r0"}"#),
                record(r#"{"status":"r1 breaks the schema"}"#),
                record(r#"{"id":"r2"}"#),
                record(r#"{"id":"r3"}"#),
                record(r#"{"id":"r4"}"#),
                record(r#"{"id":"r5"}"#),
            ],
        )
        .unwrap_err();
        let (acked, uncertain, states) = partial_outcome(err);
        assert_eq!(acked, vec![0, 1]);
        assert!(uncertain.is_empty());
        assert_eq!(
            states,
            vec![
                RecordState::Stored,
                RecordState::Dlq,
                RecordState::NotStored,
                RecordState::Stored,
                RecordState::Stored,
                RecordState::NotStored,
            ]
        );
        let targets: Vec<String> = coord
            .forward_calls
            .lock()
            .iter()
            .map(|(target, _)| target.clone())
            .collect();
        assert_eq!(targets, vec!["node-b", "node-c"]);
        assert_eq!(records_in(&b, &dlq_topic), 1, "one quarantine copy, on B");
        assert_eq!(records_in(&a, &dlq_topic), 0);
        assert_eq!(records_in(&b, topic), 1);
        assert_eq!(records_in(&a, topic), 2);
    }

    /// B writes the quarantine copy of a record, then refuses the rest of
    /// the group as a leader handing its partition over does (`NotLeader`).
    /// A refusal like that is asked again at the next leader as a rule; here
    /// it must not be, or the copy is written twice. The record in the DLQ is
    /// reported as such and the one B refused as not stored.
    #[test]
    fn a_leader_refusing_after_its_quarantine_copy_is_not_asked_again() {
        let topic = "orders.events";
        let dlq_topic = dlq::dlq_topic_name(topic);
        let (_tmp_a, a) = test_service();
        let (_tmp_b, b) = test_service();
        let b = Arc::new(b);
        dlq_checked_topic(&a, topic, 2, &[0]);
        // B takes the writes of its DLQ, not of partition 1.
        dlq_checked_topic(&b, topic, 2, &[]);
        b.set_replication(FakeCoordinator::leader(1));
        let coord = FakeCoordinator::leader(1);
        coord.set_partition_role(1, follower_of("node-b", 1));
        relay_to(&coord, "node-b", &b);
        a.set_replication(coord.clone());

        let err = fwd_publish(
            &a,
            topic,
            None,
            vec![
                record(r#"{"id":"r0"}"#),
                record(r#"{"status":"r1 breaks the schema"}"#),
                record(r#"{"id":"r2"}"#),
                record(r#"{"id":"r3"}"#),
            ],
        )
        .unwrap_err();
        let (acked, uncertain, states) = partial_outcome(err);
        assert_eq!(acked, vec![0]);
        assert!(uncertain.is_empty());
        assert_eq!(
            states,
            vec![
                RecordState::Stored,
                RecordState::Dlq,
                RecordState::Stored,
                RecordState::NotStored,
            ]
        );
        assert_eq!(coord.forward_calls.lock().len(), 1, "B is not asked again");
        assert_eq!(records_in(&b, &dlq_topic), 1, "one quarantine copy");
        assert_eq!(records_in(&b, topic), 0);
        assert_eq!(records_in(&a, topic), 2);
    }

    /// B appends the quarantine copy of the record forwarded to it, and the
    /// leader of the DLQ partition loses its role before the replicas
    /// confirm it. The copy may or may not stay: the record is uncertain, the
    /// call is not sent again, and the DLQ partition (a number of another
    /// topic) shows in neither list of the topic.
    #[test]
    fn a_quarantine_copy_in_doubt_makes_its_record_uncertain_not_a_partition_of_the_topic() {
        let topic = "orders.events";
        let dlq_topic = dlq::dlq_topic_name(topic);
        let (_tmp_a, a) = test_service();
        let (_tmp_b, b) = test_service();
        let b = Arc::new(b);
        dlq_checked_topic(&a, topic, 2, &[0]);
        dlq_checked_topic(&b, topic, 2, &[1]);
        let b_coord = FakeCoordinator::leader(1);
        b_coord.set_topic_await(
            &dlq_topic,
            Err(ReplError::EpochFenced {
                have: 2,
                requested: 1,
            }),
        );
        b.set_replication(b_coord);
        let coord = FakeCoordinator::leader(1);
        coord.set_partition_role(1, follower_of("node-b", 1));
        relay_to(&coord, "node-b", &b);
        a.set_replication(coord.clone());

        let err = fwd_publish(
            &a,
            topic,
            None,
            vec![
                record(r#"{"id":"r0"}"#),
                record(r#"{"status":"r1 breaks the schema"}"#),
            ],
        )
        .unwrap_err();
        let (acked, uncertain, states) = partial_outcome(err);
        assert_eq!(acked, vec![0]);
        assert!(uncertain.is_empty(), "no DLQ partition: {uncertain:?}");
        assert_eq!(states, vec![RecordState::Stored, RecordState::Uncertain]);
        assert_eq!(coord.forward_calls.lock().len(), 1, "B is not asked again");
        assert_eq!(records_in(&b, &dlq_topic), 1, "the copy in doubt");
        assert_eq!(records_in(&a, topic), 1);
    }

    /// `topic` of `partitions` partitions on `svc` that drops a record whose
    /// `payload.id` it has seen (`idempotency_key`), taking writes as leader
    /// on `open`.
    fn dedup_topic(svc: &BusService, topic: &str, partitions: u32, open: &[u32]) {
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                partitions: Some(partitions),
                idempotency_key: Some("payload.id".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        for partition in open {
            open_leader_writes(svc, &ctx, topic, *partition);
        }
    }

    /// The `id` of every record in the logs of `topic` on `svc`, sorted.
    fn ids_in(svc: &BusService, topic: &str) -> Vec<String> {
        let ctx = test_ctx("org-1");
        let partitions = svc.topic_config("org-1", topic).unwrap().partitions;
        let mut ids = Vec::new();
        for partition in 0..partitions {
            let part = svc.local_partition(&ctx, topic, partition).unwrap();
            part.set_high_watermark(part.log_end_offset());
            for batch in part.open_reader().fetch_from_offset(0, 1 << 20).unwrap() {
                for record in batch.records() {
                    let payload: serde_json::Value =
                        serde_json::from_slice(&record.unwrap().payload).unwrap();
                    ids.push(payload["id"].as_str().unwrap().to_string());
                }
            }
        }
        ids.sort();
        ids
    }

    /// The layout of the review of TB-05 O-5. Four partitions: A leads 0 and
    /// 1, B leads 2 and 3, and the topic drops a record whose `payload.id`
    /// it has seen. Two identical records X and then Y go to A without a
    /// key: X to 0, X to 1, Y to 2. A writes the first X and drops the second
    /// as its duplicate; B refuses Y as its quota does. The second X is a
    /// duplicate, never a record to send again: the loop of the client
    /// examples sends Y alone, which lands on 3, and the topic holds one X.
    /// Told `not_stored`, X would go to B with Y, and B, whose dedup store
    /// does not know its key, would store it a second time.
    #[test]
    fn a_duplicate_dropped_within_the_call_is_never_sent_again_by_the_client_loop() {
        let topic = "orders.dedup";
        let (_tmp_a, a) = test_service();
        let (_tmp_b, b) = test_service();
        let b = Arc::new(b);
        dedup_topic(&a, topic, 4, &[0, 1]);
        dedup_topic(&b, topic, 4, &[2, 3]);
        b.set_replication(FakeCoordinator::leader(1));
        let coord = FakeCoordinator::leader(1);
        coord.set_partition_role(2, follower_of("node-b", 1));
        coord.set_partition_role(3, follower_of("node-b", 1));
        // B refuses the first write it is handed, as its quota does, then
        // takes every write as `relay_to` delivers it.
        let throttle = Arc::new(AtomicBool::new(true));
        let peer = Arc::clone(&b);
        coord.add_forward_peer(
            "node-b",
            Arc::new(move |mut request: ProduceForward| {
                if throttle.swap(false, Ordering::SeqCst) {
                    return ProduceForwardReply {
                        result: None,
                        error: Some(replication::forward::error_to_wire(
                            &BusServiceError::QuotaExceeded {
                                retry_after_ms: 1000,
                            },
                        )),
                    };
                }
                request.topic_generation = 0;
                request.partitions = 0;
                peer.publish_forwarded("node-a", request)
            }),
        );
        a.set_replication(coord.clone());

        let x = || record(r#"{"id":"x"}"#);
        let y = || record(r#"{"id":"y"}"#);
        // The loop of the client examples: send, then send again only the
        // records whose state is `not_stored`.
        let mut pending = vec![x(), x(), y()];
        let mut answers = Vec::new();
        for _ in 0..3 {
            match fwd_publish(&a, topic, None, pending.clone()) {
                Ok(_) => {
                    pending.clear();
                    break;
                }
                Err(err) => {
                    let (acked, uncertain, states) = partial_outcome(err);
                    pending = pending
                        .into_iter()
                        .zip(&states)
                        .filter(|(_, state)| **state == RecordState::NotStored)
                        .map(|(r, _)| r)
                        .collect();
                    answers.push((acked, uncertain, states));
                }
            }
        }
        assert!(pending.is_empty(), "the loop ended with records unsent");
        let mut ids = ids_in(&a, topic);
        ids.extend(ids_in(&b, topic));
        let copies = |id: &str| ids.iter().filter(|stored| *stored == id).count();
        assert_eq!(copies("x"), 1, "X after the retry of the loop: {ids:?}");
        assert_eq!(copies("y"), 1, "Y after the retry of the loop: {ids:?}");
        assert_eq!(
            answers,
            vec![(
                vec![0],
                Vec::new(),
                vec![
                    RecordState::Stored,
                    RecordState::Duplicate,
                    RecordState::NotStored,
                ],
            )]
        );
        let targets: Vec<Vec<u32>> = coord
            .forward_calls
            .lock()
            .iter()
            .map(|(_, request)| request.groups.iter().map(|g| g.partition).collect())
            .collect();
        assert_eq!(targets, vec![vec![2], vec![3]], "only Y is sent again");
        assert_eq!(ids_in(&a, topic), vec!["x"]);
        assert_eq!(ids_in(&b, topic), vec!["y"]);
    }

    /// A leader that took a forwarded request says which of its records it
    /// dropped as duplicates, and the call reports them as such when it
    /// fails: after the leader stored the rest of its request and another
    /// leader refused, after the leader itself failed later in its request,
    /// and for a leader of v0.6.0-beta, which names no record but says how
    /// many it dropped. A leads 0; the records a, X, X, c go to 0, 1, 2 and
    /// 3.
    #[test]
    fn a_duplicate_a_forwarded_leader_dropped_is_reported_as_such() {
        let topic = "orders.dedup-fwd";
        let throttled = BusServiceError::Throttled {
            retry_after_ms: 2000,
        };
        // B leads `b_leads` and takes writes for `b_open`, or answers
        // `b_reply`; C leads the other partitions of 1 to 3 and refuses.
        let send = |b_leads: &[u32], b_open: &[u32], b_reply: Option<ProduceForwardReply>| {
            let (_tmp_a, a) = test_service();
            let (_tmp_b, b) = test_service();
            let b = Arc::new(b);
            dedup_topic(&a, topic, 4, &[0]);
            dedup_topic(&b, topic, 4, b_open);
            b.set_replication(FakeCoordinator::leader(1));
            let coord = FakeCoordinator::leader(1);
            for partition in 1..4 {
                let leader = if b_leads.contains(&partition) {
                    "node-b"
                } else {
                    "node-c"
                };
                coord.set_partition_role(partition, follower_of(leader, 1));
            }
            let mut script = Vec::new();
            match b_reply {
                Some(reply) => script.push(ForwardStep {
                    reply: Ok(reply),
                    then_roles: Vec::new(),
                }),
                None => relay_to(&coord, "node-b", &b),
            }
            script.push(answered_with(&throttled));
            coord.script_forwarding(script);
            a.set_replication(coord.clone());
            let err = fwd_publish(
                &a,
                topic,
                None,
                vec![
                    record(r#"{"id":"a"}"#),
                    record(r#"{"id":"x"}"#),
                    record(r#"{"id":"x"}"#),
                    record(r#"{"id":"c"}"#),
                ],
            )
            .unwrap_err();
            let calls = coord.forward_calls.lock().len();
            (
                partial_outcome(err),
                calls,
                ids_in(&a, topic),
                ids_in(&b, topic),
            )
        };
        let reported = vec![
            RecordState::Stored,
            RecordState::Stored,
            RecordState::Duplicate,
            RecordState::NotStored,
        ];

        // B stores X on 1 and drops X on 2; C refuses c.
        let ((acked, uncertain, states), calls, on_a, on_b) = send(&[1, 2], &[1, 2], None);
        assert_eq!(acked, vec![0, 1]);
        assert!(uncertain.is_empty());
        assert_eq!(states, reported);
        assert_eq!(calls, 2, "B, then C");
        assert_eq!((on_a, on_b), (vec!["a".to_string()], vec!["x".to_string()]));

        // B stores X on 1, drops X on 2 and refuses c on 3, which it leads
        // but takes no writes for. Its partition 1 landed: it is not asked
        // again.
        let ((acked, uncertain, states), calls, on_a, on_b) = send(&[1, 2, 3], &[1, 2], None);
        assert_eq!(acked, vec![0, 1]);
        assert!(uncertain.is_empty());
        assert_eq!(states, reported);
        assert_eq!(calls, 1, "B is not asked again");
        assert_eq!((on_a, on_b), (vec!["a".to_string()], vec!["x".to_string()]));

        // B on v0.6.0-beta stored X on 1, dropped X on 2 and names neither.
        let old = ProduceForwardReply {
            result: Some(replication::frames::ForwardResult {
                duplicate: false,
                accepted: 1,
                deduplicated: 1,
                partitions: vec![replication::frames::ForwardAck {
                    partition: 1,
                    base_offset: 0,
                    accepted: 1,
                }],
                schema_rejected: 0,
                schema_dropped: 0,
                fenced: 0,
                diverted: None,
            }),
            error: None,
        };
        let ((acked, uncertain, states), calls, _, _) = send(&[1, 2], &[], Some(old));
        assert_eq!(acked, vec![0, 1]);
        assert!(uncertain.is_empty());
        assert_eq!(states, reported);
        assert_eq!(calls, 2, "B, then C");
    }

    /// A dedup store that cannot be opened fails the call before the
    /// quarantine copy of a record the schema rejects is written: the call
    /// answers its own error with nothing written anywhere, not an
    /// `internal_error` after a copy landed in the DLQ unannounced.
    #[test]
    fn a_dedup_store_that_cannot_open_fails_the_call_before_any_quarantine_copy() {
        let topic = "orders.checked-dedup";
        let dlq_topic = dlq::dlq_topic_name(topic);
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        dlq_checked_topic(&svc, topic, 1, &[0]);
        svc.update_topic(
            &ctx,
            topic,
            topics::TopicOptions {
                idempotency_key: Some("payload.id".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        // Another holder of `dedup.bin`: the store's open meets its lock.
        let dir = topics::topic_dir(&svc.bus_dir, "org-1", topic);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dedup.bin");
        let _holder = dedup::MmapDedupStore::open(&path, dedup::DedupConfig::default()).unwrap();

        let err = fwd_publish(
            &svc,
            topic,
            None,
            vec![
                record(r#"{"id":"r0"}"#),
                record(r#"{"status":"r1 breaks the schema"}"#),
            ],
        )
        .unwrap_err();
        assert!(
            !matches!(err, BusServiceError::PartialPublish { .. }),
            "nothing was written: {err:?}"
        );
        assert_eq!(records_in(&svc, &dlq_topic), 0, "no quarantine copy");
        assert_eq!(records_in(&svc, topic), 0);
    }

    /// The answer of a leader of the released v0.6.0-beta, which lists a
    /// partition in `acked` before its replicas confirm it and knows neither
    /// `uncertain` nor `diverted`, encoded as that version encodes it.
    fn v060_ack_timeout_reply(acked_partition: u32) -> ProduceForwardReply {
        #[derive(serde::Serialize)]
        struct V060ForwardError {
            code: String,
            message: String,
            texts: Vec<String>,
            numbers: Vec<u64>,
            acked: Vec<replication::frames::ForwardAck>,
        }
        #[derive(serde::Serialize)]
        struct V060Reply {
            result: Option<replication::frames::ForwardResult>,
            error: Option<V060ForwardError>,
        }
        let reply = V060Reply {
            result: None,
            error: Some(V060ForwardError {
                code: "bus.ack_timeout".to_string(),
                message: "1 of 2 replicas acknowledged".to_string(),
                texts: Vec::new(),
                numbers: vec![1, 2],
                acked: vec![replication::frames::ForwardAck {
                    partition: acked_partition,
                    base_offset: 0,
                    accepted: 1,
                }],
            }),
        };
        let mut body = Vec::new();
        ciborium::ser::into_writer(&reply, &mut body).unwrap();
        ciborium::de::from_reader(std::io::Cursor::new(body)).unwrap()
    }

    /// A rolling upgrade: node A of this version leads partition 0, B of
    /// this version leads partition 1 and C, still on v0.6.0-beta, leads
    /// partition 2. C's replicas time out after it listed partition 2 as
    /// acknowledged. Its `acked` proves nothing: partition 2 is uncertain,
    /// while what A and B confirmed stays stored.
    #[test]
    fn an_older_leaders_acked_partition_next_to_a_timeout_is_uncertain() {
        let topic = "orders.fwd-upgrade";
        let send = |c_reply: ProduceForwardReply| {
            let (_tmp, svc) = forwarding_service(topic, 3);
            let coord = FakeCoordinator::leader(1);
            coord.set_partition_role(1, follower_of("node-b", 1));
            coord.set_partition_role(2, follower_of("node-c", 1));
            coord.script_forwarding(vec![
                landed(1, 0, 1),
                ForwardStep {
                    reply: Ok(c_reply),
                    then_roles: Vec::new(),
                },
            ]);
            svc.set_replication(coord.clone());
            open_leader_writes(&svc, &test_ctx("org-1"), topic, 0);
            let err = fwd_publish(
                &svc,
                topic,
                None,
                vec![
                    record(r#"{"id":"r0"}"#),
                    record(r#"{"id":"r1"}"#),
                    record(r#"{"id":"r2"}"#),
                ],
            )
            .unwrap_err();
            assert_eq!(coord.forward_calls.lock().len(), 2, "C is not asked again");
            partial_outcome(err)
        };

        let old = v060_ack_timeout_reply(2);
        let wire = old.error.as_ref().unwrap();
        assert_eq!(wire.uncertain, None, "an old frame states no `uncertain`");
        assert_eq!(wire.diverted, None);
        let (acked, uncertain, states) = send(old.clone());
        assert_eq!(acked, vec![0, 1]);
        assert_eq!(uncertain, vec![2]);
        assert_eq!(
            states,
            vec![
                RecordState::Stored,
                RecordState::Stored,
                RecordState::Uncertain,
            ]
        );

        // The same answer from a leader that states `uncertain`, even empty,
        // vouches for its `acked`.
        let mut new = old;
        let error = new.error.as_mut().unwrap();
        error.uncertain = Some(Vec::new());
        error.diverted = Some(Vec::new());
        let (acked, uncertain, states) = send(new);
        assert_eq!(acked, vec![0, 1, 2]);
        assert!(uncertain.is_empty());
        assert_eq!(states, vec![RecordState::Stored; 3]);
    }

    /// A delete and recreate race: a sender on the old incarnation is refused
    /// outright and nothing is appended to the new one.
    #[test]
    fn a_forwarded_publish_from_an_older_incarnation_is_refused_and_appends_nothing() {
        let topic = "orders.fwd-recreated";
        let (_tmp, svc) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        svc.set_replication(coord);
        open_leader_writes(&svc, &test_ctx("org-1"), topic, 0);
        let cfg = svc.topic_config("org-1", topic).unwrap();
        let mut request = forward_request_for(&svc, topic, "tester");
        request.topic_generation = cfg.generation - 1;
        request.partitions = cfg.partitions;
        let error = forwarded_error(svc.publish_forwarded("node-b", request));
        assert!(
            matches!(error, BusServiceError::PartitionUnavailable { .. }),
            "{error:?}"
        );
        assert_eq!(
            svc.local_partition(&test_ctx("org-1"), topic, 0)
                .unwrap()
                .log_end_offset(),
            0
        );
        // The same request on the current incarnation lands.
        let mut request = forward_request_for(&svc, topic, "tester");
        request.topic_generation = cfg.generation;
        request.partitions = cfg.partitions;
        let reply = svc.publish_forwarded("node-b", request);
        assert!(reply.error.is_none(), "{:?}", reply.error);
    }

    #[test]
    fn the_system_actor_is_refused_on_a_forwarded_publish_outside_reserved_topics() {
        let topic = "orders.fwd-system";
        let (_tmp, svc) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        svc.set_replication(coord);
        open_leader_writes(&svc, &test_ctx("org-1"), topic, 0);

        let reply = svc.publish_forwarded(
            "node-b",
            forward_request_for(&svc, topic, crate::services::bus_authorizer::SYSTEM_ACTOR),
        );
        let error = reply.error.expect("refused");
        assert!(
            matches!(
                replication::forward::error_from_wire(error),
                BusServiceError::PermissionDenied { .. }
            ),
            "SYSTEM_ACTOR must not be honored for an ordinary topic"
        );
        assert_eq!(
            svc.local_partition(&test_ctx("org-1"), topic, 0)
                .unwrap()
                .log_end_offset(),
            0
        );
    }

    /// Allows everything, but `Produce` only to `allowed`: what a leader
    /// whose rules name the original actor looks like.
    struct ProduceOnlyFor {
        allowed: &'static str,
    }

    impl BusAuthorizer for ProduceOnlyFor {
        fn authorize(
            &self,
            ctx: &BusCallContext,
            action: BusAction,
            topic: &str,
        ) -> Result<(), BusServiceError> {
            if action == BusAction::Produce && ctx.actor.as_deref() != Some(self.allowed) {
                return Err(deny(action, topic));
            }
            Ok(())
        }
        fn authorize_group(
            &self,
            _ctx: &BusCallContext,
            _action: BusAction,
            _topic: &str,
            _group: &str,
        ) -> Result<(), BusServiceError> {
            Ok(())
        }
        fn generation(&self) -> u64 {
            0
        }
    }

    fn leader_that_allows_only(
        topic: &str,
        actor: &'static str,
    ) -> (tempfile::TempDir, BusService) {
        let (tmp, svc) = test_service_with(Arc::new(ProduceOnlyFor { allowed: actor }));
        svc.create_topic(
            &test_ctx("org-1"),
            topic,
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        svc.set_replication(FakeCoordinator::leader(1));
        open_leader_writes(&svc, &test_ctx("org-1"), topic, 0);
        (tmp, svc)
    }

    #[test]
    fn a_forwarded_publish_is_authorized_as_the_original_actor_not_the_forwarding_node() {
        let topic = "orders.fwd-actor";
        let (_tmp, svc) = leader_that_allows_only(topic, "alice");
        let log_end = || {
            svc.local_partition(&test_ctx("org-1"), topic, 0)
                .unwrap()
                .log_end_offset()
        };

        // The identity of the forwarding node, and the broker's own, are not
        // the caller: the leader's rule names alice only.
        for impostor in [
            "node-b",
            crate::services::bus_authorizer::SYSTEM_ACTOR,
            "bob",
        ] {
            let reply = svc.publish_forwarded("node-b", forward_request_for(&svc, topic, impostor));
            let error = reply.error.expect("refused");
            assert!(
                matches!(
                    replication::forward::error_from_wire(error),
                    BusServiceError::PermissionDenied { .. }
                ),
                "{impostor} must be judged on its own"
            );
        }
        assert_eq!(log_end(), 0);

        let reply = svc.publish_forwarded("node-b", forward_request_for(&svc, topic, "alice"));
        assert!(reply.error.is_none(), "{:?}", reply.error);
        assert_eq!(reply.result.expect("result").accepted, 1);
        assert_eq!(log_end(), 1);
    }

    /// The request left, the answer did not come: the leader may have
    /// appended the records, so the publish says so and sends nothing again
    /// even though the assignment moves meanwhile.
    #[test]
    fn a_reply_lost_after_the_request_was_sent_is_an_unknown_outcome_and_is_not_retried() {
        let topic = "orders.fwd-unknown-outcome";
        let (_tmp, svc) = forwarding_service(topic, 1);
        let coord = FakeCoordinator::leader(1);
        coord.set_role(follower_of("node-b", 2));
        coord.script_forwarding(vec![
            ForwardStep {
                reply: Err(ForwardUnavailable::OutcomeUnknown {
                    node: "node-b".to_string(),
                    reason: "stream reset".to_string(),
                }),
                then_roles: vec![(0, follower_of("node-c", 3))],
            },
            landed(0, 1, 1),
        ]);
        svc.set_replication(coord.clone());

        let err = fwd_publish(&svc, topic, Some(0), vec![record("x")]).unwrap_err();
        assert!(
            matches!(
                err,
                BusServiceError::ForwardOutcomeUnknown { ref leader_node_id } if leader_node_id == "node-b"
            ),
            "{err:?}"
        );
        assert_eq!(
            coord.forward_calls.lock().len(),
            1,
            "never sent a second time"
        );
    }

    // ---- SUM/tentabus/POLITYKI-POL.md: field-level access policies -------

    fn set_field_set(items: &[&str]) -> std::collections::BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_json_write_rule_is_not_bypassed_by_publishing_to_the_dead_letter_topic() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "patients.updated",
            topics::TopicOptions {
                max_delivery_attempts: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "patients.updated",
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Write,
            &set_field_set(&["patient_id"]),
            &set_field_set(&[]),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();
        let record = |payload: &str| PublishRecord {
            key: None,
            headers: vec![],
            payload: Bytes::from(payload.to_string()),
            timestamp_ms: now_ms(),
            schema_id: 0,
            seq: None,
        };
        svc.publish(
            &ctx,
            "patients.updated",
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![record(r#"{"patient_id":1}"#)],
            },
        )
        .unwrap();
        let seen = svc
            .peek(&ctx, "patients.updated", 0, 0, 1, 4096)
            .unwrap()
            .records
            .remove(0);
        assert!(matches!(
            svc.note_delivery_failure(
                &ctx,
                "g",
                "patients.updated",
                0,
                0,
                &seen,
                dlq::DlqReason::ConsumerError,
                "boom",
            )
            .unwrap(),
            dlq::DlqOutcome::SentToDlq { .. }
        ));
        let direct = svc.publish(
            &ctx,
            "__dlq.patients.updated",
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![record(r#"{"patient_id":1,"ssn":"x"}"#)],
            },
        );
        assert!(
            matches!(direct, Err(BusServiceError::PermissionDenied { .. })),
            "{direct:?}"
        );
    }

    #[test]
    fn publish_rejects_batch_with_field_not_in_write_policy() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, "patients.updated", topics::TopicOptions::default())
            .unwrap();
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "patients.updated",
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Write,
            &set_field_set(&["patient_id", "status"]),
            &set_field_set(&[]),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();

        let err = svc
            .publish(
                &ctx,
                "patients.updated",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record(r#"{"patient_id":"1","ssn":"999-99-9999"}"#)],
                },
            )
            .unwrap_err();
        match err {
            BusServiceError::FieldNotAllowed { topic, fields } => {
                assert_eq!(topic, "patients.updated");
                assert_eq!(fields, vec!["ssn".to_string()]);
            }
            other => panic!("expected FieldNotAllowed, got {other:?}"),
        }

        // Rejected batch must never have landed on the log.
        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["patients.updated".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let batch = handle.fetch(1024, 10).unwrap();
        assert!(batch.records.is_empty());
    }

    #[test]
    fn fetch_hides_fields_outside_read_policy() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "patients.updated",
            topics::TopicOptions {
                partitions: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["patients.updated".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        svc.publish(
            &ctx,
            "patients.updated",
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![record(r#"{"patient_id":"1","ssn":"999-99-9999"}"#)],
            },
        )
        .unwrap();
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "patients.updated",
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Read,
            &set_field_set(&["patient_id"]),
            &set_field_set(&[]),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();

        let batch = handle.fetch(1024, 50).unwrap();
        assert_eq!(batch.records.len(), 1);
        let value: serde_json::Value = serde_json::from_slice(&batch.records[0].payload).unwrap();
        assert_eq!(value, serde_json::json!({"patient_id": "1"}));
    }

    // ---- SUM/tentabus/POLITYKI-POL-FORMATY.md (F0): guards -----------

    // ---- SUM/tentabus/POLITYKI-POL-FORMATY.md (F1/F2): XML + HL7 v2 ---
    // Same publish/peek path as the JSON tests above, routed through the
    // topic's declared `content_type` to a non-JSON codec.

    fn create_typed_topic(svc: &BusService, ctx: &BusCallContext, topic: &str, content_type: &str) {
        svc.create_topic(
            ctx,
            topic,
            topics::TopicOptions {
                partitions: Some(1),
                content_type: Some(content_type.to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    }

    // ---- TentaBus F4 B7: mask and hash through every read path -----------

    /// Writes a read rule the way the dashboard handler does: the first rule
    /// that hashes also makes the organization's key (a read never does).
    fn set_read_rule(
        svc: &BusService,
        org: &str,
        topic: &str,
        fields: &[&str],
        masked: &[&str],
        hashed: &[&str],
    ) {
        set_read_rule_without_key(svc, org, topic, fields, masked, hashed);
        if !hashed.is_empty() {
            svc.field_hash_keys().get_or_create(org).unwrap();
        }
    }

    /// A rule as a peer's ledger operation lands it: no key comes with it.
    fn set_read_rule_without_key(
        svc: &BusService,
        org: &str,
        topic: &str,
        fields: &[&str],
        masked: &[&str],
        hashed: &[&str],
    ) {
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            org,
            topic,
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Read,
            &set_field_set(fields),
            &set_field_set(&[]),
            &set_field_set(masked),
            &set_field_set(hashed),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();
    }

    fn publish_one(svc: &BusService, ctx: &BusCallContext, topic: &str, payload: &str) {
        svc.publish(
            ctx,
            topic,
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![record(payload)],
            },
        )
        .unwrap();
    }

    fn peek_text(svc: &BusService, ctx: &BusCallContext, topic: &str) -> String {
        let result = svc.peek(ctx, topic, 0, 0, 10, 4096).unwrap();
        assert_eq!(result.records.len(), 1);
        String::from_utf8(result.records[0].payload.to_vec()).unwrap()
    }

    fn org_hash(svc: &BusService, org: &str, value: &str) -> String {
        svc.field_hash_keys()
            .get_or_create(org)
            .unwrap()
            .hash_hex(value.as_bytes())
    }

    const CARD_PAYLOAD: &str =
        r#"{"id":"7","ssn":"123-45-6789","card":"4111111111111111","name":"Jan"}"#;

    #[test]
    fn peek_and_fetch_show_the_four_kinds_of_json_field() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        create_typed_topic(&svc, &ctx, "patients.json", "application/json");
        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["patients.json".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        publish_one(&svc, &ctx, "patients.json", CARD_PAYLOAD);
        set_read_rule(
            &svc,
            "org-1",
            "patients.json",
            &["id", "card", "name"],
            &["card"],
            &["name"],
        );
        let expected = serde_json::json!({
            "id": "7",
            "card": "*************111",
            "name": org_hash(&svc, "org-1", "Jan"),
        });

        let peeked: serde_json::Value =
            serde_json::from_str(&peek_text(&svc, &ctx, "patients.json")).unwrap();
        assert_eq!(peeked, expected);

        let batch = handle.fetch(4096, 50).unwrap();
        let fetched: serde_json::Value = serde_json::from_slice(&batch.records[0].payload).unwrap();
        assert_eq!(fetched, expected);
    }

    #[test]
    fn a_hash_is_the_same_in_every_instance_of_an_organization_and_differs_between_organizations() {
        let (_tmp, svc) = test_service();
        let (ctx1, ctx2) = (test_ctx("org-1"), test_ctx("org-2"));
        for (ctx, org) in [(&ctx1, "org-1"), (&ctx2, "org-2")] {
            create_typed_topic(&svc, ctx, "p.json", "application/json");
            publish_one(&svc, ctx, "p.json", r#"{"name":"Jan"}"#);
            set_read_rule(&svc, org, "p.json", &["name"], &[], &["name"]);
        }
        let hash = |ctx: &BusCallContext| {
            let v: serde_json::Value =
                serde_json::from_str(&peek_text(&svc, ctx, "p.json")).unwrap();
            v["name"].as_str().unwrap().to_string()
        };
        assert_ne!(hash(&ctx1), hash(&ctx2));
        assert_eq!(hash(&ctx1), hash(&ctx1));
        // A second service over the same database - another instance of the
        // organization on this node - hashes the same value the same way.
        let dir = tempfile::tempdir().unwrap();
        let other = BusService::new(BusInitConfig {
            instance_id: test_instance_id(),
            local_db: test_local_db(),
            bus_dir: dir.path().join("bus"),
            db: svc.db.clone(),
            authorizer: Arc::new(AllowAllAuthorizer),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))),
        })
        .unwrap();
        assert_eq!(org_hash(&other, "org-1", "Jan"), hash(&ctx1));
    }

    fn xml_dlq_fixture() -> (tempfile::TempDir, BusService, BusCallContext, String) {
        let (tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "labs.xml",
            topics::TopicOptions {
                partitions: Some(1),
                max_delivery_attempts: Some(1),
                retry_backoff_ms: Some(100),
                content_type: Some("application/xml".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let payload =
            "<L><id>7</id><ssn>123</ssn><card>4111111111111111</card><name>Jan</name></L>";
        publish_one(&svc, &ctx, "labs.xml", payload);
        set_read_rule(
            &svc,
            "org-1",
            "labs.xml",
            &["id", "card", "name"],
            &["card"],
            &["name"],
        );
        let failed = FetchedRecordMeta {
            topic: "labs.xml".to_string(),
            partition: 0,
            offset: 0,
            timestamp_ms: now_ms(),
            key: None,
            headers: vec![],
            payload: Bytes::from(payload.to_string()),
            schema_id: 0,
        };
        match svc
            .note_delivery_failure(
                &ctx,
                "g",
                "labs.xml",
                0,
                0,
                &failed,
                dlq::DlqReason::ConsumerError,
                "boom",
            )
            .unwrap()
        {
            dlq::DlqOutcome::SentToDlq { .. } => {}
            other => panic!("expected the record in the DLQ, got {other:?}"),
        }
        let expected = format!(
            "<L><id>7</id><card>*************111</card><name>{}</name></L>",
            org_hash(&svc, "org-1", "Jan")
        );
        (tmp, svc, ctx, expected)
    }

    #[test]
    fn a_dlq_record_is_masked_and_hashed_like_the_source_topic_on_fetch() {
        let (_tmp, svc, ctx, expected) = xml_dlq_fixture();
        let handle = svc
            .open_consumer(
                &ctx,
                "dlq-reader",
                &["__dlq.labs.xml".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let batch = handle.fetch(4096, 20).unwrap();
        assert_eq!(batch.records.len(), 1);
        assert_eq!(
            String::from_utf8(batch.records[0].payload.to_vec()).unwrap(),
            expected
        );
    }

    // ---- SUM/tentabus/PLAN-F3.md: schema registry enforcement ------------

    const SCHEMA_V1_ID_REQUIRED: &str = r#"{"type":"object","properties":{"id":{"type":"string"},
        "status":{"type":"string"}},"required":["id"],"additionalProperties":false}"#;

    fn register_schema(
        svc: &BusService,
        org: &str,
        subject: &str,
        text: &str,
    ) -> schema_registry::registry::RegisterOutcome {
        schema_registry::registry::register(
            &svc.db,
            svc.instance_id(),
            org,
            subject,
            schema_registry::SchemaType::JsonSchema,
            text,
            None,
            None,
        )
        .unwrap()
    }

    /// Review finding #1: a `bus_topics` row that reached `validation =
    /// warn`/`dlq` with a free-text `schema_id` before F3 existed
    /// (wire-settable since M1, `dispatch/bus.rs::topic_options_from_wire`)
    /// must publish again once `db::migrations`' v146 data-fix has run,
    /// even though nothing ever registered - or could have registered - the
    /// subject that free-text names. Edits `bus_topics` directly via SQL
    /// (bypassing every guard `topics::update_topic` applies today) to
    /// reproduce that pre-F3 shape, and drives the exact helper the v146
    /// migration step calls, rather than re-running the whole migration
    /// ladder against this fixture DB (`create_bus_tables` builds the bus
    /// tables directly, not through `db::migrations::run`).
    #[test]
    fn publish_succeeds_after_the_v151_migration_normalizes_a_legacy_non_off_validation_row() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(&ctx, "orders.legacy", topics::TopicOptions::default())
            .unwrap();

        {
            let conn = svc.db.write().unwrap();
            conn.execute(
                "UPDATE bus_topics SET schema_id = 'hl7-adt-a01', validation = 'warn' \
                 WHERE org_id = 'org-1' AND name = 'orders.legacy'",
                [],
            )
            .unwrap();
        }
        svc.invalidate_topic_config_cache("org-1", "orders.legacy");

        // Before the data-fix, this legacy row's free-text `schema_id` can
        // never resolve - every publish fails closed instead of running
        // the `warn` behavior an operator actually configured.
        let err = svc
            .publish(
                &ctx,
                "orders.legacy",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record(r#"{"status":"pre-fix"}"#)],
                },
            )
            .unwrap_err();
        assert!(matches!(err, BusServiceError::SchemaNotFound { .. }));

        {
            let conn = svc.db.write().unwrap();
            let reset =
                crate::db::migrations::normalize_legacy_bus_topics_validation(&conn).unwrap();
            assert_eq!(reset, 1);
        }
        svc.invalidate_topic_config_cache("org-1", "orders.legacy");

        let result = svc
            .publish(
                &ctx,
                "orders.legacy",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record(r#"{"status":"post-fix"}"#)],
                },
            )
            .unwrap();
        assert_eq!(result.accepted, 1);
    }

    #[test]
    fn publish_dlq_diverts_only_the_violating_record_and_publishes_the_rest() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        register_schema(&svc, "org-1", "orders", SCHEMA_V1_ID_REQUIRED);
        svc.create_topic(&ctx, "orders.events", topics::TopicOptions::default())
            .unwrap();
        svc.update_topic(
            &ctx,
            "orders.events",
            topics::TopicOptions {
                schema_id: Some("orders".to_string()),
                validation: Some(topics::ValidationMode::Dlq),
                ..Default::default()
            },
        )
        .unwrap();

        let result = svc
            .publish(
                &ctx,
                "orders.events",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![
                        record(r#"{"id":"ok-1"}"#),
                        record(r#"{"status":"missing-required-id"}"#),
                    ],
                },
            )
            .unwrap();
        assert_eq!(result.accepted, 1);
        assert_eq!(result.schema_rejected, 1);

        let handle = svc
            .open_consumer(
                &ctx,
                "g1",
                &["orders.events".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let batch = handle.fetch(1024, 10).unwrap();
        assert_eq!(batch.records.len(), 1);
        assert_eq!(batch.records[0].payload.as_ref(), br#"{"id":"ok-1"}"#);

        let dlq_handle = svc
            .open_consumer(
                &ctx,
                "dlq-inspector",
                &["__dlq.orders.events".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        let dlq_batch = dlq_handle.fetch(1024, 20).unwrap();
        assert_eq!(dlq_batch.records.len(), 1);
        assert_eq!(
            dlq_batch.records[0].payload.as_ref(),
            br#"{"status":"missing-required-id"}"#
        );
    }

    /// A fresh `validation = dlq` topic: `__dlq.<topic>` is created by the
    /// first violation and its partitions get their assignment applied a
    /// moment later. The first invalid record must wait for that, not be
    /// dropped with `NotLeader (leader_node_id=None)`.
    fn fresh_dlq_topic_with_unplaced_dlq(
        svc: &BusService,
        ctx: &BusCallContext,
    ) -> (Arc<FakeCoordinator>, String) {
        register_schema(svc, "org-1", "orders", SCHEMA_V1_ID_REQUIRED);
        svc.create_topic(ctx, "orders.events", topics::TopicOptions::default())
            .unwrap();
        svc.update_topic(
            ctx,
            "orders.events",
            topics::TopicOptions {
                schema_id: Some("orders".to_string()),
                validation: Some(topics::ValidationMode::Dlq),
                ..Default::default()
            },
        )
        .unwrap();
        let source_cfg = topics::get_topic(&svc.db, svc.instance_id(), "org-1", "orders.events")
            .unwrap()
            .unwrap();
        let dlq_topic = dlq::dlq_topic_name("orders.events");
        svc.ensure_dlq_topic(ctx, "orders.events", &source_cfg)
            .unwrap();
        let system_ctx = BusCallContext {
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: crate::auth::actor::ActorKind::System,
            ..ctx.clone()
        };
        open_leader_writes(svc, &system_ctx, &dlq_topic, 0);
        let coord = FakeCoordinator::leader(1);
        coord.topic_roles.lock().insert(
            dlq_topic.clone(),
            PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment,
            },
        );
        svc.set_replication(coord.clone());
        open_leader_writes(svc, ctx, "orders.events", 0);
        (coord, dlq_topic)
    }

    /// Round 3, blocker 2: a partition with no assignment row has no leader
    /// and takes no write, yet nothing in the replica view listed it. The
    /// list of such partitions is what the console's alert and Zabbix count
    /// as short of copies.
    #[test]
    fn the_partitions_without_an_assignment_row_are_named() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        svc.create_topic(
            &ctx,
            "orders",
            topics::TopicOptions {
                partitions: Some(3),
                ..Default::default()
            },
        )
        .expect("topic");
        let cfg = topics::get_topic(&svc.db, svc.instance_id(), "org-1", "orders")
            .unwrap()
            .unwrap();
        assert_eq!(
            svc.unplaced_partitions("org-1", &cfg),
            None,
            "without an assignment store there is nothing to compare against"
        );

        svc.set_assignment_store(Arc::new(
            replication::assignment::SqliteLedgerAssignmentStore::new(svc.db.clone()),
        ));
        assert_eq!(svc.unplaced_partitions("org-1", &cfg), Some(vec![0, 1, 2]));
        let row = replication::assignment::PartitionAssignment {
            instance_id: svc.instance_id().to_string(),
            org_id: "org-1".to_string(),
            topic: "orders".to_string(),
            partition: 1,
            leader_node_id: "A".to_string(),
            replicas: vec!["A".to_string()],
            isr: vec!["A".to_string()],
            leader_epoch: 1,
            updated_at_ms: 1_000,
            topic_generation: 0,
            epoch_slots: Default::default(),
        };
        crate::db::repository::bus_assignment_upsert(&svc.db, &row.to_db_row("prod")).unwrap();
        assert_eq!(svc.unplaced_partitions("org-1", &cfg), Some(vec![0, 2]));
    }

    /// Round 3, blocker 3: a node run without a mesh holds one copy of
    /// everything. It makes no topic of two or more copies, raises none to
    /// them, and writes nothing to a topic that acknowledges only on two or
    /// more (one from before keeps its setting, and its writes are refused
    /// with nothing appended). A topic that explicitly accepts fewer copies
    /// (`available`, `acks=leader`) is still written.
    #[test]
    fn a_node_without_a_mesh_refuses_topics_of_two_or_more_copies() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let refused = svc
            .create_topic(
                &ctx,
                "orders",
                topics::TopicOptions {
                    replication_factor: Some(2),
                    ..Default::default()
                },
            )
            .expect_err("two copies on one node");
        assert!(
            matches!(&refused, BusServiceError::ReplicationNeedsMesh { topic, copies: 2 } if topic == "orders"),
            "{refused:?}"
        );
        svc.create_topic(&ctx, "orders", topics::TopicOptions::default())
            .expect("one copy");
        let raised = svc
            .update_topic(
                &ctx,
                "orders",
                topics::TopicOptions {
                    replication_factor: Some(3),
                    ..Default::default()
                },
            )
            .expect_err("raised to three copies on one node");
        assert!(
            matches!(
                raised,
                BusServiceError::ReplicationNeedsMesh { copies: 3, .. }
            ),
            "{raised:?}"
        );

        // A topic of two copies from before.
        let cfg = topics::get_topic(&svc.db, svc.instance_id(), "org-1", "orders")
            .unwrap()
            .unwrap();
        assert_eq!(
            cfg.replication_factor, 1,
            "the refused update changed nothing"
        );
        let mut row = crate::db::repository::DbBusTopic::from(&cfg);
        row.replication_factor = 2;
        crate::db::repository::bus_topic_update(&svc.db, &row).unwrap();
        svc.invalidate_topic_config_cache("org-1", "orders");
        let kept = svc
            .update_topic(
                &ctx,
                "orders",
                topics::TopicOptions {
                    replication_factor: Some(2),
                    description: Some("kept".to_string()),
                    ..Default::default()
                },
            )
            .expect("its own factor is no change");
        assert_eq!(kept.replication_factor, 2);
        let batch = || PublishBatch {
            partition: Some(0),
            producer: None,
            records: vec![record("x")],
        };
        let write = svc
            .publish(&ctx, "orders", batch())
            .expect_err("a majority of two copies is two");
        assert!(
            matches!(
                write,
                BusServiceError::ReplicationNeedsMesh { copies: 2, .. }
            ),
            "{write:?}"
        );
        assert_eq!(
            svc.partition_stats(&ctx, "orders", 0)
                .unwrap()
                .log_end_offset,
            0,
            "nothing appended"
        );

        svc.update_topic(
            &ctx,
            "orders",
            topics::TopicOptions {
                ack_guarantee: Some(topics::AckGuarantee::Available),
                acks: Some(topics::Acks::Leader),
                ..Default::default()
            },
        )
        .unwrap();
        let accepted = svc
            .publish(&ctx, "orders", batch())
            .expect("acknowledged on the leader alone, as the topic accepts");
        assert_eq!(accepted.accepted, 1);
        svc.update_topic(
            &ctx,
            "orders",
            topics::TopicOptions {
                acks: Some(topics::Acks::Quorum),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(matches!(
            svc.publish(&ctx, "orders", batch()),
            Err(BusServiceError::ReplicationNeedsMesh { copies: 2, .. })
        ));
    }

    /// Round 3, blocker 5: the quarantine copy of a violating record was
    /// appended to the dead-letter topic and then fell short of copies
    /// (`NotEnoughReplicas` after the append, wrapped in `PartialPublish`).
    /// The copy may be there, so the publish fails as unknown: it is not
    /// counted as dropped (`schema_dropped`), and the valid record of the
    /// batch is not written after it.
    #[test]
    fn a_quarantine_copy_short_of_copies_after_its_append_fails_the_publish_as_unknown() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        register_schema(&svc, "org-1", "orders", SCHEMA_V1_ID_REQUIRED);
        svc.create_topic(&ctx, "orders.events", topics::TopicOptions::default())
            .unwrap();
        svc.update_topic(
            &ctx,
            "orders.events",
            topics::TopicOptions {
                schema_id: Some("orders".to_string()),
                validation: Some(topics::ValidationMode::Dlq),
                ..Default::default()
            },
        )
        .unwrap();
        let source_cfg = topics::get_topic(&svc.db, svc.instance_id(), "org-1", "orders.events")
            .unwrap()
            .unwrap();
        let dlq_topic = dlq::dlq_topic_name("orders.events");
        svc.ensure_dlq_topic(&ctx, "orders.events", &source_cfg)
            .unwrap();
        let system_ctx = BusCallContext {
            actor: Some(crate::services::bus_authorizer::SYSTEM_ACTOR.to_string()),
            actor_kind: crate::auth::actor::ActorKind::System,
            ..ctx.clone()
        };
        for partition in 0..source_cfg.partitions {
            open_leader_writes(&svc, &system_ctx, &dlq_topic, partition);
        }
        open_leader_writes(&svc, &ctx, "orders.events", 0);
        let coord = FakeCoordinator::leader(1);
        coord
            .await_short_of_copies
            .lock()
            .insert(dlq_topic.clone(), 1);
        svc.set_replication(coord);

        let err = svc
            .publish(
                &ctx,
                "orders.events",
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![
                        record(r#"{"id":"ok-1"}"#),
                        record(r#"{"status":"missing-required-id"}"#),
                    ],
                },
            )
            .expect_err("the quarantine copy is not confirmed");
        assert!(
            matches!(
                &err,
                BusServiceError::PartialPublish { source, .. }
                    if matches!(**source, BusServiceError::NotEnoughReplicas { .. })
            ),
            "{err:?}"
        );
        assert!(write_may_have_landed(&err), "{err:?}");
        assert_eq!(
            svc.schema_dlq_write_failures_total(),
            0,
            "not counted as a dropped record"
        );
        let in_dead_letters: u64 = (0..source_cfg.partitions)
            .map(|partition| {
                svc.partition_stats(&system_ctx, &dlq_topic, partition)
                    .unwrap()
                    .log_end_offset
            })
            .sum();
        assert_eq!(in_dead_letters, 1, "the copy is in the dead-letter log");
        assert_eq!(
            svc.partition_stats(&ctx, "orders.events", 0)
                .unwrap()
                .log_end_offset,
            0,
            "nothing else is written after it"
        );
    }

    #[test]
    fn an_invalid_record_whose_dlq_never_gets_a_leader_fails_the_publish_instead_of_being_dropped()
    {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let (_coord, dlq_topic) = fresh_dlq_topic_with_unplaced_dlq(&svc, &ctx);
        let started = Instant::now();
        let err = svc
            .publish(
                &ctx,
                "orders.events",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![
                        record(r#"{"id":"ok-1"}"#),
                        record(r#"{"status":"missing-required-id"}"#),
                    ],
                },
            )
            .unwrap_err();
        assert!(matches!(err, BusServiceError::NotLeader { .. }), "{err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the wait is bounded"
        );
        assert_eq!(svc.schema_dlq_write_failures_total(), 1);
        assert_eq!(
            svc.partition_stats(&ctx, &dlq_topic, 0)
                .unwrap()
                .high_watermark,
            0
        );
        assert_eq!(
            svc.partition_stats(&ctx, "orders.events", 0)
                .unwrap()
                .high_watermark,
            0,
            "the valid record is not published either: the caller retries the whole batch"
        );
    }

    fn publish_validated_bytes(
        kind: schema_registry::SchemaType,
        schema_text: &str,
        content_type: &str,
        mode: topics::ValidationMode,
        payloads: &[&[u8]],
    ) -> (tempfile::TempDir, BusService, BusCallContext, PublishResult) {
        let (tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        schema_registry::registry::register(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "subject",
            kind,
            schema_text,
            None,
            None,
        )
        .unwrap();
        svc.create_topic(
            &ctx,
            "validated.events",
            topics::TopicOptions {
                content_type: Some(content_type.to_string()),
                schema_id: Some("subject".to_string()),
                validation: Some(mode),
                ..Default::default()
            },
        )
        .unwrap();
        let result = svc
            .publish(
                &ctx,
                "validated.events",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: payloads
                        .iter()
                        .map(|p| PublishRecord {
                            payload: Bytes::copy_from_slice(p),
                            ..record("")
                        })
                        .collect(),
                },
            )
            .unwrap();
        (tmp, svc, ctx, result)
    }

    fn fetch_all(svc: &BusService, ctx: &BusCallContext, topic: &str) -> Vec<Vec<u8>> {
        let group = if topic.starts_with("__dlq.") {
            "dlq-reader"
        } else {
            "topic-reader"
        };
        let handle = svc
            .open_consumer(
                ctx,
                group,
                &[topic.to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        handle
            .fetch(1024, 20)
            .unwrap()
            .records
            .iter()
            .map(|r| r.payload.to_vec())
            .collect()
    }

    const ORDER_AVRO: &str = r#"{"type":"record","name":"Order","fields":[{"name":"id","type":"long"},{"name":"customer","type":"string"}]}"#;

    /// An `Order` datum: id (zigzag varint, small values only) and customer.
    fn order_datum(id: u8, customer: &str) -> Vec<u8> {
        let mut out = vec![id << 1, (customer.len() as u8) << 1];
        out.extend_from_slice(customer.as_bytes());
        out
    }

    fn dlq_headers(
        svc: &BusService,
        ctx: &BusCallContext,
        topic: &str,
    ) -> Vec<Vec<(String, String)>> {
        svc.open_consumer(
            ctx,
            "dlq-headers",
            &[topic.to_string()],
            ConsumerConfig {
                commit_mode: groups::CommitMode::Explicit,
            },
        )
        .unwrap()
        .fetch(1024, 20)
        .unwrap()
        .records
        .iter()
        .map(|r| {
            r.headers
                .iter()
                .map(|(k, v)| {
                    (
                        String::from_utf8_lossy(k).into_owned(),
                        String::from_utf8_lossy(v).into_owned(),
                    )
                })
                .collect()
        })
        .collect()
    }

    #[test]
    fn avro_dlq_mode_diverts_only_the_invalid_datum_and_never_leaks_the_payload() {
        let good = order_datum(7, "Ala");
        let truncated = order_datum(8, "SECRETVALUE")[..6].to_vec();
        let mut trailing = order_datum(9, "SECRETVALUE");
        trailing.push(0);
        // `application/octet-stream` and any other content type bind alike.
        for content_type in ["application/octet-stream", "avro/binary"] {
            let (_tmp, svc, ctx, result) = publish_validated_bytes(
                schema_registry::SchemaType::Avro,
                ORDER_AVRO,
                content_type,
                topics::ValidationMode::Dlq,
                &[&good, &truncated, &trailing],
            );
            assert_eq!(
                (result.accepted, result.schema_rejected),
                (1, 2),
                "{content_type}"
            );
            assert_eq!(
                fetch_all(&svc, &ctx, "validated.events"),
                vec![good.clone()]
            );
            assert_eq!(
                fetch_all(&svc, &ctx, "__dlq.validated.events"),
                vec![truncated.clone(), trailing.clone()]
            );
            assert_eq!(svc.schema_violations_total(), 2);
            let headers = dlq_headers(&svc, &ctx, "__dlq.validated.events");
            let message = |i: usize| {
                headers[i]
                    .iter()
                    .find(|(k, _)| k == "dlq.error_message")
                    .map(|(_, v)| v.clone())
                    .unwrap()
            };
            assert!(
                message(0).contains("/customer: declared length exceeds the remaining payload"),
                "{}",
                message(0)
            );
            assert!(
                message(1).contains("<root>: bytes remain after the value"),
                "{}",
                message(1)
            );
            for record in &headers {
                for (name, value) in record {
                    assert!(
                        !value.contains("SECRETVALUE"),
                        "header {name} leaks the payload"
                    );
                }
            }
        }
    }

    fn register_json_subject_in(svc: &BusService, org_id: &str, subject: &str) {
        schema_registry::registry::register(
            &svc.db,
            svc.instance_id(),
            org_id,
            subject,
            schema_registry::SchemaType::JsonSchema,
            r#"{"type":"object"}"#,
            None,
            None,
        )
        .unwrap();
    }

    #[test]
    fn one_org_cannot_evict_another_orgs_compiled_schemas() {
        let (_tmp, svc) = test_service();
        register_json_subject_in(&svc, "org-2", "quiet");
        for name in ["b1", "b2", "b3", "b4"] {
            register_json_subject_in(&svc, "org-1", name);
        }
        // org-2's entry is the globally oldest: plain LRU would drop it first.
        svc.resolve_validator("org-2", "quiet").unwrap().unwrap();
        for name in ["b1", "b2", "b3", "b4"] {
            svc.resolve_validator("org-1", name).unwrap().unwrap();
        }
        let keep: TopicKey = ("org-1".to_string(), "b4".to_string());
        let roomy = SchemaCacheLimits {
            entries: 3,
            bytes: usize::MAX,
            org_entries: usize::MAX,
            org_bytes: usize::MAX,
        };
        svc.evict_schema_cache(&keep, &roomy);
        let mut left: Vec<TopicKey> = svc.schema_cache.iter().map(|e| e.key().clone()).collect();
        left.sort();
        assert_eq!(
            left.iter().map(|k| k.1.as_str()).collect::<Vec<_>>(),
            ["b3", "b4", "quiet"],
            "the org holding the most gives up its oldest entries"
        );

        // An org over its own share evicts from itself, whatever the total.
        let share = SchemaCacheLimits {
            entries: usize::MAX,
            bytes: usize::MAX,
            org_entries: 1,
            org_bytes: usize::MAX,
        };
        svc.evict_schema_cache(&keep, &share);
        let mut left: Vec<String> = svc.schema_cache.iter().map(|e| e.key().1.clone()).collect();
        left.sort();
        assert_eq!(left, ["b4", "quiet"]);
    }

    #[test]
    fn field_policy_reject_runs_before_schema_validation() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        register_schema(&svc, "org-1", "orders", SCHEMA_V1_ID_REQUIRED);
        svc.create_topic(&ctx, "orders.events", topics::TopicOptions::default())
            .unwrap();
        svc.update_topic(
            &ctx,
            "orders.events",
            topics::TopicOptions {
                schema_id: Some("orders".to_string()),
                validation: Some(topics::ValidationMode::Warn),
                ..Default::default()
            },
        )
        .unwrap();
        field_policies::set_policy(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "orders.events",
            "any",
            field_policies::SUBJECT_ANY,
            field_policies::Direction::Write,
            &set_field_set(&["id"]),
            &set_field_set(&[]),
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            field_policies::BusFieldPolicyExpect::Any,
        )
        .unwrap();

        // Disallowed field `ssn` AND missing the schema's required `id` -
        // if schema validation ran first, this would be a counted `warn`
        // violation, not an outright reject.
        let err = svc
            .publish(
                &ctx,
                "orders.events",
                PublishBatch {
                    partition: None,
                    producer: None,
                    records: vec![record(r#"{"ssn":"999-99-9999"}"#)],
                },
            )
            .unwrap_err();
        assert!(matches!(err, BusServiceError::FieldNotAllowed { .. }));
        assert_eq!(
            svc.schema_violations_total(),
            0,
            "schema validation must never run once field policy already rejected the batch"
        );
    }

    // ---- Registry (plan-app-platform §7 W4 finding 7): `init_instance`/
    // `instance`/`stop_instance`/`running_instances` had ZERO tests before
    // this - how findings 3 (stale `BUS_SERVICE`) and 5 (init race) got
    // through. Every test below uses its OWN unique instance id(s), never
    // `test_instance_id()`/`test_instance_id_b()` (shared by dozens of
    // OTHER tests that construct `BusService::new` directly, bypassing the
    // registry) - `BUS_INSTANCES` is a real process-global `static`, shared
    // with every other `#[cfg(test)]` module in this crate's `--lib` binary
    // (`dispatch::bus`'s `bus_fixture` included), so reusing an id here
    // would race concurrently-running tests instead of proving anything.

    fn registry_test_cfg(
        instance_id: BusInstanceId,
        bus_dir: PathBuf,
        db: DbPool,
    ) -> BusInitConfig {
        BusInitConfig {
            instance_id,
            local_db: test_local_db(),
            bus_dir,
            db,
            authorizer: Arc::new(AllowAllAuthorizer),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        }
    }

    #[test]
    fn instance_lookup_never_returns_a_different_instances_engine() {
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let (_tmp_a, dir_a) = test_bus_dir();
        let (_tmp_b, dir_b) = test_bus_dir();
        let id_a = BusInstanceId::parse("tentabus-1a000002").expect("valid test instance id");
        let id_b = BusInstanceId::parse("tentabus-1a000003").expect("valid test instance id");

        let svc_a =
            init_instance(registry_test_cfg(id_a.clone(), dir_a, db.clone())).expect("init a");
        let svc_b = init_instance(registry_test_cfg(id_b.clone(), dir_b, db)).expect("init b");

        let looked_up_a = instance(&id_a).expect("instance A is running");
        assert!(Arc::ptr_eq(&looked_up_a, &svc_a));
        assert!(
            !Arc::ptr_eq(&looked_up_a, &svc_b),
            "instance(&id_a) must never return instance B's engine"
        );
        let looked_up_b = instance(&id_b).expect("instance B is running");
        assert!(Arc::ptr_eq(&looked_up_b, &svc_b));

        stop_instance(&id_a);
        stop_instance(&id_b);
    }

    // ---- BusCallContext / authorizer instance binding (findings 1, 4) -----

    #[test]
    fn check_instance_rejects_a_context_addressing_another_instance() {
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let (_tmp, bus_dir) = test_bus_dir();
        let id = BusInstanceId::parse("tentabus-1b000001").expect("valid test instance id");
        let svc = BusService::new(registry_test_cfg(id, bus_dir, db)).expect("bus service");

        let wrong_id = BusInstanceId::parse("tentabus-1b000002").expect("valid test instance id");
        let ctx = test_ctx_as(wrong_id, "org-1", "tester");
        let err = svc
            .create_topic(&ctx, "orders.created", topics::TopicOptions::default())
            .expect_err("a context addressing a different instance must be rejected");
        assert!(
            matches!(err, BusServiceError::InstanceMismatch { .. }),
            "expected InstanceMismatch, got {err:?}"
        );
    }

    // ---- Per-instance isolation (plan-app-platform §7 W4) -----------------

    /// Two `BusService`s for DIFFERENT `BusInstanceId`s, sharing the SAME
    /// main `db` (the platform's single `tentaflow.db`, exactly like two
    /// real TentaBus instances would) must never see each other's topics,
    /// records, group state or AUTHORIZATION - even with the identical org
    /// id and topic/group NAME on both. Proves the W4 registry actually
    /// isolates instances (separate `bus_dir`, separate `local_db`,
    /// `instance_id` as a real PK column everywhere it appears) rather than
    /// merely labeling rows with an id nobody enforces.
    ///
    /// plan-app-platform §7 W4 finding 7 strengthens this over the original
    /// version: real `InstanceBusAuthorizer`s (not `AllowAllAuthorizer`, which
    /// cannot prove anything about authorization isolation), a `topic_list`
    /// assertion on B, and a `purge_org` on A that must leave B fully intact
    /// (amendment 9e: the one isolation dimension W3 did not close).
    #[test]
    fn two_instances_same_topic_name_are_isolated() {
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let checker = Arc::new(crate::addon::permissions::PermissionChecker::new(
            db.clone(),
        ));

        let (_tmp_a, bus_dir_a) = test_bus_dir();
        let svc_a = BusService::new(BusInitConfig {
            instance_id: test_instance_id(),
            local_db: test_local_db(),
            bus_dir: bus_dir_a,
            db: db.clone(),
            authorizer: Arc::new(crate::services::bus_authorizer::InstanceBusAuthorizer::new(
                db.clone(),
                test_instance_id(),
                checker.clone(),
            )),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("bus service A");

        let (_tmp_b, bus_dir_b) = test_bus_dir();
        let svc_b = BusService::new(BusInitConfig {
            instance_id: test_instance_id_b(),
            local_db: test_local_db(),
            bus_dir: bus_dir_b,
            db: db.clone(),
            authorizer: Arc::new(crate::services::bus_authorizer::InstanceBusAuthorizer::new(
                db.clone(),
                test_instance_id_b(),
                checker.clone(),
            )),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("bus service B");

        // "u-a" is granted full access on instance A ONLY, "u-b" on instance
        // B ONLY - a real matrix authorizer sharing one `db`/`checker`
        // across both engines (exactly like one node's real
        // `PermissionChecker`), so a grant leaking across instances would be
        // a `PermissionChecker`/matrix bug, not an artifact of the test
        // fixture.
        for perm in ["bus.read", "bus.write", "bus.admin"] {
            crate::db::repository::upsert_permission(
                &db,
                test_instance_id().as_str(),
                "user",
                "u-a",
                perm,
                "allow",
                None,
            )
            .unwrap();
            crate::db::repository::upsert_permission(
                &db,
                test_instance_id_b().as_str(),
                "user",
                "u-b",
                perm,
                "allow",
                None,
            )
            .unwrap();
        }
        checker.refresh_addon(test_instance_id().as_str());
        checker.refresh_addon(test_instance_id_b().as_str());

        let ctx_a = test_ctx_as(test_instance_id(), "org-1", "u-a");
        let ctx_b = test_ctx_as(test_instance_id_b(), "org-1", "u-b");

        // Same org, same topic NAME, created independently on each instance
        // - must not collide (distinct `(instance_id, org_id, name)` PK).
        svc_a
            .create_topic(&ctx_a, "orders.created", topics::TopicOptions::default())
            .unwrap();
        svc_b
            .create_topic(&ctx_b, "orders.created", topics::TopicOptions::default())
            .unwrap();

        // AUTHORIZATION isolation: "u-a" names instance B (so `check_instance`
        // passes) but holds no grant there - must be denied, proving the
        // matrix check itself is instance-scoped, not just the data.
        let ctx_a_on_b = test_ctx_as(test_instance_id_b(), "org-1", "u-a");
        assert!(
            svc_b
                .create_topic(&ctx_a_on_b, "other.topic", topics::TopicOptions::default())
                .is_err(),
            "a grant on instance A must not authorize instance B for the same user"
        );

        svc_a
            .publish(
                &ctx_a,
                "orders.created",
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![record("instance-a-only")],
                },
            )
            .unwrap();

        // Instance B's identically named topic must still be completely
        // empty - proves partition storage isolation (`bus_dir` per
        // instance), not just a differently-keyed topic ROW.
        let peek_b = svc_b
            .peek(&ctx_b, "orders.created", 0, 0, 10, 1024 * 1024)
            .unwrap();
        assert!(
            peek_b.records.is_empty(),
            "instance B must not see instance A's records on the identically named topic"
        );

        let peek_a = svc_a
            .peek(&ctx_a, "orders.created", 0, 0, 10, 1024 * 1024)
            .unwrap();
        assert_eq!(peek_a.records.len(), 1);

        // `topic_list` isolation: B's list must show only its OWN topic
        // (and its own partition count), never A's row.
        let topics_b = topics::list_topics(&db, test_instance_id_b().as_str(), "org-1").unwrap();
        assert_eq!(
            topics_b.len(),
            1,
            "instance B's topic_list must show exactly its own topic, not A's"
        );
        assert_eq!(topics_b[0].name, "orders.created");

        // Group state (`bus_groups`, per-instance `local_db`) isolation:
        // pausing a group under the same (org, group, topic) key on
        // instance A must not pause instance B's identically named group.
        svc_a
            .open_consumer(
                &ctx_a,
                "g1",
                &["orders.created".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        svc_b
            .open_consumer(
                &ctx_b,
                "g1",
                &["orders.created".to_string()],
                ConsumerConfig {
                    commit_mode: groups::CommitMode::Explicit,
                },
            )
            .unwrap();
        svc_a.pause_group(&ctx_a, "g1", "orders.created").unwrap();
        assert!(svc_a
            .is_group_paused(&ctx_a.org_id, "g1", "orders.created")
            .unwrap());
        assert!(
            !svc_b
                .is_group_paused(&ctx_b.org_id, "g1", "orders.created")
                .unwrap(),
            "instance A pausing its group must not pause instance B's identically named group"
        );

        // `purge_org` isolation (amendment 9e): purging org-1 on instance A
        // must hard-delete A's own topic but leave B's identically-named,
        // identically-orgd topic and its data completely untouched.
        svc_a.purge_org("org-1").unwrap();
        assert!(
            topics::get_topic(&db, test_instance_id().as_str(), "org-1", "orders.created")
                .unwrap()
                .is_none(),
            "purge_org on instance A must delete A's own topic row"
        );
        assert!(
            topics::get_topic(
                &db,
                test_instance_id_b().as_str(),
                "org-1",
                "orders.created"
            )
            .unwrap()
            .is_some(),
            "purge_org on instance A must not touch instance B's identically named/orgd topic"
        );
        let peek_b_after_purge = svc_b
            .peek(&ctx_b, "orders.created", 0, 0, 10, 1024 * 1024)
            .unwrap();
        assert_eq!(
            peek_b_after_purge.records.len(),
            0,
            "instance B's own data (none published on B yet) is unaffected by A's purge"
        );
    }

    // ---- PLAN-UI-20260923 B1 / B1b -----------------------------------------

    fn publish_to(
        svc: &BusService,
        ctx: &BusCallContext,
        topic: &str,
        records: Vec<PublishRecord>,
    ) {
        svc.publish(
            ctx,
            topic,
            PublishBatch {
                partition: Some(0),
                producer: None,
                records,
            },
        )
        .unwrap();
    }

    /// The delete window promises that a topic's access entries, its
    /// data-hiding rules and its unprocessed messages go with it. None of
    /// them is keyed by the topic's incarnation, so anything left behind
    /// would silently apply to a topic re-created under the same name.
    #[test]
    fn a_topic_recreated_under_the_same_name_inherits_no_access_rules_or_dead_letters() {
        let (_tmp, svc) = test_service();
        let ctx = test_ctx("org-1");
        let source = svc
            .create_topic(&ctx, "faktury", topics::TopicOptions::default())
            .unwrap();
        svc.ensure_dlq_topic(&ctx, "faktury", &source).unwrap();
        publish_to(
            &svc,
            &ctx,
            "__dlq.faktury",
            vec![record("{}"), record("{}")],
        );
        let acl_id = crate::services::bus_authorizer::topic_acl_resource_id(
            svc.instance_id(),
            "org-1",
            "faktury",
        );
        crate::db::repository::resource_permissions::set_with_action(
            &svc.db, "topic", &acl_id, "user", "anna", "read", "deny",
        )
        .unwrap();
        crate::db::repository::resource_permissions::set_with_action(
            &svc.db,
            "topic",
            &acl_id,
            "group",
            "ksiegowosc",
            "*",
            "allow",
        )
        .unwrap();
        let other_acl = crate::services::bus_authorizer::topic_acl_resource_id(
            svc.instance_id(),
            "org-1",
            "zamowienia",
        );
        crate::db::repository::resource_permissions::set_with_action(
            &svc.db, "topic", &other_acl, "user", "anna", "read", "deny",
        )
        .unwrap();
        crate::db::repository::bus_field_policy_set(
            &svc.db,
            &crate::db::repository::DbBusFieldPolicy {
                instance_id: svc.instance_id().to_string(),
                org_id: "org-1".to_string(),
                topic: "faktury".to_string(),
                subject_type: "user".to_string(),
                subject_id: "anna".to_string(),
                direction: "read".to_string(),
                fields_json: r#"["pesel"]"#.to_string(),
                required_fields_json: None,
                created_at_ms: 1,
                updated_at_ms: 1,
                masked_fields_json: None,
                hashed_fields_json: None,
            },
            crate::db::repository::BusFieldPolicyExpect::Any,
        )
        .unwrap();

        svc.delete_topic(&ctx, "faktury", None).unwrap();
        let details: String = svc
            .db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 'bus.topic.delete' \
                 AND resource = 'faktury' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            details.contains("acl_entries_removed=2 field_policies_removed=1"),
            "the audit row says what went with the topic: {details}"
        );
        assert!(
            svc.topic_config("org-1", "__dlq.faktury").is_err(),
            "the dead-letter topic goes with its source"
        );
        assert!(!topics::topic_dir(&svc.bus_dir, "org-1", "__dlq.faktury").exists());

        let source = svc
            .create_topic(&ctx, "faktury", topics::TopicOptions::default())
            .unwrap();
        let entries = |id: &str| {
            crate::db::repository::resource_permissions::list_for_resource(&svc.db, "topic", id)
                .unwrap()
                .len()
        };
        assert_eq!(
            entries(&acl_id),
            0,
            "no access entry of the deleted topic applies to the new one"
        );
        assert!(crate::db::repository::bus_field_policy_list_for_topic(
            &svc.db,
            svc.instance_id(),
            "org-1",
            "faktury"
        )
        .unwrap()
        .is_empty());
        assert_eq!(entries(&other_acl), 1, "another topic's entries stay");
        svc.ensure_dlq_topic(&ctx, "faktury", &source).unwrap();
        assert_eq!(
            svc.dlq_recency(&ctx, "__dlq.faktury", 0).unwrap().waiting,
            0,
            "the new topic starts with no unprocessed messages"
        );
    }

    // ---- F4 B6: field policies on topics of Avro / Protobuf / Thrift messages ----

    mod binary_policy {
        use super::*;
        use crate::bus::schema_registry::{registry, Compatibility, SchemaType};

        fn names(of: &[&str]) -> std::collections::BTreeSet<String> {
            of.iter().map(|n| n.to_string()).collect()
        }

        fn varint(mut v: u64) -> Vec<u8> {
            let mut out = Vec::new();
            loop {
                let byte = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(byte);
                    return out;
                }
                out.push(byte | 0x80);
            }
        }

        fn zz(n: i64) -> Vec<u8> {
            varint(((n << 1) ^ (n >> 63)) as u64)
        }

        /// One format: its pattern (`a: int`, `b`, `c`: strings), the version
        /// that adds `d: int`, and how a record with those values is written.
        struct Case {
            kind: SchemaType,
            subject: &'static str,
            v1: &'static str,
            v2: &'static str,
            /// The bytes of a record with a = 5, b = "bee", c = "sea" (and, from
            /// version 2 on, d = 9), the fields in schema order.
            write: fn(d: Option<i32>, fields: &[&str]) -> Vec<u8>,
        }

        fn proto_field(name: &str, d: Option<i32>) -> Vec<u8> {
            match name {
                "a" => [vec![0x08], varint(5)].concat(),
                "b" => [vec![0x12, 3], b"bee".to_vec()].concat(),
                "c" => [vec![0x1a, 3], b"sea".to_vec()].concat(),
                "d" => d
                    .map(|d| [vec![0x20], varint(d as u64)].concat())
                    .unwrap_or_default(),
                _ => unreachable!(),
            }
        }

        fn thrift_field(name: &str, d: Option<i32>) -> Vec<u8> {
            match name {
                "a" => [vec![8, 0, 1], 5i32.to_be_bytes().to_vec()].concat(),
                "b" => [vec![11, 0, 2], 3i32.to_be_bytes().to_vec(), b"bee".to_vec()].concat(),
                "c" => [vec![11, 0, 3], 3i32.to_be_bytes().to_vec(), b"sea".to_vec()].concat(),
                "d" => d
                    .map(|d| [vec![8, 0, 4], d.to_be_bytes().to_vec()].concat())
                    .unwrap_or_default(),
                _ => unreachable!(),
            }
        }

        fn avro_field(name: &str, d: Option<i32>) -> Vec<u8> {
            match name {
                "a" => zz(5),
                "b" => [zz(3), b"bee".to_vec()].concat(),
                "c" => [zz(3), b"sea".to_vec()].concat(),
                "d" => zz(i64::from(d.unwrap_or(0))),
                _ => unreachable!(),
            }
        }

        const CASES: [Case; 3] = [
            Case {
                kind: SchemaType::Protobuf,
                subject: "rec.proto",
                v1: "syntax = \"proto3\"; message X { int32 a = 1; string b = 2; string c = 3; }",
                v2: "syntax = \"proto3\"; message X { int32 a = 1; string b = 2; string c = 3; int32 d = 4; }",
                write: |d, fields| {
                    fields
                        .iter()
                        .flat_map(|f| proto_field(f, d))
                        .collect()
                },
            },
            Case {
                kind: SchemaType::Thrift,
                subject: "rec.thrift",
                v1: "struct X { 1: required i32 a, 2: string b, 3: string c }",
                v2: "struct X { 1: required i32 a, 2: string b, 3: string c, 4: i32 d }",
                write: |d, fields| {
                    let mut out: Vec<u8> = fields.iter().flat_map(|f| thrift_field(f, d)).collect();
                    out.push(0);
                    out
                },
            },
            Case {
                kind: SchemaType::Avro,
                subject: "rec.avro",
                v1: r#"{"type":"record","name":"X","fields":[{"name":"a","type":"int"},{"name":"b","type":"string"},{"name":"c","type":"string"}]}"#,
                v2: r#"{"type":"record","name":"X","fields":[{"name":"a","type":"int"},{"name":"b","type":"string"},{"name":"c","type":"string"},{"name":"d","type":"int","default":0}]}"#,
                write: |d, fields| fields.iter().flat_map(|f| avro_field(f, d)).collect(),
            },
        ];

        fn setup(
            svc: &BusService,
            case: &Case,
            validation: topics::ValidationMode,
        ) -> BusCallContext {
            let ctx = test_ctx("org-1");
            registry::register(
                &svc.db,
                svc.instance_id(),
                "org-1",
                case.subject,
                case.kind,
                case.v1,
                Some(Compatibility::None),
                None,
            )
            .unwrap();
            svc.create_topic(
                &ctx,
                "bytes.topic",
                topics::TopicOptions {
                    partitions: Some(1),
                    max_delivery_attempts: Some(1),
                    content_type: Some("application/octet-stream".to_string()),
                    schema_id: Some(case.subject.to_string()),
                    validation: Some(validation),
                    ..Default::default()
                },
            )
            .unwrap();
            ctx
        }

        fn publish_bytes(
            svc: &BusService,
            ctx: &BusCallContext,
            payload: Vec<u8>,
        ) -> Result<PublishResult, BusServiceError> {
            svc.publish(
                ctx,
                "bytes.topic",
                PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records: vec![PublishRecord {
                        key: None,
                        headers: vec![],
                        payload: Bytes::from(payload),
                        timestamp_ms: now_ms(),
                        schema_id: 0,
                        seq: None,
                    }],
                },
            )
        }

        fn rule(
            svc: &BusService,
            direction: field_policies::Direction,
            fields: &[&str],
            required: &[&str],
        ) {
            field_policies::set_policy(
                &svc.db,
                svc.instance_id(),
                "org-1",
                "bytes.topic",
                "any",
                field_policies::SUBJECT_ANY,
                direction,
                &names(fields),
                &names(required),
                &names(&[]),
                &names(&[]),
                field_policies::BusFieldPolicyExpect::Any,
            )
            .unwrap();
        }

        fn peek_one(
            svc: &BusService,
            ctx: &BusCallContext,
            topic: &str,
            offset: u64,
        ) -> FetchedRecordMeta {
            svc.peek(ctx, topic, 0, offset, 1, 4096)
                .unwrap()
                .records
                .remove(0)
        }

        fn update_validation(
            svc: &BusService,
            ctx: &BusCallContext,
            mode: topics::ValidationMode,
        ) -> Result<topics::TopicConfig, BusServiceError> {
            svc.update_topic(
                ctx,
                "bytes.topic",
                topics::TopicOptions {
                    validation: Some(mode),
                    ..Default::default()
                },
            )
        }

        #[test]
        fn a_record_without_a_version_stamp_is_withheld_not_read_with_the_current_version() {
            for case in &CASES {
                let (_tmp, svc) = test_service();
                let ctx = setup(&svc, case, topics::ValidationMode::Off);
                publish_bytes(&svc, &ctx, (case.write)(None, &["a", "b", "c"])).unwrap();
                update_validation(&svc, &ctx, topics::ValidationMode::Dlq).unwrap();
                rule(&svc, field_policies::Direction::Read, &["a"], &[]);
                let seen = peek_one(&svc, &ctx, "bytes.topic", 0);
                assert!(seen.payload.is_empty(), "{:?}", case.kind);
                assert_eq!(seen.schema_id, 0);
            }
        }

        #[test]
        fn a_write_rule_is_not_bypassed_by_publishing_to_the_dead_letter_topic() {
            for case in &CASES {
                let (_tmp, svc) = test_service();
                let ctx = setup(&svc, case, topics::ValidationMode::Dlq);
                rule(
                    &svc,
                    field_policies::Direction::Write,
                    &["a", "b", "c"],
                    &[],
                );
                // The broker's own dead letter lands (and creates the topic).
                publish_bytes(&svc, &ctx, (case.write)(None, &["a", "b", "c"])).unwrap();
                let seen = peek_one(&svc, &ctx, "bytes.topic", 0);
                assert!(
                    matches!(
                        svc.note_delivery_failure(
                            &ctx,
                            "g",
                            "bytes.topic",
                            0,
                            0,
                            &seen,
                            dlq::DlqReason::ConsumerError,
                            "boom",
                        )
                        .unwrap_or_else(|e| panic!("{:?}: {e}", case.kind)),
                        dlq::DlqOutcome::SentToDlq { .. }
                    ),
                    "{:?}",
                    case.kind
                );
                // Version 2 adds `d`, which the rule does not allow.
                registry::register(
                    &svc.db,
                    svc.instance_id(),
                    "org-1",
                    case.subject,
                    case.kind,
                    case.v2,
                    Some(Compatibility::None),
                    None,
                )
                .unwrap();
                let forbidden = (case.write)(Some(9), &["a", "b", "c", "d"]);
                assert!(
                    matches!(
                        publish_bytes(&svc, &ctx, forbidden.clone()),
                        Err(BusServiceError::FieldNotAllowed { .. })
                    ),
                    "{:?}: the rule refuses the record on its own topic",
                    case.kind
                );
                let direct = svc.publish(
                    &ctx,
                    "__dlq.bytes.topic",
                    PublishBatch {
                        partition: Some(0),
                        producer: None,
                        records: vec![PublishRecord {
                            key: None,
                            headers: vec![],
                            payload: Bytes::from(forbidden),
                            timestamp_ms: now_ms(),
                            schema_id: 0,
                            seq: None,
                        }],
                    },
                );
                assert!(
                    matches!(direct, Err(BusServiceError::PermissionDenied { .. })),
                    "{:?}: {direct:?}",
                    case.kind
                );
            }
        }
    }
}
