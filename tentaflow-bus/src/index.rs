// ===== File: index.rs - sparse per-batch offset/time indexes (.oidx/.tidx) =====
//
// PLAN.md §2.3: one index entry per *batch*, not per record - at 1 MiB
// batches that is 8 KB of index per 1 GiB of log data, small enough to load
// entirely into RAM (PLAN: "indeksy są małe ... mieszczą się w RAM - seek to
// binsearch w pamięci + jeden pread"). Both index files are flat arrays of
// fixed-size little-endian records, appended in lockstep with the segment
// they describe and truncated in lockstep during crash recovery.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::RwLock;

use crate::error::{BusError, Result};

/// Entries live behind an `Arc<RwLock<..>>` (not a plain `Vec`) so a
/// `PartitionReader` can hold the same handle the writer thread appends to
/// and binary-search it under a read lock - no per-batch clone of a
/// potentially tens-of-thousands-of-entries array on the append hot path.
pub type SharedEntries<T> = Arc<RwLock<Vec<T>>>;

/// `.oidx` entry: batch's starting offset-delta (relative to the segment's
/// `base_offset`) and its byte position within the `.log` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffsetEntry {
    pub offset_delta: u32,
    pub file_pos: u32,
}

impl OffsetEntry {
    pub const ENCODED_LEN: usize = 8;

    fn encode(&self) -> [u8; Self::ENCODED_LEN] {
        let mut buf = [0u8; Self::ENCODED_LEN];
        buf[0..4].copy_from_slice(&self.offset_delta.to_le_bytes());
        buf[4..8].copy_from_slice(&self.file_pos.to_le_bytes());
        buf
    }

    fn decode(buf: &[u8]) -> Self {
        OffsetEntry {
            offset_delta: u32::from_le_bytes(buf[0..4].try_into().unwrap()),
            file_pos: u32::from_le_bytes(buf[4..8].try_into().unwrap()),
        }
    }
}

/// `.tidx` entry: batch's base timestamp and its offset-delta, so a
/// time-based seek resolves to the same coordinate space as `.oidx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeEntry {
    pub ts_ms: i64,
    pub offset_delta: u32,
}

impl TimeEntry {
    pub const ENCODED_LEN: usize = 12;

    fn encode(&self) -> [u8; Self::ENCODED_LEN] {
        let mut buf = [0u8; Self::ENCODED_LEN];
        buf[0..8].copy_from_slice(&self.ts_ms.to_le_bytes());
        buf[8..12].copy_from_slice(&self.offset_delta.to_le_bytes());
        buf
    }

    fn decode(buf: &[u8]) -> Self {
        TimeEntry {
            ts_ms: i64::from_le_bytes(buf[0..8].try_into().unwrap()),
            offset_delta: u32::from_le_bytes(buf[8..12].try_into().unwrap()),
        }
    }
}

/// Loads `path` as a flat array of `entry_len`-byte records. Used by both
/// index flavors at open time; a partial trailing entry (torn write) is
/// dropped rather than treated as corruption, since the index is only a
/// hint - `Segment` recovery is the source of truth for the log itself.
fn load_entries(path: &Path, entry_len: usize) -> Result<Vec<u8>> {
    match std::fs::read(path) {
        Ok(mut bytes) => {
            let whole = (bytes.len() / entry_len) * entry_len;
            bytes.truncate(whole);
            Ok(bytes)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(BusError::io(path, e)),
    }
}

fn open_append(path: &Path) -> Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| BusError::io(path, e))
}

/// Binary search for the last entry whose key is `<= target`, i.e. the
/// closest indexed position at or before the requested offset/time. Shared
/// by both index types via a small key-extraction closure to avoid
/// duplicating the search for two structurally different entry types.
fn floor_by<T: Copy, K: Ord>(entries: &[T], target: K, key: impl Fn(&T) -> K) -> Option<T> {
    if entries.is_empty() {
        return None;
    }
    match entries.binary_search_by(|e| key(e).cmp(&target)) {
        Ok(i) => Some(entries[i]),
        Err(0) => None, // target is before the first entry
        Err(i) => Some(entries[i - 1]),
    }
}

pub struct OffsetIndex {
    path: PathBuf,
    file: File,
    entries: SharedEntries<OffsetEntry>,
}

impl OffsetIndex {
    pub fn open_or_create(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let raw = load_entries(&path, OffsetEntry::ENCODED_LEN)?;
        let entries = raw
            .as_chunks::<{ OffsetEntry::ENCODED_LEN }>()
            .0
            .iter()
            .map(|c| OffsetEntry::decode(c))
            .collect();
        let file = open_append(&path)?;
        Ok(Self {
            path,
            file,
            entries: Arc::new(RwLock::new(entries)),
        })
    }

    pub fn append(&mut self, entry: OffsetEntry) -> Result<()> {
        self.file
            .write_all(&entry.encode())
            .map_err(|e| BusError::io(&self.path, e))?;
        self.entries.write().push(entry);
        Ok(())
    }

    /// Makes every entry appended so far durable: the index of a segment
    /// being sealed (`roll`), which a later open trusts to say where the
    /// segment ends.
    pub(crate) fn sync(&self) -> Result<()> {
        self.file
            .sync_data()
            .map_err(|e| BusError::io(&self.path, e))
    }

    /// Replaces every entry with `entries`, in one write, and syncs the
    /// file: the index of a sealed segment rebuilt from its log
    /// (`Partition::open`).
    pub(crate) fn rebuild(&mut self, entries: Vec<OffsetEntry>) -> Result<()> {
        self.reset()?;
        let mut bytes = Vec::with_capacity(entries.len() * OffsetEntry::ENCODED_LEN);
        for entry in &entries {
            bytes.extend_from_slice(&entry.encode());
        }
        self.file
            .write_all(&bytes)
            .and_then(|()| self.file.sync_data())
            .map_err(|e| BusError::io(&self.path, e))?;
        *self.entries.write() = entries;
        Ok(())
    }

    /// Drops all entries and truncates the backing file to empty. Used when
    /// recovering the active segment: M0 re-scans that segment's log file
    /// from byte 0 (bounded by `max_segment_bytes`/`max_batches`, so this is
    /// cheap and not a hot path), so the simplest correct move is to throw
    /// the old index away and re-derive it entirely from the scan rather
    /// than reconcile a partially-stale index against fresh data.
    pub fn reset(&mut self) -> Result<()> {
        self.entries.write().clear();
        self.file
            .set_len(0)
            .map_err(|e| BusError::io(&self.path, e))?;
        self.file = open_append(&self.path)?;
        Ok(())
    }

    pub fn floor(&self, target_offset_delta: u32) -> Option<OffsetEntry> {
        floor_by(&self.entries.read(), target_offset_delta, |e| {
            e.offset_delta
        })
    }

    /// Drops every entry at or past `new_len` bytes and truncates the
    /// backing file to match what remains (M2, PLAN-M2 §1a:
    /// `Partition::truncate_to_offset`). Entries are appended in
    /// increasing `file_pos` order, so "keep entries with `file_pos <
    /// new_len`" is always a prefix of the array - the same
    /// rebuild-in-lockstep discipline `reset()` uses for full-segment
    /// recovery, but for a partial cut back to an earlier valid boundary
    /// instead of to empty.
    pub fn truncate_to_file_pos(&mut self, new_len: u32) -> Result<()> {
        let keep = {
            let mut entries = self.entries.write();
            entries.retain(|e| e.file_pos < new_len);
            entries.len()
        };
        self.file
            .set_len((keep * OffsetEntry::ENCODED_LEN) as u64)
            .map_err(|e| BusError::io(&self.path, e))?;
        self.file = open_append(&self.path)?;
        Ok(())
    }

    pub fn entries(&self) -> Vec<OffsetEntry> {
        self.entries.read().clone()
    }

    pub fn last(&self) -> Option<OffsetEntry> {
        self.entries.read().last().copied()
    }

    /// Clone of the shared handle, for a `PartitionReader` to binary-search
    /// under its own read lock without going through this `OffsetIndex`
    /// (which lives inside the writer thread's state).
    pub fn shared(&self) -> SharedEntries<OffsetEntry> {
        Arc::clone(&self.entries)
    }
}

pub struct TimeIndex {
    path: PathBuf,
    file: File,
    entries: SharedEntries<TimeEntry>,
}

impl TimeIndex {
    pub fn open_or_create(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let raw = load_entries(&path, TimeEntry::ENCODED_LEN)?;
        let entries = raw
            .as_chunks::<{ TimeEntry::ENCODED_LEN }>()
            .0
            .iter()
            .map(|c| TimeEntry::decode(c))
            .collect();
        let file = open_append(&path)?;
        Ok(Self {
            path,
            file,
            entries: Arc::new(RwLock::new(entries)),
        })
    }

    /// Appends `entry`, *unless* its timestamp does not strictly increase
    /// over the last appended entry, in which case the entry is silently
    /// dropped. `binary_search_by` in `floor_by` assumes a sorted key
    /// sequence; nothing enforces `base_timestamp_ms`
    /// monotonicity upstream (it comes straight from a producer-supplied
    /// `RecordInput::timestamp_ms`, PLAN §2.3), so with multiple producers
    /// or clock drift the raw sequence of batch timestamps is not
    /// guaranteed sorted. The time index is a sparse, best-effort seek
    /// hint (`fetch_from_timestamp` always falls back to a forward scan
    /// from the floor entry), so dropping an out-of-order entry costs
    /// nothing but a slightly coarser seek - accepting it would corrupt
    /// every subsequent binary search on this index.
    pub fn append(&mut self, entry: TimeEntry) -> Result<()> {
        if let Some(last) = self.entries.read().last() {
            if entry.ts_ms <= last.ts_ms {
                return Ok(());
            }
        }
        self.file
            .write_all(&entry.encode())
            .map_err(|e| BusError::io(&self.path, e))?;
        self.entries.write().push(entry);
        Ok(())
    }

    /// See `OffsetIndex::sync`.
    pub(crate) fn sync(&self) -> Result<()> {
        self.file
            .sync_data()
            .map_err(|e| BusError::io(&self.path, e))
    }

    /// See `OffsetIndex::rebuild`. Keeps only entries whose timestamps
    /// strictly increase, as `append` does.
    pub(crate) fn rebuild(&mut self, entries: impl IntoIterator<Item = TimeEntry>) -> Result<()> {
        let mut kept: Vec<TimeEntry> = Vec::new();
        for entry in entries {
            if kept.last().is_none_or(|last| entry.ts_ms > last.ts_ms) {
                kept.push(entry);
            }
        }
        self.reset()?;
        let mut bytes = Vec::with_capacity(kept.len() * TimeEntry::ENCODED_LEN);
        for entry in &kept {
            bytes.extend_from_slice(&entry.encode());
        }
        self.file
            .write_all(&bytes)
            .and_then(|()| self.file.sync_data())
            .map_err(|e| BusError::io(&self.path, e))?;
        *self.entries.write() = kept;
        Ok(())
    }

    /// See `OffsetIndex::reset` - same rebuild-from-scratch recovery strategy.
    pub fn reset(&mut self) -> Result<()> {
        self.entries.write().clear();
        self.file
            .set_len(0)
            .map_err(|e| BusError::io(&self.path, e))?;
        self.file = open_append(&self.path)?;
        Ok(())
    }

    pub fn floor(&self, target_ts_ms: i64) -> Option<TimeEntry> {
        floor_by(&self.entries.read(), target_ts_ms, |e| e.ts_ms)
    }

    /// Drops every entry at or past `max_offset_delta` and truncates the
    /// backing file to match (M2, PLAN-M2 §1a:
    /// `Partition::truncate_to_offset`). Filtered by `offset_delta` rather
    /// than by position/count the way `OffsetIndex::truncate_to_file_pos`
    /// is: `TimeIndex::append` silently drops non-increasing timestamps, so
    /// this index can have fewer entries than the offset index for the same
    /// segment and the two cannot be kept in lockstep by count alone.
    pub fn truncate_to_offset_delta(&mut self, max_offset_delta: u32) -> Result<()> {
        let keep = {
            let mut entries = self.entries.write();
            entries.retain(|e| e.offset_delta < max_offset_delta);
            entries.len()
        };
        self.file
            .set_len((keep * TimeEntry::ENCODED_LEN) as u64)
            .map_err(|e| BusError::io(&self.path, e))?;
        self.file = open_append(&self.path)?;
        Ok(())
    }

    pub fn entries(&self) -> Vec<TimeEntry> {
        self.entries.read().clone()
    }

    pub fn shared(&self) -> SharedEntries<TimeEntry> {
        Arc::clone(&self.entries)
    }
}

/// Writes `entries` as a complete `.oidx` file at `path` and fsyncs it: the
/// index of a rewritten segment, which must be durable before the rewrite's
/// commit point (`segment::install_rewrite`).
pub(crate) fn write_offset_index(path: &Path, entries: &[OffsetEntry]) -> Result<()> {
    let mut bytes = Vec::with_capacity(entries.len() * OffsetEntry::ENCODED_LEN);
    for entry in entries {
        bytes.extend_from_slice(&entry.encode());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|e| BusError::io(path, e))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| BusError::io(path, e))
}

/// Binary search a locked/borrowed slice for the last entry at or before
/// `target_offset_delta` - the exact lookup a `PartitionReader` performs
/// while holding an `OffsetIndex::shared()` read guard.
pub fn floor_offset(entries: &[OffsetEntry], target_offset_delta: u32) -> Option<OffsetEntry> {
    floor_by(entries, target_offset_delta, |e| e.offset_delta)
}

/// Same as `floor_offset` but for the time index.
pub fn floor_time(entries: &[TimeEntry], target_ts_ms: i64) -> Option<TimeEntry> {
    floor_by(entries, target_ts_ms, |e| e.ts_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::temp_dir;

    #[test]
    fn offset_index_floor_search() {
        let dir = temp_dir("oidx-floor");
        let path = dir.join("idx.oidx");
        let mut idx = OffsetIndex::open_or_create(&path).unwrap();
        for i in 0..5u32 {
            idx.append(OffsetEntry {
                offset_delta: i * 10,
                file_pos: i * 100,
            })
            .unwrap();
        }
        // entries at deltas 0,10,20,30,40
        assert_eq!(idx.floor(0).unwrap().offset_delta, 0);
        assert_eq!(idx.floor(5).unwrap().offset_delta, 0);
        assert_eq!(idx.floor(10).unwrap().offset_delta, 10);
        assert_eq!(idx.floor(39).unwrap().offset_delta, 30);
        assert_eq!(idx.floor(1000).unwrap().offset_delta, 40);
        // empty index: nothing at or before any target
        let empty = OffsetIndex::open_or_create(dir.join("empty.oidx")).unwrap();
        assert!(empty.floor(0).is_none());
    }
}
