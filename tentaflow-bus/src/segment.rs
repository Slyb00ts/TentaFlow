// ===== File: segment.rs - append-only log file, roll policy, crash recovery =====
//
// PLAN.md §2.2/§2.3: one segment is one `{base_offset:020}.log` file, the
// unit a partition rolls at (configurable, `RollPolicy::default()` is
// 256 MiB / 1 h / 100k batches - M1-R2 decision 5, down from the original
// PLAN default of 1 GiB after M0-WYNIKI found preallocation had no
// measurable effect under real fsync). Writes go through
// `pwrite` (positional, no shared file cursor) so a future concurrent
// reader on the same fd - or this same struct used from a single writer
// thread that never seeks - cannot race a cursor. Recovery only rescans the
// *active* (last) segment: earlier segments were sealed by a clean roll
// (fsynced, closed) and PLAN treats them as trustworthy without a scan. A
// sealed segment is changed only by a rewrite that drops records
// (`Partition::rewrite_sealed_segment`), which replaces its log and offset
// index whole through `.cleaned`/`.swap` siblings (`settle_rewrites`). What
// recovery cuts from the active segment is first saved in a
// `<base>.log.cut-<pos>-<ms>` sibling (`save_cut_tail`), never read as log
// data and deleted with its segment (`delete_segment_files`).

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bytes::Bytes;

use crate::batch::{BatchHeader, BatchView, BATCH_HEADER_LEN, MAGIC_COMPACTED, MAGIC_V1};
use crate::disk;
use crate::error::{BusError, Result};

pub fn log_path(dir: &Path, base_offset: u64) -> PathBuf {
    dir.join(format!("{base_offset:020}.log"))
}

pub fn offset_index_path(dir: &Path, base_offset: u64) -> PathBuf {
    dir.join(format!("{base_offset:020}.oidx"))
}

pub fn time_index_path(dir: &Path, base_offset: u64) -> PathBuf {
    dir.join(format!("{base_offset:020}.tidx"))
}

/// Name suffix of a rewritten segment file still being written: whatever
/// carries it is discarded on open (`settle_rewrites`).
const REWRITE_CLEANED: &str = ".cleaned";
/// Name suffix of a rewritten segment file that is complete and durable.
/// The log reaching `<base>.log.swap` is the rewrite's commit point: from
/// then on an open finishes the swap instead of discarding it.
const REWRITE_SWAP: &str = ".swap";

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Where a rewrite of `path` (a segment's `.log` or `.oidx`) is written.
pub(crate) fn cleaned_path(path: &Path) -> PathBuf {
    with_suffix(path, REWRITE_CLEANED)
}

/// Where a written rewrite of `path` waits to replace it.
pub(crate) fn swap_path(path: &Path) -> PathBuf {
    with_suffix(path, REWRITE_SWAP)
}

fn remove_if_present(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(BusError::io(path, e)),
    }
}

/// `try_exists`, not `exists`: a failure to read the metadata must stop
/// the caller, not pass for a missing file.
fn exists(path: &Path) -> Result<bool> {
    path.try_exists().map_err(|e| BusError::io(path, e))
}

/// Renames `from` over `to`. Where `to` is open elsewhere - a reader still
/// on an old segment log - this works on Unix, where open handles keep the
/// old file. On Windows it depends on the filesystem: std asks for POSIX
/// rename semantics, which NTFS offers since Windows 10 1607 and which need
/// every open handle to allow deletion (std opens files that way); without
/// them the rename fails, and the caller treats that like any other failed
/// rename.
fn rename(from: &Path, to: &Path) -> Result<()> {
    #[cfg(test)]
    let fault = faults::before(dir_of(from), faults::Op::Rename { from, to })?;
    disk::step(to)
        .and_then(|()| std::fs::rename(from, to))
        .map_err(|e| BusError::io(from, e))?;
    #[cfg(test)]
    faults::after(fault);
    Ok(())
}

#[cfg(test)]
fn dir_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

/// Test-only failure injection for the file operations whose order makes
/// segment rewrites and deletions crash-safe. A hook belongs to one
/// partition directory, so tests running in parallel stay apart, and it
/// reaches the writer thread's operations too.
#[cfg(test)]
pub(crate) mod faults {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use crate::error::{BusError, Result};

    #[derive(Debug, Clone, Copy)]
    pub(crate) enum Op<'a> {
        Rename { from: &'a Path, to: &'a Path },
        SyncDir,
        RemoveLog(&'a Path),
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Fault {
        None,
        /// The operation fails with an I/O error without running; the
        /// process goes on.
        Fail,
        /// The process dies right before the operation.
        CrashBefore,
        /// The process dies right after it, before anything makes it
        /// durable.
        CrashAfter,
    }

    /// The unwind payload of a simulated crash: unwinding skips every error
    /// path the way a dead process would.
    pub(crate) struct Crash;

    type Hook = Box<dyn for<'a> FnMut(Op<'a>) -> Fault + Send>;

    static HOOKS: Mutex<Vec<(PathBuf, Hook)>> = Mutex::new(Vec::new());

    pub(crate) fn set(dir: &Path, hook: impl for<'a> FnMut(Op<'a>) -> Fault + Send + 'static) {
        let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        hooks.retain(|(d, _)| d != dir);
        hooks.push((dir.to_path_buf(), Box::new(hook)));
    }

    pub(crate) fn clear(dir: &Path) {
        let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        hooks.retain(|(d, _)| d != dir);
    }

    /// Asks the hook of `dir` about `op` before it runs: an `Err` to return
    /// instead, an unwind for a crash before it, otherwise the fault `after`
    /// applies once it ran.
    pub(crate) fn before(dir: &Path, op: Op<'_>) -> Result<Fault> {
        let fault = {
            let mut hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
            hooks
                .iter_mut()
                .find(|(d, _)| d == dir)
                .map_or(Fault::None, |(_, hook)| hook(op))
        };
        match fault {
            Fault::Fail => Err(BusError::io(dir, std::io::Error::other("injected failure"))),
            Fault::CrashBefore => std::panic::resume_unwind(Box::new(Crash)),
            other => Ok(other),
        }
    }

    pub(crate) fn after(fault: Fault) {
        if fault == Fault::CrashAfter {
            std::panic::resume_unwind(Box::new(Crash));
        }
    }
}

/// Why `install_rewrite` left a rewrite uninstalled.
pub(crate) enum InstallFailure {
    /// The segment is as it was before the rewrite, now and after any crash.
    NotInstalled(BusError),
    /// The rewrite's log reached its swap name without the directory fsync
    /// that makes the commit durable, or a failed rename might have run
    /// and could not be undone durably: whether an open finds the old
    /// segment or the rewritten one is unknown until one runs.
    Uncertain(BusError),
}

/// Moves a rewrite of segment `base_offset`, written and fsynced under its
/// `.cleaned` names, into place: the index is staged as `.oidx.swap`, the
/// log renamed to `.log.swap` (the commit point), then both replace the old
/// files (`finish_rewrite`). Each rename of the index is made durable
/// before the log's: renames left to the filesystem may reach the disk in
/// any order, and a log that got there alone would meet the old index. An
/// earlier rewrite of the segment still waiting to be moved into place goes
/// in first, or this one's staged index would pair with that one's log.
/// Before the commit point a failure removes the rewrite and leaves the
/// segment as it was. Once the commit is durable the rewrite stands: a
/// failure to finish is only logged, and whatever touches the segment's
/// files next - the next open (`settle_rewrites`), a truncate reopening it
/// for writing, a deletion, the next rewrite - finishes it first.
pub(crate) fn install_rewrite(
    dir: &Path,
    base_offset: u64,
) -> std::result::Result<(), InstallFailure> {
    let log = log_path(dir, base_offset);
    let oidx = offset_index_path(dir, base_offset);
    if let Err(e) = finish_rewrite(dir, base_offset) {
        // Only this rewrite's files go: the earlier one is committed and
        // stands.
        for path in [&log, &oidx] {
            let _ = remove_if_present(&cleaned_path(path));
        }
        return Err(InstallFailure::NotInstalled(e));
    }
    if let Err(e) = rename(&cleaned_path(&oidx), &swap_path(&oidx)).and_then(|()| fsync_dir(dir)) {
        // Without `.log.swap` every open discards what is left of this.
        if let Err(cleanup) = discard_rewrite(dir, base_offset) {
            tracing::warn!(
                path = %log.display(), error = %cleanup,
                "failed to remove an abandoned segment rewrite; the next open removes it"
            );
        }
        return Err(InstallFailure::NotInstalled(e));
    }
    if let Err(e) = rename(&cleaned_path(&log), &swap_path(&log)) {
        // A failed rename normally did not happen. If it did, `.log.swap`
        // commits the rewrite on the next open, so only a durable removal
        // leaves the segment certainly as it was.
        return Err(match discard_rewrite(dir, base_offset) {
            Ok(()) => InstallFailure::NotInstalled(e),
            Err(cleanup) => {
                tracing::error!(
                    path = %log.display(), error = %cleanup,
                    "failed to remove a segment rewrite whose commit rename failed"
                );
                InstallFailure::Uncertain(e)
            }
        });
    }
    // The commit rename ran. Undoing it now could itself fail halfway, so a
    // failed barrier is reported as it is: undecided until an open settles it.
    fsync_dir(dir).map_err(InstallFailure::Uncertain)?;
    if let Err(e) = finish_rewrite(dir, base_offset) {
        tracing::warn!(
            path = %log.display(), error = %e,
            "segment rewrite committed but not yet moved into place; it is finished before its files are used again"
        );
    }
    Ok(())
}

/// Finishes a committed rewrite of segment `base_offset`, if one is waiting:
/// its index and then its log replace the old ones. `Ok(false)` when no
/// rewrite reached its commit point. Idempotent, so an open repeats it
/// after a crash at any point in here. Index first, durably: until the log
/// moves, `<base>.log.swap` still marks the swap as unfinished, so a crash
/// between the two renames finishes on the next open instead of pairing the
/// new index with the old log for good.
pub(crate) fn finish_rewrite(dir: &Path, base_offset: u64) -> Result<bool> {
    let log = log_path(dir, base_offset);
    let log_swap = swap_path(&log);
    if !exists(&log_swap)? {
        return Ok(false);
    }
    let oidx = offset_index_path(dir, base_offset);
    let oidx_swap = swap_path(&oidx);
    if exists(&oidx_swap)? {
        rename(&oidx_swap, &oidx)?;
    }
    // Also when the index was already in place: an earlier attempt may have
    // renamed it and then failed this very barrier, leaving that rename
    // still free to reach the disk after the log's.
    fsync_dir(dir)?;
    rename(&log_swap, &log)?;
    fsync_dir(dir)?;
    Ok(true)
}

/// Removes every file a rewrite of segment `base_offset` may have left,
/// committed or not, durably when there was any. Only for a rewrite that
/// never reached its commit point, or one already finished: removing a
/// waiting `<base>.log.swap` would bring back the log it replaces.
pub(crate) fn discard_rewrite(dir: &Path, base_offset: u64) -> Result<()> {
    let mut removed_any = false;
    for path in [
        log_path(dir, base_offset),
        offset_index_path(dir, base_offset),
    ] {
        removed_any |= remove_if_present(&cleaned_path(&path))?;
        removed_any |= remove_if_present(&swap_path(&path))?;
    }
    if removed_any {
        fsync_dir(dir)?;
    }
    Ok(())
}

/// Deletes every file of segment `base_offset`, for retention or a truncate
/// dropping the whole segment. A committed rewrite is finished first:
/// removed before the old log, its `.log.swap` would let a crash in between
/// bring that log back, records the rewrite removed included. The bytes
/// crash recovery once cut from the segment and saved beside it
/// (`cut_file_path`) go with it. The log goes last, after its indexes and
/// those saved bytes, so nothing outlives it to be picked up by a segment
/// created later at the same offset. Not made durable here: a deletion a
/// crash undoes brings back only the segment as it stood.
pub(crate) fn delete_segment_files(dir: &Path, base_offset: u64) -> Result<()> {
    finish_rewrite(dir, base_offset)?;
    discard_rewrite(dir, base_offset)?;
    remove_cut_files(dir, base_offset)?;
    remove_if_present(&offset_index_path(dir, base_offset))?;
    remove_if_present(&time_index_path(dir, base_offset))?;
    let log = log_path(dir, base_offset);
    #[cfg(test)]
    faults::before(dir, faults::Op::RemoveLog(&log))?;
    disk::step(&log)
        .and_then(|()| std::fs::remove_file(&log))
        .map_err(|e| BusError::io(&log, e))
}

/// Removes the files of a segment that could not be started, `why` being the
/// error. A log file that was there before the attempt is history and stays.
/// Durable, so that a later cut below `base_offset` is not followed, after a
/// crash, by an empty segment it no longer leads into.
pub(crate) fn remove_unstarted(dir: &Path, base_offset: u64, why: &BusError) -> Result<()> {
    let found = std::io::ErrorKind::AlreadyExists;
    let was_there = matches!(why, BusError::Io { source, .. } if source.kind() == found);
    let log = log_path(dir, base_offset);
    if was_there || !exists(&log)? {
        return Ok(());
    }
    disk::step(&log).map_err(|e| BusError::io(&log, e))?;
    remove_if_present(&offset_index_path(dir, base_offset))?;
    remove_if_present(&time_index_path(dir, base_offset))?;
    remove_if_present(&log)?;
    fsync_dir(dir)
}

/// Brings every interrupted segment rewrite in `dir` to one end before the
/// partition reads any segment (`Partition::open`): a rewrite whose log
/// reached `<base>.log.swap` was committed and is finished
/// (`finish_rewrite`); anything less - a `.cleaned` file, or an index staged
/// as `.oidx.swap` without its log - never was, and is removed, leaving the
/// segment as it was before the rewrite began.
pub(crate) fn settle_rewrites(dir: &Path) -> Result<()> {
    let mut committed = Vec::new();
    let mut abandoned = Vec::new();
    let rd = std::fs::read_dir(dir).map_err(|e| BusError::io(dir, e))?;
    for entry in rd {
        let entry = entry.map_err(|e| BusError::io(dir, e))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".log.swap") {
            if let Ok(base_offset) = stem.parse::<u64>() {
                committed.push(base_offset);
            }
        } else if name.ends_with(REWRITE_CLEANED) || name.ends_with(".oidx.swap") {
            abandoned.push(path);
        }
    }
    for &base_offset in &committed {
        tracing::warn!(
            path = %log_path(dir, base_offset).display(),
            "finishing a segment rewrite interrupted after its commit point"
        );
        finish_rewrite(dir, base_offset)?;
    }
    let mut removed_any = false;
    for path in abandoned {
        // The index a committed rewrite staged was just moved into place.
        let staged_for_committed = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".oidx.swap"))
            .and_then(|stem| stem.parse::<u64>().ok())
            .is_some_and(|base| committed.contains(&base));
        if staged_for_committed {
            continue;
        }
        tracing::warn!(
            path = %path.display(),
            "discarding a segment rewrite interrupted before its commit point"
        );
        removed_any |= remove_if_present(&path)?;
    }
    if removed_any {
        fsync_dir(dir)?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn pread_exact(file: &File, pos: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, pos)
}

#[cfg(unix)]
pub fn pwrite_all(file: &File, pos: u64, buf: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.write_all_at(buf, pos)
}

#[cfg(windows)]
pub fn pread_exact(file: &File, pos: u64, buf: &mut [u8]) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut off = pos;
    let mut read = 0;
    while read < buf.len() {
        let n = file.seek_read(&mut buf[read..], off)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "pread_exact: short read",
            ));
        }
        read += n;
        off += n as u64;
    }
    Ok(())
}

#[cfg(windows)]
pub fn pwrite_all(file: &File, pos: u64, buf: &[u8]) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut off = pos;
    let mut written = 0;
    while written < buf.len() {
        let n = file.seek_write(&buf[written..], off)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "pwrite_all: short write",
            ));
        }
        written += n;
        off += n as u64;
    }
    Ok(())
}

/// Best-effort file-extent preallocation to `len` bytes. Purely a
/// performance hint: both `device_ceiling`'s prealloc variant and
/// `Segment::create_new` call this so a growing-file journal-update cost is
/// not baked into every fsync. Never fails the caller - an unsupported
/// filesystem/platform just gets ordinary grow-on-write behavior, which is
/// what every path did before this change.
#[cfg(target_os = "macos")]
fn preallocate_file(file: &File, len: u64) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let mut store = libc::fstore_t {
        fst_flags: libc::F_ALLOCATECONTIG,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: len as libc::off_t,
        fst_bytesalloc: 0,
    };
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a valid, open file descriptor owned by `file` for the
    // duration of this call; `store` is a validly-initialized `fstore_t`
    // whose lifetime covers the `fcntl` call. `F_PREALLOCATE` only reserves
    // extents and does not resize the file (`st_size` is unaffected), so
    // this cannot corrupt already-durable data.
    let ret = unsafe { libc::fcntl(fd, libc::F_PREALLOCATE, &mut store) };
    if ret == -1 {
        // Retry without the contiguous-allocation hint - some filesystems
        // (e.g. non-APFS volumes) reject F_ALLOCATECONTIG but accept a
        // fragmented preallocation.
        store.fst_flags = libc::F_ALLOCATEALL;
        // SAFETY: same as above.
        let ret2 = unsafe { libc::fcntl(fd, libc::F_PREALLOCATE, &mut store) };
        if ret2 == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn preallocate_file(file: &File, len: u64) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a valid, open file descriptor owned by `file` for the
    // duration of this call. `fallocate(mode=0)` reserves the byte range
    // and may extend `st_size` up to `len`, which is fine - `Segment::len`
    // tracks the *logical* write position independently and never reads
    // file metadata to determine it.
    let ret = unsafe { libc::fallocate(fd, 0, 0, len as libc::off_t) };
    if ret == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
fn preallocate_file(_file: &File, _len: u64) -> std::io::Result<()> {
    // No portable preallocation primitive (Windows, iOS, other Unixes not
    // covered above); grow-on-write is the fallback everywhere already.
    Ok(())
}

/// fsyncs a directory so that the directory *entry* for a file just created
/// in it (or truncated within it) is itself durable - `File::sync_data` /
/// `sync_all` on the file only guarantees the file's own bytes/metadata,
/// not that the containing directory recorded the name - a crash right
/// after a confirmed `fsync_batch` append could otherwise make the whole
/// segment file disappear on reboot even though its data was flushed. Also
/// the barrier that orders renames on disk (`install_rewrite`).
pub(crate) fn fsync_dir(dir: &Path) -> Result<()> {
    #[cfg(test)]
    faults::before(dir, faults::Op::SyncDir)?;
    sync_dir_entries(dir)
}

/// Flushes `dir`'s entries, without the test fault hook `fsync_dir` adds:
/// the one directory flush of this crate, so every file it renames into
/// place (`partition.meta`, `partition.epochs`, the leader incarnation
/// counter) gets the same Windows behavior as a segment roll.
#[cfg(not(windows))]
pub(crate) fn sync_dir_entries(dir: &Path) -> Result<()> {
    disk::sync(dir, || File::open(dir)?.sync_all()).map_err(|e| BusError::io(dir, e))
}

/// Windows has no documented way to flush a directory's entries: a
/// directory opens only with `FILE_FLAG_BACKUP_SEMANTICS` (`CreateFileW`),
/// which the plain `File::open` above lacks, so it fails there, and
/// `FlushFileBuffers` is documented for files. Nothing is done instead of
/// failing every segment roll. NTFS logs every metadata change, renames and
/// creations included, in one sequential journal, so a rename never
/// survives a crash without the ones made before it - the order these
/// barriers keep elsewhere - but the latest ones can still be lost. Not
/// verified on Windows hardware.
#[cfg(windows)]
pub(crate) fn sync_dir_entries(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Segment roll thresholds - first one crossed wins (PLAN §2.3).
#[derive(Debug, Clone, Copy)]
pub struct RollPolicy {
    pub max_bytes: u64,
    pub max_age: Duration,
    pub max_batches: u32,
    /// Whether `Segment::create_new` should best-effort preallocate the new
    /// segment file's extents up to `max_bytes` (`preallocate_file`'s doc).
    /// Defaults to `false` (TentaBus M1-R2 decision 5, `M0-WYNIKI.md`):
    /// benchmarking under real `fsync` found no measurable throughput
    /// benefit from preallocation, while every low-traffic install pays its
    /// full cost up front - a topic with 8 partitions used to reserve 8 ×
    /// `max_bytes` on disk (8 GiB at the old 1 GiB default) on its very
    /// first write, regardless of how much data it ever held. Left
    /// configurable rather than removed outright: a deployment that DOES
    /// measure a benefit on its own storage (e.g. a filesystem/device where
    /// extent-growth journaling is the bottleneck) can still opt back in.
    pub preallocate: bool,
}

impl Default for RollPolicy {
    fn default() -> Self {
        Self {
            // 256 MiB (down from 1 GiB): together with `preallocate: false`
            // below, this bounds how much a single still-growing segment can
            // grow before a crash-recovery rescan (`Segment::
            // open_active_with_recovery`, bounded by `max_bytes`) has to
            // walk - M1-R2 decision 5.
            max_bytes: 256 * 1024 * 1024,
            max_age: Duration::from_secs(3600),
            max_batches: 100_000,
            preallocate: false,
        }
    }
}

/// One batch found intact during active-segment recovery, with its byte
/// position - everything the caller needs to rebuild the sparse index for
/// the rescanned tail without re-reading the file a second time.
#[derive(Debug, Clone)]
pub struct RecoveredBatch {
    pub file_pos: u64,
    pub header: BatchHeader,
}

/// The result of walking a segment forward to find where a
/// `Partition::truncate_to_offset` (PLAN-M2 §1a) cut lands: the byte length
/// and batch count to roll the segment back to, and the resulting
/// `log_end_offset` (the base_offset of the first dropped batch, or the
/// segment's own end if nothing was dropped).
#[derive(Debug, Clone, Copy)]
pub struct TruncateBoundary {
    pub new_len: u64,
    pub new_batch_count: u32,
    pub new_next_offset: u64,
}

/// What a scan found at one position of a segment.
enum Scanned {
    /// A whole batch, header and stored body, whose checksum matches, and
    /// never a V1 header over an empty body (`empty_v1`).
    Batch(BatchHeader, Vec<u8>),
    /// No such batch: a torn write, unused preallocated space, or damage,
    /// with the reason for an error that refuses to cut it.
    Unreadable(BusError),
}

/// Whether `header` is a V1 header over an empty body, which proves
/// nothing about a batch. A V1 batch always holds a record, its header lies
/// outside its checksum, and the checksum of an empty body is 0. A torn
/// write that loses the page holding a header's first bytes leaves the
/// length, base offset and record count zero beside whatever the next page
/// kept; when that is a stored checksum of 0, which a producer can choose
/// with four payload bytes, the header and its empty body check out.
fn empty_v1(header: &BatchHeader) -> bool {
    !header.is_compacted() && header.body_len == 0
}

/// Reads the batch at `pos` of the segment file, `len` bytes long. `Err`
/// only when a read fails: a failed read says nothing about what the bytes
/// hold, so no caller may cut on it.
fn read_batch_at(file: &File, path: &Path, pos: u64, len: u64) -> Result<Scanned> {
    let left = len - pos;
    if left < BATCH_HEADER_LEN as u64 {
        return Ok(Scanned::Unreadable(BusError::TruncatedBatch {
            needed: BATCH_HEADER_LEN,
            available: left as usize,
        }));
    }
    let mut raw = vec![0u8; BATCH_HEADER_LEN];
    pread_exact(file, pos, &mut raw).map_err(|e| BusError::io(path, e))?;
    let header = match BatchHeader::decode(&raw) {
        Ok(header) => header,
        Err(e) => return Ok(Scanned::Unreadable(e)),
    };
    if empty_v1(&header) {
        return Ok(Scanned::Unreadable(BusError::EmptyBatch));
    }
    let total = BATCH_HEADER_LEN as u64 + u64::from(header.body_len);
    if total > left {
        return Ok(Scanned::Unreadable(BusError::TruncatedBatch {
            needed: total as usize,
            available: left as usize,
        }));
    }
    raw.resize(total as usize, 0);
    pread_exact(
        file,
        pos + BATCH_HEADER_LEN as u64,
        &mut raw[BATCH_HEADER_LEN..],
    )
    .map_err(|e| BusError::io(path, e))?;
    Ok(match header.verify_checksum(&raw[BATCH_HEADER_LEN..]) {
        Ok(()) => Scanned::Batch(header, raw),
        Err(e) => Scanned::Unreadable(e),
    })
}

/// What a whole, checksummed batch found at `expected` must also be to
/// belong to the log: offsets its header can hold, the next link of the
/// offset chain and, when compacted, records matching its header. Failing
/// any of these is damage no torn write explains, so the caller refuses
/// instead of cutting.
fn check_scanned(header: &BatchHeader, raw: Vec<u8>, path: &Path, expected: u64) -> Result<()> {
    header.check_offsets()?;
    if header.base_offset != expected {
        // Cutting the file back here would silently drop records that may
        // have been acknowledged - see `BusError::SegmentOffsetMismatch`.
        return Err(BusError::SegmentOffsetMismatch {
            path: path.to_path_buf(),
            expected_offset: expected,
            found_offset: header.base_offset,
        });
    }
    if header.is_compacted() {
        BatchView::parse(Bytes::from(raw))?;
    }
    Ok(())
}

/// Bytes a recovery cut reads at a time (`save_cut_tail`).
const TAIL_SEARCH_WINDOW: usize = 1 << 20;

/// Where a batch header keeps its version (`magic_version`, little-endian).
const MAGIC_AT: usize = 28;

/// What marks a file holding bytes recovery cut from a segment's log:
/// `<base>.log.cut-<cut file position>-<unix ms>` (`cut_file_path`).
const CUT_MARK: &str = ".cut-";

/// Where recovery saves the bytes it cuts from `log` at byte `cut_pos`, at
/// `unix_ms`. Never taken for a segment: the segment list takes only names
/// ending in `.log` (`Partition::open`), and `settle_rewrites` only the
/// rewrite suffixes. Nothing reads it as log data; it is there for the
/// operator, and goes when its segment does (`delete_segment_files`).
fn cut_file_path(log: &Path, cut_pos: u64, unix_ms: u64) -> PathBuf {
    with_suffix(log, &format!("{CUT_MARK}{cut_pos}-{unix_ms}"))
}

/// A file in a partition's directory holding bytes crash recovery cut from
/// a segment's log (`Partition::saved_cut_files`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SavedCutFile {
    /// The base offset of the segment the bytes were cut from.
    pub segment_base_offset: u64,
    /// The byte position of that segment's log the cut started at.
    pub cut_file_pos: u64,
    pub path: PathBuf,
}

impl SavedCutFile {
    /// The file at `path`, when its name is one `cut_file_path` gives:
    /// `<base>.log.cut-<cut file position>-<unix ms>`.
    pub(crate) fn from_path(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let (segment, rest) = name.split_once(&format!(".log{CUT_MARK}"))?;
        let (cut_file_pos, unix_ms) = rest.split_once('-')?;
        unix_ms.parse::<u64>().ok()?;
        Some(Self {
            segment_base_offset: segment.parse().ok()?,
            cut_file_pos: cut_file_pos.parse().ok()?,
            path,
        })
    }
}

/// Creates the file recovery saves the bytes cut from `log` at `cut_pos`
/// into (`cut_file_path`), never over an existing one: a name already taken
/// by an earlier cut in the same millisecond moves on to the next one.
fn create_cut_file(log: &Path, cut_pos: u64) -> Result<(PathBuf, File)> {
    let mut unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let mut tries = 0;
    loop {
        let path = cut_file_path(log, cut_pos, unix_ms);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 1000 => {
                unix_ms = unix_ms.saturating_add(1);
                tries += 1;
            }
            Err(e) => return Err(BusError::io(&path, e)),
        }
    }
}

/// Removes every file recovery saved from segment `base_offset`'s log
/// (`cut_file_path`). One directory listing per deleted segment.
fn remove_cut_files(dir: &Path, base_offset: u64) -> Result<()> {
    let prefix = format!("{base_offset:020}.log{CUT_MARK}");
    let rd = std::fs::read_dir(dir).map_err(|e| BusError::io(dir, e))?;
    for entry in rd {
        let entry = entry.map_err(|e| BusError::io(dir, e))?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix))
        {
            remove_if_present(&entry.path())?;
        }
    }
    Ok(())
}

/// The stretches of `file` between `from` and `len` that may hold anything
/// but zeros, in order: all of it but the holes the filesystem reports
/// (`SEEK_DATA`, `SEEK_HOLE`). Unused preallocated space that the filesystem
/// tracks as unwritten (ext4 and XFS after `fallocate`) and space a file was
/// extended over without a write are holes here, so a tail of nothing else
/// costs a call or two instead of a read. Where holes are not reported, the
/// whole range is one stretch.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
fn data_regions(file: &File, from: u64, len: u64) -> Vec<(u64, u64)> {
    use std::os::unix::io::AsRawFd;
    let fd = file.as_raw_fd();
    let seek = |at: u64, whence: libc::c_int| -> std::io::Result<u64> {
        let at = libc::off_t::try_from(at)
            .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
        // SAFETY: `fd` is a valid, open file descriptor owned by `file` for
        // the duration of this call. Moving its file position disturbs no
        // one: every read and write of a segment is positional.
        let got = unsafe { libc::lseek(fd, at, whence) };
        u64::try_from(got).map_err(|_| std::io::Error::last_os_error())
    };
    let mut regions = Vec::new();
    let mut at = from;
    while at < len {
        let start = match seek(at, libc::SEEK_DATA) {
            Ok(start) => start.max(at),
            // Nothing but holes from `at` to the end of the file.
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => break,
            // No hole reporting here: data until shown otherwise.
            Err(_) => at,
        };
        if start >= len {
            break;
        }
        let end = match seek(start, libc::SEEK_HOLE) {
            Ok(end) if end > start => end.min(len),
            _ => len,
        };
        regions.push((start, end));
        at = end;
    }
    regions
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
fn data_regions(_file: &File, from: u64, len: u64) -> Vec<(u64, u64)> {
    if from < len {
        vec![(from, len)]
    } else {
        Vec::new()
    }
}

/// Whether `bytes` holds nothing but zeros. A page at a time, with an OR
/// inside each page that the compiler vectorises, so a zero-filled tail the
/// filesystem does not report as a hole is still tested at memory speed.
fn is_all_zero(bytes: &[u8]) -> bool {
    bytes
        .chunks(4096)
        .all(|page| page.iter().fold(0u8, |acc, b| acc | b) == 0)
}

/// The first intact batch recovery found past the point it cut a segment
/// at (`RecoveryReport::intact_batch_beyond_cut`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntactBatch {
    /// Where its header starts in the segment.
    pub file_pos: u64,
    /// The offset of its first record.
    pub base_offset: u64,
}

/// What an open's crash recovery cut from the active segment
/// (`Partition::recovery_report`). A cut is the normal end of a crash
/// during an append, but it is also what damage inside the log looks like
/// to recovery when the watermarks persisted lazily lag the
/// acknowledgements: the two cannot be told apart without a durable record
/// of what was acknowledged. So nothing is destroyed: every non-zero cut
/// byte is saved beside the segment first, and this report is the alarm.
/// A replica fetches what the cut took from its leader again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryReport {
    /// The segment that was cut: its base offset and its log file.
    pub segment_base_offset: u64,
    pub segment_path: PathBuf,
    /// The byte position the segment was cut back to, where the first batch
    /// that did not read back starts.
    pub cut_file_pos: u64,
    /// The offset that batch would have started at: the log end after the
    /// cut.
    pub cut_offset: u64,
    /// The bytes the cut removed, from `cut_file_pos` to the old end of the
    /// file.
    pub cut_bytes: u64,
    /// Where those bytes were saved, byte for byte. `None` when every one of
    /// them was zero (unused preallocated space, or a torn append whose data
    /// never reached the disk): nothing a reader could have served.
    pub side_file: Option<PathBuf>,
    /// The bytes `side_file` holds: `cut_bytes` when there is one, else 0.
    pub saved_bytes: u64,
    /// The first intact batch past the cut point: a known version, offsets
    /// its header can hold, none below `cut_offset`, inside the file, with
    /// a matching checksum and, for V1, a body that is not empty. A torn
    /// append never leaves one after the batch it tore, so this points at a
    /// batch written whole and maybe acknowledged; the cut bytes then
    /// deserve a look before they go.
    pub intact_batch_beyond_cut: Option<IntactBatch>,
    /// `false` when the search for `intact_batch_beyond_cut` stopped at its
    /// budget before the end of the cut bytes: then `None` there says
    /// nothing.
    pub search_complete: bool,
    /// The offset below which the open would have refused to cut.
    pub durable_floor: u64,
    /// Why the batch at `cut_file_pos` did not read back.
    pub cause: String,
}

/// What `save_cut_tail` kept and found.
struct SavedTail {
    side_file: Option<PathBuf>,
    intact: Option<IntactBatch>,
    search_complete: bool,
}

/// Where the search for an intact batch past a cut stands.
enum Search {
    Open,
    Found(IntactBatch),
    /// Stopped at its checksum budget, undecided.
    Stopped,
}

/// The search for an intact batch past the cut point `pos` of the segment
/// at `path`, `len` bytes long, where the batch the offset chain expected at
/// `expected` did not read back.
struct TailSearch<'a> {
    file: &'a File,
    path: &'a Path,
    pos: u64,
    len: u64,
    expected: u64,
    /// Body bytes it may checksum, and has.
    budget: u64,
    checksummed: u64,
    piece: Vec<u8>,
    state: Search,
}

impl TailSearch<'_> {
    /// Looks for an intact batch whose header starts in the first `starts`
    /// bytes of `window`, read from `at`; the window runs on far enough for
    /// a header that starts there. `zero` says the whole window is zeros,
    /// so no header there can hold a version.
    fn scan(&mut self, window: &[u8], starts: usize, at: u64, zero: bool) -> Result<()> {
        const HEADER: u64 = BATCH_HEADER_LEN as u64;
        if zero || !matches!(self.state, Search::Open) {
            return Ok(());
        }
        for i in 0..starts {
            let q = at + i as u64;
            if q == self.pos || self.len - q < HEADER {
                continue;
            }
            // Cheap filter first: most positions do not even hold a known
            // version where a header keeps it.
            let magic = u16::from_le_bytes([window[i + MAGIC_AT], window[i + MAGIC_AT + 1]]);
            if magic != MAGIC_V1 && magic != MAGIC_COMPACTED {
                continue;
            }
            let Ok(header) = BatchHeader::decode(&window[i..i + BATCH_HEADER_LEN]) else {
                continue;
            };
            let body_len = u64::from(header.body_len);
            if header.base_offset < self.expected
                || empty_v1(&header)
                || header.check_offsets().is_err()
                || body_len > self.len - q - HEADER
            {
                continue;
            }
            self.checksummed += body_len;
            if self.checksummed > self.budget {
                self.state = Search::Stopped;
                return Ok(());
            }
            // Summed piece by piece, so a candidate whose length is noise
            // never needs its whole claimed body in memory.
            let body_at = i + BATCH_HEADER_LEN;
            let crc = if body_at as u64 + body_len <= window.len() as u64 {
                let stored = &window[body_at..body_at + body_len as usize];
                crc32c::crc32c_append(header.checksum_seed(), stored)
            } else {
                let mut crc = header.checksum_seed();
                let (mut from, end) = (q + HEADER, q + HEADER + body_len);
                while from < end {
                    let n = (end - from).min(TAIL_SEARCH_WINDOW as u64) as usize;
                    self.piece.resize(n, 0);
                    pread_exact(self.file, from, &mut self.piece)
                        .map_err(|e| BusError::io(self.path, e))?;
                    crc = crc32c::crc32c_append(crc, &self.piece);
                    from += n as u64;
                }
                crc
            };
            if crc == header.crc32c {
                self.state = Search::Found(IntactBatch {
                    file_pos: q,
                    base_offset: header.base_offset,
                });
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Saves the bytes from `pos` to `len` of the segment at `path`, which
/// recovery is about to cut, in a file beside it (`cut_file_path`), made
/// durable with its directory entry before the caller cuts anything. No
/// file when every one of those bytes is zero: unused preallocated space,
/// or a torn append whose data never reached the disk. The file holds the
/// cut bytes at their positions relative to `pos`; only windows with a
/// non-zero byte are written and the rest stays a hole that reads back as
/// zeros, so it takes disk space only for what was there. A failure leaves
/// the segment uncut and removes what was saved.
///
/// The same pass looks for an intact batch past the cut point (`TailSearch`,
/// `RecoveryReport::intact_batch_beyond_cut`). Bounded cost: holes are
/// skipped without a read where the filesystem reports them
/// (`data_regions`); every byte that may hold data is read once, the zero
/// test, the copy and the search sharing that read; and candidate bodies
/// reaching past the window are checksummed piece by piece up to about
/// twice those bytes, after which the search stops undecided. At most two
/// windows in memory. A tail of nothing but holes costs a call or two.
fn save_cut_tail(
    dir: &Path,
    file: &File,
    path: &Path,
    pos: u64,
    len: u64,
    expected: u64,
) -> Result<SavedTail> {
    let regions = data_regions(file, pos, len);
    let data_bytes: u64 = regions.iter().map(|(start, end)| end - start).sum();
    let mut search = TailSearch {
        file,
        path,
        pos,
        len,
        expected,
        budget: 2 * data_bytes + TAIL_SEARCH_WINDOW as u64,
        checksummed: 0,
        piece: Vec::new(),
        state: Search::Open,
    };
    let mut side: Option<(PathBuf, File)> = None;
    let saved = copy_and_search(&regions, &mut search, &mut side).and_then(|()| {
        if let Some((side_path, side_file)) = &side {
            disk::step(side_path)
                .and_then(|()| side_file.set_len(len - pos))
                .and_then(|()| disk::sync(side_path, || side_file.sync_all()))
                .map_err(|e| BusError::io(side_path, e))?;
            fsync_dir(dir)?;
        }
        Ok(())
    });
    if let Err(e) = saved {
        if let Some((side_path, _)) = side {
            if let Err(cleanup) = remove_if_present(&side_path) {
                tracing::warn!(
                    path = %side_path.display(), error = %cleanup,
                    "failed to remove an incomplete copy of a segment tail"
                );
            }
        }
        return Err(e);
    }
    let (intact, search_complete) = match search.state {
        Search::Open => (None, true),
        Search::Found(batch) => (Some(batch), true),
        Search::Stopped => (None, false),
    };
    Ok(SavedTail {
        side_file: side.map(|(side_path, _)| side_path),
        intact,
        search_complete,
    })
}

/// `save_cut_tail`'s one pass over the stretches that may hold data:
/// copies each window with a non-zero byte into the side file, created on
/// the first one, and feeds every window to the search.
fn copy_and_search(
    regions: &[(u64, u64)],
    search: &mut TailSearch<'_>,
    side: &mut Option<(PathBuf, File)>,
) -> Result<()> {
    let (file, path, pos, len) = (search.file, search.path, search.pos, search.len);
    let mut window = Vec::new();
    for &(start, end) in regions {
        let mut at = start;
        while at < end {
            // Every byte from `at` on once, plus enough of what follows for
            // a header that starts in this window.
            let starts = (end - at).min(TAIL_SEARCH_WINDOW as u64) as usize;
            let read = (len - at).min((TAIL_SEARCH_WINDOW + BATCH_HEADER_LEN - 1) as u64) as usize;
            window.resize(read, 0);
            pread_exact(file, at, &mut window).map_err(|e| BusError::io(path, e))?;
            let chunk_zero = is_all_zero(&window[..starts]);
            if !chunk_zero {
                if side.is_none() {
                    *side = Some(create_cut_file(path, pos)?);
                }
                if let Some((side_path, side_file)) = side.as_ref() {
                    pwrite_all(side_file, at - pos, &window[..starts])
                        .map_err(|e| BusError::io(side_path, e))?;
                }
            }
            let zero = chunk_zero && is_all_zero(&window[starts..]);
            search.scan(&window, starts, at, zero)?;
            at += starts as u64;
        }
    }
    Ok(())
}

/// Scans a segment file (`base_offset` is this segment's own, `full_len` its
/// current length) from byte 0 to find the last batch boundary at or before
/// `target_offset` - the largest valid `log_end_offset` that does not
/// exceed `target_offset`. Batches are atomic append units, so a
/// `target_offset` that falls *inside* a batch (rather than exactly on its
/// boundary) discards that whole batch, never a partial one - the stop
/// condition below is on `next_offset() > target_offset`, not `base_offset
/// >= target_offset`, precisely to keep a straddling batch out of the
/// retained region instead of half-keeping it. A compacted batch is cut by
/// the offsets it spans, not by the records it still holds.
///
/// Every batch it reads must be whole and valid, the one it stops at too,
/// since that one's header decides where the cut lands: the segment was
/// whole before the truncate began, so anything else is damage, and
/// stopping early would report a lower boundary as if it were the cut, and
/// make the caller drop acknowledged records. Errors instead; so does a
/// failed read.
///
/// A free function taking a plain `&File` (rather than a `&Segment` method)
/// so `Partition`'s writer-thread truncate handler can call it against
/// either the still-open active segment or a freshly reopened previously-
/// sealed one without needing a `Segment` in both cases up front.
pub fn scan_truncate_boundary(
    file: &File,
    path: &Path,
    base_offset: u64,
    full_len: u64,
    target_offset: u64,
) -> Result<TruncateBoundary> {
    let mut pos: u64 = 0;
    let mut expected_offset = base_offset;
    let mut batch_count: u32 = 0;
    while pos < full_len {
        let (header, raw) = match read_batch_at(file, path, pos, full_len)? {
            Scanned::Batch(header, raw) => (header, raw),
            Scanned::Unreadable(cause) => {
                return Err(BusError::SegmentCorrupt {
                    path: path.to_path_buf(),
                    file_pos: pos,
                    source: Box::new(cause),
                })
            }
        };
        let total = raw.len() as u64;
        check_scanned(&header, raw, path, expected_offset)?;
        if header.next_offset() > target_offset {
            break;
        }
        expected_offset = header.next_offset();
        batch_count += 1;
        pos += total;
    }
    Ok(TruncateBoundary {
        new_len: pos,
        new_batch_count: batch_count,
        new_next_offset: expected_offset,
    })
}

/// Every batch of the sealed segment `base_offset` at `path`, `len` bytes
/// long, from the first through the one that ends at `end_offset`, where
/// the next segment, at `next_path`, begins: what `Partition::open`
/// rebuilds the segment's indexes from when they stop short of
/// `end_offset`. Each batch is read whole and checked as the active
/// segment's recovery checks it (`read_batch_at`, `check_scanned`). The log
/// was synced before the next segment was created (`roll`), so it reaches
/// `end_offset` unless it is damaged: bytes before it that do not read back
/// as a batch (`BusError::SegmentCorrupt`), or a log that ends before it or
/// runs past it (`BusError::SegmentOffsetMismatch`), refuse the open, with
/// nothing changed. Bytes past `end_offset` are not read: they may be
/// preallocated space the roll's trim never made durable.
pub(crate) fn scan_sealed_batches(
    file: &File,
    path: &Path,
    base_offset: u64,
    len: u64,
    end_offset: u64,
    next_path: &Path,
) -> Result<Vec<RecoveredBatch>> {
    let mut pos: u64 = 0;
    let mut expected = base_offset;
    let mut batches = Vec::new();
    while expected < end_offset && pos < len {
        let (header, raw) = match read_batch_at(file, path, pos, len)? {
            Scanned::Batch(header, raw) => (header, raw),
            Scanned::Unreadable(cause) => {
                return Err(BusError::SegmentCorrupt {
                    path: path.to_path_buf(),
                    file_pos: pos,
                    source: Box::new(cause),
                })
            }
        };
        let total = raw.len() as u64;
        check_scanned(&header, raw, path, expected)?;
        expected = header.next_offset();
        batches.push(RecoveredBatch {
            file_pos: pos,
            header,
        });
        pos += total;
    }
    if expected != end_offset {
        return Err(BusError::SegmentOffsetMismatch {
            path: next_path.to_path_buf(),
            expected_offset: expected,
            found_offset: end_offset,
        });
    }
    Ok(batches)
}

/// An append-only segment file. Owned exclusively by the partition's single
/// writer thread; readers never touch this struct, they open their own
/// `File` on the same path (PLAN §5.3.4: "czytelnicy nigdy nie dotykają
/// pisarza").
pub struct Segment {
    base_offset: u64,
    path: PathBuf,
    file: File,
    len: u64,
    batch_count: u32,
    created_at: Instant,
}

impl Segment {
    pub fn base_offset(&self) -> u64 {
        self.base_offset
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn batch_count(&self) -> u32 {
        self.batch_count
    }

    /// The raw file handle, for `scan_truncate_boundary`'s positional
    /// reads. Not exposed for writing through this accessor - every
    /// mutation still goes through `Segment`'s own methods.
    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    /// Creates a brand-new, empty segment file, preallocated (best-effort)
    /// to `prealloc_bytes` - the roll policy's `max_bytes`, so the segment
    /// occupies its worst-case footprint on disk from the first write
    /// instead of growing (and paying journal/metadata update cost on every
    /// `fsync`) one append at a time. The *logical* length (`len()`)
    /// still starts at 0 and only grows via
    /// `append` - preallocation never changes what a reader sees as valid
    /// data. Fails if a file already exists at that base offset - a
    /// partition never overwrites history.
    pub fn create_new(dir: &Path, base_offset: u64, prealloc_bytes: u64) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|e| BusError::io(dir, e))?;
        let path = log_path(dir, base_offset);
        disk::step(&path).map_err(|e| BusError::io(&path, e))?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| BusError::io(&path, e))?;
        if prealloc_bytes > 0 {
            if let Err(e) = preallocate_file(&file, prealloc_bytes) {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "segment preallocation failed; falling back to grow-on-write"
                );
            }
        }
        fsync_dir(dir)?;
        Ok(Self {
            base_offset,
            path,
            file,
            len: 0,
            batch_count: 0,
            created_at: Instant::now(),
        })
    }

    /// Opens a sealed (non-active) segment without scanning its content -
    /// PLAN §2.2 recovery only re-validates the tail of the *last* segment;
    /// earlier segments were rolled cleanly (fsynced, then closed) and are
    /// trusted as-is, unless their index stops short of the next segment
    /// (`scan_sealed_batches`). `batch_count` is left at 0 here since roll decisions
    /// are only ever made against the active segment. Opened without write
    /// access - sealed segments are read-only history.
    pub fn open_sealed(dir: &Path, base_offset: u64) -> Result<Self> {
        let path = log_path(dir, base_offset);
        let file = OpenOptions::new()
            .read(true)
            .open(&path)
            .map_err(|e| BusError::io(&path, e))?;
        let len = file.metadata().map_err(|e| BusError::io(&path, e))?.len();
        Ok(Self {
            base_offset,
            path,
            file,
            len,
            batch_count: 0,
            created_at: Instant::now(),
        })
    }

    /// Reopens an existing segment file for read+write without scanning its
    /// content - used only by `Partition::truncate_to_offset` (PLAN-M2
    /// §1a) to promote a previously-sealed segment back to active once
    /// truncation has deleted every segment that used to come after it.
    /// Unlike `open_active_with_recovery`, the caller is responsible for
    /// finding and applying the correct boundary itself
    /// (`scan_truncate_boundary` + `truncate_to_boundary`) - this
    /// constructor only opens the fd; `batch_count` is a placeholder (`0`)
    /// until that call fixes it up.
    pub fn reopen_for_write(dir: &Path, base_offset: u64) -> Result<Self> {
        let path = log_path(dir, base_offset);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| BusError::io(&path, e))?;
        let len = file.metadata().map_err(|e| BusError::io(&path, e))?.len();
        Ok(Self {
            base_offset,
            path,
            file,
            len,
            batch_count: 0,
            created_at: Instant::now(),
        })
    }

    /// Opens the active (last) segment, scanning it from byte 0 to find the
    /// last batch with an intact header, an offset chain consistent with
    /// this segment's `base_offset`, and a matching checksum, then
    /// truncates anything after it. This is the crash-recovery path from
    /// PLAN §2.2: "otwarcie partycji skanuje ogon ostatniego segmentu, ucina
    /// po ostatnim batchu z poprawnym CRC". A full-segment scan is bounded
    /// and cheap here (segments cap at 1 GiB / 100k batches) and only runs
    /// once at startup, never on the append hot path.
    ///
    /// Chain validation: a V1 batch header's 36 non-CRC bytes (including
    /// `base_offset`/`record_count`) are not themselves checksum-protected
    /// (PLAN §2.3: "crc32c nad body" only). A single corrupted bit in
    /// `base_offset` with a valid body CRC would otherwise be accepted
    /// as-is, producing an offset index entry that points anywhere and can
    /// underflow every offset-delta computation downstream. The scan tracks
    /// `expected`, starting at this segment's own `base_offset`, and
    /// requires each accepted batch's `header.base_offset == expected`, then
    /// advances `expected` to that batch's `next_offset()` - turning an
    /// unprotected header into a self-validating chain. A whole,
    /// checksummed batch that breaks it is refused (`check_scanned`), never
    /// cut. A compacted batch (`MAGIC_COMPACTED`) advances the chain by the
    /// offsets it spans, not by the records it still holds, so a segment
    /// whose tail was truncated back into a rewritten region recovers like
    /// any other; its checksum covers its header, so a damaged header shows
    /// up as a mismatch.
    ///
    /// The cut never goes below the floor. `durable_floor` is the offset
    /// below which the partition already reported records durable: bytes
    /// that fail to read back as a batch and would take any of those
    /// offsets with them are damage, not a torn write, and the open fails
    /// (`BusError::SegmentCorrupt`) with the file left as it is. A read that
    /// fails is never a reason to cut either.
    ///
    /// Above the floor the segment is cut at the first batch that does not
    /// read back, as after any crash during an append - a V1 header over an
    /// empty body counts as one, since a torn header can look like that
    /// (`empty_v1`) and no V1 batch is empty - but nothing is destroyed:
    /// the cut bytes are first saved beside the segment and made durable
    /// (`save_cut_tail`), unless they are all zeros. The floor comes
    /// from watermarks persisted lazily, so it can lag the
    /// acknowledgements, and without a durable record of what was
    /// acknowledged, a group of appends torn by a power cut (a batch missing
    /// a page, then part or all of the next one) and damage inside the log
    /// look the same. Refusing both would stop a healthy disk from
    /// restarting after a power cut; cutting both loses acknowledged
    /// records only from this replica, which fetches them from its leader
    /// again. The returned `RecoveryReport` says what was cut, where it was
    /// saved and whether an intact batch was found past the cut point, the
    /// mark of damage rather than a torn append.
    ///
    /// Returns the recovered segment plus every batch found intact, so the
    /// caller can rebuild that segment's sparse index from the scan instead
    /// of trying to reconcile a possibly-stale on-disk index, and the report
    /// of the cut, if there was one.
    pub fn open_active_with_recovery(
        dir: &Path,
        base_offset: u64,
        durable_floor: u64,
    ) -> Result<(Self, Vec<RecoveredBatch>, Option<RecoveryReport>)> {
        let path = log_path(dir, base_offset);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| BusError::io(&path, e))?;
        let full_len = file.metadata().map_err(|e| BusError::io(&path, e))?.len();

        let mut pos: u64 = 0;
        let mut expected_offset = base_offset;
        let mut recovered = Vec::new();
        let mut unreadable = None;
        while pos < full_len {
            let (header, raw) = match read_batch_at(&file, &path, pos, full_len)? {
                Scanned::Batch(header, raw) => (header, raw),
                Scanned::Unreadable(cause) => {
                    unreadable = Some(cause);
                    break;
                }
            };
            let total = raw.len() as u64;
            check_scanned(&header, raw, &path, expected_offset)?;
            expected_offset = header.next_offset();
            recovered.push(RecoveredBatch {
                file_pos: pos,
                header,
            });
            pos += total;
        }

        let mut report = None;
        if let Some(cause) = unreadable {
            if expected_offset < durable_floor {
                tracing::error!(
                    path = %path.display(),
                    file_pos = pos,
                    durable_floor,
                    error = %cause,
                    "refusing to recover a segment damaged below the offsets already reported durable"
                );
                return Err(BusError::SegmentCorrupt {
                    path,
                    file_pos: pos,
                    source: Box::new(cause),
                });
            }
            let saved = save_cut_tail(dir, &file, &path, pos, full_len, expected_offset)?;
            disk::step(&path)
                .and_then(|()| file.set_len(pos))
                .and_then(|()| disk::sync(&path, || file.sync_all()))
                .map_err(|e| BusError::io(&path, e))?;
            fsync_dir(dir)?;
            let cut_bytes = full_len - pos;
            let cut = RecoveryReport {
                segment_base_offset: base_offset,
                segment_path: path.clone(),
                cut_file_pos: pos,
                cut_offset: expected_offset,
                cut_bytes,
                saved_bytes: if saved.side_file.is_some() {
                    cut_bytes
                } else {
                    0
                },
                side_file: saved.side_file,
                intact_batch_beyond_cut: saved.intact,
                search_complete: saved.search_complete,
                durable_floor,
                cause: cause.to_string(),
            };
            match &cut.side_file {
                Some(side_file) => tracing::warn!(
                    path = %path.display(),
                    cut_file_pos = pos,
                    cut_offset = expected_offset,
                    cut_bytes,
                    side_file = %side_file.display(),
                    intact_batch_beyond_cut = ?cut.intact_batch_beyond_cut,
                    search_complete = cut.search_complete,
                    durable_floor,
                    error = %cause,
                    "cut the active segment after its last valid batch and saved the cut bytes beside it (a torn append, or damage inside the log if an intact batch follows); a replica fetches what it lost from its leader"
                ),
                None => tracing::warn!(
                    path = %path.display(),
                    cut_file_pos = pos,
                    cut_offset = expected_offset,
                    cut_bytes,
                    durable_floor,
                    error = %cause,
                    "cut the active segment after its last valid batch; only zeros followed (unused preallocated space, or a torn append that never reached the disk)"
                ),
            }
            report = Some(cut);
        }

        let batch_count = recovered.len() as u32;
        let segment = Segment {
            base_offset,
            path,
            file,
            len: pos,
            batch_count,
            created_at: Instant::now(),
        };
        Ok((segment, recovered, report))
    }

    /// The header of the batch starting at `pos`, or `None` when fewer than
    /// a header's bytes remain there.
    pub fn batch_header_at(&self, pos: u64) -> Result<Option<BatchHeader>> {
        if pos + BATCH_HEADER_LEN as u64 > self.len {
            return Ok(None);
        }
        let mut hdr_buf = [0u8; BATCH_HEADER_LEN];
        pread_exact(&self.file, pos, &mut hdr_buf).map_err(|e| BusError::io(&self.path, e))?;
        BatchHeader::decode(&hdr_buf).map(Some)
    }

    /// Whether this segment should be sealed and rolled before the next
    /// append. `created_at` resets on process restart (this struct does not
    /// persist segment creation time across recovery), so the age threshold
    /// effectively restarts after a crash - acceptable for M0, revisit if
    /// M1 needs an exact wall-clock roll cadence.
    pub fn should_roll(&self, policy: &RollPolicy) -> bool {
        self.len >= policy.max_bytes
            || self.batch_count >= policy.max_batches
            || self.created_at.elapsed() >= policy.max_age
    }

    /// Appends one already-built batch buffer at the current end of the
    /// file via a positional write. Returns the byte offset it landed at.
    pub fn append(&mut self, batch: &[u8]) -> Result<u64> {
        let pos = self.len;
        disk::step(&self.path)
            .and_then(|()| pwrite_all(&self.file, pos, batch))
            .map_err(|e| BusError::io(&self.path, e))?;
        self.len += batch.len() as u64;
        self.batch_count += 1;
        Ok(pos)
    }

    /// Takes the last `batches` batches back, down to `len`, which must be a
    /// value this segment's `len()` held before they were appended. Used
    /// whenever batches were written but a later step failed to index them or
    /// make them durable, so their offsets were never published: one batch for
    /// a failed index append (`append_one`), all the group put on the active
    /// segment for a failed group fsync (`process_group`).
    ///
    /// Off the disk too, durably, before this returns: a whole batch left past
    /// the log end would come back at the next open as log content its
    /// producer was told had failed - and by then under whatever epoch the
    /// table (`epochs.rs`) names at that offset, which a later leader's claim
    /// or first record may have changed.
    pub(crate) fn take_back(&mut self, len: u64, batches: u32) -> Result<()> {
        debug_assert!(len <= self.len);
        self.len = len;
        self.batch_count = self.batch_count.saturating_sub(batches);
        self.truncate_to_len()?;
        self.fsync()
    }

    /// Truncates the file down to the segment's logical length, discarding
    /// any unwritten preallocated tail. Called when sealing a segment at
    /// roll time so a segment that never grew all the way to
    /// `RollPolicy::max_bytes` does not permanently waste that preallocated
    /// disk space, applied without leaking that preallocated cost past
    /// the segment's own lifetime.
    pub fn truncate_to_len(&self) -> Result<()> {
        disk::step(&self.path)
            .and_then(|()| self.file.set_len(self.len))
            .map_err(|e| BusError::io(&self.path, e))
    }

    /// Physically truncates this segment's file down to `boundary.new_len`
    /// (from `scan_truncate_boundary`), discarding every byte from the
    /// first dropped batch onward, and fsyncs the result - a truncate is
    /// exactly as durability-sensitive as a roll (both change what a
    /// restart's crash recovery will see), so it is not left to the next
    /// group's fsync policy to cover.
    pub fn truncate_to_boundary(&mut self, boundary: &TruncateBoundary) -> Result<()> {
        disk::step(&self.path)
            .and_then(|()| self.file.set_len(boundary.new_len))
            .map_err(|e| BusError::io(&self.path, e))?;
        self.len = boundary.new_len;
        self.batch_count = boundary.new_batch_count;
        self.fsync()
    }

    /// `fdatasync`-equivalent durability for the segment's data - the
    /// portable floor every platform supports.
    pub fn fsync(&self) -> Result<()> {
        disk::sync(&self.path, || self.file.sync_data()).map_err(|e| BusError::io(&self.path, e))
    }

    /// Stronger durability barrier on macOS/iOS: `fcntl(F_FULLFSYNC)` forces
    /// the drive itself to flush its write cache, unlike `fsync`/`fdatasync`,
    /// which on Apple platforms only pushes data to the drive's volatile
    /// cache - `sync_data()` alone is not a durability barrier on macOS
    /// (PLAN §5.3.6). Falls back to `fsync()` on every other platform and if
    /// the drive/FS rejects the fcntl (e.g. some external/virtual disks
    /// return `ENOTSUP`) - reported to the caller as the ordinary `fsync()`
    /// result in that case rather than failing durability outright.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub fn fsync_full(&self) -> Result<()> {
        use std::os::unix::io::AsRawFd;
        if disk::is_simulated(&self.path) {
            return Ok(());
        }
        let fd = self.file.as_raw_fd();
        // SAFETY: `fd` is a valid, open file descriptor owned by `self.file`
        // for the duration of this call; `F_FULLFSYNC` takes no argument
        // pointer.
        let ret = unsafe { libc::fcntl(fd, libc::F_FULLFSYNC) };
        if ret == -1 {
            tracing::warn!(
                path = %self.path.display(),
                error = %std::io::Error::last_os_error(),
                "F_FULLFSYNC rejected by filesystem/device; falling back to fsync_data"
            );
            return self.fsync();
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    pub fn fsync_full(&self) -> Result<()> {
        self.fsync()
    }
}

/// Maps a segment file read-only for `benches/read_perf.rs`'s pread-vs-mmap
/// comparison (PLAN §2.1: reader mmap is opt-in, decided by that bench's
/// data, never the default). Not used by `Partition`/`PartitionReader` -
/// M0 keeps the production read path on `pread` until a later milestone
/// flips the default based on measured numbers.
#[cfg(feature = "mmap-read")]
pub fn mmap_open(path: &Path) -> Result<memmap2::Mmap> {
    let file = File::open(path).map_err(|e| BusError::io(path, e))?;
    // SAFETY: this crate does not guarantee the mapped file is free of
    // concurrent truncation/roll while the mapping is alive (the classic
    // mmap hazard, SIGBUS on a torn-away page). Acceptable for an opt-in,
    // default-off benchmark probe against segments this same process just
    // finished writing and sealing; not acceptable as-is for a production
    // read path without an explicit lifetime/roll-coordination contract.
    unsafe { memmap2::Mmap::map(&file) }.map_err(|e| BusError::io(path, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch::{BatchBuilder, RecordInput};
    use crate::test_support::temp_dir;
    use bytes::Bytes;
    use std::os::unix::fs::FileExt;

    const TEST_PREALLOC: u64 = 1024 * 1024 * 1024;

    fn build_batch(base_offset: u64, n_records: usize) -> Bytes {
        let mut b = BatchBuilder::new(base_offset, 1);
        for i in 0..n_records {
            b.push(RecordInput::new(Bytes::from(vec![0x42; 32]), i as i64))
                .unwrap();
        }
        b.build().unwrap()
    }

    /// Simulates a process kill mid-append: two batches are written and
    /// durable, then a third batch's bytes are written directly to the file
    /// (bypassing `Segment::append`, standing in for an OS-level partial
    /// write before a crash) but truncated partway through. Recovery must
    /// land exactly at the end of the second batch.
    #[test]
    fn recovery_truncates_torn_write_to_last_complete_batch() {
        let dir = temp_dir("segment-recovery");
        let (good_len, batch1_len) = {
            // No preallocation: the test reads the file size from the
            // filesystem, which `fallocate` on Linux would grow to the
            // whole reservation (zero tails are covered by their own tests).
            let mut seg = Segment::create_new(&dir, 0, 0).unwrap();
            let batch1 = build_batch(0, 4);
            let batch1_len = batch1.len();
            seg.append(&batch1).unwrap();
            let batch2 = build_batch(4, 6);
            seg.append(&batch2).unwrap();
            seg.fsync().unwrap();
            (seg.len(), batch1_len)
        };

        // Append a torn batch 3 directly: a well-formed 40-byte header
        // declaring a body, but only half the body bytes actually landed.
        let batch3 = build_batch(10, 5);
        let torn_len = BATCH_HEADER_LEN + (batch3.len() - BATCH_HEADER_LEN) / 2;
        {
            let path = log_path(&dir, 0);
            let file = OpenOptions::new().write(true).open(&path).unwrap();
            file.write_all_at(&batch3[..torn_len], good_len).unwrap();
        }
        let on_disk_len_before_recovery = std::fs::metadata(log_path(&dir, 0)).unwrap().len();
        assert_eq!(on_disk_len_before_recovery, good_len + torn_len as u64);

        let (recovered_seg, recovered_batches, report) =
            Segment::open_active_with_recovery(&dir, 0, 0).unwrap();

        let report = report.expect("a cut is reported");
        assert_eq!(report.cut_file_pos, good_len);
        assert_eq!(report.cut_offset, 10);
        let side_file = report.side_file.expect("the torn bytes are saved");
        assert_eq!(std::fs::read(&side_file).unwrap(), &batch3[..torn_len]);
        assert_eq!(report.saved_bytes, torn_len as u64);
        assert_eq!(report.intact_batch_beyond_cut, None);

        assert_eq!(recovered_batches.len(), 2);
        assert_eq!(recovered_batches[0].file_pos, 0);
        assert_eq!(recovered_batches[0].header.record_count, 4);
        assert_eq!(recovered_batches[1].file_pos, batch1_len as u64);
        assert_eq!(recovered_batches[1].header.record_count, 6);

        assert_eq!(recovered_seg.len(), good_len);
        assert_eq!(recovered_seg.batch_count(), 2);

        let on_disk_len_after_recovery = std::fs::metadata(log_path(&dir, 0)).unwrap().len();
        assert_eq!(
            on_disk_len_after_recovery, good_len,
            "the torn tail must be physically truncated from the file, not just ignored in memory"
        );

        // The recovered segment must still be writable, and the next batch
        // must land right after the last valid one - no gap, no overlap.
        let mut seg = recovered_seg;
        let batch4 = build_batch(10, 1);
        let pos4 = seg.append(&batch4).unwrap();
        assert_eq!(pos4, good_len);
    }

    /// A header that is otherwise well-formed (valid magic, in-bounds
    /// `body_len`, matching body CRC) but whose `base_offset` does not
    /// continue the segment's offset chain is not a torn write: recovery
    /// must refuse the segment and leave every byte in place, rather than
    /// cut it back and drop records that may have been acknowledged.
    #[test]
    fn recovery_refuses_an_offset_chain_break_without_truncating() {
        let dir = temp_dir("segment-recovery-chain-break");
        {
            // No preallocation: the break is written at the file size the
            // filesystem reports, which `fallocate` on Linux would put past
            // a zero tail that recovery stops at first.
            let mut seg = Segment::create_new(&dir, 0, 0).unwrap();
            let batch1 = build_batch(0, 4);
            seg.append(&batch1).unwrap();
            seg.fsync().unwrap();
        }
        // Append a second, individually well-formed and CRC-correct batch,
        // but built with the wrong base_offset for this chain (10 instead
        // of the expected 4) - simulating a corrupted `base_offset` field
        // that happens not to affect the body/CRC at all.
        let wrong_chain_batch = build_batch(10, 3);
        let path = log_path(&dir, 0);
        let len_with_break = {
            let file = OpenOptions::new().write(true).open(&path).unwrap();
            let good_len = std::fs::metadata(&path).unwrap().len();
            file.write_all_at(&wrong_chain_batch, good_len).unwrap();
            good_len + wrong_chain_batch.len() as u64
        };

        match Segment::open_active_with_recovery(&dir, 0, 0) {
            Err(BusError::SegmentOffsetMismatch {
                expected_offset,
                found_offset,
                ..
            }) => assert_eq!((expected_offset, found_offset), (4, 10)),
            Err(other) => panic!("wrong error: {other:?}"),
            Ok(_) => panic!("a chain break with a valid batch must not be recovered"),
        }
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            len_with_break,
            "nothing may be truncated"
        );
    }

    /// Space a file was only extended over is a hole the filesystem
    /// reports, so the zero test of a legacy preallocated tail costs a call
    /// instead of reading it: here 64 MiB past one batch leaves no more to
    /// read than the rest of the batch's own block.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_tail_never_written_is_skipped_without_a_read() {
        let dir = temp_dir("segment-hole-tail");
        let first = build_batch(0, 4);
        let path = log_path(&dir, 0);
        std::fs::write(&path, &first).unwrap();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let len = first.len() as u64 + (64 << 20);
        file.set_len(len).unwrap();
        let regions = data_regions(&file, first.len() as u64, len);
        let to_read: u64 = regions.iter().map(|(start, end)| end - start).sum();
        assert!(to_read < 1 << 20, "{regions:?}");
    }

    /// Past a header nothing can be read from, the cut takes everything,
    /// however many search windows it spans, and saves it byte for byte
    /// first. What follows only decides the report: an intact batch further
    /// on - here with its header across two windows and its body past both -
    /// is found and named, the mark of damage inside the log rather than a
    /// torn append.
    #[test]
    fn recovery_saves_what_it_cuts_and_searches_it_across_windows() {
        let first = build_batch(0, 4);
        let pos = first.len();
        let mut unreadable = build_batch(4, 2).to_vec();
        unreadable[MAGIC_AT] = 7;
        let later = build_batch(10, 3);
        let later_at = pos + TAIL_SEARCH_WINDOW - 20;
        let filler = vec![0x42; later_at - pos - unreadable.len()];
        for with_later in [false, true] {
            let dir = temp_dir("segment-recovery-search");
            {
                let mut seg = Segment::create_new(&dir, 0, 0).unwrap();
                seg.append(&first).unwrap();
                seg.append(&unreadable).unwrap();
                seg.append(&filler).unwrap();
                seg.append(if with_later { &later } else { &filler })
                    .unwrap();
                seg.fsync().unwrap();
            }
            let path = log_path(&dir, 0);
            let before = std::fs::read(&path).unwrap();

            let (seg, batches, report) = Segment::open_active_with_recovery(&dir, 0, 0).unwrap();
            assert_eq!(batches.len(), 1);
            assert_eq!(seg.len(), pos as u64);
            assert_eq!(std::fs::read(&path).unwrap(), &before[..pos]);
            let report = report.expect("a cut is reported");
            assert_eq!(report.cut_file_pos, pos as u64);
            assert_eq!(report.cut_offset, 4);
            assert_eq!(report.cut_bytes, (before.len() - pos) as u64);
            assert_eq!(report.saved_bytes, report.cut_bytes);
            assert_eq!(report.cause, BusError::BadMagic(7).to_string());
            let side_file = report.side_file.expect("the cut bytes are saved");
            assert_eq!(std::fs::read(&side_file).unwrap(), &before[pos..]);
            assert!(report.search_complete);
            let expected = with_later.then_some(IntactBatch {
                file_pos: later_at as u64,
                base_offset: 10,
            });
            assert_eq!(report.intact_batch_beyond_cut, expected);
        }
    }
}
