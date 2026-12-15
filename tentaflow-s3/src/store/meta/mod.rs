//! Per-bucket metadata store: one SQLite file per bucket, one writer thread
//! with group commit, a small pool of read-only connections.
//!
//! Group commit: the writer takes every operation already queued (up to
//! `MAX_BATCH`) into one transaction, so one `fsync` covers a whole batch under
//! load while a lone request is committed without waiting for company. Each
//! operation runs inside its own savepoint, so a failed precondition rolls back
//! only that operation. Replies are sent after `COMMIT` returns.

pub mod schema;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::error::{Error, Result};
use writer::{Job, Op, OpResult};

const MAX_READERS: usize = 8;

/// Content headers and user metadata kept with an object version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectMeta {
    pub content_type: Option<String>,
    pub content_encoding: Option<String>,
    pub content_disposition: Option<String>,
    pub content_language: Option<String>,
    pub cache_control: Option<String>,
    pub expires: Option<String>,
    /// `x-amz-meta-*` without the prefix, lower-case names, in arrival order.
    pub user_meta: Vec<(String, String)>,
    pub storage_class: Option<String>,
}

/// Stored additional checksum of an object (base64 value, as on the wire).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredChecksum {
    pub algorithm: String,
    pub checksum_type: String,
    pub value: String,
}

/// One version of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRecord {
    pub key: String,
    pub seq: i64,
    pub version_id: String,
    pub size: u64,
    pub etag: String,
    pub last_modified_ms: i64,
    pub data_id: Option<String>,
    /// Segment sizes of a multipart object; `None` = single file.
    pub segments: Option<Vec<u64>>,
    pub meta: ObjectMeta,
    pub checksum: Option<StoredChecksum>,
    /// Base64 checksums of the parts (algorithm and type of `checksum`),
    /// multipart objects only.
    pub part_checksums: Option<Vec<String>>,
}

impl ObjectRecord {
    pub fn is_multipart(&self) -> bool {
        self.segments.is_some()
    }
}

/// Data file(s) no longer referenced after a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataRef {
    pub data_id: String,
    pub multipart: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteCond {
    None,
    /// `If-None-Match: *` - only when the key does not exist.
    IfNoneMatchAny,
    /// `If-Match: "<etag>"` - only when the current ETag equals this (unquoted).
    IfMatch(String),
    /// `If-Match: *` - only when the key exists.
    IfMatchAny,
    /// `If-None-Match: "<etag>"` - unless the current ETag equals this.
    IfNoneMatch(String),
}

#[derive(Debug, Clone)]
pub struct PutResult {
    pub seq: i64,
    pub replaced: Option<DataRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRecord {
    pub upload_id: String,
    pub key: String,
    pub initiated_ms: i64,
    pub meta: ObjectMeta,
    pub checksum_alg: Option<String>,
    pub checksum_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartRecord {
    pub part_number: u32,
    pub size: u64,
    /// Hex MD5 of the part, unquoted.
    pub etag: String,
    /// Base64 checksum in the upload's algorithm.
    pub checksum_value: Option<String>,
    /// Part file name inside the upload directory (`Volume::upload_dir`),
    /// column `tmp_path`. Relative, so the volume may be mounted elsewhere.
    pub file_name: String,
    pub uploaded_ms: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BucketStats {
    pub objects: u64,
    pub bytes: u64,
    pub mpu_bytes: u64,
}

pub struct MetaDb {
    path: PathBuf,
    jobs: Mutex<Option<mpsc::Sender<Job>>>,
    readers: Mutex<Vec<Connection>>,
    writer_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl std::fmt::Debug for MetaDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetaDb").field("path", &self.path).finish()
    }
}

fn configure(conn: &Connection, strict: bool) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", if strict { "FULL" } else { "NORMAL" })?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    conn.pragma_update(None, "cache_size", -32768)?; // 32 MiB
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(())
}

impl MetaDb {
    /// Opens (creating and migrating if needed) a bucket database.
    pub fn open(path: &Path, strict: bool) -> Result<Arc<Self>> {
        let mut conn = Connection::open(path)?;
        configure(&conn, strict)?;
        schema::migrate(&mut conn)?;
        // A complete interrupted by a crash: its part files are untouched
        // (segments are hard links), so the upload simply becomes usable again.
        let stuck = conn.execute("UPDATE uploads SET state = 0 WHERE state = 1", [])?;
        if stuck > 0 {
            tracing::warn!(path = %path.display(), stuck, "s3: reset interrupted multipart completes");
        }
        let (tx, rx) = mpsc::channel::<Job>();
        let name = format!(
            "tfs3-meta-{}",
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("db")
                .chars()
                .take(8)
                .collect::<String>()
        );
        let handle = std::thread::Builder::new()
            .name(name)
            .spawn(move || writer::run(conn, rx))
            .map_err(Error::Io)?;
        Ok(Arc::new(Self {
            path: path.to_path_buf(),
            jobs: Mutex::new(Some(tx)),
            readers: Mutex::new(Vec::new()),
            writer_thread: Mutex::new(Some(handle)),
        }))
    }

    /// Opens the database of a registered bucket; a missing file means the
    /// bucket is gone (never re-created here).
    pub fn open_existing(path: &Path, strict: bool) -> Result<Arc<Self>> {
        if !path.is_file() {
            return Err(Error::NoSuchBucket);
        }
        Self::open(path, strict)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops the writer after the queued operations and waits for it.
    pub fn close(&self) {
        self.jobs.lock().take();
        if let Some(h) = self.writer_thread.lock().take() {
            let _ = h.join();
        }
        self.readers.lock().clear();
    }

    async fn submit(&self, op: Op) -> Result<OpResult> {
        let (tx, rx) = oneshot::channel();
        {
            let g = self.jobs.lock();
            let s = g
                .as_ref()
                .ok_or_else(|| Error::Internal("bucket database closed".into()))?;
            s.send(Job { op, reply: tx })
                .map_err(|_| Error::Internal("bucket database writer stopped".into()))?;
        }
        rx.await
            .map_err(|_| Error::Internal("bucket database writer stopped".into()))?
    }

    pub async fn put(&self, rec: ObjectRecord, cond: WriteCond) -> Result<PutResult> {
        match self.submit(Op::Put { rec, cond }).await? {
            OpResult::Put(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    pub async fn delete(&self, key: String) -> Result<Option<DataRef>> {
        match self.submit(Op::Delete { key }).await? {
            OpResult::Removed(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    pub async fn create_upload(&self, up: UploadRecord) -> Result<()> {
        self.submit(Op::CreateUpload(up)).await.map(|_| ())
    }

    /// Records a part; returns the file of the part it replaced.
    /// Records a part; returns the file name of the part it replaced.
    pub async fn put_part(&self, upload_id: String, part: PartRecord) -> Result<Option<String>> {
        match self.submit(Op::PutPart { upload_id, part }).await? {
            OpResult::Path(p) => Ok(p),
            _ => unreachable!(),
        }
    }

    /// Marks the upload as completing and returns it with all its parts.
    pub async fn begin_complete(
        &self,
        upload_id: String,
        key: String,
    ) -> Result<(UploadRecord, Vec<PartRecord>)> {
        match self.submit(Op::BeginComplete { upload_id, key }).await? {
            OpResult::Upload(u, p) => Ok((u, p)),
            _ => unreachable!(),
        }
    }

    pub async fn finish_complete(
        &self,
        upload_id: String,
        rec: ObjectRecord,
        cond: WriteCond,
    ) -> Result<PutResult> {
        match self
            .submit(Op::FinishComplete {
                upload_id,
                rec,
                cond,
            })
            .await?
        {
            OpResult::Put(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    pub async fn close_if_empty(&self) -> Result<()> {
        self.submit(Op::CloseIfEmpty).await.map(|_| ())
    }

    pub async fn reopen(&self) -> Result<()> {
        self.submit(Op::Reopen).await.map(|_| ())
    }

    pub async fn cancel_complete(&self, upload_id: String) -> Result<()> {
        self.submit(Op::CancelComplete { upload_id })
            .await
            .map(|_| ())
    }

    pub async fn abort_upload(&self, upload_id: String) -> Result<Vec<PartRecord>> {
        match self.submit(Op::Abort { upload_id }).await? {
            OpResult::Parts(p) => Ok(p),
            _ => unreachable!(),
        }
    }

    /// Runs `f` on a pooled read-only connection in the blocking pool.
    pub async fn read<T, F>(self: &Arc<Self>, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.read_blocking(f))
            .await
            .map_err(|e| Error::Internal(format!("reader task: {e}")))?
    }

    pub fn read_blocking<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = match self.readers.lock().pop() {
            Some(c) => c,
            None => {
                let c = Connection::open_with_flags(
                    &self.path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                c.pragma_update(None, "busy_timeout", 5000)?;
                c.pragma_update(None, "cache_size", -16384)?;
                c
            }
        };
        let r = f(&conn);
        let mut pool = self.readers.lock();
        if pool.len() < MAX_READERS {
            pool.push(conn);
        }
        r
    }

    pub async fn get(self: &Arc<Self>, key: String) -> Result<Option<ObjectRecord>> {
        self.read(move |c| get_current(c, &key)).await
    }

    pub async fn stats(self: &Arc<Self>) -> Result<BucketStats> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT objects, bytes, mpu_bytes FROM stats WHERE id = 1",
                [],
                |r| {
                    Ok(BucketStats {
                        objects: r.get::<_, i64>(0)? as u64,
                        bytes: r.get::<_, i64>(1)? as u64,
                        mpu_bytes: r.get::<_, i64>(2)? as u64,
                    })
                },
            )?)
        })
        .await
    }

    pub async fn get_upload(
        self: &Arc<Self>,
        upload_id: String,
    ) -> Result<Option<(UploadRecord, i64)>> {
        self.read(move |c| {
            c.query_row(
                "SELECT upload_id, key, initiated_ms, meta, checksum_alg, checksum_type, state FROM uploads WHERE upload_id = ?1",
                [&upload_id],
                |r| Ok((upload_from_row(r)?, r.get::<_, i64>(6)?)),
            )
            .optional()
            .map_err(Error::from)
        })
        .await
    }
}

impl Drop for MetaDb {
    fn drop(&mut self) {
        self.jobs.lock().take();
    }
}

pub(crate) const VERSION_COLS: &str =
    "key, seq, version_id, size, etag, last_modified_ms, data_id, segments, \
    content_type, content_encoding, content_disposition, content_language, cache_control, expires, \
    user_meta, storage_class, checksum_alg, checksum_type, checksum_value, part_checksums";

pub(crate) fn get_current(c: &Connection, key: &str) -> Result<Option<ObjectRecord>> {
    let sql = format!(
        "SELECT {VERSION_COLS} FROM versions WHERE key = ?1 AND seq = (SELECT seq FROM current WHERE key = ?1)"
    );
    c.query_row(&sql, [key], record_from_row)
        .optional()
        .map_err(Error::from)
}

pub(crate) fn record_from_row(r: &Row<'_>) -> rusqlite::Result<ObjectRecord> {
    let segments: Option<Vec<u8>> = r.get(7)?;
    let user_meta: Option<Vec<u8>> = r.get(14)?;
    let alg: Option<String> = r.get(16)?;
    let ty: Option<String> = r.get(17)?;
    let val: Option<String> = r.get(18)?;
    let part_checksums: Option<Vec<u8>> = r.get(19)?;
    Ok(ObjectRecord {
        key: r.get(0)?,
        seq: r.get(1)?,
        version_id: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        etag: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        last_modified_ms: r.get(5)?,
        data_id: r.get(6)?,
        segments: segments.and_then(|b| cbor_de(&b)),
        meta: ObjectMeta {
            content_type: r.get(8)?,
            content_encoding: r.get(9)?,
            content_disposition: r.get(10)?,
            content_language: r.get(11)?,
            cache_control: r.get(12)?,
            expires: r.get(13)?,
            user_meta: user_meta.and_then(|b| cbor_de(&b)).unwrap_or_default(),
            storage_class: r.get(15)?,
        },
        checksum: match (alg, ty, val) {
            (Some(algorithm), Some(checksum_type), Some(value)) => Some(StoredChecksum {
                algorithm,
                checksum_type,
                value,
            }),
            _ => None,
        },
        part_checksums: part_checksums.and_then(|b| cbor_de(&b)),
    })
}

pub(crate) fn upload_from_row(r: &Row<'_>) -> rusqlite::Result<UploadRecord> {
    let meta: Option<Vec<u8>> = r.get(3)?;
    Ok(UploadRecord {
        upload_id: r.get(0)?,
        key: r.get(1)?,
        initiated_ms: r.get(2)?,
        meta: meta.and_then(|b| cbor_de(&b)).unwrap_or_default(),
        checksum_alg: r.get(4)?,
        checksum_type: r.get(5)?,
    })
}

pub(crate) fn part_from_row(r: &Row<'_>) -> rusqlite::Result<PartRecord> {
    Ok(PartRecord {
        part_number: r.get::<_, i64>(0)? as u32,
        size: r.get::<_, i64>(1)? as u64,
        etag: r.get(2)?,
        checksum_value: r.get(3)?,
        file_name: r.get(4)?,
        uploaded_ms: r.get(5)?,
    })
}

pub(crate) fn cbor_ser<T: Serialize>(v: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::ser::into_writer(v, &mut out).expect("CBOR serialization into Vec");
    out
}

pub(crate) fn cbor_de<T: for<'de> Deserialize<'de>>(b: &[u8]) -> Option<T> {
    ciborium::de::from_reader(b).ok()
}
