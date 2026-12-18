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
        ReplFrame::StatsQuery(_) => "StatsQuery",
        ReplFrame::StatsQueryReply(_) => "StatsQueryReply",
        ReplFrame::SetChange(_) => "SetChange",
        ReplFrame::SetChangeReply(_) => "SetChangeReply",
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
                            withheld: false,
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

    use super::super::frames::{
        ReplBatchHeader, ReplHello, ReplLeoQuery, ReplProducerMark, ReplTruncate,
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
                candidate_set: None,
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
                candidate_set: None,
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
}
