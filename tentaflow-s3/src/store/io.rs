//! Data path: streaming a request body to a temporary file with pipelined
//! hashing, and streaming a byte range of a stored object back.
//!
//! Write: the async side groups incoming `Bytes` into batches of about
//! `BATCH_BYTES` and hands the same `Arc` batch to the write thread and to the
//! MD5 thread (and to a third thread for SHA checksums). Nothing is copied;
//! bounded channels push back on the client. CRCs run on the write thread,
//! they are an order of magnitude cheaper than MD5.
//!
//! Read: `pread` in blocks of `READ_BLOCK` on the blocking pool, one block in
//! flight ahead of the consumer. No thread is held while the client is slow.

use std::fs::File;
use std::io::{self, IoSlice, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::{Bytes, BytesMut};
use futures::{Stream, StreamExt};
use md5::{Digest as _, Md5};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::checksum::{ChecksumAlgorithm, Hasher};
use crate::error::{Error, Result};

pub(crate) const BATCH_BYTES: usize = 1 << 20;
pub(crate) const READ_BLOCK: usize = 1 << 20;
/// Batches buffered per consumer: 4 x 1 MiB per stream before the client waits.
const CHANNEL_DEPTH: usize = 4;

pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;
pub type BodyStream = Pin<Box<dyn Stream<Item = std::result::Result<Bytes, BoxError>> + Send>>;

/// Result of streaming one body to disk.
#[derive(Debug, Clone)]
pub struct WriteOutcome {
    pub size: u64,
    pub md5: [u8; 16],
    /// Raw additional checksum, when one was requested.
    pub checksum: Option<(ChecksumAlgorithm, Vec<u8>)>,
    /// Second checksum computed alongside (implicit CRC64NVME of multipart parts).
    pub extra: Option<(ChecksumAlgorithm, Vec<u8>)>,
}

/// Hashers for the requested algorithms, finalized in request order.
struct Hashers(Vec<(ChecksumAlgorithm, Hasher)>);

impl Hashers {
    fn new(algs: impl IntoIterator<Item = ChecksumAlgorithm>) -> Self {
        Self(algs.into_iter().map(|a| (a, Hasher::new(a))).collect())
    }
    fn update(&mut self, b: &[u8]) {
        for (_, h) in &mut self.0 {
            h.update(b);
        }
    }
    fn finalize(self) -> Vec<(ChecksumAlgorithm, Vec<u8>)> {
        self.0.into_iter().map(|(a, h)| (a, h.finalize())).collect()
    }
}

fn outcome(
    size: u64,
    md5: [u8; 16],
    checksum: Option<ChecksumAlgorithm>,
    extra: Option<ChecksumAlgorithm>,
    mut results: Vec<(ChecksumAlgorithm, Vec<u8>)>,
) -> WriteOutcome {
    let mut take = |a: Option<ChecksumAlgorithm>| {
        let a = a?;
        let i = results.iter().position(|(x, _)| *x == a)?;
        Some(results.swap_remove(i))
    };
    let checksum = take(checksum);
    let extra = take(extra);
    WriteOutcome {
        size,
        md5,
        checksum,
        extra,
    }
}

type Batch = Arc<Vec<Bytes>>;

/// Streams `body` into `file`, hashing on the way, then `fdatasync`s when `sync`.
/// On error the caller removes the file.
pub(crate) async fn write_body(
    mut body: BodyStream,
    file: File,
    checksum: Option<ChecksumAlgorithm>,
    extra: Option<ChecksumAlgorithm>,
    expected_len: Option<u64>,
    sync: bool,
) -> Result<WriteOutcome> {
    let extra = extra.filter(|e| Some(*e) != checksum);
    let algs: Vec<ChecksumAlgorithm> = checksum.into_iter().chain(extra).collect();
    // Small bodies: one blocking call hashes and writes everything.
    if let Some(len) = expected_len {
        if len as usize <= BATCH_BYTES {
            let mut parts = Vec::new();
            let mut got = 0u64;
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(body_err)?;
                got += chunk.len() as u64;
                if got > len {
                    return Err(Error::InvalidRequest(
                        "body longer than Content-Length".into(),
                    ));
                }
                parts.push(chunk);
            }
            if got != len {
                return Err(Error::IncompleteBody);
            }
            return tokio::task::spawn_blocking(move || {
                let mut file = file;
                let mut md5 = Md5::new();
                let mut h = Hashers::new(algs);
                for p in &parts {
                    md5.update(p);
                    h.update(p);
                }
                write_all_vectored(&mut file, &parts)?;
                if sync {
                    file.sync_data()?;
                }
                Ok(outcome(
                    got,
                    md5.finalize().into(),
                    checksum,
                    extra,
                    h.finalize(),
                ))
            })
            .await
            .map_err(join_err)?;
        }
    }

    let crc_algs: Vec<_> = algs.iter().copied().filter(|a| !a.is_expensive()).collect();
    let sha_algs: Vec<_> = algs.iter().copied().filter(|a| a.is_expensive()).collect();

    let (wtx, mut wrx) = mpsc::channel::<Batch>(CHANNEL_DEPTH);
    type Sums = Vec<(ChecksumAlgorithm, Vec<u8>)>;
    let writer: JoinHandle<io::Result<Sums>> = tokio::task::spawn_blocking(move || {
        let mut file = file;
        let mut crc = Hashers::new(crc_algs);
        while let Some(batch) = wrx.blocking_recv() {
            for b in batch.iter() {
                crc.update(b);
            }
            write_all_vectored(&mut file, &batch)?;
        }
        if sync {
            file.sync_data()?;
        }
        Ok(crc.finalize())
    });

    let (mtx, mut mrx) = mpsc::channel::<Batch>(CHANNEL_DEPTH);
    let md5_task: JoinHandle<[u8; 16]> = tokio::task::spawn_blocking(move || {
        let mut md5 = Md5::new();
        while let Some(batch) = mrx.blocking_recv() {
            for b in batch.iter() {
                md5.update(b);
            }
        }
        md5.finalize().into()
    });

    let (stx, sha_task) = if sha_algs.is_empty() {
        (None, None)
    } else {
        let (tx, mut rx) = mpsc::channel::<Batch>(CHANNEL_DEPTH);
        let task: JoinHandle<Sums> = tokio::task::spawn_blocking(move || {
            let mut h = Hashers::new(sha_algs);
            while let Some(batch) = rx.blocking_recv() {
                for b in batch.iter() {
                    h.update(b);
                }
            }
            h.finalize()
        });
        (Some(tx), Some(task))
    };

    let pumped = async {
        let mut size = 0u64;
        let mut pending: Vec<Bytes> = Vec::new();
        let mut pending_len = 0usize;
        loop {
            let next = body.next().await;
            let done = next.is_none();
            if let Some(chunk) = next {
                let chunk = chunk.map_err(body_err)?;
                size += chunk.len() as u64;
                if let Some(len) = expected_len {
                    if size > len {
                        return Err(Error::InvalidRequest(
                            "body longer than Content-Length".into(),
                        ));
                    }
                }
                pending_len += chunk.len();
                pending.push(chunk);
            }
            if (done && !pending.is_empty()) || pending_len >= BATCH_BYTES {
                let batch: Batch = Arc::new(std::mem::take(&mut pending));
                pending_len = 0;
                let send_w = wtx.send(batch.clone());
                let send_m = mtx.send(batch.clone());
                match &stx {
                    Some(s) => {
                        let (a, b, c) = tokio::join!(send_w, send_m, s.send(batch));
                        if a.is_err() || b.is_err() || c.is_err() {
                            return Err(Error::Internal(PIPELINE_STOPPED.into()));
                        }
                    }
                    None => {
                        let (a, b) = tokio::join!(send_w, send_m);
                        if a.is_err() || b.is_err() {
                            return Err(Error::Internal(PIPELINE_STOPPED.into()));
                        }
                    }
                }
            }
            if done {
                return Ok(size);
            }
        }
    }
    .await;
    drop(wtx);
    drop(mtx);
    drop(stx);

    let crc = writer.await.map_err(join_err)?;
    let md5 = md5_task.await.map_err(join_err)?;
    let sha = match sha_task {
        Some(t) => t.await.map_err(join_err)?,
        None => Vec::new(),
    };
    // A body error wins over a writer error caused by the aborted stream,
    // but a stopped pipeline means the writer failed first: report its error
    // (e.g. ENOSPC) instead of the generic one.
    let size = match pumped {
        Err(Error::Internal(m)) if m == PIPELINE_STOPPED => {
            crc?;
            return Err(Error::Internal(m));
        }
        other => other?,
    };
    let mut sums = crc?;
    sums.extend(sha);
    if let Some(len) = expected_len {
        if size != len {
            return Err(Error::IncompleteBody);
        }
    }
    Ok(outcome(size, md5, checksum, extra, sums))
}

const PIPELINE_STOPPED: &str = "write pipeline stopped";

fn write_all_vectored(file: &mut File, parts: &[Bytes]) -> io::Result<()> {
    const MAX_IOV: usize = 512;
    let mut idx = 0usize;
    let mut off = 0usize; // offset into parts[idx]
    while idx < parts.len() {
        let end = (idx + MAX_IOV).min(parts.len());
        let mut slices: Vec<IoSlice<'_>> = Vec::with_capacity(end - idx);
        slices.push(IoSlice::new(&parts[idx][off..]));
        for p in &parts[idx + 1..end] {
            slices.push(IoSlice::new(p));
        }
        let mut n = file.write_vectored(&slices)?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "write returned 0"));
        }
        // Advance (idx, off) by n bytes.
        while n > 0 && idx < parts.len() {
            let left = parts[idx].len() - off;
            if n >= left {
                n -= left;
                idx += 1;
                off = 0;
            } else {
                off += n;
                n = 0;
            }
        }
        while idx < parts.len() && parts[idx].len() == off {
            idx += 1;
            off = 0;
        }
    }
    Ok(())
}

fn body_err(e: BoxError) -> Error {
    Error::BodyStream(e)
}

fn join_err(e: tokio::task::JoinError) -> Error {
    Error::Internal(format!("blocking task failed: {e}"))
}

#[cfg(unix)]
pub(crate) fn pread(file: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, off)
}

#[cfg(windows)]
pub(crate) fn pread(file: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, off)
}

/// One stored segment of an object (a whole single-part object or one part).
#[derive(Debug, Clone)]
pub struct Segment {
    pub path: PathBuf,
    pub len: u64,
}

type BlockRead = JoinHandle<io::Result<(usize, Arc<File>, Bytes)>>;

/// Stream of `range` over the concatenation of `segments`, one block ahead.
pub struct ReadStream {
    segments: Arc<Vec<Segment>>,
    /// Absolute position of the next block to request, and the end.
    pos: u64,
    end: u64,
    open: Option<(usize, Arc<File>)>,
    inflight: Option<BlockRead>,
    sequential_hint: bool,
    /// Holds off delayed deletion of the segments while streaming.
    _guard: Option<super::volume::ReadGuard>,
}

impl ReadStream {
    pub fn new(segments: Vec<Segment>, start: u64, end: u64) -> Self {
        let total: u64 = segments.iter().map(|s| s.len).sum();
        // Whole-object reads get the kernel read-ahead hint; Parquet footers
        // and column chunks are short ranges and do not.
        let sequential_hint = start == 0 && end == total && total > READ_BLOCK as u64;
        Self {
            segments: Arc::new(segments),
            pos: start,
            end,
            open: None,
            inflight: None,
            sequential_hint,
            _guard: None,
        }
    }

    pub fn with_guard(mut self, guard: super::volume::ReadGuard) -> Self {
        self._guard = Some(guard);
        self
    }

    fn spawn_next(&mut self) {
        if self.pos >= self.end {
            return;
        }
        // Locate the segment containing `pos`.
        let mut seg_start = 0u64;
        let mut seg_idx = 0usize;
        for (i, s) in self.segments.iter().enumerate() {
            if self.pos < seg_start + s.len {
                seg_idx = i;
                break;
            }
            seg_start += s.len;
        }
        let seg_len = self.segments[seg_idx].len;
        let in_seg = self.pos - seg_start;
        let len = (READ_BLOCK as u64)
            .min(seg_len - in_seg)
            .min(self.end - self.pos) as usize;
        let open = self.open.take().filter(|(i, _)| *i == seg_idx);
        let segments = self.segments.clone();
        let hint = self.sequential_hint;
        self.pos += len as u64;
        self.inflight = Some(tokio::task::spawn_blocking(move || {
            let file = match open {
                Some((_, f)) => f,
                None => {
                    let f = File::open(&segments[seg_idx].path)?;
                    if hint {
                        advise_sequential(&f);
                    }
                    Arc::new(f)
                }
            };
            let mut buf = BytesMut::zeroed(len);
            let mut done = 0usize;
            while done < len {
                let n = pread(&file, &mut buf[done..], in_seg + done as u64)?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "object data shorter than metadata",
                    ));
                }
                done += n;
            }
            Ok((seg_idx, file, buf.freeze()))
        }));
    }
}

#[cfg(target_os = "linux")]
fn advise_sequential(f: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: plain syscall on a valid descriptor; the result is advisory.
    unsafe {
        libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_SEQUENTIAL);
    }
}

#[cfg(not(target_os = "linux"))]
fn advise_sequential(_f: &File) {}

impl Stream for ReadStream {
    type Item = io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.inflight.is_none() {
            if self.pos >= self.end {
                return Poll::Ready(None);
            }
            self.spawn_next();
        }
        let handle = self.inflight.as_mut().expect("inflight block");
        match Pin::new(handle).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(res) => {
                self.inflight = None;
                match res {
                    Err(e) => Poll::Ready(Some(Err(io::Error::other(e)))),
                    Ok(Err(e)) => {
                        self.pos = self.end;
                        Poll::Ready(Some(Err(e)))
                    }
                    Ok(Ok((idx, file, bytes))) => {
                        self.open = Some((idx, file));
                        // Read-ahead: the next block is fetched while this one is sent.
                        self.spawn_next();
                        Poll::Ready(Some(Ok(bytes)))
                    }
                }
            }
        }
    }
}

use std::future::Future as _;
