// ===== File: meta.rs - partition.meta (M2, PLAN-M2 §1a): persisted hw/leader_epoch =====
//
// One small fixed-size sidecar file per partition directory, recording the
// two bits of replication state that must survive a restart:
// `high_watermark` (PLAN-M2 §0 K-M2-1: "hw jest monotoniczny i trwały per
// partycja" - a promoted leader's hw must never regress, which only holds
// across a crash if it was actually persisted, not just held in memory) and
// `leader_epoch` (so a former leader that rejoins after a restart cannot
// resume writing with a stale epoch - `Partition::set_leader_epoch`'s
// monotonic check is only as good as what a restart remembers). `leo_hint`
// is recorded for diagnostics only: `Partition::open`'s crash recovery
// always re-derives the real `log_end_offset` from the segment scan, the
// only source of truth for it - this field is never read back into that
// computation.
//
// Format (little-endian): the fixed 30-byte v1 record
// `[u32 magic][u16 ver=1][u64 hw][u32 leader_epoch][u64 leo_hint][u32 crc32c]`,
// byte-identical to what every earlier build writes and reads, followed by
// an extension `[u64 committed_offset][u32 crc32c]` (42 bytes) and a second
// one, `[u8 set_change_stored][u32 crc32c]` (47 bytes in all). Each CRC covers
// every byte before it. An older build reads the part it knows and ignores the
// rest, so a downgrade still finds its `hw` and `leader_epoch` (reading
// "missing" instead would expose every uncommitted record and disable epoch
// fencing); a newer build reading a shorter file gets `committed_offset: None`
// and `set_change_stored: false`.
//
// Written atomically: a temp file is written and fsynced, then renamed over
// the real path (POSIX rename is
// atomic within one filesystem), then the containing directory is fsynced
// so the rename itself survives a crash - the same discipline
// `segment::fsync_dir` uses for segment/roll durability (duplicated here
// rather than imported since that helper is private to `segment`).
//
// All writes to this file go through the partition's single writer thread
// (`partition::WriterCommand::PersistMeta`, plus direct calls from `roll()`
// and the writer's own shutdown/periodic paths) - never from an arbitrary
// caller thread - so two writers can never race the same tmp path.
//
// M1 compatibility (PLAN-M2 §4.1 A2): a partition directory written before
// this file existed has no `partition.meta` at all. `read_meta` treats a
// missing file as `None`, and `Partition::open` maps `None` to `hw = leo`
// - the only fallback that keeps every M1 partition's data visible after
// an upgrade instead of hiding it all behind a `hw` frozen at 0.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::disk;
use crate::error::{BusError, Result};

const MAGIC: u32 = 0x5442_4d31; // ASCII-ish "TBM1" - TentaBus partition Meta v1
const VERSION: u16 = 1;
const V1_LEN: usize = 4 + 2 + 8 + 4 + 8 + 4; // 30 bytes
const WITH_COMMITTED_LEN: usize = V1_LEN + 8 + 4; // 42 bytes
const ENCODED_LEN: usize = WITH_COMMITTED_LEN + 1 + 4; // 47 bytes

pub fn meta_path(dir: &Path) -> PathBuf {
    dir.join("partition.meta")
}

fn tmp_path(dir: &Path) -> PathBuf {
    dir.join("partition.meta.tmp")
}

/// The persisted contents of `partition.meta`. See this module's doc for
/// the wire format and every field's meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionMeta {
    pub high_watermark: u64,
    pub leader_epoch: u32,
    pub leo_hint: u64,
    /// `Partition::committed_offset`; `None` when the file predates it.
    pub committed_offset: Option<u64>,
    /// A `set-change` file was written here once. It is never removed, so when
    /// it is missing the agreement it held is lost, not absent
    /// (`read_set_change`).
    pub set_change_stored: bool,
}

impl PartitionMeta {
    fn encode(&self) -> [u8; ENCODED_LEN] {
        let mut buf = [0u8; ENCODED_LEN];
        buf[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        buf[4..6].copy_from_slice(&VERSION.to_le_bytes());
        buf[6..14].copy_from_slice(&self.high_watermark.to_le_bytes());
        buf[14..18].copy_from_slice(&self.leader_epoch.to_le_bytes());
        buf[18..26].copy_from_slice(&self.leo_hint.to_le_bytes());
        let crc = crc32c::crc32c(&buf[..26]);
        buf[26..30].copy_from_slice(&crc.to_le_bytes());
        buf[30..38].copy_from_slice(&self.committed_offset.unwrap_or(0).to_le_bytes());
        let crc = crc32c::crc32c(&buf[..38]);
        buf[38..42].copy_from_slice(&crc.to_le_bytes());
        buf[42] = u8::from(self.set_change_stored);
        let crc = crc32c::crc32c(&buf[..43]);
        buf[43..47].copy_from_slice(&crc.to_le_bytes());
        buf
    }

    /// Decodes `buf`, returning `None` for anything that is not a
    /// well-formed, checksum-valid v1 record: too short, wrong magic/
    /// version, or a CRC mismatch (torn write, disk corruption). The
    /// caller (`read_meta`) logs a warning in that case and falls back
    /// exactly as if the file did not exist at all.
    fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < V1_LEN {
            return None;
        }
        // `buf` up to `len`, when its last four bytes are the CRC of the rest.
        let whole = |len: usize| {
            buf.get(..len).filter(|part| {
                let (bytes, crc) = part.split_at(len - 4);
                crc32c::crc32c(bytes).to_le_bytes() == crc
            })
        };
        let committed_offset = whole(WITH_COMMITTED_LEN)
            .map(|part| u64::from_le_bytes(part[30..38].try_into().unwrap()));
        let set_change_stored = whole(ENCODED_LEN).is_some_and(|part| part[42] != 0);
        let buf = &buf[..V1_LEN];
        let magic = u32::from_le_bytes(buf[0..4].try_into().unwrap());
        if magic != MAGIC {
            return None;
        }
        let ver = u16::from_le_bytes(buf[4..6].try_into().unwrap());
        if ver != VERSION {
            return None;
        }
        let crc = u32::from_le_bytes(buf[26..30].try_into().unwrap());
        if crc32c::crc32c(&buf[..26]) != crc {
            return None;
        }
        Some(PartitionMeta {
            high_watermark: u64::from_le_bytes(buf[6..14].try_into().unwrap()),
            leader_epoch: u32::from_le_bytes(buf[14..18].try_into().unwrap()),
            leo_hint: u64::from_le_bytes(buf[18..26].try_into().unwrap()),
            committed_offset,
            set_change_stored,
        })
    }
}

/// Writes `meta` to `dir`'s `partition.meta`, atomically (tmp file, fsync,
/// rename, directory fsync). Overwrites whatever was there before.
pub fn write_meta(dir: &Path, meta: &PartitionMeta) -> Result<()> {
    replace_file(dir, &tmp_path(dir), &meta_path(dir), &meta.encode())
}

/// Replaces `final_path` in `dir` with `bytes`, durable once this returns: a
/// crash leaves either the old content or the new, never a mix.
pub(crate) fn replace_file(dir: &Path, tmp: &Path, final_path: &Path, bytes: &[u8]) -> Result<()> {
    disk::step(final_path).map_err(|e| BusError::io(final_path, e))?;
    {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(tmp)
            .map_err(|e| BusError::io(tmp, e))?;
        f.write_all(bytes).map_err(|e| BusError::io(tmp, e))?;
        disk::sync(tmp, || f.sync_all()).map_err(|e| BusError::io(tmp, e))?;
    }
    std::fs::rename(tmp, final_path).map_err(|e| BusError::io(final_path, e))?;
    // fsync the directory so the rename itself (the new/replaced directory
    // entry) is durable - `segment::fsync_dir`'s exact reasoning, applied
    // here to this sidecar file's rename instead of a segment roll.
    disk::sync(dir, || std::fs::File::open(dir)?.sync_all()).map_err(|e| BusError::io(dir, e))
}

/// The replica-set change this copy agreed to
/// (`Partition::store_set_change`): `[u32 crc32c][payload]`, the payload
/// opaque to the engine.
pub fn set_change_path(dir: &Path) -> PathBuf {
    dir.join("set-change")
}

/// Writes `payload` as `dir`'s `set-change`, with the same discipline as
/// `write_meta`.
pub(crate) fn write_set_change(dir: &Path, payload: &[u8]) -> Result<()> {
    let mut bytes = crc32c::crc32c(payload).to_le_bytes().to_vec();
    bytes.extend_from_slice(payload);
    replace_file(
        dir,
        &dir.join("set-change.tmp"),
        &set_change_path(dir),
        &bytes,
    )
}

/// Reads what `write_set_change` stored in `dir`; `None` when this copy never
/// agreed to a change. Unlike `read_meta` a file that is there and cannot be
/// read is an error, never "missing": what it records is a promise, and a
/// copy that forgets one may vote or lead where it must not. So is a file that
/// is gone although `partition.meta` says there was one.
pub fn read_set_change(dir: &Path) -> Result<Option<Vec<u8>>> {
    let path = set_change_path(dir);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && !read_meta(dir).is_some_and(|meta| meta.set_change_stored) =>
        {
            return Ok(None)
        }
        Err(e) => return Err(BusError::io(&path, e)),
    };
    let damaged = || {
        BusError::io(
            &path,
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the checksum does not match",
            ),
        )
    };
    let (crc, payload) = bytes.split_at_checked(4).ok_or_else(damaged)?;
    if crc != crc32c::crc32c(payload).to_le_bytes() {
        return Err(damaged());
    }
    Ok(Some(payload.to_vec()))
}

/// Reads `dir`'s `partition.meta`. Returns `None` for a missing file (the
/// expected, silent M1-compatibility case - see this module's doc) as well
/// as for a short/corrupt one (logged via `tracing::warn!` so an operator
/// can notice repeated corruption, but still treated as "start from leo"
/// rather than a hard error - a partition must stay openable even if its
/// metadata sidecar is damaged).
pub fn read_meta(dir: &Path) -> Option<PartitionMeta> {
    let path = meta_path(dir);
    match std::fs::read(&path) {
        Ok(bytes) => match PartitionMeta::decode(&bytes) {
            Some(m) => Some(m),
            None => {
                tracing::warn!(
                    path = %path.display(),
                    len = bytes.len(),
                    "partition.meta is short or corrupt (bad magic/version/crc); \
                     falling back to hw = leo as if the file did not exist"
                );
                None
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "failed to read partition.meta; falling back to hw = leo as if the file did not exist"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 30-byte record exactly as every earlier build writes it.
    fn v1_bytes(hw: u64, leader_epoch: u32, leo_hint: u64) -> [u8; V1_LEN] {
        let mut buf = [0u8; V1_LEN];
        buf[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        buf[4..6].copy_from_slice(&1u16.to_le_bytes());
        buf[6..14].copy_from_slice(&hw.to_le_bytes());
        buf[14..18].copy_from_slice(&leader_epoch.to_le_bytes());
        buf[18..26].copy_from_slice(&leo_hint.to_le_bytes());
        let crc = crc32c::crc32c(&buf[..26]);
        buf[26..30].copy_from_slice(&crc.to_le_bytes());
        buf
    }

    /// The decoder of every build before the extension, verbatim in what it
    /// checks: at least 30 bytes, magic, version 1, CRC over bytes 0..26.
    fn decode_like_an_older_build(buf: &[u8]) -> Option<(u64, u32, u64)> {
        if buf.len() < V1_LEN {
            return None;
        }
        let buf = &buf[..V1_LEN];
        if u32::from_le_bytes(buf[0..4].try_into().unwrap()) != MAGIC
            || u16::from_le_bytes(buf[4..6].try_into().unwrap()) != 1
            || crc32c::crc32c(&buf[..26]) != u32::from_le_bytes(buf[26..30].try_into().unwrap())
        {
            return None;
        }
        Some((
            u64::from_le_bytes(buf[6..14].try_into().unwrap()),
            u32::from_le_bytes(buf[14..18].try_into().unwrap()),
            u64::from_le_bytes(buf[18..26].try_into().unwrap()),
        ))
    }

    /// A downgraded binary must still read what this build wrote: reading it
    /// as "missing" would open with `hw = leo` (every uncommitted record
    /// visible) and `leader_epoch = 0` (no fencing).
    #[test]
    fn an_older_build_reads_the_extended_file_as_its_own_record() {
        let meta = PartitionMeta {
            high_watermark: 42,
            leader_epoch: 7,
            leo_hint: 100,
            committed_offset: Some(40),
            set_change_stored: true,
        };
        assert_eq!(
            decode_like_an_older_build(&meta.encode()),
            Some((42, 7, 100))
        );
        assert_eq!(&meta.encode()[..V1_LEN], &v1_bytes(42, 7, 100)[..]);
    }

    #[test]
    fn a_stored_set_change_reads_back_and_a_damaged_one_is_an_error() {
        let dir = crate::test_support::temp_dir("set-change");
        assert_eq!(read_set_change(&dir).unwrap(), None);
        write_set_change(&dir, b"first").unwrap();
        write_set_change(&dir, b"second").unwrap();
        assert_eq!(
            read_set_change(&dir).unwrap().as_deref(),
            Some(&b"second"[..])
        );

        let path = set_change_path(&dir);
        let mut bytes = std::fs::read(&path).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(read_set_change(&dir).is_err());
        std::fs::write(&path, b"ab").unwrap();
        assert!(read_set_change(&dir).is_err());
    }
}
