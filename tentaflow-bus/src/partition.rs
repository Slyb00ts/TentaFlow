// ===== File: partition.rs - single-writer partition, monotonic offsets, readers =====
//
// PLAN.md §5.3.4/§2.2: exactly one writer per partition, fed by a bounded
// `std::sync::mpsc::sync_channel`; a full channel returns `Throttled`
// instead of growing a buffer. Producers only ever `try_send`, and the
// writer thread waits with `recv`/`recv_timeout` - the timeout is what
// drives `Durability::FsyncInterval`'s fsync (see `writer_loop`). None of
// that needs a Tokio `Runtime`, so this whole module - including the
// dedicated writer thread - stays synchronous by default;
// `append_batch_async` is the async twin for callers already running on a
// Tokio worker thread, where `append_batch`'s `resp_rx.blocking_recv()`
// would panic.
//
// Offset assignment is the writer's job, not the producer's: a batch built
// with `BatchBuilder` carries a placeholder `base_offset`, and the writer
// patches that one 8-byte header field in place before the append. This is
// safe *because* the batch CRC only covers the body (PLAN §2.3: "crc32c nad
// body"), never the header - patching the header cannot invalidate it.
//
// Group commit: the writer thread drains the channel up to a small
// job/byte budget before performing any I/O, does one positional write per
// job, then exactly one fsync covering the whole group, then acks every job
// in the group. Per-producer durability is unchanged - under the per-batch
// policies a producer's `oneshot` only resolves once the fsync covering
// *its* batch has completed - but N batches now share one fsync instead of
// paying for N, which is what keeps a single-fsync-per-append cost from
// becoming the throughput ceiling under concurrent producers.
// `Durability::FsyncInterval` never fsyncs inside a group at all: its
// producers are acked before the fsync by definition (the `standard`
// class's bounded loss window), so the fsync runs from the writer's own
// timer instead - see `writer_loop`.
//
// A group's fsync only ever covers the *currently active* segment, so a
// failure that follows a roll partway through the same group needs two
// different responses depending on which side of the roll a job landed:
// the segment that got rolled *away* was already fsynced and truncated by
// `roll()` itself, so its bytes are durable regardless of what happens
// next, while the new active segment's bytes are not and get rolled back.
// The asymmetry that remains even after that rollback is offsets, not
// bytes: publishing `log_end_offset` for the durable, rolled-away jobs
// would be safe on its own, but partially publishing one group (some jobs
// visible, some not) is not something the rest of this module is written
// to do correctly, and *not* publishing them leaves the next append free to
// reuse their offset for different bytes on the next segment. Rather than
// solve partial-group publishing, `process_group` poisons the partition
// (`BusError::PartitionPoisoned`, see `append_batch`'s doc) whenever this
// straddling case is detected: every following append is refused until the
// directory is reopened, and `Partition::open`'s crash recovery - which
// only re-validates the tail of the *last* segment and trusts every sealed
// segment's own already-written `.oidx`/`.tidx` - naturally resumes from
// the last group that finished publishing, forgetting the unpublished
// batch rather than risking two batches sharing one offset.
//
// M2 (PLAN-M2 §1a) turns the single writer channel into a small command
// set, `WriterCommand`: `Append`/`AppendReplicated` (grouped and
// group-committed exactly as before, via the internal `AppendJob`/
// `AppendKind`), plus `Truncate` and `PersistMeta`. Routing every one of
// these through the same channel is not an implementation convenience -
// it is *the* mechanism that keeps `truncate_to_offset` from racing group
// commit (PLAN-M2 §4.2 M2-R3): a `Truncate` command can only ever be
// processed strictly before or strictly after any given `Append`, never
// concurrently with one, because both pass through this module's one
// writer thread. `high_watermark` similarly grows a role-gated tracking
// mode (`HwTracking`): `FollowLeo` (the default, M1's `hw == leo` behavior
// unchanged) auto-advances `high_watermark` on every successful append the
// way `process_group` always did; `Manual` (switched on by a
// `ReplicationCoordinator` once this partition has a real leader/follower
// role, wave 1 agents RL/RF) stops that auto-advance so `high_watermark`
// only ever moves via an explicit `set_high_watermark` call driven by ISR
// acknowledgement. `partition.meta` (`meta.rs`) persists `high_watermark`/
// `leader_epoch` so both survive a restart - see `Partition::open`'s doc
// for the exact fallback when the file does not exist (M1 partitions).

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
// `std_mpsc` carries `WriterCommand`s to the writer thread and the *reply*
// for `Truncate`/`PersistMeta`: std's channels have no Tokio awareness, so
// blocking on them never trips tokio's "cannot block from within a
// runtime" panic (see `send_and_wait_via_writer_thread`'s doc), and the
// command channel's `recv_timeout` is the writer's fsync timer. Append
// replies are tokio `oneshot`s so `append_batch_async` can await them.
use std::sync::mpsc as std_mpsc;
use tokio::sync::oneshot;

use crate::batch::{BatchHeader, BatchView, RecordView, BATCH_HEADER_LEN};
use crate::disk;
use crate::epochs::{read_epochs, write_epochs, EpochTable};
use crate::error::{BusError, Result};
use crate::index::{
    floor_offset, floor_time, write_offset_index, OffsetEntry, OffsetIndex, SharedEntries,
    TimeEntry, TimeIndex,
};
use crate::segment::{
    self, InstallFailure, RecoveredBatch, RecoveryReport, RollPolicy, SavedCutFile, Segment,
};

/// Largest single `pread` a fetch will attempt before falling back to an
/// exact-size read for an oversized batch: sized to PLAN §5.3.1's default
/// `batch_max_bytes` (1 MiB) so the overwhelming
/// majority of batches are satisfied by exactly one syscall instead of the
/// previous header-then-body double read.
const READAHEAD_BYTES: usize = 1024 * 1024;

/// Group-commit batching limits: the writer drains up to this many queued
/// jobs, or this many bytes, whichever comes first, before doing any I/O
/// for the group.
const GROUP_COMMIT_MAX_JOBS: usize = 64;
const GROUP_COMMIT_MAX_BYTES: usize = 8 * 1024 * 1024;

/// The writer's own opportunistic `partition.meta` persistence cadence
/// (PLAN-M2 §1a: "co `hw_persist_interval` (500 ms, kadencja heartbeatu)").
/// Applied only when `high_watermark` has actually changed since the last
/// persist and only right after the writer thread has done other work -
/// see `writer_loop`'s doc on why an idle writer needs no separate timer.
const META_PERSIST_INTERVAL: Duration = Duration::from_millis(500);

/// Durability policy applied after each batch append (PLAN §5.3.5).
#[derive(Debug, Clone, Copy)]
pub enum Durability {
    /// No explicit fsync; rely on the OS to flush eventually.
    Os,
    /// fsync (`fdatasync`-equivalent) after every group - the default in
    /// Prod. On Apple platforms this pushes data to the drive's cache, not
    /// necessarily the platter/NAND itself.
    FsyncBatch,
    /// Like `FsyncBatch`, but on macOS/iOS uses `fcntl(F_FULLFSYNC)` to
    /// force the drive to flush its own write cache - the stronger
    /// durability barrier PLAN §5.3.6 calls out, falling back to the same
    /// behavior as `FsyncBatch` on every other platform.
    FsyncBatchFull,
    /// fsync from the writer's own timer, never inside an append: every
    /// write is fsynced at most this long after it landed (plus the fsync
    /// itself and, if the writer is mid-group at the deadline, that group),
    /// including the last writes before the partition goes quiet. Producers
    /// are acked before that fsync - PLAN §5.3.5's `standard` class loss
    /// window. A failed timer fsync poisons the partition
    /// (`BusError::PartitionPoisoned`): the writes it covered were already
    /// acknowledged and cannot be rolled back.
    FsyncInterval(Duration),
}

/// How `Partition::high_watermark` is advanced (M2, PLAN-M2 §1a). Every
/// partition starts in `FollowLeo` (`Partition::open`'s doc), which is
/// exactly M1's `hw == leo` behavior: nothing else needs to change for a
/// partition nobody ever hands to a `ReplicationCoordinator` (RF=1).
///
/// Invariant that holds under *either* mode: `high_watermark` never
/// decreases and never exceeds `log_end_offset` - `set_high_watermark`
/// enforces both unconditionally, regardless of tracking mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwTracking {
    /// The writer thread advances `high_watermark` to `log_end_offset` on
    /// every successful append (`process_group`'s original, M1 behavior).
    FollowLeo,
    /// The writer thread never advances `high_watermark` on its own;
    /// only an explicit `Partition::set_high_watermark` call does. Set by
    /// a `ReplicationCoordinator` once this partition has a real leader or
    /// follower role - a leader drives it from ISR acknowledgement, a
    /// follower drives it from the leader's `hw` field on incoming
    /// frames. `Partition::append_replicated` never advances
    /// `high_watermark` either way (see its own doc) - a follower's own
    /// append landing is not by itself evidence of quorum.
    Manual,
}

#[derive(Debug, Clone, Copy)]
pub struct AppendResult {
    pub base_offset: u64,
    pub segment_base_offset: u64,
    pub file_pos: u64,
}

/// One batch's exact on-disk bytes (header + body, verbatim - the same
/// buffer `PartitionReader::fetch_raw_from_offset` read off the segment
/// file with zero re-encoding), plus the header fields a replication
/// feeder needs without decoding `bytes` itself. `next_offset` is what
/// `Partition::append_replicated`'s `expected_base_offset` argument (or,
/// on the wire, `ReplBatchHeader::base_offset`, PLAN-M2 §1b) must equal
/// for the *following* batch - i.e. this batch's own
/// `BatchHeader::next_offset()`. `record_count` is the records the batch
/// holds, fewer than the offsets it spans in a compacted batch.
#[derive(Debug, Clone)]
pub struct RawBatch {
    pub base_offset: u64,
    pub record_count: u32,
    pub next_offset: u64,
    pub bytes: Bytes,
}

/// One sealed (rolled, immutable) segment's retention-relevant facts,
/// returned by `Partition::sealed_segments` (M1 retention.rs, PLAN §2.5).
/// Age is deliberately NOT tracked here - the caller derives it from
/// `log_path`'s filesystem mtime, since a rolled segment is never appended
/// to again and a rewrite (`Partition::rewrite_sealed_segment`) keeps the
/// mtime, so it is exactly the time its last batch landed.
#[derive(Debug, Clone)]
pub struct SealedSegmentInfo {
    pub base_offset: u64,
    pub len: u64,
    pub log_path: PathBuf,
}

/// What one `Partition::rewrite_sealed_segment` call removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewriteOutcome {
    /// Records the filter rejected, now gone from the segment.
    pub removed_records: u64,
    /// The segment's log size in bytes before the rewrite.
    pub len_before: u64,
    /// The segment's log size in bytes after it (`len_before` when nothing
    /// was removed and nothing was written).
    pub len_after: u64,
}

/// One command on the writer thread's channel (M2, PLAN-M2 §1a). `Append`
/// and `AppendReplicated` are grouped and group-committed together (see
/// `drain_append_group`); `Truncate` and `PersistMeta` are each handled on
/// their own, never batched with anything else, but still strictly
/// serialized against every append by virtue of sharing this one channel.
enum WriterCommand {
    Append {
        batch: Bytes,
        epoch: Option<u32>,
        on_assigned: Option<AssignedHook>,
        resp: oneshot::Sender<Result<AppendResult>>,
    },
    /// Follower-side append (`Partition::append_replicated`): `batch` is
    /// written to disk exactly as received, with no `patch_base_offset`
    /// call - see `append_one`'s `AppendKind::Replicated` handling for the
    /// `header.base_offset`/`leader_epoch` checks this relies on instead.
    AppendReplicated {
        batch: Bytes,
        leader_epoch: u32,
        record_epoch: u32,
        resp: oneshot::Sender<Result<AppendResult>>,
    },
    /// `resp` is a plain `std::sync::mpsc::SyncSender`, not tokio's
    /// `oneshot::Sender` - `Truncate`/`PersistMeta` have no async twin in
    /// the frozen contract, so their callers (`Partition::
    /// truncate_to_offset`/`flush_meta`, and `set_leader_epoch` through
    /// the latter) may be running on a Tokio task with no way to `.await`
    /// a reply; tokio's own blocking primitives panic in that situation,
    /// a plain std channel does not. See
    /// `send_and_wait_via_writer_thread`'s doc.
    Truncate {
        to_offset: u64,
        /// The epoch of the leader whose log the cut follows: lowers
        /// `high_watermark` to the post-truncate `log_end_offset` instead of
        /// refusing when the truncation point sits below it.
        ///
        /// Set ONLY by `Partition::truncate_to_offset_for_leader_authority`.
        /// Every other caller sends `None` and keeps the refusal semantics.
        authority: Option<u32>,
        resp: std_mpsc::SyncSender<Result<u64>>,
    },
    PersistMeta {
        resp: std_mpsc::SyncSender<Result<()>>,
    },
    /// Changes that must be ordered against every append: they run on the
    /// writer thread between two appends, never during one.
    Fence {
        op: FenceOp,
        resp: std_mpsc::SyncSender<Result<()>>,
    },
}

/// See `WriterCommand::Fence`.
enum FenceOp {
    /// `Partition::set_leader_epoch`.
    RaiseEpoch(u32),
    /// `Partition::confirm_epoch`.
    ClaimEpoch { epoch: u32, at: u64 },
    /// `Partition::close_leader_writes`.
    CloseLeaderWrites,
}

/// What kind of append `append_one` is performing - the one place the
/// "patch the placeholder header" (`Append`) and "write the bytes as
/// received" (`Replicated`, zero-copy) paths diverge.
/// Runs on the writer thread with the base offset a batch was given, once
/// the batch is written and its group is durable, just before the log end
/// moves past it, so before any reader or feeder of the log can see it. A
/// batch that fails never runs it. It must be quick and must not block.
pub type AssignedHook = Box<dyn FnOnce(u64) + Send>;

enum AppendKind {
    /// A local append. `epoch` is the term a replication coordinator
    /// admitted it under (`Partition::append_batch_as_leader`); `None` for a
    /// partition no coordinator drives.
    Fresh {
        batch: Bytes,
        epoch: Option<u32>,
        on_assigned: Option<AssignedHook>,
    },
    /// `leader_epoch` fences (the sender must not be an older leader than
    /// the one this partition accepted); `record_epoch` is the epoch the
    /// batch was first written in, which the epoch table records.
    Replicated {
        batch: Bytes,
        leader_epoch: u32,
        record_epoch: u32,
    },
}

/// One `Append`/`AppendReplicated` command, converted out of
/// `WriterCommand` at the point it is drained into a group - everything
/// `process_group`/`append_one` need, independent of which of the two wire
/// commands it started life as.
struct AppendJob {
    kind: AppendKind,
    resp: oneshot::Sender<Result<AppendResult>>,
}

/// Read-side view of one segment, shared between the writer thread (which
/// updates `len` and appends to the index `Arc`s) and every `PartitionReader`
/// (which only ever reads them). No data is duplicated between the writer's
/// own `OffsetIndex`/`TimeIndex` and this descriptor - both hold clones of
/// the same `Arc<RwLock<Vec<_>>>`. Held behind `Arc` so a reader can
/// snapshot the segment list with a cheap refcount-bump clone instead of
/// holding `PartitionState::segments`'s lock across file I/O.
struct SegmentDescriptor {
    base_offset: u64,
    log_path: PathBuf,
    len: Arc<AtomicU64>,
    offset_entries: SharedEntries<OffsetEntry>,
    time_entries: SharedEntries<TimeEntry>,
    /// Lazily-opened, cached read-only file descriptor, shared across every
    /// `PartitionReader` (they all share the same underlying
    /// `PartitionState`/segment list). Opened once per segment for the
    /// partition's lifetime instead of once per `fetch_from_offset` call
    /// per segment. The writer thread never touches this -
    /// it holds its own `Segment` with its own fd - so "readers never
    /// touch the writer" still holds; this is readers sharing a fd among
    /// themselves.
    reader_fd: Mutex<Option<Arc<File>>>,
}

impl SegmentDescriptor {
    fn reader_file(&self) -> Result<Arc<File>> {
        let mut guard = self.reader_fd.lock();
        if let Some(f) = guard.as_ref() {
            return Ok(Arc::clone(f));
        }
        let file = File::open(&self.log_path).map_err(|e| BusError::io(&self.log_path, e))?;
        let file = Arc::new(file);
        *guard = Some(Arc::clone(&file));
        Ok(file)
    }
}

struct PartitionState {
    segments: RwLock<Vec<Arc<SegmentDescriptor>>>,
    log_end_offset: AtomicU64,
    /// M2 (PLAN-M2 §1a): the offset up to which records are visible to
    /// consumers (`PartitionReader::fetch_from_offset` bounds on this, not
    /// on `log_end_offset`). Backed by its own atomic instead of aliasing
    /// `log_end_offset` so a leader can gate visibility on ISR
    /// acknowledgement (wave 1, agent RL) rather than on the local fsync
    /// alone. The writer thread (`process_group`) advances it to
    /// `log_end_offset` on every successful append by default - the same
    /// "everything durable is immediately visible" behavior M0/M1 had -
    /// so a partition nobody calls `set_high_watermark` on (RF=1, no
    /// `ReplicationCoordinator`) stays bit-for-bit identical to M1.
    high_watermark: AtomicU64,
    /// M2 (PLAN-M2 §1a): `false` (`HwTracking::FollowLeo`) until a
    /// `ReplicationCoordinator` calls `Partition::set_hw_tracking(Manual)`.
    /// `process_group`'s publish step only auto-advances `high_watermark`
    /// to `log_end_offset` while this is `false` - see `HwTracking`'s doc.
    hw_manual: AtomicBool,
    /// M2 (PLAN-M2 §1a): the epoch of the leader this partition currently
    /// recognizes. `0` until a `ReplicationCoordinator` calls
    /// `set_leader_epoch`. Persisted to `partition.meta` - see
    /// `Partition::flush_meta`/`meta.rs`.
    leader_epoch: AtomicU32,
    /// The epoch every record was first written in (`epochs.rs`): a local
    /// append takes `leader_epoch`, a replicated one the epoch the leader
    /// says the record was written in - never the term of a leader that
    /// merely accepted or re-fed it. Only the writer thread changes it; an
    /// entry is on disk before its first record is, and goes only after its
    /// records have (`epochs.rs`). During a group it may hold entries past
    /// `log_end_offset`, and it is trimmed together with a lowered
    /// `log_end_offset` under the write lock: read both under the read lock
    /// (`Partition::log_end`).
    epochs: RwLock<EpochTable>,
    /// The in-memory epoch table is ahead of `partition.epochs` on disk: a
    /// trim could not be written, so the file holds an entry for records that
    /// are gone. Rewritten, and cleared, by the next
    /// append or meta flush that can write it (`rewrite_epochs_if_dirty`).
    epochs_dirty: AtomicBool,
    /// Like `epochs_dirty`, for `partition.meta`: a write failed after the
    /// state it records (a raised `leader_epoch`, above all) was already in
    /// memory. Every command retries it before acting (`persist_meta_now`
    /// sets and clears it).
    meta_dirty: AtomicBool,
    /// `PartitionMeta::set_change_stored`.
    set_change_stored: AtomicBool,
    /// How many serving leader handles of this partition have leader writes
    /// open: a handle opens them when the replication manager installs it as
    /// the serving one (`Partition::open_leader_writes`; a spare is never
    /// installed and never opens) and closes them once when stopped
    /// (`Partition::close_leader_writes`, on the writer thread, so no write
    /// it admitted lands after the close returns). `append_batch_as_leader`
    /// lands only while one is open - the epoch number alone cannot tell two
    /// leaders of one epoch apart. A count, not a flag: a promotion
    /// switch-over opens the new handle before it stops the old one, and
    /// that stop must not close the new handle's writes.
    leader_writes: AtomicU64,
    /// The offset below which every record is known to be on a majority
    /// of the replica set: the leader computes it from its followers'
    /// acknowledged offsets whatever the topic's `acks` level, and ships it
    /// to followers with every batch and heartbeat. Unlike
    /// `high_watermark` (the consumer-visibility bound, which `acks=leader`
    /// lets run ahead of any majority) it is the bound a replica may be cut
    /// back to without losing an acknowledged write, and the one bound a
    /// leader-authority truncate refuses to go below. Monotonic within a
    /// lineage, never above `log_end_offset`.
    committed_offset: AtomicU64,
    /// M2 (PLAN-M2 §1a): wakes replication feeders (`subscribe_leo`)
    /// without polling. Published alongside `log_end_offset` in
    /// `process_group`, right after the atomic itself so a receiver that
    /// observes a change is guaranteed the corresponding bytes are already
    /// visible to readers gated on `log_end_offset`/`high_watermark`.
    leo_watch_tx: tokio::sync::watch::Sender<u64>,
    /// Set once by the writer thread after an unrecoverable panic (caught by
    /// the `catch_unwind` defense in `writer_loop`) and checked by
    /// `append_batch`/`append_batch_async` before ever touching the
    /// channel, so a caller
    /// gets a specific `WriterPoisoned` instead of the generic
    /// `WriterClosed` a dropped channel would otherwise report.
    poisoned: AtomicBool,
    /// Set once when this handle's view may no longer match the disk (see
    /// `BusError::PartitionPoisoned`): a group-commit fsync failure that
    /// straddled a segment roll, a failed batch that could not be taken back
    /// (`take_back`), a truncate that failed partway, or a rewrite commit of
    /// unknown durability. Checked by every operation
    /// that reads or advances committed state, alongside `poisoned` - kept
    /// as a separate flag because the cause (and the caller-facing error) is
    /// different: the writer thread here is not panicking, it is refusing
    /// to act on a state it cannot vouch for.
    fsync_poisoned: AtomicBool,
    /// Completed fsyncs of the active segment by the writer - per group
    /// under the per-batch policies, per timer tick under `FsyncInterval`.
    /// Observability only (`Partition::fsync_count`).
    fsync_count: AtomicU64,
    /// Completed truncations that actually discarded records
    /// (`Partition::truncation_count`).
    truncations: AtomicU64,
    /// Test-only fault injection: the next group's batch fsync reports
    /// failure, so every job of that group comes back `FsyncFailed`.
    #[cfg(test)]
    fail_next_group_fsync: AtomicBool,
    /// Set once by `Partition::detach` (the owning topic/organization was
    /// deleted) or `Partition::close`, with `directory` held for itself. Every
    /// read/write operation checks this before touching `segments`, which is
    /// empty from then on.
    detached: AtomicBool,
    /// Held (shared) by whatever writes into the partition directory, for as
    /// long as it does (`PartitionState::directory`). `detach` takes it for
    /// itself, so it waits for a write that is half way, and none follows: every
    /// file there is written by name, and after the topic is made again the
    /// names are those of its new partition.
    ///
    /// Never held while waiting for the writer thread, which needs it too. Taken
    /// before `segments`, after `incarnation_lock` and `rewrite_lock`.
    directory: RwLock<()>,
}

impl PartitionState {
    /// The right to write into the directory until the guard goes, or
    /// `PartitionDetached` once the directory is not this partition's any more.
    fn directory(&self) -> Result<RwLockReadGuard<'_, ()>> {
        let held = self.directory.read();
        if self.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        Ok(held)
    }
}

/// What one listing of `dir` finds: the base offsets of the segments, the
/// `<base>.log` files, in order, and the `<base>.log.cut-*` files crash
/// recovery saved cut bytes in (`segment::save_cut_tail`), which never
/// count as segments.
fn list_partition_files(dir: &Path) -> Result<(Vec<u64>, Vec<SavedCutFile>)> {
    let mut segments = Vec::new();
    let mut cut_files = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| BusError::io(dir, e))?;
    for entry in rd {
        let entry = entry.map_err(|e| BusError::io(dir, e))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("log") {
            cut_files.extend(SavedCutFile::from_path(path));
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            if let Ok(base_offset) = stem.parse::<u64>() {
                segments.push(base_offset);
            }
        }
    }
    segments.sort_unstable();
    Ok((segments, cut_files))
}

/// Rewrites the batch's `base_offset` header field (bytes 4..12) in place.
/// Safe without touching the CRC, which only covers the body. Falls back to
/// copying if this buffer is unexpectedly shared (refcount > 1) - the
/// intended call site always hands over a batch nobody else has cloned yet.
fn patch_base_offset(batch: Bytes, base_offset: u64) -> Bytes {
    let mut mutable = match batch.try_into_mut() {
        Ok(m) => m,
        Err(shared) => bytes::BytesMut::from(&shared[..]),
    };
    mutable[4..12].copy_from_slice(&base_offset.to_le_bytes());
    mutable.freeze()
}

struct WriterHandles {
    active_segment: Segment,
    active_offset_index: OffsetIndex,
    active_time_index: TimeIndex,
}

/// `Segment::create_new`'s `prealloc_bytes` argument for a given policy -
/// `0` (no preallocation) unless `RollPolicy::preallocate` opts back in,
/// which `Segment::create_new` already treats as "skip preallocation
/// entirely" (M1-R2 decision 5, `RollPolicy::preallocate`'s doc).
fn prealloc_bytes(roll_policy: &RollPolicy) -> u64 {
    if roll_policy.preallocate {
        roll_policy.max_bytes
    } else {
        0
    }
}

/// `Partition::open`'s check that a sealed segment's first batch carries
/// the offset the segment is named after. A mismatch refuses the open - see
/// `BusError::SegmentOffsetMismatch`.
fn check_segment_start(seg: &Segment, dir: &Path, base_offset: u64) -> Result<()> {
    if let Some(first) = seg.batch_header_at(0)? {
        if first.base_offset != base_offset {
            return Err(BusError::SegmentOffsetMismatch {
                path: segment::log_path(dir, base_offset),
                expected_offset: base_offset,
                found_offset: first.base_offset,
            });
        }
    }
    Ok(())
}

/// `Partition::open`'s check that sealed segment `seg` ends where the next
/// segment, at `next_base`, begins. Its offset index says so with one header
/// read: the batch at its last entry ends at `next_base`. But an index is
/// written without a sync while its segment is active, and one sealed
/// before rolls synced it can have lost its last entries, or all of them,
/// to a power cut that the log, synced at the roll, survived whole. So when
/// the index stops short, the log decides: read from its start
/// (`segment::scan_sealed_batches`), it must reach `next_base`, and both
/// indexes are rebuilt from it and synced. Only a log that does not reach
/// it refuses the open. Costs a read of the segment, once: the rebuilt
/// index reaches `next_base` at the next open.
fn check_sealed_end(
    dir: &Path,
    seg: &Segment,
    oidx: &mut OffsetIndex,
    tidx: &mut TimeIndex,
    next_base: u64,
) -> Result<()> {
    if let Some(last) = oidx.last() {
        // A header that does not decode is no reason to refuse here: the
        // log below decides.
        if let Ok(Some(header)) = seg.batch_header_at(u64::from(last.file_pos)) {
            if header.next_offset() == next_base {
                return Ok(());
            }
        }
    }
    let indexed = oidx.entries().len();
    let batches = segment::scan_sealed_batches(
        seg.file(),
        seg.path(),
        seg.base_offset(),
        seg.len(),
        next_base,
        &segment::log_path(dir, next_base),
    )?;
    let mut offsets = Vec::with_capacity(batches.len());
    let mut times = Vec::with_capacity(batches.len());
    for rb in &batches {
        let (offset, time) = index_entries(rb, seg.base_offset())?;
        offsets.push(offset);
        times.push(time);
    }
    oidx.rebuild(offsets)?;
    tidx.rebuild(times)?;
    // An index file the power cut took whole was created again above.
    segment::fsync_dir(dir)?;
    tracing::warn!(
        path = %seg.path().display(),
        indexed,
        batches = batches.len(),
        next_base,
        "rebuilt the index of a sealed segment from its log: the index stopped short of the next segment, as a power cut after a roll can leave it"
    );
    Ok(())
}

/// The index entries of `rb`, a batch of the segment at `base_offset`.
fn index_entries(rb: &RecoveredBatch, base_offset: u64) -> Result<(OffsetEntry, TimeEntry)> {
    // A recovery scan only accepts batches whose `base_offset` continues
    // the chain starting at the segment's own, so this cannot underflow -
    // `checked_sub` turns a violated invariant into a clean error instead
    // of a panic or a wrapped `as u32`.
    let offset_delta_u64 =
        rb.header
            .base_offset
            .checked_sub(base_offset)
            .ok_or(BusError::OffsetChainCorrupt {
                log_end_offset: rb.header.base_offset,
                segment_base_offset: base_offset,
            })?;
    let offset_delta = u32::try_from(offset_delta_u64).map_err(|_| BusError::PositionOverflow {
        field: "offset_delta",
        pos: offset_delta_u64,
    })?;
    let file_pos = u32::try_from(rb.file_pos).map_err(|_| BusError::PositionOverflow {
        field: "file_pos",
        pos: rb.file_pos,
    })?;
    Ok((
        OffsetEntry {
            offset_delta,
            file_pos,
        },
        TimeEntry {
            ts_ms: rb.header.base_timestamp_ms,
            offset_delta,
        },
    ))
}

/// Seals the active segment and opens the next one at `next_base_offset` -
/// the offset of the batch about to be appended, i.e. the writer's group
/// cursor. NOT `state.log_end_offset`: that is published only after the
/// whole group lands (`process_group`), so a roll partway through a group
/// read a stale value and named the new segment after an offset the
/// previous segment still holds. A reader's floor lookup then picked the new
/// segment for those offsets and returned a later batch - replication feeds
/// failed their `OffsetInvariant` check on every reconnect (the pipelined
/// P7 stall) and a consumer fetch at those offsets skipped records.
fn roll(
    dir: &Path,
    roll_policy: &RollPolicy,
    state: &PartitionState,
    handles: &mut WriterHandles,
    next_base_offset: u64,
) -> Result<()> {
    // Seal the outgoing segment durably regardless of the durability policy
    // - a segment boundary is a natural, infrequent point to pay for fsync
    // even under `Durability::Os`. Also reclaims any unused preallocated
    // tail so a segment that rolled early does not permanently occupy
    // `max_bytes` on disk.
    handles.active_segment.fsync()?;
    // Its indexes too, so the next open finds them reaching the next
    // segment instead of reading the whole log to rebuild them
    // (`check_sealed_end`). Two more syncs per roll, of 8 and 12 bytes per
    // batch that are mostly written back already.
    handles.active_offset_index.sync()?;
    handles.active_time_index.sync()?;
    handles.active_segment.truncate_to_len()?;

    let (new_segment, new_offset_index, new_time_index) =
        start_segment(dir, roll_policy, next_base_offset).inspect_err(|e| {
            // The next append rolls to the same offset and takes over no file
            // it finds there, so what this attempt made has to go.
            if let Err(left) = segment::remove_unstarted(dir, next_base_offset, e) {
                state.fsync_poisoned.store(true, Ordering::Release);
                tracing::error!(
                    path = %dir.display(), error = %left,
                    "a segment that could not be started could not be removed either; \
                     partition is now poisoned, reopen it to resume writing"
                );
            }
        })?;

    state.segments.write().push(Arc::new(SegmentDescriptor {
        base_offset: next_base_offset,
        log_path: segment::log_path(dir, next_base_offset),
        len: Arc::new(AtomicU64::new(0)),
        offset_entries: new_offset_index.shared(),
        time_entries: new_time_index.shared(),
        reader_fd: Mutex::new(None),
    }));

    handles.active_segment = new_segment;
    handles.active_offset_index = new_offset_index;
    handles.active_time_index = new_time_index;

    // Best-effort (PLAN-M2 §1a: persisted "przy roll()"): a roll is
    // infrequent enough to afford this, and it keeps `partition.meta`
    // reasonably fresh without waiting for the writer's own 500 ms
    // cadence. Never fails the roll itself - a stale-but-still-safe
    // previously-persisted `hw` (never higher than what was ever true) is
    // no worse than what every other restart-durability gap in this
    // module already tolerates (`Partition::open`'s doc).
    if let Err(e) = persist_meta_now(dir, state) {
        tracing::warn!(
            path = %dir.display(),
            error = %e,
            "failed to persist partition.meta at segment roll; continuing"
        );
    }
    Ok(())
}

/// The files of a new segment at `base_offset`, all or an error.
fn start_segment(
    dir: &Path,
    roll_policy: &RollPolicy,
    base_offset: u64,
) -> Result<(Segment, OffsetIndex, TimeIndex)> {
    Ok((
        Segment::create_new(dir, base_offset, prealloc_bytes(roll_policy))?,
        OffsetIndex::open_or_create(segment::offset_index_path(dir, base_offset))?,
        TimeIndex::open_or_create(segment::time_index_path(dir, base_offset))?,
    ))
}

/// Snapshots `high_watermark`/`leader_epoch`/`log_end_offset` and writes
/// them to `partition.meta` (`meta.rs`). Called only from the writer
/// thread (directly by `roll()` and the writer's own shutdown/periodic
/// paths, or indirectly via `WriterCommand::PersistMeta`) so two writers
/// can never race the same tmp path - see `meta.rs`'s doc.
fn persist_meta_now(dir: &Path, state: &PartitionState) -> Result<()> {
    let meta = crate::meta::PartitionMeta {
        high_watermark: state.high_watermark.load(Ordering::Acquire),
        leader_epoch: state.leader_epoch.load(Ordering::Acquire),
        leo_hint: state.log_end_offset.load(Ordering::Acquire),
        committed_offset: Some(state.committed_offset.load(Ordering::Acquire)),
        set_change_stored: state.set_change_stored.load(Ordering::Acquire),
    };
    let written = crate::meta::write_meta(dir, &meta);
    state.meta_dirty.store(written.is_err(), Ordering::Release);
    written
}

/// Before an append acts: whatever an earlier failed write left only in
/// memory - the epoch table, `partition.meta` - goes to disk first, or the
/// append fails. An append must not build on state a restart would lose.
#[cfg(test)]
fn injected_group_fsync_failure(state: &PartitionState) -> bool {
    state.fail_next_group_fsync.swap(false, Ordering::AcqRel)
}

#[cfg(not(test))]
fn injected_group_fsync_failure(_state: &PartitionState) -> bool {
    false
}

fn persist_if_dirty(dir: &Path, state: &PartitionState) -> Result<()> {
    rewrite_epochs_if_dirty(dir, state)?;
    if state.meta_dirty.load(Ordering::Acquire) {
        persist_meta_now(dir, state)?;
    }
    Ok(())
}

/// One job's outcome after its positional write and index updates, but
/// before the group's fsync/publish step - everything needed to finish
/// publishing it once the group's durability barrier has been decided.
struct Landed {
    desc: Arc<SegmentDescriptor>,
    /// This job's active-segment length immediately before its append -
    /// the value `process_group` takes the segment back to if the group's
    /// fsync subsequently fails.
    pos_before: u64,
    len_after: u64,
    next_offset: u64,
    append_result: AppendResult,
    /// `true` for `AppendKind::Replicated` (M2, PLAN-M2 §1a): a follower's
    /// own append landing is not evidence of quorum, so `process_group`'s
    /// publish step must never let this job advance `high_watermark`,
    /// regardless of `HwTracking` mode - only an explicit
    /// `set_high_watermark` call (driven by the leader's own `hw`) may.
    skip_hw: bool,
    /// `append_blocking`'s `on_assigned`: run by the publish step for a job
    /// that came out `Ok` only, just before `log_end_offset` moves past it.
    /// A job that fails (its write, or its group's fsync) is dropped with
    /// the hook unrun, so nothing is noted for an offset the next job reuses.
    on_assigned: Option<AssignedHook>,
}

/// Appends one batch: rolls the segment if needed, decodes+patches the
/// header, writes it, and updates both sparse indexes. Does *not* fsync or
/// publish anything visible to readers - that is the group's job, done once
/// for every job landed in this call (see `process_group`).
///
/// `base_offset` is passed in rather than read from
/// `state.log_end_offset` because group commit defers publishing that
/// atomic until *after* the whole group has been appended and fsynced -
/// if every job in a group re-read the same not-yet-advanced shared
/// counter, every job after the first would be
/// assigned the same offset as the first, silently colliding. The caller
/// (`process_group`) threads a local cursor through successive calls
/// instead.
///
/// `kind` selects between `Append`'s "decode, then patch the placeholder
/// header to `base_offset`" path and `AppendReplicated`'s zero-copy path:
/// the batch is written exactly as received (`patch_base_offset` is never
/// called), after independently verifying its own header's `base_offset`
/// against `base_offset` (`OffsetMismatch`) and its `leader_epoch` against
/// this partition's own (`LeaderEpochStale`) - the authoritative check for
/// a replicated append; `Partition::append_replicated`'s pre-check against
/// `log_end_offset` before ever submitting to this thread is a fast-fail
/// convenience only, not a substitute for this one, which runs against
/// whatever the cursor actually is *at the moment this job is processed*.
fn append_one(
    dir: &Path,
    roll_policy: &RollPolicy,
    state: &PartitionState,
    handles: &mut WriterHandles,
    kind: AppendKind,
    base_offset: u64,
) -> Result<Landed> {
    // An earlier job of this group could not be taken back off the disk.
    if state.fsync_poisoned.load(Ordering::Acquire) {
        return Err(BusError::PartitionPoisoned);
    }
    if handles.active_segment.should_roll(roll_policy) {
        roll(dir, roll_policy, state, handles, base_offset)?;
    }
    persist_if_dirty(dir, state)?;

    let (header, patched, skip_hw, record_epoch, on_assigned) = match kind {
        AppendKind::Fresh {
            batch,
            epoch,
            on_assigned,
        } => {
            // Decoding against the whole buffer (not a pre-sliced
            // `&batch[..40]`) means a short buffer is rejected by
            // `BatchHeader::decode`'s own length check instead of
            // panicking at the slice expression itself.
            let header = BatchHeader::check_whole_for_write(&batch)?;
            // Gaps are made only by `rewrite_sealed_segment`, in sealed
            // segments: a local write is always contiguous, and one that
            // claims otherwise would hand out offsets no record holds.
            if header.is_compacted() {
                return Err(BusError::BadMagic(header.magic_version));
            }
            // A write admitted as leader of `epoch` lands only while this
            // partition still recognizes that term. A newer leader's Hello
            // or a step-down raised it meanwhile: the write would sit in a
            // log that now belongs to another term, stamped as if it did.
            if let Some(epoch) = epoch {
                if state.leader_writes.load(Ordering::Acquire) == 0 {
                    return Err(BusError::LeaderWritesClosed);
                }
                // Read, compared and raised on the writer thread, the only
                // thread that changes `leader_epoch`: nothing can raise it
                // between this check and the write below.
                let have = state.leader_epoch.load(Ordering::Acquire);
                if have > epoch {
                    return Err(BusError::LeaderEpochStale { have, got: epoch });
                }
                if have < epoch {
                    // The leader stamps its term on the partition after the
                    // fact (`spawn_deferred`); a write admitted in that term
                    // lands the stamp itself, here on the writer thread.
                    state.leader_epoch.fetch_max(epoch, Ordering::AcqRel);
                    // Failing, it leaves `meta_dirty` set: the next command
                    // writes the raised epoch before acting.
                    persist_meta_now(dir, state)?;
                }
            }
            let patched = patch_base_offset(batch, base_offset);
            (header, patched, false, epoch, on_assigned)
        }
        AppendKind::Replicated {
            batch,
            leader_epoch,
            record_epoch,
        } => {
            // A compacted batch is accepted here: a leader that rewrote a
            // sealed segment feeds it as it now is to a follower catching up.
            let header = BatchHeader::check_whole_for_write(&batch)?;
            if header.base_offset != base_offset {
                return Err(BusError::OffsetMismatch {
                    expected: base_offset,
                    got: header.base_offset,
                });
            }
            let have_epoch = state.leader_epoch.load(Ordering::Acquire);
            if leader_epoch < have_epoch {
                return Err(BusError::LeaderEpochStale {
                    have: have_epoch,
                    got: leader_epoch,
                });
            }
            // No leader holds records of a term later than its own.
            if record_epoch > leader_epoch {
                return Err(BusError::RecordEpochAhead {
                    record_epoch,
                    leader_epoch,
                });
            }
            // Zero-copy: `batch` is written verbatim, no
            // `patch_base_offset` call - its header already carries the
            // exact `base_offset` the leader assigned, just verified above.
            (header, batch, true, Some(record_epoch), None)
        }
    };

    // Checked before anything lands: a local batch's header was checked at
    // its placeholder offset, not at the one it was given.
    let next_offset =
        base_offset
            .checked_add(header.offset_span())
            .ok_or(BusError::BatchOffsetsInvalid {
                base_offset,
                record_count: header.record_count,
                last_offset_delta: header.last_offset_delta,
                magic_version: header.magic_version,
            })?;

    // The first record of a new epoch: its table entry goes to disk BEFORE
    // the record does (`epochs.rs`), so a crash in between claims at most
    // the one record that was about to land.
    let record_epoch = match record_epoch {
        Some(epoch) => epoch,
        None => state.leader_epoch.load(Ordering::Acquire),
    };
    let grown = state.epochs.read().with_record(record_epoch, base_offset)?;
    if let Some(grown) = grown {
        write_epochs(dir, &grown)?;
        *state.epochs.write() = grown;
    }

    let segment_base_offset = handles.active_segment.base_offset();
    let pos_before = handles.active_segment.len();
    let file_pos = handles.active_segment.append(&patched)?;

    // `base_offset` must never be behind the active segment's own base -
    // that would mean the whole partition's offset bookkeeping is already
    // corrupt. Turned into a hard error instead of a panicking or
    // silently-wrapping subtraction.
    let offset_delta_u64 =
        base_offset
            .checked_sub(segment_base_offset)
            .ok_or(BusError::OffsetChainCorrupt {
                log_end_offset: base_offset,
                segment_base_offset,
            })?;
    let offset_delta = u32::try_from(offset_delta_u64).map_err(|_| BusError::PositionOverflow {
        field: "offset_delta",
        pos: offset_delta_u64,
    })?;
    let file_pos_u32 = u32::try_from(file_pos).map_err(|_| BusError::PositionOverflow {
        field: "file_pos",
        pos: file_pos,
    })?;

    // If either index write fails (e.g. ENOSPC) after the segment append
    // already landed on disk, the batch is taken back - `log_end_offset` was
    // never advanced for this job, so a retry with the same batch lands at
    // the same file position.
    let indexed = handles
        .active_offset_index
        .append(OffsetEntry {
            offset_delta,
            file_pos: file_pos_u32,
        })
        .and_then(|()| {
            handles.active_time_index.append(TimeEntry {
                ts_ms: header.base_timestamp_ms,
                offset_delta,
            })
        });
    if let Err(e) = indexed {
        take_back(state, handles, pos_before, 1, base_offset);
        return Err(e);
    }

    // Never empty while the group holds the directory. Refused like any other
    // failed batch all the same: a panic ends the whole process in a release
    // build.
    let landed_in = state.segments.read().last().map(Arc::clone);
    let Some(desc) = landed_in else {
        take_back(state, handles, pos_before, 1, base_offset);
        return Err(BusError::PartitionDetached);
    };
    let len_after = handles.active_segment.len();

    Ok(Landed {
        desc,
        pos_before,
        len_after,
        next_offset,
        append_result: AppendResult {
            base_offset,
            segment_base_offset,
            file_pos,
        },
        skip_hw,
        on_assigned,
    })
}

/// Takes failed batches back off the active segment and its indexes, down to
/// file position `len` and offset `first_offset`, the first one taken back. A
/// disk that refuses leaves them where a restart could find them, so the
/// partition stops (`BusError::PartitionPoisoned`) before anything lands or is
/// claimed at their offsets.
fn take_back(
    state: &PartitionState,
    handles: &mut WriterHandles,
    len: u64,
    batches: u32,
    first_offset: u64,
) {
    let position =
        |field, pos| u32::try_from(pos).map_err(|_| BusError::PositionOverflow { field, pos });
    let delta = first_offset.saturating_sub(handles.active_segment.base_offset());
    let taken = handles
        .active_segment
        .take_back(len, batches)
        .and_then(|()| {
            handles
                .active_offset_index
                .truncate_to_file_pos(position("file_pos", len)?)?;
            handles
                .active_time_index
                .truncate_to_offset_delta(position("offset_delta", delta)?)
        });
    if let Err(e) = taken {
        state.fsync_poisoned.store(true, Ordering::Release);
        tracing::error!(
            path = %handles.active_segment.path().display(), error = %e,
            "a failed batch could not be taken back off the disk; partition is now poisoned, \
             reopen it to resume writing"
        );
    }
}

/// Decides how a group's fsync failure must be handled, given every
/// successfully-appended job's `(segment_base_offset, pos_before)` and the
/// segment that is *currently* active: which bytes to physically roll back
/// (the lowest `pos_before` among jobs on the active segment, since that
/// segment's durability genuinely depends on the fsync that just failed),
/// and whether any job landed on a segment already rolled away earlier in
/// this same group - that segment's bytes are independently durable
/// (`roll()` fsyncs the outgoing segment before this ever runs), but this
/// group cannot safely publish that job's offset either way, so the caller
/// must poison the partition instead of risking that offset getting reused.
/// A free function (rather than inlined into `process_group`) purely so
/// this decision is testable without real file I/O or a genuine fsync
/// failure, neither of which this crate has a way to force deterministically.
fn plan_fsync_failure_response(
    landed_ok: &[(u64, u64)],
    active_base: u64,
) -> (Option<(u64, u32)>, bool) {
    let mut rollback: Option<(u64, u32)> = None;
    let mut straddled = false;
    for &(segment_base_offset, pos_before) in landed_ok {
        if segment_base_offset == active_base {
            rollback = Some(match rollback {
                Some((len, count)) => (len.min(pos_before), count + 1),
                None => (pos_before, 1),
            });
        } else {
            straddled = true;
        }
    }
    (rollback, straddled)
}

/// Runs one fsync of the active segment, feeding the `fsync_us` reservoir
/// and `fsync_count`; `Some(error)` on failure.
fn timed_fsync(state: &PartitionState, fsync: impl FnOnce() -> Result<()>) -> Option<BusError> {
    let fsync_start = Instant::now();
    let result = fsync();
    crate::metrics::record_fsync_us(fsync_start.elapsed().as_micros() as u64);
    match result {
        Ok(()) => {
            state.fsync_count.fetch_add(1, Ordering::Relaxed);
            None
        }
        Err(e) => Some(e),
    }
}

/// `Durability::FsyncInterval`'s timer tick: fsyncs every write since the
/// last one. On failure the partition is poisoned, the same response the
/// append path gives an fsync failure it cannot roll back: the writes
/// covered here were already acknowledged, so nothing may be appended (and
/// no offset reused) on top of a log whose recent tail may not be on disk
/// until the directory is reopened and crash recovery re-validates it.
fn sync_interval_tail(
    state: &PartitionState,
    handles: &WriterHandles,
    unsynced_since: &mut Option<Instant>,
) -> LoopControl {
    let outcome = timed_fsync(state, || handles.active_segment.fsync());
    settle_interval_fsync(
        state,
        handles.active_segment.path(),
        unsynced_since,
        outcome,
    )
}

/// `sync_interval_tail`'s decision, separate from the syscall so the
/// failure branch is testable (this crate cannot force a real fsync error).
fn settle_interval_fsync(
    state: &PartitionState,
    path: &Path,
    unsynced_since: &mut Option<Instant>,
    outcome: Option<BusError>,
) -> LoopControl {
    match outcome {
        None => {
            *unsynced_since = None;
            LoopControl::Continue
        }
        Some(e) => {
            state.fsync_poisoned.store(true, Ordering::Release);
            tracing::error!(
                path = %path.display(),
                error = %e,
                "interval fsync failed; partition is now poisoned, reopen it to resume writing"
            );
            LoopControl::Stop
        }
    }
}

/// Processes one drained group of jobs: appends every job's batch (each
/// independently succeeding or failing), performs exactly one fsync for the
/// whole group per the durability policy, then publishes every successful
/// job's visible state (segment length, then high watermark, in exactly
/// that order) and acks every job.
///
/// Returns `true` if the partition is poisoned: this group's fsync failure
/// straddled a segment roll - i.e. the group appended to a segment, rolled
/// it, and then failed to fsync the new active segment while jobs from the
/// rolled-away segment were also part of this group - or a failed batch could
/// not be taken back (`take_back`). The caller must stop this writer thread
/// for good in that case (see `writer_loop` and `BusError::PartitionPoisoned`).
fn process_group(
    dir: &Path,
    roll_policy: &RollPolicy,
    durability: Durability,
    state: &PartitionState,
    handles: &mut WriterHandles,
    unsynced_since: &mut Option<Instant>,
    jobs: Vec<AppendJob>,
) -> bool {
    // Held until the group is published: `close` must not write down the offsets
    // of before a group whose records are acknowledged.
    let Ok(_directory) = state.directory() else {
        // `detach` came between the check of the caller and this thread.
        for job in jobs {
            let _ = job.resp.send(Err(BusError::PartitionDetached));
        }
        return false;
    };
    let mut cursor = state.log_end_offset.load(Ordering::Acquire);
    let claim_before = state.epochs.read().claim_at(cursor);
    let mut landed: Vec<(oneshot::Sender<Result<AppendResult>>, Result<Landed>)> =
        Vec::with_capacity(jobs.len());
    for job in jobs {
        // Metrics (PLAN §8.4): wall duration of one append attempt,
        // success or failure, feeding the `tentaflow_bus_append_p99_us`
        // reservoir. Only runs here - once per job actually drained off
        // the writer channel - so an idle writer records nothing.
        let append_start = Instant::now();
        let outcome = append_one(dir, roll_policy, state, handles, job.kind, cursor);
        crate::metrics::record_append_us(append_start.elapsed().as_micros() as u64);
        if let Ok(l) = &outcome {
            // Only a successful append consumes an offset - a job that
            // failed (e.g. a malformed header) leaves `cursor` where it
            // was so the *next* job in this group (or the next group) is
            // assigned the offset the failed job never got to keep.
            cursor = l.next_offset;
        }
        landed.push((job.resp, outcome));
    }

    let any_ok = landed.iter().any(|(_, r)| r.is_ok());
    // Metrics (PLAN §8.4): each branch below records `fsync_us` only when
    // it actually calls `fsync`/`fsync_full` - `Durability::Os` never
    // fsyncs, and `FsyncInterval` fsyncs from `writer_loop`'s timer, not
    // here - so the `tentaflow_bus_fsync_p99_us` reservoir stays empty on a
    // durability policy that never runs an fsync.
    let fsync_err: Option<String> = if any_ok && injected_group_fsync_failure(state) {
        Some("injected group fsync failure".to_string())
    } else if any_ok {
        match durability {
            Durability::Os => None,
            Durability::FsyncBatch => {
                timed_fsync(state, || handles.active_segment.fsync()).map(|e| e.to_string())
            }
            Durability::FsyncBatchFull => {
                timed_fsync(state, || handles.active_segment.fsync_full()).map(|e| e.to_string())
            }
            Durability::FsyncInterval(_) => {
                // The deadline runs from the OLDEST unsynced write, so a
                // later write never postpones the fsync of an earlier one.
                unsynced_since.get_or_insert_with(Instant::now);
                None
            }
        }
    } else {
        None
    };

    if let Some(message) = fsync_err {
        let path = handles.active_segment.path().to_path_buf();
        let active_base = handles.active_segment.base_offset();

        // Every job in this group that landed on the segment which is
        // *currently* active is about to be reported to its producer as
        // failed below - take them back to the earliest of those jobs'
        // `pos_before` (same discipline as `append_one`'s index-error
        // branch) so those bytes are not recoverable as valid log content
        // after a restart: crash-recovery's tail scan would pick the
        // "failed" batches back up as legitimate on the next
        // `Partition::open`, silently contradicting the error every producer
        // in this group just received. A job that landed on a segment rolled *earlier*
        // in this same group is unaffected: `roll()` already fsyncs and
        // truncates the outgoing segment before this group's fsync ever
        // runs, so that segment's bytes are durable independent of this
        // failure and must not be rolled back.
        // A job that landed on a segment rolled earlier in this same group
        // is durable (see above) but this group never publishes
        // `log_end_offset` past it below (that publish only happens for
        // jobs still `Ok` once this whole `if` finishes, and every `Ok`
        // entry here is about to become `Err`). Left as-is, the *next*
        // append would read the stale `log_end_offset` and reuse that
        // job's offset for different bytes on a different segment -
        // exactly the same-`base_offset`-twice corruption `Landed`'s doc
        // above the caller warns about. There is no safe way to finish
        // publishing only part of this group after the fact from here, so
        // this partition is poisoned instead: every future append fails
        // until the directory is reopened, whose crash recovery starts
        // clean from the last fully-published group.
        let landed_on_active: Vec<(u64, u64)> = landed
            .iter()
            .filter_map(|(_, r)| r.as_ref().ok())
            .map(|l| (l.append_result.segment_base_offset, l.pos_before))
            .collect();
        let (rollback, straddled) = plan_fsync_failure_response(&landed_on_active, active_base);
        if let Some((len, count)) = rollback {
            let first_offset = state
                .log_end_offset
                .load(Ordering::Acquire)
                .max(active_base);
            take_back(state, handles, len, count, first_offset);
        }

        if straddled {
            state.fsync_poisoned.store(true, Ordering::Release);
            tracing::error!(
                path = %path.display(),
                message = %message,
                "group-commit fsync failed after a segment roll within the group; \
                 partition is now poisoned to avoid reusing offsets, reopen it to resume writing"
            );
        }

        for (_, r) in landed.iter_mut() {
            if r.is_ok() {
                *r = Err(BusError::FsyncFailed {
                    path: path.clone(),
                    message: message.clone(),
                });
            }
        }
    }

    // Before any caller hears back: an entry for a new epoch whose record
    // never landed (a failed job, a group taken back) must be gone by then.
    // A claim the log already carried stays when nothing landed over it - a
    // refused job must not take back what this replica told its leader.
    //
    // Not in a poisoned partition: batches of this group may still be on the
    // disk - the ones on a segment the group sealed are there for good - and
    // the reopen that recovers them needs their epochs. What lies past the
    // recovered end it drops itself.
    let poisoned = state.fsync_poisoned.load(Ordering::Acquire);
    if !poisoned {
        let log_end = landed
            .iter()
            .filter_map(|(_, r)| r.as_ref().ok())
            .map(|l| l.next_offset)
            .max()
            .unwrap_or_else(|| state.log_end_offset.load(Ordering::Acquire));
        let restored_claim = claim_before.filter(|&(_, start)| start == log_end);
        trim_epochs_to(dir, state, log_end, restored_claim);
    }

    for (resp, outcome) in landed {
        let result = outcome.map(|l| {
            // Segment length is published *before* the high watermark: a
            // reader gates on `high_watermark()` first, then reads up to
            // `desc.len` - publishing in the other order would let a reader
            // observe `high_watermark() > from_offset` for an instant
            // before the corresponding bytes were visible, which
            // `fetch_from_offset`'s "always returns at least one batch"
            // contract does not allow for.
            l.desc.len.store(l.len_after, Ordering::Release);
            // Before the offset becomes visible: whoever can see the batch
            // (a replication feeder) can see what the hook noted for it.
            if let Some(hook) = l.on_assigned {
                hook(l.append_result.base_offset);
            }
            state.log_end_offset.store(l.next_offset, Ordering::Release);
            // M2 (PLAN-M2 §1a): `high_watermark` only auto-tracks
            // `log_end_offset` (`fetch_max`, never decreases) while this
            // partition is in `HwTracking::FollowLeo` (the default - a
            // partition with no active `ReplicationCoordinator`, RF=1,
            // stays exactly `hw == leo`, M1 behavior unchanged) - and
            // never for a replicated job regardless of tracking mode
            // (`skip_hw`, see `Landed`'s doc: a follower's own append
            // landing is not evidence of quorum). Once a
            // `ReplicationCoordinator` switches this partition to `Manual`
            // (`Partition::set_hw_tracking`), only an explicit
            // `set_high_watermark` call advances it.
            if !l.skip_hw && !state.hw_manual.load(Ordering::Acquire) {
                state
                    .high_watermark
                    .fetch_max(l.next_offset, Ordering::AcqRel);
                // No replication drives this partition: its own copy is the
                // whole replica set.
                state
                    .committed_offset
                    .fetch_max(l.next_offset, Ordering::AcqRel);
            }
            // Published regardless of `HwTracking`/`skip_hw`: `subscribe_leo`
            // tracks `log_end_offset`, not `high_watermark` - see its own
            // doc. This send happens strictly after the `log_end_offset`
            // store above and strictly after this group's durability
            // decision, so a receiver that observes this change is
            // guaranteed the corresponding bytes are as durable as the
            // policy promises at ack time (fsynced under the per-batch
            // policies; within `FsyncInterval`'s window otherwise) and
            // visible to readers (`desc.len` was just published above too).
            let _ = state.leo_watch_tx.send(l.next_offset);
            l.append_result
        });
        let _ = resp.send(result);
    }

    poisoned
}

/// Drops epoch entries at or past `log_end` - left by a failed append
/// (`append_one` writes a new epoch's entry before its record) - then puts
/// back `claim`, the claim at `log_end` the log carried before a group that
/// landed nothing. The records the entries named are off the disk by now
/// (`take_back`), or were never whole.
fn trim_epochs_to(dir: &Path, state: &PartitionState, log_end: u64, claim: Option<(u32, u64)>) {
    let trimmed = {
        let table = state.epochs.read();
        let cut = table.truncated_to(log_end);
        let next = match claim {
            None => cut,
            Some((epoch, at)) => cut.as_ref().unwrap_or(&table).with_claim(epoch, at).or(cut),
        };
        next.filter(|next| *next != *table)
    };
    if let Some(trimmed) = trimmed {
        *state.epochs.write() = trimmed;
        write_trimmed_epochs(dir, state);
    }
}

/// Brings `partition.epochs` down to the in-memory table, trimmed of entries
/// whose records are durably gone. Failing is safe: whatever a crash then finds
/// in the file lies at or past the log end (`epochs.rs`), and nothing lands
/// there before the retry wrote the file (`persist_if_dirty`).
fn write_trimmed_epochs(dir: &Path, state: &PartitionState) {
    let table = state.epochs.read().clone();
    let written = write_epochs(dir, &table);
    state
        .epochs_dirty
        .store(written.is_err(), Ordering::Release);
    if let Err(e) = written {
        tracing::warn!(
            path = %dir.display(), error = %e,
            "failed to drop an epoch entry from partition.epochs; retrying on the next write"
        );
    }
}

/// Writes the in-memory epoch table when a trim could not be (`trim_epochs_to`).
fn rewrite_epochs_if_dirty(dir: &Path, state: &PartitionState) -> Result<()> {
    if !state.epochs_dirty.load(Ordering::Acquire) {
        return Ok(());
    }
    let table = state.epochs.read().clone();
    write_epochs(dir, &table)?;
    state.epochs_dirty.store(false, Ordering::Release);
    Ok(())
}

/// Runs one `WriterCommand::Fence` on the writer thread.
fn handle_fence_command(dir: &Path, state: &PartitionState, op: FenceOp) -> Result<()> {
    match op {
        FenceOp::RaiseEpoch(epoch) => {
            let _directory = state.directory()?;
            let have = state.leader_epoch.load(Ordering::Acquire);
            if epoch < have {
                return Err(BusError::LeaderEpochStale { have, got: epoch });
            }
            state.leader_epoch.fetch_max(epoch, Ordering::AcqRel);
            persist_meta_now(dir, state)
        }
        FenceOp::ClaimEpoch { epoch, at } => {
            let _directory = state.directory()?;
            // Checked here, between two appends: a record that landed since
            // the caller looked means the log no longer ends where the leader
            // said its term begins, and a newer Hello or leadership stamped
            // since means what was fed up to `at` may be another leader's
            // chain - only the term the partition recognizes right now may
            // name it.
            if state.log_end_offset.load(Ordering::Acquire) != at
                || epoch != state.leader_epoch.load(Ordering::Acquire)
            {
                return Ok(());
            }
            let claimed = state.epochs.read().with_claim(epoch, at);
            if let Some(claimed) = claimed {
                // The term itself may be in memory alone, after an error.
                persist_if_dirty(dir, state)?;
                write_epochs(dir, &claimed)?;
                *state.epochs.write() = claimed;
                state.epochs_dirty.store(false, Ordering::Release);
            }
            Ok(())
        }
        FenceOp::CloseLeaderWrites => {
            let _ = state
                .leader_writes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
            Ok(())
        }
    }
}

/// `boundary.new_len` as a `u32` file position, for `OffsetIndex::
/// truncate_to_file_pos`. `boundary` always came from a real segment
/// (bounded by `RollPolicy::max_bytes`, itself validated `<= u32::MAX` by
/// `Partition::open`), so this only fails if that invariant is somehow
/// violated - turned into a hard error rather than a silent truncating
/// cast, the same discipline `append_one` uses for `file_pos`/
/// `offset_delta`.
fn truncate_boundary_len_u32(boundary: &segment::TruncateBoundary) -> Result<u32> {
    u32::try_from(boundary.new_len).map_err(|_| BusError::PositionOverflow {
        field: "new_len",
        pos: boundary.new_len,
    })
}

/// `boundary.new_next_offset - segment_base_offset` as a `u32` offset
/// delta, for `TimeIndex::truncate_to_offset_delta`. `new_next_offset` is
/// always `>= segment_base_offset` by construction (`scan_truncate_
/// boundary` only ever advances it forward from that starting point), so
/// `checked_sub` here guards a genuinely-should-never-happen invariant
/// violation rather than a case this function's caller needs to handle.
fn truncate_boundary_delta_u32(
    boundary: &segment::TruncateBoundary,
    segment_base_offset: u64,
) -> Result<u32> {
    let delta = boundary
        .new_next_offset
        .checked_sub(segment_base_offset)
        .ok_or(BusError::OffsetChainCorrupt {
            log_end_offset: boundary.new_next_offset,
            segment_base_offset,
        })?;
    u32::try_from(delta).map_err(|_| BusError::PositionOverflow {
        field: "offset_delta",
        pos: delta,
    })
}

/// Executes `WriterCommand::Truncate` (M2, PLAN-M2 §1a) on the writer
/// thread - serialized against every append by construction (M2-R3), since
/// both travel the same channel. Finds the batch boundary at or before
/// `to_offset` (which may land inside the still-open active segment, or
/// inside an already-sealed one - `segment::scan_truncate_boundary`'s doc
/// on why a straddling batch is dropped whole), deletes every segment
/// entirely past that boundary, and truncates the boundary segment itself,
/// promoting it to the new active segment if it was not already one.
/// Returns the resulting `log_end_offset`.
///
/// `authority` is the epoch of the leader whose log this one is cut back
/// onto (`Partition::truncate_to_offset_for_leader_authority`), refused when
/// the partition recognizes a later one by the time the cut runs here.
///
/// Nothing at or below `committed_offset` is ever cut, nor, without an
/// `authority`, anything at or below `high_watermark`
/// (`TruncateBelowCommitted`/`TruncateBelowHighWatermark`). Checked
/// against the boundary the cut really lands on, before anything changes:
/// a batch straddling `to_offset` goes whole, so the cut can land below a
/// `to_offset` that passed. A truncate refused that way, or because the
/// scan met damage, leaves the log and the partition as they were. One
/// that fails once it began deleting or cutting leaves disk and memory
/// apart, so it poisons the partition (`BusError::PartitionPoisoned`) and
/// the writer stops until a reopen recovers from disk.
fn truncate(
    dir: &Path,
    state: &PartitionState,
    handles: &mut WriterHandles,
    to_offset: u64,
    authority: Option<u32>,
) -> Result<u64> {
    let _directory = state.directory()?;
    let reset_hw = authority.is_some();
    if let Some(epoch) = authority {
        // Read where it is raised, like `append_one` does: the records above
        // `to_offset` may be a later leader's by now.
        let have = state.leader_epoch.load(Ordering::Acquire);
        if epoch < have {
            return Err(BusError::LeaderEpochStale { have, got: epoch });
        }
    } else {
        let hw = state.high_watermark.load(Ordering::Acquire);
        if to_offset < hw {
            return Err(BusError::TruncateBelowHighWatermark { hw, to: to_offset });
        }
    }
    // No authority reaches below what a majority already holds: a leader
    // asking for that lacks acknowledged writes, and obeying would lose
    // them everywhere (`PartitionState::committed_offset`).
    let committed = state.committed_offset.load(Ordering::Acquire);
    if to_offset < committed {
        return Err(BusError::TruncateBelowCommitted {
            committed,
            to: to_offset,
        });
    }
    let leo = state.log_end_offset.load(Ordering::Acquire);
    if to_offset >= leo {
        // Nothing to discard - the request is already satisfied.
        return Ok(leo);
    }

    let mut segments = state.segments.write();
    let target_idx = segments
        .partition_point(|s| s.base_offset <= to_offset)
        .saturating_sub(1);
    let target_base = segments[target_idx].base_offset;
    let target_was_active = target_idx == segments.len() - 1;

    // Where the cut lands, read before anything changes.
    let (boundary, reopened) = if target_was_active {
        let active = &handles.active_segment;
        let boundary = segment::scan_truncate_boundary(
            active.file(),
            active.path(),
            target_base,
            active.len(),
            to_offset,
        )?;
        (boundary, None)
    } else {
        // The sealed segment about to be reopened for writing is read from
        // its files: a rewrite of it that committed but was not moved into
        // place yet (`segment::install_rewrite`) goes in first, or the new
        // index would meet the old log.
        segment::finish_rewrite(dir, target_base)?;
        let reopened = Segment::reopen_for_write(dir, target_base)?;
        let boundary = segment::scan_truncate_boundary(
            reopened.file(),
            reopened.path(),
            target_base,
            reopened.len(),
            to_offset,
        )?;
        let oidx = OffsetIndex::open_or_create(segment::offset_index_path(dir, target_base))?;
        let tidx = TimeIndex::open_or_create(segment::time_index_path(dir, target_base))?;
        (boundary, Some((reopened, oidx, tidx)))
    };
    let new_leo = boundary.new_next_offset;
    if new_leo < committed {
        return Err(BusError::TruncateBelowCommitted {
            committed,
            to: new_leo,
        });
    }
    if !reset_hw {
        let hw = state.high_watermark.load(Ordering::Acquire);
        if new_leo < hw {
            return Err(BusError::TruncateBelowHighWatermark { hw, to: new_leo });
        }
    }
    let index_cut = (
        truncate_boundary_len_u32(&boundary)?,
        truncate_boundary_delta_u32(&boundary, target_base)?,
    );

    // The log first, durably, the epoch table after it (`epochs.rs`): a crash
    // in between - also between two segments of the cut - leaves a log whose
    // every record is still named by the table.
    let cut = cut_log(
        dir,
        handles,
        &mut segments,
        target_idx,
        reopened,
        &boundary,
        index_cut,
    );
    if let Err(e) = cut {
        state.fsync_poisoned.store(true, Ordering::Release);
        tracing::error!(
            path = %dir.display(), error = %e,
            "truncate failed partway; the partition stops until it is reopened"
        );
        return Err(e);
    }
    drop(segments);

    // Counted before the new `log_end_offset` is published, so a reader that
    // sees the lowered offset also sees the count move.
    state.truncations.fetch_add(1, Ordering::AcqRel);
    let trimmed = {
        // The end and the table under one lock: the old end with the trimmed
        // table would rank this log by an epoch it has records past
        // (`Partition::log_end`).
        let mut epochs = state.epochs.write();
        state.log_end_offset.store(new_leo, Ordering::Release);
        let trimmed = epochs.truncated_to(new_leo);
        trimmed.map(|trimmed| *epochs = trimmed).is_some()
    };
    if trimmed {
        write_trimmed_epochs(dir, state);
    }
    let _ = state.leo_watch_tx.send(new_leo);

    // AFTER the truncation, never before, and `fetch_min` rather than a plain
    // store: `Partition::set_high_watermark` raises the same cell with
    // `fetch_max` from other threads, and only this ordering composes
    // correctly in both interleavings.
    if reset_hw {
        state.high_watermark.fetch_min(new_leo, Ordering::AcqRel);
    }
    state.committed_offset.fetch_min(new_leo, Ordering::AcqRel);

    // Rare and critical, like a leader-epoch change (PLAN-M2 §1a: "fix leo
    // + index + watch, persist meta") - persisted synchronously rather
    // than waiting for the writer's periodic cadence so a crash right
    // after a truncate cannot resurrect the discarded tail on reopen.
    if let Err(e) = persist_meta_now(dir, state) {
        tracing::warn!(
            path = %dir.display(),
            error = %e,
            "failed to persist partition.meta after truncate_to_offset; continuing"
        );
    }

    Ok(new_leo)
}

/// The changing half of `truncate`, once the cut is known to keep all it
/// must: deletes every segment after the boundary one, the bytes recovery
/// saved beside it included (`segment::delete_segment_files`), then cuts the
/// boundary segment back, promoting it to active when `reopened` (its
/// writable file and indexes) says it was sealed. `index_cut` is the
/// boundary as the offset and time indexes count it: file position and
/// offset delta.
fn cut_log(
    dir: &Path,
    handles: &mut WriterHandles,
    segments: &mut Vec<Arc<SegmentDescriptor>>,
    target_idx: usize,
    reopened: Option<(Segment, OffsetIndex, TimeIndex)>,
    boundary: &segment::TruncateBoundary,
    (new_len_u32, new_delta_u32): (u32, u32),
) -> Result<()> {
    // Highest `base_offset` first, so a crash mid-loop never leaves a
    // higher-numbered segment on disk whose predecessor is already gone.
    // This always includes the *previous* active segment whenever the
    // boundary lies in an already-sealed segment. A descriptor leaves the
    // list only once its files are gone.
    if segments.len() > target_idx + 1 {
        while segments.len() > target_idx + 1 {
            let base_offset = segments[segments.len() - 1].base_offset;
            segment::delete_segment_files(dir, base_offset)?;
            segments.pop();
        }
        // Durable before the cut: a shortened segment followed after a
        // crash by a later one it no longer leads into would not open.
        segment::fsync_dir(dir)?;
    }

    let target_base = segments[target_idx].base_offset;
    match reopened {
        None => {
            handles.active_segment.truncate_to_boundary(boundary)?;
            handles
                .active_offset_index
                .truncate_to_file_pos(new_len_u32)?;
            handles
                .active_time_index
                .truncate_to_offset_delta(new_delta_u32)?;
            segments[target_idx]
                .len
                .store(boundary.new_len, Ordering::Release);
            // The file's own content/length just changed underneath any
            // reader that had already cached an fd for it; force a reopen so
            // a subsequent `PartitionReader::reader_file()` picks it up (reads
            // are bounded by `desc.len`, which is already updated above, so
            // this is a belt-and-suspenders reset, not a correctness gap on
            // its own).
            *segments[target_idx].reader_fd.lock() = None;
        }
        Some((mut reopened, mut oidx, mut tidx)) => {
            reopened.truncate_to_boundary(boundary)?;
            oidx.truncate_to_file_pos(new_len_u32)?;
            tidx.truncate_to_offset_delta(new_delta_u32)?;
            segments[target_idx] = Arc::new(SegmentDescriptor {
                base_offset: target_base,
                log_path: segment::log_path(dir, target_base),
                len: Arc::new(AtomicU64::new(boundary.new_len)),
                offset_entries: oidx.shared(),
                time_entries: tidx.shared(),
                reader_fd: Mutex::new(None),
            });
            handles.active_segment = reopened;
            handles.active_offset_index = oidx;
            handles.active_time_index = tidx;
        }
    }
    Ok(())
}

/// A sealed segment written again under its `.cleaned` names
/// (`write_rewrite`), durable and not yet installed.
struct Rewritten {
    /// The new log, kept open: the installed descriptor reads through it,
    /// whatever name the file has by then.
    file: File,
    len: u64,
    /// One entry per batch, as the writer's `.oidx` keeps them.
    offsets: Vec<OffsetEntry>,
    removed: u64,
}

/// Reads sealed segment `desc` batch by batch and writes it again without
/// the records `keep` rejects: the log to `<base>.log.cleaned`, its offset
/// index to `<base>.oidx.cleaned`, both fsynced. `None`, with nothing
/// written, when `keep` rejects no record - the new log is only started at
/// the first batch that changes, with everything before it copied as it is.
/// The segment's offset chain is checked on the way, through to
/// `segment_end`, the next segment's base offset, so a corrupt segment is
/// refused rather than written again under a fresh index. Anything written
/// is removed again if this fails.
fn write_rewrite(
    dir: &Path,
    desc: &SegmentDescriptor,
    segment_end: u64,
    mut keep: impl FnMut(u64, &RecordView) -> bool,
) -> Result<Option<Rewritten>> {
    let log_cleaned = segment::cleaned_path(&desc.log_path);
    let oidx_cleaned = segment::cleaned_path(&segment::offset_index_path(dir, desc.base_offset));
    let written = (|| {
        let old = desc.reader_file()?;
        let old_len = desc.len.load(Ordering::Acquire);
        let mut readbuf = ReadBuf::new();
        let mut out: Option<File> = None;
        let mut offsets = Vec::new();
        let mut expected = desc.base_offset;
        let (mut pos, mut new_pos, mut removed) = (0u64, 0u64, 0u64);
        while pos + BATCH_HEADER_LEN as u64 <= old_len {
            let (raw, total) = readbuf.read_batch(&old, &desc.log_path, pos, old_len)?;
            let view = BatchView::parse(raw.clone())?;
            let header = *view.header();
            if header.base_offset != expected {
                return Err(BusError::SegmentOffsetMismatch {
                    path: desc.log_path.clone(),
                    expected_offset: expected,
                    found_offset: header.base_offset,
                });
            }
            expected = header.next_offset();
            let offset_delta =
                u32::try_from(header.base_offset - desc.base_offset).map_err(|_| {
                    BusError::PositionOverflow {
                        field: "offset_delta",
                        pos: header.base_offset - desc.base_offset,
                    }
                })?;
            let file_pos = u32::try_from(new_pos).map_err(|_| BusError::PositionOverflow {
                field: "file_pos",
                pos: new_pos,
            })?;
            offsets.push(OffsetEntry {
                offset_delta,
                file_pos,
            });

            let bytes = match view.retain_records(&mut keep)? {
                Some((rewritten, lost)) => {
                    removed += u64::from(lost);
                    if out.is_none() {
                        out = Some(start_rewritten_log(
                            &log_cleaned,
                            &old,
                            &desc.log_path,
                            pos,
                        )?);
                    }
                    rewritten
                }
                None => raw,
            };
            if let Some(out) = &out {
                segment::pwrite_all(out, new_pos, &bytes)
                    .map_err(|e| BusError::io(&log_cleaned, e))?;
            }
            new_pos += bytes.len() as u64;
            pos += total;
        }
        if pos != old_len {
            return Err(BusError::SegmentCorrupt {
                path: desc.log_path.clone(),
                file_pos: pos,
                source: Box::new(BusError::TruncatedBatch {
                    needed: BATCH_HEADER_LEN,
                    available: (old_len - pos) as usize,
                }),
            });
        }
        if expected != segment_end {
            return Err(BusError::SegmentOffsetMismatch {
                path: segment::log_path(dir, segment_end),
                expected_offset: expected,
                found_offset: segment_end,
            });
        }
        let Some(file) = out else {
            return Ok(None);
        };
        // Retention ages a sealed segment by its log's mtime
        // (`SealedSegmentInfo`): the new log takes the old one's, or the
        // rewrite would restart the segment's retention clock.
        let modified = old
            .metadata()
            .and_then(|m| m.modified())
            .map_err(|e| BusError::io(&desc.log_path, e))?;
        file.set_modified(modified)
            .map_err(|e| BusError::io(&log_cleaned, e))?;
        file.sync_all().map_err(|e| BusError::io(&log_cleaned, e))?;
        write_offset_index(&oidx_cleaned, &offsets)?;
        Ok(Some(Rewritten {
            file,
            len: new_pos,
            offsets,
            removed,
        }))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&log_cleaned);
        let _ = std::fs::remove_file(&oidx_cleaned);
    }
    written
}

/// Creates the rewritten log at `path` holding the first `prefix_len` bytes
/// of the old one - the batches before the first one a rewrite changes,
/// which stay byte for byte where they were.
fn start_rewritten_log(path: &Path, old: &File, old_path: &Path, prefix_len: u64) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|e| BusError::io(path, e))?;
    let mut buf = vec![0u8; READAHEAD_BYTES];
    let mut at = 0u64;
    while at < prefix_len {
        let n = (prefix_len - at).min(buf.len() as u64) as usize;
        segment::pread_exact(old, at, &mut buf[..n]).map_err(|e| BusError::io(old_path, e))?;
        segment::pwrite_all(&file, at, &buf[..n]).map_err(|e| BusError::io(path, e))?;
        at += n as u64;
    }
    Ok(file)
}

/// What a follower checks of a replicated batch's bytes before they are
/// written and acknowledged - on the calling thread, since the bytes cannot
/// change. They must be exactly one batch, since they are written as they
/// are. A compacted batch is also checked whole, checksum over header and
/// body and records against the header: the follower's log end advances by
/// the range it claims, and a later batch would take any offset it hides.
fn check_replicated_batch(batch: &Bytes) -> Result<()> {
    let header = BatchHeader::decode(batch)?;
    let len = header.wire_len()?;
    if batch.len() != len {
        return Err(BusError::BatchRecordsInvalid {
            base_offset: header.base_offset,
            magic_version: header.magic_version,
            reason: "the replicated bytes are not exactly one batch",
        });
    }
    if header.is_compacted() {
        BatchView::parse(batch.clone())?;
    }
    Ok(())
}

/// What `writer_loop`'s dispatch of one drained group/command decided:
/// keep serving future commands, or stop the writer thread for good.
enum LoopControl {
    Continue,
    Stop,
}

/// Runs one drained group of `Append`/`AppendReplicated` jobs through
/// `process_group`, wrapped in the same `catch_unwind` defense-in-depth
/// this path always applied: a genuine bug here must leave the partition
/// refusing further writes rather than risk continuing with state that may
/// be inconsistent partway through a group.
fn run_append_group(
    dir: &Path,
    roll_policy: &RollPolicy,
    durability: Durability,
    state: &PartitionState,
    handles: &mut WriterHandles,
    unsynced_since: &mut Option<Instant>,
    jobs: Vec<AppendJob>,
) -> LoopControl {
    // `&mut handles`/`&mut unsynced_since` are not `UnwindSafe` by default
    // (mutable references), hence the explicit assertion.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        process_group(
            dir,
            roll_policy,
            durability,
            state,
            handles,
            unsynced_since,
            jobs,
        )
    }));
    match result {
        Err(_) => {
            state.poisoned.store(true, Ordering::Release);
            tracing::error!(
                "partition writer thread panicked; partition is now poisoned and accepts no further writes"
            );
            LoopControl::Stop
        }
        // `process_group` already set `state.fsync_poisoned` and logged
        // why; stop taking further commands so nothing else can be
        // appended (and no offset reused) by this writer thread before the
        // directory is reopened. Every already-checked-in producer in this
        // last group has already been acked with the result
        // `process_group` decided (success, `FsyncFailed`, or the
        // survivors of the rollback) - new callers get `PartitionPoisoned`
        // from `append_batch`/`append_batch_async` before ever reaching
        // this channel.
        Ok(true) => LoopControl::Stop,
        Ok(false) => LoopControl::Continue,
    }
}

/// Drains up to the group-commit budget from `rx` into `jobs`, but only
/// while the next queued command is itself an append (`Append` or
/// `AppendReplicated` - both group-commit together below). A `Truncate`/
/// `PersistMeta` command pulled off the channel by `try_recv` while
/// looking for more appends is handed back via the returned `Option`
/// instead of being silently dropped or reordered behind appends that
/// arrived *after* it on the channel.
fn drain_append_group(
    rx: &std_mpsc::Receiver<WriterCommand>,
    jobs: &mut Vec<AppendJob>,
    group_bytes: &mut usize,
) -> Option<WriterCommand> {
    while jobs.len() < GROUP_COMMIT_MAX_JOBS && *group_bytes < GROUP_COMMIT_MAX_BYTES {
        match rx.try_recv() {
            Ok(WriterCommand::Append {
                batch,
                epoch,
                on_assigned,
                resp,
            }) => {
                *group_bytes += batch.len();
                jobs.push(AppendJob {
                    kind: AppendKind::Fresh {
                        batch,
                        epoch,
                        on_assigned,
                    },
                    resp,
                });
            }
            Ok(WriterCommand::AppendReplicated {
                batch,
                leader_epoch,
                record_epoch,
                resp,
            }) => {
                *group_bytes += batch.len();
                jobs.push(AppendJob {
                    kind: AppendKind::Replicated {
                        batch,
                        leader_epoch,
                        record_epoch,
                    },
                    resp,
                });
            }
            Ok(other) => return Some(other),
            Err(_) => return None,
        }
    }
    None
}

/// Runs `truncate` wrapped in the same `catch_unwind` defense-in-depth
/// `run_append_group` applies to appends, and sends its result (or
/// `WriterPoisoned` on a caught panic) to `resp`. A truncate that failed
/// partway poisoned the partition; the writer stops with it, since its
/// segment list and file handles may no longer describe the disk.
fn handle_truncate_command(
    dir: &Path,
    state: &PartitionState,
    handles: &mut WriterHandles,
    to_offset: u64,
    authority: Option<u32>,
    resp: std_mpsc::SyncSender<Result<u64>>,
) -> LoopControl {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        truncate(dir, state, handles, to_offset, authority)
    }));
    match result {
        Err(_) => {
            state.poisoned.store(true, Ordering::Release);
            tracing::error!(
                "partition writer thread panicked during truncate_to_offset; partition is now poisoned and accepts no further writes"
            );
            let _ = resp.send(Err(BusError::WriterPoisoned));
            LoopControl::Stop
        }
        Ok(r) => {
            let stop = r.is_err() && state.fsync_poisoned.load(Ordering::Acquire);
            let _ = resp.send(r);
            if stop {
                LoopControl::Stop
            } else {
                LoopControl::Continue
            }
        }
    }
}

/// Persists `partition.meta` and, on success, refreshes the writer's own
/// `last_meta_flush`/`last_persisted_hw` bookkeeping - shared between the
/// explicit `WriterCommand::PersistMeta` handler and the periodic
/// piggyback at the bottom of `writer_loop`'s main loop.
fn persist_meta_and_track(
    dir: &Path,
    state: &PartitionState,
    last_meta_flush: &mut Instant,
    last_persisted_hw: &mut u64,
) -> Result<()> {
    let _directory = state.directory()?;
    rewrite_epochs_if_dirty(dir, state)?;
    let result = persist_meta_now(dir, state);
    if result.is_ok() {
        *last_meta_flush = Instant::now();
        *last_persisted_hw = state.high_watermark.load(Ordering::Acquire);
    }
    result
}

/// Drives the partition's single writer thread. Every `WriterCommand`
/// (`Append`/`AppendReplicated`/`Truncate`/`PersistMeta`) passes through
/// this one channel and is handled here - the single point that serializes
/// `truncate_to_offset` against group commit (PLAN-M2 §4.2 M2-R3) and every
/// `partition.meta` write against every other one (`meta.rs`'s doc).
///
/// The 500 ms `partition.meta` persistence cadence (PLAN-M2 §1a) is
/// applied opportunistically right after whatever this loop iteration just
/// did, rather than on a dedicated timer thread: an idle writer (blocked in
/// `next_writer_command` below) has no in-flight `high_watermark` change to
/// miss, because every way `high_watermark` can change in this build
/// (`AppendReplicated`/`Truncate` applying a leader's frames, or a direct
/// `flush_meta`/`PersistMeta` call) itself keeps this thread busy - there
/// is no code path that advances `high_watermark` without also sending
/// this thread a command.
///
/// Unsynced data is different: under `Durability::FsyncInterval` the last
/// writes before a quiet period would otherwise stay unsynced until the next
/// command, roll or shutdown, so `next_writer_command` bounds its wait by
/// the fsync deadline (see `Durability::FsyncInterval`).
fn writer_loop(
    dir: PathBuf,
    roll_policy: RollPolicy,
    durability: Durability,
    rx: std_mpsc::Receiver<WriterCommand>,
    state: Arc<PartitionState>,
    mut handles: WriterHandles,
) {
    let mut unsynced_since: Option<Instant> = None;
    let mut last_meta_flush = Instant::now();
    let mut last_persisted_hw = state.high_watermark.load(Ordering::Acquire);
    // A simulation flushes the meta itself, on its own clock.
    let timed_meta_flush = !disk::is_simulated(&dir);

    loop {
        let first =
            match next_writer_command(&rx, durability, &state, &handles, &mut unsynced_since) {
                Some(cmd) => cmd,
                None => break,
            };

        let mut pending_control: Option<WriterCommand> = None;
        let control = match first {
            WriterCommand::Append {
                batch,
                epoch,
                on_assigned,
                resp,
            } => {
                let mut group_bytes = batch.len();
                let mut jobs = vec![AppendJob {
                    kind: AppendKind::Fresh {
                        batch,
                        epoch,
                        on_assigned,
                    },
                    resp,
                }];
                pending_control = drain_append_group(&rx, &mut jobs, &mut group_bytes);
                run_append_group(
                    &dir,
                    &roll_policy,
                    durability,
                    &state,
                    &mut handles,
                    &mut unsynced_since,
                    jobs,
                )
            }
            WriterCommand::AppendReplicated {
                batch,
                leader_epoch,
                record_epoch,
                resp,
            } => {
                let mut group_bytes = batch.len();
                let mut jobs = vec![AppendJob {
                    kind: AppendKind::Replicated {
                        batch,
                        leader_epoch,
                        record_epoch,
                    },
                    resp,
                }];
                pending_control = drain_append_group(&rx, &mut jobs, &mut group_bytes);
                run_append_group(
                    &dir,
                    &roll_policy,
                    durability,
                    &state,
                    &mut handles,
                    &mut unsynced_since,
                    jobs,
                )
            }
            WriterCommand::Truncate {
                to_offset,
                authority,
                resp,
            } => handle_truncate_command(&dir, &state, &mut handles, to_offset, authority, resp),
            WriterCommand::PersistMeta { resp } => {
                let result = persist_meta_and_track(
                    &dir,
                    &state,
                    &mut last_meta_flush,
                    &mut last_persisted_hw,
                );
                let _ = resp.send(result);
                LoopControl::Continue
            }
            WriterCommand::Fence { op, resp } => {
                let _ = resp.send(handle_fence_command(&dir, &state, op));
                LoopControl::Continue
            }
        };
        if matches!(control, LoopControl::Stop) {
            break;
        }

        // A non-append command `drain_append_group` pulled off the channel
        // while looking for more appends must still be handled this same
        // iteration - it was already removed from the channel and cannot
        // be put back.
        if let Some(cmd) = pending_control {
            let control = match cmd {
                WriterCommand::Truncate {
                    to_offset,
                    authority,
                    resp,
                } => {
                    handle_truncate_command(&dir, &state, &mut handles, to_offset, authority, resp)
                }
                WriterCommand::PersistMeta { resp } => {
                    let result = persist_meta_and_track(
                        &dir,
                        &state,
                        &mut last_meta_flush,
                        &mut last_persisted_hw,
                    );
                    let _ = resp.send(result);
                    LoopControl::Continue
                }
                WriterCommand::Fence { op, resp } => {
                    let _ = resp.send(handle_fence_command(&dir, &state, op));
                    LoopControl::Continue
                }
                WriterCommand::Append { .. } | WriterCommand::AppendReplicated { .. } => {
                    unreachable!("drain_append_group only ever hands back a non-append command")
                }
            };
            if matches!(control, LoopControl::Stop) {
                break;
            }
        }

        let hw_now = state.high_watermark.load(Ordering::Acquire);
        if timed_meta_flush
            && hw_now != last_persisted_hw
            && last_meta_flush.elapsed() >= META_PERSIST_INTERVAL
        {
            let _ =
                persist_meta_and_track(&dir, &state, &mut last_meta_flush, &mut last_persisted_hw);
        }
    }

    // Best-effort: persist whatever `high_watermark`/`leader_epoch` this
    // partition last knew (PLAN-M2 §1a: persisted "przy ... Drop" - every
    // shutdown path, including the panicked and fsync-poisoned ones,
    // `break`s down to here), then fsync so a clean shutdown leaves data
    // durable even under `Durability::Os`. A detached partition has written its
    // last: `close` did this part itself, and after `detach` the directory may
    // be another partition's.
    if let Ok(_directory) = state.directory() {
        persist_on_shutdown(&dir, &state);
    }
    let _ = handles.active_segment.fsync();
}

/// What a partition leaves in its small files when it ends in an orderly way.
/// Best effort: what is missing after it is what a crash would have left.
fn persist_on_shutdown(dir: &Path, state: &PartitionState) {
    if let Err(e) = rewrite_epochs_if_dirty(dir, state) {
        tracing::warn!(
            path = %dir.display(),
            error = %e,
            "failed to write partition.epochs on shutdown"
        );
    }
    if let Err(e) = persist_meta_now(dir, state) {
        tracing::warn!(
            path = %dir.display(),
            error = %e,
            "failed to persist partition.meta on shutdown"
        );
    }
}

/// Next command for the writer, or `None` once the channel is closed or an
/// interval fsync failed. Waits no longer than the `FsyncInterval` deadline
/// of the oldest unsynced write and runs that fsync when it comes due -
/// checked BEFORE receiving, so a writer kept busy by back-to-back commands
/// still fsyncs on time (a zero-timeout receive would hand it the next
/// command instead).
fn next_writer_command(
    rx: &std_mpsc::Receiver<WriterCommand>,
    durability: Durability,
    state: &PartitionState,
    handles: &WriterHandles,
    unsynced_since: &mut Option<Instant>,
) -> Option<WriterCommand> {
    loop {
        // `checked_add`: an interval too large for `Instant` (a
        // misconfigured `Duration::MAX`, say) means "never by timer" rather
        // than a panic on the writer thread; roll and shutdown still fsync.
        let deadline = match (durability, *unsynced_since) {
            (Durability::FsyncInterval(interval), Some(since)) => {
                match since.checked_add(interval) {
                    Some(deadline) => deadline,
                    None => return rx.recv().ok(),
                }
            }
            _ => return rx.recv().ok(),
        };
        let now = Instant::now();
        if now >= deadline {
            if matches!(
                sync_interval_tail(state, handles, unsynced_since),
                LoopControl::Stop
            ) {
                return None;
            }
            continue;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(cmd) => return Some(cmd),
            Err(std_mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std_mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

struct PartitionInner {
    state: Arc<PartitionState>,
    tx: Option<std_mpsc::SyncSender<WriterCommand>>,
    writer_thread: Option<JoinHandle<()>>,
    throttle_hint_ms: u32,
    /// Held for the partition's lifetime purely for its `Drop` effect:
    /// closing this file releases the OS-level advisory lock acquired in
    /// `Partition::open`, so a second `Partition::open` on the same
    /// directory can only succeed after this one is gone.
    _lock: File,
    /// The partition directory, for the small files kept beside the log.
    dir: PathBuf,
    /// Serialises `next_incarnation` and `store_set_change` among the handles
    /// of this partition; they share the temporary files those write. Other
    /// partitions are unaffected.
    incarnation_lock: parking_lot::Mutex<()>,
    /// One `rewrite_sealed_segment` at a time: two would write the same
    /// `.cleaned` files.
    rewrite_lock: parking_lot::Mutex<()>,
    /// What this open's crash recovery cut from the active segment
    /// (`Partition::recovery_report`).
    recovery_report: Option<RecoveryReport>,
    /// The files of cut bytes this open found (`Partition::saved_cut_files`).
    saved_cut_files: Vec<SavedCutFile>,
}

/// Upper bound `Drop for PartitionInner` waits for the writer thread to
/// finish its current group and return after the channel closes. Ordinary
/// shutdown (nothing in flight, or a group that is already mid-fsync)
/// returns in well under this; the bound only guards against a writer
/// thread wedged on a stuck disk, so dropping the last `Partition`/
/// `PartitionReader` clone (e.g. from a retention sweeper that opens a
/// partition just to read it) can never hang the caller's thread forever.
const WRITER_SHUTDOWN_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

impl Drop for PartitionInner {
    fn drop(&mut self) {
        // Dropping the sender closes the channel, which unblocks the
        // writer thread's receive as disconnected and ends its loop.
        self.tx.take();
        if let Some(handle) = self.writer_thread.take() {
            // `handle.join()` itself has no timeout, so a watcher thread
            // (not this one) blocks on it and reports back over a
            // `recv_timeout`-bounded channel. If the writer thread is
            // genuinely wedged, both it and this watcher leak rather than
            // making `Drop` - and therefore every caller dropping their
            // last handle - hang indefinitely. `_lock` (below, dropped
            // right after this method returns) is released either way, so
            // a fresh `Partition::open` on the same directory can proceed
            // even while a wedged writer thread is still leaked in the
            // background; that writer thread no longer holds the lock but
            // may still be mid-syscall against the directory's files, a
            // known, accepted risk of bounding the wait at all.
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let watcher = thread::Builder::new()
                .name("tentaflow-bus-partition-writer-join".into())
                .spawn(move || {
                    let _ = handle.join();
                    let _ = done_tx.send(());
                });
            if let Ok(watcher) = watcher {
                if done_rx.recv_timeout(WRITER_SHUTDOWN_JOIN_TIMEOUT).is_err() {
                    tracing::error!(
                        "partition writer thread did not exit within {WRITER_SHUTDOWN_JOIN_TIMEOUT:?} \
                         of shutdown; leaking it and its join watcher"
                    );
                } else {
                    let _ = watcher.join();
                }
            }
        }
    }
}

/// Sends a control command (`Truncate`/`PersistMeta`) to the writer
/// thread, blocking while its queue is full. std's `SyncSender::send` has
/// no Tokio awareness, so this never trips tokio's "cannot block from
/// within a runtime" panic; callers on a multi-thread worker still wrap the
/// whole exchange in `send_and_wait_via_writer_thread`.
fn send_writer_command_blocking(
    tx: &std_mpsc::SyncSender<WriterCommand>,
    cmd: WriterCommand,
) -> Result<()> {
    tx.send(cmd).map_err(|_| BusError::WriterClosed)
}

/// Runs `wait` (send `cmd` to the writer thread, then block on `resp_rx`
/// for its reply) either directly or wrapped in `tokio::task::
/// block_in_place`, depending on what - if anything - is currently driving
/// this thread.
///
/// This is the fix for a real bug (not a hypothetical one):
/// `Partition::truncate_to_offset`/`flush_meta`/`set_leader_epoch` are sync
/// fns with no async twin in the frozen contract (PLAN-M2 §1a), so a
/// caller already running on a Tokio task - `bus::replication::follower`'s
/// `Truncate`/`Hello` handling, in particular - has no way to avoid
/// calling them directly from async code. The previous implementation
/// waited via tokio's own `oneshot::Receiver::blocking_recv()`
/// (and `Sender::blocking_send()` for the send half), both of which panic
/// with "Cannot block the current thread from within a runtime" the moment
/// they detect *any* current Tokio runtime - current-thread flavor
/// included, not just multi-thread. The reply channel here is a plain
/// `std::sync::mpsc::SyncSender`/`Receiver` instead: neither has any
/// awareness of Tokio at all, so blocking on `Receiver::recv()` never
/// triggers that check, on any runtime or none.
///
/// What differs by runtime is only *how considerately* this blocks:
/// - No current Tokio runtime (a plain thread, e.g. most producers): block
///   directly. Nothing to be considerate of.
/// - A `current_thread` runtime (`#[tokio::test]`'s default flavor):
///   `block_in_place` is unavailable here - tokio documents it as a hard
///   panic on this flavor, since a `current_thread` runtime has exactly one
///   worker thread and nowhere to move other queued tasks to. Block
///   directly; the wait is bounded by the writer thread's own
///   responsiveness (an independent OS thread making progress the whole
///   time), so this stalls that runtime's other tasks for a short, bounded
///   window rather than risking a panic or a deadlock - an accepted
///   tradeoff for a rare, control-path-only API with no async twin.
/// - A `multi_thread` runtime: wrap the wait in `block_in_place`, so Tokio
///   moves this worker's other queued tasks to a different worker instead
///   of stalling them for the wait's duration - multi-thread runtimes have
///   somewhere else to put that work, so there is no reason not to ask for
///   it.
///
/// Never uses `Handle::block_on` (which panics identically to
/// `blocking_recv` when called from within a runtime, and for the same
/// reason) - only `block_in_place`, which is the API tokio provides
/// specifically to permit this pattern.
fn send_and_wait_via_writer_thread<T>(wait: impl FnOnce() -> Result<T>) -> Result<T> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(wait)
        }
        _ => wait(),
    }
}

/// A single partition: one directory of segments, one writer thread, many
/// independent readers. Cheaply `Clone`-able (Arc-backed); the writer thread
/// shuts down once the last clone is dropped.
#[derive(Clone)]
pub struct Partition {
    inner: Arc<PartitionInner>,
}

impl Partition {
    /// Opens (or creates) a partition directory. If the directory already
    /// holds segments, every segment but the last is trusted as sealed
    /// once it is shown to end where the next one begins (an index that
    /// stops short is rebuilt from the log, `check_sealed_end`); the last
    /// one is rescanned from byte 0 and truncated at the last batch with a
    /// valid, chain-consistent header and CRC (PLAN §2.2 crash recovery) -
    /// never below what the partition already reported durable under an
    /// fsync policy, where it refuses to open instead
    /// (`BusError::SegmentCorrupt`). Cut bytes that are not all zeros are
    /// saved beside the segment first, and the cut is reported
    /// (`recovery_report`); every file of such bytes in the directory is
    /// listed too (`saved_cut_files`).
    ///
    /// Refuses too while `partition.meta`, `partition.epochs` or `set-change`
    /// is there but cannot be read: only a missing file means that nothing was
    /// recorded. Nothing is changed in that case and the next open tries again.
    pub fn open(
        dir: impl AsRef<Path>,
        roll_policy: RollPolicy,
        durability: Durability,
        channel_capacity: usize,
    ) -> Result<Self> {
        // `RollPolicy::max_bytes` becomes a `u32` file position/offset-delta
        // on the wire (`.oidx`'s `file_pos`, PLAN §2.3's "segment ≤ 1 GiB,
        // więc u32 na pozycję wystarcza"); validate the policy once here
        // instead of silently truncating with `as u32` on the hot path.
        if roll_policy.max_bytes > u32::MAX as u64 {
            return Err(BusError::RollPolicyInvalid {
                max_bytes: roll_policy.max_bytes,
            });
        }

        let dir = dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(|e| BusError::io(&dir, e))?;

        // Exclusive directory lock, acquired before anything else touches
        // the directory's contents: a second `Partition::open` on the same
        // path (same or a different process) must fail fast instead of
        // racing the recovery scan/truncate against a live writer. Released
        // automatically when `PartitionInner` (and this `File`) drops.
        let lock_path = dir.join(".lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| BusError::io(&lock_path, e))?;
        lock_file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => BusError::PartitionLocked { path: dir.clone() },
            std::fs::TryLockError::Error(io_err) => BusError::io(&lock_path, io_err),
        })?;

        // Before any segment file is read: a sealed segment a crash caught
        // mid-rewrite is either the old one or the rewritten one again.
        segment::settle_rewrites(&dir)?;

        // Both sidecars before anything is changed: one that is there and
        // cannot be read refuses the open (`meta.rs`, `epochs.rs`).
        let persisted_meta = crate::meta::read_meta(&dir)?;
        let mut epochs = read_epochs(&dir)?;
        let set_change_path = crate::meta::set_change_path(&dir);
        let set_change_stored = persisted_meta.is_some_and(|meta| meta.set_change_stored)
            || set_change_path
                .try_exists()
                .map_err(|e| BusError::io(&set_change_path, e))?;
        // The offset below which this partition already reported records
        // durable, so recovery must not cut there. Under the fsync policies
        // every persisted watermark and committed offset was at or below a
        // fsynced log end (both are clamped to the published log end, which
        // moves only after the group's fsync), so bytes below it that no
        // longer read back are damage, not a torn write. `Os` and
        // `FsyncInterval` acknowledge before the fsync, and a crash may
        // legitimately take what they reported. A partition switched from
        // one of those to an fsync policy carries that older, looser
        // watermark into its first open under the new one.
        let durable_floor = match durability {
            Durability::FsyncBatch | Durability::FsyncBatchFull => {
                persisted_meta.map_or(0, |m| m.high_watermark.max(m.committed_offset.unwrap_or(0)))
            }
            Durability::Os | Durability::FsyncInterval(_) => 0,
        };

        let (base_offsets, mut saved_cut_files) = list_partition_files(&dir)?;
        let mut segments_state: Vec<Arc<SegmentDescriptor>> = Vec::new();
        let mut recovery_report = None;
        let active_segment;
        let active_offset_index;
        let active_time_index;
        let log_end_offset;

        if base_offsets.is_empty() {
            let seg = Segment::create_new(&dir, 0, prealloc_bytes(&roll_policy))?;
            let oidx = OffsetIndex::open_or_create(segment::offset_index_path(&dir, 0))?;
            let tidx = TimeIndex::open_or_create(segment::time_index_path(&dir, 0))?;
            segments_state.push(Arc::new(SegmentDescriptor {
                base_offset: 0,
                log_path: segment::log_path(&dir, 0),
                len: Arc::new(AtomicU64::new(0)),
                offset_entries: oidx.shared(),
                time_entries: tidx.shared(),
                reader_fd: Mutex::new(None),
            }));
            active_segment = seg;
            active_offset_index = oidx;
            active_time_index = tidx;
            log_end_offset = 0;
        } else {
            let last_base = base_offsets[base_offsets.len() - 1];

            // Every sealed segment must end where the next one begins.
            for pair in base_offsets.windows(2) {
                let (base_offset, next_base) = (pair[0], pair[1]);
                let seg = Segment::open_sealed(&dir, base_offset)?;
                check_segment_start(&seg, &dir, base_offset)?;
                let mut oidx =
                    OffsetIndex::open_or_create(segment::offset_index_path(&dir, base_offset))?;
                let mut tidx =
                    TimeIndex::open_or_create(segment::time_index_path(&dir, base_offset))?;
                check_sealed_end(&dir, &seg, &mut oidx, &mut tidx, next_base)?;
                segments_state.push(Arc::new(SegmentDescriptor {
                    base_offset,
                    log_path: segment::log_path(&dir, base_offset),
                    len: Arc::new(AtomicU64::new(seg.len())),
                    offset_entries: oidx.shared(),
                    time_entries: tidx.shared(),
                    reader_fd: Mutex::new(None),
                }));
            }

            let (seg, recovered, cut) =
                Segment::open_active_with_recovery(&dir, last_base, durable_floor)?;
            if let Some(report) = &cut {
                saved_cut_files.extend(report.side_file.clone().map(|path| SavedCutFile {
                    segment_base_offset: last_base,
                    cut_file_pos: report.cut_file_pos,
                    path,
                }));
            }
            recovery_report = cut;
            let mut oidx =
                OffsetIndex::open_or_create(segment::offset_index_path(&dir, last_base))?;
            let mut tidx = TimeIndex::open_or_create(segment::time_index_path(&dir, last_base))?;
            oidx.reset()?;
            tidx.reset()?;
            for rb in &recovered {
                let (offset, time) = index_entries(rb, last_base)?;
                oidx.append(offset)?;
                tidx.append(time)?;
            }
            segments_state.push(Arc::new(SegmentDescriptor {
                base_offset: last_base,
                log_path: segment::log_path(&dir, last_base),
                len: Arc::new(AtomicU64::new(seg.len())),
                offset_entries: oidx.shared(),
                time_entries: tidx.shared(),
                reader_fd: Mutex::new(None),
            }));

            // If the active segment's tail scan recovered nothing (it was
            // rolled just before a crash and never received a batch - the
            // segment file exists, empty, its own base_offset *is* its
            // filename), the only trustworthy source for the resulting
            // `log_end_offset` is that filename itself. The previous
            // fallback here read the *previous* sealed segment's `.oidx`
            // tail - but an `.oidx` written before rolls synced it can have
            // lost entries to a crash (`check_sealed_end` now rebuilds such
            // an index), so its last entry could report an offset *behind*
            // `last_base`, underflowing every subsequent offset-delta
            // computation. `last_base` is always correct
            // here and requires trusting nothing but the filename a prior
            // `roll()` (or this same `Partition::open`, for offset 0)
            // already committed to disk.
            log_end_offset = match recovered.last() {
                Some(last_rb) => last_rb.header.next_offset(),
                None => last_base,
            };

            active_segment = seg;
            active_offset_index = oidx;
            active_time_index = tidx;
        }
        saved_cut_files.sort_unstable();

        // `partition.meta` (M2, PLAN-M2 §1a / `meta.rs`): a missing file -
        // every partition written by M1, and a brand-new one before its
        // first roll/leader-epoch-change/persist - opens with `hw = leo`,
        // both the correct M1-compatibility fallback ("brak pliku → hw =
        // leo") and the correct steady state for a partition nobody ever
        // calls `set_high_watermark` on. A *present* file's `high_watermark`
        // is clamped to the freshly-recovered `log_end_offset` (never the
        // other way around): `log_end_offset` just came from this scan, the
        // only source of truth for it, so a persisted `hw` that somehow
        // exceeds it (should not happen - `set_high_watermark` itself
        // clamps to `leo` before every persist) still cannot make
        // `high_watermark` exceed `log_end_offset` on open. `leo_hint` is
        // never read into `log_end_offset` at all - see `meta.rs`'s doc.
        let initial_hw = match persisted_meta {
            Some(m) => m.high_watermark.min(log_end_offset),
            None => log_end_offset,
        };
        let initial_leader_epoch = persisted_meta.map(|m| m.leader_epoch).unwrap_or(0);
        // A file (or none) from before the committed offset existed says
        // nothing about what a majority holds - `hw` does not, under
        // `acks=leader` it is the leader's own log end. Zero only makes the
        // next leader re-feed more; anything higher could refuse a legitimate
        // reconciliation for good.
        let initial_committed = persisted_meta
            .and_then(|m| m.committed_offset)
            .unwrap_or(0)
            .min(log_end_offset);
        // Records past the recovered log end are gone (a crash between a cut
        // and the table's trim, or a torn tail); so are their epochs. A claim
        // at the log end stays (`epochs.rs`). When the file cannot be
        // rewritten, the next append does it first: the entry left there would
        // name the records that land at its offset.
        let mut epochs_dirty = false;
        if let Some(trimmed) = epochs.recovered_to(log_end_offset) {
            if let Err(e) = write_epochs(&dir, &trimmed) {
                epochs_dirty = true;
                tracing::warn!(
                    path = %dir.display(), error = %e,
                    "failed to rewrite partition.epochs trimmed to the recovered log end; \
                     retrying on the next write"
                );
            }
            epochs = trimmed;
        }

        let (leo_watch_tx, _leo_watch_rx) = tokio::sync::watch::channel(log_end_offset);
        let state = Arc::new(PartitionState {
            segments: RwLock::new(segments_state),
            log_end_offset: AtomicU64::new(log_end_offset),
            high_watermark: AtomicU64::new(initial_hw),
            hw_manual: AtomicBool::new(false),
            leader_epoch: AtomicU32::new(initial_leader_epoch),
            epochs: RwLock::new(epochs),
            epochs_dirty: AtomicBool::new(epochs_dirty),
            meta_dirty: AtomicBool::new(false),
            set_change_stored: AtomicBool::new(set_change_stored),
            leader_writes: AtomicU64::new(0),
            committed_offset: AtomicU64::new(initial_committed),
            leo_watch_tx,
            poisoned: AtomicBool::new(false),
            fsync_poisoned: AtomicBool::new(false),
            fsync_count: AtomicU64::new(0),
            truncations: AtomicU64::new(0),
            #[cfg(test)]
            fail_next_group_fsync: AtomicBool::new(false),
            detached: AtomicBool::new(false),
            directory: RwLock::new(()),
        });

        let (tx, rx) = std_mpsc::sync_channel(channel_capacity.max(1));
        let handles = WriterHandles {
            active_segment,
            active_offset_index,
            active_time_index,
        };
        let state_for_thread = Arc::clone(&state);
        let dir_for_thread = dir.clone();
        let writer_thread = thread::Builder::new()
            .name("tentaflow-bus-partition-writer".into())
            .spawn(move || {
                writer_loop(
                    dir_for_thread,
                    roll_policy,
                    durability,
                    rx,
                    state_for_thread,
                    handles,
                )
            })
            .map_err(|e| BusError::io(&dir, e))?;

        Ok(Partition {
            inner: Arc::new(PartitionInner {
                state,
                tx: Some(tx),
                writer_thread: Some(writer_thread),
                throttle_hint_ms: 5,
                _lock: lock_file,
                dir: dir.clone(),
                incarnation_lock: parking_lot::Mutex::new(()),
                rewrite_lock: parking_lot::Mutex::new(()),
                recovery_report,
                saved_cut_files,
            }),
        })
    }

    /// What crash recovery cut from the active segment when this partition
    /// was opened, `None` when it cut nothing. A cut is what a crash during
    /// an append normally leaves, but also what damage inside the log looks
    /// like when the persisted watermarks lag the acknowledgements, so it
    /// is an alarm for the operator: the report names the segment, the cut
    /// position, the file the cut bytes were saved in (none when they were
    /// all zeros) and whether an intact batch was found past the cut point,
    /// which a torn append never leaves. A replica gets what it lost from
    /// its leader. Fixed at open: a later open of the same directory
    /// reports only its own cut, so a crash before this report was acted on
    /// leaves only the saved file behind (`saved_cut_files`).
    pub fn recovery_report(&self) -> Option<&RecoveryReport> {
        self.inner.recovery_report.as_ref()
    }

    /// Every file of bytes crash recovery saved from a segment of this
    /// partition (`<base>.log.cut-<position>-<unix ms>`, beside the
    /// segment's log), this open's own cut included, ordered by segment and
    /// position: the lasting source of the alarm `recovery_report` raises
    /// for one open only. The engine removes such a file only with its
    /// segment (retention, a truncate); until then an operator removes it
    /// once handled, and every open lists it again. Listed at open, in the
    /// same directory listing that finds the segments, so a file removed
    /// since still shows here until the next open.
    pub fn saved_cut_files(&self) -> &[SavedCutFile] {
        &self.inner.saved_cut_files
    }

    /// The next value of a counter kept in this partition's directory that
    /// never goes down across opens, whatever the clock does: the larger of
    /// `floor` and the stored value plus one, stored before it is returned.
    /// A leader numbers its in-sync shrinks from it, so the numbers of a
    /// restarted leader of the same epoch all exceed the ones before. A read
    /// that fails is an error and leaves the stored value as it is; only one
    /// that is damaged starts again from `floor`, as nothing better is known.
    pub fn next_incarnation(&self, floor: u64) -> Result<u64> {
        // Two leader handles of one partition can seed at once (a rebuild
        // while the old handle still runs); they share the temporary file
        // below, so the read-increment-store runs one at a time.
        let _serial = self.inner.incarnation_lock.lock();
        let _directory = self.inner.state.directory()?;
        let path = self.inner.dir.join("leader-incarnation");
        let stored = match std::fs::read_to_string(&path) {
            Ok(text) => text.trim().parse::<u64>().unwrap_or_else(|e| {
                tracing::warn!(
                    path = %path.display(), error = %e,
                    "leader incarnation counter damaged, numbering from the clock"
                );
                0
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(BusError::io(path, e)),
        };
        let next = floor.max(stored.saturating_add(1));
        let tmp = self.inner.dir.join("leader-incarnation.tmp");
        crate::meta::replace_file(&self.inner.dir, &tmp, &path, next.to_string().as_bytes())?;
        Ok(next)
    }

    /// Records the replica-set change this copy agrees to (`payload`, opaque
    /// to the engine), in place of any earlier one. Durable once this
    /// returns; `meta::read_set_change` reads it back, also without opening
    /// the partition.
    pub fn store_set_change(&self, payload: &[u8]) -> Result<()> {
        let state = &self.inner.state;
        let _serial = self.inner.incarnation_lock.lock();
        // The file first: a crash in between leaves it readable, where a
        // marker without a file would read as an agreement that was lost. Both
        // before the directory is let go, so that a `close` coming next writes
        // the marker too.
        let first = {
            let _directory = state.directory()?;
            crate::meta::write_set_change(&self.inner.dir, payload)?;
            !state.set_change_stored.swap(true, Ordering::AcqRel)
        };
        if first {
            if let Err(e) = self.flush_meta() {
                state.set_change_stored.store(false, Ordering::Release);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Submits one already-built batch to the single writer. Blocks the
    /// calling *thread* (not just the async task - see `append_batch_async`
    /// for a Tokio-friendly version) until the writer durably (per the
    /// configured `Durability`) appends it and reports back - never blocks
    /// on a full channel, returning `Throttled` instead (PLAN §5.3.7). The
    /// returned `Throttled` carries the batch back so a retrying caller
    /// does not have to keep its own clone.
    ///
    /// Returns `BusError::PartitionPoisoned` once a prior group's fsync has
    /// failed for a batch that landed on a segment already rolled away
    /// within that same group: those bytes are durable (the roll itself
    /// fsyncs the outgoing segment), but nothing safe can publish their
    /// offset after the fact, and leaving the partition open would let the
    /// *next* append reuse that unpublished offset for different bytes.
    /// Every append fails this way until the directory is reopened -
    /// `Partition::open`'s crash recovery only re-validates the tail of the
    /// last segment, so it naturally forgets the unpublished batch and
    /// resumes cleanly from the last group that was fully published.
    pub fn append_batch(&self, batch: Bytes) -> Result<AppendResult> {
        self.append_blocking(batch, None, None)
    }

    /// `append_batch` for a write a replication coordinator admitted as the
    /// leader of `epoch`: it lands only while this partition still
    /// recognizes that term, and its records are recorded as written in it.
    /// A newer leader's `Hello` or a step-down that raised the partition's
    /// epoch between the admission and this append refuses it with
    /// `BusError::LeaderEpochStale` - otherwise it would sit in a log that
    /// now belongs to another term, stamped as if it did.
    pub fn append_batch_as_leader(&self, batch: Bytes, epoch: u32) -> Result<AppendResult> {
        self.append_blocking(batch, Some(epoch), None)
    }

    /// `append_batch` / `append_batch_as_leader` (`epoch`) that also runs
    /// `on_assigned` on the writer thread with the batch's base offset, after
    /// the batch landed and its group is durable and before anything that
    /// follows the log (a replication feeder) can see it. The hook runs only
    /// for a batch that succeeds: never for one that is refused or whose write
    /// or group fsync fails.
    pub fn append_batch_hooked(
        &self,
        batch: Bytes,
        epoch: Option<u32>,
        on_assigned: AssignedHook,
    ) -> Result<AppendResult> {
        self.append_blocking(batch, epoch, Some(on_assigned))
    }

    fn append_blocking(
        &self,
        batch: Bytes,
        epoch: Option<u32>,
        on_assigned: Option<AssignedHook>,
    ) -> Result<AppendResult> {
        if self.inner.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if self.inner.state.poisoned.load(Ordering::Acquire) {
            return Err(BusError::WriterPoisoned);
        }
        if self.inner.state.fsync_poisoned.load(Ordering::Acquire) {
            return Err(BusError::PartitionPoisoned);
        }
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = oneshot::channel();
        match tx.try_send(WriterCommand::Append {
            batch,
            epoch,
            on_assigned,
            resp: resp_tx,
        }) {
            Ok(()) => {}
            Err(std_mpsc::TrySendError::Full(cmd)) => {
                let batch = match cmd {
                    WriterCommand::Append { batch, .. } => batch,
                    _ => unreachable!("this call only ever sends WriterCommand::Append"),
                };
                return Err(BusError::Throttled {
                    retry_after_ms: self.inner.throttle_hint_ms,
                    batch,
                });
            }
            Err(std_mpsc::TrySendError::Disconnected(_)) => return Err(BusError::WriterClosed),
        }
        resp_rx
            .blocking_recv()
            .map_err(|_| BusError::WriterClosed)?
    }

    /// Async counterpart to `append_batch`: submission (`try_send`) is
    /// still non-blocking and throttles exactly like the
    /// sync path, but waiting for the writer's ack goes through the
    /// `oneshot::Receiver` future instead of `blocking_recv()`, so this is
    /// safe to call from a Tokio task without `spawn_blocking` - unlike
    /// `append_batch`, whose `blocking_recv()` panics if driven directly on
    /// a runtime worker thread.
    pub async fn append_batch_async(&self, batch: Bytes) -> Result<AppendResult> {
        if self.inner.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if self.inner.state.poisoned.load(Ordering::Acquire) {
            return Err(BusError::WriterPoisoned);
        }
        if self.inner.state.fsync_poisoned.load(Ordering::Acquire) {
            return Err(BusError::PartitionPoisoned);
        }
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = oneshot::channel();
        match tx.try_send(WriterCommand::Append {
            batch,
            epoch: None,
            on_assigned: None,
            resp: resp_tx,
        }) {
            Ok(()) => {}
            Err(std_mpsc::TrySendError::Full(cmd)) => {
                let batch = match cmd {
                    WriterCommand::Append { batch, .. } => batch,
                    _ => unreachable!("this call only ever sends WriterCommand::Append"),
                };
                return Err(BusError::Throttled {
                    retry_after_ms: self.inner.throttle_hint_ms,
                    batch,
                });
            }
            Err(std_mpsc::TrySendError::Disconnected(_)) => return Err(BusError::WriterClosed),
        }
        resp_rx.await.map_err(|_| BusError::WriterClosed)?
    }

    pub fn log_end_offset(&self) -> u64 {
        self.inner.state.log_end_offset.load(Ordering::Acquire)
    }

    /// Whether a failure left this handle unsure of what is on the disk
    /// (`BusError::PartitionPoisoned`, `WriterPoisoned`). It takes nothing more,
    /// and where its log ends is no longer evidence of anything.
    pub fn has_stopped(&self) -> bool {
        self.inner.state.poisoned.load(Ordering::Acquire)
            || self.inner.state.fsync_poisoned.load(Ordering::Acquire)
    }

    /// How many fsyncs of the active segment the writer has completed -
    /// one per group under the per-batch policies, one per timer tick under
    /// `Durability::FsyncInterval`. An fsync counted after an append was
    /// acknowledged covers that append.
    pub fn fsync_count(&self) -> u64 {
        self.inner.state.fsync_count.load(Ordering::Relaxed)
    }

    /// How many truncations have discarded records from this partition
    /// since it was opened. An offset observed before and after with the
    /// count unchanged still names the same record; a changed count means
    /// the log may have been cut below it and regrown with different bytes.
    pub fn truncation_count(&self) -> u64 {
        self.inner.state.truncations.load(Ordering::Acquire)
    }

    /// The offset up to which records are visible to consumers (PLAN-M2
    /// §1a). Backed by its own atomic rather than aliasing
    /// `log_end_offset` - see `PartitionState::high_watermark`'s doc for
    /// how it stays equal to `log_end_offset` when no
    /// `ReplicationCoordinator` is active (RF=1, M1 behavior unchanged).
    pub fn high_watermark(&self) -> u64 {
        self.inner.state.high_watermark.load(Ordering::Acquire)
    }

    /// Advances `high_watermark`, never past `log_end_offset` and never
    /// backwards (K-M2-1: `hw` is monotonic and persisted, never
    /// regresses). Returns the value actually in effect after the call
    /// (which may be lower than `hw` if it was clamped, or unchanged if
    /// `hw` was already at or ahead of it). Works under either
    /// `HwTracking` mode - this call itself is always the caller's
    /// explicit request, distinct from the writer thread's own
    /// `FollowLeo` auto-advance (`process_group`).
    pub fn set_high_watermark(&self, hw: u64) -> u64 {
        let leo = self.log_end_offset();
        let clamped = hw.min(leo);
        self.inner
            .state
            .high_watermark
            .fetch_max(clamped, Ordering::AcqRel);
        // Postcondition, hard: `hw <= log_end_offset` on return. A no-op in
        // steady state, and it closes the one interleaving
        // `truncate_to_offset_for_leader_authority` opens - a still-live
        // stream from the superseded leader that read `leo` BEFORE the
        // truncate and lands its `fetch_max` AFTER it would otherwise put the
        // phantom watermark straight back.
        self.inner
            .state
            .high_watermark
            .fetch_min(self.log_end_offset(), Ordering::AcqRel);
        self.inner.state.high_watermark.load(Ordering::Acquire)
    }

    /// Switches how `high_watermark` is advanced (M2, PLAN-M2 §1a - see
    /// `HwTracking`'s doc). A `ReplicationCoordinator` calls this with
    /// `Manual` once this partition has a real leader/follower role, and
    /// never switches back to `FollowLeo` for the lifetime of that role.
    pub fn set_hw_tracking(&self, mode: HwTracking) {
        self.inner
            .state
            .hw_manual
            .store(mode == HwTracking::Manual, Ordering::Release);
    }

    /// The current `HwTracking` mode - `FollowLeo` until a
    /// `ReplicationCoordinator` calls `set_hw_tracking(Manual)`.
    pub fn hw_tracking(&self) -> HwTracking {
        if self.inner.state.hw_manual.load(Ordering::Acquire) {
            HwTracking::Manual
        } else {
            HwTracking::FollowLeo
        }
    }

    /// The leader epoch this partition currently recognizes. `0` until a
    /// `ReplicationCoordinator` calls `set_leader_epoch` (PLAN-M2 §1a).
    pub fn leader_epoch(&self) -> u32 {
        self.inner.state.leader_epoch.load(Ordering::Acquire)
    }

    /// Where this log ends: the epoch its last record was written in, or of
    /// the claim it ends in (`epochs.rs`), `0` for a log with no recorded
    /// epoch; and `log_end_offset`. What elections rank logs by, so the two
    /// are read as one: taken apart, around a truncate, they could name a log
    /// longer than the records of that epoch ever were.
    pub fn log_end(&self) -> (u32, u64) {
        let epochs = self.inner.state.epochs.read();
        let log_end = self.log_end_offset();
        (epochs.epoch_at(log_end), log_end)
    }

    /// The epoch of `log_end`.
    pub fn log_epoch(&self) -> u32 {
        self.log_end().0
    }

    /// `log_end` without a claim (`epochs.rs`): the epoch of this log's last
    /// record, `0` for an empty log, and `log_end_offset`. Two logs whose last
    /// records share an epoch agree up to the shorter one's end, which is
    /// what a leader reconciling a follower's log compares.
    pub fn record_end(&self) -> (u32, u64) {
        let epochs = self.inner.state.epochs.read();
        let log_end = self.log_end_offset();
        let epoch = log_end
            .checked_sub(1)
            .map_or(0, |last| epochs.epoch_at(last));
        (epoch, log_end)
    }

    /// The epoch of `record_end`.
    pub fn record_epoch(&self) -> u32 {
        self.record_end().0
    }

    /// Which epochs the records from the one right below `offset` on were
    /// written in, as `(epoch, first offset)` (`EpochTable::records_from`), and
    /// `log_end_offset`, read as one. What a replica tells its leader, which
    /// looks for the place where the two logs part.
    pub fn record_epochs_from(&self, offset: u64) -> (Vec<(u32, u64)>, u64) {
        let epochs = self.inner.state.epochs.read();
        let log_end = self.log_end_offset();
        (epochs.records_from(offset, log_end), log_end)
    }

    /// Stamps a claim (`epochs.rs`) that this log is a prefix of the chain
    /// of `epoch`'s leader and ends where that leader's own records begin,
    /// at `at`. Only a replica that knows it: the serving leader of `epoch`
    /// for its own log, or a follower whose log that leader has reconciled
    /// and fed up to `at`. A no-op unless the log ends at `at`, `epoch` is
    /// exactly the recognized leader epoch and the log names no epoch at or
    /// past it. Returns whether the log now names `epoch` or a later one.
    pub fn confirm_epoch(&self, epoch: u32, at: u64) -> Result<bool> {
        self.fence(FenceOp::ClaimEpoch { epoch, at })?;
        Ok(self.log_epoch() >= epoch)
    }

    /// The epoch the record at `offset` was first written in; `0` when
    /// nothing is recorded for it.
    pub fn epoch_at(&self, offset: u64) -> u32 {
        self.inner.state.epochs.read().epoch_at(offset)
    }

    /// Where the records of `epoch` lie in this log, as `[start, end)`, if it
    /// has an entry for it (`EpochTable::span_of`). What a leader answers a
    /// follower asking where the last epoch of its own log ends.
    pub fn epoch_span(&self, epoch: u32) -> Option<(u64, u64)> {
        let log_end = self.log_end_offset();
        self.inner.state.epochs.read().span_of(epoch, log_end)
    }

    /// The offset of the first record written in `epoch`, if this log has
    /// one.
    pub fn epoch_start(&self, epoch: u32) -> Option<u64> {
        self.inner.state.epochs.read().start_of(epoch)
    }

    /// The offset below which every record is on a majority of the replica
    /// set - see `PartitionState::committed_offset`.
    pub fn committed_offset(&self) -> u64 {
        self.inner.state.committed_offset.load(Ordering::Acquire)
    }

    /// Raises `committed_offset`, never past `log_end_offset` and never
    /// backwards. Returns the value in effect after the call. Same
    /// postcondition dance as `set_high_watermark`, for the same truncate
    /// interleaving.
    pub fn set_committed_offset(&self, committed: u64) -> u64 {
        let state = &self.inner.state;
        state
            .committed_offset
            .fetch_max(committed.min(self.log_end_offset()), Ordering::AcqRel);
        state
            .committed_offset
            .fetch_min(self.log_end_offset(), Ordering::AcqRel);
        state.committed_offset.load(Ordering::Acquire)
    }

    /// Advances the recognized leader epoch. Monotonic: rejects an `epoch`
    /// older than the one already stored with `LeaderEpochStale` instead of
    /// silently ignoring it, so a caller driving an election (wave 1, agent
    /// EL) learns immediately that it lost a race rather than believing its
    /// stale epoch was accepted. Epoch changes are rare (one per failover),
    /// so this persists meta immediately rather than waiting for the next
    /// periodic flush - `flush_meta`'s doc explains what "persist" means in
    /// this build.
    ///
    /// Compared and raised on the writer thread, like the raise a leader
    /// write performs (`append_batch_as_leader`): two raises can never
    /// interleave into a lower epoch, and no write admitted in an older term
    /// can pass its check after this returns.
    pub fn set_leader_epoch(&self, epoch: u32) -> Result<()> {
        self.fence(FenceOp::RaiseEpoch(epoch))
    }

    /// A leader handle of this partition is live: leader writes are open
    /// until every handle that opened them has closed them. Until then - and
    /// after - `append_batch_as_leader` refuses with
    /// `BusError::LeaderWritesClosed`.
    pub fn open_leader_writes(&self) {
        self.inner
            .state
            .leader_writes
            .fetch_add(1, Ordering::AcqRel);
    }

    /// A leader handle stopped; call exactly once per `open_leader_writes`.
    /// When it was the last one, no write admitted as leader lands once this
    /// returns, whatever its epoch - a leader fenced by an equal-epoch claim
    /// keeps its epoch number, so that alone cannot stop it.
    pub fn close_leader_writes(&self) -> Result<()> {
        self.fence(FenceOp::CloseLeaderWrites)
    }

    fn fence(&self, op: FenceOp) -> Result<()> {
        if let FenceOp::RaiseEpoch(_) = op {
            if self.inner.state.detached.load(Ordering::Acquire) {
                // Nothing of this partition writes into the directory any
                // more (`end`), so the raise could not be made durable. A
                // raise that only lived in memory would be a vote promised
                // while the instance stops and forgotten by the restart:
                // refused instead, and the caller promises nothing.
                return Err(BusError::PartitionDetached);
            }
        }
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = std_mpsc::sync_channel(1);
        send_and_wait_via_writer_thread(move || {
            send_writer_command_blocking(tx, WriterCommand::Fence { op, resp: resp_tx })?;
            resp_rx.recv().map_err(|_| BusError::WriterClosed)?
        })
    }

    /// Follower-side append (PLAN-M2 §1a): the leader has already assigned
    /// `expected_base_offset` and the batch's own header carries that same
    /// offset, so unlike `append_batch` this call must not silently land at
    /// a different position, and unlike `append_batch` it never
    /// re-serializes the batch - no `patch_base_offset` call, `batch` is
    /// written to disk exactly as received.
    ///
    /// `check_replicated_preconditions` is a fast-fail check against this
    /// partition's *currently visible* `log_end_offset`/`leader_epoch`,
    /// run before ever touching the writer thread; the authoritative check
    /// (against the batch's own `header.base_offset` and the writer's
    /// actual cursor at the moment this command is processed) runs inside
    /// `append_one` on the writer thread itself, which is what actually
    /// decides `OffsetMismatch`/`LeaderEpochStale` under concurrency - see
    /// its doc. `high_watermark` is left untouched either way (`Landed::
    /// skip_hw`): a follower's own append landing is not evidence of
    /// quorum.
    pub fn append_replicated(
        &self,
        batch: Bytes,
        expected_base_offset: u64,
        leader_epoch: u32,
        record_epoch: u32,
    ) -> Result<AppendResult> {
        self.check_replicated_preconditions(expected_base_offset, leader_epoch)?;
        check_replicated_batch(&batch)?;
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = oneshot::channel();
        match tx.try_send(WriterCommand::AppendReplicated {
            batch,
            leader_epoch,
            record_epoch,
            resp: resp_tx,
        }) {
            Ok(()) => {}
            Err(std_mpsc::TrySendError::Full(cmd)) => {
                let batch = match cmd {
                    WriterCommand::AppendReplicated { batch, .. } => batch,
                    _ => unreachable!("this call only ever sends WriterCommand::AppendReplicated"),
                };
                return Err(BusError::Throttled {
                    retry_after_ms: self.inner.throttle_hint_ms,
                    batch,
                });
            }
            Err(std_mpsc::TrySendError::Disconnected(_)) => return Err(BusError::WriterClosed),
        }
        resp_rx
            .blocking_recv()
            .map_err(|_| BusError::WriterClosed)?
    }

    /// Async twin of `append_replicated` - see `append_batch_async` for why
    /// the sync/async split exists.
    pub async fn append_replicated_async(
        &self,
        batch: Bytes,
        expected_base_offset: u64,
        leader_epoch: u32,
        record_epoch: u32,
    ) -> Result<AppendResult> {
        self.check_replicated_preconditions(expected_base_offset, leader_epoch)?;
        check_replicated_batch(&batch)?;
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = oneshot::channel();
        match tx.try_send(WriterCommand::AppendReplicated {
            batch,
            leader_epoch,
            record_epoch,
            resp: resp_tx,
        }) {
            Ok(()) => {}
            Err(std_mpsc::TrySendError::Full(cmd)) => {
                let batch = match cmd {
                    WriterCommand::AppendReplicated { batch, .. } => batch,
                    _ => unreachable!("this call only ever sends WriterCommand::AppendReplicated"),
                };
                return Err(BusError::Throttled {
                    retry_after_ms: self.inner.throttle_hint_ms,
                    batch,
                });
            }
            Err(std_mpsc::TrySendError::Disconnected(_)) => return Err(BusError::WriterClosed),
        }
        resp_rx.await.map_err(|_| BusError::WriterClosed)?
    }

    /// Shared precondition check for both `append_replicated` variants:
    /// the offset the leader assigned must be exactly this partition's
    /// current `log_end_offset` (a gap or overlap means a frame was lost
    /// or reordered - `OffsetMismatch`), and the leader's epoch must not be
    /// older than the one this partition already recognizes
    /// (`LeaderEpochStale`). Also checks `poisoned`/`fsync_poisoned` up
    /// front, matching `append_batch`'s guards, since both `append_replicated`
    /// variants build their own `WriterCommand` directly instead of
    /// delegating to `append_batch`.
    fn check_replicated_preconditions(
        &self,
        expected_base_offset: u64,
        leader_epoch: u32,
    ) -> Result<()> {
        if self.inner.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if self.inner.state.poisoned.load(Ordering::Acquire) {
            return Err(BusError::WriterPoisoned);
        }
        if self.inner.state.fsync_poisoned.load(Ordering::Acquire) {
            return Err(BusError::PartitionPoisoned);
        }
        let leo = self.log_end_offset();
        if expected_base_offset != leo {
            return Err(BusError::OffsetMismatch {
                expected: leo,
                got: expected_base_offset,
            });
        }
        let have = self.inner.state.leader_epoch.load(Ordering::Acquire);
        if leader_epoch < have {
            return Err(BusError::LeaderEpochStale {
                have,
                got: leader_epoch,
            });
        }
        Ok(())
    }

    /// Truncates the log tail down to `to_offset` (PLAN-M2 §1a): a follower
    /// promoted past a former leader's un-replicated tail, or an old
    /// leader rejoining after a failover, discards offsets beyond the new
    /// leader's chain. Always refuses to truncate below `high_watermark`
    /// (`TruncateBelowHighWatermark`) - those records may already be
    /// visible to a consumer. Returns the resulting `log_end_offset`
    /// (unchanged if `to_offset` was already `>= log_end_offset`).
    ///
    /// Executed as `WriterCommand::Truncate` on the writer thread - see
    /// `truncate`'s doc - so it can never race a concurrent group commit
    /// (PLAN-M2 §4.2 M2-R3). The check here against the currently-visible
    /// `high_watermark` is a fast-fail convenience only: `hw` never
    /// decreases (K-M2-1), so the writer's own re-check can only ever be
    /// *stricter*, never let through something this one would have refused.
    ///
    /// Synchronous with no async twin (frozen contract): callers already
    /// on a Tokio task (`bus::replication::follower`) call this directly,
    /// so the wait for the writer's reply is runtime-aware - see
    /// `send_and_wait_via_writer_thread`'s doc for exactly what that means
    /// and why it never panics.
    pub fn truncate_to_offset(&self, to_offset: u64) -> Result<u64> {
        if self.inner.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if self.inner.state.poisoned.load(Ordering::Acquire) {
            return Err(BusError::WriterPoisoned);
        }
        if self.inner.state.fsync_poisoned.load(Ordering::Acquire) {
            return Err(BusError::PartitionPoisoned);
        }
        let hw = self.high_watermark();
        if to_offset < hw {
            return Err(BusError::TruncateBelowHighWatermark { hw, to: to_offset });
        }
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = std_mpsc::sync_channel(1);
        send_and_wait_via_writer_thread(move || {
            send_writer_command_blocking(
                tx,
                WriterCommand::Truncate {
                    to_offset,
                    authority: None,
                    resp: resp_tx,
                },
            )?;
            resp_rx.recv().map_err(|_| BusError::WriterClosed)?
        })
    }

    /// `truncate_to_offset` for the one caller allowed to lower
    /// `high_watermark`: `bus::replication::follower`, applying a
    /// `ReplFrame::Truncate` from the leader of `leader_epoch`, whose `Hello`
    /// this partition has already accepted. What is left keeps the epochs its
    /// records were written in (`epochs.rs`).
    ///
    /// Refused with `BusError::LeaderEpochStale`, on the writer thread, once
    /// the partition recognizes a later leader: what lies above `to_offset`
    /// may be that one's, fed and acknowledged since.
    ///
    /// It never goes below `committed_offset`
    /// (`BusError::TruncateBelowCommitted`): those records are on a
    /// majority, and a leader asking to cut them lacks acknowledged writes.
    ///
    /// K-M2-1 makes `high_watermark` monotonic, and everywhere else it stays
    /// so. Here it is qualified to "monotonic within a leadership lineage",
    /// because this call is the moment the replica adopts a DIFFERENT lineage:
    ///
    /// (a) A follower's `high_watermark` is replication bookkeeping, not a
    ///     read contract. Consumption is leader-only - `bus::check_leader_role`
    ///     refuses `open_consumer`/`fetch`/`commit` on any non-Leader role -
    ///     so no consumer's position is retracted. Read-only admin views
    ///     (`peek`, `peek_runs`, the DLQ list) do run on a follower, but they
    ///     stop at `min(high_watermark, committed_offset)`, which this call
    ///     never cuts below (`TruncateBelowCommitted`), and they rerun a page
    ///     when `truncation_count` changed while it was read.
    /// (b) The accepted leader's log IS the authority, and the records above
    ///     `to_offset` are deleted either way. Refusing to lower `hw` does not
    ///     preserve them; it only leaves the replica permanently unable to
    ///     rejoin, because every later `Truncate` fails the same check.
    ///     Measured as a terminal `c_leo=7 c_hw=7` in
    ///     `tests/bus_replication_three_node.rs`.
    /// (c) Crash safety is structural, not incidental: `Partition::open`
    ///     clamps the persisted watermark with `high_watermark.min(
    ///     log_end_offset)`, so a crash between the segment work and the meta
    ///     flush still reopens at the lower watermark.
    ///
    /// Leader-side callers must never use this - a leader lowering its own
    /// `hw` really would un-commit acknowledged data.
    pub fn truncate_to_offset_for_leader_authority(
        &self,
        to_offset: u64,
        leader_epoch: u32,
    ) -> Result<u64> {
        if self.inner.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if self.inner.state.poisoned.load(Ordering::Acquire) {
            return Err(BusError::WriterPoisoned);
        }
        if self.inner.state.fsync_poisoned.load(Ordering::Acquire) {
            return Err(BusError::PartitionPoisoned);
        }
        // No `high_watermark` fast-fail: lowering it is the point.
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = std_mpsc::sync_channel(1);
        send_and_wait_via_writer_thread(move || {
            send_writer_command_blocking(
                tx,
                WriterCommand::Truncate {
                    to_offset,
                    authority: Some(leader_epoch),
                    resp: resp_tx,
                },
            )?;
            resp_rx.recv().map_err(|_| BusError::WriterClosed)?
        })
    }

    /// Subscribes to `log_end_offset` changes without polling - the
    /// replication feeder (wave 1, agent RL) `select!`s on this instead of
    /// spinning on `log_end_offset()`. Published by the writer thread right
    /// after `log_end_offset` itself (see `process_group`), so a change
    /// observed here always has its bytes already durable (post-fsync) and
    /// visible to readers - a leader driven by this watch can never ship
    /// bytes that could still be rolled back by a later fsync failure in
    /// the same group.
    pub fn subscribe_leo(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.state.leo_watch_tx.subscribe()
    }

    /// Persists `high_watermark`/`leader_epoch` to `partition.meta`
    /// (`meta.rs`) immediately, via `WriterCommand::PersistMeta` - routed
    /// through the writer thread (like every other `partition.meta` write:
    /// `roll()`, the writer's own shutdown/periodic paths) so concurrent
    /// callers can never race the same tmp path. A no-op for an already-
    /// `detach()`ed partition (nothing left worth persisting, and the
    /// directory may be about to disappear).
    ///
    /// Synchronous with no async twin (`set_leader_epoch` calls this
    /// directly for the same reason) - see `truncate_to_offset`'s doc and
    /// `send_and_wait_via_writer_thread`'s for why calling this from a
    /// Tokio task is safe.
    pub fn flush_meta(&self) -> Result<()> {
        if self.inner.state.detached.load(Ordering::Acquire) {
            return Ok(());
        }
        let tx = self.inner.tx.as_ref().ok_or(BusError::WriterClosed)?;
        let (resp_tx, resp_rx) = std_mpsc::sync_channel(1);
        send_and_wait_via_writer_thread(move || {
            send_writer_command_blocking(tx, WriterCommand::PersistMeta { resp: resp_tx })?;
            match resp_rx.recv().map_err(|_| BusError::WriterClosed)? {
                // Detached meanwhile: the same no-op.
                Err(BusError::PartitionDetached) => Ok(()),
                flushed => flushed,
            }
        })
    }

    pub fn open_reader(&self) -> PartitionReader {
        PartitionReader {
            state: Arc::clone(&self.inner.state),
        }
    }

    /// The oldest offset any reader can currently fetch: the current oldest
    /// segment's `base_offset`. Retention only ever deletes whole sealed
    /// segments oldest-first, so this is exactly the floor
    /// `fetch_from_offset` enforces, and callers (e.g. a consumer deciding
    /// whether to reset to "earliest" after `OffsetOutOfRange`) can read it
    /// without provoking that error themselves.
    pub fn earliest_offset(&self) -> u64 {
        self.inner
            .state
            .segments
            .read()
            .first()
            .map(|s| s.base_offset)
            .unwrap_or(0)
    }

    /// Every rolled (immutable) segment, oldest first - the active segment
    /// (still receiving writes) is deliberately excluded. Retention (PLAN
    /// §2.5 "usuwanie CAŁYCH zamkniętych segmentów") only ever inspects and
    /// deletes from this list, so a delete can never race the writer's own
    /// in-flight append.
    pub fn sealed_segments(&self) -> Vec<SealedSegmentInfo> {
        let segments = self.inner.state.segments.read();
        segments
            .iter()
            .take(segments.len().saturating_sub(1))
            .map(|desc| SealedSegmentInfo {
                base_offset: desc.base_offset,
                len: desc.len.load(Ordering::Acquire),
                log_path: desc.log_path.clone(),
            })
            .collect()
    }

    /// The still-growing active segment's current on-disk (logical) length
    /// in bytes - the byte-count counterpart to `sealed_segments()`, which
    /// deliberately excludes it. A caller wanting this partition's total
    /// log size on disk needs `sealed_segments().iter().map(|s| s.len).sum::<u64>()
    /// + active_segment_len()`; `sealed_segments()` alone is only a lower
    /// bound (`SealedSegmentInfo`'s doc used to warn about exactly this: a
    /// partition below its first roll always reported `0` even with real
    /// data on disk - M1-R2 review N-6). Reads the same live `AtomicU64`
    /// the writer thread publishes after every append
    /// (`process_group`), so this is always up to date, never a stale
    /// snapshot from partition-open time. `0` for a not-yet-existent
    /// partition is impossible: every `Partition` always has at least one
    /// segment (`Partition::open`'s own invariant).
    pub fn active_segment_len(&self) -> u64 {
        self.inner
            .state
            .segments
            .read()
            .last()
            .map(|desc| desc.len.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    /// Physically deletes one sealed segment's log file and its `.oidx`/
    /// `.tidx` siblings, with any bytes crash recovery once cut from it and
    /// saved beside it (`<base>.log.cut-*`), then drops it from the
    /// in-memory segment list.
    /// Refuses to touch the active segment or a `base_offset` that is not
    /// currently sealed (PLAN §2.5 "nigdy: aktywny segment"): the caller
    /// (retention.rs) is expected to have already filtered by
    /// `sealed_segments()`, but this is re-checked here so a caller bug can
    /// never corrupt live data. The files go in the order
    /// `segment::delete_segment_files` gives, a pending rewrite finished
    /// first so a crash cannot bring back what it removed, and the segment
    /// leaves the list only once its log is gone: a failure on the way
    /// leaves it listed, as it still is on disk, and retention tries again.
    pub fn delete_sealed_segment(&self, base_offset: u64) -> Result<()> {
        let _directory = self.inner.state.directory()?;
        let mut segments = self.inner.state.segments.write();
        if segments.len() <= 1 {
            return Err(BusError::SegmentNotDeletable {
                base_offset,
                reason: "partition has no sealed segments",
            });
        }
        let idx = segments
            .iter()
            .position(|d| d.base_offset == base_offset)
            .ok_or(BusError::SegmentNotDeletable {
                base_offset,
                reason: "not a known segment of this partition",
            })?;
        if idx == segments.len() - 1 {
            return Err(BusError::SegmentNotDeletable {
                base_offset,
                reason: "refusing to delete the active segment",
            });
        }
        segment::delete_segment_files(&self.inner.dir, base_offset)?;
        segments.remove(idx);
        Ok(())
    }

    /// Rewrites one sealed segment without the records `keep` rejects -
    /// called with each record's absolute offset - so no reader, later open
    /// or follower fetching the segment sees them again.
    ///
    /// Offsets do not move. Every batch stays, its kept records at their own
    /// offsets; one that loses records becomes a compacted batch
    /// (`batch::MAGIC_COMPACTED`) that still spans the offsets it lost, and
    /// one that loses all of them stays as a header-only batch.
    /// `log_end_offset`, `high_watermark`, `committed_offset` and the epoch
    /// table are untouched, and a reader asking for a removed offset gets
    /// the next record still present. Nothing is written when `keep` rejects
    /// no record.
    ///
    /// Crash-safe: the new log and offset index are written and fsynced
    /// beside the old ones, then committed and moved into place
    /// (`segment::install_rewrite`); an open after a crash at any point
    /// finds either the old segment or the rewritten one
    /// (`segment::settle_rewrites`). The time index stays: every batch keeps
    /// its base offset and timestamp. So does the log's mtime, which
    /// retention reads as the segment's age (`SealedSegmentInfo`).
    ///
    /// The segment is read and written again on the calling thread, so a
    /// rewrite of a whole segment never holds up appends. Only the install,
    /// a few renames, runs under the segment-list lock that rolls, truncates
    /// and retention deletes take too, after checking that the segment is
    /// still the sealed one that was read - otherwise nothing changes and
    /// `BusError::SegmentNotRewritable` comes back. A reader that took its
    /// snapshot of the segment list before the install keeps reading the old
    /// file. One rewrite at a time per partition. `detach` waits for a rewrite,
    /// so `keep` must not take a lock that a caller of `detach` holds.
    ///
    /// A failure before the commit point leaves the segment as it was. One
    /// that leaves the commit's durability unknown poisons the partition
    /// (`BusError::PartitionPoisoned`): until an open settles it, neither
    /// the old nor the rewritten segment can be taken for what a restart
    /// finds, and a caller retrying the rewrite would see it done.
    pub fn rewrite_sealed_segment(
        &self,
        base_offset: u64,
        keep: impl FnMut(u64, &RecordView) -> bool,
    ) -> Result<RewriteOutcome> {
        let state = &self.inner.state;
        let _serial = self.inner.rewrite_lock.lock();
        let _directory = state.directory()?;
        if state.poisoned.load(Ordering::Acquire) {
            return Err(BusError::WriterPoisoned);
        }
        if state.fsync_poisoned.load(Ordering::Acquire) {
            return Err(BusError::PartitionPoisoned);
        }
        let dir = &self.inner.dir;
        let (desc, segment_end) = {
            let segments = state.segments.read();
            let idx = segments
                .iter()
                .position(|d| d.base_offset == base_offset)
                .ok_or(BusError::SegmentNotRewritable {
                    base_offset,
                    reason: "not a known segment of this partition",
                })?;
            if idx + 1 == segments.len() {
                return Err(BusError::SegmentNotRewritable {
                    base_offset,
                    reason: "refusing to rewrite the active segment",
                });
            }
            (Arc::clone(&segments[idx]), segments[idx + 1].base_offset)
        };
        let len_before = desc.len.load(Ordering::Acquire);

        let Some(rewritten) = write_rewrite(dir, &desc, segment_end, keep)? else {
            return Ok(RewriteOutcome {
                removed_records: 0,
                len_before,
                len_after: len_before,
            });
        };
        let mut segments = state.segments.write();
        let still_sealed = segments
            .iter()
            .position(|d| Arc::ptr_eq(d, &desc))
            .filter(|&idx| idx + 1 < segments.len());
        let Some(idx) = still_sealed else {
            drop(segments);
            segment::discard_rewrite(dir, base_offset)?;
            return Err(BusError::SegmentNotRewritable {
                base_offset,
                reason: "the segment was deleted or reopened for writing while it was rewritten",
            });
        };
        match segment::install_rewrite(dir, base_offset) {
            Ok(()) => {}
            Err(InstallFailure::NotInstalled(e)) => return Err(e),
            Err(InstallFailure::Uncertain(e)) => {
                state.fsync_poisoned.store(true, Ordering::Release);
                tracing::error!(
                    path = %desc.log_path.display(), error = %e,
                    "segment rewrite committed without a durable directory entry; the partition stops until it is reopened"
                );
                return Err(e);
            }
        }
        segments[idx] = Arc::new(SegmentDescriptor {
            base_offset,
            log_path: desc.log_path.clone(),
            len: Arc::new(AtomicU64::new(rewritten.len)),
            offset_entries: Arc::new(RwLock::new(rewritten.offsets)),
            time_entries: Arc::clone(&desc.time_entries),
            reader_fd: Mutex::new(Some(Arc::new(rewritten.file))),
        });
        Ok(RewriteOutcome {
            removed_records: rewritten.removed,
            len_before,
            len_after: rewritten.len,
        })
    }

    /// Permanently retires this partition's read/write surface: the owning
    /// topic or organization has been deleted, and the caller (`BusService`
    /// in tentaflow-core) is about to `remove_dir_all` the partition's
    /// directory out from under any handle that has not yet noticed. Clears
    /// the segment list - which holds every descriptor, active segment
    /// included, so this also drops the last reference readers use to reach
    /// the active segment's file - under the same write lock every other
    /// segment-list mutation uses, after setting `detached`, so every later
    /// `fetch_from_offset`/`fetch_from_timestamp`/`append_batch`/
    /// `append_batch_async`/`delete_sealed_segment` call on this handle (and
    /// on every `PartitionReader` cloned from it, since they share this
    /// `PartitionState`) fails fast with `BusError::PartitionDetached`
    /// instead of racing the deletion for a raw ENOENT. Idempotent.
    ///
    /// Once this returns, nothing of this partition writes into the directory
    /// again, whoever still holds a handle and whenever the last one goes: it
    /// waits for a write that is half way, the group the writer is landing
    /// included. The directory may then be removed, and one made again under
    /// the name is safe from the files of this one.
    ///
    /// Does not stop the writer thread or release the directory lock - both end
    /// with the last `Partition` handle (see `Drop for PartitionInner`).
    pub fn detach(&self) {
        self.end(|| ());
    }

    /// `detach` for a directory that stays: an engine that stops, with handles
    /// others may hold for longer. Writes what an orderly end leaves behind
    /// first, as dropping the last handle would have. A partition that is
    /// already detached writes nothing.
    pub fn close(&self) {
        self.end(|| persist_on_shutdown(&self.inner.dir, &self.inner.state));
    }

    /// Ends the writing into the directory, with `last` as the last of it.
    fn end(&self, last: impl FnOnce()) {
        let state = &self.inner.state;
        let _directory = state.directory.write();
        if !state.detached.load(Ordering::Acquire) {
            last();
            state.detached.store(true, Ordering::Release);
            state.segments.write().clear();
        }
    }

    /// Whether someone else holds a handle of this partition too. The writer
    /// thread and the directory lock live as long as any of them does.
    pub fn is_shared(&self) -> bool {
        Arc::strong_count(&self.inner) > 1
    }

    /// A non-owning reference to this partition's shared writer/flock state
    /// (`Arc::downgrade` under the hood) - does not keep the writer thread
    /// or the directory lock alive by itself. Lets a registry track every
    /// `Partition` clone a long-lived caller (a `ConsumerHandle`) is
    /// holding WITHOUT that registry itself becoming a second owner: a
    /// registry entry that outlives every real clone must not be the
    /// reason the writer thread/flock never shut down. `upgrade()` recovers
    /// a real `Partition` clone as long as at least one strong owner
    /// (typically the `ConsumerHandle`) is still alive.
    pub fn downgrade(&self) -> WeakPartition {
        WeakPartition {
            inner: Arc::downgrade(&self.inner),
        }
    }
}

/// See `Partition::downgrade`. `Clone` because a registry keyed by
/// `(org, topic, partition)` needs to hand out independent handles to more
/// than one caller inspecting/detaching the same live partition.
#[derive(Clone)]
pub struct WeakPartition {
    inner: Weak<PartitionInner>,
}

impl WeakPartition {
    /// Recovers a strong `Partition` clone, or `None` if every strong owner
    /// (every `Partition`/`ConsumerHandle` clone) has already dropped -
    /// meaning the writer thread has exited and the directory flock is
    /// already released, so there is nothing left to `detach()`.
    pub fn upgrade(&self) -> Option<Partition> {
        self.inner.upgrade().map(|inner| Partition { inner })
    }
}

/// An independent read handle: its own file descriptors (cached per
/// segment), never the writer's. Cheap to clone (Arc-backed shared
/// index/state), matching the "fan-out to N independent readers" scenario
/// in PLAN §5.2 P3.
#[derive(Clone)]
pub struct PartitionReader {
    state: Arc<PartitionState>,
}

/// One read call's scratch buffer for the readahead-then-fallback read
/// strategy: reused across every batch/segment visited during a single
/// `fetch_from_offset`/`fetch_from_timestamp` call instead of allocating
/// fresh per batch.
struct ReadBuf {
    buf: Vec<u8>,
}

impl ReadBuf {
    fn new() -> Self {
        Self {
            buf: vec![0u8; READAHEAD_BYTES],
        }
    }

    /// Reads one batch at `pos` (which must satisfy
    /// `pos + BATCH_HEADER_LEN <= seg_len`) with as few syscalls as the
    /// batch size allows: one `pread` of up to `READAHEAD_BYTES` covers
    /// header *and* body for any batch that fits in that window (the
    /// common case - PLAN's default `batch_max_bytes` is 1 MiB); a batch
    /// larger than the readahead window falls back to a second, exact-size
    /// `pread` for the remainder, still without ever re-reading the header
    /// bytes already in hand.
    fn read_batch(
        &mut self,
        file: &File,
        path: &Path,
        pos: u64,
        seg_len: u64,
    ) -> Result<(Bytes, u64)> {
        let want = READAHEAD_BYTES.min((seg_len - pos) as usize);
        if self.buf.len() < want {
            self.buf.resize(want, 0);
        }
        segment::pread_exact(file, pos, &mut self.buf[..want])
            .map_err(|e| BusError::io(path, e))?;
        let header = BatchHeader::decode(&self.buf[..BATCH_HEADER_LEN])?;
        let total = BATCH_HEADER_LEN as u64 + header.body_len as u64;
        if total <= want as u64 {
            let bytes = Bytes::copy_from_slice(&self.buf[..total as usize]);
            return Ok((bytes, total));
        }
        // Oversized batch: the readahead window only covered the header
        // (and part of the body). Read the exact remainder rather than
        // re-fetching bytes already in `self.buf`.
        let mut raw = vec![0u8; total as usize];
        raw[..want].copy_from_slice(&self.buf[..want]);
        segment::pread_exact(file, pos + want as u64, &mut raw[want..])
            .map_err(|e| BusError::io(path, e))?;
        Ok((Bytes::from(raw), total))
    }
}

impl PartitionReader {
    /// See `Partition::high_watermark` - `fetch_from_offset` bounds reads
    /// on this, not on `log_end_offset`, so it now gates consumer
    /// visibility on the same atomic a `ReplicationCoordinator` (wave 1)
    /// drives via `Partition::set_high_watermark`.
    pub fn high_watermark(&self) -> u64 {
        self.state.high_watermark.load(Ordering::Acquire)
    }

    /// See `Partition::log_end_offset` - reachable from a standalone reader
    /// handle like `high_watermark`/`earliest_offset` above. Only
    /// `fetch_raw_to_end_of_log` needs it: that read's bound is this value
    /// rather than the high watermark.
    pub fn log_end_offset(&self) -> u64 {
        self.state.log_end_offset.load(Ordering::Acquire)
    }

    /// `true` once `Partition::detach()` has run on this partition (the
    /// owning topic/org has been deleted/purged). `high_watermark`/
    /// `earliest_offset` do NOT check this themselves - both are simple,
    /// infallible reads of `PartitionState` with no `Result` to return a
    /// "gone" signal through, and changing that is a breaking API change
    /// this crate is not making for M1. A caller that needs to distinguish
    /// "empty partition" from "detached partition" (`ConsumerHandle::
    /// seek_to_earliest`/`lag` in `tentaflow-core`) checks this FIRST and
    /// maps a `true` result to its own "not found" error instead.
    pub fn is_detached(&self) -> bool {
        self.state.detached.load(Ordering::Acquire)
    }

    /// See `Partition::earliest_offset` - same value, reachable from a
    /// standalone reader handle (e.g. a `ConsumerHandle`) that never kept
    /// the `Partition` itself around.
    pub fn earliest_offset(&self) -> u64 {
        self.state
            .segments
            .read()
            .first()
            .map(|s| s.base_offset)
            .unwrap_or(0)
    }

    /// Reads batches starting at `from_offset`, accumulating up to
    /// `max_bytes` of on-wire batch bytes. Always returns at least one
    /// batch if `from_offset < high_watermark()`, even if that single batch
    /// alone exceeds `max_bytes`.
    ///
    /// Returns *whole* batches: the sparse `.oidx` only gives a floor
    /// position, so the first returned batch may start at an
    /// offset before `from_offset` - the same semantics Kafka's fetch API
    /// has. A caller that needs an exact starting record should iterate the
    /// first batch through `BatchView::records_from(from_offset)` rather
    /// than assuming every record in the result is `>= from_offset`.
    ///
    /// `from_offset` may name a record `Partition::rewrite_sealed_segment`
    /// removed: the batch that spans it comes back as usual and
    /// `records_from` starts at the next record still present. A returned
    /// batch may then hold no record at or after `from_offset` at all; the
    /// caller moves on to the last returned batch's `next_offset()`.
    pub fn fetch_from_offset(&self, from_offset: u64, max_bytes: usize) -> Result<Vec<BatchView>> {
        self.fetch_from_offset_limited(from_offset, max_bytes, usize::MAX)
    }

    /// `fetch_from_offset` that also stops reading once the returned batches
    /// hold at least `max_records` records at or after `from_offset`. Still
    /// whole batches (and at least one when data is available), so the last
    /// batch may carry more records than asked for; the caller trims. Bounds
    /// the disk read and decode work to about what the caller will use
    /// instead of `max_bytes` worth of batches.
    pub fn fetch_from_offset_limited(
        &self,
        from_offset: u64,
        max_bytes: usize,
        max_records: usize,
    ) -> Result<Vec<BatchView>> {
        if self.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if from_offset >= self.high_watermark() {
            return Ok(Vec::new());
        }

        // Snapshot the segment list (cheap: a `Vec` of `Arc` clones) and
        // drop the lock immediately - holding `segments.read()` across the
        // I/O below would make `roll()`'s write-lock acquisition (and thus
        // every future append) wait on however long this fetch's disk I/O
        // takes. Re-taken (see the ENOENT retry below) if retention
        // deletes a segment out from under this snapshot.
        let segments: Vec<Arc<SegmentDescriptor>> = self.state.segments.read().clone();
        self.fetch_from_offset_with_snapshot(segments, from_offset, max_bytes, max_records)
    }

    /// Core of `fetch_from_offset`, parameterized over the starting segment
    /// snapshot so a test can hand it a snapshot taken *before* a
    /// concurrent `delete_sealed_segment` call, deterministically
    /// reproducing the ENOENT race `fetch_from_offset` itself can only hit
    /// under real thread scheduling.
    fn fetch_from_offset_with_snapshot(
        &self,
        mut segments: Vec<Arc<SegmentDescriptor>>,
        from_offset: u64,
        max_bytes: usize,
        max_records: usize,
    ) -> Result<Vec<BatchView>> {
        if self.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        // Retention (`delete_sealed_segment`) only ever removes the oldest
        // sealed segments, so the current oldest surviving segment's
        // `base_offset` is the hard floor of what any reader can serve. A
        // request below that floor is a genuine gap for the caller, not
        // something to paper over by starting later than asked - Kafka
        // reports the same situation as `OffsetOutOfRangeException`.
        let earliest = segments.first().map(|s| s.base_offset).unwrap_or(0);
        if from_offset < earliest {
            return Err(BusError::OffsetOutOfRange {
                requested: from_offset,
                earliest,
                latest: self.high_watermark(),
            });
        }

        let mut seg_idx = segments
            .partition_point(|s| s.base_offset <= from_offset)
            .saturating_sub(1);

        let mut out = Vec::new();
        let mut consumed = 0usize;
        let mut records_read = 0usize;
        let mut want_offset = from_offset;
        let mut readbuf = ReadBuf::new();
        // Bounds the ENOENT-retry branch below to exactly one re-snapshot
        // for this whole call. A segment legitimately vanishing between
        // this reader's snapshot and its first `reader_file()` open only
        // ever needs one refresh (retention only ever removes segments, it
        // never re-adds one this reader could still miss); a segment that
        // is *still* missing after that refresh is not a transient race -
        // something outside normal retention removed the file - and must
        // fail loudly instead of looping forever re-reading the same stale
        // descriptor.
        let mut resnapshotted = false;

        while seg_idx < segments.len() {
            // Cloning the `Arc` (rather than borrowing `segments[seg_idx]`)
            // keeps `desc` alive independently of `segments`, which the
            // ENOENT retry below needs to be able to replace.
            let desc = Arc::clone(&segments[seg_idx]);
            let target_delta = want_offset.saturating_sub(desc.base_offset) as u32;
            let start_pos = {
                let g = desc.offset_entries.read();
                floor_offset(&g, target_delta)
                    .map(|e| e.file_pos as u64)
                    .unwrap_or(0)
            };
            let file = match desc.reader_file() {
                Ok(f) => f,
                Err(BusError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound && !resnapshotted =>
                {
                    // This reader snapshotted the segment list before
                    // retention unlinked this segment's log file and
                    // dropped its descriptor from `state.segments` - the
                    // descriptor we are holding is already stale. Take a
                    // fresh snapshot (once) and resume from `want_offset`
                    // instead of surfacing a spurious I/O error for a
                    // segment that legitimately no longer exists.
                    resnapshotted = true;
                    segments = self.state.segments.read().clone();
                    let earliest = segments.first().map(|s| s.base_offset).unwrap_or(0);
                    if want_offset < earliest {
                        return Err(BusError::OffsetOutOfRange {
                            requested: want_offset,
                            earliest,
                            latest: self.high_watermark(),
                        });
                    }
                    seg_idx = segments
                        .partition_point(|s| s.base_offset <= want_offset)
                        .saturating_sub(1);
                    continue;
                }
                // Falls through here (instead of matching the ENOENT arm
                // above) once `resnapshotted` is already `true`: a segment
                // still listed but missing on disk *after* one refresh is
                // not the benign delete-vs-snapshot race, it is a genuine
                // inconsistency between `state.segments` and disk - surface
                // it as a plain I/O error instead of retrying indefinitely.
                Err(e) => return Err(e),
            };
            let seg_len = desc.len.load(Ordering::Acquire);

            let mut pos = start_pos;
            while pos + BATCH_HEADER_LEN as u64 <= seg_len {
                let (raw, total) = readbuf.read_batch(&file, &desc.log_path, pos, seg_len)?;
                let header = BatchHeader::decode(&raw[..BATCH_HEADER_LEN])?;
                if header.next_offset() <= want_offset {
                    // The index floor landed on/before a batch that ends
                    // before the requested offset - keep scanning forward,
                    // once its header may be believed: a damaged end would
                    // skip records at or past `want_offset` unseen.
                    BatchHeader::decode_checked(&raw)?;
                    pos += total;
                    continue;
                }

                let view = BatchView::parse(raw)?;
                consumed += view.wire_len();
                // Records present, not offsets spanned: a compacted batch's
                // gaps must not use up `max_records`.
                let records_here = if header.is_compacted() {
                    view.records_from(from_offset).count()
                } else {
                    header
                        .next_offset()
                        .saturating_sub(header.base_offset.max(from_offset))
                        as usize
                };
                records_read = records_read.saturating_add(records_here);
                out.push(view);
                if consumed >= max_bytes || records_read >= max_records {
                    return Ok(out);
                }
                pos += total;
            }

            seg_idx += 1;
            if seg_idx < segments.len() {
                want_offset = segments[seg_idx].base_offset;
            }
        }

        Ok(out)
    }

    /// Zero-copy twin of `fetch_from_offset`: same bounds
    /// (`high_watermark`), same `OffsetOutOfRange`/`PartitionDetached`
    /// behavior, same "always returns at least one whole batch" contract -
    /// but returns each batch's exact on-disk bytes (`RawBatch::bytes`)
    /// instead of a parsed `BatchView`. Exists for the replication leader
    /// feeder (`bus/replication/leader.rs`, PLAN-M2 §1b): it forwards
    /// these bytes to a follower's `Partition::append_replicated` as-is,
    /// so re-parsing them here into a `BatchView` and re-encoding on the
    /// way out would be pure waste on the hot replication path.
    pub fn fetch_raw_from_offset(
        &self,
        from_offset: u64,
        max_bytes: usize,
    ) -> Result<Vec<RawBatch>> {
        if self.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if from_offset >= self.high_watermark() {
            return Ok(Vec::new());
        }
        let segments: Vec<Arc<SegmentDescriptor>> = self.state.segments.read().clone();
        self.fetch_raw_from_offset_with_snapshot(segments, from_offset, max_bytes)
    }

    /// Zero-copy read bounded by `log_end_offset` instead of
    /// `high_watermark`, for the replication leader's feeder.
    ///
    /// Why its own entry point instead of a knob on `fetch_raw_from_offset`: the
    /// two bounds are opposite requirements, and the collision between them is
    /// the defect this exists to fix. A CONSUMER must never see a record the
    /// chain has not committed, so `fetch_from_offset`/`fetch_raw_from_offset`
    /// stop at `high_watermark` (PLAN-M2 §4.2). A LEADER FEEDING A FOLLOWER is
    /// the mirror image: it has to send precisely the records that are NOT yet
    /// committed, because the follower's ACK of them is what moves
    /// `high_watermark` at all (PLAN-M2 §4.1). Read through the consumer bound,
    /// a leader whose partition sits in `HwTracking::Manual` asks for batches
    /// below `hw == 0`, is handed none, so nothing is ACKed, so `hw` stays 0 -
    /// the loop closes over itself and an `acks=quorum` topic replicates nothing
    /// that was ever published.
    ///
    /// Everything but that entry gate is `fetch_raw_from_offset`'s: the same
    /// segment-list snapshot, index-floor-then-scan search, "at least one whole
    /// batch" contract, `OffsetOutOfRange`/`PartitionDetached` behavior, and the
    /// same exact on-disk bytes.
    ///
    /// Not for consumers, and not a widening of `fetch_raw_from_offset`: a batch
    /// above `high_watermark` can still be cut away by a K-M2-1 truncate on a
    /// leader change, so reading it is only sound for a caller that IS the
    /// authority being replicated from.
    pub fn fetch_raw_to_end_of_log(
        &self,
        from_offset: u64,
        max_bytes: usize,
    ) -> Result<Vec<RawBatch>> {
        if self.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        if from_offset >= self.log_end_offset() {
            return Ok(Vec::new());
        }
        let segments: Vec<Arc<SegmentDescriptor>> = self.state.segments.read().clone();
        self.fetch_raw_from_offset_with_snapshot(segments, from_offset, max_bytes)
    }

    /// Core of `fetch_raw_from_offset` - structurally identical to
    /// `fetch_from_offset_with_snapshot` (same segment-list snapshot, same
    /// index-floor-then-scan search, same bounded ENOENT-retry-on-
    /// retention-race, deliberately kept in lockstep with it rather than
    /// factored into one generic function: the two outputs' construction
    /// diverges at exactly one point - `BatchView::parse` vs. building a
    /// `RawBatch` straight from the already-decoded `header` and the raw
    /// buffer `ReadBuf::read_batch` already produced - and a shared core
    /// parameterized over that one difference read worse than the two
    /// bodies side by side for a loop this deeply nested already).
    fn fetch_raw_from_offset_with_snapshot(
        &self,
        mut segments: Vec<Arc<SegmentDescriptor>>,
        from_offset: u64,
        max_bytes: usize,
    ) -> Result<Vec<RawBatch>> {
        if self.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        let earliest = segments.first().map(|s| s.base_offset).unwrap_or(0);
        if from_offset < earliest {
            return Err(BusError::OffsetOutOfRange {
                requested: from_offset,
                earliest,
                latest: self.high_watermark(),
            });
        }

        let mut seg_idx = segments
            .partition_point(|s| s.base_offset <= from_offset)
            .saturating_sub(1);

        let mut out = Vec::new();
        let mut consumed = 0usize;
        let mut want_offset = from_offset;
        let mut readbuf = ReadBuf::new();
        let mut resnapshotted = false;

        while seg_idx < segments.len() {
            let desc = Arc::clone(&segments[seg_idx]);
            let target_delta = want_offset.saturating_sub(desc.base_offset) as u32;
            let start_pos = {
                let g = desc.offset_entries.read();
                floor_offset(&g, target_delta)
                    .map(|e| e.file_pos as u64)
                    .unwrap_or(0)
            };
            let file = match desc.reader_file() {
                Ok(f) => f,
                Err(BusError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::NotFound && !resnapshotted =>
                {
                    resnapshotted = true;
                    segments = self.state.segments.read().clone();
                    let earliest = segments.first().map(|s| s.base_offset).unwrap_or(0);
                    if want_offset < earliest {
                        return Err(BusError::OffsetOutOfRange {
                            requested: want_offset,
                            earliest,
                            latest: self.high_watermark(),
                        });
                    }
                    seg_idx = segments
                        .partition_point(|s| s.base_offset <= want_offset)
                        .saturating_sub(1);
                    continue;
                }
                Err(e) => return Err(e),
            };
            let seg_len = desc.len.load(Ordering::Acquire);

            let mut pos = start_pos;
            while pos + BATCH_HEADER_LEN as u64 <= seg_len {
                let (raw, total) = readbuf.read_batch(&file, &desc.log_path, pos, seg_len)?;
                // Skipped or sent on by its header alone, which must hold:
                // the follower's log end advances by the range it claims.
                let header = BatchHeader::decode_checked(&raw)?;
                if header.next_offset() <= want_offset {
                    pos += total;
                    continue;
                }

                consumed += raw.len();
                out.push(RawBatch {
                    base_offset: header.base_offset,
                    record_count: header.record_count,
                    next_offset: header.next_offset(),
                    bytes: raw,
                });
                if consumed >= max_bytes {
                    return Ok(out);
                }
                pos += total;
            }

            seg_idx += 1;
            if seg_idx < segments.len() {
                want_offset = segments[seg_idx].base_offset;
            }
        }

        Ok(out)
    }

    /// Seeks to the first batch whose `base_timestamp_ms >= from_ts_ms`
    /// (using the time index's floor entry as a cheap starting point, then
    /// scanning forward - the same two-step search Kafka's time index
    /// uses), then reads forward from there like `fetch_from_offset`.
    /// Consumers: the `read_perf` bench (P3 fan-out by time) and the planned
    /// "seek to timestamp" action of the consumer-group UI (M3a).
    pub fn fetch_from_timestamp(
        &self,
        from_ts_ms: i64,
        max_bytes: usize,
    ) -> Result<Vec<BatchView>> {
        match self.offset_for_timestamp(from_ts_ms)? {
            Some(offset) => self.fetch_from_offset(offset, max_bytes),
            None => Ok(Vec::new()),
        }
    }

    /// The base offset of the first batch whose `base_timestamp_ms >=
    /// from_ts_ms`, or `None` when no batch qualifies. Reads batch headers
    /// only (no payload), so it is cheap enough to ask repeatedly. A batch
    /// that starts before `from_ts_ms` is not found even if later records in
    /// it are newer: the time is the batch's, not the record's.
    pub fn offset_for_timestamp(&self, from_ts_ms: i64) -> Result<Option<u64>> {
        if self.state.detached.load(Ordering::Acquire) {
            return Err(BusError::PartitionDetached);
        }
        let found_offset = {
            let segments: Vec<Arc<SegmentDescriptor>> = self.state.segments.read().clone();
            let mut found = None;
            'segments: for desc in segments.iter() {
                let start_delta = {
                    let g = desc.time_entries.read();
                    floor_time(&g, from_ts_ms)
                        .map(|e| e.offset_delta)
                        .unwrap_or(0)
                };
                let start_pos = {
                    let g = desc.offset_entries.read();
                    floor_offset(&g, start_delta)
                        .map(|e| e.file_pos as u64)
                        .unwrap_or(0)
                };
                let file = desc.reader_file()?;
                let seg_len = desc.len.load(Ordering::Acquire);
                let mut pos = start_pos;
                while pos + BATCH_HEADER_LEN as u64 <= seg_len {
                    let mut hdr = [0u8; BATCH_HEADER_LEN];
                    segment::pread_exact(&file, pos, &mut hdr)
                        .map_err(|e| BusError::io(&desc.log_path, e))?;
                    let header = BatchHeader::decode(&hdr)?;
                    let total = BATCH_HEADER_LEN as u64 + header.body_len as u64;
                    if pos + total > seg_len {
                        break;
                    }
                    if header.base_timestamp_ms >= from_ts_ms {
                        found = Some(header.base_offset);
                        break 'segments;
                    }
                    pos += total;
                }
            }
            found
        };

        Ok(found_offset)
    }
}

#[cfg(test)]
mod epoch_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::RecordInput;
    use crate::segment::{log_path, IntactBatch};
    use crate::test_support::temp_dir;

    fn one_record_batch(ts_ms: i64, payload_len: usize) -> Bytes {
        let mut b = crate::batch::BatchBuilder::new(0, 1); // base_offset is a placeholder; the writer patches it
        b.push(RecordInput::new(
            Bytes::from(vec![0x11; payload_len]),
            ts_ms,
        ))
        .unwrap();
        b.build().unwrap()
    }

    /// The hook sees the offset the batch is given, once per batch, in log
    /// order, before the call returns.
    #[test]
    fn the_assigned_hook_runs_with_each_batchs_base_offset() {
        let dir = temp_dir("partition-hook");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        for ts in [1_000, 1_010, 1_020] {
            let hooked = std::sync::Arc::clone(&seen);
            let result = part
                .append_batch_hooked(
                    one_record_batch(ts, 8),
                    None,
                    Box::new(move |offset| hooked.lock().unwrap().push(offset)),
                )
                .unwrap();
            assert_eq!(seen.lock().unwrap().last(), Some(&result.base_offset));
        }
        assert_eq!(*seen.lock().unwrap(), [0, 1, 2]);
    }

    /// `detach` can come while the writer holds a batch that passed the check: it
    /// waits for what is half way, and the batch behind it is refused like any
    /// later one. The writer lives on, so a topic deleted under a busy producer
    /// does not take the process with it.
    #[test]
    fn detach_waits_for_a_write_that_is_half_way_and_refuses_the_next() {
        let dir = temp_dir("partition-detach-race");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        for ts in 1..=3 {
            part.append_batch(one_record_batch(ts, 8)).unwrap();
        }
        let half_way = part.inner.state.directory().unwrap();
        std::thread::scope(|scope| {
            let detach = scope.spawn(|| part.detach());
            std::thread::sleep(Duration::from_millis(100));
            assert!(!detach.is_finished(), "a write is half way");
            // Both pass the check of the caller and meet the writer thread.
            let append = scope.spawn(|| part.append_batch(one_record_batch(4, 8)));
            let cut = scope.spawn(|| part.truncate_to_offset_for_leader_authority(1, 1));
            std::thread::sleep(Duration::from_millis(100));
            assert!(!append.is_finished() && !cut.is_finished());
            drop(half_way);
            detach.join().unwrap();
            assert!(matches!(
                append.join().unwrap(),
                Err(BusError::PartitionDetached)
            ));
            assert!(matches!(
                cut.join().unwrap(),
                Err(BusError::PartitionDetached)
            ));
        });
        // Nothing refused is left for the next open to take for a record.
        drop(part);
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        assert_eq!(part.log_end_offset(), 3);
    }

    /// Every file in `dir` with what it holds.
    fn files_in(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap().to_string();
                (name, std::fs::read(path).unwrap())
            })
            .collect()
    }

    /// Regression (B3): a consumer kept the handle of a deleted topic, and when
    /// it went, the old writer put its epoch, watermark and agreement marker over
    /// the ones of the partition made again under the name.
    #[test]
    fn a_partition_made_again_keeps_its_files_when_the_old_handle_goes() {
        use crate::meta::{read_meta, read_set_change};
        let dir = temp_dir("partition-made-again");
        let policy = RollPolicy {
            max_bytes: 200,
            ..RollPolicy::default()
        };
        let old = Partition::open(&dir, policy.clone(), Durability::Os, 8).unwrap();
        old.set_leader_epoch(7).unwrap();
        for ts in 1..=9 {
            old.append_batch(one_record_batch(ts, 64)).unwrap();
        }
        let sealed = old.sealed_segments()[0].base_offset;
        old.store_set_change(b"agreed").unwrap();
        old.detach();
        std::fs::remove_dir_all(&dir).unwrap();

        let new = Partition::open(&dir, policy.clone(), Durability::Os, 8).unwrap();
        new.set_leader_epoch(1).unwrap();
        for ts in 1..=2 {
            new.append_batch(one_record_batch(ts, 8)).unwrap();
        }
        new.flush_meta().unwrap();
        let files = files_in(&dir);

        // Whatever the old handle is asked for.
        assert!(old.append_batch(one_record_batch(9, 8)).is_err());
        assert!(old.next_incarnation(5).is_err());
        assert!(old.store_set_change(b"late").is_err());
        assert!(old.delete_sealed_segment(sealed).is_err());
        assert!(old.rewrite_sealed_segment(sealed, |_, _| false).is_err());
        assert!(old.truncate_to_offset_for_leader_authority(0, 9).is_err());
        assert!(old.confirm_epoch(7, 9).is_err());
        let _ = old.set_leader_epoch(9);
        let _ = old.flush_meta();
        assert_eq!(files_in(&dir), files);

        // And when the last one goes, which ends its writer thread.
        drop(old);
        assert_eq!(files_in(&dir), files);
        let meta = read_meta(&dir).unwrap().unwrap();
        assert_eq!((meta.leader_epoch, meta.high_watermark), (1, 2));
        assert_eq!(read_set_change(&dir).unwrap(), None);

        drop(new);
        let new = Partition::open(&dir, policy, Durability::Os, 8).unwrap();
        assert_eq!((new.leader_epoch(), new.high_watermark()), (1, 2));
    }

    /// An engine that stops while somebody still holds a handle: what the last
    /// handle would have written on its way out is written by `close`, and
    /// nothing comes after it.
    #[test]
    fn a_closed_partition_leaves_its_watermark_and_writes_nothing_later() {
        let dir = temp_dir("partition-closed");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        for ts in 1..=3 {
            part.append_batch(one_record_batch(ts, 8)).unwrap();
        }
        let held = part.clone();
        assert!(part.is_shared());
        part.close();
        drop(part);
        assert!(!held.is_shared());
        assert_eq!(
            crate::meta::read_meta(&dir)
                .unwrap()
                .unwrap()
                .high_watermark,
            3
        );
        assert!(matches!(
            held.append_batch(one_record_batch(4, 8)),
            Err(BusError::PartitionDetached)
        ));
        // A raise of the epoch could only live in memory now: a vote promised
        // on it would not survive the restart, so it is refused.
        assert!(matches!(
            held.set_leader_epoch(5),
            Err(BusError::PartitionDetached)
        ));
        assert_eq!(held.leader_epoch(), 0);
        // Detached is for good: closing it again must not write.
        std::fs::remove_file(dir.join("partition.meta")).unwrap();
        let files = files_in(&dir);
        held.close();
        drop(held);
        assert_eq!(files_in(&dir), files);
    }

    /// The file holds a promise: without it the copy must not pass for one
    /// that never made any.
    #[test]
    fn a_set_change_file_that_is_gone_is_an_error_once_one_was_stored() {
        use crate::meta::{read_set_change, set_change_path};
        let dir = temp_dir("partition-set-change-gone");
        let open = || {
            Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).expect("open partition")
        };
        let part = open();
        part.set_leader_epoch(1).unwrap();
        assert_eq!(read_set_change(&dir).unwrap(), None);
        part.store_set_change(b"agreed").unwrap();
        drop(part);

        std::fs::remove_file(set_change_path(&dir)).unwrap();
        assert!(read_set_change(&dir).is_err());
        let part = open();
        part.set_leader_epoch(2).unwrap();
        assert!(
            read_set_change(&dir).is_err(),
            "a later write of partition.meta must not forget it"
        );
        part.store_set_change(b"").unwrap();
        assert_eq!(
            read_set_change(&dir).unwrap().as_deref(),
            Some(&b""[..]),
            "an agreement taken back is a file too"
        );
    }

    /// A batch whose group failed its fsync never runs its hook, so what a
    /// feeder reads for the offset the next batch reuses is that batch's own.
    #[test]
    fn a_batch_that_failed_its_group_fsync_never_runs_its_hook() {
        let dir = temp_dir("partition-hook-fail");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = |tag: &'static str| -> AssignedHook {
            let seen = std::sync::Arc::clone(&seen);
            Box::new(move |offset| seen.lock().unwrap().push((tag, offset)))
        };

        part.append_batch_hooked(one_record_batch(1_000, 8), None, hook("first"))
            .unwrap();
        part.inner
            .state
            .fail_next_group_fsync
            .store(true, Ordering::Release);
        let failed = part.append_batch_hooked(one_record_batch(1_010, 8), None, hook("failed"));
        assert!(matches!(failed, Err(BusError::FsyncFailed { .. })));
        assert_eq!(part.log_end_offset(), 1, "the failed batch took no offset");

        let next = part
            .append_batch_hooked(one_record_batch(1_020, 8), None, hook("next"))
            .unwrap();
        assert_eq!(
            next.base_offset, 1,
            "the offset of the failed batch is reused"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            [("first", 0), ("next", 1)],
            "only the batches that landed were noted"
        );
    }

    /// A directory created under the OLD default `RollPolicy` (1 GiB,
    /// preallocated) must still open and recover correctly under the NEW
    /// default (256 MiB, no preallocation) - recovery rescans the active
    /// segment's actual batch content (`Segment::open_active_with_recovery`)
    /// and truncates away any unused preallocated tail; it never trusts the
    /// file's on-disk length, so it does not care that the file was
    /// preallocated far past both the new and the old `max_bytes`
    /// (M1-R2 decision 5).
    #[test]
    fn opens_a_directory_preallocated_under_the_old_1gib_policy() {
        let dir = temp_dir("partition-legacy-prealloc");
        let legacy_policy = RollPolicy {
            max_bytes: 1024 * 1024 * 1024,
            preallocate: true,
            ..RollPolicy::default()
        };
        {
            let part = Partition::open(&dir, legacy_policy, Durability::FsyncBatch, 8).unwrap();
            part.append_batch(one_record_batch(1_000, 16)).unwrap();
            part.append_batch(one_record_batch(1_010, 16)).unwrap();
        }
        // The segment file's logical length (`Metadata::len`) is tiny -
        // preallocation (`F_PREALLOCATE`/`fallocate`) reserves disk EXTENTS
        // without moving `st_size` on the platforms this crate supports -
        // but the blocks actually reserved on disk cover the full 1 GiB,
        // exactly the "27 GiB preallocated for 2500 small records" disk
        // usage the R2 critique measured via `stat`/`du`.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(log_path(&dir, 0)).unwrap();
            assert!(
                meta.blocks() * 512 >= 1024 * 1024 * 1024,
                "fixture must actually reserve ~1 GiB of disk blocks to reproduce the old \
                 behavior, got {} blocks ({} bytes)",
                meta.blocks(),
                meta.blocks() * 512
            );
        }

        // Reopen with the new default policy (256 MiB, no preallocation).
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        assert_eq!(part.log_end_offset(), 2);
        let reader = part.open_reader();
        let batches = reader.fetch_from_offset(0, 1024 * 1024).unwrap();
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].header().base_offset, 0);
        assert_eq!(batches[1].header().base_offset, 1);

        // Recovery truncated away the preallocated tail, regardless of the
        // policy this second `open` used.
        let recovered_len = std::fs::metadata(log_path(&dir, 0)).unwrap().len();
        assert!(
            recovered_len < 1024 * 1024,
            "recovery must discard the unused preallocated tail, got {recovered_len}"
        );
        assert_eq!(part.active_segment_len(), recovered_len);
        // Only zeros were cut, if anything: nothing saved beside the log.
        assert!(cut_files(&dir).is_empty());
    }

    /// Crash-recovery through the full `Partition::open` path (not just
    /// `Segment` in isolation): two batches durably written, a third torn
    /// mid-body directly on disk (simulating a kill mid-append), then a
    /// fresh `Partition::open` on the same directory must recover to
    /// exactly the two complete batches and keep assigning offsets from
    /// there without gaps or corruption.
    #[test]
    fn partition_open_recovers_from_torn_write() {
        let dir = temp_dir("partition-crash-recovery");
        {
            let part =
                Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
            part.append_batch(one_record_batch(0, 64)).unwrap();
            part.append_batch(one_record_batch(0, 64)).unwrap();
        }

        let good_len = std::fs::metadata(log_path(&dir, 0)).unwrap().len();
        let torn = one_record_batch(0, 64);
        let torn_len = BATCH_HEADER_LEN + (torn.len() - BATCH_HEADER_LEN) / 2;
        {
            use std::os::unix::fs::FileExt;
            let file = OpenOptions::new()
                .write(true)
                .open(log_path(&dir, 0))
                .unwrap();
            file.write_all_at(&torn[..torn_len], good_len).unwrap();
        }
        assert_eq!(
            std::fs::metadata(log_path(&dir, 0)).unwrap().len(),
            good_len + torn_len as u64
        );

        let recovered =
            Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        assert_eq!(recovered.log_end_offset(), 2);
        assert_eq!(
            std::fs::metadata(log_path(&dir, 0)).unwrap().len(),
            good_len
        );

        let reader = recovered.open_reader();
        let batches = reader.fetch_from_offset(0, 1024 * 1024).unwrap();
        assert_eq!(batches.len(), 2);

        let r = recovered.append_batch(one_record_batch(0, 8)).unwrap();
        assert_eq!(r.base_offset, 2);
    }

    /// Backpressure smoke test: many threads hammer a partition with a
    /// deliberately tiny channel. We do not assert `Throttled` actually
    /// fires (that depends on scheduling/disk speed and would make the
    /// test flaky) - what must hold unconditionally is that every attempt
    /// resolves to either success or `Throttled` (never panics/deadlocks),
    /// and that the final log has exactly as many records as attempts that
    /// reported success, with no gaps.
    #[test]
    fn concurrent_producers_never_lose_or_duplicate_committed_offsets() {
        let dir = temp_dir("partition-concurrency");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 1).unwrap();

        let threads: Vec<_> = (0..8)
            .map(|_| {
                let part = part.clone();
                thread::spawn(move || {
                    let mut successes = 0u32;
                    for _ in 0..25 {
                        loop {
                            match part.append_batch(one_record_batch(0, 32)) {
                                Ok(_) => {
                                    successes += 1;
                                    break;
                                }
                                Err(BusError::Throttled { .. }) => continue,
                                Err(e) => panic!("unexpected error: {e}"),
                            }
                        }
                    }
                    successes
                })
            })
            .collect();

        let total_successes: u32 = threads.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total_successes, 8 * 25);
        assert_eq!(part.log_end_offset(), 8 * 25);

        let reader = part.open_reader();
        let batches = reader.fetch_from_offset(0, 64 * 1024 * 1024).unwrap();
        let total_records: u32 = batches.iter().map(|b| b.header().record_count).sum();
        assert_eq!(total_records, 8 * 25);
    }

    /// A reader running concurrently with a live writer must never observe
    /// `high_watermark() > from_offset` without the corresponding batch
    /// actually being fetchable. Runs many rounds under a small
    /// channel/group size to maximize the chance of hitting that race
    /// window.
    #[test]
    fn concurrent_reader_never_sees_watermark_ahead_of_data() {
        let dir = temp_dir("partition-reader-writer-race");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 4).unwrap();
        let reader = part.open_reader();

        let writer = part.clone();
        let writer_handle = thread::spawn(move || {
            for i in 0..500i64 {
                loop {
                    match writer.append_batch(one_record_batch(i, 16)) {
                        Ok(_) => break,
                        Err(BusError::Throttled { .. }) => continue,
                        Err(e) => panic!("unexpected error: {e}"),
                    }
                }
            }
        });

        let reader_handle = thread::spawn(move || {
            let mut last_seen_hw = 0u64;
            while last_seen_hw < 500 {
                let hw = reader.high_watermark();
                if hw > last_seen_hw {
                    // The contract: everything up to (not including) `hw`
                    // must be fetchable right now, in this exact instant -
                    // not "eventually consistent" a moment later.
                    let batches = reader
                        .fetch_from_offset(last_seen_hw, 4 * 1024 * 1024)
                        .unwrap();
                    assert!(
                        !batches.is_empty(),
                        "high_watermark()={hw} advanced past from_offset={last_seen_hw} with no fetchable batch"
                    );
                    last_seen_hw = hw;
                }
            }
        });

        writer_handle.join().unwrap();
        reader_handle.join().unwrap();
    }

    /// Polls a future exactly once with a no-op waker - enough to exercise
    /// `append_batch_async`'s synchronous early-return checks
    /// (detached/poisoned) without pulling a Tokio runtime into this crate's
    /// dev-dependencies just for one test (the crate only depends on
    /// `tokio`'s "sync" feature, PLAN §2.3).
    fn poll_once<F: std::future::Future>(fut: F) -> std::task::Poll<F::Output> {
        fn no_op(_: *const ()) {}
        fn clone(_: *const ()) -> std::task::RawWaker {
            raw_waker()
        }
        fn raw_waker() -> std::task::RawWaker {
            static VTABLE: std::task::RawWakerVTable =
                std::task::RawWakerVTable::new(clone, no_op, no_op, no_op);
            std::task::RawWaker::new(std::ptr::null(), &VTABLE)
        }
        let waker = unsafe { std::task::Waker::from_raw(raw_waker()) };
        let mut cx = std::task::Context::from_waker(&waker);
        let mut fut = Box::pin(fut);
        fut.as_mut().poll(&mut cx)
    }

    /// Consequence level: once a partition is
    /// `fsync_poisoned` (which `process_group` sets internally when
    /// `plan_fsync_failure_response` reports a straddle - exercised
    /// directly here since this crate has no hook to force a genuine fsync
    /// syscall failure), every further append must fail with
    /// `PartitionPoisoned` and stay that way until the directory is
    /// reopened; reads of already-published data are unaffected.
    #[test]
    fn fsync_poisoned_partition_refuses_appends_until_reopen() {
        let dir = temp_dir("partition-fsync-poison");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        part.append_batch(one_record_batch(0, 8)).unwrap();

        // What `process_group` does internally after detecting a straddled
        // fsync failure.
        part.inner
            .state
            .fsync_poisoned
            .store(true, Ordering::Release);

        assert!(matches!(
            part.append_batch(one_record_batch(0, 8)),
            Err(BusError::PartitionPoisoned)
        ));
        assert!(matches!(
            poll_once(part.append_batch_async(one_record_batch(0, 8))),
            std::task::Poll::Ready(Err(BusError::PartitionPoisoned))
        ));

        let reader = part.open_reader();
        // Poisoning blocks writes, not reads of already-durable data.
        assert_eq!(reader.fetch_from_offset(0, 1024).unwrap().len(), 1);

        drop(part);
        drop(reader);

        // Reopening the directory starts from fresh, un-poisoned state.
        let reopened =
            Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        reopened.append_batch(one_record_batch(0, 8)).unwrap();
    }

    /// M2 task 4 (PLAN-M2 §1a): the zero-copy path must write the exact
    /// same bytes `append_batch` would have written for an identical batch
    /// - compared byte-for-byte at the segment-file level, not just
    /// through the decoded view - and the result must still decode
    /// correctly through the normal read path.
    #[test]
    fn append_replicated_is_zero_copy_and_byte_identical_to_the_leaders_segment() {
        let leader_dir = temp_dir("partition-repl-leader");
        let leader = Partition::open(
            &leader_dir,
            RollPolicy::default(),
            Durability::FsyncBatch,
            8,
        )
        .unwrap();
        // base_offset 0 is already correct for the first append, so
        // `append_batch`'s patch is a no-op - these exact bytes are what a
        // real leader would have put on the wire for a follower.
        let wire_bytes = one_record_batch(12_345, 64);
        let leader_result = leader.append_batch(wire_bytes.clone()).unwrap();
        assert_eq!(leader_result.base_offset, 0);

        let follower_dir = temp_dir("partition-repl-follower");
        let follower = Partition::open(
            &follower_dir,
            RollPolicy::default(),
            Durability::FsyncBatch,
            8,
        )
        .unwrap();
        follower.set_leader_epoch(1).unwrap();
        let follower_result = follower
            .append_replicated(wire_bytes.clone(), 0, 1, 1)
            .unwrap();
        assert_eq!(follower_result.base_offset, 0);

        let leader_bytes = std::fs::read(log_path(&leader_dir, 0)).unwrap();
        let follower_bytes = std::fs::read(log_path(&follower_dir, 0)).unwrap();
        assert_eq!(
            leader_bytes, follower_bytes,
            "append_replicated must write the exact same bytes append_batch wrote for an \
             identical batch"
        );

        // `append_replicated` never advances `high_watermark` (`skip_hw`)
        // - a follower's own append landing is not evidence of quorum -
        // so raise it explicitly here the way a real follower would from
        // the leader's heartbeat/ack frames, before reading it back.
        assert_eq!(follower.high_watermark(), 0);
        follower.set_high_watermark(1);

        let follower_reader = follower.open_reader();
        let batches = follower_reader.fetch_from_offset(0, 1024 * 1024).unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].header().base_offset, 0);
        let records: Vec<_> = batches[0].records().collect::<Result<_>>().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].payload.len(), 64);
    }

    #[test]
    fn truncate_to_offset_rejects_below_high_watermark() {
        let dir = temp_dir("partition-truncate-below-hw");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        part.append_batch(one_record_batch(0, 8)).unwrap();
        part.append_batch(one_record_batch(0, 8)).unwrap();
        let hw = part.high_watermark();
        assert_eq!(hw, 2);

        let err = part.truncate_to_offset(0).unwrap_err();
        assert!(matches!(
            err,
            BusError::TruncateBelowHighWatermark { hw: 2, to: 0 }
        ));
    }

    /// A partition never driven by a `ReplicationCoordinator` stays in
    /// `HwTracking::FollowLeo`, where `hw` always equals `leo` - so every
    /// truncate test below first switches to `Manual` *before* appending
    /// anything, holding `hw` at 0 while `leo` advances, to reproduce the
    /// real scenario `truncate_to_offset` exists for: a leader/follower
    /// whose un-acknowledged tail must be discarded after a failover.
    fn open_with_hw_pinned_at_zero(dir: &Path) -> Partition {
        let part = Partition::open(dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        part.set_hw_tracking(HwTracking::Manual);
        part
    }

    /// Two leaders of ONE epoch are real (simultaneous self-elections, the
    /// RF=2 split): the one fenced by the other's Hello keeps the epoch
    /// number, so the number cannot stop a write it already admitted. The
    /// leadership stint can: once it is closed, its writes are refused at
    /// that same epoch. Closing an older stint leaves a newer one open.
    #[test]
    fn a_closed_leadership_stint_refuses_its_writes_at_the_same_epoch() {
        let dir = temp_dir("partition-leader-writes");
        let part = open_with_hw_pinned_at_zero(&dir);
        part.set_leader_epoch(5).unwrap();
        assert!(matches!(
            part.append_batch_as_leader(one_record_batch(0, 8), 5),
            Err(BusError::LeaderWritesClosed)
        ));
        part.open_leader_writes();
        part.append_batch_as_leader(one_record_batch(0, 8), 5)
            .unwrap();

        // A spare handle for the same term (promotion and poll both spawned
        // one): stopping it leaves the serving one's writes open.
        part.open_leader_writes();
        part.close_leader_writes().unwrap();
        part.append_batch_as_leader(one_record_batch(0, 8), 5)
            .unwrap();

        part.close_leader_writes().unwrap();
        assert!(matches!(
            part.append_batch_as_leader(one_record_batch(0, 8), 5),
            Err(BusError::LeaderWritesClosed)
        ));
        assert_eq!(part.log_end_offset(), 2);
    }

    fn three_record_batch() -> Bytes {
        let mut b = crate::batch::BatchBuilder::new(0, 1);
        for i in 0..3u8 {
            b.push(RecordInput::new(Bytes::from(vec![i]), 1_000))
                .unwrap();
        }
        b.build().unwrap()
    }

    fn open_three_batches_per_segment(dir: &Path) -> Partition {
        let policy = RollPolicy {
            max_batches: 3,
            ..RollPolicy::default()
        };
        Partition::open(dir, policy, Durability::FsyncBatch, 8).unwrap()
    }

    /// Four batches of three records: offsets 0-8 in sealed segment 0
    /// (batches at 0, 3 and 6), 9-11 in active segment 9.
    fn open_with_one_sealed_segment(dir: &Path, hw: HwTracking) -> Partition {
        let part = open_three_batches_per_segment(dir);
        part.set_hw_tracking(hw);
        for _ in 0..4 {
            part.append_batch(three_record_batch()).unwrap();
        }
        assert_eq!(part.sealed_segments().len(), 1);
        part
    }

    /// What the tests below remove from segment 0: a gap inside the batch
    /// at 0, the last two records of the batch at 3, and every record of the
    /// batch at 6, which stays as a header-only batch.
    const REMOVED: [u64; 6] = [1, 4, 5, 6, 7, 8];

    fn remove_from_segment_zero(part: &Partition) -> Result<RewriteOutcome> {
        part.rewrite_sealed_segment(0, |offset, _| !REMOVED.contains(&offset))
    }

    fn record_offsets(batches: &[BatchView], from: u64) -> Vec<u64> {
        batches
            .iter()
            .flat_map(|b| {
                let base = b.header().base_offset;
                b.records_from(from)
                    .map(move |r| base + u64::from(r.unwrap().offset_delta))
            })
            .collect()
    }

    /// Every record offset the partition serves. Raises the watermark to the
    /// log end first, so a partition tracking it by hand reads the same.
    fn served_offsets(part: &Partition) -> Vec<u64> {
        part.set_high_watermark(part.log_end_offset());
        let batches = part.open_reader().fetch_from_offset(0, usize::MAX).unwrap();
        record_offsets(&batches, 0)
    }

    fn kept_offsets() -> Vec<u64> {
        (0..12).filter(|o| !REMOVED.contains(o)).collect()
    }

    /// Where the batch header keeps its record count and the delta of its
    /// last offset.
    const RECORD_COUNT_AT: u64 = 12;
    const LAST_OFFSET_DELTA_AT: u64 = 16;

    /// Writes `value` over the little-endian `u32` at byte `pos` of `path`,
    /// as damage on disk or a forged copy would, and returns what was there.
    fn overwrite_u32(path: &Path, pos: u64, value: u32) -> u32 {
        let file = File::options().read(true).write(true).open(path).unwrap();
        let mut old = [0u8; 4];
        segment::pread_exact(&file, pos, &mut old).unwrap();
        segment::pwrite_all(&file, pos, &value.to_le_bytes()).unwrap();
        u32::from_le_bytes(old)
    }

    /// Runs `run` until the crash the fault hook already set on `dir`
    /// injects, then removes the hook. `run` owns what dies with the
    /// process; any other panic is passed on.
    fn run_until_crash(dir: &Path, run: impl FnOnce()) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        segment::faults::clear(dir);
        match outcome {
            Ok(()) => panic!("no crash was injected"),
            Err(payload) if payload.is::<segment::faults::Crash>() => {}
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// How a simulated crash meets the rename it interrupts.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum RenameCrash {
        /// The process dies right before the rename.
        Before,
        /// It dies right after it, and the rename had reached the disk.
        AfterKept,
        /// It dies right after it, before a directory fsync, and the rename
        /// never reached the disk.
        AfterLost,
    }

    /// Runs `run` until it crashes at the rename of `from` onto `to`, then
    /// leaves `dir` as the disk holds it after that crash.
    fn crash_at_rename(dir: &Path, from: &Path, to: &Path, crash: RenameCrash, run: impl FnOnce()) {
        // A lost rename leaves at its target what the rename replaced.
        let replaced = temp_dir("partition-crash-replaced").join("target");
        let (hook_from, hook_to, hook_replaced) =
            (from.to_path_buf(), to.to_path_buf(), replaced.clone());
        let mut fired = false;
        segment::faults::set(dir, move |op| match op {
            segment::faults::Op::Rename { from, to }
                if !fired && from == hook_from && to == hook_to =>
            {
                fired = true;
                if to.exists() {
                    std::fs::copy(to, &hook_replaced).unwrap();
                }
                match crash {
                    RenameCrash::Before => segment::faults::Fault::CrashBefore,
                    RenameCrash::AfterKept | RenameCrash::AfterLost => {
                        segment::faults::Fault::CrashAfter
                    }
                }
            }
            _ => segment::faults::Fault::None,
        });
        run_until_crash(dir, run);
        if crash == RenameCrash::AfterLost {
            std::fs::rename(to, from).unwrap();
            if replaced.exists() {
                std::fs::copy(&replaced, to).unwrap();
            }
        }
    }

    /// The renames moving a rewrite of segment 0 into place, in order, each
    /// with whether the rewrite is committed once that rename is on disk.
    fn rewrite_renames(dir: &Path) -> Vec<(PathBuf, PathBuf, bool)> {
        let log = log_path(dir, 0);
        let oidx = segment::offset_index_path(dir, 0);
        vec![
            (
                segment::cleaned_path(&oidx),
                segment::swap_path(&oidx),
                false,
            ),
            (segment::cleaned_path(&log), segment::swap_path(&log), true),
            (segment::swap_path(&oidx), oidx.clone(), true),
            (segment::swap_path(&log), log, true),
        ]
    }

    /// Opens `dir` and checks it holds one whole segment 0 - the old one, or
    /// the rewritten one when `committed` - never the new index over the old
    /// log, with nothing of the rewrite left and the log end and appends
    /// unchanged.
    fn assert_opens_whole(dir: &Path, committed: bool, case: &str) {
        let part = open_three_batches_per_segment(dir);
        let leftovers: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".cleaned") || name.ends_with(".swap"))
            .collect();
        assert!(leftovers.is_empty(), "{case}: {leftovers:?}");
        let expected = if committed {
            kept_offsets()
        } else {
            (0..12).collect()
        };
        assert_eq!(served_offsets(&part), expected, "{case}");
        // Reached through the offset index, which lands mid-batch when it
        // does not belong to the log.
        let from_three = part.open_reader().fetch_from_offset(3, 1).unwrap();
        assert_eq!(from_three[0].header().base_offset, 3, "{case}");
        assert_eq!(part.log_end_offset(), 12, "{case}");
        let next = part.append_batch(three_record_batch()).unwrap();
        assert_eq!(next.base_offset, 12, "{case}");
    }

    /// A process killed at any rename of a rewrite - before it, or after it
    /// with the rename on disk or lost with the missing directory fsync -
    /// opens again to the old segment before the commit point and to the
    /// rewritten one from it on.
    #[test]
    fn a_rewrite_interrupted_at_any_rename_opens_as_the_old_or_the_new_segment() {
        for crash in [
            RenameCrash::Before,
            RenameCrash::AfterKept,
            RenameCrash::AfterLost,
        ] {
            let mut committed_before = false;
            for step in 0..4 {
                let dir = temp_dir("partition-rewrite-interrupted");
                let (from, to, committed_after) = rewrite_renames(&dir).swap_remove(step);
                let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
                crash_at_rename(&dir, &from, &to, crash, move || {
                    let _ = remove_from_segment_zero(&part);
                });
                let committed = if crash == RenameCrash::AfterKept {
                    committed_after
                } else {
                    committed_before
                };
                let case = format!("{crash:?} the rename onto {}", to.display());
                assert_opens_whole(&dir, committed, &case);
                committed_before = committed_after;
            }
        }
    }

    /// An open finishing a committed rewrite, itself killed at either of
    /// the renames moving it into place, finishes it on the next open.
    #[test]
    fn an_interrupted_recovery_still_finishes_the_committed_rewrite() {
        for crash in [
            RenameCrash::Before,
            RenameCrash::AfterKept,
            RenameCrash::AfterLost,
        ] {
            for step in [2, 3] {
                let dir = temp_dir("partition-recovery-interrupted");
                // Killed right after the commit point: the rewrite waits as
                // `.log.swap`, its index staged as `.oidx.swap`.
                let (from, to, _) = rewrite_renames(&dir).swap_remove(2);
                let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
                crash_at_rename(&dir, &from, &to, RenameCrash::Before, move || {
                    let _ = remove_from_segment_zero(&part);
                });

                let (from, to, _) = rewrite_renames(&dir).swap_remove(step);
                crash_at_rename(&dir, &from, &to, crash, || {
                    let _ = open_three_batches_per_segment(&dir);
                });
                let case = format!("recovery: {crash:?} the rename onto {}", to.display());
                assert_opens_whole(&dir, true, &case);
            }
        }
    }

    /// Whoever finishes a rewrite syncs the directory between moving its
    /// index and its log into place, also when the index already is: an
    /// earlier attempt may have moved it and failed that very fsync, and a
    /// rename no fsync covered may reach the disk after a later one.
    #[test]
    fn finishing_a_rewrite_syncs_the_directory_before_moving_its_log() {
        let dir = temp_dir("partition-rewrite-barrier");
        let log = log_path(&dir, 0);
        {
            let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
            let oidx = segment::offset_index_path(&dir, 0);
            let mut index_moved = false;
            segment::faults::set(&dir, move |op| match op {
                segment::faults::Op::Rename { to, .. } if to == oidx => {
                    index_moved = true;
                    segment::faults::Fault::None
                }
                segment::faults::Op::SyncDir if index_moved => {
                    index_moved = false;
                    segment::faults::Fault::Fail
                }
                _ => segment::faults::Fault::None,
            });
            // Past its commit point the rewrite stands, moved into place or
            // not.
            remove_from_segment_zero(&part).unwrap();
            segment::faults::clear(&dir);
            assert!(segment::swap_path(&log).exists());
            assert_eq!(served_offsets(&part), kept_offsets());
        }

        let trace = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&trace);
        let hook_log = log.clone();
        segment::faults::set(&dir, move |op| {
            seen.lock().push(match op {
                segment::faults::Op::Rename { to, .. } if to == hook_log => "log moved",
                segment::faults::Op::SyncDir => "directory synced",
                _ => "other",
            });
            segment::faults::Fault::None
        });
        let part = open_three_batches_per_segment(&dir);
        segment::faults::clear(&dir);
        let trace = trace.lock().clone();
        let moved = trace
            .iter()
            .position(|&op| op == "log moved")
            .expect("the open finished the rewrite");
        assert!(
            moved > 0 && trace[moved - 1] == "directory synced",
            "{trace:?}"
        );
        assert_eq!(served_offsets(&part), kept_offsets());
    }

    /// A read from a removed offset starts at the next record still there:
    /// inside a batch, past a batch's trailing gap, and past a header-only
    /// batch into the next segment. Removed offsets do not count toward
    /// `max_records`, so a one-record fetch still reaches that record.
    #[test]
    fn reading_from_a_removed_offset_starts_at_the_next_record_present() {
        let dir = temp_dir("partition-read-removed");
        let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
        let outcome = remove_from_segment_zero(&part).unwrap();
        assert_eq!(outcome.removed_records, 6);
        assert!(outcome.len_after < outcome.len_before);

        let reader = part.open_reader();
        for (from, next) in [(1, 2), (4, 9), (6, 9), (8, 9)] {
            let batches = reader
                .fetch_from_offset_limited(from, usize::MAX, 1)
                .unwrap();
            let first = record_offsets(&batches, from).first().copied();
            assert_eq!(first, Some(next), "reading from {from}");
        }
    }

    /// A reader that listed the segments before a rewrite was installed
    /// keeps reading the file and index it listed, not the new file through
    /// the old index.
    #[test]
    fn a_reader_listing_from_before_a_rewrite_keeps_reading_the_old_segment() {
        let dir = temp_dir("partition-rewrite-old-reader");
        let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
        let reader = part.open_reader();
        let listed = reader.state.segments.read().clone();
        remove_from_segment_zero(&part).unwrap();

        let batches = reader
            .fetch_from_offset_with_snapshot(listed, 3, usize::MAX, usize::MAX)
            .unwrap();
        assert_eq!(record_offsets(&batches, 3), (3..12).collect::<Vec<_>>());
    }

    /// Retention ages a sealed segment by its log's mtime: a rewrite must
    /// not make an old segment look new.
    #[test]
    fn a_rewrite_keeps_the_segments_age() {
        let dir = temp_dir("partition-rewrite-age");
        let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
        let a_year_ago = std::time::SystemTime::now() - Duration::from_secs(365 * 24 * 3600);
        File::options()
            .write(true)
            .open(log_path(&dir, 0))
            .unwrap()
            .set_modified(a_year_ago)
            .unwrap();
        remove_from_segment_zero(&part).unwrap();

        let modified = std::fs::metadata(log_path(&dir, 0))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(modified, a_year_ago);
    }

    /// A truncate landing inside a rewritten batch's span drops the batch
    /// whole, its remaining records included, as for any batch straddling
    /// the cut: the log ends where the batch began.
    #[test]
    fn truncating_inside_a_rewritten_batch_drops_the_whole_batch() {
        let dir = temp_dir("partition-truncate-rewritten");
        {
            let part = open_with_one_sealed_segment(&dir, HwTracking::Manual);
            remove_from_segment_zero(&part).unwrap();
            // Record 3 survived; offsets 4 and 5 are the batch's gap.
            assert_eq!(part.truncate_to_offset(5).unwrap(), 3);
            assert_eq!(served_offsets(&part), [0, 2]);
            let next = part.append_batch(three_record_batch()).unwrap();
            assert_eq!(next.base_offset, 3);
        }
        let part = open_three_batches_per_segment(&dir);
        assert_eq!(served_offsets(&part), [0, 2, 3, 4, 5]);
    }

    /// A log that ends in removed offsets still ends after them: the log
    /// end, an open replaying the compacted batches of its active segment
    /// and the next append all count the gap.
    #[test]
    fn a_log_ending_in_a_gap_ends_after_the_gap() {
        let dir = temp_dir("partition-trailing-gap");
        {
            let part = open_with_one_sealed_segment(&dir, HwTracking::Manual);
            remove_from_segment_zero(&part).unwrap();
            // Cuts right after the batch at 3, which lost offsets 4 and 5:
            // rewritten segment 0 becomes the active one, ending in that gap.
            assert_eq!(part.truncate_to_offset(6).unwrap(), 6);
        }
        let part = open_three_batches_per_segment(&dir);
        assert_eq!(part.log_end_offset(), 6);
        assert_eq!(served_offsets(&part), [0, 2, 3]);
        let next = part.append_batch(three_record_batch()).unwrap();
        assert_eq!(next.base_offset, 6);
        assert_eq!(served_offsets(&part), [0, 2, 3, 6, 7, 8]);
    }

    /// A follower catching up from a leader that rewrote a segment copies
    /// the compacted batches as they are and replays them on open; a local
    /// write claiming gaps is refused.
    #[test]
    fn a_follower_copies_and_replays_rewritten_batches() {
        let leader_dir = temp_dir("partition-rewrite-leader");
        let leader = open_with_one_sealed_segment(&leader_dir, HwTracking::FollowLeo);
        remove_from_segment_zero(&leader).unwrap();
        let raw = leader
            .open_reader()
            .fetch_raw_from_offset(0, usize::MAX)
            .unwrap();
        assert!(matches!(
            leader.append_batch(raw[0].bytes.clone()),
            Err(BusError::BadMagic(crate::batch::MAGIC_COMPACTED))
        ));

        let follower_dir = temp_dir("partition-rewrite-follower");
        {
            let follower = Partition::open(
                &follower_dir,
                RollPolicy::default(),
                Durability::FsyncBatch,
                8,
            )
            .unwrap();
            follower.set_leader_epoch(1).unwrap();
            for batch in &raw {
                follower
                    .append_replicated(batch.bytes.clone(), batch.base_offset, 1, 1)
                    .unwrap();
            }
        }
        let follower = Partition::open(
            &follower_dir,
            RollPolicy::default(),
            Durability::FsyncBatch,
            8,
        )
        .unwrap();
        assert_eq!(follower.log_end_offset(), 12);
        assert_eq!(served_offsets(&follower), [0, 2, 3, 9, 10, 11]);
    }

    /// The log as files and lengths, to show an error changed nothing.
    fn log_files(dir: &Path) -> Vec<(String, u64)> {
        let mut files: Vec<(String, u64)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
            .map(|e| {
                let name = e.file_name().into_string().unwrap();
                (name, e.metadata().unwrap().len())
            })
            .collect();
        files.sort();
        files
    }

    /// Three batches of three records in the active segment (log end 9),
    /// or `open_with_one_sealed_segment`'s layout (log end 12), so a cut
    /// lands either in the active segment or in a sealed one reopened for
    /// writing.
    fn open_for_truncate(dir: &Path, sealed: bool) -> (Partition, u64) {
        if sealed {
            return (open_with_one_sealed_segment(dir, HwTracking::Manual), 12);
        }
        let part = Partition::open(dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        part.set_hw_tracking(HwTracking::Manual);
        for _ in 0..3 {
            part.append_batch(three_record_batch()).unwrap();
        }
        (part, 9)
    }

    /// A truncate never cuts below what a majority holds. The cut lands on
    /// a batch boundary, which is checked against the committed offset
    /// before anything changes, not only the offset asked for; and a batch
    /// whose header is damaged stops the truncate instead of passing for
    /// the end of the log. Either way the log, its later segments included,
    /// stays as it was and still takes appends at its end.
    #[test]
    fn a_truncate_never_cuts_below_the_committed_offset() {
        for sealed in [false, true] {
            // Offset 7 lies inside the batch at 6: the cut would land at 6.
            let dir = temp_dir("partition-truncate-boundary-committed");
            let (part, leo) = open_for_truncate(&dir, sealed);
            part.set_committed_offset(7);
            let files = log_files(&dir);
            let refused = part.truncate_to_offset_for_leader_authority(7, 0);
            assert!(
                matches!(
                    refused,
                    Err(BusError::TruncateBelowCommitted {
                        committed: 7,
                        to: 6
                    })
                ),
                "sealed {sealed}: {refused:?}"
            );
            assert_log_kept(&part, &dir, &files, leo, 7);

            // The first batch claims offsets 0-3 for its three records.
            let dir = temp_dir("partition-truncate-damaged-header");
            let (part, leo) = open_for_truncate(&dir, sealed);
            part.set_committed_offset(6);
            assert_eq!(
                overwrite_u32(&log_path(&dir, 0), LAST_OFFSET_DELTA_AT, 3),
                2
            );
            let files = log_files(&dir);
            let refused = part.truncate_to_offset_for_leader_authority(6, 0);
            assert!(
                matches!(refused, Err(BusError::BatchOffsetsInvalid { .. })),
                "sealed {sealed}: {refused:?}"
            );
            assert_log_kept(&part, &dir, &files, leo, 6);
        }
    }

    fn assert_log_kept(
        part: &Partition,
        dir: &Path,
        files: &[(String, u64)],
        leo: u64,
        committed: u64,
    ) {
        assert_eq!(log_files(dir), files);
        assert_eq!(part.log_end_offset(), leo);
        assert_eq!(part.committed_offset(), committed);
        part.set_high_watermark(leo);
        let read = part.open_reader().fetch_from_offset(3, usize::MAX).unwrap();
        assert_eq!(record_offsets(&read, 3), (3..leo).collect::<Vec<_>>());
        let next = part.append_batch(three_record_batch()).unwrap();
        assert_eq!(next.base_offset, leo);
    }

    /// A compacted batch's checksum covers its header: a damaged record
    /// count or end offset is refused - by a read, a second rewrite and a
    /// follower - instead of hiding the records past the count or letting a
    /// read skip records the batch still holds.
    #[test]
    fn a_compacted_batch_with_a_damaged_header_is_refused() {
        let dir = temp_dir("partition-compacted-damaged");
        let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
        remove_from_segment_zero(&part).unwrap();
        let log = log_path(&dir, 0);
        // The batch at 0 holds records 0 and 2 over offsets 0-2. Claiming
        // one record hides record 2; ending at offset 1 makes a read from 2
        // skip the batch, and with it record 2.
        for (field_at, damaged, read_from) in
            [(RECORD_COUNT_AT, 1, 0), (LAST_OFFSET_DELTA_AT, 1, 2)]
        {
            let original = overwrite_u32(&log, field_at, damaged);
            let damaged_log = std::fs::read(&log).unwrap();
            let case = format!("header byte {field_at} set to {damaged}");

            let read = part.open_reader().fetch_from_offset(read_from, usize::MAX);
            assert!(
                matches!(read, Err(BusError::CrcMismatch { .. })),
                "{case}: {:?}",
                read.map(|b| record_offsets(&b, read_from))
            );

            let rewrite = part.rewrite_sealed_segment(0, |offset, _| offset != 2);
            assert!(
                matches!(rewrite, Err(BusError::CrcMismatch { .. })),
                "{case}"
            );
            assert_eq!(std::fs::read(&log).unwrap(), damaged_log, "{case}");

            let batch_len = BATCH_HEADER_LEN
                + u32::from_le_bytes(damaged_log[..4].try_into().unwrap()) as usize;
            let copy = Bytes::copy_from_slice(&damaged_log[..batch_len]);
            let follower_dir = temp_dir("partition-compacted-damaged-follower");
            let follower = Partition::open(
                &follower_dir,
                RollPolicy::default(),
                Durability::FsyncBatch,
                8,
            )
            .unwrap();
            follower.set_leader_epoch(1).unwrap();
            let replicated = follower.append_replicated(copy, 0, 1, 1);
            assert!(
                matches!(replicated, Err(BusError::CrcMismatch { .. })),
                "{case}"
            );
            assert_eq!(follower.log_end_offset(), 0, "{case}");

            assert_eq!(overwrite_u32(&log, field_at, original), damaged);
        }
        assert_eq!(served_offsets(&part), kept_offsets());
    }

    /// A log ending in a compacted batch whose end offset was damaged does
    /// not open shorter than what was durably acknowledged: the next append
    /// would reuse the offset of an acknowledged record. The open refuses
    /// and leaves the file for repair.
    #[test]
    fn an_open_refuses_a_log_damaged_below_what_was_acknowledged() {
        let dir = temp_dir("partition-trailing-compacted-damaged");
        {
            let part = open_with_one_sealed_segment(&dir, HwTracking::Manual);
            part.rewrite_sealed_segment(0, |offset, _| offset != 4)
                .unwrap();
            // Segment 0 becomes the active one again, ending in the batch at
            // 3, which now holds records 3 and 5.
            assert_eq!(part.truncate_to_offset(6).unwrap(), 6);
            assert_eq!(part.set_high_watermark(6), 6);
            assert_eq!(part.set_committed_offset(6), 6);
            part.flush_meta().unwrap();
        }
        let log = log_path(&dir, 0);
        let first_len = {
            let bytes = std::fs::read(&log).unwrap();
            (BATCH_HEADER_LEN + u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize) as u64
        };
        assert_eq!(overwrite_u32(&log, first_len + LAST_OFFSET_DELTA_AT, 1), 2);
        let damaged_log = std::fs::read(&log).unwrap();

        match Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8) {
            Ok(_) => panic!("opened a log damaged below its acknowledged end"),
            Err(BusError::SegmentCorrupt {
                file_pos, source, ..
            }) => {
                assert_eq!(file_pos, first_len);
                assert!(matches!(*source, BusError::CrcMismatch { .. }), "{source}");
            }
            Err(e) => panic!("{e}"),
        }
        assert_eq!(std::fs::read(&log).unwrap(), damaged_log);
        assert!(cut_files(&dir).is_empty());
    }

    /// The batches of segment 0 once record 4 is gone, as a leader sends
    /// them: at 0 (records 0-2), at 3 (compacted, records 3 and 5) and at 6
    /// (records 6-8).
    fn batches_around_a_compacted_one() -> Vec<Bytes> {
        let dir = temp_dir("partition-compacted-source");
        let part = open_with_one_sealed_segment(&dir, HwTracking::Manual);
        part.rewrite_sealed_segment(0, |offset, _| offset != 4)
            .unwrap();
        let log = Bytes::from(std::fs::read(log_path(&dir, 0)).unwrap());
        let mut batches = Vec::new();
        let mut at = 0;
        while at < log.len() {
            let len =
                BATCH_HEADER_LEN + u32::from_le_bytes(log[at..at + 4].try_into().unwrap()) as usize;
            batches.push(log.slice(at..at + len));
            at += len;
        }
        let bases: Vec<u64> = batches
            .iter()
            .map(|b| BatchHeader::decode(b).unwrap().base_offset)
            .collect();
        assert_eq!(bases, [0, 3, 6]);
        assert!(BatchHeader::decode(&batches[1]).unwrap().is_compacted());
        batches
    }

    /// A follower that holds those batches in its active segment and saw
    /// every offset through 9 acknowledged, with the `partition.meta` a
    /// crash before the next lazy write (`META_PERSIST_INTERVAL`) leaves:
    /// watermark and committed offset still at 3. Returns that stale copy,
    /// for a test to put back after an open writes a newer one.
    fn follower_with_meta_behind_its_acknowledgements(dir: &Path) -> Vec<u8> {
        let batches = batches_around_a_compacted_one();
        let follower =
            Partition::open(dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        follower.set_hw_tracking(HwTracking::Manual);
        follower.set_leader_epoch(1).unwrap();
        follower
            .append_replicated(batches[0].clone(), 0, 1, 1)
            .unwrap();
        assert_eq!(follower.set_high_watermark(3), 3);
        assert_eq!(follower.set_committed_offset(3), 3);
        follower.flush_meta().unwrap();
        let stale_meta = std::fs::read(crate::meta::meta_path(dir)).unwrap();
        for (batch, base) in batches[1..].iter().zip([3, 6]) {
            follower
                .append_replicated(batch.clone(), base, 1, 1)
                .unwrap();
        }
        assert_eq!(follower.set_high_watermark(9), 9);
        assert_eq!(follower.set_committed_offset(9), 9);
        drop(follower);
        // The clean close just persisted 9; the crash came before that.
        std::fs::write(crate::meta::meta_path(dir), &stale_meta).unwrap();
        stale_meta
    }

    /// Where a batch header keeps its body length and its version.
    const BODY_LEN_AT: u64 = 0;
    const MAGIC_AT: u64 = 28;

    /// The files crash recovery saved cut bytes in, in `dir`.
    fn cut_files(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut found: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains(".log.cut-"))
            })
            .collect();
        found.sort();
        found
    }

    /// Damage inside the log above the persisted floor is cut like a torn
    /// append when that floor lags the acknowledgements (owner decision 10):
    /// the partition opens at the floor, so a replica fetches the rest from
    /// its leader, but every cut byte is saved first, and the report names
    /// the intact batch past the damage whenever there is one. Neither a
    /// damaged length (past the end of the file, or swallowing the batch
    /// after it) nor a damaged version hides that batch from the search.
    #[test]
    fn damage_followed_by_more_of_the_log_is_cut_and_saved_above_the_floor() {
        let dir = temp_dir("partition-damage-above-floor");
        let stale_meta = follower_with_meta_behind_its_acknowledgements(&dir);
        let log = log_path(&dir, 0);
        let intact = std::fs::read(&log).unwrap();
        let u32_at = |at: u64| {
            let at = at as usize;
            u32::from_le_bytes(intact[at..at + 4].try_into().unwrap())
        };
        let second = BATCH_HEADER_LEN as u64 + u64::from(u32_at(0));
        let third = second + BATCH_HEADER_LEN as u64 + u64::from(u32_at(second));
        let third_len = intact.len() as u64 - third;
        assert_eq!(u32_at(second + LAST_OFFSET_DELTA_AT), 2);
        let crc_at = |batch: u64| batch + BATCH_HEADER_LEN as u64 - 4;
        // What the damage looks like, and whether the batch at 6 after it
        // is still intact.
        let cases: [(&str, Vec<(u64, u32)>, &str, bool); 5] = [
            (
                "end delta 2 set to 3",
                vec![(second + LAST_OFFSET_DELTA_AT, 3)],
                "batch CRC mismatch",
                true,
            ),
            (
                "end delta 2 set to 3, the batch after it damaged too",
                vec![
                    (second + LAST_OFFSET_DELTA_AT, 3),
                    (crc_at(third), u32_at(crc_at(third)) ^ 1),
                ],
                "batch CRC mismatch",
                false,
            ),
            (
                "length past the end of the file",
                vec![(second + BODY_LEN_AT, u32::MAX - 64)],
                "truncated batch",
                true,
            ),
            (
                "length swallowing the batch after it",
                vec![(second + BODY_LEN_AT, u32_at(second) + third_len as u32)],
                "batch CRC mismatch",
                true,
            ),
            (
                "unknown version",
                vec![(
                    second + MAGIC_AT,
                    (u32_at(second + MAGIC_AT) & 0xFFFF_0000) | 7,
                )],
                "unsupported batch magic/version 0x0007",
                true,
            ),
        ];
        for durability in [Durability::FsyncBatch, Durability::Os] {
            for (damage, overwrites, cause, intact_after) in &cases {
                let case = format!("{damage}, {durability:?}");
                for &(at, value) in overwrites {
                    overwrite_u32(&log, at, value);
                }
                let damaged_log = std::fs::read(&log).unwrap();
                assert_ne!(damaged_log, intact, "{case}");

                let part = Partition::open(&dir, RollPolicy::default(), durability, 8)
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                assert_eq!(part.log_end_offset(), 3, "{case}");
                assert_eq!(
                    std::fs::read(&log).unwrap(),
                    &intact[..second as usize],
                    "{case}"
                );
                let report = part.recovery_report().cloned().expect("a cut is reported");
                assert_eq!(report.cut_file_pos, second, "{case}");
                assert_eq!(report.cut_offset, 3, "{case}");
                let floor = if matches!(durability, Durability::Os) {
                    0
                } else {
                    3
                };
                assert_eq!(report.durable_floor, floor, "{case}");
                assert!(report.cause.contains(cause), "{case}: {}", report.cause);
                let side_file = report.side_file.clone().expect("the cut bytes are saved");
                assert_eq!(
                    std::fs::read(&side_file).unwrap(),
                    &damaged_log[second as usize..],
                    "{case}"
                );
                assert_eq!(report.saved_bytes, damaged_log.len() as u64 - second);
                let found = intact_after.then_some(IntactBatch {
                    file_pos: third,
                    base_offset: 6,
                });
                assert_eq!(report.intact_batch_beyond_cut, found, "{case}");
                assert!(report.search_complete, "{case}");
                assert_eq!(served_offsets(&part), [0, 1, 2], "{case}");
                drop(part);

                std::fs::remove_file(&side_file).unwrap();
                std::fs::write(&log, &intact).unwrap();
                std::fs::write(crate::meta::meta_path(&dir), &stale_meta).unwrap();
            }
        }
        assert_eq!(std::fs::read(&log).unwrap(), intact);
    }

    /// A torn append is still recovered with the same stale watermarks: the
    /// open drops the torn bytes, and only those, so the log ends where the
    /// last whole batch does and the next replicated batch lands there. The
    /// torn bytes are kept beside the segment.
    #[test]
    fn a_torn_tail_still_opens_with_meta_behind_its_acknowledgements() {
        let dir = temp_dir("partition-torn-after-acknowledged");
        let stale_meta = follower_with_meta_behind_its_acknowledgements(&dir);
        let log = log_path(&dir, 0);
        let intact = std::fs::read(&log).unwrap();
        let next = {
            let mut b = crate::batch::BatchBuilder::new(9, 1);
            for i in 0..3u8 {
                b.push(RecordInput::new(Bytes::from(vec![i; 64]), 1_000))
                    .unwrap();
            }
            b.build().unwrap()
        };
        let half_body = BATCH_HEADER_LEN + (next.len() - BATCH_HEADER_LEN) / 2;
        let unwritten = vec![0u8; 64 * 1024];
        let torn: [(&str, Vec<u8>); 3] = [
            ("inside the header", next[..20].to_vec()),
            ("inside the body", next[..half_body].to_vec()),
            (
                "inside the body, then unwritten space",
                [&next[..half_body], &unwritten[..]].concat(),
            ),
        ];
        for durability in [Durability::FsyncBatch, Durability::Os] {
            for (tear, tail) in &torn {
                let case = format!("torn {tear}, {durability:?}");
                std::fs::write(&log, [&intact[..], &tail[..]].concat()).unwrap();
                std::fs::write(crate::meta::meta_path(&dir), &stale_meta).unwrap();

                let part = Partition::open(&dir, RollPolicy::default(), durability, 8)
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                assert_eq!(std::fs::read(&log).unwrap(), intact, "{case}");
                assert_eq!(part.log_end_offset(), 9, "{case}");
                let report = part.recovery_report().cloned().expect("a cut is reported");
                let side_file = report.side_file.expect("the torn bytes are saved");
                assert_eq!(std::fs::read(&side_file).unwrap(), *tail, "{case}");
                assert_eq!(report.intact_batch_beyond_cut, None, "{case}");
                assert_eq!(served_offsets(&part), [0, 1, 2, 3, 5, 6, 7, 8], "{case}");
                part.set_hw_tracking(HwTracking::Manual);
                let landed = part.append_replicated(next.clone(), 9, 1, 1).unwrap();
                assert_eq!(landed.file_pos, intact.len() as u64, "{case}");
                drop(part);
                std::fs::remove_file(&side_file).unwrap();
                std::fs::write(&log, &intact).unwrap();
            }
        }
    }

    /// A partition durable through offset 9, three batches of three records
    /// each fsynced, whose `partition.meta` says so: watermark and committed
    /// offset 9. Returns the log as it stands.
    fn durable_through_nine(dir: &Path) -> Vec<u8> {
        let part = Partition::open(dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        for _ in 0..3 {
            part.append_batch(three_record_batch()).unwrap();
        }
        assert_eq!(part.high_watermark(), 9);
        assert_eq!(part.set_committed_offset(9), 9);
        part.flush_meta().unwrap();
        drop(part);
        std::fs::read(log_path(dir, 0)).unwrap()
    }

    /// What a power cut can leave of two appends a group wrote before their
    /// common fsync, after a log of `durable` bytes: batch A at 9, five
    /// records over about five pages, missing a page in the middle, then
    /// batch B at 14, whole or only its first 60 bytes. Neither was
    /// acknowledged. Returns those bytes and where B starts in them.
    fn torn_group(durable: &[u8], whole_b: bool) -> (Vec<u8>, usize) {
        let mut noise = 0x2545_F491_4F6C_DD1Du64;
        let mut a = crate::batch::BatchBuilder::new(9, 1).with_codec(crate::batch::Codec::None);
        for _ in 0..5 {
            let payload: Vec<u8> = (0..4000)
                .map(|_| {
                    noise ^= noise << 13;
                    noise ^= noise >> 7;
                    noise ^= noise << 17;
                    noise as u8
                })
                .collect();
            a.push(RecordInput::new(Bytes::from(payload), 1_000))
                .unwrap();
        }
        let mut tail = a.build().unwrap().to_vec();
        let b_at = tail.len();
        // The third page of the file never reached the disk.
        let page = 4096;
        assert!(durable.len() < 2 * page && durable.len() + b_at > 3 * page);
        tail[2 * page - durable.len()..3 * page - durable.len()].fill(0);
        let mut b = crate::batch::BatchBuilder::new(14, 1);
        for i in 0..3u8 {
            b.push(RecordInput::new(Bytes::from(vec![i + 1; 64]), 1_000))
                .unwrap();
        }
        let b = b.build().unwrap();
        tail.extend_from_slice(if whole_b { &b } else { &b[..60] });
        (tail, b_at)
    }

    /// A group commit torn by a power cut on a healthy disk - batch A with a
    /// page missing, then a fragment of batch B or all of it - reopens at
    /// the persisted floor instead of refusing, whatever the fsync policy.
    /// The cut bytes are kept beside the segment, exactly; the report says
    /// whether an intact batch followed; the saved file is never taken for
    /// a segment, and the next open finds nothing more to cut.
    #[test]
    fn a_torn_group_commit_opens_at_the_floor_and_keeps_the_cut_bytes() {
        for whole_b in [false, true] {
            for durability in [Durability::FsyncBatch, Durability::Os] {
                let case = format!("whole B {whole_b}, {durability:?}");
                let dir = temp_dir("partition-torn-group");
                let durable = durable_through_nine(&dir);
                let (tail, b_at) = torn_group(&durable, whole_b);
                let log = log_path(&dir, 0);
                std::fs::write(&log, [&durable[..], &tail[..]].concat()).unwrap();

                let part = Partition::open(&dir, RollPolicy::default(), durability, 8)
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                assert_eq!(part.log_end_offset(), 9, "{case}");
                assert_eq!(std::fs::read(&log).unwrap(), durable, "{case}");
                let report = part.recovery_report().cloned().expect("a cut is reported");
                assert_eq!(report.segment_base_offset, 0, "{case}");
                assert_eq!(report.segment_path, log, "{case}");
                assert_eq!(report.cut_file_pos, durable.len() as u64, "{case}");
                assert_eq!(report.cut_offset, 9, "{case}");
                assert_eq!(report.cut_bytes, tail.len() as u64, "{case}");
                assert_eq!(report.saved_bytes, tail.len() as u64, "{case}");
                assert!(
                    report.cause.contains("batch CRC mismatch"),
                    "{case}: {}",
                    report.cause
                );
                let found = whole_b.then_some(IntactBatch {
                    file_pos: (durable.len() + b_at) as u64,
                    base_offset: 14,
                });
                assert_eq!(report.intact_batch_beyond_cut, found, "{case}");
                assert!(report.search_complete, "{case}");
                let side_file = report.side_file.clone().expect("the cut bytes are saved");
                assert_eq!(std::fs::read(&side_file).unwrap(), tail, "{case}");
                assert_eq!(cut_files(&dir), [side_file.clone()], "{case}");
                assert_eq!(served_offsets(&part), (0..9).collect::<Vec<_>>(), "{case}");
                let landed = part.append_batch(three_record_batch()).unwrap();
                assert_eq!(landed.base_offset, 9, "{case}");
                assert_eq!(landed.file_pos, durable.len() as u64, "{case}");
                drop(part);

                let part = Partition::open(&dir, RollPolicy::default(), durability, 8)
                    .unwrap_or_else(|e| panic!("{case}, reopened: {e}"));
                assert!(part.recovery_report().is_none(), "{case}");
                assert_eq!(part.log_end_offset(), 12, "{case}");
                assert!(part.sealed_segments().is_empty(), "{case}");
                assert_eq!(served_offsets(&part), (0..12).collect::<Vec<_>>(), "{case}");
                assert_eq!(std::fs::read(&side_file).unwrap(), tail, "{case}");
            }
        }
    }

    /// The same torn group under watermarks persisted past it: the records
    /// of A were reported durable, so the damage is below the floor and the
    /// open refuses, the log left byte for byte and nothing saved beside it.
    #[test]
    fn a_torn_group_commit_below_the_persisted_floor_is_refused() {
        let dir = temp_dir("partition-torn-group-below-floor");
        let durable = durable_through_nine(&dir);
        let (tail, _) = torn_group(&durable, true);
        let log = log_path(&dir, 0);
        std::fs::write(&log, [&durable[..], &tail[..]].concat()).unwrap();
        crate::meta::write_meta(
            &dir,
            &crate::meta::PartitionMeta {
                high_watermark: 14,
                leader_epoch: 0,
                leo_hint: 17,
                committed_offset: Some(14),
                set_change_stored: false,
            },
        )
        .unwrap();
        let before = std::fs::read(&log).unwrap();

        match Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8) {
            Ok(part) => panic!("opened at {} below the floor", part.log_end_offset()),
            Err(BusError::SegmentCorrupt {
                file_pos, source, ..
            }) => {
                assert_eq!(file_pos, durable.len() as u64);
                assert!(matches!(*source, BusError::CrcMismatch { .. }), "{source}");
            }
            Err(e) => panic!("{e}"),
        }
        assert_eq!(std::fs::read(&log).unwrap(), before);
        assert!(cut_files(&dir).is_empty());
    }

    /// A tail of nothing but zeros - written, or space the file was extended
    /// over, as a preallocation that moves the file size leaves - is cut
    /// with nothing saved: no reader could have served any of it. The cut
    /// is still reported.
    #[test]
    fn a_zero_tail_is_cut_without_a_side_file() {
        for extended in [false, true] {
            let case = if extended { "extended" } else { "written" };
            let dir = temp_dir("partition-zero-tail");
            let durable = durable_through_nine(&dir);
            let log = log_path(&dir, 0);
            let zeros: u64 = if extended { 64 << 20 } else { 256 << 10 };
            if extended {
                File::options()
                    .write(true)
                    .open(&log)
                    .unwrap()
                    .set_len(durable.len() as u64 + zeros)
                    .unwrap();
            } else {
                let tail = vec![0u8; zeros as usize];
                std::fs::write(&log, [&durable[..], &tail[..]].concat()).unwrap();
            }

            let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8)
                .unwrap_or_else(|e| panic!("{case}: {e}"));
            assert_eq!(part.log_end_offset(), 9, "{case}");
            assert_eq!(std::fs::read(&log).unwrap(), durable, "{case}");
            let report = part.recovery_report().cloned().expect("a cut is reported");
            assert_eq!(report.cut_file_pos, durable.len() as u64, "{case}");
            assert_eq!(report.cut_bytes, zeros, "{case}");
            assert_eq!(report.side_file, None, "{case}");
            assert_eq!(report.saved_bytes, 0, "{case}");
            assert_eq!(report.intact_batch_beyond_cut, None, "{case}");
            assert!(cut_files(&dir).is_empty(), "{case}");
        }
    }

    /// A V1 header with an empty body is what recovery takes for a torn
    /// header and cuts, with every batch after it. Neither write path may
    /// take one in: otherwise a plain close and reopen under `Os` (floor 0)
    /// would drop the acknowledged batch appended after it.
    #[test]
    fn neither_write_path_takes_a_v1_header_with_an_empty_body() {
        let mut empty = [0u8; BATCH_HEADER_LEN];
        BatchHeader {
            body_len: 0,
            base_offset: 0,
            record_count: 1,
            last_offset_delta: 0,
            base_timestamp_ms: 0,
            magic_version: crate::batch::MAGIC_V1,
            flags: 0,
            producer_epoch: 0,
            crc32c: 0,
        }
        .encode(&mut empty);
        let empty = Bytes::copy_from_slice(&empty);

        let dir = temp_dir("partition-empty-v1-local");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        match part.append_batch(empty.clone()) {
            Err(BusError::BatchRecordsInvalid { .. }) => {}
            other => panic!("local append: {other:?}"),
        }
        let mut good = crate::batch::BatchBuilder::new(0, 1);
        good.push(RecordInput::new(Bytes::from_static(b"kept"), 1_000))
            .unwrap();
        assert_eq!(
            part.append_batch(good.build().unwrap())
                .unwrap()
                .base_offset,
            0
        );
        drop(part);
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        assert_eq!(part.log_end_offset(), 1);
        assert!(part.recovery_report().is_none());
        drop(part);

        let dir = temp_dir("partition-empty-v1-replicated");
        let follower = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        match follower.append_replicated(empty, 0, 1, 1) {
            Err(BusError::BatchRecordsInvalid { .. }) => {}
            other => panic!("replicated append: {other:?}"),
        }
        assert_eq!(follower.log_end_offset(), 0);
    }

    /// The same for a V1 batch whose body checksum does not match, or whose
    /// bytes are not exactly one batch: recovery cuts either together with
    /// the acknowledged batch after it, so no write path may take one in.
    #[test]
    fn neither_write_path_takes_a_v1_batch_recovery_would_cut() {
        let mut one = crate::batch::BatchBuilder::new(0, 1);
        one.push(RecordInput::new(Bytes::from_static(b"one"), 1_000))
            .unwrap();
        let whole = one.build().unwrap();
        let mut bad_crc = whole.to_vec();
        bad_crc[36] ^= 0x01;
        let bad_crc = Bytes::from(bad_crc);
        let trailing = Bytes::from([&whole[..], &[0u8; 8][..]].concat());

        let dir = temp_dir("partition-bad-v1-local");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        match part.append_batch(bad_crc.clone()) {
            Err(BusError::CrcMismatch { .. }) => {}
            other => panic!("local append, bad checksum: {other:?}"),
        }
        match part.append_batch(trailing) {
            Err(BusError::BatchRecordsInvalid { .. }) => {}
            other => panic!("local append, trailing bytes: {other:?}"),
        }
        assert_eq!(part.append_batch(whole.clone()).unwrap().base_offset, 0);
        drop(part);
        let part = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        assert_eq!(part.log_end_offset(), 1);
        assert!(part.recovery_report().is_none());
        drop(part);

        let dir = temp_dir("partition-bad-v1-replicated");
        let follower = Partition::open(&dir, RollPolicy::default(), Durability::Os, 8).unwrap();
        match follower.append_replicated(bad_crc, 0, 1, 1) {
            Err(BusError::CrcMismatch { .. }) => {}
            other => panic!("replicated append, bad checksum: {other:?}"),
        }
        assert_eq!(follower.log_end_offset(), 0);
    }

    /// A V1 header torn by a power cut that kept the page after it but not
    /// the one before: its first 16 bytes, the length, base offset and
    /// record count, read zero, while the version and a stored checksum of
    /// 0 survive. Four payload bytes are enough for a producer to make that
    /// the checksum, and the checksum of an empty body is 0 too, so the
    /// header and its empty body check out. No V1 batch is empty, so the
    /// open takes it for the torn append it is and cuts it above the floor,
    /// whatever the fsync policy, instead of refusing every open; a forged
    /// empty V1 header in the cut bytes is not taken for an intact batch
    /// either. A whole, checksummed batch whose header breaks the V1 rule
    /// is still refused.
    #[test]
    fn a_torn_v1_header_over_an_empty_body_is_cut_above_the_floor() {
        let dir = temp_dir("partition-torn-empty-v1");
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        // A header, one record's 28 fixed bytes and 4012 of payload: the
        // first batch ends 16 bytes before the end of the first page.
        let mut first = crate::batch::BatchBuilder::new(0, 1).with_codec(crate::batch::Codec::None);
        first
            .push(RecordInput::new(Bytes::from(vec![0x42; 4012]), 1_000))
            .unwrap();
        part.append_batch(first.build().unwrap()).unwrap();
        let mut second =
            crate::batch::BatchBuilder::new(0, 1).with_codec(crate::batch::Codec::None);
        second
            .push(RecordInput::new(
                Bytes::from_static(&[0xbc, 0xb1, 0x97, 0x93]),
                1_000,
            ))
            .unwrap();
        let second = second.build().unwrap();
        assert_eq!(BatchHeader::decode(&second).unwrap().crc32c, 0);
        part.append_batch(second.clone()).unwrap();
        drop(part);
        let log = log_path(&dir, 0);
        let intact = std::fs::read(&log).unwrap();
        let torn_at = 4080;
        assert_eq!(intact.len(), torn_at + second.len());
        let floor_at_one = crate::meta::PartitionMeta {
            high_watermark: 1,
            leader_epoch: 0,
            leo_hint: 1,
            committed_offset: Some(1),
            set_change_stored: false,
        };
        let durabilities = [Durability::FsyncBatch, Durability::Os];

        for durability in durabilities {
            std::fs::write(&log, &intact).unwrap();
            assert_eq!(overwrite_u32(&log, torn_at as u64 + RECORD_COUNT_AT, 0), 1);
            crate::meta::write_meta(&dir, &floor_at_one).unwrap();
            let before = std::fs::read(&log).unwrap();
            match Partition::open(&dir, RollPolicy::default(), durability, 8) {
                Ok(part) => panic!("{durability:?}: opened at {}", part.log_end_offset()),
                Err(BusError::BatchOffsetsInvalid {
                    base_offset: 1,
                    record_count: 0,
                    ..
                }) => {}
                Err(e) => panic!("{durability:?}: {e}"),
            }
            assert_eq!(std::fs::read(&log).unwrap(), before, "{durability:?}");
            assert!(cut_files(&dir).is_empty(), "{durability:?}");
        }

        let mut torn = intact.clone();
        torn[torn_at..4096].fill(0);
        let mut forged = [0u8; BATCH_HEADER_LEN];
        BatchHeader {
            body_len: 0,
            base_offset: 5,
            record_count: 1,
            last_offset_delta: 0,
            base_timestamp_ms: 0,
            magic_version: crate::batch::MAGIC_V1,
            flags: 0,
            producer_epoch: 0,
            crc32c: 0,
        }
        .encode(&mut forged);
        let tails: [(&str, Vec<u8>); 2] = [
            ("torn header", torn.clone()),
            (
                "torn header, then a forged empty header",
                [&torn[..], &forged[..]].concat(),
            ),
        ];
        for durability in durabilities {
            for (tear, damaged) in &tails {
                let case = format!("{tear}, {durability:?}");
                std::fs::write(&log, damaged).unwrap();
                crate::meta::write_meta(&dir, &floor_at_one).unwrap();

                let part = Partition::open(&dir, RollPolicy::default(), durability, 8)
                    .unwrap_or_else(|e| panic!("{case}: {e}"));
                assert_eq!(part.log_end_offset(), 1, "{case}");
                assert_eq!(std::fs::read(&log).unwrap(), &intact[..torn_at], "{case}");
                let report = part.recovery_report().cloned().expect("a cut is reported");
                assert_eq!(report.cut_file_pos, torn_at as u64, "{case}");
                assert_eq!(report.cut_offset, 1, "{case}");
                let floor = if matches!(durability, Durability::Os) {
                    0
                } else {
                    1
                };
                assert_eq!(report.durable_floor, floor, "{case}");
                assert!(
                    report.cause.contains("at least one record"),
                    "{case}: {}",
                    report.cause
                );
                let side_file = report.side_file.clone().expect("the cut bytes are saved");
                assert_eq!(
                    std::fs::read(&side_file).unwrap(),
                    &damaged[torn_at..],
                    "{case}"
                );
                assert_eq!(report.intact_batch_beyond_cut, None, "{case}");
                assert!(report.search_complete, "{case}");
                assert_eq!(served_offsets(&part), [0], "{case}");
                let landed = part.append_batch(three_record_batch()).unwrap();
                assert_eq!(landed.base_offset, 1, "{case}");
                assert_eq!(landed.file_pos, torn_at as u64, "{case}");
                drop(part);
                std::fs::remove_file(&side_file).unwrap();
            }
        }
    }

    /// A crash right after a cut, before anything acted on the report,
    /// leaves the next open nothing to report. The saved bytes are still
    /// listed, at every open, with those saved earlier and those of another
    /// segment, until an operator removes them. Nothing else in the
    /// directory is listed.
    #[test]
    fn every_open_lists_the_cut_bytes_saved_beside_the_segments() {
        let dir = temp_dir("partition-saved-cut-files");
        let durable = durable_through_nine(&dir);
        let log = log_path(&dir, 0);
        std::fs::write(&log, [&durable[..], &[0x5A; 100][..]].concat()).unwrap();
        let saved = |base: u64, pos: u64| {
            let path = dir.join(format!("{base:020}.log.cut-{pos}-1"));
            std::fs::write(&path, b"saved earlier").unwrap();
            SavedCutFile {
                segment_base_offset: base,
                cut_file_pos: pos,
                path,
            }
        };
        let earlier = saved(0, 7);
        let other_segment = saved(9, 1);
        for name in [
            "00000000000000000000.log.cut-1",
            "00000000000000000000.log.cutx-1-1",
            "segment.log.cut-1-1",
            "00000000000000000000.oidx.cut-1-1",
        ] {
            std::fs::write(dir.join(name), b"not saved bytes").unwrap();
        }

        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        let side_file = part
            .recovery_report()
            .and_then(|r| r.side_file.clone())
            .expect("the cut bytes are saved");
        let this_cut = SavedCutFile {
            segment_base_offset: 0,
            cut_file_pos: durable.len() as u64,
            path: side_file,
        };
        let listed = [earlier, this_cut, other_segment];
        assert_eq!(part.saved_cut_files(), listed);
        drop(part);

        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        assert!(part.recovery_report().is_none());
        assert_eq!(part.saved_cut_files(), listed);
        drop(part);

        for file in &listed {
            std::fs::remove_file(&file.path).unwrap();
        }
        let part = Partition::open(&dir, RollPolicy::default(), Durability::FsyncBatch, 8).unwrap();
        assert!(part.saved_cut_files().is_empty());
        assert_eq!(part.log_end_offset(), 9);
    }

    /// A power cut after a roll can take the last entries of the sealed
    /// segment's index, or the whole file, while the log, synced at the
    /// roll, keeps every batch. The open then goes by the log: it reaches
    /// the next segment, so both indexes are rebuilt from it as they were,
    /// and every offset reads back through them. A log that itself stops
    /// short of the next segment, or does not read back before it, still
    /// refuses the open, with nothing changed.
    #[test]
    fn a_sealed_index_that_lost_entries_is_rebuilt_from_its_log() {
        let dir = temp_dir("partition-sealed-index-short");
        drop(open_with_one_sealed_segment(&dir, HwTracking::FollowLeo));
        let (oidx, tidx) = (
            segment::offset_index_path(&dir, 0),
            segment::time_index_path(&dir, 0),
        );
        let full_oidx = std::fs::read(&oidx).unwrap();
        let full_tidx = std::fs::read(&tidx).unwrap();
        assert_eq!(full_oidx.len(), 3 * OffsetEntry::ENCODED_LEN);
        let entries = |n: usize| full_oidx[..n * OffsetEntry::ENCODED_LEN].to_vec();

        let lost: [(&str, Option<Vec<u8>>); 3] = [
            ("its last entry", Some(entries(2))),
            ("every entry", Some(entries(0))),
            ("both files", None),
        ];
        for (what, kept) in &lost {
            match kept {
                Some(kept) => std::fs::write(&oidx, kept).unwrap(),
                None => {
                    std::fs::remove_file(&oidx).unwrap();
                    std::fs::remove_file(&tidx).unwrap();
                }
            }
            for open in ["rebuilt", "reopened"] {
                let case = format!("lost {what}, {open}");
                let part = open_three_batches_per_segment(&dir);
                assert_eq!(part.log_end_offset(), 12, "{case}");
                assert_eq!(std::fs::read(&oidx).unwrap(), full_oidx, "{case}");
                assert_eq!(std::fs::read(&tidx).unwrap(), full_tidx, "{case}");
                assert_eq!(part.sealed_segments().len(), 1, "{case}");
                assert_eq!(served_offsets(&part), (0..12).collect::<Vec<_>>(), "{case}");
                let from_seven = part.open_reader().fetch_from_offset(7, usize::MAX).unwrap();
                assert_eq!(from_seven[0].header().base_offset, 6, "{case}");
                drop(part);
            }
        }

        let log = log_path(&dir, 0);
        let full_log = std::fs::read(&log).unwrap();
        let batch_at_six = u64::from(u32::from_le_bytes(
            full_oidx[2 * OffsetEntry::ENCODED_LEN + 4..3 * OffsetEntry::ENCODED_LEN]
                .try_into()
                .unwrap(),
        ));
        std::fs::write(&oidx, entries(2)).unwrap();
        let crc_at = batch_at_six + BATCH_HEADER_LEN as u64 - 4;
        let damaged: [(&str, Vec<u8>); 2] = [
            ("stops short", full_log[..batch_at_six as usize].to_vec()),
            ("does not read back", {
                let mut damaged = full_log.clone();
                damaged[crc_at as usize] ^= 1;
                damaged
            }),
        ];
        for (how, damaged) in &damaged {
            std::fs::write(&log, damaged).unwrap();
            let policy = RollPolicy {
                max_batches: 3,
                ..RollPolicy::default()
            };
            match (
                *how,
                Partition::open(&dir, policy, Durability::FsyncBatch, 8),
            ) {
                (_, Ok(part)) => panic!("{how}: opened at {}", part.log_end_offset()),
                (
                    "stops short",
                    Err(BusError::SegmentOffsetMismatch {
                        expected_offset: 6,
                        found_offset: 9,
                        ..
                    }),
                ) => {}
                (
                    "does not read back",
                    Err(BusError::SegmentCorrupt {
                        file_pos, source, ..
                    }),
                ) => {
                    assert_eq!(file_pos, batch_at_six);
                    assert!(matches!(*source, BusError::CrcMismatch { .. }), "{source}");
                }
                (_, Err(e)) => panic!("{how}: {e}"),
            }
            assert_eq!(std::fs::read(&log).unwrap(), *damaged, "{how}");
            assert_eq!(std::fs::read(&oidx).unwrap(), entries(2), "{how}");
        }
    }

    /// The bytes recovery saved from a segment go with that segment,
    /// whether retention deletes it or a truncate drops it whole; what was
    /// saved from another segment stays, and does not disturb an open.
    #[test]
    fn deleting_a_segment_deletes_the_bytes_recovery_saved_from_it() {
        use std::io::Write;
        let torn = vec![0x5A; 100];
        let append_torn = |log: &Path| {
            let file = File::options().append(true).open(log).unwrap();
            (&file).write_all(&torn).unwrap();
        };
        let other_cut_file = |dir: &Path, base: u64| {
            let path = dir.join(format!("{base:020}.log.cut-1-1"));
            std::fs::write(&path, b"saved earlier").unwrap();
            path
        };

        // Retention: segment 0, cut on open, rolls and is deleted.
        let dir = temp_dir("partition-cut-file-retention");
        {
            let part = open_three_batches_per_segment(&dir);
            for _ in 0..3 {
                part.append_batch(three_record_batch()).unwrap();
            }
            assert!(part.sealed_segments().is_empty());
        }
        append_torn(&log_path(&dir, 0));
        let part = open_three_batches_per_segment(&dir);
        let side_file = part
            .recovery_report()
            .and_then(|r| r.side_file.clone())
            .expect("the torn bytes are saved");
        assert_eq!(std::fs::read(&side_file).unwrap(), torn);
        part.append_batch(three_record_batch()).unwrap();
        let sealed: Vec<u64> = part
            .sealed_segments()
            .iter()
            .map(|s| s.base_offset)
            .collect();
        assert_eq!(sealed, [0]);
        let kept = other_cut_file(&dir, 9);
        part.delete_sealed_segment(0).unwrap();
        assert!(!log_path(&dir, 0).exists());
        assert_eq!(cut_files(&dir), [kept]);
        drop(part);

        // Truncate: active segment 9, cut on open, is dropped by a truncate
        // into segment 0.
        let dir = temp_dir("partition-cut-file-truncate");
        drop(open_with_one_sealed_segment(&dir, HwTracking::Manual));
        append_torn(&log_path(&dir, 9));
        let kept = other_cut_file(&dir, 0);
        let part = open_three_batches_per_segment(&dir);
        part.set_hw_tracking(HwTracking::Manual);
        let side_file = part
            .recovery_report()
            .and_then(|r| r.side_file.clone())
            .expect("the torn bytes are saved");
        assert_eq!(std::fs::read(&side_file).unwrap(), torn);
        assert_eq!(part.log_end_offset(), 12);
        assert_eq!(part.truncate_to_offset(6).unwrap(), 6);
        assert!(!log_path(&dir, 9).exists());
        assert_eq!(cut_files(&dir), [kept]);
        assert_eq!(served_offsets(&part), (0..6).collect::<Vec<_>>());
    }

    /// A rewrite committed but not yet moved into place leaves the old log
    /// under the segment's name. Deleting the segment then finishes the
    /// rewrite before removing anything: a crash before the log goes too
    /// must not bring back the old log and the records the rewrite removed.
    #[test]
    fn deleting_a_segment_with_an_unfinished_rewrite_never_brings_back_removed_records() {
        let dir = temp_dir("partition-delete-unfinished-rewrite");
        let log = log_path(&dir, 0);
        let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
        let hook_log = log.clone();
        segment::faults::set(&dir, move |op| match op {
            segment::faults::Op::Rename { to, .. } if to == hook_log => {
                segment::faults::Fault::Fail
            }
            _ => segment::faults::Fault::None,
        });
        remove_from_segment_zero(&part).unwrap();
        segment::faults::clear(&dir);
        assert!(segment::swap_path(&log).exists());

        let hook_log = log.clone();
        segment::faults::set(&dir, move |op| match op {
            segment::faults::Op::RemoveLog(path) if path == hook_log => {
                segment::faults::Fault::CrashBefore
            }
            _ => segment::faults::Fault::None,
        });
        run_until_crash(&dir, move || {
            let _ = part.delete_sealed_segment(0);
        });

        let part = open_three_batches_per_segment(&dir);
        assert_eq!(served_offsets(&part), kept_offsets());
        part.delete_sealed_segment(0).unwrap();
        drop(part);
        let part = open_three_batches_per_segment(&dir);
        let reader = part.open_reader();
        assert!(matches!(
            reader.fetch_from_offset(0, usize::MAX),
            Err(BusError::OffsetOutOfRange { earliest: 9, .. })
        ));
        let rest = reader.fetch_from_offset(9, usize::MAX).unwrap();
        assert_eq!(record_offsets(&rest, 9), [9, 10, 11]);
    }

    /// A rewrite of a segment whose previous rewrite committed but was not
    /// moved into place finishes that one before staging its own: killed
    /// with its index staged, it must not leave that index to be paired
    /// with the previous rewrite's log.
    #[test]
    fn a_second_rewrite_finishes_an_unfinished_first_one_before_staging() {
        let dir = temp_dir("partition-rewrite-twice");
        let log = log_path(&dir, 0);
        let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
        let hook_log = log.clone();
        segment::faults::set(&dir, move |op| match op {
            segment::faults::Op::Rename { to, .. } if to == hook_log => {
                segment::faults::Fault::Fail
            }
            _ => segment::faults::Fault::None,
        });
        remove_from_segment_zero(&part).unwrap();
        segment::faults::clear(&dir);
        assert!(segment::swap_path(&log).exists());

        // Offset 0 goes too, which moves every later batch of the segment.
        let (from, to, _) = rewrite_renames(&dir).swap_remove(0);
        crash_at_rename(&dir, &from, &to, RenameCrash::AfterKept, move || {
            let _ = part.rewrite_sealed_segment(0, |offset, _| offset != 0);
        });
        assert_opens_whole(&dir, true, "a second rewrite killed with its index staged");
    }

    /// A failed fsync of the commit rename leaves it unknown whether an open
    /// after a crash finds the rewrite: the partition takes no writes or
    /// rewrites until an open settles it.
    #[test]
    fn a_rewrite_whose_commit_may_not_be_durable_stops_the_partition() {
        let dir = temp_dir("partition-rewrite-uncertain");
        {
            let part = open_with_one_sealed_segment(&dir, HwTracking::FollowLeo);
            let log_swap = segment::swap_path(&log_path(&dir, 0));
            let mut committing = false;
            segment::faults::set(&dir, move |op| match op {
                segment::faults::Op::Rename { to, .. } if to == log_swap => {
                    committing = true;
                    segment::faults::Fault::None
                }
                segment::faults::Op::SyncDir if committing => {
                    committing = false;
                    segment::faults::Fault::Fail
                }
                _ => segment::faults::Fault::None,
            });
            assert!(remove_from_segment_zero(&part).is_err());
            segment::faults::clear(&dir);
            assert!(matches!(
                part.append_batch(three_record_batch()),
                Err(BusError::PartitionPoisoned)
            ));
            assert!(matches!(
                remove_from_segment_zero(&part),
                Err(BusError::PartitionPoisoned)
            ));
        }
        let part = open_three_batches_per_segment(&dir);
        assert_eq!(served_offsets(&part), kept_offsets());
        assert_eq!(
            part.append_batch(three_record_batch()).unwrap().base_offset,
            12
        );
    }

    /// A truncate failing after it began deleting segments leaves a log the
    /// writer's list of segments no longer describes: the partition stops
    /// instead of writing on, and an open finds the log whole.
    #[test]
    fn a_truncate_failing_partway_stops_the_partition() {
        let dir = temp_dir("partition-truncate-partway");
        {
            let part = open_with_one_sealed_segment(&dir, HwTracking::Manual);
            let log_nine = log_path(&dir, 9);
            segment::faults::set(&dir, move |op| match op {
                segment::faults::Op::RemoveLog(path) if path == log_nine => {
                    segment::faults::Fault::Fail
                }
                _ => segment::faults::Fault::None,
            });
            assert!(part.truncate_to_offset_for_leader_authority(6, 1).is_err());
            segment::faults::clear(&dir);
            assert!(matches!(
                part.append_batch(three_record_batch()),
                Err(BusError::PartitionPoisoned)
            ));
        }
        let part = open_three_batches_per_segment(&dir);
        assert_eq!(part.log_end_offset(), 12);
        assert_eq!(served_offsets(&part), (0..12).collect::<Vec<_>>());
        assert_eq!(
            part.truncate_to_offset_for_leader_authority(6, 1).unwrap(),
            6
        );
        assert_eq!(served_offsets(&part), (0..6).collect::<Vec<_>>());
    }

    /// After a restart every offset of a rewritten log reads its own record
    /// - same key and payload - or, for a removed one, the next record still
    /// there, through the indexes rebuilt or read from disk; an LZ4 batch
    /// stays compressed through the rewrite.
    #[test]
    fn after_a_restart_every_offset_reads_its_record_or_the_next_one_kept() {
        let dir = temp_dir("partition-rewrite-restart-reads");
        let payload = |offset: u64| Bytes::from(format!("payload-{offset}-").repeat(16));
        {
            let part = open_three_batches_per_segment(&dir);
            for base in [0u64, 3, 6, 9] {
                let mut b = crate::batch::BatchBuilder::new(0, 1);
                if base == 3 {
                    b = b.with_codec(crate::batch::Codec::Lz4);
                }
                for offset in base..base + 3 {
                    let record = RecordInput::new(payload(offset), 1_000)
                        .with_key(Bytes::from(format!("key-{offset}")));
                    b.push(record).unwrap();
                }
                let appended = part.append_batch(b.build().unwrap()).unwrap();
                assert_eq!(appended.base_offset, base);
            }
            remove_from_segment_zero(&part).unwrap();
            part.flush_meta().unwrap();
        }

        let part = open_three_batches_per_segment(&dir);
        assert_eq!(part.high_watermark(), 12);
        let kept = kept_offsets();
        let reader = part.open_reader();
        for from in 0..12 {
            let batches = reader
                .fetch_from_offset_limited(from, usize::MAX, 1)
                .unwrap();
            let (offset, record) = batches
                .iter()
                .flat_map(|b| {
                    let base = b.header().base_offset;
                    b.records_from(from).map(move |r| {
                        let r = r.unwrap();
                        (base + u64::from(r.offset_delta), r)
                    })
                })
                .next()
                .unwrap_or_else(|| panic!("nothing read from {from}"));
            let expected = kept.iter().copied().find(|&o| o >= from).unwrap();
            assert_eq!(offset, expected, "reading from {from}");
            let key = format!("key-{offset}");
            assert_eq!(
                record.key.as_deref(),
                Some(key.as_bytes()),
                "reading from {from}"
            );
            assert_eq!(record.payload, payload(offset), "reading from {from}");
        }
        let at_three = reader.fetch_from_offset(3, 1).unwrap();
        let header = at_three[0].header();
        assert_eq!(header.base_offset, 3);
        assert!(header.is_compacted());
        assert_eq!(header.codec().unwrap(), crate::batch::Codec::Lz4);
    }

    // ===== Runtime-safety regression: sync writer API called from inside a
    // Tokio task (bus::replication::follower's exact call shape) must never
    // panic with "Cannot block the current thread from within a runtime" -
    // see `send_and_wait_via_writer_thread`'s doc for the fix. =====
}
