//! In-process 3-node replication test (PLAN-M2 §1g, "3 węzły in-process").
//!
//! Three independent `BusService`s (own temp `bus_dir`/SQLite DB each,
//! mirroring three separate `TENTAFLOW_HOME`s) wired together with:
//! - a `Transport` (`bus::replication::manager::Transport`) that hands a
//!   fresh `tokio::io::duplex` pair to the dialing side and routes the other
//!   half into the target node's OWN `ReplicationManager::accept_stream`
//!   (the exact same entry point a real `ALPN_BUS` accept handler calls),
//!   plus a pre-Hello environment gate mirroring `mesh/iroh_manager.rs`'s
//!   real trust-check gate (Z12, PLAN-M2 §1b fencing point 2a);
//! - a `SharedLedger` fake implementing BOTH `AssignmentStore` and
//!   `LedgerAdmission` over one in-memory map, shared by all three nodes
//!   (standing in for the real sync ledger's eventual consistency): a
//!   successful `propose` is immediately visible to every node's own
//!   `admitted_by` poll, i.e. majority is "acks from the other two fakes"
//!   as instructed;
//! - the REAL `GlueLeaderFactory`/`GlueFollowerFactory` (agent G) over each
//!   node's own `BusService` as `PartitionProvider` - the same production
//!   wiring `replication::init` uses, just without a real `iroh` mesh
//!   underneath.
//!
//! Each node also runs two short-interval background loops mirroring
//! `bus/replication/init.rs`'s own (`spawn_lease_check_loop`,
//! `spawn_assignment_poll_loop`) but generic over the `AssignmentStore`
//! trait object instead of the concrete `SqliteLedgerAssignmentStore`, so a
//! lease-expiry election and its resulting ledger write reach every node's
//! registry within ~100 ms of wall time instead of requiring the test to
//! hand-drive `apply_assignment`/`check_leases` at every step.
//!
//! Run: `cargo test --test bus_replication_three_node -- --test-threads=1`
//!
//! ## Bug this suite found, now fixed (kept as history of the repro)
//!
//! Both scenarios below (`publish_through_leader_replicates_...`,
//! `graceful_leader_stop_promotes_...`) used to be `#[ignore]`d because
//! `ReplicationManager::accept_stream` read a stream's ONE-AND-ONLY `Hello`
//! frame itself and then handed the already-consumed stream to a follower
//! runner that read `Hello` again - so no follower accepted through the
//! production accept path could ever finish its handshake. Fixed in wave 3
//! (`FollowerRunnerFactory::spawn` now takes the `ReplHello` `accept_stream`
//! already read, and the runner continues via
//! `follower::run_follower_stream_with_hello`); the same wave fixed
//! changes of a replica set never bumping `leader_epoch`,
//! which the ledger's own admission rule (mirrored by `SharedLedger::propose`)
//! used to silently drop. With both fixes in, `wait_for_hello_handshake` is
//! the gate that proves the accept path is live rather than assuming it - and
//! it does pass: every partition's Hello/HelloAck completes on B and C. The
//! two scenarios were then re-`#[ignore]`d for the NEXT defect, the one the
//! next section describes, and not for anything in the handshake path - and
//! they run unignored again now that it is closed.
//!
//! ## Feed-path defect this suite found, and the fix that closed it
//!
//! Until the last edit of this wave, **a leader fed a follower nothing on any
//! topic whose configured `acks` is not `leader`.** The loop closed over
//! itself:
//!
//! - `leader::feed()` read batches with
//!   `PartitionReader::fetch_raw_from_offset`, which the engine bounds at
//!   `high_watermark` (its own doc: "same bounds (`high_watermark`)"), so
//!   offsets at or above `hw` were simply not there;
//! - `GlueLeaderFactory::spawn` puts every leader partition in
//!   `HwTracking::Manual`, so the engine no longer auto-bumps `hw` to `leo`;
//! - `PartitionLeader::recompute_hw` is what moves `hw` now, and it computes
//!   `hw = nth_largest(isr_leos, required)` - i.e. only once enough replicas
//!   have ACKed up to that offset, which needs the data they were never sent.
//!
//! With `acks=leader`, `required == 1` and the leader's own `leo` satisfies it,
//! so `hw == leo` and replication worked - which is why every scenario here was
//! green on `Acks::Leader` while both quorum scenarios died on their first
//! publish, and why the unit tests (whose fake providers left partitions in the
//! `FollowLeo` default) could not see it either.
//!
//! Measured, not inferred - state dumped at the failure point on an idle-ish
//! host (load 5-7), reproducible 4/4 runs of this suite's quorum-publishing
//! tests:
//!
//! ```text
//! leader A: leo=1 hw=0    followers B/C: leo=0 hw=0
//! roles A=Leader{1} B/C=Follower{A,1}   A's live ISR = [A,B,C]   lagging=[]
//! publish -> PartialPublish{accepted:1} + AckTimeout{acked:1, required:2}
//! ```
//!
//! PLAN §4.2 puts the "never read uncommitted data" rule on the CONSUMER
//! (`high_watermark` gates reads), while §4.1 has the leader push raw batch
//! bytes and followers ack cumulatively - so the feeder was never meant to be
//! bounded by `hw`. FIXED in this wave, in the two places the circularity
//! actually lived: `tentaflow-bus` gained `PartitionReader::
//! fetch_raw_to_end_of_log`, the `log_end_offset`-bounded twin of
//! `fetch_raw_from_offset` (consumer reads stay `hw`-bounded; only a leader
//! feeding its own chain may read past it), and `leader::feed()` reads through
//! it. `a_leader_appended_record_is_fed_before_any_high_watermark_advance` in
//! `leader.rs` is the unit-level twin of scenarios 1 and 5: both batches must
//! arrive at the follower while the leader's `hw` is still 0, and the follower's
//! ACK of that uncommitted data is what commits it.
//!
//! One knob worth naming for whoever reads the history, because it was the
//! first thing reached for and it could never have worked: shrinking the ISR out
//! from under the stuck replica set does NOT unblock `quorum`. `isr_leos()` then
//! returns only the leader, but `required_for(Acks::Quorum, _)` is `min_isr`
//! (computed once from the ASSIGNMENT size, not from the live ISR), so
//! `nth_largest([leader_leo], 2)` is `0` by the `n > values.len()` rule and `hw`
//! stays at 0 forever. `Acks::Leader` (`required == 1`) and `Acks::All`
//! (`required == isr_len`) did fall out of a shrink - which is the whole reason
//! an `acks=leader` cluster looked alive but 5 seconds late while a quorum
//! cluster looked dead.
//!
//! A second, independent feeder bug was found alongside it and fixed here too.
//! The feeder was armed only by `Partition::subscribe_leo`, while `hw` is moved
//! by `recompute_hw` on ACK and ISR bookkeeping and NEVER on a local append - so
//! an `hw` advance with no append around it woke nothing, and the records below
//! it stayed unsent for good. That one bit `acks=leader` topics too: measured as
//! a leader at `hw == leo == 6` with both followers still at `leo == 0`.
//! `PartitionLeader::subscribe_hw` now wakes the feeder on a real `hw` advance -
//! load-bearing under the old bound, redundant under the new one (its doc says
//! what it is worth now and how to delete it).
//!
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bytes::Bytes;
use parking_lot::Mutex;
use tempfile::TempDir;
use tokio::io::split;

use tentaflow_protocol::environment::NodeEnvironment;

use tentaflow_core::bus::replication::assignment::PartitionAssignment;
use tentaflow_core::bus::replication::election::LogPosition;
use tentaflow_core::bus::replication::follower::FollowerConfig;
use tentaflow_core::bus::replication::forward::{ForwardUnavailable, ForwardedPublishHandler};
use tentaflow_core::bus::replication::frames::{
    self, CommitForward, CommitForwardReply, ConsumeForward, ConsumeForwardReply, ProduceForward,
    ProduceForwardReply, ReplFrame, ReplHello, ReplReject, StatsQueryForward, StatsQueryReply,
};
use tentaflow_core::bus::replication::glue::{
    AuditLogReplAudit, GlueFollowerFactory, GlueLeaderFactory, PartitionProvider,
};
use tentaflow_core::bus::replication::leader::LeaderConfig;
use tentaflow_core::bus::replication::manager::{
    AssignmentStore, BusRecv, BusSend, FollowerRunnerFactory, LedgerAdmission, PartitionKey,
    ReplicationManager, ReplicationManagerConfig, Transport,
};
use tentaflow_core::bus::replication::metrics::LeaderMetrics;
use tentaflow_core::bus::topics::{AckGuarantee, Acks, TopicOptions, WriteRule};
use tentaflow_core::bus::{
    AckOutcome, BusAction, BusCallContext, BusInitConfig, BusService, BusServiceError,
    ConsumerConfig, Departure, ExpectedLeader, NodeForwarding, PartitionRole, PublishBatch,
    PublishRecord, ReplError, ReplicationCoordinator, ReplicationSnapshot, TopicPartition,
    WriteTerm,
};
use tentaflow_core::db::DbPool;
use tentaflow_core::sync::ledger::OperationId;

const ORG: &str = "org-3node";
const TOPIC: &str = "orders";
/// plan-app-platform §7 W4: a real (non-`LEGACY_SINGLE_INSTANCE`)
/// shape-valid instance id - every node's `BusService`/`SharedLedger` row
/// in this suite belongs to the same one TentaBus instance.
const TEST_INSTANCE_ID: &str = "tentabus-00000001";

// ===== Allow-all authorizer (mirrors tests/bus_demo_seed.rs) ===============

/// Allows everything, except `Consume` while `deny_consume` is set.
struct AllowAllAuthorizer {
    /// While set, `Consume` is refused the way a per-topic ACL row would.
    deny_consume: Arc<AtomicBool>,
}

impl tentaflow_core::bus::BusAuthorizer for AllowAllAuthorizer {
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
        action: BusAction,
        topic: &str,
        _group: &str,
    ) -> Result<(), BusServiceError> {
        if action == BusAction::Consume && self.deny_consume.load(Ordering::SeqCst) {
            return Err(BusServiceError::PermissionDenied {
                action: action.as_str(),
                topic: topic.to_string(),
            });
        }
        Ok(())
    }

    fn generation(&self) -> u64 {
        0
    }
}

/// Diagnostic-only: `RUST_LOG=tentaflow_core::bus::replication=trace cargo
/// test ... -- --nocapture` to see per-frame tracing while debugging a
/// scenario. Safe to call from every test (`try_init` is a once-only no-op
/// on a second call).
fn init_tracing() {
    // Plain stderr, not `with_test_writer`: the replication code logs from
    // tokio-spawned tasks, and the test-writer's thread-local capture buffer
    // silently drops events from non-test threads - the exact threads this
    // suite's diagnostics need. Safe with `--test-threads=1`; with parallel
    // runs, expect interleaved lines.
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::Layer;
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_filter(tracing_subscriber::EnvFilter::from_default_env()),
        )
        .with(EventRecorder.with_filter(tracing_subscriber::filter::LevelFilter::INFO))
        .try_init();
}

/// The replication events of the whole process since it started (all tests
/// share it): what a failing test prints to say why a leader did what it did.
static RECORDED_EVENTS: Mutex<Vec<(std::time::Instant, String)>> = Mutex::new(Vec::new());

struct EventRecorder;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for EventRecorder {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if !event.metadata().target().contains("bus::replication") {
            return;
        }
        struct Fields(String);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                let _ = write!(self.0, " {}={:?}", field.name(), value);
            }
        }
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        let mut events = RECORDED_EVENTS.lock();
        if events.len() > 50_000 {
            events.drain(..25_000);
        }
        events.push((
            std::time::Instant::now(),
            format!("{}{}", event.metadata().level(), fields.0),
        ));
    }
}

fn ctx() -> BusCallContext {
    BusCallContext {
        instance_id: tentaflow_core::bus::instance::BusInstanceId::parse(TEST_INSTANCE_ID)
            .expect("valid instance id"),
        org_id: ORG.to_string(),
        actor: Some("test".to_string()),
        actor_kind: tentaflow_core::auth::actor::ActorKind::User,
        correlation_id: None,
        origin: "bus_replication_three_node".to_string(),
    }
}

// ===== SharedLedger: one shared AssignmentStore + LedgerAdmission =========

/// Stands in for the real sync ledger (PLAN-M2 §1c): a `propose` that is
/// admitted (monotonic epoch, or same-epoch tie-broken by lower
/// `leader_node_id` - the same rule `core_materializer::
/// apply_bus_partition_assignment` documents) immediately marks every OTHER
/// replica of that assignment as having acknowledged the resulting op, so
/// `admitted_by_majority` sees majority without this test needing to model
/// outbox delivery latency. One instance, shared (`Arc`) across all three
/// nodes, each reaching it through its own `NodeLedger`.
///
/// ACK SEMANTICS, modeled deliberately after the REAL ledger's weakness:
/// an outbox ack means "the peer received and processed the op" - a
/// same-epoch proposal that LOSES the node-id tie-break is applied as a
/// no-op (`Ok(0)`) by the materializer and STILL acknowledged
/// (`sync/runtime.rs` marks the inbox entry applied on `Ok(0)`, and the
/// sender's outbox entry is then acknowledged). So this fake registers
/// acks for every proposal, admitted or not - which is precisely why
/// `admitted_by_majority` alone cannot decide exclusivity and the
/// manager's fences (promotion-time ledger consult + Hello-time
/// step-down) are load-bearing: two concurrent self-elections at the same
/// epoch BOTH see a majority for their own op, exactly like the real
/// 3-process chaos run measured.
struct SharedLedger {
    rows: Mutex<HashMap<PartitionKey, PartitionAssignment>>,
    acked: Mutex<HashMap<OperationId, Vec<String>>>,
    next_op: Mutex<u8>,
    /// `Some` while the ledger is split (`split`): every node sees and
    /// writes only its own copy, taken from `rows` when the split began,
    /// and nobody else acknowledges its ops - the sync ledger across a
    /// network partition. `heal` merges the copies back by the admission
    /// rule.
    views: Mutex<Option<HashMap<String, HashMap<PartitionKey, PartitionAssignment>>>>,
    /// While split into sides (`split_into`): the side each node is on. The
    /// nodes of one side share one view and acknowledge each other's ops;
    /// a node named on no side is alone.
    sides: Mutex<HashMap<String, String>>,
    /// A candidate whose next `propose` blocks until released
    /// (`hold_propose`) - an election paused between its `LeoQuery` round
    /// and its proposal, while another one runs.
    hold: Mutex<Option<ProposeHold>>,
    /// `Some(node)`: everything `node` proposes is lost on the way to the
    /// ledger (`drop_proposals_from`) -- no row, no acknowledgement.
    dropping: Mutex<Option<String>>,
}

struct ProposeHold {
    node: String,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

/// The materializer's admission rule (`core_materializer::
/// apply_bus_partition_assignment`): a strictly higher epoch, or the same
/// epoch with a lower leader node id.
fn admits(stored: Option<&PartitionAssignment>, incoming: &PartitionAssignment) -> bool {
    match stored {
        None => true,
        Some(stored) => {
            incoming.leader_epoch > stored.leader_epoch
                || (incoming.leader_epoch == stored.leader_epoch
                    && incoming.leader_node_id < stored.leader_node_id)
        }
    }
}

impl SharedLedger {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            rows: Mutex::new(HashMap::new()),
            acked: Mutex::new(HashMap::new()),
            next_op: Mutex::new(1),
            views: Mutex::new(None),
            sides: Mutex::new(HashMap::new()),
            hold: Mutex::new(None),
            dropping: Mutex::new(None),
        })
    }

    /// Seeds an initial assignment directly (no admission gate) - the
    /// test's stand-in for "the ledger already converged on this baseline
    /// before the test started", used once per topic/partition instead of
    /// driving a real `create_topic` cross-node placement round trip.
    fn seed(&self, a: PartitionAssignment) {
        let key = (a.org_id.clone(), a.topic.clone(), a.partition);
        self.rows.lock().insert(key, a);
    }

    fn split(&self) {
        *self.views.lock() = Some(HashMap::new());
    }

    /// `split`, but the nodes of each of `sides` still reach one another:
    /// they share one view, and an op one of them proposes is acknowledged
    /// by the replicas on its side.
    fn split_into(&self, sides: &[&[&str]]) {
        let mut by_node = self.sides.lock();
        by_node.clear();
        for side in sides {
            let name = side.join("+");
            for node in side.iter() {
                by_node.insert(node.to_string(), name.clone());
            }
        }
        drop(by_node);
        self.split();
    }

    /// The view `node` reads and writes while split.
    fn side_of(&self, node: &str) -> String {
        self.sides
            .lock()
            .get(node)
            .cloned()
            .unwrap_or_else(|| node.to_string())
    }

    fn heal(&self) {
        self.sides.lock().clear();
        let Some(views) = self.views.lock().take() else {
            return;
        };
        let mut rows = self.rows.lock();
        let mut nodes: Vec<_> = views.into_iter().collect();
        nodes.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, view) in nodes {
            for (key, row) in view {
                if admits(rows.get(&key), &row) {
                    rows.insert(key, row);
                }
            }
        }
    }

    /// Blocks `node`'s next `propose` until the returned sender fires (or is
    /// dropped); the returned receiver fires once that `propose` is waiting.
    fn hold_propose(
        &self,
        node: &str,
    ) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *self.hold.lock() = Some(ProposeHold {
            node: node.to_string(),
            entered: entered_tx,
            release: release_rx,
        });
        (entered_rx, release_tx)
    }

    /// The rows `node` sees: its own copy while split, the shared map
    /// otherwise.
    fn rows_seen_by(&self, node: &str) -> HashMap<PartitionKey, PartitionAssignment> {
        let side = self.side_of(node);
        let mut views = self.views.lock();
        match views.as_mut() {
            Some(views) => views
                .entry(side)
                .or_insert_with(|| self.rows.lock().clone())
                .clone(),
            None => self.rows.lock().clone(),
        }
    }

    fn propose_by(&self, node: &str, assignment: PartitionAssignment) -> OperationId {
        let hold = {
            let mut hold = self.hold.lock();
            if hold.as_ref().is_some_and(|h| h.node == node) {
                hold.take()
            } else {
                None
            }
        };
        if let Some(hold) = hold {
            let _ = hold.entered.send(());
            let _ = hold.release.recv();
        }
        let key = (
            assignment.org_id.clone(),
            assignment.topic.clone(),
            assignment.partition,
        );
        let mut n = self.next_op.lock();
        let id = OperationId::from_hash([*n; 32]);
        *n = n.wrapping_add(1).max(1);
        drop(n);
        if self.dropping.lock().as_deref() == Some(node) {
            return id;
        }
        let side = self.side_of(node);
        let mut views = self.views.lock();
        let acked = match views.as_mut() {
            Some(views) => {
                // Nobody is reachable across the split; on a side of
                // several nodes, the replicas there acknowledge.
                let reached: Vec<String> = if side == node {
                    Vec::new()
                } else {
                    assignment
                        .replicas
                        .iter()
                        .filter(|r| self.side_of(r) == side)
                        .cloned()
                        .collect()
                };
                let view = views
                    .entry(side)
                    .or_insert_with(|| self.rows.lock().clone());
                if admits(view.get(&key), &assignment) {
                    view.insert(key, assignment);
                }
                reached
            }
            None => {
                let mut rows = self.rows.lock();
                if admits(rows.get(&key), &assignment) {
                    rows.insert(key, assignment.clone());
                }
                // "majority = acks from the other two fakes": every replica
                // of the assignment is immediately reported as acknowledged
                // for this op - ADMITTED OR NOT (see the ACK SEMANTICS note
                // on the struct: the real ledger acks a gate-rejected
                // assignment op too, which is why majority alone cannot make
                // a promotion exclusive).
                assignment.replicas.clone()
            }
        };
        drop(views);
        self.acked.lock().insert(id, acked);
        id
    }
}

/// One node's handle on the `SharedLedger`: what that node's manager and
/// assignment poll read and write through.
struct NodeLedger {
    node: String,
    shared: Arc<SharedLedger>,
}

impl AssignmentStore for NodeLedger {
    fn get(
        &self,
        instance_id: &str,
        org: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Option<PartitionAssignment>, ReplError> {
        Ok(self
            .shared
            .rows_seen_by(&self.node)
            .remove(&(org.to_string(), topic.to_string(), partition))
            .filter(|a| a.instance_id == instance_id))
    }

    fn list_for_topic(
        &self,
        instance_id: &str,
        org: &str,
        topic: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError> {
        Ok(self
            .shared
            .rows_seen_by(&self.node)
            .into_values()
            .filter(|a| a.instance_id == instance_id && a.org_id == org && a.topic == topic)
            .collect())
    }

    fn list_for_node(
        &self,
        instance_id: &str,
        node_id: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError> {
        Ok(self
            .shared
            .rows_seen_by(&self.node)
            .into_values()
            .filter(|a| a.instance_id == instance_id && a.replicas.iter().any(|r| r == node_id))
            .collect())
    }

    fn list_for_instance(&self, instance_id: &str) -> Result<Vec<PartitionAssignment>, ReplError> {
        let mut rows: Vec<_> = self
            .shared
            .rows_seen_by(&self.node)
            .into_values()
            .filter(|a| a.instance_id == instance_id)
            .collect();
        rows.sort_by(|a, b| {
            (&a.org_id, &a.topic, a.partition).cmp(&(&b.org_id, &b.topic, b.partition))
        });
        Ok(rows)
    }

    fn preferred_leader_counts(
        &self,
        instance_id: &str,
    ) -> Result<HashMap<String, u32>, ReplError> {
        let mut counts = HashMap::new();
        for row in self.shared.rows_seen_by(&self.node).into_values() {
            if row.instance_id == instance_id {
                if let Some(preferred) = row.replicas.first() {
                    *counts.entry(preferred.clone()).or_insert(0) += 1;
                }
            }
        }
        Ok(counts)
    }

    fn propose(&self, assignment: PartitionAssignment) -> Result<OperationId, ReplError> {
        Ok(self.shared.propose_by(&self.node, assignment))
    }
}

impl LedgerAdmission for NodeLedger {
    fn admitted_by(&self, op_id: OperationId) -> Vec<String> {
        self.shared
            .acked
            .lock()
            .get(&op_id)
            .cloned()
            .unwrap_or_default()
    }
}

// ===== DuplexTransport: one per node, sharing a peer registry =============

struct PeerEntry {
    manager: Arc<ReplicationManager>,
    environment: NodeEnvironment,
}

/// Shared across every node's own `DuplexTransport` - a stand-in for the
/// mesh's connection table.
struct TransportRegistry {
    peers: Mutex<HashMap<String, PeerEntry>>,
    /// Z12: streams `open_stream` refused before ever handing bytes to the
    /// target's `accept_stream` (the fake-transport equivalent of
    /// `mesh/iroh_manager.rs`'s real pre-ALPN trust/env check,
    /// PLAN-M2 §1b fencing point 2a) - a metric-like counter this test
    /// asserts on to make the rejection "visible", not just inferred from a
    /// timeout.
    env_gate_rejections: AtomicU32,
    /// Node pairs that cannot reach each other (`cut`): a dial between them
    /// fails the way a dial across a network partition does. Streams
    /// already open are not severed - the scenarios cut links before any
    /// stream between the pair exists.
    cut: Mutex<Vec<(String, String)>>,
    /// Directed `(from, to)` pairs: `from` cannot dial `to`, while `to` can
    /// still dial `from`.
    blocked: Mutex<Vec<(String, String)>>,
    /// Every stream opened for a forwarded publish, as (from, to), in order.
    forward_streams: Mutex<Vec<(String, String)>>,
    /// Directed `(from, to)` pairs whose replication streams (not queries,
    /// not forwards) cannot be dialed: the stream is down while the link
    /// otherwise works.
    blocked_replication: Mutex<Vec<(String, String)>>,
    /// Directed `(from, to)` pairs whose `LeoQuery` streams cannot be dialed.
    blocked_queries: Mutex<Vec<(String, String)>>,
    /// Every replication stream opened, as (from, to), with the token that
    /// severs it: a scenario breaks the streams that are already open.
    replication_streams: Mutex<Vec<(String, String, tokio_util::sync::CancellationToken)>>,
    /// Per directed `(leader, follower)` pair, the gate on what the follower
    /// writes to its replication streams (its acknowledgements).
    ack_gates: Mutex<HashMap<(String, String), Arc<AckGate>>>,
}

/// While stalled, the follower's writes on a replication stream do not
/// complete: its acknowledgements stop while the stream, and everything the
/// leader sends, stays up.
#[derive(Default)]
struct AckGate {
    stalled: AtomicBool,
    wakers: Mutex<Vec<std::task::Waker>>,
}

impl AckGate {}

/// The follower's writer of a replication stream, held at its `AckGate`.
struct Gated<T> {
    inner: T,
    gate: Arc<AckGate>,
}

impl<T: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Gated<T> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.gate.stalled.load(Ordering::SeqCst) {
            self.gate.wakers.lock().push(cx.waker().clone());
            if self.gate.stalled.load(Ordering::SeqCst) {
                return std::task::Poll::Pending;
            }
        }
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    Replication,
    Query,
    Forward,
}

impl TransportRegistry {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            peers: Mutex::new(HashMap::new()),
            env_gate_rejections: AtomicU32::new(0),
            cut: Mutex::new(Vec::new()),
            blocked: Mutex::new(Vec::new()),
            forward_streams: Mutex::new(Vec::new()),
            blocked_replication: Mutex::new(Vec::new()),
            blocked_queries: Mutex::new(Vec::new()),
            replication_streams: Mutex::new(Vec::new()),
            ack_gates: Mutex::new(HashMap::new()),
        })
    }

    fn ack_gate(&self, leader: &str, follower: &str) -> Arc<AckGate> {
        Arc::clone(
            self.ack_gates
                .lock()
                .entry((leader.to_string(), follower.to_string()))
                .or_default(),
        )
    }

    fn forwards(&self) -> Vec<(String, String)> {
        self.forward_streams.lock().clone()
    }

    fn cut(&self, a: &str, b: &str) {
        self.cut.lock().push((a.to_string(), b.to_string()));
    }

    /// `cut`, and the replication streams open between `a` and `b` break
    /// too: the network went away under them.
    fn cut_and_sever(&self, a: &str, b: &str) {
        self.cut(a, b);
        for (from, to, token) in self.replication_streams.lock().iter() {
            if (from == a && to == b) || (from == b && to == a) {
                token.cancel();
            }
        }
    }

    fn heal(&self) {
        self.cut.lock().clear();
        self.blocked.lock().clear();
    }

    fn is_cut(&self, a: &str, b: &str) -> bool {
        self.cut
            .lock()
            .iter()
            .any(|(x, y)| (x == a && y == b) || (x == b && y == a))
    }

    fn register(
        &self,
        node_id: impl Into<String>,
        manager: Arc<ReplicationManager>,
        env: NodeEnvironment,
    ) {
        self.peers.lock().insert(
            node_id.into(),
            PeerEntry {
                manager,
                environment: env,
            },
        );
    }
}

/// One node's `Transport`: dials another registered node by spawning a task
/// that feeds the target's REAL `ReplicationManager::accept_stream` (not a
/// bypass), after a pre-Hello environment gate mirroring the mesh's own
/// trust-check gate.
struct DuplexTransport {
    /// The dialing node's own id - what the accepting side sees as the
    /// stream's authenticated peer, as iroh reports the remote endpoint id.
    local_node_id: String,
    local_env: NodeEnvironment,
    registry: Arc<TransportRegistry>,
}

#[async_trait::async_trait]
impl Transport for DuplexTransport {
    /// The same path a replication stream takes - the target's
    /// `accept_stream` demuxes `ProduceForward` - recorded so a scenario can
    /// say how many forwarded publishes went where.
    async fn open_forward_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        self.registry
            .forward_streams
            .lock()
            .push((self.local_node_id.clone(), node_id.to_string()));
        self.open_kind(node_id, StreamKind::Forward).await
    }

    async fn open_query_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        self.open_kind(node_id, StreamKind::Query).await
    }

    async fn open_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        self.open_kind(node_id, StreamKind::Replication).await
    }
}

impl DuplexTransport {
    async fn open_kind(
        &self,
        node_id: &str,
        kind: StreamKind,
    ) -> Result<(BusRecv, BusSend), ReplError> {
        let blocked_kind = match kind {
            StreamKind::Replication => Some(&self.registry.blocked_replication),
            StreamKind::Query => Some(&self.registry.blocked_queries),
            StreamKind::Forward => None,
        };
        if blocked_kind.is_some_and(|pairs| {
            pairs
                .lock()
                .iter()
                .any(|(from, to)| from == &self.local_node_id && to == node_id)
        }) {
            return Err(ReplError::Internal(format!(
                "link '{}' to '{node_id}' refuses this stream",
                self.local_node_id
            )));
        }
        if self.registry.is_cut(&self.local_node_id, node_id)
            || self
                .registry
                .blocked
                .lock()
                .iter()
                .any(|(from, to)| from == &self.local_node_id && to == node_id)
        {
            return Err(ReplError::Internal(format!(
                "network partition between '{}' and '{node_id}'",
                self.local_node_id
            )));
        }
        let (manager, target_env) = {
            let peers = self.registry.peers.lock();
            let entry = peers
                .get(node_id)
                .ok_or_else(|| ReplError::Internal(format!("unknown peer '{node_id}'")))?;
            (Arc::clone(&entry.manager), entry.environment)
        };
        if target_env != self.local_env {
            self.registry
                .env_gate_rejections
                .fetch_add(1, Ordering::SeqCst);
            return Err(ReplError::Internal(format!(
                "mesh-level trust check: environment mismatch ({:?} dialing {:?})",
                self.local_env, target_env
            )));
        }
        let (a, b) = tokio::io::duplex(4 * 1024 * 1024);
        let (our_r, our_w) = split(a);
        let (their_r, their_w) = split(b);
        let peer = self.local_node_id.clone();
        let cut = tokio_util::sync::CancellationToken::new();
        if kind == StreamKind::Replication {
            self.registry.replication_streams.lock().push((
                self.local_node_id.clone(),
                node_id.to_string(),
                cut.clone(),
            ));
        }
        let gate = self.registry.ack_gate(&self.local_node_id, node_id);
        tokio::spawn({
            let (r, w) = (Severable::new(their_r, &cut), Severable::new(their_w, &cut));
            async move {
                if kind == StreamKind::Replication {
                    let w = Gated { inner: w, gate };
                    manager.accept_stream(peer, Box::new(r), Box::new(w)).await;
                } else {
                    manager.accept_stream(peer, Box::new(r), Box::new(w)).await;
                }
            }
        });
        Ok((
            Box::new(Severable::new(our_r, &cut)),
            Box::new(Severable::new(our_w, &cut)),
        ))
    }
}

/// One half of a stream that fails, on both ends, once its token is cancelled:
/// the link broke under a stream that was open.
struct Severable<T> {
    inner: T,
    cut: std::pin::Pin<Box<tokio_util::sync::WaitForCancellationFutureOwned>>,
}

impl<T> Severable<T> {
    fn new(inner: T, token: &tokio_util::sync::CancellationToken) -> Self {
        Self {
            inner,
            cut: Box::pin(token.clone().cancelled_owned()),
        }
    }

    fn severed(&mut self, cx: &mut std::task::Context<'_>) -> bool {
        std::future::Future::poll(self.cut.as_mut(), cx).is_ready()
    }
}

fn broken_pipe() -> std::io::Error {
    std::io::ErrorKind::BrokenPipe.into()
}

impl<T: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Severable<T> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.severed(cx) {
            return std::task::Poll::Ready(Err(broken_pipe()));
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Severable<T> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.severed(cx) {
            return std::task::Poll::Ready(Err(broken_pipe()));
        }
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.severed(cx) {
            return std::task::Poll::Ready(Err(broken_pipe()));
        }
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.severed(cx) {
            return std::task::Poll::Ready(Err(broken_pipe()));
        }
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

// ===== TestNode ==============================================================

struct TestNode {
    id: String,
    db: DbPool,
    svc: Arc<BusService>,
    manager: Arc<ReplicationManager>,
    follower_factory: Arc<GlueFollowerFactory>,
    ledger: Arc<NodeLedger>,
    /// While set, this node's authorizer refuses `Consume`.
    deny_consume: Arc<AtomicBool>,
    _bus_dir: TempDir,
    _db_dir: TempDir,
}

/// Fast-but-not-instant config so a 3-node scenario (Hello, ISR warm-up,
/// lease expiry, election, majority) fits comfortably inside 60 s while
/// still exercising every real timer, not a stubbed-out one.
fn leader_config() -> LeaderConfig {
    LeaderConfig {
        heartbeat_interval: Duration::from_millis(50),
        offsets_coalesce_interval: Duration::from_millis(50),
        replica_lag_max_bytes: 64 * 1024 * 1024,
        replica_lag_max_ms: 5_000,
        batch_fetch_max_bytes: 1024 * 1024,
        ..LeaderConfig::default()
    }
}

fn follower_config() -> FollowerConfig {
    FollowerConfig {
        ack_every_n_batches: 1,
        ack_interval: Duration::from_millis(30),
        leader_lease: Duration::from_millis(400),
    }
}

const LEASE_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// `T_alone` of the test nodes: how long a peer must be out of reach of the
/// whole mesh before a replica acts without it. The production value is 5 s;
/// the scenarios here scale their flaps and silences against this one.
const TEST_ALONE_AFTER: Duration = Duration::from_millis(1500);
const ASSIGNMENT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Makes `user` a member of the suite's organisation on one node's own
/// database, as the sync of memberships does on a real cluster: a node that
/// serves a forwarded read of a user checks it there.
fn enroll_user(db: &DbPool, user: &str) {
    let conn = db.write().expect("db write");
    conn.execute(
        "INSERT OR IGNORE INTO organizations \
            (org_id, name, slug, contact_email, dpo_contact, retention_policy_json, status, created_at) \
         VALUES (?1, 'three node', 'three-node', NULL, NULL, NULL, 'active', \
                 strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
        [ORG],
    )
    .expect("organization row");
    conn.execute(
        "INSERT OR IGNORE INTO org_memberships (org_id, user_id, role_id, granted_at, granted_by) \
         VALUES (?1, ?2, 'role-org-admin', '2026-01-01T00:00:00Z', 'test')",
        [ORG, user],
    )
    .expect("membership row");
}

fn build_node(
    id: &str,
    env: NodeEnvironment,
    ledger: Arc<SharedLedger>,
    registry: Arc<TransportRegistry>,
) -> TestNode {
    let bus_dir = tempfile::tempdir().expect("bus_dir");
    let db_dir = tempfile::tempdir().expect("db_dir");
    let db_path = db_dir.path().join("tentaflow.db");
    let db: DbPool = tentaflow_core::db::init(&db_path).expect("db init");
    tentaflow_core::services::environment::set_node_environment(&db, env)
        .expect("set_node_environment");
    build_node_on(id, env, ledger, registry, bus_dir, db_dir, db)
}

/// A node on a disk it already has: what a restarted process finds.
fn build_node_on(
    id: &str,
    env: NodeEnvironment,
    ledger: Arc<SharedLedger>,
    registry: Arc<TransportRegistry>,
    bus_dir: TempDir,
    db_dir: TempDir,
    db: DbPool,
) -> TestNode {
    let deny_consume = Arc::new(AtomicBool::new(false));
    let svc = Arc::new(
        BusService::new(engine_config(&bus_dir, &db, &deny_consume)).expect("BusService::new"),
    );
    let engine = Engine {
        svc,
        db,
        deny_consume,
        bus_dir,
        db_dir,
    };
    install_replication(id, env, ledger, registry, engine)
}

/// A node's bus engine before replication is wired to it: what a process
/// holds between starting its engines and bringing its mesh up.
struct Engine {
    svc: Arc<BusService>,
    db: DbPool,
    deny_consume: Arc<AtomicBool>,
    bus_dir: TempDir,
    db_dir: TempDir,
}

fn engine_config(bus_dir: &TempDir, db: &DbPool, deny_consume: &Arc<AtomicBool>) -> BusInitConfig {
    let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
    tentaflow_core::bus::db::migrate(&local_conn).expect("migrate local db");
    let local_db: DbPool = Arc::new(tentaflow_core::db::Db::from_connection(local_conn));
    enroll_user(db, ctx().actor.as_deref().expect("the test actor"));
    BusInitConfig {
        instance_id: tentaflow_core::bus::instance::BusInstanceId::parse(TEST_INSTANCE_ID)
            .expect("valid instance id"),
        local_db,
        bus_dir: bus_dir.path().to_path_buf(),
        db: db.clone(),
        authorizer: Arc::new(AllowAllAuthorizer {
            deny_consume: Arc::clone(deny_consume),
        }),
        retention_interval: None,
        dedup_expected_rate_per_sec: 10_000,
        partition_handle_lru: None,
        publish_ack_timeout: Duration::from_secs(5),
        settings_cipher: Some(Arc::new(tentaflow_core::crypto::SettingsCipher::new(
            &[7u8; 32],
        ))),
    }
}

/// Wires a replication manager to a running engine, as the mesh coming up
/// does on a real node.
fn install_replication(
    id: &str,
    env: NodeEnvironment,
    ledger: Arc<SharedLedger>,
    registry: Arc<TransportRegistry>,
    engine: Engine,
) -> TestNode {
    let Engine {
        svc,
        db,
        deny_consume,
        bus_dir,
        db_dir,
    } = engine;
    let provider: Arc<dyn PartitionProvider> = Arc::clone(&svc) as Arc<dyn PartitionProvider>;
    let transport: Arc<dyn Transport> = Arc::new(DuplexTransport {
        local_node_id: id.to_string(),
        local_env: env,
        registry: Arc::clone(&registry),
    });
    let metrics = Arc::new(LeaderMetrics::new());
    let leader_factory = Arc::new(GlueLeaderFactory::new(
        id,
        env,
        Arc::clone(&provider),
        Arc::clone(&transport),
        leader_config(),
        metrics,
    ));
    // The cluster is built in one go and its leader killed on purpose: there
    // is no restart whose link to wait for.
    let follower_factory = Arc::new(
        GlueFollowerFactory::new(id, env, Arc::clone(&provider), follower_config())
            .with_stand_delays(Duration::ZERO, Duration::ZERO)
            .with_alone_after(TEST_ALONE_AFTER),
    );
    let audit = Arc::new(AuditLogReplAudit::new(db.clone(), id));
    let ledger = Arc::new(NodeLedger {
        node: id.to_string(),
        shared: ledger,
    });

    let manager = ReplicationManager::new(ReplicationManagerConfig {
        instance_id: TEST_INSTANCE_ID.to_string(),
        local_node_id: id.to_string(),
        local_env: env,
        transport,
        ledger: Arc::clone(&ledger) as Arc<dyn LedgerAdmission>,
        assignments: Arc::clone(&ledger) as Arc<dyn AssignmentStore>,
        leader_factory,
        follower_factory: Arc::clone(&follower_factory) as Arc<dyn FollowerRunnerFactory>,
        audit,
        leo_query_timeout: Duration::from_millis(150),
        majority_await_timeout: Duration::from_millis(500),
    });

    svc.set_replication(Arc::clone(&manager) as Arc<dyn ReplicationCoordinator>);
    manager.set_forward_handler(Arc::downgrade(&svc) as Weak<dyn ForwardedPublishHandler>);
    registry.register(id, Arc::clone(&manager), env);

    TestNode {
        id: id.to_string(),
        db,
        svc,
        manager,
        follower_factory,
        ledger,
        deny_consume,
        _bus_dir: bus_dir,
        _db_dir: db_dir,
    }
}

/// Mirrors `bus/replication/init.rs`'s `spawn_lease_check_loop` +
/// `spawn_assignment_poll_loop`, generic over `Arc<dyn AssignmentStore>`
/// instead of the concrete `SqliteLedgerAssignmentStore` (this test has no
/// SQLite-backed ledger to poll) - short intervals so a real election
/// reaches every node within a couple hundred ms of wall time.
fn spawn_background_loops(node: &TestNode) {
    spawn_lease_check_loop(node);
    spawn_assignment_poll_loop(node);
}

fn spawn_lease_check_loop(node: &TestNode) {
    let manager = Arc::clone(&node.manager);
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(LEASE_CHECK_INTERVAL);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = ticker.tick() => {
                    manager.check_leases().await;
                    manager.check_alone_rules().await;
                }
            }
        }
    });
}

/// Only the RF 2 rule of the periodic tick: a leader that starts alone commits
/// once the manager has cleared it.
fn spawn_alone_rule_loop(node: &TestNode) {
    let manager = Arc::clone(&node.manager);
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(LEASE_CHECK_INTERVAL);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = ticker.tick() => manager.check_alone_rules().await,
            }
        }
    });
}

fn spawn_assignment_poll_loop(node: &TestNode) {
    let manager = Arc::clone(&node.manager);
    let ledger = Arc::clone(&node.ledger);
    let local_node_id = node.id.clone();
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut known: HashMap<PartitionKey, (u32, i64)> = HashMap::new();
        let mut ticker = tokio::time::interval(ASSIGNMENT_POLL_INTERVAL);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = ticker.tick() => {
                    let Ok(rows) = ledger.list_for_node(TEST_INSTANCE_ID, &local_node_id) else {
                        continue;
                    };
                    for a in rows {
                        let key = (a.org_id.clone(), a.topic.clone(), a.partition);
                        let fingerprint = (a.leader_epoch, a.updated_at_ms);
                        if known.get(&key) == Some(&fingerprint) {
                            continue;
                        }
                        known.insert(key, fingerprint);
                        manager.apply_assignment(a).await;
                    }
                }
            }
        }
    });
}

/// The incarnation of the test topic `node` holds - what every placement of
/// it must name (`PartitionAssignment::topic_generation`).
fn topic_generation(node: &TestNode) -> u64 {
    tentaflow_core::db::repository::bus_topic_get(&node.db, TEST_INSTANCE_ID, ORG, TOPIC)
        .expect("read topic row")
        .expect("topic row")
        .generation
}

fn assignment(
    generation: u64,
    replicas: &[&str],
    leader: &str,
    epoch: u32,
    partition: u32,
) -> PartitionAssignment {
    PartitionAssignment {
        instance_id: TEST_INSTANCE_ID.to_string(),
        org_id: ORG.to_string(),
        topic: TOPIC.to_string(),
        partition,
        leader_node_id: leader.to_string(),
        replicas: replicas.iter().map(|s| s.to_string()).collect(),
        isr: replicas.iter().map(|s| s.to_string()).collect(),
        leader_epoch: epoch,
        updated_at_ms: 0,
        topic_generation: generation,
        epoch_slots: Default::default(),
    }
}

/// Builds a 3-node cluster (A/B/C, all `Prod`), a topic `t` with
/// `partitions` partitions, RF=3, `acks`, leader=A for every partition -
/// applied directly to each node's registry (bypassing the ledger's own
/// `propose` admission for this INITIAL assignment, then seeding it into the
/// shared ledger so a LATER election's `propose` has the right baseline
/// epoch to beat). Does NOT wait for the B/C Hello handshake to finish -
/// scenarios that need replication to be live (anything publishing with
/// `acks=quorum`, or that depends on `preflight`'s live-ISR gate) must call
/// `wait_for_hello_handshake` first.
async fn build_cluster(
    partitions: u32,
    acks: Acks,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    let cluster = build_cluster_placed(partitions, acks, &["A", "B", "C"], "A").await;
    for node in &cluster.0 {
        spawn_background_loops(node);
    }
    cluster
}

/// `build_cluster` with the epoch-1 placement given: `replicas` (a subset of
/// A/B/C) led by `leader`, which may name a node that is not there - a
/// leader already gone when the scenario starts. Spawns no background loop;
/// the scenario picks the ones it runs.
async fn build_cluster_placed(
    partitions: u32,
    acks: Acks,
    replicas: &[&str],
    leader: &str,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    build_cluster_led_by(partitions, acks, replicas, |_| leader.to_string()).await
}

/// `build_cluster_placed` with the epoch-1 leader chosen per partition.
async fn build_cluster_led_by(
    partitions: u32,
    acks: Acks,
    replicas: &[&str],
    leader_of: impl Fn(u32) -> String,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    build_cluster_guaranteeing(
        partitions,
        acks,
        AckGuarantee::default(),
        replicas,
        leader_of,
    )
    .await
}

/// `build_cluster_led_by` with the topic's `AckGuarantee` given.
async fn build_cluster_guaranteeing(
    partitions: u32,
    acks: Acks,
    guarantee: AckGuarantee,
    replicas: &[&str],
    leader_of: impl Fn(u32) -> String,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    let (nodes, ledger, registry) =
        build_unplaced_cluster_with(partitions, acks, guarantee, replicas.len(), &[]).await;
    let generation = topic_generation(&nodes[0]);
    for p in 0..partitions {
        let a0 = assignment(generation, replicas, &leader_of(p), 1, p);
        ledger.seed(a0.clone());
        for node in &nodes {
            node.manager.apply_assignment(a0.clone()).await;
        }
    }

    (nodes, ledger, registry)
}

/// A 3-node cluster (A/B/C, all `Prod`) with the topic `t` created on A,
/// with the given `AckGuarantee`, and its row copied to B and C the way the
/// ledger replicates it: one incarnation, the one every placement names.
/// Nothing is placed yet. The row is not copied to the nodes named in
/// `withhold_from` (the test copies it later).
async fn build_unplaced_cluster_with(
    partitions: u32,
    acks: Acks,
    guarantee: AckGuarantee,
    replication_factor: usize,
    withhold_from: &[&str],
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    init_tracing();
    let ledger = SharedLedger::new();
    let registry = TransportRegistry::new();
    let a = build_node(
        "A",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );
    let b = build_node(
        "B",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );
    let c = build_node(
        "C",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );
    let nodes = vec![a, b, c];

    nodes[0]
        .svc
        .create_topic(
            &ctx(),
            TOPIC,
            TopicOptions {
                partitions: Some(partitions),
                replication_factor: Some(replication_factor as u32),
                acks: Some(acks),
                ack_guarantee: Some(guarantee),
                ..Default::default()
            },
        )
        .expect("create_topic");
    let row =
        tentaflow_core::db::repository::bus_topic_get(&nodes[0].db, TEST_INSTANCE_ID, ORG, TOPIC)
            .expect("read topic row")
            .expect("topic row");
    for node in &nodes[1..] {
        if withhold_from.contains(&node.id.as_str()) {
            continue;
        }
        tentaflow_core::db::repository::bus_topic_create(&node.db, &row)
            .expect("replicate topic row");
    }

    (nodes, ledger, registry)
}

/// Waits for the initial Hello handshake to be complete on BOTH ends of
/// every partition - the suite's gate for "replication is genuinely live
/// through the production accept path", which every scenario that publishes
/// must wait on first.
///
/// Two independent halves, both required:
/// - `Partition::leader_epoch() == 1` on B and C: written by the FOLLOWER's
///   own `Hello` handling, so it proves the real
///   `ReplicationManager::accept_stream` -> `FollowerRunnerFactory::spawn`
///   round trip (the one `glue.rs`'s unit tests bypass by calling `spawn`
///   directly) completed, and a timeout here means it never did;
/// - `snapshot()`'s per-partition `isr` on A containing B and C: the
///   LEADER's live ISR (`LeaderHandle::isr` via `PartitionLeader::
///   isr_members`), which only gains a replica once A itself has processed
///   that replica's `HelloAck`. Without this half a scenario could publish
///   while `preflight` still sees `{A}` alone and refuse with
///   `NotEnoughReplicas` - a race, not a bug.
async fn wait_for_hello_handshake(nodes: &[TestNode], partitions: u32, timeout: Duration) -> bool {
    let a = find_node(nodes, "A");
    let b = find_node(nodes, "B");
    let c = find_node(nodes, "C");
    let describe_state = |partitions: u32| -> String {
        let mut state = Vec::new();
        let leader_isr = a.manager.snapshot(ORG, Some(TOPIC)).partitions;
        for p in 0..partitions {
            let b_epoch = b
                .svc
                .local_partition(&ctx(), TOPIC, p)
                .map(|part| part.leader_epoch());
            let c_epoch = c
                .svc
                .local_partition(&ctx(), TOPIC, p)
                .map(|part| part.leader_epoch());
            let isr = leader_isr
                .iter()
                .find(|info| info.partition == p)
                .map(|info| format!("{:?}", info.isr))
                .unwrap_or_else(|| "<no entry>".to_string());
            state.push(format!(
                "p{p}: b_epoch={b_epoch:?} c_epoch={c_epoch:?} a_isr={isr}"
            ));
        }
        state.join("; ")
    };
    let ok = wait_until(timeout, || {
        let leader_isr = a.manager.snapshot(ORG, Some(TOPIC)).partitions;
        (0..partitions).all(|p| {
            b.svc
                .local_partition(&ctx(), TOPIC, p)
                .map(|part| part.leader_epoch() == 1)
                .unwrap_or(false)
                && c.svc
                    .local_partition(&ctx(), TOPIC, p)
                    .map(|part| part.leader_epoch() == 1)
                    .unwrap_or(false)
                && leader_isr
                    .iter()
                    .any(|info| info.partition == p && info.isr.iter().any(|m| m == "B"))
                && leader_isr
                    .iter()
                    .any(|info| info.partition == p && info.isr.iter().any(|m| m == "C"))
        })
    })
    .await;
    if !ok {
        eprintln!(
            "hello handshake incomplete after {timeout:?}: {} | roles: a={:?} b={:?} c={:?}",
            describe_state(partitions),
            a.manager.role(ORG, TOPIC, 0),
            b.manager.role(ORG, TOPIC, 0),
            c.manager.role(ORG, TOPIC, 0),
        );
    }
    ok
}

async fn wait_until<F: Fn() -> bool>(timeout: Duration, cond: F) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The nodes of a cluster built by `build_cluster_placed` stand for replicas
/// that followed the epoch-1 leader before it went away: a node that has not
/// caught up with a leader since it started does not stand over one it cannot
/// reach (`ReplicationManager::in_sync_since_start`).
async fn followed_the_first_leader(nodes: &[TestNode], partitions: u32) {
    for p in 0..partitions {
        for node in nodes {
            let key = (ORG.to_string(), TOPIC.to_string(), p);
            let row = node.ledger.shared.rows.lock().get(&key).cloned();
            if let Some(row) = row {
                node.follower_factory.note_led(&row);
            }
        }
    }
}

fn find_node<'a>(nodes: &'a [TestNode], id: &str) -> &'a TestNode {
    nodes.iter().find(|n| n.id == id).expect("node exists")
}

async fn publish_text(
    node: &TestNode,
    partition: Option<u32>,
    payload: &str,
) -> Result<tentaflow_core::bus::PublishResult, BusServiceError> {
    publish_text_to(&node.svc, partition, payload).await
}

async fn publish_text_to(
    svc: &BusService,
    partition: Option<u32>,
    payload: &str,
) -> Result<tentaflow_core::bus::PublishResult, BusServiceError> {
    svc.publish_async(
        &ctx(),
        TOPIC,
        PublishBatch {
            partition,
            producer: None,
            records: vec![PublishRecord {
                key: None,
                headers: vec![],
                payload: Bytes::from(payload.to_string()),
                timestamp_ms: 0,
                schema_id: 0,
                seq: None,
            }],
        },
    )
    .await
}

/// Reads every record's raw payload directly off a node's own engine
/// partition (`PartitionProvider::partition`, not `BusService::peek` -
/// `peek` is leader-only, and this must also work on a follower to prove
/// byte-identical replication).
fn read_all_payloads(node: &TestNode, partition: u32) -> Vec<Vec<u8>> {
    let part = node
        .svc
        .local_partition(&ctx(), TOPIC, partition)
        .expect("partition handle");
    part.open_reader()
        .fetch_from_offset(0, 16 * 1024 * 1024)
        .expect("fetch_from_offset")
        .into_iter()
        .flat_map(|b| {
            b.records()
                .map(|r| r.unwrap().payload.to_vec())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The group's committed offset in THIS node's own local offset store. Read
/// through `PartitionProvider::follower_stores` rather than any service call:
/// on a follower the `open_consumer`/`peek`/`commit` paths are all
/// leader-gated, so the store itself is the only way to see what replication
/// actually landed there.
fn committed_group_offset(node: &TestNode, group: &str, partition: u32) -> u64 {
    PartitionProvider::follower_stores(node.svc.as_ref())
        .offsets
        .committed_offset(ORG, group, TOPIC, partition)
        .expect("committed_offset")
}

fn log_end_offset(node: &TestNode, partition: u32) -> u64 {
    node.svc
        .local_partition(&ctx(), TOPIC, partition)
        .expect("partition handle")
        .log_end_offset()
}

fn high_watermark(node: &TestNode, partition: u32) -> u64 {
    node.svc
        .local_partition(&ctx(), TOPIC, partition)
        .expect("partition handle")
        .high_watermark()
}

fn shutdown_all(nodes: &[TestNode]) {
    for n in nodes {
        n.manager.shutdown();
    }
}

// ===== Scenario 1: quorum publish replicates byte-identical, hw follows ===

/// The suite's end-to-end proof that the production accept path replicates:
/// B and C handshakes complete through the REAL
/// `ReplicationManager::accept_stream` (not `glue.rs`'s `spawn`-direct
/// bypass), a `acks=quorum` publish through A reaches both followers
/// byte-identically, and `hw` follows once a majority has acked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn publish_through_leader_replicates_byte_identical_and_hw_follows() {
    let (nodes, _ledger, _registry) = build_cluster(2, Acks::Quorum).await;
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    let c = find_node(&nodes, "C");
    assert!(
        wait_for_hello_handshake(&nodes, 2, Duration::from_secs(10)).await,
        "B/C never completed the initial Hello handshake for every partition"
    );

    for i in 0..20u32 {
        let res = publish_text(a, Some(0), &format!("msg-{i}"))
            .await
            .unwrap_or_else(|e| panic!("publish {i} failed: {e}"));
        assert_eq!(res.accepted, 1);
    }

    assert!(
        wait_until(Duration::from_secs(10), || log_end_offset(b, 0) >= 20
            && log_end_offset(c, 0) >= 20)
        .await,
        "followers never caught up: b_leo={} c_leo={}",
        log_end_offset(b, 0),
        log_end_offset(c, 0)
    );

    let leader_payloads = read_all_payloads(a, 0);
    let b_payloads = read_all_payloads(b, 0);
    let c_payloads = read_all_payloads(c, 0);
    assert_eq!(leader_payloads.len(), 20);
    assert_eq!(leader_payloads, b_payloads, "B must be byte-identical to A");
    assert_eq!(leader_payloads, c_payloads, "C must be byte-identical to A");

    // hw follows: with acks=quorum and 3-way ISR, hw must reach leo on the
    // leader once at least a majority (2 of 3) has acked every record.
    assert!(
        wait_until(Duration::from_secs(5), || high_watermark(a, 0) >= 20).await,
        "leader hw never caught up to leo: hw={}",
        high_watermark(a, 0)
    );

    shutdown_all(&nodes);
}

// ===== Forwarding a write to the partition leader ==========================

/// The records `node` holds for `partition` - key, payload and the headers
/// the producer set (the broker's own `tf.*` stamps are left out).
fn read_all_records(
    node: &TestNode,
    partition: u32,
) -> Vec<(Option<Vec<u8>>, Vec<u8>, Vec<(String, Vec<u8>)>)> {
    node.svc
        .local_partition(&ctx(), TOPIC, partition)
        .expect("partition handle")
        .open_reader()
        .fetch_from_offset(0, 16 * 1024 * 1024)
        .expect("fetch_from_offset")
        .into_iter()
        .flat_map(|b| {
            b.records()
                .map(|r| {
                    let r = r.unwrap();
                    let headers = r
                        .headers
                        .iter()
                        .filter(|(k, _)| !k.starts_with(b"tf."))
                        .map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.to_vec()))
                        .collect();
                    (r.key.map(|k| k.to_vec()), r.payload.to_vec(), headers)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn binary_record(key: &str, payload: Vec<u8>) -> PublishRecord {
    PublishRecord {
        key: Some(Bytes::from(key.to_string())),
        headers: vec![("trace".to_string(), Bytes::from_static(&[0xFF, 0x00, 0x7F]))],
        payload: Bytes::from(payload),
        timestamp_ms: 1_700_000_000_000,
        schema_id: 0,
        seq: None,
    }
}

async fn publish_records(
    node: &TestNode,
    partition: Option<u32>,
    records: Vec<PublishRecord>,
) -> Result<tentaflow_core::bus::PublishResult, BusServiceError> {
    publish_records_as(node, &ctx(), partition, records).await
}

async fn publish_records_as(
    node: &TestNode,
    ctx: &BusCallContext,
    partition: Option<u32>,
    records: Vec<PublishRecord>,
) -> Result<tentaflow_core::bus::PublishResult, BusServiceError> {
    node.svc
        .publish_async(
            ctx,
            TOPIC,
            PublishBatch {
                partition,
                producer: None,
                records,
            },
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn publish_on_a_follower_lands_on_the_leader_byte_for_byte() {
    let (nodes, _ledger, registry) = build_cluster(1, Acks::Quorum).await;
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    let c = find_node(&nodes, "C");
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "the Hello handshake never completed"
    );

    let every_byte: Vec<u8> = (0..=255u8).collect();
    let result = publish_records(b, Some(0), vec![binary_record("k-1", every_byte.clone())])
        .await
        .unwrap_or_else(|e| panic!("publish on a follower failed: {e:?}"));
    assert_eq!(result.accepted, 1);
    assert_eq!(result.partitions.len(), 1);
    assert_eq!(result.partitions[0].base_offset, 0);

    let expected = vec![(
        Some(b"k-1".to_vec()),
        every_byte,
        vec![("trace".to_string(), vec![0xFF, 0x00, 0x7F])],
    )];
    // The reader stops at the high watermark, which trails the acknowledgement
    // that quorum gave the publisher by a moment.
    assert!(
        wait_until(Duration::from_secs(10), || !read_all_records(a, 0)
            .is_empty())
        .await,
        "the leader never showed the record"
    );
    assert_eq!(
        read_all_records(a, 0),
        expected,
        "the leader holds the record"
    );
    assert!(
        wait_until(Duration::from_secs(10), || [b, c]
            .iter()
            .all(|n| log_end_offset(n, 0) >= 1 && high_watermark(n, 0) >= 1))
        .await,
        "the record never replicated onward, or the watermark never reached the replicas"
    );
    assert_eq!(read_all_records(c, 0), expected);
    assert_eq!(
        read_all_records(b, 0),
        expected,
        "the forwarding node follows the leader like any replica"
    );
    assert_eq!(
        registry.forwards(),
        vec![("B".to_string(), "A".to_string())],
        "one forwarded request"
    );
    shutdown_all(&nodes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_system_actor_is_refused_on_a_forwarded_publish_to_an_ordinary_topic() {
    let (nodes, _ledger, _registry) = build_cluster(1, Acks::Quorum).await;
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "the Hello handshake never completed"
    );
    let mut system = ctx();
    system.actor = Some(tentaflow_core::services::bus_authorizer::SYSTEM_ACTOR.to_string());
    system.actor_kind = tentaflow_core::auth::actor::ActorKind::System;

    let err = publish_records_as(b, &system, Some(0), vec![binary_record("k", b"x".to_vec())])
        .await
        .unwrap_err();
    assert!(
        matches!(err, BusServiceError::PermissionDenied { .. }),
        "got {err:?}"
    );
    assert_eq!(log_end_offset(a, 0), 0, "nothing was written");
    shutdown_all(&nodes);
}

// ===== Scenario 4: Z12 - environment mismatch rejected both ways =========

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn z12_environment_mismatch_is_rejected_by_the_transport_gate_and_by_hello() {
    // ---- (a) fake-transport-level gate (mesh trust-check equivalent) ----
    let ledger = SharedLedger::new();
    let registry = TransportRegistry::new();
    let prod = build_node(
        "PROD",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );
    let test_node = build_node(
        "TEST",
        NodeEnvironment::Test,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );

    let transport = DuplexTransport {
        local_node_id: "PROD".to_string(),
        local_env: NodeEnvironment::Prod,
        registry: Arc::clone(&registry),
    };
    let before = registry.env_gate_rejections.load(Ordering::SeqCst);
    let result = transport.open_stream("TEST").await;
    assert!(
        result.is_err(),
        "a Prod node dialing a Test node must be rejected before any bytes are exchanged"
    );
    assert_eq!(
        registry.env_gate_rejections.load(Ordering::SeqCst),
        before + 1,
        "the pre-Hello environment gate rejection must be visible/countable (metric-equivalent)"
    );

    // ---- (b) Hello-level check inside `accept_stream` itself ----
    // Independent gate, exercised directly (bypassing this test's own
    // transport-level gate above) so it is proven on its own merits, not
    // merely "unreachable because (a) already blocked it" - PLAN-M2 §1b:
    // "Dwie bramki, żadna nie polega na drugiej".
    let (a_side, b_side) = tokio::io::duplex(64 * 1024);
    let (mut leader_recv, mut leader_send) = split(a_side);
    let (follower_recv, follower_send) = split(b_side);

    let accept_task = tokio::spawn({
        let manager = Arc::clone(&test_node.manager);
        async move {
            manager
                .accept_stream(
                    "prod-peer".to_string(),
                    Box::new(follower_recv),
                    Box::new(follower_send),
                )
                .await;
        }
    });

    frames::write_frame(
        &mut leader_send,
        &ReplFrame::Hello(ReplHello {
            instance_id: TEST_INSTANCE_ID.to_string(),
            org_id: ORG.to_string(),
            topic: TOPIC.to_string(),
            partition: 0,
            leader_node_id: "PROD".to_string(),
            leader_epoch: 1,
            replicas: vec!["PROD".to_string(), "TEST".to_string()],
            environment: NodeEnvironment::Prod, // mismatches TEST's own local_env
            topic_generation: Some(0),
            bus_features: 0,
            epoch_slots: Default::default(),
        }),
    )
    .await
    .expect("write Hello");

    match frames::read_frame(&mut leader_recv)
        .await
        .expect("read HelloAck")
    {
        ReplFrame::HelloAck(ack) => {
            assert!(
                !ack.accepted,
                "HelloAck must reject an environment mismatch"
            );
            assert_eq!(ack.environment, NodeEnvironment::Test);
            assert_eq!(
                ack.reject,
                Some(ReplReject::EnvironmentMismatch {
                    theirs: NodeEnvironment::Prod,
                    ours: NodeEnvironment::Test,
                }),
                "reject reason must name both sides' environments (UI/log visibility)"
            );
        }
        other => panic!("expected HelloAck, got {other:?}"),
    }
    accept_task
        .await
        .expect("accept_stream task must not panic");

    prod.manager.shutdown();
    test_node.manager.shutdown();
}

// ===== Scenario 5: graceful leader stop -> lease expiry -> election ->====
// ===== promotion with majority -> publish through the new leader =========

/// The module doc's graceful-stop case (PLAN-M2 §1g): A's leader lease stops
/// being refreshed, B or C's `check_leases` watchdog starts a real election,
/// the ledger majority admits it at a bumped epoch, and the promoted node is
/// again able to accept `acks=quorum` writes as the new leader - i.e. a
/// failover that leaves the partition write-refusing is a failure here, not a
/// documented gap.
///
/// Both halves are asserted here. This scenario used to stop at its first
/// publish (the module doc's feed-path defect), which left its election half
/// covered only indirectly - by
/// `committed_consumer_offsets_propagate_to_followers_and_survive_promotion`
/// driving the same lease-expiry -> `LeoQuery` -> majority-propose ->
/// epoch-bump promotion on an `acks=leader` cluster. With the feeder reading
/// past `hw`, the quorum version is testable, and it is the harder claim: a
/// failover must leave the partition able to ACCEPT `acks=quorum` writes, not
/// merely able to read what an `acks=leader` chain already committed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn graceful_leader_stop_promotes_a_follower_with_majority_and_bumps_epoch() {
    let (nodes, _ledger, _registry) = build_cluster(1, Acks::Quorum).await;
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "B/C never completed the initial Hello handshake"
    );
    for i in 0..5u32 {
        publish_text(find_node(&nodes, "A"), Some(0), &format!("pre-{i}"))
            .await
            .unwrap_or_else(|e| panic!("pre-failover publish {i} failed: {e}"));
    }
    assert!(
        wait_until(Duration::from_secs(5), || {
            log_end_offset(find_node(&nodes, "B"), 0) >= 5
                && log_end_offset(find_node(&nodes, "C"), 0) >= 5
        })
        .await,
        "followers never caught up before the graceful stop"
    );

    // Graceful stop of A (module doc's own distinction from `kill -9`,
    // unreachable in-process - PLAN-M2 §1g).
    find_node(&nodes, "A").manager.shutdown();

    // B and/or C's `leader_lease` (400 ms) expires with no more heartbeats
    // from A; `check_leases` (100 ms tick) starts an election on each.
    assert!(
        wait_until(Duration::from_secs(10), || {
            matches!(
                find_node(&nodes, "B").manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { epoch } if epoch > 1
            ) || matches!(
                find_node(&nodes, "C").manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { epoch } if epoch > 1
            )
        })
        .await,
        "no follower was promoted to leader with a bumped epoch within budget: B={:?} C={:?}",
        find_node(&nodes, "B").manager.role(ORG, TOPIC, 0),
        find_node(&nodes, "C").manager.role(ORG, TOPIC, 0),
    );

    let new_leader_id = if matches!(
        find_node(&nodes, "B").manager.role(ORG, TOPIC, 0),
        PartitionRole::Leader { .. }
    ) {
        "B"
    } else {
        "C"
    };
    let new_leader = find_node(&nodes, new_leader_id);

    let peer_id = if new_leader_id == "B" { "C" } else { "B" };

    // A promotion is only over when the NEW leader has a live ISR again, not
    // just a role: `preflight` gates an `acks=quorum` publish on
    // `LeaderHandle::isr()` (K-M2-2), and that set gains the surviving replica
    // only once the new leader's OWN replica stream to it finishes its
    // handshake - `execute_promotion_actions` dials every replica but itself,
    // so this is the promotion's work, not the peer's poll loop.
    assert!(
        wait_until(Duration::from_secs(10), || {
            new_leader
                .manager
                .snapshot(ORG, Some(TOPIC))
                .partitions
                .first()
                .map(|p| p.isr.iter().any(|m| m == peer_id))
                .unwrap_or(false)
        })
        .await,
        "new leader {new_leader_id} never regained a quorum-capable ISR after promotion: {:?}",
        new_leader
            .manager
            .snapshot(ORG, Some(TOPIC))
            .partitions
            .first()
            .map(|p| p.isr.clone()),
    );

    // Publish through the NEW leader at the topic's own `acks=quorum`.
    let publish_ctx = ctx();
    let publish_res = tokio::time::timeout(
        Duration::from_secs(5),
        new_leader.svc.publish_async(
            &publish_ctx,
            TOPIC,
            PublishBatch {
                partition: Some(0),
                producer: None,
                records: vec![PublishRecord {
                    key: None,
                    headers: vec![],
                    payload: Bytes::from_static(b"post-failover"),
                    timestamp_ms: 0,
                    schema_id: 0,
                    seq: None,
                }],
            },
        ),
    )
    .await
    .expect("publish through the new leader must not hang")
    .unwrap_or_else(|e| panic!("publish through the new leader {new_leader_id} must succeed: {e}"));
    assert_eq!(publish_res.accepted, 1);
    assert!(
        wait_until(Duration::from_secs(5), || log_end_offset(
            find_node(&nodes, peer_id),
            0
        ) >= 6)
        .await,
        "the post-failover record never reached the surviving replica {peer_id}: peer_leo={}",
        log_end_offset(find_node(&nodes, peer_id), 0),
    );

    shutdown_all(&nodes);
}

// ===== Scenario 7: K-M2-5 consumer offsets propagate and survive a =======
// ===== promotion (a promoted follower inherits the group's commit) ======

/// The one property `ReplOffsets` exists for (PLAN-M2 §1b, K-M2-5): a group
/// that committed on the leader must NOT start over after a failover. Every
/// single hop is covered by unit tests elsewhere (`leader.rs`'s coalescing,
/// `follower.rs`'s apply + monotonicity) - none of them proves the hops are
/// connected to each other, to a real `BusService::commit` call site, or to
/// what a consumer then sees on the promoted node. That wiring is what this
/// scenario pins.
///
/// `Acks::Leader`, not `quorum`: nothing in this property depends on the ack
/// level - offset frames ride the same streams as batches either way - and
/// staying on `leader` keeps the scenario about the wiring it pins rather than
/// about quorum commit timing, which scenarios 1 and 5 already cover.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn committed_consumer_offsets_propagate_to_followers_and_survive_promotion() {
    let (nodes, _ledger, _registry) = build_cluster(1, Acks::Leader).await;
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    let c = find_node(&nodes, "C");
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "B/C never completed the initial Hello handshake"
    );

    for i in 0..6u32 {
        publish_text(a, Some(0), &format!("rec-{i}"))
            .await
            .expect("pre-failover publish");
    }
    // `hw` too, not just `leo`: a consumer only ever reads committed
    // records, so the fetch below needs all six committed on the leader -
    // and the promoted node's `hw` is what bounds redelivery after failover.
    assert!(
        wait_until(Duration::from_secs(10), || high_watermark(b, 0) >= 6
            && high_watermark(c, 0) >= 6
            && high_watermark(a, 0) >= 6)
        .await,
        "replication never caught up: a_hw={} b_leo={} b_hw={} c_leo={} c_hw={}",
        high_watermark(a, 0),
        log_end_offset(b, 0),
        high_watermark(b, 0),
        log_end_offset(c, 0),
        high_watermark(c, 0)
    );

    // The commit goes in through the real consumer path on the leader:
    // `ConsumerHandle::commit` is leader-gated, so nothing in this scenario
    // can write a follower's offset store locally - any offset that shows up
    // on B/C below arrived on the wire, and only there.
    const GROUP: &str = "g-offsets";
    let consumer = a
        .svc
        .open_consumer(
            &ctx(),
            GROUP,
            &[TOPIC.to_string()],
            ConsumerConfig {
                commit_mode: tentaflow_core::bus::groups::CommitMode::Explicit,
            },
        )
        .expect("open_consumer on the leader");
    let fetched = consumer.fetch(1024 * 1024, 2_000).expect("fetch");
    assert_eq!(
        fetched.records.len(),
        6,
        "a fresh group must read from offset 0"
    );
    consumer
        .commit(&[(
            TopicPartition {
                topic: TOPIC.to_string(),
                partition: 0,
            },
            4,
        )])
        .expect("commit offset 4");

    // Bounded, never early (`offsets_coalesce_interval`, 50 ms here): both
    // followers must land the leader's commit without anyone calling them.
    for node in [b, c] {
        assert!(
            wait_until(Duration::from_secs(5), || committed_group_offset(
                node, GROUP, 0
            ) == 4)
            .await,
            "{group} commit never replicated to {node}: got {got}",
            group = GROUP,
            node = node.id,
            got = committed_group_offset(node, GROUP, 0)
        );
    }

    // Graceful stop of A, then a real election - same promotion path as
    // scenario 5.
    a.manager.shutdown();
    assert!(
        wait_until(Duration::from_secs(10), || {
            matches!(
                b.manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { epoch } if epoch > 1
            ) || matches!(
                c.manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { epoch } if epoch > 1
            )
        })
        .await,
        "no follower was promoted within budget: B={:?} C={:?}",
        b.manager.role(ORG, TOPIC, 0),
        c.manager.role(ORG, TOPIC, 0),
    );
    let new_leader = if matches!(b.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }) {
        b
    } else {
        c
    };

    assert_eq!(
        committed_group_offset(new_leader, GROUP, 0),
        4,
        "the promoted node must still hold the commit it inherited as a follower"
    );

    // The user-visible half: a consumer on the NEW leader resumes at the
    // inherited commit instead of replaying the log from offset 0.
    let resumed = new_leader
        .svc
        .open_consumer(
            &ctx(),
            GROUP,
            &[TOPIC.to_string()],
            ConsumerConfig {
                commit_mode: tentaflow_core::bus::groups::CommitMode::Explicit,
            },
        )
        .expect("open_consumer on the promoted leader");
    let after_failover = resumed.fetch(1024 * 1024, 2_000).expect("fetch");
    assert_eq!(
        after_failover.records.len(),
        2,
        "exactly the two uncommitted records may be redelivered after promotion"
    );
    assert_eq!(
        after_failover.records[0].offset, 4,
        "redelivery must start at the inherited committed offset"
    );

    shutdown_all(&nodes);
}

// ===== Scenario 9: leader dropped WITHOUT a graceful stop - exactly one ===
// ===== winner, the loser fenced, quorum ISR re-formed, publishes resume ===

/// The in-process crash-path gate for the P8 defects the 3-process chaos run
/// measured (`tests/process_three_node_bus_failover.rs`, M2-WYNIKI "promocja
/// nie jest wyłączna"): the leader vanishes WITHOUT a graceful handoff, both
/// survivors' leases expire within the same tick, BOTH self-elect at the
/// same next epoch - and the cluster must still converge to EXACTLY ONE
/// serving leader with a quorum ISR, instead of the measured ~48 s
/// mutual-`NotAReplica` livelock (`isr=1, required=2` on both sides).
///
/// What "dropped without a graceful stop" means in-process, honestly
/// stated: a real `kill -9` closes the process's sockets and aborts every
/// task it owns in one step. The in-process equivalent is cutting the node
/// out of the transport (survivors' re-dials fail like a dead host), so its
/// live duplex streams die from the survivors' side, and dropping the
/// node's own background loops so a "crashed" node cannot keep running
/// elections. The manager-level teardown (`ReplicationManager::shutdown`)
/// aborts exactly those stream tasks - the survivors observe transport EOF
/// either way (that is the equivalence `glue.rs`'s EOF→`lease_expired` fix
/// established) - and the meta flush `shutdown` performs on the way out is
/// not observable at the replication-protocol level. The genuinely SIGKILL-
/// specific parts (no fsync of in-flight records, process-level state) are
/// the run-only process test's subject; what THIS scenario pins is the
/// concurrent-double-election resolution, which no graceful-stop scenario
/// exercises deterministically.
///
/// Asserted, in order:
/// 1. exactly one of B/C ends up `Leader` at an epoch > 1, and it is the
///    LOWEST node id ("B") - the LeoQuery pre-vote + node-id tie-break
///    (K-M2-3) must decide the winner, not proposal arrival order;
/// 2. the loser's role is `Follower` of the winner at the winner's epoch
///    (it stepped down / never stayed up, rather than the mutual-refusal
///    split);
/// 3. the winner's LIVE ISR covers the loser (the ISR re-formed - the
///    second measured failure stage: a promoted leader that never
///    regains quorum);
/// 4. a publish through the winner at the topic's `acks=quorum` succeeds,
///    reaches the loser byte-identically, and the pre-crash chain is
///    intact on both.
///
/// What each layer of the fix is pinned by: the election's deterministic
/// single-candidate path (LeoQuery answered on the accept path + the
/// `choose_candidate` node-id tie-break) is what THIS scenario observes
/// end to end; the two belt-and-braces fences (promotion-time consult of
/// the materialized ledger row; Hello-time step-down of a facing leader)
/// have their own deterministic unit tests in `manager.rs`
/// (`promotion_yields_when_the_ledger_already_settled_on_a_lower_id_
/// leader`, `a_leader_receiving_an_equal_epoch_lower_id_peers_hello_
/// fences_itself` and siblings) because the in-process harness's shared
/// ledger converges rows instantly - unlike the real per-node
/// materialization whose convergence delay is exactly what made the
/// measured failure last ~48 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crashed_leader_without_graceful_stop_leaves_exactly_one_winner_with_quorum_isr() {
    let (mut nodes, _ledger, registry) = build_cluster(1, Acks::Quorum).await;
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    let c = find_node(&nodes, "C");
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "B/C never completed the initial Hello handshake"
    );
    for i in 0..5u32 {
        publish_text(a, Some(0), &format!("pre-{i}"))
            .await
            .unwrap_or_else(|e| panic!("pre-crash publish {i} failed: {e}"));
    }
    assert!(
        wait_until(Duration::from_secs(5), || {
            log_end_offset(b, 0) >= 5 && log_end_offset(c, 0) >= 5
        })
        .await,
        "followers never caught up before the crash"
    );

    // CRASH: cut A out of the transport (survivors' re-dials fail like they
    // would against a dead host - no accept handler answers, not even with
    // a rejection) and tear the node down. A real `kill -9` aborts every
    // task the process owns and lets the OS close its sockets; the
    // in-process equivalent must do the same to the leader's stream tasks
    // (they hold the duplex halves - without this the survivors would keep
    // receiving heartbeats from a "dead" node forever), which is what the
    // manager teardown does. What is deliberately absent is everything a
    // GRACEFUL handoff would involve: no `transfer_leader`, no leader
    // resignation through the ledger, no farewell to the followers - from
    // B's and C's point of view A simply stops answering mid-stream, which
    // is the observable this scenario's election race is built on. The
    // SIGKILL-specific disk-level parts are the run-only process test's
    // subject; the concurrent-double-election resolution is this test's.
    registry.peers.lock().remove("A");
    let a_pos = nodes.iter().position(|n| n.id == "A").expect("node A");
    let crashed = nodes.remove(a_pos);
    let crash_instant = tokio::time::Instant::now();
    crashed.manager.shutdown();
    drop(crashed);
    // Give the surviving streams a beat to observe the EOF before the
    // assertions start (the lease-expiry path is timing-driven, not
    // instantaneous); everything after this point waits on real state.
    tokio::time::sleep(Duration::from_millis(50)).await;

    let b = find_node(&nodes, "B");
    let c = find_node(&nodes, "C");

    // (0) IMMEDIATE SERVING BUDGET - the converge-locally gate (P8, the
    // last measured blocker: the 3-process chaos run's winner spent ~40 s
    // answering `not the leader (leader is <loser>)` while its registry
    // lagged its own settled ledger row, because the author's own
    // assignment op never materialized locally and a peer's loser op had
    // won the local slot). The first publish that gets past `preflight`
    // must be quorum-ACKED within this budget of the kill. The number:
    // the deterministic bound of the in-process chain is lease expiry
    // (400 ms) + lease-check tick (100 ms) + LeoQuery round (150 ms
    // budget) + majority (instant on this ledger) + ISR handshake
    // (milliseconds) ≈ 0.7 s worst case; 2 s is ~3x that bound (host
    // scheduling bursts) and still 4x tighter than PLAN §5.2's own 8 s P8
    // gate. A run that misses this budget reproduces the measured ~40 s
    // registry-lag window, scaled down.
    //
    // Retry shape: every attempt that fails FAST (`NotLeader` /
    // `NotEnoughReplicas` - preflight refuses before any append) retries
    // immediately. The FIRST attempt that gets past preflight runs to
    // completion under the remaining budget - its quorum ack must land
    // inside it, which is exactly the property under test. No retry ever
    // follows an in-flight append, so there are no duplicate-tail
    // ambiguities in the byte-identity assertions below.
    {
        let budget = Duration::from_secs(2);
        let deadline = crash_instant + budget;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "no quorum-acked publish within {budget:?} of the crash - the winner's \
                 serving capability did not converge immediately"
            );
            match tokio::time::timeout(remaining, publish_text(b, Some(0), "resume-0")).await {
                Ok(Ok(res)) if res.accepted == 1 => break,
                Ok(Ok(res)) => panic!("unexpected publish result: {res:?}"),
                // Failed fast before any append (not leader yet, or ISR
                // still below min_isr) - retry immediately.
                Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(10)).await,
                // The budget burned while this attempt was in flight: the
                // ack did not land in time. This is the failure the budget
                // exists to catch.
                Err(_) => panic!(
                    "the first publish that passed preflight was not quorum-acked \
                     within {budget:?} of the crash - serving capability did not \
                     converge immediately"
                ),
            }
        }
    }

    // (1) Exactly one winner, and (2) the loser is a Follower of it. The
    // winner is DETERMINISTIC, not first-come: both survivors' leases
    // expire within the same tick and both run elections, the LeoQuery
    // pre-vote (K-M2-3, answered on the accept path) shows equal leos, and
    // the node-id tie-break hands the candidacy to "B" ("B" < "C") on BOTH
    // sides - so C abandons without ever proposing. A run where C ends up
    // the leader means the pre-vote/tie-break chain broke.
    let winner_id;
    let loser_id;
    {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let b_role = b.manager.role(ORG, TOPIC, 0);
            let c_role = c.manager.role(ORG, TOPIC, 0);
            let b_leads = matches!(b_role, PartitionRole::Leader { epoch } if epoch > 1);
            let c_leads = matches!(c_role, PartitionRole::Leader { epoch } if epoch > 1);
            if b_leads && !c_leads {
                winner_id = "B";
                loser_id = "C";
                break;
            }
            if c_leads && !b_leads {
                winner_id = "C";
                loser_id = "B";
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no exclusive winner settled within budget: B={b_role:?} C={c_role:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert_eq!(
        winner_id, "B",
        "the equal-leo tie-break must elect the LOWEST node id survivor, not whoever \
         proposed first"
    );
    let (winner, loser) = (b, c);

    // (2) The loser converged onto the winner: follower of `winner_id` at
    // an epoch >= the winner's own (never a rival leader). This is a
    // WAITED-FOR state, not an instant one: the loser may still be running
    // (or about to run) its own election when the winner's leadership is
    // first observed, and its adoption of the winner's assignment rides
    // the poll loop; the convergence itself is what the fences guarantee.
    let winner_epoch = match winner.manager.role(ORG, TOPIC, 0) {
        PartitionRole::Leader { epoch } => epoch,
        other => panic!("winner {winner_id} lost leadership during settle: {other:?}"),
    };
    assert!(
        wait_until(Duration::from_secs(10), || matches!(
            loser.manager.role(ORG, TOPIC, 0),
            PartitionRole::Follower {
                ref leader_node_id,
                epoch,
            } if leader_node_id == winner_id && epoch >= winner_epoch
        ))
        .await,
        "loser {loser_id} never became a follower of {winner_id} at epoch >= {winner_epoch}: \
         final roles: winner={:?} loser={:?}",
        winner.manager.role(ORG, TOPIC, 0),
        loser.manager.role(ORG, TOPIC, 0),
    );

    // (3) The winner's LIVE ISR re-formed to include the loser (K-M2-2:
    // `preflight` gates `acks=quorum` on this set, not on the static
    // assignment). This is the assertion the chaos run's second failure
    // stage failed forever (`isr=1, required=2` on both survivors).
    assert!(
        wait_until(Duration::from_secs(10), || winner
            .manager
            .snapshot(ORG, Some(TOPIC))
            .partitions
            .first()
            .map(|p| p.isr.iter().any(|m| m == loser_id))
            .unwrap_or(false))
        .await,
        "winner {winner_id} never re-formed a quorum ISR with {loser_id}: {:?}",
        winner
            .manager
            .snapshot(ORG, Some(TOPIC))
            .partitions
            .first()
            .map(|p| p.isr.clone()),
    );

    // (4) Publishes resume through the winner and replicate byte-identically.
    // The record from step (0) ("resume-0") plus this one ("post-crash")
    // ride on top of the 5 pre-crash records: 7 total.
    let res = publish_text(winner, Some(0), "post-crash")
        .await
        .unwrap_or_else(|e| panic!("publish through the new leader {winner_id} failed: {e}"));
    assert_eq!(res.accepted, 1);
    assert!(
        wait_until(Duration::from_secs(5), || log_end_offset(loser, 0) >= 7).await,
        "the post-crash records never reached the fenced loser {loser_id}"
    );
    let winner_payloads = read_all_payloads(winner, 0);
    assert_eq!(winner_payloads.len(), 7);
    assert_eq!(
        read_all_payloads(loser, 0),
        winner_payloads,
        "the fenced loser must hold the winner's log byte-identically (truncated \
         to the winner's authority if it ever grew past it)"
    );

    b.manager.shutdown();
    c.manager.shutdown();
}

// ===== Scenario 6: router demux keeps two instances' registries isolated ==

/// plan-app-platform §1.6/§7 W5: with `singleton = false`, one physical
/// node can run several TentaBus instances, but the mesh still exposes
/// exactly ONE `ALPN_BUS` accept slot (`mesh/iroh_manager.rs`'s single
/// `Option<BusAcceptHandler>`). `replication::router` is what makes that
/// safe: it reads an inbound stream's first frame, resolves the NAMED
/// instance's own `ReplicationManager`, and only then looks anything up by
/// `PartitionKey` - inside THAT manager's own `registry`, never any other
/// instance's (`manager::PartitionKey`'s own doc explains why a 3-tuple is
/// sufficient given exactly this ordering).
///
/// Two bare managers stand in for "one node running two instances" - no
/// `TestNode`/`build_cluster` reuse, deliberately: reworking that harness's
/// `TransportRegistry`/`DuplexTransport` (one manager per node id today) to
/// route by instance too would touch every other scenario in this file for
/// a property the router alone already proves. Both managers are seeded
/// with an assignment for the SAME `(org, topic, partition)` key but a
/// DIFFERENT leader epoch - the exact shape that would silently collide if
/// the demux ever fell through to a `PartitionKey` lookup shared across
/// instances instead of resolving the instance first.
#[tokio::test]
async fn router_demux_never_lets_a_hello_for_one_instance_reach_another_instances_registry() {
    use tentaflow_core::bus::instance::BusInstanceId;
    use tentaflow_core::bus::replication::manager::{
        FollowerRunner, FollowerRunnerFactory, LeaderHandle, LeaderHandleFactory, ReplAudit,
    };
    use tentaflow_core::bus::replication::router;

    // Every fake below is only ever exercised on a `Reject`/`UnknownInstance`
    // verdict, so `transport`/`leader_factory`/`follower_factory`/`audit`
    // must never actually be called - `unimplemented!()` bodies turn a
    // routing bug that reaches them into a loud panic instead of a
    // silently-wrong pass.
    struct NeverCalledTransport;
    #[async_trait::async_trait]
    impl Transport for NeverCalledTransport {
        async fn open_stream(&self, _node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
            unimplemented!("this test never dials out")
        }
    }

    struct NoopLedger;
    impl LedgerAdmission for NoopLedger {
        fn admitted_by(&self, _op_id: OperationId) -> Vec<String> {
            Vec::new()
        }
    }
    impl AssignmentStore for NoopLedger {
        fn get(
            &self,
            _instance_id: &str,
            _org: &str,
            _topic: &str,
            _partition: u32,
        ) -> Result<Option<PartitionAssignment>, ReplError> {
            Ok(None)
        }
        fn list_for_topic(
            &self,
            _instance_id: &str,
            _org: &str,
            _topic: &str,
        ) -> Result<Vec<PartitionAssignment>, ReplError> {
            Ok(Vec::new())
        }
        fn list_for_node(
            &self,
            _instance_id: &str,
            _node_id: &str,
        ) -> Result<Vec<PartitionAssignment>, ReplError> {
            Ok(Vec::new())
        }
        fn preferred_leader_counts(
            &self,
            _instance_id: &str,
        ) -> Result<HashMap<String, u32>, ReplError> {
            Ok(HashMap::new())
        }
        fn propose(&self, _assignment: PartitionAssignment) -> Result<OperationId, ReplError> {
            Err(ReplError::Internal(
                "this test applies assignments directly, never proposes".into(),
            ))
        }
    }

    struct NeverCalledLeaderFactory;
    impl LeaderHandleFactory for NeverCalledLeaderFactory {
        fn spawn(
            &self,
            _assignment: &PartitionAssignment,
            _replica_streams: Vec<(String, BusRecv, BusSend)>,
        ) -> Result<Box<dyn LeaderHandle>, ReplError> {
            unimplemented!("both managers' assignments are Follower role")
        }
        fn spawn_deferred(
            &self,
            _assignment: &PartitionAssignment,
            _replica_streams: Vec<(String, BusRecv, BusSend)>,
        ) -> Result<Box<dyn LeaderHandle>, ReplError> {
            unimplemented!("both managers' assignments are Follower role")
        }
    }

    struct NeverCalledFollowerFactory;
    impl FollowerRunnerFactory for NeverCalledFollowerFactory {
        fn spawn(
            &self,
            _assignment: &PartitionAssignment,
            _hello: ReplHello,
            _leader_recv: BusRecv,
            _leader_send: BusSend,
        ) -> Result<Box<dyn FollowerRunner>, ReplError> {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn undialed_lease(&self) -> Duration {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn leader_lease(&self) -> Duration {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn election_stagger(&self) -> Duration {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn fence_to_epoch(
            &self,
            _assignment: &PartitionAssignment,
            _epoch: u32,
        ) -> Result<u32, ReplError> {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn fence_for_change(
            &self,
            _assignment: &PartitionAssignment,
            _epoch: u32,
        ) -> Result<Option<LogPosition>, ReplError> {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn store_set_change(
            &self,
            _assignment: &PartitionAssignment,
            _record: &[u8],
        ) -> Result<(), ReplError> {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
        fn load_set_change(
            &self,
            _assignment: &PartitionAssignment,
        ) -> Result<Option<Vec<u8>>, ReplError> {
            // Read when the assignments are applied.
            Ok(None)
        }
        fn local_log_position(
            &self,
            _assignment: &PartitionAssignment,
        ) -> Result<LogPosition, ReplError> {
            unimplemented!("this test only ever reaches Reject/UnknownInstance verdicts")
        }
    }

    struct NoopAudit;
    impl ReplAudit for NoopAudit {
        fn failover(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _from_node: Option<&str>,
            _to_node: &str,
            _from_epoch: u32,
            _to_epoch: u32,
            _duration_ms: u64,
            _reason: &str,
        ) {
        }
        fn transfer(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _from: &str,
            _to: &str,
            _epoch: u32,
        ) {
        }
        fn copy_removed(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _node_id: &str,
            _epoch: u32,
            _copies: usize,
        ) {
        }
    }

    fn bare_manager(instance_id: &str, local_node_id: &str) -> Arc<ReplicationManager> {
        ReplicationManager::new(ReplicationManagerConfig {
            instance_id: instance_id.to_string(),
            local_node_id: local_node_id.to_string(),
            local_env: NodeEnvironment::Prod,
            transport: Arc::new(NeverCalledTransport),
            ledger: Arc::new(NoopLedger),
            assignments: Arc::new(NoopLedger),
            leader_factory: Arc::new(NeverCalledLeaderFactory),
            follower_factory: Arc::new(NeverCalledFollowerFactory),
            audit: Arc::new(NoopAudit),
            leo_query_timeout: Duration::from_millis(60),
            majority_await_timeout: Duration::from_millis(150),
        })
    }

    let instance_a = BusInstanceId::parse("tentabus-0000000a").expect("valid instance id");
    let instance_b = BusInstanceId::parse("tentabus-0000000b").expect("valid instance id");

    let mgr_a = bare_manager(instance_a.as_str(), "A_LOCAL");
    let mgr_b = bare_manager(instance_b.as_str(), "B_LOCAL");

    // SAME `(org, topic, partition)` key, DIFFERENT epoch per instance -
    // see this test's own doc for why that shape matters here.
    mgr_a
        .apply_assignment(PartitionAssignment {
            instance_id: instance_a.as_str().to_string(),
            org_id: ORG.to_string(),
            topic: TOPIC.to_string(),
            partition: 0,
            leader_node_id: "X_LEADER".to_string(),
            replicas: vec!["A_LOCAL".to_string(), "X_LEADER".to_string()],
            isr: vec!["A_LOCAL".to_string(), "X_LEADER".to_string()],
            leader_epoch: 5,
            updated_at_ms: 0,
            topic_generation: 0,
            epoch_slots: Default::default(),
        })
        .await;
    mgr_b
        .apply_assignment(PartitionAssignment {
            instance_id: instance_b.as_str().to_string(),
            org_id: ORG.to_string(),
            topic: TOPIC.to_string(),
            partition: 0,
            leader_node_id: "Y_LEADER".to_string(),
            replicas: vec!["B_LOCAL".to_string(), "Y_LEADER".to_string()],
            isr: vec!["B_LOCAL".to_string(), "Y_LEADER".to_string()],
            leader_epoch: 9,
            updated_at_ms: 0,
            topic_generation: 0,
            epoch_slots: Default::default(),
        })
        .await;

    // W5 review finding T3: `MANAGERS`/the two managers' own background
    // tasks are process-global state shared with every other test in this
    // binary - an assertion panic between `register_manager` and the
    // explicit cleanup that used to sit at the end of this function would
    // leak `tentabus-0000000a`/`tentabus-0000000b` (and their shutdown
    // tokens) into the process forever, silently poisoning any later test
    // that happens to register the same ids. This guard makes cleanup run
    // on EVERY exit path, panic included, exactly like `shutdown_all` does
    // for the harness-based scenarios elsewhere in this file.
    struct DemuxCleanupGuard {
        ids: Vec<BusInstanceId>,
        managers: Vec<Arc<ReplicationManager>>,
    }
    impl Drop for DemuxCleanupGuard {
        fn drop(&mut self) {
            for id in &self.ids {
                router::unregister(id);
            }
            for m in &self.managers {
                m.shutdown();
            }
        }
    }

    // Both instances registered with the SAME process-global router - the
    // "one node, two instances, one accept slot" shape this test exists to
    // prove safe.
    router::register_manager(instance_a.clone(), Arc::clone(&mgr_a));
    router::register_manager(instance_b.clone(), Arc::clone(&mgr_b));
    let _cleanup = DemuxCleanupGuard {
        ids: vec![instance_a.clone(), instance_b.clone()],
        managers: vec![Arc::clone(&mgr_a), Arc::clone(&mgr_b)],
    };

    async fn send_hello_and_read_ack(hello: ReplHello) -> frames::ReplHelloAck {
        let (client, server) = tokio::io::duplex(16 * 1024);
        let (mut client_recv, mut client_send) = split(client);
        let (server_recv, server_send) = split(server);
        // A leader dials its followers itself, so the stream's peer is the
        // leader the Hello names.
        tokio::spawn(router::route_stream(
            hello.leader_node_id.clone(),
            Box::new(server_recv),
            Box::new(server_send),
        ));
        frames::write_frame(&mut client_send, &ReplFrame::Hello(hello))
            .await
            .expect("write Hello");
        match frames::read_frame(&mut client_recv)
            .await
            .expect("read HelloAck")
        {
            ReplFrame::HelloAck(ack) => ack,
            other => panic!("expected HelloAck, got {other:?}"),
        }
    }

    // (1) A Hello naming instance A, one epoch below A's OWN stored
    // assignment (5). If the router ever resolved this against instance
    // B's registry instead - the leak this whole mechanism exists to rule
    // out - the reject would report `have: 9` (B's epoch), not `have: 5`.
    let ack = send_hello_and_read_ack(ReplHello {
        instance_id: instance_a.as_str().to_string(),
        org_id: ORG.to_string(),
        topic: TOPIC.to_string(),
        partition: 0,
        leader_node_id: "X_LEADER".to_string(),
        leader_epoch: 4,
        replicas: vec!["A_LOCAL".to_string(), "X_LEADER".to_string()],
        environment: NodeEnvironment::Prod,
        topic_generation: Some(0),
        bus_features: 0,
        epoch_slots: Default::default(),
    })
    .await;
    assert!(!ack.accepted);
    assert_eq!(
        ack.reject,
        Some(ReplReject::StaleEpoch { have: 5 }),
        "must be evaluated against instance A's own registry (epoch 5), never \
         instance B's (epoch 9) - proves this Hello never reached B's registry"
    );

    // (1b) W5 review finding T3 - the MIRROR of (1): a Hello naming
    // instance B, one epoch below B's OWN stored assignment (9). Without
    // this direction, a router that resolved EVERY Hello to whichever
    // manager it happens to find first (a broken demux that never actually
    // reads `instance_id`) would still pass (1) - A is the only instance
    // ever addressed positively there. Only this half proves the resolved
    // manager is genuinely the ONE THE FRAME NAMED, not just "some manager
    // that was registered".
    let ack = send_hello_and_read_ack(ReplHello {
        instance_id: instance_b.as_str().to_string(),
        org_id: ORG.to_string(),
        topic: TOPIC.to_string(),
        partition: 0,
        leader_node_id: "Y_LEADER".to_string(),
        leader_epoch: 8,
        replicas: vec!["B_LOCAL".to_string(), "Y_LEADER".to_string()],
        environment: NodeEnvironment::Prod,
        topic_generation: Some(0),
        bus_features: 0,
        epoch_slots: Default::default(),
    })
    .await;
    assert!(!ack.accepted);
    assert_eq!(
        ack.reject,
        Some(ReplReject::StaleEpoch { have: 9 }),
        "must be evaluated against instance B's own registry (epoch 9), never \
         instance A's (epoch 5) - proves this Hello never reached A's registry"
    );

    // (2) A Hello naming a THIRD instance id that was never registered -
    // proves the presence of A and B does not make the router fall back to
    // answering for an instance neither of them is.
    let ack = send_hello_and_read_ack(ReplHello {
        instance_id: "tentabus-0badc0de".to_string(),
        org_id: ORG.to_string(),
        topic: TOPIC.to_string(),
        partition: 0,
        leader_node_id: "X_LEADER".to_string(),
        leader_epoch: 4,
        replicas: vec!["A_LOCAL".to_string(), "X_LEADER".to_string()],
        environment: NodeEnvironment::Prod,
        topic_generation: Some(0),
        bus_features: 0,
        epoch_slots: Default::default(),
    })
    .await;
    assert!(!ack.accepted);
    assert_eq!(ack.reject, Some(ReplReject::UnknownInstance));

    // Cleanup runs via `_cleanup`'s `Drop` (declared right after
    // `register_manager` above) - on this normal-exit path AND on any
    // panic between here and there, per this test's own T3 finding.
}

// ===== Scenario: an epoch names exactly one leader's chain ================

/// Records every moment two nodes lead the same epoch, for as long as it
/// runs. An epoch is what the protocol ranks and reconciles logs by, so two
/// leaders sharing one leave two chains under one number.
struct SameEpochWatch {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Vec<String>>>,
    /// Every (node, epoch) leadership seen, so a scenario can assert which
    /// path it took.
    led: Arc<Mutex<std::collections::BTreeSet<(String, u32)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl SameEpochWatch {
    fn start(nodes: &[TestNode]) -> Self {
        let managers: Vec<(String, Arc<ReplicationManager>)> = nodes
            .iter()
            .map(|n| (n.id.clone(), Arc::clone(&n.manager)))
            .collect();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let led = Arc::new(Mutex::new(std::collections::BTreeSet::new()));
        let task = {
            let stop = Arc::clone(&stop);
            let seen = Arc::clone(&seen);
            let led = Arc::clone(&led);
            tokio::spawn(async move {
                while !stop.load(Ordering::SeqCst) {
                    let mut leaders: HashMap<u32, Vec<&str>> = HashMap::new();
                    for (id, manager) in &managers {
                        if let PartitionRole::Leader { epoch } = manager.role(ORG, TOPIC, 0) {
                            leaders.entry(epoch).or_default().push(id);
                            led.lock().insert((id.clone(), epoch));
                        }
                    }
                    for (epoch, ids) in leaders {
                        if ids.len() > 1 {
                            let mut seen = seen.lock();
                            let line = format!("epoch {epoch} led by {ids:?}");
                            if !seen.contains(&line) {
                                seen.push(line);
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
        };
        Self {
            stop,
            seen,
            led,
            task,
        }
    }

    /// Stops watching: the moments two nodes led one epoch, and every node
    /// that led at all.
    async fn finish(self) -> (Vec<String>, Vec<String>) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.task.await;
        let seen = self.seen.lock().clone();
        let mut leaders: Vec<String> = self.led.lock().iter().map(|(id, _)| id.clone()).collect();
        leaders.dedup();
        (seen, leaders)
    }
}

/// Publishes `payload` through `node` until one attempt is acknowledged.
async fn publish_until_accepted(node: &TestNode, payload: &str, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let attempt =
            tokio::time::timeout(Duration::from_secs(2), publish_text(node, Some(0), payload))
                .await;
        if matches!(attempt, Ok(Ok(ref res)) if res.accepted == 1) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// The node that leads and has a publish of `payload` acknowledged through
/// it, once one does.
async fn leader_accepting<'a>(
    nodes: impl IntoIterator<Item = &'a TestNode> + Clone,
    payload: &str,
    timeout: Duration,
) -> Option<&'a TestNode> {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        for node in nodes.clone() {
            if matches!(
                node.manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { .. }
            ) && publish_until_accepted(node, payload, Duration::from_millis(500)).await
            {
                return Some(node);
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

fn text_payloads(node: &TestNode) -> Vec<String> {
    read_all_payloads(node, 0)
        .into_iter()
        .map(|p| String::from_utf8(p).expect("utf-8 payload"))
        .collect()
}

/// The traced wedge. RF=3, the epoch-1 leader is gone and nobody follows
/// anyone. `held` stands first and asks C for its log - A and B cannot
/// reach each other - and its proposal is held back while `other` stands,
/// is elected, and commits records through C. Then `held` proposes.
///
/// Before epochs were unique, both stood for epoch 2: with A held, the
/// ledger admitted it second (equal epoch, lower node id) and it promoted
/// too - two leaders of epoch 2, C switching to A within one epoch, and A's
/// handshake trying to cut the records C had committed under B. Now the two
/// candidacies stand for different epochs (A's slot deals 64, B's 65), and
/// C, having told the first one what its log held, refuses any leader below
/// the term it promised. `other_leads` names which path the variant must
/// take: the second candidate stands above the held one, leads and commits
/// while the held one later yields - or it hears the held one's promise
/// and stands down, and only the held one ever leads. Either way one epoch
/// has one leader, every acknowledged record survives, and the partition
/// converges.
async fn two_candidacies_from_one_term_leave_one_leader_per_epoch(
    held: &str,
    other: &str,
    other_leads: bool,
) {
    let (nodes, ledger, registry) =
        build_cluster_placed(1, Acks::Quorum, &["A", "B", "C"], "D").await;
    followed_the_first_leader(&nodes, 1).await;
    for node in &nodes {
        spawn_assignment_poll_loop(node);
    }
    let watch = SameEpochWatch::start(&nodes);
    let key: PartitionKey = (ORG.to_string(), TOPIC.to_string(), 0);
    registry.cut("A", "B");

    let (entered, release) = ledger.hold_propose(held);
    let held_manager = Arc::clone(&find_node(&nodes, held).manager);
    let held_key = key.clone();
    let held_election = tokio::spawn(async move { held_manager.run_election(held_key).await });
    let reached =
        tokio::task::spawn_blocking(move || entered.recv_timeout(Duration::from_secs(10)).is_ok())
            .await
            .expect("wait for the held proposal");
    assert!(reached, "{held}'s candidacy never reached its proposal");

    let other_node = find_node(&nodes, other);
    other_node.manager.run_election(key.clone()).await;
    let mut acknowledged = Vec::new();
    if matches!(
        other_node.manager.role(ORG, TOPIC, 0),
        PartitionRole::Leader { .. }
    ) {
        for i in 0..3 {
            let payload = format!("{other}-term-{i}");
            assert!(
                publish_until_accepted(other_node, &payload, Duration::from_secs(10)).await,
                "{other} leads but never had {payload} acknowledged"
            );
            acknowledged.push(payload);
        }
    }

    let _ = release.send(());
    held_election.await.expect("held election task");
    registry.heal();
    for node in &nodes {
        spawn_lease_check_loop(node);
    }

    let leader = leader_accepting(&nodes, "after-heal", Duration::from_secs(20)).await;
    let converged = match leader {
        Some(leader) => {
            wait_until(Duration::from_secs(15), || {
                let log = read_all_payloads(leader, 0);
                nodes.iter().all(|n| read_all_payloads(n, 0) == log)
            })
            .await
        }
        None => false,
    };
    let (same_epoch, leaders) = watch.finish().await;
    let mut violated = Vec::new();
    if !same_epoch.is_empty() {
        violated.push(format!("two leaders held one epoch: {same_epoch:?}"));
    }
    // Which path: the second candidate led and had its records
    // acknowledged, or it stood down and only the held one ever led.
    let expected_leaders = if other_leads {
        vec![other.to_string()]
    } else {
        vec![held.to_string()]
    };
    if leaders != expected_leaders {
        violated.push(format!(
            "expected only {expected_leaders:?} to lead, saw {leaders:?}"
        ));
    }
    if acknowledged.is_empty() == other_leads {
        violated.push(format!(
            "acknowledged through {other}: {acknowledged:?} (expected {})",
            if other_leads { "some" } else { "none" }
        ));
    }
    match leader {
        None => violated.push("no leader accepted a quorum write after the heal".to_string()),
        Some(leader) => {
            if !converged {
                violated.push(format!(
                    "the replicas' logs never converged: {:?}",
                    nodes
                        .iter()
                        .map(|n| (n.id.clone(), text_payloads(n)))
                        .collect::<Vec<_>>()
                ));
            }
            let log = text_payloads(leader);
            for payload in &acknowledged {
                if !log.contains(payload) {
                    violated.push(format!("acknowledged {payload} is gone: {log:?}"));
                }
            }
        }
    }
    shutdown_all(&nodes);
    assert!(violated.is_empty(), "{violated:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_candidacies_from_one_term_leave_one_leader_per_epoch_when_a_is_held() {
    // B's slot deals the higher epoch: B stands above held A and leads.
    two_candidacies_from_one_term_leave_one_leader_per_epoch("A", "B", true).await;
}

/// RF=2 across a split: the leader of epoch 1 is gone, A and B can reach
/// neither each other nor each other's ledger ops, and each alone may lead
/// (the owner's availability decision, `election::availability_quorum`).
/// Both elect, both take writes. Before epochs were unique both stood for
/// epoch 2, and after the heal the loser's log was judged a prefix of the
/// winner's because it named the same epoch - it kept its own records at
/// offsets the winner had written different ones to: two replicas, one
/// epoch, two histories, and nothing reporting it. Now the two leaderships
/// carry different epochs; the newer one wins, and the loser's unreplicated
/// writes are dropped (the accepted RF=2 risk) instead of surviving as a
/// silent divergence.
///
/// The topic keeps the earlier availability rule (`AckGuarantee::
/// Available`), the only one under which a lone side acknowledges anything;
/// under the default rule neither side does
/// (`a_split_with_writers_on_both_sides_loses_no_acknowledged_write`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rf2_split_where_both_replicas_lead_heals_onto_one_chain() {
    let (nodes, ledger, registry) =
        build_cluster_guaranteeing(1, Acks::All, AckGuarantee::Available, &["A", "B"], |_| {
            "C".to_string()
        })
        .await;
    followed_the_first_leader(&nodes, 1).await;
    for node in &nodes {
        spawn_assignment_poll_loop(node);
        spawn_alone_rule_loop(node);
    }
    let watch = SameEpochWatch::start(&nodes);
    let key: PartitionKey = (ORG.to_string(), TOPIC.to_string(), 0);
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    registry.cut("A", "B");
    ledger.split();

    tokio::join!(
        a.manager.run_election(key.clone()),
        b.manager.run_election(key.clone())
    );
    for (node, side, count) in [(a, "a", 2u32), (b, "b", 3u32)] {
        assert!(
            matches!(
                node.manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { .. }
            ),
            "{} did not lead its side of the split: {:?}",
            node.id,
            node.manager.role(ORG, TOPIC, 0)
        );
        for i in 0..count {
            let payload = format!("{side}-side-{i}");
            assert!(
                publish_until_accepted(node, &payload, Duration::from_secs(10)).await,
                "{} never had {payload} acknowledged",
                node.id
            );
        }
    }

    registry.heal();
    ledger.heal();
    let one_chain = wait_until(Duration::from_secs(20), || {
        let a_leads = matches!(a.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. });
        let b_leads = matches!(b.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. });
        let a_log = read_all_payloads(a, 0);
        a_leads != b_leads && !a_log.is_empty() && a_log == read_all_payloads(b, 0)
    })
    .await;
    let (same_epoch, _) = watch.finish().await;
    let (a_log, b_log) = (text_payloads(a), text_payloads(b));
    shutdown_all(&nodes);
    let mut violated = Vec::new();
    if !same_epoch.is_empty() {
        violated.push(format!("two leaders held one epoch: {same_epoch:?}"));
    }
    if !one_chain {
        violated.push(format!(
            "the replicas never settled on one chain: A={a_log:?} B={b_log:?}"
        ));
    }
    let from_a = a_log.iter().filter(|p| p.starts_with("a-side")).count();
    let from_b = a_log.iter().filter(|p| p.starts_with("b-side")).count();
    if (from_a, from_b) != (2, 0) && (from_a, from_b) != (0, 3) {
        violated.push(format!(
            "the surviving chain must be exactly one side's: {a_log:?}"
        ));
    }
    assert!(violated.is_empty(), "{violated:#?}");
}

/// B4 in one process: the RF 2 split of
/// `an_rf2_split_where_both_replicas_lead_heals_onto_one_chain`, under the
/// default write guarantee. Both sides lead, as there; but where the earlier
/// rule had each side acknowledge writes alone and the heal drop one side's,
/// neither side acknowledges anything while split. After the heal one leader
/// takes writes again, and both copies hold them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rf2_split_under_the_majority_guarantee_acknowledges_nothing_on_either_side() {
    let (nodes, ledger, registry) =
        build_cluster_guaranteeing(1, Acks::All, AckGuarantee::Majority, &["A", "B"], |_| {
            "C".to_string()
        })
        .await;
    followed_the_first_leader(&nodes, 1).await;
    for node in &nodes {
        spawn_assignment_poll_loop(node);
        spawn_alone_rule_loop(node);
    }
    let key: PartitionKey = (ORG.to_string(), TOPIC.to_string(), 0);
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    registry.cut("A", "B");
    ledger.split();

    tokio::join!(
        a.manager.run_election(key.clone()),
        b.manager.run_election(key.clone())
    );
    let mut violated = Vec::new();
    for (node, side) in [(a, "a"), (b, "b")] {
        if !matches!(
            node.manager.role(ORG, TOPIC, 0),
            PartitionRole::Leader { .. }
        ) {
            violated.push(format!(
                "{} did not lead its side of the split: {:?}",
                node.id,
                node.manager.role(ORG, TOPIC, 0)
            ));
            continue;
        }
        // As long as a lone side took to acknowledge under the earlier rule
        // (`publish_until_accepted` in the test above).
        let payload = format!("{side}-side");
        if publish_until_accepted(node, &payload, Duration::from_secs(10)).await {
            violated.push(format!("{} acknowledged {payload} alone", node.id));
        }
    }

    registry.heal();
    ledger.heal();
    let after = "after-heal";
    let healed = match leader_accepting(&nodes[..2], after, Duration::from_secs(30)).await {
        Some(_) => {
            wait_until(Duration::from_secs(20), || {
                let a_log = text_payloads(a);
                a_log.iter().any(|p| p == after) && a_log == text_payloads(b)
            })
            .await
        }
        None => false,
    };
    let (a_log, b_log) = (text_payloads(a), text_payloads(b));
    shutdown_all(&nodes);
    if !healed {
        violated.push(format!(
            "after the heal no leader took a write onto both copies: A={a_log:?} B={b_log:?}"
        ));
    }
    assert!(violated.is_empty(), "{violated:#?}");
}

// ===== R3: an acknowledged write has a majority of the configured copies ===

/// The in-sync set the leader `node` reports for partition 0.
fn live_isr(node: &TestNode) -> Vec<String> {
    node.manager
        .snapshot(ORG, Some(TOPIC))
        .partitions
        .iter()
        .find(|info| info.partition == 0)
        .map(|info| info.isr.clone())
        .unwrap_or_default()
}

/// The disk a node that went down left behind.
struct Disk {
    db: DbPool,
    bus_dir: TempDir,
    db_dir: TempDir,
}

/// Takes `id` out of the cluster the way a process dies with its disk kept:
/// no peer reaches it any more and its manager stops.
fn take_down(nodes: &mut Vec<TestNode>, registry: &TransportRegistry, id: &str) -> Disk {
    registry.peers.lock().remove(id);
    let pos = nodes
        .iter()
        .position(|n| n.id == id)
        .expect("node to take down");
    let down = nodes.remove(pos);
    down.manager.shutdown();
    let TestNode {
        db,
        _bus_dir: bus_dir,
        _db_dir: db_dir,
        svc,
        manager,
        ..
    } = down;
    drop(manager);
    drop(svc);
    Disk {
        db,
        bus_dir,
        db_dir,
    }
}

/// R3 at RF 2: with one of the two replicas down, no write is acknowledged,
/// at any `acks` level - the lone leader would hold the only copy, and a
/// replica that takes the partition over later would not have it. Before,
/// `acks=leader` acknowledged on the leader's append alone. The refusal is
/// the retryable `NotEnoughReplicas`, and a write refused up front leaves the
/// log alone. Once the replica is back in the in-sync set, writes are
/// acknowledged again and both copies hold every acknowledged one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_replicas_with_one_down_refuse_writes_as_retryable_until_it_is_back() {
    let (mut nodes, ledger, registry) =
        build_cluster_placed(1, Acks::Leader, &["A", "B"], "A").await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    assert!(
        wait_until(Duration::from_secs(10), || live_isr(find_node(&nodes, "A"))
            .iter()
            .any(|m| m == "B"))
        .await,
        "the follower never joined the in-sync set"
    );
    let mut acked = Vec::new();
    for i in 0..5 {
        let payload = format!("both-up-{i}");
        publish_text(find_node(&nodes, "A"), Some(0), &payload)
            .await
            .unwrap_or_else(|e| panic!("publish {i} with both replicas up: {e:?}"));
        acked.push(payload);
    }

    let b_disk = take_down(&mut nodes, &registry, "B");
    let a = find_node(&nodes, "A");
    assert!(
        wait_until(Duration::from_secs(15), || !live_isr(a)
            .iter()
            .any(|m| m == "B"))
        .await,
        "A never dropped the dead follower from its in-sync set"
    );
    let leo = log_end_offset(a, 0);
    for i in 0..3 {
        let refused = publish_text(a, Some(0), &format!("alone-{i}")).await;
        assert!(
            matches!(
                refused,
                Err(BusServiceError::NotEnoughReplicas {
                    isr: 1,
                    required: 2
                })
            ),
            "a write with one of two replicas down: {refused:?}"
        );
    }
    assert_eq!(log_end_offset(a, 0), leo, "a refused write reached the log");
    assert!(
        matches!(a.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }),
        "A stopped leading while B was down"
    );

    let back = build_node_on(
        "B",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
        b_disk.bus_dir,
        b_disk.db_dir,
        b_disk.db,
    );
    spawn_background_loops(&back);
    nodes.push(back);
    assert!(
        wait_until(Duration::from_secs(20), || live_isr(find_node(&nodes, "A"))
            .iter()
            .any(|m| m == "B"))
        .await,
        "B never rejoined the in-sync set"
    );
    publish_text(find_node(&nodes, "A"), Some(0), "back-0")
        .await
        .expect("a write once B is back");
    acked.push("back-0".to_string());
    assert!(
        wait_until(Duration::from_secs(20), || {
            text_payloads(find_node(&nodes, "B")) == acked
                && text_payloads(find_node(&nodes, "A")) == acked
        })
        .await,
        "the copies do not hold exactly the acknowledged writes: A={:?} B={:?}",
        text_payloads(find_node(&nodes, "A")),
        text_payloads(find_node(&nodes, "B"))
    );
    shutdown_all(&nodes);
}

/// What a writer outside the cluster was told: the payloads acknowledged to
/// it, and each refusal by kind.
#[derive(Default)]
struct WriterLog {
    acked: Vec<(String, tokio::time::Instant)>,
    refused: Vec<String>,
}

/// Publishes `prefix-0`, `prefix-1`, ... through `svc` until `stop` is set,
/// noting every answer in `log`.
fn spawn_writer(
    svc: Arc<BusService>,
    prefix: &'static str,
    log: Arc<Mutex<WriterLog>>,
    stop: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut i = 0u32;
        while !stop.load(Ordering::SeqCst) {
            let payload = format!("{prefix}-{i}");
            i += 1;
            let sent_at = tokio::time::Instant::now();
            match publish_text_to(&svc, Some(0), &payload).await {
                Ok(res) if res.accepted == 1 => log.lock().acked.push((payload, sent_at)),
                Ok(res) => log
                    .lock()
                    .refused
                    .push(format!("accepted={}", res.accepted)),
                Err(e) => {
                    let kind = format!("{e:?}");
                    let kind = kind.split([' ', '{', '(']).next().unwrap_or("").to_string();
                    log.lock().refused.push(kind);
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
}

/// B4 at RF 3: a network split with writers on both sides, `acks=leader`,
/// A leads. A ends up alone, B and C together; each side has a writer that
/// keeps publishing and notes every acknowledgement outside the cluster.
/// B and C elect a leader of their own and take writes; A still believes it
/// leads, but acknowledges nothing sent while split, and after the heal
/// every acknowledged write of either writer is on the one chain all three
/// copies hold, committed. The earlier rule held here too: the severed
/// streams drop B and C from A's in-sync set at once, and `acks=leader`
/// needs two of three. The RF 2 split it lost writes in is
/// `an_rf2_split_under_the_majority_guarantee_acknowledges_nothing_on_either_side`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_with_writers_on_both_sides_loses_no_acknowledged_write() {
    let (nodes, ledger, registry) = build_cluster(1, Acks::Leader).await;
    followed_the_first_leader(&nodes, 1).await;
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(15)).await,
        "replication never came up"
    );
    let stop = Arc::new(AtomicBool::new(false));
    let a_log = Arc::new(Mutex::new(WriterLog::default()));
    let bc_log = Arc::new(Mutex::new(WriterLog::default()));
    let a_writer = spawn_writer(
        Arc::clone(&find_node(&nodes, "A").svc),
        "a",
        Arc::clone(&a_log),
        Arc::clone(&stop),
    );
    let bc_writer = spawn_writer(
        Arc::clone(&find_node(&nodes, "B").svc),
        "b",
        Arc::clone(&bc_log),
        Arc::clone(&stop),
    );
    assert!(
        wait_until(Duration::from_secs(10), || a_log.lock().acked.len() >= 10
            && bc_log.lock().acked.len() >= 10)
        .await,
        "the writers never got going"
    );

    ledger.split_into(&[&["A"], &["B", "C"]]);
    registry.cut_and_sever("A", "B");
    registry.cut_and_sever("A", "C");
    let split_at = tokio::time::Instant::now();
    let bc_side_led = wait_until(Duration::from_secs(20), || {
        ["B", "C"].iter().any(|id| {
            matches!(
                find_node(&nodes, id).manager.role(ORG, TOPIC, 0),
                PartitionRole::Leader { .. }
            )
        }) && bc_log
            .lock()
            .acked
            .iter()
            .filter(|(_, at)| *at > split_at)
            .count()
            >= 10
    })
    .await;
    // Long enough for A to drop the lost followers from its in-sync set
    // (`replica_lag_max_ms`) and keep taking writes after that.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let a_tried_during_split = a_log.lock().refused.len();

    // The writers keep going through the heal.
    let heal_at = tokio::time::Instant::now();
    ledger.heal();
    registry.heal();
    tokio::time::sleep(Duration::from_secs(2)).await;
    stop.store(true, Ordering::SeqCst);
    let _ = a_writer.await;
    let _ = bc_writer.await;
    let converged = wait_until(Duration::from_secs(30), || {
        let leaders = nodes
            .iter()
            .filter(|n| matches!(n.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }))
            .count();
        let logs: Vec<_> = nodes.iter().map(|n| read_all_payloads(n, 0)).collect();
        leaders == 1
            && logs.iter().all(|l| l == &logs[0])
            && nodes.iter().all(|n| {
                let part = n
                    .svc
                    .local_partition(&ctx(), TOPIC, 0)
                    .expect("partition handle");
                part.committed_offset() == part.log_end_offset()
            })
    })
    .await;

    let chain = text_payloads(find_node(&nodes, "A"));
    let a_log = std::mem::take(&mut *a_log.lock());
    let bc_log = std::mem::take(&mut *bc_log.lock());
    let positions: Vec<String> = nodes
        .iter()
        .map(|n| {
            let part = n
                .svc
                .local_partition(&ctx(), TOPIC, 0)
                .expect("partition handle");
            format!(
                "{}: leo={} committed={} role={:?}",
                n.id,
                part.log_end_offset(),
                part.committed_offset(),
                n.manager.role(ORG, TOPIC, 0)
            )
        })
        .collect();
    shutdown_all(&nodes);

    let mut violated = Vec::new();
    if !bc_side_led {
        violated.push("B and C never took writes of their own during the split".to_string());
    }
    if a_tried_during_split == 0 {
        violated.push("A's writer was never refused during the split".to_string());
    }
    // A write A's writer sends once the split heals goes to the one leader
    // left and is acknowledged as usual; only the split itself must ack none.
    let a_acked_while_split: Vec<&String> = a_log
        .acked
        .iter()
        .filter(|(_, sent_at)| *sent_at > split_at && *sent_at < heal_at)
        .map(|(p, _)| p)
        .collect();
    if !a_acked_while_split.is_empty() {
        violated.push(format!(
            "the lone side acknowledged writes sent while split: {a_acked_while_split:?}"
        ));
    }
    let lost: Vec<&String> = a_log
        .acked
        .iter()
        .chain(bc_log.acked.iter())
        .map(|(p, _)| p)
        .filter(|p| !chain.contains(p))
        .collect();
    if !lost.is_empty() {
        violated.push(format!("acknowledged writes lost after the heal: {lost:?}"));
    }
    if !converged {
        violated.push(format!(
            "the copies never settled on one committed chain: {positions:?}"
        ));
    }
    assert!(
        violated.is_empty(),
        "{violated:#?}\nA refusals: {:?}\nB refusals: {:?}",
        a_log.refused,
        bc_log.refused
    );
}

// ===== Callers of forwarding (TB-04 K3) ====================================

/// Reads like `consume_once_on`, under the given bounds and a short wait.
async fn consume_bounded(
    node: &TestNode,
    ctx: BusCallContext,
    group: &str,
    max_bytes: usize,
    max_records: usize,
) -> Result<Vec<tentaflow_core::bus::FetchedRecordMeta>, BusServiceError> {
    let svc = Arc::clone(&node.svc);
    let group = group.to_string();
    tokio::task::spawn_blocking(move || {
        svc.consume_once(&ctx, &group, TOPIC, max_bytes, max_records, 100)
    })
    .await
    .expect("consume task")
}

/// The `details` of the audit rows of `action` on `node`.
fn audit_details_of(node: &TestNode, action: &str) -> Vec<String> {
    let conn = node.db.read().expect("db read");
    let mut stmt = conn
        .prepare("SELECT COALESCE(details, '') FROM audit_log WHERE action = ?1")
        .expect("prepare");
    let rows = stmt
        .query_map([action], |row| row.get::<_, String>(0))
        .expect("query");
    rows.map(|r| r.expect("row")).collect()
}

/// A leader with one record on it and a node that forwards reads to it.
/// (The refusal audit is windowed per organisation, so each refusal below
/// gets a cluster of its own to be the first in its window.)
async fn cluster_with_one_record() -> Vec<TestNode> {
    let (nodes, _ledger, _registry) = build_cluster(1, Acks::Leader).await;
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "the Hello handshake never completed"
    );
    publish_records(
        find_node(&nodes, "A"),
        Some(0),
        vec![binary_record("k-1", b"first".to_vec())],
    )
    .await
    .expect("publish");
    let a = find_node(&nodes, "A");
    assert!(
        wait_until(Duration::from_secs(10), || high_watermark(a, 0) == 1).await,
        "the record never became readable on the leader"
    );
    nodes
}

/// The leader authorizes the original actor again, with its own authorizer,
/// and writes the refusal down with the peer that forwarded the read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forwarded_read_is_authorized_again_by_the_leader() {
    let nodes = cluster_with_one_record().await;
    let a = find_node(&nodes, "A");
    let b = find_node(&nodes, "B");
    // The topic ACL on the leader refuses what the node asked allowed.
    a.deny_consume.store(true, Ordering::SeqCst);
    let err = consume_bounded(b, ctx(), "reader", 1024, usize::MAX)
        .await
        .unwrap_err();
    assert!(
        matches!(err, BusServiceError::PermissionDenied { .. }),
        "the leader's refusal reaches the caller as itself, got {err:?}"
    );
    assert_eq!(
        committed_group_offset(a, "reader", 0),
        0,
        "nothing was read"
    );
    let denied = audit_details_of(a, "bus.consume.denied");
    assert!(
        denied
            .iter()
            .any(|d| d.contains("forwarded_from=B") && d.contains("reason=acl")),
        "the refusal names the forwarding peer: {denied:?}"
    );
    a.deny_consume.store(false, Ordering::SeqCst);
    let allowed = consume_bounded(b, ctx(), "reader", 1024, usize::MAX)
        .await
        .expect("the same read once the leader allows it");
    assert_eq!(allowed.len(), 1);
    shutdown_all(&nodes);
}

// ===== K6: the topic goes back to its preferred node ======================

/// What a restarted node did to a leader that was alive and ahead of it.
///
/// RF=2, acks=leader. B goes down, A keeps acknowledging writes alone (its
/// in-sync set shrinks to itself, but the replicated row still names B).
/// B comes back on its old log with every link to A down, and no grace left
/// to wait out: before the in-sync gate it stood over the live leader, won
/// without anyone's consent, and A cut its log back to B's - every write
/// acknowledged in between was gone.
///
/// A acknowledges alone only under the earlier availability rule
/// (`AckGuarantee::Available`), which the topic keeps here.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_that_restarted_behind_a_live_leader_does_not_take_its_partition_and_no_acked_write_is_lost(
) {
    let (mut nodes, ledger, registry) = build_cluster_guaranteeing(
        1,
        Acks::Leader,
        AckGuarantee::Available,
        &["A", "B"],
        |_| "A".to_string(),
    )
    .await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    let isr_of = |node: &TestNode| -> Vec<String> {
        node.manager
            .snapshot(ORG, Some(TOPIC))
            .partitions
            .iter()
            .find(|info| info.partition == 0)
            .map(|info| info.isr.clone())
            .unwrap_or_default()
    };
    {
        let a = find_node(&nodes, "A");
        assert!(
            wait_until(Duration::from_secs(10), || isr_of(a)
                .iter()
                .any(|m| m == "B"))
            .await,
            "the follower never joined the in-sync set"
        );
    }
    let mut acked: Vec<String> = Vec::new();
    for i in 0..20 {
        let payload = format!("pre-{i}");
        publish_text(find_node(&nodes, "A"), Some(0), &payload)
            .await
            .expect("publish before B goes down");
        acked.push(payload);
    }
    assert!(
        wait_until(Duration::from_secs(10), || {
            log_end_offset(find_node(&nodes, "B"), 0) >= 20
        })
        .await,
        "B never caught up before going down"
    );

    // B goes down, its disk stays.
    registry.peers.lock().remove("B");
    let b_pos = nodes.iter().position(|n| n.id == "B").expect("node B");
    let down = nodes.remove(b_pos);
    down.manager.shutdown();
    let TestNode {
        db: b_db,
        _bus_dir: b_bus_dir,
        _db_dir: b_db_dir,
        svc: b_svc,
        manager: b_manager,
        ..
    } = down;
    drop(b_manager);
    drop(b_svc);

    let a = find_node(&nodes, "A");
    assert!(
        wait_until(Duration::from_secs(10), || !isr_of(a)
            .iter()
            .any(|m| m == "B"))
        .await,
        "A never dropped the dead follower from its in-sync set"
    );
    for i in 0..30 {
        let payload = format!("alone-{i}");
        publish_text(a, Some(0), &payload)
            .await
            .unwrap_or_else(|e| panic!("publish {i} with B down: {e:?}"));
        acked.push(payload);
    }
    assert_eq!(log_end_offset(a, 0), 50);

    // B returns on its old log; no link between the two works.
    registry.cut("A", "B");
    let back = build_node_on(
        "B",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
        b_bus_dir,
        b_db_dir,
        b_db,
    );
    spawn_background_loops(&back);
    nodes.push(back);

    // Long enough for B's lease on a leader that never dials to run out, for
    // its elections to run, and for A to react to anything B claimed.
    tokio::time::sleep(Duration::from_secs(8)).await;

    let b = find_node(&nodes, "B");
    assert!(
        !matches!(b.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }),
        "the restarted node took the partition over a live leader"
    );
    let a = find_node(&nodes, "A");
    assert!(
        matches!(a.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }),
        "A lost its leadership"
    );
    assert_eq!(log_end_offset(a, 0), 50, "A's log was cut back");
    let held: Vec<String> = read_all_payloads(a, 0)
        .into_iter()
        .map(|p| String::from_utf8(p).expect("utf8 payload"))
        .collect();
    for payload in &acked {
        assert!(
            held.contains(payload),
            "acknowledged write {payload} is gone from the leader"
        );
    }

    // The links come back: B catches up from A and the logs agree.
    registry.heal();
    assert!(
        wait_until(Duration::from_secs(20), || log_end_offset(
            find_node(&nodes, "B"),
            0
        ) == 50)
        .await,
        "B never caught up once the links were back"
    );
    assert_eq!(
        read_all_payloads(find_node(&nodes, "A"), 0),
        read_all_payloads(find_node(&nodes, "B"), 0)
    );
    shutdown_all(&nodes);
}

// ===== O-4: a restarted replica before its replication is wired ===========

/// Serialises the scenarios that say this process has a mesh configured
/// (`router::set_mesh_expected`) and start the suite's engine through the
/// process-wide registry (`bus::init_instance`): both are shared by every
/// test in the binary.
static MESH_CONFIGURED: Mutex<()> = Mutex::new(());

/// This process has a mesh configured until dropped; then the registered
/// engine stops and the process is a single node again - also when the
/// scenario fails half-way.
struct MeshConfigured(#[allow(dead_code)] parking_lot::MutexGuard<'static, ()>);

fn mesh_configured() -> MeshConfigured {
    let guard = MESH_CONFIGURED.lock();
    tentaflow_core::bus::replication::router::set_mesh_expected(true);
    MeshConfigured(guard)
}

impl Drop for MeshConfigured {
    fn drop(&mut self) {
        tentaflow_core::bus::stop_instance(
            &tentaflow_core::bus::instance::BusInstanceId::parse(TEST_INSTANCE_ID)
                .expect("valid instance id"),
        );
        tentaflow_core::bus::replication::router::set_mesh_expected(false);
    }
}

/// What a restarted replica wrote before its replication was wired.
///
/// A node starts its bus engines before its mesh, and a flow on it publishes
/// as soon as its engine runs. Until the coordinator was installed the engine
/// took itself for a single node: the record landed in its own copy of a
/// replicated partition, under the epoch that copy last saw, and counted as
/// committed there although the leader never had it. With the leader's log
/// the shorter one, the copy then refused the leader's `Truncate` below its
/// committed offset for good and never caught up again; with the leader's
/// log the longer one, the two copies held different records at one offset.
///
/// RF=2, acks=quorum, A leads. B restarts on its old log with the mesh
/// configured, so its engine waits for replication: a publish into it before
/// the coordinator is wired is refused and leaves its log alone. Once wired,
/// B follows A again and A's later quorum writes land on both, byte for byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restarted_replica_writes_nothing_before_its_replication_is_wired_and_converges() {
    let (mut nodes, ledger, registry) =
        build_cluster_placed(1, Acks::Quorum, &["A", "B"], "A").await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    let isr_of = |node: &TestNode| -> Vec<String> {
        node.manager
            .snapshot(ORG, Some(TOPIC))
            .partitions
            .iter()
            .find(|info| info.partition == 0)
            .map(|info| info.isr.clone())
            .unwrap_or_default()
    };
    assert!(
        wait_until(Duration::from_secs(10), || isr_of(find_node(&nodes, "A"))
            .iter()
            .any(|m| m == "B"))
        .await,
        "the follower never joined the in-sync set"
    );
    let mut acked: Vec<String> = Vec::new();
    for i in 0..20 {
        let payload = format!("pre-{i}");
        publish_text(find_node(&nodes, "A"), Some(0), &payload)
            .await
            .unwrap_or_else(|e| panic!("publish {i} before B goes down: {e:?}"));
        acked.push(payload);
    }
    assert!(
        wait_until(Duration::from_secs(10), || {
            log_end_offset(find_node(&nodes, "B"), 0) == 20
        })
        .await,
        "B never caught up before going down"
    );

    // B goes down, its disk stays.
    registry.peers.lock().remove("B");
    let b_pos = nodes.iter().position(|n| n.id == "B").expect("node B");
    let down = nodes.remove(b_pos);
    down.manager.shutdown();
    let TestNode {
        db: b_db,
        _bus_dir: b_bus_dir,
        _db_dir: b_db_dir,
        svc: b_svc,
        manager: b_manager,
        ..
    } = down;
    drop(b_manager);
    drop(b_svc);

    // B's process starts again: its engine first, as `bus::native` starts it,
    // on a node whose mesh is configured but not up yet.
    let mesh = mesh_configured();
    let deny_consume = Arc::new(AtomicBool::new(false));
    let b_svc = tentaflow_core::bus::init_instance(engine_config(&b_bus_dir, &b_db, &deny_consume))
        .expect("bus::init_instance");
    // A flow on B publishes as soon as the engine runs.
    let early = publish_text_to(&b_svc, Some(0), "written-before-replication").await;
    assert!(
        matches!(
            early,
            Err(BusServiceError::NotLeader {
                leader_node_id: None,
                ..
            })
        ),
        "an engine with no coordinator yet took a write into a replicated copy: {early:?}"
    );
    let b_part = b_svc
        .local_partition(&ctx(), TOPIC, 0)
        .expect("partition handle");
    assert_eq!(
        b_part.log_end_offset(),
        20,
        "the refused write reached the log"
    );
    assert!(b_part.committed_offset() <= 20);

    // The mesh comes up and wires replication to the engine.
    let back = install_replication(
        "B",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
        Engine {
            svc: b_svc,
            db: b_db,
            deny_consume,
            bus_dir: b_bus_dir,
            db_dir: b_db_dir,
        },
    );
    spawn_background_loops(&back);
    nodes.push(back);
    assert!(
        wait_until(Duration::from_secs(20), || isr_of(find_node(&nodes, "A"))
            .iter()
            .any(|m| m == "B"))
        .await,
        "B never rejoined the in-sync set"
    );
    for i in 0..10 {
        let payload = format!("after-{i}");
        publish_text(find_node(&nodes, "A"), Some(0), &payload)
            .await
            .unwrap_or_else(|e| panic!("publish {i} after B came back: {e:?}"));
        acked.push(payload);
    }
    assert!(
        wait_until(Duration::from_secs(20), || {
            let part = find_node(&nodes, "B")
                .svc
                .local_partition(&ctx(), TOPIC, 0)
                .expect("partition handle");
            part.log_end_offset() == 30 && part.committed_offset() == 30
        })
        .await,
        "B never converged on A's log"
    );
    let on_a = read_all_payloads(find_node(&nodes, "A"), 0);
    assert_eq!(on_a, read_all_payloads(find_node(&nodes, "B"), 0));
    let on_a: Vec<String> = on_a
        .into_iter()
        .map(|p| String::from_utf8(p).expect("utf8 payload"))
        .collect();
    assert_eq!(
        on_a, acked,
        "every acknowledged write, in order, and nothing else"
    );

    shutdown_all(&nodes);
    drop(mesh);
}

/// B1: a replica whose configured mesh failed to start. Round one let a
/// failed mesh start count as "this node is a single node": the engines
/// waiting for their coordinator were released and served their copies of
/// replicated partitions alone. A write into the restarted replica then
/// landed at the offset the leader had already filled with another record -
/// two copies, two records at one offset.
///
/// RF=3, acks=quorum, A leads. B goes down; A and C take more writes. B
/// restarts, its mesh start fails (and its engine starts after that), a
/// retry fails again: every publish into B is refused and its log stays
/// where it was. The next retry brings the mesh up; B follows A again and
/// holds A's records at A's offsets, committed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replica_whose_mesh_failed_to_start_writes_nothing_until_a_retry_wires_it() {
    use tentaflow_core::bus::replication::router::{self, MeshState};

    let (mut nodes, ledger, registry) =
        build_cluster_placed(1, Acks::Quorum, &["A", "B", "C"], "A").await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    assert!(
        wait_until(Duration::from_secs(10), || {
            let isr = live_isr(find_node(&nodes, "A"));
            isr.iter().any(|m| m == "B") && isr.iter().any(|m| m == "C")
        })
        .await,
        "the followers never joined the in-sync set"
    );
    let mut acked: Vec<String> = Vec::new();
    for i in 0..20 {
        let payload = format!("pre-{i}");
        publish_text(find_node(&nodes, "A"), Some(0), &payload)
            .await
            .unwrap_or_else(|e| panic!("publish {i} before B goes down: {e:?}"));
        acked.push(payload);
    }
    assert!(
        wait_until(Duration::from_secs(10), || {
            log_end_offset(find_node(&nodes, "B"), 0) == 20
        })
        .await,
        "B never caught up before going down"
    );

    let b_disk = take_down(&mut nodes, &registry, "B");
    for i in 0..5 {
        let payload = format!("while-b-down-{i}");
        publish_text(find_node(&nodes, "A"), Some(0), &payload)
            .await
            .unwrap_or_else(|e| panic!("publish {i} with B down: {e:?}"));
        acked.push(payload);
    }
    assert_eq!(log_end_offset(find_node(&nodes, "A"), 0), 25);

    // B's process starts again with its mesh configured; the mesh fails to
    // start before the engine does.
    let mesh = mesh_configured();
    assert_eq!(
        router::note_mesh_start_failed("injected: the QUIC endpoint did not bind"),
        1
    );
    let deny_consume = Arc::new(AtomicBool::new(false));
    let b_svc = tentaflow_core::bus::init_instance(engine_config(
        &b_disk.bus_dir,
        &b_disk.db,
        &deny_consume,
    ))
    .expect("bus::init_instance");
    let refused_write = |res: &Result<tentaflow_core::bus::PublishResult, BusServiceError>| {
        matches!(
            res,
            Err(BusServiceError::NotLeader {
                leader_node_id: None,
                ..
            })
        )
    };
    let early = publish_text_to(&b_svc, Some(0), "written-before-replication").await;
    assert!(
        refused_write(&early),
        "an engine started after a failed mesh start took a write into a replicated copy: {early:?}"
    );
    // A retry fails as well: still no single node.
    assert_eq!(
        router::note_mesh_start_failed("injected: the QUIC endpoint did not bind"),
        2
    );
    assert!(
        matches!(router::mesh_state(), MeshState::Failed { attempts: 2, .. }),
        "the failed start is not reported: {:?}",
        router::mesh_state()
    );
    let later = publish_text_to(&b_svc, Some(0), "written-before-replication").await;
    assert!(
        refused_write(&later),
        "a write after the second failed start: {later:?}"
    );
    let b_part = b_svc
        .local_partition(&ctx(), TOPIC, 0)
        .expect("partition handle");
    assert_eq!(
        b_part.log_end_offset(),
        20,
        "a refused write reached the log"
    );

    // The next retry brings the mesh up and wires replication to the engine.
    router::note_mesh_up();
    let back = install_replication(
        "B",
        NodeEnvironment::Prod,
        Arc::clone(&ledger),
        Arc::clone(&registry),
        Engine {
            svc: b_svc,
            db: b_disk.db,
            deny_consume,
            bus_dir: b_disk.bus_dir,
            db_dir: b_disk.db_dir,
        },
    );
    spawn_background_loops(&back);
    nodes.push(back);
    assert!(
        wait_until(Duration::from_secs(20), || {
            let part = find_node(&nodes, "B")
                .svc
                .local_partition(&ctx(), TOPIC, 0)
                .expect("partition handle");
            part.log_end_offset() == 25 && part.committed_offset() == 25
        })
        .await,
        "B never converged on A's log"
    );
    for id in ["A", "B", "C"] {
        assert_eq!(
            text_payloads(find_node(&nodes, id)),
            acked,
            "{id} does not hold exactly the acknowledged writes at their offsets"
        );
    }
    shutdown_all(&nodes);
    drop(mesh);
}

// ===== Round 3, blocker 1: the append and its first wait share one term ====

/// Node A's coordinator with one write that is held: after the write is
/// admitted (`preflight_rule`) `on_admitted` runs once, and the write's
/// first wait for copies (`await_acks_rule`) does not start until
/// `release` is sent. Everything else is A's own `ReplicationManager`.
struct HeldWrite {
    inner: Arc<dyn ReplicationCoordinator>,
    armed: AtomicBool,
    hold: AtomicBool,
    paused: AtomicBool,
    on_admitted: Box<dyn Fn() + Send + Sync>,
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl ReplicationCoordinator for HeldWrite {
    fn role(&self, org: &str, topic: &str, partition: u32) -> PartitionRole {
        self.inner.role(org, topic, partition)
    }
    fn preflight(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        acks: Acks,
    ) -> Result<u32, ReplError> {
        self.inner.preflight(org, topic, partition, acks)
    }
    fn preflight_rule(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        rule: WriteRule,
    ) -> Result<WriteTerm, ReplError> {
        let term = self.inner.preflight_rule(org, topic, partition, rule)?;
        if self.armed.swap(false, Ordering::SeqCst) {
            (self.on_admitted)();
            self.hold.store(true, Ordering::SeqCst);
        }
        Ok(term)
    }
    #[allow(clippy::too_many_arguments)]
    fn await_acks_rule(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        next_offset: u64,
        rule: WriteRule,
        term: WriteTerm,
        timeout: Duration,
    ) -> Result<AckOutcome, ReplError> {
        if self.hold.swap(false, Ordering::SeqCst) {
            self.paused.store(true, Ordering::SeqCst);
            if let Some(release) = self.release.lock().take() {
                let _ = release.recv();
            }
        }
        self.inner
            .await_acks_rule(org, topic, partition, next_offset, rule, term, timeout)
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
        self.inner
            .note_offset_commit(org, group, topic, partition, offset, attempts)
    }
    fn note_dlq_handled(&self, org: &str, dlq_topic: &str, partition: u32, offset: u64) {
        self.inner
            .note_dlq_handled(org, dlq_topic, partition, offset)
    }
    fn note_group_rows_changed(&self, org: &str, topic: &str) {
        self.inner.note_group_rows_changed(org, topic)
    }
    fn leave_replica_sets(&self, budget: Duration) -> Result<Departure, ReplError> {
        self.inner.leave_replica_sets(budget)
    }
    fn transfer_leader(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<u32, ReplError> {
        self.inner.transfer_leader(org, topic, partition, target)
    }
    fn transfer_leader_restoring(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
    ) -> Result<u32, ReplError> {
        self.inner
            .transfer_leader_restoring(org, topic, partition, target, replicas)
    }
    fn transfer_leader_expecting(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
        expected: &ExpectedLeader,
    ) -> Result<u32, ReplError> {
        self.inner
            .transfer_leader_expecting(org, topic, partition, target, replicas, expected)
    }
    fn replica_record_gap(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        node: &str,
    ) -> Option<u64> {
        self.inner.replica_record_gap(org, topic, partition, node)
    }
    fn check_transfer(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<(), ReplError> {
        self.inner.check_transfer(org, topic, partition, target)
    }
    fn add_replicas(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        expected_epoch: u32,
        replicas: &[String],
    ) -> Result<u32, ReplError> {
        self.inner
            .add_replicas(org, topic, partition, expected_epoch, replicas)
    }
    fn reorder_replicas(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        expected_epoch: u32,
        order: &[String],
    ) -> Result<Option<u32>, ReplError> {
        self.inner
            .reorder_replicas(org, topic, partition, expected_epoch, order)
    }
    fn snapshot(&self, org: &str, topic: Option<&str>) -> ReplicationSnapshot {
        self.inner.snapshot(org, topic)
    }
    fn local_node_id(&self) -> String {
        self.inner.local_node_id()
    }
    fn isr_shrink_total(&self) -> u64 {
        self.inner.isr_shrink_total()
    }
    fn can_forward_publish(&self) -> bool {
        self.inner.can_forward_publish()
    }
    fn forward_publish(
        &self,
        target: &str,
        request: ProduceForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<ProduceForwardReply, ForwardUnavailable> {
        self.inner
            .forward_publish(target, request, timeout, still_valid)
    }
    fn forward_consume(
        &self,
        target: &str,
        request: ConsumeForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<ConsumeForwardReply, ForwardUnavailable> {
        self.inner
            .forward_consume(target, request, timeout, still_valid)
    }
    fn forward_commit(
        &self,
        target: &str,
        request: CommitForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<CommitForwardReply, ForwardUnavailable> {
        self.inner
            .forward_commit(target, request, timeout, still_valid)
    }
    fn forward_stats_query(
        &self,
        target: &str,
        request: StatsQueryForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<StatsQueryReply, ForwardUnavailable> {
        self.inner
            .forward_stats_query(target, request, timeout, still_valid)
    }
    fn assigned_leader(&self, org_id: &str, topic: &str, partition: u32) -> Option<(String, u32)> {
        self.inner.assigned_leader(org_id, topic, partition)
    }
    fn assigned_leader_read(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Option<(String, u32)>, ()> {
        self.inner.assigned_leader_read(org_id, topic, partition)
    }
    fn assignment_generation(&self) -> u64 {
        self.inner.assignment_generation()
    }
    fn wait_for_assignment_change(&self, seen: u64, timeout: Duration) -> bool {
        self.inner.wait_for_assignment_change(seen, timeout)
    }
    fn node_reachable(&self, node_id: &str) -> bool {
        self.inner.node_reachable(node_id)
    }
    fn node_forwarding(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
        self.inner.node_forwarding(nodes, probe_within)
    }
    fn node_bridge_support(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
        self.inner.node_bridge_support(nodes, probe_within)
    }
    fn node_feature_support(
        &self,
        nodes: &[String],
        probe_within: Duration,
        feature: u32,
    ) -> Vec<NodeForwarding> {
        self.inner
            .node_feature_support(nodes, probe_within, feature)
    }
    fn leader_counts(&self) -> HashMap<String, u32> {
        self.inner.leader_counts()
    }
    fn instance_assignments(&self) -> Result<Vec<PartitionAssignment>, ReplError> {
        self.inner.instance_assignments()
    }
}

/// Moves the leadership of partition 0 from `from` to `to`, asking again
/// while the target is not ready for it.
async fn transfer_leadership(from: &TestNode, to: &str) -> u32 {
    for _ in 0..100 {
        let (manager, target) = (Arc::clone(&from.manager), to.to_string());
        let done = tokio::task::spawn_blocking(move || {
            ReplicationCoordinator::transfer_leader(&*manager, ORG, TOPIC, 0, &target)
        })
        .await
        .expect("transfer task");
        match done {
            Ok(epoch) => return epoch,
            Err(
                ReplError::NoAssignment { .. }
                | ReplError::NotAReplica { .. }
                | ReplError::TransferTargetBehind { .. },
            ) => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(e) => panic!("transfer {} -> {to}: {e:?}", from.id),
        }
    }
    panic!("the transfer to {to} kept being refused");
}

/// The review's round 2 blocker 1, on three real nodes. RF 3, `majority`,
/// A leads. A admits X, is cut off from B and C before X can reach them,
/// and appends X at offset k; its publish thread is then held before it
/// reads the handle to wait on. Meanwhile B or C is elected, writes Y at k
/// onto both of them, A comes back, gives up X for Y, and leadership moves
/// back to A, whose copies all hold offset k+1. Released, the write of X
/// waits under a leadership that is not the one it was admitted under: it
/// must not be acknowledged (it is uncertain), and every copy keeps Y at k.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_held_across_a_lost_and_regained_leadership_is_never_acknowledged() {
    let (nodes, _ledger, registry) = build_cluster_guaranteeing(
        1,
        Acks::Quorum,
        AckGuarantee::Majority,
        &["A", "B", "C"],
        |_| "A".to_string(),
    )
    .await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(30)).await,
        "replication never came up"
    );
    let a = find_node(&nodes, "A");
    assert!(
        publish_until_accepted(a, "first", Duration::from_secs(10)).await,
        "A never acknowledged the first write"
    );
    let k = log_end_offset(a, 0);

    let (release, released) = std::sync::mpsc::channel();
    let cut_from = Arc::clone(&registry);
    let held = Arc::new(HeldWrite {
        inner: Arc::clone(&a.manager) as Arc<dyn ReplicationCoordinator>,
        armed: AtomicBool::new(true),
        hold: AtomicBool::new(false),
        paused: AtomicBool::new(false),
        on_admitted: Box::new(move || {
            cut_from.cut_and_sever("A", "B");
            cut_from.cut_and_sever("A", "C");
        }),
        release: Mutex::new(Some(released)),
    });
    a.svc
        .set_replication(Arc::clone(&held) as Arc<dyn ReplicationCoordinator>);
    let a_svc = Arc::clone(&a.svc);
    let write_x = tokio::spawn(async move { publish_text_to(&a_svc, Some(0), "X").await });
    assert!(
        wait_until(Duration::from_secs(10), || held
            .paused
            .load(Ordering::SeqCst))
        .await,
        "the write of X never reached its wait"
    );
    assert_eq!(log_end_offset(a, 0), k + 1, "X is appended on A alone");

    // B or C takes over and writes Y at k on both. Nothing is published
    // through A, which may still take itself for the leader.
    assert_eq!(nodes[0].id, "A");
    let successor = leader_accepting(&nodes[1..], "Y", Duration::from_secs(30))
        .await
        .expect("B or C leads and acknowledges Y");

    // A comes back, gives X up for Y, and leads again.
    registry.heal();
    assert!(
        wait_until(Duration::from_secs(30), || text_payloads(a)
            == ["first", "Y"])
        .await,
        "A never took Y in place of X: {:?}",
        text_payloads(a)
    );
    transfer_leadership(successor, "A").await;
    assert!(
        wait_until(Duration::from_secs(30), || {
            matches!(a.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. })
                && high_watermark(a, 0) >= k + 1
        })
        .await,
        "A does not lead with a majority holding offset k+1"
    );

    release.send(()).expect("the held write waits");
    let outcome = tokio::time::timeout(Duration::from_secs(30), write_x)
        .await
        .expect("the write of X ends")
        .expect("publish task");
    for id in ["A", "B", "C"] {
        assert_eq!(
            text_payloads(find_node(&nodes, id)),
            ["first", "Y"],
            "{id} must hold Y at offset k"
        );
    }
    shutdown_all(&nodes);
    // Both say the outcome is not known; the first one names the records that
    // reached the log before the wait ran out.
    match outcome {
        Err(BusServiceError::AckTimeout { .. }) => {}
        Err(BusServiceError::PartialPublish { source, .. })
            if matches!(*source, BusServiceError::AckTimeout { .. }) => {}
        other => panic!("X must end uncertain, never acknowledged: {other:?}"),
    }
}

/// The nodes `ids` (all `Prod`), the topic created on the first of them with
/// `acks=quorum` and the `majority` guarantee and its row copied to the
/// others, and partition 0 placed on the first `copies` of them under the
/// first one at epoch 1. The rest hold no copy yet.
async fn build_cluster_to_grow(
    ids: &[&str],
    copies: usize,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    init_tracing();
    let ledger = SharedLedger::new();
    let registry = TransportRegistry::new();
    let nodes: Vec<TestNode> = ids
        .iter()
        .map(|id| {
            build_node(
                id,
                NodeEnvironment::Prod,
                Arc::clone(&ledger),
                Arc::clone(&registry),
            )
        })
        .collect();
    nodes[0]
        .svc
        .create_topic(
            &ctx(),
            TOPIC,
            TopicOptions {
                partitions: Some(1),
                replication_factor: Some(copies as u32),
                acks: Some(Acks::Quorum),
                ack_guarantee: Some(AckGuarantee::Majority),
                ..Default::default()
            },
        )
        .expect("create_topic");
    let row =
        tentaflow_core::db::repository::bus_topic_get(&nodes[0].db, TEST_INSTANCE_ID, ORG, TOPIC)
            .expect("read topic row")
            .expect("topic row");
    for node in &nodes[1..] {
        tentaflow_core::db::repository::bus_topic_create(&node.db, &row)
            .expect("replicate topic row");
    }
    let placed = assignment(row.generation, &ids[..copies], ids[0], 1, 0);
    ledger.seed(placed.clone());
    for node in &nodes[..copies] {
        node.manager.apply_assignment(placed.clone()).await;
    }
    (nodes, ledger, registry)
}

/// Stops the replication streams between `a` and `b` in both directions and
/// keeps them from being dialed again, while queries and the ledger still
/// work.
fn stop_replication(registry: &TransportRegistry, a: &str, b: &str) {
    registry.blocked_replication.lock().extend([
        (a.to_string(), b.to_string()),
        (b.to_string(), a.to_string()),
    ]);
    for (from, to, token) in registry.replication_streams.lock().iter() {
        if (from == a && to == b) || (from == b && to == a) {
            token.cancel();
        }
    }
}

/// Cuts A and B off from C, D and E.
fn cut_a_and_b_off(registry: &TransportRegistry) {
    for near in ["A", "B"] {
        for far in ["C", "D", "E"] {
            registry.cut_and_sever(near, far);
        }
    }
}

fn row_of_partition_0(ledger: &SharedLedger) -> PartitionAssignment {
    ledger
        .rows
        .lock()
        .get(&(ORG.to_string(), TOPIC.to_string(), 0))
        .cloned()
        .expect("partition 0 row")
}

fn runs_epoch(node: &TestNode, epoch: u32) -> bool {
    match node.manager.role(ORG, TOPIC, 0) {
        PartitionRole::Leader { epoch: e } | PartitionRole::Follower { epoch: e, .. } => e == epoch,
        PartitionRole::Unavailable { .. } => false,
    }
}

/// Asks `leader` to place partition 0 on `set`, planned against `row`.
async fn add_copies(
    leader: &Arc<ReplicationManager>,
    row: &PartitionAssignment,
    set: &[String],
) -> Result<u32, ReplError> {
    let (manager, set, epoch) = (Arc::clone(leader), set.to_vec(), row.leader_epoch);
    tokio::task::spawn_blocking(move || {
        ReplicationCoordinator::add_replicas(&*manager, ORG, TOPIC, 0, epoch, &set)
    })
    .await
    .expect("add task")
}

/// One step of growing `row` to `target`: asks for every missing copy, and
/// when that is too many at once, for the first of them.
async fn add_next_copies(
    leader: &Arc<ReplicationManager>,
    row: &PartitionAssignment,
    target: &[&str],
) -> Result<u32, ReplError> {
    let missing = target
        .iter()
        .map(|id| id.to_string())
        .filter(|id| !row.replicas.contains(id));
    let all: Vec<String> = row.replicas.iter().cloned().chain(missing).collect();
    match add_copies(leader, row, &all).await {
        Err(ReplError::ReplicaAddTooMany { .. }) => {
            add_copies(leader, row, &all[..row.replicas.len() + 1]).await
        }
        done => done,
    }
}

/// Grows partition 0 to `target` the way "Uzupełnij kopie" does: step after
/// step through whoever leads, again when a step is refused.
async fn grow_to(
    nodes: &[TestNode],
    ledger: &SharedLedger,
    target: &[&str],
    timeout: Duration,
) -> PartitionAssignment {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last = None;
    loop {
        let row = row_of_partition_0(ledger);
        if target.iter().all(|id| row.replicas.iter().any(|r| r == id)) {
            return row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "never grown to {target:?}: {row:?}, last answer {last:?}"
        );
        let leader = nodes
            .iter()
            .find(|n| matches!(n.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }));
        if let Some(leader) = leader {
            last = Some(add_next_copies(&leader.manager, &row, target).await);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The review's round 3 blocker 2, on five real nodes. RF 3, `majority`,
/// `acks=quorum`, A leads {A,B,C}. C's data stream is down (the ledger and
/// queries still work), so X at offset 1 is acknowledged by A and B alone.
/// "Uzupełnij kopie" then asks for D and E, whose streams from A are down
/// too. Had they joined, empty and voting at once, C, D and E would make a
/// majority of five without X: cut off from A and B, they could elect C and
/// write Y at offset 1. The only acceptable outcomes after the cut are no
/// leader among C, D and E, or one holding X at offset 1. Two copies that
/// hold X are enough for a set of four, so D may join; they are not enough
/// for one of five, so E must be refused.
///
/// Once C has X again, three copies hold the whole log and E joins too. Z is
/// acknowledged on the grown set, A and B are cut off once more, and whoever
/// leads C, D and E holds X and Z.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adding_copies_never_lets_the_new_ones_elect_a_leader_without_an_acknowledged_write() {
    let (nodes, ledger, registry) = build_cluster_to_grow(&["A", "B", "C", "D", "E"], 3).await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(30)).await,
        "replication never came up"
    );
    let a = find_node(&nodes, "A");
    let c = find_node(&nodes, "C");
    assert!(
        publish_until_accepted(a, "first", Duration::from_secs(10)).await,
        "A never acknowledged the first write"
    );
    // A and B alone acknowledge it: C may still be on its way to it.
    assert!(
        wait_until(Duration::from_secs(10), || text_payloads(c) == ["first"]).await,
        "C never got the first write: {:?}",
        text_payloads(c)
    );

    stop_replication(&registry, "A", "C");
    stop_replication(&registry, "A", "D");
    stop_replication(&registry, "A", "E");
    assert!(
        publish_until_accepted(a, "X", Duration::from_secs(10)).await,
        "A and B never acknowledged X"
    );
    assert_eq!(text_payloads(c), ["first"], "C must not have X");

    let five = ["A", "B", "C", "D", "E"];
    let mut added = add_next_copies(&a.manager, &row_of_partition_0(&ledger), &five).await;
    if added.is_ok() && row_of_partition_0(&ledger).replicas.len() < five.len() {
        added = add_next_copies(&a.manager, &row_of_partition_0(&ledger), &five).await;
    }
    // Let C, D and E run the row of every set that grew before the cut.
    let grown = row_of_partition_0(&ledger);
    assert!(
        wait_until(Duration::from_secs(10), || nodes[2..]
            .iter()
            .filter(|n| grown.replicas.contains(&n.id))
            .all(|n| runs_epoch(n, grown.leader_epoch)))
        .await,
        "C, D and E never ran the grown row {grown:?}"
    );

    cut_a_and_b_off(&registry);
    if let Some(leader) = leader_accepting(&nodes[2..], "Y", Duration::from_secs(8)).await {
        let payloads = text_payloads(leader);
        assert_eq!(
            payloads.get(1).map(String::as_str),
            Some("X"),
            "{} leads without X, which A and B acknowledged: {payloads:?}",
            leader.id
        );
    }
    let refused = added.expect_err("only A and B hold X, so the set may not grow to five");
    assert!(
        matches!(refused, ReplError::ReplicaAddCopiesNotReady { .. }),
        "{refused:?}"
    );

    // C gets X back: A, B and C hold the whole log, three of five.
    registry.heal();
    registry
        .blocked_replication
        .lock()
        .retain(|(from, to)| from != "C" && to != "C");
    assert!(
        wait_until(Duration::from_secs(30), || text_payloads(c)
            == ["first", "X"]
            && live_isr(a).iter().any(|n| n == "C"))
        .await,
        "C never caught up with A: {:?}",
        text_payloads(c)
    );
    let grown = grow_to(&nodes, &ledger, &five, Duration::from_secs(30)).await;
    assert_eq!(grown.replicas, five);
    for id in ["A", "B", "C"] {
        assert!(grown.isr.iter().any(|n| n == id), "{grown:?}");
    }
    assert!(
        wait_until(Duration::from_secs(10), || nodes
            .iter()
            .all(|n| runs_epoch(n, grown.leader_epoch)))
        .await,
        "not every node ran the grown row {grown:?}"
    );
    assert!(
        publish_until_accepted(a, "Z", Duration::from_secs(10)).await,
        "A, B and C never acknowledged Z"
    );

    cut_a_and_b_off(&registry);
    let successor = leader_accepting(&nodes[2..], "W", Duration::from_secs(30))
        .await
        .expect("C, D or E leads the grown set");
    let payloads = text_payloads(successor);
    shutdown_all(&nodes);
    assert_eq!(
        payloads.get(..3),
        Some(&["first".to_string(), "X".to_string(), "Z".to_string()][..]),
        "{} leads without a write the grown set acknowledged: {payloads:?}",
        successor.id
    );
}

/// A node about to change its environment hands over the partition it leads and
/// has the next leader take its copy out, with the agreement of the old set.
/// The two copies that stay hold what was acknowledged and take writes without
/// it once it is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leader_that_leaves_is_taken_out_by_its_successor_and_no_write_is_lost() {
    let (mut nodes, ledger, registry) = build_cluster_to_grow(&["A", "B", "C"], 3).await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(30)).await,
        "replication never came up"
    );
    let a = find_node(&nodes, "A");
    assert!(
        publish_until_accepted(a, "first", Duration::from_secs(10)).await,
        "A never acknowledged the first write"
    );

    let manager = Arc::clone(&a.manager);
    let departure = tokio::task::spawn_blocking(move || {
        ReplicationCoordinator::leave_replica_sets(&*manager, Duration::from_secs(20))
    })
    .await
    .expect("leave task")
    .expect("A may go");
    assert_eq!(
        (departure.left, departure.kept.len()),
        (1, 0),
        "{departure:?}"
    );
    let row = row_of_partition_0(&ledger);
    assert_eq!(row.replicas, ["B", "C"]);
    assert_ne!(row.leader_node_id, "A");
    for id in ["B", "C"] {
        assert!(row.isr.iter().any(|node| node == id), "{row:?}");
    }

    let _disk = take_down(&mut nodes, &registry, "A");
    let leader = leader_accepting(&nodes, "second", Duration::from_secs(30)).await;
    assert!(leader.is_some(), "B and C take no write without A");
    let hold_both = wait_until(Duration::from_secs(10), || {
        nodes.iter().all(|node| {
            let held = text_payloads(node);
            held.first().is_some_and(|first| first == "first")
                && held.iter().any(|payload| payload == "second")
        })
    })
    .await;
    let held: Vec<_> = nodes.iter().map(text_payloads).collect();
    shutdown_all(&nodes);
    assert!(hold_both, "{held:?}");
}

/// The one file called `name` under `dir`.
fn file_under(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            file_under(&path, name)
        } else {
            (entry.file_name() == name).then_some(path)
        }
    })
}

/// C comes back with its promises, or the epochs of its records, unreadable.
/// It must not pass for a copy that has none: it gives B no vote, so with A
/// gone nobody leads. Once the file can be read again C serves without a
/// restart, and B leads with everything A and B acknowledged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_with_an_unreadable_file_neither_votes_nor_leads_until_it_can_be_read() {
    for name in ["partition.meta", "partition.epochs"] {
        let (mut nodes, ledger, registry) = build_cluster_to_grow(&["A", "B", "C"], 3).await;
        for node in &nodes {
            spawn_background_loops(node);
        }
        assert!(
            wait_for_hello_handshake(&nodes, 1, Duration::from_secs(30)).await,
            "{name}: replication never came up"
        );
        assert!(
            publish_until_accepted(find_node(&nodes, "A"), "first", Duration::from_secs(10)).await,
            "{name}: A never acknowledged the first write"
        );
        let c = find_node(&nodes, "C");
        assert!(
            wait_until(Duration::from_secs(10), || text_payloads(c) == ["first"]
                && file_under(c._bus_dir.path(), name).is_some())
            .await,
            "{name}: C never got the first write"
        );
        let Disk {
            db,
            bus_dir,
            db_dir,
        } = take_down(&mut nodes, &registry, "C");
        let file = file_under(bus_dir.path(), name).expect("the file");
        let kept = std::fs::read(&file).expect("read");
        std::fs::write(&file, b"damaged").expect("damage");
        let back = build_node_on(
            "C",
            NodeEnvironment::Prod,
            Arc::clone(&ledger),
            Arc::clone(&registry),
            bus_dir,
            db_dir,
            db,
        );
        spawn_background_loops(&back);
        nodes.push(back);
        assert!(
            publish_until_accepted(find_node(&nodes, "A"), "second", Duration::from_secs(10)).await,
            "{name}: A and B never acknowledged the second write"
        );

        let _disk = take_down(&mut nodes, &registry, "A");
        let leader = leader_accepting(&nodes, "third", Duration::from_secs(8)).await;
        assert!(
            leader.is_none(),
            "{name}: {} leads on the vote of a copy that cannot read what it promised",
            leader.map_or("nobody", |node| node.id.as_str())
        );

        std::fs::write(&file, kept).expect("repair");
        let leader = leader_accepting(&nodes, "third", Duration::from_secs(60)).await;
        let held = leader.map(text_payloads);
        shutdown_all(&nodes);
        let held = held.unwrap_or_else(|| panic!("{name}: nobody leads once C can be read"));
        assert_eq!(held[..2], ["first", "second"], "{name}");
    }
}

// ===== The statistics question across versions (TB-08 #11) =================

/// A node asked the statistics question of another version than its own
/// refuses it and names the version it speaks, and the name reaches the asking
/// node through the real frames and streams: the console can say which node to
/// update. The question of the asker's own version is answered over the same
/// link.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_statistics_question_names_the_version_of_the_node_that_refused_it() {
    use tentaflow_core::metrics::traffic::cluster::{PeerFailure, PeerRequest, WIRE_VERSION};

    let (nodes, _ledger, _registry) = build_cluster(1, Acks::Leader).await;
    assert!(
        wait_for_hello_handshake(&nodes, 1, Duration::from_secs(10)).await,
        "the Hello handshake never completed"
    );
    let link = find_node(&nodes, "A")
        .svc
        .stats_link()
        .expect("a node of a mesh");
    let question = |v: u32| {
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(
            &PeerRequest {
                v,
                org_id: ORG.to_string(),
                traffic: None,
                rate_topics: Vec::new(),
                bridges: false,
                ship: false,
            },
            &mut bytes,
        )
        .expect("encode");
        bytes
    };
    let ask = |bytes: Vec<u8>| {
        let link = Arc::clone(&link);
        tokio::task::spawn_blocking(move || {
            link.ask(
                "B",
                &bytes,
                Duration::from_secs(5),
                &tokio_util::sync::CancellationToken::new(),
            )
        })
    };

    let answered = ask(question(WIRE_VERSION)).await.expect("ask task");
    assert!(answered.is_ok(), "the own version: {answered:?}");
    let refused = ask(question(WIRE_VERSION - 1)).await.expect("ask task");
    assert_eq!(refused, Err(PeerFailure::RefusedVersion(WIRE_VERSION)));
    shutdown_all(&nodes);
}

// ===== Round 5: a split between a set's proposal and the old copies ========

/// Partition 0 growing from its first `copies` nodes to all of `nodes`, with
/// a split right after one of the proposals that grow it.
struct SplitGrowth<'a> {
    nodes: &'a [&'a str],
    copies: usize,
    /// How many steps go through before the one the split catches.
    steps_before: usize,
    /// The leader A's side: it gets the new row, the far side never does.
    near: &'a [&'a str],
    far: &'a [&'a str],
    /// Nodes of the far side whose process restarts during the split.
    restarted: &'a [&'a str],
}

/// The leader the nodes settled on: the one the ledger's row names, once it
/// leads, nobody else does, and nothing has changed for a while. Right after a
/// heal the leader of either side may still take writes, and which row wins is
/// not decided by then.
async fn settled_leader<'a>(
    nodes: &'a [TestNode],
    ledger: &SharedLedger,
    timeout: Duration,
) -> Option<&'a TestNode> {
    const STEADY: Duration = Duration::from_secs(3);
    let deadline = tokio::time::Instant::now() + timeout;
    let mut since: Option<(u32, tokio::time::Instant)> = None;
    while tokio::time::Instant::now() < deadline {
        let row = row_of_partition_0(ledger);
        let leaders: Vec<&TestNode> = nodes
            .iter()
            .filter(|n| matches!(n.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }))
            .collect();
        let settled = matches!(leaders[..], [leader]
            if leader.id == row.leader_node_id && runs_epoch(leader, row.leader_epoch));
        match since {
            Some((epoch, at)) if settled && epoch == row.leader_epoch => {
                if at.elapsed() >= STEADY {
                    return Some(leaders[0]);
                }
            }
            _ => since = settled.then(|| (row.leader_epoch, tokio::time::Instant::now())),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

/// What the two sides of the split acknowledged.
struct SplitOutcome {
    near_acked: bool,
    far_acked: bool,
}

/// The first of `nodes` to lead partition 0 within `time`.
async fn leads_within<'a>(nodes: &[&'a TestNode], time: Duration) -> Option<&'a TestNode> {
    let deadline = tokio::time::Instant::now() + time;
    while tokio::time::Instant::now() < deadline {
        let leader = nodes
            .iter()
            .find(|n| matches!(n.manager.role(ORG, TOPIC, 0), PartitionRole::Leader { .. }));
        if let Some(leader) = leader {
            return Some(*leader);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    None
}

/// How often a scenario starts over because its split came too late.
const SPLIT_ATTEMPTS: usize = 3;

/// Runs `try_to_grow_through_a_split` until the split catches the proposal.
async fn grow_through_a_split(growth: SplitGrowth<'_>) -> SplitOutcome {
    for _ in 0..SPLIT_ATTEMPTS {
        if let Some(outcome) = try_to_grow_through_a_split(&growth).await {
            return outcome;
        }
    }
    panic!("A never proposed the next set in {SPLIT_ATTEMPTS} attempts");
}

/// Grows the partition through the split while a client writes X on A's side
/// and Y on the other, at the same offset. However the two sides fared, the
/// leader after the heal must hold every write either client saw
/// acknowledged, nobody on the far side may have led the old set beside the
/// new one, the growth must go on to the last copy, and all copies must end
/// with one log.
///
/// `None` when there was no proposal of A to split: on a slow disk the short
/// lease of this suite runs out while the old copies store their agreement,
/// and they publish the next set themselves before A does.
async fn try_to_grow_through_a_split(growth: &SplitGrowth<'_>) -> Option<SplitOutcome> {
    let (mut nodes, ledger, registry) = build_cluster_to_grow(growth.nodes, growth.copies).await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    assert!(
        publish_until_accepted(find_node(&nodes, "A"), "first", Duration::from_secs(30)).await,
        "A never acknowledged the first write"
    );
    let mut acked = vec!["first".to_string()];
    let before = &growth.nodes[..growth.copies + growth.steps_before];
    grow_to(&nodes, &ledger, before, Duration::from_secs(30)).await;
    assert!(
        leader_accepting(&nodes, "grown", Duration::from_secs(30))
            .await
            .is_some_and(|leader| leader.id == "A"),
        "A does not lead {before:?}"
    );
    acked.push("grown".to_string());
    assert!(
        wait_until(Duration::from_secs(20), || {
            let a = find_node(&nodes, "A");
            let (log, in_sync) = (text_payloads(a), live_isr(a));
            before.iter().all(|id| {
                in_sync.iter().any(|m| m == id) && text_payloads(find_node(&nodes, id)) == log
            })
        })
        .await,
        "{before:?} are not all in sync"
    );

    // The proposal of the next set waits in A's ledger; the split comes before
    // it lands, so only A's side ever sees it.
    let (proposing, propose) = ledger.hold_propose("A");
    let request = {
        let leader = Arc::clone(&find_node(&nodes, "A").manager);
        let row = row_of_partition_0(&ledger);
        let target: Vec<String> = growth.nodes.iter().map(|id| id.to_string()).collect();
        tokio::spawn(async move {
            let target: Vec<&str> = target.iter().map(String::as_str).collect();
            add_next_copies(&leader, &row, &target).await
        })
    };
    // A request that proposed waits for `propose`; one that is over did not.
    let proposed = wait_until(Duration::from_secs(20), || {
        proposing.try_recv().is_ok() || request.is_finished()
    })
    .await;
    if !proposed || request.is_finished() {
        request.abort();
        eprintln!("A did not propose the next set: {:?}", request.await);
        shutdown_all(&nodes);
        return None;
    }
    ledger.split_into(&[growth.near, growth.far]);
    for near in growth.near {
        for far in growth.far {
            registry.cut_and_sever(near, far);
        }
    }
    propose.send(()).expect("the proposal waits");
    for id in growth.restarted {
        let disk = take_down(&mut nodes, &registry, id);
        let back = build_node_on(
            id,
            NodeEnvironment::Prod,
            Arc::clone(&ledger),
            Arc::clone(&registry),
            disk.bus_dir,
            disk.db_dir,
            disk.db,
        );
        spawn_background_loops(&back);
        nodes.push(back);
    }

    // Long enough for a lone copy to stand: `TEST_ALONE_AFTER` and several
    // leases.
    let side =
        |ids: &[&str]| -> Vec<&TestNode> { ids.iter().map(|id| find_node(&nodes, id)).collect() };
    let while_split = Duration::from_secs(10);
    let far = side(growth.far);
    let (x, y, old_leader) = tokio::join!(
        leader_accepting(side(growth.near), "X", while_split),
        leader_accepting(side(growth.far), "Y", while_split),
        leads_within(&far, while_split),
    );
    let old_leader = old_leader.map(|node| node.id.clone());
    let outcome = SplitOutcome {
        near_acked: x.is_some(),
        far_acked: y.is_some(),
    };
    for (acknowledged, payload) in [(outcome.near_acked, "X"), (outcome.far_acked, "Y")] {
        if acknowledged {
            acked.push(payload.to_string());
        }
    }

    ledger.heal();
    registry.heal();
    let requested = request.await.expect("request task");
    let winner = settled_leader(&nodes, &ledger, Duration::from_secs(60))
        .await
        .unwrap_or_else(|| {
            panic!(
                "no leader settled after the heal: {:?}; the request got {requested:?}",
                row_of_partition_0(&ledger)
            )
        });
    let log = text_payloads(winner);
    let lost: Vec<&String> = acked.iter().filter(|w| !log.contains(*w)).collect();
    assert!(
        lost.is_empty(),
        "acknowledged writes lost: {lost:?}; {} leads with {log:?}",
        winner.id
    );
    assert_eq!(
        old_leader, None,
        "a node that never saw the new set led the old one beside it"
    );
    assert!(
        leader_accepting(&nodes, "healed", Duration::from_secs(30))
            .await
            .is_some(),
        "nobody takes writes after the heal; the request got {requested:?}"
    );
    acked.push("healed".to_string());

    grow_to(&nodes, &ledger, growth.nodes, Duration::from_secs(60)).await;
    let last = leader_accepting(&nodes, "last", Duration::from_secs(30))
        .await
        .expect("the full set takes writes");
    acked.push("last".to_string());
    let converged = wait_until(Duration::from_secs(30), || {
        let log = text_payloads(last);
        acked.iter().all(|w| log.contains(w)) && nodes.iter().all(|n| text_payloads(n) == log)
    })
    .await;
    let logs: Vec<(String, Vec<String>)> = nodes
        .iter()
        .map(|n| (n.id.clone(), text_payloads(n)))
        .collect();
    shutdown_all(&nodes);
    assert!(
        converged,
        "the copies differ; acknowledged {acked:?}: {logs:?}"
    );
    Some(outcome)
}

/// The review's round 4 blocker B2, on five real nodes. A asks for D and E
/// beside {A,B,C} and is split from B and C before they get the new row. With
/// five copies at once, A, D and E acknowledged X while B, elected by B and C
/// in the old set at a higher epoch, acknowledged Y at the same offset, and
/// B's row then won.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_while_three_copies_grow_to_five_loses_no_acknowledged_write() {
    grow_through_a_split(SplitGrowth {
        nodes: &["A", "B", "C", "D", "E"],
        copies: 3,
        steps_before: 0,
        near: &["A", "D", "E"],
        far: &["B", "C"],
        restarted: &[],
    })
    .await;
}

/// The same split, with the processes of B and C restarted during it: what
/// either of them agreed to is on its disk, not only in its memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn old_copies_restarted_in_a_split_do_not_bring_the_old_set_back() {
    grow_through_a_split(SplitGrowth {
        nodes: &["A", "B", "C", "D", "E"],
        copies: 3,
        steps_before: 0,
        near: &["A", "D", "E"],
        far: &["B", "C"],
        restarted: &["B", "C"],
    })
    .await;
}

/// The second step of the same growth, {A,B,C,D} to five, caught by the same
/// split: A, D and E are a majority of the new set and go on taking writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_new_set_goes_on_when_a_split_cuts_off_old_copies_after_the_change() {
    let outcome = grow_through_a_split(SplitGrowth {
        nodes: &["A", "B", "C", "D", "E"],
        copies: 3,
        steps_before: 1,
        near: &["A", "D", "E"],
        far: &["B", "C"],
        restarted: &[],
    })
    .await;
    assert!(outcome.near_acked, "A, D and E acknowledged nothing");
    assert!(!outcome.far_acked, "B and C acknowledged a write");
}

/// Two copies to three. A lone copy of two may elect itself, so B, cut off
/// before it gets the new row, would lead {A,B} at a higher epoch while A and
/// C acknowledge X; its row would win after the heal and X be gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_while_two_copies_grow_to_three_loses_no_acknowledged_write() {
    let outcome = grow_through_a_split(SplitGrowth {
        nodes: &["A", "B", "C"],
        copies: 2,
        steps_before: 0,
        near: &["A", "C"],
        far: &["B"],
        restarted: &[],
    })
    .await;
    assert!(outcome.near_acked, "A and C acknowledged nothing");
    assert!(!outcome.far_acked, "B acknowledged a write alone");
}

/// One copy to two to three, the split at the second step. The first step just
/// made B a full copy, so B could elect itself in {A,B} and lead it beside
/// {A,B,C}. A's row is the later one here (A has led in its own epoch slot
/// since the first step), so X would survive that; the two sets at once are
/// what must not happen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_split_while_one_copy_grows_to_three_loses_no_acknowledged_write() {
    let outcome = grow_through_a_split(SplitGrowth {
        nodes: &["A", "B", "C"],
        copies: 1,
        steps_before: 1,
        near: &["A", "C"],
        far: &["B"],
        restarted: &[],
    })
    .await;
    assert!(outcome.near_acked, "A and C acknowledged nothing");
    assert!(!outcome.far_acked, "B acknowledged a write alone");
}

/// The leader dies once the old copies have left {A,B,C} and before the row
/// of the next set reaches anyone. The old set is over, so the copies publish
/// that row themselves and elect a leader in the new set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn copies_publish_the_set_their_dead_leader_did_not() {
    let ids = ["A", "B", "C", "D"];
    let (mut nodes, ledger, registry) = build_cluster_to_grow(&ids, 3).await;
    for node in &nodes {
        spawn_background_loops(node);
    }
    let a = find_node(&nodes, "A");
    assert!(
        publish_until_accepted(a, "first", Duration::from_secs(30)).await,
        "A never acknowledged the first write"
    );
    let (proposing, propose) = ledger.hold_propose("A");
    let request = {
        let (leader, row) = (Arc::clone(&a.manager), row_of_partition_0(&ledger));
        tokio::spawn(async move { add_next_copies(&leader, &row, &["A", "B", "C", "D"]).await })
    };
    assert!(
        wait_until(Duration::from_secs(20), || proposing.try_recv().is_ok()).await,
        "A never proposed the next set"
    );
    *ledger.dropping.lock() = Some("A".to_string());
    for id in &ids[1..] {
        registry.cut_and_sever("A", id);
    }
    let _disk = take_down(&mut nodes, &registry, "A");

    let published = wait_until(Duration::from_secs(20), || {
        row_of_partition_0(&ledger).replicas == ids
    })
    .await;
    let leader = leader_accepting(&nodes, "second", Duration::from_secs(30)).await;
    let log = leader.map(text_payloads);
    let row = row_of_partition_0(&ledger);
    drop(propose);
    let _ = request.await;
    shutdown_all(&nodes);
    assert!(published, "the new set was never published: {row:?}");
    let log = log.unwrap_or_else(|| panic!("nobody leads {row:?}"));
    assert!(log.starts_with(&["first".to_string()]) && log.contains(&"second".to_string()));
}
