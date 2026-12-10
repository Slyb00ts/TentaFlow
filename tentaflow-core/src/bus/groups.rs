// =============================================================================
// File: bus/groups.rs - TentaBus M1: consumer group offsets (fjall)
// =============================================================================
//
// PLAN.md §3.2: offset per (group_id, topic, partition) in a fjall keyspace
// (`offsets`, under `<bus_dir>/_meta` - the same `fjall::Database` producer
// idempotency uses, see `bus/producer.rs`). Delivery-attempt bookkeeping
// (PLAN §3.3) lives here too, keyed per (group, topic, partition, OFFSET) -
// not just per partition - because PLAN §3.3 counts attempts "per (grupa,
// offset)": a batch fetch (up to 1000 records, PLAN K4) can fail on one
// record while others succeed, and a single shared counter would send the
// FIRST failing record to the DLQ using a count already inflated by
// unrelated offsets' failures.
//
// DURABILITY: `commit`/`force_commit` call `Database::persist`
// with an EXPLICIT `PersistMode` rather than relying on `Keyspace::insert`'s
// default (buffered, not fsynced) behavior - an offset commit is the one
// write in this file whose loss actually matters (a lost commit means
// re-delivery, which is only safe because TentaBus is at-least-once, never
// silent loss). This does NOT give the atomicity PLAN §3.2 originally
// described ("zapis w jednej `Batch` fjall razem z aktualizacją dedup -
// atomowość ACK-a i deduplikacji"): dedup lives in its own mmap store
// (`dedup.rs`, plan B - a dedicated fixed-size key store rather than a
// second fjall keyspace, chosen for its per-record throughput), so the
// commit (fjall) and the dedup key (mmap) live in two different files with
// no shared transaction, so a crash between "record processed" and
// "commit persisted" can redeliver
// a record whose dedup key is already marked seen (if the redelivery
// resends the exact same wire bytes/key) or genuinely reprocess it (if the
// caller's dedup key covers something other than raw bytes). Either way the
// system stays at-least-once, never exactly-once - this is a known,
// accepted consequence of plan B, not a regression to fix later.

use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode};
use serde::{Deserialize, Serialize};

use super::codec::{decode, encode};
use super::BusServiceError;

pub const OFFSETS_KEYSPACE: &str = "offsets";
const SEP: u8 = 0;
/// Every commit rewrites a handful of hot keys, so the memtable fills with
/// superseded versions that only a flush drops. fjall accounts about 170 B of
/// the ~262 B a commit really holds and keeps the sealed memtable until the
/// next rotation, so resident memory saw-tooths between one and two real
/// memtables: 12-22 MiB at 8 MiB, 1.6-2.2 MiB at 1 MiB (M5-T soak, M5-WYNIKI
/// 0.1.1). At ~20 commits/s that is one ~2 KB flush every few minutes. fjall
/// stores this option when the keyspace is created, so it applies to new bus
/// directories only.
const OFFSETS_MEMTABLE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitMode {
    /// Default for `bus_consume`: caller commits after the flow/handler
    /// returns success.
    AutoAfterSuccess,
    /// Caller calls `commit()` explicitly (addons, external integrations).
    Explicit,
    /// Commits before delivery - may lose records on crash between commit
    /// and processing; opt-in only (PLAN §3.2).
    AtMostOnce,
}

impl CommitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            CommitMode::AutoAfterSuccess => "auto_after_success",
            CommitMode::Explicit => "explicit",
            CommitMode::AtMostOnce => "at_most_once",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto_after_success" => Some(CommitMode::AutoAfterSuccess),
            "explicit" => Some(CommitMode::Explicit),
            "at_most_once" => Some(CommitMode::AtMostOnce),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct OffsetRecord {
    committed_offset: u64,
    ts_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct AttemptRecord {
    attempts: u32,
    first_failed_at_ms: i64,
    last_failed_at_ms: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct DeliveryAttemptInfo {
    pub attempts: u32,
    pub first_failed_at_ms: i64,
    pub last_failed_at_ms: i64,
}

pub struct GroupOffsetStore {
    db: Database,
    keyspace: Keyspace,
}

impl GroupOffsetStore {
    pub fn open(db: &Database) -> Result<Self, BusServiceError> {
        Ok(Self {
            db: db.clone(),
            keyspace: db.keyspace(OFFSETS_KEYSPACE, || {
                KeyspaceCreateOptions::default().max_memtable_size(OFFSETS_MEMTABLE_BYTES)
            })?,
        })
    }

    fn key(org_id: &str, group: &str, topic: &str, partition: u32) -> Vec<u8> {
        let mut k = Vec::with_capacity(org_id.len() + group.len() + topic.len() + 10);
        k.extend_from_slice(org_id.as_bytes());
        k.push(SEP);
        k.extend_from_slice(group.as_bytes());
        k.push(SEP);
        k.extend_from_slice(topic.as_bytes());
        k.push(SEP);
        k.extend_from_slice(&partition.to_be_bytes());
        k
    }

    /// One entry per (group, topic, partition, OFFSET) - a strict extension
    /// of `key` (same prefix plus a separator and the big-endian offset), so
    /// a byte-range scan of `attempt_key(from)..attempt_key(to)` visits
    /// exactly the attempt entries for offsets in `[from, to)` without ever
    /// matching the bare commit record itself.
    fn attempt_key(org_id: &str, group: &str, topic: &str, partition: u32, offset: u64) -> Vec<u8> {
        let mut k = Self::key(org_id, group, topic, partition);
        k.push(SEP);
        k.extend_from_slice(&offset.to_be_bytes());
        k
    }

    /// Prefix shared by every attempt key for (group, topic, partition),
    /// regardless of offset - used to wipe attempt history wholesale on an
    /// admin offset reset (`force_commit`), where there is no well-defined
    /// "already consumed" range to bound a precise delete.
    fn attempt_prefix(org_id: &str, group: &str, topic: &str, partition: u32) -> Vec<u8> {
        let mut k = Self::key(org_id, group, topic, partition);
        k.push(SEP);
        k
    }

    fn load(&self, key: &[u8]) -> Result<Option<OffsetRecord>, BusServiceError> {
        match self.keyspace.get(key)? {
            Some(bytes) => Ok(Some(decode(bytes.as_ref())?)),
            None => Ok(None),
        }
    }

    fn load_attempt(&self, key: &[u8]) -> Result<Option<AttemptRecord>, BusServiceError> {
        match self.keyspace.get(key)? {
            Some(bytes) => Ok(Some(decode(bytes.as_ref())?)),
            None => Ok(None),
        }
    }

    /// Whether the group has ever committed on this partition (a commit of
    /// `0` counts): `committed_offset` alone cannot tell it from "never".
    pub fn has_committed(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
    ) -> Result<bool, BusServiceError> {
        let key = Self::key(org_id, group, topic, partition);
        Ok(self.load(&key)?.is_some())
    }

    /// Committed offset for (group, topic, partition); `0` (earliest) if the
    /// group has never committed here.
    pub fn committed_offset(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
    ) -> Result<u64, BusServiceError> {
        let key = Self::key(org_id, group, topic, partition);
        Ok(self.load(&key)?.map(|r| r.committed_offset).unwrap_or(0))
    }

    /// Lag = high_watermark - committed_offset (PLAN §3.2), no log scan.
    pub fn lag(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
        high_watermark: u64,
    ) -> Result<u64, BusServiceError> {
        let committed = self.committed_offset(org_id, group, topic, partition)?;
        Ok(high_watermark.saturating_sub(committed))
    }

    /// Deletes every attempt entry for offsets in `[from, to)` - the range
    /// that just moved behind the group's committed offset and can never be
    /// redelivered again, so its failure bookkeeping is dead weight.
    /// A best-effort cleanup: offsets in the range with no attempt entry
    /// (the common case - most records never fail) simply are not found by
    /// the range scan and cost nothing extra.
    fn clear_attempts_in_range(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
        from: u64,
        to: u64,
    ) -> Result<(), BusServiceError> {
        if to <= from {
            return Ok(());
        }
        let start = Self::attempt_key(org_id, group, topic, partition, from);
        let end = Self::attempt_key(org_id, group, topic, partition, to);
        let keys: Vec<Vec<u8>> = self
            .keyspace
            .range(start..end)
            .filter_map(|guard| guard.key().ok())
            .map(|k| k.to_vec())
            .collect();
        for k in keys {
            self.keyspace.remove(k)?;
        }
        Ok(())
    }

    fn clear_all_attempts(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
    ) -> Result<(), BusServiceError> {
        let prefix = Self::attempt_prefix(org_id, group, topic, partition);
        let keys: Vec<Vec<u8>> = self
            .keyspace
            .prefix(&prefix)
            .filter_map(|guard| guard.key().ok())
            .map(|k| k.to_vec())
            .collect();
        for k in keys {
            self.keyspace.remove(k)?;
        }
        Ok(())
    }

    /// Advances the committed offset for (group, topic, partition) and
    /// sweeps the attempt entries the advance just left behind.
    ///
    /// Rejects `offset < committed` (defense in depth - the primary
    /// guard is `ConsumerHandle::commit`'s own check against its
    /// subscription set, which runs before this is ever called): a
    /// downward move here would silently redeliver already-acknowledged
    /// records with no audit trail, exactly the access-control gap PLAN
    /// §3.2 reserves for `BusService::reset_offset` (`bus.admin` +
    /// `bus.offset.reset` audit). Legitimate downward resets must go
    /// through `force_commit` instead.
    pub fn commit(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        now_ms: i64,
    ) -> Result<(), BusServiceError> {
        let key = Self::key(org_id, group, topic, partition);
        let previous = self.load(&key)?.map(|r| r.committed_offset).unwrap_or(0);
        if offset < previous {
            return Err(BusServiceError::OffsetRegression {
                topic: topic.to_string(),
                partition,
                requested: offset,
                committed: previous,
            });
        }
        let record = OffsetRecord {
            committed_offset: offset,
            ts_ms: now_ms,
        };
        self.keyspace.insert(&key, encode(&record)?)?;
        // Explicit persist mode: fsync the offset commit rather than
        // trusting `insert`'s default buffered write - see the module doc
        // for why this still is not full ACK/dedup atomicity.
        self.db.persist(PersistMode::SyncData)?;
        self.clear_attempts_in_range(org_id, group, topic, partition, previous, offset)?;
        Ok(())
    }

    /// Unconditionally sets the committed offset, bypassing `commit`'s
    /// monotonicity guard - the only legitimate caller is
    /// `BusService::reset_offset` (`bus.admin` + `bus.offset.reset` audit,
    /// PLAN §3.2). A reset invalidates ALL prior delivery-attempt history
    /// for this (group, topic, partition), forward or backward, so every
    /// attempt entry is cleared rather than just a bounded range.
    pub fn force_commit(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        now_ms: i64,
    ) -> Result<(), BusServiceError> {
        let key = Self::key(org_id, group, topic, partition);
        let record = OffsetRecord {
            committed_offset: offset,
            ts_ms: now_ms,
        };
        self.keyspace.insert(&key, encode(&record)?)?;
        self.db.persist(PersistMode::SyncData)?;
        self.clear_all_attempts(org_id, group, topic, partition)?;
        Ok(())
    }

    /// Lowers every group's committed offset for (topic, partition) that sits
    /// ABOVE `max_offset` back down to it, and returns how many were moved.
    ///
    /// The one caller is the follower's leader-authority truncate
    /// (`Partition::truncate_to_offset_for_leader_authority`). Retracting the
    /// log without retracting these cursors leaves them pointing past the end
    /// of a log that a later leader will refill with DIFFERENT records, and the
    /// damage only surfaces long afterwards: this node catches up, rejoins the
    /// ISR, is eventually promoted, and a group opened here starts at a cursor
    /// beyond the records the intervening leader wrote. `fetch` returns an
    /// empty batch, `lag` reports 0, and the skip is silent. Replication cannot
    /// repair it either - `apply_offsets` swallows `OffsetRegression`, by
    /// design, so a correct lower value from the new leader is dropped.
    ///
    /// Bypasses `commit`'s monotonicity guard for the same reason
    /// `force_commit` does, and clears delivery-attempt history for the groups
    /// it moves: those counts are per (group, offset) against records this node
    /// no longer has.
    pub fn retract_to(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
        max_offset: u64,
        now_ms: i64,
    ) -> Result<usize, BusServiceError> {
        let mut org_prefix = org_id.as_bytes().to_vec();
        org_prefix.push(SEP);
        let topic_bytes = topic.as_bytes();
        let partition_bytes = partition.to_be_bytes();
        // Same key-shape reasoning as `purge_topic`, with one extra step: an
        // attempt key is `key` plus SEP plus an 8-byte offset, so the segment
        // after the topic is exactly the 4 partition bytes for a commit record
        // and 13 bytes for an attempt one. Comparing the whole tail therefore
        // selects the commit records and nothing else. `splitn(3)` leaves that
        // tail unsplit, which matters because the partition bytes can contain
        // SEP themselves.
        let targets: Vec<(String, Vec<u8>)> = self
            .keyspace
            .prefix(&org_prefix)
            .filter_map(|guard| guard.key().ok())
            .filter_map(|k| {
                let rest = &k[org_prefix.len()..];
                let mut parts = rest.splitn(3, |&b| b == SEP);
                let group = parts.next()?;
                if parts.next()? != topic_bytes {
                    return None;
                }
                if parts.next()? != partition_bytes {
                    return None;
                }
                Some((String::from_utf8_lossy(group).into_owned(), k.to_vec()))
            })
            .collect();

        let mut retracted = 0usize;
        for (group, key) in targets {
            let Some(record) = self.load(&key)? else {
                continue;
            };
            if record.committed_offset <= max_offset {
                continue;
            }
            let lowered = OffsetRecord {
                committed_offset: max_offset,
                ts_ms: now_ms,
            };
            self.keyspace.insert(&key, encode(&lowered)?)?;
            self.clear_all_attempts(org_id, &group, topic, partition)?;
            retracted += 1;
        }
        if retracted > 0 {
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(retracted)
    }

    /// Records one more failed delivery attempt for the record at
    /// `offset` specifically (PLAN §3.3: "odliczanie jest per (grupa,
    /// offset)") and returns the running count plus the first/last failure
    /// timestamps for the DLQ envelope. Does NOT move `committed_offset` -
    /// that only happens via `commit`/`force_commit`.
    pub fn record_delivery_attempt(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        now_ms: i64,
    ) -> Result<DeliveryAttemptInfo, BusServiceError> {
        let key = Self::attempt_key(org_id, group, topic, partition, offset);
        let mut record = self.load_attempt(&key)?.unwrap_or(AttemptRecord {
            attempts: 0,
            first_failed_at_ms: 0,
            last_failed_at_ms: 0,
        });
        record.attempts += 1;
        if record.first_failed_at_ms == 0 {
            record.first_failed_at_ms = now_ms;
        }
        record.last_failed_at_ms = now_ms;
        self.keyspace.insert(&key, encode(&record)?)?;
        Ok(DeliveryAttemptInfo {
            attempts: record.attempts,
            first_failed_at_ms: record.first_failed_at_ms,
            last_failed_at_ms: record.last_failed_at_ms,
        })
    }

    /// M2 (PLAN-M2 §1e/K-M2-5): absolute set of a delivery-attempt counter,
    /// as opposed to `record_delivery_attempt`'s increment-by-one. The
    /// follower side of `ReplOffsets` applies a leader-computed `attempts`
    /// value directly - it must never go through `record_delivery_attempt`'s
    /// "load current, add one" path, because that would double-count: the
    /// leader has ALREADY incremented and is shipping the resulting total,
    /// not a delta. `first_failed_at_ms` is `None` when the leader has no
    /// failure yet to report (an offset just committed to `attempts == 0`
    /// has never failed) - `Some(ts)` overwrites the local timestamp
    /// unconditionally rather than only-if-unset, again because the leader
    /// is the source of truth this follower must converge to, not merely a
    /// hint. `last_failed_at_ms` is set to the same `first_failed_at_ms`
    /// timestamp when provided (the wire frame carries no separate "last"
    /// field, PLAN-M2 §1b `ReplOffsets`) - a caller that ever needs the true
    /// last-failure time on a follower should read it straight from the
    /// leader's own `DeliveryAttemptInfo` instead of trusting this replica.
    #[allow(clippy::too_many_arguments)]
    pub fn set_delivery_attempts(
        &self,
        org_id: &str,
        group: &str,
        topic: &str,
        partition: u32,
        offset: u64,
        attempts: u32,
        first_failed_at_ms: Option<i64>,
    ) -> Result<(), BusServiceError> {
        let key = Self::attempt_key(org_id, group, topic, partition, offset);
        if attempts == 0 {
            // Nothing to record - and if a stale entry exists from before a
            // truncate/re-election, an incoming `attempts == 0` means the
            // leader considers this offset's failure history gone, so drop
            // it rather than leave a stale non-zero count behind.
            self.keyspace.remove(&key)?;
            return Ok(());
        }
        let ts = first_failed_at_ms.unwrap_or(0);
        let record = AttemptRecord {
            attempts,
            first_failed_at_ms: ts,
            last_failed_at_ms: ts,
        };
        self.keyspace.insert(&key, encode(&record)?)?;
        Ok(())
    }

    /// Every group's committed offset on one `(topic, partition)`, with the
    /// delivery-attempt count recorded at that offset: what a leader sends a
    /// replica when a replication stream opens, so a replica that missed
    /// commits (or never saw an idle group's last one) catches up. Scans the
    /// org's keys, like `purge_topic`.
    pub fn committed_in_partition(
        &self,
        org_id: &str,
        topic: &str,
        partition: u32,
    ) -> Result<Vec<(String, u64, u32)>, BusServiceError> {
        let mut org_prefix = org_id.as_bytes().to_vec();
        org_prefix.push(SEP);
        let partition_bytes = partition.to_be_bytes();
        let mut found = Vec::new();
        for guard in self.keyspace.prefix(&org_prefix) {
            let Ok(key) = guard.key() else {
                continue;
            };
            let mut parts = key[org_prefix.len()..].splitn(3, |&b| b == SEP);
            let (Some(group), Some(key_topic), Some(rest)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            // A commit key ends with the 4-byte partition; an attempt key
            // extends it, so it is not equal.
            if key_topic != topic.as_bytes() || rest != partition_bytes {
                continue;
            }
            let Ok(group) = std::str::from_utf8(group) else {
                continue;
            };
            let Some(record) = self.load(&key)? else {
                continue;
            };
            let attempt_key =
                Self::attempt_key(org_id, group, topic, partition, record.committed_offset);
            let attempts = self
                .load_attempt(&attempt_key)?
                .map(|a| a.attempts)
                .unwrap_or(0);
            found.push((group.to_string(), record.committed_offset, attempts));
        }
        Ok(found)
    }

    /// Deletes every commit and attempt key for `(org_id, topic)` across
    /// EVERY group - called by `BusService::delete_topic` so a later
    /// `create_topic` of the SAME name does not inherit a stale committed
    /// offset (or attempt count) from a group that consumed the deleted
    /// topic's previous incarnation. Unlike `purge_org` (whose key layout
    /// puts `org_id` first, letting a single prefix scan cover everything),
    /// `topic` is the THIRD component of `key` (`org SEP group SEP topic
    /// SEP partition[SEP offset]`) - a group name could coincidentally
    /// share a prefix with a topic name, so this scans every key under the
    /// org and inspects its actual `topic` component via `splitn` rather
    /// than attempting a direct byte-range/prefix scan. Group and topic
    /// names cannot themselves contain `SEP` (both go through
    /// `topics::validate_user_topic_name`'s charset, which excludes NUL),
    /// so `splitn(3, ..)` on the bytes after the org prefix reliably yields
    /// `[group, topic, rest]`. Returns the number of keys removed.
    pub fn purge_topic(&self, org_id: &str, topic: &str) -> Result<usize, BusServiceError> {
        let mut org_prefix = org_id.as_bytes().to_vec();
        org_prefix.push(SEP);
        let topic_bytes = topic.as_bytes();
        let keys: Vec<Vec<u8>> = self
            .keyspace
            .prefix(&org_prefix)
            .filter_map(|guard| guard.key().ok())
            .filter(|k| {
                let rest = &k[org_prefix.len()..];
                let mut parts = rest.splitn(3, |&b| b == SEP);
                let _group = parts.next();
                matches!(parts.next(), Some(t) if t == topic_bytes)
            })
            .map(|k| k.to_vec())
            .collect();
        let n = keys.len();
        for k in keys {
            self.keyspace.remove(k)?;
        }
        if n > 0 {
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(n)
    }

    /// Deletes every key of one group - the commit records of all its topics
    /// and partitions and their attempt counters. A group name cannot hold
    /// `SEP`, so the `org SEP group SEP` prefix names exactly this group.
    /// Returns the number of keys removed.
    pub fn purge_group(&self, org_id: &str, group: &str) -> Result<usize, BusServiceError> {
        let mut prefix = org_id.as_bytes().to_vec();
        prefix.push(SEP);
        prefix.extend_from_slice(group.as_bytes());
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
        if n > 0 {
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(n)
    }

    /// Deletes every key belonging to `org_id` - both commit records
    /// (`key`) and delivery-attempt counters (`attempt_key`) alike, since
    /// `attempt_key` is a strict extension of `key`'s own prefix and both
    /// start with `org_id` followed by `SEP` (GDPR/RODO org purge,
    /// `BusService::purge_org`). Returns the number of keys removed.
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
        if n > 0 {
            self.db.persist(PersistMode::SyncData)?;
        }
        Ok(n)
    }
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

    #[test]
    fn commit_rejects_offset_regression() {
        let (_dir, db) = temp_db();
        let store = GroupOffsetStore::open(&db).unwrap();
        store.commit("org-1", "g1", "orders", 0, 10, 1_000).unwrap();
        let err = store
            .commit("org-1", "g1", "orders", 0, 5, 1_100)
            .unwrap_err();
        assert!(matches!(err, BusServiceError::OffsetRegression { .. }));
        // The rejected regression must not have moved the stored offset.
        assert_eq!(
            store.committed_offset("org-1", "g1", "orders", 0).unwrap(),
            10
        );
    }

    #[test]
    fn purge_org_removes_only_that_orgs_commit_and_attempt_keys() {
        let (_dir, db) = temp_db();
        let store = GroupOffsetStore::open(&db).unwrap();
        store.commit("org-1", "g1", "orders", 0, 10, 1_000).unwrap();
        store
            .record_delivery_attempt("org-1", "g1", "orders", 0, 12, 1_000)
            .unwrap();
        store.commit("org-2", "g1", "orders", 0, 5, 1_000).unwrap();

        let deleted = store.purge_org("org-1").unwrap();
        assert!(deleted >= 2, "commit + attempt key both removed");

        assert_eq!(
            store.committed_offset("org-1", "g1", "orders", 0).unwrap(),
            0,
            "org-1's commit is gone"
        );
        let a = store
            .record_delivery_attempt("org-1", "g1", "orders", 0, 12, 2_000)
            .unwrap();
        assert_eq!(a.attempts, 1, "org-1's attempt history is gone");

        // org-2 is completely untouched.
        assert_eq!(
            store.committed_offset("org-2", "g1", "orders", 0).unwrap(),
            5
        );
    }
}
