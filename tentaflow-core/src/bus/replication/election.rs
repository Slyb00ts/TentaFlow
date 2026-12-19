// =============================================================================
// File: bus/replication/election.rs - M2 promotion state machine (PLAN-M2 §1b)
// =============================================================================
//
// Pure functions + a pure state machine, table-tested (PLAN-M2 §1g). Nothing
// in this file performs I/O, reads the wall clock, or spawns a task - every
// timestamp a caller needs (`Instant` for deadlines, `i64` ms for the
// resulting `PartitionAssignment.updated_at_ms`) is threaded through as
// event data, and `PromotionState::step` returns the actions the manager
// (`manager.rs`) must execute; it never executes them itself.
//
// K-M2-1..K-M2-3 (PLAN-M2 §0), decided by the coordinator before this wave
// started:
//   K-M2-1: `hw` is monotonic/durable per partition. A newly promoted leader
//           starts from ITS OWN persisted `hw`, never `min(leo of ISR)`
//           (that would move `hw` backwards past records a consumer already
//           read). `Truncate` cuts a replica back only to what it keeps
//           under the new leader (`LogPosition::kept_end_in`): up to where
//           its log and the leader's part (in practice: the old leader,
//           rejoining with an un-replicated tail). A leader never orders away
//           a record that its own chain holds at the same offset and epoch:
//           the record may be acknowledged with this very replica counted, and
//           until it is fed again the leader would hold one copy too few of
//           it. The leader's handshake does it, the one place that sees the
//           log as it is (`leader::run_follower_stream`), never the election,
//           whose replies are old by the time it wins.
//   K-M2-2: `min_isr_required(rf) = floor(rf/2)+1`, computed from the
//           REPLICA SET, not the (fast-shrinking) ISR - so `acks=quorum`
//           never silently degrades to `acks=leader` as ISR shrinks.
//   K-M2-3: a follower cannot see another follower's `leo` (it only talks
//           to the leader), so a candidate queries the other replicas
//           directly (`ReplLeoQuery`/`ReplLeoReply`, 300 ms timeout) before
//           proposing. The last log wins; ties break on the lowest
//           `node_id` (mirrors `sync/core_baseline.rs::decide_roles`'s
//           tie-break pattern).
//
// The in-sync set never decides who may win, only which of two equal logs is
// preferred (`choose_candidate`). It is a snapshot of one leader's view: the
// row names the set as it was when the row was written, and a copy that has
// since caught up and acknowledged a write may be in no set this candidate
// knows. What such a copy holds is in its log, so a candidate never wins over
// a counted log that ranks above its own (`AbandonReason::Outranked`), and the
// node holding that log may always stand itself.
//
// Split-brain safety (M2-R2, PLAN-M2 §4.2) does NOT depend on any of the
// above being followed correctly - it comes entirely from
// `admitted_by_quorum` (a majority of the REPLICA set must have
// acknowledged the ledger operation, PLAN-M2 §1c) plus the materializer's
// epoch-monotonic admission gate (agent L, `core_materializer.rs`, out of
// this file's scope). LeoQuery/tie-break only improve which node wins and
// how fast - never whether an unsafe promotion can succeed.
//
// A ledger ack proves delivery, not a vote: two candidacies can both collect
// a majority of acks, and at RF ≤ 2 one replica alone admits. So an epoch is
// made a Raft term by two rules of its own. It names one leader: epochs are
// dealt round-robin over fixed per-node slots that never change hands
// (`epoch_for`, `PartitionAssignment::epoch_slots`), so concurrent
// candidacies never mint the same number, whatever replica set each stands
// on. And a replica that answers a candidacy promises its term
// (`candidacy_epoch`, `ReplLeoQuery::candidate_epoch`) - durably, on its
// partition - and follows no leader of an earlier term from then on; a
// candidate hearing a newer promise stands down
// (`AbandonReason::NewerTerm`). In the round that asks for promises only a
// reply that carries one counts toward the majority. The logs an election
// compared then stay the logs its majority holds: no earlier term can commit
// through them after they answered. Promises are asked for only in a second round
// (`ReplicationManager::run_election`), after a first that asks for none
// shows the candidacy would propose - Raft's pre-vote, so a candidate that
// defers or loses fences nobody out.
//
// A row that names a leader without an election (a handover) is not a vote
// either: it may be made, and arrive, on the minority side of a split whose
// other side elects a leader at an earlier epoch and acknowledges writes the
// named node lacks. So from RF 3 that node first wins a vote for the row's own
// epoch (`Round::Placement`), as Raft's leadership transfer ends in an
// election of its target (`ReplicationManager::holds_term`).

use std::collections::HashSet;
use std::time::Duration;

use crate::bus::replication::assignment::PartitionAssignment;
use crate::bus::replication::seam::Instant;
use crate::sync::ledger::OperationId;

/// K-M2-3: candidate's LeoQuery round trip budget.
pub const LEO_QUERY_TIMEOUT: Duration = Duration::from_millis(300);

/// How long a candidate waits for `admitted_by_quorum` after proposing,
/// before giving up and letting the caller retry later. PLAN-M2 does not
/// pin an exact number for this step; 1.5 s is chosen so a majority that is
/// merely slow to pull/ack the op - not genuinely unreachable - still has a
/// realistic chance within one attempt, while a hung attempt does not block
/// the follower's retry loop for long. Callers may use a different deadline
/// (it is threaded through `PromotionEvent::Proposed`/`Timeout`, never read
/// from this constant by `step` itself).
pub const MAJORITY_AWAIT_TIMEOUT: Duration = Duration::from_millis(1500);

/// K-M2-2: minimum ISR size required to accept writes at `acks=quorum`,
/// computed from the REPLICA SET (`replication_factor`), never from the
/// current ISR size - see this module's header for why. The same formula
/// (`floor(rf/2)+1`) is also the majority threshold `admitted_by_quorum`
/// applies to the replica set for promotion admission (PLAN-M2 §1c).
pub fn min_isr_required(replication_factor: usize) -> usize {
    replication_factor / 2 + 1
}

/// The fewest copies of a set of `replication_factor` that every majority of
/// it (`min_isr_required`) meets: with this many holding a record, an
/// election on the set always hears at least one of them. A set grows only
/// once this many of its copies hold the leader's whole log
/// (`ReplicationManager::add_replicas`), so new copies with empty logs can
/// never make up a majority that elects a leader without an acknowledged
/// record.
pub fn copies_every_majority_meets(replication_factor: usize) -> usize {
    replication_factor - replication_factor / 2
}

/// How many copies of a set of `replication_factor` must agree to leave it
/// before the next set may act (`set_change::SetChange`). A majority: it meets
/// every group that could still elect a leader or acknowledge a write on the
/// old set (`availability_quorum`, at RF 2 each copy by itself, so both are
/// asked), and two different changes of one set can never both gather it.
pub fn agreements_to_leave(replication_factor: usize) -> usize {
    min_isr_required(replication_factor)
}

/// The smallest group of replicas that may act for a partition without the
/// rest: elect a leader (`TooFewReplies`, `admitted_by_quorum`), keep one
/// leading (`PartitionLeader::has_quorum_lease`), and accept an
/// `acks=leader`/`acks=all` write.
///
/// A majority of the replica set for RF ≥ 3: two disjoint groups can never
/// both act, so a network split never produces two leaders and a leader
/// chosen from a majority of logs holds every committed record.
///
/// For RF ≤ 2 a majority is the whole set, and requiring it would let any
/// single node failure take the partition down. The owner's decision is
/// availability, Kafka-like: one in-sync replica may act alone. Accepted
/// risk - a write acknowledged only by that replica is lost if it is lost
/// too, and a plain network split between the two replicas (no failure at
/// all) lets both lead at once until they reach each other again and a
/// `Hello` fences one: the newer leadership wins, and the losing side's
/// writes that never reached the winner are dropped. `acks=quorum` keeps
/// its own contract at every RF (`min_isr_required`).
pub fn availability_quorum(replication_factor: usize) -> usize {
    if replication_factor >= 3 {
        min_isr_required(replication_factor)
    } else {
        1
    }
}

/// How many epoch slots a partition has (`PartitionAssignment::epoch_slots`)
/// - the most distinct nodes that may ever lead one topic incarnation's
/// partition, far above the largest replication factor (7). Fixed, never
/// derived from a replica set: two rows of different sets must deal epochs
/// by the same modulus, or their slots overlap.
pub const EPOCH_SLOTS: u32 = 64;

/// The first epoch after `current` in epoch slot `slot`: epochs are dealt
/// round-robin over `EPOCH_SLOTS`, and a node only ever mints in its own
/// slot (`PartitionAssignment::epoch_slot`). Two nodes minting from the same
/// term - two self-elections that did not hear each other, which at RF ≤ 2
/// need no one else's consent (`availability_quorum`), or a candidacy on an
/// old row racing a reassignment minted on a new one - therefore never land
/// on the same number, and an epoch names exactly one leader's chain.
/// Everything that compares epochs relies on that: a log written in the
/// leader's own epoch is taken for a prefix of its chain
/// (`LogPosition::kept_end`), a follower confirms a leader's term by its
/// number alone, and the newer of two leaderships is simply the higher
/// number.
///
/// The one exception is saturation: an epoch never wraps, so once no epoch
/// of `slot` is left below `u32::MAX` every slot mints `u32::MAX` itself.
/// That takes tens of millions of elections on one partition and signals
/// something else badly wrong; wrapping instead would let a long-dead
/// leader's stale epoch look current again.
pub fn epoch_for(current: u32, slot: u32) -> u32 {
    let n = u64::from(EPOCH_SLOTS);
    let slot = u64::from(slot % EPOCH_SLOTS);
    let first = u64::from(current) + 1;
    let epoch = first + (slot + n - first % n) % n;
    u32::try_from(epoch).unwrap_or(u32::MAX)
}

/// The epoch a candidacy in slot `slot` stands for: the first of its own
/// after both the term its assignment names (`current`) and the newest term
/// its partition was promised (`promised`) - unless that promise is its own
/// earlier candidacy, which nobody has outbid since. Standing again for that
/// same term keeps every promise already made to it valid, and a candidate
/// that cannot reach a majority does not climb one term per lease tick.
/// Epochs being unique per slot (`epoch_for`), a promise in the
/// candidate's own slot can only be its own.
pub fn candidacy_epoch(current: u32, promised: u32, slot: u32) -> u32 {
    if promised > current && epoch_for(promised - 1, slot) == promised {
        return promised;
    }
    epoch_for(current.max(promised), slot)
}

/// Where one replica's local log stands, as an election compares it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogPosition {
    /// The leader epoch the log was last written under
    /// (`Partition::log_epoch`): the epoch of its last batch, or of the last
    /// leader-authority truncate onto that leader's chain. Never the term a
    /// `Hello` stamped without shipping anything.
    pub epoch: u32,
    pub leo: u64,
    /// Every record below this offset is on a majority of the replica set
    /// (`Partition::committed_offset`) - majority-derived whatever the
    /// topic's `acks`, unlike `hw`.
    pub committed: u64,
}

impl LogPosition {
    /// Raft's "at least as up to date" order: the later epoch first, the
    /// longer log only within one epoch. Offset alone is not an order at
    /// all across terms - an old leader's unreplicated tail can outgrow a
    /// newer term's committed records at the same offsets.
    fn rank(&self) -> (u32, u64) {
        (self.epoch, self.leo)
    }

    /// How much of this replica's log is sure to stay under a new leader at
    /// `leader`, from the two ends alone. A log last written in the leader's
    /// own epoch is a prefix or an extension of the leader's chain, so only a
    /// tail past the leader's `leo` goes. A log of another epoch may part from
    /// the leader's anywhere above the offset it knew committed, so no more
    /// than that is sure: every record below it is on a majority, and a leader
    /// chosen from a majority of replies that ranks at least as high as each
    /// of them holds all of those (Raft's election restriction).
    ///
    /// Never below `self.committed` while `leader.leo` reaches it - which is
    /// what an election guarantees (`PromotionState::step` abandons against
    /// any reply committed past the winner's `leo`) and what a replica
    /// enforces (`BusError::TruncateBelowCommitted`).
    ///
    /// A lower bound, for an election choosing its in-sync set. The cut itself
    /// goes by `kept_end_in`.
    pub fn kept_end(&self, leader: &LogPosition) -> u64 {
        self.kept_end_in(leader, &[], |_| None)
    }

    /// Where this log and the leader's part, which is what a leader at
    /// `leader` cuts this replica back to. `held` is what the replica says of
    /// its records above its committed offset (`Partition::record_epochs_from`)
    /// and `span_of` where the leader's chain holds the records of an epoch
    /// (`Partition::epoch_span`): `[start, end)`.
    ///
    /// Records of one epoch are one leader's, written once each on top of one
    /// prefix, so two logs that both hold records of it agree up to where the
    /// first of them runs out of those. Past the highest epoch both hold they
    /// share nothing. The replica's last epoch alone does not tell: one that
    /// led a term nobody heard of has its own records on top of a tail the
    /// leader holds too, acknowledged perhaps without this replica knowing.
    ///
    /// Without an epoch both hold - a replica that says nothing of its own, or
    /// records from before epochs were kept - the committed offset is all
    /// that is sure, as in `kept_end`.
    pub fn kept_end_in(
        &self,
        leader: &LogPosition,
        held: &[(u32, u64)],
        span_of: impl Fn(u32) -> Option<(u64, u64)>,
    ) -> u64 {
        if self.epoch == leader.epoch {
            return self.leo.min(leader.leo);
        }
        let mut end = self.leo;
        for &(epoch, start) in held.iter().rev() {
            if let Some((_, leader_end)) = span_of(epoch).filter(|&(from, _)| end > from) {
                return end.min(leader_end).min(leader.leo);
            }
            end = start;
        }
        self.committed.min(self.leo).min(leader.leo)
    }
}

/// K-M2-3: picks the promotion candidate from `logs` (one entry per replica
/// that answered a `LeoQuery`) among the members of `isr`, the in-sync set the
/// candidate knows. The most up-to-date log wins (`LogPosition::rank`: epoch,
/// then `leo`); ties break on the lowest `node_id`.
///
/// This is a preference, not the safety rule: a replica missing from `isr` may
/// hold acknowledged records this candidate lacks, so the caller refuses a win
/// over any log that ranks higher, in `isr` or not (`PromotionState::step`).
///
/// `self_id` is the deterministic fallback when `logs` carries no entries
/// at all (nobody answered, or the ISR is just `[self]` and there was
/// nobody to ask) - a candidate always knows its own log without a
/// network round trip, so an empty `logs` must not make an otherwise
/// eligible sole-ISR-member candidate return `None`. When `logs` DOES carry
/// entries, callers that want `self` considered against them include
/// `(self_id, own)` in `logs` themselves - `self_id` alone never wins a
/// non-empty comparison it did not enter.
pub fn choose_candidate(
    isr: &[String],
    logs: &[(String, LogPosition)],
    self_id: &str,
) -> Option<String> {
    let mut best: Option<(&str, (u32, u64))> = None;
    for (node_id, log) in logs {
        if !isr.iter().any(|m| m == node_id) {
            continue;
        }
        let rank = log.rank();
        best = Some(match best {
            None => (node_id.as_str(), rank),
            Some((best_id, best_rank)) => {
                if rank > best_rank || (rank == best_rank && node_id.as_str() < best_id) {
                    (node_id.as_str(), rank)
                } else {
                    (best_id, best_rank)
                }
            }
        });
    }
    match best {
        Some((node_id, _)) => Some(node_id.to_string()),
        None if isr.iter().any(|m| m == self_id) => Some(self_id.to_string()),
        None => None,
    }
}

/// PLAN-M2 §1c's admission rule - "liczba wpisów `acknowledged == true` dla
/// targetów z `replicas` ≥ `floor(|replicas|/2)+1` (licząc siebie)" - with
/// the threshold now `availability_quorum`: that majority at RF ≥ 3, one
/// replica at RF ≤ 2 (see there for the accepted risk). `acked` is the set of node ids the ledger reports as
/// having acknowledged the op (`LedgerAdmission::admitted_by`, outbox
/// targets only - never includes `self_id`, since the op is local); self is
/// counted whenever it is actually a member of `replicas` (a proposing node
/// that is not even a replica is a caller bug, not a reason to inflate the
/// count).
pub fn admitted_by_quorum(acked: &[String], replicas: &[String], self_id: &str) -> bool {
    let required = availability_quorum(replicas.len());
    let mut admitted: HashSet<&str> = HashSet::new();
    if replicas.iter().any(|r| r == self_id) {
        admitted.insert(self_id);
    }
    for node_id in acked {
        if replicas.iter().any(|r| r == node_id) {
            admitted.insert(node_id.as_str());
        }
    }
    admitted.len() >= required
}

/// This node's locally-tracked role for a partition, as `manager.rs`'s
/// registry sees it right now - distinct from `bus::PartitionRole` (the
/// coordinator-facing, epoch-carrying view): this is only the input
/// `should_start_election` needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRole {
    Leader,
    Follower,
    NotReplica,
}

/// Gate before a follower spends a `LEO_QUERY_TIMEOUT` round trip on an
/// election it cannot win or should not attempt: only a `Follower` (a
/// `Leader` has nothing to promote itself to; a `NotReplica` node has no
/// business electing itself) whose lease has actually expired should start
/// one. Not only a member of the last known ISR: the one copy of an
/// acknowledged write may sit on a replica no row and no leader's report names
/// as in sync, and nobody else may then win (`AbandonReason::Outranked`).
pub fn should_start_election(lease_expired: bool, role: LocalRole) -> bool {
    role == LocalRole::Follower && lease_expired
}

/// Why a promotion attempt stopped without reaching `Promoted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbandonReason {
    /// Defensive: `step` was driven with a `LeaseExpired` event whose `isr`
    /// does not contain `self_id` - never happens as long as the caller
    /// counts itself in (`ReplicationManager::isr_for_election`), but the
    /// state machine checks it anyway rather than trusting the caller
    /// silently.
    NotInIsr,
    /// `choose_candidate` picked a different node - this attempt stops so
    /// the winner's own election (or, if it never proposes, the next lease
    /// expiry) can proceed instead of two candidates racing.
    LostElection { winner: Option<String> },
    /// `AssignmentStore::propose` returned an error (ledger unavailable,
    /// local write failure, …).
    ProposeFailed,
    /// The proposed operation never reached a majority of `replicas`
    /// before its deadline - M2-R2's split-brain guard working as
    /// intended, not a bug: this candidate stays a follower and (per
    /// `manager.rs`) retries after its own lease expires again.
    NoMajority,
    /// Fewer than a majority of the replica set (this candidate counted)
    /// answered its `LeoQuery`. Ledger acks prove delivery of the proposal,
    /// not what the acking replicas hold: only a majority of LOGS compared
    /// intersects every majority that acknowledged a write, so only then
    /// does winning the comparison mean holding every committed record.
    TooFewReplies { answered: usize, required: usize },
    /// A replier's log ranks above this candidate's, whether or not the
    /// in-sync set this candidate knows names it; or one that will not stand -
    /// a leader (from v0.6.0-beta also a log it has yet to cut) - ranks at
    /// least as high; or one has records committed past this candidate's
    /// `leo`. Winning would cut records out of that replier that a client may
    /// have been told are safe. It stands itself instead, a leader once it
    /// steps down
    /// (`manager.rs`'s quorum-lease step-down).
    Outranked { by: String },
    /// A replier had already promised a newer term than this candidacy's
    /// (`ReplLeoReply::promised_epoch`): another candidate stands above it,
    /// and a replica that promised that term refuses every leader below it.
    /// The next attempt stands above `epoch`.
    NewerTerm { epoch: u32 },
}

/// One action `PromotionState::step` asks the caller (`manager.rs`) to
/// execute. Kept data-only and `PartialEq` so tests can assert on the
/// returned `Vec<PromotionAction>` directly instead of re-deriving intent
/// from the resulting state.
#[derive(Debug, Clone, PartialEq)]
pub enum PromotionAction {
    /// Query every OTHER replica's `leo` (K-M2-3) on behalf of a candidacy
    /// for `epoch`; a replier that promises it follows no leader of an
    /// earlier term from then on. `to` never includes `self_id`.
    SendLeoQuery { to: Vec<String>, epoch: u32 },
    /// Submit this assignment as a ledger operation
    /// (`AssignmentStore::propose`).
    ProposeAssignment(PartitionAssignment),
    /// Stamp the local partition's `leader_epoch` (`Partition::
    /// set_leader_epoch`, via whatever `LeaderHandle` the manager opens).
    SetLeaderEpoch(u32),
    /// Open/refresh the per-replica feeders (`LeaderHandle`).
    StartFeeders,
}

/// Promotion state machine (PLAN-M2 §1b): `Idle -> Querying -> Proposing ->
/// AwaitingMajority -> Promoted | Abandoned`. Every variant beyond `Idle`
/// carries the full context `step` needs for its next transition - this
/// file has no side state anywhere else, so the SAME `(state, event)` pair
/// always produces the SAME `(next_state, actions)` pair (the property the
/// table tests below rely on).
#[derive(Debug, Clone)]
pub enum PromotionState {
    Idle,
    Querying {
        /// plan-app-platform §7 W4: the TentaBus instance this election is
        /// for - carried through unchanged so the eventual `PartitionAssignment`
        /// this election proposes names the right instance instead of the
        /// single-instance placeholder.
        instance_id: String,
        org_id: String,
        topic: String,
        partition: u32,
        topic_generation: u64,
        self_id: String,
        /// The epoch this candidacy stands for (`candidacy_epoch`), fixed when it
        /// starts: repliers promise exactly this term.
        epoch: u32,
        round: Round,
        own: LogPosition,
        isr: Vec<String>,
        replicas: Vec<String>,
        /// `LeoReply`s accumulated so far; never contains `self_id`.
        leos: Vec<(String, LogPosition)>,
        /// Repliers that said they will not stand (`LeoReply::can_stand`):
        /// their logs still decide truncation and the new ISR, but electing
        /// one of them would elect nobody.
        ineligible: Vec<String>,
        deadline: Instant,
    },
    Proposing {
        assignment: PartitionAssignment,
        replicas: Vec<String>,
        self_id: String,
    },
    AwaitingMajority {
        op_id: OperationId,
        epoch: u32,
        replicas: Vec<String>,
        self_id: String,
        deadline: Instant,
    },
    Promoted {
        epoch: u32,
    },
    Abandoned {
        reason: AbandonReason,
    },
}

/// What one round of `LeoQuery` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    /// Nothing: whether a candidacy would win.
    PreVote,
    /// That every replier promises the candidacy's epoch. Only a reply that
    /// promised exactly that epoch counts: an answer that promised nothing
    /// describes a log an earlier term may still append to.
    Vote,
    /// A vote for the epoch a row gave this node by naming it leader. It
    /// stands because it was chosen, so it leaves the term neither to a copy
    /// that is merely as good (`choose_candidate`) nor to the leader that
    /// handed over, whose log is the same as its own. A better log still
    /// beats it.
    Placement,
}

impl Round {
    /// Whether the round counts only repliers bound to its epoch.
    pub fn binds(self) -> bool {
        self != Round::PreVote
    }
}

/// Input to `PromotionState::step`. Every field a transition needs is
/// carried by the event itself (including wall-clock reads) so `step`
/// stays pure - `manager.rs` is the only place that ever calls
/// `Instant::now()`, reads the ledger, or dials a peer.
#[derive(Debug, Clone)]
pub enum PromotionEvent {
    /// The follower lease watchdog fired and `should_start_election`
    /// already returned `true` for this partition.
    LeaseExpired {
        /// plan-app-platform §7 W4: which TentaBus instance owns this
        /// partition - see `PromotionState::Querying`'s field of the same
        /// name.
        instance_id: String,
        org_id: String,
        topic: String,
        partition: u32,
        /// The topic incarnation the partition belongs to
        /// (`PartitionAssignment::topic_generation`), carried onto the
        /// proposal so replicas admit it into the same incarnation.
        topic_generation: u64,
        self_id: String,
        /// The epoch this candidacy stands for (`candidacy_epoch`). The
        /// caller computes it: its own partition must promise it before the
        /// log in `own` is read, so nothing an earlier term appends after
        /// that read can land.
        epoch: u32,
        round: Round,
        /// This node's own local log.
        own: LogPosition,
        isr: Vec<String>,
        replicas: Vec<String>,
        /// When the resulting `Querying` state's own `LeoQuery` round trip
        /// gives up - caller-supplied (normally `now + LEO_QUERY_TIMEOUT`,
        /// but NOT hardcoded here) so a caller driving its own wait loop on
        /// a different budget (e.g. a shorter one in tests) can never end
        /// up racing against a `deadline` this module invented on its own
        /// from a constant the caller has no way to override.
        leo_query_deadline: Instant,
    },
    /// One replica answered a `LeoQuery` (`ReplLeoReply`). `in_isr` is the
    /// REPLYING node's own belief about its ISR membership - carried for
    /// wire-shape completeness (mirrors `ReplLeoReply.in_isr`) but not
    /// consulted by `step`: candidacy safety comes from comparing the logs
    /// themselves, so a stale self-report from the replying node cannot hide
    /// a replica that outranks the candidate or is to be re-admitted to
    /// `new_isr` once caught up.
    LeoReply {
        node_id: String,
        log: LogPosition,
        in_isr: bool,
        /// Whether the replying node would stand for this partition itself
        /// (`ReplLeoReply::ineligible`, inverted). A leader that lost its
        /// quorum lease, or a node whose log awaits reconciliation, never
        /// runs an election: picking it as the winner would leave every
        /// candidate deferring to a node that never proposes.
        can_stand: bool,
        /// The newest term the replier promised
        /// (`ReplLeoReply::promised_epoch`); `None` from a replier that
        /// promised nothing.
        promised: Option<u32>,
        /// The replier understands promises (`ReplLeoReply::promises`). One
        /// that predates them is counted as before in a vote, since it
        /// could not have promised anything; see the CHANGELOG upgrade note.
        promises: bool,
        /// The replier has left the replica set this candidate stands on
        /// (`ReplLeoReply::withheld`): its answer counts neither in the
        /// pre-vote nor in the vote.
        withheld: bool,
    },
    /// A previously-scheduled deadline elapsed (or a poll tick fired before
    /// it - `step` re-checks `now` against the state's own deadline either
    /// way). `now_ms` is only consumed by the `Querying -> Proposing`
    /// transition (building `PartitionAssignment.updated_at_ms`); ignored
    /// otherwise.
    Timeout { now: Instant, now_ms: i64 },
    /// `AssignmentStore::propose` returned successfully.
    Proposed {
        op_id: OperationId,
        deadline: Instant,
    },
    /// `AssignmentStore::propose` failed.
    ProposeFailed,
    /// A poll of `LedgerAdmission::admitted_by(op_id)` - `manager.rs`
    /// polls this on its own cadence while `AwaitingMajority`.
    AckObserved { acked: Vec<String> },
    /// External reset (assignment deleted/changed under us, role no longer
    /// `Follower`, …) - returns to `Idle` from any state.
    Reset,
}

impl PromotionState {
    /// Pure transition: the same `(self, event)` always yields the same
    /// `(next_state, actions)`. `manager.rs` executes `actions` in order
    /// and drives the next event from their outcome.
    pub fn step(self, event: PromotionEvent) -> (PromotionState, Vec<PromotionAction>) {
        if matches!(event, PromotionEvent::Reset) {
            return (PromotionState::Idle, Vec::new());
        }
        match (self, event) {
            (
                PromotionState::Idle,
                PromotionEvent::LeaseExpired {
                    instance_id,
                    org_id,
                    topic,
                    partition,
                    topic_generation,
                    self_id,
                    epoch,
                    round,
                    own,
                    isr,
                    replicas,
                    leo_query_deadline,
                },
            ) => {
                if !isr.iter().any(|m| m == &self_id) {
                    return (
                        PromotionState::Abandoned {
                            reason: AbandonReason::NotInIsr,
                        },
                        Vec::new(),
                    );
                }
                let to: Vec<String> = replicas
                    .iter()
                    .filter(|r| *r != &self_id)
                    .cloned()
                    .collect();
                let deadline = leo_query_deadline;
                (
                    PromotionState::Querying {
                        instance_id,
                        org_id,
                        topic,
                        partition,
                        topic_generation,
                        self_id,
                        epoch,
                        round,
                        own,
                        isr,
                        replicas,
                        leos: Vec::new(),
                        ineligible: Vec::new(),
                        deadline,
                    },
                    vec![PromotionAction::SendLeoQuery { to, epoch }],
                )
            }

            (
                PromotionState::Querying {
                    instance_id,
                    org_id,
                    topic,
                    partition,
                    topic_generation,
                    self_id,
                    epoch,
                    round,
                    own,
                    isr,
                    replicas,
                    mut leos,
                    mut ineligible,
                    deadline,
                },
                PromotionEvent::LeoReply {
                    node_id,
                    log,
                    in_isr: _,
                    can_stand,
                    promised,
                    promises,
                    withheld,
                },
            ) => {
                // Epochs are unique per leader (`epoch_for`), so a promise
                // of exactly this epoch is this candidacy's own.
                if let Some(newer) = promised.filter(|p| *p > epoch) {
                    return (
                        PromotionState::Abandoned {
                            reason: AbandonReason::NewerTerm { epoch: newer },
                        },
                        Vec::new(),
                    );
                }
                // A vote counts only a replier bound by it: one that
                // promised nothing (a restart that does not know the
                // partition yet, a verdict that changed while it answered)
                // may still follow a leader of an earlier term, which could
                // then commit through it past the log it reported here.
                let unbound = withheld || (round.binds() && promises && promised != Some(epoch));
                // Recorded regardless of the replying node's own `in_isr`
                // self-report: a stale or over-cautious one must not hide a
                // replica whose log ranks above ours, which this candidacy
                // must lose to, nor one that has caught back up to
                // `own.committed` and belongs in `new_isr`.
                if !unbound && replicas.iter().any(|r| r == &node_id) {
                    ineligible.retain(|id| *id != node_id);
                    if !can_stand {
                        ineligible.push(node_id.clone());
                    }
                    match leos.iter_mut().find(|(id, _)| *id == node_id) {
                        Some(existing) => existing.1 = log,
                        None => leos.push((node_id, log)),
                    }
                }
                (
                    PromotionState::Querying {
                        instance_id,
                        org_id,
                        topic,
                        partition,
                        topic_generation,
                        self_id,
                        epoch,
                        round,
                        own,
                        isr,
                        replicas,
                        leos,
                        ineligible,
                        deadline,
                    },
                    Vec::new(),
                )
            }

            (
                PromotionState::Querying {
                    instance_id,
                    org_id,
                    topic,
                    partition,
                    topic_generation,
                    self_id,
                    epoch,
                    round,
                    own,
                    isr,
                    replicas,
                    leos,
                    ineligible,
                    deadline,
                },
                PromotionEvent::Timeout { now, now_ms },
            ) => {
                if now < deadline {
                    return (
                        PromotionState::Querying {
                            instance_id,
                            org_id,
                            topic,
                            partition,
                            topic_generation,
                            self_id,
                            epoch,
                            round,
                            own,
                            isr,
                            replicas,
                            leos,
                            ineligible,
                            deadline,
                        },
                        Vec::new(),
                    );
                }
                let required = availability_quorum(replicas.len());
                let answered = leos.len() + 1;
                if answered < required {
                    return (
                        PromotionState::Abandoned {
                            reason: AbandonReason::TooFewReplies { answered, required },
                        },
                        Vec::new(),
                    );
                }
                let mut candidates: Vec<(String, LogPosition)> = leos
                    .iter()
                    .filter(|(id, _)| !ineligible.contains(id))
                    .cloned()
                    .collect();
                candidates.push((self_id.clone(), own));
                let placed = round == Round::Placement;
                // Any counted log that ranks higher, in the in-sync set this
                // node knows or not: a copy that caught up after that set was
                // written may be the only counted one holding a write its
                // leader acknowledged through it.
                let outranking = leos.iter().find(|(id, log)| {
                    log.rank() > own.rank()
                        || (!placed && ineligible.contains(id) && log.rank() == own.rank())
                        || log.committed > own.leo
                });
                let winner = if placed {
                    Some(self_id.clone())
                } else {
                    choose_candidate(&isr, &candidates, &self_id)
                };
                match winner {
                    Some(winner) if winner == self_id && outranking.is_some() => (
                        PromotionState::Abandoned {
                            reason: AbandonReason::Outranked {
                                by: outranking.map(|(id, _)| id.clone()).unwrap_or_default(),
                            },
                        },
                        Vec::new(),
                    ),
                    Some(winner) if winner == self_id => {
                        // ISR for the new assignment is self plus every
                        // replica whose log, once reconciled with ours
                        // (`LogPosition::kept_end`), still reaches our own
                        // committed offset - one behind it was never in sync.
                        let mut new_isr: Vec<String> = leos
                            .iter()
                            .filter(|(_, log)| log.kept_end(&own) >= own.committed)
                            .map(|(id, _)| id.clone())
                            .collect();
                        new_isr.push(self_id.clone());
                        new_isr.sort();
                        new_isr.dedup();

                        let assignment = PartitionAssignment {
                            instance_id,
                            org_id,
                            topic,
                            partition,
                            leader_node_id: self_id.clone(),
                            replicas: replicas.clone(),
                            isr: new_isr,
                            leader_epoch: epoch,
                            updated_at_ms: now_ms,
                            topic_generation,
                            epoch_slots: Default::default(),
                        };
                        let action = PromotionAction::ProposeAssignment(assignment.clone());
                        (
                            PromotionState::Proposing {
                                assignment,
                                replicas,
                                self_id,
                            },
                            vec![action],
                        )
                    }
                    winner => (
                        PromotionState::Abandoned {
                            reason: AbandonReason::LostElection { winner },
                        },
                        Vec::new(),
                    ),
                }
            }

            (
                PromotionState::Proposing {
                    assignment,
                    replicas,
                    self_id,
                },
                PromotionEvent::Proposed { op_id, deadline },
            ) => (
                PromotionState::AwaitingMajority {
                    op_id,
                    epoch: assignment.leader_epoch,
                    replicas,
                    self_id,
                    deadline,
                },
                Vec::new(),
            ),

            (PromotionState::Proposing { .. }, PromotionEvent::ProposeFailed) => (
                PromotionState::Abandoned {
                    reason: AbandonReason::ProposeFailed,
                },
                Vec::new(),
            ),

            (
                PromotionState::AwaitingMajority {
                    op_id,
                    epoch,
                    replicas,
                    self_id,
                    deadline,
                },
                PromotionEvent::AckObserved { acked },
            ) => {
                if admitted_by_quorum(&acked, &replicas, &self_id) {
                    let actions = vec![
                        PromotionAction::SetLeaderEpoch(epoch),
                        PromotionAction::StartFeeders,
                    ];
                    (PromotionState::Promoted { epoch }, actions)
                } else {
                    (
                        PromotionState::AwaitingMajority {
                            op_id,
                            epoch,
                            replicas,
                            self_id,
                            deadline,
                        },
                        Vec::new(),
                    )
                }
            }

            (
                PromotionState::AwaitingMajority {
                    op_id,
                    epoch,
                    replicas,
                    self_id,
                    deadline,
                },
                PromotionEvent::Timeout { now, .. },
            ) => {
                if now < deadline {
                    (
                        PromotionState::AwaitingMajority {
                            op_id,
                            epoch,
                            replicas,
                            self_id,
                            deadline,
                        },
                        Vec::new(),
                    )
                } else {
                    (
                        PromotionState::Abandoned {
                            reason: AbandonReason::NoMajority,
                        },
                        Vec::new(),
                    )
                }
            }

            // Terminal states (`Promoted`/`Abandoned`) and mismatched
            // (state, event) pairs (e.g. a stray `LeoReply` after
            // `Idle`/`Proposing`): no transition, no actions.
            (state, _) => (state, Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    fn ss(vs: &[&str]) -> Vec<String> {
        vs.iter().map(|v| s(v)).collect()
    }

    fn op_id(byte: u8) -> OperationId {
        OperationId::from_hash([byte; 32])
    }

    // ---- min_isr_required / next_epoch -----------------------------------

    /// A replica's slot as a row written before slots existed derives it:
    /// its position in the sorted set.
    fn slot_in(replicas: &[&str], node: &str) -> u32 {
        let mut sorted = replicas.to_vec();
        sorted.sort_unstable();
        sorted.iter().position(|r| *r == node).expect("a member") as u32
    }

    /// Nodes that stand from the same term without hearing each other - the
    /// RF <= 2 split, where neither needs the other's consent - never claim
    /// the same epoch number, from any term, whatever their slots.
    #[test]
    fn nodes_standing_from_one_term_never_mint_the_same_epoch() {
        for current in (0..200u32).chain(u32::MAX - 200..u32::MAX - 64) {
            let minted: HashSet<u32> = (0..EPOCH_SLOTS)
                .map(|slot| epoch_for(current, slot))
                .collect();
            assert_eq!(minted.len(), EPOCH_SLOTS as usize, "current={current}");
            assert!(minted.iter().all(|e| *e > current));
        }
    }

    /// The copies that agreed to leave a set are in every group that could
    /// still act for it, and in every other group of that size; no smaller
    /// number does both. And what the new set needs of the old log is met too:
    /// its elections hear a copy of it.
    #[test]
    fn the_copies_that_left_a_set_meet_every_group_that_could_act_for_it() {
        for rf in 1..=7usize {
            let left = agreements_to_leave(rf);
            assert!(left <= rf, "rf={rf}");
            assert!(left + availability_quorum(rf) > rf, "rf={rf}");
            assert!(left + min_isr_required(rf) > rf, "rf={rf}");
            assert!(2 * left > rf && 2 * (left - 1) <= rf, "rf={rf}");
            let holders = copies_every_majority_meets(rf + 1);
            assert!(
                holders + availability_quorum(rf + 1) > rf || rf < 2,
                "rf={rf}"
            );
        }
        assert_eq!(agreements_to_leave(2), 2);
        assert_eq!(agreements_to_leave(3), 2);
        assert_eq!(agreements_to_leave(4), 3);
    }

    /// Every majority of a set meets that many copies, and one fewer is not
    /// enough: some majority avoids them all.
    #[test]
    fn every_majority_meets_the_copies_a_set_needs_before_it_grows() {
        for rf in 1..=7usize {
            let holders = copies_every_majority_meets(rf);
            assert!(holders + min_isr_required(rf) > rf, "rf={rf}");
            assert!(holders - 1 + min_isr_required(rf) <= rf, "rf={rf}");
        }
        assert_eq!(copies_every_majority_meets(5), 3);
        assert_eq!(copies_every_majority_meets(4), 2);
        assert_eq!(copies_every_majority_meets(2), 1);
    }

    // ---- kept_end_in ------------------------------------------------------

    /// The epochs of a chain's records from the one right below `from` on,
    /// with where each begins, as `Partition::record_epochs_from` gives them.
    fn epochs_from(chain: &[u32], from: u64) -> Vec<(u32, u64)> {
        let mut spans: Vec<(u32, u64)> = Vec::new();
        for (offset, &epoch) in chain.iter().enumerate() {
            if spans.last().is_none_or(|&(last, _)| last != epoch) {
                spans.push((epoch, offset as u64));
            }
        }
        let kept = spans
            .iter()
            .rposition(|&(_, start)| start < from.max(1))
            .unwrap_or(0);
        spans.split_off(kept.min(spans.len()))
    }

    /// Where a chain holds the records of `epoch`, as `Partition::epoch_span`.
    fn span_in(chain: &[u32], epoch: u32) -> Option<(u64, u64)> {
        let from = chain.iter().position(|e| *e == epoch)?;
        let to = chain.iter().rposition(|e| *e == epoch)? + 1;
        Some((from as u64, to as u64))
    }

    /// The replica that wrote records of its own term on top of records the
    /// leader holds too: only its own term goes. Told its last epoch alone,
    /// the leader takes it back to its committed offset, record 3 and 4 with
    /// it, which may be acknowledged on those two copies only.
    #[test]
    fn a_tail_the_leader_holds_too_stays_under_records_of_a_term_nobody_heard_of() {
        let leader_chain = [1, 1, 1, 1, 1];
        let replica = log(65, 6, 3);
        let leader = log(1, 5, 3);
        let span_of = |epoch| span_in(&leader_chain, epoch);
        assert_eq!(replica.kept_end_in(&leader, &[(1, 0), (65, 5)], span_of), 5);
        assert_eq!(replica.kept_end_in(&leader, &[(65, 0)], span_of), 3);
    }

    /// The cut goes exactly where two logs part, for every pair of chains of
    /// up to four records in four terms: no record both hold is ordered away,
    /// and none of the replica's own stays. A record is its offset and epoch,
    /// and one leader writes all records of an epoch on top of one prefix, so
    /// two chains holding the same epoch are equal up to where it first ends;
    /// pairs no two logs could be are passed over.
    #[test]
    fn the_cut_is_where_the_two_logs_part() {
        let mut chains: Vec<Vec<u32>> = vec![Vec::new()];
        for length in 1..=4usize {
            let longer: Vec<Vec<u32>> = chains
                .iter()
                .filter(|chain| chain.len() == length - 1)
                .flat_map(|chain| {
                    let from = chain.last().copied().unwrap_or(1);
                    (from..=4).map(move |epoch| [chain.as_slice(), &[epoch]].concat())
                })
                .collect();
            chains.extend(longer);
        }
        let mut pairs = 0;
        for replica in &chains {
            for leader in &chains {
                let parting = replica.iter().zip(leader).take_while(|(a, b)| a == b);
                let parting = parting.count() as u64;
                let one_leader_per_epoch =
                    (1..=4).all(
                        |epoch| match (span_in(replica, epoch), span_in(leader, epoch)) {
                            (Some((_, a)), Some((_, b))) => a.min(b) <= parting,
                            _ => true,
                        },
                    );
                if !one_leader_per_epoch {
                    continue;
                }
                for committed in 0..=parting {
                    pairs += 1;
                    let at = |chain: &[u32]| {
                        log(
                            chain.last().copied().unwrap_or(0),
                            chain.len() as u64,
                            committed,
                        )
                    };
                    let held = epochs_from(replica, committed);
                    let span_of = |epoch| span_in(leader, epoch);
                    let kept = at(replica).kept_end_in(&at(leader), &held, span_of);
                    assert_eq!(
                        kept, parting,
                        "replica {replica:?}, leader {leader:?}, committed {committed}"
                    );
                    assert!(at(replica).kept_end(&at(leader)) <= parting);
                }
            }
        }
        assert!(pairs > 1_000, "{pairs} pairs");
    }

    // ---- choose_candidate --------------------------------------------------

    #[test]
    fn choose_candidate_picks_max_leo_in_isr() {
        let isr = ss(&["a", "b", "c"]);
        let leos = vec![
            (s("a"), log(1, 10, 0)),
            (s("b"), log(1, 30, 0)),
            (s("c"), log(1, 20, 0)),
        ];
        assert_eq!(choose_candidate(&isr, &leos, "a"), Some(s("b")));
    }

    // ---- admitted_by_quorum ----------------------------------------------

    #[test]
    fn admitted_by_quorum_ignores_acks_from_non_replicas() {
        let replicas = ss(&["l", "f1", "f2"]);
        assert!(!admitted_by_quorum(&ss(&["stranger"]), &replicas, "l"));
    }

    // ---- PromotionState::step: happy path -----------------------------------

    /// A log last written under `epoch`.
    fn log(epoch: u32, leo: u64, committed: u64) -> LogPosition {
        LogPosition {
            epoch,
            leo,
            committed,
        }
    }

    /// Builds a `LeaseExpired` whose own log was written under the current
    /// epoch - the ordinary follower of the last leader.
    fn lease_expired(
        isr: &[&str],
        replicas: &[&str],
        self_id: &str,
        epoch: u32,
        own_leo: u64,
        own_hw: u64,
        now: Instant,
    ) -> PromotionEvent {
        PromotionEvent::LeaseExpired {
            instance_id: s("tentabus-00000001"),
            org_id: s("org-1"),
            topic: s("orders"),
            partition: 0,
            topic_generation: 7,
            self_id: s(self_id),
            epoch: epoch_for(epoch, slot_in(replicas, self_id)),
            round: Round::PreVote,
            own: log(epoch, own_leo, own_hw),
            isr: ss(isr),
            replicas: ss(replicas),
            leo_query_deadline: now + LEO_QUERY_TIMEOUT,
        }
    }

    #[test]
    fn full_promotion_happy_path_reaches_promoted() {
        let t0 = Instant::now();
        let state = PromotionState::Idle;

        // 1. lease expiry -> Querying, sends LeoQuery to the other replicas.
        let (state, actions) = state.step(lease_expired(
            &["f1", "f2", "l"],
            &["l", "f1", "f2"],
            "f1",
            5,
            100,
            90,
            t0,
        ));
        assert_eq!(
            actions,
            vec![PromotionAction::SendLeoQuery {
                to: ss(&["l", "f2"]),
                epoch: 64
            }]
        );
        assert!(matches!(state, PromotionState::Querying { .. }));

        // 2. f2 answers with a lower leo than us; the (crashed) old leader
        // never answers.
        let (state, actions) = state.step(PromotionEvent::LeoReply {
            node_id: s("f2"),
            log: log(5, 80, 80),
            in_isr: true,
            can_stand: true,
            promised: None,
            promises: true,
            withheld: false,
        });
        assert!(actions.is_empty());

        // 3. LeoQuery deadline elapses: we (f1, leo=100) have the highest
        // leo among ISR members who answered (+ourselves) -> Proposing.
        let (state, actions) = state.step(PromotionEvent::Timeout {
            now: t0 + LEO_QUERY_TIMEOUT,
            now_ms: 1_000,
        });
        let assignment = match actions.as_slice() {
            [PromotionAction::ProposeAssignment(a)] => a.clone(),
            other => panic!("expected exactly one ProposeAssignment, got {other:?}"),
        };
        assert_eq!(assignment.leader_node_id, "f1");
        assert_eq!(assignment.leader_epoch, 64);
        assert_eq!(assignment.updated_at_ms, 1_000);
        assert_eq!(
            assignment.topic_generation, 7,
            "the proposal stays in the partition's topic incarnation"
        );
        // f2's leo (80) < own_hw (90): not caught up, excluded from the new ISR.
        assert_eq!(assignment.isr, vec![s("f1")]);
        assert!(matches!(state, PromotionState::Proposing { .. }));

        // 4. propose succeeds.
        let (state, actions) = state.step(PromotionEvent::Proposed {
            op_id: op_id(1),
            deadline: t0 + LEO_QUERY_TIMEOUT + MAJORITY_AWAIT_TIMEOUT,
        });
        assert!(actions.is_empty());
        assert!(matches!(state, PromotionState::AwaitingMajority { .. }));

        // 5. majority acks -> Promoted, with SetLeaderEpoch + StartFeeders.
        let (state, actions) = state.step(PromotionEvent::AckObserved {
            acked: vec![s("f2")],
        });
        assert_eq!(
            actions,
            vec![
                PromotionAction::SetLeaderEpoch(64),
                PromotionAction::StartFeeders,
            ]
        );
        assert!(matches!(state, PromotionState::Promoted { epoch: 64 }));
    }

    // ---- log epochs: an uncommitted tail never wins on offset alone -------

    #[test]
    fn choose_candidate_prefers_a_later_epoch_over_a_longer_log() {
        let isr = ss(&["x", "y", "z"]);
        let logs = vec![
            (s("x"), log(1, 120, 90)),
            (s("y"), log(2, 100, 100)),
            (s("z"), log(2, 100, 100)),
        ];
        assert_eq!(choose_candidate(&isr, &logs, "x"), Some(s("y")));
    }

    /// RF=3, acks=quorum: `l` and `f2` hold records to 100 (committed); `f1`
    /// is at 90; `f2` is down and `l` lost its quorum lease. `l` will not
    /// stand, and electing `f1` - its ledger ack is a majority - would cut
    /// `l` below its committed offset and lose those records everywhere.
    #[test]
    fn a_shorter_candidate_never_wins_over_committed_records_of_a_replier_that_will_not_stand() {
        let t0 = Instant::now();
        let (state, _) = PromotionState::Idle.step(lease_expired(
            &["f1", "f2", "l"],
            &["l", "f1", "f2"],
            "f1",
            2,
            90,
            90,
            t0,
        ));
        let (state, _) = state.step(PromotionEvent::LeoReply {
            node_id: s("l"),
            log: log(2, 100, 100),
            in_isr: true,
            can_stand: false,
            promised: None,
            promises: true,
            withheld: false,
        });
        let (state, actions) = state.step(PromotionEvent::Timeout {
            now: t0 + LEO_QUERY_TIMEOUT,
            now_ms: 1,
        });
        assert!(actions.is_empty());
        assert!(matches!(
            state,
            PromotionState::Abandoned {
                reason: AbandonReason::Outranked { ref by }
            } if by == "l"
        ));
    }

    /// What one candidacy of `f1`, holding `own`, ends in when `f2` answers
    /// with `other`. The in-sync set `f1` knows does not name `f2`.
    fn against_a_copy_outside_the_isr(
        own: LogPosition,
        other: LogPosition,
        can_stand: bool,
    ) -> PromotionState {
        let t0 = Instant::now();
        let mut event = lease_expired(&["f1", "l"], &["l", "f1", "f2"], "f1", 5, 0, 0, t0);
        if let PromotionEvent::LeaseExpired { own: held, .. } = &mut event {
            *held = own;
        }
        let (state, _) = PromotionState::Idle.step(event);
        let (state, _) = state.step(PromotionEvent::LeoReply {
            node_id: s("f2"),
            log: other,
            in_isr: false,
            can_stand,
            promised: None,
            promises: true,
            withheld: false,
        });
        let (state, _) = state.step(PromotionEvent::Timeout {
            now: t0 + LEO_QUERY_TIMEOUT,
            now_ms: 1,
        });
        state
    }

    /// A node that a row named leader stands against the leader that handed
    /// over, which will not stand itself and holds the same log, and wins. It
    /// loses to a better log like any candidate: somebody was elected at an
    /// earlier epoch meanwhile and acknowledged records the node lacks.
    #[test]
    fn a_placed_node_wins_over_an_equal_log_and_loses_to_a_better_one() {
        let own = log(5, 10, 10);
        let outcome = |theirs: LogPosition| {
            let t0 = Instant::now();
            let mut event = lease_expired(&["f1", "l"], &["l", "f1", "f2"], "f1", 5, 10, 10, t0);
            if let PromotionEvent::LeaseExpired { round, .. } = &mut event {
                *round = Round::Placement;
            }
            let (state, _) = PromotionState::Idle.step(event);
            let (state, _) = state.step(PromotionEvent::LeoReply {
                node_id: s("l"),
                log: theirs,
                in_isr: true,
                can_stand: false,
                promised: Some(64),
                promises: true,
                withheld: false,
            });
            let (state, _) = state.step(PromotionEvent::Timeout {
                now: t0 + LEO_QUERY_TIMEOUT,
                now_ms: 1,
            });
            state
        };
        assert!(matches!(outcome(own), PromotionState::Proposing { .. }));
        assert!(matches!(
            outcome(log(7, 8, 8)),
            PromotionState::Abandoned {
                reason: AbandonReason::Outranked { by }
            } if by == "l"
        ));
    }

    /// A counted log that ranks above the candidate's stops it although the
    /// candidate's in-sync set does not name its holder: that set is as old as
    /// the row, and the holder may have acknowledged a write since. Equal and
    /// shorter logs do not stop it, so one of the two can always win.
    #[test]
    fn a_candidate_never_wins_over_a_longer_log_outside_the_isr_it_knows() {
        let outranked = |state| {
            matches!(
                state,
                PromotionState::Abandoned {
                    reason: AbandonReason::Outranked { by }
                } if by == "f2"
            )
        };
        let wins = |state| matches!(state, PromotionState::Proposing { .. });
        let own = log(5, 10, 10);
        for can_stand in [true, false] {
            for longer in [log(5, 11, 10), log(6, 3, 3)] {
                assert!(
                    outranked(against_a_copy_outside_the_isr(own, longer, can_stand)),
                    "{longer:?}, can_stand={can_stand}"
                );
            }
            for shorter in [log(5, 9, 9), log(4, 30, 9)] {
                assert!(
                    wins(against_a_copy_outside_the_isr(own, shorter, can_stand)),
                    "{shorter:?}, can_stand={can_stand}"
                );
            }
        }
        assert!(wins(against_a_copy_outside_the_isr(own, own, true)));
        assert!(outranked(against_a_copy_outside_the_isr(own, own, false)));
    }
}
