// =============================================================================
// File: bus/replication/manager.rs - ReplicationManager (PLAN-M2 §1b)
// =============================================================================
//
// `ReplicationManager` is the `bus::ReplicationCoordinator` implementor
// (PLAN-M2 §1e): the partition registry, the ALPN_BUS dial/accept
// lifecycle, and the glue that drives `election::PromotionState` from real
// (or, in tests, faked) I/O. Everything this file needs from `leader.rs`
// (agent RL), `follower.rs` (agent RF), and the ledger/assignment stack
// (agent L) is behind a narrow trait defined HERE, not a concrete type -
// none of those files exist yet in this build. Real implementations plug
// in later without this file changing:
//
//   `LeaderHandle` / `LeaderHandleFactory`     -> RL's `leader.rs`
//   `FollowerRunner` / `FollowerRunnerFactory` -> RF's `follower.rs`
//   `AssignmentStore`                          -> agent L (ledger capture,
//                                                  `db/repository.rs` bus_*)
//   `LedgerAdmission`                          -> `FjallLedgerAdmission`
//                                                  below IS the real impl -
//                                                  `SyncLedgerStore::
//                                                  list_outbox_for_operation`
//                                                  (PLAN-M2 §1c) was already
//                                                  a straightforward fit.
//   `ReplAudit`                                -> agent S/L (audit_log rows)
//
// Dial direction (resolved here, since it is not literally spelled out
// anywhere frozen): the LEADER's manager dials every OTHER replica
// (`Transport::open_stream`, matching `IrohMeshManager::connect_bus`'s doc
// - "calls this once per (org, topic, partition, follower) stream it needs
// to establish"); the FOLLOWER side never dials, it only accepts - the
// accept path (`accept_stream`) reads the first frame (`ReplHello`) and
// routes it to that partition's `FollowerRunner`. This is the only
// self-consistent reading of "accept handler ... routes to the right
// partition's follower runner": if the follower dialed instead, an
// accepted connection would belong to the LEADER side, not a follower
// runner. `LeoQuery`/`LeoReply` during an election are the one exception -
// the CANDIDATE dials every other replica directly for those, regardless
// of normal leader/follower roles (K-M2-3).
//
// `LeaderHandle`'s job on `spawn` folds together three of the state
// machine's actions (`SetLeaderEpoch`, `StartFeeders`, and implicitly
// "open the local partition") into one call: opening the local `Partition`
// is an engine concern this file has no business owning (agent E2), so the
// concrete `LeaderHandle` (RL, wave 2) is expected to do it internally
// when `LeaderHandleFactory::spawn` is called with the now-current
// assignment.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::bus::replication::assignment::{PartitionAssignment, SqliteLedgerAssignmentStore};
use crate::bus::replication::commit_forward;
use crate::bus::replication::consume_forward;
use crate::bus::replication::election::{
    self, AbandonReason, LocalRole, LogPosition, PromotionAction, PromotionEvent, PromotionState,
};
use crate::bus::replication::forward::{self, ForwardUnavailable, ForwardedPublishHandler};
use crate::bus::replication::frames::{
    self, CommitForward, CommitForwardReply, ConsumeForward, ConsumeForwardReply, ForwardError,
    ProduceForward, ProduceForwardReply, ReplFrame, ReplHello, ReplHelloAck, ReplLeoQuery,
    ReplLeoReply, ReplReject, TransferForward, TransferForwardReply,
};
use crate::bus::topics::Acks;
use crate::bus::{
    AckOutcome, NodeForwarding, PartitionReplicaInfo, PartitionRole, ReplError, ReplicaLagInfo,
    ReplicaNodeInfo, ReplicationCoordinator, ReplicationSnapshot, UnavailableReason,
};
use crate::mesh::iroh_manager::{IrohMeshEvent, IrohMeshManager};
use crate::sync::ledger::{OperationId, SyncLedgerStore};

/// `(org_id, topic, partition)` - the registry's key everywhere in this
/// file.
///
/// plan-app-platform §1.6 asks for a 4-tuple with `BusInstanceId` leading.
/// Checked against the actual W4 shape instead of widening on the plan's
/// word alone: `ReplicationManager::registry` (below) is a field of ONE
/// `ReplicationManager`, and W4 gives every running TentaBus instance its
/// own manager with its own `registry` - `ReplicationManagerConfig::
/// instance_id`'s doc, `bus/replication/init.rs::init` (one manager per
/// `PartitionProvider::instance_id()`). No structure keyed by
/// `PartitionKey` is ever process-global or shared across two managers -
/// `AssignmentStore`/`LedgerAdmission` are shared (one ledger backs every
/// instance), but every one of their methods already takes `instance_id`
/// as an explicit argument (`AssignmentStore::get`'s own doc), never folds
/// it into a `PartitionKey`. So a 3-tuple is sufficient PROVIDED the one
/// thing that used to route by `PartitionKey` alone - the mesh's single
/// `ALPN_BUS` accept handler, formerly `ReplicationManager::
/// install_accept_handler` - now demuxes by instance FIRST, before any
/// `PartitionKey` lookup: `replication::router` reads the first frame's
/// `instance_id`, resolves the target manager, and only THEN hands the
/// frame to that manager's own `accept_hello`/`answer_leo_query`, which
/// look the rest up by this 3-tuple inside a registry only that one
/// instance's manager owns. `accept_hello`/`answer_leo_query` also recheck
/// the frame's `instance_id` against `self.instance_id` on their own
/// (belt-and-suspenders - the same "nothing may ever mix" reasoning as
/// `BusCallContext`/`check_instance`, §1.7), so a frame that somehow
/// reached the wrong manager without going through the router is still
/// refused, not silently answered from the wrong registry.
///
/// This type would need widening to a 4-tuple the day any of the above
/// stops being true - e.g. a single `ReplicationManager` ever serves more
/// than one instance's partitions in one `registry`, or a caller starts
/// looking a partition up in this registry WITHOUT having first resolved
/// the instance (bypassing `replication::router`).
pub type PartitionKey = (String, String, u32);

/// One side of a replication stream, already split so callers never touch
/// `iroh::endpoint::{SendStream,RecvStream}` directly - real streams
/// (`IrohTransport`) and test duplexes (`tokio::io::split`) both produce
/// this shape.
pub type BusRecv = Box<dyn AsyncRead + Unpin + Send>;
pub type BusSend = Box<dyn AsyncWrite + Unpin + Send>;

/// How often a partition's "not standing: not caught up" warning repeats while
/// the hold-back lasts.
const NOT_IN_SYNC_LOG_EVERY: Duration = Duration::from_secs(60);

/// How long a `transfer_leader` admin call waits for majority admission
/// before giving up. Not pinned by PLAN-M2; chosen generous (an admin
/// action, not the hot path) so a merely-slow outbox drain still succeeds
/// within one call.
const TRANSFER_MAJORITY_TIMEOUT: Duration = Duration::from_millis(5_000);

/// How long a transfer holds new writes to its partition while the target
/// catches up, and so the most it waits for the target; beyond it the
/// transfer is refused with `ReplError::TransferTargetBehind` and the writes
/// resume. A write held at `preflight` waits at most this long as well, and
/// is then refused as retryable (`NotLeader` naming no leader): it never goes
/// through while the transfer is under way.
const TRANSFER_CATCH_UP_MAX: Duration = Duration::from_millis(2_000);

/// How often a leader whose writes are held back asks the other replicas again.
const WRITE_GATE_RETRY: Duration = Duration::from_millis(250);

/// Longest the last flush before a handed-over leader stops waits for the target.
const TRANSFER_GROUPS_FINAL_FLUSH_MAX: Duration = Duration::from_millis(500);

/// Longest a transfer waits for the consumer-group rows to reach its target.
const TRANSFER_GROUPS_FLUSH_MAX: Duration = Duration::from_millis(2_000);

/// How often the catch-up wait looks at the target's acknowledged offset.
const TRANSFER_CATCH_UP_POLL: Duration = Duration::from_millis(5);

/// What `check_transfer` takes for a target that can still catch up within
/// `TRANSFER_CATCH_UP_MAX`: bytes sent to it and not yet acknowledged
/// (`ReplicaProgress::in_flight_bytes`). The leader cannot predict a link's
/// speed; this is a rate any replication link of a cluster sustains with
/// room to spare (about 2 MiB/s over the window).
const TRANSFER_PRECHECK_MAX_IN_FLIGHT_BYTES: u64 = 4 * 1024 * 1024;

/// The most records the target may be behind the leader's log end for
/// `check_transfer` to take it for a target that can catch up. Together with
/// `TRANSFER_PRECHECK_MAX_IN_FLIGHT_BYTES` this is only a hint: the leader
/// knows neither the size of the records not yet sent nor the speed of the
/// link, so the real answer is the catch-up itself.
const TRANSFER_PRECHECK_MAX_RECORD_GAP: u64 = 50_000;

/// How long, after a transfer's row was not admitted in time, the leader
/// keeps reading the row for its fate before it reports the outcome as not
/// known.
const TRANSFER_RESOLVE_MAX: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_millis(5_000)
};

/// How long a forwarded transfer may take in all, as seen by its sender: the
/// catch-up hold, the wait for the row to reach a majority, and the round trip.
const TRANSFER_FORWARD_TIMEOUT: Duration = Duration::from_secs(12);

/// A dry-run transfer check is quick; its sender waits this long.
const TRANSFER_CHECK_TIMEOUT: Duration = Duration::from_secs(4);

/// How long `accept_stream` holds a `ReplHello` for a partition this node's
/// registry does not know yet, waiting for the ledger-materialized
/// assignment row to appear - see `ReplicationManager::await_local_assignment`.
/// Two full `init::ASSIGNMENT_POLL_INTERVAL` ticks plus margin: long enough
/// that a leader's dial never races this node's own materialization poll,
/// short enough that a Hello for a partition nobody ever assigns here still
/// gets a definite answer (and pins the leader's stream for seconds, not
/// indefinitely).
pub const ASSIGNMENT_AWAIT: Duration = Duration::from_millis(2_000);

/// `await_local_assignment`'s own re-read tick, for the case where nothing
/// local bumps `assignments_changed` (the row was materialized by the
/// ledger's own apply path between two poll ticks - exactly the race this
/// exists for).
const ASSIGNMENT_AWAIT_RETRY: Duration = Duration::from_millis(100);

/// One quorum wait's view of the leader handle it waits on, captured with
/// it so `successor_leader` can tell whether a rebuilt handle continues the
/// same log.
struct AckWait {
    handle: Arc<dyn LeaderHandle>,
    epoch: u32,
    leadership: u64,
    truncations: u64,
    /// The replica-set size the handle serves; `required_acks` is
    /// recomputed from it on every wake, since `acks=all` follows the live
    /// ISR.
    replicas: usize,
}

/// How often an `acks=all` wait re-reads the live ISR it must reach: a
/// follower dropped from the ISR mid-wait stops being waited for within
/// this long, instead of timing out a write every remaining replica has.
const ACKS_ALL_ISR_RECHECK: Duration = Duration::from_millis(50);

/// The replica count `acks` asks for under `assignment` - recomputed for
/// every handle a wait moves onto, since a rebuild may have changed the
/// replica set.
/// `acks=all` counts the in-sync replicas the handle serves now
/// (`live_isr`), never fewer than `election::availability_quorum`: a
/// follower dropped from the ISR is not waited for, and at RF ≤ 2 the
/// surviving replica alone completes the write.
///
/// `alone_cleared` is the leader's permission to commit alone at RF 2
/// (`LeaderHandle::alone_cleared`): without it an ISR of one replica does not
/// complete an `acks=all` write.
fn required_acks(acks: Acks, rf: usize, live_isr: usize, alone_cleared: bool) -> u32 {
    match acks {
        Acks::Leader => 1,
        Acks::Quorum => election::min_isr_required(rf) as u32,
        Acks::All if rf == 2 && live_isr <= 1 && !alone_cleared => 2,
        Acks::All => live_isr.max(election::availability_quorum(rf)) as u32,
    }
}

/// `successor_leader`'s re-read tick while a same-node rebuild is between
/// stopping the old leader handle and attaching the new one (the old
/// handle's `stop()` flushes partition meta, measured at 124-302 ms).
const SUCCESSOR_POLL_INTERVAL: Duration = Duration::from_millis(5);

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

// ===== Narrow traits other agents' wave-2 concrete types implement ========

/// Opens one bidi replication stream to `node_id`. The real implementor
/// (`IrohTransport`, below) wraps `IrohMeshManager::connect_bus` + one
/// `open_bi()`; tests use an in-memory duplex fake - this trait is the
/// only thing standing between the two, so nothing else in this file
/// depends on `iroh` types.
#[async_trait::async_trait]
pub trait Transport: Send + Sync {
    async fn open_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError>;

    /// A stream for one `LeoQuery`. Elections of many partitions ask the same
    /// peer at once, and a dead peer's dial is slow: an implementor may let
    /// the queries that overlap share one dial (`DialGate`); the default
    /// opens a plain stream for each.
    async fn open_query_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        self.open_stream(node_id).await
    }

    /// A stream for one forwarded publish (`ProduceForward`). Such streams
    /// are short and frequent, so an implementor may reuse a connection to
    /// the peer; the default opens a plain stream.
    async fn open_forward_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        self.open_stream(node_id).await
    }
}

/// PLAN-M2 §1c's majority-admission proof, abstracted: "liczba wpisów
/// `acknowledged == true` dla targetów z `replicas`". `admitted_by`
/// returns the node ids the ledger's outbox reports as acknowledged for
/// `op_id` - never including the local node itself (the op is local by
/// definition; `election::admitted_by_quorum` adds self back in).
pub trait LedgerAdmission: Send + Sync {
    fn admitted_by(&self, op_id: OperationId) -> Vec<String>;
}

/// Partition assignment read/propose, abstracted over the ledger round
/// trip (K-M2-4: capture -> ledger -> materializer, never a direct write -
/// there is deliberately no local-only write method on this trait). The
/// materialized row reaches this node's registry through READS of this
/// trait, never a callback from `sync/`: `init.rs`'s materialization poll
/// (`list_for_node`) and, for the one caller that cannot afford to wait for
/// that poll's next tick, `ReplicationManager::await_local_assignment`
/// (`get`) on the inbound-Hello path. Both funnel into
/// `ReplicationManager::apply_assignment`, which is the only place local
/// registry state actually changes.
/// Signatures mirror `assignment::SqliteLedgerAssignmentStore`'s inherent
/// methods 1:1 (agent L's real implementation, already landed) so `impl
/// AssignmentStore for SqliteLedgerAssignmentStore` below is a trivial
/// forwarding impl rather than a translation layer.
pub trait AssignmentStore: Send + Sync {
    /// plan-app-platform §7 W4: `instance_id` scopes the lookup - two
    /// TentaBus instances never share a `PartitionKey`, but `manager.rs`'s
    /// own registry key (`(org, topic, partition)`) does not carry it, so
    /// every cold lookup against the store needs it passed in explicitly.
    fn get(
        &self,
        instance_id: &str,
        org: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Option<PartitionAssignment>, ReplError>;
    fn list_for_topic(
        &self,
        instance_id: &str,
        org: &str,
        topic: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError>;
    fn list_for_node(
        &self,
        instance_id: &str,
        node_id: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError>;
    /// How many partitions of the instance each node is the PREFERRED leader
    /// of (position 0 of `replicas`), over every assignment whichever nodes
    /// hold it; a node preferred nowhere is absent. What
    /// `ReplicationCoordinator::leader_counts` reports.
    fn preferred_leader_counts(
        &self,
        instance_id: &str,
    ) -> Result<std::collections::HashMap<String, u32>, ReplError>;
    /// Every assignment of the instance, in a stable order: what the
    /// planning of leaders reads. Defaulted to none for the stores of tests
    /// that never plan.
    fn list_for_instance(&self, instance_id: &str) -> Result<Vec<PartitionAssignment>, ReplError> {
        let _ = instance_id;
        Ok(Vec::new())
    }
    /// Submits `assignment` as a new ledger operation, returning its id for
    /// `LedgerAdmission::admitted_by` polling. Needs no separate instance
    /// parameter - `assignment.instance_id` already carries it.
    fn propose(&self, assignment: PartitionAssignment) -> Result<OperationId, ReplError>;
}

/// What a leader knows of one replica's replication progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicaProgress {
    /// The replica's log end offset as of its last acknowledgement.
    pub leo: u64,
    /// Bytes sent to it and not yet acknowledged.
    pub in_flight_bytes: u64,
}

/// This node's leader-role state for one partition (RL's `leader.rs`,
/// wave 2). `spawn` (on `LeaderHandleFactory`) is expected to have already
/// opened the local `Partition`, stamped `leader_epoch`, and started
/// feeding `replica_streams` before returning - the promotion state
/// machine's `SetLeaderEpoch`/`StartFeeders` actions both collapse into
/// this one call (see module header).
pub trait LeaderHandle: Send + Sync {
    /// Live ISR membership (this node included) - PLAN-M2 §1e/K-M2-2:
    /// `preflight`'s `min_isr` gate and `snapshot()` both read THIS, not
    /// the static `PartitionAssignment.isr` the ledger last materialized,
    /// so a follower dropping out of (or rejoining) the ISR is visible
    /// immediately rather than only after the next ledger round trip.
    fn isr(&self) -> Vec<String>;
    /// At RF 2, whether this leader may commit alone while its follower is
    /// out of the in-sync set (`PartitionLeader::alone_cleared`). `true` for a
    /// handle that does not track it.
    fn alone_cleared(&self) -> bool {
        true
    }
    /// Grants (`true`) or withdraws (`false`) the permission above.
    fn set_alone_cleared(&self, cleared: bool) {
        let _ = cleared;
    }
    /// How many times the in-sync set has shrunk under this leader
    /// (`PartitionLeader::shrink_seq`).
    fn shrink_seq(&self) -> u64 {
        0
    }
    /// The follower `node_id` says it is stopping (`ReplLeoQuery::leaving_epoch`):
    /// takes it out of the in-sync set and grants the permission to commit
    /// alone. `false` for a handle that does not track it.
    fn follower_leaving(&self, node_id: &str) -> bool {
        let _ = node_id;
        false
    }
    /// Grants the permission only if the in-sync set has not shrunk again
    /// since it counted `seq` shrinks: an acknowledgement belongs to the
    /// shrink it answered. `true` when granted.
    fn grant_alone_if_unshrunk(&self, seq: u64) -> bool {
        if self.shrink_seq() != seq {
            return false;
        }
        self.set_alone_cleared(true);
        true
    }
    /// Replicas of this partition currently OUTSIDE the live ISR, each
    /// with a human-readable reason (K-M2-2/PLAN-M2 §1f's
    /// `BusReplicaLagWire` UI surface). `Vec::new()` (the default here) is
    /// the right answer for any `LeaderHandle` with nothing more specific
    /// to report - only the real `GlueLeaderHandle` (backed by
    /// `PartitionLeader`'s own per-follower lag/ack-staleness bookkeeping)
    /// overrides this.
    fn lagging(&self) -> Vec<ReplicaLagInfo> {
        Vec::new()
    }
    fn high_watermark(&self) -> u64;
    fn log_end_offset(&self) -> u64;
    /// How many truncations have discarded records from the local log this
    /// handle leads (`tentaflow_bus::Partition::truncation_count`).
    fn truncation_count(&self) -> u64;
    /// Blocks (up to `timeout`) until `next_offset` is acknowledged by
    /// `required` replicas (this node included).
    fn await_acks(&self, next_offset: u64, required: u32, timeout: Duration) -> AckOutcome;
    /// K-M2-5: records a consumer group's offset commit for `ReplOffsets`
    /// coalescing.
    fn note_offset_commit(&self, group: &str, partition: u32, offset: u64, attempts: u32);
    /// A DLQ record of this partition's `__dlq.<topic>` was retried or
    /// discarded, for `ReplOffsets` coalescing next to the commits.
    fn note_offset_discarded(&self, offset: u64);
    /// A consumer-group row of this partition's topic was written, so every
    /// open replica stream sends the rows again.
    fn note_groups_changed(&self) {}
    /// K-M2-1: truncates `node`'s tail down to `to_offset` (a replica ahead
    /// of the new leader's own `leo` - see `election.rs`'s header).
    fn send_truncate(&self, node: &str, to_offset: u64);
    /// The highest `leader_epoch` a peer has PROVED to be newer than this
    /// leader's own claim, by refusing its outbound `Hello` with
    /// `ReplReject::StaleEpoch { have }` - the mirror of `FollowerRunner::
    /// last_hello_reject` for the leader side, and the signal
    /// `ReplicationManager::check_stale_leadership` steps down on. `None`
    /// (the default) means "no peer ever said so", which is the right
    /// answer for any handle that never dials.
    fn observed_stale_epoch(&self) -> Option<u32> {
        None
    }
    /// How long ago `node_id`, a replica fed by this leader, last
    /// acknowledged; `None` when it never did, and the default for a handle
    /// that does not track it. Feeds `ReplicationManager::node_reachable`.
    fn replica_ack_age(&self, node_id: &str) -> Option<Duration> {
        let _ = node_id;
        None
    }
    /// How far the replica `node_id`, fed by this leader, has acknowledged;
    /// `None` when this leader has no stream to it, and the default for a
    /// handle that does not track it. What a leadership transfer judges the
    /// target's catch-up by.
    fn replica_progress(&self, node_id: &str) -> Option<ReplicaProgress> {
        let _ = node_id;
        None
    }
    /// Stops this leader's own writes at the partition, for a transfer: when
    /// this returns, every append that was in progress has either landed
    /// (and is in `log_end_offset`) or been refused, and none lands after.
    /// `true` when it closed them (and `reopen_writes_after_transfer` may
    /// open them again), `false` for a handle with nothing to close.
    fn close_writes_for_transfer(&self) -> bool {
        false
    }
    /// Sends the consumer-group rows this leader has changed to `node` now
    /// and waits until its stream has (at most `within`). A transfer calls it
    /// with the writes closed: the rows are replicated on a coalescing tick,
    /// and a leader that stops before the tick takes a pause or a resume
    /// with it. Blocking. The default has nothing to send.
    fn flush_groups_to(&self, node: &str, within: Duration) {
        let _ = (node, within);
    }
    /// Opens the writes `close_writes_for_transfer` closed, for a transfer
    /// that was definitely not admitted.
    fn reopen_writes_after_transfer(&self) {}
    /// Whether a majority of the replica set (this leader counted) has
    /// acknowledged recently enough for this leader to still be the live
    /// one. What `answer_leo_query` reports as `leading`: a leader that
    /// stopped hearing its quorum - hung feeders, a partition - must stop
    /// holding candidates off, or it could never be replaced.
    fn holds_quorum_lease(&self) -> bool;
    /// This handle became the one serving its partition: publishes admitted
    /// through it may now land (`Partition::open_leader_writes`). Called
    /// under the registry guard that installs it, and only for that one
    /// handle - a spare spawned for the same term never opens them, so
    /// stopping the serving handle closes them however many spares linger.
    /// `stop()` closes what this opened.
    fn open_writes(&self);
    /// Claims this handle's term on the led partition's log
    /// (`tentaflow_bus::epochs`), so a majority of followers can confirm it
    /// and commit the earlier-term records below it without a record of this
    /// term. Called after `open_writes`, OUTSIDE the registry guard: the
    /// claim is a write to the partition's writer thread, queued behind its
    /// appends, and ends in an fsync.
    fn claim_term(&self);
    /// `Partition::log_epoch` of the led partition.
    fn log_epoch(&self) -> u32;
    /// `Partition::committed_offset` of the led partition.
    fn committed_offset(&self) -> u64;
    fn stop(&self);
}

/// This node's follower-role state for one partition (RF's `follower.rs`,
/// wave 2) - one instance per accepted leader stream.
pub trait FollowerRunner: Send + Sync {
    fn leo(&self) -> u64;
    fn hw(&self) -> u64;
    /// `leader_lease_ms = 3000` watchdog (PLAN §4.3) - `manager.rs` polls
    /// this rather than tracking heartbeat timestamps itself, so the
    /// watchdog stays entirely RF's concern. Also `true` once the stream
    /// itself has died on a transport error: a leader that closed the
    /// connection is not going to refresh anything either, and this flag is
    /// the only thing that makes `check_leases` notice (`GlueFollowerFactory::
    /// spawn`'s exit match says why).
    fn lease_expired(&self) -> bool;
    /// The leader epoch the local log was last written under
    /// (`Partition::log_epoch`, `election::LogPosition::epoch`) - not the
    /// epoch the accepted `Hello` stamped.
    fn log_epoch(&self) -> u32;
    /// `Partition::committed_offset` of the followed partition.
    fn committed(&self) -> u64;
    /// `IrohMeshEvent::PeerDisconnected` accelerator (PLAN-M2 §1b) - a
    /// hint, not a verdict: the real lease timer is still authoritative,
    /// this just lets a runner treat the lease as expired sooner than
    /// 3000 ms when the transport already knows the leader is gone.
    fn mark_leader_disconnected(&self);
    /// How long ago the last frame arrived from the leader of this stream;
    /// `None` when none ever did, and the default for a runner that does not
    /// track it. Feeds `ReplicationManager::node_reachable`.
    fn last_frame_age(&self) -> Option<Duration> {
        None
    }
    /// The live in-sync set the leader of this stream last reported in a
    /// heartbeat; `None` until it did, and the default for a runner that does
    /// not track it. `snapshot` shows it for a partition this node follows.
    fn leader_isr(&self) -> Option<Vec<String>> {
        None
    }
    /// The `ReplReject` reason of the most recent refused `Hello` on this
    /// partition's follower side, if any - the accept path's own record of
    /// WHY the last leader dial-in was turned away (P8 diagnosis aid: the
    /// epoch a NEWER leader advertised in that Hello is the epoch this node
    /// must adopt/fence to, and the reason distinguishes a genuine fencing
    /// from a stale probe). `None` (the default) means "nothing was ever
    /// refused on this entry" - the right answer for any runner that never
    /// rejects.
    fn last_hello_reject(&self) -> Option<ReplReject> {
        None
    }
    fn stop(&self);
}

pub trait LeaderHandleFactory: Send + Sync {
    fn spawn(
        &self,
        assignment: &PartitionAssignment,
        replica_streams: Vec<(String, BusRecv, BusSend)>,
    ) -> Result<Box<dyn LeaderHandle>, ReplError>;
    /// Same contract as `spawn`, but the factory MAY defer stamping the
    /// local `leader_epoch` (an engine writer-thread round trip that
    /// persists meta) until after this call returns - the promotion path
    /// uses it because it runs on the manager's async task while peers are
    /// already waiting out an election, and blocking that task on the
    /// partition's writer mutex can hold an inbound stream's accept or the
    /// materialization poll hostage for the whole round trip. The wire
    /// protocol is unaffected either way: the `ReplHello` a feeder sends
    /// carries the LEADER-side epoch (the `PartitionLeader` field), and a
    /// follower's engine epoch is stamped by its own `Hello` handling
    /// before any `Batch` can arrive. Default: identical to `spawn` (the
    /// synchronous stamp), so every existing implementor and test fake
    /// keeps working unchanged.
    fn spawn_deferred(
        &self,
        assignment: &PartitionAssignment,
        replica_streams: Vec<(String, BusRecv, BusSend)>,
    ) -> Result<Box<dyn LeaderHandle>, ReplError> {
        self.spawn(assignment, replica_streams)
    }
}

pub trait FollowerRunnerFactory: Send + Sync {
    /// `hello` is the SAME `ReplHello` `accept_stream` already read off
    /// `leader_recv` to decide routing (wave-3, agent G2's fix for the
    /// double-Hello-read bug T1 found end-to-end: the leader sends exactly
    /// one `Hello` per stream, so a factory that read another one off
    /// `leader_recv` itself would block forever). An implementor drives
    /// the rest of the stream via `follower::run_follower_stream_with_hello`
    /// rather than `run_follower_stream`.
    fn spawn(
        &self,
        assignment: &PartitionAssignment,
        hello: ReplHello,
        leader_recv: BusRecv,
        leader_send: BusSend,
    ) -> Result<Box<dyn FollowerRunner>, ReplError>;
    /// How long a `Follower` entry that no leader has dialed waits before
    /// `check_leases` treats its lease as expired, counted from when the
    /// entry was left without a runner. Without it a node whose leader died
    /// before dialing it would have no lease to expire and would never
    /// stand for election. It must outlast a LIVE leader's redial - the
    /// runner lease plus the leader's longest reconnect backoff and a
    /// connect attempt - or every restart of a follower would elect over
    /// a healthy leader.
    fn undialed_lease(&self) -> Duration;
    /// How long after this process started a candidate that has not heard from
    /// the partition's leader since, and that no other replica answered, keeps
    /// from standing. A restarted follower's link to a live leader may be slow
    /// to come up - a `LeoQuery` that outlasts its budget looks exactly like a
    /// dead leader, and at RF <= 2 one replica acts alone
    /// (`election::availability_quorum`), so the candidate would depose a
    /// leader that is alive. Until it has heard the leader once, or the grace
    /// has run out, it keeps asking (up to twice the grace while the mesh
    /// vouches for the leader). The default is none.
    fn restart_stand_grace(&self) -> Duration {
        Duration::ZERO
    }
    /// How long a candidate that no replica answered within the `LeoQuery`
    /// budget keeps waiting on the same dial before it treats the silence as a
    /// dead leader (`ReplicationManager::canvass`, pre-vote at RF <= 2 only).
    /// The first budget is short on purpose; a link that is still coming up
    /// needs longer than that to deliver one answer. The default is none.
    fn lone_candidate_probe(&self) -> Duration {
        Duration::ZERO
    }
    /// `T_alone`: how long a replica's peer must be out of reach of the whole
    /// mesh before this node acts without it at RF 2 (`check_alone_rules`,
    /// `canvass`).
    fn alone_after(&self) -> Duration {
        ALONE_AFTER
    }
    /// The leader told this node its in-sync set shrank to itself
    /// (`ReplLeoQuery::isr_shrink_epoch`): the claim that this copy is caught
    /// up with that leader's term ends, so it cannot stand on it.
    fn revoke_caught_up(&self, assignment: &PartitionAssignment, epoch: u32, shrink: u64) {
        let _ = (assignment, epoch, shrink);
    }
    /// Whether, since this process started, this node's copy of the partition
    /// has reached the high watermark a leader reported to it, or this node
    /// has led it. A node that has not may be missing records the leader
    /// acknowledged while it was away - the persisted in-sync set still
    /// names it, because only the leader knows the live one - so it must not
    /// stand: its win would replace the log that holds them. The default
    /// (`true`) is for factories that track nothing.
    fn caught_up_since_start(&self, assignment: &PartitionAssignment) -> bool {
        let _ = assignment;
        true
    }
    /// This node leads `assignment`'s partition now, or handed it to a replica
    /// that held the same log: its log is the authoritative one, whatever it
    /// has followed since the process started.
    fn note_led(&self, assignment: &PartitionAssignment) {
        let _ = assignment;
    }
    /// The partition left this node's registry: what it had earned for it
    /// ends there.
    fn forget_caught_up(&self, assignment: &PartitionAssignment) {
        let _ = assignment;
    }
    /// This node's own log for the assignment's partition, read from the
    /// local partition. An entry with no runner answers a `LeoQuery` and
    /// stands for election with it, never with zeros: a candidate that took
    /// its own log for empty would truncate every replica ahead of it to
    /// nothing. Blocking (it may open the partition); the manager calls it
    /// on the blocking pool.
    fn local_log_position(
        &self,
        assignment: &PartitionAssignment,
    ) -> Result<LogPosition, ReplError>;
    /// The lease the runners this factory spawns apply
    /// (`FollowerRunner::lease_expired`). A leader that has not held its
    /// quorum lease for this long steps down (`check_quorum_leases`).
    fn leader_lease(&self) -> Duration;
    /// Cuts the local log of `assignment`'s partition back to its committed
    /// offset (a leader-authority truncate keeping its own log epoch) and
    /// returns what is left. What is left is on a majority, so it is a
    /// prefix of every later term's chain. Blocking; called on the blocking
    /// pool.
    fn cut_to_committed(&self, assignment: &PartitionAssignment) -> Result<LogPosition, ReplError>;
    /// Raises the local partition's recognized leader epoch to `epoch`
    /// (never lowers it) and returns the epoch it recognizes afterwards -
    /// higher than `epoch` when a newer term was already recognized. A write
    /// this node admitted as leader of an older term is refused from then
    /// on (`Partition::append_batch_as_leader`), and so is every `Hello` and
    /// replicated append of one (`follower::run_follower_stream_with_hello`).
    /// Durable (partition meta), which is what makes it a promise
    /// (`ReplLeoQuery::candidate_epoch`). Blocking; called on the blocking
    /// pool.
    fn fence_to_epoch(
        &self,
        assignment: &PartitionAssignment,
        epoch: u32,
    ) -> Result<u32, ReplError>;
    /// The widest random delay before this node stands for a partition -
    /// drawn afresh when its lease expires and after it loses to a newer
    /// promise (`PartitionEntry::stand_after`). Small against the lease: it
    /// only has to break ties between replicas whose leases ran out
    /// together.
    fn election_stagger(&self) -> Duration;
}

/// What a request for a promise came to (`ReplicationManager::promise_term`).
enum Promise {
    /// Promised: the epoch the partition recognizes now, at least the one
    /// asked for.
    Made(u32),
    /// Refused: this node already promised that epoch to another candidate.
    Declined,
    /// Not asked for: a leader's stream to this node is live, or the entry
    /// has moved on from the row the candidacy stood on, which makes a
    /// candidacy of this node moot (`ReplicationManager::promise_term`).
    LeaderLive,
    /// The partition could not record it.
    Failed,
}

/// Audit hooks (PLAN §8.2: `bus.leader.failover`, `bus.leader.transfer`,
/// `bus.replica.evicted_env_change`). Real implementation (agent S/L)
/// writes `repository::log_audit` rows; kept as a trait so this file never
/// depends on `db::repository` directly.
pub trait ReplAudit: Send + Sync {
    /// `reason` is the `bus.leader.failover` audit contract's trailing
    /// `reason=<token>` field (`dispatch/bus.rs`'s `BUS_FAILOVER_AUDIT_
    /// ACTION` doc, agent P) - added here (M2 wave 2, agent G) rather than
    /// hardcoded by the implementor, since this file is the only caller
    /// that knows WHY a promotion happened; today that is always
    /// `"lease_expired"` (`execute_promotion_actions`'s only trigger is
    /// `run_election`, itself only ever driven by `PromotionEvent::
    /// LeaseExpired` - no other promotion trigger exists in this build).
    #[allow(clippy::too_many_arguments)]
    fn failover(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        from_node: Option<&str>,
        to_node: &str,
        from_epoch: u32,
        to_epoch: u32,
        duration_ms: u64,
        reason: &str,
    );
    fn transfer(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        from_node: &str,
        to_node: &str,
        epoch: u32,
    );
    fn evicted(&self, node_id: &str, reason: &str, count: u32);
    /// A stepped-down leader cut `discarded` records off its log: records it
    /// held above the committed offset, which no majority had. Some were
    /// acknowledged to producers (`acks=leader`). The default records nothing.
    fn tail_discarded(&self, org: &str, topic: &str, partition: u32, discarded: u64, new_leo: u64) {
        let _ = (org, topic, partition, discarded, new_leo);
    }
    /// A leader at RF 2 has refused to commit alone for `refused_s` seconds
    /// although its follower is reachable on the mesh: the stream between
    /// them is down and stays down. The default records nothing.
    fn alone_refused(&self, org: &str, topic: &str, partition: u32, peer: &str, refused_s: u64) {
        let _ = (org, topic, partition, peer, refused_s);
    }
}

// ===== Registry entry =======================================================

struct PartitionEntry {
    assignment: PartitionAssignment,
    role: LocalRole,
    /// `Arc`, not `Box`: `await_acks` clones the handle out of the registry
    /// and blocks on the clone, so no DashMap shard guard is held for a
    /// publish's whole quorum wait (see `ReplicationCoordinator::await_acks`
    /// below).
    leader: Option<Arc<dyn LeaderHandle>>,
    follower: Option<Box<dyn FollowerRunner>>,
    /// When `follower` was last left empty (entry created, rebuilt, fenced,
    /// stepped down, runner replaced). A `Follower` entry without a runner
    /// has no lease of its own; `check_leases` counts one from here.
    unfollowed_since: Instant,
    /// Set when this node stepped down from a leadership a peer proved
    /// stale (`check_stale_leadership`): its log may end in a tail no
    /// majority ever held, written under a term that is over. Cleared once
    /// that tail is dealt with: cut back to the committed offset
    /// (`cut_stepped_down_log`, retried every lease tick) - or, when a newer
    /// leader's `Hello` got here first, left to that leader, whose
    /// handshake reconciles by the epochs the records were written in
    /// (`Partition::log_epoch`), dropped stream or not. Cutting under a live
    /// stream instead would drop records that leader already counted.
    /// Until cleared the entry neither stands nor may win anyone else's
    /// election (`ReplLeoReply::ineligible`).
    unreconciled: bool,
    /// The step-down cut of this entry's log is running
    /// (`cut_stepped_down_log`); every `Hello` is refused meanwhile
    /// (`ReplReject::Reconciling`).
    cutting: bool,
    /// A leader's `Hello` was accepted on this entry since this process
    /// started: the node has proof the partition's leader can be reached.
    /// Without it a candidacy no other replica answered stays within
    /// `FollowerRunnerFactory::restart_stand_grace`.
    leader_heard: bool,
    /// When `check_leases` last said that this node's election is held back
    /// because it cannot show it holds what the leader acknowledged; it says
    /// it again after `NOT_IN_SYNC_LOG_EVERY` while the hold-back lasts.
    not_in_sync_logged_at: Option<Instant>,
    /// Whether `run_election` already warned that the local log could not
    /// be read; cleared by the next successful read.
    log_read_warned: bool,
    /// Since when this entry's leader handle has not held its quorum lease
    /// (`LeaderHandle::holds_quorum_lease`); `None` while it holds it.
    quorum_lost_since: Option<Instant>,
    /// This node gave up leading this partition at this epoch
    /// (`check_quorum_leases`). A ledger row naming this node leader at that
    /// epoch or earlier makes it a follower, not a leader again - otherwise
    /// the next poll would restore exactly the leadership it just left.
    abdicated_epoch: Option<u32>,
    /// The newest term this node's partition was promised to: its own
    /// candidacy (`run_election`'s self-fence), another candidate's
    /// (`answer_leo_query`), or one a replier reported
    /// (`AbandonReason::NewerTerm`). A `Hello` of an earlier term is refused
    /// before it can displace anything here, a promotion below it yields,
    /// and this node's next candidacy stands above it unless it is its own
    /// (`election::candidacy_epoch`). In memory only - the durable promise
    /// is the partition's recognized epoch, which the follower stream checks
    /// on every `Hello` and every append; after a restart a candidacy below
    /// it learns it from its own refused self-fence.
    promised_epoch: u32,
    /// Who `promised_epoch` was promised to, when this node knows (Raft's
    /// `votedFor`): a second candidate asking for the same epoch is refused,
    /// and so is a `Hello` of that epoch from any other leader. Epochs are
    /// unique per node already (`election::epoch_for`); this holds even
    /// against rows that disagree on slots. In memory only.
    promised_to: Option<String>,
    /// Not before this instant may this node stand for the partition: a
    /// randomized delay drawn when its lease first expires and again after
    /// losing to a newer promise, so replicas whose leases ran out together
    /// do not outbid each other on every tick
    /// (`FollowerRunnerFactory::election_stagger`).
    stand_after: Option<Instant>,
    promotion: PromotionState,
    /// Identifies one unbroken stretch of this node's leadership of the
    /// partition: drawn fresh from `ReplicationManager::next_leadership`
    /// when the entry is created and every time its role leaves `Leader`,
    /// never while it stays `Leader` across a handle rebuild. A quorum wait
    /// may move onto a rebuilt handle only while this value is unchanged
    /// (`successor_leader`): once the role has left `Leader`, another
    /// node's authority may have cut this node's log below the offset
    /// being waited on.
    leadership: u64,
}

/// Whether `hello` leads the topic incarnation `held` belongs to. A leader
/// built before incarnations sends none (`ReplHello::topic_generation` is
/// `None`): unknown, so it is judged by epoch alone as that build was.
fn incarnation_matches(hello: &ReplHello, held: &PartitionAssignment) -> bool {
    hello
        .topic_generation
        .is_none_or(|theirs| theirs == held.topic_generation)
}

/// The ledger materializer's admission order for leadership claims
/// (`core_materializer::apply_bus_partition_assignment`): a higher epoch
/// wins, and at an equal epoch the lexicographically lower leader node id
/// wins. An empty `current` leader - a node that stepped down without
/// learning its successor (`check_stale_leadership`) - is outranked by every
/// named leader of the same epoch.
fn claim_outranks(epoch: u32, leader: &str, current: &PartitionAssignment) -> bool {
    epoch > current.leader_epoch
        || (epoch == current.leader_epoch
            && (current.leader_node_id.is_empty() || leader < current.leader_node_id.as_str()))
}

/// `claim_outranks`' complement for a claim that is neither newer nor the
/// same one - the one kind `apply_assignment` and `accept_hello` refuse.
fn claim_superseded(epoch: u32, leader: &str, current: &PartitionAssignment) -> bool {
    let same = epoch == current.leader_epoch && leader == current.leader_node_id;
    !same && !claim_outranks(epoch, leader, current)
}

/// `claim_superseded` for a whole ledger row: the topic incarnation decides
/// first (`PartitionAssignment::topic_generation` - a re-created topic
/// restarts at epoch 1), the claim order only within one incarnation.
fn assignment_superseded(incoming: &PartitionAssignment, current: &PartitionAssignment) -> bool {
    match incoming.topic_generation.cmp(&current.topic_generation) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => {
            claim_superseded(incoming.leader_epoch, &incoming.leader_node_id, current)
        }
    }
}

/// Whether two ledger rows describe the same follower term: a runner
/// attached under one keeps serving the other.
fn same_follower_term(incoming: &PartitionAssignment, current: &PartitionAssignment) -> bool {
    incoming.topic_generation == current.topic_generation
        && incoming.leader_epoch == current.leader_epoch
        && incoming.leader_node_id == current.leader_node_id
        && incoming.replicas == current.replicas
}

/// Whether this node's promise (`PartitionEntry::promised_epoch`) forbids
/// following `hello`: a leader of an earlier term, or of the promised term
/// itself when it was promised to someone else.
fn promise_refuses(entry: &PartitionEntry, hello: &ReplHello) -> bool {
    hello.leader_epoch < entry.promised_epoch
        || (hello.leader_epoch == entry.promised_epoch
            && entry
                .promised_to
                .as_deref()
                .is_some_and(|to| to != hello.leader_node_id))
}

/// How many elections past this node's ledger row (or the newest term it
/// promised) an inbound `Hello` may claim and still be adopted. A promotion
/// reaches the ledger through majority admission before its leader dials,
/// so a live leader is at most a term or two ahead of a lagging follower's
/// row; a larger gap is a claim nobody admitted, and adopting it would pin
/// the entry above every real row. One election moves the epoch by up to
/// `election::EPOCH_SLOTS` (`election::epoch_for`), so the cap in epochs is
/// this times that.
const MAX_HELLO_TERM_LEAD: u32 = 2;

/// Why a candidate that just heard `reply` must not stand, if it must not.
/// `own_epoch` is the leader epoch of the candidate's own assignment view.
///
/// - A peer at a newer epoch proves that view stale: a newer row exists and
///   simply has not reached this node yet, and electing over it would only
///   produce a claim the ledger refuses.
/// - A peer that answers as the leader at this node's epoch (or later) is
///   the leader alive - silence on this node's follower stream means its
///   dial has not landed yet (a restart, a reconnect backoff), not that it
///   is gone. On a caught-up partition the tie-break would otherwise hand
///   leadership to whichever lower-id follower restarted.
/// - A peer whose follower stream is live and within its lease proves the
///   same from the other side, where the leader itself cannot say so (it
///   lost its quorum lease while this node was down, RF=2) or cannot be
///   reached from here (an isolated follower).
fn election_deferral(reply: &ReplLeoReply, own_epoch: u32) -> Option<&'static str> {
    if reply.leader_epoch > own_epoch {
        Some("a peer answered at a newer epoch; this node's assignment view is stale")
    } else if reply.leading && reply.leader_epoch >= own_epoch {
        Some("a peer answered as the live leader of this epoch")
    } else if reply.leader_alive && reply.leader_epoch >= own_epoch {
        Some("a peer still follows a live leader of this epoch")
    } else {
        None
    }
}

/// Pause before a `LeoQuery` that failed at once (connection refused, stream
/// reset) is asked again while the pre-vote's patience lasts.
const LEO_RETRY_BACKOFF: Duration = Duration::from_millis(250);

/// Elections running at once. The partitions of a dead leader all stand
/// together; the rest wait for a slot instead of piling onto the peers.
const MAX_CONCURRENT_ELECTIONS: usize = 16;

/// How recent a sign of life from a leader must be to extend the restart
/// grace.
const LEADER_EVIDENCE_FRESH: Duration = Duration::from_secs(15);

/// When the process came up, as far as replication can tell: the first
/// manager built in it. Under test every manager is its own process.
fn process_started_at() -> Instant {
    #[cfg(test)]
    {
        Instant::now()
    }
    #[cfg(not(test))]
    {
        static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *STARTED.get_or_init(Instant::now)
    }
}

/// Clears an election's mark in `ReplicationManager::elections` however its
/// task ends.
struct ElectionGuard {
    elections: Arc<dashmap::DashSet<PartitionKey>>,
    key: PartitionKey,
}

impl Drop for ElectionGuard {
    fn drop(&mut self) {
        self.elections.remove(&self.key);
    }
}

/// The restart grace: closed once `grace` has run out, unless there is
/// evidence the leader is alive, which keeps it open until `2 * grace`.
fn restart_grace_open(since_start: Duration, grace: Duration, leader_alive: bool) -> bool {
    since_start < grace || (leader_alive && since_start < grace * 2)
}

// ===== ReplicationManager ===================================================

pub struct ReplicationManagerConfig {
    /// plan-app-platform §1.6/§7 W4/W5: which TentaBus instance this
    /// manager serves (from `PartitionProvider::instance_id()`) - ONE
    /// manager per running instance (`init::init` builds exactly one),
    /// never shared. Two roles: (1) `PartitionKey`'s own doc explains why
    /// this manager's `registry` needs no instance component of its own -
    /// this field IS that component, held once per manager instead of once
    /// per entry; (2) the manager's own source of truth for every
    /// `AssignmentStore` call it makes without an existing
    /// `PartitionAssignment` (or `assignment.instance_id`) at hand. W5 adds
    /// a third: `accept_hello`/`answer_leo_query` compare an inbound
    /// frame's own `instance_id` against this field before touching
    /// `registry` at all, so a frame that reaches this manager despite
    /// naming a different instance (a `replication::router` bug, or a
    /// direct test call) is refused instead of answered from the wrong
    /// registry.
    pub instance_id: String,
    pub local_node_id: String,
    pub local_env: NodeEnvironment,
    pub transport: Arc<dyn Transport>,
    pub ledger: Arc<dyn LedgerAdmission>,
    pub assignments: Arc<dyn AssignmentStore>,
    pub leader_factory: Arc<dyn LeaderHandleFactory>,
    pub follower_factory: Arc<dyn FollowerRunnerFactory>,
    pub audit: Arc<dyn ReplAudit>,
    /// K-M2-3 default is `election::LEO_QUERY_TIMEOUT` (300 ms); overridable
    /// so tests are not forced to wait the real budget.
    pub leo_query_timeout: Duration,
    /// Default `election::MAJORITY_AWAIT_TIMEOUT` (1.5 s); see above.
    pub majority_await_timeout: Duration,
}

pub struct ReplicationManager {
    /// See `ReplicationManagerConfig::instance_id`'s doc.
    instance_id: String,
    local_node_id: String,
    local_env: NodeEnvironment,
    registry: DashMap<PartitionKey, PartitionEntry>,
    /// `updated_at_ms` of the row this node last proposed for each partition
    /// it stood for: the identity of its own candidacy in the ledger, which
    /// tells a row that is its own earlier attempt from one another op
    /// minted for the same term (a manual transfer).
    own_proposals: DashMap<PartitionKey, i64>,
    /// When the first manager of this process was built, i.e. when the
    /// process came up (`FollowerRunnerFactory::restart_stand_grace`); a
    /// manager rebuilt on a reconfiguration does not restart the grace.
    started_at: Instant,
    /// Partitions with an election running, started by `check_leases` and
    /// cleared by `ElectionGuard`.
    elections: Arc<dashmap::DashSet<PartitionKey>>,
    /// Partitions whose step-down from a stale leadership is running in a task.
    stepping_down: Arc<dashmap::DashSet<PartitionKey>>,
    election_slots: Arc<tokio::sync::Semaphore>,
    transport: Arc<dyn Transport>,
    ledger: Arc<dyn LedgerAdmission>,
    assignments: Arc<dyn AssignmentStore>,
    leader_factory: Arc<dyn LeaderHandleFactory>,
    follower_factory: Arc<dyn FollowerRunnerFactory>,
    audit: Arc<dyn ReplAudit>,
    leo_query_timeout: Duration,
    majority_await_timeout: Duration,
    /// M2 wave 2 (agent G, `init.rs`): every background task `replication::
    /// init` spawns against this manager (lease-check loop, mesh-event
    /// forwarding, ledger-materialization poll) watches this token rather
    /// than owning its own - `shutdown()` cancels it once, and every task
    /// (regardless of which one spawned it or in what order) observes the
    /// cancellation on its next `select!` iteration. Also cheaply cloned
    /// out via `shutdown_token()` for a caller (`init.rs`) that wants to
    /// race its own loop against the same signal without reaching into
    /// this struct's private fields.
    shutdown: CancellationToken,
    /// Bumped by `apply_assignment` on every call that actually changed the
    /// registry. `await_local_assignment` waits on this so a Hello parked on
    /// a not-yet-applied assignment is admitted the instant `init.rs`'s poll
    /// loop (or a local `create_topic`) applies it, rather than up to
    /// `ASSIGNMENT_AWAIT_RETRY` later.
    assignments_changed: watch::Sender<()>,
    /// M2 (PLAN §8.4): running total of times a partition's ISR membership
    /// shrank, across every partition this manager touches - feeds
    /// `tentaflow_bus_isr_shrink_total`. Bumped from `evict_node_from_
    /// replica_sets` (a node dropped entirely) and `reassign` (an admin
    /// replica-set change that narrows the ISR): those are the only two
    /// places this manager itself removes a member from an assignment's
    /// `isr` (as opposed to a `LeaderHandle`'s own live-ISR bookkeeping,
    /// which this registry does not own and has no single choke point to
    /// observe from here). A follower dropping out of the LIVE ISR without
    /// ever being evicted or reassigned out (e.g. falling behind on lag) is
    /// therefore not counted - an honest undercount rather than a
    /// fabricated precise one.
    isr_shrink_total: AtomicU64,
    /// Source of `PartitionEntry::leadership` values; monotonic, so a
    /// removed-and-recreated entry never reuses one.
    leadership_seq: AtomicU64,
    /// Serializes this node's replica-set changes (`reassign`,
    /// `evict_node_from_replica_sets`, `transfer_leader`): each one reads
    /// the row the previous one proposed (`current_row`), so two changes
    /// made here never start from the same row and hand one slot to two
    /// nodes.
    reconfiguring: parking_lot::Mutex<()>,
    /// Runtime the forwarding round trips are spawned onto: `forward_publish`
    /// is called from blocking threads, never from a worker. `None` when the
    /// manager was built outside a runtime, which turns forwarding off.
    runtime: Option<tokio::runtime::Handle>,
    /// The leader's half of forwarding (`set_forward_handler`). Weak: the
    /// handler is the `BusService`, which holds this manager back, and a
    /// strong reference here would keep a disabled engine alive.
    forward_handler: parking_lot::RwLock<Option<Weak<dyn ForwardedPublishHandler>>>,
    /// What this node knows about each peer's liveness (`PeerLiveness`).
    peers: DashMap<String, PeerLiveness>,
    /// Per RF 2 partition this node leads whose follower left the in-sync set:
    /// how long it has refused to commit alone, and its `IsrShrink` notice.
    alone: DashMap<PartitionKey, AloneState>,
    /// Partitions (with the peer asked) a liveness probe is on its way for
    /// (`probe_silent_peers`).
    probing: dashmap::DashSet<String>,
    /// Per RF 2 partition: the unbroken run of probe refusals, if any.
    /// Dropped by any sign the peer's bus serves, and by any mesh connect or
    /// disconnect of the peer (`forget_refusals`).
    refusals: DashMap<PartitionKey, Refusal>,
    /// The `BUS_FEATURE_*` bits of the peers: from the `Hello` of a leader
    /// that dialed this node, or from a probe (`probe_features`).
    peer_features: Arc<DashMap<String, u32>>,
    /// Peers that answered a capability probe without the forwarding
    /// features (or as no member of the instance), and when: not asked again
    /// for `PROBE_MISS_TTL`.
    probe_misses: DashMap<String, (Instant, NodeForwarding)>,
    /// The synchronous twin of `assignments_changed`, for the blocking
    /// callers of `wait_for_assignment_change`.
    assignment_changes: AssignmentChanges,
    /// Partitions whose writes a leadership transfer holds while the target
    /// catches up (`transfer_leader_here`); `preflight` waits on it.
    transfer_holds: TransferHolds,
    /// This manager as an `Arc`, for the blocking work an inbound request
    /// spawns (`accept_transfer_forward`).
    me: Weak<ReplicationManager>,
}

/// The partitions a leadership transfer currently holds writes for. The hold
/// is what makes a write wait in `preflight`; the guarantee that none lands
/// is the closing of the writes at the leader handle, which a write already
/// past `preflight` meets too.
struct TransferHolds {
    held: parking_lot::Mutex<HashSet<PartitionKey>>,
    released: parking_lot::Condvar,
    /// `held.len()`, readable without the lock: every write passes through
    /// `wait_released`, and no transfer is under way almost always.
    active: std::sync::atomic::AtomicUsize,
}

impl TransferHolds {
    fn new() -> Self {
        Self {
            held: parking_lot::Mutex::new(HashSet::new()),
            released: parking_lot::Condvar::new(),
            active: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Holds writes to `key` until the guard drops.
    fn hold(&self, key: &PartitionKey) -> TransferHold<'_> {
        let mut held = self.held.lock();
        if held.insert(key.clone()) {
            self.active.store(held.len(), Ordering::Release);
        }
        TransferHold {
            holds: self,
            key: key.clone(),
        }
    }

    /// Waits until `key` is not held, at most `max`; `false` when it still is.
    fn wait_released(&self, key: &PartitionKey, max: Duration) -> bool {
        if self.active.load(Ordering::Acquire) == 0 {
            return true;
        }
        let mut held = self.held.lock();
        if !held.contains(key) {
            return true;
        }
        let deadline = Instant::now() + max;
        while held.contains(key) {
            if self.released.wait_until(&mut held, deadline).timed_out() {
                return !held.contains(key);
            }
        }
        true
    }
}

struct TransferHold<'a> {
    holds: &'a TransferHolds,
    key: PartitionKey,
}

impl Drop for TransferHold<'_> {
    fn drop(&mut self) {
        let mut held = self.holds.held.lock();
        held.remove(&self.key);
        self.holds.active.store(held.len(), Ordering::Release);
        drop(held);
        self.holds.released.notify_all();
    }
}

/// Opens the writes a transfer closed unless it is told the move may have
/// been admitted.
struct ReopenWritesUnlessProposed<'a> {
    handle: &'a Arc<dyn LeaderHandle>,
    armed: bool,
}

impl Drop for ReopenWritesUnlessProposed<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.handle.reopen_writes_after_transfer();
        }
    }
}

/// What a leader at RF 2 keeps while its follower is out of the in-sync set
/// and it may not yet commit alone (`ReplicationManager::check_alone_rules`).
#[derive(Default)]
struct AloneState {
    /// Since when the leader has been refusing.
    refusing_since: Option<Instant>,
    /// The last `IsrShrink` notice sent.
    notice_at: Option<Instant>,
    /// A notice is on its way.
    notice_in_flight: Arc<std::sync::atomic::AtomicBool>,
    /// The last time the refusal was reported as an error.
    reported_at: Option<Instant>,
}

/// What the mesh and the replication streams have told this node about one
/// peer.
#[derive(Default)]
struct PeerLiveness {
    /// The last mesh connection event for the peer: `Some(true)` after
    /// `PeerConnected`, `Some(false)` after `PeerDisconnected`, `None` while
    /// the mesh has said nothing.
    mesh_up: Option<bool>,
    /// The last mesh event or heartbeat from the peer.
    last_signal: Option<Instant>,
    /// When the peer last answered a `LeoQuery` as the live leader.
    leading_reply_at: Option<Instant>,
    /// When the mesh last reported the connection lost. With `last_signal` it
    /// dates the stretch the peer has been out of reach (`peer_unreachable_for`).
    down_since: Option<Instant>,
}

/// What probes of one RF 2 partition have shown about the peer's bus
/// (`ReplicationManager::note_probe_answer`): it does not serve the partition
/// (this node leads it), or does not lead it (the peer is its leader).
struct Refusal {
    peer: String,
    peer_leads: bool,
    /// The first of an unbroken run of refusals.
    since: Instant,
    /// The latest refusal.
    confirmed: Instant,
}

/// How recent the latest refusal must be for the run to count: probes go out
/// every tick while a peer is silent, so a run that is not being renewed is
/// over (the peer's bus came back, or the path is down and proves nothing).
const REFUSAL_FRESH: Duration = Duration::from_secs(4);

/// How long `announce_leaving` waits before it asks a leader again that has
/// not acknowledged the notice (typically one that has not applied its row yet).
const LEAVING_RETRY: Duration = Duration::from_millis(150);

/// How many times a leader that answers at the notice's own epoch is asked
/// again: it may hold the row and not yet the handle that serves it, or be an
/// older build that never acknowledges.
const LEAVING_SAME_EPOCH_RETRIES: u32 = 4;

/// How recent a frame from a peer must be for the peer to count as reachable
/// when the mesh does not vouch for it (it reported the peer gone, or said
/// nothing): a few heartbeat periods, beyond the lease after which a silent
/// leader is replaced.
const PEER_FRAME_FRESH: Duration = Duration::from_secs(5);

/// How recent the last sign of life must be for a peer the mesh holds a
/// connection to. A connection can outlive its peer (a half-open path), and
/// the node's mesh heartbeat runs every 500 ms, so this much silence is a
/// peer that is not answering whatever the connection table says.
const MESH_SIGNAL_FRESH: Duration = Duration::from_secs(15);

/// How long the mesh heartbeat of a peer may be missing before the peer is
/// probed over the query channel (four heartbeat periods).
const HEARTBEAT_STALE: Duration = Duration::from_secs(2);

/// `T_alone`: at RF 2, how long the peer must have been out of reach of the
/// whole mesh before a replica acts without it: a leader commits alone, a
/// follower stands. Out of reach means no connection, or a connection that
/// carries no heartbeat and answers no probe; the clock runs from the last
/// sign of life and restarts at any reconnect, heartbeat or answered probe.
/// A killed process leaves its connection standing for the transport's idle
/// timeout, so the silence of its heartbeat is what dates it, and a failover
/// costs this on top of the election; a flap shorter than it moves nobody.
pub(crate) const ALONE_AFTER: Duration = Duration::from_secs(5);

/// How often a leader that cannot yet commit alone repeats its `IsrShrink`
/// notice to the follower.
const SHRINK_NOTICE_EVERY: Duration = Duration::from_secs(1);

/// How long a leader refuses to commit alone while its peer stays reachable
/// on the mesh before that is reported as an error and audited: the stream
/// between them is down and does not come back.
const ALONE_REFUSED_REPORT_AFTER: Duration = Duration::from_secs(30);

/// How long dialing and opening a stream for a forwarded publish may take:
/// beyond it nothing was sent and the leader is as good as unreachable.
const FORWARD_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the wait for a forwarded publish's reply checks that its leader
/// is still the one asked.
const FORWARD_POLL: Duration = Duration::from_millis(100);

/// A counter bumped on every assignment or role change, with a condition
/// variable for blocking waiters.
struct AssignmentChanges {
    generation: parking_lot::Mutex<u64>,
    changed: parking_lot::Condvar,
}

impl AssignmentChanges {
    fn new() -> Self {
        Self {
            generation: parking_lot::Mutex::new(0),
            changed: parking_lot::Condvar::new(),
        }
    }

    fn bump(&self) {
        *self.generation.lock() += 1;
        self.changed.notify_all();
    }

    fn generation(&self) -> u64 {
        *self.generation.lock()
    }

    fn wait_after(&self, seen: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut generation = self.generation.lock();
        while *generation == seen {
            if self
                .changed
                .wait_until(&mut generation, deadline)
                .timed_out()
            {
                return *generation != seen;
            }
        }
        true
    }
}

fn slots_exhausted(key: &PartitionKey) -> ReplError {
    ReplError::Internal(format!(
        "{}/{}/{}: every one of the {} epoch slots of this topic incarnation is taken; \
         recreate the topic to place it on new nodes",
        key.0,
        key.1,
        key.2,
        election::EPOCH_SLOTS
    ))
}

fn reject_ack(environment: NodeEnvironment, reject: ReplReject) -> ReplHelloAck {
    ReplHelloAck {
        accepted: false,
        follower_leo: 0,
        follower_hw: 0,
        follower_epoch: 0,
        environment,
        reject: Some(reject),
        follower_log_epoch: None,
        follower_committed: None,
        bus_features: frames::LOCAL_BUS_FEATURES,
    }
}

impl ReplicationManager {
    pub fn new(config: ReplicationManagerConfig) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            instance_id: config.instance_id,
            local_node_id: config.local_node_id,
            local_env: config.local_env,
            registry: DashMap::new(),
            transport: config.transport,
            ledger: config.ledger,
            assignments: config.assignments,
            leader_factory: config.leader_factory,
            follower_factory: config.follower_factory,
            audit: config.audit,
            leo_query_timeout: config.leo_query_timeout,
            own_proposals: DashMap::new(),
            started_at: process_started_at(),
            elections: Arc::new(dashmap::DashSet::new()),
            stepping_down: Arc::new(dashmap::DashSet::new()),
            election_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_ELECTIONS)),
            majority_await_timeout: config.majority_await_timeout,
            shutdown: CancellationToken::new(),
            assignments_changed: watch::channel(()).0,
            isr_shrink_total: AtomicU64::new(0),
            leadership_seq: AtomicU64::new(0),
            reconfiguring: parking_lot::Mutex::new(()),
            runtime: tokio::runtime::Handle::try_current().ok(),
            forward_handler: parking_lot::RwLock::new(None),
            peers: DashMap::new(),
            alone: DashMap::new(),
            probing: dashmap::DashSet::new(),
            refusals: DashMap::new(),
            peer_features: Arc::new(DashMap::new()),
            probe_misses: DashMap::new(),
            assignment_changes: AssignmentChanges::new(),
            transfer_holds: TransferHolds::new(),
            me: me.clone(),
        })
    }

    /// Installs the leader's half of forwarding: what runs a `ProduceForward`
    /// this node accepts. Until it is set, or once the handler is gone, such
    /// a request is refused.
    pub fn set_forward_handler(&self, handler: Weak<dyn ForwardedPublishHandler>) {
        *self.forward_handler.write() = Some(handler);
    }

    /// Wakes everything waiting for an assignment or role change.
    fn notify_assignments_changed(&self) {
        self.assignments_changed.send_replace(());
        self.assignment_changes.bump();
    }

    fn next_leadership(&self) -> u64 {
        self.leadership_seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn local_node_id(&self) -> &str {
        &self.local_node_id
    }

    /// Which TentaBus instance this manager serves - `replication::router`'s
    /// `MANAGERS` key and `replication::stop`'s `router::unregister` both
    /// need it back out of an `Arc<ReplicationManager>` alone.
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Cloneable cancellation signal for `init.rs`'s background tasks
    /// (lease-check loop, mesh-event forwarding, ledger-materialization
    /// poll) - see `shutdown`'s own field doc.
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// `replication::stop`'s implementation: cancels every background task
    /// watching `shutdown_token()` and stops every partition this node
    /// currently leads or follows (each `LeaderHandle`/`FollowerRunner`'s
    /// own `stop()` - the glue's concrete impls, agent G - both abort
    /// their tasks and best-effort flush the partition's persisted meta).
    /// Idempotent: cancelling an already-cancelled `CancellationToken` and
    /// stopping an already-empty registry are both no-ops.
    pub fn shutdown(&self) {
        self.shutdown.cancel();
        for mut entry in self.registry.iter_mut() {
            if let Some(leader) = entry.leader.take() {
                leader.stop();
            }
            if let Some(follower) = entry.follower.take() {
                follower.stop();
            }
        }
    }

    /// Reads the first frame of a newly accepted bi-stream and routes it:
    /// a `ReplHello` goes to the matching partition's `FollowerRunner`
    /// (rejecting with the specific `ReplReject` reason otherwise), and a
    /// `LeoQuery` - the K-M2-3 exception to the Hello-first rule, the
    /// CANDIDATE dialing this node directly for its pre-vote - is answered
    /// from this node's own replication state. Anything else is dropped
    /// silently.
    ///
    /// plan-app-platform §1.6/W5: this is no longer how a REAL accepted
    /// mesh connection reaches a manager - the mesh's single `ALPN_BUS`
    /// accept slot is installed once by `replication::router::register`,
    /// which reads the first frame itself (to learn WHICH instance's
    /// manager to hand the rest of the stream to, since N instances now
    /// share that one slot) and calls `accept_hello`/`answer_leo_query`
    /// directly. `accept_stream` stays exactly as it was for the
    /// single-manager in-memory-duplex tests that call it - a manager that
    /// already knows which instance it is needs no demux step of its own.
    ///
    /// The LeoQuery arm is the fix for the P8 election tie (M2-WYNIKI,
    /// "remis dwóch samoelekcji"): before it existed, a candidate's
    /// `LeoQuery` arrived on a fresh stream whose FIRST frame is not a
    /// `Hello`, hit the old `_ => return` arm, and was never answered - so
    /// every candidate saw an empty reply set, `choose_candidate` fell
    /// back to self on BOTH survivors of a crashed leader, and both
    /// proposed the same next epoch. The node-id tie-break in
    /// `election.rs` (and the materializer's identical gate) never got the
    /// chance to fire because the leo exchange itself never happened.
    ///
    /// The registry lookup is preceded by `await_local_assignment`, so a
    /// `TopicUnknown` here means "the ledger agrees I am not a replica of
    /// this partition (or never will within `ASSIGNMENT_AWAIT`)", not "my
    /// own startup is behind". The environment gate deliberately stays
    /// BEFORE that wait: a peer from another environment gets no DB reads
    /// and no hold at all (PLAN §4.4 Z12).
    pub async fn accept_stream(&self, remote_hex: String, mut recv: BusRecv, send: BusSend) {
        let first = frames::read_frame(&mut recv).await;
        match first {
            Ok(ReplFrame::Hello(hello)) => {
                self.accept_hello(&remote_hex, hello, recv, send).await;
            }
            Ok(ReplFrame::LeoQuery(query)) => {
                self.answer_leo_query(&remote_hex, query, send).await;
            }
            Ok(ReplFrame::ProduceForward(request)) => {
                self.accept_produce_forward(&remote_hex, request, send)
                    .await;
            }
            Ok(ReplFrame::ConsumeForward(request)) => {
                self.accept_consume_forward(&remote_hex, request, send)
                    .await;
            }
            Ok(ReplFrame::TransferForward(request)) => {
                self.accept_transfer_forward(&remote_hex, request, send)
                    .await;
            }
            Ok(ReplFrame::CommitForward(request)) => {
                self.accept_commit_forward(&remote_hex, request, send).await;
            }
            _ => return,
        }
    }

    /// Answers one inbound `ProduceForward`: a follower of this node's
    /// partitions handing over a publish. Refused unless the request names
    /// this instance and environment and its sender replicates every
    /// partition it targets (a node outside the replica set has no business
    /// writing to it); everything else - authorization, policies, quotas -
    /// is the publish pipeline's own, run on a blocking thread because
    /// `publish` is synchronous. One request, one reply, then the stream is
    /// finished.
    ///
    /// `pub(crate)`: `replication::router` calls it for a `ProduceForward`
    /// it has already matched to this manager's instance.
    pub(crate) async fn accept_produce_forward(
        &self,
        remote_node_id: &str,
        request: ProduceForward,
        mut send: BusSend,
    ) {
        let reply = self.answer_produce_forward(remote_node_id, request).await;
        if let Err(e) = frames::write_frame(&mut send, &ReplFrame::ProduceForwardReply(reply)).await
        {
            tracing::warn!(
                forwarded_from = %remote_node_id, error = %e,
                "replication: the reply to a forwarded request could not be written"
            );
        }
        let _ = send.shutdown().await;
    }

    async fn answer_produce_forward(
        &self,
        remote_node_id: &str,
        request: ProduceForward,
    ) -> ProduceForwardReply {
        if request.instance_id != self.instance_id || self.shutdown.is_cancelled() {
            return forward::refusal("unknown_instance");
        }
        if request.environment != self.local_env {
            tracing::warn!(
                forwarded_from = %remote_node_id,
                theirs = ?request.environment, ours = ?self.local_env,
                "replication: refused a forwarded publish from another environment"
            );
            return forward::refusal("environment_mismatch");
        }
        let Some(handler) = self.forward_handler.read().as_ref().and_then(Weak::upgrade) else {
            return forward::refusal("forwarding_disabled");
        };
        if request.groups.is_empty() {
            return forward::refusal("no_partition_groups");
        }
        // The sender need not hold a replica of the partitions: a node that
        // placed none of a topic still writes to it (the broker's own
        // `__bus.metrics` rollup is written from every node). What it may do
        // is decided by the leader's authorization of the ORIGINAL actor; the
        // mesh admitted the peer as a trusted node of this environment and
        // the frame's environment was checked above.
        for group in &request.groups {
            let key: PartitionKey = (
                request.org_id.clone(),
                request.topic.clone(),
                group.partition,
            );
            // No row yet: this node has not materialized the assignment the
            // sender already acts on. The sender waits and asks again.
            if !self.registry.contains_key(&key) {
                return forward::not_leader_reply();
            }
        }
        let from = remote_node_id.to_string();
        match tokio::task::spawn_blocking(move || handler.publish_forwarded(&from, request)).await {
            Ok(reply) => reply,
            Err(e) => {
                tracing::error!(
                    forwarded_from = %remote_node_id, error = %e,
                    "replication: the forwarded publish handler failed"
                );
                forward::refusal("handler_failed")
            }
        }
    }

    /// Answers one inbound `ConsumeForward`: another node handing over a
    /// stateless read of a topic this node leads. Refused unless the request
    /// names this instance and environment; authorization of the original
    /// actor and the leadership check are the leader's own consume path,
    /// run on a blocking thread because it waits for records. One request,
    /// one reply, then the stream is finished.
    ///
    /// `pub(crate)`: `replication::router` calls it for a `ConsumeForward`
    /// it has already matched to this manager's instance.
    pub(crate) async fn accept_consume_forward(
        &self,
        remote_node_id: &str,
        request: ConsumeForward,
        mut send: BusSend,
    ) {
        let reply = self.answer_consume_forward(remote_node_id, request).await;
        // The records of an automatic read are committed before this reply is
        // written: a reply that cannot be delivered leaves them consumed, so
        // the failure is the one thing the operator can still see (a manual
        // read committed nothing).
        if let Err(e) = frames::write_frame(&mut send, &ReplFrame::ConsumeForwardReply(reply)).await
        {
            tracing::warn!(
                forwarded_from = %remote_node_id, error = %e,
                "replication: the reply to a forwarded request could not be written"
            );
        }
        let _ = send.shutdown().await;
    }

    async fn answer_consume_forward(
        &self,
        remote_node_id: &str,
        request: ConsumeForward,
    ) -> ConsumeForwardReply {
        if request.instance_id != self.instance_id || self.shutdown.is_cancelled() {
            return consume_forward::refusal("unknown_instance");
        }
        if request.environment != self.local_env {
            tracing::warn!(
                forwarded_from = %remote_node_id,
                theirs = ?request.environment, ours = ?self.local_env,
                "replication: refused a forwarded read from another environment"
            );
            return consume_forward::refusal("environment_mismatch");
        }
        let Some(handler) = self.forward_handler.read().as_ref().and_then(Weak::upgrade) else {
            return consume_forward::refusal("forwarding_disabled");
        };
        let from = remote_node_id.to_string();
        match tokio::task::spawn_blocking(move || handler.consume_forwarded(&from, request)).await {
            Ok(reply) => reply,
            Err(e) => {
                tracing::error!(
                    forwarded_from = %remote_node_id, error = %e,
                    "replication: the forwarded read handler failed"
                );
                consume_forward::refusal("handler_failed")
            }
        }
    }

    /// Answers one inbound `CommitForward`: another node handing over the
    /// offsets of a manual read of partitions this node leads. Refused unless
    /// the request names this instance and environment; authorization of the
    /// original actor and the leadership check are the leader's own commit
    /// path, run on a blocking thread. One request, one reply.
    ///
    /// `pub(crate)`: `replication::router` calls it for a `CommitForward`
    /// it has already matched to this manager's instance.
    pub(crate) async fn accept_commit_forward(
        &self,
        remote_node_id: &str,
        request: CommitForward,
        mut send: BusSend,
    ) {
        let reply = self.answer_commit_forward(remote_node_id, request).await;
        if let Err(e) = frames::write_frame(&mut send, &ReplFrame::CommitForwardReply(reply)).await
        {
            tracing::warn!(
                forwarded_from = %remote_node_id, error = %e,
                "replication: the reply to a forwarded commit could not be written"
            );
        }
        let _ = send.shutdown().await;
    }

    async fn answer_commit_forward(
        &self,
        remote_node_id: &str,
        request: CommitForward,
    ) -> CommitForwardReply {
        if request.instance_id != self.instance_id || self.shutdown.is_cancelled() {
            return commit_forward::refusal("unknown_instance");
        }
        if request.environment != self.local_env {
            tracing::warn!(
                forwarded_from = %remote_node_id,
                theirs = ?request.environment, ours = ?self.local_env,
                "replication: refused a forwarded commit from another environment"
            );
            return commit_forward::refusal("environment_mismatch");
        }
        let Some(handler) = self.forward_handler.read().as_ref().and_then(Weak::upgrade) else {
            return commit_forward::refusal("forwarding_disabled");
        };
        let from = remote_node_id.to_string();
        match tokio::task::spawn_blocking(move || handler.commit_forwarded(&from, request)).await {
            Ok(reply) => reply,
            Err(e) => {
                tracing::error!(
                    forwarded_from = %remote_node_id, error = %e,
                    "replication: the forwarded commit handler failed"
                );
                commit_forward::refusal("handler_failed")
            }
        }
    }

    /// Answers one inbound `LeoQuery` (K-M2-3) from the registry entry for
    /// the queried partition: a `Leader` reports its own engine offsets
    /// (it is by definition caught up with itself) and, while its handle
    /// serves and still hears its quorum (`LeaderHandle::
    /// holds_quorum_lease`), `leading: true`; a
    /// `Follower` reports its runner's state - or, with no runner attached,
    /// its local log's (`local_log_position`), never zeros: a zero would
    /// hide a replica that is ahead from the candidate's truncation.
    /// `log_epoch` is the epoch that log was last written under, which the
    /// candidate ranks logs by (`election::LogPosition::rank`). `in_isr` is
    /// this node's last-known ISR membership per the assignment - the
    /// same advisory self-report `ReplLeoReply.in_isr` documents - never
    /// consulted by `choose_candidate` (K-M2-3: candidacy safety comes
    /// from the candidate's own ISR view). An unknown partition answers
    /// zeros so the candidate's deadline resolves instead of hanging. The
    /// connection is closed after the reply: one query, one reply, no
    /// follow-up.
    ///
    /// A query naming a candidacy (`ReplLeoQuery::candidate_epoch`) that this
    /// node would not defer to a live leader is promised first - the local
    /// partition refuses every leader of an earlier term from then on - and
    /// only then is the log read, so the answer describes a log no earlier
    /// term can still append to. Asked for a promise it cannot make durable,
    /// this node does not answer at all: counted among the candidate's
    /// majority, it would not bind it.
    ///
    /// No environment check of its own: the `LeoQuery` frame carries no
    /// environment field, and the mesh's pre-ALPN trust/env gate
    /// (`IrohMeshManager`'s accept arm, PLAN-M2 §1d) has already fenced
    /// cross-environment connections before a stream ever reaches this
    /// function - the same trust level every other frame on this ALPN
    /// assumes.
    ///
    /// `pub(crate)`: `replication::router` calls this directly for a
    /// `LeoQuery` it has already matched to this manager's own
    /// `instance_id` (§1.6's demux) - see this method's own instance check
    /// below for why that match is re-verified here too, not just trusted.
    pub(crate) async fn answer_leo_query(
        &self,
        candidate: &str,
        query: ReplLeoQuery,
        mut send: BusSend,
    ) {
        // plan-app-platform §1.6 belt-and-suspenders: `replication::router`
        // already matched `query.instance_id` to route the frame here, but
        // `accept_stream`'s own single-manager tests call this without
        // going through the router at all - and either way, `ReplLeoReply`
        // has no `reject` field to name a mismatch on, so a wrong instance
        // is folded into the SAME "unknown partition" zero-reply an absent
        // registry entry already produces, never evaluated against THIS
        // manager's registry.
        let key: PartitionKey = (query.org_id, query.topic, query.partition);
        let serving = query.instance_id == self.instance_id && !self.shutdown.is_cancelled();
        // Promised only when the answer will not make the candidate defer
        // (`election_deferral`): a candidate that defers never proposes, and
        // a promise made to it would only fence out the leader it defers to
        // - a live one, or the newer term its stale view has not reached.
        // Judged here and again when the reply is built; a leader that turns
        // up in between only finds its next append refused, which is the
        // promise doing its job.
        let promise_target = query.candidate_epoch.filter(|_| serving).and_then(|epoch| {
            let entry = self.registry.get(&key)?;
            let (leading, leader_alive) = match entry.role {
                LocalRole::Leader => (
                    entry
                        .leader
                        .as_ref()
                        .is_some_and(|l| l.holds_quorum_lease()),
                    false,
                ),
                _ => (
                    false,
                    entry.follower.as_ref().is_some_and(|f| !f.lease_expired()),
                ),
            };
            let seen = ReplLeoReply {
                leo: 0,
                hw: 0,
                leader_epoch: entry.assignment.leader_epoch,
                in_isr: false,
                log_epoch: None,
                leading,
                ineligible: false,
                committed: None,
                leader_alive,
                promised_epoch: None,
                promises: true,
                bus_features: 0,
                instance_unhosted: false,
                log_known: false,
                isr_shrink_acked: false,
            };
            election_deferral(&seen, query.known_epoch)
                .is_none()
                .then(|| (epoch, entry.assignment.clone()))
        });
        let promised = match promise_target {
            Some((epoch, assignment)) => {
                match self.promise_term(&key, &assignment, epoch, candidate).await {
                    Promise::Made(recognized) => Some(recognized),
                    // (`LeaderLive` is only ever the answer to this node's own
                    // candidacy.)
                    Promise::Declined | Promise::LeaderLive => None,
                    // Asked for a promise it cannot make durable: no answer
                    // at all rather than one that looks like a vote.
                    Promise::Failed => return,
                }
            }
            None => None,
        };
        let zeros = ReplLeoReply {
            leo: 0,
            hw: 0,
            leader_epoch: 0,
            in_isr: false,
            log_epoch: None,
            leading: false,
            ineligible: true,
            committed: None,
            leader_alive: false,
            promised_epoch: None,
            promises: true,
            bus_features: 0,
            instance_unhosted: false,
            log_known: false,
            isr_shrink_acked: false,
        };
        // Read from the local log outside the registry guard: that opens
        // the partition, which may touch the disk.
        let mut read_local = None;
        // A manager that has shut down serves nothing: it answers the way the
        // router answers for an instance no longer registered, so its log -
        // no longer fed, no longer leading - is not weighed as a candidate's.
        let mut reply = if !serving {
            zeros
        } else {
            match self.registry.get(&key) {
                None => zeros,
                Some(entry) => {
                    let epoch = entry.assignment.leader_epoch;
                    let in_isr = entry
                        .assignment
                        .isr
                        .iter()
                        .any(|m| m == &self.local_node_id);
                    let base = ReplLeoReply {
                        leader_epoch: epoch,
                        in_isr,
                        // A leader never runs an election, and a log that
                        // awaits reconciliation must not win one.
                        ineligible: entry.role == LocalRole::Leader || entry.unreconciled,
                        // Reported to every candidate, pre-vote included: a
                        // candidacy below it would only be refused here.
                        promised_epoch: (entry.promised_epoch > 0).then_some(entry.promised_epoch),
                        ..zeros
                    };
                    match entry.role {
                        LocalRole::Leader => match entry.leader.as_ref() {
                            Some(l) => ReplLeoReply {
                                leo: l.log_end_offset(),
                                hw: l.high_watermark(),
                                in_isr: true,
                                log_epoch: Some(l.log_epoch()),
                                committed: Some(l.committed_offset()),
                                leading: l.holds_quorum_lease(),
                                log_known: true,
                                isr_shrink_acked: false,
                                ..base
                            },
                            // Mid-rebuild, its handle not attached yet: the
                            // log is still this node's, but nothing is being
                            // served, so it does not claim to lead.
                            None => {
                                read_local = Some(entry.assignment.clone());
                                ReplLeoReply {
                                    in_isr: true,
                                    ..base
                                }
                            }
                        },
                        _ => match entry.follower.as_ref() {
                            Some(f) => ReplLeoReply {
                                leo: f.leo(),
                                hw: f.hw(),
                                log_epoch: Some(f.log_epoch()),
                                committed: Some(f.committed()),
                                leader_alive: !f.lease_expired(),
                                log_known: true,
                                isr_shrink_acked: false,
                                ..base
                            },
                            None => {
                                read_local = Some(entry.assignment.clone());
                                base
                            }
                        },
                    }
                }
            }
        };
        if let Some(assignment) = read_local {
            if let Ok(local) = self.local_log_position(&assignment).await {
                reply.leo = local.leo;
                // A peer that predates `committed` reads `hw` in its place.
                reply.hw = local.committed;
                reply.committed = Some(local.committed);
                reply.log_epoch = Some(local.epoch);
                reply.log_known = true;
            }
        }
        // Asked for a promise, the answer carries exactly what was promised
        // now - or, when nothing was, only a promise newer than the one
        // asked for, which stops the candidacy. Never an earlier promise of
        // the very epoch asked for: without having been made again now it
        // may belong to another candidate, and a vote would count it
        // (`election::PromotionEvent::LeoReply::promised`).
        if let Some(asked) = query.candidate_epoch {
            reply.promised_epoch = promised.or(reply.promised_epoch.filter(|p| *p > asked));
        }
        reply.bus_features = frames::LOCAL_BUS_FEATURES;
        if let Some(shrunk_at) = query.isr_shrink_epoch {
            reply.isr_shrink_acked = !serving
                || self.accept_isr_shrink(
                    &key,
                    candidate,
                    shrunk_at,
                    query.isr_shrink_generation,
                    query.isr_shrink_seq,
                );
        }
        if let Some(leaving_at) = query.leaving_epoch {
            reply.isr_shrink_acked = serving
                && self.accept_leaving(&key, candidate, leaving_at, query.isr_shrink_generation);
        }
        let _ = frames::write_frame(&mut send, &ReplFrame::LeoReply(reply)).await;
    }

    /// The leader's side of `announce_leaving`: `sender`, the follower of the
    /// partition this node leads at `epoch`, is stopping. It stopped serving and
    /// standing before it said so, so nothing is left for the leader to wait
    /// for: the follower leaves the in-sync set and the leader commits alone.
    fn accept_leaving(
        &self,
        key: &PartitionKey,
        sender: &str,
        epoch: u32,
        generation: u64,
    ) -> bool {
        let Some(entry) = self.registry.get(key) else {
            return false;
        };
        if entry.role != LocalRole::Leader
            || entry.assignment.leader_epoch != epoch
            || entry.assignment.topic_generation != generation
            || entry.assignment.replicas.len() != 2
            || !entry.assignment.replicas.iter().any(|r| r == sender)
        {
            return false;
        }
        let Some(handle) = entry.leader.clone() else {
            return false;
        };
        drop(entry);
        let granted = handle.follower_leaving(sender);
        if granted {
            self.alone.remove(key);
            tracing::info!(
                org_id = %key.0, topic = %key.1, partition = key.2, peer = %sender, epoch,
                "replication: committing alone - the follower is stopping"
            );
        }
        granted
    }

    /// Tells the leaders this node follows at RF 2 that it is stopping, so
    /// they take it out of the in-sync set and commit alone at once instead of
    /// waiting out `T_alone` for a node that is gone. This node stops serving
    /// and standing first (the shutdown token), which is what makes the leader
    /// safe to act on it: nothing here can lead the partition afterwards.
    /// Returns how many leaders acknowledged.
    pub async fn announce_leaving(self: &Arc<Self>, budget: Duration) -> usize {
        self.shutdown.cancel();
        let leaders: Vec<(PartitionKey, String, u32, u64)> = self
            .registry
            .iter()
            // By placement, not by role: a partition this node just handed
            // over is `NotReplica` until the poll applies the row, and the
            // poll stopped with the token above. The entry holds the row of
            // the move by then, so its leader and epoch are the new ones.
            .filter(|e| {
                e.role != LocalRole::Leader
                    // An election of this node that is under way, or a term
                    // it promised above the row's: its row may be behind what
                    // this node did, and the leader it names may not be the
                    // one to tell.
                    && matches!(e.promotion, PromotionState::Idle)
                    && e.promised_epoch <= e.assignment.leader_epoch
            })
            .map(|e| e.key().clone())
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|key| {
                // The row the ledger holds now, never one older than the entry's.
                let held_epoch = self.registry.get(&key)?.assignment.leader_epoch;
                let row = self.current_row(&key)?;
                (row.leader_epoch >= held_epoch
                    && row.replicas.len() == 2
                    && row.replicas.contains(&self.local_node_id)
                    && row.leader_node_id != self.local_node_id)
                    .then(|| {
                        (
                            key,
                            row.leader_node_id,
                            row.leader_epoch,
                            row.topic_generation,
                        )
                    })
            })
            .collect();
        let mut tasks = tokio::task::JoinSet::new();
        for (key, leader, epoch, generation) in leaders {
            let manager = Arc::clone(self);
            tasks.spawn(async move {
                let query = ReplFrame::LeoQuery(ReplLeoQuery {
                    instance_id: manager.instance_id.clone(),
                    org_id: key.0.clone(),
                    topic: key.1.clone(),
                    partition: key.2,
                    known_epoch: epoch,
                    candidate_epoch: None,
                    isr_shrink_epoch: None,
                    isr_shrink_generation: generation,
                    isr_shrink_seq: 0,
                    leaving_epoch: Some(epoch),
                });
                // Asked again while the leader answers with an epoch below the
                // notice's (a new leader that has not applied its row yet), and
                // a few times while it answers with the notice's own (it has
                // the row but not yet the handle that serves it); an older
                // build refuses the same way, so that is bounded. Any other
                // refusal, or no answer, ends it: another term will not accept
                // the notice later.
                let mut same_epoch_refusals = 0u32;
                loop {
                    let exchange = async {
                        let (mut recv, mut send) =
                            manager.transport.open_query_stream(&leader).await.ok()?;
                        frames::write_frame(&mut send, &query).await.ok()?;
                        match frames::read_frame(&mut recv).await.ok()? {
                            ReplFrame::LeoReply(reply) => {
                                Some((reply.isr_shrink_acked, reply.leader_epoch))
                            }
                            _ => None,
                        }
                    };
                    match tokio::time::timeout(manager.leo_query_timeout, exchange)
                        .await
                        .ok()
                        .flatten()
                    {
                        Some((true, _)) => return true,
                        // An answer of epoch 0 is a node that serves nothing (it is
                        // stopping, has no entry, or does not host the instance):
                        // it will not accept the notice later.
                        Some((false, answered_at)) if answered_at > 0 && answered_at < epoch => {
                            tokio::time::sleep(LEAVING_RETRY).await;
                        }
                        Some((false, answered_at))
                            if answered_at == epoch
                                && same_epoch_refusals < LEAVING_SAME_EPOCH_RETRIES =>
                        {
                            same_epoch_refusals += 1;
                            tokio::time::sleep(LEAVING_RETRY).await;
                        }
                        _ => return false,
                    }
                }
            });
        }
        let mut acked = 0;
        let collect = async {
            while let Some(done) = tasks.join_next().await {
                if done.unwrap_or(false) {
                    acked += 1;
                }
            }
        };
        let _ = tokio::time::timeout(budget, collect).await;
        acked
    }

    /// This node's own log of `assignment`'s partition, read from the local
    /// partition on the blocking pool: opening a partition that is not open
    /// yet reads (and for a dropped incarnation removes) files, which must
    /// not stall a runtime worker - least of all inside the candidate's
    /// `LeoQuery` budget.
    async fn local_log_position(
        &self,
        assignment: &PartitionAssignment,
    ) -> Result<LogPosition, ReplError> {
        let factory = Arc::clone(&self.follower_factory);
        let assignment = assignment.clone();
        tokio::task::spawn_blocking(move || factory.local_log_position(&assignment))
            .await
            .map_err(|e| ReplError::Internal(format!("local log read task failed: {e}")))?
    }

    /// The `Hello`-first half of `accept_stream` (the original body,
    /// extracted so the `LeoQuery` exception can share the entry point).
    ///
    /// The registry lookup is preceded by `await_local_assignment`, so a
    /// `TopicUnknown` here means "the ledger agrees I am not a replica of
    /// this partition (or never will within `ASSIGNMENT_AWAIT`)", not "my
    /// own startup is behind".
    ///
    /// `pub(crate)`: `replication::router` calls this directly for a
    /// `Hello` it has already matched to this manager's own `instance_id`
    /// (§1.6's demux). The instance check just below is re-verified here
    /// anyway - the same "nothing may ever mix" defense in depth
    /// `BusCallContext`/`check_instance` applies at the engine layer (§1.7)
    /// - so a `Hello` that reaches this manager WITHOUT having gone through
    /// the router (a direct test call, or a future bug) is still refused
    /// rather than answered from a registry that is not its own.
    ///
    /// `remote_node_id` is the dialing peer's authenticated mesh identity
    /// (the iroh endpoint id, which IS the node id in this mesh - see
    /// `IrohMeshManager::node_id`). A leader always dials its followers
    /// itself, so a `Hello` naming any other leader is refused before it can
    /// fence, adopt or be followed.
    pub(crate) async fn accept_hello(
        &self,
        remote_node_id: &str,
        hello: ReplHello,
        recv: BusRecv,
        mut send: BusSend,
    ) {
        if hello.instance_id != self.instance_id {
            // W5 review finding D4: this arm is only reachable when
            // `replication::router` already matched `hello.instance_id` to
            // route the frame HERE (so this branch means the router itself
            // has a bug) or when a caller drives `accept_hello` directly
            // without going through the router at all (a direct test call,
            // or a future bug) - either way it is the one mechanism
            // enforcing "two instances must never see each other's data"
            // firing on its own manager, and previously left no trace.
            tracing::warn!(
                hello_instance_id = %hello.instance_id,
                manager_instance_id = %self.instance_id,
                leader_node_id = %hello.leader_node_id,
                org_id = %hello.org_id, topic = %hello.topic, partition = hello.partition,
                "replication: accept_hello refused a Hello naming a different instance \
                 than this manager's own - replying UnknownInstance"
            );
            let ack = reject_ack(self.local_env, ReplReject::UnknownInstance);
            let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
            return;
        }
        if self.shutdown.is_cancelled() {
            // Stopping: a stream accepted now would put this node back in the
            // leader's in-sync set after it said it was leaving, and it
            // could not serve what it acknowledges. The leader dials again
            // until the process is gone.
            let ack = reject_ack(self.local_env, ReplReject::UnknownInstance);
            let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
            return;
        }
        if hello.environment != self.local_env {
            let ack = reject_ack(
                self.local_env,
                ReplReject::EnvironmentMismatch {
                    theirs: hello.environment,
                    ours: self.local_env,
                },
            );
            let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
            return;
        }
        if hello.leader_node_id != remote_node_id {
            tracing::warn!(
                peer = %remote_node_id,
                claimed_leader = %hello.leader_node_id,
                org_id = %hello.org_id, topic = %hello.topic, partition = hello.partition,
                "replication: refused a Hello whose leader is not the dialing peer"
            );
            let ack = reject_ack(self.local_env, ReplReject::LeaderIdentityMismatch);
            let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
            return;
        }
        self.peer_features
            .insert(remote_node_id.to_string(), hello.bus_features);
        // A stream from the peer is its bus serving: refusals before it are over.
        self.forget_refusals(remote_node_id);
        let key: PartitionKey = (hello.org_id.clone(), hello.topic.clone(), hello.partition);

        // A registry miss is not yet an answer: resolve it against the
        // ledger's own row first, so a leader that dialed this node before
        // its materialization poll caught up is held, not bounced.
        self.await_local_assignment(&key).await;

        // A claim far past this node's ledger row was admitted by nobody;
        // fencing to it or adopting it would pin the entry above every real
        // assignment (`MAX_HELLO_EPOCH_LEAD`). The ledger row, not the
        // registry, is the reference: the registry already carries earlier
        // adoptions and would let a chain of Hellos ratchet the cap upward.
        let ledger_row = match self
            .assignments
            .get(&self.instance_id, &key.0, &key.1, key.2)
        {
            Ok(Some(row)) => Some(row),
            _ => self.registry.get(&key).map(|e| e.assignment.clone()),
        };
        // A leader of another incarnation of this topic is not a claim on
        // this partition at all, whatever its epoch: epochs restart at 1 on
        // re-creation, so a leader still serving the deleted incarnation at
        // epoch 3 would otherwise outrank the new one's epoch 1 below, fence
        // or pin this node to a dead claim, and append the old incarnation's
        // records into the new log. Judged here against the ledger row, and
        // again under the guard against the entry (`incarnation_matches`).
        if let Some(row) = &ledger_row {
            if !incarnation_matches(&hello, row) {
                let ack = reject_ack(
                    self.local_env,
                    ReplReject::TopicIncarnationMismatch {
                        theirs: hello.topic_generation.unwrap_or_default(),
                        ours: row.topic_generation,
                    },
                );
                let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
                return;
            }
        }
        let promised = self
            .registry
            .get(&key)
            .map(|e| e.promised_epoch)
            .unwrap_or(0);
        if let Some(row) = ledger_row {
            let ledger_epoch = row.leader_epoch;
            let lead = MAX_HELLO_TERM_LEAD.saturating_mul(election::EPOCH_SLOTS);
            if hello.leader_epoch > ledger_epoch.max(promised).saturating_add(lead) {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    peer = %remote_node_id,
                    hello_epoch = hello.leader_epoch,
                    ledger_epoch,
                    "replication: refused a Hello too far ahead of this node's ledger"
                );
                let ack = reject_ack(
                    self.local_env,
                    ReplReject::EpochAheadOfLedger { ledger_epoch },
                );
                let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
                return;
            }
        }

        // P8 exclusive promotion, half 1 - fencing ON the Hello. A node
        // that currently serves this partition as LEADER but is staring at
        // another node's leader Hello is by definition in a two-leader
        // state (the peer would not dial unless it also believes it leads,
        // e.g. two simultaneous self-elections at the same epoch - the
        // exact signature the 3-process chaos run measured). Resolve it
        // deterministically with the SAME rule the ledger's materializer
        // gate applies (`core_materializer::apply_bus_partition_assignment`):
        // the strictly higher epoch wins, and at an equal epoch the
        // lexicographically lower leader node id wins. The LOSER fences
        // itself - stops its own leader handle, adopts the peer's view as
        // its assignment, and continues into the normal follower accept -
        // instead of answering `NotAReplica` forever, which is what turned
        // the transient dual-election into a ~48 s mutual-refusal livelock
        // where neither side ever re-formed an ISR.
        //
        // This is deliberately NOT a widening of Hello acceptance: the
        // incoming leader must still prove it claims THIS node's
        // membership (`self` in `hello.replicas` - checked here and again
        // by the follower stream's own four checks), and a peer that does
        // NOT beat this node by the deterministic rule still gets the
        // plain `NotAReplica`/`StaleEpoch` rejection it always got.
        let self_assigned = hello.replicas.iter().any(|r| r == &self.local_node_id);
        let mut fenced = None;
        if let Some(mut entry) = self.registry.get_mut(&key) {
            // Judged under the write guard it acts on, so a concurrent
            // re-stamp cannot slip between the check and the fence.
            if entry.role == LocalRole::Leader
                && self_assigned
                && incarnation_matches(&hello, &entry.assignment)
                && !promise_refuses(&entry, &hello)
                && claim_outranks(hello.leader_epoch, &hello.leader_node_id, &entry.assignment)
            {
                // Stop serving first (`stop` aborts the feeder tasks - no
                // further bytes leave this node under the old claim), then
                // adopt the peer's view so the accept below sees a
                // `Follower` entry at the peer's epoch.
                fenced = entry.leader.take();
                entry.assignment = PartitionAssignment {
                    leader_node_id: hello.leader_node_id.clone(),
                    leader_epoch: hello.leader_epoch,
                    // The Hello carries no ISR of its own; the full replica
                    // set is the honest upper bound until this node's own
                    // poll materializes the ledger row (the live ISR the
                    // leader tracks needs no static answer from here).
                    isr: hello.replicas.clone(),
                    replicas: hello.replicas.clone(),
                    updated_at_ms: now_ms(),
                    // Slots of the row this node holds, not re-derived from
                    // the Hello's set: a member the Hello adds has none until
                    // the ledger row arrives, and stands for nothing before.
                    epoch_slots: entry.assignment.resolved_epoch_slots(),
                    ..entry.assignment.clone()
                };
                entry.role = LocalRole::Follower;
                entry.leader_heard = false;
                entry.leadership = self.next_leadership();
                entry.follower = None;
                entry.unfollowed_since = Instant::now();
                // A promotion in flight on this entry is moot: the
                // deterministic winner just dialed us.
                entry.promotion = PromotionState::Idle;
            }
        }
        if let Some(leader) = fenced {
            tracing::warn!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                peer = %hello.leader_node_id,
                peer_epoch = hello.leader_epoch,
                "replication: fencing own leadership on a newer peer Hello \
                 (equal epochs resolve to the lower node id)"
            );
            // Outside the guard: `stop()` flushes partition meta.
            leader.stop();
            self.notify_assignments_changed();
        }

        // Judged and adopted under ONE write guard. They used to be two
        // guards - a read for the verdict, then a write to adopt the Hello's
        // term - and a promotion of this node landing in between flipped the
        // entry to `Leader` at the same epoch: the second guard saw a claim
        // that outranks it, adopted the peer's assignment, attached the
        // follower runner and left `role = Leader` with this node's own
        // leader handle still dialing. Measured in the chaos run: both
        // survivors `ROLE Leader { epoch: 3 }` for the whole 20 s settle
        // window, one of them following the other's stream while its own
        // supervisor collected `NotAReplica` every backoff. With one guard
        // a promotion lands either before (the entry is `Leader`: refused
        // below, and the peer's next dial fences it above) or after (the
        // promotion sees a followed claim that outranks it and yields).
        // No guard is held across the `.await`s that follow.
        enum Verdict {
            Accept {
                assignment: PartitionAssignment,
                replaced_runner: Option<Box<dyn FollowerRunner>>,
            },
            Reject(ReplReject),
        }
        let verdict = match self.registry.get_mut(&key) {
            None => Verdict::Reject(ReplReject::TopicUnknown),
            // Checked again under the guard: the token may have been cancelled
            // since the check at the top, while this node was announcing.
            Some(_) if self.shutdown.is_cancelled() => Verdict::Reject(ReplReject::UnknownInstance),
            Some(entry) if entry.cutting => Verdict::Reject(ReplReject::Reconciling),
            Some(entry) if entry.role != LocalRole::Follower => {
                Verdict::Reject(ReplReject::NotAReplica)
            }
            Some(entry) if !incarnation_matches(&hello, &entry.assignment) => {
                Verdict::Reject(ReplReject::TopicIncarnationMismatch {
                    theirs: hello.topic_generation.unwrap_or_default(),
                    ours: entry.assignment.topic_generation,
                })
            }
            // This node promised a later term to a candidate: a leader of an
            // earlier one may not displace anything here, and is told the
            // term it lost to (`check_stale_leadership`). The partition
            // refuses it too, durably; this spares the registry adopting a
            // claim its runner then turns away.
            Some(entry) if promise_refuses(&entry, &hello) => {
                Verdict::Reject(ReplReject::StaleEpoch {
                    have: entry.promised_epoch,
                })
            }
            // The same order the ledger and the fence above use: an older
            // epoch, or an equal epoch led by a node ranked above the one
            // this entry follows, is not a claim this node may follow.
            Some(entry)
                if claim_superseded(
                    hello.leader_epoch,
                    &hello.leader_node_id,
                    &entry.assignment,
                ) =>
            {
                Verdict::Reject(ReplReject::StaleEpoch {
                    have: entry.assignment.leader_epoch,
                })
            }
            Some(mut entry) => {
                // An accepted Hello from a term this entry does not know yet
                // - the ledger row for it has not reached this node - is the
                // term this node now actually follows, so the registry
                // adopts it the way the leader-side fence above does. Left at
                // the older row, `role()` named a leader this node no longer
                // followed, and the newer row's later arrival looked like a
                // leader change: a rebuild that stopped this very stream in
                // the middle of the leader's writes. Adopted, that row is a
                // metadata update.
                if claim_outranks(hello.leader_epoch, &hello.leader_node_id, &entry.assignment) {
                    entry.assignment = PartitionAssignment {
                        leader_node_id: hello.leader_node_id.clone(),
                        leader_epoch: hello.leader_epoch,
                        isr: hello.replicas.clone(),
                        replicas: hello.replicas.clone(),
                        updated_at_ms: now_ms(),
                        epoch_slots: entry.assignment.resolved_epoch_slots(),
                        ..entry.assignment.clone()
                    };
                }
                entry.unfollowed_since = Instant::now();
                entry.leader_heard = true;
                // Following a leader again: the next expiry draws its own delay.
                entry.stand_after = None;
                // A stepped-down tail is now this leader's to reconcile: its
                // handshake judges the log by the epochs its records were
                // written in, and no step-down cut may start under the
                // stream it opens (`cut_stepped_down_log`).
                entry.unreconciled = false;
                Verdict::Accept {
                    assignment: entry.assignment.clone(),
                    replaced_runner: entry.follower.take(),
                }
            }
        };

        let (assignment, replaced_runner) = match verdict {
            Verdict::Reject(reject) => {
                let ack = reject_ack(self.local_env, reject);
                let _ = frames::write_frame(&mut send, &ReplFrame::HelloAck(ack)).await;
                return;
            }
            Verdict::Accept {
                assignment,
                replaced_runner,
            } => (assignment, replaced_runner),
        };
        if let Some(old) = replaced_runner {
            old.stop();
        }
        match self.follower_factory.spawn(&assignment, hello, recv, send) {
            Ok(runner) => {
                // Attached only to the entry the verdict accepted into: a
                // promotion or rebuild that moved it on while the runner was
                // spawned must not end up with a follower stream riding a
                // `Leader` entry (the same stuck state the single guard
                // above closes).
                let mut stale_runner = Some(runner);
                if let Some(mut entry) = self.registry.get_mut(&key) {
                    // A node that began to stop meanwhile attaches nothing.
                    if !self.shutdown.is_cancelled()
                        && entry.role == LocalRole::Follower
                        && entry.assignment.leader_node_id == assignment.leader_node_id
                        && entry.assignment.leader_epoch == assignment.leader_epoch
                        && entry.assignment.topic_generation == assignment.topic_generation
                    {
                        entry.follower = stale_runner.take();
                    }
                }
                if let Some(runner) = stale_runner {
                    runner.stop();
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "replication: follower runner spawn failed");
            }
        }
    }

    /// `accept_stream` only: make sure this node's registry knows `key`
    /// before a `Hello` for it is judged, resolving a miss against the
    /// ledger-materialized row instead of against this node's own startup
    /// lag.
    ///
    /// WHY. A follower never dials (module header) - `apply_assignment`'s
    /// `LocalRole::Follower` arm registers the entry and waits for the
    /// leader to arrive. So a leader that dials BEFORE this node's
    /// materialization poll has run used to be bounced with a flat
    /// `TopicUnknown` for a partition the LEDGER already assigned to this
    /// node, and each bounce cost a full reconnect-backoff round trip
    /// (`glue.rs`'s supervisor: 500 ms, doubling to 5 s). That is the whole
    /// reason `tests/process_three_node_bus_failover.rs`'s smoke test saw
    /// `isr=1, required=2` on a publish issued after every node already
    /// reported its role: the roles had converged locally, the leader's
    /// live ISR had not, because its only dial was already spent.
    ///
    /// HOW, cheapest first - and it never sleeps blindly:
    ///  1. registry already has `key` -> return (every stream that is not
    ///     racing startup, which is all of them in steady state) - re-checked
    ///     on every wake, so a poll apply ends the wait immediately;
    ///  2. `AssignmentStore::get` - the same `bus_partition_assignments`
    ///     table the poll reads, one indexed row here - already has a row
    ///     listing this node -> `apply_assignment` it NOW, zero waiting;
    ///  3. no row yet -> re-check (2) on every `assignments_changed` bump
    ///     (any local apply, including the poll loop's) or every
    ///     `ASSIGNMENT_AWAIT_RETRY`, until `ASSIGNMENT_AWAIT` runs out.
    ///
    /// A row that exists but does not list this node returns immediately:
    /// "not a replica of this" is an answer, not a race to wait out. So
    /// does the timeout - the caller's verdict still rejects with
    /// `TopicUnknown`, just only after the ledger had a chance to say
    /// otherwise. Every exit here is bounded and none of them acks a
    /// partition this node does not have.
    async fn await_local_assignment(&self, key: &PartitionKey) {
        if self.registry.contains_key(key) {
            return;
        }
        // Subscribed BEFORE the first lookup, so an `apply_assignment`
        // landing between the lookup and the wait below is still observed.
        let mut changed = self.assignments_changed.subscribe();
        let deadline = Instant::now() + ASSIGNMENT_AWAIT;
        loop {
            // The registry is what the caller actually reads, so re-check it
            // (not just the store) on every wake: whoever applied the
            // assignment - `init.rs`'s poll, a local `create_topic`, a
            // racing Hello - is what ends this wait, and ending it on the
            // bump rather than at the next tick is the whole point of
            // watching `assignments_changed` at all.
            if self.registry.contains_key(key) {
                return;
            }
            match self
                .assignments
                .get(&self.instance_id, &key.0, &key.1, key.2)
            {
                Ok(Some(a)) => {
                    // The ledger's answer is in. Whether it names this node
                    // or not, there is nothing left to wait for.
                    if a.replicas.iter().any(|r| r == &self.local_node_id) {
                        self.apply_assignment(a).await;
                    }
                    return;
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(
                        org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                        "replication: assignment lookup for an inbound Hello failed"
                    );
                    return;
                }
            }
            if Instant::now() >= deadline {
                return;
            }
            tokio::select! {
                _ = self.shutdown.cancelled() => return,
                _ = changed.changed() => {}
                _ = tokio::time::sleep(ASSIGNMENT_AWAIT_RETRY) => {}
            }
        }
    }

    /// Applies a `PartitionAssignment` (from ledger materialization or a
    /// local `create_topic`) - decides this node's role and reconciles the
    /// registry entry to match. Tears down and rebuilds whenever anything
    /// about the assignment or the resulting role actually changed (no
    /// incremental reconciliation in this wave - assignment changes are
    /// rare, not a hot path).
    ///
    /// NON-NEGOTIABLE: the registry entry is removed and re-inserted with
    /// NO await in between (the leader's replica streams are opened by the
    /// glue's per-follower supervisor tasks, not here). Measured in the
    /// 3-process chaos run (`/tmp/g3_chaos_final.log`): the previous
    /// version dialed every replica synchronously between the remove and
    /// the insert, and the dial to the KILLED leader ran out iroh's ~40 s
    /// QUIC connect timeout - leaving the partition's registry entry GONE
    /// (every publish refused `leader_node_id=None, leader_epoch=0`,
    /// 249 of them from node b) for exactly as long as the dead peer's
    /// connect took to fail, and gating the winner's own serving
    /// capability behind the dead peer's teardown. The supervisor's
    /// reconnect loop (backoff 500 ms -> 5 s) is the only dialer now: a
    /// first dial to an unreachable peer costs that one supervisor its
    /// backoff cycle, never the registry, never the role, never the
    /// serving path.
    ///
    /// W5 review finding D2: `assignment.instance_id` is checked against
    /// `self.instance_id` before anything else below - this is the ONLY
    /// function that inserts into `registry`, keyed purely on
    /// `(org_id, topic, partition)` with no instance component of its own
    /// (`PartitionKey`'s own doc, above). A caller that hands this manager
    /// a row it did not filter by instance (a W6 boot pass over every
    /// enabled instance's assignments, a future reconcile path, or a bug
    /// symmetric to amendment 9e) would otherwise spawn a `LeaderHandle`
    /// for ANOTHER instance's partition, start feeding it, and then reject
    /// that other instance's real leader's `Hello` with `UnknownInstance`
    /// forever - silent wrong-instance leadership plus a permanently
    /// fenced real one. `PartitionKey`'s doc promises this manager's
    /// registry never crosses instances; this is where that promise is
    /// actually enforced for the assignment-write path (the frame-receive
    /// path is enforced by `accept_hello`/`answer_leo_query` instead).
    pub async fn apply_assignment(&self, mut assignment: PartitionAssignment) {
        if assignment.instance_id != self.instance_id {
            tracing::warn!(
                assignment_instance_id = %assignment.instance_id,
                manager_instance_id = %self.instance_id,
                org_id = %assignment.org_id, topic = %assignment.topic, partition = assignment.partition,
                "replication: apply_assignment refused a row for a different instance \
                 (caller bug - every assignment reaching this manager must already be \
                 filtered by instance_id)"
            );
            return;
        }
        let key: PartitionKey = (
            assignment.org_id.clone(),
            assignment.topic.clone(),
            assignment.partition,
        );
        // Epochs only grow (K-M2-1), and the registry can be AHEAD of the
        // ledger row this call carries: a winning peer's `Hello` fences this
        // node straight to the peer's term (`accept_hello`) and a refused
        // `Hello` raises it on step-down, both before the ledger delivers
        // that term's row. Applying the older row afterwards - typically
        // this node's own create-time placement - re-promoted a follower to
        // a superseded term and tore down the live leader's stream mid-write
        // until its own stale `Hello` was refused again. Checked here for the
        // log line and again under each write guard below, since an adoption
        // or fence can land in between.
        let current_generation = self
            .registry
            .get(&key)
            .map(|e| e.assignment.topic_generation);
        if current_generation.is_some_and(|g| assignment.topic_generation > g) {
            // A new incarnation of the topic: everything this entry holds -
            // handles, epochs, the leadership stint - belongs to the deleted
            // one. Dropped outright, so the new incarnation starts clean even
            // when its delete and re-create both landed between two polls.
            self.forget_partition(&key);
        }
        // A row an older node wrote carries no epoch slots; the ones this
        // node holds for the incarnation stay (the materializer keeps them
        // in the table the same way), or a departed member's reserved slot
        // would be re-derived onto someone else.
        if assignment.epoch_slots.is_empty() {
            if let Some(current) = self.registry.get(&key) {
                if current.assignment.topic_generation == assignment.topic_generation {
                    assignment.epoch_slots = current.assignment.epoch_slots.clone();
                }
            }
        }
        if let Some(current) = self.registry.get(&key) {
            if assignment_superseded(&assignment, &current.assignment) {
                // Rate-bounded by the callers: the poll loop applies each
                // distinct row once (its fingerprint cache), and the other
                // callers act on a row once per event.
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    current_leader = %current.assignment.leader_node_id,
                    current_epoch = current.assignment.leader_epoch,
                    stale_leader = %assignment.leader_node_id,
                    stale_epoch = assignment.leader_epoch,
                    "replication: ignoring an assignment older than the term this node already follows"
                );
                return;
            }
        }
        let is_replica = assignment.replicas.iter().any(|r| r == &self.local_node_id);
        let abdicated = self
            .registry
            .get(&key)
            .and_then(|e| e.abdicated_epoch)
            .is_some_and(|epoch| assignment.leader_epoch <= epoch);
        let new_role = if !is_replica {
            LocalRole::NotReplica
        } else if assignment.leader_node_id == self.local_node_id && !abdicated {
            LocalRole::Leader
        } else {
            LocalRole::Follower
        };

        // Three-way, because "the row changed" and "this node's replication
        // topology changed" are not the same question. `PartitionAssignment`
        // derives `PartialEq` over `updated_at_ms` and `isr`, so ANY row
        // rewrite compared unequal here and tore the leader down - aborting
        // every replica supervisor, which each follower then saw as a dead
        // stream and therefore an expired lease, manufacturing election
        // candidates out of a leader that never went anywhere.
        //
        // A rewrite that preserves the role, the leader, the replica set AND
        // the epoch cannot change any of that, so it is a metadata update.
        // Deliberately narrow: an epoch change still rebuilds, because a new
        // epoch has to reach the followers through a fresh `Hello`.
        enum Reconcile {
            Nothing,
            MetadataOnly,
            Rebuild,
        }
        let mut previous: Option<(LocalRole, String, u32)> = None;
        let plan = match self.registry.get(&key) {
            None => Reconcile::Rebuild,
            Some(e) => {
                previous = Some((
                    e.role,
                    e.assignment.leader_node_id.clone(),
                    e.assignment.leader_epoch,
                ));
                if e.role == new_role && e.assignment == assignment {
                    Reconcile::Nothing
                } else if e.role == new_role
                    && e.assignment.leader_node_id == assignment.leader_node_id
                    && e.assignment.replicas == assignment.replicas
                    && e.assignment.leader_epoch == assignment.leader_epoch
                {
                    Reconcile::MetadataOnly
                } else {
                    Reconcile::Rebuild
                }
            }
        };
        match plan {
            Reconcile::Nothing => return,
            Reconcile::MetadataOnly => {
                // Two statements, not one: the read guard above is already
                // dropped, and writing it as a single expression would let a
                // later edit hold both guards on the same shard and deadlock.
                if let Some(mut e) = self.registry.get_mut(&key) {
                    if !assignment_superseded(&assignment, &e.assignment) {
                        e.assignment = assignment;
                    }
                }
                self.notify_assignments_changed();
                return;
            }
            Reconcile::Rebuild => {
                // A rebuild stops the current leader handle / follower
                // runner, which ends every replication stream of this
                // partition; without this line a stream teardown seen on a
                // peer has no visible cause here.
                tracing::info!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    previous = ?previous,
                    new_role = ?new_role,
                    new_leader = %assignment.leader_node_id,
                    new_epoch = assignment.leader_epoch,
                    "replication: rebuilding partition role"
                );
            }
        }

        // Re-stamped IN PLACE, handles taken but the entry never removed.
        // `answer_leo_query` reads this same map, and an absent entry is
        // indistinguishable there from "not a replica of this partition": it
        // answers `(leo 0, hw 0, epoch 0, in_isr false)`. Removing the entry
        // therefore opened a window - the old handle's `stop()` alone flushes
        // partition meta, measured at 124-302 ms - in which this node denied
        // its own leadership to any candidate mid-election. The candidate saw
        // the incumbent at leo 0 and epoch 0, could not tell a stale
        // assignment view from a dead leader, and promoted itself over a
        // leader that had never gone anywhere. Carrying the NEW assignment
        // through the rebuild is what makes `run_election`'s
        // stale-view deferral (`election_deferral`) able to fire at all.
        let mut old_leader = None;
        let mut old_follower = None;
        let mut restamped = false;
        if let Some(mut e) = self.registry.get_mut(&key) {
            // The check above ran under a read guard that is gone now.
            if assignment_superseded(&assignment, &e.assignment) {
                return;
            }
            old_leader = e.leader.take();
            old_follower = e.follower.take();
            e.unfollowed_since = Instant::now();
            e.assignment = assignment.clone();
            if new_role != LocalRole::Leader {
                e.leadership = self.next_leadership();
            }
            e.role = new_role;
            e.promotion = PromotionState::Idle;
            restamped = true;
        }
        // Outside the `if let`: `stop()` blocks on the engine's writer thread,
        // and holding a `DashMap` write guard across it would stall every
        // other shard user - `answer_leo_query` above included, which is
        // exactly the reader this rewrite exists to keep answering.
        if let Some(leader) = old_leader {
            leader.stop();
        }
        if let Some(follower) = old_follower {
            follower.stop();
        }

        match new_role {
            // The one case that really does leave the registry: this node is
            // no longer a replica, so answering a `LeoQuery` with zeros is the
            // truthful answer rather than a self-denial.
            LocalRole::NotReplica => {
                // What it had earned for the partition ends with its place in
                // it: a replica added back at the same epoch starts unproven.
                if let Some(gone) = self.remove_entry_stopping(&key) {
                    self.follower_factory.forget_caught_up(&gone.assignment);
                }
            }
            LocalRole::Leader => {
                // No dials here (see the NON-NEGOTIABLE note above): the
                // glue spawns one supervisor per replica, each dialing in
                // its own task. `spawn_deferred` keeps the engine's
                // writer-thread epoch stamp off this call path too.
                // A row that names this node leader and is the first this
                // process sees of the partition may be the stale one the
                // ledger replays at startup. A node that holds records of it
                // does not take writes on its word: the replicas may have
                // elected another leader since, and what this node
                // acknowledged meanwhile would be cut away when that leader
                // fences it (`open_gate`).
                let gated = previous.is_none() && self.holds_records(&assignment).await;
                match self.leader_factory.spawn_deferred(&assignment, Vec::new()) {
                    Ok(handle) => match self.attach_leader(&key, &assignment, handle, !gated) {
                        Ok(serving) if gated => self.spawn_write_gate(key.clone(), serving),
                        Ok(serving) => serving.claim_term(),
                        // Either a handle another task attached while this
                        // one was blocked, or - when the entry has since
                        // moved on - the handle just spawned here. Stopping
                        // it is not optional: neither `GlueLeaderHandle` nor
                        // `GlueFollowerRunner` implements `Drop`, so a
                        // handle that is merely dropped leaves its feeder
                        // tasks running and still writing to the partition.
                        Err(orphan) => orphan.stop(),
                    },
                    Err(e) => {
                        // The re-stamp above may have left this key holding a
                        // Leader entry with no handle. Drop it - but only if it
                        // is still the entry this call stamped: `preflight`
                        // refuses every publish through a handle-less leader
                        // anyway, and leaving it would make the next assignment
                        // poll compare EQUAL (`Reconcile::Nothing`) and never
                        // retry the spawn.
                        self.remove_if_still_ours(&key, &assignment, new_role);
                        tracing::warn!(error = %e, "replication: leader handle spawn failed");
                    }
                }
            }
            LocalRole::Follower => {
                // Nothing to spawn: the entry only has to EXIST so
                // `accept_stream` has somewhere to attach the `FollowerRunner`
                // once the leader dials in, and the in-place re-stamp above
                // already put it there with the new role and assignment. Only
                // a key that had no entry at all still needs one; another
                // call may have installed one meanwhile
                // (`install_follower_entry`).
                if !restamped {
                    self.install_follower_entry(key, assignment);
                }
            }
        }
        // Reached only when something actually changed - the `unchanged`
        // path above returns first. Wakes anything parked in
        // `await_local_assignment` without waiting for its own re-read tick.
        self.notify_assignments_changed();
    }

    /// The `apply_assignment` path for a key it found no entry for. It may
    /// run concurrently with another call for the same key (the assignment
    /// poll, a step-down, a promotion), so an entry installed since is
    /// judged like any existing entry, not overwritten: overwriting a leader
    /// entry dropped its handle without `stop()`, leaving its feeders
    /// running and its leader writes open.
    fn install_follower_entry(&self, key: PartitionKey, assignment: PartitionAssignment) {
        let displaced = match self.registry.entry(key) {
            dashmap::mapref::entry::Entry::Vacant(vacant) => {
                vacant.insert(PartitionEntry {
                    assignment,
                    role: LocalRole::Follower,
                    leader: None,
                    follower: None,
                    unfollowed_since: Instant::now(),
                    unreconciled: false,
                    cutting: false,
                    leader_heard: false,
                    not_in_sync_logged_at: None,
                    log_read_warned: false,
                    quorum_lost_since: None,
                    abdicated_epoch: None,
                    promised_epoch: 0,
                    promised_to: None,
                    stand_after: None,
                    promotion: PromotionState::Idle,
                    leadership: self.next_leadership(),
                });
                None
            }
            dashmap::mapref::entry::Entry::Occupied(mut occupied) => {
                let e = occupied.get_mut();
                if assignment_superseded(&assignment, &e.assignment) {
                    None
                } else if e.role == LocalRole::Follower
                    && same_follower_term(&assignment, &e.assignment)
                {
                    // Already following this exact term, possibly with a
                    // runner attached since: stopping it would only force a
                    // redial and drop this replica from the ISR.
                    e.assignment = assignment;
                    None
                } else {
                    let leader = e.leader.take();
                    let follower = e.follower.take();
                    if e.role != LocalRole::Follower {
                        e.leadership = self.next_leadership();
                        e.leader_heard = false;
                    }
                    e.assignment = assignment;
                    e.role = LocalRole::Follower;
                    e.unfollowed_since = Instant::now();
                    e.promotion = PromotionState::Idle;
                    Some((leader, follower))
                }
            }
        };
        if let Some((leader, follower)) = displaced {
            if let Some(leader) = leader {
                leader.stop();
            }
            if let Some(follower) = follower {
                follower.stop();
            }
        }
    }

    /// The handle that replaced `wait.handle` as this node's leader for
    /// `key` once `apply_assignment` has attached it, with the `required`
    /// count recomputed from the successor's assignment - or `None` when no
    /// successor may finish a publish begun under the stopped handle, or
    /// `deadline` passes first.
    ///
    /// A rebuild that keeps this node as leader (an epoch bump on the same
    /// node, a replica-set change) stops the old handle, which ends every
    /// quorum wait on it at once. While this node has led the partition
    /// without a break, the record such a publish appended is still at its
    /// offset in this node's log and the successor replicates that log, so
    /// its acks answer the same question. Every condition below guards that
    /// premise:
    /// - `leadership` unchanged: the role never left `Leader`. A fence or
    ///   step-down in between hands the log to another node's authority,
    ///   whose handshake may truncate this node below the waited offset -
    ///   even if this node leads again later, possibly at the very epoch it
    ///   was fenced to.
    /// - no truncation of the local log since the wait began, and the
    ///   successor's log still reaches `next_offset`: the offset names the
    ///   same record.
    /// - at most one term later - the next epoch this node itself would mint
    ///   (`election::epoch_for`): a larger jump means terms passed that this
    ///   node did not lead.
    fn successor_leader(
        &self,
        key: &PartitionKey,
        wait: &AckWait,
        next_offset: u64,
        deadline: Instant,
    ) -> Option<AckWait> {
        loop {
            {
                let entry = self.registry.get(key)?;
                let epoch = entry.assignment.leader_epoch;
                if entry.role != LocalRole::Leader
                    || entry.leadership != wait.leadership
                    || entry.assignment.leader_node_id != self.local_node_id
                    || entry
                        .assignment
                        .epoch_slot(&self.local_node_id)
                        .is_none_or(|slot| epoch > election::epoch_for(wait.epoch, slot))
                {
                    return None;
                }
                // `None` here is the rebuild window: the entry is already
                // re-stamped, the new handle not yet attached.
                if let Some(handle) = entry.leader.as_ref() {
                    if !std::ptr::addr_eq(Arc::as_ptr(handle), Arc::as_ptr(&wait.handle)) {
                        if handle.truncation_count() != wait.truncations
                            || handle.log_end_offset() < next_offset
                        {
                            return None;
                        }
                        return Some(AckWait {
                            handle: Arc::clone(handle),
                            epoch,
                            leadership: entry.leadership,
                            truncations: wait.truncations,
                            replicas: entry.assignment.replicas.len(),
                        });
                    }
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(SUCCESSOR_POLL_INTERVAL);
        }
    }

    /// Drops this node's replication state for `key` - stops the leader
    /// handle and follower runner and removes the entry - once the ledger no
    /// longer lists this node as a replica of it: the topic was deleted
    /// (`reassign(.., &[])`, then the rows themselves), or this node was
    /// moved off the replica set. Without it the entry outlived the topic,
    /// its handles kept running against a dead incarnation, and a recreated
    /// topic's epoch-1 placement was refused as older than the dead
    /// incarnation's last term.
    /// The partitions this node holds replication state for, whoever put
    /// them there (the assignment poll, a `Hello` that found its row, a
    /// promotion).
    pub(crate) fn registered_partitions(&self) -> Vec<PartitionKey> {
        self.registry.iter().map(|e| e.key().clone()).collect()
    }

    pub(crate) fn forget_partition(&self, key: &PartitionKey) {
        if let Some(entry) = self.remove_entry_stopping(key) {
            tracing::info!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                epoch = entry.assignment.leader_epoch,
                role = ?entry.role,
                "replication: dropping a partition this node no longer replicates"
            );
            self.follower_factory.forget_caught_up(&entry.assignment);
            self.notify_assignments_changed();
        }
    }

    /// Takes the entry of `key` out of the registry and stops the handles it
    /// held. Neither `GlueLeaderHandle` nor `GlueFollowerRunner` implements
    /// `Drop`, so a handle that is merely dropped with its entry leaves its
    /// supervisors running: a leader handle keeps redialing the replicas with
    /// the epoch it was built for, and they keep refusing it as stale.
    fn remove_entry_stopping(&self, key: &PartitionKey) -> Option<PartitionEntry> {
        let (_, mut entry) = self.registry.remove(key)?;
        // Outside the registry's guard: `stop()` blocks on the engine's
        // writer thread.
        if let Some(leader) = entry.leader.take() {
            leader.stop();
        }
        if let Some(follower) = entry.follower.take() {
            follower.stop();
        }
        Some(entry)
    }

    /// Puts the leader handle `apply_assignment` just spawned into the
    /// registry entry that same call re-stamped. `Ok` is the handle now
    /// serving, whose term the caller claims once the guard is gone; `Err`
    /// is the handle that must be stopped instead of kept.
    ///
    /// A whole-value `insert` cannot be used here. The re-stamp deliberately
    /// leaves the entry present and writable for the 124-302 ms the old
    /// handle's `stop()` blocks, so `accept_hello` can attach a follower runner
    /// (or fence this node down to `Follower` on a winning peer's `Hello`) in
    /// the meantime. Overwriting the entry with values captured before that
    /// window would drop those handles without stopping them: nothing in
    /// `bus::replication` implements `Drop`, so both `GlueLeaderHandle` and
    /// `GlueFollowerRunner` abort their tasks ONLY inside `stop()` - a dropped
    /// runner keeps consuming its stream and appending to the same partition,
    /// invisible to a registry that believes it is gone.
    ///
    /// The identity check is role plus leader, replica set and epoch rather
    /// than full assignment equality: a concurrent `Reconcile::MetadataOnly`
    /// may legitimately have refreshed `updated_at_ms`/`isr` underneath, and
    /// that does not make this handle stale. Anything more than that means
    /// another call has taken the key over with newer information, and the
    /// handle spawned here is the one to throw away.
    ///
    /// A handle another task already attached for the same term is kept and
    /// the one spawned here is thrown away instead (a promotion and the
    /// assignment poll both install the promotion's own row). Swapping would
    /// stop a leader whose replica streams are already up, and each follower
    /// would see its stream end and hand-shake again - an ISR dip right after
    /// a failover for no reason.
    fn attach_leader(
        &self,
        key: &PartitionKey,
        assignment: &PartitionAssignment,
        handle: Box<dyn LeaderHandle>,
        open: bool,
    ) -> Result<Arc<dyn LeaderHandle>, Arc<dyn LeaderHandle>> {
        let handle: Arc<dyn LeaderHandle> = Arc::from(handle);
        // One `entry` call decides between "occupied" and "vacant" under the
        // shard's lock. Two first assignments of one key (the poll and an
        // accepted `Hello` waiting for its row) both reach this point with no
        // entry; a `get_mut` followed by an `insert` let the second insert
        // replace the first's entry and drop its live leader handle, which then
        // dialed the replicas with its epoch for as long as the process ran.
        match self.registry.entry(key.clone()) {
            dashmap::mapref::entry::Entry::Occupied(mut occupied) => {
                let e = occupied.get_mut();
                if e.role == LocalRole::Leader
                    && e.leader.is_none()
                    && e.assignment.leader_node_id == assignment.leader_node_id
                    && e.assignment.replicas == assignment.replicas
                    && e.assignment.leader_epoch == assignment.leader_epoch
                {
                    if open {
                        handle.open_writes();
                    }
                    e.leader = Some(Arc::clone(&handle));
                    Ok(handle)
                } else {
                    Err(handle)
                }
            }
            dashmap::mapref::entry::Entry::Vacant(vacant) => {
                // No entry: this key never had one (a first assignment, which
                // ran no `stop()` and so raced nothing), or another call
                // removed it, and the next assignment poll reconciles it.
                vacant.insert(PartitionEntry {
                    assignment: assignment.clone(),
                    role: LocalRole::Leader,
                    leader: Some({
                        if open {
                            handle.open_writes();
                        }
                        Arc::clone(&handle)
                    }),
                    follower: None,
                    unfollowed_since: Instant::now(),
                    unreconciled: false,
                    cutting: false,
                    leader_heard: true,
                    not_in_sync_logged_at: None,
                    log_read_warned: false,
                    quorum_lost_since: None,
                    abdicated_epoch: None,
                    promised_epoch: 0,
                    promised_to: None,
                    stand_after: None,
                    promotion: PromotionState::Idle,
                    leadership: self.next_leadership(),
                });
                Ok(handle)
            }
        }
    }

    /// Whether this node's copy of the partition holds any record. A copy that is empty has nothing a stale
    /// leader could acknowledge over, and a partition just created is led from
    /// its first row without waiting for anyone. An unreadable log counts as
    /// held.
    async fn holds_records(&self, assignment: &PartitionAssignment) -> bool {
        let factory = Arc::clone(&self.follower_factory);
        let assignment = assignment.clone();
        match tokio::task::spawn_blocking(move || factory.local_log_position(&assignment)).await {
            Ok(Ok(log)) => log.leo > 0,
            _ => true,
        }
    }

    /// Opens a leader's writes once it is known that nobody leads the
    /// partition above the epoch of its row: a follower has accepted its
    /// `Hello` at that epoch, or a majority of the replicas (this node
    /// counted) answered with a log of their own and none of them has
    /// promised or follows a higher epoch. Until then a publish is refused
    /// with a retryable `NotLeader`. Stops asking when the entry is no longer
    /// this handle's.
    fn spawn_write_gate(&self, key: PartitionKey, handle: Arc<dyn LeaderHandle>) {
        let Some(manager) = self.me.upgrade() else {
            return;
        };
        let started = Instant::now();
        tokio::spawn(async move {
            loop {
                let assignment = match manager.registry.get(&key) {
                    Some(entry)
                        if entry.role == LocalRole::Leader
                            && entry
                                .leader
                                .as_ref()
                                .is_some_and(|serving| Arc::ptr_eq(serving, &handle)) =>
                    {
                        entry.assignment.clone()
                    }
                    _ => return,
                };
                if manager.shutdown.is_cancelled() {
                    return;
                }
                let accepted = handle.isr().iter().any(|n| *n != manager.local_node_id);
                if accepted || manager.nobody_leads_above(&key, &assignment).await {
                    // Re-read under the guard: opened only for the handle that
                    // is still serving.
                    let serving = manager.registry.get(&key).is_some_and(|entry| {
                        entry.role == LocalRole::Leader
                            && entry
                                .leader
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &handle))
                    });
                    if serving {
                        handle.open_writes();
                        handle.claim_term();
                        tracing::info!(
                            org_id = %key.0, topic = %key.1, partition = key.2,
                            epoch = assignment.leader_epoch,
                            after_ms = started.elapsed().as_millis() as u64,
                            "replication: leader writes opened after the restart check"
                        );
                    }
                    return;
                }
                tokio::time::sleep(WRITE_GATE_RETRY).await;
            }
        });
    }

    /// Whether a majority of the replicas, this node counted, answered with a
    /// real log and none of them knows a leader or a promise above this
    /// node's epoch.
    async fn nobody_leads_above(
        &self,
        key: &PartitionKey,
        assignment: &PartitionAssignment,
    ) -> bool {
        let others: Vec<String> = assignment
            .replicas
            .iter()
            .filter(|n| **n != self.local_node_id)
            .cloned()
            .collect();
        let deadline = Instant::now() + self.leo_query_timeout;
        let replies = futures::future::join_all(
            others
                .iter()
                .map(|peer| self.ask_leo(key, peer, None, deadline, Duration::ZERO)),
        )
        .await;
        let epoch = assignment.leader_epoch;
        let mut clean = 1usize;
        for reply in replies.into_iter().flatten() {
            if reply.leader_epoch > epoch || reply.promised_epoch.is_some_and(|p| p > epoch) {
                return false;
            }
            if reply.log_known {
                clean += 1;
            }
        }
        clean >= assignment.replicas.len() / 2 + 1
    }

    /// Removes `key` only while it still holds the entry the calling
    /// `apply_assignment` stamped, and only while nothing has attached to it
    /// since. Same reasoning as `attach_leader`: an unconditional `remove`
    /// would discard a follower runner another task attached during the
    /// blocking window, without stopping it.
    fn remove_if_still_ours(
        &self,
        key: &PartitionKey,
        assignment: &PartitionAssignment,
        role: LocalRole,
    ) {
        // Checked and removed under one lock: a handle attached between a
        // read and a remove would be dropped with the entry, not stopped.
        self.registry.remove_if(key, |_, e| {
            e.role == role
                && e.leader.is_none()
                && e.follower.is_none()
                && e.assignment.leader_node_id == assignment.leader_node_id
                && e.assignment.replicas == assignment.replicas
                && e.assignment.leader_epoch == assignment.leader_epoch
        });
    }

    /// `IrohMeshEvent::PeerDisconnected` handling (PLAN-M2 §1b): an
    /// accelerator, not the only signal - marks every follower runner
    /// whose leader is `node_id` so its own lease watchdog can treat the
    /// lease as expired sooner than the full 3000 ms.
    ///
    /// It also records that the mesh lost the peer, which is what
    /// `node_reachable` and `snapshot` report from then on (unless the peer
    /// keeps sending replication frames).
    pub fn on_peer_disconnected(&self, node_id: &str) {
        {
            let mut peer = self.peers.entry(node_id.to_string()).or_default();
            peer.mesh_up = Some(false);
            peer.down_since = Some(Instant::now());
        }
        self.forget_peer_state(node_id);
        for entry in self.registry.iter() {
            if entry.assignment.leader_node_id == node_id {
                if let Some(follower) = entry.follower.as_ref() {
                    follower.mark_leader_disconnected();
                }
            }
        }
    }

    /// `IrohMeshEvent::PeerConnected`, or the mesh's connected set read at
    /// startup: the peer is up.
    pub fn on_peer_connected(&self, node_id: &str) {
        let mut peer = self.peers.entry(node_id.to_string()).or_default();
        peer.mesh_up = Some(true);
        peer.last_signal = Some(Instant::now());
        drop(peer);
        self.forget_peer_state(node_id);
    }

    /// A peer's refusals are only evidence of the connection they were seen
    /// on: a connect or a disconnect starts them over.
    fn forget_refusals(&self, node_id: &str) {
        self.refusals.retain(|_, r| r.peer != node_id);
    }

    /// Everything remembered about what a peer accepts is evidence of the
    /// process that answered, and a connect or a disconnect may mean a new
    /// one (a restart into an older build): the cached features and the
    /// negative probe answers are dropped, so a peer is asked again before a
    /// request that needs a newer feature (a manual read, a commit) is sent.
    /// The next `Hello` of a leader or a probe records them again.
    fn forget_peer_state(&self, node_id: &str) {
        self.forget_refusals(node_id);
        self.peer_features.remove(node_id);
        self.probe_misses.remove(node_id);
    }

    /// Records the peers the mesh is connected to at startup. Only peers the
    /// event stream has said nothing about are touched: an event handled
    /// before this snapshot was read is newer than it.
    pub fn seed_connected_peers(&self, connected: &[String]) {
        for node_id in connected {
            let mut peer = self.peers.entry(node_id.clone()).or_default();
            if peer.mesh_up.is_none() {
                peer.mesh_up = Some(true);
                peer.last_signal = Some(Instant::now());
                drop(peer);
                self.forget_peer_state(node_id);
            }
        }
    }

    /// Replaces the recorded connection state with the mesh's current one,
    /// for use after missed events (a lagged subscriber): a peer in
    /// `connected` is up, a peer recorded as up that is not in it is down.
    pub fn reconcile_connected_peers(&self, connected: &[String]) {
        for node_id in connected {
            let mut peer = self.peers.entry(node_id.clone()).or_default();
            if peer.mesh_up != Some(true) {
                peer.mesh_up = Some(true);
                peer.last_signal = Some(Instant::now());
                drop(peer);
                self.forget_peer_state(node_id);
            }
        }
        let mut gone: Vec<String> = Vec::new();
        for mut peer in self.peers.iter_mut() {
            if peer.mesh_up == Some(true) && !connected.iter().any(|c| c == peer.key()) {
                peer.mesh_up = Some(false);
                peer.down_since = Some(Instant::now());
                gone.push(peer.key().clone());
            }
        }
        for node_id in gone {
            self.forget_peer_state(&node_id);
        }
    }

    /// What the mesh's events say about peer reachability. A bus connection
    /// accepted from a peer is a sign of life like a heartbeat: the peer's
    /// process is up and reaches this node now. A restarted peer opens bus
    /// connections at once while its mesh session is still silent, and without
    /// this the `T_alone` clock keeps running through the restart.
    ///
    /// It means what a heartbeat means, "the peer's process is up and dialing
    /// us", and no more: it is announced when the connection is accepted, so
    /// one that is then refused at its `Hello` still counts. It feeds the same
    /// clock a heartbeat does (`last_signal`), and moves
    /// `peer_unreachable_for` the same way: with the mesh holding the peer, a
    /// fresh signal puts the clock on the run of refusals, which is positive
    /// proof the peer's bus does not serve the partition and ends the
    /// deference after `T_alone` as it does for a heartbeat. So what this node
    /// may do without the peer is held back by a peer that is up and has not
    /// refused, and never by silence alone.
    pub fn on_mesh_event(&self, event: &IrohMeshEvent) {
        match event {
            IrohMeshEvent::PeerDisconnected { node_id } => self.on_peer_disconnected(node_id),
            IrohMeshEvent::PeerConnected { node_id } => self.on_peer_connected(node_id),
            IrohMeshEvent::HeartbeatReceived { node_id, .. }
            | IrohMeshEvent::BusConnectionAccepted { node_id } => self.note_peer_signal(node_id),
            _ => {}
        }
    }

    /// A mesh heartbeat from `node_id`: the peer is alive right now.
    pub fn note_peer_signal(&self, node_id: &str) {
        self.peers
            .entry(node_id.to_string())
            .or_default()
            .last_signal = Some(Instant::now());
    }

    /// How long ago anything was heard from `node_id`: its latest mesh event
    /// or heartbeat, or the latest frame of a replication stream with it (as
    /// the follower of its partitions, or as their leader).
    fn peer_signal_age(&self, node_id: &str) -> Option<Duration> {
        let mesh = self
            .peers
            .get(node_id)
            .and_then(|p| p.last_signal)
            .map(|at| at.elapsed());
        mesh.into_iter()
            .chain(self.stream_signal_age(node_id))
            .min()
    }

    /// How long ago a replication stream with `node_id` last carried a frame
    /// from it.
    fn stream_signal_age(&self, node_id: &str) -> Option<Duration> {
        self.registry
            .iter()
            .filter_map(|entry| {
                if entry.role == LocalRole::Follower && entry.assignment.leader_node_id == node_id {
                    entry.follower.as_ref().and_then(|f| f.last_frame_age())
                } else if entry.role == LocalRole::Leader
                    && entry.assignment.replicas.iter().any(|r| r == node_id)
                {
                    entry
                        .leader
                        .as_ref()
                        .and_then(|l| l.replica_ack_age(node_id))
                } else {
                    None
                }
            })
            .min()
    }

    /// How long `node_id` has been out of reach of the whole mesh: nothing
    /// heard from it since the later of its last signal and the moment the
    /// mesh reported it gone (never heard from, since this process started).
    /// `None` while the mesh holds a connection to it that still carries a
    /// heartbeat (or an answer to a probe) from the last `HEARTBEAT_STALE`.
    /// A reconnect, a heartbeat or an answer therefore restarts the count,
    /// and a flap never adds up.
    ///
    /// The mesh heartbeat says the process is up, not that its bus is. While
    /// the heartbeat vouches, the peer counts as out of reach only on positive
    /// proof that it does not serve the partition: it answered every probe
    /// "not served here" (no such instance, no log of the partition, a manager
    /// that shut down), or - asked as a leader (`leading_epoch`) - that it does
    /// not lead it at that epoch, and no replication frame from it is arriving.
    /// `refusal` names the partition asked about and whether the peer leads it.
    /// The count runs from the first answer of an unbroken run of refusals
    /// that is still being renewed (`REFUSAL_FRESH`) and began after the last
    /// frame the peer's streams carried; an answer that says the bus serves
    /// ends the run. A probe that gets no answer at all proves nothing, since
    /// the path may be what is down: the run lapses, the heartbeat keeps
    /// vouching, and the refusal to commit is reported.
    fn peer_unreachable_for(
        &self,
        node_id: &str,
        refusal: Option<(&PartitionKey, bool)>,
    ) -> Option<Duration> {
        let Some(peer) = self.peers.get(node_id) else {
            return Some(self.started_at.elapsed());
        };
        if peer.mesh_up == Some(true)
            && peer
                .last_signal
                .is_some_and(|at| at.elapsed() < HEARTBEAT_STALE)
        {
            drop(peer);
            let run = refusal.and_then(|(key, peer_leads)| {
                self.refusals
                    .get(key)
                    .filter(|r| {
                        r.peer == node_id
                            && r.peer_leads == peer_leads
                            && r.confirmed.elapsed() < REFUSAL_FRESH
                    })
                    .map(|r| r.since.elapsed())
            });
            // The run must have begun after the stream's last frame: a bus
            // that was deaf while it loaded and has spoken since is not deaf.
            return run.filter(|age| {
                self.stream_signal_age(node_id)
                    .is_none_or(|frame_age| frame_age > *age)
            });
        }
        let since = [peer.last_signal, peer.down_since]
            .into_iter()
            .flatten()
            .max();
        Some(since.map_or_else(|| self.started_at.elapsed(), |at| at.elapsed()))
    }

    /// Whether this node may act without `node_id`: it has been out of reach
    /// of the whole mesh for `T_alone`.
    fn peer_out_of_the_way(&self, node_id: &str, refusal: Option<(&PartitionKey, bool)>) -> bool {
        self.peer_unreachable_for(node_id, refusal)
            .is_some_and(|age| age >= self.follower_factory.alone_after())
    }

    /// Whether this follower must not stand because its leader may still be
    /// there: at RF 2 it stands alone only once the leader has been out of
    /// reach of the whole mesh for `T_alone`. The replication stream being
    /// down says the stream is down, not the leader; a leader the mesh still
    /// reaches keeps its partition for as long as it does, and refuses (or
    /// does not commit) what it cannot replicate meanwhile. From RF 3 the
    /// majority rule applies unchanged.
    fn leader_may_still_be_there(&self, assignment: &PartitionAssignment) -> bool {
        let leader = &assignment.leader_node_id;
        if leader == &self.local_node_id || assignment.replicas.len() > 2 {
            return false;
        }
        let key: PartitionKey = (
            assignment.org_id.clone(),
            assignment.topic.clone(),
            assignment.partition,
        );
        !self.peer_out_of_the_way(leader, Some((&key, true)))
    }

    /// Whether `node_id` answers: this node itself, a peer the mesh holds a
    /// connection to, or one that sent a replication frame within
    /// `PEER_FRAME_FRESH`. A peer the mesh reports gone is reachable only
    /// while its frames keep arriving.
    fn peer_reachable(&self, node_id: &str) -> bool {
        if node_id == self.local_node_id {
            return true;
        }
        let mesh_up = self.peers.get(node_id).and_then(|p| p.mesh_up);
        // The mesh's own last word does not count once it has reported the
        // peer gone: only a stream that keeps delivering overrules that. A
        // peer it holds a connection to still has to have been heard from.
        match mesh_up {
            // A peer this node shares a replication stream with speaks at
            // least every heartbeat on it, so its silence on the stream
            // counts at the stream's own bound rather than the mesh's looser
            // one: a killed peer is seen gone within the lease, not after the
            // mesh has noticed (20-25 s).
            Some(true) => {
                let fresh = if self.stream_signal_age(node_id).is_some() {
                    PEER_FRAME_FRESH
                } else {
                    MESH_SIGNAL_FRESH
                };
                self.peer_signal_age(node_id)
                    .is_some_and(|age| age <= fresh)
            }
            Some(false) => self
                .stream_signal_age(node_id)
                .is_some_and(|age| age <= PEER_FRAME_FRESH),
            None => self
                .peer_signal_age(node_id)
                .is_some_and(|age| age <= PEER_FRAME_FRESH),
        }
    }

    /// Steps down any partition this node still LEADS after a peer proved
    /// the claim stale (`LeaderHandle::observed_stale_epoch`). Meant to be
    /// called on the same periodic tick as `check_leases`.
    ///
    /// WHY THIS EXISTS SEPARATELY FROM THE LEDGER. `apply_assignment`
    /// already demotes a leader whose materialized row names someone else,
    /// and that is the normal path. It cannot cover the case this method
    /// is for: a node that comes back after a crash reads its OWN stale row
    /// from disk, believes it still leads, and its ledger copy is exactly
    /// what is behind. Nothing local will ever tell it otherwise. The one
    /// authoritative fact it does receive is the refusal its own outbound
    /// `Hello` collects - `StaleEpoch { have }` from a peer already
    /// following a newer epoch. Epochs are minted through the ledger and
    /// only grow, so a strictly higher one is proof, not a hint.
    ///
    /// Until this ran, that proof was thrown away: the supervisor logged it
    /// at `debug`, slept on backoff and dialed again, while the node kept
    /// serving `publish` as leader - writes accepted at an epoch no replica
    /// will ever replicate. Measured in the three-process chaos scenario's
    /// phase 5: the restarted node answered `ROLE Leader { epoch: 2 }` for
    /// the entire 30 s rejoin window while both peers refused it.
    ///
    /// The step-down prefers the ledger's row when it already names the new
    /// leader (the clean path - role, handles and epoch all come from one
    /// place). When it does not, this node still stops leading: it keeps
    /// the replica set, adopts the proven epoch and becomes a `Follower`
    /// with no leader named yet, which is exactly the state `accept_hello`
    /// needs to accept the real leader's dial the moment it arrives.
    pub async fn check_stale_leadership(self: &Arc<Self>) {
        let due: Vec<(PartitionKey, u32)> = self
            .registry
            .iter()
            .filter_map(|entry| {
                if entry.role != LocalRole::Leader {
                    return None;
                }
                let have = entry.leader.as_ref()?.observed_stale_epoch()?;
                (have > entry.assignment.leader_epoch).then(|| (entry.key().clone(), have))
            })
            .collect();
        // Each step-down in a task of its own: it awaits a blocking fence and
        // the cut of the log, which must not hold back the elections and the
        // quorum-lease check that share this tick. One at a time per
        // partition.
        for (key, have) in due {
            if !self.stepping_down.insert(key.clone()) {
                continue;
            }
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                manager.step_down_stale(&key, have).await;
                manager.stepping_down.remove(&key);
            });
        }
    }

    /// Waits until no step-down started by `check_stale_leadership` is running.
    #[cfg(test)]
    async fn settle_step_downs(&self) {
        while !self.stepping_down.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn step_down_stale(&self, key: &PartitionKey, have: u32) {
        let key = key.clone();
        {
            // Either way below, this node leaves a term that is over, and its
            // log may end in a tail no majority ever held. Until that tail is
            // cut (`cut_stepped_down_log`, right after the step-down) it
            // neither stands nor may win anyone's comparison.
            let Some(assignment) = self.registry.get_mut(&key).map(|mut entry| {
                entry.unreconciled = true;
                entry.assignment.clone()
            }) else {
                return;
            };
            // Before anything else: a publish this node admitted as leader
            // of the term now over may still be on its way to the partition
            // (`BusService::publish` admits every partition up front), and
            // must not land after the step-down stamped as that term.
            let factory = Arc::clone(&self.follower_factory);
            let fenced =
                tokio::task::spawn_blocking(move || factory.fence_to_epoch(&assignment, have))
                    .await
                    .map_err(|e| ReplError::Internal(format!("fence task failed: {e}")))
                    .and_then(|r| r);
            if let Err(e) = fenced {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                    "replication: could not fence the partition at the step-down epoch"
                );
            }
            if let Ok(Some(stored)) = self
                .assignments
                .get(&self.instance_id, &key.0, &key.1, key.2)
            {
                if stored.leader_node_id != self.local_node_id && stored.leader_epoch >= have {
                    tracing::warn!(
                        org_id = %key.0, topic = %key.1, partition = key.2,
                        peer_epoch = have, new_leader = %stored.leader_node_id,
                        "replication: stepping down - a peer refused this leader's Hello \
                         with a newer epoch and the ledger already names the new leader"
                    );
                    self.apply_assignment(stored).await;
                    self.cut_stepped_down_log(&key).await;
                    return;
                }
            }
            let Some(mut entry) = self.registry.get_mut(&key) else {
                return;
            };
            if entry.role != LocalRole::Leader || have <= entry.assignment.leader_epoch {
                return; // Raced with a poll apply that already demoted us.
            }
            tracing::warn!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                own_epoch = entry.assignment.leader_epoch, peer_epoch = have,
                "replication: stepping down - a peer refused this leader's Hello with a \
                 newer epoch; this node's own ledger copy does not name the new leader yet"
            );
            // Stopped below, outside the guard: `stop()` makes blocking
            // round trips to the partition's writer.
            let stepped_down = entry.leader.take();
            entry.assignment.leader_epoch = have;
            // Deliberately cleared rather than left pointing at this node:
            // "someone newer leads, and this node does not know who" is the
            // honest state, and `accept_hello` judges an inbound Hello on
            // role + epoch, never on this field.
            entry.assignment.leader_node_id = String::new();
            entry.role = LocalRole::Follower;
            entry.leader_heard = false;
            entry.leadership = self.next_leadership();
            entry.follower = None;
            entry.unfollowed_since = Instant::now();
            entry.promotion = PromotionState::Idle;
            drop(entry);
            if let Some(leader) = stepped_down {
                leader.stop();
            }
            self.notify_assignments_changed();
            self.cut_stepped_down_log(&key).await;
        }
    }

    /// Cuts a stepped-down leader's log back to its committed offset and
    /// only then clears `unreconciled`. Safe without anyone's authority:
    /// everything below the committed offset is on a majority, so what is
    /// left is a prefix of every later term's chain, and what goes was never
    /// acknowledged. Retried from `check_leases` until it succeeds; until
    /// then the entry neither stands nor may win anyone's comparison.
    async fn cut_stepped_down_log(&self, key: &PartitionKey) {
        let assignment = {
            let Some(mut entry) = self.registry.get_mut(key) else {
                return;
            };
            if !entry.unreconciled || entry.role != LocalRole::Follower || entry.cutting {
                return;
            }
            // Under the same guard `accept_hello` judges by: no stream can
            // attach between this check and the cut.
            entry.cutting = true;
            entry.assignment.clone()
        };
        let factory = Arc::clone(&self.follower_factory);
        let cut = tokio::task::spawn_blocking(move || {
            let before = factory.local_log_position(&assignment).ok();
            factory
                .cut_to_committed(&assignment)
                .map(|after| (before, after))
        })
        .await
        .map_err(|e| ReplError::Internal(format!("log cut task failed: {e}")))
        .and_then(|r| r);
        if let Some(mut entry) = self.registry.get_mut(key) {
            entry.cutting = false;
        }
        match cut {
            Ok((before, log)) => {
                if let Some(mut entry) = self.registry.get_mut(key) {
                    entry.unreconciled = false;
                    entry.log_read_warned = false;
                }
                let discarded = before.map_or(0, |b| b.leo.saturating_sub(log.leo));
                if discarded > 0 {
                    // Never silent: records this node held, and may have
                    // acknowledged as the leader, are gone from its log.
                    tracing::error!(
                        org_id = %key.0, topic = %key.1, partition = key.2,
                        discarded, new_leo = log.leo,
                        "replication: a stepped-down leader discarded records above the \
                         committed offset; those held by no other replica are lost"
                    );
                    self.audit
                        .tail_discarded(&key.0, &key.1, key.2, discarded, log.leo);
                }
                tracing::info!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    leo = log.leo, log_epoch = log.epoch,
                    "replication: stepped-down leader cut its log back to the committed offset"
                );
            }
            Err(e) => {
                let first = self
                    .registry
                    .get_mut(key)
                    .map(|mut entry| !std::mem::replace(&mut entry.log_read_warned, true))
                    .unwrap_or(false);
                if first {
                    tracing::warn!(
                        org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                        "replication: could not cut a stepped-down leader's log; it will not \
                         stand until the cut succeeds"
                    );
                } else {
                    tracing::debug!(
                        org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                        "replication: stepped-down log cut still failing"
                    );
                }
            }
        }
    }

    /// Steps down any partition this node leads whose handle has not held
    /// its quorum lease (`LeaderHandle::holds_quorum_lease`) for longer than
    /// the leader lease. Such a leader no longer holds candidates off
    /// (`leading: false`), but as a leader it never stands either - and when
    /// its log is the best one, no follower may win over it
    /// (`AbandonReason::Outranked`). Stepping down makes it an ordinary,
    /// eligible follower: it stands at once and, if its log is still the
    /// best, is elected again at a newer epoch with a working quorum. Meant
    /// for the same periodic tick as `check_leases`.
    pub async fn check_quorum_leases(&self) {
        let lease = self.follower_factory.leader_lease();
        let now = Instant::now();
        let mut due: Vec<(PartitionKey, u64)> = Vec::new();
        for mut entry in self.registry.iter_mut() {
            if entry.role != LocalRole::Leader {
                entry.quorum_lost_since = None;
                continue;
            }
            let Some(holds) = entry.leader.as_ref().map(|l| l.holds_quorum_lease()) else {
                continue;
            };
            if holds {
                entry.quorum_lost_since = None;
                continue;
            }
            let since = *entry.quorum_lost_since.get_or_insert(now);
            if now.saturating_duration_since(since) > lease {
                due.push((entry.key().clone(), entry.leadership));
            }
        }
        for (key, leadership) in due {
            let Some(mut entry) = self.registry.get_mut(&key) else {
                continue;
            };
            // The leadership that lost its quorum, not a later one this node
            // won between the scan and now.
            if entry.role != LocalRole::Leader || entry.leadership != leadership {
                continue;
            }
            tracing::warn!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                epoch = entry.assignment.leader_epoch,
                "replication: stepping down - no quorum of replicas has acknowledged \
                 within the leader lease"
            );
            let handle = entry.leader.take();
            entry.abdicated_epoch = Some(entry.assignment.leader_epoch);
            entry.quorum_lost_since = None;
            entry.role = LocalRole::Follower;
            entry.leader_heard = false;
            entry.leadership = self.next_leadership();
            entry.follower = None;
            // Its own leadership is what just lapsed: no dial is coming to
            // wait for, so it may stand on the next tick.
            entry.unfollowed_since = now
                .checked_sub(self.follower_factory.undialed_lease())
                .unwrap_or(now);
            entry.promotion = PromotionState::Idle;
            drop(entry);
            if let Some(handle) = handle {
                handle.stop();
            }
            self.notify_assignments_changed();
        }
    }

    /// The RF 2 rule for a leader whose follower left its in-sync set: it
    /// commits alone only when the follower is out of the way, which is when
    /// (a) the follower acknowledged an `IsrShrink` notice (sent over a
    /// channel of its own, so it gets through while the stream is down), or
    /// (b) the follower has been out of reach of the whole mesh for `T_alone`.
    /// Until then `acks=all` writes wait and fail (`NotEnoughReplicas`) and
    /// `hw` stays put. A peer the mesh still reaches whose stream does not
    /// return is reported, not overruled. Meant for the same periodic tick as
    /// `check_leases`.
    pub async fn check_alone_rules(self: &Arc<Self>) {
        self.probe_silent_peers();
        let now = Instant::now();
        struct Blocked {
            key: PartitionKey,
            peer: String,
            epoch: u32,
            generation: u64,
            shrink_seq: u64,
            handle: Arc<dyn LeaderHandle>,
        }
        let mut blocked: Vec<Blocked> = Vec::new();
        let mut seen: Vec<PartitionKey> = Vec::new();
        for entry in self.registry.iter() {
            if entry.role != LocalRole::Leader || entry.assignment.replicas.len() != 2 {
                continue;
            }
            let Some(handle) = entry.leader.clone() else {
                continue;
            };
            if handle.isr().len() > 1 || handle.alone_cleared() {
                continue;
            }
            let Some(peer) = entry
                .assignment
                .replicas
                .iter()
                .find(|n| **n != self.local_node_id)
            else {
                continue;
            };
            seen.push(entry.key().clone());
            blocked.push(Blocked {
                key: entry.key().clone(),
                peer: peer.clone(),
                epoch: entry.assignment.leader_epoch,
                generation: entry.assignment.topic_generation,
                shrink_seq: handle.shrink_seq(),
                handle,
            });
        }
        self.alone.retain(|key, _| seen.contains(key));
        for item in blocked {
            if self.peer_out_of_the_way(&item.peer, Some((&item.key, false))) {
                tracing::warn!(
                    org_id = %item.key.0, topic = %item.key.1, partition = item.key.2,
                    peer = %item.peer, epoch = item.epoch,
                    "replication: committing alone - the follower has been out of reach of the \
                     whole mesh for the alone interval"
                );
                item.handle.set_alone_cleared(true);
                self.alone.remove(&item.key);
                continue;
            }
            let (send_notice, in_flight, report) = {
                let mut state = self.alone.entry(item.key.clone()).or_default();
                let since = *state.refusing_since.get_or_insert(now);
                let due = state
                    .notice_at
                    .is_none_or(|at| at.elapsed() >= SHRINK_NOTICE_EVERY)
                    && !state
                        .notice_in_flight
                        .load(std::sync::atomic::Ordering::SeqCst);
                if due {
                    state.notice_at = Some(now);
                    state
                        .notice_in_flight
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let report = self
                    .peer_unreachable_for(&item.peer, Some((&item.key, false)))
                    .is_none()
                    && now.saturating_duration_since(since) >= ALONE_REFUSED_REPORT_AFTER
                    && state
                        .reported_at
                        .is_none_or(|at| at.elapsed() >= ALONE_REFUSED_REPORT_AFTER);
                if report {
                    state.reported_at = Some(now);
                }
                (
                    due,
                    Arc::clone(&state.notice_in_flight),
                    report.then(|| now.saturating_duration_since(since)),
                )
            };
            if let Some(refused_for) = report {
                tracing::error!(
                    org_id = %item.key.0, topic = %item.key.1, partition = item.key.2,
                    peer = %item.peer, refused_for_s = refused_for.as_secs(),
                    "replication: this leader cannot commit alone and its follower is still \
                     reachable on the mesh but not replicating - writes with acks=all are \
                     refused until the stream returns"
                );
                self.audit.alone_refused(
                    &item.key.0,
                    &item.key.1,
                    item.key.2,
                    &item.peer,
                    refused_for.as_secs(),
                );
            }
            if send_notice {
                let manager = Arc::clone(self);
                tokio::spawn(async move {
                    let acked = manager
                        .send_isr_shrink(
                            &item.key,
                            &item.peer,
                            item.epoch,
                            item.generation,
                            item.shrink_seq,
                        )
                        .await;
                    in_flight.store(false, std::sync::atomic::Ordering::SeqCst);
                    if !acked {
                        return;
                    }
                    // Only for the handle that was refusing, at the epoch
                    // the follower acknowledged.
                    let current = manager.registry.get(&item.key).is_some_and(|entry| {
                        entry.role == LocalRole::Leader
                            && entry.assignment.leader_epoch == item.epoch
                            && entry
                                .leader
                                .as_ref()
                                .is_some_and(|serving| Arc::ptr_eq(serving, &item.handle))
                    });
                    // The acknowledgement answers the shrink the notice named: a
                    // follower that came back and a shrink after it make this
                    // one stale, and the follower holds a claim again.
                    if current
                        && item.handle.isr().len() <= 1
                        && item.handle.grant_alone_if_unshrunk(item.shrink_seq)
                    {
                        tracing::warn!(
                            org_id = %item.key.0, topic = %item.key.1, partition = item.key.2,
                            peer = %item.peer, epoch = item.epoch,
                            "replication: committing alone - the follower acknowledged the \
                             in-sync shrink and stands on no claim of this epoch"
                        );
                        manager.alone.remove(&item.key);
                    }
                });
            }
        }
    }

    /// Asks every RF 2 peer over the query channel, which is not the
    /// connection the heartbeat rides, when it shows no life: its mesh
    /// heartbeat has gone quiet, or its bus has (no replication frame, no
    /// answer to an earlier probe). An answer that says the partition is
    /// served there is a sign of life (it restarts the unreachable clock); one
    /// that does not (the instance is not hosted, no log of the partition),
    /// or none at all, leaves the clock running. A peer whose heartbeat alone
    /// is lost stays reachable, and a killed one, whose connection outlives
    /// it, does not.
    ///
    /// Every RF 2 partition shared with a silent peer is asked about, one
    /// probe each: one partition's answer never speaks for another. For a
    /// partition the peer leads the answer must show it leads it
    /// (`leader_may_still_be_there`).
    fn probe_silent_peers(self: &Arc<Self>) {
        // A frame on a stream with the peer since a run began ends the run, even
        // when that stream is gone by the time the run is next consulted.
        self.refusals.retain(|_, r| {
            self.stream_signal_age(&r.peer)
                .is_none_or(|age| age >= r.since.elapsed())
        });
        let mut targets: Vec<(String, PartitionKey, Option<u32>)> = Vec::new();
        for entry in self.registry.iter() {
            if entry.assignment.replicas.len() > 2
                || !entry.assignment.replicas.contains(&self.local_node_id)
            {
                continue;
            }
            let Some(peer) = entry
                .assignment
                .replicas
                .iter()
                .find(|n| **n != self.local_node_id)
            else {
                continue;
            };
            // Only a partition with a decision waiting on the peer is asked
            // about: a leader that may not commit alone, a follower whose
            // leader has gone quiet. The rest add probes and decide nothing.
            let pending = match entry.role {
                LocalRole::Leader => entry
                    .leader
                    .as_ref()
                    .is_some_and(|l| l.isr().len() <= 1 && !l.alone_cleared()),
                LocalRole::Follower => entry.follower.as_ref().is_none_or(|f| {
                    f.last_frame_age()
                        .is_none_or(|age| age >= HEARTBEAT_STALE / 2)
                }),
                _ => false,
            };
            if !pending {
                continue;
            }
            let led_epoch =
                (entry.assignment.leader_node_id == *peer).then_some(entry.assignment.leader_epoch);
            targets.push((peer.clone(), entry.key().clone(), led_epoch));
        }
        // Judged after the registry walk: the streams' silence reads the registry.
        targets.retain(|(peer, ..)| {
            let (mesh_up, heartbeat_quiet) =
                self.peers.get(peer.as_str()).map_or((false, false), |p| {
                    (
                        p.mesh_up == Some(true),
                        p.last_signal
                            .is_some_and(|at| at.elapsed() >= HEARTBEAT_STALE / 2),
                    )
                });
            mesh_up
                && (heartbeat_quiet
                    || self
                        .stream_signal_age(peer)
                        .is_none_or(|age| age >= HEARTBEAT_STALE / 2))
        });
        for (peer, key, led_epoch) in targets {
            let probing = format!("{peer}/{}/{}/{}", key.0, key.1, key.2);
            if !self.probing.insert(probing.clone()) {
                continue;
            }
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                if let Some(reply) = manager.send_probe(&key, &peer).await {
                    manager.note_probe_answer(&peer, &key, &reply, led_epoch);
                }
                manager.probing.remove(&probing);
            });
        }
    }

    /// Records what a probe answer shows about `peer` and the partition `key`.
    /// An answer that carries a real log of the partition is a sign of life (it
    /// restarts the unreachable clock) and ends any run of refusals. One that
    /// does not - the instance is not hosted, the manager shut down - shows
    /// the node is up and does not serve the partition: it extends the run of
    /// refusals the mesh heartbeat stops vouching on (`peer_unreachable_for`).
    /// Asked about a partition the peer leads (`leader_epoch`), an answer must
    /// also say it leads it at that epoch or later.
    fn note_probe_answer(
        &self,
        peer: &str,
        key: &PartitionKey,
        reply: &ReplLeoReply,
        leader_epoch: Option<u32>,
    ) {
        let served = reply.log_known && !reply.instance_unhosted;
        let leads = leader_epoch.map(|epoch| reply.leading && reply.leader_epoch >= epoch);
        let now = Instant::now();
        if served && leads != Some(false) {
            self.peers.entry(peer.to_string()).or_default().last_signal = Some(now);
        }
        if leads == Some(true) {
            self.peers
                .entry(peer.to_string())
                .or_default()
                .leading_reply_at = Some(now);
        }
        let refused = leads.map_or(!served, |leading| !leading);
        if !refused {
            self.refusals.remove(key);
            return;
        }
        let peer_leads = leader_epoch.is_some();
        let mut run = self.refusals.entry(key.clone()).or_insert_with(|| Refusal {
            peer: peer.to_string(),
            peer_leads,
            since: now,
            confirmed: now,
        });
        if run.peer != peer
            || run.peer_leads != peer_leads
            || run.confirmed.elapsed() >= REFUSAL_FRESH
        {
            run.peer = peer.to_string();
            run.peer_leads = peer_leads;
            run.since = now;
        }
        run.confirmed = now;
    }

    /// A `LeoQuery` that changes nothing on the other side, for `probe_silent_peers`.
    async fn send_probe(&self, key: &PartitionKey, peer: &str) -> Option<ReplLeoReply> {
        let query = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: self.instance_id.clone(),
            org_id: key.0.clone(),
            topic: key.1.clone(),
            partition: key.2,
            known_epoch: 0,
            candidate_epoch: None,
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        });
        let exchange = async {
            let (mut recv, mut send) = self.transport.open_query_stream(peer).await.ok()?;
            frames::write_frame(&mut send, &query).await.ok()?;
            match frames::read_frame(&mut recv).await.ok()? {
                ReplFrame::LeoReply(reply) => Some(reply),
                _ => None,
            }
        };
        tokio::time::timeout(self.leo_query_timeout, exchange)
            .await
            .ok()
            .flatten()
    }

    /// Tells `peer`, a follower of the partition this node leads at `epoch`,
    /// that the in-sync set shrank to this leader. `true` when it answered
    /// that it dropped its claim of being caught up with that term.
    async fn send_isr_shrink(
        &self,
        key: &PartitionKey,
        peer: &str,
        epoch: u32,
        generation: u64,
        seq: u64,
    ) -> bool {
        let query = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: self.instance_id.clone(),
            org_id: key.0.clone(),
            topic: key.1.clone(),
            partition: key.2,
            known_epoch: epoch,
            candidate_epoch: None,
            isr_shrink_epoch: Some(epoch),
            isr_shrink_generation: generation,
            isr_shrink_seq: seq,
            leaving_epoch: None,
        });
        let exchange = async {
            let (mut recv, mut send) = self.transport.open_query_stream(peer).await.ok()?;
            frames::write_frame(&mut send, &query).await.ok()?;
            match frames::read_frame(&mut recv).await.ok()? {
                ReplFrame::LeoReply(reply) => Some(reply.isr_shrink_acked),
                _ => None,
            }
        };
        tokio::time::timeout(self.leo_query_timeout, exchange)
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// The follower's side of `send_isr_shrink`: `sender`, the leader of the
    /// partition at `epoch`, says its in-sync set is itself (shrink number
    /// `seq`). This node drops the claim of being caught up with that term, and
    /// keeps it dropped until a heartbeat lists it again and it has reached
    /// the leader's position (`CaughtUp::revoke`), so it cannot stand on it
    /// (`in_sync_since_start`).
    ///
    /// Acknowledged when the claim is gone, or never could be: this node
    /// follows that leader, or holds no entry for the partition at all (it
    /// cannot stand). Not while it is running an election for it or has
    /// promised a newer term than the leader's: an election that read its claim
    /// before this notice must not be outrun by the leader committing alone.
    fn accept_isr_shrink(
        &self,
        key: &PartitionKey,
        sender: &str,
        epoch: u32,
        generation: u64,
        seq: u64,
    ) -> bool {
        let Some(entry) = self.registry.get(key) else {
            return true;
        };
        let promoting = matches!(
            entry.promotion,
            PromotionState::Querying { .. }
                | PromotionState::Proposing { .. }
                | PromotionState::AwaitingMajority { .. }
        );
        if entry.role == LocalRole::Leader
            || entry.assignment.topic_generation != generation
            || entry.assignment.leader_epoch > epoch
            || !entry.assignment.replicas.iter().any(|n| n == sender)
            || promoting
            || self.elections.contains(key)
            || entry.promised_epoch > epoch
        {
            return false;
        }
        self.follower_factory
            .revoke_caught_up(&entry.assignment, epoch, seq);
        true
    }

    /// Scans every `Follower` entry and starts an election for any whose
    /// lease has expired (per `FollowerRunner::lease_expired`) and who is
    /// still in the last known ISR (`election::should_start_election`).
    /// Meant to be called on a periodic tick by whatever owns this
    /// manager's lifecycle (wave 2, `tentaflow/src/main.rs`).
    ///
    /// Only starts the elections: each runs in a task of its own, so one that
    /// waits out a dead peer holds back neither the tick nor another
    /// partition's election. A partition whose election still runs is left
    /// alone by the next tick.
    pub async fn check_leases(self: &Arc<Self>) {
        let uncut: Vec<PartitionKey> = self
            .registry
            .iter()
            .filter(|e| e.unreconciled && e.role == LocalRole::Follower)
            .map(|e| e.key().clone())
            .collect();
        // Each cut in a task of its own (`cutting` keeps a second off the same
        // partition): a slow disk must not hold back the tick's elections, nor
        // the next tick's quorum-lease check.
        for key in uncut {
            let manager = Arc::clone(self);
            tokio::spawn(async move { manager.cut_stepped_down_log(&key).await });
        }
        let now = Instant::now();
        let due: Vec<PartitionKey> = self
            .registry
            .iter_mut()
            .filter_map(|mut entry| {
                if entry.role != LocalRole::Follower
                    || entry.unreconciled
                    || self.elections.contains(entry.key())
                {
                    return None;
                }
                let lease_expired = match entry.follower.as_ref() {
                    Some(follower) => follower.lease_expired(),
                    // No leader has dialed this entry since it last lost its
                    // runner - typically the row of a winner that died before
                    // its first dial. Waiting for a stream that never comes
                    // would leave the partition leaderless for good.
                    None => {
                        entry.unfollowed_since.elapsed() >= self.follower_factory.undialed_lease()
                    }
                };
                // A delay drawn for an earlier expiry is not this one's: left
                // behind, it would already have passed when the lease next
                // runs out and the replicas would stand together again.
                if !lease_expired {
                    entry.stand_after = None;
                }
                let in_isr = self.in_isr_for_election(&entry);
                // `Abandoned` is a finished attempt, not a running one: an
                // election that lost, found no majority or could not propose
                // must stand again on the next expired lease, or a partition
                // whose every candidate lost one round never gets a leader.
                // Only an attempt still in flight (querying, proposing,
                // awaiting its majority) keeps this node out.
                let idle = matches!(
                    entry.promotion,
                    PromotionState::Idle | PromotionState::Abandoned { .. }
                );
                if !idle
                    || !election::should_start_election(lease_expired, in_isr, LocalRole::Follower)
                {
                    return None;
                }
                // Replicas whose leases ran out together stand at random
                // moments within the stagger, so one usually asks before
                // the others and wins without being outbid.
                let at = *entry
                    .stand_after
                    .get_or_insert_with(|| now + self.election_delay(false));
                if now < at {
                    return None;
                }
                entry.stand_after = None;
                Some(entry.key().clone())
            })
            .collect();
        // Together, not one after another: each may wait out a dead peer's
        // dial, and the partitions of one leader all fail at once. Not behind
        // a barrier either: the tick returns at once, and a partition that
        // falls due while another's election still waits starts at the next.
        for key in due {
            if !self.elections.insert(key.clone()) {
                continue;
            }
            let guard = ElectionGuard {
                elections: Arc::clone(&self.elections),
                key: key.clone(),
            };
            let manager = Arc::clone(self);
            let shutdown = self.shutdown.clone();
            tokio::spawn(async move {
                let _guard = guard;
                let Ok(_slot) = manager.election_slots.clone().acquire_owned().await else {
                    return;
                };
                tokio::select! {
                    _ = shutdown.cancelled() => {}
                    _ = manager.run_election(key) => {}
                }
            });
        }
    }

    /// Waits until no election started by `check_leases` is running.
    #[cfg(test)]
    async fn settle_elections(&self) {
        while !self.elections.is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Forces an election attempt for one partition regardless of lease
    /// state - used by `check_leases` and directly by tests.
    ///
    /// Two rounds of `LeoQuery`, Raft's pre-vote and vote. The first asks
    /// for no promise: a candidacy that would defer or lose ends there, and
    /// has fenced nobody out - a promise made to a candidate that then
    /// defers would only cut off the leader it defers to. Only a candidacy
    /// that would propose asks again, this time for promises
    /// (`ReplLeoQuery::candidate_epoch`), and it proposes on what that second
    /// round reports: logs read after every replier promised its term.
    pub async fn run_election(&self, key: PartitionKey) {
        if self.canvass(&key, false).await.is_none() {
            return;
        }
        // Not proposing yet: a vote round that stops before stepping (its
        // promise could not be made, its log could not be read) must leave
        // the entry free to stand on the next lease tick.
        self.set_promotion(&key, PromotionState::Idle);
        let Some((state, proposed)) = self.canvass(&key, true).await else {
            return;
        };

        // The canvass ran on the view this node had when the lease ran out;
        // the ledger may hold a newer claim by now (a transfer's row the
        // assignment poll has not applied). Proposing over it would give the
        // stale replica order the later HLC, so the row would be replaced
        // everywhere, and the failover would be recorded for a handover.
        if self.yield_to_settled_row(&key, &proposed).await {
            self.set_promotion(&key, PromotionState::Idle);
            return;
        }
        // A leader whose stream is live now: the leader this candidacy
        // replaces is back.
        if self.leader_arrived_since(&key) {
            self.set_promotion(&key, PromotionState::Idle);
            return;
        }
        self.own_proposals
            .insert(key.clone(), proposed.updated_at_ms);

        let majority_deadline = Instant::now() + self.majority_await_timeout;
        let state = match self.assignments.propose(proposed.clone()) {
            Ok(op_id) => {
                let (next, _) = state.step(PromotionEvent::Proposed {
                    op_id,
                    deadline: majority_deadline,
                });
                next
            }
            Err(_) => {
                let (next, _) = state.step(PromotionEvent::ProposeFailed);
                self.set_promotion(&key, next);
                return;
            }
        };
        self.set_promotion(&key, state.clone());
        let PromotionState::AwaitingMajority { op_id, .. } = state else {
            return;
        };

        let mut state = state;
        loop {
            let acked = self.ledger.admitted_by(op_id);
            let (next, actions) = state.step(PromotionEvent::AckObserved { acked });
            state = next;
            if !actions.is_empty() {
                self.set_promotion(&key, state.clone());
                self.execute_promotion_actions(&key, &proposed, actions)
                    .await;
                return;
            }
            let now = Instant::now();
            if now >= majority_deadline {
                let (next, _) = state.step(PromotionEvent::Timeout {
                    now,
                    now_ms: now_ms(),
                });
                self.set_promotion(&key, next);
                return;
            }
            tokio::time::sleep(Duration::from_millis(20).min(majority_deadline - now)).await;
        }
    }

    /// Whether the local ledger already holds a claim that this candidacy
    /// must not propose over: a higher epoch, or the same epoch minted by
    /// another op for this node (a transfer) or won by a lower node id. The
    /// claim is applied, as the assignment poll would. A row that is this
    /// node's own earlier attempt at the term is no obstacle: the candidacy
    /// is retried.
    async fn yield_to_settled_row(
        &self,
        key: &PartitionKey,
        proposed: &PartitionAssignment,
    ) -> bool {
        let Ok(Some(stored)) = self
            .assignments
            .get(&self.instance_id, &key.0, &key.1, key.2)
        else {
            return false;
        };
        if stored.topic_generation != proposed.topic_generation {
            return false;
        }
        let own = self
            .own_proposals
            .get(key)
            .is_some_and(|ms| *ms == stored.updated_at_ms);
        let settled = stored.leader_epoch > proposed.leader_epoch
            || (stored.leader_epoch == proposed.leader_epoch
                && !own
                && stored.leader_node_id <= self.local_node_id);
        if !settled {
            return false;
        }
        tracing::info!(
            org_id = %key.0, topic = %key.1, partition = key.2,
            stored_leader = %stored.leader_node_id,
            stored_epoch = stored.leader_epoch,
            proposed_epoch = proposed.leader_epoch,
            "replication: not proposing - the ledger already holds a claim at or above \
             this candidacy's epoch"
        );
        self.apply_assignment(stored).await;
        true
    }

    /// One `LeoQuery` round of `run_election`, `vote` asking every replier -
    /// and this node's own partition first - to promise the candidacy's
    /// epoch. Returns the proposal a candidacy that would propose makes;
    /// every other outcome is recorded on the entry's promotion state.
    async fn canvass(
        &self,
        key: &PartitionKey,
        vote: bool,
    ) -> Option<(PromotionState, PartitionAssignment)> {
        let (assignment, promised, election_isr) = self.registry.get(key).map(|e| {
            (
                e.assignment.clone(),
                e.promised_epoch,
                self.isr_for_election(&e),
            )
        })?;
        let Some(slot) = assignment.epoch_slot(&self.local_node_id) else {
            // Only a set adopted from a leader's Hello, ahead of its ledger
            // row, can name this node without a slot; the row brings one.
            tracing::debug!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                "replication: not standing - this node holds no epoch slot in its placement yet"
            );
            return None;
        };
        if self.leader_may_still_be_there(&assignment) {
            tracing::debug!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                leader = %assignment.leader_node_id,
                "replication: not standing - the leader has not been out of reach of the \
                 mesh for the alone interval; only its replication stream may be down"
            );
            self.set_promotion(key, PromotionState::Idle);
            return None;
        }
        // Not provably in sync: this node may stand only when every other
        // replica answered (below), which shows none of them leads or holds
        // more. A restart of the whole replica set passes; a node that cannot
        // reach a live leader does not.
        let in_sync = self
            .registry
            .get(key)
            .is_some_and(|entry| self.in_sync_since_start(&entry));
        let epoch = election::candidacy_epoch(assignment.leader_epoch, promised, slot);
        // Raft's vote for itself, before its own log is read: a leader of an
        // earlier term appending here after that read would leave this
        // candidacy judging a log it no longer has. A node outside the ISR
        // never stands (`AbandonReason::NotInIsr`) and promises nothing.
        //
        // It comes before hearing the repliers, so a replier reporting a live
        // leader - which then makes this candidacy defer - finds this node
        // already refusing that leader's `Hello`s below `epoch`; the leader
        // steps down on the refusal. Raft pays the same for a candidate that
        // raises its term. The pre-vote makes it rare: this round only runs
        // when the first one found nobody to defer to (logged below).
        let self_id = self.local_node_id.clone();
        if vote && election_isr.iter().any(|m| m == &self.local_node_id) {
            match self.promise_term(key, &assignment, epoch, &self_id).await {
                Promise::Made(recognized) if recognized > epoch => {
                    tracing::debug!(
                        org_id = %key.0, topic = %key.1, partition = key.2,
                        epoch, recognized,
                        "replication: not standing - this node already promised a newer term"
                    );
                    self.set_promotion(
                        key,
                        PromotionState::Abandoned {
                            reason: AbandonReason::NewerTerm { epoch: recognized },
                        },
                    );
                    return None;
                }
                Promise::Made(_) => {}
                Promise::LeaderLive => {
                    self.set_promotion(key, PromotionState::Idle);
                    return None;
                }
                Promise::Declined | Promise::Failed => return None,
            }
        }
        let runner_log = self.registry.get(key).and_then(|e| {
            e.follower.as_ref().map(|f| LogPosition {
                epoch: f.log_epoch(),
                leo: f.leo(),
                committed: f.committed(),
            })
        });
        let own = match runner_log {
            Some(log) => log,
            None => match self.local_log_position(&assignment).await {
                Ok(log) => {
                    if let Some(mut entry) = self.registry.get_mut(key) {
                        entry.log_read_warned = false;
                    }
                    log
                }
                Err(e) => {
                    // Retried on every lease tick (500 ms) for as long as the
                    // cause lasts: say it once, then keep it at debug.
                    let first = self
                        .registry
                        .get_mut(key)
                        .map(|mut entry| !std::mem::replace(&mut entry.log_read_warned, true))
                        .unwrap_or(false);
                    if first {
                        tracing::warn!(
                            org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                            "replication: not standing for election - the local log of this \
                             partition could not be read"
                        );
                    } else {
                        tracing::debug!(
                            org_id = %key.0, topic = %key.1, partition = key.2, error = %e,
                            "replication: still not standing for election - local log unreadable"
                        );
                    }
                    return None;
                }
            },
        };

        // Computed BEFORE stepping so the event's own `leo_query_deadline`
        // and this function's wait loop agree on exactly the same instant
        // - `election.rs` never invents a deadline of its own from a
        // hardcoded constant (see `PromotionEvent::LeaseExpired`'s doc).
        let leo_deadline = Instant::now() + self.leo_query_timeout;
        let event = PromotionEvent::LeaseExpired {
            instance_id: assignment.instance_id.clone(),
            org_id: key.0.clone(),
            topic: key.1.clone(),
            partition: key.2,
            topic_generation: assignment.topic_generation,
            self_id: self.local_node_id.clone(),
            epoch,
            vote,
            own,
            isr: election_isr,
            replicas: assignment.replicas.clone(),
            leo_query_deadline: leo_deadline,
        };
        let (mut state, actions) = PromotionState::Idle.step(event);
        self.set_promotion(key, state.clone());
        let Some(PromotionAction::SendLeoQuery { to, epoch }) = actions.into_iter().next() else {
            return None; // Abandoned{NotInIsr} - nothing to query.
        };
        let candidacy = vote.then_some(epoch);

        // Every peer is asked at once, each within the same `leo_deadline`.
        // Asked one after another, a dead peer's dial - which has no timeout
        // of its own - burned the whole budget before the live ones were
        // asked; with a majority of logs now required
        // (`AbandonReason::TooFewReplies`), that turned a crashed leader
        // sitting first in `replicas` into an election nobody could win.
        // At RF <= 2 a lone replica acts alone (`election::availability_quorum`),
        // so a pre-vote that heard nobody deposes a leader that may be alive
        // behind a link merely slow to (re)connect: a QUIC connection that
        // died with a restart or a rebalance takes seconds to dial again over
        // a poor path, far more than `leo_query_timeout`. The pre-vote
        // therefore gives the peer `patience` more before silence counts as
        // death, asking again when an attempt fails at once. A crashed peer
        // never answers either, so that wait is added to its failover - in
        // parallel for every partition asking, whose queries share one dial
        // per peer (`Transport::open_query_stream`) - and only in the
        // pre-vote: a vote round has promised its term already.
        let patience = self.follower_factory.lone_candidate_probe();
        let patience = if !vote && assignment.replicas.len() <= 2 {
            patience
        } else {
            Duration::ZERO
        };
        let replies = futures::future::join_all(to.into_iter().map(|peer| async move {
            let reply = self
                .ask_leo(key, &peer, candidacy, leo_deadline, patience)
                .await;
            if let Some(reply) = &reply {
                if reply.leading {
                    self.peers.entry(peer.clone()).or_default().leading_reply_at =
                        Some(Instant::now());
                }
            }
            (peer, reply)
        }))
        .await;

        // A reply counts toward showing that no live leader holds more only
        // when it carries a real log and, in a vote, is bound to this term:
        // a peer whose bus is not up yet answers with zeros that look like an
        // empty log (`ReplLeoReply::log_known`), and one that promised nothing
        // may still follow a leader of an earlier term.
        let counts = |reply: &ReplLeoReply| {
            reply.log_known && (!vote || reply.promised_epoch.is_some_and(|p| p >= epoch))
        };
        // Only where one replica may win alone (`availability_quorum` of 1,
        // RF <= 2). From RF 3 a candidate needs a majority of the logs bound to
        // its term, which already keeps it from replacing one that holds
        // acknowledged records, and demanding every replica would block a
        // partition for good whenever one never returns.
        let wins_alone = election::availability_quorum(assignment.replicas.len()) == 1;
        if !in_sync
            && wins_alone
            && replies
                .iter()
                .any(|(_, reply)| !reply.as_ref().is_some_and(counts))
        {
            let first = self
                .registry
                .get_mut(key)
                .map(|mut entry| {
                    let due = entry
                        .not_in_sync_logged_at
                        .is_none_or(|at| at.elapsed() >= NOT_IN_SYNC_LOG_EVERY);
                    if due {
                        entry.not_in_sync_logged_at = Some(Instant::now());
                    }
                    due
                })
                .unwrap_or(false);
            if first {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    "replication: not standing - this node has not caught up with a leader \
                     since it started and a replica did not answer, so a live leader may \
                     hold records this log lacks; the partition waits for a caught-up replica"
                );
            }
            self.set_promotion(key, PromotionState::Idle);
            return None;
        }
        // A leader whose stream came up while the queries were out is the
        // answer this candidacy was waiting for: the leader is there.
        if self.leader_arrived_since(key) {
            self.set_promotion(key, PromotionState::Idle);
            return None;
        }
        let all_counted = replies
            .iter()
            .all(|(_, reply)| reply.as_ref().is_some_and(counts));
        let mut deferral = None;
        let mut answered = 0usize;
        for (peer, reply) in replies {
            let Some(reply) = reply else {
                continue;
            };
            if reply.log_known {
                answered += 1;
            }
            if deferral.is_none() {
                deferral = election_deferral(&reply, assignment.leader_epoch)
                    .map(|reason| (peer.clone(), reason));
            }
            let (next, _) = state.step(PromotionEvent::LeoReply {
                node_id: peer,
                log: LogPosition {
                    // A peer that predates `log_epoch` reports only its
                    // assignment epoch, never below its log's.
                    epoch: reply.log_epoch.unwrap_or(reply.leader_epoch),
                    leo: reply.leo,
                    // A peer that predates `committed` knows only `hw`.
                    committed: reply.committed.unwrap_or(reply.hw),
                },
                in_isr: reply.in_isr,
                can_stand: !reply.ineligible,
                promised: reply.promised_epoch,
                promises: reply.promises,
            });
            state = next;
        }

        // A replier promised a newer candidacy: this node adopts that term,
        // so a leader of an earlier one is refused here too, and it stands
        // above it next time.
        if let PromotionState::Abandoned {
            reason: AbandonReason::NewerTerm { epoch: newer },
        } = &state
        {
            if let Some(mut entry) = self.registry.get_mut(key) {
                if entry.assignment.topic_generation == assignment.topic_generation
                    && entry.promised_epoch < *newer
                {
                    entry.promised_epoch = *newer;
                    entry.promised_to = None;
                }
                // Outbid: standing again at once would only outbid back.
                entry.stand_after = Some(Instant::now() + self.election_delay(true));
            }
            tracing::debug!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                epoch, newer,
                "replication: not standing this round - a replica promised a newer term"
            );
            self.set_promotion(key, state);
            return None;
        }

        // `Idle`: a deferral is not a failed attempt, and the next lease tick
        // simply retries (`check_leases` restarts from `Idle` and from
        // `Abandoned` alike). It never delays a real failover: a crashed or
        // partitioned leader does not answer at all.
        if let Some((peer, reason)) = deferral {
            if vote {
                // The pre-vote found nobody to defer to, the vote does: this
                // node already promised its epoch, so the leader it defers
                // to is refused here from now on and will step down.
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    peer = %peer, epoch, reason,
                    "replication: deferring after promising its own term; a live \
                     leader below it will be refused by this node"
                );
            } else {
                tracing::debug!(
                    org_id = %key.0,
                    topic = %key.1,
                    partition = key.2,
                    peer = %peer,
                    own_epoch = assignment.leader_epoch,
                    reason,
                    "replication: deferring election"
                );
            }
            self.set_promotion(key, PromotionState::Idle);
            return None;
        }

        // The claim is read again: a leader's shrink notice that was
        // acknowledged while the queries were out (before this round's
        // promise could hold it off) took it away.
        if wins_alone
            && !all_counted
            && !self
                .registry
                .get(key)
                .is_some_and(|entry| self.in_sync_since_start(&entry))
        {
            self.set_promotion(key, PromotionState::Idle);
            return None;
        }

        // Nobody answered, and this node has not heard the leader since it
        // started: silence on a link that may merely be slow to come up is no
        // proof the leader is gone. Ask again on the next tick.
        if !vote
            && answered == 0
            && !self.leader_heard(key)
            && self.within_restart_grace(&assignment.leader_node_id)
        {
            tracing::debug!(
                org_id = %key.0, topic = %key.1, partition = key.2,
                "replication: not standing - no replica answered and this node has not \
                 heard the leader since it started"
            );
            self.set_promotion(key, PromotionState::Idle);
            return None;
        }

        let (state, actions) = state.step(PromotionEvent::Timeout {
            now: Instant::now().max(leo_deadline),
            now_ms: now_ms(),
        });
        self.set_promotion(key, state.clone());
        let Some(PromotionAction::ProposeAssignment(proposed)) = actions.into_iter().next() else {
            if let PromotionState::Abandoned { reason } = &state {
                tracing::debug!(
                    org_id = %key.0, topic = %key.1, partition = key.2, ?reason,
                    "replication: not standing this round"
                );
            }
            return None;
        };
        // The pure state machine proposes this node's term; the slot map
        // the term was dealt from goes with it, so the row that lands keeps
        // every slot - this node's own included - where it was.
        let proposed = PartitionAssignment {
            epoch_slots: assignment.resolved_epoch_slots(),
            ..proposed
        };
        Some((state, proposed))
    }

    /// Whether this node can show that its copy of `entry`'s partition holds
    /// what the leader acknowledged: it caught up with a leader since the
    /// process started (or led itself), and the last in-sync set that leader
    /// reported - when there was one - still named it. The persisted
    /// placement cannot show it: a leader's ISR shrink is local, so the row
    /// keeps naming a replica that was down for minutes. Without it a node
    /// that restarted behind its leader would stand over a live one, win at
    /// RF <= 2 without anyone's consent, and replace the log with its shorter
    /// one - losing writes that were answered 200.
    fn in_sync_since_start(&self, entry: &PartitionEntry) -> bool {
        self.follower_factory
            .caught_up_since_start(&entry.assignment)
            && entry
                .follower
                .as_ref()
                .and_then(|f| f.leader_isr())
                .is_none_or(|isr| isr.iter().any(|n| n == &self.local_node_id))
    }

    /// Whether this node is in the in-sync set an election of `entry` goes by:
    /// the persisted row's, or the one the leader last reported on its stream.
    /// The row is written only when a leader is placed, so a replica that was
    /// away at that moment stays missing from it for as long as that leader
    /// lives, however long it has been caught up since; the leader's own
    /// heartbeat names it. Without this such a replica never stands when that
    /// leader dies.
    fn in_isr_for_election(&self, entry: &PartitionEntry) -> bool {
        entry
            .assignment
            .isr
            .iter()
            .any(|n| n == &self.local_node_id)
            || entry
                .follower
                .as_ref()
                .and_then(|f| f.leader_isr())
                .is_some_and(|isr| isr.iter().any(|n| n == &self.local_node_id))
    }

    /// The in-sync set an election of `entry` is judged against: the row's,
    /// with the members the leader last reported added.
    fn isr_for_election(&self, entry: &PartitionEntry) -> Vec<String> {
        let mut isr = entry.assignment.isr.clone();
        if let Some(reported) = entry.follower.as_ref().and_then(|f| f.leader_isr()) {
            for node in reported {
                if !isr.contains(&node) && entry.assignment.replicas.contains(&node) {
                    isr.push(node);
                }
            }
        }
        isr
    }

    fn leader_heard(&self, key: &PartitionKey) -> bool {
        self.registry.get(key).is_some_and(|e| e.leader_heard)
    }

    /// A leader's stream is bound to `key` and its lease is running. A
    /// `Hello` that was accepted and whose stream ended again proves nothing:
    /// a leader that restarts in a loop must not hold off a failover for good.
    fn leader_arrived_since(&self, key: &PartitionKey) -> bool {
        self.registry
            .get(key)
            .is_some_and(|e| e.follower.as_ref().is_some_and(|f| !f.lease_expired()))
    }

    /// One `LeoQuery` to `peer` with the patience the pre-vote has for it.
    ///
    /// Without patience (`Duration::ZERO`) the answer must arrive by
    /// `leo_deadline`. With it, the query is kept going until `leo_deadline +
    /// patience`: the dial already running is waited for, and an attempt that
    /// fails at once (connection refused, stream reset) is made again after
    /// `LEO_RETRY_BACKOFF`, because a peer that is restarting refuses
    /// connections for a moment and then answers.
    async fn ask_leo(
        &self,
        key: &PartitionKey,
        peer: &str,
        candidacy: Option<u32>,
        leo_deadline: Instant,
        patience: Duration,
    ) -> Option<ReplLeoReply> {
        let give_up_at = if patience.is_zero() {
            leo_deadline
        } else {
            leo_deadline + patience
        };
        let mut query = Box::pin(self.query_leo(key, peer, candidacy));
        loop {
            match tokio::time::timeout_at(give_up_at.into(), &mut query).await {
                Ok(Some(reply)) => return Some(reply),
                Err(_) => return None,
                Ok(None) if patience.is_zero() => return None,
                Ok(None) => {
                    let retry_at = Instant::now() + LEO_RETRY_BACKOFF;
                    if retry_at >= give_up_at {
                        return None;
                    }
                    tokio::time::sleep_until(retry_at.into()).await;
                    query = Box::pin(self.query_leo(key, peer, candidacy));
                }
            }
        }
    }

    /// Whether the restart grace still holds this node back from standing
    /// against `leader`: `restart_stand_grace` from the process start, and up
    /// to twice that while there is evidence the leader is alive - the mesh
    /// reports it connected or heartbeating, or it answered a `LeoQuery` as
    /// the leader a moment ago.
    fn within_restart_grace(&self, leader: &str) -> bool {
        let evidence = self.leader_alive_evidence(leader);
        restart_grace_open(
            self.started_at.elapsed(),
            self.follower_factory.restart_stand_grace(),
            evidence,
        )
    }

    fn leader_alive_evidence(&self, leader: &str) -> bool {
        // A mesh connection counts only with a signal behind it
        // (`peer_reachable`): the bare flag outlives a peer that stopped
        // answering.
        self.peer_reachable(leader)
            || self.peers.get(leader).is_some_and(|p| {
                p.last_signal
                    .is_some_and(|at| at.elapsed() < LEADER_EVIDENCE_FRESH)
                    || p.leading_reply_at
                        .is_some_and(|at| at.elapsed() < LEADER_EVIDENCE_FRESH)
            })
    }

    /// Promises `epoch` to `candidate` on this node's partition of
    /// `assignment` (`FollowerRunnerFactory::fence_to_epoch`) and records it
    /// on the entry. Reserved under the registry guard first, so of two
    /// candidates asking for one epoch at once only the first is promised
    /// it. A promise made earlier and newer than `epoch` is reported as is.
    /// On the blocking pool: the fence persists partition meta. A partition
    /// that cannot be opened is retried on every lease tick, so it is
    /// reported once, like an unreadable log
    /// (`PartitionEntry::log_read_warned`).
    async fn promise_term(
        &self,
        key: &PartitionKey,
        assignment: &PartitionAssignment,
        epoch: u32,
        candidate: &str,
    ) -> Promise {
        let previous = {
            let Some(mut entry) = self.registry.get_mut(key) else {
                return Promise::Failed;
            };
            if entry.assignment.topic_generation != assignment.topic_generation {
                return Promise::Failed;
            }
            // This node's own candidacy: a leader's stream accepted before this
            // reservation (`accept_hello` refuses what comes after it) makes
            // the candidacy moot. Judged under the same guard, so no `Hello`
            // lands between the check and the promise.
            if candidate == self.local_node_id
                && entry.follower.as_ref().is_some_and(|f| !f.lease_expired())
            {
                return Promise::LeaderLive;
            }
            // Nor does a candidacy that the entry has outlived: the row this
            // node stood on is no longer the entry's, or the node leads by a
            // placement it did not win by an election of its own (a transfer
            // named it the leader while the election ran). The promise fences the
            // local partition at `epoch`, above the term the entry now leads
            // at, and the stamp of that term is then refused as stale: the
            // partition would refuse every write until the next move.
            if candidate == self.local_node_id
                && (entry.assignment.leader_epoch != assignment.leader_epoch
                    || entry.assignment.leader_node_id != assignment.leader_node_id
                    || (entry.role == LocalRole::Leader
                        && self
                            .own_proposals
                            .get(key)
                            .is_none_or(|ms| *ms != entry.assignment.updated_at_ms)))
            {
                return Promise::LeaderLive;
            }
            if entry.promised_epoch > epoch {
                return Promise::Made(entry.promised_epoch);
            }
            if entry.promised_epoch == epoch
                && entry
                    .promised_to
                    .as_deref()
                    .is_some_and(|to| to != candidate)
            {
                return Promise::Declined;
            }
            let previous = (entry.promised_epoch, entry.promised_to.clone());
            entry.promised_epoch = epoch;
            entry.promised_to = Some(candidate.to_string());
            previous
        };
        let factory = Arc::clone(&self.follower_factory);
        let target = assignment.clone();
        let fenced = tokio::task::spawn_blocking(move || factory.fence_to_epoch(&target, epoch))
            .await
            .map_err(|e| ReplError::Internal(format!("fence task failed: {e}")))
            .and_then(|r| r);
        match fenced {
            Ok(recognized) => {
                if recognized > epoch {
                    // The partition had promised a newer term already (a
                    // restart forgot it in memory): whom to is unknown.
                    if let Some(mut entry) = self.registry.get_mut(key) {
                        if entry.promised_epoch < recognized {
                            entry.promised_epoch = recognized;
                            entry.promised_to = None;
                        }
                    }
                }
                Promise::Made(recognized)
            }
            Err(e) => {
                // Not promised after all: the reservation goes, or it would
                // refuse a live leader below `epoch` that no durable promise
                // forbids, and that leader would step down for nothing.
                let first = self
                    .registry
                    .get_mut(key)
                    .map(|mut entry| {
                        if entry.promised_epoch == epoch
                            && entry.promised_to.as_deref() == Some(candidate)
                        {
                            (entry.promised_epoch, entry.promised_to) = previous;
                        }
                        !std::mem::replace(&mut entry.log_read_warned, true)
                    })
                    .unwrap_or(false);
                if first {
                    tracing::warn!(
                        org_id = %key.0, topic = %key.1, partition = key.2, epoch, error = %e,
                        "replication: could not promise a term on the local partition; \
                         this node neither stands nor answers candidates until it can"
                    );
                } else {
                    tracing::debug!(
                        org_id = %key.0, topic = %key.1, partition = key.2, epoch, error = %e,
                        "replication: promising a term on the local partition still fails"
                    );
                }
                Promise::Failed
            }
        }
    }

    async fn query_leo(
        &self,
        key: &PartitionKey,
        peer: &str,
        candidate_epoch: Option<u32>,
    ) -> Option<ReplLeoReply> {
        let (mut recv, mut send) = self.transport.open_query_stream(peer).await.ok()?;
        let known_epoch = self
            .registry
            .get(key)
            .map(|e| e.assignment.leader_epoch)
            .unwrap_or(0);
        let query = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: self.instance_id.clone(),
            org_id: key.0.clone(),
            topic: key.1.clone(),
            partition: key.2,
            known_epoch,
            candidate_epoch,
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        });
        frames::write_frame(&mut send, &query).await.ok()?;
        match frames::read_frame(&mut recv).await.ok()? {
            // `leader_epoch` was already on the wire and simply discarded here;
            // `run_election` uses it as proof that this node's assignment view
            // is merely stale.
            ReplFrame::LeoReply(r) => Some(r),
            _ => None,
        }
    }

    /// The epoch a placement of `assignment` led by `leader` is proposed at:
    /// the first of `leader`'s own (`election::epoch_for`) after both the
    /// term `assignment` names and the newest term this node promised -
    /// never a number another leader could mint from the same term.
    fn next_term(
        &self,
        key: &PartitionKey,
        assignment: &PartitionAssignment,
        leader: &str,
    ) -> Result<u32, ReplError> {
        let promised = self
            .registry
            .get(key)
            .map(|e| e.promised_epoch)
            .unwrap_or(0);
        let slot = assignment.epoch_slot(leader).ok_or_else(|| {
            ReplError::Internal(format!(
                "{}/{}/{}: {leader} holds no epoch slot in the proposed placement",
                key.0, key.1, key.2
            ))
        })?;
        Ok(election::epoch_for(
            assignment.leader_epoch.max(promised),
            slot,
        ))
    }

    /// The newest row of `key` this node knows: the ledger's materialized
    /// row - which a proposal made here reaches at once - unless the
    /// registry already follows a newer claim (a `Hello` adopted ahead of
    /// its row).
    fn current_row(&self, key: &PartitionKey) -> Option<PartitionAssignment> {
        let held = self.registry.get(key).map(|e| e.assignment.clone());
        let stored = self
            .assignments
            .get(&self.instance_id, &key.0, &key.1, key.2)
            .ok()
            .flatten();
        match (held, stored) {
            (Some(held), Some(stored)) if assignment_superseded(&stored, &held) => Some(held),
            (held, stored) => stored.or(held),
        }
    }

    /// A random delay in `[0, election_stagger)` - plus one whole stagger
    /// after an outbid candidacy, so the winner's dial usually lands first.
    fn election_delay(&self, outbid: bool) -> Duration {
        let stagger = self.follower_factory.election_stagger();
        let millis = stagger.as_millis() as u64;
        let jitter = if millis == 0 {
            Duration::ZERO
        } else {
            Duration::from_millis(rand::random_range(0..millis))
        };
        if outbid {
            stagger + jitter
        } else {
            jitter
        }
    }

    fn set_promotion(&self, key: &PartitionKey, state: PromotionState) {
        if let Some(mut entry) = self.registry.get_mut(key) {
            entry.promotion = state;
        }
    }

    /// Executes `Promoted`'s actions: re-reads the ledger's materialized
    /// row one last time (exclusive promotion - see below), opens feeders
    /// to every other replica and spawns the `LeaderHandle` via
    /// `spawn_deferred` (which performs `SetLeaderEpoch`+"open partition",
    /// see module header), then sends any pending `Truncate`s and applies
    /// the new assignment locally.
    ///
    /// EXCLUSIVE PROMOTION (P8, M2-WYNIKI "promocja nie jest wyłączna").
    /// Majority admission - `admitted_by_quorum` over the candidate's
    /// OWN op's outbox acks - does not by itself settle WHO leads: two
    /// simultaneous self-elections at the same next epoch both mint ops,
    /// and a peer's outbox ack acknowledges DELIVERY, not "the
    /// materializer admitted MY row" (a same-epoch row that loses the
    /// node-id tie-break is applied as a no-op yet still acked). Left
    /// unguarded, both candidates promote and the partition gets two
    /// serving leaders. The deterministic settle is the ledger's
    /// materialized row: it converged (and keeps converging, wherever the
    /// ops race) to the same single winner via the materializer gate -
    /// strictly higher epoch, equal epoch picks the lower node id. So
    /// before inserting the Leader registry entry, the row is consulted:
    /// if it already names a DIFFERENT leader at an epoch that beats this
    /// proposal, this node yields - no leader handle is spawned, and the
    /// entry stays (or becomes) a follower of the stored leader, which the
    /// assignment poll will keep in step with the ledger.
    ///
    /// This closes the promotion side; the Hello-side fence in
    /// `accept_hello` covers the inverse order (both promoted before
    /// either row landed, then the winner dials the loser).
    async fn execute_promotion_actions(
        &self,
        key: &PartitionKey,
        proposed: &PartitionAssignment,
        actions: Vec<PromotionAction>,
    ) {
        self.promote(key, proposed, actions).await;
        // Whatever `promote` concluded - leader, yielded, abandoned, spawn
        // failed - this attempt is over. An entry left in `Promoted` never
        // elects again (`check_leases` starts only from `Idle` or
        // `Abandoned`), so a node
        // that yielded to a leader which then died would leave the
        // partition leaderless for good.
        if let Some(mut entry) = self.registry.get_mut(key) {
            entry.promotion = PromotionState::Idle;
        }
    }

    async fn promote(
        &self,
        key: &PartitionKey,
        proposed: &PartitionAssignment,
        actions: Vec<PromotionAction>,
    ) {
        let mut epoch = None;
        let mut start_feeders = false;
        let mut truncates = Vec::new();
        for action in actions {
            match action {
                PromotionAction::SetLeaderEpoch(e) => epoch = Some(e),
                PromotionAction::StartFeeders => start_feeders = true,
                PromotionAction::SendTruncate { node, to } => truncates.push((node, to)),
                _ => {}
            }
        }
        let (Some(epoch), true) = (epoch, start_feeders) else {
            return;
        };

        let mut assignment = proposed.clone();
        assignment.leader_epoch = epoch;

        // The settle check (see the EXCLUSIVE PROMOTION doc above). Read
        // through the SAME store the materializer writes, so what this
        // sees is exactly what the admission gate decided - no second
        // source of truth, no extra wire round trip.
        //
        // `propose` materializes the op locally before returning, so the
        // stored row already carries the gate's verdict on THIS proposal.
        // No row, or a row of another topic incarnation, means the
        // materializer refused it: the topic was deleted (and perhaps
        // re-created) while the lease ran out. Promoting anyway would leave
        // a leader serving a partition the ledger no longer has - measured
        // in the three-process re-creation test as a node sitting at
        // `Leader { epoch: 4 }` of a deleted topic and refusing the new
        // incarnation's epoch-1 placement.
        let stored = match self
            .assignments
            .get(&self.instance_id, &key.0, &key.1, key.2)
        {
            Ok(None) => {
                tracing::info!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    proposed_epoch = assignment.leader_epoch,
                    "replication: abandoning promotion - the ledger no longer places \
                     this partition (topic deleted)"
                );
                self.forget_partition(key);
                return;
            }
            Ok(Some(stored)) if stored.topic_generation != assignment.topic_generation => {
                tracing::info!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    stored_generation = stored.topic_generation,
                    proposed_generation = assignment.topic_generation,
                    "replication: abandoning promotion - the ledger places another \
                     incarnation of this topic"
                );
                self.apply_assignment(stored).await;
                return;
            }
            Ok(stored) => stored,
            Err(_) => None,
        };
        if let Some(stored) = &stored {
            // The same term, settled on this node by another op than this
            // proposal (a manual transfer that landed after the check before
            // `propose`, with the later HLC): that row stands. The identity of
            // the op is its `updated_at_ms`, not the order of its replicas.
            if stored.leader_epoch == assignment.leader_epoch
                && stored.leader_node_id == self.local_node_id
                && stored.topic_generation == assignment.topic_generation
                && stored.updated_at_ms != assignment.updated_at_ms
            {
                tracing::info!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    epoch = stored.leader_epoch,
                    "replication: yielding promotion - another op already settled this \
                     term on this node"
                );
                self.apply_assignment(stored.clone()).await;
                return;
            }
        }
        if let Some(stored) = stored {
            let beats_this_proposal = stored.leader_epoch > assignment.leader_epoch
                || (stored.leader_epoch == assignment.leader_epoch
                    && stored.leader_node_id != self.local_node_id
                    && stored.leader_node_id < self.local_node_id);
            if beats_this_proposal {
                tracing::warn!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    stored_leader = %stored.leader_node_id,
                    stored_epoch = stored.leader_epoch,
                    proposed_epoch = assignment.leader_epoch,
                    "replication: yielding promotion - the ledger already settled \
                     this partition on another leader (equal epochs resolve to \
                     the lower node id)"
                );
                // Become a follower of the stored leader: rebuild the
                // entry through the normal path so role, handles and
                // promotion state all agree, and the stored leader's
                // feeder (or its reconnect supervisor) finds an accepting
                // follower here.
                let stored_epoch = stored.leader_epoch;
                self.apply_assignment(stored).await;
                tracing::debug!(
                    org_id = %key.0, topic = %key.1, partition = key.2,
                    leader = ?self.role(&key.0, &key.1, key.2),
                    "replication: yielded promotion; now following the settled leader \
                     at epoch {stored_epoch}"
                );
                return;
            }
        }

        // An entry dropped while the election ran (`forget_partition`: the
        // placement went away) must stay dropped, not come back as a leader.
        let Some((from_node, from_epoch)) = self.registry.get(key).map(|e| {
            (
                e.assignment.leader_node_id.clone(),
                e.assignment.leader_epoch,
            )
        }) else {
            return;
        };
        // The takeover began when the old leader was last heard, not when the
        // vote was counted: the lease and `T_alone` ran down before that.
        let silent_for = self.peer_signal_age(&from_node).unwrap_or_default();
        let started_at = Instant::now();

        // No dials here either (mirrors `apply_assignment`'s NON-NEGOTIABLE
        // note): the promotion's registry insert must not wait on ANY
        // dial - a dead peer's connect timeout must never delay the new
        // leader's own serving capability or leave its registry entry
        // removed. Every replica stream is the glue supervisor's job.
        match self.leader_factory.spawn_deferred(&assignment, Vec::new()) {
            Ok(handle) => {
                self.follower_factory.note_led(&assignment);
                let handle: Arc<dyn LeaderHandle> = Arc::from(handle);
                // Switched IN PLACE, never removed and re-inserted. The old
                // follower runner's `stop()` blocks (it flushes partition
                // meta), and a key left absent for that long was measured
                // being picked up by the assignment poll, which applies this
                // very promotion's row: finding no entry, it spawned a second
                // leader handle, which the re-insert then overwrote without
                // stopping. Two live leaders of one partition kept replacing
                // each other's stream on every follower, so the new leader's
                // ISR kept dipping below quorum right after the failover.
                let mut old_follower = None;
                let mut old_leader = None;
                let mut spare = None;
                let mut claim = None;
                let serving = match self.registry.get_mut(key) {
                    Some(mut e) => {
                        let same_term = e.role == LocalRole::Leader
                            && e.assignment.leader_node_id == assignment.leader_node_id
                            && e.assignment.replicas == assignment.replicas
                            && e.assignment.leader_epoch == assignment.leader_epoch;
                        // This node already follows a claim that outranks the
                        // promotion - a peer's Hello was accepted while the
                        // election ran and its row has not landed yet - or
                        // promised a newer candidacy meanwhile, whose voters
                        // refuse this term. The settle check above read the
                        // ledger only.
                        let outranked = e.promised_epoch > assignment.leader_epoch
                            || (e.role == LocalRole::Follower
                                && claim_superseded(
                                    assignment.leader_epoch,
                                    &assignment.leader_node_id,
                                    &e.assignment,
                                ));
                        match e.leader.as_ref() {
                            _ if outranked => {
                                drop(e);
                                tracing::warn!(
                                    org_id = %key.0, topic = %key.1, partition = key.2,
                                    proposed_epoch = assignment.leader_epoch,
                                    "replication: yielding promotion - this node already \
                                     follows a claim that outranks it"
                                );
                                handle.stop();
                                return;
                            }
                            // The poll already installed this term: keep its
                            // handle, whose replica streams may be up.
                            Some(existing) if same_term => {
                                spare = Some(Arc::clone(&handle));
                                Arc::clone(existing)
                            }
                            _ => {
                                old_follower = e.follower.take();
                                e.unfollowed_since = Instant::now();
                                handle.open_writes();
                                claim = Some(Arc::clone(&handle));
                                old_leader = e.leader.replace(Arc::clone(&handle));
                                if e.role != LocalRole::Leader {
                                    e.leadership = self.next_leadership();
                                }
                                e.assignment = assignment.clone();
                                e.role = LocalRole::Leader;
                                e.promotion = PromotionState::Idle;
                                handle
                            }
                        }
                    }
                    // Dropped while the handle was being spawned: the
                    // placement went away, and so does this promotion.
                    None => {
                        handle.stop();
                        return;
                    }
                };
                // The election's truncate targets belong to the term, not to
                // the handle that happened to be spawned for it.
                for (node, to) in &truncates {
                    serving.send_truncate(node, *to);
                }
                // Outside the guard: every `stop()` and the claim block on the
                // engine.
                if let Some(serving) = claim {
                    serving.claim_term();
                }
                for stale in [spare, old_leader].into_iter().flatten() {
                    stale.stop();
                }
                if let Some(follower) = old_follower {
                    follower.stop();
                }
                self.notify_assignments_changed();
                self.audit.failover(
                    &key.0,
                    &key.1,
                    key.2,
                    Some(from_node.as_str()),
                    &self.local_node_id,
                    from_epoch,
                    epoch,
                    (silent_for + started_at.elapsed()).as_millis() as u64,
                    "lease_expired",
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, "replication: promoted but leader handle spawn failed");
            }
        }
    }
}

impl ReplicationCoordinator for ReplicationManager {
    fn role(&self, org: &str, topic: &str, partition: u32) -> PartitionRole {
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        match self.registry.get(&key) {
            Some(entry) => match entry.role {
                LocalRole::Leader => PartitionRole::Leader {
                    epoch: entry.assignment.leader_epoch,
                },
                LocalRole::Follower => PartitionRole::Follower {
                    leader_node_id: entry.assignment.leader_node_id.clone(),
                    epoch: entry.assignment.leader_epoch,
                },
                LocalRole::NotReplica => PartitionRole::Unavailable {
                    reason: UnavailableReason::NoAssignment,
                },
            },
            None => PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment,
            },
        }
    }

    fn preflight(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        acks: Acks,
    ) -> Result<u32, ReplError> {
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        // Before the registry guard: a write held for a transfer waits here
        // and then sees the role the transfer left behind (not the leader,
        // so the caller forwards it) or, after a refused transfer, the same
        // leader as before. One that was already past this point when the
        // transfer began is stopped by the closed writes of the handle.
        if !self
            .transfer_holds
            .wait_released(&key, TRANSFER_CATCH_UP_MAX)
        {
            // The transfer outlasted the wait. The write is not let through
            // to a leader that is about to hand the partition over: it is
            // refused as a `NotLeader` that names no leader, which the
            // producer (or the forwarding path) asks again.
            return Err(ReplError::NotPartitionLeader {
                topic: topic.to_string(),
                partition,
                leader: String::new(),
                leader_epoch: self
                    .registry
                    .get(&key)
                    .map(|e| e.assignment.leader_epoch)
                    .unwrap_or(0),
            });
        }
        let entry = self
            .registry
            .get(&key)
            .ok_or_else(|| ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            })?;
        if entry.role != LocalRole::Leader {
            return Err(ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            });
        }
        // K-M2-2: the gate is against the LIVE ISR (`LeaderHandle::isr`,
        // backed by `PartitionLeader`'s own ack/lag bookkeeping), not the
        // static `PartitionAssignment.isr` the ledger last materialized -
        // a follower shrinking out of (or rejoining) the ISR must be
        // visible to this check immediately, not only after the next
        // ledger round trip.
        //
        // A `Leader` entry with no handle is a real, if brief, state:
        // `apply_assignment` re-stamps the entry in place and only THEN
        // stops the old handle and spawns the new one, so that a candidate's
        // `LeoQuery` never sees this node deny its own leadership mid-
        // rebuild. Nothing can be published through that window - there is
        // no feeder to replicate it and no ack bookkeeping to wait on - so
        // it answers the same `NoAssignment` the removed entry used to.
        let Some(live_isr) = entry.leader.as_ref().map(|l| l.isr()) else {
            return Err(ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            });
        };
        // `acks=quorum` promises a majority of the replica set at every RF;
        // the other levels need `availability_quorum` - the same majority at
        // RF ≥ 3, one surviving in-sync replica at RF ≤ 2.
        let rf = entry.assignment.replicas.len();
        let required = match acks {
            Acks::Quorum => election::min_isr_required(rf),
            Acks::Leader | Acks::All => election::availability_quorum(rf),
        } as u32;
        let isr_len = live_isr.len() as u32;
        if isr_len < required {
            return Err(ReplError::NotEnoughReplicas {
                topic: topic.to_string(),
                partition,
                isr: isr_len,
                required,
            });
        }
        // At RF 2 an ISR of this node alone is no licence to commit alone
        // until the follower is known to be out of the way
        // (`check_alone_rules`): one whose stream is merely down may be about
        // to stand over this leader, and what is acknowledged here meanwhile
        // would be taken back. `acks=leader` keeps its contract (acknowledged
        // on append); its `hw` waits instead (`PartitionLeader::alone_blocked`).
        if rf == 2
            && isr_len == 1
            && acks == Acks::All
            && !entry
                .leader
                .as_ref()
                .is_none_or(|handle| handle.alone_cleared())
        {
            return Err(ReplError::NotEnoughReplicas {
                topic: topic.to_string(),
                partition,
                isr: isr_len,
                required: 2,
            });
        }
        Ok(entry.assignment.leader_epoch)
    }

    fn await_acks(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        next_offset: u64,
        acks: Acks,
        timeout: Duration,
    ) -> Result<AckOutcome, ReplError> {
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        // The quorum wait can last `timeout` (30 s by default); holding the
        // shard's read guard that long would block every `get_mut` on the
        // same shard - Hello fencing, stale-leadership step-down, role
        // changes - on whichever thread reaches it, a tokio worker
        // included. Resolve everything under the guard, then drop it.
        let deadline = Instant::now() + timeout;
        let mut wait = {
            let entry = self
                .registry
                .get(&key)
                .ok_or_else(|| ReplError::NoAssignment {
                    topic: topic.to_string(),
                    partition,
                })?;
            let Some(handle) = entry.leader.clone() else {
                return Err(ReplError::NoAssignment {
                    topic: topic.to_string(),
                    partition,
                });
            };
            AckWait {
                truncations: handle.truncation_count(),
                replicas: entry.assignment.replicas.len(),
                handle,
                epoch: entry.assignment.leader_epoch,
                leadership: entry.leadership,
            }
        };
        loop {
            let started = Instant::now();
            let remaining = deadline.saturating_duration_since(started);
            let required = required_acks(
                acks,
                wait.replicas,
                wait.handle.isr().len(),
                wait.handle.alone_cleared(),
            );
            let slice = match acks {
                Acks::All => remaining.min(ACKS_ALL_ISR_RECHECK),
                Acks::Leader | Acks::Quorum => remaining,
            };
            let outcome = wait.handle.await_acks(next_offset, required, slice);
            if outcome.acked_nodes >= outcome.required {
                return Ok(outcome);
            }
            if Instant::now() >= deadline {
                // Refused for want of the follower, not for a slow one: the
                // write is on this leader's log only, and nothing may call it
                // acknowledged. The caller may send it again.
                if acks == Acks::All
                    && wait.replicas == 2
                    && wait.handle.isr().len() <= 1
                    && !wait.handle.alone_cleared()
                {
                    return Err(ReplError::NotEnoughReplicas {
                        topic: topic.to_string(),
                        partition,
                        isr: wait.handle.isr().len() as u32,
                        required: 2,
                    });
                }
                return Ok(outcome);
            }
            // The slice ran out, not the handle: re-read the live ISR.
            if Instant::now() >= started + slice {
                continue;
            }
            // Back before the deadline without the quorum: the handle was
            // stopped under this publish. See `successor_leader`.
            match self.successor_leader(&key, &wait, next_offset, deadline) {
                Some(next) => wait = next,
                None => return Ok(outcome),
            }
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
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        if let Some(entry) = self.registry.get(&key) {
            if let Some(leader) = entry.leader.as_ref() {
                leader.note_offset_commit(group, partition, offset, attempts);
            }
        }
    }

    fn note_group_rows_changed(&self, org: &str, topic: &str) {
        for entry in self.registry.iter() {
            let (entry_org, entry_topic, _) = entry.key();
            if entry_org == org && entry_topic == topic {
                if let Some(leader) = entry.leader.as_ref() {
                    leader.note_groups_changed();
                }
            }
        }
    }

    fn note_dlq_handled(&self, org: &str, dlq_topic: &str, partition: u32, offset: u64) {
        let key: PartitionKey = (org.to_string(), dlq_topic.to_string(), partition);
        if let Some(entry) = self.registry.get(&key) {
            if let Some(leader) = entry.leader.as_ref() {
                leader.note_offset_discarded(offset);
            }
        }
    }

    fn evict_node_from_replica_sets(
        &self,
        node_id: &str,
        reason: &'static str,
    ) -> Result<u32, ReplError> {
        let keys: Vec<PartitionKey> = self
            .registry
            .iter()
            .filter(|e| e.assignment.replicas.iter().any(|r| r == node_id))
            .map(|e| e.key().clone())
            .collect();
        let _serial = self.reconfiguring.lock();
        let mut touched = 0u32;
        for key in keys {
            let Some(mut assignment) = self.current_row(&key) else {
                continue;
            };
            if !assignment.replicas.iter().any(|r| r == node_id) {
                continue;
            }
            let isr_before = assignment.isr.len();
            let slots = assignment.resolved_epoch_slots();
            assignment.replicas.retain(|r| r != node_id);
            assignment.isr.retain(|r| r != node_id);
            // The evicted node keeps its slot reserved: it may still be
            // standing on the row it was evicted from.
            assignment
                .claim_epoch_slots(slots)
                .map_err(|_| slots_exhausted(&key))?;
            if assignment.isr.len() < isr_before {
                self.isr_shrink_total.fetch_add(1, Ordering::Relaxed);
            }
            // A replica-set change IS an epoch change (fencing semantics,
            // T1's finding (2)): the materializer's own admission gate
            // (`core_materializer::apply_bus_partition_assignment`) admits
            // only a strictly higher epoch (or the same epoch with a
            // lower `leader_node_id`) - proposing this eviction at the
            // SAME epoch it was read at is silently dropped (`Ok(0)`, no
            // error) every time the local leader is unchanged, which is
            // the common case for an eviction. Bumping here also gives
            // every follower a fresh epoch to fence stale writers against,
            // matching `transfer_leader`'s own already-correct behavior.
            assignment.leader_epoch =
                self.next_term(&key, &assignment, &assignment.leader_node_id)?;
            assignment.updated_at_ms = now_ms();
            self.assignments.propose(assignment)?;
            touched += 1;
        }
        if touched > 0 {
            self.audit.evicted(node_id, reason, touched);
        }
        Ok(touched)
    }

    fn transfer_leader(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<u32, ReplError> {
        self.transfer_on_leader(org, topic, partition, target, false, &[], None)
    }

    fn transfer_leader_restoring(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
    ) -> Result<u32, ReplError> {
        self.transfer_on_leader(org, topic, partition, target, false, replicas, None)
    }

    fn transfer_leader_expecting(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        replicas: &[String],
        expected: &crate::bus::ExpectedLeader,
    ) -> Result<u32, ReplError> {
        self.transfer_on_leader(
            org,
            topic,
            partition,
            target,
            false,
            replicas,
            Some(expected),
        )
    }

    fn replica_record_gap(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        node: &str,
    ) -> Option<u64> {
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        let handle = self
            .registry
            .get(&key)
            .filter(|entry| entry.role == LocalRole::Leader)
            .and_then(|entry| entry.leader.clone())?;
        let progress = handle.replica_progress(node)?;
        Some(handle.log_end_offset().saturating_sub(progress.leo))
    }

    fn check_transfer(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
    ) -> Result<(), ReplError> {
        self.transfer_on_leader(org, topic, partition, target, true, &[], None)
            .map(|_| ())
    }

    fn reassign(
        &self,
        org: &str,
        topic: &str,
        partition: Option<u32>,
        replicas: &[String],
    ) -> Result<u32, ReplError> {
        let keys: Vec<PartitionKey> = self
            .registry
            .iter()
            .filter(|e| {
                let k = e.key();
                k.0 == org && k.1 == topic && partition.is_none_or(|p| p == k.2)
            })
            .map(|e| e.key().clone())
            .collect();
        let _serial = self.reconfiguring.lock();
        let mut touched = 0u32;
        for key in keys {
            let Some(mut assignment) = self.current_row(&key) else {
                continue;
            };
            // A joining node takes a fresh slot. Only the leader hands them
            // out, one change at a time (`reconfiguring`): two nodes adding
            // members to one row at once would each give the same next slot
            // to a different node, and those two would mint the same epochs.
            // Removing members takes no slot, so any node may do it - a
            // topic delete (`replicas` empty) runs everywhere.
            let joins = replicas.iter().any(|r| !assignment.replicas.contains(r));
            if joins && assignment.leader_node_id != self.local_node_id {
                return Err(ReplError::NotPartitionLeader {
                    topic: key.1.clone(),
                    partition: key.2,
                    leader: assignment.leader_node_id.clone(),
                    leader_epoch: assignment.leader_epoch,
                });
            }
            let isr_before = assignment.isr.len();
            let slots = assignment.resolved_epoch_slots();
            assignment.replicas = replicas.to_vec();
            assignment.isr.retain(|n| replicas.iter().any(|r| r == n));
            if assignment.isr.len() < isr_before {
                self.isr_shrink_total.fetch_add(1, Ordering::Relaxed);
            }
            // See `evict_node_from_replica_sets`'s identical comment: a
            // replica-set change is an epoch change, or the materializer's
            // admission gate silently drops a same-leader reassign.
            // A joining node gets a slot no node ever held here; one that
            // leaves keeps its own reserved.
            assignment
                .claim_epoch_slots(slots)
                .map_err(|_| slots_exhausted(&key))?;
            assignment.leader_epoch =
                self.next_term(&key, &assignment, &assignment.leader_node_id)?;
            assignment.updated_at_ms = now_ms();
            self.assignments.propose(assignment)?;
            // An empty replica set is `delete_topic`/`purge_org`'s "stop
            // replicating this" signal: tear the local state down now rather
            // than when the assignment poll notices the rows are gone.
            if replicas.is_empty() {
                self.forget_partition(&key);
            }
            touched += 1;
        }
        Ok(touched)
    }

    fn reorder_replicas(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        expected_epoch: u32,
        order: &[String],
    ) -> Result<Option<u32>, ReplError> {
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        let _serial = self.reconfiguring.lock();
        let Some(mut assignment) = self.current_row(&key) else {
            return Ok(None);
        };
        let same_nodes = {
            let mut held = assignment.replicas.clone();
            let mut wanted = order.to_vec();
            held.sort();
            wanted.sort();
            held == wanted
        };
        if assignment.leader_node_id != self.local_node_id
            || assignment.leader_epoch != expected_epoch
            || !same_nodes
            || assignment.replicas == order
        {
            return Ok(None);
        }
        let slots = assignment.resolved_epoch_slots();
        assignment.replicas = order.to_vec();
        assignment
            .claim_epoch_slots(slots)
            .map_err(|_| slots_exhausted(&key))?;
        assignment.leader_epoch = self.next_term(&key, &assignment, &assignment.leader_node_id)?;
        assignment.updated_at_ms = now_ms();
        let epoch = assignment.leader_epoch;
        self.assignments.propose(assignment)?;
        Ok(Some(epoch))
    }

    fn snapshot(&self, org: &str, topic: Option<&str>) -> ReplicationSnapshot {
        let mut partitions = Vec::new();
        let mut nodes: BTreeMap<String, ReplicaNodeInfo> = BTreeMap::new();
        for entry in self.registry.iter() {
            let a = &entry.assignment;
            if a.org_id != org {
                continue;
            }
            if let Some(t) = topic {
                if a.topic != t {
                    continue;
                }
            }
            // K-M2-2/T1's finding (4): only THIS node's own `LeaderHandle`
            // ever knows the LIVE ISR (`PartitionLeader`'s own ack/lag
            // bookkeeping) - a follower-role entry has no such handle and
            // falls back to the last ledger-materialized `assignment.isr`,
            // which is the best this node can know about a partition it
            // does not lead. Same reasoning `preflight` above uses.
            let (live_isr, lagging): (Vec<String>, Vec<ReplicaLagInfo>) = match entry.role {
                LocalRole::Leader => entry
                    .leader
                    .as_ref()
                    .map(|l| (l.isr(), l.lagging()))
                    .unwrap_or_else(|| (a.isr.clone(), Vec::new())),
                // The leader's own report, while its stream is alive: the
                // row's `isr` is the one of the last placement change.
                LocalRole::Follower => (
                    entry
                        .follower
                        .as_ref()
                        .filter(|f| !f.lease_expired())
                        .and_then(|f| f.leader_isr())
                        .unwrap_or_else(|| a.isr.clone()),
                    Vec::new(),
                ),
                LocalRole::NotReplica => (a.isr.clone(), Vec::new()),
            };
            for node_id in &a.replicas {
                let info = nodes
                    .entry(node_id.clone())
                    .or_insert_with(|| ReplicaNodeInfo {
                        node_id: node_id.clone(),
                        label: node_id.clone(),
                        environment: self.local_env,
                        is_local: node_id == &self.local_node_id,
                        reachable: true,
                        last_heartbeat_ms_ago: None,
                        leader_count: 0,
                        follower_count: 0,
                        isr_count: 0,
                    });
                if &a.leader_node_id == node_id {
                    info.leader_count += 1;
                } else {
                    info.follower_count += 1;
                }
                if live_isr.iter().any(|m| m == node_id) {
                    info.isr_count += 1;
                }
            }
            let (hw, leo) = match entry.role {
                LocalRole::Leader => entry
                    .leader
                    .as_ref()
                    .map(|l| (l.high_watermark(), l.log_end_offset()))
                    .unwrap_or((0, 0)),
                _ => entry
                    .follower
                    .as_ref()
                    .map(|f| (f.hw(), f.leo()))
                    .unwrap_or((0, 0)),
            };
            partitions.push(PartitionReplicaInfo {
                topic: a.topic.clone(),
                partition: a.partition,
                leader_node_id: Some(a.leader_node_id.clone()),
                leader_epoch: a.leader_epoch,
                replicas: a.replicas.clone(),
                isr: live_isr,
                lagging,
                high_watermark: hw,
                log_end_offset: leo,
                unavailable_reason: None,
            });
        }
        // After the registry walk above, not inside it: the liveness lookup
        // reads the registry again.
        let mut nodes: Vec<ReplicaNodeInfo> = nodes.into_values().collect();
        for node in &mut nodes {
            if !node.is_local {
                node.reachable = self.peer_reachable(&node.node_id);
                node.last_heartbeat_ms_ago = self
                    .peer_signal_age(&node.node_id)
                    .map(|age| age.as_millis() as u64);
            }
        }
        ReplicationSnapshot {
            nodes,
            partitions,
            // `audit_log`-sourced (PLAN-M2 §1f, `bus.leader.failover` rows)
            // - belongs to whichever layer owns `repository::log_audit`
            // reads, not this in-memory registry.
            failovers: Vec::new(),
        }
    }

    fn isr_shrink_total(&self) -> u64 {
        self.isr_shrink_total.load(Ordering::Relaxed)
    }

    fn local_node_id(&self) -> String {
        self.local_node_id.clone()
    }

    fn can_forward_publish(&self) -> bool {
        self.runtime.is_some()
    }

    fn forward_publish(
        &self,
        target: &str,
        request: ProduceForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<ProduceForwardReply, ForwardUnavailable> {
        self.forward_request(
            target,
            frames::BUS_FEATURE_PRODUCE_FORWARD,
            ReplFrame::ProduceForward(request),
            timeout,
            still_valid,
            |frame| match frame {
                ReplFrame::ProduceForwardReply(reply) => Ok(reply),
                other => Err(crate::bus::replication::leader::frame_kind_name(&other)),
            },
        )
    }

    fn forward_consume(
        &self,
        target: &str,
        request: ConsumeForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<ConsumeForwardReply, ForwardUnavailable> {
        // A manual read needs the leader to honour `manual`; one that lacks the
        // bit would commit the records anyway.
        let feature = if request.manual {
            frames::BUS_FEATURE_COMMIT_FORWARD
        } else {
            frames::BUS_FEATURE_CONSUME_FORWARD
        };
        self.forward_request(
            target,
            feature,
            ReplFrame::ConsumeForward(request),
            timeout,
            still_valid,
            |frame| match frame {
                ReplFrame::ConsumeForwardReply(reply) => Ok(reply),
                other => Err(crate::bus::replication::leader::frame_kind_name(&other)),
            },
        )
    }

    fn forward_commit(
        &self,
        target: &str,
        request: CommitForward,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
    ) -> Result<CommitForwardReply, ForwardUnavailable> {
        self.forward_request(
            target,
            frames::BUS_FEATURE_COMMIT_FORWARD,
            ReplFrame::CommitForward(request),
            timeout,
            still_valid,
            |frame| match frame {
                ReplFrame::CommitForwardReply(reply) => Ok(reply),
                other => Err(crate::bus::replication::leader::frame_kind_name(&other)),
            },
        )
    }

    fn assigned_leader(&self, org_id: &str, topic: &str, partition: u32) -> Option<(String, u32)> {
        self.assigned_leader_read(org_id, topic, partition)
            .ok()
            .flatten()
    }

    fn assigned_leader_read(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Option<(String, u32)>, ()> {
        self.assignments
            .get(&self.instance_id, org_id, topic, partition)
            .map(|row| row.map(|a| (a.leader_node_id, a.leader_epoch)))
            .map_err(|_| ())
    }

    fn assignment_generation(&self) -> u64 {
        self.assignment_changes.generation()
    }

    fn wait_for_assignment_change(&self, seen: u64, timeout: Duration) -> bool {
        self.assignment_changes.wait_after(seen, timeout)
    }

    fn node_reachable(&self, node_id: &str) -> bool {
        self.peer_reachable(node_id)
    }

    fn node_forwarding(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
        let mut known: Vec<Option<NodeForwarding>> = nodes
            .iter()
            .map(|node| self.cached_forwarding(node))
            .collect();
        if !probe_within.is_zero() {
            let unknown: Vec<(usize, String)> = known
                .iter()
                .enumerate()
                .filter(|(_, answer)| answer.is_none())
                .map(|(i, _)| (i, nodes[i].clone()))
                .collect();
            for (i, answer) in self.probe_peers(unknown, probe_within) {
                known[i] = Some(answer);
            }
        }
        known
            .into_iter()
            .map(|answer| answer.unwrap_or(NodeForwarding::Unknown))
            .collect()
    }

    fn node_bridge_support(&self, nodes: &[String], probe_within: Duration) -> Vec<NodeForwarding> {
        // The probe is the forwarding one: its answer carries every feature
        // bit and is remembered in `peer_features`, which is what is read here.
        let answers = self.node_forwarding(nodes, probe_within);
        nodes
            .iter()
            .zip(answers)
            .map(|(node, answer)| match answer {
                NodeForwarding::NotAMember | NodeForwarding::Unknown => answer,
                NodeForwarding::Capable | NodeForwarding::Lacking => {
                    if *node == self.local_node_id {
                        NodeForwarding::Capable
                    } else if self
                        .peer_features
                        .get(node)
                        .is_some_and(|features| *features & frames::BUS_FEATURE_BRIDGES != 0)
                    {
                        NodeForwarding::Capable
                    } else {
                        NodeForwarding::Lacking
                    }
                }
            })
            .collect()
    }

    fn instance_assignments(&self) -> Result<Vec<PartitionAssignment>, ReplError> {
        self.assignments.list_for_instance(&self.instance_id)
    }

    fn leader_counts(&self) -> std::collections::HashMap<String, u32> {
        match self.assignments.preferred_leader_counts(&self.instance_id) {
            Ok(counts) => counts,
            Err(e) => {
                tracing::warn!(error = %e, "cannot count the preferred leaders of the instance");
                std::collections::HashMap::new()
            }
        }
    }
}

/// What a transfer does to the preferred leader (`replicas[0]`, PLAN-TB04
/// section 3.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreferredLeader {
    /// The target becomes the preferred leader: a manual transfer and a
    /// rebalance are a choice, and the automatic return must not undo it.
    MoveTo,
    /// The order is left as it is, like after a failure: the handover of a
    /// graceful stop is temporary, and the topic goes back to the node once
    /// it is back (owner decision 27.11).
    Keep,
}

impl ReplicationManager {
    /// Runs the transfer (or, `dry_run`, only its checks) of `(org, topic,
    /// partition)` to `target` on the node that leads the partition: here
    /// when this node does, otherwise by handing it to the leader
    /// (`TransferForward`), which alone knows its live ISR and how far the
    /// target is behind. `restore` is the replica order to leave behind (a
    /// rollback); empty for the rule.
    fn transfer_on_leader(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        target: &str,
        dry_run: bool,
        restore: &[String],
        expected: Option<&crate::bus::ExpectedLeader>,
    ) -> Result<u32, ReplError> {
        let key: PartitionKey = (org.to_string(), topic.to_string(), partition);
        let row = self
            .current_row(&key)
            .ok_or_else(|| ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            })?;
        if row.leader_node_id == self.local_node_id {
            return self.transfer_leader_here(
                &key,
                target,
                dry_run,
                restore,
                PreferredLeader::MoveTo,
                expected.map(|e| (e.node_id.as_str(), e.epoch)),
                None,
            );
        }
        let leader = row.leader_node_id;
        let request = TransferForward {
            instance_id: self.instance_id.clone(),
            environment: self.local_env,
            org_id: org.to_string(),
            topic: topic.to_string(),
            partition,
            target_node_id: target.to_string(),
            dry_run,
            replicas: restore.to_vec(),
            expected_leader: expected.map(|e| e.node_id.clone()).unwrap_or_default(),
            expected_epoch: expected.map(|e| e.epoch),
        };
        let timeout = if dry_run {
            TRANSFER_CHECK_TIMEOUT
        } else {
            TRANSFER_FORWARD_TIMEOUT
        };
        let reachable = || self.peer_reachable(&leader);
        let reply = self
            .forward_request(
                &leader,
                frames::BUS_FEATURE_TRANSFER_FORWARD,
                ReplFrame::TransferForward(request),
                timeout,
                &reachable,
                |frame| match frame {
                    ReplFrame::TransferForwardReply(reply) => Ok(reply),
                    other => Err(crate::bus::replication::leader::frame_kind_name(&other)),
                },
            )
            .map_err(|e| match e {
                // The request left and no answer came: the leader may have
                // moved the partition. A dry run changes nothing, so it is
                // simply a failed check.
                ForwardUnavailable::OutcomeUnknown { node, reason } if !dry_run => {
                    tracing::warn!(
                        %node, %reason, topic, partition,
                        "replication: no answer to a forwarded transfer"
                    );
                    ReplError::TransferOutcomeUnknown {
                        topic: topic.to_string(),
                        partition,
                    }
                }
                ForwardUnavailable::PeerCannotForward { .. } => ReplError::NodeWithoutForwarding {
                    node_id: leader.clone(),
                },
                other => ReplError::Internal(format!(
                    "the leader of '{topic}'/{partition} cannot be asked to move it: {other}"
                )),
            })?;
        match (reply.leader_epoch, reply.error) {
            (Some(epoch), None) => Ok(epoch),
            (_, Some(error)) => Err(repl_error_from_wire(error)),
            (None, None) => Err(ReplError::Internal(
                "the leader's reply to a transfer carries neither an epoch nor an error"
                    .to_string(),
            )),
        }
    }

    /// The transfer as the leader runs it. `dry_run` answers what it would
    /// refuse on and changes nothing.
    ///
    /// The target must replicate the partition, be in the LIVE ISR and have
    /// acknowledged this leader's whole log. A real run first holds the
    /// writes of the partition: new ones wait in `preflight`, and the leader
    /// handle closes its writes at the partition, which returns once every
    /// append already in progress has landed or been refused. Only then is
    /// the log end fixed, and the target is waited for (at most
    /// `TRANSFER_CATCH_UP_MAX`) until it has that whole log: without that a
    /// target that is behind takes over a log missing records the leader
    /// acknowledged (`acks=leader`), and the old leader cuts its own tail to
    /// match (`election::LogPosition::kept_end`). A target that does not catch
    /// up is refused with `TransferTargetBehind` and the writes are opened
    /// again, as they are for any failure before the row is proposed.
    ///
    /// From the proposal on the writes stay closed. If the row is admitted
    /// the leader steps down. If admission does not complete in time the row
    /// is read again for its fate; one that is still not known leaves this
    /// leader stepped down as well (the assignment poll puts it back as the
    /// ledger says) and the answer is `TransferOutcomeUnknown`: nothing may
    /// be written here while the partition may already be led elsewhere.
    ///
    /// With `PreferredLeader::MoveTo`, a move to a node other than the
    /// preferred one (`replicas[0]`) makes the target the preferred node, so
    /// that the return of the preferred leader (K6) does not undo it; a
    /// return to it changes nothing. `PreferredLeader::Keep` leaves the
    /// replica order as it is, like a failover does: the handover of a
    /// graceful stop (`hand_over_leaders`) is temporary, and the topic goes
    /// back to the stopped node once it is back (owner decision 27.11).
    /// `restore` (a rollback) names the replica order to leave behind.
    fn transfer_leader_here(
        &self,
        key: &PartitionKey,
        target: &str,
        dry_run: bool,
        restore: &[String],
        preferred: PreferredLeader,
        expected: Option<(&str, u32)>,
        deadline: Option<Instant>,
    ) -> Result<u32, ReplError> {
        let (org, topic, partition) = (key.0.as_str(), key.1.as_str(), key.2);
        // Every wait below ends by `deadline` when there is one: a graceful
        // stop hands over within a budget, and a transfer that outlasted it
        // would hold the stop (and the writes it closed) for as long as its
        // own, much longer, limits.
        let cap = |until: Instant| deadline.map_or(until, |d| until.min(d));
        let within = |limit: Duration| {
            deadline.map_or(limit, |d| {
                limit.min(d.saturating_duration_since(Instant::now()))
            })
        };
        let blocker = self
            .forward_handler
            .read()
            .as_ref()
            .and_then(Weak::upgrade)
            .and_then(|handler| handler.transfer_blocker(org, topic));
        if let Some(reason) = blocker {
            return Err(ReplError::TransferBlocked {
                topic: topic.to_string(),
                reason,
            });
        }
        // A dry run changes nothing, so it does not queue behind a
        // reconfiguration that is waiting for the ledger.
        let _serial = match (dry_run, deadline) {
            (true, _) => None,
            (false, None) => Some(self.reconfiguring.lock()),
            (false, Some(d)) => Some(self.reconfiguring.try_lock_until(d).ok_or_else(|| {
                ReplError::TransferTargetBehind {
                    topic: topic.to_string(),
                    partition,
                    node_id: target.to_string(),
                }
            })?),
        };
        let assignment = self
            .current_row(key)
            .ok_or_else(|| ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            })?;
        if assignment.leader_node_id != self.local_node_id {
            return Err(ReplError::NotPartitionLeader {
                topic: topic.to_string(),
                partition,
                leader_epoch: assignment.leader_epoch,
                leader: assignment.leader_node_id,
            });
        }
        // The row the caller planned from is not this one any more: it was
        // moved (and perhaps moved back) since.
        if expected.is_some_and(|(node, epoch)| {
            node != self.local_node_id || epoch != assignment.leader_epoch
        }) {
            return Err(ReplError::NotPartitionLeader {
                topic: topic.to_string(),
                partition,
                leader_epoch: assignment.leader_epoch,
                leader: assignment.leader_node_id,
            });
        }
        let handle = self
            .registry
            .get(key)
            .filter(|entry| entry.role == LocalRole::Leader)
            .and_then(|entry| entry.leader.clone())
            .ok_or_else(|| ReplError::NoAssignment {
                topic: topic.to_string(),
                partition,
            })?;
        let not_a_replica = || ReplError::NotAReplica {
            topic: topic.to_string(),
            partition,
            node_id: target.to_string(),
        };
        if target == self.local_node_id {
            return Ok(assignment.leader_epoch);
        }
        if !assignment.replicas.iter().any(|n| n == target)
            || !handle.isr().iter().any(|n| n == target)
        {
            return Err(not_a_replica());
        }
        let behind = || ReplError::TransferTargetBehind {
            topic: topic.to_string(),
            partition,
            node_id: target.to_string(),
        };
        let caught_up = || {
            handle
                .replica_progress(target)
                .is_some_and(|p| p.leo >= handle.log_end_offset())
        };
        if dry_run {
            // A hint: the leader cannot know how many bytes the records it
            // has not sent yet come to, nor how fast the link is.
            let can_catch_up = handle.replica_progress(target).is_some_and(|p| {
                let record_gap = handle.log_end_offset().saturating_sub(p.leo);
                record_gap == 0
                    || (p.in_flight_bytes <= TRANSFER_PRECHECK_MAX_IN_FLIGHT_BYTES
                        && record_gap <= TRANSFER_PRECHECK_MAX_RECORD_GAP)
            });
            return if can_catch_up {
                Ok(assignment.leader_epoch)
            } else {
                Err(behind())
            };
        }

        let _hold = self.transfer_holds.hold(key);
        let closed = handle.close_writes_for_transfer();
        let mut reopen = ReopenWritesUnlessProposed {
            handle: &handle,
            armed: closed,
        };
        // The writes are closed, so the log end read from here on is final.
        let catch_up_until = cap(Instant::now() + TRANSFER_CATCH_UP_MAX);
        while !caught_up() {
            if !handle.isr().iter().any(|n| n == target) || Instant::now() >= catch_up_until {
                return Err(behind());
            }
            std::thread::sleep(TRANSFER_CATCH_UP_POLL);
        }

        handle.flush_groups_to(target, within(TRANSFER_GROUPS_FLUSH_MAX));

        let mut proposed = assignment.clone();
        proposed.leader_node_id = target.to_string();
        proposed.epoch_slots = assignment.resolved_epoch_slots();
        let same_nodes = |a: &[String], b: &[String]| {
            let mut a = a.to_vec();
            let mut b = b.to_vec();
            a.sort();
            b.sort();
            a == b
        };
        if !restore.is_empty() && same_nodes(restore, &assignment.replicas) {
            proposed.replicas = restore.to_vec();
        } else if preferred == PreferredLeader::MoveTo
            && assignment.replicas.first().map(String::as_str) != Some(target)
        {
            proposed.replicas.retain(|n| n != target);
            proposed.replicas.insert(0, target.to_string());
        }
        proposed.leader_epoch = self.next_term(key, &proposed, target)?;
        proposed.updated_at_ms = now_ms();
        let op_id = self.assignments.propose(proposed.clone())?;
        // Proposed: it may be admitted from here on, so the writes stay closed.
        reopen.armed = false;

        let start = Instant::now();
        let admitted = loop {
            let acked = self.ledger.admitted_by(op_id);
            if election::admitted_by_quorum(&acked, &proposed.replicas, &self.local_node_id) {
                break true;
            }
            if Instant::now() >= cap(start + TRANSFER_MAJORITY_TIMEOUT) {
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // Group rows changed since the first flush (a pause, a resume, a
        // commit) are sent once more before this leader stops: the target is
        // about to serve them. What changes after this last send travels no
        // faster than any asynchronously replicated row.
        handle.flush_groups_to(target, within(TRANSFER_GROUPS_FINAL_FLUSH_MAX));
        let fate_known =
            admitted || self.row_shows_move(key, target, proposed.leader_epoch, deadline);
        if fate_known {
            // The target held every record this log does when the move was
            // proposed (`caught_up` above, with the writes closed), so this
            // node stays in sync under the new term. Without the mark it would
            // be a follower that cannot show it, and the partition could not
            // fail over to it when the new leader goes within moments.
            self.follower_factory.note_led(&proposed);
        }
        // Either way this leader stops leading: it was admitted, or it may
        // have been and nothing may land here until the ledger says.
        //
        // Admitted: the move's row reaches this node through the assignment
        // poll, which makes it a follower of the target. Not known: the row
        // may yet be admitted (then the same poll applies it), or never be,
        // and then nothing new reaches the poll (it applies a row only when
        // it changes) while the other replicas keep taking this node, still
        // the leader of the old row, for the winner of the next election. So
        // it steps down the way a leader that lost its quorum lease does:
        // abdicates the old epoch, becomes a follower with no leader, and
        // stands in the normal election on the next lease tick (a new term,
        // from the replica that holds the most, never the old epoch again).
        // The row that shows the move, read before the entry is locked (it
        // reads the registry too). Only a row that names the target at the
        // proposed epoch or later is adopted: an admitted proposal may still
        // have lost to another claim, and the entry must not be pinned to a
        // row that did.
        let shown_move = self.current_row(key).filter(|row| {
            row.leader_node_id == target && row.leader_epoch >= proposed.leader_epoch
        });
        if let Some(mut entry) = self.registry.get_mut(key) {
            if entry.role == LocalRole::Leader {
                if let Some(leader) = entry.leader.take() {
                    leader.stop();
                }
                entry.leadership = self.next_leadership();
                if fate_known {
                    // The entry names the new term from here on, until the
                    // poll applies the row: a candidate querying this node
                    // in between (`answer_leo_query`) must see an epoch newer
                    // than its own and defer, not a leaderless old one it
                    // would stand over.
                    if let Some(row) = shown_move {
                        entry.assignment = row;
                    }
                    entry.role = LocalRole::NotReplica;
                } else {
                    entry.abdicated_epoch = Some(entry.assignment.leader_epoch);
                    entry.quorum_lost_since = None;
                    entry.role = LocalRole::Follower;
                    entry.follower = None;
                    entry.unfollowed_since = Instant::now()
                        .checked_sub(self.follower_factory.undialed_lease())
                        .unwrap_or_else(Instant::now);
                    entry.promotion = PromotionState::Idle;
                }
            }
        }
        if !fate_known {
            self.notify_assignments_changed();
            return Err(ReplError::TransferOutcomeUnknown {
                topic: topic.to_string(),
                partition,
            });
        }
        // The row of the move is already in this node's ledger (minted here),
        // and its poll does not wake for a row the node minted. Without this
        // the old leader stays `NotReplica`, refusing the new leader's dial,
        // until the poll's next tick, and acks=all writes wait for it.
        super::assignment::notify_rows_applied();
        self.audit.transfer(
            org,
            topic,
            partition,
            &assignment.leader_node_id,
            target,
            proposed.leader_epoch,
        );
        Ok(proposed.leader_epoch)
    }

    /// Hands every partition this node leads to a replica of its in-sync set,
    /// one after the other, for at most `budget`: a graceful stop that moves
    /// the leaders first leaves the replicas a leader that is not a lease away
    /// from being replaced, and nothing in flight to fail over. A partition
    /// with no other replica in sync stays (a stop then costs the failover it
    /// always did); one that fails to move is logged and left. Returns how
    /// many moved.
    pub async fn hand_over_leaders(self: &Arc<Self>, budget: Duration) -> usize {
        let mut candidates: Vec<(PartitionKey, String)> = self
            .registry
            .iter()
            .filter_map(|entry| {
                if entry.role != LocalRole::Leader {
                    return None;
                }
                let isr = entry.leader.as_ref()?.isr();
                let target = entry
                    .assignment
                    .replicas
                    .iter()
                    .find(|n| **n != self.local_node_id && isr.contains(*n))?
                    .clone();
                Some((entry.key().clone(), target))
            })
            .collect();
        if candidates.is_empty() {
            return 0;
        }
        // A fixed order: with a budget that may not reach every partition, which
        // ones moved should not depend on the registry's iteration order.
        candidates.sort();
        let me = Arc::clone(self);
        let deadline = Instant::now() + budget;
        // Counted as they happen: a transfer still running when the budget
        // ends is not waited for, and the ones that finished count.
        let moved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&moved);
        let moves = tokio::task::spawn_blocking(move || {
            for (key, target) in candidates {
                if Instant::now() >= deadline {
                    break;
                }
                match me.transfer_leader_here(
                    &key,
                    &target,
                    false,
                    &[],
                    PreferredLeader::Keep,
                    None,
                    Some(deadline),
                ) {
                    Ok(_) => {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    Err(e) => tracing::warn!(
                        org_id = %key.0, topic = %key.1, partition = key.2, target = %target,
                        error = %e,
                        "replication: a leader could not be handed over before the stop"
                    ),
                }
            }
        });
        let _ = tokio::time::timeout(budget, moves).await;
        moved.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether the row, read again, shows `target` leading at `epoch` or
    /// later: the proposal was admitted although its acknowledgements were
    /// not seen in time. Looks for at most `TRANSFER_RESOLVE_MAX`.
    fn row_shows_move(
        &self,
        key: &PartitionKey,
        target: &str,
        epoch: u32,
        deadline: Option<Instant>,
    ) -> bool {
        let mut until = Instant::now() + TRANSFER_RESOLVE_MAX;
        if let Some(d) = deadline {
            until = until.min(d);
        }
        loop {
            if self
                .current_row(key)
                .is_some_and(|row| row.leader_node_id == target && row.leader_epoch >= epoch)
            {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Answers one inbound `TransferForward`: another node asking this one,
    /// the leader of the partition, to hand it over. Refused unless the
    /// request names this instance and environment and its sender replicates
    /// the partition (a node outside the set has nothing to ask of it). The
    /// transfer waits for the target and for the ledger, so it runs on a
    /// blocking thread. One request, one reply, then the stream is finished.
    ///
    /// `pub(crate)`: `replication::router` calls it for a `TransferForward`
    /// it has already matched to this manager's instance.
    pub(crate) async fn accept_transfer_forward(
        &self,
        remote_node_id: &str,
        request: TransferForward,
        mut send: BusSend,
    ) {
        let reply = self.answer_transfer_forward(remote_node_id, request).await;
        if let Err(e) =
            frames::write_frame(&mut send, &ReplFrame::TransferForwardReply(reply)).await
        {
            tracing::warn!(
                forwarded_from = %remote_node_id, error = %e,
                "replication: the reply to a forwarded transfer could not be written"
            );
        }
        let _ = send.shutdown().await;
    }

    async fn answer_transfer_forward(
        &self,
        remote_node_id: &str,
        request: TransferForward,
    ) -> TransferForwardReply {
        let refuse = |reason: &str| TransferForwardReply {
            leader_epoch: None,
            error: Some(ForwardError {
                code: forward::CODE_FORWARD_REFUSED.to_string(),
                message: format!("forward refused: {reason}"),
                texts: vec![reason.to_string()],
                ..ForwardError::default()
            }),
        };
        if request.instance_id != self.instance_id || self.shutdown.is_cancelled() {
            return refuse("unknown_instance");
        }
        if request.environment != self.local_env {
            tracing::warn!(
                forwarded_from = %remote_node_id,
                theirs = ?request.environment, ours = ?self.local_env,
                "replication: refused a forwarded transfer from another environment"
            );
            return refuse("environment_mismatch");
        }
        // Any member of this instance and environment may ask, as with a
        // forwarded publish: the node that took the request from the admin
        // has authorized it already, and the leader's own checks (live ISR,
        // catch-up, paused groups) decide whether the move can be made.
        let key: PartitionKey = (request.org_id, request.topic, request.partition);
        let Some(me) = self.me.upgrade() else {
            return refuse("unknown_instance");
        };
        let (target, dry_run, restore) =
            (request.target_node_id, request.dry_run, request.replicas);
        let expected = request
            .expected_epoch
            .map(|epoch| (request.expected_leader, epoch));
        // This node's own row decides who leads: a transfer is never handed
        // on, so one that arrives after the leadership moved is refused
        // (`NotPartitionLeader`) and its sender asks again.
        let outcome = tokio::task::spawn_blocking(move || {
            me.transfer_leader_here(
                &key,
                &target,
                dry_run,
                &restore,
                PreferredLeader::MoveTo,
                expected
                    .as_ref()
                    .map(|(node, epoch)| (node.as_str(), *epoch)),
                None,
            )
        })
        .await;
        match outcome {
            Ok(Ok(epoch)) => TransferForwardReply {
                leader_epoch: Some(epoch),
                error: None,
            },
            Ok(Err(e)) => TransferForwardReply {
                leader_epoch: None,
                error: Some(repl_error_to_wire(&e)),
            },
            Err(e) => {
                tracing::error!(
                    forwarded_from = %remote_node_id, error = %e,
                    "replication: the forwarded transfer failed"
                );
                refuse("handler_failed")
            }
        }
    }
}

const CODE_PARTITION_UNAVAILABLE: &str = "bus.partition_unavailable";
const CODE_NOT_ENOUGH_REPLICAS: &str = "bus.not_enough_replicas";
const CODE_NOT_A_REPLICA: &str = "bus.not_a_replica";
const CODE_EPOCH_FENCED: &str = "bus.epoch_fenced";
const CODE_NOT_LEADER: &str = "bus.not_leader";
const CODE_TRANSFER_TARGET_BEHIND: &str = "bus.transfer_target_behind";
const CODE_TRANSFER_BLOCKED: &str = "bus.transfer_blocked";
const CODE_TRANSFER_OUTCOME_UNKNOWN: &str = "bus.transfer_outcome_unknown";
const CODE_TRANSFER_REFUSED: &str = "bus.transfer_refused";
const CODE_NODE_WITHOUT_FORWARDING: &str = "bus.node_without_forwarding";
const CODE_REPLICATION_INTERNAL: &str = "bus.replication_internal_error";

/// A `ReplError` as it crosses the wire in a `TransferForwardReply`: the
/// stable code, with the variant's fields positionally (texts, then numbers)
/// as `forward::error_to_wire` does for a `BusServiceError`.
fn repl_error_to_wire(e: &ReplError) -> ForwardError {
    let (code, texts, numbers): (&str, Vec<String>, Vec<u64>) = match e {
        ReplError::NoAssignment { topic, partition } => (
            CODE_PARTITION_UNAVAILABLE,
            vec![topic.clone()],
            vec![u64::from(*partition)],
        ),
        ReplError::NotEnoughReplicas {
            topic,
            partition,
            isr,
            required,
        } => (
            CODE_NOT_ENOUGH_REPLICAS,
            vec![topic.clone()],
            vec![u64::from(*partition), u64::from(*isr), u64::from(*required)],
        ),
        ReplError::NotAReplica {
            topic,
            partition,
            node_id,
        } => (
            CODE_NOT_A_REPLICA,
            vec![topic.clone(), node_id.clone()],
            vec![u64::from(*partition)],
        ),
        ReplError::EpochFenced { have, requested } => (
            CODE_EPOCH_FENCED,
            Vec::new(),
            vec![u64::from(*have), u64::from(*requested)],
        ),
        ReplError::NotPartitionLeader {
            topic,
            partition,
            leader,
            leader_epoch,
        } => (
            CODE_NOT_LEADER,
            vec![topic.clone(), leader.clone()],
            vec![u64::from(*partition), u64::from(*leader_epoch)],
        ),
        ReplError::TransferTargetBehind {
            topic,
            partition,
            node_id,
        } => (
            CODE_TRANSFER_TARGET_BEHIND,
            vec![topic.clone(), node_id.clone()],
            vec![u64::from(*partition)],
        ),
        ReplError::TransferBlocked { topic, reason } => (
            CODE_TRANSFER_BLOCKED,
            vec![topic.clone(), reason.clone()],
            Vec::new(),
        ),
        ReplError::TransferOutcomeUnknown { topic, partition } => (
            CODE_TRANSFER_OUTCOME_UNKNOWN,
            vec![topic.clone()],
            vec![u64::from(*partition)],
        ),
        ReplError::TransferRefused { reason } => {
            (CODE_TRANSFER_REFUSED, vec![reason.clone()], Vec::new())
        }
        ReplError::NodeWithoutForwarding { node_id } => (
            CODE_NODE_WITHOUT_FORWARDING,
            vec![node_id.clone()],
            Vec::new(),
        ),
        ReplError::Internal(message) => {
            (CODE_REPLICATION_INTERNAL, vec![message.clone()], Vec::new())
        }
    };
    ForwardError {
        code: code.to_string(),
        message: e.to_string(),
        texts,
        numbers,
        acked: Vec::new(),
    }
}

/// The `ReplError` a `ForwardError` of `repl_error_to_wire` stands for. A
/// code or shape this build does not know is an `Internal` carrying the
/// leader's own message, never a guess at a variant.
fn repl_error_from_wire(error: ForwardError) -> ReplError {
    let text = |i: usize| error.texts.get(i).cloned();
    let number = |i: usize| error.numbers.get(i).and_then(|n| u32::try_from(*n).ok());
    let decoded = match error.code.as_str() {
        CODE_PARTITION_UNAVAILABLE => text(0)
            .zip(number(0))
            .map(|(topic, partition)| ReplError::NoAssignment { topic, partition }),
        CODE_NOT_ENOUGH_REPLICAS => text(0).zip(number(0)).zip(number(1)).zip(number(2)).map(
            |(((topic, partition), isr), required)| ReplError::NotEnoughReplicas {
                topic,
                partition,
                isr,
                required,
            },
        ),
        CODE_NOT_A_REPLICA => {
            text(0)
                .zip(text(1))
                .zip(number(0))
                .map(|((topic, node_id), partition)| ReplError::NotAReplica {
                    topic,
                    partition,
                    node_id,
                })
        }
        CODE_EPOCH_FENCED => number(0)
            .zip(number(1))
            .map(|(have, requested)| ReplError::EpochFenced { have, requested }),
        CODE_NOT_LEADER => {
            text(0)
                .zip(text(1))
                .zip(number(0))
                .map(
                    |((topic, leader), partition)| ReplError::NotPartitionLeader {
                        topic,
                        partition,
                        leader,
                        // Appended: a leader that predates it sends none.
                        leader_epoch: number(1).unwrap_or(0),
                    },
                )
        }
        CODE_TRANSFER_TARGET_BEHIND => {
            text(0)
                .zip(text(1))
                .zip(number(0))
                .map(
                    |((topic, node_id), partition)| ReplError::TransferTargetBehind {
                        topic,
                        partition,
                        node_id,
                    },
                )
        }
        CODE_TRANSFER_BLOCKED => text(0)
            .zip(text(1))
            .map(|(topic, reason)| ReplError::TransferBlocked { topic, reason }),
        CODE_TRANSFER_OUTCOME_UNKNOWN => text(0)
            .zip(number(0))
            .map(|(topic, partition)| ReplError::TransferOutcomeUnknown { topic, partition }),
        CODE_TRANSFER_REFUSED => text(0).map(|reason| ReplError::TransferRefused { reason }),
        CODE_NODE_WITHOUT_FORWARDING => {
            text(0).map(|node_id| ReplError::NodeWithoutForwarding { node_id })
        }
        // The leader refused the request itself (`answer_transfer_forward`):
        // its first text is the reason.
        forward::CODE_FORWARD_REFUSED => Some(ReplError::TransferRefused {
            reason: text(0).unwrap_or_else(|| error.message.clone()),
        }),
        _ => None,
    };
    decoded.unwrap_or_else(|| {
        ReplError::Internal(format!(
            "the leader refused the transfer: {}",
            error.message
        ))
    })
}

/// Why a forwarded publish got no reply.
enum RoundTripError {
    /// Nothing left this node: no stream could be opened, the dial timed
    /// out, or the request could not be encoded (too large).
    NotSent(String),
    /// The request left and no reply came: the stream ended, reset or
    /// garbled, or the deadline passed.
    NoAnswer(String),
    /// The peer does not take this kind of request; nothing was sent to it.
    Unsupported,
}

/// What a capability probe came back with.
struct ProbeAnswer {
    /// The `bus_features` bits the peer advertised.
    features: u32,
    /// The peer hosts no instance under the asked id.
    unhosted: bool,
}

/// How long a negative answer to a capability probe is believed.
const PROBE_MISS_TTL: Duration = Duration::from_secs(60);

/// The forwarding a peer advertising `features` offers.
fn forwarding_of(features: u32) -> NodeForwarding {
    if features & frames::BUS_FEATURES_FORWARDING == frames::BUS_FEATURES_FORWARDING {
        NodeForwarding::Capable
    } else {
        NodeForwarding::Lacking
    }
}

/// What `node` accepts, asked with a `LeoQuery` for no partition: the reply
/// of a node that knows the field carries its `bus_features`, and one that
/// predates it (or does not answer) reads as `0`, so a peer never heard from
/// is not sent a request it would drop in silence. Nothing in the query
/// changes anything on the peer.
async fn probe_features(
    transport: &dyn Transport,
    node: &str,
    instance_id: &str,
    timeout: Duration,
) -> Result<ProbeAnswer, String> {
    let exchange = async {
        let (mut recv, mut send) = transport
            .open_stream(node)
            .await
            .map_err(|e| e.to_string())?;
        let query = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: instance_id.to_string(),
            org_id: String::new(),
            topic: String::new(),
            partition: 0,
            known_epoch: 0,
            candidate_epoch: None,
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        });
        frames::write_frame(&mut send, &query)
            .await
            .map_err(|e| e.to_string())?;
        match frames::read_frame(&mut recv).await {
            Ok(ReplFrame::LeoReply(reply)) => Ok(ProbeAnswer {
                features: reply.bus_features,
                unhosted: reply.instance_unhosted,
            }),
            Ok(_) => Ok(ProbeAnswer {
                features: 0,
                unhosted: false,
            }),
            Err(e) => Err(e.to_string()),
        }
    };
    tokio::time::timeout(timeout.min(FORWARD_CONNECT_TIMEOUT), exchange)
        .await
        .map_err(|_| "no answer to the capability probe in time".to_string())?
}

/// One forwarded request on a fresh stream: the request out, the reply back,
/// all under the one deadline `timeout`. `sent` is set before the first byte
/// is written. `reply_of` takes the reply out of the frame that came back, or
/// names the kind of the frame when it is not the expected one.
async fn forward_round_trip<T>(
    transport: &dyn Transport,
    node: &str,
    request: ReplFrame,
    timeout: Duration,
    sent: &AtomicBool,
    reply_of: fn(ReplFrame) -> Result<T, &'static str>,
) -> Result<T, RoundTripError> {
    let exchange = async {
        let (mut recv, mut send) = match tokio::time::timeout(
            FORWARD_CONNECT_TIMEOUT,
            transport.open_forward_stream(node),
        )
        .await
        {
            Ok(Ok(streams)) => streams,
            Ok(Err(e)) => return Err(RoundTripError::NotSent(e.to_string())),
            Err(_) => {
                return Err(RoundTripError::NotSent(
                    "no stream within the connect timeout".to_string(),
                ))
            }
        };
        // Encoded, and its size checked, before any byte goes out: a request
        // this node cannot send is not a peer that cannot receive it.
        let mut encoded = Vec::new();
        if let Err(e) = frames::write_frame(&mut encoded, &request).await {
            return Err(RoundTripError::NotSent(format!(
                "the request cannot be encoded: {e}"
            )));
        }
        sent.store(true, Ordering::SeqCst);
        send.write_all(&encoded)
            .await
            .map_err(|e| RoundTripError::NoAnswer(e.to_string()))?;
        let _ = send.shutdown().await;
        match frames::read_frame(&mut recv).await {
            Ok(frame) => reply_of(frame).map_err(|kind| {
                RoundTripError::NoAnswer(format!(
                    "unexpected {kind} frame in answer to a forwarded request"
                ))
            }),
            Err(e) => Err(RoundTripError::NoAnswer(e.to_string())),
        }
    };
    match tokio::time::timeout(timeout, exchange).await {
        Ok(outcome) => outcome,
        Err(_) if sent.load(Ordering::SeqCst) => {
            Err(RoundTripError::NoAnswer("no reply in time".to_string()))
        }
        Err(_) => Err(RoundTripError::NotSent(
            "no stream within the deadline".to_string(),
        )),
    }
}

impl ReplicationManager {
    /// Hands `request` to `target` and waits for the reply `reply_of` takes
    /// out of its answer: the common half of `forward_publish` and
    /// `forward_consume`. `feature` is the `bus_features` bit `target` must
    /// not be known to lack.
    fn forward_request<T: Send + 'static>(
        &self,
        target: &str,
        feature: u32,
        request: ReplFrame,
        timeout: Duration,
        still_valid: &dyn Fn() -> bool,
        reply_of: fn(ReplFrame) -> Result<T, &'static str>,
    ) -> Result<T, ForwardUnavailable> {
        let Some(runtime) = self.runtime.clone() else {
            return Err(ForwardUnavailable::Unsupported);
        };
        if self.forward_blocked(target, feature) {
            return Err(ForwardUnavailable::PeerCannotForward(target.to_string()));
        }
        let not_sent = |reason: String| ForwardUnavailable::NotSent {
            node: target.to_string(),
            reason,
        };
        let unknown = |reason: String| ForwardUnavailable::OutcomeUnknown {
            node: target.to_string(),
            reason,
        };
        // Whether any byte of the request may have left this node: from then
        // on the leader may act on it, and a missing answer is not a refusal.
        let sent = Arc::new(AtomicBool::new(false));
        let ended_without_answer = |sent: &AtomicBool, reason: &str| {
            if sent.load(Ordering::SeqCst) {
                unknown(reason.to_string())
            } else {
                not_sent(reason.to_string())
            }
        };
        // The round trip runs on the runtime and this blocking thread waits
        // on a std channel: `block_on` would panic on a worker thread and a
        // `Runtime` handle must never be blocked on from one. Dial, stream
        // and exchange share the one deadline `timeout`; the caller waits a
        // second longer, so the round trip reports its own expiry exactly.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let transport = Arc::clone(&self.transport);
        let node = target.to_string();
        let task_sent = Arc::clone(&sent);
        let known_features = Arc::clone(&self.peer_features);
        let instance_id = self.instance_id.clone();
        let task = runtime.spawn(async move {
            let started = Instant::now();
            // A peer never heard from is asked what it accepts before it is
            // sent anything: a build that predates the request kind drops it
            // in silence, which would read as an unknown outcome.
            if !known_features.contains_key(&node) {
                match probe_features(transport.as_ref(), &node, &instance_id, timeout).await {
                    Ok(answer) if answer.features == 0 => {
                        let _ = tx.send(Err(RoundTripError::Unsupported));
                        return;
                    }
                    Ok(answer) => {
                        known_features.insert(node.clone(), answer.features);
                    }
                    Err(reason) => {
                        let _ = tx.send(Err(RoundTripError::NotSent(reason)));
                        return;
                    }
                }
            }
            if known_features.get(&node).is_some_and(|f| *f & feature == 0) {
                let _ = tx.send(Err(RoundTripError::Unsupported));
                return;
            }
            // A leader that predates the numbering of a stream's records
            // would write them as a plain batch: it gets no producer.
            let mut request = request;
            if let ReplFrame::ProduceForward(forwarded) = &mut request {
                if known_features
                    .get(&node)
                    .is_some_and(|f| *f & frames::BUS_FEATURE_STREAM_SEQ == 0)
                {
                    frames::strip_stream(forwarded);
                }
            }
            let outcome = forward_round_trip(
                transport.as_ref(),
                &node,
                request,
                timeout.saturating_sub(started.elapsed()),
                &task_sent,
                reply_of,
            )
            .await;
            let _ = tx.send(outcome);
        });
        let give_up_at = Instant::now() + timeout + Duration::from_secs(1);
        loop {
            match rx.recv_timeout(FORWARD_POLL) {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(RoundTripError::NotSent(reason))) => return Err(not_sent(reason)),
                Ok(Err(RoundTripError::NoAnswer(reason))) => return Err(unknown(reason)),
                Ok(Err(RoundTripError::Unsupported)) => {
                    return Err(ForwardUnavailable::PeerCannotForward(target.to_string()))
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if !still_valid() {
                        task.abort();
                        return Err(ended_without_answer(
                            &sent,
                            "the leader changed or was lost while the request was in flight",
                        ));
                    }
                    if Instant::now() >= give_up_at {
                        task.abort();
                        return Err(ended_without_answer(&sent, "no reply in time"));
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(ended_without_answer(
                        &sent,
                        "the forwarding task ended without a result",
                    ));
                }
            }
        }
    }

    /// What `node` is known to accept without asking it: this node, a peer
    /// that advertised its features (in a Hello or an earlier probe), or one
    /// whose negative answer is not older than `PROBE_MISS_TTL`.
    fn cached_forwarding(&self, node: &str) -> Option<NodeForwarding> {
        if node == self.local_node_id {
            return Some(NodeForwarding::Capable);
        }
        if let Some(features) = self.peer_features.get(node) {
            return Some(forwarding_of(*features));
        }
        self.probe_misses
            .get(node)
            .filter(|miss| miss.0.elapsed() < PROBE_MISS_TTL)
            .map(|miss| miss.1)
    }

    /// Asks `nodes` (index, id) what they accept, all at once, and waits for
    /// the answers no longer than `within` in all. A peer that does not
    /// answer in time is left out of the result. What a peer answered is
    /// remembered: the features of one that has any, and for the others the
    /// negative answer for `PROBE_MISS_TTL`, so that a placement does not ask
    /// the same old build again and again. Blocking, like `forward_request`.
    fn probe_peers(
        &self,
        nodes: Vec<(usize, String)>,
        within: Duration,
    ) -> Vec<(usize, NodeForwarding)> {
        let Some(runtime) = self.runtime.clone() else {
            return Vec::new();
        };
        let (tx, rx) = std::sync::mpsc::channel();
        for (index, node) in &nodes {
            let transport = Arc::clone(&self.transport);
            let instance_id = self.instance_id.clone();
            let (tx, index, node) = (tx.clone(), *index, node.clone());
            runtime.spawn(async move {
                let answer = probe_features(transport.as_ref(), &node, &instance_id, within).await;
                let _ = tx.send((index, node, answer));
            });
        }
        drop(tx);
        let give_up_at = Instant::now() + within + Duration::from_millis(500);
        let mut answers = Vec::new();
        while answers.len() < nodes.len() {
            let left = give_up_at.saturating_duration_since(Instant::now());
            let Ok((index, node, answer)) = rx.recv_timeout(left) else {
                break;
            };
            let Ok(answer) = answer else {
                continue;
            };
            let forwarding = if answer.unhosted {
                NodeForwarding::NotAMember
            } else {
                forwarding_of(answer.features)
            };
            if forwarding == NodeForwarding::Capable || (answer.features != 0 && !answer.unhosted) {
                self.peer_features.insert(node.clone(), answer.features);
                self.probe_misses.remove(&node);
            } else {
                self.probe_misses
                    .insert(node.clone(), (Instant::now(), forwarding));
            }
            answers.push((index, forwarding));
        }
        answers
    }

    /// Whether `node` is known not to take the forwarded request `feature`
    /// stands for: its `Hello` did not advertise the bit (a build from before
    /// that kind of forwarding).
    ///
    /// A peer that advertised it is dialed. One never heard from is probed
    /// first (`probe_features`) by `forward_request`; once it has been sent a
    /// request, no answer is an unknown outcome, not an unsupported peer: the
    /// request may have been processed.
    fn forward_blocked(&self, node: &str, feature: u32) -> bool {
        self.peer_features
            .get(node)
            .is_some_and(|features| *features & feature == 0)
    }
}

// ===== Real production implementations ======================================

/// Real `Transport`: one fresh `iroh` connection (no reuse across calls in
/// this wave - replication streams are long-lived, so the extra dial cost
/// on the rare leader-change/partition-open path is not worth the added
/// connection-cache bookkeeping yet) plus one `open_bi()` per call.
///
/// Streams for forwarded publishes (`open_forward_stream`) are different:
/// they are short and frequent, so they share one connection per peer
/// (`ConnectionPool`), which is closed once it has been idle, with no stream
/// in flight, for `FORWARD_CONNECTION_IDLE`. It must not outlive a peer's
/// restart for long: iroh keeps selecting the address of a peer's old
/// incarnation while any connection to it is open, which stalls every new
/// dial (`IrohMeshManager::close_bus_connections`).
pub struct IrohTransport {
    mesh: Arc<IrohMeshManager>,
    forward_connections: Arc<ConnectionPool<iroh::endpoint::Connection>>,
    query_dials: DialGate<iroh::endpoint::Connection>,
}

/// What a dial one caller ran came to, for the callers waiting on it.
#[derive(Clone)]
enum DialOutcome<C> {
    Done(Result<C, String>),
    /// The caller running the dial went away before it finished.
    Abandoned,
}

/// Lets the callers that dial one peer at the same time share one dial: the
/// first runs it, the rest wait for its outcome - a failure included, which
/// they take as their own instead of each sitting out a dead peer's dial. A
/// caller that arrives after the dial ended dials again, so nothing outlives
/// the attempt it was made for.
struct DialGate<C: Clone> {
    flights: DashMap<String, watch::Sender<Option<DialOutcome<C>>>>,
}

/// Ends a flight, with `Abandoned` unless `finish` ran first.
struct Flight<'a, C: Clone> {
    gate: &'a DialGate<C>,
    node_id: &'a str,
    outcome: watch::Sender<Option<DialOutcome<C>>>,
    finished: bool,
}

impl<C: Clone> Flight<'_, C> {
    fn finish(mut self, result: Result<C, String>) {
        self.end(DialOutcome::Done(result));
    }

    fn end(&mut self, outcome: DialOutcome<C>) {
        self.finished = true;
        // Removed first: a caller arriving from now on starts its own dial.
        self.gate.flights.remove(self.node_id);
        self.outcome.send_replace(Some(outcome));
    }
}

impl<C: Clone> Drop for Flight<'_, C> {
    fn drop(&mut self) {
        if !self.finished {
            self.end(DialOutcome::Abandoned);
        }
    }
}

impl<C: Clone> DialGate<C> {
    fn new() -> Self {
        Self {
            flights: DashMap::new(),
        }
    }

    async fn dial<F, Fut>(&self, node_id: &str, dial: F) -> Result<C, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<C, String>>,
    {
        loop {
            let waiting = match self.flights.entry(node_id.to_string()) {
                dashmap::mapref::entry::Entry::Occupied(e) => Err(e.get().subscribe()),
                dashmap::mapref::entry::Entry::Vacant(e) => {
                    let outcome = watch::channel(None).0;
                    e.insert(outcome.clone());
                    Ok(outcome)
                }
            };
            let mut waiting = match waiting {
                Ok(outcome) => {
                    let flight = Flight {
                        gate: self,
                        node_id,
                        outcome,
                        finished: false,
                    };
                    let result = dial().await;
                    flight.finish(result.clone());
                    return result;
                }
                Err(waiting) => waiting,
            };
            let outcome = loop {
                if let Some(outcome) = waiting.borrow().clone() {
                    break outcome;
                }
                if waiting.changed().await.is_err() {
                    break DialOutcome::Abandoned;
                }
            };
            match outcome {
                DialOutcome::Done(result) => return result,
                DialOutcome::Abandoned => continue,
            }
        }
    }
}

/// How long a pooled connection stays open with no forwarded request on it.
const FORWARD_CONNECTION_IDLE: Duration = Duration::from_secs(15);

/// A connection the pool can hold.
trait PoolConnection: Clone + Send + Sync + 'static {
    fn id(&self) -> usize;
    fn is_closed(&self) -> bool;
    fn close_idle(&self);
}

impl PoolConnection for iroh::endpoint::Connection {
    fn id(&self) -> usize {
        self.stable_id()
    }
    fn is_closed(&self) -> bool {
        self.close_reason().is_some()
    }
    fn close_idle(&self) {
        self.close(0u32.into(), b"idle");
    }
}

/// How busy a pooled connection is: the streams open on it, and when one
/// last started or ended.
struct UseState {
    in_flight: std::sync::atomic::AtomicUsize,
    last_used: parking_lot::Mutex<Instant>,
}

/// One stream's claim on a pooled connection; the connection is not idle
/// while any exists.
struct InFlight(Arc<UseState>);

impl Drop for InFlight {
    fn drop(&mut self) {
        // Stamped before the count drops, so a reaper that sees zero also
        // sees the end of this stream as the last use.
        *self.0.last_used.lock() = Instant::now();
        self.0
            .in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct PoolEntry<C> {
    connection: C,
    state: Arc<UseState>,
}

/// What a reaper pass found.
#[derive(Debug, PartialEq, Eq)]
enum Reaped {
    /// Closed and removed.
    Closed,
    /// Streams are open, or one ended recently: look again later.
    Busy,
    /// Already replaced or removed: nothing left to watch.
    Gone,
}

/// One connection per peer for forwarded publishes.
struct ConnectionPool<C: PoolConnection> {
    entries: DashMap<String, PoolEntry<C>>,
}

impl<C: PoolConnection> ConnectionPool<C> {
    fn new() -> Self {
        Self {
            entries: DashMap::new(),
        }
    }

    /// The live pooled connection to `node_id`, with a claim on it taken
    /// while the entry is locked: a reaper cannot close it in between.
    fn checkout(&self, node_id: &str) -> Option<(C, InFlight)> {
        let entry = self.entries.get_mut(node_id)?;
        if entry.connection.is_closed() {
            return None;
        }
        entry
            .state
            .in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *entry.state.last_used.lock() = Instant::now();
        Some((entry.connection.clone(), InFlight(Arc::clone(&entry.state))))
    }

    /// Pools a freshly dialed connection, already carrying the stream the
    /// caller is about to open on it.
    fn insert(&self, node_id: &str, connection: C) -> InFlight {
        let state = Arc::new(UseState {
            in_flight: std::sync::atomic::AtomicUsize::new(1),
            last_used: parking_lot::Mutex::new(Instant::now()),
        });
        self.entries.insert(
            node_id.to_string(),
            PoolEntry {
                connection,
                state: Arc::clone(&state),
            },
        );
        InFlight(state)
    }

    /// Drops the pooled connection `id` to `node_id` - only that one: a
    /// newer connection another caller pooled meanwhile stays.
    fn discard(&self, node_id: &str, id: usize) {
        self.entries
            .remove_if(node_id, |_, e| e.connection.id() == id);
    }

    /// Closes connection `id` to `node_id` if it has no stream in flight and
    /// none ended within `idle`. Both are checked again under the entry's
    /// lock, where `checkout` also takes its claim.
    fn reap_if_idle(&self, node_id: &str, id: usize, idle: Duration) -> Reaped {
        match self.entries.get(node_id) {
            Some(e) if e.connection.id() == id => {}
            _ => return Reaped::Gone,
        }
        match self.entries.remove_if(node_id, |_, e| {
            e.connection.id() == id
                && e.state.in_flight.load(std::sync::atomic::Ordering::SeqCst) == 0
                && e.state.last_used.lock().elapsed() >= idle
        }) {
            Some((_, e)) => {
                e.connection.close_idle();
                Reaped::Closed
            }
            None => match self.entries.get(node_id) {
                Some(e) if e.connection.id() == id => Reaped::Busy,
                _ => Reaped::Gone,
            },
        }
    }
}

/// A forwarded-publish reply stream that keeps its connection's claim until
/// it is dropped.
struct TrackedRecv {
    inner: BusRecv,
    _claim: InFlight,
}

impl AsyncRead for TrackedRecv {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl IrohTransport {
    pub fn new(mesh: Arc<IrohMeshManager>) -> Self {
        Self {
            mesh,
            forward_connections: Arc::new(ConnectionPool::new()),
            query_dials: DialGate::new(),
        }
    }

    /// Closes the pooled connection `connection_id` to `node_id` once it is
    /// idle; ends when it was closed, replaced or removed meanwhile.
    fn spawn_idle_reaper(&self, node_id: String, connection_id: usize) {
        let pool = Arc::downgrade(&self.forward_connections);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(FORWARD_CONNECTION_IDLE).await;
                let Some(pool) = pool.upgrade() else {
                    return;
                };
                if pool.reap_if_idle(&node_id, connection_id, FORWARD_CONNECTION_IDLE)
                    != Reaped::Busy
                {
                    return;
                }
            }
        });
    }
}

#[async_trait::async_trait]
impl Transport for IrohTransport {
    async fn open_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        let connection = self
            .mesh
            .connect_bus(node_id)
            .await
            .map_err(|e| ReplError::Internal(format!("connect_bus({node_id}): {e}")))?;
        let (send, recv) = connection
            .open_bi()
            .await
            .map_err(|e| ReplError::Internal(format!("open_bi({node_id}): {e}")))?;
        Ok((Box::new(recv), Box::new(send)))
    }

    async fn open_query_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        let connection = self
            .query_dials
            .dial(node_id, || async {
                self.mesh
                    .connect_bus(node_id)
                    .await
                    .map_err(|e| format!("connect_bus({node_id}): {e}"))
            })
            .await
            .map_err(ReplError::Internal)?;
        let (send, recv) = connection
            .open_bi()
            .await
            .map_err(|e| ReplError::Internal(format!("open_bi({node_id}): {e}")))?;
        Ok((Box::new(recv), Box::new(send)))
    }

    async fn open_forward_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
        if let Some((connection, claim)) = self.forward_connections.checkout(node_id) {
            match connection.open_bi().await {
                Ok((send, recv)) => {
                    return Ok((
                        Box::new(TrackedRecv {
                            inner: Box::new(recv),
                            _claim: claim,
                        }),
                        Box::new(send),
                    ));
                }
                Err(_) => {
                    drop(claim);
                    // Only this connection: another caller may already have
                    // pooled a fresh one.
                    self.forward_connections
                        .discard(node_id, connection.stable_id());
                }
            }
        }
        let connection = self
            .mesh
            .connect_bus(node_id)
            .await
            .map_err(|e| ReplError::Internal(format!("connect_bus({node_id}): {e}")))?;
        let (send, recv) = connection
            .open_bi()
            .await
            .map_err(|e| ReplError::Internal(format!("open_bi({node_id}): {e}")))?;
        let connection_id = connection.stable_id();
        let claim = self.forward_connections.insert(node_id, connection);
        self.spawn_idle_reaper(node_id.to_string(), connection_id);
        Ok((
            Box::new(TrackedRecv {
                inner: Box::new(recv),
                _claim: claim,
            }),
            Box::new(send),
        ))
    }
}

/// Real `LedgerAdmission`: PLAN-M2 §1c's majority-admission proof already
/// exists as `SyncLedgerStore::list_outbox_for_operation` - this is a thin,
/// straightforward wrapper, not a stub.
pub struct FjallLedgerAdmission {
    store: Arc<dyn SyncLedgerStore>,
}

impl FjallLedgerAdmission {
    pub fn new(store: Arc<dyn SyncLedgerStore>) -> Self {
        Self { store }
    }
}

impl LedgerAdmission for FjallLedgerAdmission {
    fn admitted_by(&self, op_id: OperationId) -> Vec<String> {
        match self.store.list_outbox_for_operation(op_id) {
            Ok(entries) => entries
                .into_iter()
                .filter(|e| e.acknowledged)
                .map(|e| e.target.as_str().to_string())
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "replication: list_outbox_for_operation failed");
                Vec::new()
            }
        }
    }
}

/// Alternate real `AssignmentStore`/`LedgerAdmission`: forwards to agent
/// L's already-landed `SqliteLedgerAssignmentStore`, which reaches the
/// ledger through `sync::runtime::{record_core_capture,
/// acknowledged_outbox_targets}` rather than a directly-injected
/// `Arc<dyn SyncLedgerStore>`. Kept alongside `FjallLedgerAdmission`
/// (above) rather than replacing it: `SqliteLedgerAssignmentStore::
/// admitted_by` depends on two `sync/runtime.rs` additions its own doc
/// comment flags as "outside this task's exclusive file list... flagged
/// for coordinator review" - if those do not land as written,
/// `FjallLedgerAdmission` (which needs no `sync/runtime.rs` change at all)
/// is the fallback wiring for wave 2.
///
/// The `self.get(...)`/`self.propose(...)`/`self.admitted_by(...)` calls
/// below resolve to `SqliteLedgerAssignmentStore`'s INHERENT methods, not
/// a recursive trait call: Rust always prefers an inherent method over a
/// trait method of the same name when both are in scope, so this is not
/// infinite recursion.
impl AssignmentStore for SqliteLedgerAssignmentStore {
    fn get(
        &self,
        instance_id: &str,
        org: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Option<PartitionAssignment>, ReplError> {
        self.get(instance_id, org, topic, partition)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }

    fn list_for_topic(
        &self,
        instance_id: &str,
        org: &str,
        topic: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError> {
        self.list_for_topic(instance_id, org, topic)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }

    fn list_for_node(
        &self,
        instance_id: &str,
        node_id: &str,
    ) -> Result<Vec<PartitionAssignment>, ReplError> {
        self.list_for_node(instance_id, node_id)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }

    fn preferred_leader_counts(
        &self,
        instance_id: &str,
    ) -> Result<std::collections::HashMap<String, u32>, ReplError> {
        self.preferred_leader_counts(instance_id)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }

    fn list_for_instance(&self, instance_id: &str) -> Result<Vec<PartitionAssignment>, ReplError> {
        self.list_for_instance(instance_id)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }

    fn propose(&self, assignment: PartitionAssignment) -> Result<OperationId, ReplError> {
        self.propose(&assignment)
            .map_err(|e| ReplError::Internal(e.to_string()))
    }
}

impl LedgerAdmission for SqliteLedgerAssignmentStore {
    fn admitted_by(&self, op_id: OperationId) -> Vec<String> {
        match self.admitted_by(op_id) {
            Ok(targets) => targets,
            Err(e) => {
                tracing::warn!(error = %e, "replication: SqliteLedgerAssignmentStore::admitted_by failed");
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::replication::frames::{ReplLeoReply, ReplTruncate};
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use tokio::io::{split, AsyncReadExt};

    fn assignment(
        org: &str,
        topic: &str,
        partition: u32,
        leader: &str,
        replicas: &[&str],
        isr: &[&str],
        epoch: u32,
    ) -> PartitionAssignment {
        PartitionAssignment {
            instance_id: "tentabus-00000001".to_string(),
            org_id: org.to_string(),
            topic: topic.to_string(),
            partition,
            leader_node_id: leader.to_string(),
            replicas: replicas.iter().map(|s| s.to_string()).collect(),
            isr: isr.iter().map(|s| s.to_string()).collect(),
            leader_epoch: epoch,
            updated_at_ms: 0,
            topic_generation: 0,
            epoch_slots: Default::default(),
        }
    }

    // ---- fakes ---------------------------------------------------------

    #[derive(Clone)]
    enum PeerScript {
        /// A follower of the querying candidate's own term: answers at the
        /// query's `known_epoch`, its log written under that epoch, and
        /// promises whatever candidacy asks.
        LeoReply {
            leo: u64,
            in_isr: bool,
        },
        /// Answers this reply, promising an asking candidacy unless the
        /// reply names a promise of its own.
        Reply(ReplLeoReply),
        /// Answers exactly this reply, whatever the query asked.
        Unpromised(ReplLeoReply),
        Unreachable,
        /// Connects only after this long, then answers exactly this reply: a
        /// live peer behind a link that is slow to come up.
        Slow(Duration, ReplLeoReply),
        /// A dial that never completes - a dead peer whose connect attempt
        /// has no timeout of its own.
        Hang,
    }

    /// In-memory `Transport`: `open_stream(peer)` spawns a task that reads
    /// whatever we write and, if it is a `LeoQuery`, answers per the
    /// peer's registered script. Anything else written (e.g. a leader
    /// feeder's own protocol) is simply never read back - harmless for the
    /// tests in this module, which never assert on feeder-side traffic.
    /// How a peer answers a forwarded publish stream.
    #[derive(Clone)]
    enum ForwardPeer {
        /// Reads the request, then drops the stream: what a leader that
        /// crashed after appending looks like to the sender. It answers the
        /// capability probe as a current build does.
        Old,
        /// A build from before forwarded requests: it answers the capability
        /// probe without features and drops any request it does not know.
        Predates,
        /// A build from before the commit frames: it answers the capability
        /// probe with the forwarding bits only, and drops any request.
        NoCommitBit,
        /// Reads the request and never answers.
        Silent,
        /// Hosts no instance under the asked id: answers the capability
        /// probe the way the router does for an unregistered one.
        NotHosted,
        /// Never completes the dial.
        HangsOnDial,
        Reply(ProduceForwardReply),
    }

    struct FakeTransport {
        scripts: DashMap<String, PeerScript>,
        dial_count: DashMap<String, u32>,
        forward_peers: DashMap<String, ForwardPeer>,
        forward_dials: DashMap<String, u32>,
        /// How long every dial takes before it succeeds or fails.
        dial_delay: Mutex<Duration>,
        query_dials: DialGate<()>,
        /// Dials made for `LeoQuery` streams only.
        query_dial_count: DashMap<String, u32>,
        query_in_flight: AtomicU32,
        query_max_in_flight: AtomicU32,
    }

    impl FakeTransport {
        fn new() -> Self {
            Self {
                scripts: DashMap::new(),
                dial_count: DashMap::new(),
                forward_peers: DashMap::new(),
                forward_dials: DashMap::new(),
                dial_delay: Mutex::new(Duration::ZERO),
                query_dials: DialGate::new(),
                query_dial_count: DashMap::new(),
                query_in_flight: AtomicU32::new(0),
                query_max_in_flight: AtomicU32::new(0),
            }
        }

        /// The most `LeoQuery` dials that were under way at once.
        fn max_query_dials_at_once(&self) -> u32 {
            self.query_max_in_flight.load(Ordering::SeqCst)
        }

        fn query_dials(&self, node_id: &str) -> u32 {
            self.query_dial_count.get(node_id).map(|v| *v).unwrap_or(0)
        }

        fn set_dial_delay(&self, delay: Duration) {
            *self.dial_delay.lock() = delay;
        }

        /// The dial: counted, as slow as `dial_delay` and the peer's script
        /// make it, ending in a refusal for an unreachable peer.
        async fn connect(&self, node_id: &str) -> Result<(), ReplError> {
            *self.dial_count.entry(node_id.to_string()).or_insert(0) += 1;
            let delay = *self.dial_delay.lock();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if !self.scripts.contains_key(node_id) && self.forward_peers.contains_key(node_id) {
                return Ok(());
            }
            let script = self
                .scripts
                .get(node_id)
                .map(|s| s.clone())
                .unwrap_or(PeerScript::Unreachable);
            if matches!(script, PeerScript::Unreachable) {
                return Err(ReplError::Internal(format!("unreachable: {node_id}")));
            }
            if matches!(script, PeerScript::Hang) {
                std::future::pending::<()>().await;
            }
            if let PeerScript::Slow(delay, _) = &script {
                tokio::time::sleep(*delay).await;
            }
            Ok(())
        }

        fn set_forward_peer(&self, node_id: &str, peer: ForwardPeer) {
            self.forward_peers.insert(node_id.to_string(), peer);
        }

        fn forward_dials(&self, node_id: &str) -> u32 {
            self.forward_dials.get(node_id).map(|v| *v).unwrap_or(0)
        }

        fn set_script(&self, node_id: &str, script: PeerScript) {
            self.scripts.insert(node_id.to_string(), script);
        }

        fn dials(&self, node_id: &str) -> u32 {
            self.dial_count.get(node_id).map(|v| *v).unwrap_or(0)
        }

        /// The far end of a capability probe: one `LeoQuery` in, one
        /// `LeoReply` out, with the feature bits of a current build or none.
        fn answer_probe(features: u32, unhosted: bool) -> (BusRecv, BusSend) {
            let (ours, theirs) = tokio::io::duplex(16 * 1024);
            tokio::spawn(async move {
                let (mut peer_recv, mut peer_send) = split(theirs);
                if let Ok(ReplFrame::LeoQuery(query)) = frames::read_frame(&mut peer_recv).await {
                    let reply = ReplLeoReply {
                        leo: 0,
                        hw: 0,
                        leader_epoch: query.known_epoch,
                        in_isr: false,
                        log_epoch: None,
                        leading: false,
                        ineligible: true,
                        committed: None,
                        leader_alive: false,
                        promised_epoch: None,
                        promises: true,
                        instance_unhosted: unhosted,
                        log_known: !unhosted,
                        isr_shrink_acked: false,
                        bus_features: features,
                    };
                    let _ = frames::write_frame(&mut peer_send, &ReplFrame::LeoReply(reply)).await;
                }
            });
            let (our_recv, our_send) = split(ours);
            (Box::new(our_recv), Box::new(our_send))
        }
    }

    #[async_trait::async_trait]
    impl Transport for FakeTransport {
        async fn open_forward_stream(
            &self,
            node_id: &str,
        ) -> Result<(BusRecv, BusSend), ReplError> {
            *self.forward_dials.entry(node_id.to_string()).or_insert(0) += 1;
            let peer = self
                .forward_peers
                .get(node_id)
                .map(|p| p.clone())
                .ok_or_else(|| ReplError::Internal(format!("unreachable: {node_id}")))?;
            if matches!(peer, ForwardPeer::HangsOnDial) {
                std::future::pending::<()>().await;
            }
            let (ours, theirs) = tokio::io::duplex(64 * 1024);
            tokio::spawn(async move {
                let (mut peer_recv, mut peer_send) = split(theirs);
                match frames::read_frame(&mut peer_recv).await {
                    Ok(ReplFrame::ProduceForward(_)) | Ok(ReplFrame::ConsumeForward(_))
                        if !matches!(peer, ForwardPeer::Predates) => {}
                    _ => return,
                }
                if matches!(peer, ForwardPeer::Silent) {
                    std::future::pending::<()>().await;
                }
                if let ForwardPeer::Reply(reply) = peer {
                    let _ =
                        frames::write_frame(&mut peer_send, &ReplFrame::ProduceForwardReply(reply))
                            .await;
                }
            });
            let (our_recv, our_send) = split(ours);
            Ok((Box::new(our_recv), Box::new(our_send)))
        }

        async fn open_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
            self.connect(node_id).await?;
            Ok(self.stream_to(node_id))
        }

        async fn open_query_stream(&self, node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
            let dial = || async {
                *self
                    .query_dial_count
                    .entry(node_id.to_string())
                    .or_insert(0) += 1;
                struct Under<'a>(&'a AtomicU32);
                impl Drop for Under<'_> {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let now = self.query_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                let _under = Under(&self.query_in_flight);
                self.query_max_in_flight.fetch_max(now, Ordering::SeqCst);
                let outcome = self.connect(node_id).await.map_err(|e| e.to_string());
                outcome
            };
            self.query_dials
                .dial(node_id, dial)
                .await
                .map_err(ReplError::Internal)?;
            Ok(self.stream_to(node_id))
        }
    }

    impl FakeTransport {
        /// The far end of a stream to a peer already dialed.
        fn stream_to(&self, node_id: &str) -> (BusRecv, BusSend) {
            // A peer set up only for forwarding answers the capability probe
            // the way a current build does, or, for `Predates`, without any.
            if !self.scripts.contains_key(node_id) {
                if let Some(peer) = self.forward_peers.get(node_id).map(|p| p.clone()) {
                    let features = match peer {
                        ForwardPeer::Predates | ForwardPeer::NotHosted => 0,
                        ForwardPeer::NoCommitBit => frames::BUS_FEATURES_FORWARDING,
                        _ => frames::LOCAL_BUS_FEATURES,
                    };
                    return Self::answer_probe(features, matches!(peer, ForwardPeer::NotHosted));
                }
            }
            let script = self
                .scripts
                .get(node_id)
                .map(|s| s.clone())
                .unwrap_or(PeerScript::Unreachable);
            let (ours, theirs) = tokio::io::duplex(16 * 1024);
            tokio::spawn(async move {
                let (mut peer_recv, mut peer_send) = split(theirs);
                if let Ok(ReplFrame::LeoQuery(query)) = frames::read_frame(&mut peer_recv).await {
                    let reply = match script {
                        PeerScript::LeoReply { leo, in_isr } => ReplLeoReply {
                            leo,
                            hw: leo,
                            leader_epoch: query.known_epoch,
                            in_isr,
                            log_epoch: Some(query.known_epoch),
                            leading: false,
                            ineligible: false,
                            committed: None,
                            leader_alive: false,
                            promised_epoch: query.candidate_epoch,
                            promises: true,
                            instance_unhosted: false,
                            log_known: true,
                            // A current build acknowledges a shrink notice.
                            isr_shrink_acked: query.isr_shrink_epoch.is_some(),
                            bus_features: 0,
                        },
                        PeerScript::Reply(reply) => ReplLeoReply {
                            promised_epoch: reply.promised_epoch.or(query.candidate_epoch),
                            ..reply
                        },
                        PeerScript::Unpromised(reply) | PeerScript::Slow(_, reply) => reply,
                        PeerScript::Unreachable | PeerScript::Hang => return,
                    };
                    let _ = frames::write_frame(&mut peer_send, &ReplFrame::LeoReply(reply)).await;
                }
            });
            let (our_recv, our_send) = split(ours);
            (Box::new(our_recv), Box::new(our_send))
        }
    }

    struct FakeLedger {
        acked: Mutex<std::collections::HashMap<OperationId, Vec<String>>>,
    }

    impl FakeLedger {
        fn new() -> Self {
            Self {
                acked: Mutex::new(std::collections::HashMap::new()),
            }
        }

        fn set_acked(&self, op_id: OperationId, acked: Vec<String>) {
            self.acked.lock().insert(op_id, acked);
        }

        fn clear_acked(&self) {
            self.acked.lock().clear();
        }
    }

    impl LedgerAdmission for FakeLedger {
        fn admitted_by(&self, op_id: OperationId) -> Vec<String> {
            self.acked.lock().get(&op_id).cloned().unwrap_or_default()
        }
    }

    /// Mirrors the materializer's extra admission gate documented in
    /// PLAN-M2 §1c (`core_materializer.rs`, agent L, not frozen - this is
    /// a reasonable stand-in, not an assertion about L's real behavior):
    /// `incoming.leader_epoch > stored.leader_epoch`, or (`==` and
    /// `incoming.leader_node_id < stored.leader_node_id`), plus the topic
    /// incarnation gate: a placement of an incarnation created before the
    /// topic's last deletion is dropped.
    struct FakeAssignmentStore {
        rows: Mutex<std::collections::HashMap<PartitionKey, PartitionAssignment>>,
        deleted_generations: Mutex<std::collections::HashMap<(String, String), u64>>,
        /// Runs once inside the next `propose`, after it has decided - a
        /// hook for something else happening while an election is running.
        on_propose: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        next_op: Mutex<u8>,
        fail_next: AtomicBool,
    }

    impl FakeAssignmentStore {
        fn new() -> Self {
            Self {
                rows: Mutex::new(std::collections::HashMap::new()),
                deleted_generations: Mutex::new(std::collections::HashMap::new()),
                on_propose: Mutex::new(None),
                next_op: Mutex::new(1),
                fail_next: AtomicBool::new(false),
            }
        }

        fn seed(&self, a: PartitionAssignment) {
            let key = (a.org_id.clone(), a.topic.clone(), a.partition);
            self.rows.lock().insert(key, a);
        }

        /// What materializing a topic delete does to this table: the
        /// placements go, and the delete keeps its place in the order a late
        /// placement of the deleted incarnation is judged against.
        fn delete_topic(&self, org: &str, topic: &str, generation: u64) {
            self.rows
                .lock()
                .retain(|k, _| !(k.0 == org && k.1 == topic));
            self.deleted_generations
                .lock()
                .insert((org.to_string(), topic.to_string()), generation);
        }

        fn fail_next_propose(&self) {
            self.fail_next.store(true, Ordering::SeqCst);
        }

        fn stored(&self, key: &PartitionKey) -> Option<PartitionAssignment> {
            self.rows.lock().get(key).cloned()
        }
    }

    impl AssignmentStore for FakeAssignmentStore {
        fn get(
            &self,
            instance_id: &str,
            org: &str,
            topic: &str,
            partition: u32,
        ) -> Result<Option<PartitionAssignment>, ReplError> {
            Ok(self
                .rows
                .lock()
                .get(&(org.to_string(), topic.to_string(), partition))
                .filter(|a| a.instance_id == instance_id)
                .cloned())
        }

        fn list_for_topic(
            &self,
            instance_id: &str,
            org: &str,
            topic: &str,
        ) -> Result<Vec<PartitionAssignment>, ReplError> {
            Ok(self
                .rows
                .lock()
                .values()
                .filter(|a| a.instance_id == instance_id && a.org_id == org && a.topic == topic)
                .cloned()
                .collect())
        }

        fn list_for_node(
            &self,
            instance_id: &str,
            node_id: &str,
        ) -> Result<Vec<PartitionAssignment>, ReplError> {
            Ok(self
                .rows
                .lock()
                .values()
                .filter(|a| a.instance_id == instance_id && a.replicas.iter().any(|r| r == node_id))
                .cloned()
                .collect())
        }

        fn list_for_instance(
            &self,
            instance_id: &str,
        ) -> Result<Vec<PartitionAssignment>, ReplError> {
            let mut rows: Vec<_> = self
                .rows
                .lock()
                .values()
                .filter(|a| a.instance_id == instance_id)
                .cloned()
                .collect();
            rows.sort_by(|a, b| {
                (&a.org_id, &a.topic, a.partition).cmp(&(&b.org_id, &b.topic, b.partition))
            });
            Ok(rows)
        }

        fn preferred_leader_counts(
            &self,
            instance_id: &str,
        ) -> Result<std::collections::HashMap<String, u32>, ReplError> {
            let mut counts = std::collections::HashMap::new();
            for row in self.rows.lock().values() {
                if row.instance_id == instance_id {
                    if let Some(preferred) = row.replicas.first() {
                        *counts.entry(preferred.clone()).or_insert(0) += 1;
                    }
                }
            }
            Ok(counts)
        }

        fn propose(&self, assignment: PartitionAssignment) -> Result<OperationId, ReplError> {
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(ReplError::Internal("forced propose failure".into()));
            }
            let key = (
                assignment.org_id.clone(),
                assignment.topic.clone(),
                assignment.partition,
            );
            let deleted_generation = self
                .deleted_generations
                .lock()
                .get(&(key.0.clone(), key.1.clone()))
                .copied()
                .unwrap_or(0);
            let mut rows = self.rows.lock();
            let admitted = match rows.get(&key) {
                _ if assignment.topic_generation < deleted_generation => false,
                None => true,
                // The materializer's order: a higher epoch, a lower node id on
                // a tie, and on the same epoch and leader the later write.
                Some(stored) => {
                    assignment.leader_epoch > stored.leader_epoch
                        || (assignment.leader_epoch == stored.leader_epoch
                            && (assignment.leader_node_id < stored.leader_node_id
                                || (assignment.leader_node_id == stored.leader_node_id
                                    && assignment.updated_at_ms >= stored.updated_at_ms)))
                }
            };
            if admitted {
                rows.insert(key, assignment);
            }
            drop(rows);
            if let Some(hook) = self.on_propose.lock().take() {
                hook();
            }
            let mut n = self.next_op.lock();
            let id = OperationId::from_hash([*n; 32]);
            *n = n.wrapping_add(1).max(1);
            Ok(id)
        }
    }

    struct FakeLeaderHandle {
        // `Mutex`, not a plain `Vec`: the live-ISR test below (T1's finding
        // (4)) needs to mutate this AFTER `spawn` already handed the
        // `Box<dyn LeaderHandle>` to `ReplicationManager`, simulating a
        // follower dropping out of (and rejoining) the ISR without a new
        // `apply_assignment` round trip - exactly what `preflight`/
        // `snapshot` must observe live now that they read `LeaderHandle::
        // isr()` instead of the static `PartitionAssignment.isr`.
        isr: Mutex<Vec<String>>,
        hw: AtomicU64,
        leo: AtomicU64,
        truncated: Mutex<Vec<(String, u64)>>,
        /// DLQ offsets handed to `note_offset_discarded`.
        discarded: Mutex<Vec<u64>>,
        stopped: AtomicBool,
        stale_epoch: AtomicU32,
        /// How long `await_acks` blocks before answering - stands in for a
        /// quorum that takes its time.
        ack_hold: Mutex<Duration>,
        /// How long `await_acks` still takes to return once the handle is
        /// stopped - a waiter thread descheduled right after its wait ended,
        /// which is when the registry can move on underneath it.
        stop_grace: Mutex<Duration>,
        truncations: AtomicU64,
        quorum_lease: AtomicBool,
        log_epoch: AtomicU32,
        committed: AtomicU64,
        /// When set, the replicas `await_acks` reports as acked instead of
        /// the whole ISR - a follower in the ISR that never acks.
        acked_override: Mutex<Option<u32>>,
        /// `open_writes` ran: this handle was installed as the serving one.
        writes_opened: AtomicBool,
        /// Runs inside `stop()` - a hook to observe what `stop()` runs under.
        on_stop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// `claim_term` ran.
        claimed: AtomicBool,
        /// Runs inside `claim_term()`, like `on_stop`; set from the factory's
        /// `claim_hook` at spawn, since the manager claims right after it
        /// installs the handle.
        on_claim: Option<ClaimHook>,
        /// What the replicas' acknowledged progress is reported as, where
        /// set; any other replica reads as caught up with `leo`.
        progress: Mutex<BTreeMap<String, ReplicaProgress>>,
        /// `close_writes_for_transfer` ran and `reopen_writes_after_transfer`
        /// did not follow.
        writes_closed: AtomicBool,
        /// What the handle was asked, in order: `close`, `reopen`, `progress`
        /// (each look at a replica's progress), `propose` (written by a hook
        /// of the assignment store).
        events: Mutex<Vec<&'static str>>,
        /// Runs inside `close_writes_for_transfer`, after the close: an
        /// append that was in progress landing, for instance.
        on_close: Mutex<Option<Box<dyn Fn(&FakeLeaderHandle) + Send>>>,
        /// Called with the number of `progress` looks so far; its answer, if
        /// any, replaces what `progress` holds for the replica.
        progress_script: Mutex<Option<Box<dyn Fn(usize) -> Option<ReplicaProgress> + Send>>>,
        /// `alone_cleared`: a lone RF 2 leader may commit alone.
        alone_cleared: AtomicBool,
        /// How many times `set_alone_cleared(false)` stood for a shrink.
        shrinks: AtomicU64,
        /// The followers `follower_leaving` was called for.
        leavings: Mutex<Vec<String>>,
    }

    impl FakeLeaderHandle {
        fn new(isr: Vec<String>, hw: u64, leo: u64) -> Self {
            Self {
                isr: Mutex::new(isr),
                hw: AtomicU64::new(hw),
                leo: AtomicU64::new(leo),
                truncated: Mutex::new(Vec::new()),
                discarded: Mutex::new(Vec::new()),
                stopped: AtomicBool::new(false),
                stale_epoch: AtomicU32::new(0),
                ack_hold: Mutex::new(Duration::ZERO),
                stop_grace: Mutex::new(Duration::ZERO),
                truncations: AtomicU64::new(0),
                quorum_lease: AtomicBool::new(true),
                log_epoch: AtomicU32::new(0),
                committed: AtomicU64::new(hw),
                acked_override: Mutex::new(None),
                writes_opened: AtomicBool::new(false),
                on_stop: Mutex::new(None),
                claimed: AtomicBool::new(false),
                on_claim: None,
                progress: Mutex::new(BTreeMap::new()),
                writes_closed: AtomicBool::new(false),
                events: Mutex::new(Vec::new()),
                on_close: Mutex::new(None),
                progress_script: Mutex::new(None),
                alone_cleared: AtomicBool::new(true),
                shrinks: AtomicU64::new(0),
                leavings: Mutex::new(Vec::new()),
            }
        }

        /// Makes `node` look `leo` acknowledged with `in_flight_bytes` sent
        /// and not yet acknowledged.
        fn set_progress(&self, node: &str, leo: u64, in_flight_bytes: u64) {
            self.progress.lock().insert(
                node.to_string(),
                ReplicaProgress {
                    leo,
                    in_flight_bytes,
                },
            );
        }

        /// Stands in for a peer refusing this leader's outbound `Hello`
        /// with `ReplReject::StaleEpoch { have }` - what `glue.rs`'s
        /// follower supervisor records on the real handle.
        fn note_stale_epoch(&self, have: u32) {
            self.stale_epoch.store(have, Ordering::SeqCst);
        }

        fn set_isr(&self, isr: Vec<String>) {
            *self.isr.lock() = isr;
        }
    }

    impl LeaderHandle for FakeLeaderHandle {
        fn isr(&self) -> Vec<String> {
            self.isr.lock().clone()
        }
        fn alone_cleared(&self) -> bool {
            self.alone_cleared.load(Ordering::SeqCst)
        }
        fn set_alone_cleared(&self, cleared: bool) {
            if !cleared {
                self.shrinks.fetch_add(1, Ordering::SeqCst);
            }
            self.alone_cleared.store(cleared, Ordering::SeqCst);
        }
        fn follower_leaving(&self, node_id: &str) -> bool {
            self.leavings.lock().push(node_id.to_string());
            true
        }
        fn shrink_seq(&self) -> u64 {
            self.shrinks.load(Ordering::SeqCst)
        }
        fn replica_progress(&self, node_id: &str) -> Option<ReplicaProgress> {
            let looks = {
                let mut events = self.events.lock();
                events.push("progress");
                events.iter().filter(|e| **e == "progress").count()
            };
            if let Some(script) = self.progress_script.lock().as_ref() {
                if let Some(progress) = script(looks) {
                    return Some(progress);
                }
            }
            Some(
                self.progress
                    .lock()
                    .get(node_id)
                    .copied()
                    .unwrap_or(ReplicaProgress {
                        leo: self.leo.load(Ordering::SeqCst),
                        in_flight_bytes: 0,
                    }),
            )
        }
        fn close_writes_for_transfer(&self) -> bool {
            self.writes_closed.store(true, Ordering::SeqCst);
            self.events.lock().push("close");
            if let Some(hook) = self.on_close.lock().as_ref() {
                hook(self);
            }
            true
        }
        fn reopen_writes_after_transfer(&self) {
            self.writes_closed.store(false, Ordering::SeqCst);
            self.events.lock().push("reopen");
        }
        fn truncation_count(&self) -> u64 {
            self.truncations.load(Ordering::SeqCst)
        }
        fn high_watermark(&self) -> u64 {
            self.hw.load(Ordering::SeqCst)
        }
        fn log_end_offset(&self) -> u64 {
            self.leo.load(Ordering::SeqCst)
        }
        /// Holds for `ack_hold` (capped at `timeout`) like a quorum that
        /// takes its time, but - like the real handle's closed waiters -
        /// returns as soon as the handle is stopped, with only the leader's
        /// own ack.
        fn await_acks(&self, _next_offset: u64, required: u32, timeout: Duration) -> AckOutcome {
            let until = std::time::Instant::now() + (*self.ack_hold.lock()).min(timeout);
            while std::time::Instant::now() < until && !self.stopped.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            let acked_nodes = if self.stopped.load(Ordering::SeqCst) {
                std::thread::sleep(*self.stop_grace.lock());
                1
            } else {
                self.acked_override
                    .lock()
                    .unwrap_or(self.isr.lock().len() as u32)
            };
            AckOutcome {
                acked_nodes,
                required,
                hw: self.high_watermark(),
            }
        }
        fn note_offset_commit(&self, _group: &str, _partition: u32, _offset: u64, _attempts: u32) {}
        fn note_offset_discarded(&self, offset: u64) {
            self.discarded.lock().push(offset);
        }
        fn send_truncate(&self, node: &str, to_offset: u64) {
            self.truncated.lock().push((node.to_string(), to_offset));
        }
        fn observed_stale_epoch(&self) -> Option<u32> {
            match self.stale_epoch.load(Ordering::SeqCst) {
                0 => None,
                e => Some(e),
            }
        }
        fn holds_quorum_lease(&self) -> bool {
            self.quorum_lease.load(Ordering::SeqCst)
        }
        fn open_writes(&self) {
            self.writes_opened.store(true, Ordering::SeqCst);
        }
        fn claim_term(&self) {
            self.claimed.store(true, Ordering::SeqCst);
            if let Some(hook) = &self.on_claim {
                hook();
            }
        }
        fn log_epoch(&self) -> u32 {
            self.log_epoch.load(Ordering::SeqCst)
        }
        fn committed_offset(&self) -> u64 {
            self.committed.load(Ordering::SeqCst)
        }
        fn stop(&self) {
            self.stopped.store(true, Ordering::SeqCst);
            if let Some(hook) = self.on_stop.lock().take() {
                hook();
            }
        }
    }

    type ClaimHook = Arc<dyn Fn() + Send + Sync>;

    struct FakeLeaderFactory {
        /// Handed to every handle spawned from now on (`on_claim`).
        claim_hook: Mutex<Option<ClaimHook>>,
        spawned: Mutex<Vec<PartitionAssignment>>,
        fail: AtomicBool,
        // `Arc`, not the `Box<dyn LeaderHandle>` `spawn` hands to the
        // manager: the live-ISR test below needs to keep mutating the SAME
        // handle (`set_isr`) after the manager already owns it.
        handles: Mutex<Vec<Arc<FakeLeaderHandle>>>,
        /// `log_end_offset` / `truncation_count` of every handle spawned
        /// from now on - the local log a rebuilt leader handle would see.
        spawn_leo: AtomicU64,
        spawn_truncations: AtomicU64,
    }

    impl FakeLeaderFactory {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                claim_hook: Mutex::new(None),
                spawned: Mutex::new(Vec::new()),
                fail: AtomicBool::new(false),
                handles: Mutex::new(Vec::new()),
                spawn_leo: AtomicU64::new(0),
                spawn_truncations: AtomicU64::new(0),
            })
        }
    }

    /// Thin `LeaderHandle` wrapper over a shared `Arc<FakeLeaderHandle>` so
    /// `FakeLeaderFactory::spawn` can both hand a `Box<dyn LeaderHandle>` to
    /// the manager AND keep its own `Arc` for the test to mutate afterward.
    struct SharedFakeLeaderHandle(Arc<FakeLeaderHandle>);

    impl LeaderHandle for SharedFakeLeaderHandle {
        fn isr(&self) -> Vec<String> {
            self.0.isr()
        }
        fn alone_cleared(&self) -> bool {
            self.0.alone_cleared()
        }
        fn set_alone_cleared(&self, cleared: bool) {
            self.0.set_alone_cleared(cleared);
        }
        fn follower_leaving(&self, node_id: &str) -> bool {
            self.0.follower_leaving(node_id)
        }
        fn shrink_seq(&self) -> u64 {
            self.0.shrink_seq()
        }
        fn replica_progress(&self, node_id: &str) -> Option<ReplicaProgress> {
            self.0.replica_progress(node_id)
        }
        fn close_writes_for_transfer(&self) -> bool {
            self.0.close_writes_for_transfer()
        }
        fn reopen_writes_after_transfer(&self) {
            self.0.reopen_writes_after_transfer()
        }
        fn truncation_count(&self) -> u64 {
            self.0.truncation_count()
        }
        fn high_watermark(&self) -> u64 {
            self.0.high_watermark()
        }
        fn log_end_offset(&self) -> u64 {
            self.0.log_end_offset()
        }
        fn await_acks(&self, next_offset: u64, required: u32, timeout: Duration) -> AckOutcome {
            self.0.await_acks(next_offset, required, timeout)
        }
        fn note_offset_commit(&self, group: &str, partition: u32, offset: u64, attempts: u32) {
            self.0
                .note_offset_commit(group, partition, offset, attempts)
        }
        fn note_offset_discarded(&self, offset: u64) {
            self.0.note_offset_discarded(offset)
        }
        fn send_truncate(&self, node: &str, to_offset: u64) {
            self.0.send_truncate(node, to_offset)
        }
        fn observed_stale_epoch(&self) -> Option<u32> {
            self.0.observed_stale_epoch()
        }
        fn holds_quorum_lease(&self) -> bool {
            self.0.holds_quorum_lease()
        }
        fn open_writes(&self) {
            self.0.open_writes()
        }
        fn claim_term(&self) {
            self.0.claim_term()
        }
        fn log_epoch(&self) -> u32 {
            self.0.log_epoch()
        }
        fn committed_offset(&self) -> u64 {
            self.0.committed_offset()
        }
        fn stop(&self) {
            self.0.stop()
        }
    }

    impl LeaderHandleFactory for FakeLeaderFactory {
        fn spawn(
            &self,
            assignment: &PartitionAssignment,
            _replica_streams: Vec<(String, BusRecv, BusSend)>,
        ) -> Result<Box<dyn LeaderHandle>, ReplError> {
            if self.fail.load(Ordering::SeqCst) {
                return Err(ReplError::Internal("forced leader spawn failure".into()));
            }
            self.spawned.lock().push(assignment.clone());
            let handle = Arc::new(FakeLeaderHandle {
                on_claim: self.claim_hook.lock().clone(),
                ..FakeLeaderHandle::new(
                    assignment.isr.clone(),
                    0,
                    self.spawn_leo.load(Ordering::SeqCst),
                )
            });
            handle.truncations.store(
                self.spawn_truncations.load(Ordering::SeqCst),
                Ordering::SeqCst,
            );
            self.handles.lock().push(Arc::clone(&handle));
            Ok(Box::new(SharedFakeLeaderHandle(handle)))
        }
    }

    struct FakeFollowerHandle {
        leo: AtomicU64,
        hw: AtomicU64,
        lease_expired: AtomicBool,
        log_epoch: AtomicU32,
        committed: AtomicU64,
        disconnected: AtomicBool,
        stopped: AtomicBool,
        /// `last_frame_age` in milliseconds; `u64::MAX`: nothing received.
        frame_age_ms: AtomicU64,
        /// The live in-sync set the leader last reported, if it did.
        leader_isr: Mutex<Option<Vec<String>>>,
    }

    struct FakeFollowerRunner {
        shared: Arc<FakeFollowerHandle>,
    }

    impl FollowerRunner for FakeFollowerRunner {
        fn leo(&self) -> u64 {
            self.shared.leo.load(Ordering::SeqCst)
        }
        fn hw(&self) -> u64 {
            self.shared.hw.load(Ordering::SeqCst)
        }
        fn lease_expired(&self) -> bool {
            self.shared.lease_expired.load(Ordering::SeqCst)
        }
        fn log_epoch(&self) -> u32 {
            self.shared.log_epoch.load(Ordering::SeqCst)
        }
        fn committed(&self) -> u64 {
            self.shared.committed.load(Ordering::SeqCst)
        }
        fn mark_leader_disconnected(&self) {
            self.shared.disconnected.store(true, Ordering::SeqCst);
        }
        fn leader_isr(&self) -> Option<Vec<String>> {
            self.shared.leader_isr.lock().clone()
        }
        fn last_frame_age(&self) -> Option<Duration> {
            match self.shared.frame_age_ms.load(Ordering::SeqCst) {
                u64::MAX => None,
                ms => Some(Duration::from_millis(ms)),
            }
        }
        fn stop(&self) {
            self.shared.stopped.store(true, Ordering::SeqCst);
        }
    }

    /// The lease `FakeFollowerFactory` reports; `PAST_THE_LEASE` outlasts it.
    const FAKE_UNDIALED_LEASE: Duration = Duration::from_millis(100);
    const FAKE_LEADER_LEASE: Duration = Duration::from_millis(50);

    struct FakeFollowerFactory {
        handles: Mutex<Vec<Arc<FakeFollowerHandle>>>,
        /// The local log `local_log_position` reads for any partition: end
        /// offset, high watermark (capped at the end offset) and epoch
        /// (`None`: written under the assignment's own epoch).
        local_leo: AtomicU64,
        local_hw: AtomicU64,
        local_epoch: Mutex<Option<u32>>,
        local_read_fails: AtomicBool,
        /// How many times `cut_to_committed` ran.
        cuts: Mutex<u32>,
        /// How long `cut_to_committed` takes, as a slow disk would.
        cut_delay: Mutex<Duration>,
        /// `fence:<epoch>` / `cut`, in call order.
        events: Mutex<Vec<String>>,
        /// The epoch the fake partition recognizes: raised by every fence,
        /// never lowered.
        recognized: AtomicU32,
        /// `election_stagger`; zero unless a test sets it.
        stagger: Mutex<Duration>,
        /// `restart_stand_grace`; zero unless a test sets it.
        restart_grace: Mutex<Duration>,
        /// `lone_candidate_probe`; zero unless a test sets it.
        lone_probe: Mutex<Duration>,
        /// `alone_after`: zero unless a test sets it.
        alone_after: Mutex<Duration>,
        /// How many times the leader's shrink notice made this node drop its
        /// caught-up claim.
        revoked: std::sync::atomic::AtomicU32,
        /// Every `fence_to_epoch` fails while set.
        fence_fails: AtomicBool,
        /// How long `fence_to_epoch` takes, as a slow disk would.
        fence_delay: Mutex<Duration>,
        /// `caught_up_since_start`: true unless a test says the node restarted
        /// behind its leader.
        caught_up: AtomicBool,
        /// How many times the manager said it led a partition.
        led_calls: std::sync::atomic::AtomicU32,
    }

    impl FakeFollowerFactory {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                handles: Mutex::new(Vec::new()),
                local_leo: AtomicU64::new(0),
                local_hw: AtomicU64::new(u64::MAX),
                local_epoch: Mutex::new(None),
                local_read_fails: AtomicBool::new(false),
                cuts: Mutex::new(0),
                cut_delay: Mutex::new(Duration::ZERO),
                events: Mutex::new(Vec::new()),
                recognized: AtomicU32::new(0),
                stagger: Mutex::new(Duration::ZERO),
                restart_grace: Mutex::new(Duration::ZERO),
                lone_probe: Mutex::new(Duration::ZERO),
                alone_after: Mutex::new(Duration::ZERO),
                revoked: std::sync::atomic::AtomicU32::new(0),
                fence_fails: AtomicBool::new(false),
                fence_delay: Mutex::new(Duration::ZERO),
                caught_up: AtomicBool::new(true),
                led_calls: std::sync::atomic::AtomicU32::new(0),
            })
        }
    }

    impl FollowerRunnerFactory for FakeFollowerFactory {
        /// Mirrors the real `GlueFollowerFactory`, which answers an authorized
        /// `Hello` with exactly one `accepted: true` `HelloAck`
        /// (`follower::run_follower_stream_with_hello`) and then keeps driving
        /// the stream. Acking matters for the tests below: `accept_stream`
        /// itself only ever writes a REJECT ack, so without an accept ack here
        /// an accepted Hello and a silently-dropped one are indistinguishable
        /// to whoever dialed.
        fn spawn(
            &self,
            _assignment: &PartitionAssignment,
            hello: ReplHello,
            _leader_recv: BusRecv,
            mut leader_send: BusSend,
        ) -> Result<Box<dyn FollowerRunner>, ReplError> {
            let ack = ReplHelloAck {
                accepted: true,
                follower_leo: 0,
                follower_hw: 0,
                // The real runner stores the Hello's epoch on the local
                // partition before acking; this fake has no partition.
                follower_epoch: hello.leader_epoch,
                // The value `accept_stream` just gated on.
                environment: hello.environment,
                reject: None,
                follower_log_epoch: None,
                follower_committed: None,
                bus_features: 0,
            };
            // `spawn` is sync and the frame write is not, so the ack goes out
            // on its own task - the same shape the real factory has (it hands
            // both halves to a spawned stream driver). Unlike the real one this
            // fake does not keep driving the stream after acking, so the read
            // half is dropped: nothing here asserts on stream liveness, only on
            // the verdict frame.
            tokio::spawn(async move {
                let _ = frames::write_frame(&mut leader_send, &ReplFrame::HelloAck(ack)).await;
            });
            let shared = Arc::new(FakeFollowerHandle {
                leo: AtomicU64::new(0),
                hw: AtomicU64::new(0),
                lease_expired: AtomicBool::new(false),
                // The records already on the local log keep their epoch; a
                // test that sets none follows a leader whose records it has.
                log_epoch: AtomicU32::new(self.local_epoch.lock().unwrap_or(hello.leader_epoch)),
                committed: AtomicU64::new(0),
                disconnected: AtomicBool::new(false),
                stopped: AtomicBool::new(false),
                frame_age_ms: AtomicU64::new(u64::MAX),
                leader_isr: Mutex::new(None),
            });
            self.handles.lock().push(Arc::clone(&shared));
            Ok(Box::new(FakeFollowerRunner { shared }))
        }

        fn undialed_lease(&self) -> Duration {
            FAKE_UNDIALED_LEASE
        }

        fn restart_stand_grace(&self) -> Duration {
            *self.restart_grace.lock()
        }

        fn lone_candidate_probe(&self) -> Duration {
            *self.lone_probe.lock()
        }

        fn alone_after(&self) -> Duration {
            *self.alone_after.lock()
        }

        fn forget_caught_up(&self, _assignment: &PartitionAssignment) {
            self.events.lock().push("forget".to_string());
        }

        fn revoke_caught_up(&self, _assignment: &PartitionAssignment, _epoch: u32, _shrink: u64) {
            self.revoked.fetch_add(1, Ordering::SeqCst);
            self.caught_up.store(false, Ordering::SeqCst);
        }

        fn caught_up_since_start(&self, _assignment: &PartitionAssignment) -> bool {
            self.caught_up.load(Ordering::SeqCst)
        }

        fn note_led(&self, _assignment: &PartitionAssignment) {
            self.led_calls.fetch_add(1, Ordering::SeqCst);
            self.caught_up.store(true, Ordering::SeqCst);
        }

        fn leader_lease(&self) -> Duration {
            FAKE_LEADER_LEASE
        }

        fn election_stagger(&self) -> Duration {
            *self.stagger.lock()
        }

        fn fence_to_epoch(
            &self,
            _assignment: &PartitionAssignment,
            epoch: u32,
        ) -> Result<u32, ReplError> {
            std::thread::sleep(*self.fence_delay.lock());
            if self.fence_fails.load(Ordering::SeqCst) {
                return Err(ReplError::Internal("forced fence failure".into()));
            }
            self.events.lock().push(format!("fence:{epoch}"));
            Ok(self
                .recognized
                .fetch_max(epoch, Ordering::SeqCst)
                .max(epoch))
        }

        fn cut_to_committed(
            &self,
            assignment: &PartitionAssignment,
        ) -> Result<LogPosition, ReplError> {
            self.events.lock().push("cut".to_string());
            std::thread::sleep(*self.cut_delay.lock());
            let log = self.local_log_position(assignment)?;
            self.local_leo.store(log.committed, Ordering::SeqCst);
            *self.cuts.lock() += 1;
            self.local_log_position(assignment)
        }

        fn local_log_position(
            &self,
            assignment: &PartitionAssignment,
        ) -> Result<LogPosition, ReplError> {
            if self.local_read_fails.load(Ordering::SeqCst) {
                return Err(ReplError::Internal("forced local log read failure".into()));
            }
            let leo = self.local_leo.load(Ordering::SeqCst);
            Ok(LogPosition {
                epoch: self.local_epoch.lock().unwrap_or(assignment.leader_epoch),
                leo,
                committed: self.local_hw.load(Ordering::SeqCst).min(leo),
            })
        }
    }

    #[derive(Default)]
    struct FakeAudit {
        failovers: Mutex<u32>,
        /// `duration_ms` of every failover, in order.
        failover_durations: Mutex<Vec<u64>>,
        transfers: Mutex<u32>,
        evictions: Mutex<u32>,
    }

    impl ReplAudit for FakeAudit {
        fn failover(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _from_node: Option<&str>,
            _to_node: &str,
            _from_epoch: u32,
            _to_epoch: u32,
            duration_ms: u64,
            _reason: &str,
        ) {
            *self.failovers.lock() += 1;
            self.failover_durations.lock().push(duration_ms);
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
            *self.transfers.lock() += 1;
        }
        fn evicted(&self, _node_id: &str, _reason: &str, _count: u32) {
            *self.evictions.lock() += 1;
        }
    }

    struct Fixture {
        manager: Arc<ReplicationManager>,
        transport: Arc<FakeTransport>,
        assignments: Arc<FakeAssignmentStore>,
        ledger: Arc<FakeLedger>,
        leader_factory: Arc<FakeLeaderFactory>,
        follower_factory: Arc<FakeFollowerFactory>,
        audit: Arc<FakeAudit>,
    }

    fn build(local_node_id: &str) -> Fixture {
        let transport = Arc::new(FakeTransport::new());
        let ledger = Arc::new(FakeLedger::new());
        let assignments = Arc::new(FakeAssignmentStore::new());
        let leader_factory = FakeLeaderFactory::new();
        let follower_factory = FakeFollowerFactory::new();
        let audit = Arc::new(FakeAudit::default());
        let manager = ReplicationManager::new(ReplicationManagerConfig {
            instance_id: "tentabus-00000001".to_string(),
            local_node_id: local_node_id.to_string(),
            local_env: NodeEnvironment::Prod,
            transport: transport.clone(),
            ledger: ledger.clone(),
            assignments: assignments.clone(),
            leader_factory: leader_factory.clone(),
            follower_factory: follower_factory.clone(),
            audit: audit.clone(),
            leo_query_timeout: Duration::from_millis(60),
            majority_await_timeout: Duration::from_millis(150),
        });
        Fixture {
            manager,
            transport,
            assignments,
            ledger,
            leader_factory,
            follower_factory,
            audit,
        }
    }

    // ---- apply_assignment: role per node ---------------------------------

    #[tokio::test]
    async fn apply_assignment_gives_each_node_the_correct_local_role() {
        let leader_fx = build("l");
        let a = assignment("org", "orders", 0, "l", &["l", "f1", "f2"], &["l", "f1"], 1);
        leader_fx.manager.apply_assignment(a.clone()).await;
        assert_eq!(
            leader_fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 1 }
        );

        let follower_fx = build("f1");
        follower_fx.manager.apply_assignment(a.clone()).await;
        assert_eq!(
            follower_fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "l".to_string(),
                epoch: 1,
            }
        );

        let bystander_fx = build("z");
        bystander_fx.manager.apply_assignment(a).await;
        assert_eq!(
            bystander_fx.manager.role("org", "orders", 0),
            PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment
            }
        );
    }

    /// The poll and an accepted `Hello` waiting for its row both apply the first
    /// row of a partition. Each spawns a leader handle, and the registry keeps
    /// one: the other is stopped, not dropped, because a dropped handle keeps
    /// dialing the replicas with its epoch (`GlueLeaderHandle` has no `Drop`).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_first_assignments_of_a_partition_leave_one_leader_handle_running() {
        for round in 0..200 {
            let fx = build("l");
            let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l"], 1);
            let applies: Vec<_> = (0..6)
                .map(|_| {
                    let manager = Arc::clone(&fx.manager);
                    let a = a.clone();
                    tokio::spawn(async move { manager.apply_assignment(a).await })
                })
                .collect();
            for apply in applies {
                apply.await.expect("apply task");
            }
            let handles = fx.leader_factory.handles.lock();
            let running = handles
                .iter()
                .filter(|h| !h.stopped.load(Ordering::SeqCst))
                .count();
            assert_eq!(
                running,
                1,
                "round {round}: {} handles spawned, {running} still running; the registry holds one",
                handles.len()
            );
        }
    }

    /// A node that is no longer a replica stops the handles its entry still
    /// holds, also the ones attached while its own stop was running.
    #[tokio::test]
    async fn removing_an_entry_stops_the_handles_it_holds() {
        let fx = build("l");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l"], 1);
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let runner = Arc::new(FakeFollowerHandle {
            leo: AtomicU64::new(0),
            hw: AtomicU64::new(0),
            lease_expired: AtomicBool::new(false),
            log_epoch: AtomicU32::new(0),
            committed: AtomicU64::new(0),
            disconnected: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            frame_age_ms: AtomicU64::new(0),
            leader_isr: Mutex::new(None),
        });
        fx.manager.registry.get_mut(&key).unwrap().follower = Some(Box::new(FakeFollowerRunner {
            shared: Arc::clone(&runner),
        }));

        assert!(fx.manager.remove_entry_stopping(&key).is_some());

        assert!(fx.manager.registry.get(&key).is_none());
        assert!(
            fx.leader_factory.handles.lock()[0]
                .stopped
                .load(Ordering::SeqCst),
            "the leader handle of a removed entry was dropped, not stopped"
        );
        assert!(
            runner.stopped.load(Ordering::SeqCst),
            "the follower runner of a removed entry was dropped, not stopped"
        );
    }

    // W5 review finding D2: `apply_assignment` must refuse a row whose
    // `instance_id` does not match this manager's own - the registry key
    // carries no instance component (`PartitionKey`'s own doc), so without
    // this check a caller that forgot to filter by instance would spawn a
    // `LeaderHandle` for another instance's partition here and then reject
    // that instance's real leader's `Hello` as `UnknownInstance` forever.
    #[tokio::test]
    async fn apply_assignment_refuses_a_row_for_a_different_instance() {
        let fx = build("l");
        let mut a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        a.instance_id = "tentabus-0badc0de".to_string();
        fx.manager.apply_assignment(a).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment
            },
            "a row for another instance must never land in this manager's registry"
        );
    }

    #[tokio::test]
    async fn apply_assignment_spawns_the_leader_without_dialing() {
        let fx = build("l");
        let a = assignment("org", "t", 0, "l", &["l", "f1", "f2"], &["l"], 1);
        fx.manager.apply_assignment(a).await;
        // The manager never dials on the apply path (NON-NEGOTIABLE note on
        // `apply_assignment`): a dead peer's connect timeout must never delay
        // the registry insert or the leader's own serving capability. The
        // dialing is the glue supervisor's job - one stream-less supervisor
        // per other replica (glue's `spawn_with_epoch_mode`), covered by the
        // glue unit tests and the three-node handshake suite.
        assert_eq!(fx.transport.dials("f1"), 0);
        assert_eq!(fx.transport.dials("f2"), 0);
        assert_eq!(fx.leader_factory.spawned.lock().len(), 1);
    }

    // ---- full election happy path ----------------------------------------

    #[tokio::test]
    async fn lease_expiry_election_reaches_promoted_with_its_own_next_epoch() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;

        // f2 answers the LeoQuery at the SAME leo as f1's own (no
        // `FollowerRunner` is attached in this fixture, so f1's own_leo
        // falls back to 0 - see `FollowerRunner::leo`'s doc) - a tie,
        // which f1 wins on the lowest-node_id rule (K-M2-3). "l" (crashed)
        // never answers at all.
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key.clone()).await;

        // Majority: propose succeeded (fake store admits epoch 5 -> 64, the
        // first after 5 in f1's slot), and the ledger reports f2 acknowledged it.
        let stored = fx.assignments.stored(&key).expect("assignment stored");
        assert_eq!(stored.leader_epoch, 64);
        assert_eq!(stored.leader_node_id, "f1");

        // Find the op id the fake store actually admitted for this key by
        // asking the ledger to acknowledge every candidate id 1..=8 is
        // wasteful; instead poll via the manager's own retry path: since
        // `majority_await_timeout` is 150 ms and nobody acked yet, the
        // attempt should currently be `AwaitingMajority` or already
        // `Abandoned{NoMajority}` - supply the ack out from under it by
        // scripting the ledger for ALL plausible ids, then retry once.
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        fx.manager.apply_assignment(stored.clone()).await;
        // This fixture re-applies the node's own row, so the leader the
        // takeover starts from is the row's: heard last seven seconds ago.
        fx.manager.on_peer_connected(&stored.leader_node_id);
        fx.manager
            .peers
            .get_mut(stored.leader_node_id.as_str())
            .unwrap()
            .last_signal = Some(Instant::now() - Duration::from_secs(7));
        fx.manager.run_election(key.clone()).await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 128 },
            "standing again from 64: the next epoch in its own slot"
        );
        assert_eq!(*fx.audit.failovers.lock(), 1);
        let took = fx.audit.failover_durations.lock()[0];
        assert!(
            took >= 7000,
            "the takeover is timed from the old leader's last sign of life, not from the vote: {took} ms"
        );
    }

    // ---- promotion dispatches the truncate it derived -------------------

    /// K-M2-1's `execute_promotion_actions` half of truncate-on-divergence.
    /// `election.rs`'s own test covers *which* replica gets truncated to
    /// *what* offset; this is the only place that decision is carried onto
    /// the `LeaderHandle` a follower stream can actually observe, and
    /// nothing else in this module ever reads `FakeLeaderHandle::truncated`
    /// - without this test the action could be dropped on the floor there
    /// and every other check would still pass.
    #[tokio::test]
    async fn promotion_dispatches_the_truncate_target_onto_the_new_leader_handle() {
        let fx = build("f1");
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0u32);
        let proposed = assignment(
            "org",
            "orders",
            0,
            "f1",
            &["l", "f1", "f2"],
            &["f1", "f2"],
            6,
        );
        // What `run_election` guarantees before it gets here: the node
        // already replicates the partition, and `propose` has materialized
        // the proposal locally.
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;
        fx.assignments.seed(proposed.clone());

        fx.manager
            .execute_promotion_actions(
                &key,
                &proposed,
                vec![
                    PromotionAction::SetLeaderEpoch(6),
                    PromotionAction::StartFeeders,
                    PromotionAction::SendTruncate {
                        node: "f2".to_string(),
                        to: 5,
                    },
                ],
            )
            .await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 6 },
            "promotion actions must leave this node leader at the new epoch"
        );
        let handles = fx.leader_factory.handles.lock();
        let handle = handles
            .last()
            .expect("promotion must spawn exactly one leader handle");
        assert_eq!(
            *handle.truncated.lock(),
            vec![("f2".to_string(), 5)],
            "the derived truncate target must reach the handle that owns f2's stream"
        );
    }

    /// A DLQ record retried or discarded reaches the leader handle of its
    /// OWN DLQ partition - the stream whose followers hold copies of the
    /// record - not the source topic's partition of the same number, whose
    /// replicas may be other nodes entirely.
    #[tokio::test]
    async fn a_handled_dlq_record_reaches_the_leader_handle_of_its_dlq_partition() {
        let fx = build("l");
        let led = assignment("org", "__dlq.orders", 0, "l", &["l", "f1"], &["l", "f1"], 3);
        fx.assignments.seed(led.clone());
        fx.manager.apply_assignment(led).await;

        fx.manager.note_dlq_handled("org", "__dlq.orders", 0, 7);
        fx.manager.note_dlq_handled("org", "__dlq.orders", 1, 8);
        fx.manager.note_dlq_handled("org", "orders", 0, 9);

        let handles = fx.leader_factory.handles.lock();
        let handle = handles
            .last()
            .expect("leading the partition spawns its handle");
        assert_eq!(*handle.discarded.lock(), vec![7]);
    }

    // ---- no majority: abandon, then retryable -----------------------------

    #[tokio::test]
    async fn no_majority_abandons_and_a_later_retry_can_still_succeed() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        // Tie at leo 0 (no `FollowerRunner` attached - f1's own_leo
        // defaults to 0), which f1 wins on the lowest-node_id rule.
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        // Nobody acks -> majority window (150 ms) elapses -> Abandoned.
        fx.manager.run_election(key.clone()).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "l".to_string(),
                epoch: 1,
            }
        );

        // Retry: this time the ledger reports f2 acked whichever op id
        // comes out (the fake store's ids are deterministic small bytes).
        for raw in 1u8..=6 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        fx.manager.run_election(key.clone()).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    #[tokio::test]
    async fn propose_failure_leaves_the_partition_a_follower() {
        let fx = build("f1");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        fx.assignments.fail_next_propose();

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "l".to_string(),
                epoch: 1,
            }
        );
    }

    // ---- two candidates, same epoch: only the lower node_id wins ----------

    #[test]
    fn fake_assignment_store_epoch_gate_admits_only_the_lower_node_id_at_a_tie() {
        let store = FakeAssignmentStore::new();
        let base = assignment("org", "t", 0, "l", &["l", "a", "b"], &["l", "a", "b"], 1);
        store.seed(base.clone());

        let mut from_b = base.clone();
        from_b.leader_node_id = "b".to_string();
        from_b.leader_epoch = 2;
        store.propose(from_b.clone()).expect("b proposes first");
        assert_eq!(
            store
                .get("tentabus-00000001", "org", "t", 0)
                .unwrap()
                .unwrap()
                .leader_node_id,
            "b"
        );

        // "a" proposes the SAME epoch (a genuine split-vote race) - since
        // "a" < "b" lexicographically, this must win over the already
        // stored "b" entry despite arriving second.
        let mut from_a = base.clone();
        from_a.leader_node_id = "a".to_string();
        from_a.leader_epoch = 2;
        store.propose(from_a).expect("a proposes second");
        assert_eq!(
            store
                .get("tentabus-00000001", "org", "t", 0)
                .unwrap()
                .unwrap()
                .leader_node_id,
            "a"
        );

        // A third, higher-node-id proposal at the SAME epoch must now lose
        // against the already-admitted "a".
        let mut from_c = base;
        from_c.leader_node_id = "c".to_string();
        from_c.leader_epoch = 2;
        store.propose(from_c).expect("c proposes third");
        assert_eq!(
            store
                .get("tentabus-00000001", "org", "t", 0)
                .unwrap()
                .unwrap()
                .leader_node_id,
            "a"
        );
    }

    // ---- candidate not in ISR never proposes (via the manager) ------------

    #[tokio::test]
    async fn manager_never_proposes_when_local_node_is_not_in_isr() {
        let fx = build("f1");
        // f1 is a replica but NOT in the ISR.
        let a = assignment("org", "orders", 0, "l", &["l", "f1", "f2"], &["l", "f2"], 1);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key).await;

        assert!(
            fx.assignments
                .stored(&("org".into(), "orders".into(), 0))
                .unwrap()
                .leader_node_id
                == "l"
        );
        assert_eq!(fx.transport.dials("l"), 0);
        assert_eq!(fx.transport.dials("f2"), 0);
    }

    // ---- preflight ---------------------------------------------------------

    #[tokio::test]
    async fn preflight_rejects_not_enough_replicas() {
        let fx = build("l");
        // RF=3 -> min_isr=2, but ISR only has the leader itself.
        let a = assignment("org", "orders", 0, "l", &["l", "f1", "f2"], &["l"], 1);
        fx.manager.apply_assignment(a).await;
        let err = fx
            .manager
            .preflight("org", "orders", 0, Acks::Quorum)
            .unwrap_err();
        assert!(matches!(
            err,
            ReplError::NotEnoughReplicas {
                isr: 1,
                required: 2,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn preflight_ok_for_rf1() {
        let fx = build("solo");
        let a = assignment("org", "orders", 0, "solo", &["solo"], &["solo"], 3);
        fx.manager.apply_assignment(a).await;
        assert_eq!(
            fx.manager
                .preflight("org", "orders", 0, Acks::Leader)
                .unwrap(),
            3
        );
    }

    /// T1's finding (4): `preflight`'s `min_isr` gate and `snapshot()`'s
    /// `isr` field must both track the LIVE ISR (`LeaderHandle::isr`,
    /// stood in here by a `FakeLeaderHandle` mutated out-of-band via
    /// `set_isr`, exactly as `PartitionLeader::reconcile_follower`
    /// mutates the real one on an ack timeout/reconnect) rather than the
    /// static `PartitionAssignment.isr` last seen at `apply_assignment`
    /// time - "stop one follower" (simulated: shrink the live ISR without
    /// touching the registered assignment at all) must make BOTH observe
    /// the shrink immediately, refuse a write once below `min_isr`, then
    /// recover once the follower "restarts" (the live ISR expands again).
    #[tokio::test]
    async fn preflight_and_snapshot_track_the_live_isr_not_the_static_assignment() {
        let fx = build("l");
        // RF=3 -> min_isr=2. The registered assignment's OWN isr field
        // stays `[l, f1, f2]` for the whole test - only the live
        // `FakeLeaderHandle` is mutated, proving neither read path falls
        // back to the stale static field.
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.manager.apply_assignment(a).await;
        assert_eq!(
            fx.manager
                .preflight("org", "orders", 0, Acks::Quorum)
                .unwrap(),
            1,
            "full live ISR must satisfy min_isr=2"
        );
        let snap = fx.manager.snapshot("org", Some("orders"));
        assert_eq!(snap.partitions[0].isr.len(), 3);

        // "Stop one follower": the live ISR shrinks to `[l, f1]` - still
        // >= min_isr=2, so preflight must still succeed.
        let handle = fx.leader_factory.handles.lock()[0].clone();
        handle.set_isr(vec!["l".to_string(), "f1".to_string()]);
        assert_eq!(
            fx.manager
                .preflight("org", "orders", 0, Acks::Quorum)
                .unwrap(),
            1
        );
        let snap = fx.manager.snapshot("org", Some("orders"));
        assert_eq!(
            snap.partitions[0].isr,
            vec!["l".to_string(), "f1".to_string()],
            "snapshot must reflect the live shrink immediately, not the static [l,f1,f2]"
        );

        // "Stop the second follower": live ISR shrinks to `[l]` alone,
        // below min_isr=2 - preflight must now refuse.
        handle.set_isr(vec!["l".to_string()]);
        let err = fx
            .manager
            .preflight("org", "orders", 0, Acks::Quorum)
            .unwrap_err();
        assert!(matches!(
            err,
            ReplError::NotEnoughReplicas {
                isr: 1,
                required: 2,
                ..
            }
        ));
        let snap = fx.manager.snapshot("org", Some("orders"));
        assert_eq!(snap.partitions[0].isr, vec!["l".to_string()]);

        // "Restart": the follower rejoins the live ISR - preflight must
        // succeed again without any new `apply_assignment` call.
        handle.set_isr(vec!["l".to_string(), "f1".to_string(), "f2".to_string()]);
        assert_eq!(
            fx.manager
                .preflight("org", "orders", 0, Acks::Quorum)
                .unwrap(),
            1
        );
        let snap = fx.manager.snapshot("org", Some("orders"));
        assert_eq!(snap.partitions[0].isr.len(), 3);
    }

    fn node_info(snap: &ReplicationSnapshot, node_id: &str) -> ReplicaNodeInfo {
        snap.nodes
            .iter()
            .find(|n| n.node_id == node_id)
            .unwrap_or_else(|| panic!("{node_id} missing from the snapshot"))
            .clone()
    }

    /// K1: `reachable` and `last_heartbeat_ms_ago` come from the mesh's
    /// connect/disconnect events and the last signal heard, not constants.
    #[tokio::test]
    async fn snapshot_reports_a_disconnected_peer_as_unreachable_with_a_growing_heartbeat_age() {
        let fx = build("l");
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1", "f2"],
                &["l", "f1", "f2"],
                1,
            ))
            .await;
        fx.manager.on_peer_connected("f1");
        fx.manager.on_peer_connected("f2");
        let snap = fx.manager.snapshot("org", Some("orders"));
        assert!(node_info(&snap, "f1").reachable);
        assert!(node_info(&snap, "f1").last_heartbeat_ms_ago.is_some());
        assert!(
            node_info(&snap, "l").reachable,
            "the local node is always reachable"
        );

        fx.manager.on_peer_disconnected("f1");
        tokio::time::sleep(Duration::from_millis(60)).await;
        let first = node_info(&fx.manager.snapshot("org", Some("orders")), "f1");
        assert!(!first.reachable, "a peer the mesh dropped is unreachable");
        let first_age = first.last_heartbeat_ms_ago.expect("a past signal");
        assert!(first_age >= 60, "age {first_age} must cover the sleep");
        tokio::time::sleep(Duration::from_millis(60)).await;
        let second = node_info(&fx.manager.snapshot("org", Some("orders")), "f1");
        assert!(
            second.last_heartbeat_ms_ago.unwrap() > first_age,
            "the age must keep growing while the peer stays silent"
        );
        assert!(
            node_info(&fx.manager.snapshot("org", Some("orders")), "f2").reachable,
            "an unrelated peer stays reachable"
        );
    }

    /// The frames of a replication stream count as proof of life even after
    /// the mesh reported the peer gone, until they stop arriving.
    #[tokio::test]
    async fn a_disconnected_leader_whose_stream_still_delivers_is_reachable_until_it_goes_quiet() {
        let fx = build("f1");
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1"],
                &["l", "f1"],
                1,
            ))
            .await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let runner = Arc::new(FakeFollowerHandle {
            leo: AtomicU64::new(0),
            hw: AtomicU64::new(0),
            lease_expired: AtomicBool::new(false),
            log_epoch: AtomicU32::new(0),
            committed: AtomicU64::new(0),
            disconnected: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            frame_age_ms: AtomicU64::new(200),
            leader_isr: Mutex::new(None),
        });
        fx.manager.registry.get_mut(&key).unwrap().follower = Some(Box::new(FakeFollowerRunner {
            shared: Arc::clone(&runner),
        }));
        fx.manager.on_peer_connected("l");
        fx.manager.on_peer_disconnected("l");

        let snap = fx.manager.snapshot("org", Some("orders"));
        assert!(node_info(&snap, "l").reachable);

        runner.frame_age_ms.store(60_000, Ordering::SeqCst);
        let snap = fx.manager.snapshot("org", Some("orders"));
        assert!(!node_info(&snap, "l").reachable);
    }

    /// The mesh still holds the connection of a peer that was killed, for
    /// 20-25 s; a peer whose replication stream went silent is shown gone
    /// within the stream's own bound.
    #[tokio::test]
    async fn a_connected_peer_whose_stream_went_silent_is_unreachable_before_the_mesh_notices() {
        let fx = build("f1");
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1"],
                &["l", "f1"],
                1,
            ))
            .await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let runner = Arc::new(FakeFollowerHandle {
            leo: AtomicU64::new(0),
            hw: AtomicU64::new(0),
            lease_expired: AtomicBool::new(false),
            log_epoch: AtomicU32::new(0),
            committed: AtomicU64::new(0),
            disconnected: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            frame_age_ms: AtomicU64::new(200),
            leader_isr: Mutex::new(None),
        });
        fx.manager.registry.get_mut(&key).unwrap().follower = Some(Box::new(FakeFollowerRunner {
            shared: Arc::clone(&runner),
        }));
        fx.manager.on_peer_connected("l");
        assert!(node_info(&fx.manager.snapshot("org", Some("orders")), "l").reachable);

        // The stream has been silent past its bound and so has the mesh's
        // own signal, which the mesh still counts as connected.
        runner.frame_age_ms.store(7_000, Ordering::SeqCst);
        age_peer_signal(&fx.manager, "l", Duration::from_secs(7));
        assert!(
            !node_info(&fx.manager.snapshot("org", Some("orders")), "l").reachable,
            "7 s of silence on a stream that speaks every 500 ms"
        );
    }

    /// A peer never heard from (no mesh event, no frame) is not reachable,
    /// and a heartbeat after a disconnect does not resurrect it past the
    /// freshness window while the mesh still says it is down.
    #[tokio::test]
    async fn snapshot_treats_a_peer_never_heard_from_as_unreachable() {
        let fx = build("l");
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1"],
                &["l", "f1"],
                1,
            ))
            .await;
        let info = node_info(&fx.manager.snapshot("org", Some("orders")), "f1");
        assert!(!info.reachable);
        assert_eq!(info.last_heartbeat_ms_ago, None);
        assert!(!fx.manager.node_reachable("f1"));
        fx.manager.on_peer_connected("f1");
        assert!(fx.manager.node_reachable("f1"));
    }

    fn forward_request() -> ProduceForward {
        ProduceForward {
            instance_id: "tentabus-00000001".to_string(),
            environment: NodeEnvironment::Prod,
            org_id: "org".to_string(),
            topic: "orders".to_string(),
            actor: Some("alice".to_string()),
            actor_kind: "user".to_string(),
            correlation_id: None,
            origin: "test".to_string(),
            broker_dead_letter: false,
            producer: None,
            groups: Vec::new(),
            reply_within_ms: 0,
            topic_generation: 0,
            partitions: 0,
        }
    }

    async fn forward(
        manager: &Arc<ReplicationManager>,
        target: &str,
    ) -> Result<ProduceForwardReply, ForwardUnavailable> {
        forward_within(manager, target, Duration::from_secs(2), || true).await
    }

    async fn forward_within(
        manager: &Arc<ReplicationManager>,
        target: &str,
        deadline: Duration,
        still_valid: impl Fn() -> bool + Send + 'static,
    ) -> Result<ProduceForwardReply, ForwardUnavailable> {
        let manager = Arc::clone(manager);
        let target = target.to_string();
        tokio::task::spawn_blocking(move || {
            manager.forward_publish(&target, forward_request(), deadline, &still_valid)
        })
        .await
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn forward_publish_returns_the_leaders_reply() {
        let fx = build("f1");
        let reply = ProduceForwardReply {
            result: None,
            error: Some(frames::ForwardError {
                code: "bus.not_leader".to_string(),
                ..Default::default()
            }),
        };
        fx.transport
            .set_forward_peer("l", ForwardPeer::Reply(reply.clone()));
        assert_eq!(forward(&fx.manager, "l").await.unwrap(), reply);
    }

    /// A peer that takes the request and then drops the stream may have
    /// appended it: that is an unknown outcome, never "not sent", and the
    /// peer is not written off as unable to forward.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stream_dropped_after_the_request_was_written_is_an_unknown_outcome() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::Old);
        assert!(matches!(
            forward(&fx.manager, "l").await,
            Err(ForwardUnavailable::OutcomeUnknown { .. })
        ));
        assert!(!fx
            .manager
            .forward_blocked("l", frames::BUS_FEATURE_PRODUCE_FORWARD));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unreachable_peer_is_not_sent_to() {
        let fx = build("f1");
        assert!(matches!(
            forward(&fx.manager, "nobody").await,
            Err(ForwardUnavailable::NotSent { .. })
        ));
        assert!(!fx
            .manager
            .forward_blocked("nobody", frames::BUS_FEATURE_PRODUCE_FORWARD));
    }

    /// Dial and exchange are one deadline: a dial that never completes ends
    /// as "not sent" at the deadline, not after the dial's own timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_deadline_covers_the_dial() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::HangsOnDial);
        let started = Instant::now();
        let result = forward_within(&fx.manager, "l", Duration::from_millis(300), || true).await;
        assert!(
            matches!(result, Err(ForwardUnavailable::NotSent { .. })),
            "{result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reply_that_never_comes_is_an_unknown_outcome_at_the_deadline() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::Silent);
        let started = Instant::now();
        let result = forward_within(&fx.manager, "l", Duration::from_millis(300), || true).await;
        assert!(
            matches!(result, Err(ForwardUnavailable::OutcomeUnknown { .. })),
            "{result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    /// The caller stops waiting as soon as the leader it sent to is gone, and
    /// the round trip it spawned goes with it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_caller_that_stops_waiting_ends_the_round_trip() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::Silent);
        let polls = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let seen = Arc::clone(&polls);
        let started = Instant::now();
        let result = forward_within(&fx.manager, "l", Duration::from_secs(30), move || {
            seen.fetch_add(1, Ordering::SeqCst) < 2
        })
        .await;
        assert!(
            matches!(result, Err(ForwardUnavailable::OutcomeUnknown { .. })),
            "{result:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_whose_hello_lacked_the_feature_is_never_dialed_for_forwarding() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::Old);
        fx.manager.peer_features.insert("l".to_string(), 0);
        assert!(matches!(
            forward(&fx.manager, "l").await,
            Err(ForwardUnavailable::PeerCannotForward(_))
        ));
        assert_eq!(fx.transport.forward_dials("l"), 0);
    }

    fn age_peer_signal(manager: &ReplicationManager, node_id: &str, by: Duration) {
        manager
            .peers
            .get_mut(node_id)
            .expect("peer entry")
            .last_signal = Some(
            Instant::now()
                .checked_sub(by)
                .expect("a long-running clock"),
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_the_mesh_holds_a_connection_to_is_reachable_only_while_it_was_heard_from() {
        let fx = build("l");
        fx.manager.on_peer_connected("p");
        assert!(fx.manager.node_reachable("p"));
        age_peer_signal(&fx.manager, "p", MESH_SIGNAL_FRESH + Duration::from_secs(1));
        assert!(
            !fx.manager.node_reachable("p"),
            "a connected peer that has been silent for longer than the heartbeat window"
        );
        fx.manager.note_peer_signal("p");
        assert!(fx.manager.node_reachable("p"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_startup_seed_does_not_overwrite_what_the_event_loop_recorded() {
        let fx = build("l");
        fx.manager.on_peer_disconnected("down");
        fx.manager
            .seed_connected_peers(&["down".to_string(), "fresh".to_string()]);
        assert!(
            !fx.manager.node_reachable("down"),
            "the later disconnect stands"
        );
        assert!(
            fx.manager.node_reachable("fresh"),
            "a peer no event named is seeded"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_lagged_events_the_mesh_set_replaces_the_recorded_state() {
        let fx = build("l");
        fx.manager.on_peer_connected("gone");
        fx.manager.on_peer_disconnected("back");
        fx.manager.reconcile_connected_peers(&["back".to_string()]);
        assert!(
            fx.manager.node_reachable("back"),
            "a missed PeerConnected is recovered"
        );
        assert!(
            !fx.manager.node_reachable("gone"),
            "a missed PeerDisconnected is recovered"
        );
    }

    #[derive(Clone)]
    struct FakeConn {
        id: usize,
        closed: Arc<AtomicBool>,
    }

    impl FakeConn {
        fn new(id: usize) -> Self {
            Self {
                id,
                closed: Arc::new(AtomicBool::new(false)),
            }
        }
    }

    impl PoolConnection for FakeConn {
        fn id(&self) -> usize {
            self.id
        }
        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
        fn close_idle(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_reaper_leaves_a_connection_with_a_stream_in_flight_however_long_it_was_idle() {
        let pool = ConnectionPool::new();
        let conn = FakeConn::new(1);
        let claim = pool.insert("p", conn.clone());
        assert_eq!(pool.reap_if_idle("p", 1, Duration::ZERO), Reaped::Busy);
        assert!(!conn.is_closed());
        drop(claim);
        assert_eq!(pool.reap_if_idle("p", 1, Duration::ZERO), Reaped::Closed);
        assert!(conn.is_closed());
        assert!(pool.checkout("p").is_none());
    }

    #[test]
    fn a_connection_that_just_served_a_stream_is_not_idle_yet() {
        let pool = ConnectionPool::new();
        let conn = FakeConn::new(1);
        drop(pool.insert("p", conn.clone()));
        assert_eq!(
            pool.reap_if_idle("p", 1, Duration::from_secs(60)),
            Reaped::Busy
        );
        assert!(!conn.is_closed());
    }

    #[test]
    fn a_checkout_after_the_reap_pass_started_keeps_the_connection_open() {
        let pool = ConnectionPool::new();
        let conn = FakeConn::new(1);
        drop(pool.insert("p", conn.clone()));
        let (_, claim) = pool.checkout("p").expect("pooled");
        assert_eq!(pool.reap_if_idle("p", 1, Duration::ZERO), Reaped::Busy);
        assert!(!conn.is_closed());
        drop(claim);
    }

    /// A caller whose stream failed on connection 1 must not evict
    /// connection 2, pooled by another caller in the meantime.
    #[test]
    fn a_failed_caller_discards_only_its_own_connection() {
        let pool = ConnectionPool::new();
        drop(pool.insert("p", FakeConn::new(1)));
        drop(pool.insert("p", FakeConn::new(2)));
        pool.discard("p", 1);
        let (conn, _claim) = pool.checkout("p").expect("the newer connection stays");
        assert_eq!(conn.id(), 2);
        pool.discard("p", 2);
        assert!(pool.checkout("p").is_none());
    }

    #[test]
    fn a_reaper_watching_a_replaced_connection_stands_down() {
        let pool = ConnectionPool::new();
        drop(pool.insert("p", FakeConn::new(1)));
        drop(pool.insert("p", FakeConn::new(2)));
        assert_eq!(pool.reap_if_idle("p", 1, Duration::ZERO), Reaped::Gone);
    }

    #[derive(Default)]
    struct RecordingForwardHandler {
        calls: Mutex<Vec<(String, ProduceForward)>>,
        consume_calls: Mutex<Vec<(String, ConsumeForward)>>,
        commit_calls: Mutex<Vec<(String, CommitForward)>>,
    }

    impl ForwardedPublishHandler for RecordingForwardHandler {
        fn publish_forwarded(&self, from: &str, request: ProduceForward) -> ProduceForwardReply {
            self.calls.lock().push((from.to_string(), request));
            ProduceForwardReply {
                result: Some(frames::ForwardResult {
                    duplicate: false,
                    accepted: 1,
                    deduplicated: 0,
                    partitions: Vec::new(),
                    schema_rejected: 0,
                    schema_dropped: 0,
                    fenced: 0,
                }),
                error: None,
            }
        }

        fn consume_forwarded(&self, from: &str, request: ConsumeForward) -> ConsumeForwardReply {
            self.consume_calls.lock().push((from.to_string(), request));
            ConsumeForwardReply {
                records: Some(Vec::new()),
                error: None,
            }
        }

        fn commit_forwarded(&self, from: &str, request: CommitForward) -> CommitForwardReply {
            self.commit_calls.lock().push((from.to_string(), request));
            CommitForwardReply {
                committed: Some(Vec::new()),
                error: None,
            }
        }
    }

    fn consume_request() -> ConsumeForward {
        ConsumeForward {
            instance_id: "tentabus-00000001".to_string(),
            environment: NodeEnvironment::Prod,
            org_id: "org".to_string(),
            topic: "orders".to_string(),
            group: "g".to_string(),
            actor: Some("alice".to_string()),
            actor_kind: "user".to_string(),
            correlation_id: None,
            origin: "test".to_string(),
            max_bytes: 1024,
            max_records: None,
            max_wait_ms: 10,
            topic_generation: 0,
            partitions: 0,
            only_partitions: Vec::new(),
            manual: false,
        }
    }

    fn commit_request() -> CommitForward {
        CommitForward {
            instance_id: "tentabus-00000001".to_string(),
            environment: NodeEnvironment::Prod,
            org_id: "org".to_string(),
            topic: "orders".to_string(),
            group: "g".to_string(),
            actor: Some("alice".to_string()),
            actor_kind: "user".to_string(),
            correlation_id: None,
            origin: "test".to_string(),
            topic_generation: 0,
            partitions: 0,
            offsets: vec![frames::ForwardOffset {
                partition: 0,
                offset: 3,
            }],
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_commit_reaches_the_handler_with_the_senders_identity() {
        let (fx, handler) = leader_with_forward_handler().await;
        let reply = fx
            .manager
            .answer_commit_forward("f1", commit_request())
            .await;
        assert!(reply.error.is_none(), "{:?}", reply.error);
        let calls = handler.commit_calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "f1");
        assert_eq!(calls[0].1.group, "g");
        assert_eq!(calls[0].1.offsets[0].offset, 3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_commit_from_another_environment_or_instance_is_refused() {
        let (fx, handler) = leader_with_forward_handler().await;
        let mut other_env = commit_request();
        other_env.environment = NodeEnvironment::Dev;
        let reply = fx.manager.answer_commit_forward("f1", other_env).await;
        assert_eq!(
            reply
                .error
                .as_ref()
                .and_then(|e| e.texts.first())
                .map(String::as_str),
            Some("environment_mismatch")
        );
        let mut other_instance = commit_request();
        other_instance.instance_id = "tentabus-00000002".to_string();
        let reply = fx.manager.answer_commit_forward("f1", other_instance).await;
        assert_eq!(
            reply
                .error
                .as_ref()
                .and_then(|e| e.texts.first())
                .map(String::as_str),
            Some("unknown_instance")
        );
        assert!(handler.commit_calls.lock().is_empty());
    }

    /// A peer that forwards reads but predates the commit bit (a build from
    /// before manual reads) is never sent a commit or a manual read: it would
    /// drop the frame, or ignore `manual` and commit what the caller meant to
    /// keep. An ordinary read still goes to it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_without_the_commit_bit_is_never_sent_a_commit_or_a_manual_read() {
        let fx = build("f1");
        fx.manager
            .peer_features
            .insert("l".to_string(), frames::BUS_FEATURES_FORWARDING);
        let manager = Arc::clone(&fx.manager);
        let (commit, manual, automatic) = tokio::task::spawn_blocking(move || {
            let mut manual = consume_request();
            manual.manual = true;
            (
                manager.forward_commit("l", commit_request(), Duration::from_secs(2), &|| true),
                manager.forward_consume("l", manual, Duration::from_secs(2), &|| true),
                manager.forward_consume("l", consume_request(), Duration::from_secs(2), &|| true),
            )
        })
        .await
        .unwrap();
        assert!(
            matches!(commit, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{commit:?}"
        );
        assert!(
            matches!(manual, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{manual:?}"
        );
        assert!(
            !matches!(automatic, Err(ForwardUnavailable::PeerCannotForward(_))),
            "an ordinary read is still forwarded: {automatic:?}"
        );
        assert_eq!(
            fx.transport.forward_dials("l"),
            1,
            "only the ordinary read was dialed"
        );
    }

    /// A probe that answers WITHOUT the commit bit: the peer is learned (with
    /// the forwarding bits only), and a manual read or a commit is refused
    /// before anything is sent to it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_probe_answered_without_the_commit_bit_keeps_commits_and_manual_reads_away() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::NoCommitBit);
        let manager = Arc::clone(&fx.manager);
        let (commit, manual) = tokio::task::spawn_blocking(move || {
            let mut manual = consume_request();
            manual.manual = true;
            (
                manager.forward_commit("l", commit_request(), Duration::from_secs(2), &|| true),
                manager.forward_consume("l", manual, Duration::from_secs(2), &|| true),
            )
        })
        .await
        .unwrap();
        assert!(
            matches!(commit, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{commit:?}"
        );
        assert!(
            matches!(manual, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{manual:?}"
        );
        assert_eq!(
            fx.manager.peer_features.get("l").map(|f| *f),
            Some(frames::BUS_FEATURES_FORWARDING)
        );
        assert_eq!(fx.transport.forward_dials("l"), 0, "nothing was sent to it");
    }

    /// What was cached about a peer is dropped when its connection ends or
    /// starts over, so a peer that came back as an older build is probed
    /// again before a manual read or a commit goes out: nothing is committed
    /// on the strength of a bit the new process does not have.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_that_came_back_without_the_commit_bit_is_probed_again() {
        let fx = build("f1");
        fx.manager
            .peer_features
            .insert("l".to_string(), frames::LOCAL_BUS_FEATURES);
        fx.transport.set_forward_peer("l", ForwardPeer::NoCommitBit);
        fx.manager.on_peer_disconnected("l");
        assert!(
            fx.manager.peer_features.get("l").is_none(),
            "dropped on disconnect"
        );
        fx.manager.on_peer_connected("l");
        let manager = Arc::clone(&fx.manager);
        let manual = tokio::task::spawn_blocking(move || {
            let mut manual = consume_request();
            manual.manual = true;
            manager.forward_consume("l", manual, Duration::from_secs(2), &|| true)
        })
        .await
        .unwrap();
        assert!(
            matches!(manual, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{manual:?}"
        );
        assert_eq!(fx.transport.dials("l"), 1, "asked again");
        assert_eq!(fx.transport.forward_dials("l"), 0, "and nothing was sent");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_read_reaches_the_handler_with_the_senders_identity() {
        let (fx, handler) = leader_with_forward_handler().await;
        let reply = fx
            .manager
            .answer_consume_forward("f1", consume_request())
            .await;
        assert!(reply.error.is_none(), "{:?}", reply.error);
        let calls = handler.consume_calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "f1");
        assert_eq!(calls[0].1.group, "g");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_read_from_another_environment_or_instance_is_refused() {
        let (fx, handler) = leader_with_forward_handler().await;
        let mut other_env = consume_request();
        other_env.environment = NodeEnvironment::Dev;
        let reply = fx.manager.answer_consume_forward("f1", other_env).await;
        assert_eq!(
            reply
                .error
                .as_ref()
                .and_then(|e| e.texts.first())
                .map(String::as_str),
            Some("environment_mismatch")
        );
        let mut other_instance = consume_request();
        other_instance.instance_id = "tentabus-00000002".to_string();
        let reply = fx
            .manager
            .answer_consume_forward("f1", other_instance)
            .await;
        assert_eq!(
            reply
                .error
                .as_ref()
                .and_then(|e| e.texts.first())
                .map(String::as_str),
            Some("unknown_instance")
        );
        assert!(handler.consume_calls.lock().is_empty());
    }

    /// A peer that advertised forwarded writes but not forwarded reads (a
    /// build from before consume forwarding) is never sent a `ConsumeForward`
    /// it would drop without an answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_without_the_consume_bit_is_never_dialed_for_a_forwarded_read() {
        let fx = build("f1");
        fx.manager
            .peer_features
            .insert("l".to_string(), frames::BUS_FEATURE_PRODUCE_FORWARD);
        let manager = Arc::clone(&fx.manager);
        let result = tokio::task::spawn_blocking(move || {
            manager.forward_consume("l", consume_request(), Duration::from_secs(2), &|| true)
        })
        .await
        .unwrap();
        assert!(
            matches!(result, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{result:?}"
        );
        assert_eq!(fx.transport.forward_dials("l"), 0);
    }

    /// A peer never heard from that turns out to predate forwarded requests
    /// is not sent one: it would drop it in silence, which reads as an
    /// unknown outcome. It is asked what it accepts first, and refused as a
    /// peer that cannot forward, for reads and writes alike. The answer is not
    /// remembered, so a peer upgraded later is asked again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_never_heard_from_that_predates_forwarding_is_refused_not_given_a_504() {
        let fx = build("f1");
        fx.transport.set_forward_peer("l", ForwardPeer::Predates);
        let manager = Arc::clone(&fx.manager);
        let (read, write) = tokio::task::spawn_blocking(move || {
            (
                manager.forward_consume("l", consume_request(), Duration::from_secs(2), &|| true),
                manager.forward_publish("l", forward_request(), Duration::from_secs(2), &|| true),
            )
        })
        .await
        .unwrap();
        assert!(
            matches!(read, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{read:?}"
        );
        assert!(
            matches!(write, Err(ForwardUnavailable::PeerCannotForward(_))),
            "{write:?}"
        );
        assert!(
            fx.manager.peer_features.get("l").is_none(),
            "an answer of 'nothing' is not remembered"
        );
    }

    /// A peer never heard from that does forward is probed once; the answer
    /// is remembered, so the next request goes straight out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_peer_never_heard_from_is_probed_once_and_then_remembered() {
        let fx = build("f1");
        let reply = ProduceForwardReply {
            result: None,
            error: Some(frames::ForwardError {
                code: "bus.not_leader".to_string(),
                ..Default::default()
            }),
        };
        fx.transport
            .set_forward_peer("l", ForwardPeer::Reply(reply.clone()));
        assert_eq!(forward(&fx.manager, "l").await.unwrap(), reply);
        assert_eq!(
            fx.manager.peer_features.get("l").map(|f| *f),
            Some(frames::LOCAL_BUS_FEATURES)
        );
        assert_eq!(fx.transport.dials("l"), 1, "the probe");
        assert_eq!(fx.transport.forward_dials("l"), 1, "and the request");
        assert_eq!(forward(&fx.manager, "l").await.unwrap(), reply);
        assert_eq!(fx.transport.dials("l"), 1, "no second probe");
        assert_eq!(fx.transport.forward_dials("l"), 2);
    }

    async fn forwarding_of_nodes(
        manager: &Arc<ReplicationManager>,
        nodes: &[&str],
        within: Duration,
    ) -> Vec<NodeForwarding> {
        let manager = Arc::clone(manager);
        let nodes: Vec<String> = nodes.iter().map(|n| n.to_string()).collect();
        tokio::task::spawn_blocking(move || manager.node_forwarding(&nodes, within))
            .await
            .unwrap()
    }

    /// TB-04 K4: a node leads a topic from the spread only when it
    /// advertised both kinds of forwarding. What a peer advertised in a Hello
    /// is believed without a probe, and a budget of zero asks nobody.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn node_forwarding_reads_the_advertised_bits() {
        let fx = build("l");
        fx.manager
            .peer_features
            .insert("both".to_string(), frames::BUS_FEATURES_FORWARDING);
        fx.manager.peer_features.insert(
            "writes_only".to_string(),
            frames::BUS_FEATURE_PRODUCE_FORWARD,
        );
        fx.manager.peer_features.insert("none".to_string(), 0);
        fx.transport.set_forward_peer("silent", ForwardPeer::Old);
        let answers = forwarding_of_nodes(
            &fx.manager,
            &["l", "both", "writes_only", "none", "silent"],
            Duration::ZERO,
        )
        .await;
        assert_eq!(
            answers,
            [
                NodeForwarding::Capable,
                NodeForwarding::Capable,
                NodeForwarding::Lacking,
                NodeForwarding::Lacking,
                NodeForwarding::Unknown
            ]
        );
        assert_eq!(fx.transport.dials("both"), 0);
        assert_eq!(fx.transport.dials("silent"), 0, "a zero budget asks nobody");
    }

    /// M5-0e S4: a node counts for bridges only when it advertised the
    /// bridge bit; a build that forwards but predates bridges is `Lacking`
    /// (forwarding is not a stand-in), and a peer nobody heard from is
    /// `Unknown`, never vouched for.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn node_bridge_support_reads_the_bridge_bit() {
        let fx = build("l");
        fx.manager.peer_features.insert(
            "with_bridges".to_string(),
            frames::BUS_FEATURES_FORWARDING | frames::BUS_FEATURE_BRIDGES,
        );
        fx.manager.peer_features.insert(
            "forwards_only".to_string(),
            frames::BUS_FEATURES_FORWARDING | frames::BUS_FEATURE_COMMIT_FORWARD,
        );
        fx.manager.peer_features.insert("none".to_string(), 0);
        let manager = Arc::clone(&fx.manager);
        let answers = tokio::task::spawn_blocking(move || {
            let nodes: Vec<String> = ["l", "with_bridges", "forwards_only", "none", "silent"]
                .iter()
                .map(|n| n.to_string())
                .collect();
            manager.node_bridge_support(&nodes, Duration::ZERO)
        })
        .await
        .unwrap();
        assert_eq!(
            answers,
            [
                NodeForwarding::Capable,
                NodeForwarding::Capable,
                NodeForwarding::Lacking,
                NodeForwarding::Lacking,
                NodeForwarding::Unknown
            ]
        );
        assert_ne!(frames::LOCAL_BUS_FEATURES & frames::BUS_FEATURE_BRIDGES, 0);
    }

    /// A peer never heard from is asked: a current build answers with its
    /// features and is remembered; one that predates forwarding reads as
    /// lacking it; one that hosts no such instance is no member, not an old
    /// build; and one that cannot be reached is unknown, so a topic is never
    /// led by a node that may not take writes for it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn node_forwarding_probes_a_peer_never_heard_from() {
        let fx = build("l");
        fx.transport.set_forward_peer("new", ForwardPeer::Old);
        fx.transport.set_forward_peer("old", ForwardPeer::Predates);
        fx.transport
            .set_forward_peer("other", ForwardPeer::NotHosted);
        let answers = forwarding_of_nodes(
            &fx.manager,
            &["new", "old", "other", "gone"],
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(
            answers,
            [
                NodeForwarding::Capable,
                NodeForwarding::Lacking,
                NodeForwarding::NotAMember,
                NodeForwarding::Unknown
            ]
        );
        assert_eq!(
            fx.manager.peer_features.get("new").map(|f| *f),
            Some(frames::LOCAL_BUS_FEATURES)
        );
    }

    /// A negative answer is believed for a minute (§3.7): the same old build
    /// is not asked at every topic creation. An unreachable peer is not
    /// remembered, it may be up the next time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_negative_answer_to_a_probe_is_cached_and_a_missing_one_is_not() {
        let fx = build("l");
        fx.transport.set_forward_peer("old", ForwardPeer::Predates);
        fx.transport
            .set_forward_peer("other", ForwardPeer::NotHosted);
        let nodes = ["old", "other", "gone"];
        let first = forwarding_of_nodes(&fx.manager, &nodes, Duration::from_secs(2)).await;
        let second = forwarding_of_nodes(&fx.manager, &nodes, Duration::from_secs(2)).await;
        assert_eq!(first, second);
        assert_eq!(fx.transport.dials("old"), 1, "asked once");
        assert_eq!(fx.transport.dials("other"), 1, "asked once");
        assert_eq!(fx.transport.dials("gone"), 2, "asked again");
        // Aged past the TTL, the answer is not believed any more.
        fx.manager.probe_misses.insert(
            "old".to_string(),
            (
                Instant::now() - PROBE_MISS_TTL - Duration::from_secs(1),
                NodeForwarding::Lacking,
            ),
        );
        forwarding_of_nodes(&fx.manager, &["old"], Duration::from_secs(2)).await;
        assert_eq!(fx.transport.dials("old"), 2);
    }

    /// Peers are asked together and the whole placement waits for them no
    /// longer than the budget, however many do not answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn node_forwarding_asks_peers_in_parallel_within_the_budget() {
        let fx = build("l");
        for node in ["slow1", "slow2", "slow3", "slow4"] {
            fx.transport.set_script(node, PeerScript::Hang);
        }
        fx.transport.set_forward_peer("quick", ForwardPeer::Old);
        let started = Instant::now();
        let answers = forwarding_of_nodes(
            &fx.manager,
            &["slow1", "slow2", "quick", "slow3", "slow4"],
            Duration::from_millis(300),
        )
        .await;
        let took = started.elapsed();
        assert_eq!(
            answers,
            [
                NodeForwarding::Unknown,
                NodeForwarding::Unknown,
                NodeForwarding::Capable,
                NodeForwarding::Unknown,
                NodeForwarding::Unknown
            ]
        );
        assert!(
            took < Duration::from_millis(900),
            "four silent peers took {took:?}, they must share one budget"
        );
    }

    /// TB-04 K4, owner decision P5 and its follow-up: the load of a node is
    /// how many partitions of the instance it is the PREFERRED leader of
    /// (`replicas[0]`), counted over the cluster-wide assignments (not only
    /// the ones this node replicates), whatever the org or topic. A node that
    /// leads partitions after a failover is not charged for them.
    #[test]
    fn leader_counts_counts_preferred_leaders_of_the_instance_only() {
        let fx = build("a");
        for (org, topic, partition, leader, replicas) in [
            ("org", "orders", 0, "a", ["a", "b", "c"]),
            ("org", "orders", 1, "a", ["b", "a", "c"]),
            ("org", "orders", 2, "b", ["b", "a", "c"]),
            ("other-org", "audit", 0, "b", ["b", "a", "c"]),
        ] {
            fx.assignments.seed(assignment(
                org,
                topic,
                partition,
                leader,
                &replicas,
                &["a"],
                1,
            ));
        }
        let mut foreign = assignment("org", "orders", 3, "c", &["c", "a"], &["a"], 1);
        foreign.instance_id = "tentabus-00000002".to_string();
        fx.assignments.seed(foreign);

        let counts = fx.manager.leader_counts();
        assert_eq!(
            counts.get("a"),
            Some(&1),
            "partition 1 is led by a, preferred b"
        );
        assert_eq!(
            counts.get("b"),
            Some(&3),
            "across orgs, a replica is not preferred"
        );
        assert_eq!(counts.get("c"), None, "a node preferred nowhere is absent");
    }

    fn grouped_request(partition: u32) -> ProduceForward {
        ProduceForward {
            groups: vec![frames::ForwardGroup {
                partition,
                records: Vec::new(),
            }],
            ..forward_request()
        }
    }

    fn refusal_reason(reply: &ProduceForwardReply) -> Option<String> {
        reply
            .error
            .as_ref()
            .filter(|e| e.code == forward::CODE_FORWARD_REFUSED)
            .and_then(|e| e.texts.first().cloned())
    }

    async fn leader_with_forward_handler() -> (Fixture, Arc<RecordingForwardHandler>) {
        let fx = build("l");
        let handler = Arc::new(RecordingForwardHandler::default());
        fx.manager
            .set_forward_handler(Arc::downgrade(&handler) as Weak<dyn ForwardedPublishHandler>);
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1", "f2"],
                &["l", "f1", "f2"],
                1,
            ))
            .await;
        (fx, handler)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_publish_from_a_replica_reaches_the_handler_with_the_senders_identity() {
        let (fx, handler) = leader_with_forward_handler().await;
        let reply = fx
            .manager
            .answer_produce_forward("f1", grouped_request(0))
            .await;
        assert!(reply.error.is_none(), "{:?}", reply.error);
        let calls = handler.calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "f1");
        assert_eq!(calls[0].1.topic, "orders");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_publish_from_a_node_that_holds_no_replica_is_served() {
        // A node outside the replica set (a one-replica topic written from
        // every node, `__bus.metrics`) is a trusted peer like any other: the
        // original actor is authorized by the handler, not by membership.
        let (fx, handler) = leader_with_forward_handler().await;
        let reply = fx
            .manager
            .answer_produce_forward("stranger", grouped_request(0))
            .await;
        assert!(reply.error.is_none(), "{:?}", reply.error);
        assert_eq!(handler.calls.lock().len(), 1);
        assert_eq!(handler.calls.lock()[0].0, "stranger");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_publish_from_another_environment_is_refused() {
        let (fx, handler) = leader_with_forward_handler().await;
        let mut request = grouped_request(0);
        request.environment = NodeEnvironment::Dev;
        let reply = fx.manager.answer_produce_forward("f1", request).await;
        assert_eq!(
            refusal_reason(&reply).as_deref(),
            Some("environment_mismatch")
        );
        assert!(handler.calls.lock().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_publish_for_a_partition_without_an_assignment_answers_not_leader() {
        let (fx, handler) = leader_with_forward_handler().await;
        let reply = fx
            .manager
            .answer_produce_forward("f1", grouped_request(5))
            .await;
        let error = reply.error.expect("refused");
        assert_eq!(error.code, "bus.not_leader");
        assert!(handler.calls.lock().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_forwarded_publish_is_refused_while_no_handler_is_installed() {
        let fx = build("l");
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1"],
                &["l", "f1"],
                1,
            ))
            .await;
        let reply = fx
            .manager
            .answer_produce_forward("f1", grouped_request(0))
            .await;
        assert_eq!(
            refusal_reason(&reply).as_deref(),
            Some("forwarding_disabled")
        );
    }

    /// An epoch bump that keeps this node as leader rebuilds the leader
    /// handle, and stopping the old one ends its quorum wait at once. The
    /// record is in this node's log either way, so a publish in flight must
    /// finish on the successor handle instead of failing with the old one's
    /// partial count (measured: the chaos test's steady-state phase failing
    /// with `acked=1, required=2` 0.5 s into a 1.5 s ack timeout).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ack_wait_carries_over_to_the_same_nodes_rebuilt_leader() {
        let fx = build("l");
        let replicas = ["l", "f1", "f2"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 1))
            .await;
        *fx.leader_factory.handles.lock()[0].ack_hold.lock() = Duration::from_secs(30);
        fx.leader_factory.spawn_leo.store(1, Ordering::SeqCst);

        let manager = fx.manager.clone();
        let waiter = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let outcome =
                manager.await_acks("org", "orders", 0, 1, Acks::Quorum, Duration::from_secs(10));
            (outcome, started.elapsed())
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 2))
            .await;
        assert_eq!(
            fx.leader_factory.handles.lock().len(),
            2,
            "rebuilt at epoch 2"
        );

        let (outcome, elapsed) = waiter.join().unwrap();
        let outcome = outcome.expect("the partition still has a leader here");
        assert!(
            outcome.acked_nodes >= outcome.required,
            "the wait must finish on the successor handle: {outcome:?}"
        );
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }

    /// Starts a publish's quorum wait (offset 1, 10 s budget) on `fx`'s
    /// first leader handle, held open until that handle is stopped.
    fn pending_ack_wait(
        fx: &Fixture,
    ) -> std::thread::JoinHandle<(Result<AckOutcome, ReplError>, Duration)> {
        *fx.leader_factory.handles.lock()[0].ack_hold.lock() = Duration::from_secs(30);
        let manager = fx.manager.clone();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let outcome =
                manager.await_acks("org", "orders", 0, 1, Acks::Quorum, Duration::from_secs(10));
            (outcome, started.elapsed())
        })
    }

    /// Asserts the wait ended promptly WITHOUT the quorum - the publish
    /// fails, it is not confirmed through a handle that may not own its
    /// record.
    fn assert_not_carried_over(
        waiter: std::thread::JoinHandle<(Result<AckOutcome, ReplError>, Duration)>,
    ) {
        let (outcome, elapsed) = waiter.join().unwrap();
        let outcome = outcome.expect("an outcome, not an error");
        assert!(
            outcome.acked_nodes < outcome.required,
            "must not carry over: {outcome:?}"
        );
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }

    /// Review finding 1: L leads at N with a publish pending; X's Hello at
    /// N+1 fences L (and X's handshake may truncate L's log below the
    /// offset); then L's own ledger row names L at N+1 - L ranks below X, so
    /// it outranks X's claim and L leads again at the very epoch it was
    /// fenced to. The epoch alone looks like "one term later, same node",
    /// yet another node's authority held the log in between: the wait must
    /// not move onto the new handle.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ack_wait_does_not_carry_over_a_break_in_leadership() {
        let fx = build("L");
        let replicas = ["L", "M", "X"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "L", &replicas, &replicas, 1))
            .await;
        fx.leader_factory.spawn_leo.store(1, Ordering::SeqCst);
        // The waiter only looks for a successor after the fence AND the
        // re-promotion below have both landed - the interleaving where the
        // epoch, the role and the handle all look like a same-node rebuild.
        *fx.leader_factory.handles.lock()[0].stop_grace.lock() = Duration::from_millis(1500);
        let waiter = pending_ack_wait(&fx);
        tokio::time::sleep(Duration::from_millis(200)).await;

        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org", "orders", 0, "X", &replicas, &replicas, 2,
            )),
        )
        .await;
        assert!(ack.accepted, "{:?}", ack.reject);
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "L", &replicas, &replicas, 2))
            .await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 2 }
        ));
        assert_not_carried_over(waiter);
    }

    /// Two terms later with no break in the local role still means terms
    /// passed that this node's handle did not lead through.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ack_wait_does_not_carry_over_two_terms() {
        let fx = build("l");
        let replicas = ["l", "f1", "f2"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 1))
            .await;
        fx.leader_factory.spawn_leo.store(1, Ordering::SeqCst);
        let waiter = pending_ack_wait(&fx);
        tokio::time::sleep(Duration::from_millis(200)).await;
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 3))
            .await;
        assert_not_carried_over(waiter);
    }

    /// A truncation of the local log since the wait began, or a successor
    /// whose log no longer reaches the waited offset, means the offset may
    /// name a different record now.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ack_wait_does_not_carry_over_a_truncated_log() {
        for (leo, truncations) in [(1, 1), (0, 0)] {
            let fx = build("l");
            let replicas = ["l", "f1", "f2"];
            fx.manager
                .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 1))
                .await;
            fx.leader_factory.spawn_leo.store(leo, Ordering::SeqCst);
            fx.leader_factory
                .spawn_truncations
                .store(truncations, Ordering::SeqCst);
            let waiter = pending_ack_wait(&fx);
            tokio::time::sleep(Duration::from_millis(200)).await;
            fx.manager
                .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 2))
                .await;
            assert_not_carried_over(waiter);
        }
    }

    /// Review finding 2: `delete_topic` signals `reassign(.., None, &[])`.
    /// The local entry must go with it - handles stopped - so the same
    /// topic recreated later places at epoch 1 and is applied, instead of
    /// being refused as older than the dead incarnation's last term.
    #[tokio::test]
    async fn a_deleted_topic_can_be_recreated_at_epoch_one() {
        let fx = build("l");
        let replicas = ["l", "f1", "f2"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 4))
            .await;
        let old = fx.leader_factory.handles.lock()[0].clone();

        fx.manager.reassign("org", "orders", None, &[]).unwrap();
        assert!(
            old.stopped.load(Ordering::SeqCst),
            "the dead incarnation's handle is stopped"
        );
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Unavailable { .. }
        ));

        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 1))
            .await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 1 }
        ));
    }

    /// The carry-over is only for this node staying leader: a rebuild that
    /// hands the partition to another node ends the wait promptly with the
    /// partial count, not at the ack timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ack_wait_ends_promptly_when_this_node_stops_leading() {
        let fx = build("l");
        let replicas = ["l", "f1", "f2"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 1))
            .await;
        *fx.leader_factory.handles.lock()[0].ack_hold.lock() = Duration::from_secs(30);

        let manager = fx.manager.clone();
        let waiter = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let outcome =
                manager.await_acks("org", "orders", 0, 1, Acks::Quorum, Duration::from_secs(10));
            (outcome, started.elapsed())
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        fx.manager
            .apply_assignment(assignment(
                "org", "orders", 0, "f1", &replicas, &replicas, 2,
            ))
            .await;

        let (outcome, elapsed) = waiter.join().unwrap();
        let outcome = outcome.unwrap();
        assert!(outcome.acked_nodes < outcome.required, "{outcome:?}");
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }

    /// The registry can be ahead of the ledger: a winning peer's Hello
    /// fences this node to the peer's term before the ledger row for that
    /// term arrives. The older row - here this node's own create-time
    /// placement - must not then roll the partition back to an earlier
    /// term. Measured in the chaos test: a follower at epoch 2 re-promoted
    /// itself to leader at epoch 1 in the middle of the steady-state phase,
    /// tearing down the real leader's stream.
    #[tokio::test]
    async fn an_older_assignment_never_rolls_back_a_newer_term() {
        let fx = build("f1");
        let replicas = ["l", "f1", "f2"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 2))
            .await;
        let followed = fx.manager.role("org", "orders", 0);

        let mut own_placement = assignment("org", "orders", 0, "f1", &replicas, &replicas, 1);
        own_placement.updated_at_ms += 1;
        fx.manager.apply_assignment(own_placement).await;
        assert_eq!(fx.manager.role("org", "orders", 0), followed, "older term");

        // Same term, a leader ranked above the current one: the ledger's own
        // tie-break (lower node id wins) would refuse it too.
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "z",
                &["l", "f1", "z"],
                &["l", "f1", "z"],
                2,
            ))
            .await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            followed,
            "same term, higher id"
        );
        assert!(
            fx.leader_factory.handles.lock().is_empty(),
            "never promoted"
        );

        // A newer term still applies.
        fx.manager
            .apply_assignment(assignment(
                "org", "orders", 0, "f1", &replicas, &replicas, 3,
            ))
            .await;
        assert_eq!(
            fx.leader_factory.handles.lock().len(),
            1,
            "promoted at epoch 3"
        );
    }

    /// A publish's quorum wait can last the whole ack timeout (30 s by
    /// default). It must not keep the registry shard's read guard for that
    /// long: Hello fencing, stale-leadership step-down and role changes all
    /// take the same entry with `get_mut`, and would stall - on a Tokio
    /// worker - until the unrelated publish gave up.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pending_ack_wait_does_not_hold_the_registry_entry() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.manager.apply_assignment(a).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        *handle.ack_hold.lock() = Duration::from_secs(3);

        let manager = fx.manager.clone();
        let waiter = std::thread::spawn(move || {
            manager.await_acks("org", "orders", 0, 1, Acks::Quorum, Duration::from_secs(5))
        });
        tokio::time::sleep(Duration::from_millis(200)).await;

        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0);
        let started = std::time::Instant::now();
        drop(fx.manager.registry.get_mut(&key).expect("registry entry"));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "get_mut waited {:?} behind a pending ack wait",
            started.elapsed()
        );
        assert!(waiter.join().unwrap().is_ok());
    }

    // ---- transfer_leader ----------------------------------------------------

    #[tokio::test]
    async fn transfer_leader_happy_path_steps_down_and_bumps_epoch() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 4 }
        );

        // Ack whatever op id `propose` mints so majority is reached
        // immediately (no polling loop needed for this synchronous path).
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f1".to_string()]);
        }

        let epoch = fx
            .manager
            .transfer_leader("org", "orders", 0, "f1")
            .expect("transfer succeeds");
        assert_eq!(epoch, 64, "the first epoch after 4 in f1's slot");
        assert_eq!(*fx.audit.transfers.lock(), 1);
        // Stepped down locally: no longer reporting Leader (corrected by
        // the next `apply_assignment` once the op materializes back).
        assert_ne!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 4 }
        );
    }

    /// The old leader of a moved partition holds what the new one holds, so
    /// when the new one goes within moments (no frame of the new term reached
    /// it) the partition must fail back to it, not wait for a node that may
    /// never return.
    #[tokio::test]
    async fn the_old_leader_of_a_transfer_stands_when_the_new_leader_goes_at_once() {
        let fx = build("l");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 4);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f1".to_string()]);
        }
        fx.follower_factory.caught_up.store(false, Ordering::SeqCst);
        let epoch = fx
            .manager
            .transfer_leader("org", "orders", 0, "f1")
            .expect("transfer succeeds");
        assert_eq!(fx.follower_factory.led_calls.load(Ordering::SeqCst), 1);

        fx.transport.set_script("f1", PeerScript::Unreachable);
        let moved = assignment("org", "orders", 0, "f1", &["f1", "l"], &["f1", "l"], epoch);
        fx.assignments.seed(moved.clone());
        fx.manager.apply_assignment(moved).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { .. }
        ));
    }

    /// A transfer planned from a read of the row that has gone stale (the
    /// partition was moved since, or re-elected at another epoch) is refused
    /// by the leader and changes nothing; one that names the epoch the leader
    /// stands at goes through.
    #[tokio::test]
    async fn a_transfer_that_expects_another_epoch_than_the_leaders_is_refused() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f1".to_string()]);
        }
        let expect = |node: &str, epoch: u32| crate::bus::ExpectedLeader {
            node_id: node.to_string(),
            epoch,
        };

        for stale in [expect("l", 3), expect("other", 4)] {
            let refused = fx
                .manager
                .transfer_leader_expecting("org", "orders", 0, "f1", &[], &stale)
                .expect_err("the row is not the one that was read");
            assert!(
                matches!(refused, ReplError::NotPartitionLeader { .. }),
                "{refused:?}"
            );
        }
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 4 },
            "a refused transfer changes nothing"
        );
        assert_eq!(*fx.audit.transfers.lock(), 0);

        fx.manager
            .transfer_leader_expecting("org", "orders", 0, "f1", &[], &expect("l", 4))
            .expect("the row is as it was read");
        assert_eq!(*fx.audit.transfers.lock(), 1);
    }

    #[tokio::test]
    async fn transfer_leader_rejects_a_target_outside_the_isr() {
        let fx = build("l");
        let a = assignment("org", "orders", 0, "l", &["l", "f1", "f2"], &["l", "f1"], 1);
        fx.manager.apply_assignment(a).await;
        let err = fx
            .manager
            .transfer_leader("org", "orders", 0, "f2")
            .unwrap_err();
        assert!(matches!(err, ReplError::NotAReplica { node_id, .. } if node_id == "f2"));
    }

    /// A seeded leader `l` of `orders/0` (replicas l, f1, f2) whose handle
    /// has `leo` 100 and whose proposals every follower admits.
    async fn transfer_fixture() -> (Fixture, Arc<FakeLeaderHandle>) {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        for raw in 1u8..=8 {
            fx.ledger.set_acked(
                OperationId::from_hash([raw; 32]),
                vec!["f1".to_string(), "f2".to_string()],
            );
        }
        let handle = fx.leader_factory.handles.lock()[0].clone();
        handle.leo.store(100, Ordering::SeqCst);
        (fx, handle)
    }

    /// The hand-over before a stop is bounded by its budget in every wait, not
    /// only in what the caller waits for: a transfer whose target never
    /// catches up gives the writes back when the budget runs out, instead of
    /// holding them closed for its own 2 s limit while the node is stopping.
    #[tokio::test]
    async fn a_handover_ends_its_waits_with_its_budget() {
        let (fx, handle) = transfer_fixture().await;
        handle.set_progress("f1", 40, 10 * 1024 * 1024);
        let started = Instant::now();
        let moved = fx
            .manager
            .hand_over_leaders(Duration::from_millis(400))
            .await;
        assert_eq!(moved, 0);
        assert!(started.elapsed() < Duration::from_millis(900));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            handle.events.lock().contains(&"reopen"),
            "the transfer must have given up with the budget, not at its own limit"
        );
        assert!(!handle.writes_closed.load(Ordering::SeqCst));
    }

    /// What moved before the budget ran out is reported as moved, and no
    /// transfer starts once the budget is spent.
    #[tokio::test]
    async fn a_handover_counts_the_partitions_it_moved_before_its_budget_ran_out() {
        let (fx, _first) = transfer_fixture().await;
        let second = assignment(
            "org",
            "orders",
            1,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.assignments.seed(second.clone());
        fx.manager.apply_assignment(second).await;
        let handles = fx.leader_factory.handles.lock().clone();
        assert_eq!(handles.len(), 2);
        for h in &handles {
            h.leo.store(100, Ordering::SeqCst);
        }
        // Whichever partition is taken first moves; the other's target is far
        // behind and holds the transfer until the budget ends.
        handles[1].set_progress("f1", 40, 10 * 1024 * 1024);
        handles[0].set_progress("f1", 100, 0);
        let moved = fx
            .manager
            .hand_over_leaders(Duration::from_millis(700))
            .await;
        assert_eq!(moved, 1, "the one that moved is counted");
        // The budget is spent: no third transfer, and no wait left running.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!handles[1].writes_closed.load(Ordering::SeqCst));
    }

    fn stored_orders(fx: &Fixture) -> PartitionAssignment {
        fx.assignments
            .stored(&("org".to_string(), "orders".to_string(), 0))
            .expect("assignment stored")
    }

    #[tokio::test]
    async fn transfer_leader_to_a_lagging_follower_fails_and_changes_nothing() {
        let (fx, handle) = transfer_fixture().await;
        handle.set_progress("f1", 40, 10 * 1024 * 1024);

        let manager = fx.manager.clone();
        let started = Instant::now();
        let err =
            tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
                .await
                .unwrap()
                .unwrap_err();
        assert!(
            matches!(&err, ReplError::TransferTargetBehind { node_id, .. } if node_id == "f1"),
            "got {err:?}"
        );
        assert!(
            started.elapsed() >= TRANSFER_CATCH_UP_MAX,
            "the leader must wait for the catch-up before giving up"
        );
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 4 }
        );
        assert_eq!(stored_orders(&fx).leader_node_id, "l");
        assert_eq!(*fx.audit.transfers.lock(), 0);
    }

    #[tokio::test]
    async fn transfer_leader_waits_for_a_follower_that_catches_up() {
        let (fx, handle) = transfer_fixture().await;
        handle.set_progress("f1", 40, 1024);
        let catching_up = handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            catching_up.set_progress("f1", 100, 0);
        });

        let manager = fx.manager.clone();
        let epoch =
            tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
                .await
                .unwrap()
                .expect("the transfer succeeds once f1 has caught up");
        assert_eq!(epoch, 64);
        assert_eq!(stored_orders(&fx).leader_node_id, "f1");
    }

    #[tokio::test]
    async fn a_dry_run_checks_the_target_without_moving_anything() {
        let (fx, handle) = transfer_fixture().await;
        handle.set_progress("f1", 40, 10 * 1024 * 1024);
        let manager = fx.manager.clone();
        let behind =
            tokio::task::spawn_blocking(move || manager.check_transfer("org", "orders", 0, "f1"))
                .await
                .unwrap();
        assert!(matches!(
            behind,
            Err(ReplError::TransferTargetBehind { .. })
        ));
        handle.set_progress("f1", 40, 1024);
        let manager = fx.manager.clone();
        let fits =
            tokio::task::spawn_blocking(move || manager.check_transfer("org", "orders", 0, "f1"))
                .await
                .unwrap();
        fits.expect("a small gap fits the wait");
        assert_eq!(stored_orders(&fx).leader_node_id, "l");
        assert_eq!(*fx.audit.transfers.lock(), 0);
    }

    #[tokio::test]
    async fn a_move_to_another_node_makes_it_the_preferred_leader() {
        let (fx, _handle) = transfer_fixture().await;
        let manager = fx.manager.clone();
        tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
            .await
            .unwrap()
            .expect("transfer");
        let row = stored_orders(&fx);
        assert_eq!(row.replicas, vec!["f1", "l", "f2"]);
        assert_eq!(row.leader_node_id, "f1");
    }

    #[tokio::test]
    async fn a_return_to_the_preferred_node_leaves_the_replica_order_alone() {
        let (fx, _handle) = transfer_fixture().await;
        let manager = fx.manager.clone();
        tokio::task::spawn_blocking(move || {
            manager.transfer_leader_restoring(
                "org",
                "orders",
                0,
                "f1",
                &["l".to_string(), "f1".to_string(), "f2".to_string()],
            )
        })
        .await
        .unwrap()
        .expect("transfer");
        let row = stored_orders(&fx);
        assert_eq!(row.replicas, vec!["l", "f1", "f2"]);
        assert_eq!(row.leader_node_id, "f1");
    }

    /// A write that arrives while the leader waits for the target to catch up
    /// is held, not refused, and goes through once the hold is gone.
    #[tokio::test]
    async fn a_write_during_a_transfer_hold_waits_for_it_to_end() {
        let fx = build("l");
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0);
        let hold = fx.manager.transfer_holds.hold(&key);
        let holds = &fx.manager.transfer_holds;
        let waited = std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(hold);
            });
            let started = Instant::now();
            assert!(holds.wait_released(&key, Duration::from_secs(2)));
            started.elapsed()
        });
        assert!(
            waited >= Duration::from_millis(150),
            "waited only {waited:?}"
        );
        assert!(waited < Duration::from_secs(1), "waited {waited:?}");
    }

    /// Review finding: a write that reaches `preflight` while a transfer is
    /// under way and outlasts the wait is refused (retryable), not let
    /// through to a leader that is about to hand the partition over.
    #[tokio::test]
    async fn a_write_that_outlasts_the_hold_wait_is_refused_not_let_through() {
        let (fx, _handle) = transfer_fixture().await;
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0);
        let _hold = fx.manager.transfer_holds.hold(&key);

        let manager = fx.manager.clone();
        let started = Instant::now();
        let refused = tokio::task::spawn_blocking(move || {
            manager.preflight("org", "orders", 0, Acks::Leader)
        })
        .await
        .unwrap();
        assert!(started.elapsed() >= TRANSFER_CATCH_UP_MAX);
        assert!(
            matches!(refused, Err(ReplError::NotPartitionLeader { .. })),
            "got {refused:?}"
        );
        // The same write, once the hold is gone, goes through.
        drop(_hold);
        assert!(fx
            .manager
            .preflight("org", "orders", 0, Acks::Leader)
            .is_ok());
    }

    /// The writes of the leader are closed before the log end is read for the
    /// catch-up check, and the row is proposed only once the target has the
    /// log end as it stands after the close: an append that was in progress
    /// when the transfer began (it landed during the close) is in the target's
    /// log before the row is proposed.
    #[tokio::test]
    async fn a_transfer_closes_writes_first_and_proposes_only_after_the_final_log_end_is_replicated(
    ) {
        let (fx, handle) = transfer_fixture().await;
        handle.set_progress("f1", 100, 0);
        // An append already past `preflight` lands while the writes close.
        *handle.on_close.lock() = Some(Box::new(|h| {
            h.leo.fetch_add(1, Ordering::SeqCst);
        }));
        // The target acknowledges the record only on its fourth look.
        let leo = handle.clone();
        *handle.progress_script.lock() = Some(Box::new(move |looks| {
            Some(ReplicaProgress {
                leo: if looks < 4 {
                    100
                } else {
                    leo.leo.load(Ordering::SeqCst)
                },
                in_flight_bytes: 0,
            })
        }));
        let recorder = handle.clone();
        *fx.assignments.on_propose.lock() = Some(Box::new(move || {
            recorder.events.lock().push("propose");
        }));

        let manager = fx.manager.clone();
        tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
            .await
            .unwrap()
            .expect("the transfer succeeds once the target has the record");

        let events = handle.events.lock().clone();
        assert_eq!(events.first(), Some(&"close"), "events: {events:?}");
        assert_eq!(events.last(), Some(&"propose"), "events: {events:?}");
        let looks = events.iter().filter(|e| **e == "progress").count();
        assert!(
            looks >= 4,
            "the proposal came after {looks} looks: before the target had the record"
        );
        assert!(!events.contains(&"reopen"), "events: {events:?}");
    }

    /// A transfer that fails before the row is proposed opens the writes again.
    #[tokio::test]
    async fn a_refused_transfer_opens_the_writes_again() {
        let (fx, handle) = transfer_fixture().await;
        handle.set_progress("f1", 40, 10 * 1024 * 1024);
        let manager = fx.manager.clone();
        let err =
            tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
                .await
                .unwrap()
                .unwrap_err();
        assert!(matches!(err, ReplError::TransferTargetBehind { .. }));
        assert_eq!(handle.events.lock().first(), Some(&"close"));
        assert!(handle.events.lock().contains(&"reopen"));
        assert!(!handle.writes_closed.load(Ordering::SeqCst));
    }

    /// A proposal whose admission is not seen and whose row never shows the
    /// move is reported as unknown, with the writes still closed and the
    /// leader stepped down: nothing may land on a partition that may already
    /// be led by the target.
    #[tokio::test]
    async fn a_proposal_that_is_not_admitted_in_time_leaves_the_leader_stopped_and_unknown() {
        let (fx, handle) = transfer_fixture().await;
        // No acknowledgement, and the store drops the proposed row.
        fx.ledger.clear_acked();
        fx.assignments
            .deleted_generations
            .lock()
            .insert(("org".to_string(), "orders".to_string()), 99);

        let manager = fx.manager.clone();
        let err =
            tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
                .await
                .unwrap()
                .unwrap_err();
        assert!(
            matches!(err, ReplError::TransferOutcomeUnknown { partition: 0, .. }),
            "got {err:?}"
        );
        assert!(
            handle.writes_closed.load(Ordering::SeqCst),
            "writes stay closed"
        );
        assert!(!handle.events.lock().contains(&"reopen"));
        assert_ne!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 4 },
            "the old leader must have stepped down"
        );
        assert!(fx.manager.transfer_holds.wait_released(
            &("org".to_string(), "orders".to_string(), 0),
            Duration::from_millis(10)
        ));
    }

    /// Admission that is slow, not refused: the row shows the move when it is
    /// read again, so the transfer is a success, not an unknown.
    #[tokio::test]
    async fn a_proposal_admitted_after_the_wait_is_found_by_reading_the_row() {
        let (fx, _handle) = transfer_fixture().await;
        fx.ledger.clear_acked();
        let manager = fx.manager.clone();
        let epoch =
            tokio::task::spawn_blocking(move || manager.transfer_leader("org", "orders", 0, "f1"))
                .await
                .unwrap()
                .expect("the row shows the move");
        assert_eq!(stored_orders(&fx).leader_epoch, epoch);
        assert_eq!(stored_orders(&fx).leader_node_id, "f1");
    }

    /// A rollback leaves the replica order exactly as given, not as the rule
    /// would have it.
    #[tokio::test]
    async fn a_restoring_transfer_leaves_the_replica_order_it_is_given() {
        let (fx, _handle) = transfer_fixture().await;
        let order = vec!["l".to_string(), "f2".to_string(), "f1".to_string()];
        let manager = fx.manager.clone();
        let wanted = order.clone();
        tokio::task::spawn_blocking(move || {
            manager.transfer_leader_restoring("org", "orders", 0, "f1", &wanted)
        })
        .await
        .unwrap()
        .expect("transfer");
        assert_eq!(stored_orders(&fx).replicas, order);
    }

    fn transfer_forward_request(sender_env: NodeEnvironment, instance: &str) -> TransferForward {
        TransferForward {
            instance_id: instance.to_string(),
            environment: sender_env,
            org_id: "org".to_string(),
            topic: "orders".to_string(),
            partition: 0,
            target_node_id: "f1".to_string(),
            dry_run: false,
            replicas: Vec::new(),
            expected_leader: String::new(),
            expected_epoch: None,
        }
    }

    /// Any member of the instance and environment may ask the leader, a node
    /// that holds no replica included; another environment or instance is
    /// refused with the stable refusal code, which reads back as
    /// `TransferRefused`.
    #[tokio::test]
    async fn a_forwarded_transfer_is_taken_from_any_member_and_refused_from_a_stranger() {
        let (fx, _handle) = transfer_fixture().await;
        let other_env = if fx.manager.local_env == NodeEnvironment::Dev {
            NodeEnvironment::Prod
        } else {
            NodeEnvironment::Dev
        };

        let reply = fx
            .manager
            .answer_transfer_forward(
                "outsider",
                transfer_forward_request(fx.manager.local_env, "tentabus-00000001"),
            )
            .await;
        assert!(reply.error.is_none(), "{:?}", reply.error);
        assert_eq!(reply.leader_epoch, Some(64));
        assert_eq!(stored_orders(&fx).leader_node_id, "f1");

        for (env, instance, reason) in [
            (other_env, "tentabus-00000001", "environment_mismatch"),
            (
                fx.manager.local_env,
                "tentabus-99999999",
                "unknown_instance",
            ),
        ] {
            let reply = fx
                .manager
                .answer_transfer_forward("outsider", transfer_forward_request(env, instance))
                .await;
            let error = reply.error.expect("refused");
            assert_eq!(error.code, forward::CODE_FORWARD_REFUSED);
            match repl_error_from_wire(error) {
                ReplError::TransferRefused { reason: got } => assert_eq!(got, reason),
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
    }

    // ---- reassign/evict bump the epoch (T1's finding (2)) -----------------

    /// `FakeAssignmentStore::propose`'s admission gate mirrors
    /// `core_materializer::apply_bus_partition_assignment` exactly (that
    /// gate's own doc comment): a proposal at the SAME epoch as what is
    /// already stored is only admitted if its `leader_node_id` is LOWER
    /// than the stored one. A same-leader `reassign` therefore needs a
    /// strictly higher epoch to ever materialize - this test fails at
    /// `stored.leader_epoch, 4` if `reassign` stops bumping the epoch
    /// again.
    #[tokio::test]
    async fn reassign_bumps_the_epoch_so_a_same_leader_change_is_admitted_by_the_materializer_gate()
    {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;

        let touched = fx
            .manager
            .reassign(
                "org",
                "orders",
                Some(0),
                &["l".to_string(), "f1".to_string(), "f3".to_string()],
            )
            .expect("reassign succeeds");
        assert_eq!(touched, 1);

        let stored = fx
            .assignments
            .stored(&("org".to_string(), "orders".to_string(), 0))
            .expect("assignment stored");
        assert_eq!(
            stored.leader_epoch, 66,
            "a same-leader reassign must bump the epoch or the materializer's \
             own admission gate (== epoch requires a LOWER leader_node_id) \
             silently drops it (Ok(0), no error)"
        );
        assert_eq!(
            stored.replicas,
            vec!["l".to_string(), "f1".to_string(), "f3".to_string()]
        );
        // Fala 4 finding: `reassign` narrowing the ISR (f2 was in the
        // seeded isr, is not in the new replica set, so `isr.retain` drops
        // it) must bump `isr_shrink_total` the same way `evict_node_from_
        // replica_sets` does - this is the second (and only other) place
        // this manager itself removes a member from an assignment's `isr`.
        assert_eq!(
            fx.manager.isr_shrink_total(),
            1,
            "reassign narrowed the ISR (f2 dropped) but isr_shrink_total was not bumped"
        );
    }

    /// Same reasoning as `reassign` above, for `evict_node_from_replica_
    /// sets` (`dispatch/environment.rs`'s only production caller).
    #[tokio::test]
    async fn evict_node_from_replica_sets_bumps_the_epoch_so_it_is_admitted() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            7,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;

        let touched = fx
            .manager
            .evict_node_from_replica_sets("f2", "env_change")
            .expect("evict succeeds");
        assert_eq!(touched, 1);

        let stored = fx
            .assignments
            .stored(&("org".to_string(), "orders".to_string(), 0))
            .expect("assignment stored");
        assert_eq!(
            stored.leader_epoch, 66,
            "eviction must bump the epoch (same admission-gate reasoning as reassign)"
        );
        assert!(!stored.replicas.iter().any(|r| r == "f2"));
        assert_eq!(*fx.audit.evictions.lock(), 1);
    }

    /// TB-04 K4: position 0 of `replicas` is the preferred leader. An
    /// election and an eviction keep the order of the row. A transfer to a
    /// node other than the preferred one (K5) makes the target the preferred
    /// node, and the rest keep their order.
    #[tokio::test]
    async fn replicas_keep_their_order_through_election_transfer_and_eviction() {
        let fx = build("f1");
        // `z` is the preferred leader and sorts last, so an order that was
        // sorted anywhere would show.
        let a = assignment(
            "org",
            "orders",
            0,
            "z",
            &["z", "f2", "f1"],
            &["z", "f2", "f1"],
            5,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let replicas_now = || fx.assignments.stored(&key).expect("row stored").replicas;
        let order = vec!["z".to_string(), "f2".to_string(), "f1".to_string()];

        // `z` crashed, f2 ties f1's log and f1 wins on the lowest node id.
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        fx.manager.run_election(key.clone()).await;
        let elected = fx.assignments.stored(&key).expect("row stored");
        assert_eq!(elected.leader_node_id, "f1", "f1 took over from `z`");
        assert_eq!(elected.replicas, order, "an election keeps the order");
        // The assignment poll of a real node applies the row it just wrote;
        // a transfer is made by the node that leads, with its handle.
        fx.manager.apply_assignment(elected).await;

        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        fx.manager
            .transfer_leader("org", "orders", 0, "f2")
            .expect("transfer succeeds");
        let moved = fx.assignments.stored(&key).expect("row stored");
        assert_eq!(moved.leader_node_id, "f2");
        assert_eq!(
            moved.replicas,
            vec!["f2".to_string(), "z".to_string(), "f1".to_string()],
            "a transfer to another node makes it the preferred leader"
        );

        fx.manager
            .evict_node_from_replica_sets("f2", "env_change")
            .expect("evict succeeds");
        assert_eq!(
            replicas_now(),
            vec!["z".to_string(), "f1".to_string()],
            "an eviction removes the node and keeps the order of the rest"
        );
    }

    // ---- PeerDisconnected accelerates --------------------------------------

    #[tokio::test]
    async fn peer_disconnected_marks_the_matching_follower_runner() {
        let fx = build("f1");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;

        let (client, server) = tokio::io::duplex(4096);
        let (mut client_recv, mut client_send) = split(client);
        let hello = ReplFrame::Hello(frames::ReplHello {
            instance_id: "tentabus-00000001".into(),
            org_id: "org".into(),
            topic: "orders".into(),
            partition: 0,
            leader_node_id: "l".into(),
            leader_epoch: 1,
            replicas: vec!["l".into(), "f1".into()],
            environment: NodeEnvironment::Prod,
            topic_generation: Some(0),
            bus_features: 0,
        });
        let (server_recv, server_send) = split(server);
        tokio::spawn(async move {
            let mut send = client_send;
            frames::write_frame(&mut send, &hello).await.unwrap();
            let mut buf = [0u8; 1];
            let _ = client_recv.read(&mut buf).await;
        });
        fx.manager
            .accept_stream(
                "l".to_string(),
                Box::new(server_recv),
                Box::new(server_send),
            )
            .await;

        assert_eq!(fx.follower_factory.handles.lock().len(), 1);
        let handle = fx.follower_factory.handles.lock()[0].clone();
        assert!(!handle.disconnected.load(Ordering::SeqCst));

        fx.manager.on_peer_disconnected("l");
        assert!(handle.disconnected.load(Ordering::SeqCst));
    }

    // ---- Stale leadership: a peer proved this node's claim is over -------
    //
    // The three-process chaos scenario's phase 5, reproduced at manager
    // level: a node that crashed while leading comes back, reads its OWN
    // stale row from disk and believes it still leads. Its ledger copy is
    // the thing that is behind, so nothing local will ever correct it -
    // the only authoritative fact it receives is the `StaleEpoch` refusal
    // its outbound `Hello` collects. Before `check_stale_leadership` that
    // refusal was logged and dropped, and the node answered
    // `ROLE Leader { epoch: 2 }` for the whole 30 s rejoin window while
    // both peers refused it.

    #[tokio::test]
    async fn a_leader_refused_with_a_newer_epoch_steps_down_onto_the_ledgers_row() {
        let fx = build("a");
        let stale = assignment(
            "org",
            "orders",
            0,
            "a",
            &["a", "b", "c"],
            &["a", "b", "c"],
            2,
        );
        fx.manager.apply_assignment(stale).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 2 }
        );

        // The ledger already settled the partition on `b` at epoch 3 - the
        // clean path: role, handles and epoch all come from that one row.
        fx.assignments.seed(assignment(
            "org",
            "orders",
            0,
            "b",
            &["a", "b", "c"],
            &["b", "c"],
            3,
        ));
        fx.leader_factory.handles.lock()[0].note_stale_epoch(3);

        fx.manager.check_stale_leadership().await;

        fx.manager.settle_step_downs().await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "b".to_string(),
                epoch: 3
            },
            "the step-down must follow the leader the ledger names, not merely stop leading"
        );
        assert!(
            fx.manager
                .preflight("org", "orders", 0, Acks::Quorum)
                .is_err(),
            "a stepped-down node must refuse publishes - the whole point is that writes \
             accepted here would never be replicated"
        );
    }

    /// A step-down waits for a blocking fence and the cut of the log: the tick
    /// that starts it, and the elections and quorum-lease checks behind it,
    /// do not wait with it.
    #[tokio::test]
    async fn a_slow_step_down_does_not_hold_the_lease_tick() {
        let fx = build("a");
        let stale = assignment("org", "orders", 0, "a", &["a", "b"], &["a", "b"], 2);
        fx.manager.apply_assignment(stale).await;
        fx.leader_factory.handles.lock()[0].note_stale_epoch(3);
        *fx.follower_factory.fence_delay.lock() = Duration::from_millis(600);
        let started = Instant::now();
        fx.manager.check_stale_leadership().await;
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "the tick waited for the step-down: {:?}",
            started.elapsed()
        );
        fx.manager.settle_step_downs().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { .. }
        ));
    }

    #[tokio::test]
    async fn a_leader_refused_with_a_newer_epoch_steps_down_even_with_no_ledger_row_yet() {
        let fx = build("a");
        let stale = assignment(
            "org",
            "orders",
            0,
            "a",
            &["a", "b", "c"],
            &["a", "b", "c"],
            2,
        );
        fx.manager.apply_assignment(stale).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        handle.note_stale_epoch(3);
        // Deliberately NO seeded row: this is the restarted ex-leader whose
        // own ledger copy has not caught up. Stepping down must not depend
        // on it, or the node keeps serving until sync happens to arrive.

        fx.manager.check_stale_leadership().await;

        fx.manager.settle_step_downs().await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: String::new(),
                epoch: 3
            },
            "with no row naming the new leader the node must still stop leading, at the \
             epoch the peer proved, with the leader left unnamed"
        );
        assert!(
            handle.stopped.load(Ordering::SeqCst),
            "the leader handle must be stopped, not just relabelled - it is what feeds replicas"
        );
        assert!(fx
            .manager
            .preflight("org", "orders", 0, Acks::Quorum)
            .is_err());
    }

    #[tokio::test]
    async fn a_leader_refused_with_its_own_or_an_older_epoch_keeps_leading() {
        let fx = build("a");
        let a = assignment(
            "org",
            "orders",
            0,
            "a",
            &["a", "b", "c"],
            &["a", "b", "c"],
            3,
        );
        fx.manager.apply_assignment(a).await;
        // Equal, then older: neither proves anything. A stale probe from a
        // peer that has not caught up must never unseat a live leader.
        for have in [3u32, 2] {
            fx.leader_factory.handles.lock()[0].note_stale_epoch(have);
            fx.manager.check_stale_leadership().await;
            fx.manager.settle_step_downs().await;
            assert_eq!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Leader { epoch: 3 },
                "a refusal carrying epoch {have} must not unseat a leader at epoch 3"
            );
        }
    }

    // ---- Hello vs. the replica's own assignment materialization (wave 3) --
    //
    // `Transport` here is a fake and the duplex is in-memory, but every
    // other moving part is production code: the real `accept_stream`, its
    // real verdict order, the real `apply_assignment`, and a
    // `FakeAssignmentStore` standing in for the materialized
    // `bus_partition_assignments` table `init.rs`'s poll reads. These four
    // tests are the manager-level reproduction of the one defect
    // `tests/process_three_node_bus_failover.rs` could only show as a
    // symptom (`isr=1, required=2` on a publish issued after all three
    // nodes already reported their role): a leader dialing a replica whose
    // own registry is behind the ledger.

    /// The `ReplHello` a leader authorizes itself with for `a` - the same
    /// fields `leader::run_follower_stream` puts on the wire.
    fn hello_from(a: &PartitionAssignment) -> ReplHello {
        ReplHello {
            instance_id: a.instance_id.clone(),
            org_id: a.org_id.clone(),
            topic: a.topic.clone(),
            partition: a.partition,
            leader_node_id: a.leader_node_id.clone(),
            leader_epoch: a.leader_epoch,
            replicas: a.replicas.clone(),
            environment: NodeEnvironment::Prod,
            topic_generation: Some(a.topic_generation),
            bus_features: 0,
        }
    }

    /// Writes one `Hello` at `manager`'s real `accept_stream` over an
    /// in-memory duplex and returns the `HelloAck` it gets back. Both halves
    /// of the leader side stay alive until the ack is read, so a `200 OK`
    /// means "accepted on this stream", not "accepted then hung up".
    async fn hello_roundtrip(manager: Arc<ReplicationManager>, hello: ReplHello) -> ReplHelloAck {
        let remote = hello.leader_node_id.clone();
        hello_roundtrip_from(manager, &remote, hello).await
    }

    /// `hello_roundtrip` with the dialing peer's mesh identity given
    /// explicitly, for Hellos that claim a leader other than their sender.
    async fn hello_roundtrip_from(
        manager: Arc<ReplicationManager>,
        remote: &str,
        hello: ReplHello,
    ) -> ReplHelloAck {
        let remote = remote.to_string();
        let (leader_side, follower_side) = tokio::io::duplex(16 * 1024);
        let (mut leader_recv, mut leader_send) = split(leader_side);
        let (follower_recv, follower_send) = split(follower_side);
        tokio::spawn(async move {
            manager
                .accept_stream(remote, Box::new(follower_recv), Box::new(follower_send))
                .await;
        });
        frames::write_frame(&mut leader_send, &ReplFrame::Hello(hello))
            .await
            .expect("write Hello");
        match frames::read_frame(&mut leader_recv)
            .await
            .expect("read HelloAck")
        {
            ReplFrame::HelloAck(ack) => ack,
            other => panic!("expected HelloAck, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_hello_for_a_materialized_but_unapplied_assignment_is_reconciled_not_rejected() {
        let fx = build("f1");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        // The ledger row is materialized; this node's assignment poll has
        // not run, so `apply_assignment` was never called and the registry
        // is empty. Pre-fix, this is exactly where `TopicUnknown` was.
        fx.assignments.seed(a.clone());

        let started = Instant::now();
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;

        assert!(
            ack.accepted,
            "a Hello for a partition the ledger already assigns here must not be bounced (got {:?})",
            ack.reject
        );
        assert!(
            started.elapsed() < ASSIGNMENT_AWAIT / 2,
            "the store read-through must resolve the miss on the spot, not after a wait ({:?} elapsed)",
            started.elapsed()
        );
        // And the reconciliation has to be the REAL one: role registered and
        // this stream's runner attached, so the leader's live ISR can grow.
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { .. }
        ));
        assert_eq!(
            fx.follower_factory.handles.lock().len(),
            1,
            "the reconciled assignment must attach a follower runner on the Hello's own stream"
        );
    }

    #[tokio::test]
    async fn a_hello_waits_for_a_still_in_flight_assignment_instead_of_bouncing_it() {
        let fx = build("f1");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        // The ledger op has not arrived at all yet; it lands mid-wait, the
        // way a slow sync push lands one poll tick after the leader dialed.
        let store = Arc::clone(&fx.assignments);
        let late = a.clone();
        tokio::spawn(async move {
            tokio::time::sleep(ASSIGNMENT_AWAIT_RETRY * 2).await;
            store.seed(late);
        });

        let started = Instant::now();
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;

        assert!(
            ack.accepted,
            "an in-flight assignment must be awaited, not rejected out of hand (got {:?})",
            ack.reject
        );
        assert!(
            started.elapsed() >= ASSIGNMENT_AWAIT_RETRY,
            "this is the wait path; a sub-tick return would mean it never waited"
        );
        assert!(
            started.elapsed() < ASSIGNMENT_AWAIT / 2,
            "the wait must end when the row lands, not when the budget runs out ({:?} elapsed)",
            started.elapsed()
        );
        assert_eq!(fx.follower_factory.handles.lock().len(), 1);
    }

    #[tokio::test]
    async fn an_assignment_applied_by_the_poll_wakes_a_parked_hello_at_once() {
        let fx = build("f1");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        // The other half of the real sync path: `init.rs`'s replay/poll
        // calling `apply_assignment` (the poll reads `list_for_node`, which
        // this store serves from the same rows) while a Hello is parked. The
        // row never becomes readable through `get` here, so the ONLY thing
        // that can admit this Hello in time is the `assignments_changed`
        // wake - which is what makes the wait event-driven rather than a
        // blind re-read loop.
        let apply = {
            let manager = Arc::clone(&fx.manager);
            let a = a.clone();
            async move {
                tokio::time::sleep(ASSIGNMENT_AWAIT_RETRY * 3).await;
                manager.apply_assignment(a).await;
            }
        };
        tokio::spawn(apply);

        let started = Instant::now();
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;

        assert!(
            ack.accepted,
            "a Hello parked on a not-yet-applied assignment must be admitted when it is applied (got {:?})",
            ack.reject
        );
        assert!(
            started.elapsed() < ASSIGNMENT_AWAIT / 2,
            "the wake must admit the Hello, not the expiry of the budget ({:?} elapsed)",
            started.elapsed()
        );
        assert_eq!(fx.follower_factory.handles.lock().len(), 1);
    }

    #[tokio::test]
    async fn a_ledger_row_that_excludes_this_node_is_answered_without_the_wait() {
        let fx = build("f1");
        // Materialized, readable, and this node is not in it: "not a replica
        // of this" is an answer, so there must be no 2 s hold on it.
        fx.assignments.seed(assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "someone-else"],
            &["l"],
            1,
        ));

        let started = Instant::now();
        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org",
                "orders",
                0,
                "l",
                &["l", "f1"],
                &["l", "f1"],
                1,
            )),
        )
        .await;

        assert!(!ack.accepted, "a non-replica must still be rejected");
        assert!(
            started.elapsed() < ASSIGNMENT_AWAIT / 4,
            "an authoritative row must short-circuit the wait ({:?} elapsed)",
            started.elapsed()
        );
        assert_eq!(
            fx.follower_factory.handles.lock().len(),
            0,
            "nothing may be attached for a partition this node is not a replica of"
        );
    }

    #[tokio::test]
    async fn a_hello_for_a_partition_that_never_materializes_still_rejects() {
        let fx = build("f1");
        let started = Instant::now();
        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org",
                "ghost",
                0,
                "l",
                &["l", "f1"],
                &["l", "f1"],
                1,
            )),
        )
        .await;

        assert!(!ack.accepted);
        assert_eq!(
            ack.reject,
            Some(ReplReject::TopicUnknown),
            "the hold is bounded and ends in the same honest rejection as before, never a silent hang"
        );
        assert!(
            started.elapsed() >= ASSIGNMENT_AWAIT,
            "the full budget must be spent before giving up ({:?} elapsed)",
            started.elapsed()
        );
        assert_eq!(fx.follower_factory.handles.lock().len(), 0);
        // And nothing was invented on the way out: the held Hello expired
        // with the registry exactly as empty as it started, so this node has
        // no opinion about a partition the ledger never assigned it.
        assert!(matches!(
            fx.manager.role("org", "ghost", 0),
            PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment
            }
        ));
    }

    // W5 review finding T2 (plan-app-platform §7 W5's own test line): a
    // frame encoded without `instance_id` decodes to an empty string
    // (`frames.rs`'s own unit test covers that decode half) - this covers
    // the other half the plan asks for, that an EMPTY `instance_id` is then
    // REJECTED by `accept_hello`, not merely decoded and left unverified.
    // `route_stream`'s own `BusInstanceId::parse("").ok()` already fails
    // shape validation before an empty instance_id could ever reach a real
    // manager (covered separately in `router.rs`'s own tests), so an empty
    // instance_id landing HERE is exactly the "direct test call, or a
    // future bug bypassing the router" case `accept_hello`'s own doc
    // names - driven here over the real `accept_stream` entry point, not a
    // hand-rolled shortcut.
    #[tokio::test]
    async fn a_hello_with_an_empty_instance_id_is_rejected_before_any_registry_wait() {
        let fx = build("f1");
        let mut hello = hello_from(&assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1"],
            &["l", "f1"],
            1,
        ));
        hello.instance_id = String::new();
        let started = Instant::now();
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello).await;

        assert!(!ack.accepted);
        assert_eq!(ack.reject, Some(ReplReject::UnknownInstance));
        assert!(
            started.elapsed() < ASSIGNMENT_AWAIT,
            "an empty instance_id must be refused immediately, before the \
             registry-materialization wait ever starts ({:?} elapsed)",
            started.elapsed()
        );
    }

    // ---- delete (assignment removed) tears down without looping -----------

    #[tokio::test]
    async fn removing_the_assignment_tears_down_leader_state_without_looping() {
        let fx = build("l");
        let a = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        fx.manager.apply_assignment(a).await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { .. }
        ));

        // Materializer delivers a "no longer a replica" assignment for
        // this node (the topic/partition was deleted).
        let deleted = assignment("org", "orders", 0, "f1", &["f1"], &["f1"], 1);
        fx.manager.apply_assignment(deleted).await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment
            }
        );
        // Idempotent: applying the same "not a replica" state again must
        // not panic, hang, or re-dial anyone (no retry loop) - the dial
        // count is whatever it already was (1, from the original leader
        // setup above) and must not grow.
        let dials_after_delete = fx.transport.dials("f1");
        let deleted_again = assignment("org", "orders", 0, "f1", &["f1"], &["f1"], 1);
        fx.manager.apply_assignment(deleted_again).await;
        assert_eq!(fx.transport.dials("f1"), dials_after_delete);
    }

    // Silences an unused-import lint on `ReplTruncate`, pulled in for
    // readability of the frame-construction helpers above even on
    // configurations that end up not exercising every branch.
    #[allow(dead_code)]
    fn _unused_type_anchor(_: ReplTruncate) {}

    // ---- LeoQuery on the accept path (P8 exclusive promotion, half 0) ------
    //
    // A candidate's `LeoQuery` arrives on a FRESH stream whose first frame
    // is not a `Hello`; before the `LeoQuery` arm existed in
    // `accept_stream`, that stream was dropped silently, every candidate's
    // reply set stayed empty, `choose_candidate` fell back to self on BOTH
    // survivors of a crashed leader, and both proposed the same next epoch
    // - the P8 tie the node-id tie-break could never resolve because the
    // leo exchange never happened. These tests drive `accept_stream`
    // directly with a `LeoQuery`-first duplex.

    /// Writes one frame at `manager`'s real `accept_stream` over an
    /// in-memory duplex and returns the first reply frame.
    async fn accept_roundtrip(manager: Arc<ReplicationManager>, outbound: &ReplFrame) -> ReplFrame {
        accept_roundtrip_from(manager, "peer", outbound).await
    }

    /// `accept_roundtrip` from the mesh identity `remote`.
    async fn accept_roundtrip_from(
        manager: Arc<ReplicationManager>,
        remote: &str,
        outbound: &ReplFrame,
    ) -> ReplFrame {
        let remote = remote.to_string();
        let (caller_side, accept_side) = tokio::io::duplex(16 * 1024);
        let (mut caller_recv, mut caller_send) = split(caller_side);
        let (accept_recv, accept_send) = split(accept_side);
        tokio::spawn(async move {
            manager
                .accept_stream(remote, Box::new(accept_recv), Box::new(accept_send))
                .await;
        });
        frames::write_frame(&mut caller_send, outbound)
            .await
            .expect("write first frame");
        frames::read_frame(&mut caller_recv)
            .await
            .expect("read reply frame")
    }

    #[tokio::test]
    async fn accept_stream_answers_a_leo_query_for_a_partition_this_node_follows() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.manager.apply_assignment(a).await;
        // No leader has dialed yet: the answer comes from the local log.
        fx.follower_factory.local_leo.store(7, Ordering::SeqCst);

        let reply = accept_roundtrip(
            Arc::clone(&fx.manager),
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".into(),
                org_id: "org".into(),
                topic: "orders".into(),
                partition: 0,
                known_epoch: 3,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await;
        match reply {
            ReplFrame::LeoReply(r) => {
                // leo/hw from the local log (no runner attached), the epoch
                // from the registry's assignment and `in_isr` from its ISR.
                assert_eq!((r.leo, r.hw, r.leader_epoch, r.in_isr), (7, 7, 3, true));
            }
            other => panic!("expected LeoReply, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn accept_stream_answers_a_leo_query_for_a_partition_this_node_leads() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.manager.apply_assignment(a).await;
        // The fake leader handle carries hw/leo 0; only the routing (leader
        // entry, `in_isr: true`, assignment epoch) is under test here.
        let reply = accept_roundtrip(
            Arc::clone(&fx.manager),
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".into(),
                org_id: "org".into(),
                topic: "orders".into(),
                partition: 0,
                known_epoch: 4,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await;
        match reply {
            ReplFrame::LeoReply(r) => {
                assert_eq!((r.leo, r.hw, r.leader_epoch, r.in_isr), (0, 0, 4, true));
            }
            other => panic!("expected LeoReply, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_leo_query_for_an_unknown_partition_answers_zeroes_without_hanging() {
        let fx = build("f1");
        let reply = accept_roundtrip(
            Arc::clone(&fx.manager),
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".into(),
                org_id: "org".into(),
                topic: "ghost".into(),
                partition: 9,
                known_epoch: 0,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await;
        match reply {
            ReplFrame::LeoReply(r) => {
                assert_eq!((r.leo, r.hw, r.leader_epoch, r.in_isr), (0, 0, 0, false));
            }
            other => panic!("expected LeoReply, got {other:?}"),
        }
    }

    // ---- Exclusive promotion: fencing on the Hello (P8, half 1) ------------
    //
    // Two simultaneous self-elections at the same epoch produced the ~48 s
    // mutual-`NotAReplica` livelock the 3-process chaos run measured: each
    // leader refused the other's Hello forever, so neither re-formed an ISR.
    // The deterministic rule (the materializer gate's own: higher epoch
    // wins; equal epoch, lower node id wins) now fences the LOSER on the
    // Hello itself - it stops serving and becomes the winner's follower.

    /// C holds a same-epoch leadership claim; B (lower node id - the
    /// deterministic winner) dials in. C must step down on the Hello and
    /// accept the stream as B's follower, not answer `NotAReplica`.
    #[tokio::test]
    async fn a_leader_receiving_an_equal_epoch_lower_id_peers_hello_fences_itself() {
        let fx = build("C");
        let own = assignment("org", "orders", 0, "C", &["B", "C"], &["B", "C"], 2);
        fx.manager.apply_assignment(own).await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 2 }
        ));
        let leader_handle = fx.leader_factory.handles.lock()[0].clone();

        // B's Hello at the SAME epoch - the tie-break (lower node id) is
        // what makes B the winner, not a higher epoch.
        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org",
                "orders",
                0,
                "B",
                &["B", "C"],
                &["B", "C"],
                2,
            )),
        )
        .await;
        assert!(
            ack.accepted,
            "the deterministic loser must accept the winner's Hello (got {:?})",
            ack.reject
        );
        assert!(leader_handle.stopped.load(Ordering::SeqCst),
            "fencing must stop this node's own leader handle - no further bytes under the old claim");
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "B".to_string(),
                epoch: 2,
            },
            "the loser must be a follower of the equal-epoch winner after the fence"
        );
    }

    /// Same shape but the winner is at a strictly HIGHER epoch - a leader
    /// rejoining (or still serving) against a partition that moved on must
    /// step down the same way.
    #[tokio::test]
    async fn a_leader_receiving_a_higher_epoch_peers_hello_fences_itself() {
        let fx = build("C");
        let own = assignment("org", "orders", 0, "C", &["B", "C"], &["B", "C"], 1);
        fx.manager.apply_assignment(own).await;
        let leader_handle = fx.leader_factory.handles.lock()[0].clone();

        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org",
                "orders",
                0,
                "B",
                &["B", "C"],
                &["B", "C"],
                2,
            )),
        )
        .await;
        assert!(ack.accepted);
        assert!(leader_handle.stopped.load(Ordering::SeqCst));
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { leader_node_id, epoch: 2 } if leader_node_id == "B"
        ));
    }

    /// A follower whose registry still holds an older term (the ledger
    /// row for the new one has not arrived) adopts the term of the Hello it
    /// accepts, and the newer ledger row arriving afterwards is then a
    /// metadata update, not a rebuild that stops the live stream. Measured
    /// in the chaos test: followers kept reporting `Follower { leader: C,
    /// epoch: 1 }` while streaming from A at epoch 2, and the epoch-2 row's
    /// arrival tore A's stream down in the middle of its writes.
    #[tokio::test]
    async fn a_follower_adopts_the_newer_term_of_the_hello_it_accepts() {
        let fx = build("F");
        let replicas = ["A", "C", "F"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "C", &replicas, &replicas, 1))
            .await;
        let newer = assignment("org", "orders", 0, "A", &replicas, &replicas, 2);
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&newer)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "A".to_string(),
                epoch: 2,
            }
        );
        let runner = fx.follower_factory.handles.lock()[0].clone();
        fx.manager.apply_assignment(newer).await;
        assert!(
            !runner.stopped.load(Ordering::SeqCst),
            "the ledger row for the adopted term must not rebuild the live follower stream"
        );
    }

    /// Review finding 3: a Hello must come from the leader it names. One
    /// relayed or spoofed by another peer can neither fence this node nor be
    /// followed - refused before it touches the registry.
    #[tokio::test]
    async fn a_hello_naming_a_leader_other_than_its_sender_is_refused() {
        let fx = build("C");
        fx.manager
            .apply_assignment(assignment(
                "org",
                "orders",
                0,
                "C",
                &["B", "C"],
                &["B", "C"],
                1,
            ))
            .await;
        let own = fx.leader_factory.handles.lock()[0].clone();
        let ack = hello_roundtrip_from(
            Arc::clone(&fx.manager),
            "E",
            hello_from(&assignment(
                "org",
                "orders",
                0,
                "B",
                &["B", "C"],
                &["B", "C"],
                2,
            )),
        )
        .await;
        assert_eq!(ack.reject, Some(ReplReject::LeaderIdentityMismatch));
        assert!(
            !own.stopped.load(Ordering::SeqCst),
            "no fence on a spoofed claim"
        );
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 1 }
        ));
    }

    /// Review finding 3: a claim far past this node's ledger row is refused
    /// - neither fenced to nor adopted - so a bogus huge epoch cannot pin
    /// the entry above every real assignment. Within the lead it is taken.
    #[tokio::test]
    async fn a_hello_too_far_ahead_of_the_ledger_is_refused() {
        let fx = build("F");
        let replicas = ["A", "F"];
        let row = assignment("org", "orders", 0, "A", &replicas, &replicas, 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;

        // One election moves the epoch by up to `EPOCH_SLOTS`.
        let far = 3 + MAX_HELLO_TERM_LEAD * election::EPOCH_SLOTS + 1;
        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org", "orders", 0, "A", &replicas, &replicas, far,
            )),
        )
        .await;
        assert_eq!(
            ack.reject,
            Some(ReplReject::EpochAheadOfLedger { ledger_epoch: 3 })
        );
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "A".to_string(),
                epoch: 3,
            },
            "the refused claim must not be adopted"
        );

        let near = 3 + MAX_HELLO_TERM_LEAD * election::EPOCH_SLOTS;
        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org", "orders", 0, "A", &replicas, &replicas, near,
            )),
        )
        .await;
        assert!(ack.accepted, "{:?}", ack.reject);
    }

    /// Review finding 5: at an equal epoch the materializer admits only the
    /// lower leader id, so a follower of B must refuse C's equal-epoch Hello
    /// rather than stream from it (the adoption rule already refused to
    /// adopt it, leaving `role()` and the live stream disagreeing).
    #[tokio::test]
    async fn an_equal_epoch_hello_from_a_higher_ranked_leader_is_refused() {
        let fx = build("F");
        let replicas = ["B", "C", "F"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "B", &replicas, &replicas, 2))
            .await;
        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org", "orders", 0, "C", &replicas, &replicas, 2,
            )),
        )
        .await;
        assert_eq!(ack.reject, Some(ReplReject::StaleEpoch { have: 2 }));
        assert!(
            fx.follower_factory.handles.lock().is_empty(),
            "no stream from C"
        );

        // The leader it follows, and a lower-ranked one, are still accepted.
        for leader in ["B", "A"] {
            let mut replicas: Vec<&str> = replicas.to_vec();
            replicas.push("A");
            let ack = hello_roundtrip(
                Arc::clone(&fx.manager),
                hello_from(&assignment(
                    "org", "orders", 0, leader, &replicas, &replicas, 2,
                )),
            )
            .await;
            assert!(ack.accepted, "{leader}: {:?}", ack.reject);
        }
    }

    /// The inverse direction must stay a rejection: the node that WINS the
    /// deterministic rule (lower id at an equal epoch) does NOT step down
    /// for the loser's Hello - that is what makes the resolution converge
    /// instead of flip-flopping.
    #[tokio::test]
    async fn the_deterministic_winner_still_rejects_an_equal_epoch_losers_hello() {
        let fx = build("B");
        let own = assignment("org", "orders", 0, "B", &["B", "C"], &["B", "C"], 2);
        fx.manager.apply_assignment(own).await;
        let leader_handle = fx.leader_factory.handles.lock()[0].clone();

        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org",
                "orders",
                0,
                "C",
                &["B", "C"],
                &["B", "C"],
                2,
            )),
        )
        .await;
        assert!(
            !ack.accepted,
            "the equal-epoch winner must not be fenced by the loser's Hello"
        );
        assert!(!leader_handle.stopped.load(Ordering::SeqCst));
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 2 }
        ));
    }

    /// A Hello whose replica set does not include this node never fences
    /// anything, even from a "winning" peer - the peer's claim is not
    /// about this partition's membership and must not tear down leadership.
    #[tokio::test]
    async fn a_winning_hello_that_excludes_this_node_does_not_fence_it() {
        let fx = build("C");
        let own = assignment("org", "orders", 0, "C", &["C", "D"], &["C", "D"], 2);
        fx.manager.apply_assignment(own).await;
        let leader_handle = fx.leader_factory.handles.lock()[0].clone();

        let ack = hello_roundtrip(
            Arc::clone(&fx.manager),
            hello_from(&assignment(
                "org",
                "orders",
                0,
                "B",
                &["B", "D"],
                &["B", "D"],
                3,
            )),
        )
        .await;
        assert!(!ack.accepted);
        assert!(!leader_handle.stopped.load(Ordering::SeqCst));
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 2 }
        ));
    }

    // ---- Exclusive promotion: settle against the ledger (P8, half 2) -------
    //
    // Majority admission counts OUTBOX acks for the candidate's OWN op -
    // but a peer acks a same-epoch assignment that LOSES the node-id
    // tie-break too (the materializer applies it as a no-op and the inbox
    // still acknowledges delivery). Without a final check against the
    // materialized row, both candidates promote. The settle check makes
    // the ledger row - the one thing that converged deterministically -
    // the last word.

    /// The store already settled on `b` at the epoch `f1` is proposing
    /// (`f1 > b` lexicographically, so `f1`'s own proposal lost the
    /// tie-break): the promotion must YIELD - no leader handle spawned,
    /// the node follows the stored leader instead.
    #[tokio::test]
    async fn promotion_yields_when_the_ledger_already_settled_on_a_lower_id_leader() {
        let fx = build("f1");
        // Last assignment: leader "l" at epoch 5, so f1's election proposes
        // epoch 64. The ledger row ALREADY holds (leader "b", epoch 64) - a
        // same-epoch claim only a peer minting without slots (an older build)
        // can make, which won the materializer tie-break.
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;
        let settled = assignment(
            "org",
            "orders",
            0,
            "b",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            64,
        );
        fx.assignments.seed(settled);

        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        // Ack whichever op id f1's propose mints so the majority resolves.
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key).await;

        assert!(
            fx.leader_factory.spawned.lock().is_empty(),
            "a promotion the ledger already settled against must not spawn a leader handle"
        );
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "b".to_string(),
                epoch: 64,
            },
            "the yielding candidate must become a follower of the settled leader"
        );
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Idle)
        ));
    }

    /// The mirror case: the ledger row names THIS node (or is still behind
    /// - the author's own op has not materialized locally yet), so the
    /// promotion proceeds exactly as before the settle check existed.
    #[tokio::test]
    async fn promotion_proceeds_when_the_ledger_agrees_or_has_not_caught_up() {
        let fx = build("f1");
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;

        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key).await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 },
            "the settled election must still promote normally"
        );
        assert_eq!(fx.leader_factory.spawned.lock().len(), 1);
    }

    /// The topic was deleted while this follower's lease ran out: its own
    /// proposal is refused by the incarnation gate, so the ledger has no row
    /// for the partition. The election must not leave a leader of a topic
    /// that no longer exists - the partition is dropped instead.
    #[tokio::test]
    async fn promotion_is_abandoned_when_the_topic_was_deleted_meanwhile() {
        let fx = build("f1");
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;
        fx.assignments.delete_topic("org", "orders", 9);

        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key.clone()).await;

        assert!(
            fx.leader_factory.spawned.lock().is_empty(),
            "a promotion for a deleted topic must not spawn a leader handle"
        );
        assert!(fx.assignments.stored(&key).is_none());
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Unavailable {
                reason: UnavailableReason::NoAssignment
            },
            "the partition of a deleted topic must be dropped, not led"
        );
    }

    /// The topic was deleted and re-created while the lease ran out: the
    /// ledger now places the NEW incarnation. The old-incarnation election
    /// must not promote; the node adopts the stored placement instead.
    #[tokio::test]
    async fn promotion_adopts_the_new_incarnation_when_the_topic_was_recreated_meanwhile() {
        let fx = build("f1");
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;
        fx.assignments.delete_topic("org", "orders", 9);
        let mut recreated = assignment(
            "org",
            "orders",
            0,
            "f2",
            &["f2", "f1", "l"],
            &["f2", "f1", "l"],
            1,
        );
        recreated.topic_generation = 9;
        fx.assignments.seed(recreated);

        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key).await;

        assert!(
            fx.leader_factory.spawned.lock().is_empty(),
            "an old-incarnation promotion must not spawn a leader handle"
        );
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "f2".to_string(),
                epoch: 1,
            },
            "the node must follow the re-created topic's placement"
        );
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Idle)
        ));
    }

    /// The assignment poll can apply a promotion's own row before the
    /// promotion installs its handle. The promotion must then keep the handle
    /// the poll attached for the same term - its replica streams may already
    /// be up - stop its own, and still deliver the election's truncate target.
    #[tokio::test]
    async fn a_promotion_keeps_the_leader_handle_the_poll_already_installed_for_its_term() {
        let fx = build("f1");
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0u32);
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.manager.apply_assignment(base).await;
        let promoted = assignment(
            "org",
            "orders",
            0,
            "f1",
            &["l", "f1", "f2"],
            &["f1", "f2"],
            6,
        );
        fx.assignments.seed(promoted.clone());
        fx.manager.apply_assignment(promoted.clone()).await;
        assert_eq!(fx.leader_factory.handles.lock().len(), 1);

        fx.manager
            .execute_promotion_actions(
                &key,
                &promoted,
                vec![
                    PromotionAction::SetLeaderEpoch(6),
                    PromotionAction::StartFeeders,
                    PromotionAction::SendTruncate {
                        node: "f2".to_string(),
                        to: 5,
                    },
                ],
            )
            .await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 6 }
        );
        let handles = fx.leader_factory.handles.lock();
        assert_eq!(
            handles.len(),
            2,
            "the promotion spawns its own handle first"
        );
        assert!(
            !handles[0].stopped.load(Ordering::SeqCst),
            "the handle the poll installed for this term must keep serving"
        );
        assert!(
            handles[1].stopped.load(Ordering::SeqCst),
            "the promotion's surplus handle must be stopped, not leaked"
        );
        // M1: only the serving handle opens leader writes. A spare that
        // opened them too would keep them open after the serving one is
        // fenced and stopped.
        assert!(handles[0].writes_opened.load(Ordering::SeqCst));
        assert!(
            !handles[1].writes_opened.load(Ordering::SeqCst),
            "a spare must never open leader writes"
        );
        assert_eq!(
            *handles[0].truncated.lock(),
            vec![("f2".to_string(), 5)],
            "the election's truncate target must reach the serving handle"
        );
    }

    /// A peer's Hello at the same epoch but from a lower node id was accepted
    /// while this node's election ran, and the peer's row has not reached the
    /// ledger here yet, so the settle check still reads this node's own
    /// proposal. The promotion must yield to the claim the node already
    /// follows instead of turning that entry into a second leader - and the
    /// entry must be able to elect again afterwards: left in `Promoted`,
    /// `check_leases` would never start another election for it.
    #[tokio::test]
    async fn a_promotion_yields_to_an_outranking_claim_the_node_already_follows() {
        let fx = build("f1");
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0u32);
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "g"],
            &["l", "f1", "g"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;
        fx.transport.set_script(
            "g",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["g".to_string()]);
        }
        // What `accept_hello` does for an epoch-64 Hello from `e` (a lower
        // id than this node, so it wins the equal-epoch tie - a claim only a
        // peer minting without slots can make), landing while this node's
        // own epoch-64 proposal is out. `g` answers the LeoQuery
        // and loses the election's own tie-break to this node.
        let manager = Arc::clone(&fx.manager);
        let hook_key = key.clone();
        *fx.assignments.on_propose.lock() = Some(Box::new(move || {
            if let Some(mut e) = manager.registry.get_mut(&hook_key) {
                e.assignment.leader_node_id = "e".to_string();
                e.assignment.leader_epoch = 64;
            }
        }));

        fx.manager.run_election(key.clone()).await;

        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "e".to_string(),
                epoch: 64,
            },
            "the node must keep following the claim that outranks its promotion"
        );
        assert!(
            fx.leader_factory
                .handles
                .lock()
                .iter()
                .all(|h| h.stopped.load(Ordering::SeqCst)),
            "the yielded promotion's leader handle must be stopped"
        );
        assert!(
            matches!(
                fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
                Some(PromotionState::Idle)
            ),
            "a yielded promotion must leave the entry able to elect again"
        );
    }

    /// A leader still serving a deleted incarnation of the topic at epoch 3
    /// dials a follower of the re-created one at epoch 1. By epoch alone its
    /// claim outranks; it must be refused, and the follower must stay with
    /// the incarnation it holds rather than adopt the dead claim.
    #[tokio::test]
    async fn a_hello_from_another_topic_incarnation_is_refused_by_a_follower() {
        let fx = build("f");
        let mut current = assignment("org", "orders", 0, "x", &["x", "f"], &["x", "f"], 1);
        current.topic_generation = 9;
        fx.assignments.seed(current.clone());
        fx.manager.apply_assignment(current).await;

        let mut dead = assignment("org", "orders", 0, "old", &["old", "f"], &["old", "f"], 3);
        dead.topic_generation = 2;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&dead)).await;

        assert!(!ack.accepted);
        assert_eq!(
            ack.reject,
            Some(ReplReject::TopicIncarnationMismatch { theirs: 2, ours: 9 })
        );
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "x".to_string(),
                epoch: 1,
            }
        );
    }

    /// The same dead claim reaching the new incarnation's LEADER must not
    /// fence it: the fence is a two-leaders-of-one-partition rule, and a
    /// leader of another incarnation is not a leader of this partition.
    #[tokio::test]
    async fn a_hello_from_another_topic_incarnation_does_not_fence_a_leader() {
        let fx = build("l");
        let mut current = assignment("org", "orders", 0, "l", &["l", "z"], &["l", "z"], 1);
        current.topic_generation = 9;
        fx.assignments.seed(current.clone());
        fx.manager.apply_assignment(current).await;
        let leader_handle = fx.leader_factory.handles.lock()[0].clone();

        let mut dead = assignment("org", "orders", 0, "z", &["z", "l"], &["z", "l"], 3);
        dead.topic_generation = 2;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&dead)).await;

        assert!(!ack.accepted);
        assert!(!leader_handle.stopped.load(Ordering::SeqCst));
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 1 }
        );
    }

    /// A leader on a build before incarnations sends none: its Hello is
    /// judged by epoch alone, as that build's own followers would judge it,
    /// so a fleet keeps replicating while it is being upgraded.
    #[tokio::test]
    async fn a_hello_without_an_incarnation_is_judged_by_epoch_alone() {
        let fx = build("f");
        let mut current = assignment("org", "orders", 0, "x", &["x", "f"], &["x", "f"], 1);
        current.topic_generation = 9;
        fx.assignments.seed(current.clone());
        fx.manager.apply_assignment(current.clone()).await;

        let mut hello = hello_from(&current);
        hello.topic_generation = None;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello).await;
        assert!(ack.accepted, "{:?}", ack.reject);
    }

    /// An election that ends without a majority must not end this node's
    /// candidacy: once the lease check fires again, it stands again. Left
    /// `Abandoned`, `check_leases` - which starts only from an idle entry -
    /// never picked the partition up again, and a partition whose every
    /// candidate lost one round stayed leaderless.
    #[tokio::test]
    async fn after_an_abandoned_election_the_lease_check_stands_again() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        fx.follower_factory.handles.lock()[0]
            .lease_expired
            .store(true, Ordering::SeqCst);
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );

        // Nobody acks: the majority window runs out.
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key.clone()).await;
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned { .. })
        ));

        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 },
            "the lease check must start a new election after an abandoned one"
        );
    }

    /// Outlasts `FAKE_LEADER_LEASE`: a follower no leader has dialed is past
    /// its lease after it.
    const PAST_THE_LEASE: Duration = Duration::from_millis(300);

    /// The second half of a lost candidacy: the winner's row has landed, so
    /// this node follows the winner - but a follower stream, and with it a
    /// lease that can expire, exists only once the winner dials in. The
    /// winner dies before that dial; the old leader `l` is back and acks.
    /// The loser must stand again and lead, not stay a follower of nobody.
    async fn loser_stands_again_after_the_winner_dies(
        fx: &Fixture,
        winner_row: PartitionAssignment,
    ) {
        let winner = winner_row.leader_node_id.clone();
        let won_epoch = winner_row.leader_epoch;
        let next_epoch = election::epoch_for(
            won_epoch,
            winner_row
                .epoch_slot(fx.manager.local_node_id())
                .expect("a replica"),
        );
        fx.assignments.seed(winner_row.clone());
        fx.manager.apply_assignment(winner_row).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: winner.clone(),
                epoch: won_epoch,
            }
        );

        fx.transport.set_script(&winner, PeerScript::Unreachable);
        fx.transport.set_script(
            "l",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: false,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["l".to_string()]);
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: next_epoch },
            "a node that lost to a winner which died before dialing it must stand again"
        );
    }

    /// Candidacy lost to a replica that is further ahead.
    #[tokio::test]
    async fn a_node_that_lost_to_a_longer_log_stands_again_when_the_winner_dies() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        fx.follower_factory.handles.lock()[0]
            .lease_expired
            .store(true, Ordering::SeqCst);
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 10,
                in_isr: true,
            },
        );

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: election::AbandonReason::LostElection { .. }
            })
        ));

        let won = assignment(
            "org",
            "orders",
            0,
            "f2",
            &["l", "f1", "f2"],
            &["f1", "f2"],
            2,
        );
        loser_stands_again_after_the_winner_dies(&fx, won).await;
    }

    /// Candidacy that won the LeoQuery round but never reached a majority;
    /// a lower-id replica's promotion at the same epoch then settled it.
    #[tokio::test]
    async fn a_node_that_found_no_majority_stands_again_when_the_winner_dies() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["f0", "f1", "l"],
            &["f0", "f1", "l"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        fx.follower_factory.handles.lock()[0]
            .lease_expired
            .store(true, Ordering::SeqCst);
        // Enough logs compared to propose (a majority answered), but nobody
        // acks the proposal.
        fx.transport.set_script(
            "l",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: election::AbandonReason::NoMajority
            })
        ));

        let won = assignment(
            "org",
            "orders",
            0,
            "f0",
            &["f0", "f1", "l"],
            &["f0", "f1"],
            2,
        );
        loser_stands_again_after_the_winner_dies(&fx, won).await;
    }

    /// A candidate no leader has dialed stands with its local log's
    /// position. Read as zero, a longer local log lost to a shorter peer -
    /// and a winning candidate would truncate every replica ahead of zero.
    #[tokio::test]
    async fn a_runnerless_candidate_stands_with_its_local_log_position() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        fx.follower_factory.local_leo.store(20, Ordering::SeqCst);
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 10,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }

        fx.manager
            .run_election(("org".to_string(), "orders".to_string(), 0u32))
            .await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 },
            "the longer local log must win over the shorter peer"
        );
        let handles = fx.leader_factory.handles.lock();
        assert!(
            handles.iter().all(|h| h.truncated.lock().is_empty()),
            "a replica behind the candidate's log must not be truncated"
        );
    }

    /// A reply from a follower (`leading: false`) or the live leader of
    /// `epoch` (`leading: true`, which never stands itself).
    fn leo_reply(leo: u64, hw: u64, epoch: u32, log_epoch: u32, leading: bool) -> PeerScript {
        PeerScript::Reply(ReplLeoReply {
            leo,
            hw,
            leader_epoch: epoch,
            in_isr: true,
            log_epoch: Some(log_epoch),
            leading,
            ineligible: leading,
            committed: None,
            leader_alive: false,
            promised_epoch: None,
            promises: true,
            instance_unhosted: false,
            log_known: true,
            isr_shrink_acked: false,
            bus_features: 0,
        })
    }

    /// The crashed-leader rejoin: `x` led epoch 1 and crashed holding a tail
    /// no majority had (leo 120, hw 90); `y` was elected at epoch 2 and
    /// committed records up to 100 with `z`. `x` restarts from its own row,
    /// leads, is refused with epoch 2 and steps down without the ledger
    /// naming `y` yet. Standing with its raw log it outranked the newer term
    /// by offset, won epoch 3 and replaced `y`'s committed records.
    #[tokio::test]
    async fn a_leader_proved_stale_does_not_stand_with_its_unreplicated_tail() {
        let fx = build("x");
        let a = assignment(
            "org",
            "orders",
            0,
            "x",
            &["x", "y", "z"],
            &["x", "y", "z"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        fx.follower_factory.local_leo.store(120, Ordering::SeqCst);
        fx.follower_factory.local_hw.store(90, Ordering::SeqCst);
        *fx.follower_factory.local_epoch.lock() = Some(1);
        fx.leader_factory.handles.lock()[0].note_stale_epoch(2);
        fx.manager.check_stale_leadership().await;
        fx.manager.settle_step_downs().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: String::new(),
                epoch: 2,
            }
        );

        fx.transport
            .set_script("y", leo_reply(100, 100, 2, 2, true));
        fx.transport
            .set_script("z", leo_reply(100, 100, 2, 2, false));
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["z".to_string()]);
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert_eq!(
            *fx.follower_factory.cuts.lock(),
            1,
            "the step-down cuts the tail no majority held"
        );
        assert_eq!(fx.follower_factory.local_leo.load(Ordering::SeqCst), 90);
        assert_eq!(
            fx.follower_factory.events.lock()[0],
            "fence:2",
            "the step-down fences the old term before anything else"
        );
        assert!(
            !fx.manager.registry.get(&key).unwrap().unreconciled,
            "cut, the log is a prefix of every later term and may stand"
        );
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: String::new(),
                epoch: 2,
            },
            "an epoch-1 log never wins over the epoch-2 term"
        );
        assert_eq!(
            fx.assignments.stored(&key).map(|r| r.leader_epoch),
            Some(1),
            "no proposal may leave this node"
        );
    }

    /// A restarted node whose ledger already names the newer term's leader
    /// is not marked stale-stepped-down, and that leader has died. Its log
    /// still ends in the old term's tail; a live peer holds the newer term.
    /// The newer term wins even though it is shorter.
    #[tokio::test]
    async fn an_old_term_log_loses_to_a_shorter_newer_term_log() {
        let fx = build("x");
        let row = assignment(
            "org",
            "orders",
            0,
            "y",
            &["x", "y", "z"],
            &["x", "y", "z"],
            2,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.follower_factory.local_leo.store(120, Ordering::SeqCst);
        fx.follower_factory.local_hw.store(90, Ordering::SeqCst);
        *fx.follower_factory.local_epoch.lock() = Some(1);
        fx.transport
            .set_script("z", leo_reply(100, 100, 2, 2, false));
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["z".to_string()]);
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(
            matches!(
                fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
                Some(PromotionState::Abandoned {
                    reason: election::AbandonReason::LostElection {
                        winner: Some(ref w)
                    }
                }) if w == "z"
            ),
            "the newer term must win the election"
        );
        assert_eq!(fx.assignments.stored(&key).map(|r| r.leader_epoch), Some(2));
    }

    /// A lower-id follower restarts under a healthy leader. Its entry has no
    /// runner until the leader redials it; a live leader answering as leader
    /// of the current epoch must hold its election off - on a caught-up
    /// partition the tie-break would otherwise hand it the leadership.
    #[tokio::test]
    async fn a_restarted_follower_does_not_elect_over_a_live_leader() {
        let fx = build("a");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["a", "l", "m"],
            &["a", "l", "m"],
            3,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.follower_factory.local_leo.store(50, Ordering::SeqCst);
        fx.transport.set_script("l", leo_reply(50, 50, 3, 3, true));
        fx.transport.set_script(
            "m",
            PeerScript::LeoReply {
                leo: 50,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["m".to_string()]);
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower {
                leader_node_id: "l".to_string(),
                epoch: 3,
            }
        );
        assert_eq!(fx.assignments.stored(&key).map(|r| r.leader_epoch), Some(3));
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Idle)
        ));
    }

    /// A leader that stopped hearing its quorum stops holding candidates
    /// off: it answers `leading: false`, so a hung-but-responsive leader can
    /// still be replaced.
    #[tokio::test]
    async fn a_leader_without_its_quorum_lease_does_not_answer_as_leading() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.manager.apply_assignment(a).await;
        let query = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: "tentabus-00000001".into(),
            org_id: "org".into(),
            topic: "orders".into(),
            partition: 0,
            known_epoch: 4,
            candidate_epoch: None,
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        });
        let leading = |reply: ReplFrame| match reply {
            ReplFrame::LeoReply(r) => r.leading,
            other => panic!("expected LeoReply, got {other:?}"),
        };
        assert!(leading(
            accept_roundtrip(Arc::clone(&fx.manager), &query).await
        ));
        fx.leader_factory.handles.lock()[0]
            .quorum_lease
            .store(false, Ordering::SeqCst);
        assert!(!leading(
            accept_roundtrip(Arc::clone(&fx.manager), &query).await
        ));
    }

    /// B2 at the manager: `l` lost its quorum lease, so it neither leads
    /// nor stands, but its log is the best - committed past the candidate's
    /// `leo`. The candidate must not win (its ledger ack alone is a
    /// majority) and cut `l`'s committed records; it abandons instead.
    #[tokio::test]
    async fn a_candidate_never_wins_over_a_leader_holding_committed_records_it_lacks() {
        let fx = build("f1");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            2,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.follower_factory.local_leo.store(90, Ordering::SeqCst);
        fx.transport.set_script(
            "l",
            PeerScript::Reply(ReplLeoReply {
                leo: 100,
                hw: 100,
                leader_epoch: 2,
                in_isr: true,
                log_epoch: Some(2),
                leading: false,
                ineligible: true,
                committed: Some(100),
                leader_alive: false,
                promised_epoch: None,
                promises: true,
                instance_unhosted: false,
                log_known: true,
                isr_shrink_acked: false,
                bus_features: 0,
            }),
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["l".to_string()]);
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: election::AbandonReason::Outranked { ref by }
            }) if by == "l"
        ));
        assert_eq!(fx.assignments.stored(&key).map(|r| r.leader_epoch), Some(2));
    }

    /// A leader no quorum has acknowledged for a whole leader lease steps
    /// down - and stays down when the poll re-applies the row naming it -
    /// so it can stand as an ordinary follower. With the best log it is
    /// elected again at a newer epoch; without this, a hung-but-responsive
    /// leader holding the best log stalled every candidate for good.
    #[tokio::test]
    async fn a_leader_without_its_quorum_lease_steps_down_and_can_be_elected_again() {
        let fx = build("l");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            2,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        fx.leader_factory.handles.lock()[0]
            .quorum_lease
            .store(false, Ordering::SeqCst);

        fx.manager.check_quorum_leases().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 2 },
            "one lapse shorter than the lease is not a step-down"
        );
        tokio::time::sleep(FAKE_LEADER_LEASE * 2).await;
        fx.manager.check_quorum_leases().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 2, .. }
        ));
        assert!(fx.leader_factory.handles.lock()[0]
            .stopped
            .load(Ordering::SeqCst));

        fx.manager.apply_assignment(row).await;
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { epoch: 2, .. }
            ),
            "the poll must not restore the leadership just given up"
        );

        fx.follower_factory.local_leo.store(100, Ordering::SeqCst);
        fx.transport.set_script(
            "f1",
            PeerScript::LeoReply {
                leo: 90,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f1".to_string()]);
        }
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 66 }
        );
    }

    /// B1, scenario B: `x` accepted `y`'s epoch-2 Hello - a runner is
    /// attached - but its log still ends in an epoch-1 tail (leo 120,
    /// committed 90); `y` dies before reconciling it. Standing with the
    /// stamped epoch, `x` ranked (2, 120) and beat `z`'s epoch-2 records at
    /// 100; with the epoch its records were written under it loses.
    #[tokio::test]
    async fn a_follower_ranks_by_the_epoch_its_records_were_written_under() {
        let fx = build("x");
        let row = assignment(
            "org",
            "orders",
            0,
            "y",
            &["x", "y", "z"],
            &["x", "y", "z"],
            2,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        *fx.follower_factory.local_epoch.lock() = Some(1);
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&row)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        {
            let handles = fx.follower_factory.handles.lock();
            handles[0].leo.store(120, Ordering::SeqCst);
            handles[0].committed.store(90, Ordering::SeqCst);
            handles[0].lease_expired.store(true, Ordering::SeqCst);
        }
        fx.transport
            .set_script("z", leo_reply(100, 100, 2, 2, false));
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["z".to_string()]);
        }
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: election::AbandonReason::LostElection { winner: Some(ref w) }
            }) if w == "z"
        ));
    }

    /// M1: a follower whose stream from the live leader is within its lease
    /// says so, and a candidate that hears it defers - the leader is alive,
    /// only not reaching the candidate (RF=2 after a restart, an isolated
    /// follower).
    #[tokio::test]
    async fn a_candidate_defers_to_a_peer_that_still_follows_a_live_leader() {
        let follower = build("f2");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["a", "l", "f2"],
            &["a", "l", "f2"],
            3,
        );
        follower.manager.apply_assignment(row.clone()).await;
        let ack = hello_roundtrip(Arc::clone(&follower.manager), hello_from(&row)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        let query = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: "tentabus-00000001".into(),
            org_id: "org".into(),
            topic: "orders".into(),
            partition: 0,
            known_epoch: 3,
            candidate_epoch: None,
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        });
        let alive = |reply: ReplFrame| match reply {
            ReplFrame::LeoReply(r) => r.leader_alive,
            other => panic!("expected LeoReply, got {other:?}"),
        };
        assert!(alive(
            accept_roundtrip(Arc::clone(&follower.manager), &query).await
        ));
        follower.follower_factory.handles.lock()[0]
            .lease_expired
            .store(true, Ordering::SeqCst);
        assert!(!alive(
            accept_roundtrip(Arc::clone(&follower.manager), &query).await
        ));

        let fx = build("a");
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.transport.set_script(
            "f2",
            PeerScript::Reply(ReplLeoReply {
                leo: 0,
                hw: 0,
                leader_epoch: 3,
                in_isr: true,
                log_epoch: Some(3),
                leading: false,
                ineligible: false,
                committed: Some(0),
                leader_alive: true,
                promised_epoch: None,
                promises: true,
                instance_unhosted: false,
                log_known: true,
                isr_shrink_acked: false,
                bus_features: 0,
            }),
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert_eq!(fx.assignments.stored(&key).map(|r| r.leader_epoch), Some(3));
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Idle)
        ));
    }

    /// X4: a stepped-down leader whose cut has not happened yet accepts the
    /// new leader's Hello. That leader reconciles the log from here - by
    /// the epochs its records were written in - so the step-down cut must
    /// never run under the stream: it would drop records the leader may
    /// already count as acknowledged here.
    #[tokio::test]
    async fn a_step_down_cut_never_runs_under_an_accepted_stream() {
        let fx = build("x");
        let a = assignment(
            "org",
            "orders",
            0,
            "x",
            &["x", "y", "z"],
            &["x", "y", "z"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        fx.follower_factory
            .local_read_fails
            .store(true, Ordering::SeqCst);
        fx.leader_factory.handles.lock()[0].note_stale_epoch(2);
        fx.manager.check_stale_leadership().await;
        fx.manager.settle_step_downs().await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(fx.manager.registry.get(&key).unwrap().unreconciled);

        let y = assignment(
            "org",
            "orders",
            0,
            "y",
            &["x", "y", "z"],
            &["x", "y", "z"],
            2,
        );
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&y)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        assert!(!fx.manager.registry.get(&key).unwrap().unreconciled);

        fx.follower_factory
            .local_read_fails
            .store(false, Ordering::SeqCst);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            *fx.follower_factory.cuts.lock(),
            0,
            "no cut under a live stream"
        );
    }

    fn peer_ahead_reply(epoch: u32) -> ReplLeoReply {
        ReplLeoReply {
            leader_epoch: epoch,
            ineligible: false,
            promises: true,
            log_known: true,
            isr_shrink_acked: false,
            ..zeroed_reply()
        }
    }

    /// A node that restarts on the row it led under, holding records, does not
    /// take writes while a replica already leads a later epoch: what it
    /// acknowledged meanwhile would be cut away when that leader fenced it.
    #[tokio::test]
    async fn a_restarted_leader_with_records_takes_no_writes_while_a_replica_is_ahead() {
        let fx = build("a");
        fx.follower_factory.local_leo.store(5, Ordering::SeqCst);
        fx.transport
            .set_script("b", PeerScript::Reply(peer_ahead_reply(4)));
        let row = assignment("org", "orders", 0, "a", &["a", "b"], &["a"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        assert!(
            !handle.writes_opened.load(Ordering::SeqCst),
            "writes were opened over a leader of a later epoch"
        );
    }

    /// A full restart does not block: every replica answers with a log and
    /// nobody is ahead.
    #[tokio::test]
    async fn a_restarted_leader_opens_writes_once_every_replica_answers_and_none_is_ahead() {
        let fx = build("a");
        fx.follower_factory.local_leo.store(5, Ordering::SeqCst);
        fx.transport.set_script(
            "b",
            PeerScript::LeoReply {
                leo: 5,
                in_isr: true,
            },
        );
        let row = assignment("org", "orders", 0, "a", &["a", "b"], &["a"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        for _ in 0..100 {
            if handle.writes_opened.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(handle.writes_opened.load(Ordering::SeqCst));
    }

    /// A partition with nothing in it is led from its first row.
    #[tokio::test]
    async fn a_leader_of_an_empty_partition_opens_writes_at_once() {
        let fx = build("a");
        let row = assignment("org", "orders", 0, "a", &["a", "b"], &["a"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        assert!(handle.writes_opened.load(Ordering::SeqCst));
    }

    /// Two ticks (or a tick and the step-down) that reach one uncut partition
    /// at once cut it once: the second sees the first's `cutting` flag.
    #[tokio::test]
    async fn two_concurrent_cuts_of_one_partition_run_once() {
        let fx = build("x");
        let a = assignment("org", "orders", 0, "y", &["x", "y"], &["x", "y"], 2);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.registry.get_mut(&key).unwrap().unreconciled = true;
        *fx.follower_factory.cut_delay.lock() = Duration::from_millis(300);
        tokio::join!(
            fx.manager.cut_stepped_down_log(&key),
            fx.manager.cut_stepped_down_log(&key)
        );
        assert_eq!(*fx.follower_factory.cuts.lock(), 1);
    }

    /// A slow cut does not hold the lease tick: the quorum-lease check and the
    /// elections behind it run on time.
    #[tokio::test]
    async fn a_slow_cut_does_not_hold_the_lease_tick() {
        let fx = build("x");
        let a = assignment("org", "orders", 0, "y", &["x", "y"], &["x", "y"], 2);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.registry.get_mut(&key).unwrap().unreconciled = true;
        *fx.follower_factory.cut_delay.lock() = Duration::from_millis(600);
        let started = Instant::now();
        fx.manager.check_leases().await;
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "the tick waited for the cut: {:?}",
            started.elapsed()
        );
    }

    /// The reverse order: a Hello that arrives while the step-down cut runs
    /// is refused, so no stream can be fed past a cut still in progress.
    #[tokio::test]
    async fn a_hello_during_the_step_down_cut_is_refused() {
        let fx = build("x");
        let a = assignment(
            "org",
            "orders",
            0,
            "y",
            &["x", "y", "z"],
            &["x", "y", "z"],
            2,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        {
            let mut entry = fx.manager.registry.get_mut(&key).unwrap();
            entry.unreconciled = true;
            entry.cutting = true;
        }
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(!ack.accepted);
        assert_eq!(ack.reject, Some(ReplReject::Reconciling));
        assert!(fx.follower_factory.handles.lock().is_empty());
    }

    /// A crashed incumbent sits first in `replicas` and its dial never
    /// completes. Asked one after another, it burned the whole LeoQuery
    /// budget, the live peer was never asked, and with a majority of logs
    /// required no candidate could ever win.
    #[tokio::test]
    async fn a_hanging_dial_to_the_dead_leader_does_not_starve_the_live_peers() {
        let fx = build("f1");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            1,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.transport.set_script("l", PeerScript::Hang);
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        fx.manager
            .run_election(("org".to_string(), "orders".to_string(), 0u32))
            .await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// RF=2, owner decision (availability): the follower is gone and the
    /// live ISR is the leader alone. `acks=leader` and `acks=all` writes are
    /// still accepted and complete; `acks=quorum` keeps its contract - a
    /// majority of two is two - and is refused.
    #[tokio::test]
    async fn an_rf2_leader_keeps_accepting_writes_after_losing_its_follower() {
        let fx = build("l");
        let a = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 1);
        fx.manager.apply_assignment(a).await;
        fx.leader_factory.handles.lock()[0].set_isr(vec!["l".to_string()]);

        assert!(fx
            .manager
            .preflight("org", "orders", 0, Acks::Leader)
            .is_ok());
        assert!(fx.manager.preflight("org", "orders", 0, Acks::All).is_ok());
        assert!(matches!(
            fx.manager.preflight("org", "orders", 0, Acks::Quorum),
            Err(ReplError::NotEnoughReplicas {
                isr: 1,
                required: 2,
                ..
            })
        ));
        let manager = fx.manager.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            manager.await_acks("org", "orders", 0, 1, Acks::All, Duration::from_secs(5))
        })
        .await
        .unwrap()
        .expect("acks=all on the surviving ISR");
        assert!(outcome.acked_nodes >= outcome.required);
        assert_eq!(outcome.required, 1);
    }

    /// RF=2: the leader dies; nobody answers and nobody acks the proposal.
    /// The surviving in-sync follower takes over alone.
    #[tokio::test]
    async fn an_rf2_follower_takes_over_when_the_leader_dies() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    // ---- RF 2: when a node may act alone ---------------------------------

    /// One `LeoQuery` to `manager` as `remote`, answered through the real
    /// accept path.
    async fn leo_roundtrip_from(
        manager: Arc<ReplicationManager>,
        remote: &str,
        query: ReplLeoQuery,
    ) -> ReplLeoReply {
        let remote = remote.to_string();
        let (asker_side, answerer_side) = tokio::io::duplex(16 * 1024);
        let (mut asker_recv, mut asker_send) = split(asker_side);
        let (answerer_recv, answerer_send) = split(answerer_side);
        tokio::spawn(async move {
            manager
                .accept_stream(remote, Box::new(answerer_recv), Box::new(answerer_send))
                .await;
        });
        frames::write_frame(&mut asker_send, &ReplFrame::LeoQuery(query))
            .await
            .expect("write LeoQuery");
        match frames::read_frame(&mut asker_recv)
            .await
            .expect("read LeoReply")
        {
            ReplFrame::LeoReply(reply) => reply,
            other => panic!("expected LeoReply, got {other:?}"),
        }
    }

    /// A leader at RF 2 whose follower left the in-sync set, the follower
    /// reachable on the mesh.
    async fn lone_rf2_leader(fx: &Fixture) -> Arc<FakeLeaderHandle> {
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.manager.apply_assignment(row).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        handle.set_isr(vec!["l".to_string()]);
        handle.set_alone_cleared(false);
        fx.manager.on_peer_connected("f");
        handle
    }

    /// The leader does not commit alone because its stream is down: the
    /// follower must acknowledge the shrink, or stay out of reach of the whole
    /// mesh for `T_alone`. A notice nobody answers, to a peer the mesh still
    /// reaches, moves nothing; the acknowledgement does.
    #[tokio::test]
    async fn a_lone_rf2_leader_commits_alone_once_the_follower_acknowledges_the_shrink() {
        let fx = build("l");
        let handle = lone_rf2_leader(&fx).await;
        fx.transport.set_script("f", PeerScript::Unreachable);
        for _ in 0..8 {
            fx.manager.check_alone_rules().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(
            !handle.alone_cleared(),
            "an unanswered notice to a reachable peer clears nothing"
        );
        fx.transport.set_script(
            "f",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: false,
            },
        );
        let cleared = async {
            while !handle.alone_cleared() {
                fx.manager.check_alone_rules().await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), cleared)
            .await
            .expect("the acknowledged shrink clears the leader to commit alone");
    }

    /// `T_alone` is continuous unreachability: a peer that keeps reconnecting
    /// restarts the count each time, however long the flapping goes on, and
    /// one that stays gone is acted on once it has been gone that long.
    #[tokio::test]
    async fn a_lone_rf2_leader_commits_alone_only_after_a_continuous_stretch_out_of_reach() {
        let fx = build("l");
        *fx.follower_factory.alone_after.lock() = Duration::from_millis(900);
        let handle = lone_rf2_leader(&fx).await;
        fx.transport.set_script("f", PeerScript::Unreachable);
        // Gone for 500 ms, back for a moment, again and again: 3 s in all.
        for _ in 0..6 {
            fx.manager.on_peer_disconnected("f");
            for _ in 0..5 {
                fx.manager.check_alone_rules().await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            fx.manager.on_peer_connected("f");
        }
        assert!(
            !handle.alone_cleared(),
            "a flap shorter than T_alone moves nobody"
        );
        fx.manager.on_peer_disconnected("f");
        tokio::time::sleep(Duration::from_millis(1000)).await;
        fx.manager.check_alone_rules().await;
        assert!(
            handle.alone_cleared(),
            "out of reach for longer than T_alone, the leader commits alone"
        );
    }

    /// A heartbeat alone is enough to keep the clock at zero: the connection
    /// reported down but the peer heard from is reachable.
    #[tokio::test]
    async fn a_heartbeat_resets_the_unreachable_clock_like_a_reconnect() {
        let fx = build("l");
        *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
        let handle = lone_rf2_leader(&fx).await;
        fx.transport.set_script("f", PeerScript::Unreachable);
        fx.manager.on_peer_disconnected("f");
        for _ in 0..15 {
            fx.manager.note_peer_signal("f");
            fx.manager.check_alone_rules().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!handle.alone_cleared(), "heartbeats keep the peer in reach");
        tokio::time::sleep(Duration::from_millis(2300)).await;
        fx.manager.check_alone_rules().await;
        assert!(handle.alone_cleared(), "silence for T_alone clears it");
    }

    /// A killed peer leaves its connection standing and its heartbeat quiet:
    /// unprobed and unanswering for `T_alone` past the stale window, it is out
    /// of the way.
    #[tokio::test]
    async fn a_peer_whose_connection_stands_but_is_silent_and_deaf_is_out_of_the_way() {
        let fx = build("l");
        *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
        let handle = lone_rf2_leader(&fx).await;
        fx.transport.set_script("f", PeerScript::Unreachable);
        let started = Instant::now();
        let mut cleared_at = None;
        while started.elapsed() < Duration::from_secs(5) {
            fx.manager.check_alone_rules().await;
            if handle.alone_cleared() {
                cleared_at = Some(started.elapsed());
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let cleared_at = cleared_at.expect("a silent, deaf peer is out of the way");
        assert!(
            cleared_at >= HEARTBEAT_STALE,
            "cleared after {cleared_at:?}, before its heartbeat was even stale"
        );
    }

    /// A heartbeat lost on a live connection is not a dead peer: the probe over
    /// the query channel is answered, which keeps the peer in reach for as
    /// long as it answers.
    #[tokio::test]
    async fn a_peer_with_a_lost_heartbeat_that_answers_its_probe_stays_in_reach() {
        let fx = build("l");
        *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
        let handle = lone_rf2_leader(&fx).await;
        fx.transport.set_script("f", leo_reply(0, 0, 3, 3, false));
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            fx.manager.check_alone_rules().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !handle.alone_cleared(),
            "a peer that answers its probes is not out of the way"
        );
    }

    /// A write admitted while the follower was in the in-sync set waits on
    /// both replicas; when the follower drops out under it, the shrink does
    /// not complete it: it is refused as `NotEnoughReplicas`, and was never
    /// acknowledged.
    #[tokio::test]
    async fn an_acks_all_write_in_flight_across_the_shrink_is_refused_not_acknowledged() {
        let fx = build("l");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.manager.apply_assignment(row).await;
        let handle = fx.leader_factory.handles.lock()[0].clone();
        fx.manager.on_peer_connected("f");
        assert_eq!(
            fx.manager
                .preflight("org", "orders", 0, Acks::All)
                .expect("admitted with both replicas in sync"),
            3
        );
        *handle.acked_override.lock() = Some(1);
        *handle.ack_hold.lock() = Duration::from_secs(5);
        let shrinker = {
            let handle = Arc::clone(&handle);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(300)).await;
                handle.set_isr(vec!["l".to_string()]);
                handle.set_alone_cleared(false);
            })
        };
        let manager = Arc::clone(&fx.manager);
        let outcome = tokio::task::spawn_blocking(move || {
            manager.await_acks("org", "orders", 0, 1, Acks::All, Duration::from_secs(2))
        })
        .await
        .expect("join");
        shrinker.await.expect("shrinker");
        assert!(
            matches!(
                outcome,
                Err(ReplError::NotEnoughReplicas { required: 2, .. })
            ),
            "the shrink must not acknowledge the write, got {outcome:?}"
        );
        // And what comes after the shrink is refused up front.
        assert!(matches!(
            fx.manager.preflight("org", "orders", 0, Acks::All),
            Err(ReplError::NotEnoughReplicas { required: 2, .. })
        ));
        // acks=leader keeps its contract: acknowledged on append.
        assert!(fx
            .manager
            .preflight("org", "orders", 0, Acks::Leader)
            .is_ok());
    }

    /// The follower's side of the notice: it drops its claim of being caught
    /// up with the leader's term and says so, so it cannot stand on it.
    #[tokio::test]
    async fn an_isr_shrink_notice_makes_the_follower_drop_its_caught_up_claim() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let notice = |epoch: u32, generation: u64| ReplLeoQuery {
            instance_id: row.instance_id.clone(),
            org_id: row.org_id.clone(),
            topic: row.topic.clone(),
            partition: row.partition,
            known_epoch: epoch,
            candidate_epoch: None,
            isr_shrink_epoch: Some(epoch),
            isr_shrink_generation: generation,
            isr_shrink_seq: 1,
            leaving_epoch: None,
        };
        // Not from a replica of the partition, or for another epoch or
        // incarnation of the topic: no acknowledgement, the claim stands.
        let stranger = leo_roundtrip_from(
            Arc::clone(&fx.manager),
            "z",
            notice(3, row.topic_generation),
        )
        .await;
        assert!(!stranger.isr_shrink_acked);
        let wrong_generation = leo_roundtrip_from(
            Arc::clone(&fx.manager),
            "l",
            notice(3, row.topic_generation + 1),
        )
        .await;
        assert!(!wrong_generation.isr_shrink_acked);
        let stale = leo_roundtrip_from(
            Arc::clone(&fx.manager),
            "l",
            notice(2, row.topic_generation),
        )
        .await;
        assert!(!stale.isr_shrink_acked);
        assert_eq!(fx.follower_factory.revoked.load(Ordering::SeqCst), 0);
        assert!(fx.follower_factory.caught_up.load(Ordering::SeqCst));

        let reply = leo_roundtrip_from(
            Arc::clone(&fx.manager),
            "l",
            notice(3, row.topic_generation),
        )
        .await;
        assert!(reply.isr_shrink_acked);
        assert_eq!(fx.follower_factory.revoked.load(Ordering::SeqCst), 1);
        // Without the claim the follower stands only when every replica
        // answers, and the leader does not: it does not stand alone.
        fx.transport.set_script("l", PeerScript::Unreachable);
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_ne!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 },
            "a follower that dropped its claim must not stand alone"
        );
    }

    fn leaving_notice(row: &PartitionAssignment, epoch: u32) -> ReplLeoQuery {
        ReplLeoQuery {
            isr_shrink_epoch: None,
            isr_shrink_seq: 0,
            leaving_epoch: Some(epoch),
            ..shrink_notice(row, epoch, 0)
        }
    }

    /// The leader takes a stopping follower out only when the notice comes from
    /// a replica of the partition, for the term and incarnation it leads, at
    /// RF 2, while it serves; every other notice is refused and removes nothing.
    #[tokio::test]
    async fn a_leaving_notice_is_accepted_only_where_the_leader_can_rely_on_it() {
        let leavings = |fx: &Fixture| -> usize {
            fx.leader_factory
                .handles
                .lock()
                .iter()
                .map(|h| h.leavings.lock().len())
                .sum()
        };
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);

        let fx = build("l");
        // No entry for the partition.
        let none = leo_roundtrip_from(Arc::clone(&fx.manager), "f", leaving_notice(&row, 3)).await;
        assert!(!none.isr_shrink_acked, "no entry");

        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let ask = |sender: &'static str, notice: ReplLeoQuery| {
            let manager = Arc::clone(&fx.manager);
            async move {
                leo_roundtrip_from(manager, sender, notice)
                    .await
                    .isr_shrink_acked
            }
        };
        assert!(!ask("z", leaving_notice(&row, 3)).await, "not a replica");
        assert!(!ask("f", leaving_notice(&row, 2)).await, "another epoch");
        let mut other_generation = leaving_notice(&row, 3);
        other_generation.isr_shrink_generation += 1;
        assert!(!ask("f", other_generation).await, "another incarnation");
        assert_eq!(leavings(&fx), 0, "nothing was removed by a refused notice");
        assert!(ask("f", leaving_notice(&row, 3)).await);
        assert_eq!(leavings(&fx), 1);

        // A leader that is shutting down does not act on it.
        fx.manager.shutdown();
        assert!(!ask("f", leaving_notice(&row, 3)).await, "shutting down");
        assert_eq!(leavings(&fx), 1);

        // RF 3: the other follower still holds the commit, nothing is granted.
        let fx3 = build("l");
        let row3 = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f", "g"],
            &["l", "f", "g"],
            3,
        );
        fx3.assignments.seed(row3.clone());
        fx3.manager.apply_assignment(row3.clone()).await;
        let rf3 = leo_roundtrip_from(Arc::clone(&fx3.manager), "f", leaving_notice(&row3, 3)).await;
        assert!(!rf3.isr_shrink_acked, "RF 3");
        assert_eq!(leavings(&fx3), 0);
    }

    /// The state a node is in while it announces that it is leaving: the token
    /// cancelled, the entries and their handles still in place, the router still
    /// handing it streams. A leader that dials it again is refused, so the node
    /// is not put back in the in-sync set it was just taken out of.
    #[tokio::test]
    async fn a_hello_after_the_node_announced_it_is_leaving_is_refused() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        fx.transport.set_script("l", PeerScript::Unreachable);
        assert_eq!(
            fx.manager
                .announce_leaving(Duration::from_millis(300))
                .await,
            0
        );
        assert!(fx.manager.shutdown_token().is_cancelled());

        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&row)).await;
        assert!(!ack.accepted, "a stopping node accepted a stream");
        assert_eq!(ack.reject, Some(ReplReject::UnknownInstance));
    }

    /// A node whose own entry is not a plain follower of the row (it promised a
    /// newer term than the row's) says nothing to the leader named there: what it
    /// did may not be what the row shows.
    #[tokio::test]
    async fn a_node_that_promised_a_newer_term_does_not_announce_to_the_row_leader() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0);
        fx.manager.registry.get_mut(&key).unwrap().promised_epoch = 9;
        fx.transport.set_script("l", leo_reply(0, 0, 3, 3, true));
        assert_eq!(
            fx.manager
                .announce_leaving(Duration::from_millis(300))
                .await,
            0
        );
        assert_eq!(fx.transport.query_dials("l"), 0, "a notice was sent");
    }

    /// A leader that has not applied its row yet answers with an epoch below the
    /// notice's, and is asked again; any other refusal (an older build, another
    /// term) ends the asking, so a stop does not wait out the budget for nothing.
    #[tokio::test]
    async fn a_leaving_notice_is_asked_again_only_while_the_leader_is_behind() {
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        let outcome = |leader_epoch: u32| {
            let row = row.clone();
            async move {
                let fx = build("f");
                fx.assignments.seed(row.clone());
                fx.manager.apply_assignment(row).await;
                fx.transport
                    .set_script("l", leo_reply(0, 0, leader_epoch, leader_epoch, true));
                let started = Instant::now();
                let acked = fx
                    .manager
                    .announce_leaving(Duration::from_millis(2500))
                    .await;
                (acked, started.elapsed())
            }
        };
        let (acked, behind) = outcome(2).await;
        assert_eq!(acked, 0);
        assert!(
            behind >= Duration::from_millis(2400),
            "gave up after {behind:?}"
        );
        // At the notice's own epoch: a few more tries, not the whole budget.
        let (acked, same) = outcome(3).await;
        assert_eq!(acked, 0);
        assert!(
            same >= Duration::from_millis(500) && same < Duration::from_millis(1500),
            "asked for {same:?}"
        );
        let (acked, ahead) = outcome(4).await;
        assert_eq!(acked, 0);
        assert!(
            ahead < Duration::from_millis(400),
            "kept asking for {ahead:?}"
        );
    }

    /// A manager that was told to stop neither stands in an election nor
    /// votes in one: it answers a candidate with no promise.
    #[tokio::test]
    async fn a_cancelled_manager_neither_stands_nor_votes() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        fx.manager.shutdown();

        let vote = leo_roundtrip_from(
            Arc::clone(&fx.manager),
            "l",
            ReplLeoQuery {
                candidate_epoch: Some(4),
                isr_shrink_epoch: None,
                ..shrink_notice(&row, 3, 0)
            },
        )
        .await;
        assert_eq!(vote.promised_epoch, None, "a cancelled manager promised");

        fx.transport.set_script("l", PeerScript::Unreachable);
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(
            !matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Leader { .. }
            ),
            "a cancelled manager stood and won"
        );
    }

    fn shrink_notice(row: &PartitionAssignment, epoch: u32, seq: u64) -> ReplLeoQuery {
        ReplLeoQuery {
            instance_id: row.instance_id.clone(),
            org_id: row.org_id.clone(),
            topic: row.topic.clone(),
            partition: row.partition,
            known_epoch: epoch,
            candidate_epoch: None,
            isr_shrink_epoch: Some(epoch),
            isr_shrink_generation: row.topic_generation,
            isr_shrink_seq: seq,
            leaving_epoch: None,
        }
    }

    /// A node that cannot stand on the partition at all - it holds no entry for
    /// it, or its manager no longer serves - acknowledges the notice: there is
    /// no claim to drop, and without the answer the leader would wait on a peer
    /// that never can.
    #[tokio::test]
    async fn a_shrink_notice_is_acknowledged_by_a_node_that_holds_no_claim_to_drop() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        let unknown =
            leo_roundtrip_from(Arc::clone(&fx.manager), "l", shrink_notice(&row, 3, 1)).await;
        assert!(unknown.isr_shrink_acked, "no entry for the partition");
        assert_eq!(fx.follower_factory.revoked.load(Ordering::SeqCst), 0);

        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        fx.manager.shutdown();
        let shut_down =
            leo_roundtrip_from(Arc::clone(&fx.manager), "l", shrink_notice(&row, 3, 1)).await;
        assert!(shut_down.isr_shrink_acked, "a manager that serves nothing");
        assert!(!shut_down.log_known);
    }

    /// A node running an election for the partition, or that promised a newer
    /// term than the leader's, does not acknowledge: its candidacy may have
    /// read its claim already, and the leader committing alone on the answer
    /// would be outrun by it.
    #[tokio::test]
    async fn a_shrink_notice_is_refused_while_the_node_stands_or_has_promised_a_newer_term() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0);
        let ask = || async {
            leo_roundtrip_from(Arc::clone(&fx.manager), "l", shrink_notice(&row, 3, 1))
                .await
                .isr_shrink_acked
        };

        fx.manager.elections.insert(key.clone());
        assert!(!ask().await, "an election is running");
        fx.manager.elections.remove(&key);
        assert_eq!(fx.follower_factory.revoked.load(Ordering::SeqCst), 0);

        fx.manager.registry.get_mut(&key).unwrap().promised_epoch = 9;
        assert!(!ask().await, "a newer term was promised");
        fx.manager.registry.get_mut(&key).unwrap().promised_epoch = 0;
        assert_eq!(fx.follower_factory.revoked.load(Ordering::SeqCst), 0);

        assert!(ask().await);
        assert_eq!(fx.follower_factory.revoked.load(Ordering::SeqCst), 1);
    }

    /// The claim is read at the start of a round and again before the node
    /// proposes: a shrink acknowledged while the queries were out takes it
    /// away, and the leader may commit alone from then on.
    #[tokio::test]
    async fn a_claim_taken_away_while_the_queries_are_out_keeps_the_node_from_standing() {
        for revoked_meanwhile in [false, true] {
            let fx = build("f");
            *fx.follower_factory.alone_after.lock() = Duration::from_millis(10);
            let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
            fx.assignments.seed(row.clone());
            fx.manager.apply_assignment(row.clone()).await;
            fx.transport.set_script("l", PeerScript::Hang);
            tokio::time::sleep(Duration::from_millis(30)).await;
            let election = {
                let manager = Arc::clone(&fx.manager);
                tokio::spawn(async move {
                    manager
                        .run_election(("org".to_string(), "orders".to_string(), 0))
                        .await
                })
            };
            if revoked_meanwhile {
                tokio::time::sleep(Duration::from_millis(20)).await;
                fx.follower_factory.caught_up.store(false, Ordering::SeqCst);
            }
            election.await.expect("election task");
            assert_eq!(
                matches!(
                    fx.manager.role("org", "orders", 0),
                    PartitionRole::Leader { .. }
                ),
                !revoked_meanwhile,
                "revoked meanwhile: {revoked_meanwhile}"
            );
        }
    }

    fn acknowledging_reply() -> ReplLeoReply {
        ReplLeoReply {
            isr_shrink_acked: true,
            ..a_live_leader_reply(3)
        }
    }

    /// The acknowledgement of one shrink does not clear a later one: a follower
    /// that came back and a shrink after it holds a claim again, and only the
    /// answer to the notice of the shrink that stands clears the leader.
    #[tokio::test]
    async fn a_stale_acknowledgement_does_not_clear_a_later_shrink() {
        let fx = build("l");
        let handle = lone_rf2_leader(&fx).await;
        fx.transport.set_script(
            "f",
            PeerScript::Slow(Duration::from_millis(500), acknowledging_reply()),
        );
        // Shrink 1: its notice goes out.
        fx.manager.check_alone_rules().await;
        // The follower recovers and drops out again while the answer is on its way.
        tokio::time::sleep(Duration::from_millis(150)).await;
        handle.set_isr(vec!["l".to_string(), "f".to_string()]);
        handle.set_isr(vec!["l".to_string()]);
        handle.set_alone_cleared(false);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(
            !handle.alone_cleared(),
            "the answer to the first shrink must not clear the second"
        );
        // The next notice names the shrink that stands, and its answer clears.
        let cleared = async {
            while !handle.alone_cleared() {
                fx.manager.check_alone_rules().await;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), cleared)
            .await
            .expect("the notice of the standing shrink is answered");
    }

    fn not_served_reply() -> ReplLeoReply {
        ReplLeoReply {
            leo: 0,
            hw: 0,
            leader_epoch: 0,
            in_isr: false,
            log_epoch: None,
            leading: false,
            ineligible: true,
            committed: None,
            leader_alive: false,
            promised_epoch: None,
            promises: true,
            bus_features: 0,
            instance_unhosted: true,
            log_known: false,
            isr_shrink_acked: false,
        }
    }

    /// A peer the mesh vouches for whose bus answers every probe "not served
    /// here" is no sign of life: the leader commits alone once that has gone on
    /// for `T_alone`. One that answers with a real log, whatever the mesh says,
    /// stays in reach.
    #[tokio::test]
    async fn a_peer_that_answers_probes_not_served_is_out_of_the_way_though_the_mesh_vouches() {
        for (script, expect_cleared) in [
            (PeerScript::Reply(not_served_reply()), true),
            (leo_reply(0, 0, 3, 3, false), false),
        ] {
            let fx = build("l");
            *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
            let handle = lone_rf2_leader(&fx).await;
            fx.transport.set_script("f", script);
            let started = Instant::now();
            let mut cleared_at = None;
            while started.elapsed() < Duration::from_secs(4) {
                fx.manager.note_peer_signal("f");
                fx.manager.check_alone_rules().await;
                if handle.alone_cleared() {
                    cleared_at = Some(started.elapsed());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(cleared_at.is_some(), expect_cleared, "{cleared_at:?}");
            if let Some(at) = cleared_at {
                assert!(at >= Duration::from_millis(700), "cleared after {at:?}");
            }
        }
    }

    /// A node that stops being a replica forgets what it had earned for the
    /// partition, so a replica added back at the same epoch starts unproven.
    #[tokio::test]
    async fn a_node_removed_from_the_replica_set_forgets_its_caught_up_flag() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let removed = assignment("org", "orders", 0, "l", &["l", "x"], &["l", "x"], 3);
        fx.manager.apply_assignment(removed).await;
        assert!(fx
            .follower_factory
            .events
            .lock()
            .iter()
            .any(|e| e == "forget"));
    }

    /// Refusals are evidence only while they are an unbroken, renewed run on
    /// the connection they were seen on: a stale run, an answer that says the
    /// bus serves, and a mesh connect or disconnect each end it.
    #[tokio::test]
    async fn a_run_of_refusals_counts_only_while_it_is_unbroken_and_renewed() {
        let fx = build("l");
        *fx.follower_factory.alone_after.lock() = Duration::from_millis(100);
        let _handle = lone_rf2_leader(&fx).await;
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0);
        fx.manager.on_peer_connected("f");
        fx.manager.note_peer_signal("f");
        let long_ago = Instant::now() - Duration::from_secs(60);
        let seed = |confirmed: Instant| {
            fx.manager.refusals.insert(
                key.clone(),
                Refusal {
                    peer: "f".to_string(),
                    peer_leads: false,
                    since: long_ago,
                    confirmed,
                },
            );
        };
        let out_of_the_way = || fx.manager.peer_out_of_the_way("f", Some((&key, false)));

        seed(Instant::now());
        assert!(out_of_the_way(), "a renewed run of refusals counts");

        seed(Instant::now() - REFUSAL_FRESH - Duration::from_millis(100));
        assert!(!out_of_the_way(), "a run nobody renews is over");

        seed(Instant::now());
        let served = ReplLeoReply {
            instance_unhosted: false,
            log_known: true,
            ..not_served_reply()
        };
        fx.manager.note_probe_answer("f", &key, &served, None);
        assert!(!out_of_the_way(), "a served answer ends the run");

        seed(Instant::now());
        fx.manager.on_peer_connected("f");
        assert!(!out_of_the_way(), "a mesh connect ends the run");

        seed(Instant::now());
        fx.manager.on_peer_disconnected("f");
        assert!(
            fx.manager.refusals.is_empty(),
            "a mesh disconnect ends the run"
        );

        // The first refusal after a lapse starts a new run rather than
        // inheriting the old start.
        seed(Instant::now() - REFUSAL_FRESH - Duration::from_millis(100));
        fx.manager
            .note_probe_answer("f", &key, &not_served_reply(), None);
        let run = fx.manager.refusals.get(&key).unwrap();
        assert!(run.since.elapsed() < Duration::from_secs(1));
    }

    /// The follower's side: a leader whose process heartbeats on the mesh but
    /// whose bus does not serve the partition (or serves it as no leader of
    /// this term) is no longer deferred to once that has gone on for `T_alone`;
    /// a leader that answers as the leader of this term is deferred to for as
    /// long as it does.
    #[tokio::test]
    async fn a_follower_stops_deferring_to_a_leader_whose_bus_does_not_lead_the_partition() {
        for (script, defers) in [
            (PeerScript::Reply(not_served_reply()), false),
            (PeerScript::Reply(a_live_leader_reply(2)), false),
            (PeerScript::Reply(a_live_leader_reply(3)), true),
        ] {
            let fx = build("f");
            *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
            let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
            fx.assignments.seed(row.clone());
            fx.manager.apply_assignment(row.clone()).await;
            fx.manager.on_peer_connected("l");
            fx.transport.set_script("l", script);
            assert!(fx.manager.leader_may_still_be_there(&row));
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(2500) {
                fx.manager.note_peer_signal("l");
                fx.manager.check_alone_rules().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(fx.manager.leader_may_still_be_there(&row), defers);
        }
    }

    /// At RF 2 a follower stands alone over a silent leader only once the
    /// leader has been out of reach of the whole mesh for `T_alone`; a leader
    /// the mesh still reaches keeps the partition however long its stream has
    /// been down.
    #[tokio::test]
    async fn an_rf2_follower_stands_alone_only_after_t_alone_of_unreachability() {
        let fx = build("f");
        *fx.follower_factory.alone_after.lock() = Duration::from_millis(900);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.manager.on_peer_connected("l");
        let role = || fx.manager.role("org", "orders", 0);
        let led = || matches!(role(), PartitionRole::Leader { .. });
        // Reachable: never, however long.
        for _ in 0..4 {
            tokio::time::sleep(PAST_THE_LEASE).await;
            fx.manager.note_peer_signal("l");
            fx.manager.check_leases().await;
            fx.manager.settle_elections().await;
        }
        assert!(!led(), "a leader the mesh reaches is not stood over");
        // Gone, back, gone: each return restarts the count.
        for _ in 0..3 {
            fx.manager.on_peer_disconnected("l");
            tokio::time::sleep(Duration::from_millis(500)).await;
            fx.manager.check_leases().await;
            fx.manager.settle_elections().await;
            fx.manager.on_peer_connected("l");
        }
        assert!(!led(), "a flap shorter than T_alone moves nobody");
        fx.manager.on_peer_disconnected("l");
        tokio::time::sleep(Duration::from_millis(1000)).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(led(), "out of reach for T_alone, the follower stands");
    }

    /// A leader that restarted opens bus connections at once while its mesh
    /// session stays silent (no heartbeat, the old session unreported). Each
    /// accepted bus connection is a sign of life: the follower must not stand
    /// over it, however long the mesh has been silent; without them it does
    /// (the control).
    #[tokio::test]
    async fn a_follower_does_not_stand_while_the_leaders_process_keeps_opening_bus_connections() {
        for (bus_connections, stands) in [(true, false), (false, true)] {
            let fx = build("f");
            *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
            let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
            fx.assignments.seed(row.clone());
            fx.manager.apply_assignment(row).await;
            fx.manager.on_peer_connected("l");
            // The mesh session is up on paper and has been silent for 7 s.
            fx.manager.peers.get_mut("l").unwrap().last_signal =
                Some(Instant::now() - Duration::from_secs(7));
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(2500) {
                if bus_connections {
                    fx.manager
                        .on_mesh_event(&IrohMeshEvent::BusConnectionAccepted {
                            node_id: "l".to_string(),
                        });
                }
                fx.manager.check_leases().await;
                fx.manager.settle_elections().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(
                matches!(
                    fx.manager.role("org", "orders", 0),
                    PartitionRole::Leader { .. }
                ),
                stands,
                "bus connections from the leader: {bus_connections}"
            );
        }
    }

    /// The leader's side of the same restart: an RF=2 leader waiting for its
    /// follower does not commit alone while the follower's process keeps
    /// opening bus connections, though its mesh session is silent; without
    /// them it does (the control).
    #[tokio::test]
    async fn a_leader_does_not_commit_alone_while_its_follower_keeps_opening_bus_connections() {
        for (bus_connections, commits_alone) in [(true, false), (false, true)] {
            let fx = build("l");
            *fx.follower_factory.alone_after.lock() = Duration::from_millis(700);
            let handle = lone_rf2_leader(&fx).await;
            fx.manager.on_peer_connected("f");
            fx.manager.peers.get_mut("f").unwrap().last_signal =
                Some(Instant::now() - Duration::from_secs(7));
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(2500) {
                if bus_connections {
                    fx.manager
                        .on_mesh_event(&IrohMeshEvent::BusConnectionAccepted {
                            node_id: "f".to_string(),
                        });
                }
                fx.manager.check_alone_rules().await;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(
                handle.alone_cleared(),
                commits_alone,
                "bus connections from the follower: {bus_connections}"
            );
        }
    }

    fn a_live_leader_reply(epoch: u32) -> ReplLeoReply {
        ReplLeoReply {
            leo: 0,
            hw: 0,
            leader_epoch: epoch,
            in_isr: true,
            log_epoch: Some(epoch),
            leading: true,
            ineligible: true,
            committed: None,
            leader_alive: false,
            promised_epoch: None,
            promises: true,
            instance_unhosted: false,
            log_known: true,
            isr_shrink_acked: false,
            bus_features: 0,
        }
    }

    /// The leader is alive but its connection takes longer to dial than the
    /// first `LeoQuery` budget: the follower waits for the second, longer
    /// round and defers, instead of taking over alone (RF=2).
    #[tokio::test]
    async fn a_live_leader_behind_a_slow_link_is_not_deposed() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_secs(3);
        fx.transport.set_script(
            "l",
            PeerScript::Slow(Duration::from_millis(1_500), a_live_leader_reply(3)),
        );
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { epoch: 3, .. }
            ),
            "{:?}",
            fx.manager.role("org", "orders", 0)
        );
    }

    /// The second round does not save a leader that is really gone.
    #[tokio::test]
    async fn a_leader_that_stays_silent_through_the_second_round_is_replaced() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_millis(300);
        fx.transport.set_script("l", PeerScript::Hang);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// A follower that has just restarted, whose link to a live leader is not
    /// up yet: its `LeoQuery` gets no answer and its lease runs out. It keeps
    /// asking instead of standing over a leader it has simply not reached.
    #[tokio::test]
    async fn a_restarted_rf2_follower_that_never_heard_its_leader_does_not_stand() {
        let fx = build("f");
        *fx.follower_factory.restart_grace.lock() = Duration::from_secs(60);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        for _ in 0..3 {
            tokio::time::sleep(PAST_THE_LEASE).await;
            fx.manager.check_leases().await;
            fx.manager.settle_elections().await;
        }
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { epoch: 3, .. }
            ),
            "{:?}",
            fx.manager.role("org", "orders", 0)
        );
        assert!(
            fx.assignments
                .stored(&key)
                .is_some_and(|a| a.leader_epoch == 3),
            "nothing was proposed over the leader"
        );
    }

    /// The grace ends: a leader that stays silent is replaced after all. The
    /// grace is shortened between the two checks, so nothing here races the
    /// clock.
    #[tokio::test]
    async fn a_restarted_rf2_follower_stands_once_the_grace_has_run_out() {
        let fx = build("f");
        *fx.follower_factory.restart_grace.lock() = Duration::from_secs(60);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { .. }
        ));
        *fx.follower_factory.restart_grace.lock() = Duration::ZERO;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    #[test]
    fn the_restart_grace_runs_to_twice_its_length_only_with_evidence_of_a_live_leader() {
        let grace = Duration::from_secs(60);
        let s = Duration::from_secs;
        assert!(restart_grace_open(s(59), grace, false));
        assert!(!restart_grace_open(s(60), grace, false));
        assert!(restart_grace_open(s(119), grace, true));
        assert!(!restart_grace_open(s(120), grace, true));
        assert!(!restart_grace_open(s(1), Duration::ZERO, true));
    }

    /// What counts as evidence: the mesh reporting the leader connected, or
    /// the leader answering as leader a moment ago; nothing else.
    #[tokio::test]
    async fn the_mesh_or_a_leading_reply_is_evidence_that_the_leader_lives() {
        let fx = build("f");
        assert!(!fx.manager.leader_alive_evidence("l"));
        fx.manager.on_peer_connected("l");
        assert!(fx.manager.leader_alive_evidence("l"));
        // A connected flag with nothing heard for longer than the mesh's own
        // freshness window is a peer that stopped answering.
        fx.manager.peers.get_mut("l").unwrap().last_signal =
            Instant::now().checked_sub(Duration::from_secs(20));
        assert!(!fx.manager.leader_alive_evidence("l"));
        fx.manager.on_peer_disconnected("l");
        fx.manager.peers.get_mut("l").unwrap().last_signal = None;
        assert!(!fx.manager.leader_alive_evidence("l"));
        fx.transport
            .set_script("l", PeerScript::Reply(a_live_leader_reply(3)));
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        fx.manager
            .run_election(("org".into(), "orders".into(), 0))
            .await;
        assert!(fx.manager.leader_alive_evidence("l"));
    }

    /// An accepted leader `Hello` is the proof a restarted node waits for.
    #[tokio::test]
    async fn an_accepted_hello_marks_the_leader_as_heard() {
        let fx = build("f");
        let a = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(!fx.manager.leader_heard(&key));
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        assert!(fx.manager.leader_heard(&key));
    }

    /// The leader's `Hello` is accepted through the real accept path while the
    /// pre-vote's wait for its answer is still running: the candidacy ends
    /// there, however silent the dial was.
    #[tokio::test]
    async fn a_hello_accepted_while_the_probe_runs_ends_the_candidacy() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_secs(3);
        fx.transport.set_script("l", PeerScript::Hang);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        tokio::time::sleep(PAST_THE_LEASE).await;
        let manager = fx.manager.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let ack = hello_roundtrip(manager, hello_from(&row)).await;
            assert!(ack.accepted, "{:?}", ack.reject);
        });
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { epoch: 3, .. }
            ),
            "{:?}",
            fx.manager.role("org", "orders", 0)
        );
        assert!(fx
            .assignments
            .stored(&key)
            .is_some_and(|a| a.leader_epoch == 3));
    }

    /// A leader that restarts in a loop is heard and gone again within the
    /// wait: a `Hello` whose stream is no longer live holds nothing off, or
    /// the failover would wait on it for good.
    #[tokio::test]
    async fn a_leader_whose_stream_already_ended_does_not_hold_off_the_failover() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_secs(1);
        fx.transport.set_script("l", PeerScript::Hang);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        let manager = fx.manager.clone();
        let factory = fx.follower_factory.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let ack = hello_roundtrip(manager, hello_from(&row)).await;
            assert!(ack.accepted, "{:?}", ack.reject);
            factory
                .handles
                .lock()
                .last()
                .unwrap()
                .lease_expired
                .store(true, Ordering::SeqCst);
        });
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// A leader whose stream is live when the vote begins stops it before
    /// any promise is made: the reservation is judged with the live stream,
    /// under the same guard.
    #[tokio::test]
    async fn a_live_leader_stream_stops_the_vote_before_it_promises() {
        let fx = build("f");
        fx.transport.set_script("l", PeerScript::Hang);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let ack = hello_roundtrip(fx.manager.clone(), hello_from(&row)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        let promised = fx.manager.registry.get(&key).unwrap().promised_epoch;
        assert!(fx.manager.canvass(&key, true).await.is_none());
        assert_eq!(
            fx.manager.registry.get(&key).unwrap().promised_epoch,
            promised,
            "the vote promised its term to itself over a live leader"
        );
    }

    /// One partition's election waiting on a silent peer must not keep the
    /// tick from starting another's: it falls due while the first still waits.
    #[tokio::test]
    async fn an_election_waiting_on_a_silent_peer_does_not_hold_back_another_partitions() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_millis(1500);
        *fx.follower_factory.stagger.lock() = Duration::from_millis(100);
        fx.transport.set_script("l1", PeerScript::Hang);
        fx.transport.set_script("l2", PeerScript::Hang);
        let first = assignment("org", "orders", 0, "l1", &["l1", "f"], &["l1", "f"], 3);
        fx.assignments.seed(first.clone());
        fx.manager.apply_assignment(first).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        let started = Instant::now();
        let mut second_applied = false;
        while fx.transport.dials("l2") == 0 {
            assert!(
                started.elapsed() < Duration::from_millis(1200),
                "the second partition's election never started behind the first"
            );
            if !second_applied && started.elapsed() >= Duration::from_millis(100) {
                let second = assignment("org", "orders", 1, "l2", &["l2", "f"], &["l2", "f"], 3);
                fx.assignments.seed(second.clone());
                fx.manager.apply_assignment(second).await;
                second_applied = true;
            }
            fx.manager.check_leases().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { .. }
            ),
            "the first election was meant to still be waiting"
        );
        while started.elapsed() < Duration::from_secs(8) {
            fx.manager.check_leases().await;
            if matches!(
                (
                    fx.manager.role("org", "orders", 0),
                    fx.manager.role("org", "orders", 1)
                ),
                (PartitionRole::Leader { .. }, PartitionRole::Leader { .. })
            ) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("both partitions were not taken over");
    }

    /// The partitions of one dead leader ask its node through one dial at a
    /// time, not one dial each.
    #[tokio::test]
    async fn partitions_of_one_dead_leader_share_a_dial_to_it() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_secs(1);
        fx.transport.set_dial_delay(Duration::from_millis(100));
        fx.transport.set_script("l", PeerScript::Unreachable);
        for p in 0..8u32 {
            let row = assignment("org", "orders", p, "l", &["l", "f"], &["l", "f"], 3);
            fx.assignments.seed(row.clone());
            fx.manager.apply_assignment(row).await;
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        for p in 0..8u32 {
            assert_eq!(
                fx.manager.role("org", "orders", p),
                PartitionRole::Leader { epoch: 64 },
                "partition {p}"
            );
        }
        // Eight partitions asking a dozen times each in the probe's second:
        // one dial per round, the count depending on how fast the rounds run
        // (11 to 19 measured), where one dial per query would be near a
        // hundred.
        assert_eq!(
            fx.transport.max_query_dials_at_once(),
            1,
            "partitions dialed the dead peer at the same time"
        );
        assert!(
            fx.transport.query_dials("l") <= 24,
            "{} query dials to one dead peer",
            fx.transport.query_dials("l")
        );
    }

    /// More partitions fall due than elections may run at once: the surplus
    /// waits for a slot, and every partition is still taken over.
    #[tokio::test]
    async fn elections_beyond_the_cap_wait_for_a_slot() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_millis(400);
        fx.transport.set_script("l", PeerScript::Hang);
        let total = MAX_CONCURRENT_ELECTIONS as u32 + 4;
        for p in 0..total {
            let row = assignment("org", "orders", p, "l", &["l", "f"], &["l", "f"], 3);
            fx.assignments.seed(row.clone());
            fx.manager.apply_assignment(row).await;
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(fx.manager.election_slots.available_permits(), 0);
        assert_eq!(fx.manager.elections.len(), total as usize);
        fx.manager.settle_elections().await;
        for p in 0..total {
            assert_eq!(
                fx.manager.role("org", "orders", p),
                PartitionRole::Leader { epoch: 64 },
                "partition {p}"
            );
        }
    }

    /// A peer that refuses at first - it is restarting - and answers a moment
    /// later is waited for: a refusal that comes at once is not silence.
    #[tokio::test]
    async fn a_peer_that_refuses_at_first_and_then_answers_is_not_deposed() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_secs(3);
        fx.transport.set_script("l", PeerScript::Unreachable);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        tokio::time::sleep(PAST_THE_LEASE).await;
        let transport = fx.transport.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            transport.set_script("l", PeerScript::Reply(a_live_leader_reply(3)));
        });
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { epoch: 3, .. }
            ),
            "{:?}",
            fx.manager.role("org", "orders", 0)
        );
        assert!(fx
            .assignments
            .stored(&key)
            .is_some_and(|a| a.leader_epoch == 3));
    }

    /// A node that led and stepped down has not heard the leader that now
    /// holds the partition: the restart grace's proof starts over.
    #[tokio::test]
    async fn stepping_down_clears_what_the_node_heard_of_its_leader() {
        let fx = build("x");
        let a = assignment("org", "orders", 0, "x", &["x", "y"], &["x", "y"], 1);
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.registry.get_mut(&key).unwrap().leader_heard = true;
        fx.leader_factory.handles.lock()[0].note_stale_epoch(2);
        fx.manager.check_stale_leadership().await;
        fx.manager.settle_step_downs().await;
        assert!(!fx.manager.leader_heard(&key));
    }

    /// The dial gate: callers that overlap share one dial and its failure;
    /// one that arrives after it ended dials again.
    #[tokio::test]
    async fn a_dial_gate_shares_one_dial_between_overlapping_callers() {
        let gate = Arc::new(DialGate::<u32>::new());
        let dials = Arc::new(AtomicU32::new(0));
        let call = |fail: bool| {
            let gate = Arc::clone(&gate);
            let dials = Arc::clone(&dials);
            async move {
                gate.dial("p", || async {
                    dials.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    if fail {
                        Err("refused".to_string())
                    } else {
                        Ok(7)
                    }
                })
                .await
            }
        };
        let overlapping = futures::future::join_all((0..8).map(|_| call(true))).await;
        assert!(overlapping.iter().all(|r| r == &Err("refused".to_string())));
        assert_eq!(dials.load(Ordering::SeqCst), 1);
        assert_eq!(call(false).await, Ok(7));
        assert_eq!(
            dials.load(Ordering::SeqCst),
            2,
            "a later caller dials again"
        );
    }

    /// The caller running the dial goes away: one of the others takes it over.
    #[tokio::test]
    async fn a_dial_gate_survives_the_caller_that_ran_the_dial() {
        let gate = Arc::new(DialGate::<u32>::new());
        let runner = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                gate.dial("p", || async {
                    std::future::pending::<Result<u32, String>>().await
                })
                .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        let waiter = {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move { gate.dial("p", || async { Ok(9) }).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        runner.abort();
        assert_eq!(waiter.await.unwrap(), Ok(9));
    }

    /// The second wait is the pre-vote's alone: a vote round has promised its
    /// term already and does not sit out a dead dial.
    #[tokio::test]
    async fn the_vote_round_does_not_wait_for_a_silent_peer_again() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_secs(30);
        fx.transport.set_script("l", PeerScript::Hang);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let started = Instant::now();
        let outcome =
            tokio::time::timeout(Duration::from_secs(5), fx.manager.canvass(&key, true)).await;
        assert!(outcome.is_ok(), "the vote round waited on the silent dial");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// Eight partitions led by a node that dies are all taken over together,
    /// not one after another (each would sit out a silent dial).
    #[tokio::test]
    async fn the_partitions_of_a_dead_leader_are_taken_over_together() {
        let fx = build("f");
        *fx.follower_factory.lone_probe.lock() = Duration::from_millis(500);
        fx.transport.set_script("l", PeerScript::Hang);
        for p in 0..8u32 {
            let row = assignment("org", "orders", p, "l", &["l", "f"], &["l", "f"], 3);
            fx.assignments.seed(row.clone());
            fx.manager.apply_assignment(row).await;
        }
        tokio::time::sleep(PAST_THE_LEASE).await;
        let started = Instant::now();
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        for p in 0..8u32 {
            assert_eq!(
                fx.manager.role("org", "orders", p),
                PartitionRole::Leader { epoch: 64 },
                "partition {p}"
            );
        }
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
    }

    /// A leader this node has heard since it started, then lost, is gone as
    /// far as it can tell: the grace is for a node that never reached it.
    #[tokio::test]
    async fn a_follower_that_heard_its_leader_stands_when_it_goes_silent() {
        let fx = build("f");
        *fx.follower_factory.restart_grace.lock() = Duration::from_secs(60);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.registry.get_mut(&key).unwrap().leader_heard = true;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// A node that came up after the leader went on acknowledging writes has
    /// not seen them, whatever the persisted placement says about it: it
    /// stands only once it has caught up with a leader since it started.
    #[tokio::test]
    async fn a_node_that_has_not_caught_up_since_it_started_does_not_stand() {
        let fx = build("f");
        fx.follower_factory.caught_up.store(false, Ordering::SeqCst);
        fx.transport.set_script("l", PeerScript::Unreachable);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 3, .. }
        ));
        assert!(fx
            .assignments
            .stored(&key)
            .is_some_and(|a| a.leader_epoch == 3));
        assert!(
            fx.manager
                .registry
                .get(&key)
                .unwrap()
                .not_in_sync_logged_at
                .is_some(),
            "the hold-back is said"
        );
        // Caught up with a leader: the same silence now means the leader is gone.
        fx.follower_factory.caught_up.store(true, Ordering::SeqCst);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// Every replica restarting together has no leader to have caught up
    /// with: when the others all answer and none leads, the node stands.
    #[tokio::test]
    async fn a_node_that_has_not_caught_up_stands_when_every_replica_answers() {
        let fx = build("f");
        fx.follower_factory.caught_up.store(false, Ordering::SeqCst);
        fx.transport.set_script(
            "l",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// What a peer whose bus is not up yet (or that predates the flag) says:
    /// zeros that look like an empty log, flagged as no real log.
    fn zeroed_reply() -> ReplLeoReply {
        ReplLeoReply {
            leo: 0,
            hw: 0,
            leader_epoch: 0,
            in_isr: false,
            log_epoch: None,
            leading: false,
            ineligible: true,
            committed: None,
            leader_alive: false,
            promised_epoch: None,
            promises: true,
            bus_features: 0,
            instance_unhosted: true,
            log_known: false,
            isr_shrink_acked: false,
        }
    }

    /// A rolling restart at RF=2: the peer's mesh is up and its bus is not,
    /// so it answers with a zeroed reply. That is no evidence that no live
    /// leader holds more, and the candidate that has not caught up must not
    /// take it for an answer.
    #[tokio::test]
    async fn a_zeroed_reply_does_not_let_a_node_that_has_not_caught_up_stand() {
        let fx = build("f");
        fx.follower_factory.caught_up.store(false, Ordering::SeqCst);
        fx.transport
            .set_script("l", PeerScript::Reply(zeroed_reply()));
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 3, .. }
        ));
    }

    /// A zeroed reply is no answer for the restart grace either.
    #[tokio::test]
    async fn a_zeroed_reply_does_not_end_the_restart_grace() {
        let fx = build("f");
        *fx.follower_factory.restart_grace.lock() = Duration::from_secs(60);
        fx.transport
            .set_script("l", PeerScript::Reply(zeroed_reply()));
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 3, .. }
        ));
    }

    /// From RF 3 a majority of bound logs is what protects acknowledged
    /// records, so one replica that never returns does not block the
    /// partition for ever after a restart of the others.
    #[tokio::test]
    async fn at_rf3_a_node_that_has_not_caught_up_stands_with_a_majority_of_logs() {
        let fx = build("f");
        fx.follower_factory.caught_up.store(false, Ordering::SeqCst);
        fx.transport.set_script(
            "l",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        fx.transport.set_script("g", PeerScript::Unreachable);
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["l".to_string()]);
        }
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f", "g"],
            &["l", "f", "g"],
            3,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { .. }
        ));
    }

    /// A leader row replayed at startup says nothing about what this node
    /// holds: only a promotion it won does.
    #[tokio::test]
    async fn a_stale_leader_row_replayed_at_startup_does_not_mark_the_node_caught_up() {
        let fx = build("f");
        let row = assignment("org", "orders", 0, "f", &["f", "l"], &["f", "l"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        assert_eq!(fx.follower_factory.led_calls.load(Ordering::SeqCst), 0);
    }

    /// The in-sync set the leader last reported is the live one: a leader
    /// that dropped this node from it has acknowledged writes this node lacks.
    #[tokio::test]
    async fn a_node_the_leader_dropped_from_its_in_sync_set_does_not_stand() {
        let fx = build("f");
        fx.transport.set_script("l", PeerScript::Unreachable);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l", "f"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let ack = hello_roundtrip(fx.manager.clone(), hello_from(&row)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        let handle = fx.follower_factory.handles.lock().last().unwrap().clone();
        *handle.leader_isr.lock() = Some(vec!["l".to_string()]);
        handle.lease_expired.store(true, Ordering::SeqCst);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 3, .. }
        ));
        *handle.leader_isr.lock() = Some(vec!["l".to_string(), "f".to_string()]);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// The persisted row names the in-sync set as it was when the leader was
    /// placed. A replica that was away then stays out of it however long it
    /// has been caught up since, and would never stand when that leader dies
    /// (the survivor of the third e2e restart, which stood for nothing). The
    /// leader's own report of its in-sync set is the live one.
    #[tokio::test]
    async fn a_replica_the_row_leaves_out_stands_when_the_leader_reported_it_in_sync() {
        let fx = build("f");
        fx.transport.set_script("l", PeerScript::Unreachable);
        let row = assignment("org", "orders", 0, "l", &["l", "f"], &["l"], 3);
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        let ack = hello_roundtrip(fx.manager.clone(), hello_from(&row)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        let handle = fx.follower_factory.handles.lock().last().unwrap().clone();
        handle.lease_expired.store(true, Ordering::SeqCst);
        // The leader never said this node was in sync: the row stands.
        *handle.leader_isr.lock() = Some(vec!["l".to_string()]);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 3, .. }
        ));
        *handle.leader_isr.lock() = Some(vec!["l".to_string(), "f".to_string()]);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );
    }

    /// RF=3 keeps its rules: the same lone survivor, one of three, neither
    /// proposes nor leads.
    #[tokio::test]
    async fn an_rf3_lone_survivor_still_does_not_take_over() {
        let fx = build("f");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f", "g"],
            &["l", "f", "g"],
            3,
        );
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row).await;
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 3, .. }
        ));
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: election::AbandonReason::TooFewReplies { .. }
            })
        ));
    }

    /// `acks=all` follows the live ISR during the wait, not only at its
    /// start: `f2` never acks and drops out of the ISR mid-wait, and the
    /// write every remaining replica holds completes instead of timing out.
    #[tokio::test]
    async fn an_acks_all_wait_follows_an_isr_that_shrinks_mid_wait() {
        let fx = build("l");
        let replicas = ["l", "f1", "f2"];
        fx.manager
            .apply_assignment(assignment("org", "orders", 0, "l", &replicas, &replicas, 1))
            .await;
        let handle = Arc::clone(&fx.leader_factory.handles.lock()[0]);
        // Like the real handle: holds until the wait's own budget runs out.
        *handle.ack_hold.lock() = Duration::from_secs(30);
        *handle.acked_override.lock() = Some(2);

        let manager = fx.manager.clone();
        let waiter = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let outcome =
                manager.await_acks("org", "orders", 0, 1, Acks::All, Duration::from_secs(5));
            (outcome, started.elapsed())
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        handle.set_isr(vec!["l".to_string(), "f1".to_string()]);

        let (outcome, elapsed) = waiter.join().unwrap();
        let outcome = outcome.expect("acks=all");
        assert!(
            outcome.acked_nodes >= outcome.required,
            "{outcome:?} after {elapsed:?}"
        );
        assert!(elapsed < Duration::from_secs(4), "{elapsed:?}");
    }

    /// L2: a step-down stops the leader handle outside the registry guard -
    /// `stop()` makes blocking round trips to the partition's writer, and
    /// holding a shard's write guard across them stalls every other user of
    /// that shard (`answer_leo_query`, accepts, the lease tick).
    #[tokio::test]
    async fn a_step_down_stops_the_leader_handle_outside_the_registry_guard() {
        let fx = build("x");
        let a = assignment(
            "org",
            "orders",
            0,
            "x",
            &["x", "y", "z"],
            &["x", "y", "z"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let locked = Arc::new(AtomicBool::new(false));
        {
            let handle = Arc::clone(&fx.leader_factory.handles.lock()[0]);
            let manager = Arc::clone(&fx.manager);
            let locked = Arc::clone(&locked);
            let key = key.clone();
            *handle.on_stop.lock() = Some(Box::new(move || {
                locked.store(manager.registry.try_get(&key).is_locked(), Ordering::SeqCst);
            }));
            handle.note_stale_epoch(2);
        }
        fx.manager.check_stale_leadership().await;
        fx.manager.settle_step_downs().await;
        assert!(fx.leader_factory.handles.lock()[0]
            .stopped
            .load(Ordering::SeqCst));
        assert!(
            !locked.load(Ordering::SeqCst),
            "stop() ran under the registry entry's guard"
        );
    }

    /// Arms the factory so every spawned handle's `claim_term` records
    /// whether `key`'s registry entry was locked while it ran.
    fn observe_claims(fx: &Fixture, key: &PartitionKey) -> Arc<AtomicBool> {
        let locked = Arc::new(AtomicBool::new(false));
        let manager = Arc::downgrade(&fx.manager);
        let seen = Arc::clone(&locked);
        let key = key.clone();
        *fx.leader_factory.claim_hook.lock() = Some(Arc::new(move || {
            if let Some(manager) = manager.upgrade() {
                if manager.registry.try_get(&key).is_locked() {
                    seen.store(true, Ordering::SeqCst);
                }
            }
        }));
        locked
    }

    /// A leader handle installed by the assignment path claims its term, and
    /// not under the registry guard it was installed under: the claim is a
    /// write to the partition's writer, queued behind its appends and ending
    /// in an fsync, and the guard's shard serves every other partition on
    /// it, `accept_hello` and the lease tick.
    #[tokio::test]
    async fn an_installed_leader_claims_its_term_outside_the_registry_guard() {
        let fx = build("x");
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let locked = observe_claims(&fx, &key);
        // Following first, so the leader handle is attached to the entry the
        // call re-stamps rather than inserted as a new one.
        let follows = assignment(
            "org",
            "orders",
            0,
            "y",
            &["x", "y", "z"],
            &["x", "y", "z"],
            1,
        );
        fx.manager.apply_assignment(follows).await;
        let leads = assignment(
            "org",
            "orders",
            0,
            "x",
            &["x", "y", "z"],
            &["x", "y", "z"],
            2,
        );
        fx.assignments.seed(leads.clone());
        fx.manager.apply_assignment(leads).await;
        let handle = Arc::clone(&fx.leader_factory.handles.lock()[0]);
        assert!(handle.writes_opened.load(Ordering::SeqCst));
        assert!(
            handle.claimed.load(Ordering::SeqCst),
            "the term was never claimed"
        );
        assert!(
            !locked.load(Ordering::SeqCst),
            "claim_term ran under the registry entry's guard"
        );
    }

    /// The same for a handle a won election installs.
    #[tokio::test]
    async fn a_promoted_leader_claims_its_term_outside_the_registry_guard() {
        let fx = build("f1");
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f2".to_string()]);
        }
        let locked = observe_claims(&fx, &key);
        fx.manager.run_election(key.clone()).await;
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { .. }
        ));
        let serving: Vec<_> = fx
            .leader_factory
            .handles
            .lock()
            .iter()
            .filter(|h| h.writes_opened.load(Ordering::SeqCst))
            .cloned()
            .collect();
        assert!(!serving.is_empty(), "no handle was installed as serving");
        assert!(
            serving.iter().all(|h| h.claimed.load(Ordering::SeqCst)),
            "a serving handle never claimed its term"
        );
        assert!(
            !locked.load(Ordering::SeqCst),
            "claim_term ran under the registry entry's guard"
        );
    }

    /// (a): two `apply_assignment` calls for one key with no entry yet - one
    /// installing this node as leader, one as a follower of a newer term.
    /// Whichever inserts second must not overwrite the other's entry and
    /// drop a leader handle without stopping it.
    #[tokio::test]
    async fn a_follower_insert_never_drops_a_concurrently_installed_leader_handle() {
        let fx = build("x");
        let leads = assignment("org", "orders", 0, "x", &["x", "y"], &["x", "y"], 1);
        fx.manager.apply_assignment(leads).await;
        let installed = Arc::clone(&fx.leader_factory.handles.lock()[0]);
        // The racing call saw no entry; by the time it installs its
        // follower entry, the leader entry above is there.
        let follows = assignment("org", "orders", 0, "y", &["x", "y"], &["x", "y"], 2);
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.install_follower_entry(key, follows);
        assert!(matches!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Follower { epoch: 2, .. }
        ));
        assert!(
            installed.stopped.load(Ordering::SeqCst),
            "the displaced leader handle must be stopped, not dropped"
        );
    }

    #[tokio::test]
    async fn a_follower_insert_keeps_a_runner_already_serving_the_same_term() {
        let fx = build("x");
        let follows = assignment("org", "orders", 0, "y", &["x", "y"], &["x", "y"], 2);
        fx.manager.apply_assignment(follows.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let runner = Arc::new(FakeFollowerHandle {
            leo: AtomicU64::new(0),
            hw: AtomicU64::new(0),
            lease_expired: AtomicBool::new(false),
            log_epoch: AtomicU32::new(0),
            committed: AtomicU64::new(0),
            disconnected: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            frame_age_ms: AtomicU64::new(u64::MAX),
            leader_isr: Mutex::new(None),
        });
        fx.manager.registry.get_mut(&key).unwrap().follower = Some(Box::new(FakeFollowerRunner {
            shared: Arc::clone(&runner),
        }));
        // The racing call saw no entry and installs the same row.
        fx.manager.install_follower_entry(key.clone(), follows);
        assert!(
            !runner.stopped.load(Ordering::SeqCst),
            "a runner of the same term must keep serving"
        );
        assert!(fx.manager.registry.get(&key).unwrap().follower.is_some());
    }

    // ---- terms: a replica that answered a candidacy follows no earlier term

    fn leo_query_for(a: &PartitionAssignment, candidate_epoch: Option<u32>) -> ReplFrame {
        ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: a.instance_id.clone(),
            org_id: a.org_id.clone(),
            topic: a.topic.clone(),
            partition: a.partition,
            known_epoch: a.leader_epoch,
            candidate_epoch,
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        })
    }

    /// The traced two-leader wedge started here: `f1` told a candidate what
    /// its log held, then followed - and let commit through it - a leader of
    /// an earlier term the candidate never saw. Promised, the partition and
    /// the registry both refuse that leader; the candidacy's own term, and
    /// any later one, is followed as before.
    #[tokio::test]
    async fn a_replica_that_answered_a_candidacy_refuses_a_leader_of_an_earlier_term() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.manager.apply_assignment(a.clone()).await;

        let reply =
            accept_roundtrip_from(Arc::clone(&fx.manager), "f2", &leo_query_for(&a, Some(5))).await;
        let ReplFrame::LeoReply(reply) = reply else {
            panic!("expected LeoReply, got {reply:?}");
        };
        assert_eq!(reply.promised_epoch, Some(5));
        assert!(fx
            .follower_factory
            .events
            .lock()
            .contains(&"fence:5".to_string()));

        // A pre-vote hears it too, and a candidacy below it stops there.
        let reply = accept_roundtrip(Arc::clone(&fx.manager), &leo_query_for(&a, None)).await;
        let ReplFrame::LeoReply(reply) = reply else {
            panic!("expected LeoReply, got {reply:?}");
        };
        assert_eq!(reply.promised_epoch, Some(5));

        let mut earlier = a.clone();
        earlier.leader_node_id = "f2".to_string();
        earlier.leader_epoch = 4;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&earlier)).await;
        assert!(!ack.accepted);
        assert_eq!(ack.reject, Some(ReplReject::StaleEpoch { have: 5 }));
        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { epoch: 3, .. }
            ),
            "a refused claim is not adopted"
        );

        let mut promised = a.clone();
        promised.leader_node_id = "f2".to_string();
        promised.leader_epoch = 5;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&promised)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
    }

    /// A replica still following a live leader defers the candidate instead
    /// (`leader_alive`), and promises nothing: that leader keeps its stream.
    #[tokio::test]
    async fn a_replica_following_a_live_leader_promises_nothing() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);

        let reply = accept_roundtrip(Arc::clone(&fx.manager), &leo_query_for(&a, Some(5))).await;
        let ReplFrame::LeoReply(reply) = reply else {
            panic!("expected LeoReply, got {reply:?}");
        };
        assert!(reply.leader_alive);
        assert_eq!(reply.promised_epoch, None);
        assert!(!fx
            .follower_factory
            .events
            .lock()
            .iter()
            .any(|e| e == "fence:5"));
    }

    /// A candidate hearing that a replica already promised a newer term
    /// stands down without proposing, refuses leaders below that term, and
    /// next stands above it - in its own slot (`election::epoch_for`).
    #[tokio::test]
    async fn a_candidate_hearing_a_newer_promise_stands_down_and_next_stands_above_it() {
        let fx = build("a");
        let a = assignment(
            "org",
            "orders",
            0,
            "c",
            &["a", "b", "c"],
            &["a", "b", "c"],
            1,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.transport.set_script(
            "b",
            PeerScript::Reply(ReplLeoReply {
                leo: 0,
                hw: 0,
                leader_epoch: 1,
                in_isr: true,
                log_epoch: Some(1),
                leading: false,
                ineligible: false,
                committed: Some(0),
                leader_alive: false,
                promised_epoch: Some(65),
                promises: true,
                instance_unhosted: false,
                log_known: true,
                isr_shrink_acked: false,
                bus_features: 0,
            }),
        );

        fx.manager.run_election(key.clone()).await;
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: AbandonReason::NewerTerm { epoch: 65 }
            })
        ));
        assert_eq!(fx.assignments.stored(&key).map(|r| r.leader_epoch), Some(1));
        assert_eq!(fx.manager.registry.get(&key).unwrap().promised_epoch, 65);

        let mut earlier = a.clone();
        earlier.leader_node_id = "b".to_string();
        earlier.leader_epoch = 2;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&earlier)).await;
        assert_eq!(ack.reject, Some(ReplReject::StaleEpoch { have: 65 }));

        fx.manager.run_election(key.clone()).await;
        assert_eq!(
            fx.follower_factory.events.lock().clone(),
            vec!["fence:128".to_string()],
            "heard 65 in the pre-vote, promised nothing for 64, stands for 128 - the \
             next epoch in its own slot"
        );
    }

    /// An election that began while this node was a follower must not fence
    /// the local partition above the term a transfer made this node lead at
    /// meanwhile: the stamp of that term would then be refused as stale and
    /// the partition would refuse every write.
    #[tokio::test]
    async fn a_candidacy_outlived_by_a_transfer_to_this_node_fences_nothing() {
        let fx = build("f1");
        let before = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        fx.assignments.seed(before.clone());
        fx.manager.apply_assignment(before.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);

        let mut moved = before.clone();
        moved.leader_node_id = "f1".to_string();
        moved.leader_epoch = 64;
        moved.updated_at_ms = 1;
        fx.assignments.seed(moved.clone());
        fx.manager.apply_assignment(moved).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );

        // The candidacy computed from the row before the transfer.
        let promised = fx.manager.promise_term(&key, &before, 64, "f1").await;
        assert!(matches!(promised, Promise::LeaderLive));
        let again = fx.manager.promise_term(&key, &before, 128, "f1").await;
        assert!(matches!(again, Promise::LeaderLive));
        assert!(
            !fx.follower_factory
                .events
                .lock()
                .iter()
                .any(|e| e.starts_with("fence:")),
            "the local partition was fenced: {:?}",
            fx.follower_factory.events.lock()
        );
    }

    /// This node leads by a placement it did not win by an election of its own
    /// (a transfer): a candidacy it still runs from before is moot, however
    /// the row it stood on compares. Its own election's row is no such case: it
    /// may stand again.
    #[tokio::test]
    async fn a_node_leading_by_a_transfer_promises_itself_nothing_but_one_leading_by_its_own_election_may(
    ) {
        let fx = build("f1");
        let before = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 1);
        fx.assignments.seed(before.clone());
        fx.manager.apply_assignment(before).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let mut moved = assignment("org", "orders", 0, "f1", &["l", "f1"], &["l", "f1"], 64);
        moved.updated_at_ms = 7;
        fx.assignments.seed(moved.clone());
        fx.manager.apply_assignment(moved.clone()).await;
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 }
        );

        // The entry's own row, nobody's election of this node.
        let by_transfer = fx.manager.promise_term(&key, &moved, 128, "f1").await;
        assert!(matches!(by_transfer, Promise::LeaderLive));
        assert!(fx.follower_factory.events.lock().is_empty());

        // The same row recorded as this node's own proposal.
        fx.manager.own_proposals.insert(key.clone(), 7);
        let by_election = fx.manager.promise_term(&key, &moved, 128, "f1").await;
        assert!(matches!(by_election, Promise::Made(128)));
    }

    /// After a restart the in-memory promise is gone but the partition's is
    /// not: a candidacy below it learns so from its own refused self-fence
    /// and asks nobody for a promise.
    #[tokio::test]
    async fn a_candidacy_below_the_partitions_own_promise_asks_nobody_to_promise_it() {
        let fx = build("a");
        let a = assignment(
            "org",
            "orders",
            0,
            "c",
            &["a", "b", "c"],
            &["a", "b", "c"],
            1,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.follower_factory.recognized.store(100, Ordering::SeqCst);
        fx.transport.set_script(
            "b",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );

        fx.manager.run_election(key.clone()).await;
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: AbandonReason::NewerTerm { epoch: 100 }
            })
        ));
        assert_eq!(fx.transport.dials("b"), 1, "the pre-vote only");
        assert_eq!(fx.manager.registry.get(&key).unwrap().promised_epoch, 100);
    }

    /// Its own earlier candidacy is no newer term: standing again reuses it,
    /// so a node that cannot reach a majority does not climb a term per tick.
    #[tokio::test]
    async fn a_candidacy_nobody_outbid_stands_again_for_the_same_term() {
        let fx = build("a");
        let a = assignment(
            "org",
            "orders",
            0,
            "c",
            &["a", "b", "c"],
            &["a", "b", "c"],
            1,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.transport.set_script(
            "b",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        // Nobody acknowledges the proposal: each attempt ends without a
        // majority, after promising its term.
        fx.manager.run_election(key.clone()).await;
        fx.manager.run_election(key.clone()).await;
        assert_eq!(
            fx.follower_factory.events.lock().clone(),
            vec!["fence:64".to_string(), "fence:64".to_string()]
        );
    }

    /// A candidate whose view is stale defers once it hears the newer term
    /// (`election_deferral`); promising it would only fence out the leader
    /// of that newer term, which this replica follows or is about to.
    #[tokio::test]
    async fn a_replica_ahead_of_the_candidates_view_promises_nothing() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let mut stale = a.clone();
        stale.leader_epoch = 2;

        let reply =
            accept_roundtrip(Arc::clone(&fx.manager), &leo_query_for(&stale, Some(5))).await;
        let ReplFrame::LeoReply(reply) = reply else {
            panic!("expected LeoReply, got {reply:?}");
        };
        assert_eq!(reply.leader_epoch, 3);
        assert_eq!(reply.promised_epoch, None);
        assert!(fx.follower_factory.events.lock().is_empty());
    }

    /// Raft's pre-vote: a candidacy that defers after the first round has
    /// promised nothing, not even to itself, and asked nobody to.
    #[tokio::test]
    async fn a_candidacy_that_defers_promises_nothing() {
        let fx = build("a");
        let a = assignment(
            "org",
            "orders",
            0,
            "c",
            &["a", "b", "c"],
            &["a", "b", "c"],
            1,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.transport.set_script("b", leo_reply(0, 0, 2, 2, true));

        fx.manager.run_election(key.clone()).await;
        assert!(fx.follower_factory.events.lock().is_empty());
        assert_eq!(fx.transport.dials("b"), 1, "one round, without a promise");
        assert_eq!(fx.manager.registry.get(&key).unwrap().promised_epoch, 0);
    }

    /// A replica promised a newer candidacy while this node's own proposal
    /// was out: that candidacy's voters refuse this term, and so does this
    /// node's own partition, so the promotion yields instead of leading a
    /// term it can never replicate.
    #[tokio::test]
    async fn a_promotion_yields_to_a_newer_term_promised_while_it_proposed() {
        let fx = build("f1");
        let key: PartitionKey = ("org".to_string(), "orders".to_string(), 0u32);
        let base = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "g"],
            &["l", "f1", "g"],
            5,
        );
        fx.assignments.seed(base.clone());
        fx.manager.apply_assignment(base).await;
        fx.transport.set_script(
            "g",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["g".to_string()]);
        }
        // What `answer_leo_query` records when `g` stands for epoch 65 and
        // this node promises it, landing while this node's epoch-64
        // proposal is out.
        let manager = Arc::clone(&fx.manager);
        let hook_key = key.clone();
        *fx.assignments.on_propose.lock() = Some(Box::new(move || {
            if let Some(mut e) = manager.registry.get_mut(&hook_key) {
                e.promised_epoch = 65;
            }
        }));

        fx.manager.run_election(key.clone()).await;

        assert!(
            matches!(
                fx.manager.role("org", "orders", 0),
                PartitionRole::Follower { .. }
            ),
            "promoted below a term it promised: {:?}",
            fx.manager.role("org", "orders", 0)
        );
        assert!(fx
            .leader_factory
            .handles
            .lock()
            .iter()
            .all(|h| h.stopped.load(Ordering::SeqCst)));
    }

    /// Review round 6, finding 1: a replica restarted before its assignment
    /// poll ran does not know the partition and answers a vote with zeros,
    /// promising nothing. Counted, it made a majority with the candidate:
    /// `x` proposed while `r`, never fenced, could still follow the old
    /// leader `l` and commit through it past what `x` had seen.
    #[tokio::test]
    async fn a_restarted_replica_that_does_not_know_the_partition_is_no_vote() {
        let restarted = build("r");
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "r", "x"],
            &["l", "r", "x"],
            5,
        );
        let reply = accept_roundtrip_from(
            Arc::clone(&restarted.manager),
            "x",
            &leo_query_for(&row, Some(66)),
        )
        .await;
        let ReplFrame::LeoReply(zeros) = reply else {
            panic!("expected LeoReply, got {reply:?}");
        };
        assert_eq!(zeros.promised_epoch, None, "nothing was promised");
        assert!(zeros.promises);
        assert!(restarted.follower_factory.events.lock().is_empty());

        let fx = build("x");
        fx.assignments.seed(row.clone());
        fx.manager.apply_assignment(row.clone()).await;
        fx.transport.set_script("r", PeerScript::Unpromised(zeros));
        for raw in 1u8..=8 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["r".to_string()]);
        }
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key.clone()).await;
        assert_eq!(
            fx.assignments.stored(&key).map(|r| r.leader_epoch),
            Some(5),
            "no proposal on a vote nobody but the candidate gave"
        );
        assert!(matches!(
            fx.manager.registry.get(&key).map(|e| e.promotion.clone()),
            Some(PromotionState::Abandoned {
                reason: AbandonReason::TooFewReplies {
                    answered: 1,
                    required: 2
                }
            })
        ));
    }

    /// Raft's `votedFor`: one epoch is promised to one candidate. A second
    /// candidate asking for it gets no promise, and a leader of that epoch
    /// other than the one it was promised to is refused.
    #[tokio::test]
    async fn an_epoch_promised_to_one_candidate_is_refused_to_another() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2", "f3"],
            &["l", "f1", "f2", "f3"],
            3,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let ask = |from: &'static str| {
            let manager = Arc::clone(&fx.manager);
            let query = leo_query_for(&a, Some(9));
            async move {
                match accept_roundtrip_from(manager, from, &query).await {
                    ReplFrame::LeoReply(r) => r.promised_epoch,
                    other => panic!("expected LeoReply, got {other:?}"),
                }
            }
        };
        assert_eq!(ask("f2").await, Some(9));
        assert_eq!(ask("f3").await, None, "promised to f2 already");
        assert_eq!(ask("f2").await, Some(9), "asking again changes nothing");

        let mut other = a.clone();
        other.leader_node_id = "f3".to_string();
        other.leader_epoch = 9;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&other)).await;
        assert_eq!(ack.reject, Some(ReplReject::StaleEpoch { have: 9 }));
        let mut promised = a.clone();
        promised.leader_node_id = "f2".to_string();
        promised.leader_epoch = 9;
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&promised)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
    }

    /// Review round 6, finding 2: epoch 6 on {A,B,C}, A crashed. B evicts C
    /// while C, still on the old row, stands. Dealt by the size of each
    /// row's set, both minted epoch 8 - the eviction for A, the candidacy
    /// for C - and A's later leadership of 8 took C's records of 8 for its
    /// own. With fixed slots that never change hands they never meet, and
    /// the evicted node keeps its slot reserved.
    #[tokio::test]
    async fn a_candidacy_on_the_old_set_and_an_eviction_on_the_new_never_share_an_epoch() {
        let old_row = assignment(
            "org",
            "orders",
            0,
            "A",
            &["A", "B", "C"],
            &["A", "B", "C"],
            6,
        );
        let key = ("org".to_string(), "orders".to_string(), 0u32);

        let b = build("B");
        b.assignments.seed(old_row.clone());
        b.manager.apply_assignment(old_row.clone()).await;
        for raw in 1u8..=8 {
            b.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["C".to_string()]);
        }
        b.manager
            .evict_node_from_replica_sets("C", "env_change")
            .expect("evict");
        let evicted = b.assignments.stored(&key).expect("evict row");
        b.manager.apply_assignment(evicted.clone()).await;

        let c = build("C");
        c.assignments.seed(old_row.clone());
        c.manager.apply_assignment(old_row.clone()).await;
        // C's log is the longest the election sees, so C wins it.
        c.follower_factory.local_leo.store(10, Ordering::SeqCst);
        c.transport.set_script(
            "B",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        for raw in 1u8..=8 {
            c.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["B".to_string()]);
        }
        c.manager.run_election(key.clone()).await;
        let stood = c.assignments.stored(&key).expect("candidacy row");
        assert_eq!(stood.leader_node_id, "C");

        assert_ne!(
            evicted.leader_epoch, stood.leader_epoch,
            "two leaders minted one epoch: eviction {evicted:?}, candidacy {stood:?}"
        );
        assert_eq!(
            evicted.epoch_slots.get("C"),
            Some(&2),
            "C's slot stays reserved"
        );
        assert_eq!(stood.epoch_slots, evicted.epoch_slots);

        // A node joining later gets a slot nobody held - from the leader,
        // the only node that hands slots out.
        let a = build("A");
        a.assignments.seed(evicted.clone());
        a.manager.apply_assignment(evicted.clone()).await;
        a.manager
            .reassign(
                "org",
                "orders",
                Some(0),
                &["A".to_string(), "B".to_string(), "D".to_string()],
            )
            .expect("reassign");
        let joined = a.assignments.stored(&key).expect("reassign row");
        assert_eq!(joined.epoch_slots.get("D"), Some(&3));
        assert_eq!(joined.epoch_slots.get("C"), Some(&2));
    }

    /// Review round 6, finding 3: a candidacy outbid by a newer promise waits
    /// at least one whole stagger before standing again, so the winner's
    /// dial usually lands first instead of being outbid right back.
    #[tokio::test]
    async fn an_outbid_candidacy_waits_before_standing_again() {
        let fx = build("a");
        let a = assignment(
            "org",
            "orders",
            0,
            "c",
            &["a", "b", "c"],
            &["a", "b", "c"],
            1,
        );
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.transport.set_script(
            "b",
            PeerScript::Reply(ReplLeoReply {
                leo: 0,
                hw: 0,
                leader_epoch: 1,
                in_isr: true,
                log_epoch: Some(1),
                leading: false,
                ineligible: false,
                committed: Some(0),
                leader_alive: false,
                promised_epoch: Some(65),
                promises: true,
                instance_unhosted: false,
                log_known: true,
                isr_shrink_acked: false,
                bus_features: 0,
            }),
        );
        *fx.follower_factory.stagger.lock() = Duration::from_secs(10);
        tokio::time::sleep(PAST_THE_LEASE).await;
        fx.manager.run_election(key.clone()).await;
        let stand_after = fx
            .manager
            .registry
            .get(&key)
            .and_then(|e| e.stand_after)
            .expect("an outbid candidacy waits");
        assert!(stand_after >= Instant::now() + Duration::from_secs(9));
        let dials = fx.transport.dials("b");
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.transport.dials("b"),
            dials,
            "stood again inside the wait"
        );
    }

    /// Review round 6, F1: only the leader hands out epoch slots, one change
    /// at a time and each from the row the previous one proposed - two
    /// changes that each added a node to one row gave both the same slot.
    #[tokio::test]
    async fn only_the_leader_adds_nodes_and_each_change_starts_from_the_last() {
        let row = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let with = |extra: &str| -> Vec<String> {
            ["l", "f1", "f2", extra]
                .iter()
                .map(|s| s.to_string())
                .collect()
        };

        let follower = build("f1");
        follower.assignments.seed(row.clone());
        follower.manager.apply_assignment(row.clone()).await;
        let refused = follower
            .manager
            .reassign("org", "orders", Some(0), &with("d"))
            .expect_err("a follower must not hand out a slot");
        assert!(
            matches!(refused, ReplError::NotPartitionLeader { ref leader, .. } if leader == "l"),
            "{refused:?}"
        );
        assert_eq!(
            follower.assignments.stored(&key).map(|r| r.leader_epoch),
            Some(3)
        );
        // Removing a node takes no slot: any node may.
        follower
            .manager
            .reassign(
                "org",
                "orders",
                Some(0),
                &["l".to_string(), "f1".to_string()],
            )
            .expect("a removal needs no leader");

        let leader = build("l");
        leader.assignments.seed(row.clone());
        leader.manager.apply_assignment(row).await;
        leader
            .manager
            .reassign("org", "orders", Some(0), &with("d"))
            .expect("the leader adds d");
        // The poll has not applied the first row yet; the second change still
        // starts from it.
        leader
            .manager
            .reassign("org", "orders", Some(0), &with("e"))
            .expect("the leader adds e");
        let stored = leader.assignments.stored(&key).expect("row");
        assert_eq!(stored.epoch_slots.get("d"), Some(&3));
        assert_eq!(
            stored.epoch_slots.get("e"),
            Some(&4),
            "e must not get d's slot"
        );
    }

    /// Review round 6, F2: a delay drawn for one lease expiry does not
    /// outlive it - following a leader again, or a lease that has not run
    /// out, clears it, so the next expiry draws its own.
    #[tokio::test]
    async fn a_stale_stand_delay_is_dropped_once_a_leader_is_followed() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.manager.apply_assignment(a.clone()).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let long_ago = Instant::now() - Duration::from_secs(1);
        fx.manager.registry.get_mut(&key).unwrap().stand_after = Some(long_ago);
        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        assert_eq!(fx.manager.registry.get(&key).unwrap().stand_after, None);

        fx.manager.registry.get_mut(&key).unwrap().stand_after = Some(long_ago);
        fx.manager.check_leases().await;
        fx.manager.settle_elections().await;
        assert_eq!(
            fx.manager.registry.get(&key).unwrap().stand_after,
            None,
            "a live lease clears a delay drawn for an earlier expiry"
        );
    }

    /// Review round 6, F3: a row an older node wrote carries no epoch slots;
    /// the ones this node holds stay.
    #[tokio::test]
    async fn a_row_without_epoch_slots_keeps_the_ones_this_node_holds() {
        let fx = build("f1");
        let mut stamped = assignment("org", "orders", 0, "l", &["l", "f1"], &["l", "f1"], 3);
        stamped.epoch_slots = std::collections::BTreeMap::from([
            ("l".to_string(), 0),
            ("f1".to_string(), 1),
            ("gone".to_string(), 2),
        ]);
        fx.manager.apply_assignment(stamped.clone()).await;
        let mut older_build = stamped.clone();
        older_build.epoch_slots.clear();
        older_build.leader_epoch = 4;
        older_build.replicas.push("new".to_string());
        fx.manager.apply_assignment(older_build).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let held = fx.manager.registry.get(&key).unwrap().assignment.clone();
        assert_eq!(held.leader_epoch, 4);
        assert_eq!(held.epoch_slots, stamped.epoch_slots);
        assert_eq!(
            held.epoch_slot("new"),
            None,
            "a node an older build added stands for nothing"
        );
    }

    /// Review round 6, F4: a promise the partition could not record is no
    /// promise. Kept in memory it refused a live leader's `Hello` below it,
    /// and that leader stepped down for nothing.
    #[tokio::test]
    async fn a_promise_the_partition_could_not_record_refuses_nobody() {
        let fx = build("f1");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            3,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a.clone()).await;
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );
        fx.follower_factory
            .fence_fails
            .store(true, Ordering::SeqCst);
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key.clone()).await;
        assert_eq!(fx.manager.registry.get(&key).unwrap().promised_epoch, 0);
        assert_eq!(fx.manager.registry.get(&key).unwrap().promised_to, None);

        let ack = hello_roundtrip(Arc::clone(&fx.manager), hello_from(&a)).await;
        assert!(ack.accepted, "{:?}", ack.reject);
    }

    // ---- a manual transfer racing the election (TB-04 K10, D3) -------------

    /// The ledger already holds the row a transfer minted for this node (its
    /// replica order differs), the assignment poll has not applied it and the
    /// lease ran out: the candidacy runs on the old view and must not propose
    /// over the row. The store orders same-epoch, same-leader rows by the later
    /// write, like the materializer, so a proposal would replace the transfer's
    /// row and be recorded as a failover.
    #[tokio::test]
    async fn a_candidacy_does_not_propose_over_the_row_a_transfer_minted_for_its_term() {
        let fx = build("f1");
        let old = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(old.clone());
        fx.manager.apply_assignment(old).await;
        let mut transfer = assignment(
            "org",
            "orders",
            0,
            "f1",
            &["f1", "l", "f2"],
            &["f1", "l", "f2"],
            64,
        );
        transfer.updated_at_ms = 1_000;
        fx.assignments.seed(transfer.clone());
        fx.transport.set_script(
            "f2",
            PeerScript::LeoReply {
                leo: 0,
                in_isr: true,
            },
        );

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager.run_election(key.clone()).await;

        assert_eq!(
            fx.assignments.stored(&key),
            Some(transfer),
            "the transfer's row, replica order and all, is still the ledger's"
        );
        assert_eq!(*fx.audit.failovers.lock(), 0, "a transfer is no failover");
        assert_eq!(
            fx.manager.role("org", "orders", 0),
            PartitionRole::Leader { epoch: 64 },
            "the row is applied as the poll would"
        );
    }

    /// The same term settled by another op after the check before `propose`:
    /// the transfer's row has the later write, so it wins the ledger, and the
    /// promotion adopts it instead of recording a failover.
    #[tokio::test]
    async fn a_promotion_adopts_the_row_of_another_op_that_won_its_term() {
        let fx = build("f1");
        let old = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            5,
        );
        fx.assignments.seed(old.clone());
        fx.manager.apply_assignment(old.clone()).await;
        let mut transfer = assignment(
            "org",
            "orders",
            0,
            "f1",
            &["f1", "l", "f2"],
            &["f1", "l", "f2"],
            64,
        );
        transfer.updated_at_ms = 2_000;
        fx.assignments.seed(transfer.clone());
        // This node's proposal is the earlier write of the same term (a
        // different op, here with the SAME replica order as the transfer).
        let proposed = PartitionAssignment {
            leader_node_id: "f1".to_string(),
            leader_epoch: 64,
            replicas: transfer.replicas.clone(),
            updated_at_ms: 1_000,
            ..old
        };

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        fx.manager
            .promote(
                &key,
                &proposed,
                vec![
                    PromotionAction::SetLeaderEpoch(64),
                    PromotionAction::StartFeeders,
                ],
            )
            .await;

        assert_eq!(fx.assignments.stored(&key), Some(transfer));
        assert_eq!(*fx.audit.failovers.lock(), 0, "a transfer is no failover");
    }

    /// The old leader of a finished transfer answers a candidate with the
    /// term the transfer minted, which makes a candidate on an older view
    /// defer, not with the leaderless old one it would stand over.
    #[tokio::test]
    async fn a_leader_that_handed_over_reports_the_new_term_until_the_row_is_applied() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f1".to_string()]);
        }

        let epoch = fx
            .manager
            .transfer_leader("org", "orders", 0, "f1")
            .expect("transfer succeeds");

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let held = fx.manager.registry.get(&key).unwrap().assignment.clone();
        assert_eq!(
            (held.leader_node_id.as_str(), held.leader_epoch),
            ("f1", epoch)
        );
    }

    /// A transfer acknowledged by the replicas whose row lost the term to
    /// another claim in the ledger: the old leader steps down, but its entry
    /// is not pinned to the row that lost.
    #[tokio::test]
    async fn a_transfer_whose_row_lost_the_term_does_not_pin_the_entry_to_it() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["l", "f1", "f2"],
            &["l", "f1", "f2"],
            4,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        for raw in 1u8..=4 {
            fx.ledger
                .set_acked(OperationId::from_hash([raw; 32]), vec!["f1".to_string()]);
        }
        let store = Arc::clone(&fx.assignments);
        *fx.assignments.on_propose.lock() = Some(Box::new(move || {
            // Another claim, of a higher epoch, takes the row right after.
            store.seed(assignment(
                "org",
                "orders",
                0,
                "f2",
                &["f2", "l", "f1"],
                &["f2", "l", "f1"],
                200,
            ));
        }));

        fx.manager
            .transfer_leader("org", "orders", 0, "f1")
            .expect("the proposal was admitted by its replicas");

        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let held = fx.manager.registry.get(&key).unwrap().assignment.clone();
        assert_eq!(
            (held.leader_node_id.as_str(), held.leader_epoch),
            ("l", 4),
            "the entry keeps its old view until the poll applies the winner"
        );
    }

    /// Only the order changes, and only on the row planned from: a node that
    /// left, or a row that has moved on, is not undone.
    #[tokio::test]
    async fn reorder_replicas_rewrites_the_order_only_of_the_row_it_was_planned_from() {
        let fx = build("l");
        let a = assignment(
            "org",
            "orders",
            0,
            "l",
            &["f1", "l", "f2"],
            &["f1", "l", "f2"],
            4,
        );
        fx.assignments.seed(a.clone());
        fx.manager.apply_assignment(a).await;
        let key = ("org".to_string(), "orders".to_string(), 0u32);
        let order = |nodes: &[&str]| nodes.iter().map(|n| n.to_string()).collect::<Vec<_>>();

        // A node that is no longer in the row: refused.
        assert_eq!(
            fx.manager
                .reorder_replicas("org", "orders", 0, 4, &order(&["l", "f1", "f2", "f3"]))
                .unwrap(),
            None
        );
        // Planned from another epoch: refused.
        assert_eq!(
            fx.manager
                .reorder_replicas("org", "orders", 0, 3, &order(&["l", "f1", "f2"]))
                .unwrap(),
            None
        );
        // Not the leader of the row: refused.
        assert_eq!(
            fx.manager
                .reorder_replicas("org", "orders", 9, 4, &order(&["l", "f1", "f2"]))
                .unwrap(),
            None
        );
        assert_eq!(fx.assignments.stored(&key).unwrap().leader_epoch, 4);

        let epoch = fx
            .manager
            .reorder_replicas("org", "orders", 0, 4, &order(&["l", "f1", "f2"]))
            .unwrap()
            .expect("reordered");
        let row = fx.assignments.stored(&key).unwrap();
        assert_eq!(row.replicas, order(&["l", "f1", "f2"]));
        assert_eq!(
            (row.leader_node_id.as_str(), row.leader_epoch),
            ("l", epoch)
        );
        assert!(epoch > 4);
    }
}
