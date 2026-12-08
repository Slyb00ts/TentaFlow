// =============================================================================
// File: bus/replication/frames.rs - M2 replication wire frames + codec
// =============================================================================
//
// PLAN-M2 §1b: frozen wave-0 contract. Agents RL (`leader.rs`) and RF
// (`follower.rs`) both build against this module read-only starting wave 1
// - nothing here should need to change shape once they land; if it does,
// that is a coordinator-only edit (PLAN-M2 §2).
//
// Wire shape, uniform across every frame kind:
//
//   [u8 kind][u32 cbor_len][cbor bytes][u32 raw_len][raw bytes]
//
// `raw` carries the actual batch bytes for `ReplFrame::Batch` ONLY (the
// follower's `Partition::append_replicated` wants the exact bytes the
// leader's `PartitionReader::fetch_from_offset` returned, zero
// re-serialization - PLAN-M2 §1a); every other kind always writes
// `raw_len = 0` and no raw bytes. Keeping the trailing `[u32 raw_len][raw]`
// present (even if empty) on every frame, rather than only on `Batch`,
// means `read_frame`/`write_frame` never need a kind-dependent branch for
// how many sections to read - only for what to do with them.
//
// CBOR (not the crate's `minicbor`) because this framing is deliberately
// modeled on `sync/baseline_transport.rs`'s len-prefixed `ciborium` frames
// (the existing "bulk stream over a dedicated ALPN" pattern this repo
// already trusts), and `ciborium`'s serde integration matches this
// module's plain `#[derive(Serialize, Deserialize)]` structs without any
// hand-written encode/decode per field.

use bytes::{Buf, Bytes, BytesMut};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Upper bound on one frame's total wire size (kind byte + both
/// length-prefixed sections). PLAN-M2 §1b's own number: generous for a
/// control frame (Hello/Ack/Heartbeat/…, all well under 1 KiB even with
/// long node ids), and large enough for one `Batch` frame's raw bytes -
/// `batch_max_bytes` (PLAN §5.3.1 default 1 MiB) plus CBOR/index overhead
/// never comes close.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

const KIND_HELLO: u8 = 0;
const KIND_HELLO_ACK: u8 = 1;
const KIND_BATCH: u8 = 2;
const KIND_ACK: u8 = 3;
const KIND_HEARTBEAT: u8 = 4;
const KIND_TRUNCATE: u8 = 5;
const KIND_LEO_QUERY: u8 = 6;
const KIND_LEO_REPLY: u8 = 7;
const KIND_OFFSETS: u8 = 8;
const KIND_PRODUCE_FORWARD: u8 = 9;
const KIND_PRODUCE_FORWARD_REPLY: u8 = 10;
const KIND_CONSUME_FORWARD: u8 = 11;
const KIND_CONSUME_FORWARD_REPLY: u8 = 12;
const KIND_TRANSFER_FORWARD: u8 = 13;
const KIND_TRANSFER_FORWARD_REPLY: u8 = 14;
const KIND_COMMIT_FORWARD: u8 = 15;
const KIND_COMMIT_FORWARD_REPLY: u8 = 16;

/// `ReplHello::bus_features` / `ReplHelloAck::bus_features` bit: this node
/// accepts `ReplFrame::ProduceForward` on a fresh stream and answers with
/// `ProduceForwardReply`.
pub const BUS_FEATURE_PRODUCE_FORWARD: u32 = 1 << 0;

/// `bus_features` bit: this node accepts `ReplFrame::ConsumeForward` on a
/// fresh stream and answers with `ConsumeForwardReply`. A separate bit from
/// `BUS_FEATURE_PRODUCE_FORWARD`: a build that forwards writes but predates
/// consume forwarding would drop the new frame without an answer.
pub const BUS_FEATURE_CONSUME_FORWARD: u32 = 1 << 1;

/// `bus_features` bit: this node accepts `ReplFrame::TransferForward` on a
/// fresh stream and answers with `TransferForwardReply`: the leader of a
/// partition runs a leadership transfer asked of another node.
pub const BUS_FEATURE_TRANSFER_FORWARD: u32 = 1 << 2;

/// `bus_features` bit: this node accepts `ReplFrame::CommitForward` on a
/// fresh stream and answers with `CommitForwardReply`, and honours
/// `ConsumeForward::manual` (a read that does not commit). One bit for both on
/// purpose: a build without it ignores the `manual` field and would commit the
/// records of a read that asked not to, so a manual read is never handed to
/// a leader that lacks the bit. Deliberately NOT part of
/// `BUS_FEATURES_FORWARDING`: the three older kinds are what a node needs to
/// lead a topic of a spread, and a build before this bit still does that.
pub const BUS_FEATURE_COMMIT_FORWARD: u32 = 1 << 3;

/// `bus_features` bit: this build knows bridges to external systems: the
/// `core.bus_bridge` ledger resource and the protected bridge key (its key
/// screens never rotate or delete a key whose verifier is the bridge
/// placeholder, and its materializer keeps the bridge rows). Not part of
/// `BUS_FEATURES_FORWARDING`: it says nothing about forwarding. A bridge is
/// created only when every node of the instance advertises it
/// (`ReplicationCoordinator::node_bridge_support`).
pub const BUS_FEATURE_BRIDGES: u32 = 1 << 4;

/// `bus_features` bit: this node's `ProduceForward` handler understands
/// `ForwardRecord::seq` and the per-record deduplication of a bridge stream
/// (`PublishRecord::seq`). A leader without it would take the records as a
/// plain batch, so a stream is only forwarded to a node that has the bit
/// (`strip_stream`); to the others the records go with no producer, and a
/// replay after a crash may repeat them.
pub const BUS_FEATURE_STREAM_SEQ: u32 = 1 << 5;

/// Removes what only a node with `BUS_FEATURE_STREAM_SEQ` understands from a
/// forwarded write: the producer and the numbers of the records.
/// Only a write that carries numbered records is a stream; an ordinary
/// idempotent publish keeps its producer (the batch idempotency of an older
/// leader is the same as before).
pub fn strip_stream(request: &mut ProduceForward) {
    let numbered = request
        .groups
        .iter()
        .flat_map(|group| &group.records)
        .any(|record| record.seq.is_some());
    if !numbered {
        return;
    }
    request.producer = None;
    for group in &mut request.groups {
        for record in &mut group.records {
            record.seq = None;
        }
    }
}

/// What a node must advertise to lead a topic of a spread (`BusService::
/// create_topic`) and to take part in moving leaders: the nodes that do not
/// lead a topic hand it their writes, stateless reads and leadership
/// transfers, so every kind of forwarding of this build has to be understood.
/// The three kinds arrived together, in the one TB-04 line.
pub const BUS_FEATURES_FORWARDING: u32 =
    BUS_FEATURE_PRODUCE_FORWARD | BUS_FEATURE_CONSUME_FORWARD | BUS_FEATURE_TRANSFER_FORWARD;

/// Every feature bit this build advertises.
pub const LOCAL_BUS_FEATURES: u32 = BUS_FEATURES_FORWARDING
    | BUS_FEATURE_COMMIT_FORWARD
    | BUS_FEATURE_BRIDGES
    | BUS_FEATURE_STREAM_SEQ;

/// First frame on a new leader->follower replication stream (PLAN-M2 §1b).
/// Carries both fencing checks a stream establishment needs (PLAN-M2 §1b
/// "Fencing środowisk"): `environment` here is the Hello/HelloAck half of
/// the two independent environment gates (the other is the mesh accept-arm
/// check in `mesh/iroh_manager.rs`, PLAN-M2 §1d).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplHello {
    /// plan-app-platform §1.6: which TentaBus instance this Hello belongs
    /// to - the leading identity component now that one mesh node can run
    /// several instances sharing the single `ALPN_BUS` accept slot
    /// (`replication::router`). `#[serde(default)]` keeps a frame from a
    /// peer built before this field existed decodable (empty string), but
    /// an empty value is never treated as "some instance": both
    /// `ReplicationManager::accept_hello` and the router reject it with
    /// `ReplReject::UnknownInstance` rather than silently defaulting to
    /// whichever instance happens to answer first.
    #[serde(default)]
    pub instance_id: String,
    pub org_id: String,
    pub topic: String,
    pub partition: u32,
    pub leader_node_id: String,
    pub leader_epoch: u32,
    pub replicas: Vec<String>,
    pub environment: NodeEnvironment,
    /// The topic incarnation the leader leads
    /// (`PartitionAssignment::topic_generation`). Epochs restart at 1 when a
    /// topic is deleted and re-created, so without it a leader still serving
    /// the deleted incarnation at epoch 3 outranks a follower of the new one
    /// at epoch 1: the follower adopts the dead claim and appends the old
    /// incarnation's records into the new log. `accept_hello` refuses a
    /// Hello whose incarnation differs from the one it holds.
    ///
    /// `None` is a leader built before this field (appended with
    /// `#[serde(default)]`, no `SCHEMA_VERSION` bump): its incarnation is
    /// unknown and the Hello is judged by epoch alone, exactly as that build
    /// did. The protection therefore holds between upgraded nodes; a fleet
    /// is only fully covered once every node runs a build that sends it.
    #[serde(default)]
    pub topic_generation: Option<u64>,
    /// `BUS_FEATURE_*` bits the leader supports. Appended: `0` from a peer
    /// that predates it, which is taken to support none of them.
    #[serde(default)]
    pub bus_features: u32,
}

/// Follower's response to `ReplHello`. `accepted = false` always carries a
/// `reject` explaining why (PLAN-M2 §1b); `accepted = true` carries the
/// follower's own offsets so the leader knows where to resume feeding from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplHelloAck {
    pub accepted: bool,
    pub follower_leo: u64,
    pub follower_hw: u64,
    pub follower_epoch: u32,
    pub environment: NodeEnvironment,
    pub reject: Option<ReplReject>,
    /// The epoch of the follower's last record (`Partition::record_epoch`),
    /// read BEFORE it stamped this Hello's epoch (`follower_epoch` is
    /// after). A log of another epoch than the leader's may diverge from the
    /// leader's chain below the leader's `leo` too, so the leader cuts it
    /// back to its `hw` (`election::LogPosition::kept_end`). A claim
    /// (`tentaflow_bus::epochs`) is left out: it holds no record, and the
    /// first record the leader feeds at its offset replaces it. Appended:
    /// `None` from a follower that predates it, which is judged by offsets
    /// alone as before.
    #[serde(default)]
    pub follower_log_epoch: Option<u32>,
    /// The follower's `Partition::committed_offset`, the bound a log of
    /// another epoch is cut back to. Appended: `None` from a follower that
    /// predates it, which is judged by `follower_hw`.
    #[serde(default)]
    pub follower_committed: Option<u64>,
    /// As `ReplHello::bus_features`, for the follower.
    #[serde(default)]
    pub bus_features: u32,
}

/// Why a follower refused a `ReplHello` (PLAN-M2 §1b). `Deserialize` is
/// hand-written (below) rather than derived, so a reason this build has
/// never heard of degrades to `Unknown` instead of failing the frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum ReplReject {
    EnvironmentMismatch {
        theirs: NodeEnvironment,
        ours: NodeEnvironment,
    },
    StaleEpoch {
        have: u32,
    },
    NotAReplica,
    TopicUnknown,
    Detached,
    /// plan-app-platform §1.6: `ReplHello.instance_id`/`ReplLeoQuery.
    /// instance_id` named no instance this node has registered with the
    /// demux (`replication::router`) - either empty (a pre-§1.6 peer, or a
    /// frame that skipped the trust boundary) or a shape-valid id for an
    /// instance that is not installed/enabled/running on this node.
    UnknownInstance,
    /// The `Hello` named a leader other than the peer that dialed. A leader
    /// always dials its followers itself, so this is a spoofed or relayed
    /// claim and must neither fence nor be followed.
    LeaderIdentityMismatch,
    /// The `Hello`'s epoch is more than `MAX_HELLO_EPOCH_LEAD` past this
    /// node's ledger row for the partition - a term nobody admitted yet.
    /// `ledger_epoch` is that row's epoch; the leader retries on its normal
    /// backoff and is accepted once the follower's ledger catches up.
    EpochAheadOfLedger {
        ledger_epoch: u32,
    },
    /// The `Hello` leads a different incarnation of the topic than the one
    /// this node holds (`ReplHello::topic_generation`): a leader of a deleted
    /// incarnation, or of one this node has not materialized yet. An older
    /// peer decodes it as `Unknown`, which ends the stream the same way.
    TopicIncarnationMismatch {
        theirs: u64,
        ours: u64,
    },
    /// This node is cutting its own log back to its committed offset after
    /// stepping down from a term that is over. A stream accepted mid-cut
    /// would be fed and acknowledged past the cut, and the cut would then
    /// drop records the leader already counted; the leader retries on its
    /// normal backoff. An older peer decodes it as `Unknown`, which ends the
    /// stream the same way.
    Reconciling,
    /// A reason this build does not know, because the peer that sent it
    /// runs a NEWER TentaBus that added the variant after this binary was
    /// compiled. `reason` is the name that was on the wire, so a log line
    /// can still say what the peer meant.
    ///
    /// WHY this exists at all: `UnknownInstance` above was itself added by
    /// §1.6, and a peer predating it decodes that reason as a
    /// `ReplCodecError::Decode` - the whole `HelloAck` is thrown away and
    /// the leader retries against a follower that already gave a final
    /// answer, instead of reporting a clean rejection. Every future reason
    /// would repeat that; this variant ends the pattern once.
    ///
    /// Never constructed by this build's own reject paths - only by the
    /// `Deserialize` impl below. `Unknown` compares unequal to every named
    /// variant, so an existing `matches!`/`==` check against a specific
    /// reason keeps its exact meaning.
    Unknown {
        reason: String,
    },
}

impl<'de> Deserialize<'de> for ReplReject {
    /// Decodes an externally tagged `ReplReject`, mapping any name this
    /// build does not know to `Unknown` instead of erroring.
    ///
    /// `#[serde(other)]` cannot do this job: serde accepts it only on an
    /// internally or adjacently tagged enum, and this one rides the wire
    /// externally tagged (changing that would change the wire shape a
    /// deployed peer already writes). A hand-written `EnumAccess` walk
    /// cannot either - `ciborium` writes a unit variant as a bare text
    /// string and a data-carrying one as a one-entry map, and
    /// `VariantAccess` gives no way to learn which shape is on the wire
    /// before deciding whether a payload still has to be consumed;
    /// guessing wrong leaves unread bytes that corrupt the rest of the
    /// enclosing `ReplHelloAck`.
    ///
    /// CBOR is self-describing, so pulling the variant's whole subtree
    /// into a `Value` first sidesteps both problems. That does pin this
    /// impl to `ciborium` specifically - which the module header already
    /// pins the entire frame codec to, so it is an explicit dependency
    /// here rather than a new one.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use ciborium::value::Value;
        use serde::de::Error as _;

        // Mirror the payload of each data-carrying variant; kept next to
        // the match that uses them so the two cannot drift unnoticed.
        #[derive(Deserialize)]
        struct EnvironmentMismatchFields {
            theirs: NodeEnvironment,
            ours: NodeEnvironment,
        }
        #[derive(Deserialize)]
        struct StaleEpochFields {
            have: u32,
        }
        #[derive(Deserialize)]
        struct EpochAheadOfLedgerFields {
            ledger_epoch: u32,
        }
        #[derive(Deserialize)]
        struct TopicIncarnationMismatchFields {
            theirs: u64,
            ours: u64,
        }
        #[derive(Deserialize)]
        struct UnknownFields {
            reason: String,
        }

        let value = Value::deserialize(deserializer)?;
        match &value {
            // Unit variants: serde's external tagging writes the bare name.
            Value::Text(name) => Ok(match name.as_str() {
                "NotAReplica" => ReplReject::NotAReplica,
                "TopicUnknown" => ReplReject::TopicUnknown,
                "Detached" => ReplReject::Detached,
                "UnknownInstance" => ReplReject::UnknownInstance,
                "LeaderIdentityMismatch" => ReplReject::LeaderIdentityMismatch,
                "Reconciling" => ReplReject::Reconciling,
                other => ReplReject::Unknown {
                    reason: other.to_string(),
                },
            }),
            // Data-carrying variants: a one-entry `name -> payload` map.
            Value::Map(entries) if entries.len() == 1 => {
                let (name, payload) = &entries[0];
                let Value::Text(name) = name else {
                    return Err(D::Error::custom(
                        "ReplReject: variant name is not a text string",
                    ));
                };
                match name.as_str() {
                    "EnvironmentMismatch" => {
                        let f: EnvironmentMismatchFields =
                            payload.deserialized().map_err(D::Error::custom)?;
                        Ok(ReplReject::EnvironmentMismatch {
                            theirs: f.theirs,
                            ours: f.ours,
                        })
                    }
                    "StaleEpoch" => {
                        let f: StaleEpochFields =
                            payload.deserialized().map_err(D::Error::custom)?;
                        Ok(ReplReject::StaleEpoch { have: f.have })
                    }
                    "EpochAheadOfLedger" => {
                        let f: EpochAheadOfLedgerFields =
                            payload.deserialized().map_err(D::Error::custom)?;
                        Ok(ReplReject::EpochAheadOfLedger {
                            ledger_epoch: f.ledger_epoch,
                        })
                    }
                    "TopicIncarnationMismatch" => {
                        let f: TopicIncarnationMismatchFields =
                            payload.deserialized().map_err(D::Error::custom)?;
                        Ok(ReplReject::TopicIncarnationMismatch {
                            theirs: f.theirs,
                            ours: f.ours,
                        })
                    }
                    // This build's OWN `Unknown`, round-tripped: a peer
                    // that relays a rejection it did not understand must
                    // not lose the reason name it already carries.
                    "Unknown" => {
                        let f: UnknownFields = payload.deserialized().map_err(D::Error::custom)?;
                        Ok(ReplReject::Unknown { reason: f.reason })
                    }
                    other => Ok(ReplReject::Unknown {
                        reason: other.to_string(),
                    }),
                }
            }
            _ => Err(D::Error::custom(
                "ReplReject: expected a variant name or a one-entry map",
            )),
        }
    }
}

/// CBOR-encoded metadata half of a `ReplFrame::Batch` - the raw batch
/// bytes ride alongside in the frame's `raw` section, untouched (PLAN-M2
/// §1a: `append_replicated` does not re-serialize).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplBatchHeader {
    pub leader_epoch: u32,
    pub base_offset: u64,
    pub hw: u64,
    pub batch_len: u32,
    /// K-M2-6 (A6, PLAN-M2 §4.1): producer idempotency state rides with
    /// the batch, one mark per batch rather than per record, since the
    /// engine's on-disk batch header carries no `producer_id` field and
    /// changing that would break M1 on-disk compatibility.
    pub producer: Option<ReplProducerMark>,
    /// The leader's `Partition::committed_offset` - the offset below which
    /// every record is on a majority of the replica set. Appended: `None`
    /// from a leader that predates it.
    #[serde(default)]
    pub committed: Option<u64>,
    /// The epoch this batch was first written in (`Partition::epoch_at` on
    /// the leader) - distinct from `leader_epoch`, the sender's term, which
    /// only fences. A leader re-elected in a new term re-feeds records of
    /// the old one; the follower must record them as old-term records, or a
    /// short copy of the old term outranks a full one. Appended: `None`
    /// from a leader that predates it, which the follower takes as
    /// `leader_epoch`, as that build did.
    #[serde(default)]
    pub record_epoch: Option<u32>,
    /// Reserved for layer-2 dedup (mmap `idempotency_key`, PLAN-M2 §4.1
    /// A7) - always empty until CEL is wired in M3a. Kept in the frame
    /// shape now so wiring it later does not change this wave's frozen
    /// contract.
    pub dedup_keys: Vec<[u8; 16]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplProducerMark {
    pub producer_id: String,
    pub epoch: u32,
    pub base_offset: u64,
    /// M2 wave 2 (agent G): the producer's own idempotency sequence counter
    /// at the start of this batch - distinct from `base_offset` (the
    /// PARTITION offset the leader assigned this batch). Fixes the
    /// documented gap `follower.rs`'s `Batch` handling used to carry (this
    /// module's own doc, wave 1): before this field existed, a follower had
    /// no choice but to key `ProducerIdentity::base_seq` off `base_offset`,
    /// which only happened to be correct for a producer's very first batch
    /// after a fresh partition. `#[serde(default)]` (= `0`) so a peer still
    /// running a wave-1 build (no `base_seq` on the wire at all) decodes
    /// cleanly instead of failing the frame outright - `0` is the same
    /// imprecise-but-safe value `base_offset`-keying used to produce for a
    /// producer's very first batch, so this is a graceful downgrade, not a
    /// new failure mode.
    #[serde(default)]
    pub base_seq: u64,
}

/// Follower -> leader acknowledgement (PLAN-M2 §1b), sent on a cadence
/// (every N batches or 500 ms) rather than per batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplAck {
    pub leader_epoch: u32,
    pub follower_leo: u64,
    pub follower_hw: u64,
    /// The follower's `Partition::log_epoch`, claim included: once it names
    /// the leader's own term, the follower's log is that leader's chain up
    /// to where the term began (`ReplHeartbeat::epoch_start`), and counts
    /// toward committing the earlier-term records below it. Appended: `None`
    /// from a follower that predates it, which counts only once it holds a
    /// record of the leader's term.
    #[serde(default)]
    pub follower_log_epoch: Option<u32>,
    /// The `ReplOffsets::groups_gen` of the newest frame of group rows this
    /// follower has applied, so a leader that hands the partition over knows
    /// the rows arrived and not merely left. Appended: `None` from a follower
    /// that predates it.
    #[serde(default)]
    pub groups_applied: Option<u64>,
}

/// Leader -> follower keep-alive in the absence of real traffic (PLAN-M2
/// §1b, every 500 ms) - also the follower's `leader_lease_ms` watchdog
/// input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplHeartbeat {
    pub leader_epoch: u32,
    pub hw: u64,
    pub leader_leo: u64,
    /// As `ReplBatchHeader::committed`. Appended; `None` from a leader that
    /// predates it.
    #[serde(default)]
    pub committed: Option<u64>,
    /// Where the leader's own term begins in its log (`Partition::
    /// epoch_start` of `leader_epoch`). A follower whose log ends exactly
    /// there confirms the term (`Partition::confirm_epoch`) and acks it, so
    /// a re-elected leader commits the earlier-term records it re-fed
    /// without writing a record of its own. Appended: `None` from a leader
    /// that predates it.
    #[serde(default)]
    pub epoch_start: Option<u64>,
    /// The leader's live in-sync set (`PartitionLeader::isr_members`), which
    /// only the leader knows: the replicated assignment row holds the ISR of
    /// the last placement change, so without this a follower shows the
    /// replicas of a partition it does not lead as out of sync for as long as
    /// the placement stays as it is. Appended: `None` from a leader that
    /// predates it.
    #[serde(default)]
    pub isr: Option<Vec<String>>,
    /// How many times the leader's in-sync set had shrunk when this heartbeat
    /// was built, read before `isr` and `leader_leo`: a heartbeat carrying at
    /// least the number of a shrink describes the leader after it. Appended:
    /// `0` from a leader that predates it.
    #[serde(default)]
    pub shrink_seq: u64,
}

/// Leader -> follower tail truncation (PLAN-M2 §1a `Partition::
/// truncate_to_offset`, K-M2-1): sent to a replica whose `leo` is ahead of
/// the new leader's chain (in practice, a former leader rejoining after a
/// failover).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplTruncate {
    pub leader_epoch: u32,
    pub to_offset: u64,
}

/// K-M2-3: election candidate's query to another replica for its `leo`,
/// since a follower otherwise never learns another follower's offset
/// (it only ever talks to the leader).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplLeoQuery {
    /// See `ReplHello::instance_id`'s doc - same trust boundary, same
    /// `#[serde(default)]` decode-then-reject contract. `ReplLeoReply` has
    /// no `reject` field to name the reason on, so an unknown instance here
    /// answers zeros (the same advisory "resolve the candidate's deadline"
    /// behavior an unknown partition already gets), not a distinct error.
    #[serde(default)]
    pub instance_id: String,
    pub org_id: String,
    pub topic: String,
    pub partition: u32,
    pub known_epoch: u32,
    /// The epoch the querying candidate stands for
    /// (`election::epoch_for`). A replier with no live leader to defer to
    /// promises it: it raises its partition's recognized epoch to it
    /// (`Partition::set_leader_epoch`, durable), and from then on refuses
    /// every leader of an earlier term - Raft's vote. Without it a leader of
    /// a lower term could still commit through a replica after that replica
    /// told a higher-term candidate what its log held, and the candidate,
    /// elected on that stale answer, would then have to cut records a
    /// majority acknowledged. Appended: `None` from a candidate that predates
    /// it, which is answered without a promise, as before.
    #[serde(default)]
    pub candidate_epoch: Option<u32>,
    /// The leader of this partition at that epoch is shrinking its in-sync
    /// set to itself and asks the replier to drop the claim that its copy is
    /// caught up with that leader's term. Answered by
    /// `ReplLeoReply::isr_shrink_acked`; a peer that predates it ignores the
    /// field and never acknowledges, which leaves the leader waiting out
    /// `T_alone`. Appended.
    #[serde(default)]
    pub isr_shrink_epoch: Option<u32>,
    /// The topic incarnation `isr_shrink_epoch` was issued for.
    #[serde(default)]
    pub isr_shrink_generation: u64,
    /// Which shrink of the leader's in-sync set the notice is for
    /// (`PartitionLeader::shrink_seq`): the follower keeps it with the
    /// revocation. Appended: `0` from a leader that predates it.
    #[serde(default)]
    pub isr_shrink_seq: u64,
    /// The sender is a follower of this partition, led at this epoch by the
    /// node it asks, and is stopping: it no longer serves or stands, so the
    /// leader may take it out of the in-sync set and commit alone at once
    /// instead of waiting out `T_alone`. Answered by
    /// `ReplLeoReply::isr_shrink_acked`. Appended.
    #[serde(default)]
    pub leaving_epoch: Option<u32>,
}

/// Everything after `in_isr` is appended. A peer on an older build omits it
/// and is judged by what the old fields say - offsets, `hw` - so the
/// guarantees those fields add (log-epoch ranking, committed-offset bounds,
/// deferral to a live leader) hold only once every node of the cluster runs
/// a build that sends them. The same holds for `ReplHelloAck`'s
/// `follower_log_epoch`/`follower_committed` - a follower that sends no log
/// epoch is taken to share the leader's, so its log is reconciled by offsets
/// alone and an old-term tail below the leader's `leo` goes unnoticed - and
/// for `ReplBatchHeader::committed`/`record_epoch` and
/// `ReplHeartbeat::committed`: a leader on an older build sends no
/// `record_epoch`, so the follower records every batch in the stream's term
/// (its `leader_epoch`) - an old-term record it re-feeds after a re-election
/// is then recorded as a record of the new term, and a short copy of the old
/// term can outrank a full one. A `record_epoch` that is sent is checked
/// against the stream's term (`BusError::RecordEpochAhead`); the protocol
/// version is deliberately not bumped, since that would stop replication
/// between old and new nodes during a rolling upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplLeoReply {
    pub leo: u64,
    pub hw: u64,
    pub leader_epoch: u32,
    pub in_isr: bool,
    /// The leader epoch the replying node's log was last written under
    /// (`election::LogPosition::epoch`). Appended: a peer that predates it
    /// sends none, and the candidate falls back to `leader_epoch`, which is
    /// never below it - an unknown log ranks as recent, never as stale.
    #[serde(default)]
    pub log_epoch: Option<u32>,
    /// Whether the replying node currently leads the partition. Appended;
    /// `false` from a peer that predates it.
    #[serde(default)]
    pub leading: bool,
    /// The replying node will not stand for this partition itself: it holds
    /// the leader role (serving or not), its log awaits reconciliation, or
    /// it does not replicate the partition at all. Its log still counts for
    /// truncation and the new ISR, but a candidate must not defer to it as
    /// the winner. Appended; `false` from a peer that predates it.
    #[serde(default)]
    pub ineligible: bool,
    /// The replying node's committed offset (`Partition::committed_offset`),
    /// what `election::LogPosition::committed` is built from. Appended:
    /// `None` from a peer that predates it, which is judged by `hw`.
    #[serde(default)]
    pub committed: Option<u64>,
    /// The replying node follows a leader right now: a live stream whose
    /// lease has not run out. A candidate that hears it defers - the leader
    /// is alive, only not (yet) reaching the candidate. Appended; `false`
    /// from a peer that predates it.
    #[serde(default)]
    pub leader_alive: bool,
    /// The newest term the replier promised. Asked for a promise
    /// (`ReplLeoQuery::candidate_epoch`), the epoch its partition recognizes
    /// afterwards - the candidate's when it promised it, higher when it had
    /// already promised a newer candidacy. A candidate hearing a higher one
    /// stands down and next stands above it
    /// (`election::AbandonReason::NewerTerm`). Appended: `None` from a peer
    /// that predates it or has promised nothing.
    #[serde(default)]
    pub promised_epoch: Option<u32>,
    /// The replier understands `ReplLeoQuery::candidate_epoch`: asked for a
    /// promise, it either made one (`promised_epoch`) or its answer must not
    /// count toward a vote. Always `true` from this build; `false` from a
    /// peer that predates promises, whose answer a vote still counts - see
    /// the CHANGELOG upgrade note.
    #[serde(default)]
    pub promises: bool,
    /// The `BUS_FEATURE_*` bits the replying node accepts: how a node that
    /// has never been dialed by a peer learns, without sending it anything
    /// that matters, whether the peer takes forwarded requests. Appended:
    /// `0` from a peer that predates it, which then takes none.
    #[serde(default)]
    pub bus_features: u32,
    /// The replying node hosts no instance under the asked id (the router
    /// found none registered): it is no member of it, which is not the same
    /// as a build that predates the features. Appended: `false` from a peer
    /// that predates it, so only a current build can say so.
    #[serde(default)]
    pub instance_unhosted: bool,
    /// The reply carries the replying node's real log of this partition: it
    /// hosts the instance, has the partition registered and read its log. A
    /// node that does not (the router's answer for an instance not registered
    /// yet, a registry entry not replayed yet, a manager shut down) answers
    /// with zeros that look like an empty log, which proves nothing about
    /// what a leader acknowledged. Appended: `false` from a peer that
    /// predates it, whose reply a node that has not caught up cannot count.
    #[serde(default)]
    pub log_known: bool,
    /// The replier dropped its caught-up claim for the epoch named by
    /// `ReplLeoQuery::isr_shrink_epoch` and will not stand on it. Appended:
    /// `false` from a peer that predates it.
    #[serde(default)]
    pub isr_shrink_acked: bool,
}

/// K-M2-5: consumer-group offset/attempts/discard state, replicated
/// out-of-band from the hot path (coalesced every 500 ms) so a promoted
/// follower has a bounded (<=500 ms), never-early view of group progress
/// instead of resetting it on failover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplOffsets {
    pub leader_epoch: u32,
    /// `(group, partition, offset, attempts)`.
    pub commits: Vec<(String, u32, u64, u32)>,
    /// `(partition, offset)` - `dlq_discarded` entries (PLAN-M2 §0 K-M2-5).
    pub discarded: Vec<(u32, u64)>,
    /// The consumer-group rows of this stream's topic, so a replica lists
    /// them and a promoted one keeps a pause. Appended: empty from a leader
    /// that predates it. A follower applies a row only when `(leader_epoch,
    /// updated_at_ms)` is not older than what it holds.
    #[serde(default)]
    pub groups: Vec<ReplGroup>,
    /// Which change of the group rows `groups` reflects (the leader's own
    /// counter; 0 when the frame carries no rows). Echoed back in
    /// `ReplAck::groups_applied`. Appended: 0 from a leader that predates it.
    #[serde(default)]
    pub groups_gen: u64,
}

/// One `bus_groups` row of the topic a stream replicates. The topic is not
/// carried: a row always belongs to the stream's own topic, so a leader
/// cannot write a row for another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplGroup {
    pub group: String,
    pub commit_mode: String,
    pub paused: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// One record of a forwarded publish: the caller's record as it reached the
/// forwarding node, before any broker-written `tf.*` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardRecord {
    pub key: Option<serde_bytes::ByteBuf>,
    pub headers: Vec<(String, serde_bytes::ByteBuf)>,
    pub payload: serde_bytes::ByteBuf,
    pub timestamp_ms: i64,
    pub schema_id: u32,
    /// `PublishRecord::seq`; absent from a sender that predates it.
    #[serde(default)]
    pub seq: Option<u64>,
}

/// The records the forwarding node routed to one partition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardGroup {
    pub partition: u32,
    pub records: Vec<ForwardRecord>,
}

/// `PublishBatch::producer` of a forwarded publish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardProducer {
    pub producer_id: String,
    pub epoch: u32,
    pub base_seq: u64,
}

/// A publish a follower hands to the leader of the partitions it targets,
/// the first frame of a fresh stream. The leader runs the whole publish
/// pipeline on it, so the caller identity travels with it; the leader never
/// forwards it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProduceForward {
    pub instance_id: String,
    /// The sender's environment: the frame-level half of the environment
    /// fence, next to the mesh accept gate (as in `ReplHello`).
    pub environment: NodeEnvironment,
    pub org_id: String,
    pub topic: String,
    pub actor: Option<String>,
    /// `auth::actor::ActorKind::as_str` of the caller.
    pub actor_kind: String,
    pub correlation_id: Option<String>,
    pub origin: String,
    /// The write is the broker's own dead letter (`publish_dead_letter`);
    /// honored by the receiver for `__dlq.*` topics only.
    pub broker_dead_letter: bool,
    pub producer: Option<ForwardProducer>,
    pub groups: Vec<ForwardGroup>,
    /// How long the sender waits for the reply, in milliseconds (`0`: not
    /// stated). Work the leader does besides the append, such as writing a
    /// quarantine copy to the dead-letter topic, must end well inside it, or
    /// the sender gives up on a write that landed.
    #[serde(default)]
    pub reply_within_ms: u32,
    /// The incarnation (`TopicConfig::generation`) of the topic as the sender
    /// knows it; `0`: not stated (a sender that predates the field). A
    /// receiver on an older incarnation has not caught up yet, and one on a
    /// newer incarnation must not take the write: it is for a topic that has
    /// been deleted since.
    #[serde(default)]
    pub topic_generation: u64,
    /// The partition count of the topic as the sender knows it; `0`: not
    /// stated. A receiver that knows fewer has not applied an `update_topic`
    /// yet.
    #[serde(default)]
    pub partitions: u32,
}

/// One partition a publish landed on (`PartitionAck`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardAck {
    pub partition: u32,
    pub base_offset: u64,
    pub accepted: u32,
}

/// `PublishResult` of a forwarded publish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardResult {
    pub duplicate: bool,
    pub accepted: u32,
    pub deduplicated: u32,
    pub partitions: Vec<ForwardAck>,
    pub schema_rejected: u32,
    pub schema_dropped: u32,
    /// Records dropped because their source stream is on a newer epoch
    /// (`PublishResult::fenced`); `0` from a leader that predates it.
    #[serde(default)]
    pub fenced: u32,
}

/// A refused or failed forwarded publish. `code` is the stable
/// `bus.<snake_case>` code `dispatch::bus::map_bus_error` uses for the same
/// error, which is what lets the sender rebuild the `BusServiceError`; the
/// other fields carry the variant's details positionally per code
/// (`bus::replication::forward`). Never carries record content, keys or
/// payloads.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ForwardError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub texts: Vec<String>,
    #[serde(default)]
    pub numbers: Vec<u64>,
    /// Partitions that landed before the failure (`PartialPublish`).
    #[serde(default)]
    pub acked: Vec<ForwardAck>,
}

/// The leader's answer to `ProduceForward`: exactly one of the two is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProduceForwardReply {
    pub result: Option<ForwardResult>,
    pub error: Option<ForwardError>,
}

/// A stateless read (open, fetch, commit) a node hands to the leader of the
/// topic it asked for, the first frame of a fresh stream: the REST `GET
/// .../records` of a node that does not lead the topic. The leader
/// authorizes the ORIGINAL actor again and never forwards it further.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumeForward {
    pub instance_id: String,
    /// The sender's environment: the frame-level half of the environment
    /// fence, as in `ProduceForward`.
    pub environment: NodeEnvironment,
    pub org_id: String,
    pub topic: String,
    pub group: String,
    pub actor: Option<String>,
    /// `auth::actor::ActorKind::as_str` of the caller.
    pub actor_kind: String,
    pub correlation_id: Option<String>,
    pub origin: String,
    pub max_bytes: u64,
    /// At most this many records (`None`: no bound beyond `max_bytes`).
    #[serde(default)]
    pub max_records: Option<u64>,
    pub max_wait_ms: u32,
    /// The incarnation of the topic as the sender knows it (`0`: not stated);
    /// see `ProduceForward::topic_generation`.
    #[serde(default)]
    pub topic_generation: u64,
    /// The partition count of the topic as the sender knows it (`0`: not
    /// stated); see `ProduceForward::partitions`.
    #[serde(default)]
    pub partitions: u32,
    /// The partitions to read, when the topic's partitions are led by several
    /// nodes and this node serves only the ones it leads. Empty: all of them.
    /// A receiver that does not know the field reads the whole topic and
    /// refuses with `NotLeader`, which the sender reports as it would have.
    #[serde(default)]
    pub only_partitions: Vec<u32>,
    /// `true`: fetch and answer WITHOUT committing; the caller commits what
    /// it processed with a `CommitForward`. Sent only to a leader that
    /// advertises `BUS_FEATURE_COMMIT_FORWARD` (an older one would ignore the
    /// field and commit). Absent on the wire from an older sender: `false`.
    #[serde(default)]
    pub manual: bool,
}

/// One record a forwarded read returns, already projected through the
/// caller's read rules by the leader (`FetchedRecordMeta` of the request's
/// topic).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardFetched {
    pub partition: u32,
    pub offset: u64,
    pub timestamp_ms: i64,
    pub key: Option<serde_bytes::ByteBuf>,
    pub headers: Vec<(serde_bytes::ByteBuf, serde_bytes::ByteBuf)>,
    pub payload: serde_bytes::ByteBuf,
    pub schema_id: u32,
}

/// The leader's answer to `ConsumeForward`: exactly one of the two is set.
/// For an automatic read (`manual == false`) `records` are committed on the
/// leader before the reply is sent, and the leader sizes the reply to fit one
/// frame first, so a commit never covers records the frame cannot carry. A
/// reply that is lost on the way (the stream breaks after the commit) still
/// leaves them committed: delivery of a forwarded automatic read is
/// at-most-once when the reply is lost. A manual read commits nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumeForwardReply {
    pub records: Option<Vec<ForwardFetched>>,
    pub error: Option<ForwardError>,
}

/// One `(partition, offset)` of a commit: `offset` is the NEXT offset to read
/// (the last processed one plus one).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardOffset {
    pub partition: u32,
    pub offset: u64,
}

/// Offsets of a group a node hands to the node that leads those partitions,
/// the first frame of a fresh stream: the REST commit of a read made with
/// `manual`. The leader authorizes the ORIGINAL actor again and never forwards
/// the request further. A commit is idempotent (an offset at or below the
/// committed one changes nothing), so a sender may retry it whatever became of
/// the first attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitForward {
    pub instance_id: String,
    /// The sender's environment: the frame-level half of the environment
    /// fence, as in `ProduceForward`.
    pub environment: NodeEnvironment,
    pub org_id: String,
    pub topic: String,
    pub group: String,
    pub actor: Option<String>,
    /// `auth::actor::ActorKind::as_str` of the caller.
    pub actor_kind: String,
    pub correlation_id: Option<String>,
    pub origin: String,
    /// The incarnation of the topic as the sender knows it (`0`: not stated).
    #[serde(default)]
    pub topic_generation: u64,
    /// The partition count of the topic as the sender knows it (`0`: not stated).
    #[serde(default)]
    pub partitions: u32,
    pub offsets: Vec<ForwardOffset>,
}

/// The leader's answer to `CommitForward`: exactly one of the two is set.
/// `committed` is the group's committed offset on each partition of the
/// request AFTER the call, so a commit that changed nothing shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitForwardReply {
    pub committed: Option<Vec<ForwardOffset>>,
    pub error: Option<ForwardError>,
}

/// A leadership transfer one node asks of the node that leads the partition,
/// the first frame of a fresh stream. The leader runs it (and decides whether
/// it may), so the target is checked against the LIVE ISR and the catch-up of
/// the replica, which only the leader knows. The sender must replicate the
/// partition. `dry_run` runs the checks and changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferForward {
    pub instance_id: String,
    /// The sender's environment: the frame-level half of the environment
    /// fence, as in `ProduceForward`.
    pub environment: NodeEnvironment,
    pub org_id: String,
    pub topic: String,
    pub partition: u32,
    pub target_node_id: String,
    #[serde(default)]
    pub dry_run: bool,
    /// The replica set to leave behind instead of applying the rule (a move
    /// that is not a return makes the target the preferred node): how a
    /// rollback restores the order a move had changed. Empty for a plain
    /// transfer.
    #[serde(default)]
    pub replicas: Vec<String>,
    /// The leader and epoch the sender read the row at. The leader refuses
    /// (`NotPartitionLeader`) when its own row has moved on since, so a move
    /// planned from an old read cannot undo a newer one. Empty/`None` from a
    /// build that does not send them: no check.
    #[serde(default)]
    pub expected_leader: String,
    #[serde(default)]
    pub expected_epoch: Option<u32>,
}

/// The leader's answer to `TransferForward`: exactly one of the two is set.
/// `leader_epoch` is the epoch of the row that made the target the leader;
/// for a dry run, the epoch the leader stands at now. `error` reuses the
/// stable `bus.*` codes of `ForwardError`, which the sender maps back to a
/// `ReplError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferForwardReply {
    pub leader_epoch: Option<u32>,
    pub error: Option<ForwardError>,
}

/// One frame on a replication stream (PLAN-M2 §1b). `Batch` is the only
/// variant whose payload spans both wire sections: `header` is CBOR, the
/// batch bytes are `raw`. No `Serialize`/`Deserialize` here - `ReplFrame`
/// itself is never CBOR-encoded as a whole (`encode_parts`/`read_frame`
/// dispatch on `kind` and en/decode each variant's own payload type), so
/// deriving them would be dead code, and `Bytes` (the `Batch` field) is not
/// `Deserialize` without the `bytes` crate's optional `serde` feature,
/// which this crate does not enable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplFrame {
    Hello(ReplHello),
    HelloAck(ReplHelloAck),
    Batch {
        header: ReplBatchHeader,
        bytes: Bytes,
    },
    Ack(ReplAck),
    Heartbeat(ReplHeartbeat),
    Truncate(ReplTruncate),
    LeoQuery(ReplLeoQuery),
    LeoReply(ReplLeoReply),
    Offsets(ReplOffsets),
    ProduceForward(ProduceForward),
    ProduceForwardReply(ProduceForwardReply),
    ConsumeForward(ConsumeForward),
    ConsumeForwardReply(ConsumeForwardReply),
    TransferForward(TransferForward),
    TransferForwardReply(TransferForwardReply),
    CommitForward(CommitForward),
    CommitForwardReply(CommitForwardReply),
}

/// Errors from `read_frame`/`write_frame`. Distinct from
/// `tentaflow_bus::BusError`/`BusServiceError` - this is a pure transport
/// codec with no engine or service state in scope.
#[derive(Debug, thiserror::Error)]
pub enum ReplCodecError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("CBOR decode error: {0}")]
    Decode(String),
    #[error("CBOR encode error: {0}")]
    Encode(String),
    #[error("frame of {len} bytes exceeds MAX_FRAME_BYTES ({MAX_FRAME_BYTES})")]
    FrameTooLarge { len: usize },
    #[error("unknown replication frame kind {0:#04x}")]
    UnknownKind(u8),
}

fn encode_cbor<T: Serialize>(value: &T) -> Result<Vec<u8>, ReplCodecError> {
    let mut body = Vec::new();
    ciborium::ser::into_writer(value, &mut body)
        .map_err(|e| ReplCodecError::Encode(e.to_string()))?;
    Ok(body)
}

fn decode_cbor<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, ReplCodecError> {
    ciborium::de::from_reader(std::io::Cursor::new(body))
        .map_err(|e| ReplCodecError::Decode(e.to_string()))
}

/// `(kind, cbor bytes, raw bytes)` for one frame - the shared shape both
/// `write_frame` and the size-checking logic operate on.
fn encode_parts(frame: &ReplFrame) -> Result<(u8, Vec<u8>, &[u8]), ReplCodecError> {
    Ok(match frame {
        ReplFrame::Hello(v) => (KIND_HELLO, encode_cbor(v)?, &[][..]),
        ReplFrame::HelloAck(v) => (KIND_HELLO_ACK, encode_cbor(v)?, &[][..]),
        ReplFrame::Batch { header, bytes } => (KIND_BATCH, encode_cbor(header)?, bytes.as_ref()),
        ReplFrame::Ack(v) => (KIND_ACK, encode_cbor(v)?, &[][..]),
        ReplFrame::Heartbeat(v) => (KIND_HEARTBEAT, encode_cbor(v)?, &[][..]),
        ReplFrame::Truncate(v) => (KIND_TRUNCATE, encode_cbor(v)?, &[][..]),
        ReplFrame::LeoQuery(v) => (KIND_LEO_QUERY, encode_cbor(v)?, &[][..]),
        ReplFrame::LeoReply(v) => (KIND_LEO_REPLY, encode_cbor(v)?, &[][..]),
        ReplFrame::Offsets(v) => (KIND_OFFSETS, encode_cbor(v)?, &[][..]),
        ReplFrame::ProduceForward(v) => (KIND_PRODUCE_FORWARD, encode_cbor(v)?, &[][..]),
        ReplFrame::ProduceForwardReply(v) => (KIND_PRODUCE_FORWARD_REPLY, encode_cbor(v)?, &[][..]),
        ReplFrame::ConsumeForward(v) => (KIND_CONSUME_FORWARD, encode_cbor(v)?, &[][..]),
        ReplFrame::ConsumeForwardReply(v) => (KIND_CONSUME_FORWARD_REPLY, encode_cbor(v)?, &[][..]),
        ReplFrame::TransferForward(v) => (KIND_TRANSFER_FORWARD, encode_cbor(v)?, &[][..]),
        ReplFrame::TransferForwardReply(v) => {
            (KIND_TRANSFER_FORWARD_REPLY, encode_cbor(v)?, &[][..])
        }
        ReplFrame::CommitForward(v) => (KIND_COMMIT_FORWARD, encode_cbor(v)?, &[][..]),
        ReplFrame::CommitForwardReply(v) => (KIND_COMMIT_FORWARD_REPLY, encode_cbor(v)?, &[][..]),
    })
}

/// Writes one frame: `[u8 kind][u32 cbor_len][cbor][u32 raw_len][raw]`
/// (PLAN-M2 §1b). Rejects a frame whose total wire size would exceed
/// `MAX_FRAME_BYTES` before writing anything, so a caller never observes a
/// half-written oversized frame on the stream.
pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    frame: &ReplFrame,
) -> Result<(), ReplCodecError> {
    let (kind, cbor, raw) = encode_parts(frame)?;
    let total = 1 + 4 + cbor.len() + 4 + raw.len();
    if total > MAX_FRAME_BYTES {
        return Err(ReplCodecError::FrameTooLarge { len: total });
    }
    w.write_u8(kind).await?;
    w.write_u32(cbor.len() as u32).await?;
    w.write_all(&cbor).await?;
    w.write_u32(raw.len() as u32).await?;
    if !raw.is_empty() {
        w.write_all(raw).await?;
    }
    Ok(())
}

/// `[u8 kind][u32 cbor_len]` - the fixed part in front of every frame.
const FRAME_PREFIX_LEN: usize = 1 + 4;

/// Validates one frame's two length prefixes against `MAX_FRAME_BYTES`.
/// Called BEFORE the buffer for the corresponding section is allocated, so a
/// malicious/corrupt length prefix can never itself force a large
/// allocation - the read fails fast with `FrameTooLarge` instead.
fn check_cbor_len(cbor_len: usize) -> Result<(), ReplCodecError> {
    if cbor_len > MAX_FRAME_BYTES {
        return Err(ReplCodecError::FrameTooLarge { len: cbor_len });
    }
    Ok(())
}

fn check_raw_len(cbor_len: usize, raw_len: usize) -> Result<(), ReplCodecError> {
    if raw_len > MAX_FRAME_BYTES || cbor_len.saturating_add(raw_len) > MAX_FRAME_BYTES {
        return Err(ReplCodecError::FrameTooLarge {
            len: cbor_len.saturating_add(raw_len),
        });
    }
    Ok(())
}

fn decode_frame(kind: u8, cbor: &[u8], raw: Bytes) -> Result<ReplFrame, ReplCodecError> {
    Ok(match kind {
        KIND_HELLO => ReplFrame::Hello(decode_cbor(cbor)?),
        KIND_HELLO_ACK => ReplFrame::HelloAck(decode_cbor(cbor)?),
        KIND_BATCH => ReplFrame::Batch {
            header: decode_cbor(cbor)?,
            bytes: raw,
        },
        KIND_ACK => ReplFrame::Ack(decode_cbor(cbor)?),
        KIND_HEARTBEAT => ReplFrame::Heartbeat(decode_cbor(cbor)?),
        KIND_TRUNCATE => ReplFrame::Truncate(decode_cbor(cbor)?),
        KIND_LEO_QUERY => ReplFrame::LeoQuery(decode_cbor(cbor)?),
        KIND_LEO_REPLY => ReplFrame::LeoReply(decode_cbor(cbor)?),
        KIND_OFFSETS => ReplFrame::Offsets(decode_cbor(cbor)?),
        KIND_PRODUCE_FORWARD => ReplFrame::ProduceForward(decode_cbor(cbor)?),
        KIND_PRODUCE_FORWARD_REPLY => ReplFrame::ProduceForwardReply(decode_cbor(cbor)?),
        KIND_CONSUME_FORWARD => ReplFrame::ConsumeForward(decode_cbor(cbor)?),
        KIND_CONSUME_FORWARD_REPLY => ReplFrame::ConsumeForwardReply(decode_cbor(cbor)?),
        KIND_TRANSFER_FORWARD => ReplFrame::TransferForward(decode_cbor(cbor)?),
        KIND_TRANSFER_FORWARD_REPLY => ReplFrame::TransferForwardReply(decode_cbor(cbor)?),
        KIND_COMMIT_FORWARD => ReplFrame::CommitForward(decode_cbor(cbor)?),
        KIND_COMMIT_FORWARD_REPLY => ReplFrame::CommitForwardReply(decode_cbor(cbor)?),
        other => return Err(ReplCodecError::UnknownKind(other)),
    })
}

/// Reads exactly one frame written by `write_frame` and nothing past it.
///
/// NOT cancel-safe: it is five sequential reads, and dropping the future
/// after the first of them returned loses the bytes already consumed - the
/// stream is then desynchronized for good. Use it only where the read is
/// never raced (a handshake awaited on its own, a one-shot probe); a read
/// that sits in a `select!` must go through `FrameReader`. Kept alongside
/// `FrameReader` because routing code (`router.rs`, `manager.rs`) reads the
/// opening `Hello` and then hands the raw stream on: a buffered reader
/// could have pulled bytes past the `Hello` that the next owner would never
/// see.
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<ReplFrame, ReplCodecError> {
    let kind = r.read_u8().await?;
    let cbor_len = r.read_u32().await? as usize;
    check_cbor_len(cbor_len)?;
    let mut cbor_buf = vec![0u8; cbor_len];
    r.read_exact(&mut cbor_buf).await?;

    let raw_len = r.read_u32().await? as usize;
    check_raw_len(cbor_len, raw_len)?;
    let mut raw_buf = vec![0u8; raw_len];
    if raw_len > 0 {
        r.read_exact(&mut raw_buf).await?;
    }
    decode_frame(kind, &cbor_buf, Bytes::from(raw_buf))
}

/// Smallest read issued while a frame's size is still unknown, so a run of
/// small control frames (Ack/Heartbeat, tens of bytes each) arrives in one
/// read instead of one per frame.
const MIN_READ_CHUNK: usize = 8 * 1024;

struct FrameLayout {
    total: usize,
    cbor_len: usize,
}

/// Cancel-safe frame reader for a long-lived replication stream.
///
/// WHY: both stream loops (`leader::run_follower_stream`'s ack intake and
/// `follower::run_follower_stream_with_hello`) poll their read inside a
/// `select!` next to timers and feed wakeups. `read_frame` there drops every
/// byte it had consumed whenever another arm wins mid-frame, and the next
/// read parses the middle of a frame as a new one (a lost `kind` byte of an
/// `Ack` reads the following `0x00` as `Hello`, and so on) - a desync that
/// tears the stream down. A mid-frame `Pending` is ordinary on QUIC (chunks
/// arrive separately) and also happens on the in-memory duplex, whose reads
/// charge the tokio coop budget.
///
/// Every byte read lands in `buf`, which lives in this struct, not in the
/// future; the only await is `AsyncReadExt::read_buf`, which tokio documents
/// as cancel-safe (a cancelled call reads nothing). A dropped `next_frame`
/// therefore loses nothing: the next call resumes from the same buffer.
/// Batch payloads are split off the buffer without copying or zero-filling.
pub struct FrameReader<R> {
    inner: R,
    buf: BytesMut,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: BytesMut::new(),
        }
    }

    /// Next whole frame. Cancel-safe - see the type doc.
    pub async fn next_frame(&mut self) -> Result<ReplFrame, ReplCodecError> {
        loop {
            if let Some(frame) = self.decode_buffered()? {
                return Ok(frame);
            }
            if self.inner.read_buf(&mut self.buf).await? == 0 {
                return Err(ReplCodecError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "replication stream closed mid-frame or before the next frame",
                )));
            }
        }
    }

    /// `true` when a whole frame can be returned by `next_frame` without
    /// waiting: one is already buffered, or the transport hands over the
    /// missing bytes right now. Never blocks and never loses data (each
    /// one-shot poll of `read_buf` is cancel-safe). A partially arrived frame
    /// counts as NOT ready - the caller asking "has anything more already
    /// arrived?" must not wait for the rest of a 1 MiB batch to find out.
    pub fn frame_ready(&mut self) -> Result<bool, ReplCodecError> {
        loop {
            if self.buffered_frame_len()?.is_some() {
                return Ok(true);
            }
            match self.inner.read_buf(&mut self.buf).now_or_never() {
                Some(Ok(0)) | None => return Ok(false),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.into()),
            }
        }
    }

    /// Layout of the frame at the head of `buf` once all of it has arrived;
    /// `None` (after reserving room for the rest) otherwise.
    fn buffered_frame_len(&mut self) -> Result<Option<FrameLayout>, ReplCodecError> {
        let have = self.buf.len();
        if have < FRAME_PREFIX_LEN {
            self.reserve_for(FRAME_PREFIX_LEN);
            return Ok(None);
        }
        let cbor_len =
            u32::from_be_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]) as usize;
        check_cbor_len(cbor_len)?;
        let raw_len_at = FRAME_PREFIX_LEN + cbor_len;
        if have < raw_len_at + 4 {
            self.reserve_for(raw_len_at + 4);
            return Ok(None);
        }
        let raw_len = u32::from_be_bytes([
            self.buf[raw_len_at],
            self.buf[raw_len_at + 1],
            self.buf[raw_len_at + 2],
            self.buf[raw_len_at + 3],
        ]) as usize;
        check_raw_len(cbor_len, raw_len)?;
        let total = raw_len_at + 4 + raw_len;
        if have < total {
            self.reserve_for(total);
            return Ok(None);
        }
        Ok(Some(FrameLayout { total, cbor_len }))
    }

    fn decode_buffered(&mut self) -> Result<Option<ReplFrame>, ReplCodecError> {
        let Some(layout) = self.buffered_frame_len()? else {
            return Ok(None);
        };
        let mut frame = self.buf.split_to(layout.total);
        let kind = frame[0];
        frame.advance(FRAME_PREFIX_LEN);
        let cbor = frame.split_to(layout.cbor_len);
        frame.advance(4);
        decode_frame(kind, &cbor, frame.freeze()).map(Some)
    }

    /// Makes room for a frame of `needed` bytes in total (already bounded
    /// by `MAX_FRAME_BYTES` through the length checks), with at least
    /// `MIN_READ_CHUNK` of headroom so small frames are read in bulk.
    fn reserve_for(&mut self, needed: usize) {
        let missing = needed.saturating_sub(self.buf.len());
        self.buf.reserve(missing.max(MIN_READ_CHUNK));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> ReplHello {
        ReplHello {
            instance_id: "tentabus-00000001".into(),
            org_id: "org-1".into(),
            topic: "orders".into(),
            partition: 3,
            leader_node_id: "node-a".into(),
            leader_epoch: 7,
            replicas: vec!["node-a".into(), "node-b".into(), "node-c".into()],
            environment: NodeEnvironment::Prod,
            topic_generation: Some(42),
            bus_features: 0,
        }
    }

    fn hello_ack(reject: Option<ReplReject>) -> ReplHelloAck {
        ReplHelloAck {
            accepted: reject.is_none(),
            follower_leo: 100,
            follower_hw: 90,
            follower_epoch: 7,
            environment: NodeEnvironment::Prod,
            reject,
            follower_log_epoch: None,
            follower_committed: None,
            bus_features: 0,
        }
    }

    fn batch_frame() -> ReplFrame {
        ReplFrame::Batch {
            header: ReplBatchHeader {
                leader_epoch: 7,
                base_offset: 42,
                hw: 40,
                batch_len: 5,
                producer: Some(ReplProducerMark {
                    producer_id: "p-1".into(),
                    epoch: 2,
                    base_offset: 42,
                    base_seq: 100,
                }),
                dedup_keys: vec![],
                committed: None,
                record_epoch: None,
            },
            bytes: Bytes::from_static(b"hello"),
        }
    }

    async fn roundtrip(frame: ReplFrame) -> ReplFrame {
        let (mut client, mut server) = tokio::io::duplex(64 * 1024);
        write_frame(&mut client, &frame).await.expect("write");
        drop(client); // half-close is irrelevant here; read_frame only needs its own bytes
        read_frame(&mut server).await.expect("read")
    }

    /// The epoch-confirmation fields cross a mixed fleet both ways: an Ack or
    /// Heartbeat from a build that predates them decodes with `None`, and
    /// that build decodes ours, ignoring what it does not know.
    #[test]
    fn epoch_confirmation_fields_decode_across_versions() {
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct AckBefore {
            leader_epoch: u32,
            follower_leo: u64,
            follower_hw: u64,
        }
        #[derive(Serialize, Deserialize, Debug, PartialEq)]
        struct HeartbeatBefore {
            leader_epoch: u32,
            hw: u64,
            leader_leo: u64,
            committed: Option<u64>,
        }
        let old_ack = AckBefore {
            leader_epoch: 4,
            follower_leo: 9,
            follower_hw: 8,
        };
        match decode_frame(KIND_ACK, &encode_cbor(&old_ack).unwrap(), Bytes::new()).unwrap() {
            ReplFrame::Ack(a) => assert_eq!(a.follower_log_epoch, None),
            other => panic!("expected Ack, got {other:?}"),
        }
        let old_hb = HeartbeatBefore {
            leader_epoch: 4,
            hw: 8,
            leader_leo: 9,
            committed: Some(8),
        };
        match decode_frame(KIND_HEARTBEAT, &encode_cbor(&old_hb).unwrap(), Bytes::new()).unwrap() {
            ReplFrame::Heartbeat(hb) => assert_eq!((hb.epoch_start, hb.isr), (None, None)),
            other => panic!("expected Heartbeat, got {other:?}"),
        }

        let ack = encode_cbor(&ReplAck {
            leader_epoch: 4,
            follower_leo: 9,
            follower_hw: 8,
            follower_log_epoch: Some(4),
            groups_applied: None,
        })
        .unwrap();
        assert_eq!(decode_cbor::<AckBefore>(&ack).unwrap(), old_ack);
        let hb = encode_cbor(&ReplHeartbeat {
            leader_epoch: 4,
            hw: 8,
            leader_leo: 9,
            committed: Some(8),
            epoch_start: Some(9),
            isr: Some(vec!["a".to_string()]),
            shrink_seq: 0,
        })
        .unwrap();
        assert_eq!(decode_cbor::<HeartbeatBefore>(&hb).unwrap(), old_hb);
    }

    /// An `Offsets` frame from a leader that predates the group rows decodes
    /// with none, and a current one round-trips them.
    #[test]
    fn an_offsets_frame_without_group_rows_decodes_with_none() {
        #[derive(Serialize)]
        struct OffsetsBeforeGroups {
            leader_epoch: u32,
            commits: Vec<(String, u32, u64, u32)>,
            discarded: Vec<(u32, u64)>,
        }
        let mut cbor = Vec::new();
        ciborium::ser::into_writer(
            &OffsetsBeforeGroups {
                leader_epoch: 4,
                commits: vec![("g".into(), 1, 9, 0)],
                discarded: vec![(1, 2)],
            },
            &mut cbor,
        )
        .unwrap();
        let decoded: ReplOffsets = decode_cbor(&cbor).unwrap();
        assert_eq!(decoded.leader_epoch, 4);
        assert_eq!(decoded.commits, vec![("g".to_string(), 1, 9, 0)]);
        assert!(decoded.groups.is_empty());
    }

    /// A Hello from a build that predates `topic_generation` decodes with the
    /// incarnation unknown (`None`), not as incarnation 0 - the two are judged
    /// differently by `accept_hello`.
    #[test]
    fn a_hello_without_an_incarnation_decodes_as_unknown() {
        #[derive(Serialize)]
        struct HelloBeforeIncarnations {
            instance_id: String,
            org_id: String,
            topic: String,
            partition: u32,
            leader_node_id: String,
            leader_epoch: u32,
            replicas: Vec<String>,
            environment: NodeEnvironment,
        }
        let current = hello();
        let old = HelloBeforeIncarnations {
            instance_id: current.instance_id.clone(),
            org_id: current.org_id.clone(),
            topic: current.topic.clone(),
            partition: current.partition,
            leader_node_id: current.leader_node_id.clone(),
            leader_epoch: current.leader_epoch,
            replicas: current.replicas.clone(),
            environment: current.environment,
        };
        let mut cbor = Vec::new();
        ciborium::ser::into_writer(&old, &mut cbor).unwrap();
        match decode_frame(KIND_HELLO, &cbor, Bytes::new()).unwrap() {
            ReplFrame::Hello(decoded) => assert_eq!(
                decoded,
                ReplHello {
                    topic_generation: None,
                    ..current
                }
            ),
            other => panic!("expected Hello, got {other:?}"),
        }
    }

    /// `bus_features` crosses a mixed fleet both ways: a Hello or HelloAck
    /// from a build that predates it decodes as "no features", and that build
    /// decodes ours, ignoring the key.
    #[test]
    fn bus_features_decode_across_versions() {
        #[derive(Serialize, Deserialize)]
        struct HelloBefore {
            instance_id: String,
            org_id: String,
            topic: String,
            partition: u32,
            leader_node_id: String,
            leader_epoch: u32,
            replicas: Vec<String>,
            environment: NodeEnvironment,
            topic_generation: Option<u64>,
        }
        #[derive(Serialize, Deserialize)]
        struct HelloAckBefore {
            accepted: bool,
            follower_leo: u64,
            follower_hw: u64,
            follower_epoch: u32,
            environment: NodeEnvironment,
            reject: Option<ReplReject>,
            follower_log_epoch: Option<u32>,
            follower_committed: Option<u64>,
        }
        let current = hello();
        let old_hello = HelloBefore {
            instance_id: current.instance_id.clone(),
            org_id: current.org_id.clone(),
            topic: current.topic.clone(),
            partition: current.partition,
            leader_node_id: current.leader_node_id.clone(),
            leader_epoch: current.leader_epoch,
            replicas: current.replicas.clone(),
            environment: current.environment,
            topic_generation: current.topic_generation,
        };
        match decode_frame(KIND_HELLO, &encode_cbor(&old_hello).unwrap(), Bytes::new()).unwrap() {
            ReplFrame::Hello(h) => assert_eq!(h, current),
            other => panic!("expected Hello, got {other:?}"),
        }
        let old_ack = HelloAckBefore {
            accepted: true,
            follower_leo: 1,
            follower_hw: 1,
            follower_epoch: 7,
            environment: NodeEnvironment::Prod,
            reject: None,
            follower_log_epoch: None,
            follower_committed: None,
        };
        match decode_frame(
            KIND_HELLO_ACK,
            &encode_cbor(&old_ack).unwrap(),
            Bytes::new(),
        )
        .unwrap()
        {
            ReplFrame::HelloAck(a) => assert_eq!(a.bus_features, 0),
            other => panic!("expected HelloAck, got {other:?}"),
        }

        let mut featured = hello();
        featured.bus_features = BUS_FEATURE_PRODUCE_FORWARD;
        let bytes = encode_cbor(&featured).unwrap();
        assert!(decode_cbor::<HelloBefore>(&bytes).is_ok());
        match decode_frame(KIND_HELLO, &bytes, Bytes::new()).unwrap() {
            ReplFrame::Hello(h) => assert_eq!(h.bus_features, BUS_FEATURE_PRODUCE_FORWARD),
            other => panic!("expected Hello, got {other:?}"),
        }
        let mut featured_ack = hello_ack(None);
        featured_ack.bus_features = BUS_FEATURE_PRODUCE_FORWARD;
        assert!(decode_cbor::<HelloAckBefore>(&encode_cbor(&featured_ack).unwrap()).is_ok());
    }

    fn forward_request() -> ProduceForward {
        ProduceForward {
            instance_id: "tentabus-00000001".into(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".into(),
            topic: "orders".into(),
            actor: Some("alice".into()),
            actor_kind: "user".into(),
            correlation_id: Some("corr".into()),
            origin: "rest".into(),
            broker_dead_letter: false,
            producer: None,
            groups: vec![ForwardGroup {
                partition: 2,
                records: vec![ForwardRecord {
                    key: Some(serde_bytes::ByteBuf::from(vec![1, 2, 3])),
                    headers: vec![("h".into(), serde_bytes::ByteBuf::from(vec![0xFF, 0x00]))],
                    payload: serde_bytes::ByteBuf::from(vec![0u8, 255, 7]),
                    timestamp_ms: -5,
                    schema_id: 9,
                    seq: Some(77),
                }],
            }],
            reply_within_ms: 7_000,
            topic_generation: 41,
            partitions: 3,
        }
    }

    /// A leader without `BUS_FEATURE_STREAM_SEQ` gets the records with no
    /// producer and no numbers: a plain write, never a half-understood stream.
    #[test]
    fn strip_stream_removes_the_producer_and_the_numbers() {
        let mut request = forward_request();
        request.producer = Some(ForwardProducer {
            producer_id: "br:r:00:0".into(),
            epoch: 1,
            base_seq: 77,
        });
        assert_ne!(LOCAL_BUS_FEATURES & BUS_FEATURE_STREAM_SEQ, 0);
        assert_eq!(BUS_FEATURES_FORWARDING & BUS_FEATURE_STREAM_SEQ, 0);
        strip_stream(&mut request);
        assert!(request.producer.is_none());
        assert!(request
            .groups
            .iter()
            .flat_map(|g| &g.records)
            .all(|r| r.seq.is_none()));
        assert_eq!(
            request.groups[0].records[0].payload.as_ref(),
            &[0u8, 255, 7]
        );
    }

    #[tokio::test]
    async fn produce_forward_frames_round_trip() {
        let request = forward_request();
        assert_eq!(
            roundtrip(ReplFrame::ProduceForward(request.clone())).await,
            ReplFrame::ProduceForward(request)
        );
        let reply = ProduceForwardReply {
            result: Some(ForwardResult {
                duplicate: false,
                accepted: 1,
                deduplicated: 0,
                partitions: vec![ForwardAck {
                    partition: 2,
                    base_offset: 10,
                    accepted: 1,
                }],
                schema_rejected: 0,
                schema_dropped: 0,
                fenced: 3,
            }),
            error: None,
        };
        assert_eq!(
            roundtrip(ReplFrame::ProduceForwardReply(reply.clone())).await,
            ReplFrame::ProduceForwardReply(reply)
        );
        let failed = ProduceForwardReply {
            result: None,
            error: Some(ForwardError {
                code: "bus.not_leader".into(),
                message: "m".into(),
                texts: vec!["node-b".into()],
                numbers: vec![3],
                acked: vec![],
            }),
        };
        assert_eq!(
            roundtrip(ReplFrame::ProduceForwardReply(failed.clone())).await,
            ReplFrame::ProduceForwardReply(failed)
        );
    }

    /// A build before forwarding answers its frame kinds with `UnknownKind`:
    /// the sender relies on exactly that failing, never on a half-decode.
    #[test]
    fn the_forward_kinds_are_numbered_past_every_older_kind() {
        assert_eq!(KIND_PRODUCE_FORWARD, 9);
        assert_eq!(KIND_PRODUCE_FORWARD_REPLY, 10);
        assert_eq!(KIND_CONSUME_FORWARD, 11);
        assert_eq!(KIND_CONSUME_FORWARD_REPLY, 12);
        assert_eq!(KIND_TRANSFER_FORWARD, 13);
        assert_eq!(KIND_TRANSFER_FORWARD_REPLY, 14);
        assert_eq!(KIND_COMMIT_FORWARD, 15);
        assert_eq!(KIND_COMMIT_FORWARD_REPLY, 16);
        assert!(matches!(
            decode_frame(17, &[], Bytes::new()),
            Err(ReplCodecError::UnknownKind(17))
        ));
    }

    /// A `TransferForward` from a build that does not send the expectation
    /// still decodes, with no expectation: the leader makes no check.
    #[test]
    fn a_transfer_forward_without_the_expectation_decodes_with_none() {
        #[derive(Serialize)]
        struct Before {
            instance_id: String,
            environment: NodeEnvironment,
            org_id: String,
            topic: String,
            partition: u32,
            target_node_id: String,
            dry_run: bool,
            replicas: Vec<String>,
        }
        let cbor = encode_cbor(&Before {
            instance_id: "tentabus-00000001".into(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".into(),
            topic: "orders".into(),
            partition: 3,
            target_node_id: "node-b".into(),
            dry_run: false,
            replicas: Vec::new(),
        })
        .expect("encode");
        let decoded: TransferForward = decode_cbor(&cbor).expect("decode");
        assert_eq!(decoded.expected_epoch, None);
        assert_eq!(decoded.expected_leader, "");
        assert_eq!(decoded.target_node_id, "node-b");
    }

    #[tokio::test]
    async fn transfer_forward_frames_round_trip() {
        let request = TransferForward {
            instance_id: "tentabus-00000001".into(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".into(),
            topic: "orders".into(),
            partition: 3,
            target_node_id: "node-b".into(),
            dry_run: true,
            replicas: vec!["node-a".into(), "node-b".into()],
            expected_leader: "node-a".into(),
            expected_epoch: Some(7),
        };
        assert_eq!(
            roundtrip(ReplFrame::TransferForward(request.clone())).await,
            ReplFrame::TransferForward(request)
        );
        for reply in [
            TransferForwardReply {
                leader_epoch: Some(65),
                error: None,
            },
            TransferForwardReply {
                leader_epoch: None,
                error: Some(ForwardError {
                    code: "bus.transfer_target_behind".into(),
                    message: "behind".into(),
                    texts: vec!["orders".into(), "node-b".into()],
                    numbers: vec![3],
                    acked: vec![],
                }),
            },
        ] {
            assert_eq!(
                roundtrip(ReplFrame::TransferForwardReply(reply.clone())).await,
                ReplFrame::TransferForwardReply(reply)
            );
        }
    }

    /// A leader must advertise the transfer bit too (a build before it would
    /// drop the frame in silence), and this build advertises all of them.
    #[test]
    fn the_transfer_bit_is_part_of_what_a_leader_must_advertise() {
        assert_eq!(BUS_FEATURE_TRANSFER_FORWARD, 1 << 2);
        assert_eq!(
            BUS_FEATURES_FORWARDING & BUS_FEATURE_TRANSFER_FORWARD,
            BUS_FEATURE_TRANSFER_FORWARD
        );
        assert_eq!(
            LOCAL_BUS_FEATURES,
            BUS_FEATURES_FORWARDING
                | BUS_FEATURE_COMMIT_FORWARD
                | BUS_FEATURE_BRIDGES
                | BUS_FEATURE_STREAM_SEQ
        );
        assert_eq!(BUS_FEATURE_BRIDGES, 1 << 4);
    }

    /// The commit bit is advertised, but a leader without it can still lead a
    /// topic of a spread: it is not part of what forwarding requires.
    #[test]
    fn the_commit_bit_is_advertised_but_not_required_to_lead() {
        assert_eq!(BUS_FEATURE_COMMIT_FORWARD, 1 << 3);
        assert_eq!(
            LOCAL_BUS_FEATURES & BUS_FEATURE_COMMIT_FORWARD,
            BUS_FEATURE_COMMIT_FORWARD
        );
        assert_eq!(BUS_FEATURES_FORWARDING & BUS_FEATURE_COMMIT_FORWARD, 0);
    }

    /// A `ConsumeForward` from a build before manual reads has no `manual`
    /// field and decodes as an automatic one.
    #[test]
    fn a_consume_forward_without_manual_decodes_as_automatic() {
        #[derive(Serialize)]
        struct Before {
            instance_id: String,
            environment: NodeEnvironment,
            org_id: String,
            topic: String,
            group: String,
            actor: Option<String>,
            actor_kind: String,
            correlation_id: Option<String>,
            origin: String,
            max_bytes: u64,
            max_wait_ms: u32,
        }
        let cbor = encode_cbor(&Before {
            instance_id: "tentabus-00000001".into(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".into(),
            topic: "orders".into(),
            group: "g".into(),
            actor: None,
            actor_kind: "user".into(),
            correlation_id: None,
            origin: "rest".into(),
            max_bytes: 1,
            max_wait_ms: 0,
        })
        .expect("encode");
        let decoded: ConsumeForward = decode_cbor(&cbor).expect("decode");
        assert!(!decoded.manual);
    }

    #[tokio::test]
    async fn commit_forward_frames_round_trip() {
        let request = CommitForward {
            instance_id: "tentabus-00000001".into(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".into(),
            topic: "orders".into(),
            group: "rest-reader".into(),
            actor: Some("alice".into()),
            actor_kind: "user".into(),
            correlation_id: Some("c-1".into()),
            origin: "rest".into(),
            topic_generation: 41,
            partitions: 3,
            offsets: vec![
                ForwardOffset {
                    partition: 0,
                    offset: 42,
                },
                ForwardOffset {
                    partition: 2,
                    offset: u64::MAX,
                },
            ],
        };
        assert_eq!(
            roundtrip(ReplFrame::CommitForward(request.clone())).await,
            ReplFrame::CommitForward(request)
        );
        for reply in [
            CommitForwardReply {
                committed: Some(vec![ForwardOffset {
                    partition: 0,
                    offset: 42,
                }]),
                error: None,
            },
            CommitForwardReply {
                committed: None,
                error: Some(ForwardError {
                    code: "bus.invalid_argument".into(),
                    message: "beyond the end".into(),
                    ..ForwardError::default()
                }),
            },
        ] {
            assert_eq!(
                roundtrip(ReplFrame::CommitForwardReply(reply.clone())).await,
                ReplFrame::CommitForwardReply(reply)
            );
        }
    }

    #[tokio::test]
    async fn consume_forward_frames_round_trip() {
        let request = ConsumeForward {
            instance_id: "tentabus-00000001".into(),
            environment: NodeEnvironment::Prod,
            org_id: "org-1".into(),
            topic: "orders".into(),
            group: "rest-reader".into(),
            actor: Some("alice".into()),
            actor_kind: "user".into(),
            correlation_id: None,
            origin: "rest".into(),
            max_bytes: 65_536,
            max_records: Some(50),
            max_wait_ms: 250,
            topic_generation: 41,
            partitions: 3,
            only_partitions: vec![0, 2],
            manual: true,
        };
        assert_eq!(
            roundtrip(ReplFrame::ConsumeForward(request.clone())).await,
            ReplFrame::ConsumeForward(request)
        );
        let reply = ConsumeForwardReply {
            records: Some(vec![ForwardFetched {
                partition: 1,
                offset: 7,
                timestamp_ms: -3,
                key: Some(serde_bytes::ByteBuf::from(vec![0, 1])),
                headers: vec![(
                    serde_bytes::ByteBuf::from(vec![0xFF, 0x00]),
                    serde_bytes::ByteBuf::from(vec![9]),
                )],
                payload: serde_bytes::ByteBuf::from(vec![0u8, 255, 7]),
                schema_id: 4,
            }]),
            error: None,
        };
        assert_eq!(
            roundtrip(ReplFrame::ConsumeForwardReply(reply.clone())).await,
            ReplFrame::ConsumeForwardReply(reply)
        );
    }

    #[tokio::test]
    async fn round_trips_every_frame_kind() {
        let mut legacy_incarnation = hello();
        legacy_incarnation.topic_generation = Some(0);
        assert_eq!(
            roundtrip(ReplFrame::Hello(legacy_incarnation.clone())).await,
            ReplFrame::Hello(legacy_incarnation),
            "a topic created before incarnations is incarnation 0, which is known, not absent"
        );
        assert_eq!(
            roundtrip(ReplFrame::Hello(hello())).await,
            ReplFrame::Hello(hello())
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(None))).await,
            ReplFrame::HelloAck(hello_ack(None))
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(
                ReplReject::StaleEpoch { have: 9 }
            ))))
            .await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::StaleEpoch { have: 9 })))
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(
                ReplReject::EnvironmentMismatch {
                    theirs: NodeEnvironment::Test,
                    ours: NodeEnvironment::Prod,
                }
            ))))
            .await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::EnvironmentMismatch {
                theirs: NodeEnvironment::Test,
                ours: NodeEnvironment::Prod,
            })))
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(
                ReplReject::NotAReplica
            ))))
            .await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::NotAReplica)))
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(
                ReplReject::TopicUnknown
            ))))
            .await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::TopicUnknown)))
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(ReplReject::Detached)))).await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::Detached)))
        );
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(
                ReplReject::UnknownInstance
            ))))
            .await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::UnknownInstance)))
        );
        for reject in [
            ReplReject::LeaderIdentityMismatch,
            ReplReject::EpochAheadOfLedger { ledger_epoch: 4 },
            ReplReject::TopicIncarnationMismatch { theirs: 7, ours: 9 },
            ReplReject::Reconciling,
        ] {
            let frame = ReplFrame::HelloAck(hello_ack(Some(reject)));
            assert_eq!(roundtrip(frame.clone()).await, frame);
        }
        // `Unknown` is never sent by this build's own reject paths, but a
        // relay that decoded one and passed it on must not lose the reason
        // name - so it has to survive the codec like any other variant.
        assert_eq!(
            roundtrip(ReplFrame::HelloAck(hello_ack(Some(ReplReject::Unknown {
                reason: "QuarantinedByOperator".into()
            }))))
            .await,
            ReplFrame::HelloAck(hello_ack(Some(ReplReject::Unknown {
                reason: "QuarantinedByOperator".into()
            })))
        );

        let bf = batch_frame();
        let got = roundtrip(bf.clone()).await;
        assert_eq!(got, bf);
        // Raw batch bytes must survive byte-for-byte, not just Eq (a
        // future PartialEq bug that ignored `bytes` would make the
        // assertion above pass without this).
        match got {
            ReplFrame::Batch { bytes, .. } => assert_eq!(bytes.as_ref(), b"hello"),
            _ => panic!("expected Batch"),
        }

        let ack = ReplFrame::Ack(ReplAck {
            leader_epoch: 7,
            follower_leo: 100,
            follower_hw: 90,
            follower_log_epoch: Some(7),
            groups_applied: None,
        });
        assert_eq!(roundtrip(ack.clone()).await, ack);

        let hb = ReplFrame::Heartbeat(ReplHeartbeat {
            leader_epoch: 7,
            hw: 90,
            leader_leo: 100,
            committed: None,
            epoch_start: Some(100),
            isr: Some(vec!["a".to_string(), "b".to_string()]),
            shrink_seq: 0,
        });
        assert_eq!(roundtrip(hb.clone()).await, hb);

        let tr = ReplFrame::Truncate(ReplTruncate {
            leader_epoch: 7,
            to_offset: 80,
        });
        assert_eq!(roundtrip(tr.clone()).await, tr);

        let lq = ReplFrame::LeoQuery(ReplLeoQuery {
            instance_id: "tentabus-00000001".into(),
            org_id: "org-1".into(),
            topic: "orders".into(),
            partition: 3,
            known_epoch: 6,
            candidate_epoch: Some(8),
            isr_shrink_epoch: None,
            isr_shrink_generation: 0,
            isr_shrink_seq: 0,
            leaving_epoch: None,
        });
        assert_eq!(roundtrip(lq.clone()).await, lq);

        let lr = ReplFrame::LeoReply(ReplLeoReply {
            leo: 100,
            hw: 90,
            leader_epoch: 7,
            in_isr: true,
            log_epoch: Some(6),
            leading: false,
            ineligible: true,
            committed: None,
            leader_alive: false,
            promised_epoch: Some(8),
            promises: true,
            instance_unhosted: false,
            log_known: false,
            isr_shrink_acked: false,
            bus_features: 0,
        });
        assert_eq!(roundtrip(lr.clone()).await, lr);

        let off = ReplFrame::Offsets(ReplOffsets {
            leader_epoch: 7,
            commits: vec![("grp-a".into(), 3, 55, 1)],
            discarded: vec![(3, 12)],
            groups: vec![ReplGroup {
                group: "grp-a".into(),
                commit_mode: "auto".into(),
                paused: true,
                created_at_ms: 10,
                updated_at_ms: 20,
            }],
            groups_gen: 0,
        });
        assert_eq!(roundtrip(off.clone()).await, off);
    }

    #[tokio::test]
    async fn truncated_stream_is_a_read_error_not_a_hang() {
        let (mut client, mut server) = tokio::io::duplex(4 * 1024);
        write_frame(
            &mut client,
            &ReplFrame::Ack(ReplAck {
                leader_epoch: 1,
                follower_leo: 1,
                follower_hw: 1,
                follower_log_epoch: None,
                groups_applied: None,
            }),
        )
        .await
        .unwrap();
        drop(client);

        // Consume only the kind byte, then close - read_frame must fail,
        // not hang, on the truncated cbor_len prefix.
        let mut one_byte = [0u8; 1];
        server.read_exact(&mut one_byte).await.unwrap();
        let err = read_frame(&mut server).await.unwrap_err();
        assert!(matches!(err, ReplCodecError::Io(_)));
    }

    async fn encode(frame: &ReplFrame) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, frame).await.expect("encode");
        bytes
    }

    fn ack_frame() -> ReplFrame {
        ReplFrame::Ack(ReplAck {
            leader_epoch: 3,
            follower_leo: 1_000,
            follower_hw: 990,
            follower_log_epoch: None,
            groups_applied: None,
        })
    }

    /// The interleaving a stream loop meets whenever a timer fires while a
    /// frame is half-arrived: the read consumes the prefix, a competing
    /// `select!` arm wins, the read future is dropped, the rest arrives. For
    /// every split point of an `Ack` and a `Batch`, `FrameReader` must still
    /// return the exact frame and then the next one.
    #[tokio::test]
    async fn frame_reader_survives_cancellation_at_every_byte_of_a_frame() {
        for frame in [ack_frame(), batch_frame()] {
            let wire = encode(&frame).await;
            for split in 1..wire.len() {
                let (mut client, server) = tokio::io::duplex(64 * 1024);
                let mut frames = FrameReader::new(server);
                client.write_all(&wire[..split]).await.unwrap();
                tokio::select! {
                    biased;
                    got = frames.next_frame() => {
                        panic!("split {split}: a partial frame must not decode: {got:?}")
                    }
                    _ = std::future::ready(()) => {}
                }
                client.write_all(&wire[split..]).await.unwrap();
                write_frame(&mut client, &ack_frame()).await.unwrap();
                assert_eq!(frames.next_frame().await.unwrap(), frame, "split {split}");
                assert_eq!(
                    frames.next_frame().await.unwrap(),
                    ack_frame(),
                    "split {split}"
                );
            }
        }
    }

    /// The bug `FrameReader` exists for, reproduced on the in-memory duplex:
    /// the same interruption against `read_frame` loses the consumed prefix,
    /// and the next read parses the middle of the frame as a new one.
    #[tokio::test]
    async fn read_frame_cancelled_mid_frame_loses_the_frame() {
        let wire = encode(&ack_frame()).await;
        let (mut client, mut server) = tokio::io::duplex(64 * 1024);
        client.write_all(&wire[..3]).await.unwrap();
        tokio::select! {
            biased;
            got = read_frame(&mut server) => panic!("a partial frame must not decode: {got:?}"),
            _ = std::future::ready(()) => {}
        }
        client.write_all(&wire[3..]).await.unwrap();
        drop(client);
        let next = read_frame(&mut server).await;
        assert!(
            !matches!(&next, Ok(f) if *f == ack_frame()),
            "the interrupted frame cannot come back intact: {next:?}"
        );
    }

    #[tokio::test]
    async fn frame_ready_reports_only_whole_frames_and_never_consumes_one() {
        let wire = encode(&batch_frame()).await;
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let mut frames = FrameReader::new(server);
        assert!(!frames.frame_ready().unwrap(), "nothing sent yet");
        client.write_all(&wire[..wire.len() - 1]).await.unwrap();
        assert!(!frames.frame_ready().unwrap(), "one byte still missing");
        client.write_all(&wire[wire.len() - 1..]).await.unwrap();
        assert!(frames.frame_ready().unwrap());
        assert!(
            frames.frame_ready().unwrap(),
            "asking twice consumes nothing"
        );
        assert_eq!(frames.next_frame().await.unwrap(), batch_frame());
        assert!(!frames.frame_ready().unwrap());
    }

    #[tokio::test]
    async fn frame_reader_rejects_an_oversize_length_prefix_before_buffering_it() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let mut frames = FrameReader::new(server);
        client.write_u8(KIND_BATCH).await.unwrap();
        client
            .write_u32((MAX_FRAME_BYTES + 1) as u32)
            .await
            .unwrap();
        let err = frames.next_frame().await.unwrap_err();
        assert!(
            matches!(err, ReplCodecError::FrameTooLarge { .. }),
            "{err:?}"
        );
        assert!(frames.buf.capacity() < MAX_FRAME_BYTES);
    }

    #[tokio::test]
    async fn frame_reader_reports_a_stream_closed_mid_frame() {
        let wire = encode(&ack_frame()).await;
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let mut frames = FrameReader::new(server);
        client.write_all(&wire[..wire.len() / 2]).await.unwrap();
        drop(client);
        let err = frames.next_frame().await.unwrap_err();
        assert!(matches!(err, ReplCodecError::Io(_)), "{err:?}");
    }

    #[tokio::test]
    async fn oversize_frame_is_rejected_by_the_writer() {
        let (mut client, _server) = tokio::io::duplex(64 * 1024);
        let huge = Bytes::from(vec![0u8; MAX_FRAME_BYTES + 1]);
        let frame = ReplFrame::Batch {
            header: ReplBatchHeader {
                leader_epoch: 1,
                base_offset: 0,
                hw: 0,
                batch_len: huge.len() as u32,
                producer: None,
                dedup_keys: vec![],
                committed: None,
                record_epoch: None,
            },
            bytes: huge,
        };
        let err = write_frame(&mut client, &frame).await.unwrap_err();
        assert!(matches!(err, ReplCodecError::FrameTooLarge { .. }));
    }

    #[tokio::test]
    async fn oversize_length_prefix_is_rejected_by_the_reader_without_allocating() {
        let (mut client, mut server) = tokio::io::duplex(4 * 1024);
        client.write_u8(KIND_ACK).await.unwrap();
        // Declares a cbor_len far beyond MAX_FRAME_BYTES; a correct reader
        // must reject this from the length prefix alone, never attempt to
        // `read_exact` that many bytes (which would hang forever on this
        // duplex - nothing more is ever written).
        client
            .write_u32((MAX_FRAME_BYTES as u32) + 1)
            .await
            .unwrap();
        drop(client);
        let err = read_frame(&mut server).await.unwrap_err();
        assert!(matches!(err, ReplCodecError::FrameTooLarge { .. }));
    }

    #[tokio::test]
    async fn unknown_kind_is_rejected() {
        let (mut client, mut server) = tokio::io::duplex(4 * 1024);
        client.write_u8(0xFF).await.unwrap();
        client.write_u32(0).await.unwrap();
        client.write_u32(0).await.unwrap();
        drop(client);
        let err = read_frame(&mut server).await.unwrap_err();
        assert!(matches!(err, ReplCodecError::UnknownKind(0xFF)));
    }

    #[tokio::test]
    async fn bad_raw_length_is_rejected() {
        let (mut client, mut server) = tokio::io::duplex(4 * 1024);
        client.write_u8(KIND_ACK).await.unwrap();
        let cbor = encode_cbor(&ReplAck {
            leader_epoch: 1,
            follower_leo: 1,
            follower_hw: 1,
            follower_log_epoch: None,
            groups_applied: None,
        })
        .unwrap();
        client.write_u32(cbor.len() as u32).await.unwrap();
        client.write_all(&cbor).await.unwrap();
        // raw_len larger than MAX_FRAME_BYTES on its own.
        client
            .write_u32((MAX_FRAME_BYTES as u32) + 1)
            .await
            .unwrap();
        drop(client);
        let err = read_frame(&mut server).await.unwrap_err();
        assert!(matches!(err, ReplCodecError::FrameTooLarge { .. }));
    }

    /// A `ReplReject` variant this build has never heard of, as a NEWER
    /// peer would encode it. Hand-rolled rather than reusing `ReplReject`
    /// (there is no syntax for "a variant that does not exist yet") so
    /// these tests prove the real degradation path: `UnknownInstance` was
    /// itself such a variant to every pre-§1.6 build.
    #[derive(Serialize)]
    enum FutureReplReject {
        /// Unit variant - a bare name on the wire.
        QuarantinedByOperator,
        /// Data-carrying variant - a one-entry map instead, whose payload
        /// this build must skip without disturbing the enclosing frame.
        RateLimited { retry_after_ms: u64 },
    }

    /// `ReplHelloAck` as that same newer peer encodes it. Field-for-field
    /// identical to the real one except for `reject`'s type, so a decode
    /// that mis-consumes the reject payload shows up as a wrong value in
    /// the fields around it, not just as a wrong `reject`.
    #[derive(Serialize)]
    struct FutureReplHelloAck {
        accepted: bool,
        follower_leo: u64,
        follower_hw: u64,
        follower_epoch: u32,
        environment: NodeEnvironment,
        reject: Option<FutureReplReject>,
        follower_log_epoch: Option<u32>,
    }

    async fn decode_future_hello_ack(reject: FutureReplReject) -> ReplHelloAck {
        let cbor = encode_cbor(&FutureReplHelloAck {
            accepted: false,
            follower_leo: 100,
            follower_hw: 90,
            follower_epoch: 7,
            environment: NodeEnvironment::Prod,
            reject: Some(reject),
            follower_log_epoch: None,
        })
        .expect("encode a newer peer's HelloAck");

        let (mut client, mut server) = tokio::io::duplex(4 * 1024);
        client.write_u8(KIND_HELLO_ACK).await.unwrap();
        client.write_u32(cbor.len() as u32).await.unwrap();
        client.write_all(&cbor).await.unwrap();
        client.write_u32(0).await.unwrap(); // raw_len - HelloAck carries none
        drop(client);

        match read_frame(&mut server)
            .await
            .expect("a newer peer's rejection reason must not fail the frame")
        {
            ReplFrame::HelloAck(ack) => ack,
            other => panic!("expected HelloAck, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_unit_reject_reason_decodes_to_the_fallback() {
        let ack = decode_future_hello_ack(FutureReplReject::QuarantinedByOperator).await;
        assert_eq!(
            ack.reject,
            Some(ReplReject::Unknown {
                reason: "QuarantinedByOperator".into()
            })
        );
        // The rest of the frame must be intact: the fallback has to consume
        // exactly the reject's own bytes, no more and no fewer.
        assert!(!ack.accepted);
        assert_eq!(ack.follower_leo, 100);
        assert_eq!(ack.follower_hw, 90);
        assert_eq!(ack.follower_epoch, 7);
        assert_eq!(ack.environment, NodeEnvironment::Prod);
    }

    #[tokio::test]
    async fn unknown_data_carrying_reject_reason_decodes_to_the_fallback() {
        let ack = decode_future_hello_ack(FutureReplReject::RateLimited {
            retry_after_ms: 2_500,
        })
        .await;
        assert_eq!(
            ack.reject,
            Some(ReplReject::Unknown {
                reason: "RateLimited".into()
            })
        );
        assert_eq!(ack.follower_leo, 100);
        assert_eq!(ack.environment, NodeEnvironment::Prod);
    }

    /// Wire shape of `ReplHello` as encoded by a peer built before
    /// `instance_id` existed (plan-app-platform §1.6) - `instance_id`
    /// simply absent from the CBOR map, not present-and-empty. Hand-rolled
    /// rather than reusing `ReplHello` with a field skipped (there is no
    /// such syntax) so this test proves what `#[serde(default)]` is
    /// actually for: a genuinely OLD frame, not a new one that merely
    /// chose the default value.
    #[derive(Serialize)]
    struct LegacyReplHelloWithoutInstanceId {
        org_id: String,
        topic: String,
        partition: u32,
        leader_node_id: String,
        leader_epoch: u32,
        replicas: Vec<String>,
        environment: NodeEnvironment,
    }

    #[tokio::test]
    async fn hello_frame_without_instance_id_decodes_with_an_empty_default() {
        let legacy = LegacyReplHelloWithoutInstanceId {
            org_id: "org-1".into(),
            topic: "orders".into(),
            partition: 3,
            leader_node_id: "node-a".into(),
            leader_epoch: 7,
            replicas: vec!["node-a".into(), "node-b".into()],
            environment: NodeEnvironment::Prod,
        };
        let cbor = encode_cbor(&legacy).expect("encode legacy-shaped Hello");

        let (mut client, mut server) = tokio::io::duplex(4 * 1024);
        client.write_u8(KIND_HELLO).await.unwrap();
        client.write_u32(cbor.len() as u32).await.unwrap();
        client.write_all(&cbor).await.unwrap();
        client.write_u32(0).await.unwrap(); // raw_len - Hello carries none
        drop(client);

        match read_frame(&mut server).await.expect("decode legacy Hello") {
            ReplFrame::Hello(hello) => {
                assert_eq!(
                    hello.instance_id, "",
                    "a pre-§1.6 peer's frame has no instance_id key at all; \
                     #[serde(default)] must fill it with an empty string, \
                     never guess or fall back to some running instance"
                );
                assert_eq!(hello.org_id, "org-1");
                assert_eq!(hello.leader_epoch, 7);
            }
            other => panic!("expected Hello, got {other:?}"),
        }
    }

    /// A peer built before `log_epoch`/`leading` existed still decodes, and
    /// reads as "log epoch unknown, not leading, may stand".
    #[test]
    fn a_leo_reply_without_the_appended_fields_still_decodes() {
        #[derive(Serialize)]
        struct OlderLeoReply {
            leo: u64,
            hw: u64,
            leader_epoch: u32,
            in_isr: bool,
        }
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(
            &OlderLeoReply {
                leo: 5,
                hw: 4,
                leader_epoch: 3,
                in_isr: true,
            },
            &mut bytes,
        )
        .expect("encode");
        let reply: ReplLeoReply = ciborium::de::from_reader(bytes.as_slice()).expect("decode");
        assert_eq!(
            reply,
            ReplLeoReply {
                leo: 5,
                hw: 4,
                leader_epoch: 3,
                in_isr: true,
                log_epoch: None,
                leading: false,
                ineligible: false,
                committed: None,
                leader_alive: false,
                promised_epoch: None,
                promises: false,
                instance_unhosted: false,
                log_known: false,
                isr_shrink_acked: false,
                bus_features: 0,
            }
        );
    }

    /// A candidate built before `candidate_epoch` existed still decodes, and
    /// asks for no promise.
    #[test]
    fn a_leo_query_without_a_candidate_epoch_still_decodes() {
        #[derive(Serialize)]
        struct OlderLeoQuery {
            instance_id: String,
            org_id: String,
            topic: String,
            partition: u32,
            known_epoch: u32,
        }
        let mut bytes = Vec::new();
        ciborium::ser::into_writer(
            &OlderLeoQuery {
                instance_id: "tentabus-00000001".into(),
                org_id: "org-1".into(),
                topic: "orders".into(),
                partition: 2,
                known_epoch: 4,
            },
            &mut bytes,
        )
        .expect("encode");
        let query: ReplLeoQuery = ciborium::de::from_reader(bytes.as_slice()).expect("decode");
        assert_eq!(query.known_epoch, 4);
        assert_eq!(query.candidate_epoch, None);
    }
}
