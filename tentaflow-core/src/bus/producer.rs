// =============================================================================
// File: bus/producer.rs - TentaBus M1: producer idempotency (PLAN §3.1 layer 1)
// =============================================================================
//
// "Sesja producenta ma (producer_id, producer_epoch); każdy batch niesie
// monotoniczny base_seq. Broker trzyma w fjall (producer_seq) ostatni
// przyjęty seq per (topik, partycja, producent) i odrzuca duplikat,
// zwracając oryginalny offset." - one fjall lookup+write PER BATCH (not per
// record). fjall comfortably measures in the hundreds of thousands of
// ops/s for this kind of single-key lookup+write, well inside the layer-1
// budget of a few hundred/s at realistic batch sizes - unlike layer 2
// (`dedup.rs`, a per-RECORD workload that needed a dedicated store
// instead), this stays on fjall.
//
// The key is actually `(org_id, topic, partition, producer_id)`, one
// component more than the PLAN quote above: topics are scoped per org
// (`bus_topics` PK `(org_id, name)`), so two organizations can both have a
// topic named e.g. `orders.created`; without `org_id` in the key, a
// producer_id/seq collision across orgs would report a `Duplicate` with
// the WRONG org's offset (see `key`'s doc for the failure mode this
// avoids).

use std::collections::VecDeque;
use std::sync::Arc;

use dashmap::DashMap;
use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::replication::frames::ReplProducerMark;

use super::codec::{decode, encode};
use super::BusServiceError;

pub const PRODUCER_SEQ_KEYSPACE: &str = "producer_seq";
const SEP: u8 = 0;

/// One producer session's identity, carried by `PublishBatch` (PLAN §6.1).
#[derive(Debug, Clone)]
pub struct ProducerIdentity {
    pub producer_id: String,
    /// Fencing epoch (PLAN §2.3's wire `producer_epoch`, PLAN §4's leader
    /// fencing) - M1 has no leader yet, but a producer that restarts and
    /// bumps its epoch still fences out a zombie instance of itself running
    /// under the old epoch.
    pub epoch: u32,
    /// Monotonic sequence number for this batch, assigned by the producer.
    pub base_seq: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct SeqRecord {
    epoch: u32,
    last_seq: u64,
    offset: u64,
    /// The partition count of the topic when the mark was saved (`0`: not
    /// known, a mark of an older build or of a replica). A per-record stream
    /// routes by its numbers, so a changed count is worth a log line.
    #[serde(default)]
    partitions: u32,
}

/// Batches kept per partition for the replication feeders to read their
/// producer marks from. A feeder that is further behind ships its older
/// batches without a mark (a replay may then repeat them after a failover).
const OUTBOUND_MARKS_PER_PARTITION: usize = 256;

type OutboundKey = (String, String, u32);
pub type OutboundRing = Arc<Mutex<VecDeque<(u64, ReplProducerMark)>>>;

pub struct ProducerSeqStore {
    db: Database,
    keyspace: Keyspace,
    /// Test-only failure injection for `record` - see
    /// `force_next_record_failure`'s doc. A plain field (not behind
    /// `#[cfg(test)]`) so `BusService::publish` never needs its own
    /// `cfg(test)` branch to check it; the flag itself is always `false`
    /// outside tests, so the check on `record`'s hot path is one relaxed
    /// atomic load that never fires in production.
    force_next_record_failure: std::sync::atomic::AtomicBool,
    /// Held across the read and the write of a mark, so two writers of one
    /// stream cannot move it backwards between them.
    merge: Mutex<()>,
    /// The marks of the batches this node appended, by partition and base
    /// offset, for `ReplicationManager` feeders (`outbound_mark`). Filled by
    /// the partition's writer thread at the moment the offset is assigned,
    /// so a feeder that can see the batch can see its mark.
    outbound: DashMap<OutboundKey, OutboundRing>,
}

impl ProducerSeqStore {
    pub fn open(db: &Database) -> Result<Self, BusServiceError> {
        Ok(Self {
            db: db.clone(),
            keyspace: db.keyspace(PRODUCER_SEQ_KEYSPACE, KeyspaceCreateOptions::default)?,
            force_next_record_failure: std::sync::atomic::AtomicBool::new(false),
            merge: Mutex::new(()),
            outbound: DashMap::new(),
        })
    }

    /// Test-only hook: makes the NEXT `record` call return `Err` instead of
    /// actually recording anything, then resets itself - simulates a
    /// `record` failure AFTER a successful `append_batch` (the fjall write
    /// itself has no reachable failure mode through this store's public
    /// API alone), which is exactly the ordering `BusService::publish`'s
    /// `PartialPublish.acked` needs to stay correct across.
    #[cfg(test)]
    pub(crate) fn force_next_record_failure(&self) {
        self.force_next_record_failure
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// `org_id` is the FIRST key component: topics are
    /// per-org (`bus_topics` PK `(org_id, name)`), so without it two
    /// organizations sharing a topic name AND a `producer_id` would
    /// collide - a producer in org B replaying a `base_seq` already seen
    /// for org A's producer would be told its record is a `Duplicate`
    /// carrying org A's offset, silently dropping org B's data. This is an
    /// on-disk key format change; there is no migration because nothing
    /// has shipped with the old format yet.
    fn key(org_id: &str, topic: &str, partition: u32, producer_id: &str) -> Vec<u8> {
        let mut k = Vec::with_capacity(org_id.len() + topic.len() + producer_id.len() + 7);
        k.extend_from_slice(org_id.as_bytes());
        k.push(SEP);
        k.extend_from_slice(topic.as_bytes());
        k.push(SEP);
        k.extend_from_slice(&partition.to_be_bytes());
        k.push(SEP);
        k.extend_from_slice(producer_id.as_bytes());
        k
    }

    /// Checks `identity` against the last accepted `(epoch, seq)` for this
    /// producer on this (topic, partition):
    /// - a strictly older epoch is `Fenced` (a zombie instance of a
    ///   producer that has since restarted under a newer epoch) - the
    ///   batch must be rejected, never silently accepted or deduped;
    /// - `base_seq` at or behind the last accepted seq of the SAME epoch is
    ///   `Duplicate { original_offset }` - the batch must not be written
    ///   again;
    /// - otherwise `Fresh`: the caller proceeds to append the batch, then
    ///   MUST call `record` with the real offset the engine assigned it
    ///   (`check`/`record` are split because that offset is only known
    ///   after the append - see `record`'s doc).
    ///
    /// LIMITATION (PLAN §3.1 says "ostatni przyjęty seq", singular): only
    /// the single most recent `(seq, offset)` pair is remembered per
    /// producer, not a window of several like Kafka's idempotent producer.
    /// Replaying a seq that has since been superseded by a newer one is
    /// still safely reported as `Duplicate` (no re-append happens), but
    /// `original_offset` reflects the LATEST recorded batch, not
    /// necessarily the exact stale one being replayed. A well-behaved
    /// producer only ever retries its most recent unacknowledged batch, so
    /// this only matters for out-of-order replays, which should not occur
    /// in practice.
    pub fn check(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        identity: &ProducerIdentity,
    ) -> Result<CheckOutcome, BusServiceError> {
        let key = Self::key(org_id, topic, partition, &identity.producer_id);
        let Some(bytes) = self.keyspace.get(&key)? else {
            return Ok(CheckOutcome::Fresh);
        };
        let existing: SeqRecord = decode(bytes.as_ref())?;
        if identity.epoch < existing.epoch {
            return Ok(CheckOutcome::Fenced {
                current_epoch: existing.epoch,
            });
        }
        if identity.epoch == existing.epoch && identity.base_seq <= existing.last_seq {
            return Ok(CheckOutcome::Duplicate {
                original_offset: existing.offset,
            });
        }
        Ok(CheckOutcome::Fresh)
    }

    /// The state of one source stream on one partition, for the exact
    /// per-record filter (PLAN-M5 18.5, variant B): the same fjall lookup as
    /// `check`, answered in terms of records instead of a whole batch.
    /// - a strictly older epoch is `Fenced`: every record of the call is
    ///   dropped, never written and never dead-lettered;
    /// - the same epoch yields the `last_seq` mark: records numbered at or
    ///   below it were written already, with `offset` where the mark's last
    ///   batch landed;
    /// - no mark, or a newer epoch (a deliberate move of the source
    ///   position), is `Open { last_seq: None, .. }`: everything passes.
    pub fn stream_state(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        identity: &ProducerIdentity,
    ) -> Result<StreamState, BusServiceError> {
        let key = Self::key(org_id, topic, partition, &identity.producer_id);
        let Some(bytes) = self.keyspace.get(&key)? else {
            return Ok(StreamState::Open {
                last_seq: None,
                offset: 0,
                partitions: 0,
            });
        };
        let existing: SeqRecord = decode(bytes.as_ref())?;
        Ok(if identity.epoch < existing.epoch {
            StreamState::Fenced {
                current_epoch: existing.epoch,
            }
        } else if identity.epoch == existing.epoch {
            StreamState::Open {
                last_seq: Some(existing.last_seq),
                offset: existing.offset,
                partitions: existing.partitions,
            }
        } else {
            StreamState::Open {
                last_seq: None,
                offset: 0,
                partitions: 0,
            }
        })
    }

    /// Records the `(epoch, seq) -> offset` mapping after a batch was
    /// actually appended to the engine. Split from `check` because the
    /// offset is only known once `Partition::append_batch` returns.
    pub fn record(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        identity: &ProducerIdentity,
        offset: u64,
    ) -> Result<(), BusServiceError> {
        self.record_seq(
            org_id,
            topic,
            partition,
            identity,
            identity.base_seq,
            offset,
            0,
        )
    }

    /// `record` with the mark given explicitly: the highest source number
    /// among the records of a per-record batch, which is not the batch's
    /// `base_seq`. The mark only ever moves forward: a newer epoch replaces
    /// an older one, and within an epoch a higher number replaces a lower
    /// one, so a late or repeated write cannot bring a record back that the
    /// mark already covers. `partitions` is the topic's partition count now
    /// (`0`: unknown).
    #[allow(clippy::too_many_arguments)]
    pub fn record_seq(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        identity: &ProducerIdentity,
        last_seq: u64,
        offset: u64,
        partitions: u32,
    ) -> Result<(), BusServiceError> {
        if self
            .force_next_record_failure
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(BusServiceError::Db(
                "forced test failure (force_next_record_failure)".to_string(),
            ));
        }
        let key = Self::key(org_id, topic, partition, &identity.producer_id);
        let record = SeqRecord {
            epoch: identity.epoch,
            last_seq,
            offset,
            partitions,
        };
        let _guard = self.merge.lock();
        if let Some(bytes) = self.keyspace.get(&key)? {
            let existing: SeqRecord = decode(bytes.as_ref())?;
            let ahead = existing.epoch > record.epoch
                || (existing.epoch == record.epoch && existing.last_seq >= record.last_seq);
            if ahead {
                return Ok(());
            }
        }
        self.keyspace.insert(&key, encode(&record)?)?;
        Ok(())
    }

    /// Removes every mark of `(org_id, topic, partition)` whose batch starts
    /// at or above `new_leo`, after the log of the partition was cut back to
    /// it (a leader's `Truncate`, or the cut to the committed offset at a
    /// reopen), and the outbound marks of those batches with them. A mark
    /// above the log would make a replay skip records that are no longer
    /// there: deleting one can only repeat a record, never lose it. Returns
    /// the number of marks removed.
    pub fn retract_to(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        new_leo: u64,
    ) -> Result<usize, BusServiceError> {
        let mut prefix = Vec::with_capacity(org_id.len() + topic.len() + 7);
        prefix.extend_from_slice(org_id.as_bytes());
        prefix.push(SEP);
        prefix.extend_from_slice(topic.as_bytes());
        prefix.push(SEP);
        prefix.extend_from_slice(&partition.to_be_bytes());
        prefix.push(SEP);
        // The ring first, in memory: a database error below must not leave
        // the mark of a cut batch to ship with the next one.
        if let Some(ring) = self
            .outbound
            .get(&(org_id.to_string(), topic.to_string(), partition))
        {
            ring.lock()
                .retain(|(base_offset, _)| *base_offset < new_leo);
        }
        let _guard = self.merge.lock();
        let mut doomed: Vec<Vec<u8>> = Vec::new();
        for entry in self.keyspace.prefix(&prefix) {
            let (key, value) = entry.into_inner()?;
            let record: SeqRecord = decode(value.as_ref())?;
            if record.offset >= new_leo {
                doomed.push(key.to_vec());
            }
        }
        let n = doomed.len();
        for key in doomed {
            self.keyspace.remove(key)?;
        }
        if n > 0 {
            // Like the group offsets a truncate retracts: durable before the
            // cut is acknowledged, or a crash brings the marks back.
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(n)
    }

    /// The highest epoch of any mark whose producer id starts with
    /// `producer_prefix` on `topic`: where a route's new epoch has to start
    /// above, when its cursor is gone but its marks are not.
    pub fn max_epoch(
        &self,
        org_id: &str,
        topic: &str,
        producer_prefix: &str,
    ) -> Result<u32, BusServiceError> {
        let mut prefix = org_id.as_bytes().to_vec();
        prefix.push(SEP);
        prefix.extend_from_slice(topic.as_bytes());
        prefix.push(SEP);
        // `partition (4 bytes) SEP` sits between the topic and the producer id.
        let id_at = prefix.len() + 5;
        let mut highest = 0;
        for entry in self.keyspace.prefix(&prefix) {
            let (key, value) = entry.into_inner()?;
            if key.len() >= id_at && key[id_at..].starts_with(producer_prefix.as_bytes()) {
                let record: SeqRecord = decode(value.as_ref())?;
                highest = highest.max(record.epoch);
            }
        }
        Ok(highest)
    }

    /// The ring of outbound marks of one partition, made if it is not there.
    /// Resolved by the caller, so the writer thread's hook only pushes.
    pub fn outbound_ring(&self, org_id: &str, topic: &str, partition: u32) -> OutboundRing {
        self.outbound
            .entry((org_id.to_string(), topic.to_string(), partition))
            .or_default()
            .clone()
    }

    /// Notes the mark of the batch at `base_offset` in `ring`: called once the
    /// batch has landed, before a feeder can see it (`AssignedHook`).
    pub fn push_outbound(ring: &OutboundRing, base_offset: u64, mark: ReplProducerMark) {
        let mut ring = ring.lock();
        if ring.len() >= OUTBOUND_MARKS_PER_PARTITION {
            ring.pop_front();
        }
        ring.push_back((base_offset, mark));
    }

    /// The mark of the batch at `base_offset`, if this node appended it with
    /// a producer identity and it is still among the last few. Not removed
    /// by the read: every follower of the partition ships the batch.
    pub fn outbound_mark(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        base_offset: u64,
    ) -> Option<ReplProducerMark> {
        let ring = self
            .outbound
            .get(&(org_id.to_string(), topic.to_string(), partition))?
            .clone();
        let ring = ring.lock();
        ring.iter()
            .rev()
            .find(|(offset, _)| *offset == base_offset)
            .map(|(_, mark)| mark.clone())
    }

    /// Deletes one producer's sequence on `(org_id, topic, partition)` - a
    /// `dlq_retry` identity (`dlq::retry_producer_id`) whose DLQ record
    /// retention has removed, so nothing can retry it again.
    pub fn remove(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        producer_id: &str,
    ) -> Result<(), BusServiceError> {
        self.keyspace
            .remove(Self::key(org_id, topic, partition, producer_id))?;
        Ok(())
    }

    /// Whether `producer_id` has a recorded sequence on `(org_id, topic,
    /// partition)`.
    #[cfg(test)]
    pub(crate) fn contains(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        producer_id: &str,
    ) -> bool {
        self.keyspace
            .get(Self::key(org_id, topic, partition, producer_id))
            .map(|v| v.is_some())
            .unwrap_or(false)
    }

    /// Deletes every producer-sequence key for `(org_id, topic)`, across
    /// every partition/producer - called by `BusService::delete_topic` so a
    /// later `create_topic` of the SAME name starts every producer's
    /// sequence fresh, rather than treating its first batch as a
    /// `Duplicate` of a sequence recorded against the deleted topic's
    /// previous incarnation. `topic` is the SECOND key component (`org SEP
    /// topic SEP partition SEP producer_id`), directly after `org_id`, so
    /// this is a plain prefix scan, unlike `groups::GroupOffsetStore::
    /// purge_topic`'s `splitn` (there, `group` sits between `org` and
    /// `topic`). Returns the number of keys removed.
    pub fn purge_topic(&self, org_id: &str, topic: &str) -> Result<usize, BusServiceError> {
        let mut prefix = org_id.as_bytes().to_vec();
        prefix.push(SEP);
        prefix.extend_from_slice(topic.as_bytes());
        prefix.push(SEP);
        let keys: Vec<Vec<u8>> = self
            .keyspace
            .prefix(&prefix)
            .filter_map(|guard| guard.key().ok())
            .map(|k| k.to_vec())
            .collect();
        let n = keys.len();
        for k in keys {
            self.keyspace.remove(k)?;
        }
        self.outbound
            .retain(|(org, name, _), _| !(org == org_id && name == topic));
        if n > 0 {
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(n)
    }

    /// Deletes every producer-sequence key belonging to `org_id` (GDPR/RODO
    /// org purge, `BusService::purge_org`) - `key`'s first component is
    /// `org_id`, so a single prefix scan covers every topic/partition/
    /// producer this org ever produced under. Returns the number of keys
    /// removed.
    pub fn purge_org(&self, org_id: &str) -> Result<usize, BusServiceError> {
        let mut prefix = org_id.as_bytes().to_vec();
        prefix.push(SEP);
        let keys: Vec<Vec<u8>> = self
            .keyspace
            .prefix(&prefix)
            .filter_map(|guard| guard.key().ok())
            .map(|k| k.to_vec())
            .collect();
        let n = keys.len();
        for k in keys {
            self.keyspace.remove(k)?;
        }
        self.outbound.retain(|(org, _, _), _| org != org_id);
        if n > 0 {
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(n)
    }
}

/// What `ProducerSeqStore::stream_state` found for one source stream on one
/// partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    /// `partitions`: the topic's partition count when the mark was saved
    /// (`0`: not known).
    Open {
        last_seq: Option<u64>,
        offset: u64,
        partitions: u32,
    },
    Fenced {
        current_epoch: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    Fresh,
    Duplicate { original_offset: u64 },
    Fenced { current_epoch: u32 },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Opens a fresh fjall `Database` in its own temp directory, which is
    /// removed when the returned `TempDir` is dropped. Callers must keep
    /// the `TempDir` alive for as long as they use the `Database`.
    fn temp_db() -> (tempfile::TempDir, Database) {
        let dir = tempfile::tempdir().expect("create temp dir");
        let db = Database::builder(dir.path()).open().expect("open fjall db");
        (dir, db)
    }

    fn identity(producer_id: &str, epoch: u32, seq: u64) -> ProducerIdentity {
        ProducerIdentity {
            producer_id: producer_id.to_string(),
            epoch,
            base_seq: seq,
        }
    }

    fn mark(store: &ProducerSeqStore, id: &str, epoch: u32, seq: u64, offset: u64) {
        store
            .record_seq("o", "t", 0, &identity(id, epoch, 0), seq, offset, 4)
            .unwrap();
    }

    fn last_seq(store: &ProducerSeqStore, id: &str, epoch: u32) -> Option<u64> {
        match store
            .stream_state("o", "t", 0, &identity(id, epoch, 0))
            .unwrap()
        {
            StreamState::Open { last_seq, .. } => last_seq,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A late or repeated write cannot move a mark back: a newer epoch wins,
    /// then the higher number.
    #[test]
    fn a_mark_only_moves_forward() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        mark(&store, "s", 1, 10, 100);
        mark(&store, "s", 1, 4, 40);
        assert_eq!(last_seq(&store, "s", 1), Some(10));
        mark(&store, "s", 1, 12, 120);
        assert_eq!(last_seq(&store, "s", 1), Some(12));
        mark(&store, "s", 2, 1, 130);
        assert_eq!(last_seq(&store, "s", 2), Some(1));
        mark(&store, "s", 1, 99, 140);
        assert_eq!(
            last_seq(&store, "s", 2),
            Some(1),
            "an older epoch cannot come back"
        );
    }

    #[test]
    fn retract_to_drops_only_the_marks_at_or_above_the_cut() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        mark(&store, "low", 1, 5, 10);
        mark(&store, "edge", 1, 6, 20);
        mark(&store, "high", 1, 7, 30);
        store
            .record_seq("o", "t", 1, &identity("other-partition", 1, 0), 9, 99, 4)
            .unwrap();
        assert_eq!(store.retract_to("o", "t", 0, 20).unwrap(), 2);
        assert_eq!(
            (
                last_seq(&store, "low", 1),
                last_seq(&store, "edge", 1),
                last_seq(&store, "high", 1)
            ),
            (Some(5), None, None)
        );
        let other = store
            .stream_state("o", "t", 1, &identity("other-partition", 1, 0))
            .unwrap();
        assert!(matches!(
            other,
            StreamState::Open {
                last_seq: Some(9),
                ..
            }
        ));
    }

    #[test]
    fn max_epoch_looks_at_the_producers_of_one_route_only() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        mark(&store, "br:r1:aa:0", 3, 1, 1);
        mark(&store, "br:r1:aa:1", 5, 1, 1);
        mark(&store, "br:r2:aa:0", 9, 1, 1);
        assert_eq!(store.max_epoch("o", "t", "br:r1:").unwrap(), 5);
        assert_eq!(store.max_epoch("o", "t", "br:r3:").unwrap(), 0);
    }

    /// The ring is bounded, is read without being emptied (every follower of
    /// the partition ships the batch) and is cut with the log.
    #[test]
    fn outbound_marks_are_bounded_shared_and_retracted() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let outbound = |offset: u64| ReplProducerMark {
            producer_id: "s".to_string(),
            epoch: 1,
            base_offset: offset,
            base_seq: offset,
        };
        let ring = store.outbound_ring("o", "t", 0);
        for offset in 0..(OUTBOUND_MARKS_PER_PARTITION as u64 + 10) {
            ProducerSeqStore::push_outbound(&ring, offset, outbound(offset));
        }
        assert!(
            store.outbound_mark("o", "t", 0, 5).is_none(),
            "the oldest left"
        );
        let last = OUTBOUND_MARKS_PER_PARTITION as u64 + 9;
        assert_eq!(store.outbound_mark("o", "t", 0, last), Some(outbound(last)));
        assert_eq!(store.outbound_mark("o", "t", 0, last), Some(outbound(last)));
        store.retract_to("o", "t", 0, last).unwrap();
        assert!(store.outbound_mark("o", "t", 0, last).is_none());
        assert!(store.outbound_mark("o", "t", 0, last - 1).is_some());
    }

    #[test]
    fn first_batch_is_fresh_then_retry_is_a_duplicate_returning_original_offset() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let id = identity("producer-a", 1, 0);

        assert_eq!(
            store.check("org-1", "orders", 0, &id).unwrap(),
            CheckOutcome::Fresh
        );
        store.record("org-1", "orders", 0, &id, 100).unwrap();

        // Retry of the exact same batch (same epoch, same seq): duplicate,
        // must report the ORIGINAL offset, not append again.
        assert_eq!(
            store.check("org-1", "orders", 0, &id).unwrap(),
            CheckOutcome::Duplicate {
                original_offset: 100
            }
        );
    }

    #[test]
    fn monotonic_seq_within_same_epoch_is_fresh() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let id0 = identity("producer-a", 1, 0);
        store.record("org-1", "orders", 0, &id0, 100).unwrap();

        let id1 = identity("producer-a", 1, 1);
        assert_eq!(
            store.check("org-1", "orders", 0, &id1).unwrap(),
            CheckOutcome::Fresh
        );
        store.record("org-1", "orders", 0, &id1, 101).unwrap();

        // Replaying the now-superseded seq=0 is still safely recognized as
        // "do not append again" (seq <= last_seq) - but the store only
        // remembers the single most recent (seq, offset) pair (PLAN §3.1:
        // "ostatni przyjęty seq"), so the reported offset reflects that
        // latest batch (101), not the exact stale one being replayed. A
        // well-behaved producer only ever retries its most recent unacked
        // batch, so `first_batch_is_fresh_then_retry_is_a_duplicate_*`
        // above covers the case that actually matters; this test only
        // proves the safety property (no re-append) holds even outside it.
        assert_eq!(
            store.check("org-1", "orders", 0, &id0).unwrap(),
            CheckOutcome::Duplicate {
                original_offset: 101
            }
        );
    }

    #[test]
    fn newer_epoch_fences_out_the_older_one() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let id_epoch2 = identity("producer-a", 2, 5);
        store.record("org-1", "orders", 0, &id_epoch2, 200).unwrap();

        // A batch from the OLD epoch (a zombie producer instance) is fenced,
        // not treated as fresh or as a duplicate.
        let id_epoch1 = identity("producer-a", 1, 6);
        assert_eq!(
            store.check("org-1", "orders", 0, &id_epoch1).unwrap(),
            CheckOutcome::Fenced { current_epoch: 2 }
        );
    }

    #[test]
    fn different_producers_partitions_and_topics_are_independent() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let a = identity("producer-a", 1, 0);
        let b = identity("producer-b", 1, 0);
        store.record("org-1", "orders", 0, &a, 10).unwrap();
        assert_eq!(
            store.check("org-1", "orders", 0, &b).unwrap(),
            CheckOutcome::Fresh
        );
        assert_eq!(
            store.check("org-1", "orders", 1, &a).unwrap(),
            CheckOutcome::Fresh
        );
        assert_eq!(
            store.check("org-1", "payments", 0, &a).unwrap(),
            CheckOutcome::Fresh
        );
    }

    /// two different organizations sharing the same topic name AND
    /// the same `producer_id`/`base_seq` must never collide - before
    /// `org_id` joined the key, org B's producer here would have been told
    /// its fresh batch was a `Duplicate` carrying org A's offset (100),
    /// silently discarding org B's data.
    #[test]
    fn same_producer_id_and_seq_in_different_orgs_do_not_collide() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let id = identity("shared-producer-id", 1, 0);

        store.record("org-a", "orders", 0, &id, 100).unwrap();

        // Same topic, partition, producer_id AND base_seq - but a
        // different org: must be Fresh, not a Duplicate of org A's offset.
        assert_eq!(
            store.check("org-b", "orders", 0, &id).unwrap(),
            CheckOutcome::Fresh
        );
        store.record("org-b", "orders", 0, &id, 500).unwrap();

        // Both orgs keep their own independent offset for the identical
        // (topic, partition, producer_id, seq) tuple.
        assert_eq!(
            store.check("org-a", "orders", 0, &id).unwrap(),
            CheckOutcome::Duplicate {
                original_offset: 100
            }
        );
        assert_eq!(
            store.check("org-b", "orders", 0, &id).unwrap(),
            CheckOutcome::Duplicate {
                original_offset: 500
            }
        );
    }

    #[test]
    fn purge_topic_removes_only_that_topics_sequence_keys() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let id = identity("producer-a", 1, 0);
        store.record("org-1", "orders", 0, &id, 100).unwrap();
        store.record("org-1", "orders", 1, &id, 101).unwrap();
        store.record("org-1", "shipments", 0, &id, 5).unwrap();
        store.record("org-2", "orders", 0, &id, 200).unwrap();

        let deleted = store.purge_topic("org-1", "orders").unwrap();
        assert_eq!(deleted, 2);

        assert_eq!(
            store.check("org-1", "orders", 0, &id).unwrap(),
            CheckOutcome::Fresh,
            "org-1's orders sequence is gone"
        );
        assert_eq!(
            store.check("org-1", "orders", 1, &id).unwrap(),
            CheckOutcome::Fresh
        );
        assert_eq!(
            store.check("org-1", "shipments", 0, &id).unwrap(),
            CheckOutcome::Duplicate { original_offset: 5 },
            "a different topic in the same org must survive"
        );
        assert_eq!(
            store.check("org-2", "orders", 0, &id).unwrap(),
            CheckOutcome::Duplicate {
                original_offset: 200
            },
            "a different org's identically named topic must survive"
        );
    }

    #[test]
    fn purge_org_removes_only_that_orgs_sequence_keys() {
        let (_dir, db) = temp_db();
        let store = ProducerSeqStore::open(&db).unwrap();
        let id = identity("producer-a", 1, 0);
        store.record("org-1", "orders", 0, &id, 100).unwrap();
        store.record("org-2", "orders", 0, &id, 200).unwrap();

        let deleted = store.purge_org("org-1").unwrap();
        assert_eq!(deleted, 1);

        assert_eq!(
            store.check("org-1", "orders", 0, &id).unwrap(),
            CheckOutcome::Fresh,
            "org-1's sequence record is gone"
        );
        assert_eq!(
            store.check("org-2", "orders", 0, &id).unwrap(),
            CheckOutcome::Duplicate {
                original_offset: 200
            },
            "org-2 is untouched"
        );
    }
}
