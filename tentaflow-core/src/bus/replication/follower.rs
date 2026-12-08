// =============================================================================
// File: bus/replication/follower.rs - M2 replication follower (PLAN-M2 §1b)
// =============================================================================
//
// Owns the follower half of exactly ONE leader<->follower stream for one
// (org, topic, partition): reads `frames.rs`'s wire frames off `reader`,
// drives the local `tentaflow_bus::Partition` and the local (K-M2-5)
// group-offset/DLQ-discard/producer-sequence stores, and writes `Ack`/
// `HelloAck`/`LeoReply` back on `writer`. Reconnection, ISR bookkeeping and
// election all live elsewhere (`manager.rs`/`election.rs`, agent EL) - this
// module's only job is one stream's lifecycle, ending it with a
// `FollowerExit` the caller uses to decide whether/how to reconnect.
//
// EXIT MODEL: `Ok(FollowerExit::_)` is a normal, expected end of THIS stream
// instance (protocol-level decision - reject a bad `Hello`, epoch fencing,
// an offset gap that needs a fresh `Hello`, a lease timeout, or the engine
// reporting the partition was detached). `Err(FollowerError)` is everything
// else: a codec/transport failure, an engine error this module has no
// specific handling for, or a local-store failure. The caller (manager.rs)
// is expected to treat every `Ok` variant except `Detached` as "reconnect
// with a fresh `Hello`", and `Detached` as "tear this stream down for good,
// no retry" (PLAN-M2 §1b, the N3-P1-1 class of bug this explicitly avoids).

use std::sync::Arc;
use std::time::Duration;

use tentaflow_bus::{BusError, Partition};
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::frames::{
    read_frame, write_frame, FrameReader, ReplAck, ReplCodecError, ReplFrame, ReplHello,
    ReplHelloAck, ReplLeoReply, ReplOffsets, ReplReject, LOCAL_BUS_FEATURES,
};
use crate::bus::dlq::DiscardStore;
use crate::bus::groups::GroupOffsetStore;
use crate::bus::producer::{ProducerIdentity, ProducerSeqStore};
use crate::bus::BusServiceError;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Ack cadence / lease-watchdog tuning (PLAN-M2 §1b). Defaults match the
/// plan's own numbers; a test wanting a faster/slower cadence than
/// production constructs its own `FollowerConfig` rather than mutating
/// these constants.
///
/// ACK CADENCE: after appending a `Batch` the follower acks as soon as
/// nothing more has already arrived (its inbound queue is drained) - the
/// leader then learns the new `leo` one hop after the append, however few
/// batches a producer keeps in flight. While frames keep arriving back to
/// back it coalesces, acking every `ack_every_n_batches` batches, and
/// `ack_interval` bounds the gap between two acks in every case, idle
/// included (the ack is also the leader's ISR liveness signal). The ack
/// never gets ahead of the follower's own durability policy: it reports the
/// partition's published `log_end_offset`, which the writer publishes only
/// after that policy's fsync decision.
#[derive(Debug, Clone, Copy)]
pub struct FollowerConfig {
    /// Send an `Ack` after this many `Batch` frames even while more frames
    /// are already queued.
    pub ack_every_n_batches: u32,
    /// Longest gap between two `Ack`s: a timer sends one with the current
    /// offsets when nothing else did for this long. `ZERO` acks after every
    /// frame and disables the timer.
    pub ack_interval: Duration,
    /// No `Heartbeat`/`Batch` within this long since the last one ends the
    /// stream with `FollowerExit::LeaseExpired` so the manager can start an
    /// election.
    pub leader_lease: Duration,
}

impl Default for FollowerConfig {
    fn default() -> Self {
        Self {
            ack_every_n_batches: 8,
            ack_interval: Duration::from_millis(500),
            leader_lease: Duration::from_millis(3000),
        }
    }
}

/// Per-(org, topic, partition) follower-side bookkeeping (PLAN-M2 §1b item
/// 1): the leader identity this stream is currently bound to, the epoch it
/// last confirmed, and the lease deadline the watchdog races against.
/// `run_follower_stream` owns one of these for the lifetime of a single
/// stream instance; it is also a plain public type so `manager.rs` (agent
/// EL, not yet written) can reuse the same bookkeeping shape for its own
/// cross-reconnect status view without duplicating the field set.
#[derive(Debug, Clone)]
pub struct PartitionFollower {
    pub config: FollowerConfig,
    leader_node_id: Option<String>,
    leader_epoch: u32,
    lease_deadline: Instant,
}

impl PartitionFollower {
    pub fn new(config: FollowerConfig) -> Self {
        let lease_deadline = Instant::now() + config.leader_lease;
        Self {
            config,
            leader_node_id: None,
            leader_epoch: 0,
            lease_deadline,
        }
    }

    pub fn leader_node_id(&self) -> Option<&str> {
        self.leader_node_id.as_deref()
    }

    pub fn leader_epoch(&self) -> u32 {
        self.leader_epoch
    }

    pub fn lease_deadline(&self) -> Instant {
        self.lease_deadline
    }

    /// Binds this bookkeeping to the leader/epoch a just-accepted `Hello`
    /// carried, and starts the lease clock.
    fn note_leader(&mut self, leader_node_id: String, leader_epoch: u32) {
        self.leader_node_id = Some(leader_node_id);
        self.leader_epoch = leader_epoch;
        self.refresh_lease();
    }

    /// Pushes the lease deadline `leader_lease` forward from now - called on
    /// every `Heartbeat`/`Batch` (PLAN-M2 §1b: those two frame kinds are the
    /// watchdog's only input; `Truncate`/`Offsets`/`LeoQuery` deliberately do
    /// not reset it, since a leader could in principle send only those while
    /// dead in every other respect).
    fn refresh_lease(&mut self) {
        self.lease_deadline = Instant::now() + self.config.leader_lease;
    }
}

/// What the manager already knows before a stream starts (PLAN-M2 §1b):
/// which (org, topic, partition) this stream replicates, and this node's
/// own id - needed to check "local node ∈ replicas" against the incoming
/// `Hello`.
#[derive(Debug, Clone)]
pub struct ExpectedLeader {
    pub org_id: String,
    pub topic: String,
    pub partition: u32,
    pub local_node_id: String,
    /// Where the stream leaves the leader's live in-sync set, as its
    /// heartbeats report it.
    pub leader_isr: LeaderIsr,
    /// Set once this stream has brought the local log up to what the leader
    /// reported as its high watermark. Shared across every stream of the
    /// partition since the process started (`FollowerRunnerFactory::
    /// caught_up_since_start`).
    pub caught_up: CaughtUp,
    /// Told when a leader's `Truncate` cuts records off this copy's log.
    pub discarded: TailDiscard,
}

/// Where a follower reports the records a leader's `Truncate` cut off its
/// log (`ReplAudit::tail_discarded`). Empty reports nowhere.
#[derive(Clone, Default)]
pub struct TailDiscard(Option<Arc<dyn Fn(u64, u64) + Send + Sync>>);

impl TailDiscard {
    pub fn new(report: impl Fn(u64, u64) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(report)))
    }

    fn report(&self, discarded: u64, new_leo: u64) {
        if let Some(report) = &self.0 {
            report(discarded, new_leo);
        }
    }
}

impl std::fmt::Debug for TailDiscard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TailDiscard")
    }
}

/// Whether this node's copy of a partition has, since the process started,
/// reached the leader's high watermark at least once. In memory only: a
/// restart forgets it, which is the point - a node that was down while the
/// leader went on acknowledging writes has not seen them, whatever the
/// persisted placement still says about it.
///
/// Tied to a term: it holds the leader epoch it was earned under, and counts
/// only while the partition's assignment is still at that epoch. A leader
/// elected since has acknowledged writes this copy has not seen.
#[derive(Debug, Clone, Default)]
pub struct CaughtUp(Arc<parking_lot::Mutex<CaughtUpState>>);

/// One lock for the claim and its revocation: a notice that lands while
/// batches are being applied must not be undone by the batch that checked
/// just before it.
#[derive(Debug, Default)]
struct CaughtUpState {
    epoch: u32,
    revoked: Option<Revoked>,
}

/// A claim a leader's `IsrShrink` notice took away: it is not given back by the
/// stream's ordinary catch-up, which the leader's moving position makes
/// meaningless once it commits alone. It is earned again only from a
/// heartbeat sent after that shrink that lists this node, by reaching the
/// position that heartbeat carries.
#[derive(Debug)]
struct Revoked {
    epoch: u32,
    shrink: u64,
    /// The leader position of the first such heartbeat.
    target: Option<u64>,
}

impl CaughtUp {
    /// Grants the claim for `epoch` unless a shrink notice took it away for
    /// that epoch: nothing but a heartbeat sent after the shrink
    /// (`CatchUpTarget::note_heartbeat`) gives it back. Used by every other
    /// path that marks the copy caught up, `note_led` included.
    pub fn set(&self, epoch: u32) {
        let mut state = self.0.lock();
        if state.revoked.as_ref().is_some_and(|r| r.epoch == epoch) {
            return;
        }
        state.epoch = epoch;
    }

    /// Whether the copy was caught up under `epoch` (never for epoch 0).
    pub fn holds_for(&self, epoch: u32) -> bool {
        epoch != 0 && self.0.lock().epoch == epoch
    }

    pub fn clear(&self) {
        self.0.lock().epoch = 0;
    }

    /// A leader at `epoch` shrank its in-sync set to itself (its `shrink`th
    /// shrink): drops the claim and keeps it dropped until it is earned again.
    /// A repeat of the same notice changes nothing; a newer one (a higher
    /// number: numbers are unique per epoch across leader restarts, see
    /// `PartitionLeader::shrink_seq`) starts the catch-up over and never keeps
    /// the target of the one before; a notice of an earlier epoch than the
    /// stored revocation is ignored.
    pub fn revoke(&self, epoch: u32, shrink: u64) {
        let mut state = self.0.lock();
        match state.revoked.as_mut() {
            Some(r) if r.epoch > epoch => return,
            Some(r) if r.epoch == epoch && r.shrink >= shrink => {}
            _ => {
                state.revoked = Some(Revoked {
                    epoch,
                    shrink,
                    target: None,
                })
            }
        }
        state.epoch = 0;
    }

    fn revoked_at(&self, epoch: u32) -> bool {
        self.0
            .lock()
            .revoked
            .as_ref()
            .is_some_and(|r| r.epoch == epoch)
    }

    /// Whether the claim of a revoked `epoch` is re-earned by a heartbeat that
    /// carries the leader's `shrink` count and `position` (log end) and says
    /// whether it lists this node (`listed`); `leo` is this copy's. A heartbeat
    /// sent before the revoking shrink says nothing about it and is ignored. One
    /// numbered higher than the revocation (a newer shrink, or a restarted
    /// leader whose numbers all exceed the earlier one's) counts, with a
    /// target of its own: its position covers what the earlier one committed.
    fn re_earn(&self, epoch: u32, leo: u64, position: u64, listed: bool, shrink: u64) -> bool {
        let mut state = self.0.lock();
        let Some(r) = state
            .revoked
            .as_mut()
            .filter(|r| r.epoch == epoch && shrink >= r.shrink)
        else {
            return false;
        };
        if shrink > r.shrink {
            r.shrink = shrink;
            r.target = None;
        }
        if !listed {
            r.target = None;
            return false;
        }
        let target = *r.target.get_or_insert(position);
        if leo < target {
            return false;
        }
        state.revoked = None;
        state.epoch = epoch;
        true
    }
}

/// What a stream has to reach to count as caught up: the leader's position
/// as of the first frame it sent, frozen. Compared with the leader's moving
/// high watermark, a follower that is always a few records behind under
/// steady writes would never be caught up.
#[derive(Debug, Default)]
struct CatchUpTarget(Option<u64>);

impl CatchUpTarget {
    /// A batch: it carries no in-sync set, so it cannot re-earn a claim a
    /// shrink notice took away (`CaughtUp::set` refuses it).
    fn note(&mut self, flag: &CaughtUp, epoch: u32, leo: u64, leader_position: u64) {
        let target = *self.0.get_or_insert(leader_position);
        if leo >= target {
            flag.set(epoch);
        }
    }

    /// A heartbeat, which names the leader's in-sync set and how many times it
    /// has shrunk (`shrink`).
    fn note_heartbeat(
        &mut self,
        flag: &CaughtUp,
        epoch: u32,
        leo: u64,
        leader_position: u64,
        listed: bool,
        shrink: u64,
    ) {
        if flag.revoked_at(epoch) {
            flag.re_earn(epoch, leo, leader_position, listed, shrink);
        } else {
            self.note(flag, epoch, leo, leader_position);
        }
    }
}

/// The in-sync set the leader of a followed partition last reported
/// (`ReplHeartbeat::isr`), shared between the stream task that learns it and
/// the runner that answers for it. `None` until a heartbeat carried one.
#[derive(Debug, Clone, Default)]
pub struct LeaderIsr(Arc<parking_lot::Mutex<Option<Vec<String>>>>);

impl LeaderIsr {
    pub fn set(&self, isr: Vec<String>) {
        *self.0.lock() = Some(isr);
    }

    pub fn get(&self) -> Option<Vec<String>> {
        self.0.lock().clone()
    }
}

/// The local (K-M2-5) stores a follower applies replicated group-offset/
/// DLQ-discard/producer-sequence state into. All three are already `Arc`-
/// wrapped by `BusService` (`bus/mod.rs`), so this is a plain struct of
/// clones rather than a trait - no test-double indirection is needed since
/// every field's real type already opens against a throwaway `fjall::
/// Database` in a temp dir cheaply (see this module's tests).
#[derive(Clone)]
pub struct FollowerStores {
    pub offsets: Arc<GroupOffsetStore>,
    pub discarded: Arc<DiscardStore>,
    pub producer_seq: Arc<ProducerSeqStore>,
    /// Where the consumer-group rows of a `ReplOffsets` frame go; `None`
    /// ignores them.
    pub groups: Option<Arc<dyn GroupRowSink>>,
}

/// Takes the consumer-group rows a leader replicates (`ReplOffsets::groups`)
/// into the node's `bus_groups` table.
pub trait GroupRowSink: Send + Sync {
    /// Applies `rows` of `topic`, each only when it is not older than what
    /// the node holds by `(leader_epoch, updated_at_ms)`.
    fn apply(
        &self,
        org_id: &str,
        topic: &str,
        leader_epoch: u32,
        rows: &[super::frames::ReplGroup],
    ) -> Result<(), BusServiceError>;
}

/// How one `run_follower_stream` call ended (PLAN-M2 §1b). See the module
/// doc for the `Ok`/`Err` split this participates in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowerExit {
    /// The incoming `Hello` was refused; `HelloAck{accepted: false, ..}`
    /// carrying the same reason was already sent before returning.
    /// `leader_epoch` is the epoch the refused Hello carried - the caller
    /// (glue.rs's `FollowerRunner::last_hello_reject`) surfaces it so the
    /// manager can tell "the leader I follow was fenced by a NEWER leader
    /// while I was not looking" (the Hello carried that newer epoch) apart
    /// from a stale probe, without a second ledger round trip.
    HelloRejected {
        reject: ReplReject,
        leader_epoch: u32,
    },
    /// A `Batch` carried a `leader_epoch` older than this partition's own -
    /// the leader on the other end of this stream has been fenced out by a
    /// newer one and must not keep pushing.
    EpochFenced,
    /// A `Batch`'s `base_offset` did not match this partition's current
    /// `log_end_offset` (a dropped/reordered frame, or a missed `Truncate`).
    /// Nothing is sent back; the manager is expected to re-`Hello` this
    /// stream, which re-syncs both ends' offsets from scratch.
    OffsetGap { expected: u64, got: u64 },
    /// No `Heartbeat`/`Batch` arrived within `leader_lease_ms` of the last
    /// one - the manager should start an election.
    LeaseExpired,
    /// An engine call returned `PartitionDetached` (the topic/org was
    /// deleted mid-stream): teardown, never a retry loop (PLAN-M2 §4.1 A5,
    /// the N3-P1-1 class of bug).
    Detached,
}

/// Transport/engine/store failures `run_follower_stream` has no specific
/// protocol-level handling for - see the module doc for the split against
/// `FollowerExit`.
#[derive(Debug, thiserror::Error)]
pub enum FollowerError {
    #[error("replication codec error: {0}")]
    Codec(#[from] ReplCodecError),
    #[error("engine error: {0}")]
    Engine(#[from] BusError),
    #[error("local store error: {0}")]
    Store(#[from] BusServiceError),
    #[error("expected {expected} frame, got {got}")]
    UnexpectedFrame {
        expected: &'static str,
        got: &'static str,
    },
}

fn frame_kind_name(frame: &ReplFrame) -> &'static str {
    match frame {
        ReplFrame::Hello(_) => "Hello",
        ReplFrame::HelloAck(_) => "HelloAck",
        ReplFrame::Batch { .. } => "Batch",
        ReplFrame::Ack(_) => "Ack",
        ReplFrame::Heartbeat(_) => "Heartbeat",
        ReplFrame::Truncate(_) => "Truncate",
        ReplFrame::LeoQuery(_) => "LeoQuery",
        ReplFrame::LeoReply(_) => "LeoReply",
        ReplFrame::Offsets(_) => "Offsets",
        ReplFrame::ProduceForward(_) => "ProduceForward",
        ReplFrame::ProduceForwardReply(_) => "ProduceForwardReply",
        ReplFrame::ConsumeForward(_) => "ConsumeForward",
        ReplFrame::ConsumeForwardReply(_) => "ConsumeForwardReply",
        ReplFrame::TransferForward(_) => "TransferForward",
        ReplFrame::TransferForwardReply(_) => "TransferForwardReply",
        ReplFrame::CommitForward(_) => "CommitForward",
        ReplFrame::CommitForwardReply(_) => "CommitForwardReply",
    }
}

/// Drives one follower-side replication stream to completion (PLAN-M2 §1b).
/// Reads the opening `Hello`, validates it (org/topic/partition match,
/// environment fencing, epoch monotonicity, replica-set membership),
/// replies `HelloAck`, then loops over `Batch`/`Heartbeat`/`Truncate`/
/// `Offsets`/`LeoQuery` until a protocol-level exit condition is hit
/// (`FollowerExit`) or a transport/engine/store error occurs
/// (`FollowerError`).
///
/// `config` is not part of PLAN-M2 §1b's literal signature (which lists
/// only `leader_lease_ms = 3000`/`ack_every_n_batches = 8`/
/// `ack_interval_ms = 500` as `PartitionFollower`'s fields) but is threaded
/// through explicitly here rather than hardcoded, so tests can shrink the
/// cadence without waiting out production timings and `manager.rs` can pass
/// `FollowerConfig::default()` for the plan's exact numbers.
///
/// `disconnect_hint` (M2 wave 2, agent G): the glue's bridge for
/// `FollowerRunner::mark_leader_disconnected` (`manager.rs`'s trait doc,
/// PLAN-M2 §1b's `IrohMeshEvent::PeerDisconnected` accelerator) - a single
/// `notify_one()` call ends this stream with `FollowerExit::LeaseExpired`
/// immediately instead of waiting out the full `leader_lease` timeout. The
/// real lease deadline (`follower.lease_deadline()`) stays authoritative
/// either way: this is strictly an earlier trigger for the SAME outcome,
/// never a different one, so no caller needs to distinguish "expired via
/// hint" from "expired via timeout". A caller with no transport-level
/// disconnect signal to forward (e.g. every test in this module) passes a
/// fresh `Arc::new(Notify::new())` nobody ever notifies - equivalent to
/// this parameter not existing.
///
/// Reads the opening `Hello` off `reader` itself. `manager.rs`'s
/// `accept_stream` already reads that SAME `Hello` first (to route the
/// stream to the right partition) before a `FollowerRunnerFactory` ever
/// gets to spawn this - calling this function from there would block
/// forever on a second `Hello` the leader never sends a second copy of
/// (wave-3, agent G2, the double-read bug this doc used to not mention).
/// `run_follower_stream_with_hello` below is the entry point for a caller
/// that has already consumed the `Hello` itself; this function is now
/// nothing more than "read one `Hello`, then delegate" - kept as a
/// separate public entry point for tests (every test in this module) and
/// any other direct caller that owns the WHOLE stream from byte zero.
pub async fn run_follower_stream<R, W>(
    mut reader: R,
    writer: W,
    partition: Arc<Partition>,
    stores: FollowerStores,
    local_env: NodeEnvironment,
    expected: ExpectedLeader,
    config: FollowerConfig,
    disconnect_hint: Arc<Notify>,
) -> Result<FollowerExit, FollowerError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let hello = match read_frame(&mut reader).await? {
        ReplFrame::Hello(h) => h,
        other => {
            return Err(FollowerError::UnexpectedFrame {
                expected: "Hello",
                got: frame_kind_name(&other),
            })
        }
    };
    run_follower_stream_with_hello(
        hello,
        reader,
        writer,
        partition,
        stores,
        local_env,
        expected,
        config,
        disconnect_hint,
    )
    .await
}

/// `run_follower_stream`'s twin for a caller (`manager.rs`'s
/// `accept_stream` via `FollowerRunnerFactory::spawn`) that has already
/// read the stream's one-and-only `Hello` frame to decide routing, so this
/// function must NOT read another one off `reader` - the leader
/// (`leader.rs`'s `run_follower_stream`) sends exactly one `Hello` per
/// stream, and a second `read_frame` here would block forever waiting for
/// a frame that will never arrive (wave-3, agent G2's fix for the
/// double-Hello-read bug T1 found end-to-end in
/// `tests/bus_replication_three_node.rs`). Everything from the four
/// rejection checks onward is identical to `run_follower_stream`'s own
/// body - this function IS that body, just parameterized over an
/// already-known `hello` instead of reading it itself.
pub async fn run_follower_stream_with_hello<R, W>(
    hello: ReplHello,
    reader: R,
    mut writer: W,
    partition: Arc<Partition>,
    stores: FollowerStores,
    local_env: NodeEnvironment,
    expected: ExpectedLeader,
    config: FollowerConfig,
    disconnect_hint: Arc<Notify>,
) -> Result<FollowerExit, FollowerError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    // Four independent rejection checks, in the order PLAN-M2 §1b lists
    // them. Each sends its own `HelloAck{accepted: false, reject: Some(_)}`
    // and returns immediately - no partial acceptance.
    if hello.org_id != expected.org_id
        || hello.topic != expected.topic
        || hello.partition != expected.partition
    {
        return reject_hello(
            &mut writer,
            &partition,
            local_env,
            ReplReject::TopicUnknown,
            hello.leader_epoch,
        )
        .await;
    }
    if hello.environment != local_env {
        let reject = ReplReject::EnvironmentMismatch {
            theirs: hello.environment,
            ours: local_env,
        };
        return reject_hello(
            &mut writer,
            &partition,
            local_env,
            reject,
            hello.leader_epoch,
        )
        .await;
    }
    let current_epoch = partition.leader_epoch();
    if hello.leader_epoch < current_epoch {
        let reject = ReplReject::StaleEpoch {
            have: current_epoch,
        };
        return reject_hello(
            &mut writer,
            &partition,
            local_env,
            reject,
            hello.leader_epoch,
        )
        .await;
    }
    if !hello.replicas.iter().any(|r| *r == expected.local_node_id) {
        return reject_hello(
            &mut writer,
            &partition,
            local_env,
            ReplReject::NotAReplica,
            hello.leader_epoch,
        )
        .await;
    }

    // The stamp fences older leaders; it says nothing about the records
    // here, whose epoch (`Partition::log_epoch`) is what the leader
    // reconciles by - and stays what it was until the leader's first batch
    // or its Truncate lands, however often this stream is re-established.
    partition.set_leader_epoch(hello.leader_epoch)?;
    let ack = ReplHelloAck {
        accepted: true,
        follower_leo: partition.log_end_offset(),
        follower_hw: partition.high_watermark(),
        follower_epoch: partition.leader_epoch(),
        environment: local_env,
        reject: None,
        follower_log_epoch: Some(partition.record_epoch()),
        follower_committed: Some(partition.committed_offset()),
        bus_features: LOCAL_BUS_FEATURES,
    };
    write_frame(&mut writer, &ReplFrame::HelloAck(ack)).await?;

    let mut follower = PartitionFollower::new(config);
    follower.note_leader(hello.leader_node_id, hello.leader_epoch);

    // Cancel-safe: the read below loses the `select!` to the ack timer, the
    // lease watchdog or the disconnect hint (see `FrameReader`'s doc).
    let mut frames = FrameReader::new(reader);
    let mut batches_since_ack: u32 = 0;
    // The newest group rows applied, reported in every ack.
    let mut groups_applied: u64 = 0;
    let mut groups_ack_due = false;
    let mut catch_up = CatchUpTarget::default();
    let mut last_ack_at = Instant::now();
    let ack_timer_armed = !follower.config.ack_interval.is_zero();

    loop {
        let ack_due = last_ack_at + follower.config.ack_interval;
        tokio::select! {
            biased;
            frame = frames.next_frame() => {
                let frame = frame?;
                // Only the frames that carry replication progress or the
                // leader's liveness drive the ack cadence; a control reply
                // (`LeoReply` to a `LeoQuery`) must stay the next frame the
                // leader reads.
                let cadence_frame =
                    matches!(frame, ReplFrame::Batch { .. } | ReplFrame::Heartbeat(_));
                let mut term_confirmed = false;
                match frame {
                    ReplFrame::Batch { header, bytes } => {
                        match partition
                            .append_replicated_async(
                                bytes,
                                header.base_offset,
                                header.leader_epoch,
                                header.record_epoch.unwrap_or(header.leader_epoch),
                            )
                            .await
                        {
                            Ok(_) => {}
                            Err(BusError::PartitionDetached) => return Ok(FollowerExit::Detached),
                            Err(BusError::OffsetMismatch { expected, got }) => {
                                return Ok(FollowerExit::OffsetGap { expected, got })
                            }
                            Err(BusError::LeaderEpochStale { .. }) => {
                                return Ok(FollowerExit::EpochFenced)
                            }
                            Err(e) => return Err(FollowerError::Engine(e)),
                        }

                        if let Some(mark) = &header.producer {
                            // M2 wave 2 (agent G, `frames.rs`'s
                            // `ReplProducerMark::base_seq` doc): the
                            // producer's own idempotency sequence counter
                            // now rides separately from `base_offset` (the
                            // PARTITION offset the leader assigned this
                            // batch), closing the wave-1 gap this comment
                            // used to document (a same-epoch producer
                            // resuming after a failover with a real
                            // `base_seq` far below this partition's offset
                            // range no longer misfires as a false
                            // `Duplicate`). `record`'s own `offset` argument
                            // still takes `base_offset` - that call
                            // deliberately keys the dedup/fencing store's
                            // "last accepted at partition offset X" fact by
                            // the PARTITION offset, not the producer's
                            // sequence, since that offset is what a promoted
                            // follower's own reads are indexed by.
                            let identity = ProducerIdentity {
                                producer_id: mark.producer_id.clone(),
                                epoch: mark.epoch,
                                base_seq: mark.base_seq,
                            };
                            stores.producer_seq.record(
                                &expected.org_id,
                                &expected.topic,
                                expected.partition,
                                &identity,
                                header.base_offset,
                            )?;
                        }

                        partition.set_high_watermark(header.hw);
                        catch_up.note(
                            &expected.caught_up,
                            hello.leader_epoch,
                            partition.log_end_offset(),
                            header.hw,
                        );
                        if let Some(committed) = header.committed {
                            partition.set_committed_offset(committed);
                        }
                        follower.refresh_lease();
                        batches_since_ack += 1;
                    }
                    ReplFrame::Heartbeat(hb) => {
                        if let Some(isr) = &hb.isr {
                            expected.leader_isr.set(isr.clone());
                        }
                        partition.set_high_watermark(hb.hw);
                        catch_up.note_heartbeat(
                            &expected.caught_up,
                            hello.leader_epoch,
                            partition.log_end_offset(),
                            hb.hw.max(hb.leader_leo),
                            hb.isr.as_ref().is_some_and(|isr| {
                                isr.iter().any(|n| n == &expected.local_node_id)
                            }),
                            hb.shrink_seq,
                        );
                        if let Some(committed) = hb.committed {
                            partition.set_committed_offset(committed);
                        }
                        if let Some(start) = hb.epoch_start {
                            term_confirmed =
                                match confirm_leader_term(&partition, hb.leader_epoch, start) {
                                    Ok(confirmed) => confirmed,
                                    Err(BusError::PartitionDetached) => {
                                        return Ok(FollowerExit::Detached)
                                    }
                                    Err(e) => return Err(FollowerError::Engine(e)),
                                };
                        }
                        follower.refresh_lease();
                    }
                    ReplFrame::Truncate(t) => {
                        // The epoch fence comes FIRST, and it is what makes the
                        // watermark retraction below safe. Both senders stamp
                        // the leader's live epoch (`leader.rs`'s reopen-truncate
                        // and its `truncate_rx` forward) and the accepted
                        // `Hello` already raised this partition's epoch to that
                        // value, so no legitimate truncate is refused here -
                        // only one from a leader that a newer `Hello` on another
                        // stream has since superseded.
                        let have = partition.leader_epoch();
                        if t.leader_epoch < have {
                            tracing::warn!(
                                target: "bus::replication::follower",
                                have,
                                got = t.leader_epoch,
                                to = t.to_offset,
                                "ignoring Truncate from a stale leader epoch"
                            );
                        } else {
                            let hw_before = partition.high_watermark();
                            let leo_before = partition.log_end_offset();
                            match partition.truncate_to_offset_for_leader_authority(t.to_offset) {
                                Ok(new_leo) => {
                                    // Records this copy held that the new
                                    // leader does not: some may have been
                                    // acknowledged by a leader that is gone.
                                    if new_leo < leo_before {
                                        expected.discarded.report(leo_before - new_leo, new_leo);
                                    }
                                    // The log is not the only thing that can be
                                    // ahead of the leader: a group's committed
                                    // offset outlives the records it points at,
                                    // and this node keeps it across a demotion.
                                    // Left dangling, it reads as "already
                                    // consumed" the next time this node is
                                    // promoted, and the intervening leader's
                                    // records at those offsets are skipped with
                                    // no error and zero reported lag. See
                                    // `GroupOffsetStore::retract_to`.
                                    let retracted = stores.offsets.retract_to(
                                        &expected.org_id,
                                        &expected.topic,
                                        expected.partition,
                                        new_leo,
                                        now_ms(),
                                    )?;
                                    // The same goes for the marks of producers
                                    // (and bridge streams): a mark above the
                                    // log would make a replay skip records
                                    // that are no longer there. Without it the
                                    // worst case is a repeat.
                                    let marks = stores.producer_seq.retract_to(
                                        &expected.org_id,
                                        &expected.topic,
                                        expected.partition,
                                        new_leo,
                                    )?;
                                    if marks > 0 {
                                        tracing::info!(
                                            target: "bus::replication::follower",
                                            org_id = %expected.org_id,
                                            topic = %expected.topic,
                                            partition = expected.partition,
                                            new_leo,
                                            marks,
                                            "producer marks retracted onto the leader's authority"
                                        );
                                    }
                                    if retracted > 0 {
                                        tracing::info!(
                                            target: "bus::replication::follower",
                                            org_id = %expected.org_id,
                                            topic = %expected.topic,
                                            partition = expected.partition,
                                            new_leo,
                                            groups = retracted,
                                            "consumer group cursors retracted onto the leader's authority"
                                        );
                                    }
                                    if new_leo < hw_before {
                                        // Not an error: adopting this leader's
                                        // log IS the retraction. Recorded
                                        // because a watermark moving backwards
                                        // is otherwise invisible, and this is
                                        // the only place it can happen.
                                        tracing::info!(
                                            target: "bus::replication::follower",
                                            org_id = %expected.org_id,
                                            topic = %expected.topic,
                                            partition = expected.partition,
                                            hw_before,
                                            to = t.to_offset,
                                            new_leo,
                                            leader_epoch = t.leader_epoch,
                                            "high watermark retracted onto the leader's authority"
                                        );
                                    }
                                }
                                Err(BusError::PartitionDetached) => {
                                    return Ok(FollowerExit::Detached)
                                }
                                Err(BusError::TruncateBelowCommitted { committed, to }) => {
                                    // This leader lacks records a majority
                                    // already holds. Obeying would lose them on
                                    // every replica; refusing keeps them here
                                    // and ends the stream, loudly.
                                    tracing::error!(
                                        target: "bus::replication::follower",
                                        committed, to,
                                        leader_epoch = t.leader_epoch,
                                        "refused a leader Truncate below this replica's committed offset"
                                    );
                                    return Err(FollowerError::Engine(
                                        BusError::TruncateBelowCommitted { committed, to },
                                    ));
                                }
                                Err(BusError::TruncateBelowHighWatermark { hw, to }) => {
                                    // Unreachable from this call site - the
                                    // leader-authority truncate does not perform
                                    // that check. Kept as an invariant tripwire.
                                    tracing::error!(
                                        target: "bus::replication::follower",
                                        hw, to,
                                        "internal invariant: leader-authority Truncate refused on the high watermark"
                                    );
                                }
                                Err(e) => return Err(FollowerError::Engine(e)),
                            }
                        }
                    }
                    ReplFrame::Offsets(offsets) => {
                        let groups_gen = offsets.groups_gen;
                        // fjall writes with an fsync per frame: on the
                        // blocking pool, not on this stream's task.
                        let (stores, org_id, topic) =
                            (stores.clone(), expected.org_id.clone(), expected.topic.clone());
                        tokio::task::spawn_blocking(move || {
                            apply_offsets(&stores, &org_id, &topic, offsets)
                        })
                        .await
                        .map_err(|e| {
                            FollowerError::Store(BusServiceError::Fjall(format!(
                                "applying an Offsets frame did not finish: {e}"
                            )))
                        })??;
                        // Said at once, not at the next ack tick: a leader
                        // handing the partition over waits for it.
                        if groups_gen > groups_applied {
                            groups_applied = groups_gen;
                            groups_ack_due = true;
                        }
                    }
                    ReplFrame::LeoQuery(_query) => {
                        let reply = ReplLeoReply {
                            leo: partition.log_end_offset(),
                            hw: partition.high_watermark(),
                            leader_epoch: partition.leader_epoch(),
                            in_isr: true,
                            log_epoch: Some(partition.log_epoch()),
                            leading: false,
                            ineligible: false,
                            committed: Some(partition.committed_offset()),
                            // Asked on the live stream itself: the leader is
                            // the one asking.
                            leader_alive: true,
                            promised_epoch: None,
                            promises: true,
                            bus_features: 0,
                            instance_unhosted: false,
                            log_known: true,
                            isr_shrink_acked: false,
                        };
                        write_frame(&mut writer, &ReplFrame::LeoReply(reply)).await?;
                    }
                    other => {
                        return Err(FollowerError::UnexpectedFrame {
                            expected: "Batch/Heartbeat/Truncate/Offsets/LeoQuery",
                            got: frame_kind_name(&other),
                        })
                    }
                }
                // A confirmed term is acked at once: until a majority's acks
                // say so, the leader keeps the earlier-term records it re-fed
                // from consumers.
                let ack_owed = groups_ack_due
                    || (cadence_frame
                        && (term_confirmed
                            || batches_since_ack >= follower.config.ack_every_n_batches
                            || last_ack_at.elapsed() >= follower.config.ack_interval
                            || (batches_since_ack > 0 && !frames.frame_ready()?)));
                if ack_owed {
                    groups_ack_due = false;
                    send_ack(
                        &mut writer,
                        &partition,
                        follower.leader_epoch(),
                        groups_applied,
                        &mut batches_since_ack,
                        &mut last_ack_at,
                    )
                    .await?;
                }
            }
            _ = tokio::time::sleep_until(ack_due), if ack_timer_armed => {
                send_ack(
                    &mut writer,
                    &partition,
                    follower.leader_epoch(),
                    groups_applied,
                    &mut batches_since_ack,
                    &mut last_ack_at,
                )
                .await?;
            }
            _ = tokio::time::sleep_until(follower.lease_deadline()) => {
                return Ok(FollowerExit::LeaseExpired);
            }
            _ = disconnect_hint.notified() => {
                return Ok(FollowerExit::LeaseExpired);
            }
        }
    }
}

/// Confirms the leader's term on this replica's log (`Partition::
/// confirm_epoch`) when the log ends exactly where that term begins in the
/// leader's (`ReplHeartbeat::epoch_start`). Only frames of the stream the
/// accepted `Hello` opened reach here, after the leader's reconciling
/// `Truncate`, so everything below `start` was fed by this leader: the log
/// is its chain up to there. A heartbeat of a leader since superseded
/// confirms nothing. Returns whether this call confirmed the term.
fn confirm_leader_term(
    partition: &Partition,
    leader_epoch: u32,
    start: u64,
) -> Result<bool, BusError> {
    if partition.leader_epoch() != leader_epoch
        || partition.log_epoch() >= leader_epoch
        || partition.log_end_offset() != start
    {
        return Ok(false);
    }
    partition.confirm_epoch(leader_epoch, start)
}

/// Sends the reject `HelloAck` for one of the four `Hello` validation
/// failures and returns the matching `FollowerExit` - factored out since
/// PLAN-M2 §1b's four checks otherwise repeat this pair verbatim.
async fn reject_hello<W: AsyncWrite + Unpin>(
    writer: &mut W,
    partition: &Partition,
    local_env: NodeEnvironment,
    reject: ReplReject,
    hello_leader_epoch: u32,
) -> Result<FollowerExit, FollowerError> {
    let ack = ReplHelloAck {
        accepted: false,
        follower_leo: partition.log_end_offset(),
        follower_hw: partition.high_watermark(),
        follower_epoch: partition.leader_epoch(),
        environment: local_env,
        reject: Some(reject.clone()),
        follower_log_epoch: None,
        follower_committed: None,
        bus_features: LOCAL_BUS_FEATURES,
    };
    write_frame(writer, &ReplFrame::HelloAck(ack)).await?;
    Ok(FollowerExit::HelloRejected {
        reject,
        leader_epoch: hello_leader_epoch,
    })
}

/// Sends one `Ack` with the partition's current offsets and restarts the
/// cadence bookkeeping (`FollowerConfig`'s doc says when).
async fn send_ack<W: AsyncWrite + Unpin>(
    writer: &mut W,
    partition: &Partition,
    leader_epoch: u32,
    groups_applied: u64,
    batches_since_ack: &mut u32,
    last_ack_at: &mut Instant,
) -> Result<(), FollowerError> {
    let ack = ReplAck {
        leader_epoch,
        follower_leo: partition.log_end_offset(),
        follower_hw: partition.high_watermark(),
        follower_log_epoch: Some(partition.log_epoch()),
        groups_applied: Some(groups_applied),
    };
    write_frame(writer, &ReplFrame::Ack(ack)).await?;
    *batches_since_ack = 0;
    *last_ack_at = Instant::now();
    Ok(())
}

/// Applies one `ReplOffsets` frame (K-M2-5) to the local group-offset and
/// DLQ-discard stores. `org_id`/`topic` come from this stream's `Hello`
/// context - the frame itself carries neither (it is already scoped to one
/// (org, topic, partition) stream), only `group`/`partition`/`offset`/
/// `attempts` per commit and `partition`/`offset` per discard. A discard
/// names a record of THIS stream's own partition: DLQ records are handled
/// on the leader of their DLQ partition and ride that partition's stream
/// (`ReplicationCoordinator::note_dlq_handled`).
///
/// OFFSET MONOTONICITY (K-M2-1/K-M2-5 "never regress"): this calls
/// `GroupOffsetStore::commit`, which already rejects `offset < committed`
/// with `OffsetRegression` - exactly the guarantee this frame needs (the
/// leader's coalesced view can lag what this node already applied from an
/// earlier, more current frame, e.g. after a brief reconnect; it must never
/// move the local commit backwards). That rejection is swallowed here as an
/// expected no-op, not surfaced as a stream error. Deliberately NOT using
/// `force_commit`: that method exists specifically for
/// `BusService::reset_offset`'s admin-only, audited downward reset (see its
/// own doc) and bypassing the monotonicity guard here would defeat the
/// point of this comment.
///
/// ATTEMPTS (M2 wave 2, agent G - closes the wave-1 gap this comment used
/// to document): `attempts` in each commit tuple is the leader's absolute
/// per-(group, offset) failure count, which `GroupOffsetStore::
/// set_delivery_attempts` (an ABSOLUTE set, landed alongside this wiring)
/// applies directly - deliberately NOT `record_delivery_attempt` (an
/// increment-by-one built for the LOCAL delivery loop's own failures,
/// which would double-count a leader-computed total instead of replaying
/// it). `first_failed_at_ms` is passed as `None`: the wire frame
/// (`ReplOffsets`'s `commits` tuple) carries no timestamp, so
/// `set_delivery_attempts` stamps `0` per its own doc rather than this
/// module inventing a `now_ms()` that would misrepresent when the failure
/// actually first happened on the leader.
fn apply_offsets(
    stores: &FollowerStores,
    org_id: &str,
    topic: &str,
    frame: ReplOffsets,
) -> Result<(), FollowerError> {
    let now = now_ms();
    for (group, partition, offset, attempts) in frame.commits {
        match stores
            .offsets
            .commit(org_id, &group, topic, partition, offset, now)
        {
            Ok(()) => {}
            Err(BusServiceError::OffsetRegression { .. }) => {}
            Err(e) => return Err(FollowerError::Store(e)),
        }
        stores
            .offsets
            .set_delivery_attempts(org_id, &group, topic, partition, offset, attempts, None)?;
    }
    stores
        .discarded
        .mark_many(org_id, topic, &frame.discarded, now)?;
    if let Some(sink) = &stores.groups {
        if !frame.groups.is_empty() {
            sink.apply(org_id, topic, frame.leader_epoch, &frame.groups)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use bytes::Bytes;
    use fjall::Database;
    use tempfile::TempDir;
    use tentaflow_bus::{BatchBuilder, Durability, HwTracking, RecordInput, RollPolicy};
    use tokio::io::AsyncWriteExt;

    use super::super::frames::{
        ReplBatchHeader, ReplHeartbeat, ReplHello, ReplLeoQuery, ReplProducerMark, ReplTruncate,
    };

    const ORG: &str = "org-1";
    const TOPIC: &str = "orders";
    const PART: u32 = 0;
    const LOCAL_NODE: &str = "node-local";
    const LEADER_NODE: &str = "node-leader";

    fn open_partition(dir: &std::path::Path) -> Arc<Partition> {
        Arc::new(
            Partition::open(dir, RollPolicy::default(), Durability::FsyncBatch, 8)
                .expect("open partition"),
        )
    }

    /// A fresh `FollowerStores` backed by its own temp-dir fjall
    /// `Database`, matching the pattern `bus/producer.rs`'s own tests use
    /// (`temp_db`) - the `TempDir` must outlive every use of the returned
    /// stores.
    fn open_stores() -> (TempDir, FollowerStores) {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = Database::builder(dir.path()).open().expect("open fjall db");
        let stores = FollowerStores {
            offsets: Arc::new(GroupOffsetStore::open(&db).unwrap()),
            discarded: Arc::new(DiscardStore::open(&db).unwrap()),
            producer_seq: Arc::new(ProducerSeqStore::open(&db).unwrap()),
            groups: None,
        };
        (dir, stores)
    }

    fn expected() -> ExpectedLeader {
        ExpectedLeader {
            org_id: ORG.to_string(),
            topic: TOPIC.to_string(),
            partition: PART,
            local_node_id: LOCAL_NODE.to_string(),
            leader_isr: LeaderIsr::default(),
            caught_up: CaughtUp::default(),
            discarded: TailDiscard::default(),
        }
    }

    fn hello(leader_epoch: u32, environment: NodeEnvironment) -> ReplHello {
        ReplHello {
            // This module's `run_follower_stream`/`run_follower_stream_with_hello`
            // never read `instance_id` themselves - that check lives one
            // layer up, in `ReplicationManager::accept_hello`
            // (plan-app-platform §1.6) - so any well-formed value works
            // here; kept consistent with the rest of the test suite.
            instance_id: "tentabus-00000001".to_string(),
            org_id: ORG.to_string(),
            topic: TOPIC.to_string(),
            partition: PART,
            leader_node_id: LEADER_NODE.to_string(),
            leader_epoch,
            replicas: vec![LEADER_NODE.to_string(), LOCAL_NODE.to_string()],
            environment,
            topic_generation: Some(0),
            bus_features: 0,
        }
    }

    fn batch_frame(base_offset: u64, hw: u64, epoch: u32, payload: &'static str) -> ReplFrame {
        let mut builder = BatchBuilder::new(base_offset, 1);
        builder
            .push(RecordInput::new(Bytes::from_static(payload.as_bytes()), 0))
            .unwrap();
        let bytes = builder.build().unwrap();
        ReplFrame::Batch {
            header: ReplBatchHeader {
                leader_epoch: epoch,
                base_offset,
                hw,
                batch_len: bytes.len() as u32,
                producer: None,
                dedup_keys: vec![],
                committed: None,
                record_epoch: None,
            },
            bytes,
        }
    }

    /// Fast cadence so tests observe an `Ack` after every batch/heartbeat
    /// without waiting out the 500 ms production interval.
    fn fast_config() -> FollowerConfig {
        FollowerConfig {
            ack_every_n_batches: 1,
            // Zero, not 500ms: several tests expect an `Ack` right after a
            // single `Heartbeat` with no batches in between, so the count
            // trigger (`ack_every_n_batches`) alone would not fire - the
            // interval trigger must fire unconditionally instead. Real
            // `Instant::elapsed()` is always >= `Duration::ZERO`, so every
            // `Batch`/`Heartbeat` is followed by an `Ack`.
            ack_interval: Duration::ZERO,
            leader_lease: Duration::from_millis(3000),
        }
    }

    /// Spawns a follower stream with `config`, completes the handshake and
    /// returns the leader-side half plus the stream task.
    async fn accepted_stream(
        partition: Arc<Partition>,
        stores: FollowerStores,
        config: FollowerConfig,
    ) -> (
        tokio::io::DuplexStream,
        tokio::task::JoinHandle<Result<FollowerExit, FollowerError>>,
    ) {
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            config,
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => assert!(a.accepted),
            other => panic!("expected HelloAck, got {other:?}"),
        }
        (leader, handle)
    }

    /// F1 (ANALIZA-REPLIKACJA §1.2): with the PRODUCTION cadence (8 batches
    /// / 500 ms) a lone batch - what every sequential `acks=quorum` publish
    /// sends - is acked as soon as it is appended, because nothing else is
    /// queued behind it. It used to wait for the 8th batch or for a
    /// heartbeat arriving 500 ms after the last ack, which with the
    /// leader's heartbeat suppression came to ~1 s per publish.
    #[tokio::test]
    async fn default_cadence_acks_a_lone_batch_once_nothing_more_is_queued() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, handle) =
            accepted_stream(partition, stores, FollowerConfig::default()).await;

        write_frame(&mut leader, &batch_frame(0, 0, 1, "one"))
            .await
            .unwrap();
        // Well inside the 500 ms `ack_interval`: only the drained-queue
        // rule can produce this ack.
        let frame = tokio::time::timeout(Duration::from_millis(300), read_frame(&mut leader))
            .await
            .expect("a lone batch must be acked without waiting out ack_interval")
            .unwrap();
        match frame {
            ReplFrame::Ack(a) => assert_eq!(a.follower_leo, 1),
            other => panic!("expected Ack, got {other:?}"),
        }
        drop(leader);
        let _ = handle.await;
    }

    /// Batches that are already queued behind the one just appended are
    /// coalesced: three frames arriving in one write produce ONE ack, for
    /// all three, after the last of them.
    #[tokio::test]
    async fn batches_already_queued_are_acked_once_after_the_last() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, handle) =
            accepted_stream(partition, stores, FollowerConfig::default()).await;

        let mut burst = Vec::new();
        for (i, payload) in ["one", "two", "three"].iter().enumerate() {
            let base = i as u64;
            write_frame(&mut burst, &batch_frame(base, 0, 1, payload))
                .await
                .unwrap();
        }
        leader.write_all(&burst).await.unwrap();
        let frame = tokio::time::timeout(Duration::from_millis(300), read_frame(&mut leader))
            .await
            .expect("the burst must be acked without waiting out ack_interval")
            .unwrap();
        match frame {
            ReplFrame::Ack(a) => assert_eq!(a.follower_leo, 3, "one ack covering the whole burst"),
            other => panic!("expected Ack, got {other:?}"),
        }
        drop(leader);
        let _ = handle.await;
    }

    /// The ack timer runs on its own: with no frame at all from the leader,
    /// the follower still acks every `ack_interval`, so the leader's ISR
    /// liveness no longer hinges on its own heartbeats reaching us.
    #[tokio::test]
    async fn ack_timer_fires_without_any_frame_from_the_leader() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let config = FollowerConfig {
            ack_interval: Duration::from_millis(50),
            ..FollowerConfig::default()
        };
        let (mut leader, handle) = accepted_stream(partition, stores, config).await;
        for _ in 0..2 {
            let frame = tokio::time::timeout(Duration::from_millis(1000), read_frame(&mut leader))
                .await
                .expect("the ack timer must fire with no inbound frame")
                .unwrap();
            assert!(matches!(frame, ReplFrame::Ack(_)), "got {frame:?}");
        }
        drop(leader);
        let _ = handle.await;
    }

    #[tokio::test]
    async fn successful_handshake_appends_three_batches_byte_identically_and_hw_follows_header() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => a,
            other => panic!("expected HelloAck, got {other:?}"),
        };
        assert!(ack.accepted);
        assert_eq!(ack.follower_leo, 0);
        assert_eq!(ack.follower_hw, 0);

        let payloads = ["one", "two", "three"];
        for (i, payload) in payloads.iter().enumerate() {
            let base = i as u64;
            write_frame(&mut leader, &batch_frame(base, base + 1, 1, payload))
                .await
                .unwrap();
            let ack = match read_frame(&mut leader).await.unwrap() {
                ReplFrame::Ack(a) => a,
                other => panic!("expected Ack, got {other:?}"),
            };
            assert_eq!(ack.follower_leo, base + 1);
            assert_eq!(ack.follower_hw, base + 1);
        }

        assert_eq!(partition.log_end_offset(), 3);
        assert_eq!(partition.high_watermark(), 3);

        // Byte-identical: read every record back through the engine's own
        // reader and compare payloads to what was sent.
        let reader = partition.open_reader();
        let view = reader.fetch_from_offset(0, 1024 * 1024).unwrap();
        let got: Vec<Vec<u8>> = view
            .into_iter()
            .flat_map(|batch| {
                batch
                    .records()
                    .map(|r| r.unwrap().payload.to_vec())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            got,
            payloads
                .iter()
                .map(|p| p.as_bytes().to_vec())
                .collect::<Vec<_>>()
        );

        drop(leader);
        let exit = handle.await.unwrap();
        assert!(exit.is_err(), "leader dropped mid-stream: expect a transport error, not a clean FollowerExit: {exit:?}");
    }

    #[tokio::test]
    async fn environment_mismatch_is_rejected_and_stream_closes() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Test)),
        )
        .await
        .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => a,
            other => panic!("expected HelloAck, got {other:?}"),
        };
        assert!(!ack.accepted);
        assert_eq!(
            ack.reject,
            Some(ReplReject::EnvironmentMismatch {
                theirs: NodeEnvironment::Test,
                ours: NodeEnvironment::Prod,
            })
        );

        let exit = handle.await.unwrap().unwrap();
        assert_eq!(
            exit,
            FollowerExit::HelloRejected {
                reject: ReplReject::EnvironmentMismatch {
                    theirs: NodeEnvironment::Test,
                    ours: NodeEnvironment::Prod,
                },
                leader_epoch: 1,
            }
        );
    }

    /// Accepts `hello_epoch` on a fresh stream over `partition` and returns
    /// the ack together with the leader's end of the stream.
    async fn accept(
        partition: Arc<Partition>,
        hello_epoch: u32,
    ) -> (
        ReplHelloAck,
        tokio::io::DuplexStream,
        tokio::task::JoinHandle<Result<FollowerExit, FollowerError>>,
        TempDir,
    ) {
        let (store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(hello_epoch, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => a,
            other => panic!("expected HelloAck, got {other:?}"),
        };
        (ack, leader, handle, store_dir)
    }

    /// A log holding an old leader's epoch-1 tail. Appended locally, the way
    /// the old leader wrote it.
    async fn epoch_one_tail(dir: &std::path::Path) -> Arc<Partition> {
        let partition = open_partition(dir);
        partition.set_hw_tracking(HwTracking::Manual);
        partition.set_leader_epoch(1).unwrap();
        for i in 0..3u64 {
            let mut b = BatchBuilder::new(i, 1);
            b.push(RecordInput::new(Bytes::from_static(b"tail"), 0))
                .unwrap();
            partition
                .append_batch_async(b.build().unwrap())
                .await
                .unwrap();
        }
        partition.set_committed_offset(1);
        partition
    }

    /// The leader's reconciling `Truncate` comes after the handshake. A
    /// stream dropped in between must leave the log reporting the epoch its
    /// records were written under, not the one the Hello stamped - or the
    /// reconnect's handshake takes the old tail for this term's records and
    /// keeps it for good.
    #[tokio::test]
    async fn a_dropped_handshake_leaves_the_log_epoch_where_the_records_put_it() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = epoch_one_tail(part_dir.path()).await;

        let (ack, leader, handle, _stores) = accept(Arc::clone(&partition), 2).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        assert_eq!(ack.follower_epoch, 2);
        assert_eq!(ack.follower_log_epoch, Some(1));
        assert_eq!(ack.follower_committed, Some(1));
        drop(leader);
        let _ = handle.await;

        let (ack, mut leader, handle, _stores) = accept(Arc::clone(&partition), 2).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        assert_eq!(
            ack.follower_log_epoch,
            Some(1),
            "the stamp of the dropped handshake must not pass for epoch-2 records"
        );

        // The reconciling cut lands: what is left keeps the epoch its records
        // were written in.
        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 2,
                to_offset: 1,
            }),
        )
        .await
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while partition.log_end_offset() != 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "the Truncate never landed"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(partition.log_epoch(), 1);

        // X1: the epoch-2 leader re-feeds a record of epoch 1. The stream's
        // term (2) fences; the record stays an epoch-1 record.
        let refed = with_record_epoch(batch_frame(1, 0, 2, "old-term"), 1);
        write_frame(&mut leader, &refed).await.unwrap();
        let own = with_record_epoch(batch_frame(2, 0, 2, "own-term"), 2);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        write_frame(&mut leader, &own).await.unwrap();
        while partition.log_end_offset() != 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the batches never landed"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(partition.epoch_at(1), 1, "re-fed, still an epoch-1 record");
        assert_eq!(partition.epoch_at(2), 2);
        assert_eq!(partition.log_epoch(), 2);
        handle.abort();
    }

    fn term_heartbeat(leader_epoch: u32, epoch_start: u64) -> ReplFrame {
        ReplFrame::Heartbeat(ReplHeartbeat {
            leader_epoch,
            hw: 0,
            leader_leo: epoch_start,
            committed: None,
            epoch_start: Some(epoch_start),
            isr: None,
            shrink_seq: 0,
        })
    }

    /// Reads frames until an `Ack` reporting `log_epoch` arrives.
    async fn ack_with_log_epoch(leader: &mut tokio::io::DuplexStream, log_epoch: u32) -> ReplAck {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match tokio::time::timeout(left, read_frame(leader)).await {
                Ok(Ok(ReplFrame::Ack(a))) if a.follower_log_epoch == Some(log_epoch) => return a,
                Ok(Ok(_)) => {}
                Ok(Err(e)) => panic!("stream failed: {e}"),
                Err(_) => panic!("no Ack reported log epoch {log_epoch}"),
            }
        }
    }

    /// A log that ends exactly where the leader's term begins is that
    /// leader's chain up to there: the follower claims the term and acks it,
    /// so the leader can commit the earlier-term records below it. A log
    /// ending anywhere else, or a heartbeat of a superseded leader, claims
    /// nothing. The claim ranks the log (`log_epoch`) but is no record: the
    /// next handshake still reports the epoch of the last record.
    #[tokio::test]
    async fn a_follower_confirms_the_term_only_where_it_begins() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = epoch_one_tail(part_dir.path()).await;
        let (ack, mut leader, handle, _stores) = accept(Arc::clone(&partition), 2).await;
        assert!(ack.accepted, "{:?}", ack.reject);

        write_frame(&mut leader, &term_heartbeat(2, 2))
            .await
            .unwrap();
        ack_with_log_epoch(&mut leader, 1).await;
        assert_eq!(partition.log_epoch(), 1, "the log does not end at 2");

        // Another leader's Hello raised the epoch: this stream's leader is
        // superseded.
        partition.set_leader_epoch(3).unwrap();
        write_frame(&mut leader, &term_heartbeat(2, 3))
            .await
            .unwrap();
        ack_with_log_epoch(&mut leader, 1).await;
        assert_eq!(
            partition.log_epoch(),
            1,
            "a superseded leader confirms nothing"
        );
        drop(leader);
        let _ = handle.await;

        let (ack, mut leader, handle, _stores) = accept(Arc::clone(&partition), 3).await;
        assert!(ack.accepted, "{:?}", ack.reject);
        write_frame(&mut leader, &term_heartbeat(3, 3))
            .await
            .unwrap();
        let confirmed = ack_with_log_epoch(&mut leader, 3).await;
        assert_eq!(confirmed.follower_leo, 3);
        assert_eq!((partition.log_epoch(), partition.record_epoch()), (3, 1));
        assert_eq!(partition.epoch_at(2), 1, "no record changed its epoch");
        drop(leader);
        let _ = handle.await;

        let (ack, _leader, handle, _stores) = accept(Arc::clone(&partition), 4).await;
        assert_eq!(ack.follower_log_epoch, Some(1), "a claim is not a record");
        handle.abort();
    }

    fn with_record_epoch(frame: ReplFrame, record_epoch: u32) -> ReplFrame {
        match frame {
            ReplFrame::Batch { mut header, bytes } => {
                header.record_epoch = Some(record_epoch);
                ReplFrame::Batch { header, bytes }
            }
            other => other,
        }
    }

    /// Records at or below the committed offset are on a majority. A
    /// `Truncate` reaching below it comes from a leader that lacks them;
    /// the replica refuses, keeps them and ends the stream.
    #[tokio::test]
    async fn a_truncate_below_the_committed_offset_is_refused() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = epoch_one_tail(part_dir.path()).await;
        let (_, mut leader, handle, _stores) = accept(Arc::clone(&partition), 2).await;
        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 2,
                to_offset: 0,
            }),
        )
        .await
        .unwrap();
        let exit = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("the stream must end")
            .unwrap();
        assert!(matches!(
            exit,
            Err(FollowerError::Engine(BusError::TruncateBelowCommitted {
                committed: 1,
                to: 0
            }))
        ));
        assert_eq!(partition.log_end_offset(), 3);
        assert_eq!(partition.log_epoch(), 1);
    }

    /// A promise survives a restart that loses the replication manager's
    /// memory of it: a replica that promised epoch 5 to a candidate
    /// (`FollowerRunnerFactory::fence_to_epoch`) and restarted before any
    /// leader dialed still refuses the leader of an earlier term that dials
    /// first - the partition itself recognizes the promised term.
    #[tokio::test]
    async fn a_promise_made_before_a_restart_refuses_an_earlier_terms_hello() {
        let part_dir = tempfile::tempdir().unwrap();
        {
            let partition = open_partition(part_dir.path());
            partition.set_leader_epoch(5).unwrap();
        }
        let partition = open_partition(part_dir.path());
        assert_eq!(partition.leader_epoch(), 5, "the promise is on disk");
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(4, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => a,
            other => panic!("expected HelloAck, got {other:?}"),
        };
        assert!(!ack.accepted);
        assert_eq!(ack.reject, Some(ReplReject::StaleEpoch { have: 5 }));
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn stale_epoch_hello_is_rejected() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        partition.set_leader_epoch(5).unwrap();
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(3, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => a,
            other => panic!("expected HelloAck, got {other:?}"),
        };
        assert!(!ack.accepted);
        assert_eq!(ack.reject, Some(ReplReject::StaleEpoch { have: 5 }));

        let exit = handle.await.unwrap().unwrap();
        assert_eq!(
            exit,
            FollowerExit::HelloRejected {
                reject: ReplReject::StaleEpoch { have: 5 },
                // The refused Hello's own epoch (3), not the partition's (5):
                // the manager uses this to tell "my leader was fenced by a
                // NEWER leader" apart from "a stale probe got refused".
                leader_epoch: 3,
            }
        );
    }

    #[tokio::test]
    async fn node_not_in_replicas_is_rejected() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        let mut h = hello(1, NodeEnvironment::Prod);
        h.replicas = vec![LEADER_NODE.to_string()]; // LOCAL_NODE not present
        write_frame(&mut leader, &ReplFrame::Hello(h))
            .await
            .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::HelloAck(a) => a,
            other => panic!("expected HelloAck, got {other:?}"),
        };
        assert!(!ack.accepted);
        assert_eq!(ack.reject, Some(ReplReject::NotAReplica));

        let exit = handle.await.unwrap().unwrap();
        assert_eq!(
            exit,
            FollowerExit::HelloRejected {
                reject: ReplReject::NotAReplica,
                leader_epoch: 1,
            }
        );
    }

    #[tokio::test]
    async fn offset_gap_exits_with_offset_gap_variant() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        // Skips offset 0 and sends base_offset 5 first - a gap.
        write_frame(&mut leader, &batch_frame(5, 6, 1, "boom"))
            .await
            .unwrap();

        let exit = handle.await.unwrap().unwrap();
        assert_eq!(
            exit,
            FollowerExit::OffsetGap {
                expected: 0,
                got: 5
            }
        );
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeat_keeps_lease_alive_and_silence_expires_it_within_lease_ms() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        // Two heartbeats spaced 2s apart (< the 3s lease) must each refresh
        // the deadline instead of letting it expire.
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_millis(2_000)).await;
            write_frame(
                &mut leader,
                &ReplFrame::Heartbeat(ReplHeartbeat {
                    leader_epoch: 1,
                    hw: 0,
                    leader_leo: 0,
                    committed: None,
                    epoch_start: None,
                    isr: None,
                    shrink_seq: 0,
                }),
            )
            .await
            .unwrap();
            let _ = read_frame(&mut leader).await.unwrap(); // Ack
        }

        // Now go silent - the lease (3s from the last heartbeat) must expire.
        let exit = tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("stream did not exit within 10s virtual time")
            .unwrap()
            .unwrap();
        assert_eq!(exit, FollowerExit::LeaseExpired);
    }

    /// M2 wave 2 (agent G): `disconnect_hint` (the glue's bridge for
    /// `FollowerRunner::mark_leader_disconnected`, `manager.rs`'s
    /// `IrohMeshEvent::PeerDisconnected` accelerator) must end the stream
    /// with the SAME `FollowerExit::LeaseExpired` the full 3 s timeout
    /// would eventually produce, without waiting anywhere near that long.
    #[tokio::test]
    async fn disconnect_hint_expires_the_lease_immediately() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let disconnect_hint = std::sync::Arc::new(tokio::sync::Notify::new());

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            disconnect_hint.clone(),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        disconnect_hint.notify_one();

        let exit = tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("disconnect_hint must end the stream well within the 3s lease")
            .unwrap()
            .unwrap();
        assert_eq!(exit, FollowerExit::LeaseExpired);
    }

    /// K-M2-1 as it stands after the leader-authority truncate landed: a
    /// `Truncate` carrying the leader's LIVE epoch is authoritative even below
    /// this replica's own `hw`, and the watermark comes back with the log.
    ///
    /// This test used to pin the opposite ("truncate below hw must not move
    /// hw"), and that rule is what wedged a replica for good. A follower whose
    /// `hw` had been advanced past the chain - a spurious promotion under
    /// `acks=leader` does exactly that, since a one-member ISR makes
    /// `recompute_hw` set `hw := own leo` - could never be cut back, because
    /// every truncate the real leader sent was refused as below-hw. Refusing
    /// preserves no records either: the divergent tail is precisely the part no
    /// one else has. What still refuses is a truncate from a SUPERSEDED epoch,
    /// covered by the test below.
    #[tokio::test]
    async fn truncate_below_hw_retracts_onto_the_leaders_authority() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        write_frame(&mut leader, &batch_frame(0, 1, 1, "kept"))
            .await
            .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // Ack, hw=1

        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 1,
                to_offset: 0, // below hw=1
            }),
        )
        .await
        .unwrap();

        // The stream must still be alive: a LeoQuery gets answered.
        write_frame(
            &mut leader,
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".to_string(),
                org_id: ORG.to_string(),
                topic: TOPIC.to_string(),
                partition: PART,
                known_epoch: 1,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await
        .unwrap();
        let reply = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::LeoReply(r) => r,
            other => panic!("expected LeoReply, got {other:?}"),
        };
        assert_eq!(reply.leo, 0, "the divergent record must be gone");
        assert_eq!(
            reply.hw, 0,
            "the watermark must come back with the log it pointed into"
        );
        assert!(reply.in_isr);

        assert_eq!(partition.log_end_offset(), 0);
        assert_eq!(
            partition.high_watermark(),
            0,
            "a leader-authority truncate retracts hw; leaving it at 1 is what \
             wedged the replica"
        );

        drop(leader);
        let _ = handle.await.unwrap(); // expect a transport error on EOF, not a hang
    }

    /// A mark the log no longer backs must go with the records it stood for:
    /// left in place, a replay of the source would skip records that were cut
    /// away (a loss). Marks of batches below the cut stay.
    #[tokio::test]
    async fn truncate_retracts_the_producer_marks_above_the_cut() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let seen = stores.producer_seq.clone();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap();

        for (base, producer, seq) in [(0u64, "br:r:a:0", 7u64), (1, "br:r:b:0", 9)] {
            let mut frame = batch_frame(base, base + 1, 1, "x");
            if let ReplFrame::Batch { header, .. } = &mut frame {
                header.producer = Some(ReplProducerMark {
                    producer_id: producer.to_string(),
                    epoch: 1,
                    base_offset: base,
                    base_seq: seq,
                });
            }
            write_frame(&mut leader, &frame).await.unwrap();
            let _ = read_frame(&mut leader).await.unwrap();
        }
        let state = |id: &str| {
            let identity = ProducerIdentity {
                producer_id: id.to_string(),
                epoch: 1,
                base_seq: 0,
            };
            match seen.stream_state(ORG, TOPIC, PART, &identity).unwrap() {
                crate::bus::producer::StreamState::Open { last_seq, .. } => last_seq,
                other => panic!("unexpected {other:?}"),
            }
        };
        assert_eq!((state("br:r:a:0"), state("br:r:b:0")), (Some(7), Some(9)));

        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 1,
                to_offset: 1,
            }),
        )
        .await
        .unwrap();
        // The answer to a query proves the truncate was handled before it.
        write_frame(
            &mut leader,
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".to_string(),
                org_id: ORG.to_string(),
                topic: TOPIC.to_string(),
                partition: PART,
                known_epoch: 1,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await
        .unwrap();
        match read_frame(&mut leader).await.unwrap() {
            ReplFrame::LeoReply(r) => assert_eq!(r.leo, 1),
            other => panic!("expected LeoReply, got {other:?}"),
        }
        assert_eq!(
            (state("br:r:a:0"), state("br:r:b:0")),
            (Some(7), None),
            "the mark of the cut batch is gone, the one below it stays"
        );
        drop(leader);
        let _ = handle.await.unwrap();
    }

    /// The other half of the epoch fence: a `Truncate` stamped with an epoch
    /// OLDER than the one this partition already follows is ignored outright,
    /// and the stream carries on. Without this, the retraction above would hand
    /// a superseded leader the power to cut a replica back after a newer leader
    /// had already claimed it.
    #[tokio::test]
    async fn truncate_from_a_superseded_leader_epoch_is_ignored() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        // The accepted Hello raises this partition to epoch 5.
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(5, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        write_frame(&mut leader, &batch_frame(0, 1, 5, "kept"))
            .await
            .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // Ack

        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 4, // superseded by the epoch-5 Hello above
                to_offset: 0,
            }),
        )
        .await
        .unwrap();

        // The LeoQuery doubles as the barrier: the stream loop is single-
        // threaded, so an answer here proves the Truncate was already handled.
        write_frame(
            &mut leader,
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".to_string(),
                org_id: ORG.to_string(),
                topic: TOPIC.to_string(),
                partition: PART,
                known_epoch: 5,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await
        .unwrap();
        let reply = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::LeoReply(r) => r,
            other => panic!("expected LeoReply, got {other:?}"),
        };
        assert_eq!(reply.leo, 1, "a superseded leader must not cut the log");
        assert_eq!(partition.log_end_offset(), 1);

        drop(leader);
        let _ = handle.await.unwrap();
    }

    /// Every record payload currently in this partition, in offset order -
    /// read through the engine's own reader, the same way the replication
    /// feeder reads.
    fn stored_payloads(partition: &Partition) -> Vec<Vec<u8>> {
        partition
            .open_reader()
            .fetch_from_offset(0, 1024 * 1024)
            .unwrap()
            .into_iter()
            .flat_map(|batch| {
                batch
                    .records()
                    .map(|r| r.unwrap().payload.to_vec())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// K-M2-1 truncate-on-divergence, follower side: a replica whose log
    /// runs AHEAD of the new leader's authority (in practice a former leader
    /// carrying a tail that never reached quorum, rejoining after the
    /// failover) must really lose that tail and then keep replicating from
    /// the offset it was cut back to. `HwTracking::Manual` is not test
    /// scaffolding - `glue.rs` sets exactly that on every partition it hands
    /// a follower stream, and under the `FollowLeo` default `hw == leo`
    /// always, so a truncate there could only ever be the below-hw refusal
    /// the test above covers.
    /// A follower cut back by a new leader's `Truncate` reports what it lost,
    /// as a stepped-down leader does: some of those records may have been
    /// acknowledged by the leader that is gone.
    #[tokio::test]
    async fn a_follower_truncated_by_a_new_leader_reports_the_records_it_lost() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        partition.set_hw_tracking(HwTracking::Manual);
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let reported = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<(u64, u64)>::new()));
        let mut expect = expected();
        let sink = reported.clone();
        expect.discarded = TailDiscard::new(move |discarded, new_leo| {
            sink.lock().push((discarded, new_leo));
        });
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expect,
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(2, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap();
        for (payload, base) in [("a", 0u64), ("b", 1), ("c", 2), ("d", 3), ("e", 4)] {
            write_frame(
                &mut leader,
                &batch_frame(base, (base + 1).min(3), 2, payload),
            )
            .await
            .unwrap();
            let _ = read_frame(&mut leader).await.unwrap();
        }
        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 2,
                to_offset: 3,
            }),
        )
        .await
        .unwrap();
        for _ in 0..100 {
            if !reported.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*reported.lock(), vec![(2, 3)]);
        handle.abort();
    }

    #[tokio::test]
    async fn divergent_local_log_is_truncated_back_to_leader_authority_and_the_chain_resumes() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        partition.set_hw_tracking(HwTracking::Manual);
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(2, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        // Five records replicated, only the first three ever committed:
        // offsets 3..5 are this node's own un-replicated tail.
        for (payload, base) in [("a", 0u64), ("b", 1), ("c", 2), ("d", 3), ("e", 4)] {
            write_frame(
                &mut leader,
                &batch_frame(base, (base + 1).min(3), 2, payload),
            )
            .await
            .unwrap();
            let _ = read_frame(&mut leader).await.unwrap(); // Ack
        }
        assert_eq!(partition.log_end_offset(), 5);
        assert_eq!(partition.high_watermark(), 3);

        write_frame(
            &mut leader,
            &ReplFrame::Truncate(ReplTruncate {
                leader_epoch: 2,
                to_offset: 3, // the NEW leader's own leo, per K-M2-1
            }),
        )
        .await
        .unwrap();

        // `LeoQuery` doubles as the barrier here - the stream loop is
        // sequential, so its reply can only be built after the `Truncate`
        // ahead of it was applied.
        write_frame(
            &mut leader,
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".to_string(),
                org_id: ORG.to_string(),
                topic: TOPIC.to_string(),
                partition: PART,
                known_epoch: 2,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await
        .unwrap();
        let reply = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::LeoReply(r) => r,
            other => panic!("expected LeoReply, got {other:?}"),
        };
        assert_eq!(reply.leo, 3, "the divergent tail must be dropped, not kept");
        assert_eq!(
            reply.hw, 3,
            "hw is monotonic (K-M2-1) - committed data was never in the truncated tail"
        );
        assert_eq!(
            stored_payloads(&partition),
            vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]
        );

        // Replication resumes AT the offset the log was cut back to; an
        // un-truncated replica would have rejected this batch as a gap.
        write_frame(&mut leader, &batch_frame(3, 4, 2, "d2"))
            .await
            .unwrap();
        let ack = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::Ack(a) => a,
            other => panic!("expected Ack, got {other:?}"),
        };
        assert_eq!(ack.follower_leo, 4);
        assert_eq!(
            stored_payloads(&partition),
            vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec(), b"d2".to_vec()]
        );

        drop(leader);
        let _ = handle.await.unwrap(); // transport error on EOF, not a hang
    }

    /// Group rows are acknowledged as applied, at once, with the generation the
    /// leader gave them: a leader handing the partition over waits for that.
    #[tokio::test]
    async fn applied_group_rows_are_acknowledged_with_their_generation() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            // No periodic ack soon: only an ack owed for the rows can arrive.
            FollowerConfig {
                ack_every_n_batches: 1000,
                ack_interval: Duration::from_secs(3600),
                leader_lease: Duration::from_secs(60),
            },
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap();
        write_frame(
            &mut leader,
            &ReplFrame::Offsets(ReplOffsets {
                leader_epoch: 1,
                commits: vec![],
                discarded: vec![],
                groups: vec![],
                groups_gen: 7,
            }),
        )
        .await
        .unwrap();
        let ack = match tokio::time::timeout(Duration::from_secs(5), read_frame(&mut leader))
            .await
            .expect("no ack for the group rows")
            .unwrap()
        {
            ReplFrame::Ack(a) => a,
            other => panic!("expected Ack, got {other:?}"),
        };
        assert_eq!(ack.groups_applied, Some(7));
        handle.abort();
    }

    #[tokio::test]
    async fn offsets_frame_is_applied_and_visible_and_never_regresses() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores.clone(),
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        write_frame(
            &mut leader,
            &ReplFrame::Offsets(ReplOffsets {
                leader_epoch: 1,
                commits: vec![("grp-a".to_string(), PART, 10, 0)],
                discarded: vec![(PART, 3)],
                groups: vec![],
                groups_gen: 0,
            }),
        )
        .await
        .unwrap();

        // Regressive commit right after - must be silently ignored, not
        // move the offset backwards.
        write_frame(
            &mut leader,
            &ReplFrame::Offsets(ReplOffsets {
                leader_epoch: 1,
                commits: vec![("grp-a".to_string(), PART, 4, 0)],
                discarded: vec![],
                groups: vec![],
                groups_gen: 0,
            }),
        )
        .await
        .unwrap();

        // Drive the loop forward with something that gets an Ack back, so
        // we know both Offsets frames above have already been processed
        // before we inspect the stores.
        write_frame(
            &mut leader,
            &ReplFrame::Heartbeat(ReplHeartbeat {
                leader_epoch: 1,
                hw: 0,
                leader_leo: 0,
                committed: None,
                epoch_start: None,
                isr: None,
                shrink_seq: 0,
            }),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // Ack

        assert_eq!(
            stores
                .offsets
                .committed_offset(ORG, "grp-a", TOPIC, PART)
                .unwrap(),
            10,
            "committed offset must stay at the forward value, never regress to 4"
        );
        assert!(stores.discarded.is_discarded(ORG, TOPIC, PART, 3).unwrap());

        drop(leader);
        let _ = handle.await.unwrap();
    }

    /// M2 wave 2 (agent G): `ReplOffsets.commits`' `attempts` field must
    /// land in `GroupOffsetStore` via `set_delivery_attempts` (an absolute
    /// set) - closes the wave-1 "not replicated" gap this file's `apply_
    /// offsets` doc used to describe. Verified indirectly through
    /// `record_delivery_attempt` (the store's only public reader for this
    /// counter): calling it once right after applying the frame must
    /// return `attempts + 1`, proving the frame's `attempts` was actually
    /// persisted rather than silently dropped.
    #[tokio::test]
    async fn offsets_frame_attempts_are_applied_via_set_delivery_attempts() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores.clone(),
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        write_frame(
            &mut leader,
            &ReplFrame::Offsets(ReplOffsets {
                leader_epoch: 1,
                commits: vec![("grp-b".to_string(), PART, 20, 5)],
                discarded: vec![],
                groups: vec![],
                groups_gen: 0,
            }),
        )
        .await
        .unwrap();

        // Drive the loop forward with something that gets an Ack back, so
        // we know the Offsets frame above has already been processed
        // before we inspect the store.
        write_frame(
            &mut leader,
            &ReplFrame::Heartbeat(ReplHeartbeat {
                leader_epoch: 1,
                hw: 0,
                leader_leo: 0,
                committed: None,
                epoch_start: None,
                isr: None,
                shrink_seq: 0,
            }),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // Ack

        let info = stores
            .offsets
            .record_delivery_attempt(ORG, "grp-b", TOPIC, PART, 20, 1_000)
            .unwrap();
        assert_eq!(
            info.attempts, 6,
            "the replicated attempts=5 must already be persisted, so one more \
             local failure brings it to 6, not 1"
        );

        drop(leader);
        let _ = handle.await.unwrap();
    }

    #[tokio::test]
    async fn leo_query_is_answered() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        write_frame(
            &mut leader,
            &ReplFrame::LeoQuery(ReplLeoQuery {
                instance_id: "tentabus-00000001".to_string(),
                org_id: ORG.to_string(),
                topic: TOPIC.to_string(),
                partition: PART,
                known_epoch: 1,
                candidate_epoch: None,
                isr_shrink_epoch: None,
                isr_shrink_generation: 0,
                isr_shrink_seq: 0,
                leaving_epoch: None,
            }),
        )
        .await
        .unwrap();
        let reply = match read_frame(&mut leader).await.unwrap() {
            ReplFrame::LeoReply(r) => r,
            other => panic!("expected LeoReply, got {other:?}"),
        };
        assert_eq!(reply.leo, 0);
        assert_eq!(reply.hw, 0);
        assert_eq!(reply.leader_epoch, 1);
        assert!(reply.in_isr);

        drop(leader);
        let _ = handle.await.unwrap();
    }

    #[tokio::test]
    async fn partition_detached_tears_down_the_stream_immediately() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        partition.detach();

        write_frame(&mut leader, &batch_frame(0, 1, 1, "after-detach"))
            .await
            .unwrap();

        let exit = handle.await.unwrap().unwrap();
        assert_eq!(exit, FollowerExit::Detached);
    }

    /// The producer mark, when present on a `Batch`, must land in
    /// `ProducerSeqStore` so a promoted follower has a (best-effort) view of
    /// this producer's last accepted state - see `apply_offsets`'s sibling
    /// doc on `Batch` handling for the documented `base_seq`/`base_offset`
    /// caveat this test does not exercise (same epoch, first batch only).
    #[tokio::test]
    async fn producer_mark_on_a_batch_is_recorded() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);

        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition,
            stores.clone(),
            NodeEnvironment::Prod,
            expected(),
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));

        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // HelloAck

        let mut builder = BatchBuilder::new(0, 1);
        builder
            .push(RecordInput::new(Bytes::from_static(b"x"), 0))
            .unwrap();
        let bytes = builder.build().unwrap();
        write_frame(
            &mut leader,
            &ReplFrame::Batch {
                header: ReplBatchHeader {
                    leader_epoch: 1,
                    base_offset: 0,
                    hw: 1,
                    batch_len: bytes.len() as u32,
                    producer: Some(ReplProducerMark {
                        producer_id: "p-1".to_string(),
                        epoch: 2,
                        // Deliberately far from `base_offset` (0) below:
                        // proves the follower keys `ProducerIdentity::
                        // base_seq` off `base_seq`, not `base_offset` (the
                        // wave-1 gap `frames.rs`'s `ReplProducerMark::
                        // base_seq` doc and this file's `Batch` handling
                        // doc both describe).
                        base_offset: 0,
                        base_seq: 42,
                    }),
                    dedup_keys: vec![],
                    committed: None,
                    record_epoch: None,
                },
                bytes,
            },
        )
        .await
        .unwrap();
        let _ = read_frame(&mut leader).await.unwrap(); // Ack

        let identity = ProducerIdentity {
            producer_id: "p-1".to_string(),
            epoch: 2,
            base_seq: 42,
        };
        assert_eq!(
            stores
                .producer_seq
                .check(ORG, TOPIC, PART, &identity)
                .unwrap(),
            crate::bus::producer::CheckOutcome::Duplicate { original_offset: 0 },
            "the recorded mark must make a replay of the same (epoch, seq) a Duplicate"
        );

        drop(leader);
        let _ = handle.await.unwrap();
    }

    /// The flag is the term it was earned under, not a switch: a leader
    /// elected since has acknowledged writes this copy has not seen.
    #[test]
    fn a_catch_up_counts_only_under_the_term_it_was_earned_in() {
        let flag = CaughtUp::default();
        assert!(!flag.holds_for(2));
        flag.set(2);
        assert!(flag.holds_for(2));
        assert!(!flag.holds_for(3), "a newer term needs its own catch-up");
        assert!(!flag.holds_for(0));
        flag.clear();
        assert!(!flag.holds_for(2));
    }

    /// A claim a shrink notice took away stays away across the stream's next
    /// frames, whatever the position frozen at its first frame: only a
    /// heartbeat that lists this node in the leader's in-sync set, and the copy
    /// reaching the position that heartbeat carries, give it back.
    #[tokio::test]
    async fn a_claim_a_shrink_notice_took_away_is_not_given_back_by_the_next_frames() {
        let part_dir = tempfile::tempdir().unwrap();
        let partition = open_partition(part_dir.path());
        let (_store_dir, stores) = open_stores();
        let exp = expected();
        let flag = exp.caught_up.clone();
        let (mut leader, follower_io) = tokio::io::duplex(64 * 1024);
        let (follower_reader, follower_writer) = tokio::io::split(follower_io);
        let handle = tokio::spawn(run_follower_stream(
            follower_reader,
            follower_writer,
            partition.clone(),
            stores,
            NodeEnvironment::Prod,
            exp,
            fast_config(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        ));
        write_frame(
            &mut leader,
            &ReplFrame::Hello(hello(1, NodeEnvironment::Prod)),
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut leader).await.unwrap(),
            ReplFrame::HelloAck(a) if a.accepted
        ));
        let heartbeat = |leader_leo: u64, isr: Vec<&str>, shrink_seq: u64| {
            ReplFrame::Heartbeat(ReplHeartbeat {
                leader_epoch: 1,
                hw: leader_leo,
                leader_leo,
                committed: None,
                epoch_start: None,
                isr: Some(isr.into_iter().map(String::from).collect()),
                shrink_seq,
            })
        };
        async fn next_ack(leader: &mut tokio::io::DuplexStream) {
            assert!(matches!(
                read_frame(leader).await.unwrap(),
                ReplFrame::Ack(_)
            ));
        }

        write_frame(&mut leader, &batch_frame(0, 1, 1, "one"))
            .await
            .unwrap();
        next_ack(&mut leader).await;
        assert!(flag.holds_for(1), "caught up with the first frame");

        // The leader shrank its set to itself and the notice was acknowledged.
        flag.revoke(1, 1);
        write_frame(&mut leader, &batch_frame(1, 2, 1, "two"))
            .await
            .unwrap();
        next_ack(&mut leader).await;
        assert!(
            !flag.holds_for(1),
            "a batch past the old target is no proof"
        );
        write_frame(&mut leader, &heartbeat(2, vec![LEADER_NODE], 1))
            .await
            .unwrap();
        next_ack(&mut leader).await;
        assert!(
            !flag.holds_for(1),
            "the leader's set does not list this node"
        );

        // A heartbeat sent before the shrink, still queued behind the notice,
        // lists this node and says nothing about the shrink.
        write_frame(&mut leader, &heartbeat(2, vec![LEADER_NODE, LOCAL_NODE], 0))
            .await
            .unwrap();
        next_ack(&mut leader).await;
        assert!(
            !flag.holds_for(1),
            "a heartbeat from before the shrink is no proof"
        );

        // Listed again after it, but the leader is ahead of this copy.
        write_frame(&mut leader, &heartbeat(4, vec![LEADER_NODE, LOCAL_NODE], 1))
            .await
            .unwrap();
        next_ack(&mut leader).await;
        assert!(
            !flag.holds_for(1),
            "listed, not yet at the leader's position"
        );
        for (base, payload) in [(2u64, "three"), (3, "four")] {
            write_frame(&mut leader, &batch_frame(base, base + 1, 1, payload))
                .await
                .unwrap();
            next_ack(&mut leader).await;
        }
        assert!(!flag.holds_for(1), "batches never give the claim back");
        write_frame(&mut leader, &heartbeat(4, vec![LEADER_NODE, LOCAL_NODE], 1))
            .await
            .unwrap();
        next_ack(&mut leader).await;
        assert!(flag.holds_for(1), "listed and at the position it reported");

        drop(leader);
        let _ = handle.await.unwrap();
    }

    /// A newer shrink starts the catch-up over; a repeat of the same one does not.
    #[test]
    fn a_repeated_notice_keeps_the_catch_up_and_a_newer_one_restarts_it() {
        let flag = CaughtUp::default();
        let mut target = CatchUpTarget::default();
        flag.set(2);
        flag.revoke(2, 5);
        target.note_heartbeat(&flag, 2, 10, 10, true, 5);
        assert!(flag.holds_for(2));

        flag.revoke(2, 6);
        target.note_heartbeat(&flag, 2, 10, 20, true, 6);
        assert!(!flag.holds_for(2), "listed at 20, the copy is at 10");
        flag.revoke(2, 6);
        target.note_heartbeat(&flag, 2, 20, 30, true, 6);
        assert!(
            flag.holds_for(2),
            "the same notice again kept the target of 20"
        );
        flag.revoke(2, 7);
        assert!(!flag.holds_for(2));
        // Marking the copy caught up by any other path (`note_led`) does not
        // lift it either; a claim of another term is not bound by it.
        flag.set(2);
        assert!(!flag.holds_for(2));
        target.note(&flag, 3, 5, 5);
        assert!(flag.holds_for(3));
    }

    /// A leader that restarts at the same epoch numbers its shrinks above every
    /// number of the incarnation before. Its notice replaces the revocation
    /// with a target of its own, and its heartbeat counts with a fresh one: the
    /// target an earlier incarnation's heartbeat set does not carry over.
    #[test]
    fn a_restarted_leaders_shrinks_do_not_inherit_the_earlier_incarnations_target() {
        let flag = CaughtUp::default();
        let mut target = CatchUpTarget::default();
        let (first, second) = (1u64 << 16, 2u64 << 16);
        flag.set(4);
        flag.revoke(4, first + 1);
        // Listed again at 100 by the first incarnation; the copy is at 50.
        target.note_heartbeat(&flag, 4, 50, 100, true, first + 1);
        assert!(!flag.holds_for(4));
        // The leader restarts and shrinks again; the copy has passed 100 but
        // the second incarnation committed up to 200 alone.
        flag.revoke(4, second + 1);
        target.note_heartbeat(&flag, 4, 150, 200, true, second + 1);
        assert!(!flag.holds_for(4), "the old target of 100 was not reused");
        target.note_heartbeat(&flag, 4, 200, 200, true, second + 1);
        assert!(flag.holds_for(4));

        // A heartbeat of a newer incarnation arriving before its notice counts
        // with a fresh target too.
        flag.revoke(4, second + 2);
        target.note_heartbeat(&flag, 4, 10, 300, true, second + 2);
        flag.revoke(4, (3u64 << 16) + 1);
        target.note_heartbeat(&flag, 4, 310, 400, true, 4u64 << 16);
        assert!(!flag.holds_for(4), "listed at 400, the copy is at 310");
    }

    /// A delayed notice of an earlier epoch does not replace a newer one.
    #[test]
    fn a_notice_of_an_earlier_epoch_does_not_replace_a_newer_revocation() {
        let flag = CaughtUp::default();
        flag.revoke(5, 3);
        flag.revoke(4, 9);
        flag.set(5);
        assert!(!flag.holds_for(5), "the revocation at epoch 5 stands");
    }

    /// Under steady writes the leader's position moves on every publish; the
    /// target is the one at the stream's first frame, so a copy that is
    /// always a few records behind still gets there.
    #[test]
    fn catching_up_under_sustained_writes_sets_the_flag() {
        let flag = CaughtUp::default();
        let mut target = CatchUpTarget::default();
        target.note(&flag, 3, 0, 100);
        assert!(!flag.holds_for(3));
        // The leader keeps writing: 150, 200 ... while the copy gains.
        target.note(&flag, 3, 60, 150);
        assert!(!flag.holds_for(3));
        target.note(&flag, 3, 100, 200);
        assert!(flag.holds_for(3), "reached the position of the first frame");
    }
}
