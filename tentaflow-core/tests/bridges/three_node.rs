// =============================================================================
// File: tests/bridges/three_node.rs - the 3-node in-process cluster of the
//       replication suite, reduced to what a bridge scenario needs
// =============================================================================
// A copy of the harness of `tests/bus_replication_three_node.rs` (lines
// "Allow-all authorizer" to `shutdown_all`): three independent `BusService`s
// with a duplex transport between their `ReplicationManager`s and a shared
// fake ledger. That file keeps its harness private to its own scenarios, so
// it is copied rather than shared; one change: the nodes are `Dev` (a bridge
// may connect to a loopback broker only there). Included by
// `tests/bus_bridge_mqtt_chaos.rs` as `mod three`.
// =============================================================================
#![allow(dead_code, unused_imports, clippy::all)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use bytes::Bytes;
use parking_lot::Mutex;
use tempfile::TempDir;
use tokio::io::split;

use tentaflow_bus::{BatchBuilder, RecordInput};
use tentaflow_protocol::environment::NodeEnvironment;

use tentaflow_core::bus::leader_balance::{
    LeaderBalanceError, MoveStatus, RequestedMove, RunContext,
};
use tentaflow_core::bus::replication::assignment::PartitionAssignment;
use tentaflow_core::bus::replication::election::LogPosition;
use tentaflow_core::bus::replication::follower::FollowerConfig;
use tentaflow_core::bus::replication::forward::ForwardedPublishHandler;
use tentaflow_core::bus::replication::frames::{self, ReplFrame, ReplHello, ReplReject};
use tentaflow_core::bus::replication::glue::{
    AuditLogReplAudit, GlueFollowerFactory, GlueLeaderFactory, PartitionProvider,
};
use tentaflow_core::bus::replication::leader::LeaderConfig;
use tentaflow_core::bus::replication::manager::{
    AssignmentStore, BusRecv, BusSend, FollowerRunnerFactory, LedgerAdmission, PartitionKey,
    ReplicationManager, ReplicationManagerConfig, Transport,
};
use tentaflow_core::bus::replication::metrics::LeaderMetrics;
use tentaflow_core::bus::topics::{Acks, TopicOptions};
use tentaflow_core::bus::{
    BusAction, BusCallContext, BusInitConfig, BusService, BusServiceError, ConsumerConfig,
    PartitionRole, PublishBatch, PublishRecord, ReplError, ReplicationCoordinator, TopicPartition,
    UnavailableReason,
};
use tentaflow_core::db::DbPool;
use tentaflow_core::sync::ledger::OperationId;

pub const ORG: &str = "org-3node";
pub const TOPIC: &str = "orders";
/// plan-app-platform §7 W4: a real (non-`LEGACY_SINGLE_INSTANCE`)
/// shape-valid instance id - every node's `BusService`/`SharedLedger` row
/// in this suite belongs to the same one TentaBus instance.
pub const TEST_INSTANCE_ID: &str = "tentabus-00000001";

// ===== Allow-all authorizer (mirrors tests/bus_demo_seed.rs) ===============

/// Allows everything, except `Produce` while `deny_produce` is set: the
/// switch a scenario flips on the node that LEADS a partition to see its
/// refusal reach a publisher on another node.
pub struct AllowAllAuthorizer {
    deny_produce: Arc<AtomicBool>,
    /// While set, `Consume` is refused the way a per-topic ACL row would.
    deny_consume: Arc<AtomicBool>,
}

impl tentaflow_core::bus::BusAuthorizer for AllowAllAuthorizer {
    fn authorize(
        &self,
        _ctx: &BusCallContext,
        action: BusAction,
        topic: &str,
    ) -> Result<(), BusServiceError> {
        if action == BusAction::Produce && self.deny_produce.load(Ordering::SeqCst) {
            return Err(BusServiceError::PermissionDenied {
                action: action.as_str(),
                topic: topic.to_string(),
            });
        }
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
pub fn init_tracing() {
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
pub static RECORDED_EVENTS: Mutex<Vec<(std::time::Instant, String)>> = Mutex::new(Vec::new());

pub struct EventRecorder;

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

/// The recorded events since `since` that mention one of `needles`, oldest
/// first, each with its age relative to `anchor` (negative: before it).
pub fn recorded_events_since(
    since: std::time::Instant,
    anchor: std::time::Instant,
    needles: &[&str],
) -> Vec<String> {
    RECORDED_EVENTS
        .lock()
        .iter()
        .filter(|(at, line)| *at >= since && needles.iter().any(|n| line.contains(n)))
        .map(|(at, line)| {
            let relative = if *at >= anchor {
                format!("+{}", (*at - anchor).as_millis())
            } else {
                format!("-{}", (anchor - *at).as_millis())
            };
            format!("{relative} ms: {line}")
        })
        .collect()
}

pub fn ctx() -> BusCallContext {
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
pub struct SharedLedger {
    pub rows: Mutex<HashMap<PartitionKey, PartitionAssignment>>,
    pub acked: Mutex<HashMap<OperationId, Vec<String>>>,
    pub next_op: Mutex<u8>,
    /// `Some` while the ledger is split (`split`): every node sees and
    /// writes only its own copy, taken from `rows` when the split began,
    /// and nobody else acknowledges its ops - the sync ledger across a
    /// network partition. `heal` merges the copies back by the admission
    /// rule.
    pub views: Mutex<Option<HashMap<String, HashMap<PartitionKey, PartitionAssignment>>>>,
    /// A candidate whose next `propose` blocks until released
    /// (`hold_propose`) - an election paused between its `LeoQuery` round
    /// and its proposal, while another one runs.
    pub hold: Mutex<Option<ProposeHold>>,
    /// `Some(node)`: everything `node` proposes is lost on the way to the
    /// ledger (`drop_proposals_from`) -- no row, no acknowledgement.
    pub dropping: Mutex<Option<String>>,
}

pub struct ProposeHold {
    node: String,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

/// The materializer's admission rule (`core_materializer::
/// apply_bus_partition_assignment`): a strictly higher epoch, or the same
/// epoch with a lower leader node id.
pub fn admits(stored: Option<&PartitionAssignment>, incoming: &PartitionAssignment) -> bool {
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
            hold: Mutex::new(None),
            dropping: Mutex::new(None),
        })
    }

    /// Loses every proposal `node` makes until `drop_proposals_from(None)`.
    fn drop_proposals_from(&self, node: Option<&str>) {
        *self.dropping.lock() = node.map(str::to_string);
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

    fn heal(&self) {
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
        let mut views = self.views.lock();
        match views.as_mut() {
            Some(views) => views
                .entry(node.to_string())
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
        let mut views = self.views.lock();
        let acked = match views.as_mut() {
            Some(views) => {
                let view = views
                    .entry(node.to_string())
                    .or_insert_with(|| self.rows.lock().clone());
                if admits(view.get(&key), &assignment) {
                    view.insert(key, assignment);
                }
                // Nobody is reachable across the split.
                Vec::new()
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
pub struct NodeLedger {
    pub node: String,
    pub shared: Arc<SharedLedger>,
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

pub struct PeerEntry {
    manager: Arc<ReplicationManager>,
    environment: NodeEnvironment,
}

/// Shared across every node's own `DuplexTransport` - a stand-in for the
/// mesh's connection table.
pub struct TransportRegistry {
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
pub struct AckGate {
    stalled: AtomicBool,
    wakers: Mutex<Vec<std::task::Waker>>,
}

impl AckGate {
    fn set_stalled(&self, stalled: bool) {
        self.stalled.store(stalled, Ordering::SeqCst);
        if !stalled {
            for waker in self.wakers.lock().drain(..) {
                waker.wake();
            }
        }
    }
}

/// The follower's writer of a replication stream, held at its `AckGate`.
pub struct Gated<T> {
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
pub enum StreamKind {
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

    /// A node that is gone: later dials of it fail the way a dial of a dead
    /// host does (nobody answers, not even with a rejection).
    pub fn remove_node(&self, id: &str) {
        self.peers.lock().remove(id);
    }

    fn ack_gate(&self, leader: &str, follower: &str) -> Arc<AckGate> {
        Arc::clone(
            self.ack_gates
                .lock()
                .entry((leader.to_string(), follower.to_string()))
                .or_default(),
        )
    }

    /// Holds back (or releases) what `follower` writes to the replication
    /// streams `leader` opened to it.
    fn stall_acks(&self, leader: &str, follower: &str, stalled: bool) {
        self.ack_gate(leader, follower).set_stalled(stalled);
    }

    /// Breaks every replication stream from `from` to `to` and refuses new
    /// ones, leaving queries and forwards alone.
    fn break_replication(&self, from: &str, to: &str) {
        self.blocked_replication
            .lock()
            .push((from.to_string(), to.to_string()));
        for (f, t, cut) in self.replication_streams.lock().iter() {
            if f == from && t == to {
                cut.cancel();
            }
        }
    }

    fn block_queries(&self, from: &str, to: &str) {
        self.blocked_queries
            .lock()
            .push((from.to_string(), to.to_string()));
    }

    fn restore_replication(&self) {
        self.blocked_replication.lock().clear();
        self.blocked_queries.lock().clear();
    }

    fn forwards(&self) -> Vec<(String, String)> {
        self.forward_streams.lock().clone()
    }

    fn cut(&self, a: &str, b: &str) {
        self.cut.lock().push((a.to_string(), b.to_string()));
    }

    fn block_dials(&self, from: &str, to: &str) {
        self.blocked.lock().push((from.to_string(), to.to_string()));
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
pub struct DuplexTransport {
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
pub struct Severable<T> {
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

pub fn broken_pipe() -> std::io::Error {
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

pub struct TestNode {
    pub id: String,
    pub db: DbPool,
    pub svc: Arc<BusService>,
    pub manager: Arc<ReplicationManager>,
    pub follower_factory: Arc<GlueFollowerFactory>,
    pub ledger: Arc<NodeLedger>,
    /// While set, this node's authorizer refuses `Produce`.
    pub deny_produce: Arc<AtomicBool>,
    /// While set, this node's authorizer refuses `Consume`.
    pub deny_consume: Arc<AtomicBool>,
    pub _bus_dir: TempDir,
    pub _db_dir: TempDir,
}

/// Which timers the nodes of the next cluster get. Scaled by default (fast
/// enough for a 3-node scenario to fit in a minute); the failover gate sets
/// the production ones, the values `bus::replication::init` and the defaults
/// of the replication configs use, so the election it measures takes as long
/// as a deployed one.
static PRODUCTION_TIMERS: AtomicBool = AtomicBool::new(false);

pub fn use_production_timers(on: bool) {
    PRODUCTION_TIMERS.store(on, Ordering::SeqCst);
}

fn production_timers() -> bool {
    PRODUCTION_TIMERS.load(Ordering::SeqCst)
}

/// Fast-but-not-instant config so a 3-node scenario (Hello, ISR warm-up,
/// lease expiry, election, majority) fits comfortably inside 60 s while
/// still exercising every real timer, not a stubbed-out one.
pub fn leader_config() -> LeaderConfig {
    if production_timers() {
        return LeaderConfig::default();
    }
    LeaderConfig {
        heartbeat_interval: Duration::from_millis(50),
        offsets_coalesce_interval: Duration::from_millis(50),
        replica_lag_max_bytes: 64 * 1024 * 1024,
        replica_lag_max_ms: 5_000,
        batch_fetch_max_bytes: 1024 * 1024,
        ..LeaderConfig::default()
    }
}

pub fn follower_config() -> FollowerConfig {
    if production_timers() {
        return FollowerConfig::default();
    }
    FollowerConfig {
        ack_every_n_batches: 1,
        ack_interval: Duration::from_millis(30),
        leader_lease: Duration::from_millis(400),
    }
}

pub fn lease_check_interval() -> Duration {
    if production_timers() {
        Duration::from_millis(500)
    } else {
        Duration::from_millis(100)
    }
}

/// `T_alone` of the test nodes: how long a peer must be out of reach of the
/// whole mesh before a replica acts without it. The production value is 5 s;
/// the scenarios here scale their flaps and silences against this one.
pub const TEST_ALONE_AFTER: Duration = Duration::from_millis(1500);

pub fn assignment_poll_interval() -> Duration {
    if production_timers() {
        Duration::from_secs(1)
    } else {
        Duration::from_millis(100)
    }
}

/// Makes `user` a member of the suite's organisation on one node's own
/// database, as the sync of memberships does on a real cluster: a node that
/// serves a forwarded read of a user checks it there.
pub fn enroll_user(db: &DbPool, user: &str) {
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

pub fn build_node(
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
pub fn build_node_on(
    id: &str,
    env: NodeEnvironment,
    ledger: Arc<SharedLedger>,
    registry: Arc<TransportRegistry>,
    bus_dir: TempDir,
    db_dir: TempDir,
    db: DbPool,
) -> TestNode {
    let local_conn = rusqlite::Connection::open_in_memory().expect("open local db");
    tentaflow_core::bus::db::migrate(&local_conn).expect("migrate local db");
    let local_db: DbPool = Arc::new(tentaflow_core::db::Db::from_connection(local_conn));
    let deny_produce = Arc::new(AtomicBool::new(false));
    let deny_consume = Arc::new(AtomicBool::new(false));
    enroll_user(&db, ctx().actor.as_deref().expect("the test actor"));
    let svc = Arc::new(
        BusService::new(BusInitConfig {
            instance_id: tentaflow_core::bus::instance::BusInstanceId::parse(TEST_INSTANCE_ID)
                .expect("valid instance id"),
            local_db,
            bus_dir: bus_dir.path().to_path_buf(),
            db: db.clone(),
            authorizer: Arc::new(AllowAllAuthorizer {
                deny_produce: Arc::clone(&deny_produce),
                deny_consume: Arc::clone(&deny_consume),
            }),
            retention_interval: None,
            dedup_expected_rate_per_sec: 10_000,
            partition_handle_lru: None,
            publish_ack_timeout: Duration::from_secs(5),
            settings_cipher: Some(Arc::new(tentaflow_core::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
        })
        .expect("BusService::new"),
    );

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
    let follower_factory = Arc::new(if production_timers() {
        GlueFollowerFactory::new(id, env, Arc::clone(&provider), follower_config())
    } else {
        GlueFollowerFactory::new(id, env, Arc::clone(&provider), follower_config())
            .with_stand_delays(Duration::ZERO, Duration::ZERO)
            .with_alone_after(TEST_ALONE_AFTER)
    });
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
        leo_query_timeout: if production_timers() {
            tentaflow_core::bus::replication::election::LEO_QUERY_TIMEOUT
        } else {
            Duration::from_millis(150)
        },
        majority_await_timeout: if production_timers() {
            tentaflow_core::bus::replication::election::MAJORITY_AWAIT_TIMEOUT
        } else {
            Duration::from_millis(500)
        },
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
        deny_produce,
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
pub fn spawn_background_loops(node: &TestNode) {
    spawn_lease_check_loop(node);
    spawn_assignment_poll_loop(node);
}

pub fn spawn_lease_check_loop(node: &TestNode) {
    let manager = Arc::clone(&node.manager);
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(lease_check_interval());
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
pub fn spawn_alone_rule_loop(node: &TestNode) {
    let manager = Arc::clone(&node.manager);
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(lease_check_interval());
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return,
                _ = ticker.tick() => manager.check_alone_rules().await,
            }
        }
    });
}

pub fn spawn_assignment_poll_loop(node: &TestNode) {
    let manager = Arc::clone(&node.manager);
    let ledger = Arc::clone(&node.ledger);
    let local_node_id = node.id.clone();
    let shutdown = manager.shutdown_token();
    tokio::spawn(async move {
        let mut known: HashMap<PartitionKey, (u32, i64)> = HashMap::new();
        let mut ticker = tokio::time::interval(assignment_poll_interval());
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
pub fn topic_generation(node: &TestNode) -> u64 {
    tentaflow_core::db::repository::bus_topic_get(&node.db, TEST_INSTANCE_ID, ORG, TOPIC)
        .expect("read topic row")
        .expect("topic row")
        .generation
}

pub fn assignment(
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
pub async fn build_cluster(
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
pub async fn build_cluster_placed(
    partitions: u32,
    acks: Acks,
    replicas: &[&str],
    leader: &str,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    build_cluster_led_by(partitions, acks, replicas, |_| leader.to_string()).await
}

/// `build_cluster_placed` with the epoch-1 leader chosen per partition.
pub async fn build_cluster_led_by(
    partitions: u32,
    acks: Acks,
    replicas: &[&str],
    leader_of: impl Fn(u32) -> String,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    let (nodes, ledger, registry) = build_unplaced_cluster(partitions, acks, replicas.len()).await;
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

/// A 3-node cluster (A/B/C, all `Prod`) with the topic `t` created on A and
/// its row copied to B and C the way the ledger replicates it: one
/// incarnation, the one every placement names. Nothing is placed yet.
pub async fn build_unplaced_cluster(
    partitions: u32,
    acks: Acks,
    replication_factor: usize,
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    build_unplaced_cluster_withholding(partitions, acks, replication_factor, &[]).await
}

/// `build_unplaced_cluster`, but the topic row is not copied to the nodes
/// named in `withhold_from` (the test copies it later).
pub async fn build_unplaced_cluster_withholding(
    partitions: u32,
    acks: Acks,
    replication_factor: usize,
    withhold_from: &[&str],
) -> (Vec<TestNode>, Arc<SharedLedger>, Arc<TransportRegistry>) {
    init_tracing();
    let ledger = SharedLedger::new();
    let registry = TransportRegistry::new();
    let a = build_node(
        "A",
        NodeEnvironment::Dev,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );
    let b = build_node(
        "B",
        NodeEnvironment::Dev,
        Arc::clone(&ledger),
        Arc::clone(&registry),
    );
    let c = build_node(
        "C",
        NodeEnvironment::Dev,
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
                // The bridge scenarios publish with retries across a leader
                // change: the key dedups a retried record, so a duplicate on
                // the wire can only come from the bridge.
                idempotency_key: Some("key".to_string()),
                dedup_window_ms: Some(3_600_000),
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
pub async fn wait_for_hello_handshake(
    nodes: &[TestNode],
    partitions: u32,
    timeout: Duration,
) -> bool {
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

pub async fn wait_until<F: Fn() -> bool>(timeout: Duration, cond: F) -> bool {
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
pub async fn followed_the_first_leader(nodes: &[TestNode], partitions: u32) {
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

pub fn find_node<'a>(nodes: &'a [TestNode], id: &str) -> &'a TestNode {
    nodes.iter().find(|n| n.id == id).expect("node exists")
}

pub async fn publish_text(
    node: &TestNode,
    partition: Option<u32>,
    payload: &str,
) -> Result<tentaflow_core::bus::PublishResult, BusServiceError> {
    node.svc
        .publish_async(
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
pub fn read_all_payloads(node: &TestNode, partition: u32) -> Vec<Vec<u8>> {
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
pub fn committed_group_offset(node: &TestNode, group: &str, partition: u32) -> u64 {
    PartitionProvider::follower_stores(node.svc.as_ref())
        .offsets
        .committed_offset(ORG, group, TOPIC, partition)
        .expect("committed_offset")
}

pub fn log_end_offset(node: &TestNode, partition: u32) -> u64 {
    node.svc
        .local_partition(&ctx(), TOPIC, partition)
        .expect("partition handle")
        .log_end_offset()
}

pub fn high_watermark(node: &TestNode, partition: u32) -> u64 {
    node.svc
        .local_partition(&ctx(), TOPIC, partition)
        .expect("partition handle")
        .high_watermark()
}

pub fn shutdown_all(nodes: &[TestNode]) {
    for n in nodes {
        n.manager.shutdown();
    }
}
