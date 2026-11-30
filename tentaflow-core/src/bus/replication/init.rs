// =============================================================================
// File: bus/replication/init.rs - M2 replication startup/shutdown (agent G)
// =============================================================================
//
// The one function `tentaflow/src/main.rs` (coordinator) calls after mesh
// startup to bring M2 replication up on this node, and its shutdown twin.
// Builds the real production wiring (`glue::GlueLeaderFactory`/
// `GlueFollowerFactory`/`AuditLogReplAudit`, `assignment::
// SqliteLedgerAssignmentStore`, `manager::IrohTransport`) around
// `manager::ReplicationManager`, installs it as the mesh's `ALPN_BUS`
// accept handler, replays this node's existing assignments, and spawns the
// three background loops a running `ReplicationManager` needs (lease
// watchdog, mesh-disconnect forwarding, ledger-materialization poll - see
// each loop's own doc below for why each exists and, for the last one,
// why it is a poll rather than a push).
//
// LEDGER MATERIALIZATION SIGNAL (M2 simplification, PLAN-M2 §3 item 3):
// there is no "core resource materialized" hook anywhere in `sync::
// core_materializer`/`sync::runtime` this file could subscribe to instead
// - `core_materializer::apply_core_operation` is a plain synchronous
// function called from the ledger's own apply path with no observer
// callback, event channel, or `tokio::sync::watch` of any kind threaded
// through it. Adding one is a `sync/*` change outside this task's
// exclusive file list (`bus/replication/**` only). The documented
// fallback below - polling `bus_assignment_list_for_node` every 1 s and
// diffing `(leader_epoch, updated_at_ms)` per partition - is therefore
// the M2 answer; a future wave that adds a real materialization hook can
// replace `spawn_assignment_poll_loop` with a subscriber without changing
// this function's public signature.
//
// WHAT THE POLL IS NO LONGER THE ONLY THING FOR (wave 3, agent G2): a 1 s
// poll is fine for state that can wait a second, and fatal for a leader
// already dialing in on the wrong millisecond of that second - which is
// what made `tests/process_three_node_bus_failover.rs`'s smoke test publish
// into `isr=1, required=2` while every node's own `ROLE` already said
// Leader/Follower. `ReplicationManager::accept_stream` therefore now
// resolves its own registry miss against the same materialized rows
// (`manager::await_local_assignment`, bounded by `manager::ASSIGNMENT_AWAIT`)
// instead of bouncing the Hello, so an inbound stream no longer depends on
// this loop's timing at all. What this loop still owns, and only it owns:
// assignments NOBODY has dialed - a restarted node catching up on
// partitions it leads, whose followers are the ones dialing nothing.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use tentaflow_protocol::environment::NodeEnvironment;

use crate::bus::instance::BusInstanceId;
use crate::bus::replication::assignment::{PartitionAssignment, SqliteLedgerAssignmentStore};
use crate::bus::replication::follower::FollowerConfig;
use crate::bus::replication::forward::ForwardedPublishHandler;
use crate::bus::replication::glue::{
    AuditLogReplAudit, GlueFollowerFactory, GlueLeaderFactory, PartitionProvider,
};
use crate::bus::replication::leader::LeaderConfig;
use crate::bus::replication::manager::{
    IrohTransport, ReplicationManager, ReplicationManagerConfig, Transport,
};
use crate::bus::replication::metrics::LeaderMetrics;
use crate::bus::replication::router;
use crate::bus::replication::{election, manager as manager_mod};
use crate::bus::ReplicationCoordinator;
use crate::db::DbPool;
use crate::mesh::iroh_manager::{IrohMeshEvent, IrohMeshManager};

/// Every input `init` needs, gathered in one place so `tentaflow/src/
/// main.rs` has a single call site.
pub struct ReplicationInitConfig {
    pub db: DbPool,
    pub mesh: Arc<IrohMeshManager>,
    /// plan-app-platform §1.6/W5 review finding D1/D7: the caller must
    /// STATE which instance it is starting replication for, not leave this
    /// function to guess. Before this field existed, `init` bound the new
    /// manager to `bus::global()` - "whichever single engine happens to be
    /// running" - which is exactly wrong once a second instance exists:
    /// racing `native_on_enable` calls resolve `global()` to instance A
    /// while wiring up instance B's manager (A's `publish` then reads B's
    /// registry - cross-instance data inside one process), and once both
    /// engines are up `global()` returns `None` and the newer manager
    /// silently gets no coordinator at all (RF=1 semantics on a replicated
    /// topic, no error surfaced). `init` now resolves `bus::instance(&id)`
    /// with this field and fails outright if that engine is not running -
    /// see `init`'s own doc.
    pub instance_id: BusInstanceId,
    pub local_node_id: String,
    pub local_env: NodeEnvironment,
    /// The contract with agent S - see `glue::PartitionProvider`'s own
    /// doc. `bus::mod::BusService` is the real implementor. `init` checks
    /// this provider's own `instance_id()` against `instance_id` above and
    /// fails if they disagree - two sources of truth for the same fact
    /// must never be allowed to drift silently.
    pub provider: Arc<dyn PartitionProvider>,
    /// Lease-watchdog poll cadence (PLAN-M2 §3 default: 500 ms). Also
    /// reused as the ledger-materialization poll's own cadence would be
    /// too tight for that purpose (that loop hardcodes 1 s - see its own
    /// doc); this field is deliberately narrow to the one PLAN-M2 pins a
    /// number for.
    pub lease_check_interval: Duration,
}

impl ReplicationInitConfig {
    /// PLAN-M2 §3's own default (500 ms) for `lease_check_interval`.
    pub const DEFAULT_LEASE_CHECK_INTERVAL: Duration = Duration::from_millis(500);
}

/// Ledger-materialization poll cadence (module doc's "M2 simplification").
/// Not `pub`/configurable: a fixed 1 s is the documented tradeoff, not a
/// tunable production knob.
const ASSIGNMENT_POLL_INTERVAL: Duration = Duration::from_secs(1);

#[cfg(test)]
type PreWiringHook = Arc<dyn Fn(&BusInstanceId) + Send + Sync>;

/// Test-only interleave hook for `init`'s wiring-point re-validation (see
/// that call site's own comment). It fires in the one window a test cannot
/// reach any other way deterministically: everything `init` builds is built
/// and its background loops are already spawned, and the engine it resolved
/// at the top has not been wired yet. `#[cfg(test)]` throughout, so neither
/// this cell nor its call site exists in a release build.
#[cfg(test)]
static PRE_WIRING_HOOK: parking_lot::Mutex<Option<PreWiringHook>> = parking_lot::Mutex::new(None);

#[cfg(test)]
fn fire_pre_wiring_hook(id: &BusInstanceId) {
    // Cloned out from under the lock before the call: a hook exists to call
    // back into `bus`/`replication` (stopping the instance is the whole
    // point of the only one there is), and holding this cell's lock across
    // that would be a lock-ordering hazard for no benefit.
    let hook = PRE_WIRING_HOOK.lock().clone();
    if let Some(hook) = hook {
        hook(id);
    }
}

/// Brings M2 replication up on this node: builds the production
/// `ReplicationManager` wiring, installs the `ALPN_BUS` accept handler,
/// replays this node's existing partition assignments, spawns the
/// lease-check/mesh-event/assignment-poll background loops, and installs
/// the manager as `cfg.instance_id`'s OWN `BusService` engine's
/// `ReplicationCoordinator`/assignment store (`bus::instance(&cfg.
/// instance_id)`, never `bus::global()` - `ReplicationInitConfig::
/// instance_id`'s own doc explains why `global()` is unsafe here: it names
/// "whichever single engine is running", not "this manager's engine").
///
/// The engine lookup happens FIRST, before anything else this function
/// builds (transport, ledger store, manager, router registration,
/// background loops): `bus::instance` returning `None` means the engine
/// this manager is meant to serve is not running yet - a startup-order bug
/// in the caller (W6's `native_on_enable` must run `bus::init_instance`
/// before `replication::init` for the same instance), surfaced as a hard
/// error here rather than a `warn` log and a manager left running with no
/// coordinator. Failing before any allocation also means an error return
/// leaks nothing: no router registration, no background loop, no ledger
/// handle to clean up.
///
/// That first lookup is a check, not a hold. The wiring at the bottom of
/// this function therefore re-resolves the same id and installs the
/// coordinator only while the registry entry it resolved is still the very
/// `Arc` looked up here - under the registry's own shard guard, so a
/// `bus::stop_instance` cannot slip between that re-check and the two
/// `set_*` calls it guards. Read that call site's own comment for the
/// bound on what this covers: it says nothing about a stop landing after
/// this function RETURNS, which is `bus::native::ENABLE_DISABLE_LOCK`'s job
/// and not this function's.
///
/// An engine that disappeared (or was stopped and restarted) inside the
/// build window makes this function `bail!` instead of wiring. The "an
/// error return leaks nothing" contract above is weaker on THAT path than
/// on the two early ones: `stop` has run, so nothing stays routable to this
/// manager and nothing is wired into a `BusService` - but cancellation is
/// asynchronous (the three spawned loops, and the `ledger_store` clone the
/// assignment poll holds, live until each task next polls its `select!`)
/// and the mesh's shared `ALPN_BUS` accept handler stays installed for the
/// other instances. The teardown is complete, not instantaneous.
pub async fn init(cfg: ReplicationInitConfig) -> anyhow::Result<Arc<ReplicationManager>> {
    if cfg.provider.instance_id() != cfg.instance_id.as_str() {
        anyhow::bail!(
            "replication::init: cfg.instance_id ({}) does not match \
             cfg.provider.instance_id() ({}) - this ReplicationInitConfig was built \
             for the wrong engine",
            cfg.instance_id,
            cfg.provider.instance_id()
        );
    }
    let svc = crate::bus::instance(&cfg.instance_id).ok_or_else(|| {
        anyhow::anyhow!(
            "replication::init: no BusService engine running for instance '{}' - \
             `bus::init_instance` must run before `replication::init` for this instance \
             (startup-order bug upstream, not a degraded mode to warn through)",
            cfg.instance_id
        )
    })?;

    let transport: Arc<dyn Transport> = Arc::new(IrohTransport::new(Arc::clone(&cfg.mesh)));

    // `SqliteLedgerAssignmentStore` is the ONLY store wired here (PLAN-M2
    // §3's "+ `FjallLedgerAdmission` fallback" is available in
    // `manager.rs` but deliberately unused by this function): it already
    // implements BOTH `AssignmentStore` and `LedgerAdmission` (`manager.
    // rs`'s "Alternate real AssignmentStore/LedgerAdmission" section) by
    // reaching `sync::runtime` internally, so this function needs no
    // separately-injected `Arc<dyn SyncLedgerStore>` at all - one fewer
    // required `ReplicationInitConfig` field than PLAN-M2 §3's literal
    // sketch, and one fewer thing for a caller to wire correctly.
    let ledger_store = Arc::new(SqliteLedgerAssignmentStore::new(cfg.db.clone()));

    let metrics = Arc::new(LeaderMetrics::new());
    let leader_factory = Arc::new(GlueLeaderFactory::new(
        cfg.local_node_id.clone(),
        cfg.local_env,
        Arc::clone(&cfg.provider),
        Arc::clone(&transport),
        LeaderConfig::default(),
        Arc::clone(&metrics),
    ));
    let audit = Arc::new(AuditLogReplAudit::for_instance(
        cfg.db.clone(),
        cfg.local_node_id.clone(),
        cfg.instance_id.as_str(),
    ));
    let follower_factory = Arc::new(
        GlueFollowerFactory::new(
            cfg.local_node_id.clone(),
            cfg.local_env,
            Arc::clone(&cfg.provider),
            FollowerConfig::default(),
        )
        .with_audit(audit.clone()),
    );

    // `cfg.instance_id` (checked against `cfg.provider.instance_id()`
    // above) is the ONE source of instance identity from here down -
    // `ReplicationManagerConfig::instance_id`, the `router::register` key,
    // and every `ledger_store` call below all key off the exact same
    // typed value, never re-derived from the provider a second time.
    let instance_id = cfg.instance_id.as_str().to_string();

    let manager = ReplicationManager::new(ReplicationManagerConfig {
        instance_id: instance_id.clone(),
        local_node_id: cfg.local_node_id.clone(),
        local_env: cfg.local_env,
        transport,
        ledger: ledger_store.clone(),
        assignments: ledger_store.clone(),
        leader_factory,
        follower_factory,
        audit,
        leo_query_timeout: election::LEO_QUERY_TIMEOUT,
        majority_await_timeout: election::MAJORITY_AWAIT_TIMEOUT,
    });

    // Installed before `router::register`: a `ProduceForward` that reached
    // the manager earlier would be refused for want of a handler.
    manager.set_forward_handler(Arc::downgrade(&svc) as Weak<dyn ForwardedPublishHandler>);

    // W5 review round 2 finding 1: this fallible read MUST run before
    // `router::register` below, not after - the doc two paragraphs up
    // promises "an error return leaks nothing: no router registration, no
    // background loop", and that was false while this `?` sat after
    // `register`: a transient SQLite busy/locked here returned `Err` with
    // the manager already installed in `router`'s global `MANAGERS` table
    // and reachable from inbound `Hello`/`LeoQuery` streams, while the
    // caller (seeing `Err`) never holds the `Arc` and can never call
    // `replication::stop` to unregister it - a half-live participant with
    // no lease watchdog, no mesh-disconnect loop, no assignment poll, and
    // `set_replication`/`set_assignment_store` never called, that the
    // ledger's lease machinery has no way to supervise or reap.
    let initial = ledger_store.list_for_node(&instance_id, &cfg.local_node_id)?;

    router::register(&cfg.mesh, cfg.instance_id.clone(), Arc::clone(&manager)).await;

    for assignment in initial {
        manager.apply_assignment(assignment).await;
    }

    spawn_lease_check_loop(Arc::clone(&manager), cfg.lease_check_interval);
    spawn_peer_liveness_loop(Arc::clone(&manager), Arc::clone(&cfg.mesh));
    // The loop above only sees events from now on; the peers the mesh is
    // already connected to would read as unreachable until their next one.
    // Seeded after the loop started, and without overwriting what it has
    // already recorded: an event is newer than this snapshot.
    manager.seed_connected_peers(&cfg.mesh.connected_peers().await);
    spawn_assignment_poll_loop(
        Arc::clone(&manager),
        Arc::clone(&ledger_store),
        instance_id,
        cfg.local_node_id.clone(),
    );
    spawn_leader_spread_loop(Arc::clone(&manager), Arc::downgrade(&svc));
    spawn_leader_return_loop(Arc::clone(&manager), Arc::downgrade(&svc));

    #[cfg(test)]
    fire_pre_wiring_hook(&cfg.instance_id);

    // W6 review finding (TOCTOU): `svc` was resolved by `cfg.instance_id`
    // at the very top of this function, and everything between there and
    // here - transport, ledger store, manager, the fallible
    // `list_for_node` read, `router::register`, the assignment replay, the
    // three background loops - runs without any hold on the engine
    // registry, so the engine `svc` names may have been stopped meanwhile.
    // Holding the registry across all of that setup would be its own,
    // worse defect (a registry lock spanning fjall/SQLite I/O and a mesh
    // await), so the check moves down here instead - and is taken TOGETHER
    // with the wiring it guards, not before it:
    //
    // `instances().get(..)` hands back that entry's shard read guard, and
    // `bus::stop_instance` removes through `instances().remove(..)`, a
    // write on the same shard. So a stop cannot land between this check
    // and the two `set_*` calls below: either it completed first (this
    // `get` then sees no entry, or a different `Arc` for a re-enabled
    // instance, and the wiring aborts) or it waits until the guard drops,
    // by which point the coordinator is installed and the caller is about
    // to be told so. Nothing fallible or blocking runs under the guard -
    // both setters are plain in-memory `parking_lot::RwLock` writes on
    // `BusService` (`bus::mod`'s `set_replication`/`set_assignment_store`)
    // and neither reads the engine registry, so this cannot deadlock
    // against `init_instance`/`stop_instance`.
    //
    // Identity, not mere presence: `bus::init_instance` builds a BRAND-NEW
    // `BusService` for a re-enabled instance, so a stop→start cycle inside
    // the window must fail this check too - the manager was built for the
    // engine that is now gone, not for its replacement. `Arc::ptr_eq`
    // decides that correctly here because our own `svc` clone keeps the old
    // allocation alive for the whole call, so a later `Arc::new(BusService
    // ::new(..))` cannot be handed its address.
    //
    // What this does NOT do, and must not be read as doing: it says nothing
    // about a `bus::stop_instance` landing AFTER this function returns.
    // That one still stops an engine this manager is wired into, and the
    // caller has not yet put the manager anywhere `native_on_disable` can
    // find it (`native.rs`'s `try_start_replication` only inserts into
    // `REPLICATION_MANAGERS` once `init` returns). What rules that out in
    // production is `bus::native::ENABLE_DISABLE_LOCK`, held for the entire
    // body of `native_on_enable`,
    // `start_replication_for_already_enabled_instances` and
    // `native_on_disable` - outside `#[cfg(test)]` those are the only
    // callers of `bus::stop_instance` and the only path into this function.
    // This block is defense in depth UNDER that lock, never a replacement
    // for it: deleting `ENABLE_DISABLE_LOCK` on the strength of what is
    // written here would reopen the race on the caller's side of the
    // return, where this function has no reach at all.
    let wired = {
        let registered = crate::bus::instances().get(&cfg.instance_id);
        let same_engine = registered
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current.value(), &svc));
        if same_engine {
            // `svc` is `cfg.instance_id`'s OWN engine - never
            // `bus::global()` (`ReplicationInitConfig::instance_id`'s doc
            // explains why that would be wrong here). Without
            // `set_assignment_store`, `create_topic`'s assignment-proposal
            // block (`bus::mod`'s `self.assignment_store()`) is permanently
            // `None` on every production node - `set_replication` alone
            // wires the coordinator (role/preflight/snapshot), not the
            // store `create_topic` proposes new partition assignments into.
            // A live krytyk pass on M2 found the registry never got its
            // first row on a real cluster even after the `local_node_id`
            // bootstrap fix landed, because this call was simply missing.
            svc.set_replication(Arc::clone(&manager) as Arc<dyn ReplicationCoordinator>);
            svc.set_assignment_store(ledger_store.clone());
        }
        drop(registered);
        same_engine
    };
    if !wired {
        // `stop` tears down what this function built: it removes the
        // manager from `router`'s demux table (identity-checked, so it
        // cannot unregister a manager some concurrent re-enable already
        // installed under the same id) and cancels the shutdown token the
        // three loops spawned above select on. Two things it deliberately
        // does not do, and the doc on this function says so too:
        // cancellation is asynchronous, so those tasks - and with them the
        // `ledger_store` clone `spawn_assignment_poll_loop` captured - run
        // until each next polls its `select!`; and the `ALPN_BUS` accept
        // handler `router::register` installed on `cfg.mesh` stays
        // installed, which is correct, since it is shared by every instance
        // and routes on the frame's own id (`router::register`'s own doc).
        stop(&manager);
        anyhow::bail!(
            "replication::init: instance '{}' stopped (or restarted) while its replication \
             manager was being built - wiring aborted and the half-built manager torn down \
             rather than left driving an engine that is no longer registered",
            cfg.instance_id
        );
    }

    Ok(manager)
}

/// Shuts M2 replication down on this node: cancels every background loop
/// `init` spawned and stops every partition this node currently leads or
/// follows (`ReplicationManager::shutdown`'s own doc - flushes each
/// stopped partition's persisted meta best-effort). Does NOT clear
/// `BusService::set_replication` - a `BusService` observing a coordinator
/// whose partitions have all stopped degrades to `NotLeader`/`NoAssignment`
/// on every call already (`preflight`/`role` both read the now-empty
/// registry), the same effective behavior `set_replication(None)` would
/// produce if that method existed, without this function needing a second
/// handle back into `bus::mod` just to call it.
///
/// Also removes this instance from `router`'s demux table (§7 W5): a
/// stopped manager must not keep answering `Hello`/`LeoQuery` frames from
/// its now-empty registry. Parse failure here would mean this manager's
/// own `instance_id` was never a valid `BusInstanceId` to begin with - it
/// could not have been `router::register`ed in the first place, so there
/// is nothing to unregister; logged rather than panicking, since shutdown
/// must not fail partway through on a manager that was never routable.
///
/// W5 review round 2 finding 4: `router::unregister` runs BEFORE
/// `manager.shutdown()`, not after. A frame arriving for `id` after
/// removal falls into `route_stream`'s existing unknown-instance arm
/// (immediate `UnknownInstance`/zeroed reply, no different from an id that
/// was never registered).
///
/// Do NOT reorder these two. Round 3 review corrected the reason this
/// ordering matters, and the corrected reason is much stronger than the
/// one first written here: `shutdown` (`manager.rs:505-515`) does NOT
/// empty the registry - it only `take()`s `leader`/`follower` out of each
/// surviving `PartitionEntry`. So with shutdown first, a `Hello` arriving
/// in the window still finds its entry, still matches on epoch, still
/// reaches `Verdict::Accept` (`manager.rs:777`), and `follower_factory
/// .spawn` (`manager.rs:794`) starts a BRAND-NEW `FollowerRunner` on a
/// manager that was just stopped: replication feeding a disabled
/// instance's partitions, with the shutdown token already cancelled and no
/// lease watchdog to supervise it. That is follower resurrection, not the
/// mere `ASSIGNMENT_AWAIT` latency an earlier version of this comment
/// claimed - and a reader who believes the latency story will happily
/// reorder these lines while wiring `native_on_disable` in W6.
pub fn stop(manager: &Arc<ReplicationManager>) {
    match BusInstanceId::parse(manager.instance_id()) {
        // plan-app-platform §7 W6 carried-over finding #1: identity-checked
        // removal (`Arc::ptr_eq`), not a plain by-id `unregister` - see
        // `router::unregister_if_current`'s own doc for why an enable→
        // disable→enable cycle needs this.
        Ok(id) => router::unregister_if_current(&id, manager),
        Err(e) => tracing::warn!(
            error = %e,
            "replication::stop: this manager's own instance_id does not parse as a \
             BusInstanceId - it cannot have been router::register()ed, skipping unregister"
        ),
    }
    manager.shutdown();
}

/// PLAN-M2 §3 (`lease_check_interval`, default 500 ms): periodically scans
/// every partition this node follows for an expired leader lease and
/// starts an election for it (`ReplicationManager::check_leases`'s own
/// doc). Ends when `manager.shutdown_token()` is cancelled.
fn spawn_lease_check_loop(manager: Arc<ReplicationManager>, interval: Duration) {
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = ticker.tick() => {
                    // "Is the role this node holds still valid?": a leader a
                    // peer has proved stale steps down, and so does a leader
                    // that no quorum has acknowledged for a whole lease.
                    manager.check_stale_leadership().await;
                    manager.check_quorum_leases().await;
                    manager.check_alone_rules().await;
                    // A follower whose leader stopped refreshing the lease
                    // elects. Each election runs in a task of its own
                    // (`check_leases` only starts them), so one that waits
                    // for a silent peer holds back none of the checks above.
                    manager.check_leases().await;
                }
            }
        }
    });
}

/// PLAN-M2 §1b/§3: forwards `IrohMeshEvent::PeerDisconnected` into
/// `ReplicationManager::on_peer_disconnected` - the lease-expiry
/// ACCELERATOR (never the only signal; `manager.rs`'s own doc), so a
/// follower whose leader's mesh connection just dropped does not always
/// have to wait out the full lease before starting an election. The same
/// loop feeds the manager's view of which peers are reachable
/// (`ReplicationManager::on_mesh_event`: connects, heartbeats and accepted bus
/// connections), which
/// `snapshot` reports and topic placement reads. Ends when
/// `manager.shutdown_token()` is cancelled OR the mesh's own event
/// broadcaster closes (mesh shutdown already implies replication shutdown
/// is imminent).
fn spawn_peer_liveness_loop(manager: Arc<ReplicationManager>, mesh: Arc<IrohMeshManager>) {
    let shutdown = manager.shutdown_token();
    let mut rx = mesh.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                event = rx.recv() => match event {
                    Ok(event) => manager.on_mesh_event(&event),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // A missed disconnect event only costs the
                        // ACCELERATION this loop provides - the real
                        // `leader_lease_ms` watchdog (`follower.rs`)
                        // still fires on its own regardless. What
                        // reachability reports needs the real state back:
                        // read it again from the mesh.
                        manager.reconcile_connected_peers(&mesh.connected_peers().await);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    });
}

/// How long a registered partition must stay out of the ledger's listing
/// before it is forgotten. A joining replica's stream can adopt an entry from
/// a `Hello` seconds ahead of its row reaching this node's ledger, and
/// forgetting it then tears the stream down for a redial.
const UNLISTED_FORGET_AFTER: Duration = Duration::from_secs(10);

/// Partitions that stayed out of the ledger's listing for this node for
/// `UNLISTED_FORGET_AFTER`, over at least two polls. The poll's own record of
/// what it applied misses a partition another path applied (a `Hello` that
/// read its row from the ledger, a promotion), and a topic deleted right after
/// such an apply left an entry nothing ever dropped: the node kept electing
/// for a topic that no longer existed.
///
/// Forgetting resets what the node earned for the partition (its catch-up
/// flag), which is acceptable: it only makes a node that restarted before
/// the others prove again that it holds what they acknowledged, and at RF 3
/// and up a majority of logs decides anyway.
#[derive(Default)]
struct UnlistedPartitions {
    since: HashMap<manager_mod::PartitionKey, Instant>,
}

impl UnlistedPartitions {
    fn forgettable(
        &mut self,
        now: Instant,
        registered: impl IntoIterator<Item = manager_mod::PartitionKey>,
        listed: &std::collections::HashSet<manager_mod::PartitionKey>,
    ) -> Vec<manager_mod::PartitionKey> {
        let unlisted: std::collections::HashSet<_> = registered
            .into_iter()
            .filter(|key| !listed.contains(key))
            .collect();
        self.since.retain(|key, _| unlisted.contains(key));
        let mut forget = Vec::new();
        for key in unlisted {
            match self.since.get(&key) {
                Some(first) if now.saturating_duration_since(*first) >= UNLISTED_FORGET_AFTER => {
                    self.since.remove(&key);
                    forget.push(key);
                }
                Some(_) => {}
                None => {
                    self.since.insert(key, now);
                }
            }
        }
        forget
    }
}

/// How long after start the node first looks at whether the one-off spread of
/// existing topics is due: the replication streams and the peers' features
/// need a moment to be known.
const LEADER_SPREAD_FIRST_LOOK: Duration = Duration::from_secs(60);

/// How often it looks again until the spread has been made (or another node
/// makes it).
const LEADER_SPREAD_LOOK_INTERVAL: Duration = Duration::from_secs(30);

/// How often a node that has nothing to do about the spread looks again: a
/// single-node install, a node that is not the one that runs it. Cheap, and
/// rarely changes.
const LEADER_SPREAD_IDLE_INTERVAL: Duration = Duration::from_secs(600);

/// The pause after a run that left something that may work next time:
/// doubled from one minute, capped at half an hour.
const LEADER_SPREAD_RETRY_START: Duration = Duration::from_secs(60);
const LEADER_SPREAD_RETRY_CAP: Duration = Duration::from_secs(1800);

/// How long to wait after `status`; `None` once the spread is done. `retries`
/// counts the runs that asked to be repeated so far.
fn leader_spread_pause(
    status: &crate::bus::leader_balance::SpreadStatus,
    retries: u32,
) -> Option<Duration> {
    use crate::bus::leader_balance::SpreadStatus;
    match status {
        SpreadStatus::Done => None,
        SpreadStatus::NotTheRunner | SpreadStatus::NotYet("no_replication") => {
            Some(LEADER_SPREAD_IDLE_INTERVAL)
        }
        SpreadStatus::NotYet(_) => Some(LEADER_SPREAD_LOOK_INTERVAL),
        SpreadStatus::Retry => Some(
            LEADER_SPREAD_RETRY_START
                .saturating_mul(1u32 << retries.saturating_sub(1).min(16))
                .min(LEADER_SPREAD_RETRY_CAP),
        ),
    }
}

/// TB-04 P4: the spread of existing topics after an upgrade
/// (`BusService::run_post_upgrade_spread`). It is due once every node of the
/// instance advertises the features moving leaders needs, and runs on the
/// node with the lowest id; this loop only asks, until the answer is that it
/// has been done. Ends with the manager, or with the engine.
fn spawn_leader_spread_loop(manager: Arc<ReplicationManager>, svc: Weak<crate::bus::BusService>) {
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(LEADER_SPREAD_FIRST_LOOK) => {}
        }
        let mut retries = 0u32;
        loop {
            let Some(engine) = svc.upgrade() else {
                return;
            };
            // Planning and moving block on the ledger and on other nodes.
            let status =
                tokio::task::spawn_blocking(move || engine.run_post_upgrade_spread()).await;
            let pause = match status {
                Ok(status) => {
                    if matches!(status, crate::bus::leader_balance::SpreadStatus::Retry) {
                        retries += 1;
                    }
                    match leader_spread_pause(&status, retries) {
                        Some(pause) => pause,
                        None => return,
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "leader spread: the look failed");
                    LEADER_SPREAD_LOOK_INTERVAL
                }
            };
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = tokio::time::sleep(pause) => {}
            }
        }
    });
}

/// TB-04 K6: the automatic return of topics to their preferred leaders
/// (`BusService::leader_return_tick`). The tick samples the in-sync sets every
/// `sample_interval` and decides at most every `decision_interval`; this loop
/// only calls it. Ends with the manager, or with the engine.
fn spawn_leader_return_loop(manager: Arc<ReplicationManager>, svc: Weak<crate::bus::BusService>) {
    let shutdown = manager.shutdown_token();
    // Every row, this node's own included: subscribed before the first tick,
    // so a row that arrives while it runs is not missed.
    let mut applied = super::assignment::subscribe_any_row_applied();
    tokio::spawn(async move {
        loop {
            let Some(engine) = svc.upgrade() else {
                return;
            };
            let timing = engine.leader_return_timing();
            let looked_at = Instant::now();
            let stopping = shutdown.clone();
            // The tick blocks on the ledger and on other nodes.
            let tick = tokio::task::spawn_blocking(move || {
                engine.leader_return_tick_at(std::time::Instant::now(), &|| stopping.is_cancelled())
            })
            .await;
            let (pause, idle) = match tick {
                Ok(
                    crate::bus::leader_return::LeaderReturnTick::NoReplication
                    | crate::bus::leader_return::LeaderReturnTick::SingleNode,
                ) => (timing.idle_interval, true),
                Ok(_) => (timing.sample_interval, false),
                Err(e) => {
                    tracing::warn!(error = %e, "leader return: the tick failed");
                    (timing.sample_interval, false)
                }
            };
            if !sleep_until_next_look(
                pause,
                idle,
                (timing.sample_interval, looked_at),
                &mut applied,
                &shutdown,
            )
            .await
            {
                return;
            }
        }
    });
}

/// Sleeps `pause` before the next look of the return rule, and `false` when
/// the node is shutting down. A loop that found nothing to watch (`idle`: one
/// node, no replication) sleeps long, so it also ends the sleep when an
/// assignment row is materialized, a peer's or its own: that row may be the
/// second node it was waiting for, or the topic this node has just created.
/// Otherwise a node whose first look came before them would not look again
/// for the whole idle interval, five minutes by default, and the return of a
/// topic to its preferred node would wait for it. The early look comes no
/// sooner than `min_gap` after the previous one (`pace`: that gap and when
/// the previous look began), so a burst of rows is one look, not many.
async fn sleep_until_next_look(
    pause: Duration,
    idle: bool,
    pace: (Duration, Instant),
    applied: &mut tokio::sync::watch::Receiver<u64>,
    shutdown: &tokio_util::sync::CancellationToken,
) -> bool {
    let (min_gap, looked_at) = pace;
    tokio::select! {
        _ = shutdown.cancelled() => false,
        _ = tokio::time::sleep(pause) => true,
        _ = applied.changed(), if idle => {
            let wait = min_gap.saturating_sub(looked_at.elapsed());
            tokio::select! {
                _ = shutdown.cancelled() => false,
                _ = tokio::time::sleep(wait) => true,
            }
        }
    }
}

/// Resolves when the assignment poll is due: its tick, or an assignment row
/// materialized since the last poll (a transfer to this node is acted on at
/// once, not up to a tick later).
async fn next_poll(
    ticker: &mut tokio::time::Interval,
    applied: &mut tokio::sync::watch::Receiver<u64>,
) {
    tokio::select! {
        _ = ticker.tick() => {}
        _ = applied.changed() => {}
    }
}

/// Module doc's "LEDGER MATERIALIZATION SIGNAL" section: polls this node's
/// assignments every `ASSIGNMENT_POLL_INTERVAL` and applies any that
/// changed (new partition, or an existing one whose `(leader_epoch,
/// updated_at_ms)` moved - the cheapest correct "did this row change"
/// check available without a real change-data-capture hook, since
/// `leader_epoch` alone would miss an ISR-only update and `updated_at_ms`
/// alone would miss two updates landing in the same millisecond).
/// `ReplicationManager::apply_assignment` is itself idempotent against a
/// truly-unchanged assignment (its own doc), so an extra reconciliation
/// here on a tied poll is harmless, not just cheap. Each apply it does make
/// also wakes any `accept_stream` parked in
/// `ReplicationManager::await_local_assignment` for that partition, so a
/// row this loop materializes is acted on immediately rather than at the
/// parked stream's next re-read tick.
fn spawn_assignment_poll_loop(
    manager: Arc<ReplicationManager>,
    store: Arc<SqliteLedgerAssignmentStore>,
    instance_id: String,
    local_node_id: String,
) {
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut known: HashMap<manager_mod::PartitionKey, (u32, i64)> = HashMap::new();
        let mut unlisted = UnlistedPartitions::default();
        let mut ticker = tokio::time::interval(ASSIGNMENT_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut applied = super::assignment::subscribe_rows_applied();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = next_poll(&mut ticker, &mut applied) => {
                    let rows = tokio::task::block_in_place(|| store.list_for_node(&instance_id, &local_node_id));
                    let rows: Vec<PartitionAssignment> = match rows {
                        Ok(rows) => rows,
                        Err(e) => {
                            tracing::warn!(error = %e, "replication: assignment poll failed");
                            continue;
                        }
                    };
                    let listed: std::collections::HashSet<manager_mod::PartitionKey> = rows
                        .iter()
                        .map(|a| (a.org_id.clone(), a.topic.clone(), a.partition))
                        .collect();
                    for a in rows {
                        let key = (a.org_id.clone(), a.topic.clone(), a.partition);
                        let fingerprint = (a.leader_epoch, a.updated_at_ms);
                        if known.get(&key) == Some(&fingerprint) {
                            continue;
                        }
                        known.insert(key, fingerprint);
                        manager.apply_assignment(a).await;
                    }
                    // `list_for_node` only returns rows naming this node, so a
                    // partition this node stopped replicating (its row
                    // deleted with the topic, or rewritten without this node)
                    // simply disappears from it - `apply_assignment` never
                    // sees a `NotReplica` row from here.
                    let dropped: Vec<manager_mod::PartitionKey> = known
                        .keys()
                        .filter(|k| !listed.contains(*k))
                        .cloned()
                        .collect();
                    for key in dropped {
                        known.remove(&key);
                        manager.forget_partition(&key);
                    }
                    for key in unlisted.forgettable(Instant::now(), manager.registered_partitions(), &listed) {
                        known.remove(&key);
                        manager.forget_partition(&key);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::replication::follower::FollowerStores;
    use crate::bus::replication::frames::ReplProducerMark;
    use crate::bus::topics::Acks;
    use crate::bus::ReplError;
    use crate::db::Db;
    use crate::mesh::iroh_manager::IrohMeshConfig;
    use crate::mesh::security::MeshSecurity;
    use tentaflow_bus::Partition;

    // W5 review round 2 (the reviewer's own flagged gap): `init`'s two
    // fail-hard guards - id-mismatch, missing-engine - were exercised only
    // through `tests/process_three_node_bus_failover.rs`, the one binary
    // with two deterministic PRE-EXISTING failures unrelated to either
    // guard (confirmed by re-running the same two tests against an
    // unmodified pre-W5 `4689cee55` worktree - identical failure, zero
    // code from this file present). The fail-hard path itself had never
    // executed inside a PASSING test. These two do that directly, with no
    // dependency on mesh networking actually completing a handshake or on
    // any convergence timing at all.

    /// A `PartitionProvider` whose only real behaviour is reporting a fixed
    /// `instance_id()`. Both tests below only ever reach `init`'s two
    /// guards, both of which run before `cfg.provider.partition()`/
    /// `follower_stores()`/`producer_mark_for()`/`topic_acks()` could ever
    /// be called - a fake this thin is sufficient, and means neither test
    /// needs a real `BusService`/on-disk engine to prove either guard.
    struct FakeProvider(String);
    impl PartitionProvider for FakeProvider {
        fn instance_id(&self) -> &str {
            &self.0
        }
        fn partition(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _topic_generation: u64,
        ) -> Result<Partition, ReplError> {
            unimplemented!("fixture: init must bail before this is ever called")
        }
        fn follower_stores(&self) -> FollowerStores {
            unimplemented!("fixture: init must bail before this is ever called")
        }
        fn producer_mark_for(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _base_offset: u64,
        ) -> Option<ReplProducerMark> {
            unimplemented!("fixture: init must bail before this is ever called")
        }
        fn topic_acks(&self, _org: &str, _topic: &str) -> Option<Acks> {
            unimplemented!("fixture: init must bail before this is ever called")
        }
    }

    // `make_test_mesh_manager` now lives in `super::test_support` (shared
    // with `router.rs`'s and `bus::native`'s test modules - it used to be
    // copy-pasted three times, see that module's doc). `cfg.mesh` is a
    // required `Arc<IrohMeshManager>` field, but neither test below ever
    // reaches the code that dials or accepts on it (both guards fire
    // before `router::register` even sees `cfg.mesh`).
    use super::super::test_support::make_test_mesh_manager;

    fn empty_db() -> DbPool {
        Arc::new(Db::from_connection(
            rusqlite::Connection::open_in_memory().expect("open in-memory db"),
        ))
    }

    #[tokio::test]
    async fn init_bails_when_the_configured_instance_id_disagrees_with_the_providers_own() {
        let mesh = make_test_mesh_manager().await;
        let cfg = ReplicationInitConfig {
            db: empty_db(),
            mesh,
            instance_id: BusInstanceId::parse("tentabus-aaaaaaaa").expect("valid id"),
            local_node_id: "n1".to_string(),
            local_env: NodeEnvironment::Prod,
            // Deliberately a DIFFERENT id than `cfg.instance_id` above -
            // this is the exact drift the check exists to catch.
            provider: Arc::new(FakeProvider("tentabus-bbbbbbbb".to_string())),
            lease_check_interval: ReplicationInitConfig::DEFAULT_LEASE_CHECK_INTERVAL,
        };
        // `ReplicationManager` (the `Ok` payload) has no `Debug` impl, so
        // `Result::expect_err`/`unwrap_err` (both require `T: Debug`) do
        // not typecheck here - match instead.
        let err = match init(cfg).await {
            Err(e) => e,
            Ok(_) => panic!(
                "init must refuse to start when cfg.instance_id and cfg.provider.instance_id() disagree"
            ),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("tentabus-aaaaaaaa") && msg.contains("tentabus-bbbbbbbb"),
            "error must name BOTH disagreeing ids so the caller can tell which config built \
             this mismatch: {msg}"
        );
    }

    #[tokio::test]
    async fn init_bails_when_no_engine_is_running_for_the_configured_instance() {
        // A valid, freshly-invented id that no other test in this binary
        // ever calls `bus::init_instance`/`bus::init` for (every other
        // fixture in this crate's `bus::`/`bus::replication::` tests uses
        // "tentabus-00000001" - chosen here specifically to avoid that
        // shared id and any risk of colliding with a real registration a
        // concurrently running test made).
        const ID: &str = "tentabus-de000001";
        let mesh = make_test_mesh_manager().await;
        let cfg = ReplicationInitConfig {
            db: empty_db(),
            mesh,
            instance_id: BusInstanceId::parse(ID).expect("valid id"),
            local_node_id: "n1".to_string(),
            local_env: NodeEnvironment::Prod,
            provider: Arc::new(FakeProvider(ID.to_string())),
            lease_check_interval: ReplicationInitConfig::DEFAULT_LEASE_CHECK_INTERVAL,
        };
        // Defensive: this id must genuinely be unregistered before the
        // assertion below means anything.
        assert!(
            crate::bus::instance(&BusInstanceId::parse(ID).expect("valid id")).is_none(),
            "test setup bug: '{ID}' must not already be a running engine"
        );
        let err = match init(cfg).await {
            Err(e) => e,
            Ok(_) => {
                panic!("init must refuse to start when bus::instance() has no engine for this id")
            }
        };
        assert!(
            err.to_string().contains(ID),
            "error must name the missing instance id: {err}"
        );
    }

    /// Permissive `BusAuthorizer` for the registry-backed test below -
    /// mirrors `bus::mod`'s own test-only `AllowAllAuthorizer`, duplicated
    /// here for the reason `bus::reactor`'s copy already documents (that one
    /// is private to `bus::mod`'s test module).
    struct AllowAllAuthorizer;
    impl crate::bus::BusAuthorizer for AllowAllAuthorizer {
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

    /// Starts a REAL engine for `id` in the process-global `bus` registry.
    /// The wiring-point re-validation resolves against that registry and
    /// compares `Arc` identity, so nothing short of a registered
    /// `BusService` exercises it. Returns the temp dir (must outlive the
    /// engine), the platform `DbPool` the engine and `ReplicationInitConfig`
    /// share, and the registered engine.
    fn start_registered_engine(
        id: &BusInstanceId,
    ) -> (tempfile::TempDir, DbPool, Arc<crate::bus::BusService>) {
        let dir = tempfile::tempdir().expect("create temp dir");
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        crate::db::repository::bus_test_support::create_bus_tables(&db)
            .expect("bus fixture tables");
        let local_conn = rusqlite::Connection::open_in_memory().expect("open in-memory local db");
        crate::bus::db::migrate(&local_conn).expect("migrate local db");
        let svc = crate::bus::init_instance(crate::bus::BusInitConfig {
            instance_id: id.clone(),
            bus_dir: dir.path().join("bus"),
            db: db.clone(),
            local_db: Arc::new(Db::from_connection(local_conn)),
            authorizer: Arc::new(AllowAllAuthorizer),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: crate::bus::DEFAULT_PUBLISH_ACK_TIMEOUT,
            settings_cipher: Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("init_instance must start the test engine");
        (dir, db, svc)
    }

    /// W6 TOCTOU: `init` resolves its engine at the top and wires the
    /// manager into it ~100 lines later, holding nothing on the registry in
    /// between. `PRE_WIRING_HOOK` puts a `bus::stop_instance` exactly inside
    /// that window - the only way to reach it deterministically - and the
    /// wiring must then abort instead of installing a coordinator into an
    /// engine that is no longer registered.
    #[tokio::test(flavor = "multi_thread")]
    async fn init_aborts_the_wiring_when_its_engine_is_stopped_mid_setup() {
        // Own id, never shared with another test in this binary: the engine
        // registry is a real process-global `static` (same reasoning
        // `bus::mod`'s own registry tests document for their ids).
        const ID: &str = "tentabus-de000002";
        let id = BusInstanceId::parse(ID).expect("valid id");
        let (_tmp, db, svc) = start_registered_engine(&id);
        let mesh = make_test_mesh_manager().await;

        // Cleared by `Drop`, so a panic anywhere below - a failed
        // assertion, or `init` itself - cannot leave this process-global
        // cell installed for the rest of the test binary. Same drop-guard
        // shape as `router.rs`'s own `with_decoy_manager` fixture.
        struct HookGuard;
        impl Drop for HookGuard {
            fn drop(&mut self) {
                *PRE_WIRING_HOOK.lock() = None;
            }
        }
        let _hook_guard = HookGuard;
        {
            // Id-filtered: this cell is process-global and the hook stays
            // installed for the duration of `init`, which other tests in
            // this binary may enter concurrently with their OWN instances.
            let hook_id = id.clone();
            let hook: PreWiringHook = Arc::new(move |fired_for: &BusInstanceId| {
                if fired_for == &hook_id {
                    crate::bus::stop_instance(&hook_id);
                }
            });
            *PRE_WIRING_HOOK.lock() = Some(hook);
        }

        let cfg = ReplicationInitConfig {
            db,
            mesh,
            instance_id: id.clone(),
            local_node_id: "n1".to_string(),
            local_env: NodeEnvironment::Prod,
            provider: Arc::new(FakeProvider(ID.to_string())),
            lease_check_interval: ReplicationInitConfig::DEFAULT_LEASE_CHECK_INTERVAL,
        };
        let result = init(cfg).await;

        let err = match result {
            Err(e) => e,
            Ok(_) => panic!(
                "init must refuse to wire a manager into an engine that was stopped while \
                 that manager was being built"
            ),
        };
        assert!(
            err.to_string().contains(ID),
            "error must name the instance whose wiring was aborted: {err}"
        );
        assert!(
            svc.replication().is_none(),
            "an aborted init must leave the stopped engine with no coordinator installed"
        );
        // The abort must leave nothing half-built behind: a manager still in
        // the demux table would keep answering inbound Hello/LeoQuery frames
        // for an instance that is down.
        assert!(
            !router::is_registered_for_test(&id),
            "an aborted init must unregister its half-built manager from the router"
        );
    }

    /// A loop that found nothing to watch looks again when a row arrives, not
    /// after its whole idle interval, and not sooner than the minimum gap
    /// after its last look; one that did watch something keeps its own pace.
    #[tokio::test]
    async fn an_idle_return_loop_looks_again_when_a_row_arrives() {
        let shutdown = tokio_util::sync::CancellationToken::new();
        let (rows_applied, mut applied) = tokio::sync::watch::channel(0u64);
        let idle = Duration::from_secs(3600);
        let pace = |gap_ms: u64| (Duration::from_millis(gap_ms), Instant::now());

        let waiting = tokio::time::timeout(
            Duration::from_millis(200),
            sleep_until_next_look(idle, true, pace(0), &mut applied, &shutdown),
        )
        .await;
        assert!(waiting.is_err(), "it looked again with nothing new");

        rows_applied.send_modify(|count| *count += 1);
        let woken = tokio::time::timeout(
            Duration::from_secs(2),
            sleep_until_next_look(idle, true, pace(0), &mut applied, &shutdown),
        )
        .await
        .expect("a row must end the idle sleep");
        assert!(woken);

        rows_applied.send_modify(|count| *count += 1);
        let began = Instant::now();
        let paced = tokio::time::timeout(
            Duration::from_secs(5),
            sleep_until_next_look(idle, true, pace(400), &mut applied, &shutdown),
        )
        .await
        .expect("a row must end the idle sleep");
        assert!(paced);
        assert!(
            began.elapsed() >= Duration::from_millis(350),
            "the early look came before the minimum gap: {:?}",
            began.elapsed()
        );

        rows_applied.send_modify(|count| *count += 1);
        let watching = tokio::time::timeout(
            Duration::from_millis(200),
            sleep_until_next_look(
                Duration::from_secs(3600),
                false,
                pace(0),
                &mut applied,
                &shutdown,
            ),
        )
        .await;
        assert!(
            watching.is_err(),
            "a loop that watches something left its pace"
        );
    }

    /// The poll is due at a materialized row, not only at its tick.
    #[tokio::test]
    async fn the_assignment_poll_is_due_when_a_row_is_materialized() {
        let mut ticker = tokio::time::interval(Duration::from_secs(3600));
        ticker.tick().await;
        let (rows_applied, mut applied) = tokio::sync::watch::channel(0u64);

        let waiting = tokio::time::timeout(
            Duration::from_millis(200),
            next_poll(&mut ticker, &mut applied),
        )
        .await;
        assert!(waiting.is_err(), "the poll was due with nothing to do");

        rows_applied.send_modify(|count| *count += 1);
        let started = Instant::now();
        tokio::time::timeout(Duration::from_secs(2), next_poll(&mut ticker, &mut applied))
            .await
            .expect("a materialized row must make the poll due at once");
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn a_partition_is_forgotten_only_after_it_stayed_unlisted_for_a_while() {
        let key = |p: u32| ("org".to_string(), "t".to_string(), p);
        let t0 = Instant::now();
        let mut tracker = UnlistedPartitions::default();
        let listed: std::collections::HashSet<_> = [key(1)].into_iter().collect();
        assert!(tracker
            .forgettable(t0, [key(0), key(1)], &listed)
            .is_empty());
        // A second poll a second later: an entry adopted ahead of its row
        // is still waiting for the ledger.
        assert!(tracker
            .forgettable(t0 + Duration::from_secs(1), [key(0), key(1)], &listed)
            .is_empty());
        assert!(tracker
            .forgettable(t0 + Duration::from_secs(9), [key(0), key(1)], &listed)
            .is_empty());
        assert_eq!(
            tracker.forgettable(t0 + UNLISTED_FORGET_AFTER, [key(0), key(1)], &listed),
            vec![key(0)]
        );
        // Listed again in between: the wait starts over.
        let both: std::collections::HashSet<_> = [key(0), key(1)].into_iter().collect();
        let t1 = t0 + Duration::from_secs(20);
        assert!(tracker
            .forgettable(t1, [key(0), key(1)], &listed)
            .is_empty());
        assert!(tracker
            .forgettable(t1 + Duration::from_secs(8), [key(0), key(1)], &both)
            .is_empty());
        assert!(tracker
            .forgettable(t1 + Duration::from_secs(12), [key(0), key(1)], &listed)
            .is_empty());
        // Gone from the registry: nothing left to forget.
        assert!(tracker
            .forgettable(t1 + Duration::from_secs(40), [key(1)], &listed)
            .is_empty());
    }

    /// A run that left something to try again backs off 1, 2, 4 ... minutes up
    /// to half an hour; a node with nothing to do about the spread looks
    /// rarely, and one that is done looks no more.
    #[test]
    fn the_spread_loop_backs_off_and_idles_where_there_is_nothing_to_do() {
        use crate::bus::leader_balance::SpreadStatus;
        let minutes = |status: SpreadStatus, retries: u32| {
            leader_spread_pause(&status, retries).map(|d| d.as_secs() / 60)
        };
        let steps: Vec<_> = (1..=8)
            .map(|n| minutes(SpreadStatus::Retry, n).unwrap())
            .collect();
        assert_eq!(steps, vec![1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(minutes(SpreadStatus::Done, 3), None);
        assert_eq!(minutes(SpreadStatus::NotTheRunner, 0), Some(10));
        assert_eq!(
            leader_spread_pause(&SpreadStatus::NotYet("single_node"), 0),
            Some(LEADER_SPREAD_LOOK_INTERVAL),
            "a second node that joins is noticed within a look, not ten minutes"
        );
        assert_eq!(
            leader_spread_pause(&SpreadStatus::NotYet("a_node_lacks_the_feature"), 0),
            Some(LEADER_SPREAD_LOOK_INTERVAL)
        );
    }
}
