// ===== File: epochs.rs - partition.epochs: leader epoch -> first offset written in it =====
//
// Kafka's leader-epoch checkpoint, one per partition directory. Every record
// carries the epoch of the leader that first wrote it - a leader stamps its
// own term on what it appends, a follower keeps whatever epoch the leader
// says the record was written in - and this table records, for each epoch,
// the offset of its first record. Epochs only grow along a log, so the table
// is sorted by both columns and `epoch_at(offset)` is a binary search.
//
// Replication ranks logs by the epoch of their LAST record
// (`last_epoch`, Raft's "last log term"). That must describe the records
// on disk, never the term of a leader the partition merely accepted: a
// leader re-elected in a new term feeds a follower records of the old one,
// and those records keep their old epoch here.
//
// Crash safety is one rule at the call sites, not this file: the table on disk
// never lacks the entry of a record on disk. `Partition` persists an entry for
// a new epoch BEFORE the first record of that epoch is written, and drops
// entries only AFTER the records they name are durably gone - cut by a
// truncate, or taken back after a failed append. A crash in between leaves an
// entry too many, which `Partition::open` handles: one past the recovered log
// end named records that are gone and goes, one exactly at it is a true claim
// (below) and stays. The other order would leave records that read as an
// OLDER epoch than they were written in, and that is not the safe side: a
// leader whose last record is of that older epoch takes them for its own
// (`LogPosition::kept_end_in`), and a log that ranks too low lets a candidate
// without its acknowledged records win.
//
// Format, little-endian:
// `[u32 magic][u16 ver][u32 count]{count × [u32 epoch][u64 start_offset]}[u32 crc32c]`.
// Written like `partition.meta`: temp file, fsync, rename, directory fsync.
// A missing file is an empty table, every record of epoch 0: a partition that
// was never replicated, or was last written before this file existed. A file
// that is there and cannot be read or decoded is an error, and the partition
// does not open (`read_epochs`): read as epoch 0 too, it would lose elections
// to logs that lack what this copy acknowledged.
//
// CLAIMS. An entry may start exactly at the log end, with no record behind
// it yet: "this log is a prefix of that epoch's leader chain, and that
// chain's records from here on are all of that epoch or later". It is Raft's
// no-op entry without an offset. A leader stamps one for its own term when it
// starts serving and a follower copies it once its log reaches that point
// (`Partition::confirm_epoch`), so a majority can rank above a stale
// later-term log without the leader writing a record consumers would see.
// The same shape is what an append that crashed between the entry and its
// record leaves, and it is true there too: the record was that epoch
// leader's, at that offset, over this very prefix. So a claim survives a
// restart; only a cut below it (`truncated_to`) or the first record at its
// offset (`with_record`) replaces it.

use std::path::{Path, PathBuf};

use crate::error::{BusError, Result};
use crate::meta::replace_file;

const MAGIC: u32 = 0x5442_4531; // "TBE1"
const VERSION: u16 = 1;
const HEADER_LEN: usize = 4 + 2 + 4;
const ENTRY_LEN: usize = 4 + 8;

pub fn epochs_path(dir: &Path) -> PathBuf {
    dir.join("partition.epochs")
}

fn tmp_path(dir: &Path) -> PathBuf {
    dir.join("partition.epochs.tmp")
}

/// `(epoch, first offset written in it)`, ascending in both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EpochTable {
    entries: Vec<(u32, u64)>,
}

impl EpochTable {
    pub fn entries(&self) -> &[(u32, u64)] {
        &self.entries
    }

    /// The epoch of the record at `offset`: the latest entry starting at or
    /// before it, `0` before the first entry. At the log end, the epoch of the
    /// claim there, or of the last record without one.
    pub fn epoch_at(&self, offset: u64) -> u32 {
        let idx = self.entries.partition_point(|&(_, start)| start <= offset);
        if idx == 0 {
            0
        } else {
            self.entries[idx - 1].0
        }
    }

    /// The epoch of the log's last record; `0` for an empty table.
    pub fn last_epoch(&self) -> u32 {
        self.entries.last().map(|&(epoch, _)| epoch).unwrap_or(0)
    }

    /// The claim at `log_end` (an entry starting there), if the log ends in
    /// one.
    pub fn claim_at(&self, log_end: u64) -> Option<(u32, u64)> {
        self.entries
            .last()
            .copied()
            .filter(|&(_, start)| start == log_end)
    }

    /// The offset of the first record written in `epoch` - or of its claim,
    /// when the log ends in one - if any.
    pub fn start_of(&self, epoch: u32) -> Option<u64> {
        self.entries
            .iter()
            .find(|&&(e, _)| e == epoch)
            .map(|&(_, start)| start)
    }

    /// Where the records of `epoch` lie in a log ending at `log_end`: from
    /// the offset of its entry to the entry of the next epoch, or to `log_end`
    /// for the last one. `None` when the log has no entry for `epoch`.
    pub fn span_of(&self, epoch: u32, log_end: u64) -> Option<(u64, u64)> {
        let idx = self.entries.iter().position(|&(e, _)| e == epoch)?;
        let end = self
            .entries
            .get(idx + 1)
            .map_or(log_end, |&(_, start)| start);
        Some((self.entries[idx].1, end))
    }

    /// The entries that hold the records of a log ending at `log_end`, from the
    /// one with the record right below `offset` on. A claim is left out: it
    /// holds no record.
    pub fn records_from(&self, offset: u64, log_end: u64) -> Vec<(u32, u64)> {
        let starting_below = |end: u64| self.entries.partition_point(|&(_, start)| start < end);
        let to = starting_below(log_end);
        let from = starting_below(offset).saturating_sub(1).min(to);
        self.entries[from..to].to_vec()
    }

    /// The table after a record of `epoch` lands at `offset` (the log
    /// end), or `None` when the table does not change (same epoch as the
    /// last entry). An epoch below the last record's is refused: records of
    /// an older leader after records of a newer one mean this log is not a
    /// prefix of any leader's chain. A claim at `offset` holds no record, so
    /// the record written there replaces it whatever its epoch: the leader
    /// sending it is the authority on what its chain holds at that offset.
    pub fn with_record(&self, epoch: u32, offset: u64) -> Result<Option<Self>> {
        if !self.entries.is_empty() && epoch == self.last_epoch() {
            return Ok(None);
        }
        let mut next = self.clone();
        while next
            .entries
            .last()
            .is_some_and(|&(_, start)| start >= offset)
        {
            next.entries.pop();
        }
        let last = next.last_epoch();
        if !next.entries.is_empty() && epoch < last {
            return Err(BusError::RecordEpochRegression {
                last,
                got: epoch,
                offset,
            });
        }
        // Under the claim the log may already end in this very epoch (a node
        // claimed its own term, never wrote in it, and is fed on by a later
        // leader): its records simply go on. A second entry would end the
        // epoch at `offset` and make the file unreadable.
        if next.entries.is_empty() || epoch > last {
            next.entries.push((epoch, offset));
        }
        Ok(Some(next))
    }

    /// The table with a claim for `epoch` at `log_end` (see the module
    /// doc), or `None` when the log already names `epoch` or a later one.
    pub fn with_claim(&self, epoch: u32, log_end: u64) -> Option<Self> {
        if !self.entries.is_empty() && epoch <= self.last_epoch() {
            return None;
        }
        let mut next = self.clone();
        while next
            .entries
            .last()
            .is_some_and(|&(_, start)| start >= log_end)
        {
            next.entries.pop();
        }
        next.entries.push((epoch, log_end));
        Some(next)
    }

    /// The table of a log recovered with `log_end` records: entries past
    /// it named records that are gone, while one starting exactly there is a
    /// claim and stays. `None` when nothing changes.
    pub fn recovered_to(&self, log_end: u64) -> Option<Self> {
        let keep = self.entries.partition_point(|&(_, start)| start <= log_end);
        if keep == self.entries.len() {
            return None;
        }
        Some(Self {
            entries: self.entries[..keep].to_vec(),
        })
    }

    /// The table describing only records below `log_end`, claims at it
    /// included in the cut, or `None` when nothing changes.
    pub fn truncated_to(&self, log_end: u64) -> Option<Self> {
        let keep = self.entries.partition_point(|&(_, start)| start < log_end);
        if keep == self.entries.len() {
            return None;
        }
        Some(Self {
            entries: self.entries[..keep].to_vec(),
        })
    }

    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(HEADER_LEN + self.entries.len() * ENTRY_LEN + 4);
        buf.extend_from_slice(&MAGIC.to_le_bytes());
        buf.extend_from_slice(&VERSION.to_le_bytes());
        buf.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for &(epoch, start) in &self.entries {
            buf.extend_from_slice(&epoch.to_le_bytes());
            buf.extend_from_slice(&start.to_le_bytes());
        }
        let crc = crc32c::crc32c(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());
        buf
    }

    fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < HEADER_LEN + 4 {
            return None;
        }
        if u32::from_le_bytes(buf[0..4].try_into().unwrap()) != MAGIC
            || u16::from_le_bytes(buf[4..6].try_into().unwrap()) != VERSION
        {
            return None;
        }
        let count = u32::from_le_bytes(buf[6..10].try_into().unwrap()) as usize;
        let body_end = HEADER_LEN.checked_add(count.checked_mul(ENTRY_LEN)?)?;
        if buf.len() < body_end + 4 {
            return None;
        }
        let crc = u32::from_le_bytes(buf[body_end..body_end + 4].try_into().unwrap());
        if crc32c::crc32c(&buf[..body_end]) != crc {
            return None;
        }
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let at = HEADER_LEN + i * ENTRY_LEN;
            let epoch = u32::from_le_bytes(buf[at..at + 4].try_into().unwrap());
            let start = u64::from_le_bytes(buf[at + 4..at + 12].try_into().unwrap());
            if let Some(&(prev_epoch, prev_start)) = entries.last() {
                if epoch < prev_epoch || start < prev_start {
                    return None;
                }
                // v0.6.0-beta wrote an epoch twice when its records went on
                // under a replaced claim (`with_record`). Refusing the file
                // would keep the partition closed after an upgrade.
                if epoch == prev_epoch {
                    continue;
                }
            }
            entries.push((epoch, start));
        }
        Some(Self { entries })
    }
}

/// Writes `table` to `dir`'s `partition.epochs` atomically.
pub fn write_epochs(dir: &Path, table: &EpochTable) -> Result<()> {
    replace_file(dir, &tmp_path(dir), &epochs_path(dir), &table.encode())
}

/// Reads `dir`'s `partition.epochs`: an empty table when there is no such
/// file, an error when there is one that cannot be read or decoded (see the
/// module doc).
pub fn read_epochs(dir: &Path) -> Result<EpochTable> {
    let path = epochs_path(dir);
    match std::fs::read(&path) {
        Ok(bytes) => EpochTable::decode(&bytes).ok_or(BusError::SidecarDamaged {
            path,
            lost: "under which leaders its messages were written",
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(EpochTable::default()),
        Err(e) => Err(BusError::io(path, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(entries: &[(u32, u64)]) -> EpochTable {
        EpochTable {
            entries: entries.to_vec(),
        }
    }

    #[test]
    fn a_record_of_an_older_epoch_after_a_newer_one_is_refused() {
        let t = table(&[(3, 0)]);
        assert_eq!(t.with_record(3, 5).unwrap(), None);
        assert_eq!(t.with_record(4, 5).unwrap(), Some(table(&[(3, 0), (4, 5)])));
        assert!(matches!(
            t.with_record(2, 5),
            Err(BusError::RecordEpochRegression {
                last: 3,
                got: 2,
                offset: 5
            })
        ));
    }

    /// A node led term 4 without writing, and the leader of term 5 feeds it
    /// the records of term 3 it still lacked: one span of term 3, readable
    /// after a restart.
    #[test]
    fn records_that_go_on_under_a_replaced_claim_stay_one_span() {
        let claimed = table(&[(3, 2)]).with_claim(4, 6).unwrap();
        let fed = claimed.with_record(3, 6).unwrap().unwrap();
        assert_eq!(fed, table(&[(3, 2)]));
        assert_eq!(fed.span_of(3, 8), Some((2, 8)));
        assert_eq!(EpochTable::decode(&fed.encode()), Some(fed));
    }

    #[test]
    fn the_records_from_an_offset_on_begin_with_the_one_below_it() {
        let t = table(&[(2, 3), (5, 6), (7, 9)]);
        assert_eq!(t.records_from(6, 12), [(2, 3), (5, 6), (7, 9)]);
        assert_eq!(t.records_from(7, 12), [(5, 6), (7, 9)]);
        assert_eq!(t.records_from(12, 12), [(7, 9)]);
        assert_eq!(t.records_from(2, 12), t.entries(), "epoch 0 has no entry");
        assert_eq!(t.records_from(9, 9), [(5, 6)], "a claim holds no record");
        assert_eq!(table(&[]).records_from(0, 0), []);
    }

    #[test]
    fn a_file_that_names_an_epoch_twice_reads_as_one_span() {
        let written = table(&[(3, 2), (3, 6), (4, 8)]).encode();
        assert_eq!(EpochTable::decode(&written), Some(table(&[(3, 2), (4, 8)])));
        assert_eq!(EpochTable::decode(&table(&[(3, 2), (2, 6)]).encode()), None);
    }
}
