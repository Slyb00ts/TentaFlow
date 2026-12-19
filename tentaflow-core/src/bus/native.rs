// =============================================================================
// File: bus/native.rs - TentaBus as a native app (plan-app-platform §7 W6).
//       Lifecycle hooks the platform calls per instance: `native_init`
//       provisions the instance's own `tentabus.db`, `native_on_enable`/
//       `native_on_disable` start/stop the engine (and, when a mesh manager
//       is running on this node, replication), `native_teardown_plan`/
//       `native_teardown` preview and execute the uninstall wipe.
//
//       Until this file's `native_on_enable` runs for at least one enabled
//       instance, the production binary holds no running TentaBus engine at
//       all - W4 deliberately removed the process-wide `bus::init` call from
//       `main.rs`, and W5 stashed the mesh manager handle in
//       `replication::router` for exactly this file to pick up.
// =============================================================================

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::Result;
use dashmap::DashMap;

use crate::addon::native_apps::{record_node_status, NativeAppContext, TeardownEntry};
use crate::addon::permissions::{global_permission_checker, PermissionChecker};
use crate::bus::replication::glue::PartitionProvider;
use crate::bus::replication::init::ReplicationInitConfig;
use crate::bus::replication::manager::ReplicationManager;
use crate::bus::replication::router;
use crate::bus::{BusInitConfig, DEFAULT_PUBLISH_ACK_TIMEOUT};
use crate::db::DbPool;
use crate::services::bus_authorizer::InstanceBusAuthorizer;

use super::db;
use super::instance::BusInstanceId;

mod data_dir;

/// `[addon].id` in `bus/app-manifest.toml`, the id `addon::native_apps`
/// registers this package's hooks under.
pub const PACKAGE_ID: &str = BusInstanceId::PACKAGE_ID;

/// `BusInitConfig::retention_interval`'s own doc: "PLAN's own default once
/// wired into real startup is 5 minutes" - this is that wiring.
const DEFAULT_RETENTION_INTERVAL: Duration = Duration::from_secs(300);
/// `BusInitConfig::dedup_expected_rate_per_sec`'s own doc: "PLAN's own
/// default... is 10,000 msg/s".
const DEFAULT_DEDUP_RATE_PER_SEC: u64 = 10_000;
/// `BusInitConfig::partition_handle_lru` stays `None` here - arming it is
/// NOT the one-line change the M2 A9 note implies, and a hazard in
/// `bus::mod` has to be closed first: `partition_access` is pruned only
/// inside a successful eviction; `run_retention_sweep`'s close-out,
/// `delete_topic` and `purge_org` all drop from `partitions` without it, so
/// it grows once per partition ever touched. Whenever the map sits above the
/// cap because candidates keep being skipped, every publish pays a full
/// clone-and-sort of that map - and the 5-minute sweep opens every partition
/// of every topic, so a node past the cap stays there.
///
/// Until that is fixed, `None` keeps M1's unbounded-but-correct behavior.
/// plan-app-platform §8 R7: how many TentaBus engines this node is sized for
/// (the register's own "expected N (2-3)"). Purely advisory - nothing refuses
/// an enable past it; `warn_if_instance_budget_exceeded` names the per-instance
/// cost once at boot and leaves the decision to the operator.
const RECOMMENDED_MAX_INSTANCES: usize = 4;

/// Serializes the WHOLE enable/disable transition, across every TentaBus
/// instance - closes the TOCTOU carried over from W5 (plan-app-platform §7
/// W6's "two defects W5 handed forward" #2): `replication::init` resolves
/// `bus::instance(&id)` at its very top and only calls `set_replication`/
/// `set_assignment_store` at its very end (`init.rs`'s own doc on that
/// function); a concurrent `native_on_disable` racing in that window would
/// stop the engine `init` is still wiring, leaving a router-registered
/// manager serving a stopped engine with no coordinator ever attached. The
/// only two callers that can reach `bus::init_instance`/`stop_instance` for
/// a TentaBus instance in this build are `native_on_enable`/
/// `native_on_disable` themselves (`notify_enabled`'s enable/disable arms,
/// `addon/native_apps.rs`), so a lock held for each hook's ENTIRE body
/// closes the race completely, not just narrows it.
///
/// Global rather than per-instance: enable/disable is admin-toggle/
/// reconcile-rate, never a hot path - mirrors `bus::mod::INIT_INSTANCE_LOCK`'s
/// own reasoning for the same tradeoff on the engine registry itself.
static ENABLE_DISABLE_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// This node's own `ReplicationManager` for every TentaBus instance whose
/// replication `native_on_enable` started. `BusService::replication()` only
/// exposes the trait object `Arc<dyn ReplicationCoordinator>`, which cannot
/// be downcast back to the concrete `Arc<ReplicationManager>`
/// `replication::init::stop` needs - so this module remembers the concrete
/// value directly instead. `native_on_disable`/`native_teardown` (via
/// `native_on_disable`) remove and stop the entry for their own instance;
/// nothing else reads this map. Safe against the enable/disable race
/// `ENABLE_DISABLE_LOCK` closes: an insert (end of a successful enable) and
/// a remove (start of a disable) for the SAME instance can never interleave.
static REPLICATION_MANAGERS: OnceLock<DashMap<BusInstanceId, Arc<ReplicationManager>>> =
    OnceLock::new();

fn replication_managers() -> &'static DashMap<BusInstanceId, Arc<ReplicationManager>> {
    REPLICATION_MANAGERS.get_or_init(DashMap::new)
}

/// A replication start that failed for an instance whose engine runs on a
/// node with its mesh up. Its partitions stay unavailable
/// (`bus::ReplicationState::Awaiting`) while the start is retried in the
/// background (`spawn_init_retry`); the dashboard and the metrics report it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplicationInitFailure {
    /// Failed attempts so far, the first one included.
    pub attempts: u32,
    pub last_error: String,
    /// When the first failed attempt was recorded.
    pub since_ms: i64,
}

static INIT_FAILURES: OnceLock<DashMap<BusInstanceId, ReplicationInitFailure>> = OnceLock::new();

fn init_failures() -> &'static DashMap<BusInstanceId, ReplicationInitFailure> {
    INIT_FAILURES.get_or_init(DashMap::new)
}

/// The failed replication start of `instance_id` still being retried, if any.
pub fn replication_init_failure(instance_id: &BusInstanceId) -> Option<ReplicationInitFailure> {
    init_failures().get(instance_id).map(|e| e.value().clone())
}

/// The background retry of one instance's replication start. `generation`
/// tells a retry that was replaced (a disable and an enable in between) from
/// the one now registered, so it never removes its successor's entry.
struct InitRetry {
    generation: u64,
    cancel: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

static INIT_RETRIES: OnceLock<DashMap<BusInstanceId, InitRetry>> = OnceLock::new();
static INIT_RETRY_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn init_retries() -> &'static DashMap<BusInstanceId, InitRetry> {
    INIT_RETRIES.get_or_init(DashMap::new)
}

/// First wait before another attempt to start an instance's replication.
const INIT_RETRY_FIRST: Duration = Duration::from_secs(1);
/// The longest wait between two attempts.
const INIT_RETRY_CAP: Duration = Duration::from_secs(30);

/// The wait after `failed_attempts` failed starts: doubles from
/// `INIT_RETRY_FIRST` up to `INIT_RETRY_CAP`.
fn init_retry_delay(failed_attempts: u32) -> Duration {
    let exponent = failed_attempts.saturating_sub(1).min(16);
    INIT_RETRY_FIRST
        .saturating_mul(1u32 << exponent)
        .min(INIT_RETRY_CAP)
}

/// Stops the retry of `instance_id`'s replication start and forgets its
/// failure. Called with `ENABLE_DISABLE_LOCK` held (`native_on_disable`).
fn cancel_init_retry(instance_id: &BusInstanceId) {
    if let Some((_, retry)) = init_retries().remove(instance_id) {
        retry.cancel.cancel();
    }
    init_failures().remove(instance_id);
}

/// The instance's own `tentabus.db` (consumer groups, pause state), opened
/// on first use. Everything else - topics, partitions, schemas, field
/// policies, ACLs - stays in the main database (§1.4); nothing else lives
/// here.
pub fn open_db(main_db: &DbPool, org_id: &str, addon_id: &str) -> Result<DbPool> {
    crate::addon::app_db::open(main_db, org_id, addon_id, db::migrate)
}

/// Native init hook: creates the instance's `tentabus.db` and brings its
/// schema up to date. Idempotent - it re-runs on install, on every enable
/// (`native_on_enable` calls it again below), on a replicated
/// install/update (`AddonManager::reconcile_synced_addon`), and on every
/// boot for every ENABLED instance (`AddonManager::start_installed_native_
/// instances`, called from `tentaflow/src/main.rs`). Deliberately does NOT
/// start the engine (`bus::init_instance`) or touch `<data dir>/log/`: a
/// freshly installed instance starts DISABLED (`addon/lifecycle.rs:268-277`),
/// and a disabled bus must not hold flocks on its segments.
///
/// Before anything is opened or created: the data directory has to be the one
/// the instance was started in before (`data_dir`).
pub fn native_init(ctx: &NativeAppContext) -> Result<()> {
    let node_id = crate::sync::runtime::local_node_id();
    guard_fleet_identity(ctx, node_id.clone())?;
    recognise_data_dir(ctx, node_id, |dir| dir.check())?;
    open_db(ctx.db, ctx.org_id, ctx.addon_id)?;
    tracing::info!(
        "native app '{}': TentaBus instance initialized at {:?}",
        ctx.addon_id,
        ctx.data_dir
    );
    Ok(())
}

/// Runs `step` on the instance's data directory, and puts a refusal in the
/// node's status: the callers of the hooks do not all do that.
fn recognise_data_dir(
    ctx: &NativeAppContext,
    node_id: Option<String>,
    step: impl Fn(&data_dir::DataDir<'_>) -> Result<()>,
) -> Result<()> {
    let dir = data_dir::DataDir::new(ctx, node_id, resolve_content_db_path(ctx));
    step(&dir).inspect_err(|e| {
        tracing::error!(instance_id = ctx.addon_id, "{e:#}");
        record_node_status(ctx.db, ctx.addon_id, "init_error", &format!("{e:#}"));
    })
}

/// plan-app-platform §8 R3. Every row this bus writes - topics, partitions,
/// consumer groups, schemas, field policies, ACLs - is keyed by
/// `instance_id = ctx.addon_id`, and the fleet only agrees on that id because
/// `AddonManager::reconcile_synced_addon` recreates the SAME `addons` row on
/// every node. An instance whose row cannot replicate (no matching
/// `addon_packages` row - `repository::addon_is_syncable`'s own join) mints an
/// id no other node will ever hold, so its instance-keyed rows are invisible
/// fleet-wide and its replicated segments address a partition no peer can
/// resolve. On a node that HAS a sync identity that is a data-integrity bug,
/// not a degraded mode: refuse to provision and leave a red `init_error` in the
/// Addons screen rather than start an engine that silently diverges.
///
/// `node_id` is a PARAMETER, not read inside, so both outcomes are testable
/// without booting a real sync runtime. `None` means no sync runtime in this
/// process (single-node tooling, tests): nothing to diverge FROM, so the
/// instance is allowed through unchanged.
///
/// The status row deliberately stays node-local. `record_node_status` writes
/// through `upsert_addon_config_value`, whose sync capture is itself gated on
/// the addon being syncable - so for exactly the instance this guard fires on,
/// other nodes' Addons screens will NOT show the red status. The node with the
/// problem is the node that shows it.
///
/// KNOWN FALSE NEGATIVE. `addon_is_syncable` is false whenever the catalog row
/// is missing, and `bundled::install_native_packages` is failure-tolerant at
/// both levels (`main.rs` only warns on its `Err`, and it logs-and-continues
/// per package). A boot where that reconcile fails therefore refuses every
/// TentaBus instance on this node - turning a transient catalog problem into a
/// bus outage. That is the trade the risk register accepts: divergent
/// instance-keyed rows are silent and permanent, an outage is loud and clears
/// on the next successful boot.
fn guard_fleet_identity(ctx: &NativeAppContext, node_id: Option<String>) -> Result<()> {
    let Some(node_id) = node_id else {
        return Ok(());
    };
    if crate::db::repository::addon_is_syncable(ctx.db, ctx.addon_id)? {
        return Ok(());
    }
    let detail = format!(
        "TentaBus instance '{}' has no addon_packages row, so its install cannot replicate. \
         Its instance id would be local to node {node_id} and every row keyed by it invisible \
         to the rest of the fleet - refusing to provision instead of diverging.",
        ctx.addon_id
    );
    tracing::error!("{detail}");
    // Recorded HERE, not left to the caller: two of the paths into this hook
    // (`lifecycle::install_native_instance` and `native_apps::notify_enabled`)
    // propagate the error without recording any node status of their own.
    record_node_status(ctx.db, ctx.addon_id, "init_error", &detail);
    Err(anyhow::anyhow!("{detail}"))
}

/// Starts the engine, its three background threads (metrics rollup,
/// retention sweeper, audit-flush timer - all three spawned by
/// `bus::init_instance` itself), and - when a mesh manager is running on
/// this node (`replication::router::mesh_manager()`, set by `main.rs` right
/// after the mesh pipeline starts, W5) - replication and the accept-handler
/// registration. Idempotent: `bus::init_instance` returns the already-
/// running engine on a second call, and this function only ever attempts
/// `replication::init` ONCE per instance (guarded by `REPLICATION_MANAGERS`
/// already holding an entry) - a re-run after the mesh case succeeded
/// already is a plain no-op past that check.
///
/// When the mesh is absent (single-node / mesh-disabled build, or this call
/// races AHEAD of mesh startup at boot - `main.rs` starts the mesh AFTER
/// the native-instance boot pass, an ordering gap this hook cannot close
/// from its own side), replication is skipped - exactly today's RF=1
/// behavior, not an error. Review finding F2 (fixed): `main.rs` closes that
/// exact gap right after the mesh starts, via `start_replication_for_
/// already_enabled_instances` below - every already-enabled instance that
/// came up through THIS call with no mesh yet gets one more, deterministic
/// chance to start replication a few lines later in `main.rs`, not only on
/// its next dashboard-toggle/reconcile. A later successful `native_on_
/// enable` call for the SAME instance (e.g. the dashboard toggle, or a
/// second reconcile) still has a chance to pick replication up too, since
/// the `REPLICATION_MANAGERS` guard above only blocks a redundant SECOND
/// attempt, not every attempt after the first one skipped.
pub fn native_on_enable(ctx: &NativeAppContext) -> Result<()> {
    native_on_enable_with(ctx, crate::addon::native_apps::global_settings_cipher())
}

/// `native_on_enable` with the node's settings cipher given (`None`: the node
/// has none to give, a bare test or tooling context).
fn native_on_enable_with(
    ctx: &NativeAppContext,
    settings_cipher: Option<Arc<crate::crypto::SettingsCipher>>,
) -> Result<()> {
    let _guard = ENABLE_DISABLE_LOCK.lock();

    // Re-provisions the content db - cheap and idempotent (`native_init`'s
    // own doc); a reconcile-driven enable may arrive without a prior local
    // `init` call having ever run on this node.
    native_init(ctx)?;

    let instance_id = BusInstanceId::parse(ctx.addon_id).map_err(|e| {
        anyhow::anyhow!(
            "native_on_enable: '{}' is not a valid TentaBus instance id: {e}",
            ctx.addon_id
        )
    })?;

    // Before the engine: from its first record on, only this directory will do.
    recognise_data_dir(ctx, crate::sync::runtime::local_node_id(), |dir| {
        dir.claim()
    })?;

    let local_db = open_db(ctx.db, ctx.org_id, ctx.addon_id)?;
    let bus_dir = ctx.data_dir.join("log");

    // The SAME warm, cached `PermissionChecker` every dispatch request
    // authorizes through (`addon::permissions::global_permission_checker`'s
    // own doc) - never a fresh, empty-cache one, which would deny every
    // `bus.*` permission check until its own background refresh caught up.
    //
    // Review finding F6: in EVERY real production boot this branch is
    // unreachable - `AddonManager::new` (which calls `set_global_
    // permission_checker`) always runs before `AddonManager::
    // start_installed_native_instances` can call this hook, and the
    // manager itself lives for the process's whole lifetime, so the `Weak`
    // cell stays warm for as long as any instance could possibly enable.
    // It IS reachable from a bare test/tooling context that builds a
    // `NativeAppContext` directly, with no `AddonManager` ever
    // constructed - this file's own tests do exactly that. The fallback
    // used to build a `PermissionChecker` and hand it straight to
    // `InstanceBusAuthorizer` with NO `refresh_all()`/`start_background_
    // refresh()` ever called on it: a cache that starts empty and is never
    // populated denies every check FOREVER, not merely "until it warms" -
    // a silent, permanent deny-all that would be very hard to diagnose in
    // whatever unusual boot path actually hits it. Warmed synchronously
    // here (one DB read, the same `refresh_all` `AddonManager::new` itself
    // calls) and kept warm for as long as this authorizer/engine lives
    // (`start_background_refresh`, same 5-minute cadence, when a Tokio
    // runtime is actually available - `PermissionChecker::start_background_
    // refresh` unconditionally `tokio::spawn`s, which panics rather than
    // erroring outside one, so this hook cannot call it unguarded from a
    // plain `#[test]` fn the way this file's own bare-context tests do) -
    // an honest, functioning degraded mode instead of a trap.
    let checker = global_permission_checker().unwrap_or_else(|| {
        tracing::warn!(
            "native_on_enable '{}': no global PermissionChecker registered yet \
             (AddonManager not constructed on this node?) - building and warming a \
             standalone one for this instance's own authorizer",
            ctx.addon_id
        );
        let checker = Arc::new(PermissionChecker::new(ctx.db.clone()));
        checker.refresh_all();
        if tokio::runtime::Handle::try_current().is_ok() {
            checker.start_background_refresh();
        }
        checker
    });
    let authorizer = Arc::new(InstanceBusAuthorizer::new(
        ctx.db.clone(),
        instance_id.clone(),
        checker,
    ));

    // The node's own settings cipher - the one `AddonManager::new` was given
    // and the mesh seals with (the master key of the entry point's data dir:
    // desktop and mobile keep it elsewhere than the default location, and
    // reading the default one would create a stray file). The bus is not
    // refused without it: only the rules that hash a field are, and those
    // hide the field (`field_hash_key`).
    if settings_cipher.is_none() {
        tracing::warn!(
            "native_on_enable '{}': the node's settings cipher is not available - hashed \
             fields stay hidden on this bus until it is",
            ctx.addon_id
        );
    }

    let bridge_cipher = settings_cipher.clone();
    let service = crate::bus::init_instance(BusInitConfig {
        instance_id: instance_id.clone(),
        bus_dir,
        db: ctx.db.clone(),
        local_db,
        authorizer,
        retention_interval: Some(DEFAULT_RETENTION_INTERVAL),
        dedup_expected_rate_per_sec: DEFAULT_DEDUP_RATE_PER_SEC,
        partition_handle_lru: None,
        publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
        settings_cipher,
    })?;

    // A refusal of an earlier start says nothing any more. The dashboard's
    // toggle records no status of its own.
    if crate::addon::native_apps::node_status(ctx.db, ctx.addon_id).as_deref() == Some("init_error")
    {
        record_node_status(ctx.db, ctx.addon_id, "ready", "");
    }

    // The bridges of this instance (PLAN-M5-MOSTKI section 14): the supervisor
    // reads the bridge rows every tick. It holds every bridge on
    // `waiting_for_replication` for as long as the configuration enables a mesh
    // and no coordinator is installed (`router::mesh_expected`), so starting
    // it here, before replication, cannot make a bridge pump as if this node
    // were alone. The same call at boot and on a dashboard enable; idempotent.
    crate::bus::bridge::supervisor::start_for_instance(service.clone(), bridge_cipher);

    if replication_managers().contains_key(&instance_id) {
        return Ok(());
    }

    let Some(mesh) = router::mesh_manager() else {
        if router::mesh_expected() {
            tracing::info!(
                "native_on_enable '{}': the mesh is not up yet - the bus partitions wait \
                 for replication, which starts with the mesh",
                ctx.addon_id
            );
        } else {
            tracing::info!(
                "native_on_enable '{}': no mesh manager on this node - RF=1, replication \
                 skipped (today's single-node behavior)",
                ctx.addon_id
            );
        }
        return Ok(());
    };

    // `replication::init` is async; this hook is not (`NativeAppHooks::
    // on_enable`'s signature). Mirrors `tentanas::native_teardown`'s own
    // `block_in_place` idiom for the same reason - enable/disable is a
    // rare, deliberate transition, not a hot path, so blocking this worker
    // for the length of it is the honest trade.
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::warn!(
            "native_on_enable '{}': no tokio runtime on this thread - replication not \
             started (unit-test context?)",
            ctx.addon_id
        );
        return Ok(());
    };

    try_start_replication(&instance_id, &service, mesh, &handle);
    Ok(())
}

/// Shared tail of `native_on_enable`'s own replication step and
/// `start_replication_for_already_enabled_instances`'s boot-time re-arm
/// (plan-app-platform §8 R10, review finding F2) - both need the exact same
/// `ReplicationInitConfig` construction and success/failure handling, for a
/// `service` that is already running and a `mesh` that is already known to
/// exist. Idempotent via the SAME `REPLICATION_MANAGERS` guard both callers
/// also check up front - calling this twice for an instance that already
/// has a manager is a silent no-op, not a duplicate `ReplicationManager`.
fn try_start_replication(
    instance_id: &BusInstanceId,
    service: &Arc<crate::bus::BusService>,
    mesh: Arc<crate::mesh::iroh_manager::IrohMeshManager>,
    handle: &tokio::runtime::Handle,
) {
    if replication_managers().contains_key(instance_id) {
        return;
    }
    if let Err(e) = attempt_replication(instance_id, service, mesh) {
        // The enable itself stands: topics stay manageable. Its partitions
        // are not served, though - the mesh is up, so the copies here may
        // be replicas of partitions a peer leads, and only a coordinator
        // can tell (`bus::ReplicationState::Awaiting`, set when the engine
        // started). The start is retried in the background.
        tracing::error!(
            "TentaBus '{instance_id}': replication init failed; this node serves none \
             of its bus partitions until replication starts, retrying in the background: {e}"
        );
        spawn_init_retry(instance_id.clone(), Arc::clone(service), handle);
    }
}

/// One attempt to start `instance_id`'s replication. On success the manager
/// is registered and any recorded failure forgotten; a failure is recorded
/// (`replication_init_failure`) and returned. The caller holds
/// `ENABLE_DISABLE_LOCK`.
fn attempt_replication(
    instance_id: &BusInstanceId,
    service: &Arc<crate::bus::BusService>,
    mesh: Arc<crate::mesh::iroh_manager::IrohMeshManager>,
) -> Result<(), String> {
    let local_node_id = mesh.node_id();
    let local_env = crate::services::environment::get_node_environment(service.db());
    let provider: Arc<dyn PartitionProvider> = service.clone();
    let repl_cfg = ReplicationInitConfig {
        db: service.db().clone(),
        mesh,
        instance_id: instance_id.clone(),
        local_node_id,
        local_env,
        provider,
        lease_check_interval: ReplicationInitConfig::DEFAULT_LEASE_CHECK_INTERVAL,
    };
    let handle = tokio::runtime::Handle::try_current()
        .map_err(|_| "no tokio runtime on this thread".to_string())?;
    let result = tokio::task::block_in_place(|| {
        handle.block_on(crate::bus::replication::init::init(repl_cfg))
    });
    match result {
        Ok(manager) => {
            replication_managers().insert(instance_id.clone(), manager);
            init_failures().remove(instance_id);
            Ok(())
        }
        Err(e) => {
            let error = e.to_string();
            let now = now_ms();
            init_failures()
                .entry(instance_id.clone())
                .and_modify(|f| {
                    f.attempts = f.attempts.saturating_add(1);
                    f.last_error = error.clone();
                })
                .or_insert_with(|| ReplicationInitFailure {
                    attempts: 1,
                    last_error: error.clone(),
                    since_ms: now,
                });
            Err(error)
        }
    }
}

/// What one background attempt came to.
enum RetryStep {
    /// Replication runs for the engine the retry was started for.
    Done,
    /// Nothing left to retry for: cancelled, the engine stopped or was
    /// replaced, or the mesh is gone (its return re-arms every instance,
    /// `start_replication_for_already_enabled_instances`).
    Stop,
    Failed(String),
}

/// Keeps starting `instance_id`'s replication after a failed start, with a
/// capped backoff (`init_retry_delay`), until it runs, the instance is
/// disabled (`cancel_init_retry`), or the engine it was started for is no
/// longer the one running. Each attempt runs under `ENABLE_DISABLE_LOCK`
/// and checks `REPLICATION_MANAGERS` first, so an instance never gets a
/// second manager. A retry already running for the same engine is kept.
fn spawn_init_retry(
    instance_id: BusInstanceId,
    service: Arc<crate::bus::BusService>,
    handle: &tokio::runtime::Handle,
) {
    if init_retries()
        .get(&instance_id)
        .is_some_and(|r| !r.cancel.is_cancelled() && !r.task.is_finished())
    {
        return;
    }
    let generation = INIT_RETRY_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cancel = tokio_util::sync::CancellationToken::new();
    let task_cancel = cancel.clone();
    let task_id = instance_id.clone();
    let task = handle.spawn(async move {
        let mut failed = replication_init_failure(&task_id)
            .map(|f| f.attempts)
            .unwrap_or(1);
        loop {
            tokio::select! {
                _ = task_cancel.cancelled() => break,
                _ = tokio::time::sleep(init_retry_delay(failed)) => {}
            }
            let id = task_id.clone();
            let svc = Arc::clone(&service);
            let cancel = task_cancel.clone();
            let step = tokio::task::spawn_blocking(move || {
                let _guard = ENABLE_DISABLE_LOCK.lock();
                if cancel.is_cancelled() {
                    return RetryStep::Stop;
                }
                let same_engine =
                    crate::bus::instance(&id).is_some_and(|current| Arc::ptr_eq(&current, &svc));
                if !same_engine {
                    return RetryStep::Stop;
                }
                if replication_managers().contains_key(&id) {
                    return RetryStep::Done;
                }
                let Some(mesh) = router::mesh_manager() else {
                    return RetryStep::Stop;
                };
                match attempt_replication(&id, &svc, mesh) {
                    Ok(()) => RetryStep::Done,
                    Err(e) => RetryStep::Failed(e),
                }
            })
            .await
            .unwrap_or_else(|e| RetryStep::Failed(format!("retry attempt panicked: {e}")));
            match step {
                RetryStep::Done => {
                    tracing::info!(
                        "TentaBus '{task_id}': replication started after {failed} failed \
                         attempt(s); the bus partitions of this node are served again"
                    );
                    break;
                }
                RetryStep::Stop => break,
                RetryStep::Failed(e) => {
                    failed = replication_init_failure(&task_id)
                        .map(|f| f.attempts)
                        .unwrap_or(failed + 1);
                    if failed % 10 == 1 {
                        tracing::error!(
                            "TentaBus '{task_id}': replication still does not start after \
                             {failed} attempts; its bus partitions stay unavailable: {e}"
                        );
                    } else {
                        tracing::warn!(
                            "TentaBus '{task_id}': replication start retry {failed} failed: {e}"
                        );
                    }
                }
            }
        }
        init_retries().remove_if(&task_id, |_, r| r.generation == generation);
    });
    init_retries().insert(
        instance_id,
        InitRetry {
            generation,
            cancel,
            task,
        },
    );
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// plan-app-platform §8 R10 remediation (review finding F2, BLOCKER):
/// `tentaflow/src/main.rs` calls `AddonManager::start_installed_native_
/// instances` - which runs `native_on_enable` for every already-enabled
/// instance - strictly BEFORE the mesh pipeline starts and `replication::
/// router::set_mesh_manager` runs. Every such instance's own `native_on_
/// enable` call therefore observed `router::mesh_manager() == None` and
/// came up at RF=1 even on a node where a mesh IS configured - replication
/// silently never started for any pre-existing enabled instance across a
/// restart. `main.rs` calls this function ONCE, synchronously, right after
/// `router::set_mesh_manager` (its own call site is right there, no
/// sleep/retry involved - deterministic by construction: the mesh handle
/// is known-set the instant this runs), to re-arm replication for exactly
/// those engines.
///
/// A no-op for:
///  - a build with no mesh configured at all (`router::mesh_manager()` is
///    `None` here too) - the legitimate RF=1 case (R10's own remediation
///    text: "skips replication when absent, which is exactly today's RF=1
///    behaviour"), and a configured mesh that has not started (B1): its
///    engines keep waiting, and the start of the mesh calls this again. No
///    log at all for this case - `native_on_enable`'s own `info!` already
///    covered it once, at enable time, per instance;
///  - an instance whose `native_on_enable` already started replication (a
///    first install/enable happening AFTER mesh startup, or a second call
///    racing this one under `ENABLE_DISABLE_LOCK`) - `REPLICATION_MANAGERS`
///    already holding an entry is the exact idempotency guard `native_on_
///    enable` itself relies on, reused here via `try_start_replication`'s
///    own check.
///
/// When a mesh DOES exist and `replication::init` fails for an instance,
/// `try_start_replication` logs it at `error!`, records the failure for the
/// diagnostics and retries with a capped backoff (B2): its engine keeps
/// refusing its replicated partitions meanwhile.
pub fn start_replication_for_already_enabled_instances() {
    let _guard = ENABLE_DISABLE_LOCK.lock();
    let Some(mesh) = router::mesh_manager() else {
        return;
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::warn!(
            "start_replication_for_already_enabled_instances: no tokio runtime on this \
             thread - replication re-arm skipped"
        );
        return;
    };
    for service in crate::bus::running_instances() {
        let instance_id = match BusInstanceId::parse(service.instance_id()) {
            Ok(id) => id,
            Err(e) => {
                tracing::warn!(
                    "start_replication_for_already_enabled_instances: '{}' is not a valid \
                     TentaBus instance id, skipping: {e}",
                    service.instance_id()
                );
                continue;
            }
        };
        try_start_replication(&instance_id, &service, Arc::clone(&mesh), &handle);
    }
}

/// Starts the replication of every running instance anew once the node has
/// changed its environment: a manager is built for the environment it found
/// and names it on every frame. The partitions are not served in between,
/// which a client retries.
pub fn restart_replication() {
    let _guard = ENABLE_DISABLE_LOCK.lock();
    for service in crate::bus::running_instances() {
        let Ok(instance_id) = BusInstanceId::parse(service.instance_id()) else {
            continue;
        };
        // None running: whatever starts it later reads the environment then.
        let Some((_, manager)) = replication_managers().remove(&instance_id) else {
            continue;
        };
        crate::bus::replication::init::stop(&manager);
        let (Some(mesh), Ok(handle)) = (
            router::mesh_manager(),
            tokio::runtime::Handle::try_current(),
        ) else {
            tracing::error!(
                "TentaBus '{instance_id}': replication cannot start again after the change of \
                 environment, because the mesh is gone; its partitions wait for it"
            );
            continue;
        };
        try_start_replication(&instance_id, &service, mesh, &handle);
    }
}

/// plan-app-platform §8 R7 remediation. `tentaflow/src/main.rs` calls this
/// ONCE, right after `AddonManager::start_installed_native_instances` - the one
/// boot pass that runs `native_on_enable` (and through it `bus::init_instance`)
/// for every enabled instance, so `bus::running_instances()` is complete
/// exactly at that point and nothing else at boot adds to it.
///
/// Deliberately a BOOT warning rather than a per-enable one: a check inside
/// `native_on_enable` would re-fire on every later enable, and would also fire
/// inside the `--lib` test binary, whose engines all share one process-global
/// registry (`bus/mod.rs`'s `running_instances_lists_every_running_engine`
/// documents that sharing). The cost of that choice: enabling a fifth instance
/// from the dashboard mid-session stays silent until the next restart.
///
/// Counts RUNNING engines, not enabled rows. An instance whose
/// `native_on_enable` failed carries an `init_error` node status and none of
/// the threads named in the message, so counting it would over-report the load.
pub fn warn_if_instance_budget_exceeded() {
    if let Some(message) = instance_budget_warning(crate::bus::running_instances().len()) {
        tracing::warn!("{message}");
    }
}

/// Pure half of `warn_if_instance_budget_exceeded`: the threshold and the
/// wording, testable without starting five real engines in a registry the whole
/// test binary shares.
///
/// The intervals are spelled out rather than interpolated because
/// `AUDIT_FLUSH_INTERVAL` and `METRICS_ROLLUP_INTERVAL` are private to
/// `bus/mod.rs`; the message says "three background threads" because that is
/// what the native path always starts (`native_on_enable` always passes a
/// retention interval, so the sweeper is never the missing third).
fn instance_budget_warning(running: usize) -> Option<String> {
    if running <= RECOMMENDED_MAX_INSTANCES {
        return None;
    }
    Some(format!(
        "TentaBus: {running} instances are running on this node, above the {RECOMMENDED_MAX_INSTANCES}          this node is sized for. Each one holds its own fjall database, a writer thread and an flock          per open partition, and three background threads (metrics rollup 1 s, audit flush 60 s,          retention sweep 5 min). Nothing is refused - this is a capacity note."
    ))
}

/// `disable_semantics = "stop"`: stops replication first (both leader and
/// follower runners, plus the router registration - `replication::init::
/// stop`), then the engine itself via `bus::stop_instance`, which now
/// (plan-app-platform §1.2, review finding F1/F5) calls `BusService::
/// shutdown()` on the value the registry removal returns: cancels the
/// three background threads (metrics rollup, retention sweeper,
/// audit-flush timer, all three gated by the same shutdown flag), and
/// eagerly drops every partition handle this engine cached - its own
/// (`partitions`) and every one a still-open `ConsumerHandle` is
/// separately holding (`consumer_partitions`) - so another process could
/// take the segments over. Requests already reject at the gate
/// (`AppUnavailable`); in-flight consumers fail their own authorizer
/// generation re-check on their next fetch/commit.
///
/// Together with `bus::replication::glue`'s `Weak<dyn PartitionProvider>`
/// fix (review finding F1a), this closes the reference cycle that used to
/// keep the disabled instance's `Arc<BusService>` - and the OS-level
/// advisory lock over `<data dir>/log/_meta`, `fjall::Database` is
/// `Arc`-backed internally - alive forever: stopping a replicating
/// instance no longer leaks the engine, and re-enabling the SAME instance
/// no longer risks opening a second `fjall::Database` over the same
/// directory.
///
/// Review finding F3 (closed): a `ConsumerHandle` opened through the WASM
/// host-function surface (`addon::host_functions::bus`) holds its OWN
/// clone of the engine's `offsets` store, entirely independent of the maps
/// `BusService::shutdown()` clears - left open across a disable, it used
/// to keep the SAME `_meta` lock alive for up to that module's own
/// `CONSUMER_IDLE_TIMEOUT` (300 s), which on its own would have defeated
/// F1's fix (the next enable would still race a stale fjall lock). Closed
/// by calling `addon::host_functions::bus::close_consumers_for_instance`
/// here, BEFORE `bus::stop_instance` (so the underlying engine the handle's
/// `fetch`/`commit` calls resolve against is still valid for however long
/// an already-in-flight call takes to finish) - this instance's own open
/// consumers are gone from that registry by the time this function
/// returns, not merely eligible for the idle sweeper to find eventually.
///
/// Idempotent: `close_consumers_for_instance`, `bus::stop_instance`, and a
/// missing `REPLICATION_MANAGERS` entry are all documented no-ops when
/// there is nothing left to do.
///
/// Does NOT touch the bus reactor (`bus::reactor`) directly, and does not
/// need to: `reactor::build_subscriptions` tracks enabled state PER
/// `instance_id` (via `app_gate::instance_enabled`) and reconciles it on
/// every cycle, dropping any subscription whose instance is no longer
/// enabled - so a disabled instance's subscriptions age out on the
/// reactor's own next reconcile pass without this function calling
/// anything reactor-side. `subscription_loop` resolves the specific engine
/// through `bus::instance(&config.instance_id)`, never a global/singleton
/// lookup, so it naturally stops finding an engine once `bus::stop_instance`
/// has removed it from the registry. §1.8's "disable" row lists exactly
/// `bus::stop_instance` + `replication::stop` + `router::unregister` - no
/// explicit reactor call - because the reactor's own reconcile loop is
/// what makes that sufficient.
pub fn native_on_disable(ctx: &NativeAppContext) {
    let _guard = ENABLE_DISABLE_LOCK.lock();
    let Ok(instance_id) = BusInstanceId::parse(ctx.addon_id) else {
        tracing::warn!(
            "native_on_disable: '{}' is not a valid TentaBus instance id - nothing to stop",
            ctx.addon_id
        );
        return;
    };
    cancel_init_retry(&instance_id);
    if let Some((_, manager)) = replication_managers().remove(&instance_id) {
        crate::bus::replication::init::stop(&manager);
    }
    // Review finding F3: closes every WASM-side `ConsumerHandle` this
    // instance's own addons still have open, BEFORE tearing the engine
    // down - see this function's own doc for why the ordering matters.
    crate::addon::host_functions::bus::close_consumers_for_instance(instance_id.as_str());
    // The pumps of the instance's bridges stop before the engine they read
    // and write goes away.
    crate::bus::bridge::supervisor::stop_instance(instance_id.as_str());
    crate::bus::stop_instance(&instance_id);
}

/// The TentaBus instances installed on this node, enabled or not.
pub fn installed_instances(db: &DbPool) -> Result<Vec<String>> {
    let conn = db
        .read()
        .map_err(|e| anyhow::anyhow!("addons: db lock: {e}"))?;
    let mut stmt =
        conn.prepare_cached("SELECT addon_id FROM addons WHERE package_id = ?1 ORDER BY addon_id")?;
    let ids = stmt
        .query_map([PACKAGE_ID], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Runs `work` on the engine of an instance: the one that runs or, for an
/// instance that is disabled or not started yet, one opened for this alone. Data
/// of a deleted topic or organization goes from a disabled instance as well,
/// where it would otherwise wait for somebody to enable it. Blocking.
pub(crate) fn with_engine<T>(
    db: &DbPool,
    addon_id: &str,
    work: impl FnOnce(&crate::bus::BusService) -> T,
) -> Result<T> {
    let instance_id = BusInstanceId::parse(addon_id)
        .map_err(|e| anyhow::anyhow!("'{addon_id}' is not a valid TentaBus instance id: {e}"))?;
    if let Some(running) = crate::bus::instance(&instance_id) {
        return Ok(work(&running));
    }
    // Nothing enables the instance while its files are open here.
    let _guard = ENABLE_DISABLE_LOCK.lock();
    if let Some(running) = crate::bus::instance(&instance_id) {
        return Ok(work(&running));
    }
    let org_id = crate::services::org::DEFAULT_ORG_ID;
    let data_dir = crate::addon::fs_sandbox::addon_data_dir(org_id, addon_id)
        .map_err(|e| anyhow::anyhow!("the data directory of '{addon_id}': {e:?}"))?;
    let engine = crate::bus::BusService::new(BusInitConfig {
        instance_id: instance_id.clone(),
        bus_dir: data_dir.join("log"),
        db: db.clone(),
        local_db: open_db(db, org_id, addon_id)?,
        // Nobody calls through this engine: a checker that was never filled
        // refuses everyone.
        authorizer: Arc::new(InstanceBusAuthorizer::new(
            db.clone(),
            instance_id,
            Arc::new(PermissionChecker::new(db.clone())),
        )),
        retention_interval: None,
        dedup_expected_rate_per_sec: DEFAULT_DEDUP_RATE_PER_SEC,
        partition_handle_lru: None,
        publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
        settings_cipher: None,
    })?;
    let done = work(&engine);
    engine.shutdown();
    Ok(done)
}

/// What one instance keeps of an organization on this node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrgFootprint {
    pub topics: u64,
    pub partitions: u64,
    pub bytes: u64,
    pub groups: u64,
    /// Something could not be read, so there may be more.
    pub at_least: bool,
}

/// Counted from the rows and the files, without opening or making anything. A
/// topic is one by its name: some are here with a row only, some with a directory
/// only.
pub fn org_footprint(db: &DbPool, addon_id: &str, org_id: &str) -> Result<OrgFootprint> {
    let rows = crate::db::repository::bus_topic_list(db, addon_id, org_id)?;
    let running = BusInstanceId::parse(addon_id)
        .ok()
        .and_then(|id| crate::bus::instance(&id));
    let (mut on_disk, groups) = match running {
        Some(service) => (
            crate::bus::topics::org_log_on_disk(service.bus_dir(), org_id),
            Some(crate::db::repository::bus_group_list(service.local_db(), org_id)?.len() as u32),
        ),
        None => {
            let ctx = NativeAppContext {
                db,
                addon_id,
                org_id: crate::services::org::DEFAULT_ORG_ID,
                data_dir: crate::addon::fs_sandbox::addon_data_dir_no_create(
                    crate::services::org::DEFAULT_ORG_ID,
                    addon_id,
                )
                .map_err(|e| anyhow::anyhow!("the data directory of '{addon_id}': {e:?}"))?,
            };
            (
                crate::bus::topics::org_log_on_disk(&ctx.data_dir.join("log"), org_id),
                count_bus_groups(&ctx, Some(org_id)),
            )
        }
    };
    on_disk.topics.extend(rows.into_iter().map(|row| row.name));
    Ok(OrgFootprint {
        topics: on_disk
            .topics
            .iter()
            .filter(|topic| !crate::bus::topics::is_internal(topic))
            .count() as u64,
        partitions: u64::from(on_disk.partitions),
        bytes: on_disk.bytes,
        groups: u64::from(groups.unwrap_or(0)),
        at_least: on_disk.at_least || groups.is_none(),
    })
}

/// Counts rows of one of the six instance-scoped core tables
/// (`table` is always one of this module's own literals, never caller
/// input) for `instance_id`.
fn count_core_rows(db: &DbPool, table: &str, instance_id: &str) -> Result<u32> {
    let conn = db
        .read()
        .map_err(|_| anyhow::anyhow!("{table}: db lock poisoned"))?;
    let count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE instance_id = ?1"),
        rusqlite::params![instance_id],
        |row| row.get(0),
    )?;
    Ok(count as u32)
}

/// Consumer-group row count from the instance's OWN `tentabus.db`
/// (`bus_groups` has no `instance_id` column - the file IS the instance,
/// §1.4). Best-effort: `native_teardown_plan` must work for a disabled, or
/// even never-fully-provisioned, instance, and the dialog must never fail
/// over a missing content db - a fresh install whose `native_init` has not
/// run yet simply reports 0 groups rather than erroring the whole plan.
///
/// Review finding F7 (BLOCKER-adjacent): this used to call `open_db`
/// (`app_db::open`), which - on the common path where `tentabus.db` does
/// not exist yet - CREATES the file and runs the whole migration ladder on
/// it. A "plan" call (called on every uninstall-dialog open, including for
/// an instance nobody has enabled yet) must never have that side effect.
/// This resolves `ctx.data_dir.join(db_file)` - in PRODUCTION the exact
/// path `native_init` itself wrote to (the platform always computes
/// `ctx.data_dir` as `fs_sandbox::addon_data_dir(org_id, addon_id)` before
/// calling any hook, §1.3), so no second call into `fs_sandbox` is needed
/// here - and opens it `SQLITE_OPEN_READ_ONLY` ONLY IF the file already
/// exists on disk; a missing row, an unparseable manifest, no declared
/// `db_file`, or a missing file all fold into the same honest "0 groups",
/// not an error - `native_teardown_plan` must keep working for a disabled,
/// or even never-fully-provisioned, instance. `None`: the file is there and
/// cannot be read.
fn count_bus_groups(ctx: &NativeAppContext, org_id: Option<&str>) -> Option<u32> {
    let Some(db_path) = resolve_content_db_path(ctx) else {
        return Some(0);
    };
    if !db_path.is_file() {
        return Some(0);
    }
    let conn = match rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!(
                "'{}': tentabus.db exists but could not be opened read-only, its consumer \
                 groups are not known: {e}",
                ctx.addon_id
            );
            return None;
        }
    };
    conn.query_row(
        "SELECT COUNT(*) FROM bus_groups WHERE ?1 IS NULL OR org_id = ?1",
        rusqlite::params![org_id],
        |row| row.get::<_, i64>(0),
    )
    .map(|n| n as u32)
    .ok()
}

/// The on-disk path `open_db`/`app_db::open` would resolve for this
/// instance's content database, computed the SAME way (the `addons` row's
/// manifest `native.db_file`, joined onto `ctx.data_dir`) but WITHOUT any
/// of `app_db::open`'s side effects (no `Connection::open` create-if-
/// missing, no migration, no process-global registry insert) - a genuine
/// "where would it be" lookup for `count_bus_groups`'s read-only caller.
/// `None` for anything that would have made `app_db::open` itself fail (no
/// `addons` row, an unparseable manifest, no declared `db_file`) - all of
/// which mean "nothing to count" here, not an error worth surfacing from a
/// plan call.
fn resolve_content_db_path(ctx: &NativeAppContext) -> Option<std::path::PathBuf> {
    let row = crate::db::repository::get_addon(ctx.db, ctx.addon_id)
        .ok()
        .flatten()?;
    let manifest = crate::addon::lifecycle::parse_manifest_toml(&row.manifest_json).ok()?;
    let db_file = manifest
        .native
        .as_ref()
        .and_then(|n| n.db_file.as_deref())?;
    Some(ctx.data_dir.join(db_file))
}

/// Teardown plan (§7 W6), side-effect free - the uninstall dialog calls it
/// on every open, including for a DISABLED instance, so this makes no
/// engine call. `lifecycle::teardown_plan` sizes each returned entry
/// INDEPENDENTLY via `path_size` and the uninstall dialog SUMS `sizeBytes`
/// over every `removed` entry (`www/js/modules/addons/uninstall-dialog.js`),
/// so a second entry whose path is a subset of (or equal to) the data dir
/// would double- or triple-count bytes in the operator-facing total.
///
/// §7 W6's own table lists THREE entries (`tentabus_log` at `<data dir>/log`,
/// `tentabus_data_dir` at `<data dir>`, and `tentabus_core_rows` - marked
/// "(marker)" - also at `<data dir>`), which is exactly that double/triple
/// count: `log/` is a subset of the data dir, and the "marker" entry
/// repeats the data dir's own path a third time with no bytes of its own.
/// The two tests below (`teardown_plan_lists_exactly_one_entry_covering_
/// the_whole_data_dir`, `teardown_plan_has_no_duplicate_paths`) predate W6
/// and lock in the correct behavior instead: ONE entry, ONE path,
/// `path_size` walking the WHOLE data dir (`log/` and `tentabus.db`
/// together) exactly once. Resolution (§0.6 correction #8 anticipated
/// this): `TeardownEntry::description` is widened from `&'static str` to
/// `Cow<'static, str>` so the per-instance row counts the plan's table
/// wanted can be folded into this ONE entry's description as formatted
/// text instead of a second/third entry - the operator still sees every
/// number the plan asked for, the dialog's byte total stays correct, and
/// neither pre-existing test needed to change.
pub fn native_teardown_plan(ctx: &NativeAppContext) -> Result<Vec<TeardownEntry>> {
    let topics = count_core_rows(ctx.db, "bus_topics", ctx.addon_id)?;
    let assignments = count_core_rows(ctx.db, "bus_partition_assignments", ctx.addon_id)?;
    let field_policies = count_core_rows(ctx.db, "bus_field_policies", ctx.addon_id)?;
    let schema_subjects = count_core_rows(ctx.db, "bus_schema_subjects", ctx.addon_id)?;
    let schema_versions = count_core_rows(ctx.db, "bus_schema_versions", ctx.addon_id)?;
    let org_quotas = count_core_rows(ctx.db, "bus_org_quotas", ctx.addon_id)?;
    // Amendment 9f: NOT a hand-rolled `"<instance>/"` prefix - the same
    // length-prefixed codec the ACL write side keys with
    // (`services::bus_authorizer::topic_acl_resource_id`), whose first
    // segment is a genuine prefix of every longer id built from the same
    // leading element (`sync::resource_id::composite_resource_id`'s doc).
    let acl_prefix = crate::sync::resource_id::composite_resource_id(&[ctx.addon_id]);
    let acl_rows = crate::db::repository::resource_permissions::count_topic_acl_by_instance_prefix(
        ctx.db,
        &acl_prefix,
    )?;
    let groups = count_bus_groups(ctx, None).unwrap_or(0);
    let bridges = count_core_rows(ctx.db, "bus_bridges", ctx.addon_id)?;

    let description = format!(
        "instance data directory: log/ (topics, partitions and segments) plus tentabus.db \
         (consumer groups: {groups}, pause state); core rows tracked separately in the \
         platform database: {topics} topics, {assignments} partition assignments, \
         {field_policies} field policies, {schema_subjects} schema subjects, \
         {schema_versions} schema versions, {acl_rows} topic ACL rows, \
         {org_quotas} org quotas, {bridges} bridges (with their keys, key rules and sealed secrets)"
    );
    // W6-i18n-teardown: same counts as `description` above, named for the
    // dashboard's `addon_uninstall.entries.tentabus_data_dir` i18n template
    // (`{name}`/`{name|a|b|c}` placeholders) so the uninstall dialog can show
    // a real localized, correctly-pluralized sentence instead of falling
    // back to the raw English `description`.
    let count_vars = std::collections::BTreeMap::from([
        ("groups".to_string(), groups as i64),
        ("topics".to_string(), topics as i64),
        ("assignments".to_string(), assignments as i64),
        ("field_policies".to_string(), field_policies as i64),
        ("schema_subjects".to_string(), schema_subjects as i64),
        ("schema_versions".to_string(), schema_versions as i64),
        ("acl_rows".to_string(), acl_rows as i64),
        ("org_quotas".to_string(), org_quotas as i64),
        ("bridges".to_string(), bridges as i64),
    ]);
    Ok(vec![TeardownEntry {
        path: ctx.data_dir.clone(),
        kind: "tentabus_data_dir",
        description: description.into(),
        removed: true,
        blocks: false,
        count_vars,
    }])
}

/// Full teardown (§7 W6), run right before the platform wipes the data dir
/// (`lifecycle.rs:429-434`), in order:
/// 1. `native_on_disable` - stop the engine + replication + router
///    unregister (via `replication::stop`), so nothing is still writing to
///    what steps 3-4 are about to delete;
/// 2. `app_db::close` - MANDATORY before the platform's `remove_dir_all`:
///    an open WAL handle blocks it on Windows (`lifecycle.rs:461-463`'s own
///    comment);
/// 3. delete this instance's rows in the six core tables, CHILDREN FIRST
///    (`bus_schema_versions` before `bus_schema_subjects` - the one real
///    FK/cascade relationship among them, see `bus_schema_versions_
///    delete_by_instance`'s doc for why each version still gets its own op
///    instead of relying solely on the cascade), each publishing a sync
///    Delete tombstone so the uninstall propagates fleet-wide instead of
///    resurrecting on the next reconcile - except `bus_org_quotas`, which
///    is node-local and has no ledger resource to tombstone;
/// 4. delete this instance's topic ACL rows the same way (amendment 9f's
///    prefix, not a literal slash-join);
/// 5. bump the schema-registry generation - every node's cached validator
///    for this instance's subjects is now stale;
/// 6. forget which data directory was the instance's (`data_dir`): installed
///    again, it starts in a new one;
/// 7. audit `bus.instance.teardown` with the counts.
///
/// Does NOT remove `<data dir>/log/` itself - the platform removes it with
/// the rest of the data dir right after this call returns.
///
/// Topic incarnations need no step of their own: the incarnation is a
/// column of the `bus_topics` row (step 3; `purge_org` deletes the same
/// rows for one org) and of each placement row, and the per-topic
/// `incarnation` marker file lives in the log directory the platform
/// removes. No other table records topic names past their deletion.
pub fn native_teardown(ctx: &NativeAppContext) -> Result<()> {
    native_on_disable(ctx);
    crate::addon::app_db::close(ctx.addon_id);

    let instance_id = ctx.addon_id;
    // The bridges first (PLAN-M5-MOSTKI 14.8): each org's bridges with their
    // sealed secrets, dedicated keys and per-key rules, through the same
    // delete the org purge uses (so a bridge's capture for the other nodes is
    // recorded the same way). Their pumps were stopped by `native_on_disable`.
    // The instance-wide deletes below then find no key rule of a bridge left.
    let bridge_orgs: std::collections::BTreeSet<String> =
        crate::db::repository::bus_bridges::bus_bridge_list_instance(ctx.db, instance_id)?
            .into_iter()
            .map(|b| b.org_id)
            .collect();
    let mut bridges = 0usize;
    for org in &bridge_orgs {
        bridges += crate::db::repository::bus_bridges::bus_bridge_delete_by_org(
            ctx.db,
            instance_id,
            org,
            None,
            None,
        )?
        .len();
    }
    let topics = crate::db::repository::bus_topics_delete_by_instance(ctx.db, instance_id)?;
    // The data directory goes as a whole: no topic of it is left to clear.
    crate::db::repository::erasures::topic_erasures_forget(ctx.db, instance_id, None)?;
    let assignments =
        crate::db::repository::bus_partition_assignments_delete_by_instance(ctx.db, instance_id)?;
    let field_policies =
        crate::db::repository::bus_field_policies_delete_by_instance(ctx.db, instance_id)?;
    let schema_versions =
        crate::db::repository::bus_schema_versions_delete_by_instance(ctx.db, instance_id)?;
    let schema_subjects =
        crate::db::repository::bus_schema_subjects_delete_by_instance(ctx.db, instance_id)?;
    // Migration v154: this instance's persisted org quotas. No sync
    // tombstone to publish - `bus_org_quotas` is node-local by design (see
    // its DDL comment), so an uninstall only has to erase the local rows.
    let quotas = crate::db::repository::bus_quotas_delete_by_instance(ctx.db, instance_id)?;

    let acl_prefix = crate::sync::resource_id::composite_resource_id(&[instance_id]);
    let acl_rows =
        crate::db::repository::resource_permissions::delete_topic_acl_by_instance_prefix(
            ctx.db,
            &acl_prefix,
        )?;

    crate::bus::schema_registry::bump_generation();
    data_dir::forget(ctx.db, instance_id)?;

    // Best-effort, same convention as every other post-mutation audit call
    // in this codebase (`bus/mod.rs::delete_topic`'s own `log_audit` site):
    // the deletes above already happened either way, and an audit-write
    // failure must not turn an otherwise-successful teardown into a
    // retry-forever instance the operator can no longer remove.
    let _ = crate::db::repository::log_audit(
        ctx.db,
        None,
        Some(ctx.addon_id),
        "bus.instance.teardown",
        Some(ctx.addon_id),
        Some(&format!(
            "topics={topics} partition_assignments={assignments} \
             field_policies={field_policies} schema_subjects={schema_subjects} \
             schema_versions={schema_versions} topic_acl_rows={acl_rows} \
             org_quotas={quotas} bridges={bridges}"
        )),
        None,
        None,
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(
        db: &'a DbPool,
        addon_id: &'a str,
        data_dir: std::path::PathBuf,
    ) -> NativeAppContext<'a> {
        NativeAppContext {
            db,
            addon_id,
            org_id: "default",
            data_dir,
        }
    }

    pub(super) fn test_db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("open mem");
        crate::db::migrations::run(&conn).expect("migrate");
        std::sync::Arc::new(crate::db::Db::from_connection(conn))
    }

    /// Installs a bare `addons` row for `addon_id` so `app_db::open`
    /// (`open_db`/`native_init`/`native_on_enable`) can resolve a
    /// `native.db_file` to open. Deliberately NOT the compiled manifest of
    /// `native_apps::hooks_for("tentabus")`: that reads the compiled-in manifest catalog, which is
    /// EMPTY under `TENTAFLOW_FAST_BUILD=1` (`build.rs` skips addon
    /// bundling) - these are `bus::` tests, gated under the fast build, so
    /// they must not depend on it. `native_apps::test_support::
    /// fixture_manifest_toml` is a pure string generator with no bundling
    /// dependency; its own declared `db_file`/`routes` are irrelevant here -
    /// `app_db::open` only ever reads `native.db_file` off whatever manifest
    /// the row carries, never cross-checks it against `addon_id`/
    /// `package_id`.
    fn install_row(db: &DbPool, addon_id: &str) {
        let manifest = crate::addon::native_apps::test_support::fixture_manifest_toml(false);
        let conn = db.write().expect("write");
        conn.execute(
            "INSERT OR IGNORE INTO addons \
             (addon_id, name, version, package_id, package_version, runtime, is_enabled, \
              manifest_json) \
             VALUES (?1, 'Test TentaBus', '1.0.0', ?2, '1.0.0', 'native', 1, ?3)",
            rusqlite::params![addon_id, PACKAGE_ID, manifest],
        )
        .expect("insert test addons row");
    }

    /// Review finding F8: every test in this module that calls
    /// `native_init`/`native_on_enable` reaches `open_db`/`app_db::open`,
    /// which resolves its content-database DIRECTORY via `fs_sandbox::
    /// addon_data_dir(org_id, addon_id)` - a path derived from the REAL
    /// `paths::tentaflow_home()`, entirely independent of whatever tempdir
    /// a test passes as its own `NativeAppContext::data_dir` (that field
    /// only ever backs the bus LOG directory, `bus_dir = ctx.data_dir.
    /// join("log")`, never the content db). Left unguarded, such a test
    /// writes `tentabus.db` into the developer's/CI runner's real
    /// `~/.tentaflow` (or the checkout's `.runtime/`) tree instead of a
    /// throwaway directory.
    ///
    /// Mirrors the SAME one-shot redirect `bus::mod::tests::
    /// locked_ledger_fixture` and `replication::assignment::tests`'s own
    /// copy already use (that pair's own comment names this exact trio as
    /// "confirmed safe to coexist"): `paths::tentaflow_home()` is a
    /// process-wide `OnceLock`, resolved at most once per test BINARY, so
    /// the FIRST caller anywhere in the (possibly filtered) test run wins
    /// for every test that follows - this redirects it exactly once, to a
    /// tempdir deliberately leaked (`std::mem::forget`) so it outlives
    /// every test using it, not just this function call, and serializes
    /// every caller of any of these three copies against each other via
    /// the SHARED `fs_sandbox::test_home_lock()` mutex.
    fn locked_test_home() -> std::sync::MutexGuard<'static, ()> {
        let guard = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        static INITIALIZED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        if INITIALIZED.get().is_none() {
            let tmp = tempfile::tempdir().expect("tempdir");
            std::env::set_var("HOME", tmp.path());
            std::env::set_var("TENTAFLOW_HOME", tmp.path());
            std::mem::forget(tmp);
            let _ = INITIALIZED.set(());
        }
        guard
    }

    /// A fresh `tentabus-<8hex>` id for every test invocation - see
    /// `locked_test_home`'s doc: a hardcoded literal (this file's OWN
    /// scheme before this fix, F8) collides across the `app_db::
    /// registry()` process-global `DashMap` (keyed by `addon_id` alone) the
    /// moment two tests race under the SAME shared home directory. 8
    /// lowercase hex chars - `BusInstanceId::parse`'s own shape (`bus::
    /// instance`), not `fs_sandbox::unique_test_addon_id`'s 32-char UUID
    /// suffix.
    fn unique_addon_id() -> String {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        format!("tentabus-{}", &hex[..8])
    }

    /// Data of a deleted organization goes from an instance nobody runs, too.
    #[test]
    fn a_disabled_instance_is_counted_and_cleared_like_a_running_one() {
        let _home = locked_test_home();
        let db = test_db();
        let addon_id = unique_addon_id();
        let addon_id = addon_id.as_str();
        install_row(&db, addon_id);
        assert_eq!(installed_instances(&db).unwrap(), [addon_id]);
        let dir = crate::addon::fs_sandbox::addon_data_dir(
            crate::services::org::DEFAULT_ORG_ID,
            addon_id,
        )
        .unwrap()
        .join("log");
        for (org, bytes) in [("org-1", 100), ("org-1-2", 40)] {
            let partition = dir.join(org).join("orders.created").join("p0000");
            std::fs::create_dir_all(&partition).unwrap();
            std::fs::write(partition.join("00000000000000000000.log"), vec![1u8; bytes]).unwrap();
        }
        let held = OrgFootprint {
            topics: 1,
            partitions: 1,
            bytes: 100,
            groups: 0,
            at_least: false,
        };
        assert_eq!(org_footprint(&db, addon_id, "org-1").unwrap(), held);

        // Its groups are in a file nobody can read: there may be more than that.
        let manifest = crate::addon::native_apps::test_support::fixture_manifest_toml(false);
        let manifest = crate::addon::lifecycle::parse_manifest_toml(&manifest).unwrap();
        let groups = dir
            .parent()
            .unwrap()
            .join(manifest.native.unwrap().db_file.unwrap());
        std::fs::write(&groups, b"not a database").unwrap();
        assert_eq!(
            org_footprint(&db, addon_id, "org-1").unwrap(),
            OrgFootprint {
                at_least: true,
                ..held
            }
        );
        std::fs::remove_file(&groups).unwrap();

        let report = with_engine(&db, addon_id, |engine| engine.purge_org("org-1"))
            .unwrap()
            .unwrap();
        assert_eq!((report.topics_deleted, report.bytes_deleted), (1, 100));
        assert!(!dir.join("org-1").exists());
        assert_eq!(org_footprint(&db, addon_id, "org-1-2").unwrap().bytes, 40);
        assert!(
            crate::bus::instance(&BusInstanceId::parse(addon_id).unwrap()).is_none(),
            "it was opened for the work alone"
        );
    }

    /// Regression (TB-08 S4): an organization with one topic and a bridge was
    /// listed with two topics, and its partitions with one too many. The topic
    /// the broker keeps for the state of the bridge is not one of them, though
    /// its data goes with the rest.
    #[test]
    fn a_topic_the_broker_keeps_for_itself_is_not_a_topic_of_the_organization() {
        let _home = locked_test_home();
        let db = test_db();
        let addon_id = unique_addon_id();
        let addon_id = addon_id.as_str();
        install_row(&db, addon_id);
        let dir = crate::addon::fs_sandbox::addon_data_dir(
            crate::services::org::DEFAULT_ORG_ID,
            addon_id,
        )
        .unwrap()
        .join("log")
        .join("org-1");
        for (topic, bytes) in [("orders.created", 100), ("__bus.bridge-status", 10)] {
            let partition = dir.join(topic).join("p0000");
            std::fs::create_dir_all(&partition).unwrap();
            std::fs::write(partition.join("00000000000000000000.log"), vec![1u8; bytes]).unwrap();
        }
        let held = org_footprint(&db, addon_id, "org-1").unwrap();
        assert_eq!((held.topics, held.partitions, held.bytes), (1, 1, 110));
        let report = with_engine(&db, addon_id, |engine| engine.purge_org("org-1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                report.topics_deleted,
                report.partitions_deleted,
                report.bytes_deleted
            ),
            (1, 1, 110)
        );
    }

    /// The data of a deleted topic is on an instance that does not open: nobody
    /// can clear it, and that is what the alarm is for.
    #[test]
    fn a_deleted_topic_of_an_instance_that_does_not_open_raises_the_alarm() {
        use crate::db::repository::erasures;
        use crate::services::org::erasure::{alarms, Eraser};
        let _home = locked_test_home();
        let db = test_db();
        let addon_id = unique_addon_id();
        install_row(&db, &addon_id);
        erasures::topic_erasure_mark_tx(
            &db.write().unwrap(),
            &addon_id,
            "org-1",
            "orders.created",
            1 << 16,
            1,
        )
        .unwrap();
        let manifest = |text: &str| {
            db.write()
                .unwrap()
                .execute(
                    "UPDATE addons SET manifest_json = ?2 WHERE addon_id = ?1",
                    [addon_id.as_str(), text],
                )
                .unwrap();
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let eraser = Eraser::new(db.clone(), None, dir.path().to_path_buf());
        let now = crate::bus::now_ms();

        manifest("");
        runtime.block_on(eraser.round(now));
        assert_eq!(alarms(&db).unwrap().failing, 1);
        assert!(
            erasures::topic_erasures_due(&db, &addon_id, now)
                .unwrap()
                .is_empty(),
            "not tried again at every round"
        );

        manifest(&crate::addon::native_apps::test_support::fixture_manifest_toml(false));
        runtime.block_on(eraser.round(now + 3_600_000));
        assert_eq!(alarms(&db).unwrap().failing, 0);
        assert!(erasures::topic_erasures_due(&db, &addon_id, i64::MAX)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn native_teardown_deletes_only_this_instances_rows() {
        let _home = locked_test_home();
        let db = test_db();
        let tmp_a = tempfile::tempdir().expect("tempdir a");
        let tmp_b = tempfile::tempdir().expect("tempdir b");
        let addon_a = unique_addon_id();
        let addon_b = unique_addon_id();
        let addon_a = addon_a.as_str();
        let addon_b = addon_b.as_str();

        for (addon_id, topic) in [(addon_a, "a.topic"), (addon_b, "b.topic")] {
            crate::db::repository::bus_topic_create(
                &db,
                &crate::db::repository::DbBusTopic {
                    instance_id: addon_id.to_string(),
                    org_id: "org-1".to_string(),
                    name: topic.to_string(),
                    partitions: 1,
                    retention_ms: 0,
                    retention_bytes: 0,
                    cleanup_policy: "delete".to_string(),
                    delivery: "at_least_once".to_string(),
                    idempotency_key: None,
                    dedup_window_ms: 0,
                    max_delivery_attempts: 1,
                    retry_backoff_ms: 0,
                    schema_id: None,
                    validation: "none".to_string(),
                    content_type: "application/json".to_string(),
                    replication_factor: 1,
                    acks: "leader".to_string(),
                    durability: "async".to_string(),
                    max_inline_bytes: 1_048_576,
                    compression: "none".to_string(),
                    environment: "prod".to_string(),
                    created_at_ms: 0,
                    updated_at_ms: 0,
                    durability_class: None,
                    generation: 0,
                    description: Some(String::new()),
                    created_by: None,
                    ack_guarantee: None,
                },
            )
            .expect("create topic");
            crate::db::repository::resource_permissions::set(
                &db,
                "topic",
                &crate::sync::resource_id::composite_resource_id(&[addon_id, "org-1", topic]),
                "user",
                "u1",
                "deny",
            )
            .expect("seed acl row");
        }
        std::fs::write(tmp_b.path().join("marker"), b"b-untouched").expect("seed marker");

        install_row(&db, addon_a);
        install_row(&db, addon_b);
        let ctx_a = ctx(&db, addon_a, tmp_a.path().to_path_buf());
        let ctx_b = ctx(&db, addon_b, tmp_b.path().to_path_buf());
        native_on_enable(&ctx_a).expect("enable A");
        native_on_enable(&ctx_b).expect("enable B");

        native_teardown(&ctx_a).expect("teardown A");

        let remaining_topics: Vec<String> = {
            let conn = db.read().expect("read");
            let mut stmt = conn.prepare("SELECT instance_id FROM bus_topics").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(
            remaining_topics,
            vec![addon_b.to_string()],
            "B's topic row must survive A's teardown"
        );

        let acl_rows_b =
            crate::db::repository::resource_permissions::count_topic_acl_by_instance_prefix(
                &db,
                &crate::sync::resource_id::composite_resource_id(&[addon_b]),
            )
            .expect("count B's acl rows");
        assert_eq!(acl_rows_b, 1, "B's ACL row must survive A's teardown");

        let acl_rows_a =
            crate::db::repository::resource_permissions::count_topic_acl_by_instance_prefix(
                &db,
                &crate::sync::resource_id::composite_resource_id(&[addon_a]),
            )
            .expect("count A's acl rows");
        assert_eq!(acl_rows_a, 0, "A's own ACL row must be gone");

        assert!(
            tmp_b.path().join("marker").exists(),
            "B's data dir must be untouched by A's teardown"
        );
        assert!(
            crate::bus::instance(&BusInstanceId::parse(addon_a).unwrap()).is_none(),
            "A's own engine must be stopped by its own teardown"
        );
        assert!(
            crate::bus::instance(&BusInstanceId::parse(addon_b).unwrap()).is_some(),
            "B's running engine must survive A's teardown untouched"
        );

        native_on_disable(&ctx_b);
    }

    /// Owner decision P14, for the bus: a node whose data directory was
    /// emptied, or whose volume is not mounted, runs no engine on it - it would
    /// lead its partitions from an empty log. Nothing is created there and the
    /// node's status says what is wrong and where. Removing the instance ends
    /// that: installed again, it starts in a new directory.
    #[test]
    fn a_node_runs_no_engine_on_an_emptied_data_directory() {
        let _home = locked_test_home();
        let db = test_db();
        let tmp = tempfile::tempdir().expect("tempdir");
        let addon_id = unique_addon_id();
        let id = BusInstanceId::parse(&addon_id).expect("instance id");
        let (dir, volume) = (tmp.path().join("data"), tmp.path().join("volume"));
        std::fs::create_dir(&dir).expect("data dir");
        install_row(&db, &addon_id);
        let ctx = ctx(&db, &addon_id, dir.clone());
        let status = || -> String {
            let conn = db.read().expect("read");
            conn.query_row(
                "SELECT value FROM addon_config WHERE addon_id = ?1 AND key LIKE '__node_status/%'",
                rusqlite::params![addon_id],
                |row| row.get(0),
            )
            .expect("a status")
        };
        native_on_enable(&ctx).expect("the first start");
        native_on_disable(&ctx);

        std::fs::rename(&dir, &volume).expect("unmount");
        std::fs::create_dir(&dir).expect("the mount point");
        for start in [native_init, native_on_enable] {
            start(&ctx).expect_err("an empty directory");
            assert!(crate::bus::instance(&id).is_none(), "an engine runs");
            assert_eq!(std::fs::read_dir(&dir).expect("read").count(), 0);
            let status = status();
            assert!(status.contains("init_error"), "{status}");
            assert!(status.contains("probably not mounted"), "{status}");
            assert!(status.contains(dir.to_str().expect("utf-8")), "{status}");
        }

        std::fs::remove_dir(&dir).expect("remove");
        std::fs::rename(&volume, &dir).expect("mount");
        native_on_enable(&ctx).expect("the volume is back");
        assert!(crate::bus::instance(&id).is_some());
        assert!(status().contains("ready"), "{}", status());

        native_teardown(&ctx).expect("teardown");
        std::fs::remove_dir_all(&dir).expect("the platform removes the directory");
        std::fs::create_dir(&dir).expect("and creates it again");
        native_on_enable(&ctx).expect("installed again");
        native_on_disable(&ctx);
    }

    /// A teardown takes the instance's bridges with it (PLAN-M5-MOSTKI 14.8):
    /// the rows, their sealed secrets, the dedicated keys and the keys' own
    /// rules, for every org, counted in the plan and in the audit row - and
    /// only this instance's.
    #[test]
    fn native_teardown_deletes_the_bridges_of_this_instance_only() {
        use crate::bus::bridge::model::{
            BridgeConfig, BridgeKind, BridgeRoute, BridgeSecret, RouteDirection,
        };
        use crate::bus::bridge::store::{self, Actor};

        let _home = locked_test_home();
        let db = test_db();
        let tmp_a = tempfile::tempdir().expect("tempdir a");
        let addon_a = unique_addon_id();
        let addon_b = unique_addon_id();
        let (addon_a, addon_b) = (addon_a.as_str(), addon_b.as_str());
        install_row(&db, addon_a);
        install_row(&db, addon_b);
        let actor = Actor {
            user_id: Some("admin-1"),
            node_id: None,
        };
        let config = || BridgeConfig {
            name: "lab".to_string(),
            kind: BridgeKind::Mqtt,
            environment: "dev".to_string(),
            endpoint: serde_json::json!({"hosts": ["broker.example"], "port": 1883})
                .as_object()
                .unwrap()
                .clone(),
            tls: Default::default(),
            auth: Default::default(),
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
        };
        let cipher = crate::crypto::SettingsCipher::new(&[7u8; 32]);
        let mut keys = Vec::new();
        {
            let conn = db.write().expect("write");
            for org in ["org-1", "org-2"] {
                conn.execute(
                    "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                     VALUES (?1, ?1, ?1, datetime('now'))",
                    rusqlite::params![org],
                )
                .expect("org");
            }
        }
        for (addon, org) in [(addon_a, "org-1"), (addon_a, "org-2"), (addon_b, "org-1")] {
            let row = store::create_bridge(&db, addon, org, &config(), actor, &[]).expect("bridge");
            store::secret_set(
                &db,
                &cipher,
                addon,
                org,
                &row.bridge_id,
                "password",
                BridgeSecret::new("s3cret".to_string()),
                actor,
            )
            .expect("secret");
            crate::bus::topics::create_topic(
                &db,
                addon,
                org,
                "orders.created",
                crate::bus::topics::TopicOptions::default(),
                tentaflow_protocol::environment::NodeEnvironment::Prod,
                1_000,
            )
            .expect("topic");
            crate::bus::field_policies::set_policy(
                &db,
                addon,
                org,
                "orders.created",
                "api_key",
                &row.key_uid,
                crate::bus::field_policies::Direction::Read,
                &["id".to_string()].into_iter().collect(),
                &Default::default(),
                &Default::default(),
                &Default::default(),
                crate::bus::field_policies::BusFieldPolicyExpect::Any,
            )
            .expect("rule");
            keys.push((addon.to_string(), row.key_uid));
        }
        let count =
            |sql: &str| -> i64 { db.read().unwrap().query_row(sql, [], |r| r.get(0)).unwrap() };
        let ctx_a = ctx(&db, addon_a, tmp_a.path().to_path_buf());

        let plan = native_teardown_plan(&ctx_a).expect("plan");
        assert_eq!(plan[0].count_vars.get("bridges"), Some(&2));
        assert!(plan[0].description.to_string().contains("2 bridges"));
        assert_eq!(
            count("SELECT COUNT(*) FROM bus_bridges"),
            3,
            "the plan deletes nothing"
        );

        native_teardown(&ctx_a).expect("teardown A");

        assert_eq!(count("SELECT COUNT(*) FROM bus_bridges"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM bus_bridge_secrets"), 1);
        assert_eq!(
            count(&format!(
                "SELECT COUNT(*) FROM bus_bridges WHERE instance_id = '{addon_b}'"
            )),
            1,
            "B's bridge survives A's teardown"
        );
        for (addon, key) in &keys {
            let key_rows = count(&format!(
                "SELECT COUNT(*) FROM api_keys WHERE uid = '{key}'"
            ));
            let rule_rows = count(&format!(
                "SELECT COUNT(*) FROM bus_field_policies WHERE subject_id = '{key}'"
            ));
            let expected = i64::from(addon == addon_b);
            assert_eq!(key_rows, expected, "the dedicated key of {addon}");
            assert_eq!(rule_rows, expected, "the per-key rule of {addon}");
        }
        let audit: String = db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = 'bus.instance.teardown' \
                 ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .expect("audit row");
        assert!(audit.contains("bridges=2"), "{audit}");
    }

    // `make_test_mesh_manager` now lives in
    // `bus::replication::test_support` (shared with `router.rs`'s and
    // `replication::init`'s test modules - it used to be copy-pasted three
    // times, see that module's doc). Every test below only ever needs
    // `router::set_mesh_manager`/`replication::init` to see a live mesh
    // handle, never an actual peer dial.

    struct AllowAll;
    impl crate::bus::BusAuthorizer for AllowAll {
        fn authorize(
            &self,
            _ctx: &crate::bus::BusCallContext,
            _action: crate::bus::BusAction,
            _topic: &str,
        ) -> Result<(), crate::bus::BusServiceError> {
            Ok(())
        }
        fn authorize_group(
            &self,
            _ctx: &crate::bus::BusCallContext,
            _action: crate::bus::BusAction,
            _topic: &str,
            _group: &str,
        ) -> Result<(), crate::bus::BusServiceError> {
            Ok(())
        }
        fn generation(&self) -> u64 {
            0
        }
    }

    /// Held by the tests that set the mesh of this process: one that ends takes
    /// its mesh with it, and another would find none.
    static PROCESS_MESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A running engine for a fresh instance id, as `native_on_enable` starts
    /// one, waiting for its coordinator as on a node whose mesh is configured.
    fn awaiting_engine(tmp: &tempfile::TempDir) -> (BusInstanceId, Arc<crate::bus::BusService>) {
        let id = BusInstanceId::parse(&unique_addon_id()).expect("valid id");
        let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
        crate::bus::db::migrate(&local_conn).expect("migrate local db");
        let svc = crate::bus::init_instance(BusInitConfig {
            instance_id: id.clone(),
            bus_dir: tmp.path().join("log"),
            db: test_db(),
            local_db: Arc::new(crate::db::Db::from_connection(local_conn)),
            authorizer: Arc::new(AllowAll),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: None,
        })
        .expect("engine");
        svc.await_replication();
        (id, svc)
    }

    /// B2: a replication start that fails once (the assignment read hits a
    /// transient error) used to leave the instance without a coordinator until
    /// the next restart or disable/enable, its partitions refused the whole
    /// time. The start is retried in the background: one failure, then a
    /// running coordinator, with no restart, exactly one manager, and the
    /// failure visible while it lasted.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_replication_start_is_retried_until_it_runs() {
        let _mesh = PROCESS_MESH.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, svc) = awaiting_engine(&tmp);
        let mesh = crate::bus::replication::test_support::make_test_mesh_manager().await;
        crate::bus::replication::init::fail_initial_assignment_reads(&id, 1);

        {
            let _guard = ENABLE_DISABLE_LOCK.lock();
            try_start_replication(
                &id,
                &svc,
                Arc::clone(&mesh),
                &tokio::runtime::Handle::current(),
            );
        }
        assert!(!replication_managers().contains_key(&id));
        assert!(
            svc.replication().is_none(),
            "no coordinator after the failed start"
        );
        let failure = replication_init_failure(&id).expect("the failed start is reported");
        assert_eq!(failure.attempts, 1);
        assert!(failure.last_error.contains("injected"), "{failure:?}");

        // The retry needs the mesh the node runs; this test's own handle.
        crate::bus::replication::router::set_mesh_manager(&mesh);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while svc.replication().is_none() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            svc.replication().is_some(),
            "the retry never installed the coordinator"
        );
        let manager = replication_managers()
            .get(&id)
            .map(|m| Arc::clone(m.value()))
            .expect("exactly one manager is registered");
        assert!(
            replication_init_failure(&id).is_none(),
            "the failure is cleared"
        );
        // Another start for the same instance adds no second manager.
        {
            let _guard = ENABLE_DISABLE_LOCK.lock();
            try_start_replication(
                &id,
                &svc,
                Arc::clone(&mesh),
                &tokio::runtime::Handle::current(),
            );
        }
        let again = replication_managers()
            .get(&id)
            .map(|m| Arc::clone(m.value()))
            .expect("manager");
        assert!(Arc::ptr_eq(&manager, &again));

        {
            let _guard = ENABLE_DISABLE_LOCK.lock();
            cancel_init_retry(&id);
            if let Some((_, manager)) = replication_managers().remove(&id) {
                crate::bus::replication::init::stop(&manager);
            }
            crate::bus::stop_instance(&id);
        }
    }

    /// A node that changed its environment replicates in the new one at once:
    /// the manager that named the old one on every frame is stopped and
    /// another takes its place.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replication_started_again_names_the_new_environment() {
        use tentaflow_protocol::environment::NodeEnvironment;
        let _mesh = PROCESS_MESH.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, svc) = awaiting_engine(&tmp);
        let mesh = crate::bus::replication::test_support::make_test_mesh_manager().await;
        crate::bus::replication::router::set_mesh_manager(&mesh);
        {
            let _guard = ENABLE_DISABLE_LOCK.lock();
            try_start_replication(
                &id,
                &svc,
                Arc::clone(&mesh),
                &tokio::runtime::Handle::current(),
            );
        }
        let manager = || {
            replication_managers()
                .get(&id)
                .map(|m| Arc::clone(m.value()))
                .expect("a manager runs")
        };
        let before = manager();
        assert_eq!(before.local_env(), NodeEnvironment::Prod);

        crate::services::environment::set_node_environment(svc.db(), NodeEnvironment::Test)
            .expect("the node is of another environment");
        tokio::task::spawn_blocking(restart_replication)
            .await
            .expect("restart");

        let after = manager();
        assert!(!Arc::ptr_eq(&before, &after));
        assert!(before.shutdown_token().is_cancelled());
        assert_eq!(after.local_env(), NodeEnvironment::Test);
        let installed = svc.replication().expect("a coordinator");
        assert!(std::ptr::addr_eq(
            Arc::as_ptr(&installed),
            Arc::as_ptr(&after)
        ));

        let _guard = ENABLE_DISABLE_LOCK.lock();
        if let Some((_, manager)) = replication_managers().remove(&id) {
            crate::bus::replication::init::stop(&manager);
        }
        crate::bus::stop_instance(&id);
    }

    /// B2: disabling the instance stops the retry - no manager appears after
    /// the disable, even once the start would succeed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_disable_cancels_the_replication_start_retry() {
        let _mesh = PROCESS_MESH.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let (id, svc) = awaiting_engine(&tmp);
        let mesh = crate::bus::replication::test_support::make_test_mesh_manager().await;
        crate::bus::replication::router::set_mesh_manager(&mesh);
        // More failures than the retry can use before the cancel lands, so a
        // stray early attempt cannot start replication either.
        crate::bus::replication::init::fail_initial_assignment_reads(&id, 3);
        {
            let _guard = ENABLE_DISABLE_LOCK.lock();
            try_start_replication(
                &id,
                &svc,
                Arc::clone(&mesh),
                &tokio::runtime::Handle::current(),
            );
        }
        let task = {
            let _guard = ENABLE_DISABLE_LOCK.lock();
            let retry = init_retries()
                .remove(&id)
                .map(|(_, r)| r)
                .expect("a retry runs");
            retry.cancel.cancel();
            init_failures().remove(&id);
            retry.task
        };
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the cancelled retry ends")
            .expect("the retry task does not panic");
        assert!(!replication_managers().contains_key(&id));
        assert!(svc.replication().is_none());
        crate::bus::stop_instance(&id);
    }
}
