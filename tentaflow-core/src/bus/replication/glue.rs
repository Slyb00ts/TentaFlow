// =============================================================================
// File: bus/replication/glue.rs - M2 wave-2 factories (PLAN-M2 §1e, agent G)
// =============================================================================
//
// Wires RL's `PartitionLeader`/`run_follower_stream` (`leader.rs`) and RF's
// `run_follower_stream` (`follower.rs`) into `manager.rs`'s narrow
// `LeaderHandleFactory`/`FollowerRunnerFactory`/`ReplAudit` traits - the
// three traits `ReplicationManager` (agent EL) was built to accept
// concrete implementations of without ever depending on this file's types
// directly.
//
// `PartitionProvider` (below) is the CONTRACT with agent S: `bus/mod.rs`'s
// `BusService` implements it (wave 2, concurrent with this file), and
// `init.rs` receives it as `Arc<dyn PartitionProvider>`. Nothing in this
// file depends on `BusService` by name - only on this trait - so the two
// files compile independently and only need to agree on this shape.
//
// DIAL DIRECTION / RECONNECT OWNERSHIP (reconciling PLAN-M2 §1b item 2's
// "per replica stream task with reconnect/backoff 500 ms -> 5 s" against
// `manager.rs`'s own documented dial model): `ReplicationManager` opens
// each replica's INITIAL stream itself (`Transport::open_stream`, once,
// synchronously within `apply_assignment`/`execute_promotion_actions`)
// and hands the already-open `(BusRecv, BusSend)` pair to
// `LeaderHandleFactory::spawn`. Reconnect on a LATER failure is this
// file's job, not the manager's: `GlueLeaderHandle` owns one supervisor
// task per follower that runs `leader::run_follower_stream` to completion,
// and on any exit other than a terminal one (`Ok(())` - the partition's
// `Partition` is gone - or `Err(Detached)`) re-dials via the SAME
// `Transport` with backoff (500 ms, doubling, capped at 5 s, reset on a
// successful `HelloAck`). This is the only reading under which "per
// replica stream task with reconnect/backoff" and "the manager opens
// streams" (both literally true per their respective sources) are
// consistent: the manager opens the FIRST stream; every stream after that
// is this file's supervisor loop re-dialing.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use parking_lot::Mutex;
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use tentaflow_bus::{HwTracking, Partition};

use crate::bus::replication::assignment::PartitionAssignment;
use crate::bus::replication::election::LogPosition;
use crate::bus::replication::follower::{
    self, CaughtUp, ExpectedLeader, FollowerConfig, FollowerExit, FollowerStores, LeaderIsr,
};
use crate::bus::replication::frames::{ReplHello, ReplProducerMark, ReplReject};
use crate::bus::replication::leader::{
    self, FollowerStreamError, HandledOffsetsLookup, LeaderConfig, OutboundBatchMeta,
    PartitionLeader, ProducerMarkLookup,
};
use crate::bus::replication::manager::{
    BusRecv, BusSend, FollowerRunner, FollowerRunnerFactory, LeaderHandle, LeaderHandleFactory,
    ReplAudit, ReplicaProgress, Transport,
};
use crate::bus::replication::metrics::LeaderMetrics;
use crate::bus::replication::seam::{self, Instant};
use crate::bus::topics::Acks;
use crate::bus::{AckOutcome, ReplError, ReplicaLagInfo};
use crate::db::DbPool;

/// Reconnect backoff floor/ceiling (PLAN-M2 §1b item 2's own numbers) for
/// a leader-side follower-stream supervisor task.
const RECONNECT_BACKOFF_MIN: Duration = Duration::from_millis(500);
const RECONNECT_BACKOFF_MAX: Duration = Duration::from_secs(5);
/// A stream that stayed up this long was healthy: the next drop is retried at
/// `RECONNECT_BACKOFF_MIN`, not after the delay an earlier outage grew.
const STREAM_HEALTHY_AFTER: Duration = Duration::from_secs(5);
/// How long a replica refuses its leader for want of a ledger row before that
/// row counts as lost rather than on its way
/// (`ReplicationManager::publish_lost_rows`).
const ROW_LOST_AFTER: Duration = Duration::from_secs(15);

/// The delay before re-dialing a follower whose stream ended after `ran_for`,
/// with `backoff` the delay the failures so far have grown to.
fn backoff_after_stream(backoff: Duration, ran_for: Duration) -> Duration {
    if ran_for >= STREAM_HEALTHY_AFTER {
        RECONNECT_BACKOFF_MIN
    } else {
        backoff
    }
}

/// On top of a live leader's longest reconnect backoff, room for the dial
/// itself to connect and hand-shake before a follower no leader has dialed
/// calls its lease expired (`FollowerRunnerFactory::undialed_lease`).
const UNDIALED_CONNECT_MARGIN: Duration = Duration::from_secs(2);

/// How long after the process started a replica that has not heard its leader
/// since, and that no other replica answered, keeps from standing
/// (`FollowerRunnerFactory::restart_stand_grace`). Long enough for a link
/// that is slow to come up (a relay-only path, a QUIC connection that has to
/// time out and redial) to deliver one answer; a leader that is truly gone is
/// replaced once it has passed. Extended up to twice over while the mesh still
/// vouches for the leader (`ReplicationManager::within_restart_grace`).
const RESTART_STAND_GRACE: Duration = Duration::from_secs(60);

/// How long a candidate no replica answered within the `LeoQuery` budget asks
/// more (`FollowerRunnerFactory::lone_candidate_probe`), on the dial already
/// running: the time a QUIC dial over a poor path needs to deliver one answer
/// from a live leader. A crashed leader's failover is that much later.
const LONE_CANDIDATE_PROBE: Duration = Duration::from_secs(3);

/// Mirrors `dispatch/bus.rs`'s private `BUS_FAILOVER_AUDIT_ACTION` (agent
/// P) byte-for-byte - that constant is not `pub` (it lives in a different
/// crate-internal module this file must not otherwise depend on), so the
/// two are kept in sync by contract, not by a shared symbol. Covered by
/// this file's own `failover_audit_row_matches_the_dispatch_contract` test
/// below, which parses the row this module writes the same way `dispatch/
/// bus.rs`'s `parse_audit_kv`/`failover_events_from_audit` do.
const BUS_FAILOVER_AUDIT_ACTION: &str = "bus.leader.failover";

// ===== Contract with agent S ================================================

/// This node's bridge from `bus::replication` into `BusService`'s engine
/// handles and local (K-M2-5) stores - the ONLY thing standing between
/// this crate-internal module and `bus::mod::BusService`, so the two can
/// be implemented/tested independently. `BusService` implements this
/// trait (agent S, wave 2, concurrent with this file); `init.rs` receives
/// an `Arc<dyn PartitionProvider>` from whoever wires replication up
/// after mesh startup.
pub trait PartitionProvider: Send + Sync {
    /// plan-app-platform §7 W4: the TentaBus instance this provider (and
    /// every partition it opens) belongs to. W5 review finding D1/finding 8
    /// (round 2): `ReplicationInitConfig` now takes its own explicit
    /// `instance_id: BusInstanceId` field rather than deriving one from
    /// this provider - `init` VALIDATES the two agree (bails if they do
    /// not) instead of reading this as the sole source of truth. This
    /// getter remains the one real source of instance id `ReplicationManagerConfig`
    /// itself is built from (`init.rs` copies `cfg.instance_id`, already
    /// checked against this value, into it).
    fn instance_id(&self) -> &str;
    /// Opens (or returns the already-open, shared) engine handle for one
    /// partition. Cheap to call repeatedly - `Partition` is `Arc`-backed
    /// (`tentaflow-bus`'s own doc) and `BusService` is expected to cache
    /// handles itself (PLAN-M2 §1e's `partition_handle_lru`), so this is
    /// never the first place a handle gets opened from cold.
    ///
    /// `topic_generation` is the incarnation the placement belongs to
    /// (`PartitionAssignment::topic_generation`): a local log left over from
    /// a deleted incarnation of the same name is dropped before the handle
    /// is opened, never replicated into or served from.
    fn partition(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        topic_generation: u64,
    ) -> Result<Partition, ReplError>;
    /// Where the partition's files are, for what is read without opening it
    /// (`tentaflow_bus::meta::read_set_change`). `None` from a provider that
    /// keeps none of its own.
    fn partition_dir(&self, org: &str, topic: &str, partition: u32) -> Option<PathBuf> {
        let _ = (org, topic, partition);
        None
    }
    /// The local group-offset/DLQ-discard/producer-sequence stores a
    /// follower stream applies `Offsets`/`Batch.producer` into
    /// (`follower::FollowerStores`'s own doc).
    fn follower_stores(&self) -> FollowerStores;
    /// The consumer-group rows of `topic` on this node, for the snapshot a
    /// leader's replica stream sends.
    fn group_rows(&self, org: &str, topic: &str) -> Vec<super::frames::ReplGroup> {
        let _ = (org, topic);
        Vec::new()
    }
    /// Producer-idempotency side channel for one outbound batch
    /// (`leader::OutboundBatchMeta`'s doc, K-M2-6): `None` when the batch
    /// at `base_offset` was not published with a `producer_id` (or the
    /// lookup has already aged the entry out).
    fn producer_mark_for(
        &self,
        org: &str,
        topic: &str,
        partition: u32,
        base_offset: u64,
    ) -> Option<ReplProducerMark>;
    /// The topic's configured ack level (`bus::topics::Acks`), driving
    /// `PartitionLeader`'s engine-visible `high_watermark` pacing
    /// (`PartitionLeader::new`'s own doc). `None` when the topic is
    /// unknown to this node at spawn time - the caller falls back to
    /// `Acks::Quorum` (PLAN §7.1's own default for RF > 1).
    fn topic_acks(&self, org: &str, topic: &str) -> Option<Acks>;
    /// R3: the topic's write rule (`TopicConfig::write_rule`); the leader's
    /// copies floor starts from it, and every publish sets it again. `None`
    /// when the topic is unknown here (and from a provider that does not
    /// know rules): the floor then starts at none and the first publish sets
    /// it.
    fn topic_write_rule(&self, org: &str, topic: &str) -> Option<crate::bus::topics::WriteRule> {
        let _ = (org, topic);
        None
    }
}

// ===== Leader-side glue ======================================================

/// `LeaderHandleFactory` impl over `leader::PartitionLeader` +
/// `leader::run_follower_stream`. One instance per node, shared across
/// every partition this node leads (mirrors `metrics::LeaderMetrics`'s own
/// "node-wide gauges" shape - `metrics` here is one `Arc` handed to every
/// `PartitionLeader` this factory spawns).
pub struct GlueLeaderFactory {
    local_node_id: String,
    local_env: NodeEnvironment,
    /// Review finding F1a: a `Weak`, not an `Arc` - the STRONG form used to
    /// close a reference cycle with `bus::mod::BusService` all by itself.
    /// `bus::native::native_on_enable` hands this factory
    /// `service.clone()` (as `Arc<dyn PartitionProvider>`), and the SAME
    /// `ReplicationManager` this factory ends up inside of is ALSO stored,
    /// strongly, in that exact `BusService`'s own `replication` field
    /// (`svc.set_replication`, `init.rs`) - `BusService -> ReplicationManager
    /// -> (this factory) -> BusService`, entirely self-contained, so no
    /// external `Arc` drop (the engine registry's own entry, `native_on_
    /// disable`'s `REPLICATION_MANAGERS` entry) could ever bring the
    /// refcount to zero. Every use site below `upgrade()`s and treats a
    /// failed upgrade as "the engine has already been torn down, stop" -
    /// never a panic, since a supervisor task can legitimately outlive the
    /// engine by a few poll ticks during shutdown.
    provider: Weak<dyn PartitionProvider>,
    transport: Arc<dyn Transport>,
    config: LeaderConfig,
    metrics: Arc<LeaderMetrics>,
}

impl GlueLeaderFactory {
    pub fn new(
        local_node_id: impl Into<String>,
        local_env: NodeEnvironment,
        provider: Arc<dyn PartitionProvider>,
        transport: Arc<dyn Transport>,
        config: LeaderConfig,
        metrics: Arc<LeaderMetrics>,
    ) -> Self {
        Self {
            local_node_id: local_node_id.into(),
            local_env,
            provider: Arc::downgrade(&provider),
            transport,
            config,
            metrics,
        }
    }
}

impl LeaderHandleFactory for GlueLeaderFactory {
    fn spawn(
        &self,
        assignment: &PartitionAssignment,
        replica_streams: Vec<(String, BusRecv, BusSend)>,
    ) -> Result<Box<dyn LeaderHandle>, ReplError> {
        self.spawn_with_epoch_mode(assignment, replica_streams, EpochStamp::Sync)
    }

    /// Promotion-path entry point (`ReplicationManager::
    /// execute_promotion_actions`): identical to `spawn` except the local
    /// `leader_epoch` stamp is DEFERRED off the caller. The promotion runs
    /// on the manager's async task; `set_leader_epoch` round-trips the
    /// engine's writer thread (a blocking wait that persists meta), and
    /// blocking on it there can stall the accept path / materialization
    /// poll while peers wait out the election. The deferred stamp runs on
    /// a spawned blocking task and is awaited by every follower-stream
    /// supervisor before its first dial, so no wire frame can leave before
    /// the engine agrees with the leader-side epoch. See
    /// `LeaderHandleFactory::spawn_deferred`'s doc for why the wire
    /// protocol itself is indifferent to the timing.
    fn spawn_deferred(
        &self,
        assignment: &PartitionAssignment,
        replica_streams: Vec<(String, BusRecv, BusSend)>,
    ) -> Result<Box<dyn LeaderHandle>, ReplError> {
        self.spawn_with_epoch_mode(assignment, replica_streams, EpochStamp::Deferred)
    }
}

/// Whether `spawn_with_epoch_mode` stamps the partition's `leader_epoch`
/// synchronously before returning (`Sync` - the startup/assignment-poll
/// path, unchanged behavior) or defers it to a spawned task with the
/// supervisors awaiting it (`Deferred` - the promotion path).
#[derive(Clone, Copy)]
enum EpochStamp {
    Sync,
    Deferred,
}

impl GlueLeaderFactory {
    fn spawn_with_epoch_mode(
        &self,
        assignment: &PartitionAssignment,
        replica_streams: Vec<(String, BusRecv, BusSend)>,
        epoch_stamp: EpochStamp,
    ) -> Result<Box<dyn LeaderHandle>, ReplError> {
        // Review finding F1a: the engine may already be gone (a disable
        // racing a promotion/assignment-poll call into this factory) - an
        // `Internal` error here is the same "no coordinator, caller
        // degrades" shape every other `PartitionProvider` failure in this
        // function already produces, not a new failure class.
        let provider = self.provider.upgrade().ok_or_else(|| {
            ReplError::Internal("partition provider dropped - engine already stopped".to_string())
        })?;
        let partition = provider.partition(
            &assignment.org_id,
            &assignment.topic,
            assignment.partition,
            assignment.topic_generation,
        )?;
        reconcile_producer_marks(provider.as_ref(), assignment, &partition)?;
        // Becoming leader: this partition's `high_watermark` is now driven
        // by ack-quorum bookkeeping (`PartitionLeader::recompute_hw`), not
        // the engine's own M1 `FollowLeo` default (PLAN-M2 §1a's
        // `HwTracking` contract). Switched here, before the handle exists,
        // whatever the stamp mode: it is a plain store, and the writes of a
        // `Deferred` leader open as soon as it is attached - before its stamp
        // runs. A write landing under `FollowLeo` moves the committed offset
        // to this log's end with no follower holding it, and a copy whose
        // committed offset is past the next leader's log refuses that
        // leader's `Truncate` for good. Under `Deferred` only the epoch stamp
        // moves into `ensure_leader_epoch_stamped` below - the caller must not
        // block on the writer thread here (see `spawn_deferred`'s doc).
        // RF=1 keeps the engine's own `FollowLeo` default: with a single
        // replica the leader IS the whole ISR, so a local append is already
        // committed and `high_watermark` must track `log_end_offset`.
        // `Manual` here would freeze `high_watermark` at 0 forever, because
        // `PartitionLeader::recompute_hw` is driven ONLY by follower ACKs and
        // ISR changes and never by a local append (its own doc) - with no
        // followers, nothing would ever call it. Symptom when this was
        // unguarded: records append and the on-disk log grows, but every
        // partition reports `0-0` and the message browser stays empty, so a
        // topic with data is indistinguishable from an empty one. `stop()`
        // below already encodes exactly this rule for the reverse direction;
        // this is the missing half of that symmetry.
        if assignment.replicas.len() > 1 {
            partition.set_hw_tracking(HwTracking::Manual);
        }
        let deferred_epoch = match epoch_stamp {
            EpochStamp::Sync => {
                partition
                    .set_leader_epoch(assignment.leader_epoch)
                    .map_err(|e| ReplError::Internal(format!("set_leader_epoch: {e}")))?;
                None
            }
            EpochStamp::Deferred => Some(assignment.leader_epoch),
        };

        let acks = provider
            .topic_acks(&assignment.org_id, &assignment.topic)
            .unwrap_or(Acks::Quorum);

        let leader = PartitionLeader::new(
            assignment.instance_id.clone(),
            assignment.org_id.clone(),
            assignment.topic.clone(),
            assignment.partition,
            self.local_node_id.clone(),
            assignment.replicas.clone(),
            assignment.leader_epoch,
            assignment.topic_generation,
            acks,
            self.local_env,
            partition.clone(),
            self.config.clone(),
            Arc::clone(&self.metrics),
        );
        let leader = Arc::new(leader.with_epoch_slots(assignment.resolved_epoch_slots()));
        if let Some(rule) = provider.topic_write_rule(&assignment.org_id, &assignment.topic) {
            leader.set_copies_floor(rule.copies_floor(assignment.replicas.len()));
        }

        // Two fsyncs: off the async task, and beside the stamp rather than in
        // front of the first dial (`seed_shrink_base` says why the short
        // window before it lands is safe).
        let stopped = Arc::new(AtomicBool::new(false));
        if assignment.replicas.len() == 2 {
            let seeding = Arc::clone(&leader);
            let seeding_stopped = Arc::clone(&stopped);
            drop(seam::spawn_blocking(move || {
                seeding.seed_shrink_base(|| seeding_stopped.load(Ordering::SeqCst))
            }));
        }
        let shared = Arc::new(GlueLeaderShared {
            leader,
            writes: Mutex::new(LeaderWrites::default()),
            partition,
            replica_count: assignment.replicas.len().max(1),
            stopped,
            tasks: Mutex::new(Vec::new()),
            deferred_epoch: Mutex::new(deferred_epoch),
            stamp_lock: tokio::sync::Mutex::new(()),
            stamped: AtomicBool::new(false),
            claim_failed: AtomicBool::new(false),
            stale_epoch: AtomicU32::new(0),
            row_missing: AtomicBool::new(false),
        });

        // Kick the deferred stamp off immediately so a leader with no
        // live followers (or one whose followers are slow to dial) still
        // gets its engine epoch stamped without waiting for a supervisor
        // to come around; the supervisors' own `ensure_leader_epoch_
        // stamped` below dedupes against this via the `stamped` flag.
        if deferred_epoch.is_some() {
            let stamp_shared = Arc::clone(&shared);
            tokio::spawn(async move {
                stamp_shared.ensure_leader_epoch_stamped().await;
            });
        }

        // Every OTHER replica gets a supervisor - the reconnect loop is
        // the ONLY dialer (see `manager.rs`'s NON-NEGOTIABLE note:
        // `apply_assignment` and the promotion path hand NO streams, so a
        // dead peer's dial can never delay the registry insert). A handed
        // stream covers its supervisor's first dial attempt; a replica
        // with no handed stream gets a stream-less supervisor that dials
        // via the transport itself. Self is never a target - the leader
        // does not dial itself.
        let mut no_stream_replicas: Vec<String> = assignment
            .replicas
            .iter()
            .filter(|r| **r != self.local_node_id)
            .cloned()
            .collect();
        for (node_id, recv, send) in replica_streams {
            no_stream_replicas.retain(|r| *r != node_id);
            spawn_follower_supervisor(
                Arc::clone(&shared),
                node_id,
                Some((recv, send)),
                Weak::clone(&self.provider),
                Arc::clone(&self.transport),
                assignment.org_id.clone(),
                assignment.topic.clone(),
                assignment.partition,
            );
        }
        for node_id in no_stream_replicas {
            spawn_follower_supervisor(
                Arc::clone(&shared),
                node_id,
                None,
                Weak::clone(&self.provider),
                Arc::clone(&self.transport),
                assignment.org_id.clone(),
                assignment.topic.clone(),
                assignment.partition,
            );
        }

        Ok(Box::new(GlueLeaderHandle(shared)))
    }
}

#[derive(Default)]
struct LeaderWrites {
    open: bool,
    stopped: bool,
    /// A transfer closed the writes (`close_writes_for_transfer`) and has not
    /// opened them again.
    closed_for_transfer: bool,
}

struct GlueLeaderShared {
    leader: Arc<PartitionLeader>,
    /// Whether this handle opened leader writes and whether it was stopped,
    /// under one lock: an open racing a stop must not leave writes open
    /// after the stop returns.
    writes: Mutex<LeaderWrites>,
    partition: Partition,
    replica_count: usize,
    /// Shared with the shrink-base seed task, which skips a stopped handle.
    stopped: Arc<AtomicBool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// `Some(epoch)` while the `Deferred` epoch stamp (see `spawn_deferred`)
    /// has not been applied to the local partition yet; `None` once done or
    /// when the synchronous stamp path was used.
    deferred_epoch: Mutex<Option<u32>>,
    /// Serializes the deferred stamp so exactly one caller (the immediate
    /// task or the first supervisor) performs it while the others wait.
    stamp_lock: tokio::sync::Mutex<()>,
    stamped: AtomicBool,
    /// `claim_term` has failed and said so. It is tried again on every lease
    /// tick.
    claim_failed: AtomicBool,
    /// Highest `leader_epoch` a peer has PROVED to be newer than this
    /// node's own claim, by refusing this leader's `Hello` with
    /// `ReplReject::StaleEpoch { have }`; `0` while no peer ever has.
    ///
    /// A leader that dials out and is told "I am following epoch N, yours
    /// is older" has been handed authoritative evidence that its own
    /// leadership is finished - the epoch is minted through the ledger and
    /// only ever grows. Recorded here rather than acted on in place
    /// because the registry entry (and the decision to step down) belongs
    /// to `ReplicationManager`, which reads this on its lease tick
    /// (`check_stale_leadership`). Written from every follower supervisor,
    /// so it keeps the MAXIMUM: two peers may answer with different
    /// epochs, and the newest one is the one that matters.
    stale_epoch: AtomicU32,
    /// `LeaderHandle::take_row_missing`, set by the follower supervisors.
    row_missing: AtomicBool,
}

impl GlueLeaderShared {
    /// Applies the deferred `leader_epoch` stamp to the local partition
    /// exactly once. Idempotent and safe to call from every supervisor: the
    /// first caller performs the (blocking) engine round trip on a
    /// blocking-pool thread, concurrent callers wait on the lock and then
    /// observe `stamped`.
    async fn ensure_leader_epoch_stamped(self: &Arc<Self>) {
        if self.stamped.load(Ordering::SeqCst) {
            return;
        }
        let _guard = self.stamp_lock.lock().await;
        if self.stamped.swap(true, Ordering::SeqCst) {
            return;
        }
        let epoch = match self.deferred_epoch.lock().take() {
            Some(e) => e,
            None => return,
        };
        let partition = self.partition.clone();
        let result = seam::spawn_blocking(move || partition.set_leader_epoch(epoch)).await;
        match result {
            Ok(Ok(())) => {
                let shared = Arc::clone(self);
                let _ = seam::spawn_blocking(move || shared.claim_term()).await;
            }
            Ok(Err(e)) => {
                // The partition recognizes a term above the one this leader
                // was placed at (a promise it made as a candidate that this
                // placement then overtook): the same evidence a peer's
                // `StaleEpoch` refusal is. Recorded for the manager's lease
                // tick (`check_stale_leadership`), which steps this leader
                // down so that it stands again above the fence, instead of
                // leaving a leader whose every write is refused.
                if let tentaflow_bus::BusError::LeaderEpochStale { have, .. } = &e {
                    self.stale_epoch.fetch_max(*have, Ordering::SeqCst);
                }
                tracing::warn!(error = %e, "replication: deferred set_leader_epoch failed");
            }
            Err(e) => {
                tracing::warn!(error = %e, "replication: deferred epoch stamp task failed");
            }
        }
    }

    /// Claims this leader's term on its own log (`Partition::confirm_epoch`)
    /// at the log end: from here on its chain holds only records of this
    /// term. Its heartbeats then carry where the term begins, followers that
    /// reach it confirm it, and a majority confirming commits the
    /// earlier-term records below it without a record consumers would see
    /// (`PartitionLeader::recompute_hw`). Only the serving handle claims,
    /// once the partition recognizes the term - whichever of the two comes
    /// last runs this; a spare never serves, and the partition refuses any
    /// term but the one it has stamped. Blocking (a writer round trip and an
    /// fsync), so always on a blocking thread, never under the registry
    /// guard.
    ///
    /// Held under the `writes` lock: a `stop()` either ran before (nothing
    /// is claimed) or waits until the claim is on disk, so a stopped handle
    /// never claims afterwards.
    fn claim_term(&self) {
        let writes = self.writes.lock();
        if !writes.open || writes.stopped {
            return;
        }
        let epoch = self.leader.epoch();
        let at = self.partition.log_end_offset();
        if let Err(e) = self.partition.confirm_epoch(epoch, at) {
            if self.claim_failed.swap(true, Ordering::SeqCst) {
                return;
            }
            tracing::warn!(
                org_id = %self.leader.org_id(), topic = %self.leader.topic(),
                partition = self.leader.partition_id(), epoch, error = %e,
                "replication: failed to claim the leader's term; earlier-term records stay \
                 hidden until this succeeds or a record of this term is on a majority"
            );
        }
    }
}

/// Review finding F1a: `provider` is a `Weak` here too - a producer-mark
/// lookup is best-effort (`PartitionProvider::producer_mark_for`'s own
/// doc: "`None` when the lookup has already aged the entry out"), so an
/// engine that has since been torn down folds into that SAME "no mark"
/// case rather than needing its own error path.
fn producer_mark_lookup(
    provider: Weak<dyn PartitionProvider>,
    org: String,
    topic: String,
    partition: u32,
) -> ProducerMarkLookup {
    Arc::new(move |base_offset| OutboundBatchMeta {
        producer: provider
            .upgrade()
            .and_then(|p| p.producer_mark_for(&org, &topic, partition, base_offset)),
    })
}

/// `leader::HandledOffsetsLookup` of a DLQ partition over this node's own
/// marker store, `None` for any other partition. Best-effort like
/// `producer_mark_lookup`: a torn-down engine or an unreadable store sends
/// no markers this time, and the next stream start or lag sends them again.
fn handled_offsets_lookup(
    provider: Weak<dyn PartitionProvider>,
    org: String,
    topic: String,
    partition: u32,
) -> Option<HandledOffsetsLookup> {
    if !topic.starts_with(crate::bus::dlq::DLQ_TOPIC_PREFIX) {
        return None;
    }
    Some(Arc::new(move |earliest_offset| {
        let Some(provider) = provider.upgrade() else {
            return Vec::new();
        };
        match provider.follower_stores().discarded.discarded_offsets(
            &org,
            &topic,
            partition,
            earliest_offset,
        ) {
            Ok(offsets) => {
                let mut offsets: Vec<u64> = offsets.into_iter().collect();
                offsets.sort_unstable();
                offsets
            }
            Err(e) => {
                tracing::warn!(
                    org_id = %org, topic = %topic, partition, error = %e,
                    "replication: reading the DLQ partition's handled markers failed"
                );
                Vec::new()
            }
        }
    }))
}

/// `leader::GroupSnapshotLookup` of one partition over this node's own
/// stores. Best-effort like `handled_offsets_lookup`: a torn-down engine or an
/// unreadable store sends nothing this time, and the next stream start,
/// lag or row change sends it again.
fn group_snapshot_lookup(
    provider: Weak<dyn PartitionProvider>,
    org: String,
    topic: String,
    partition: u32,
) -> leader::GroupSnapshotLookup {
    Arc::new(move |with_commits| {
        let Some(provider) = provider.upgrade() else {
            return leader::GroupSnapshot::default();
        };
        let commits = if with_commits {
            match provider
                .follower_stores()
                .offsets
                .committed_in_partition(&org, &topic, partition)
            {
                Ok(found) => found
                    .into_iter()
                    .map(|(group, offset, attempts)| (group, partition, offset, attempts))
                    .collect(),
                Err(e) => {
                    tracing::warn!(
                        org_id = %org, topic = %topic, partition, error = %e,
                        "replication: reading the consumer groups' offsets failed"
                    );
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        leader::GroupSnapshot {
            commits,
            groups: provider.group_rows(&org, &topic),
        }
    })
}

/// One follower's reconnect-supervised stream lifecycle (module doc's
/// "DIAL DIRECTION / RECONNECT OWNERSHIP" section): runs `leader::
/// run_follower_stream` to completion, then either stops for good
/// (`Ok(())` - the `Partition`'s `subscribe_leo` sender is gone; or
/// `Err(Detached)`) or re-dials `node_id` via `transport` with backoff and
/// tries again. `initial` is the already-open stream `LeaderHandleFactory::
/// spawn` was handed for the first attempt only; every attempt after that
/// opens its own via `transport.open_stream`.
#[allow(clippy::too_many_arguments)]
fn spawn_follower_supervisor(
    shared: Arc<GlueLeaderShared>,
    node_id: String,
    initial: Option<(BusRecv, BusSend)>,
    provider: Weak<dyn PartitionProvider>,
    transport: Arc<dyn Transport>,
    org_id: String,
    topic: String,
    partition_id: u32,
) {
    let task_shared = Arc::clone(&shared);
    let task = tokio::spawn(async move {
        let shared = task_shared;
        let mut backoff = RECONNECT_BACKOFF_MIN;
        let mut pending = initial;
        // Since when the replica has refused this leader because its own
        // ledger lacks the row, and whether that was reported.
        let mut refused_since: Option<Instant> = None;
        let mut missing_reported = false;
        loop {
            if shared.stopped.load(Ordering::SeqCst) {
                return;
            }
            // Deferred promotion stamp (see `GlueLeaderFactory::
            // spawn_deferred`): no wire frame may leave this node before
            // its own partition recognizes the new leader epoch. On the
            // synchronous path this is a no-op (already stamped in
            // `spawn_with_epoch_mode`).
            shared.ensure_leader_epoch_stamped().await;
            let (recv, send) = match pending.take() {
                Some(streams) => streams,
                None => match transport.open_stream(&node_id).await {
                    Ok(streams) => streams,
                    Err(e) => {
                        tracing::debug!(
                            node_id = %node_id, error = %e,
                            "replication: leader reconnect dial failed, backing off"
                        );
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(RECONNECT_BACKOFF_MAX);
                        continue;
                    }
                },
            };

            let mark_lookup = producer_mark_lookup(
                Weak::clone(&provider),
                org_id.clone(),
                topic.clone(),
                partition_id,
            );

            let handled_lookup = handled_offsets_lookup(
                Weak::clone(&provider),
                org_id.clone(),
                topic.clone(),
                partition_id,
            );

            shared.leader.set_group_snapshot(group_snapshot_lookup(
                Weak::clone(&provider),
                org_id.clone(),
                topic.clone(),
                partition_id,
            ));

            let streaming_since = Instant::now();
            let result = leader::run_follower_stream(
                Arc::clone(&shared.leader),
                node_id.clone(),
                recv,
                send,
                Some(mark_lookup),
                handled_lookup,
            )
            .await;
            let end_reason = match &result {
                Ok(()) => "partition closed".to_string(),
                Err(e) => e.to_string(),
            };
            shared.leader.remove_follower(&node_id, &end_reason);

            match result {
                Ok(()) => return,
                Err(FollowerStreamError::Detached) => return,
                Err(e) => {
                    if shared.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    // A peer refusing this leader's `Hello` with a NEWER
                    // epoch is proof this node's leadership is over - the
                    // epoch was minted through the ledger and only grows.
                    // Without recording it, a restarted ex-leader whose own
                    // ledger copy is still behind dials every peer, collects
                    // this refusal, sleeps on backoff and keeps serving as
                    // `Leader` forever, accepting writes no replica will
                    // ever see (measured in `tests/
                    // process_three_node_bus_failover.rs`'s chaos phase 5:
                    // `ROLE Leader { epoch: 2 }` for the whole 30 s rejoin
                    // window while both peers answered `StaleEpoch { have:
                    // 3 }` / `NotAReplica`). `ReplicationManager::
                    // check_stale_leadership` owns the actual step-down.
                    if let FollowerStreamError::Rejected(ReplReject::StaleEpoch { have }) = &e {
                        shared.stale_epoch.fetch_max(*have, Ordering::SeqCst);
                    }
                    if let FollowerStreamError::Rejected(
                        ReplReject::TopicUnknown
                        | ReplReject::NotAReplica
                        | ReplReject::EpochAheadOfLedger { .. },
                    ) = &e
                    {
                        let since = *refused_since.get_or_insert_with(Instant::now);
                        if !missing_reported && since.elapsed() >= ROW_LOST_AFTER {
                            missing_reported = true;
                            shared.row_missing.store(true, Ordering::SeqCst);
                        }
                    } else {
                        refused_since = None;
                    }
                    // `info`, not `debug`: while the stream is down this
                    // replica contributes nothing to `acks`, so a quorum
                    // publish stalling here must leave a readable trace.
                    // Rate-bounded by the reconnect backoff below.
                    tracing::info!(
                        org_id = %org_id, topic = %topic, partition = partition_id,
                        node_id = %node_id, error = %e,
                        "replication: leader follower-stream ended, reconnecting"
                    );
                    backoff = backoff_after_stream(backoff, streaming_since.elapsed());
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(RECONNECT_BACKOFF_MAX);
                }
            }
        }
    });
    shared.tasks.lock().push(task);
}

struct GlueLeaderHandle(Arc<GlueLeaderShared>);

impl LeaderHandle for GlueLeaderHandle {
    fn isr(&self) -> Vec<String> {
        self.0.leader.isr_members()
    }

    fn observed_stale_epoch(&self) -> Option<u32> {
        match self.0.stale_epoch.load(Ordering::SeqCst) {
            0 => None,
            e => Some(e),
        }
    }

    fn take_row_missing(&self) -> bool {
        self.0.row_missing.swap(false, Ordering::SeqCst)
    }

    fn holds_quorum_lease(&self) -> bool {
        self.0.leader.has_quorum_lease()
    }

    fn log_stopped(&self) -> bool {
        self.0.leader.log_stopped()
    }

    fn alone_cleared(&self) -> bool {
        self.0.leader.alone_cleared()
    }

    fn set_alone_cleared(&self, cleared: bool) {
        self.0.leader.set_alone_cleared(cleared);
    }

    fn shrink_seq(&self) -> u64 {
        self.0.leader.shrink_seq()
    }

    fn follower_leaving(&self, node_id: &str) -> bool {
        self.0.leader.follower_leaving(node_id)
    }

    fn grant_alone_if_unshrunk(&self, seq: u64) -> bool {
        self.0.leader.grant_alone_if_unshrunk(seq)
    }

    fn replica_ack_age(&self, node_id: &str) -> Option<Duration> {
        self.0
            .leader
            .follower_state(node_id)
            .map(|state| state.last_ack_at.elapsed())
    }

    fn set_copies_floor(&self, copies: u32) {
        self.0.leader.set_copies_floor(copies);
    }

    fn replica_progress(&self, node_id: &str) -> Option<ReplicaProgress> {
        // B3: a replica that has not confirmed a cut has no known position
        // (`PartitionLeader::transfer_progress`), so a transfer to it is
        // refused until it does.
        self.0
            .leader
            .transfer_progress(node_id)
            .map(|(leo, in_flight_bytes)| ReplicaProgress {
                leo,
                in_flight_bytes,
            })
    }

    fn flush_groups_to(&self, node: &str, within: Duration) {
        let until = Instant::now() + within;
        loop {
            // Asked again each round: a change noted just before is read by
            // the stream after the first request has been served.
            self.0.leader.request_offsets_flush();
            if self.0.leader.groups_flushed_to(node) {
                return;
            }
            if Instant::now() >= until {
                tracing::warn!(
                    node,
                    "replication: the consumer-group rows did not reach the transfer's target in time"
                );
                return;
            }
            seam::sleep(Duration::from_millis(10));
        }
    }

    fn open_writes(&self) {
        let mut writes = self.0.writes.lock();
        if !writes.stopped && !writes.open {
            self.0.partition.open_leader_writes();
            writes.open = true;
        }
    }

    fn claim_term(&self) {
        let shared = Arc::clone(&self.0);
        seam::spawn_blocking(move || shared.claim_term());
    }

    /// Under the `writes` lock `stop()` takes: the close goes through the
    /// partition's writer thread, so an append already queued either lands
    /// before it returns or is refused with `LeaderWritesClosed`, and none
    /// lands after.
    fn close_writes_for_transfer(&self) -> bool {
        let mut writes = self.0.writes.lock();
        if writes.stopped || !writes.open {
            return false;
        }
        match self.0.partition.close_leader_writes() {
            Ok(()) => {
                writes.open = false;
                writes.closed_for_transfer = true;
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "replication: closing leader writes for a transfer failed");
                false
            }
        }
    }

    fn reopen_writes_after_transfer(&self) {
        let mut writes = self.0.writes.lock();
        if writes.closed_for_transfer && !writes.stopped && !writes.open {
            self.0.partition.open_leader_writes();
            writes.open = true;
        }
        writes.closed_for_transfer = false;
    }

    fn log_epoch(&self) -> u32 {
        self.0.leader.log_epoch()
    }

    fn committed_offset(&self) -> u64 {
        self.0.leader.committed_offset()
    }

    /// T1's finding (4): every OTHER replica not currently in the live
    /// ISR, with a human-readable reason (K-M2-2/PLAN-M2 §1f's
    /// `BusReplicaLagWire`) - computed live from `PartitionLeader`'s own
    /// per-follower bookkeeping (`follower_state`) rather than cached off
    /// a transient `IsrEvent`, so a subscriber that misses one broadcast
    /// still sees the correct CURRENT reason on the next `snapshot()`
    /// call. A replica this leader has never seen a `Hello` from (or
    /// whose stream already ended and was `remove_follower`'d) has no
    /// `FollowerState` at all - reported as `"disconnected"` rather than
    /// silently omitted, since it is still a member of the replica set.
    fn lagging(&self) -> Vec<ReplicaLagInfo> {
        let leader = &self.0.leader;
        let config = leader.config();
        leader
            .replicas()
            .iter()
            .filter(|node_id| node_id.as_str() != leader.local_node_id())
            .filter_map(|node_id| match leader.follower_state(node_id) {
                Some(fs) if fs.in_isr => None,
                Some(fs) => {
                    let lag_ms = Instant::now()
                        .saturating_duration_since(fs.last_ack_at)
                        .as_millis() as u64;
                    let reason = if fs.lag_bytes > config.replica_lag_max_bytes {
                        format!(
                            "lag_bytes={} exceeds max_bytes={}",
                            fs.lag_bytes, config.replica_lag_max_bytes
                        )
                    } else {
                        format!(
                            "ack_stale_ms={} exceeds max_ms={}",
                            lag_ms, config.replica_lag_max_ms
                        )
                    };
                    Some(ReplicaLagInfo {
                        node_id: node_id.clone(),
                        lag_bytes: fs.lag_bytes,
                        lag_ms,
                        reason,
                    })
                }
                None => Some(ReplicaLagInfo {
                    node_id: node_id.clone(),
                    lag_bytes: 0,
                    lag_ms: 0,
                    reason: "disconnected".to_string(),
                }),
            })
            .collect()
    }

    fn high_watermark(&self) -> u64 {
        self.0.leader.high_watermark()
    }

    fn log_end_offset(&self) -> u64 {
        self.0.leader.log_end_offset()
    }

    fn truncation_count(&self) -> u64 {
        self.0.partition.truncation_count()
    }

    /// Blocks the CALLING (non-async) thread in `PartitionLeader::
    /// await_acks_blocking` - PLAN-M2 §1e's `ReplicationCoordinator::
    /// await_acks` is a synchronous trait method on `BusService::publish`'s
    /// synchronous path. A plain condvar wait: no thread, no runtime and no
    /// Tokio awareness per call, so it can neither trip a "blocking inside a
    /// runtime" panic nor starve on a busy worker pool the way
    /// `block_in_place` + `Handle::block_on` was observed to.
    fn await_acks(&self, next_offset: u64, required: u32, timeout: Duration) -> AckOutcome {
        self.0
            .leader
            .await_acks_blocking(next_offset, required, timeout)
    }

    fn note_offset_commit(&self, group: &str, _partition: u32, offset: u64, attempts: u32) {
        self.0.leader.note_offset_commit(group, offset, attempts);
    }

    fn note_offset_discarded(&self, offset: u64) {
        self.0.leader.note_offset_discarded(offset);
    }

    fn note_groups_changed(&self) {
        self.0.leader.note_groups_changed();
    }

    fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        // First: every demotion - a newer or equal-epoch leader's Hello, a
        // step-down, a rebuild - ends here, and a publish admitted while this
        // handle served must not land once it has. Only what `open_writes`
        // opened, once.
        {
            let mut writes = self.0.writes.lock();
            writes.stopped = true;
            if std::mem::take(&mut writes.open) {
                if let Err(e) = self.0.partition.close_leader_writes() {
                    tracing::warn!(error = %e, "replication: closing leader writes on stop failed");
                }
            }
        }
        for task in self.0.tasks.lock().drain(..) {
            task.abort();
        }
        // With every stream task gone no ack can arrive through this
        // leader; a publish still waiting on it fails now instead of at its
        // timeout.
        self.0.leader.close_ack_waiters();
        // PLAN-M2 §1e item 1: only a single-replica (RF=1) partition
        // reverts to the engine's own M1 `FollowLeo` default on stop - a
        // multi-replica partition stopping here means a NEW leader is
        // about to (or already did) take over feeding, and that new
        // leader's own `spawn` will set `HwTracking::Manual` again; there
        // is no window where reverting to `FollowLeo` here is correct for
        // RF>1 (it would let the engine's own local-append auto-bump race
        // ahead of whatever quorum state the new leader inherits).
        if self.0.replica_count <= 1 {
            self.0.partition.set_hw_tracking(HwTracking::FollowLeo);
        }
        // `init::stop`'s "flush" half: best-effort - a failed flush here
        // just means the NEXT periodic `hw_persist_interval`/roll/shutdown
        // flush (`tentaflow-bus`'s own `meta.rs` doc) picks it up instead;
        // never worth failing shutdown over.
        let _ = self.0.partition.flush_meta();
    }
}

// ===== Follower-side glue ====================================================

/// `FollowerRunnerFactory` impl over `follower::run_follower_stream`. One
/// instance per node.
pub struct GlueFollowerFactory {
    local_node_id: String,
    local_env: NodeEnvironment,
    /// Review finding F1a - see `GlueLeaderFactory::provider`'s doc for why
    /// this must be `Weak`, not `Arc`.
    provider: Weak<dyn PartitionProvider>,
    config: FollowerConfig,
    restart_stand_grace: Duration,
    lone_candidate_probe: Duration,
    alone_after: Duration,
    /// Per partition incarnation: whether this process has seen the local log
    /// reach the leader's high watermark, or has led it
    /// (`FollowerRunnerFactory::caught_up_since_start`).
    caught_up: dashmap::DashMap<String, CaughtUp>,
    /// Where the records a leader's `Truncate` cuts off a copy are reported.
    audit: Option<Arc<dyn super::manager::ReplAudit>>,
}

fn caught_up_key(assignment: &PartitionAssignment) -> String {
    format!(
        "{}/{}/{}/{}",
        assignment.org_id, assignment.topic, assignment.partition, assignment.topic_generation
    )
}

impl GlueFollowerFactory {
    pub fn new(
        local_node_id: impl Into<String>,
        local_env: NodeEnvironment,
        provider: Arc<dyn PartitionProvider>,
        config: FollowerConfig,
    ) -> Self {
        Self {
            local_node_id: local_node_id.into(),
            local_env,
            provider: Arc::downgrade(&provider),
            config,
            restart_stand_grace: RESTART_STAND_GRACE,
            lone_candidate_probe: LONE_CANDIDATE_PROBE,
            alone_after: super::manager::ALONE_AFTER,
            caught_up: dashmap::DashMap::new(),
            audit: None,
        }
    }

    /// Reports through `audit` the records a leader's `Truncate` cuts off a
    /// copy this factory runs (`ReplAudit::tail_discarded`).
    pub fn with_audit(mut self, audit: Arc<dyn super::manager::ReplAudit>) -> Self {
        self.audit = Some(audit);
        self
    }

    fn discard_reporter(&self, assignment: &PartitionAssignment) -> super::follower::TailDiscard {
        let Some(audit) = self.audit.clone() else {
            return Default::default();
        };
        let (org, topic, partition) = (
            assignment.org_id.clone(),
            assignment.topic.clone(),
            assignment.partition,
        );
        super::follower::TailDiscard::new(move |discarded, new_leo| {
            audit.tail_discarded(&org, &topic, partition, discarded, new_leo)
        })
    }

    fn caught_up_flag(&self, assignment: &PartitionAssignment) -> CaughtUp {
        self.caught_up
            .entry(caught_up_key(assignment))
            .or_default()
            .clone()
    }

    /// Replaces `T_alone`, how long a peer must be out of reach of the whole
    /// mesh before a replica acts without it (`ReplicationManager::
    /// check_alone_rules`).
    pub fn with_alone_after(mut self, alone_after: Duration) -> Self {
        self.alone_after = alone_after;
        self
    }

    /// Replaces the delays before a replica no other replica answered stands
    /// (`restart_stand_grace`, `lone_candidate_probe`); a cluster built in
    /// one go by a test has no restart to wait out.
    pub fn with_stand_delays(mut self, restart_stand_grace: Duration, probe: Duration) -> Self {
        self.restart_stand_grace = restart_stand_grace;
        self.lone_candidate_probe = probe;
        self
    }
}

impl GlueFollowerFactory {
    fn open_partition(&self, assignment: &PartitionAssignment) -> Result<Partition, ReplError> {
        let provider = self.provider.upgrade().ok_or_else(|| {
            ReplError::Internal("partition provider dropped - engine already stopped".to_string())
        })?;
        let partition = provider.partition(
            &assignment.org_id,
            &assignment.topic,
            assignment.partition,
            assignment.topic_generation,
        )?;
        reconcile_producer_marks(provider.as_ref(), assignment, &partition)?;
        Ok(partition)
    }
}

/// Retracts the producer marks the log no longer backs: a mark whose batch
/// starts at or above the log end. A cut (`Truncate`, the cut to the
/// committed offset) does it itself, but a failed or missed one, a torn tail
/// that `Partition::open` dropped, or an `acks=leader` truncation leave marks
/// above the log, and a replay would then skip records that are gone. Done
/// whenever a partition is handed to a leader or follower stream, so such a
/// mark does not outlive the next reopen. Cheap: a prefix scan of the
/// partition's own marks.
fn reconcile_producer_marks(
    provider: &dyn PartitionProvider,
    assignment: &PartitionAssignment,
    partition: &Partition,
) -> Result<(), ReplError> {
    provider
        .follower_stores()
        .producer_seq
        .retract_to(
            &assignment.org_id,
            &assignment.topic,
            assignment.partition,
            partition.log_end_offset(),
        )
        .map(|_| ())
        .map_err(|e| ReplError::Internal(format!("reconciling the producer marks: {e}")))
}

fn log_position(partition: &Partition) -> LogPosition {
    let (epoch, leo) = partition.log_end();
    LogPosition {
        epoch,
        leo,
        committed: partition.committed_offset(),
    }
}

impl FollowerRunnerFactory for GlueFollowerFactory {
    fn undialed_lease(&self) -> Duration {
        self.config.leader_lease + RECONNECT_BACKOFF_MAX + UNDIALED_CONNECT_MARGIN
    }

    fn restart_stand_grace(&self) -> Duration {
        self.restart_stand_grace
    }

    fn caught_up_since_start(&self, assignment: &PartitionAssignment) -> bool {
        self.caught_up_flag(assignment)
            .holds_for(assignment.leader_epoch)
    }

    fn note_led(&self, assignment: &PartitionAssignment) {
        self.caught_up_flag(assignment).set(assignment.leader_epoch);
    }

    fn forget_caught_up(&self, assignment: &PartitionAssignment) {
        self.caught_up.remove(&caught_up_key(assignment));
    }

    fn lone_candidate_probe(&self) -> Duration {
        self.lone_candidate_probe
    }

    fn alone_after(&self) -> Duration {
        self.alone_after
    }

    fn revoke_caught_up(&self, assignment: &PartitionAssignment, epoch: u32, shrink: u64) {
        self.caught_up_flag(assignment).revoke(epoch, shrink);
    }

    fn local_log_position(
        &self,
        assignment: &PartitionAssignment,
    ) -> Result<LogPosition, ReplError> {
        let partition = self.open_partition(assignment)?;
        if partition.has_stopped() {
            return Err(ReplError::Internal(
                "the partition stopped after a disk error; a restart of the node opens it again"
                    .to_string(),
            ));
        }
        Ok(log_position(&partition))
    }

    fn leader_lease(&self) -> Duration {
        self.config.leader_lease
    }

    /// A quarter of the lease: long enough that replicas whose leases ran
    /// out together rarely ask in the same instant, short against the
    /// failover the lease already costs.
    fn election_stagger(&self) -> Duration {
        self.config.leader_lease / 4
    }

    fn fence_to_epoch(
        &self,
        assignment: &PartitionAssignment,
        epoch: u32,
    ) -> Result<u32, ReplError> {
        let partition = self.open_partition(assignment)?;
        match partition.set_leader_epoch(epoch) {
            // Raised on the writer thread, so no append of an earlier term
            // lands once this returns.
            Ok(()) | Err(tentaflow_bus::BusError::LeaderEpochStale { .. }) => {
                Ok(partition.leader_epoch())
            }
            Err(e) => Err(ReplError::Internal(format!(
                "fencing the partition at epoch {epoch}: {e}"
            ))),
        }
    }

    fn fence_for_change(
        &self,
        assignment: &PartitionAssignment,
        epoch: u32,
    ) -> Result<Option<LogPosition>, ReplError> {
        let partition = self.open_partition(assignment)?;
        if partition.leader_epoch() >= epoch || self.fence_to_epoch(assignment, epoch)? > epoch {
            return Ok(None);
        }
        Ok(Some(log_position(&partition)))
    }

    fn store_set_change(
        &self,
        assignment: &PartitionAssignment,
        record: &[u8],
    ) -> Result<(), ReplError> {
        self.open_partition(assignment)?
            .store_set_change(record)
            .map_err(|e| ReplError::Internal(format!("storing the replica-set change: {e}")))
    }

    fn load_set_change(
        &self,
        assignment: &PartitionAssignment,
    ) -> Result<Option<Vec<u8>>, ReplError> {
        let provider = self.provider.upgrade().ok_or_else(|| {
            ReplError::Internal("partition provider dropped - engine already stopped".to_string())
        })?;
        let Some(dir) =
            provider.partition_dir(&assignment.org_id, &assignment.topic, assignment.partition)
        else {
            return Ok(None);
        };
        tentaflow_bus::meta::read_set_change(&dir)
            .map_err(|e| ReplError::Internal(format!("reading the replica-set change: {e}")))
    }

    fn spawn(
        &self,
        assignment: &PartitionAssignment,
        hello: ReplHello,
        leader_recv: BusRecv,
        leader_send: BusSend,
    ) -> Result<Box<dyn FollowerRunner>, ReplError> {
        let provider = self.provider.upgrade().ok_or_else(|| {
            ReplError::Internal("partition provider dropped - engine already stopped".to_string())
        })?;
        let partition = provider.partition(
            &assignment.org_id,
            &assignment.topic,
            assignment.partition,
            assignment.topic_generation,
        )?;
        // Becoming (or staying) a follower: `high_watermark` follows the
        // leader's `Batch.hw`/`Heartbeat.hw`, never the engine's own local
        // `FollowLeo` auto-bump (PLAN-M2 §1a `HwTracking` contract).
        partition.set_hw_tracking(HwTracking::Manual);
        let partition = Arc::new(partition);
        let stores = provider.follower_stores();
        let leader_isr = LeaderIsr::default();
        let expected = ExpectedLeader {
            org_id: assignment.org_id.clone(),
            topic: assignment.topic.clone(),
            partition: assignment.partition,
            local_node_id: self.local_node_id.clone(),
            leader_isr: leader_isr.clone(),
            caught_up: self.caught_up_flag(assignment),
            discarded: self.discard_reporter(assignment),
        };

        let disconnect_hint = Arc::new(Notify::new());
        let lease_expired = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let last_reject = Arc::new(Mutex::new(None::<ReplReject>));

        // The accepted `Hello` just arrived on this stream: that is the first
        // frame of the leader's this runner has seen.
        let last_frame = Arc::new(Mutex::new(Some(Instant::now())));
        let leader_recv = StampedReader {
            inner: leader_recv,
            last_read: Arc::clone(&last_frame),
        };

        let task_partition = Arc::clone(&partition);
        let task_disconnect_hint = Arc::clone(&disconnect_hint);
        let task_lease_expired = Arc::clone(&lease_expired);
        let task_last_reject = Arc::clone(&last_reject);
        let local_env = self.local_env;
        let config = self.config;
        let leader_lease = config.leader_lease;
        let node_id = assignment.leader_node_id.clone();

        let task = tokio::spawn(async move {
            // `hello` is the SAME `Hello` `ReplicationManager::accept_stream`
            // already read off `leader_recv` to route the stream here -
            // `run_follower_stream_with_hello`, not `run_follower_stream`,
            // so this never reads a second `Hello` the leader is never
            // going to send (wave-3, agent G2's fix for the double-read
            // bug T1 found end-to-end).
            let exit = follower::run_follower_stream_with_hello(
                hello,
                leader_recv,
                leader_send,
                task_partition,
                stores,
                local_env,
                expected,
                config,
                task_disconnect_hint,
            )
            .await;
            match &exit {
                Ok(FollowerExit::LeaseExpired) => {
                    task_lease_expired.store(true, Ordering::SeqCst);
                    tracing::info!(
                        leader = %node_id,
                        "replication: follower stream ended: nothing came from the leader within its lease"
                    );
                }
                Ok(FollowerExit::HelloRejected { reject, .. }) => {
                    // Surfaced via `FollowerRunner::last_hello_reject` for
                    // the manager's accept path and diagnostics (P8: the
                    // rejected Hello's own epoch tells the manager whether
                    // its own claim is now stale).
                    *task_last_reject.lock() = Some(reject.clone());
                    // `info`: why a copy stopped following is what an
                    // operator reads when its in-sync set shrinks (O-3).
                    tracing::info!(
                        leader = %node_id,
                        reject = ?reject,
                        "replication: follower stream rejected the leader's Hello"
                    );
                }
                // A stream that DIES is the same fact as a lease that expires,
                // stated sooner: the leader half of this bidi pair is gone, and
                // this node is still a `Follower` for this assignment, so the
                // authority it was following no longer exists to refresh
                // anything. Without this the flag stayed `false` - it was only
                // ever set on `Ok(LeaseExpired)`, which requires a still-alive
                // stream to wait out `leader_lease_ms` - while a graceful leader
                // stop closes the stream and produces `Err(transport EOF)`
                // instead, so `check_leases` (the ONLY election trigger) found
                // nothing due and a stopped leader was never replaced. Measured
                // as both surviving replicas still at
                // `Follower { leader_node_id: "A", epoch: 1 }` for the whole
                // election budget after A's own `shutdown()`.
                //
                // This is a wake-up, not a verdict: `check_leases` still gates
                // on `role == Follower` + still-in-ISR + no attempt in flight,
                // and an intentional teardown never reaches here - `stop()`
                // aborts this task before the match runs. After `EpochFenced`,
                // `HelloRejected` and `OffsetGap` the leader, or a newer one,
                // is expected to dial again, so they get the lease to do it in
                // (below). `Detached` stays quiet: the topic is gone.
                Err(e) => {
                    task_lease_expired.store(true, Ordering::SeqCst);
                    tracing::warn!(leader = %node_id, error = %e, "replication: follower stream error");
                }
                // A deleted topic ends its streams on purpose; every other
                // end is a reason this copy stopped following (O-3).
                Ok(FollowerExit::Detached) => {
                    tracing::debug!(leader = %node_id, "replication: follower stream ended: partition detached");
                }
                Ok(other) => {
                    tracing::info!(leader = %node_id, exit = ?other, "replication: follower stream ended");
                }
            }
            // Whatever ended the stream, no leader is heard on it any more. The
            // term that refused this one may be a mere promise to a candidate
            // that never won, so a runner that went on vouching for its leader
            // would keep this node from standing, and every node that asks it
            // (`ReplLeoReply::leader_alive`), for good. A leader that does dial
            // replaces this runner and aborts the wait.
            if !matches!(exit, Ok(FollowerExit::Detached)) {
                tokio::time::sleep(leader_lease).await;
                task_lease_expired.store(true, Ordering::SeqCst);
            }
        });

        Ok(Box::new(GlueFollowerRunner {
            partition,
            disconnect_hint,
            lease_expired,
            last_reject,
            last_frame,
            leader_isr,
            stopped,
            task: Mutex::new(Some(task)),
        }))
    }
}

/// A leader stream's reader that notes when bytes last arrived on it, which
/// is what `FollowerRunner::last_frame_age` reports: the leader is heard from
/// whenever it sends a batch, a heartbeat or any other frame.
struct StampedReader<R> {
    inner: R,
    last_read: Arc<Mutex<Option<Instant>>>,
}

impl<R: AsyncRead + Unpin> AsyncRead for StampedReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if matches!(poll, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            *self.last_read.lock() = Some(Instant::now());
        }
        poll
    }
}

struct GlueFollowerRunner {
    partition: Arc<Partition>,
    disconnect_hint: Arc<Notify>,
    lease_expired: Arc<AtomicBool>,
    last_reject: Arc<Mutex<Option<ReplReject>>>,
    last_frame: Arc<Mutex<Option<Instant>>>,
    leader_isr: LeaderIsr,
    #[allow(dead_code)]
    // reserved: mirrors `GlueLeaderShared::stopped`'s shape for symmetry/future use.
    stopped: Arc<AtomicBool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl FollowerRunner for GlueFollowerRunner {
    fn leo(&self) -> u64 {
        self.partition.log_end_offset()
    }

    fn hw(&self) -> u64 {
        self.partition.high_watermark()
    }

    fn lease_expired(&self) -> bool {
        self.lease_expired.load(Ordering::SeqCst)
    }

    fn log_end(&self) -> (u32, u64) {
        self.partition.log_end()
    }

    fn committed(&self) -> u64 {
        self.partition.committed_offset()
    }

    fn log_stopped(&self) -> bool {
        self.partition.has_stopped()
    }

    fn mark_leader_disconnected(&self) {
        self.disconnect_hint.notify_one();
    }

    fn last_hello_reject(&self) -> Option<ReplReject> {
        self.last_reject.lock().clone()
    }

    fn last_frame_age(&self) -> Option<Duration> {
        self.last_frame.lock().map(|at| at.elapsed())
    }

    fn leader_isr(&self) -> Option<Vec<String>> {
        self.leader_isr.get()
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(task) = self.task.lock().take() {
            task.abort();
        }
        // See `GlueLeaderHandle::stop`'s identical best-effort flush note.
        let _ = self.partition.flush_meta();
    }
}

// ===== Audit ==================================================================

/// Real `ReplAudit`: writes `bus.leader.failover` rows to `repository::
/// log_audit` per the EXACT contract `dispatch/bus.rs`'s
/// `BUS_FAILOVER_AUDIT_ACTION` doc specifies (agent P). `transfer` is
/// deliberately a NO-OP - see its own doc for why making it real would
/// double-write, not add coverage.
pub struct AuditLogReplAudit {
    db: DbPool,
    local_node_id: String,
    /// plan-app-platform §1.6: which TentaBus instance's failovers this
    /// writes. Empty when the caller named none (`new`), in which case the
    /// row carries the literal `-` - the same "no value" token the
    /// contract already uses for `from_node`.
    instance_id: String,
}

impl AuditLogReplAudit {
    /// Instance-ANONYMOUS constructor, for callers with no instance id in
    /// scope (this file's own tests, benches). Its rows carry
    /// `instance_id=-`: honest, but not enough to tell two instances'
    /// failovers apart on a node running several - anything wiring a real
    /// `ReplicationManager` should use `for_instance`.
    pub fn new(db: DbPool, local_node_id: impl Into<String>) -> Self {
        Self::for_instance(db, local_node_id, "")
    }

    /// plan-app-platform §1.6: names the TentaBus instance these rows
    /// belong to. Nothing else on a `bus.leader.failover` row is
    /// instance-scoped - `resource` is the topic and `node_id` is the new
    /// leader, and two instances on one node can host the very same
    /// org/topic/partition triple - so `instance_id` in `details` is the
    /// only thing that separates their failovers in the audit log.
    pub fn for_instance(
        db: DbPool,
        local_node_id: impl Into<String>,
        instance_id: impl Into<String>,
    ) -> Self {
        Self {
            db,
            local_node_id: local_node_id.into(),
            instance_id: instance_id.into(),
        }
    }
}

impl ReplAudit for AuditLogReplAudit {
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
    ) {
        // `instance_id` LEADS - the same leading identity component
        // `ReplHello` puts first, and it keeps `reason` the contract's
        // trailing field (`ReplAudit::failover`'s own doc). Adding a key is
        // safe for every existing reader: `dispatch/bus.rs`'s
        // `parse_audit_kv` collects the whole `details` string into a map
        // and looks up the fields it wants by name, so both the extra key
        // and the order are ignored there.
        let details = format!(
            "instance_id={instance} org_id={org} partition={partition} from_node={from} \
             from_epoch={from_epoch} to_epoch={to_epoch} duration_ms={duration_ms} \
             reason={reason}",
            instance = if self.instance_id.is_empty() {
                "-"
            } else {
                self.instance_id.as_str()
            },
            from = from_node.unwrap_or("-"),
        );
        let _ = crate::db::repository::log_audit(
            &self.db,
            None,
            None,
            BUS_FAILOVER_AUDIT_ACTION,
            Some(topic),
            Some(&details),
            None,
            Some(to_node),
        );
        let _ = &self.local_node_id; // reserved for a future node-scoped variant of this row
    }

    /// NO-OP. `dispatch/bus.rs`'s `leader_transfer_v1` admin handler
    /// (agent P) already writes exactly one `bus.leader.transfer` row per
    /// call, unconditionally, right after `ReplicationCoordinator::
    /// transfer_leader` returns `Ok` - and `ReplicationManager::
    /// transfer_leader` (`manager.rs`) is that handler's ONLY production
    /// call path (there is no autonomous/coordinator-initiated transfer
    /// trigger anywhere in this build, unlike `failover`, whose sole
    /// trigger - a lease-expiry election - has no RPC-layer writer at
    /// all). Making this real would therefore double every transfer's
    /// audit trail, not add a row for a path that currently has none.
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
        org: &str,
        topic: &str,
        partition: u32,
        node_id: &str,
        epoch: u32,
        copies: usize,
    ) {
        let details = format!(
            "instance_id={instance} org_id={org} partition={partition} node_id={node_id} \
             epoch={epoch} copies={copies} reason=env_change",
            instance = if self.instance_id.is_empty() {
                "-"
            } else {
                self.instance_id.as_str()
            },
        );
        let _ = crate::db::repository::log_audit(
            &self.db,
            None,
            None,
            "bus.replica.removed",
            Some(topic),
            Some(&details),
            None,
            Some(&self.local_node_id),
        );
    }

    fn tail_discarded(&self, org: &str, topic: &str, partition: u32, discarded: u64, new_leo: u64) {
        let details = format!(
            "instance_id={instance} org_id={org} partition={partition} discarded={discarded} \
             new_leo={new_leo}",
            instance = if self.instance_id.is_empty() {
                "-"
            } else {
                self.instance_id.as_str()
            },
        );
        let _ = crate::db::repository::log_audit(
            &self.db,
            None,
            None,
            "bus.leader.tail_discarded",
            Some(topic),
            Some(&details),
            None,
            Some(&self.local_node_id),
        );
    }

    fn alone_refused(&self, org: &str, topic: &str, partition: u32, peer: &str, refused_s: u64) {
        let details = format!(
            "instance_id={instance} org_id={org} partition={partition} peer={peer} \
             refused_s={refused_s}",
            instance = if self.instance_id.is_empty() {
                "-"
            } else {
                self.instance_id.as_str()
            },
        );
        let _ = crate::db::repository::log_audit(
            &self.db,
            None,
            None,
            "bus.leader.alone_refused",
            Some(topic),
            Some(&details),
            None,
            Some(&self.local_node_id),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashMap as StdHashMap;

    use crate::bus::dlq::DiscardStore;
    use crate::bus::groups::GroupOffsetStore;
    use crate::bus::producer::{ProducerIdentity, ProducerSeqStore};
    use tentaflow_bus::{Durability, RollPolicy};
    use tokio::io::split;

    fn parse_audit_kv(details: &str) -> StdHashMap<&str, &str> {
        details
            .split_whitespace()
            .filter_map(|tok| tok.split_once('='))
            .collect()
    }

    // ---- fakes ---------------------------------------------------------

    /// One NODE's `PartitionProvider`: its own temp-dir-backed engine
    /// partitions and fjall stores, keyed by (org, topic, partition) -
    /// enough to stand in for `BusService` (agent S, the real implementor)
    /// without depending on it at all (that crate-internal circular
    /// dependency is exactly what `PartitionProvider` exists to avoid, per
    /// this file's module doc). A real cluster is N separate `BusService`
    /// processes, each with its own on-disk partition directories under
    /// its own `TENTAFLOW_HOME` - this fake mirrors that by giving EACH
    /// simulated node (leader, f1, f2 below) its OWN `FakeNodeProvider`
    /// instance, never a shared one: sharing one across nodes would make
    /// "replication" trivially true (leader and follower reading the same
    /// underlying directory) instead of actually exercising the wire path.
    struct FakeNodeProvider {
        _dirs: Vec<tempfile::TempDir>,
        partitions: Mutex<StdHashMap<(String, String, u32), Partition>>,
        stores: FollowerStores,
        acks: Mutex<StdHashMap<(String, String), Acks>>,
    }

    impl FakeNodeProvider {
        fn new() -> Arc<Self> {
            let store_dir = tempfile::tempdir().expect("temp dir");
            let db = fjall::Database::builder(store_dir.path())
                .open()
                .expect("open fjall db");
            let stores = FollowerStores {
                offsets: Arc::new(GroupOffsetStore::open(&db).unwrap()),
                discarded: Arc::new(DiscardStore::open(&db).unwrap()),
                producer_seq: Arc::new(ProducerSeqStore::open(&db).unwrap()),
                groups: None,
            };
            Arc::new(Self {
                _dirs: vec![store_dir],
                partitions: Mutex::new(StdHashMap::new()),
                stores,
                acks: Mutex::new(StdHashMap::new()),
            })
        }
    }

    impl PartitionProvider for FakeNodeProvider {
        fn instance_id(&self) -> &str {
            "tentabus-00000001"
        }

        fn partition(
            &self,
            org: &str,
            topic: &str,
            partition: u32,
            _topic_generation: u64,
        ) -> Result<Partition, ReplError> {
            let key = (org.to_string(), topic.to_string(), partition);
            let mut guard = self.partitions.lock();
            if let Some(p) = guard.get(&key) {
                return Ok(p.clone());
            }
            let dir = tempfile::tempdir().expect("temp dir");
            // `Durability::Os` (no explicit fsync): this fake exercises
            // replication WIRING/logic, not the engine's own durability
            // guarantees (`tentaflow-bus`'s own tests own that) - 100+
            // sequential, individually-awaited appends across 3 partitions
            // per `leader_and_two_followers_...` below would otherwise pay
            // for 100+ real fsyncs serially, at the mercy of whatever else
            // is contending for this host's disk at the time.
            let part = Partition::open(dir.path(), RollPolicy::default(), Durability::Os, 8)
                .map_err(|e| ReplError::Internal(e.to_string()))?;
            // Leaked deliberately: the partition directory must outlive
            // this fake's own lifetime for the duration of the test
            // process, and `Partition::open` already holds an exclusive
            // lock on it - the OS reclaims the tmp dir at process exit
            // like every other test in this crate that does this.
            std::mem::forget(dir);
            guard.insert(key, part.clone());
            Ok(part)
        }

        fn follower_stores(&self) -> FollowerStores {
            self.stores.clone()
        }

        fn producer_mark_for(
            &self,
            _org: &str,
            _topic: &str,
            _partition: u32,
            _base_offset: u64,
        ) -> Option<ReplProducerMark> {
            None
        }

        fn topic_acks(&self, org: &str, topic: &str) -> Option<Acks> {
            self.acks
                .lock()
                .get(&(org.to_string(), topic.to_string()))
                .copied()
        }
    }

    /// A `Transport` that always fails - enough to prove a leader-side
    /// supervisor backs off instead of busy-looping, without a real
    /// second endpoint to dial.
    struct DeadTransport;

    #[async_trait::async_trait]
    impl Transport for DeadTransport {
        async fn open_stream(&self, _node_id: &str) -> Result<(BusRecv, BusSend), ReplError> {
            Err(ReplError::Internal("dead transport".into()))
        }
    }

    fn assignment(
        replicas: &[&str],
        leader: &str,
        isr: &[&str],
        epoch: u32,
    ) -> PartitionAssignment {
        PartitionAssignment {
            instance_id: "tentabus-00000001".to_string(),
            org_id: "org-1".to_string(),
            topic: "orders".to_string(),
            partition: 0,
            leader_node_id: leader.to_string(),
            replicas: replicas.iter().map(|s| s.to_string()).collect(),
            isr: isr.iter().map(|s| s.to_string()).collect(),
            leader_epoch: epoch,
            updated_at_ms: 0,
            topic_generation: 0,
            epoch_slots: Default::default(),
        }
    }

    fn fast_leader_config() -> LeaderConfig {
        LeaderConfig {
            heartbeat_interval: Duration::from_millis(30),
            offsets_coalesce_interval: Duration::from_millis(30),
            replica_lag_max_bytes: 64 * 1024 * 1024,
            replica_lag_max_ms: 5_000,
            batch_fetch_max_bytes: 1024 * 1024,
            ..LeaderConfig::default()
        }
    }

    fn fast_follower_config() -> FollowerConfig {
        FollowerConfig {
            ack_every_n_batches: 1,
            ack_interval: Duration::from_millis(20),
            leader_lease: Duration::from_millis(3_000),
        }
    }

    type Half = (
        tokio::io::ReadHalf<tokio::io::DuplexStream>,
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
    );

    fn duplex_pair() -> ((BusRecv, BusSend), Half) {
        let (a, b) = tokio::io::duplex(4 * 1024 * 1024);
        let (ar, aw) = split(a);
        let leader_side: (BusRecv, BusSend) = (Box::new(ar), Box::new(aw));
        (leader_side, split(b))
    }

    async fn publish_n(partition: &Partition, n: u64, payload: &'static str) {
        for _ in 0..n {
            let mut b = tentaflow_bus::BatchBuilder::new(partition.log_end_offset(), 1);
            b.push(tentaflow_bus::RecordInput::new(
                bytes::Bytes::from_static(payload.as_bytes()),
                0,
            ))
            .unwrap();
            let bytes = b.build().unwrap();
            partition.append_batch_async(bytes).await.unwrap();
        }
    }

    /// 1 leader + 2 followers, EACH with its own `FakeNodeProvider` (own
    /// partition directory - see that fake's own doc for why sharing one
    /// across nodes would make this test meaningless), wired over
    /// `tokio::io::duplex`: 100 batches published through the leader's own
    /// partition handle must land byte-identically on both followers' own
    /// partitions, and `await_acks` (via `LeaderHandle`, the same trait
    /// bridge `manager.rs` calls) must resolve once quorum is met.
    ///
    /// This is the 100-batch e2e that wave 2 could not get to terminate, and
    /// wave 3 spent two paragraphs explaining why it could not PASS at all
    /// (kept as history, because both diagnoses were load-bearing for the fix):
    ///
    /// - wave 2 blamed host starvation - budgets of 10 s/30 s exceeded with
    ///   near-zero process CPU time, ~20 threads each parked on a correctly
    ///   armed primitive, three other `cargo test` processes on 10 cores
    ///   (`uptime` load 15-231 during that session). That reading was right
    ///   about the scheduler and wrong about the cause.
    /// - the actual blocker (`acks=quorum` feed-path defect, T1 wave 3):
    ///   `FakeNodeProvider::topic_acks` has no entry for `orders`, so
    ///   `spawn`'s `unwrap_or(Acks::Quorum)` picked the one acks level whose
    ///   target state was unreachable - the `high_watermark`-bounded feeder
    ///   sent nothing, so the two followers sat at `leo == 0`, so `hw` stayed
    ///   `nth_largest(isr_leos, 2) == 0`, so `acked_nodes >= 2` at offset 100
    ///   never existed at any load. Shrinking the ISR was no way out either
    ///   (`required_for(Acks::Quorum, _)` is `min_isr` from the ASSIGNMENT
    ///   size). Fixed the way it was diagnosed: `tentaflow-bus` gained the
    ///   `log_end_offset`-bounded `PartitionReader::fetch_raw_to_end_of_log`
    ///   and `leader::feed()` reads through it.
    ///
    /// Un-ignored on that fix, and the starvation note is retired too: the run
    /// that closed it finished in 1.29 s on this same contended host (load
    /// 8-11, swap still recovering), so the budgets were never the problem -
    /// the unreachable target state was. `tests/bus_replication_three_node.rs`'s
    /// module doc carries the same defect at cluster scale.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leader_and_two_followers_replicate_100_batches_and_await_acks_resolves() {
        const BATCHES: u64 = 100;
        let provider_l = FakeNodeProvider::new();
        let provider_f1 = FakeNodeProvider::new();
        let provider_f2 = FakeNodeProvider::new();
        let a = assignment(&["l", "f1", "f2"], "l", &["l", "f1", "f2"], 1);

        let leader_factory = GlueLeaderFactory::new(
            "l",
            NodeEnvironment::Prod,
            Arc::clone(&provider_l) as Arc<dyn PartitionProvider>,
            Arc::new(DeadTransport) as Arc<dyn Transport>,
            fast_leader_config(),
            Arc::new(LeaderMetrics::new()),
        );
        let follower_factory_f1 = GlueFollowerFactory::new(
            "f1",
            NodeEnvironment::Prod,
            Arc::clone(&provider_f1) as Arc<dyn PartitionProvider>,
            fast_follower_config(),
        );
        let follower_factory_f2 = GlueFollowerFactory::new(
            "f2",
            NodeEnvironment::Prod,
            Arc::clone(&provider_f2) as Arc<dyn PartitionProvider>,
            fast_follower_config(),
        );

        let ((f1_leader_side_recv, f1_leader_side_send), f1_follower_half) = duplex_pair();
        let ((f2_leader_side_recv, f2_leader_side_send), f2_follower_half) = duplex_pair();

        let leader_partition = provider_l.partition("org-1", "orders", 0, 0).unwrap();

        // Every `*Factory::spawn` below stamps `Partition::set_leader_epoch`/
        // `flush_meta`, which round-trip through that partition's OWN
        // writer OS thread via a blocking `std::sync::mpsc` wait
        // (`tentaflow-bus`'s `send_and_wait_via_writer_thread` doc) -
        // routed through `spawn_blocking` here rather than called inline
        // on this test's own top-level task, so that wait always runs on
        // a genuine blocking-pool thread instead of competing with
        // whatever this test's async task happens to be doing at the time.
        let a_for_leader = a.clone();
        let leader_handle = tokio::task::spawn_blocking(move || {
            leader_factory.spawn(
                &a_for_leader,
                vec![
                    ("f1".to_string(), f1_leader_side_recv, f1_leader_side_send),
                    ("f2".to_string(), f2_leader_side_recv, f2_leader_side_send),
                ],
            )
        })
        .await
        .expect("leader spawn task must not panic")
        .expect("leader handle spawn");

        // This test bypasses `ReplicationManager::accept_stream` entirely
        // (module doc), so it must do accept_stream's own job of reading
        // the leader's opening `Hello` off the wire itself before handing
        // the (now Hello-consumed) stream to `FollowerRunnerFactory::
        // spawn` - exactly the contract `accept_stream` follows in
        // production (wave-3, agent G2's fix for the double-Hello-read
        // bug: `spawn` itself must NOT read a second one).
        let (mut f1_follower_recv, f1_follower_send) = f1_follower_half;
        let hello_f1 = match crate::bus::replication::frames::read_frame(&mut f1_follower_recv)
            .await
            .expect("f1: read Hello")
        {
            crate::bus::replication::frames::ReplFrame::Hello(h) => h,
            other => panic!("f1: expected Hello, got {other:?}"),
        };
        let a_for_f1 = a.clone();
        tokio::task::spawn_blocking(move || {
            follower_factory_f1.spawn(
                &a_for_f1,
                hello_f1,
                Box::new(f1_follower_recv),
                Box::new(f1_follower_send),
            )
        })
        .await
        .expect("f1 follower spawn task must not panic")
        .expect("f1 follower runner spawn");

        let (mut f2_follower_recv, f2_follower_send) = f2_follower_half;
        let hello_f2 = match crate::bus::replication::frames::read_frame(&mut f2_follower_recv)
            .await
            .expect("f2: read Hello")
        {
            crate::bus::replication::frames::ReplFrame::Hello(h) => h,
            other => panic!("f2: expected Hello, got {other:?}"),
        };
        let a_for_f2 = a.clone();
        tokio::task::spawn_blocking(move || {
            follower_factory_f2.spawn(
                &a_for_f2,
                hello_f2,
                Box::new(f2_follower_recv),
                Box::new(f2_follower_send),
            )
        })
        .await
        .expect("f2 follower spawn task must not panic")
        .expect("f2 follower runner spawn");

        tokio::time::timeout(
            Duration::from_secs(30),
            publish_n(&leader_partition, BATCHES, "hello-m2"),
        )
        .await
        .expect("publish_n must not hang");

        let outcome = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let outcome =
                    leader_handle.await_acks(u64::from(BATCHES), 2, Duration::from_millis(500));
                if outcome.acked_nodes >= 2 {
                    return outcome;
                }
                // `await_acks` is BLOCKING (it parks on a condvar), so
                // without an explicit yield this loop never returns
                // `Pending` - and a `tokio::time::timeout` wrapped around a
                // future that never yields can never fire. A run where
                // quorum does not arrive (followers starved by a parallel
                // build on the same host) then hangs the whole test binary
                // instead of failing at the 10 s budget: measured
                // 06.09.2026 at 25 minutes and still climbing.
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("await_acks must resolve once quorum is met");
        assert!(outcome.acked_nodes >= 2);
        assert_eq!(outcome.required, 2);

        // Byte-identical: both followers' own (independent) partitions
        // must show the exact same records the leader published, once
        // caught up.
        let f1_part = provider_f1.partition("org-1", "orders", 0, 0).unwrap();
        let f2_part = provider_f2.partition("org-1", "orders", 0, 0).unwrap();
        // The catch-up budget is DERIVED, not a magic constant - the fixed
        // 5 s window flaked under load (measured 25/100 and 48/100 at
        // expiry). Derivation: each batch's end-to-end cost is bounded by
        // the finest timer in the replication loop (the follower's
        // `ack_interval`, 20 ms here - one ack cadence per leo wake ->
        // duplex feed -> append), and the load history of this test shows
        // per-batch bursts reaching ~5x that cadence before the scheduler
        // lets the feeder run. Budget = a 2 s base (stream setup, ack
        // warm-up, worst scheduling burst) + 5 ack-intervals per batch.
        const CATCHUP_BASE: Duration = Duration::from_secs(2);
        const ACK_INTERVALS_PER_BATCH: u32 = 5;
        let catchup_budget = CATCHUP_BASE
            + fast_follower_config().ack_interval
                * (ACK_INTERVALS_PER_BATCH * u32::try_from(BATCHES).expect("batch count fits u32"));
        let deadline = tokio::time::Instant::now() + catchup_budget;
        // The high watermark, not just the log end offset: a follower appends
        // first and learns the leader's HW from the NEXT header/heartbeat, and
        // `fetch_from_offset` serves nothing above the HW. Waiting on the LEO
        // alone reads the log one ack cadence too early and sees an empty
        // partition that is, on disk, already complete.
        loop {
            if f1_part.high_watermark() >= BATCHES && f2_part.high_watermark() >= BATCHES {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "followers never caught up within {catchup_budget:?}                  (2 s base + 5 ack intervals per batch): f1_leo={} f1_hw={} f2_leo={} f2_hw={}",
                f1_part.log_end_offset(),
                f1_part.high_watermark(),
                f2_part.log_end_offset(),
                f2_part.high_watermark(),
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        fn read_all_payloads(partition: &Partition) -> Vec<Vec<u8>> {
            partition
                .open_reader()
                .fetch_from_offset(0, 16 * 1024 * 1024)
                .unwrap()
                .into_iter()
                .flat_map(|b| {
                    b.records()
                        .map(|r| r.unwrap().payload.to_vec())
                        .collect::<Vec<_>>()
                })
                .collect()
        }
        let leader_records = read_all_payloads(&leader_partition);
        let f1_records = read_all_payloads(&f1_part);
        let f2_records = read_all_payloads(&f2_part);
        assert_eq!(leader_records.len(), BATCHES as usize);
        assert_eq!(
            leader_records, f1_records,
            "f1 must be byte-identical to the leader"
        );
        assert_eq!(
            leader_records, f2_records,
            "f2 must be byte-identical to the leader"
        );

        leader_handle.stop();
    }

    /// Equal-epoch fence between preflight and append: this node leads epoch
    /// 5 and admitted a publish; a peer's Hello at the same epoch wins the
    /// tie and this leader is stopped (`accept_hello`'s fence). The epoch
    /// number is still 5, so only the end of the leadership stint can refuse
    /// the admitted write - it would otherwise land at the follower log end,
    /// stamped 5, beside the winner's own record at the same offset.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stopped_leader_handle_refuses_writes_it_admitted_at_the_same_epoch() {
        let provider = FakeNodeProvider::new();
        let mut a = assignment(&["l", "f1"], "l", &["l", "f1"], 5);
        a.partition = 3;
        let factory = GlueLeaderFactory::new(
            "l",
            NodeEnvironment::Prod,
            Arc::clone(&provider) as Arc<dyn PartitionProvider>,
            Arc::new(DeadTransport) as Arc<dyn Transport>,
            fast_leader_config(),
            Arc::new(LeaderMetrics::new()),
        );
        let factory = Arc::new(factory);
        let spawn = |factory: Arc<GlueLeaderFactory>, term: PartitionAssignment| {
            tokio::task::spawn_blocking(move || factory.spawn(&term, Vec::new()))
        };
        let handle = spawn(Arc::clone(&factory), a.clone())
            .await
            .unwrap()
            .expect("leader spawn");
        // The serving handle: installed, so its writes open.
        handle.open_writes();
        // A promotion and the assignment poll can both spawn a handle for one
        // term; the spare is never installed and never opens writes. Alive
        // while the serving handle is fenced, it must not keep them open
        // (M1: a count of spawned handles did).
        let spare = spawn(Arc::clone(&factory), a.clone())
            .await
            .unwrap()
            .expect("spare spawn");
        let part = provider
            .partition("org-1", "orders", 3, a.topic_generation)
            .unwrap();
        // `append_batch*` blocks its thread on the writer; off the runtime.
        let append = |part: Partition| {
            tokio::task::spawn_blocking(move || {
                let mut b = tentaflow_bus::BatchBuilder::new(part.log_end_offset(), 1);
                b.push(tentaflow_bus::RecordInput::new(
                    bytes::Bytes::from_static(b"admitted"),
                    0,
                ))
                .unwrap();
                part.append_batch_as_leader(b.build().unwrap(), 5)
            })
        };
        append(part.clone())
            .await
            .unwrap()
            .expect("a live stint writes");

        tokio::task::spawn_blocking(move || handle.stop())
            .await
            .unwrap();
        assert_eq!(
            part.leader_epoch(),
            5,
            "an equal-epoch fence keeps the number"
        );
        assert!(matches!(
            append(part.clone()).await.unwrap(),
            Err(tentaflow_bus::BusError::LeaderWritesClosed)
        ));
        tokio::task::spawn_blocking(move || spare.stop())
            .await
            .unwrap();
        assert_eq!(part.log_end_offset(), 1);
    }

    /// A promoted leader's writes open as soon as it is attached, before its
    /// deferred epoch stamp runs. A write in that window is held by the
    /// leader alone, so at RF 2 it must not count as committed: a copy whose
    /// committed offset is past the next leader's log refuses that leader's
    /// `Truncate` for good and never converges.
    #[tokio::test(flavor = "current_thread")]
    async fn a_deferred_leader_commits_nothing_before_a_follower_holds_it() {
        let provider = FakeNodeProvider::new();
        let mut a = assignment(&["l", "f1"], "l", &["l", "f1"], 5);
        a.partition = 4;
        let factory = GlueLeaderFactory::new(
            "l",
            NodeEnvironment::Prod,
            Arc::clone(&provider) as Arc<dyn PartitionProvider>,
            Arc::new(DeadTransport) as Arc<dyn Transport>,
            fast_leader_config(),
            Arc::new(LeaderMetrics::new()),
        );
        // On the only thread of a current-thread runtime the stamp task this
        // spawns cannot run until the test yields, which pins the window
        // between the open writes and the stamp.
        let handle = factory
            .spawn_deferred(&a, Vec::new())
            .expect("leader spawn");
        handle.open_writes();
        let part = provider
            .partition("org-1", "orders", 4, a.topic_generation)
            .unwrap();
        // `append_batch*` blocks its thread on the writer. A plain thread,
        // joined without yielding the runtime, keeps the stamp task parked.
        let writer = part.clone();
        std::thread::spawn(move || {
            let mut b = tentaflow_bus::BatchBuilder::new(writer.log_end_offset(), 1);
            b.push(tentaflow_bus::RecordInput::new(
                bytes::Bytes::from_static(b"promoted"),
                0,
            ))
            .unwrap();
            writer.append_batch_as_leader(b.build().unwrap(), 5)
        })
        .join()
        .unwrap()
        .expect("a promoted leader writes before its stamp");
        assert_eq!(part.log_end_offset(), 1);
        assert_eq!(
            part.committed_offset(),
            0,
            "no follower holds the record, so nothing is committed"
        );
        assert_eq!(part.high_watermark(), 0);
        tokio::task::spawn_blocking(move || handle.stop())
            .await
            .unwrap();
    }

    /// The partition recognizes a term only a candidate asked it to promise, so
    /// it turns the leader of an earlier one away. The stream that brought the
    /// refused `Hello` must stop vouching for that leader: the candidate may
    /// never have won, and a copy that says it follows a live leader keeps
    /// every other from standing as well.
    #[tokio::test]
    async fn a_copy_that_refused_the_leader_stops_calling_it_alive() {
        let cluster = FakeNodeProvider::new();
        let mut a = assignment(&["l", "f1"], "l", &["l", "f1"], 4);
        a.partition = 5;
        let part = cluster
            .partition("org-1", "orders", 5, a.topic_generation)
            .unwrap();
        part.set_leader_epoch(64).unwrap();
        let factory = GlueFollowerFactory::new(
            "f1",
            NodeEnvironment::Prod,
            Arc::clone(&cluster) as Arc<dyn PartitionProvider>,
            fast_follower_config(),
        );
        let hello = ReplHello {
            instance_id: a.instance_id.clone(),
            org_id: a.org_id.clone(),
            topic: a.topic.clone(),
            partition: a.partition,
            leader_node_id: "l".to_string(),
            leader_epoch: 4,
            replicas: a.replicas.clone(),
            environment: NodeEnvironment::Prod,
            topic_generation: Some(a.topic_generation),
            bus_features: 0,
            epoch_slots: Default::default(),
        };
        let ((_leader_recv, _leader_send), (recv, send)) = duplex_pair();
        let runner = factory
            .spawn(&a, hello, Box::new(recv), Box::new(send))
            .expect("runner");
        let until = Instant::now() + Duration::from_secs(10);
        while !runner.lease_expired() {
            assert!(Instant::now() < until, "still vouching for the leader");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            runner.last_hello_reject(),
            Some(ReplReject::StaleEpoch { have: 64 })
        );
        tokio::task::spawn_blocking(move || runner.stop())
            .await
            .unwrap();
    }

    /// The producer marks follow the log: one of a batch the log lost (a torn
    /// tail, a missed `Truncate`) is retracted when the partition is next
    /// handed to a stream.
    #[tokio::test]
    async fn producer_marks_above_the_log_are_retracted_on_open() {
        let cluster = FakeNodeProvider::new();
        let mut a = assignment(&["l", "f1"], "l", &["l", "f1"], 4);
        a.partition = 3;
        let part = cluster
            .partition("org-1", "orders", 3, a.topic_generation)
            .unwrap();
        part.set_hw_tracking(HwTracking::Manual);
        part.set_leader_epoch(3).unwrap();
        publish_n(&part, 5, "r").await;
        part.set_committed_offset(2);
        let marks = cluster.follower_stores().producer_seq;
        let identity = |id: &str| ProducerIdentity {
            producer_id: id.to_string(),
            epoch: 1,
            base_seq: 0,
        };
        let seq_of = |id: &str| match marks
            .stream_state("org-1", "orders", 3, &identity(id))
            .unwrap()
        {
            crate::bus::producer::StreamState::Open { last_seq, .. } => last_seq,
            other => panic!("unexpected {other:?}"),
        };
        for (id, seq, offset) in [("below", 4, 1u64), ("above", 8, 3), ("past_the_log", 9, 7)] {
            marks
                .record_seq("org-1", "orders", 3, &identity(id), seq, offset, 0)
                .unwrap();
        }
        let factory = GlueFollowerFactory::new(
            "f1",
            NodeEnvironment::Prod,
            Arc::clone(&cluster) as Arc<dyn PartitionProvider>,
            fast_follower_config(),
        );

        // Handing the partition to a stream drops the mark past the log end.
        factory.local_log_position(&a).expect("local log");
        assert_eq!(
            (seq_of("below"), seq_of("above"), seq_of("past_the_log")),
            (Some(4), Some(8), None)
        );
    }

    /// `AuditLogReplAudit::failover` must produce EXACTLY the `dispatch/
    /// bus.rs` `BUS_FAILOVER_AUDIT_ACTION` contract's details format, plus
    /// the `instance_id` key §1.6 adds - parsed the same way `dispatch/
    /// bus.rs`'s own `parse_audit_kv` would.
    #[test]
    fn failover_audit_row_matches_the_dispatch_contract() {
        let db = crate::db::init(std::path::Path::new(":memory:")).expect("test db");
        let audit = AuditLogReplAudit::for_instance(db.clone(), "node-b", "tentabus-00000001");
        audit.failover(
            "org-1",
            "orders",
            3,
            Some("node-a"),
            "node-b",
            5,
            6,
            42,
            "lease_expired",
        );

        let rows = crate::db::repository::list_audit_logs(
            &db,
            &crate::db::models::AuditLogFilters {
                action: Some(BUS_FAILOVER_AUDIT_ACTION.to_string()),
                ..Default::default()
            },
            0,
            10,
        )
        .expect("list_audit_logs");
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.resource.as_deref(), Some("orders"));
        assert_eq!(row.node_id.as_deref(), Some("node-b"));
        let details = row.details.clone().unwrap_or_default();
        let kv = parse_audit_kv(&details);
        assert_eq!(
            kv.get("instance_id"),
            Some(&"tentabus-00000001"),
            "two instances on one node host the same org/topic/partition triple; \
             without this key their failover rows are indistinguishable"
        );
        assert_eq!(kv.get("org_id"), Some(&"org-1"));
        assert_eq!(kv.get("partition"), Some(&"3"));
        assert_eq!(kv.get("from_node"), Some(&"node-a"));
        assert_eq!(kv.get("from_epoch"), Some(&"5"));
        assert_eq!(kv.get("to_epoch"), Some(&"6"));
        assert_eq!(kv.get("duration_ms"), Some(&"42"));
        assert_eq!(kv.get("reason"), Some(&"lease_expired"));
    }
}
