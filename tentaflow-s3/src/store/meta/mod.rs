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

use super::cors::CorsConfig;
use super::events::{EventsConfig, ObjectEvent, Origin};
use super::fields::{Described, Field};
use super::keeping::{Keeping, Leaving, Left, Moving, Progress};
use super::kind::{Class, Doubt, Kind, Packing, UNRECOGNISED};
use super::lifecycle::LifecycleConfig;
use super::lock::{
    lock_from_columns, BucketConfig, DefaultRetention, LockRequest, Retention, Tags, Versioning,
};
use super::naming::NameRules;
use super::quota::Usage;
use super::security::{BucketEncryption, PublicAccessBlock};
use super::sse::{SseMode, SseRecord};
use super::transfer::{Transfer, TransferRules};
use crate::error::{Error, Result};
use crate::platform::{AuditEvent, BucketRecord};
use crate::policy::{Kind as PolicyKind, StoredPolicy};
use writer::{Job, Op, OpResult};

pub use writer::{ConfigChange, ConfigCond, LifecycleTarget, Rewrap};

const MAX_READERS: usize = 8;

/// The engine's write gate: every metadata write holds it shared for its
/// round trip through the writer; `Engine::quiesce` takes it exclusively, so
/// while it is held no bucket database has a transaction open.
pub type WriteGate = Arc<tokio::sync::RwLock<()>>;

/// How long a write waits for a quiesce to end before it gives up (plan §6.8).
const GATE_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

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
    pub is_latest: bool,
    pub is_delete_marker: bool,
    pub retention: Option<Retention>,
    pub legal_hold: bool,
    pub tags: Tags,
    /// Encryption of the data (plan §7.6); `None` = stored in plain.
    pub sse: Option<SseRecord>,
    /// What the file is; `None` = nobody has looked yet.
    pub class: Option<Class>,
    /// SHA-256 of the content (hex), when it was computed.
    pub sha256: Option<String>,
}

impl ObjectRecord {
    pub fn is_multipart(&self) -> bool {
        self.segments.is_some()
    }
}

/// What a file already stored turned out to be.
#[derive(Debug, Clone)]
pub struct Classified {
    pub key: String,
    pub seq: i64,
    pub class: Class,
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

/// Which version a request means, as whoever decided about it saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expects {
    /// The version with this id and ETag; what is `None` is not compared.
    File {
        version_id: Option<String>,
        etag: Option<String>,
    },
    /// The write with this sequence number: a `null` version is replaced by
    /// another under the same id.
    Write(i64),
}

/// One deletion: of the current object (a delete marker under versioning)
/// or, with a version id, of that version for good.
#[derive(Debug, Clone, Default)]
pub struct Deletion {
    pub key: String,
    pub version_id: Option<String>,
    /// Also under GOVERNANCE retention; the caller checked
    /// `s3:BypassGovernanceRetention`.
    pub bypass: bool,
    /// Refused with `PreconditionFailed` when it would delete another one.
    pub expects: Option<Expects>,
}

/// Versions of one file, by their sequence numbers.
#[derive(Debug, Clone)]
pub struct VersionSet {
    pub key: String,
    pub seqs: Vec<i64>,
    /// The file has no others.
    pub all: bool,
}

#[derive(Debug, Clone)]
pub struct PutResult {
    pub seq: i64,
    /// Version id given to the new version (`null` without versioning).
    pub version_id: String,
    /// Versioning state the write was made under.
    pub versioning: Versioning,
    /// Data of the `null` version the write replaced.
    pub replaced: Option<DataRef>,
}

/// What a delete did.
#[derive(Debug, Clone, Default)]
pub struct DeleteResult {
    /// The version removed, or the delete marker created (`None` in a bucket
    /// that never had versioning).
    pub version_id: Option<String>,
    /// The removed version was a delete marker, or a marker was created.
    pub delete_marker: bool,
    pub removed: Option<DataRef>,
    /// An active GOVERNANCE retention was bypassed.
    pub bypassed: bool,
    /// Size of the version removed.
    pub bytes: u64,
}

/// What a retention change did.
#[derive(Debug, Clone)]
pub struct RetentionChange {
    pub version_id: String,
    pub old: Option<Retention>,
    pub new: Option<Retention>,
    pub bypassed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRecord {
    pub upload_id: String,
    pub key: String,
    pub initiated_ms: i64,
    pub meta: ObjectMeta,
    pub checksum_alg: Option<String>,
    pub checksum_type: Option<String>,
    /// Object Lock asked for by CreateMultipartUpload, applied at Complete.
    pub lock: LockRequest,
    /// `x-amz-tagging` of CreateMultipartUpload.
    pub tags: Tags,
    /// Encryption chosen at CreateMultipartUpload; every part is sealed with
    /// its data key (column `uploads.sse`, CBOR).
    pub sse: Option<SseRecord>,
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
    /// The sender gave a checksum of it, which it has.
    pub claimed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BucketStats {
    pub objects: u64,
    pub bytes: u64,
    pub mpu_bytes: u64,
    /// Every version and delete marker.
    pub versions: u64,
    pub version_bytes: u64,
}

pub struct MetaDb {
    path: PathBuf,
    gate: WriteGate,
    /// Seals the audit entries this database queues (audit S3-6-3 N25).
    audit_key: AuditKey,
    usage: Arc<Usage>,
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

/// A bucket database is a regular file; a missing one means the bucket is
/// gone.
fn regular_file(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(()),
        Ok(_) => Err(Error::Internal(format!(
            "{} is not a regular file; the bucket database is not opened",
            path.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::NoSuchBucket),
        Err(e) => Err(e.into()),
    }
}

/// Refuses a database whose schema holds anything this engine never
/// creates: a trigger, a view, a virtual table (audit S3-6-5 N38). A
/// trigger runs on the engine's own writes and could put back what an
/// adoption removes; a view or virtual table answers for a table with
/// whatever it was made to answer. Reads only.
fn check_plain_schema(c: &Connection, path: &Path) -> Result<()> {
    let mut st = c.prepare("SELECT name, sql FROM sqlite_master")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        // No text: an index SQLite made for a constraint.
        let Some(sql) = r.get::<_, Option<String>>(1)? else {
            continue;
        };
        if !creates_table_or_index(&sql) {
            let name: String = r.get(0)?;
            return Err(Error::AccessDenied(format!(
                "{} holds a schema object this engine never creates ({name}: a trigger, \
                 view or virtual table); the database is not opened for writing",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Whether the `CREATE` statement `sql` makes a plain table or an index,
/// read as SQLite's tokenizer reads it (white space and comments between
/// the words). The statement text, not the `type` column, decides what
/// SQLite builds when it loads a schema, and a file from elsewhere may hold
/// any text there; anything not understood here counts as something else.
fn creates_table_or_index(sql: &str) -> bool {
    let mut words: Vec<String> = Vec::new();
    let mut rest = sql;
    while words.len() < 3 {
        rest = rest.trim_start_matches([' ', '\t', '\n', '\x0c', '\r']);
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |(_, r)| r);
        } else {
            let end = rest
                .find(|c: char| {
                    !(c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii())
                })
                .unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            words.push(rest[..end].to_ascii_uppercase());
            rest = &rest[end..];
        }
    }
    let mut w = words.iter().map(String::as_str);
    if w.next() != Some("CREATE") {
        return false;
    }
    let mut next = w.next();
    if matches!(next, Some("TEMP" | "TEMPORARY")) {
        next = w.next();
    }
    matches!(next, Some("TABLE" | "INDEX" | "UNIQUE"))
}

/// What a bucket database holds, read without opening it for writing: a
/// bucket found on the volume without its registration (owner decision
/// P12) is reported with this, and refused for removal while any version
/// is locked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbSummary {
    /// The registration the database recorded (schema v6 and later).
    pub record: Option<BucketRecord>,
    pub schema: i64,
    /// Versions that are not delete markers.
    pub versions: u64,
    /// Versions under legal hold or a retention not yet expired.
    pub locked: u64,
    /// Versions whose lock columns do not form a valid lock (read with the
    /// decoder every removal uses): their locks are unknown, so the bucket
    /// is not removed by hand (review S3-6-3 W14).
    pub unreadable_locks: u64,
    /// Rows naming a data file, upload or part file this engine would not
    /// write (a path outside the volume, audit S3-6-3 N21): such a database
    /// is neither registered nor removed by hand.
    pub invalid_paths: u64,
    pub uploads: u64,
    /// Audit entries in the database's outbox, written wherever the volume
    /// was before (untrusted, audit S3-6-3 N25).
    pub audit_pending: u64,
    /// The bucket policy the database holds, if any: its SHA-256 (hex) and
    /// length, shown before an adoption (audit S3-6-3 N30).
    pub policy: Option<(String, usize)>,
    /// The bucket's Public Access Block as stored (JSON), if any.
    pub public_access_block: Option<String>,
}

/// Reads a bucket database read-only (no migration, no writer).
pub fn summarize(path: &Path, now_ms: i64) -> Result<DbSummary> {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    let schema = schema::user_version(&c)?;
    if schema > schema::head() {
        return Err(Error::Internal(format!(
            "bucket database schema v{schema} is newer than this build"
        )));
    }
    let has_table = |name: &str| -> Result<bool> {
        Ok(c.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            [name],
            |r| r.get(0),
        )?)
    };
    let record = if has_table("identity")? {
        c.query_row("SELECT record FROM identity WHERE id = 1", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|j| serde_json::from_str::<BucketRecord>(&j).ok())
    } else {
        None
    };
    let mut sum = DbSummary {
        record,
        schema,
        ..Default::default()
    };
    {
        let mut st = c.prepare(
            "SELECT is_delete_marker, data_id, lock_mode, lock_until_ms, legal_hold FROM versions",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if r.get::<_, i64>(0)? == 0 {
                sum.versions += 1;
            }
            if let Some(id) = r.get::<_, Option<String>>(1)? {
                if !super::volume::is_data_id(&id) {
                    sum.invalid_paths += 1;
                }
            }
            match lock_from_columns(r.get(2)?, r.get(3)?, r.get(4)?) {
                Ok((retention, hold)) => {
                    if hold || retention.is_some_and(|ret| ret.until_ms > now_ms) {
                        sum.locked += 1;
                    }
                }
                Err(_) => sum.unreadable_locks += 1,
            }
        }
    }
    {
        let mut st = c.prepare("SELECT upload_id FROM uploads")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            sum.uploads += 1;
            if !super::volume::is_upload_id(&r.get::<_, String>(0)?) {
                sum.invalid_paths += 1;
            }
        }
        let mut st = c.prepare("SELECT tmp_path FROM parts")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            if super::volume::part_file_name(&r.get::<_, String>(0)?).is_none() {
                sum.invalid_paths += 1;
            }
        }
    }
    if has_table("audit_outbox")? {
        sum.audit_pending = c
            .query_row("SELECT count(*) FROM audit_outbox", [], |r| {
                r.get::<_, i64>(0)
            })?
            .max(0) as u64;
    }
    if has_table("bucket_config")? {
        let cols: Vec<String> = c
            .prepare("SELECT name FROM pragma_table_info('bucket_config')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if cols.iter().any(|n| n == "policy") {
            let policy: Option<String> = c
                .query_row("SELECT policy FROM bucket_config WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .optional()?
                .flatten();
            sum.policy = policy.map(|p| {
                use sha2::Digest;
                (hex::encode(sha2::Sha256::digest(p.as_bytes())), p.len())
            });
        }
        if cols.iter().any(|n| n == "public_access_block") {
            sum.public_access_block = c
                .query_row(
                    "SELECT public_access_block FROM bucket_config WHERE id = 1",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten();
        }
    }
    Ok(sum)
}

/// The key sealing a database's queued audit entries: an entry whose seal
/// does not check was not queued by this instance on this node (a copy, a
/// row written onto the volume) and is delivered as untrusted (audit
/// S3-6-3 N25). Each bucket has its own, so an entry of one bucket moved
/// into the database of another does not check there (audit S3-6-5 N39).
#[derive(Clone, Copy)]
pub struct AuditKey([u8; 32]);

impl AuditKey {
    /// Derived from the node's secret, so the secret itself never seals
    /// anything.
    pub fn derive(node_secret: &[u8; 32], bucket_id: &str) -> Self {
        let mut what = b"tentaflow-s3 audit outbox v2\0".to_vec();
        what.extend_from_slice(bucket_id.as_bytes());
        Self(writer::mac(node_secret, &what))
    }
}

/// An audit entry waiting in a database's outbox.
#[derive(Debug, Clone)]
pub struct PendingAudit {
    pub seq: i64,
    pub event: AuditEvent,
    /// Its seal, when it checks with this database's key.
    pub seal: Option<String>,
}

impl MetaDb {
    /// Opens (creating and migrating if needed) a bucket database.
    pub fn open(path: &Path, strict: bool, gate: WriteGate, key: AuditKey) -> Result<Arc<Self>> {
        Self::open_with(path, strict, gate, true, key, false)
    }

    /// `may_write = false` (the engine is quiesced) opens only a database
    /// that needs no migration and no reset of interrupted completes, and
    /// answers `WritesPaused` otherwise. `plain_schema`: the database comes
    /// from outside this node, and is refused before anything is written
    /// to it unless its schema is made of plain tables and indexes
    /// ([`check_plain_schema`]).
    fn open_with(
        path: &Path,
        strict: bool,
        gate: WriteGate,
        may_write: bool,
        audit_key: AuditKey,
        plain_schema: bool,
    ) -> Result<Arc<Self>> {
        // A symbolic link in `meta/` (a volume copied in from elsewhere) is
        // never followed to another SQLite file (audit S3-6-3 N21).
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        if plain_schema {
            check_plain_schema(&conn, path)?;
        }
        configure(&conn, strict)?;
        if !may_write {
            let current = schema::user_version(&conn)? == schema::head();
            if !current
                || conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM uploads WHERE state = 1)",
                    [],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(Error::WritesPaused);
            }
        }
        schema::migrate(&mut conn)?;
        let usage = Arc::new(Usage::default());
        let (bytes, objects) = writer::read_usage(&conn)?;
        usage.set(bytes, objects);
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
        let u = usage.clone();
        let handle = std::thread::Builder::new()
            .name(name)
            .spawn(move || writer::run(conn, rx, u, audit_key.0))
            .map_err(Error::Io)?;
        Ok(Arc::new(Self {
            path: path.to_path_buf(),
            gate,
            audit_key,
            usage,
            jobs: Mutex::new(Some(tx)),
            readers: Mutex::new(Vec::new()),
            writer_thread: Mutex::new(Some(handle)),
        }))
    }

    /// Opens the database of a registered bucket; a missing file means the
    /// bucket is gone (never re-created here).
    pub fn open_existing(
        path: &Path,
        strict: bool,
        gate: WriteGate,
        may_write: bool,
        audit_key: AuditKey,
    ) -> Result<Arc<Self>> {
        regular_file(path)?;
        Self::open_with(path, strict, gate, may_write, audit_key, false)
    }

    /// Opens for writing the database of a bucket found on the volume
    /// without its registration (an adoption): a file that came from
    /// outside this node. A trigger in it could keep a value the adoption
    /// removes (a bucket policy naming a key, audit S3-6-5 N38), so a schema
    /// holding anything but plain tables and indexes is refused before the
    /// first write.
    pub fn open_orphan(
        path: &Path,
        strict: bool,
        gate: WriteGate,
        audit_key: AuditKey,
    ) -> Result<Arc<Self>> {
        regular_file(path)?;
        Self::open_with(path, strict, gate, true, audit_key, true)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Committed usage, current after every commit (quota checks).
    pub fn usage(&self) -> Arc<Usage> {
        self.usage.clone()
    }

    /// Stops the writer after the queued operations and waits for it.
    pub fn close(&self) {
        self.jobs.lock().take();
        if let Some(h) = self.writer_thread.lock().take() {
            let _ = h.join();
        }
        self.readers.lock().clear();
    }

    /// Sends a write through the gate: while the engine is quiesced it waits
    /// (up to `GATE_WAIT`) instead of opening a transaction.
    async fn submit(&self, op: Op) -> Result<OpResult> {
        let _permit = tokio::time::timeout(GATE_WAIT, self.gate.read())
            .await
            .map_err(|_| Error::WritesPaused)?;
        self.submit_ungated(op).await
    }

    async fn submit_ungated(&self, op: Op) -> Result<OpResult> {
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

    /// Commits a new version; the bucket's versioning state decides its id
    /// and whether the `null` version is replaced (subject to its lock).
    pub async fn put(
        &self,
        rec: ObjectRecord,
        cond: WriteCond,
        lock: LockRequest,
        origin: Origin,
    ) -> Result<PutResult> {
        match self
            .submit(Op::Put {
                rec,
                cond,
                lock,
                origin,
            })
            .await?
        {
            OpResult::Put(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    /// Deletes the object or the version if its lock allows.
    pub async fn delete(&self, item: Deletion, origin: Origin) -> Result<DeleteResult> {
        match self.submit(Op::Delete { item, origin }).await? {
            OpResult::Deleted(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    /// [`Self::delete`] for each of `items`, in one transaction, and only
    /// while the file still has `versions`.
    pub async fn delete_many(
        &self,
        items: Vec<Deletion>,
        versions: VersionSet,
        origin: Origin,
    ) -> Result<Vec<Result<DeleteResult>>> {
        let op = Op::DeleteMany {
            items,
            versions,
            origin,
        };
        match self.submit(op).await? {
            OpResult::DeletedMany(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    /// Replaces wrapped data keys after a KEK rotation; returns the number of
    /// rows changed (rows no longer naming the old KEK are skipped).
    pub async fn rewrap(&self, items: Vec<Rewrap>) -> Result<u64> {
        match self.submit(Op::Rewrap(items)).await? {
            OpResult::Count(n) => Ok(n),
            _ => unreachable!(),
        }
    }

    pub async fn set_config(
        &self,
        change: ConfigChange,
        cond: Option<ConfigCond>,
    ) -> Result<BucketConfig> {
        self.set_config_audited(change, cond, None).await
    }

    /// A settings change with its main audit entry in the same transaction.
    pub async fn set_config_audited(
        &self,
        change: ConfigChange,
        cond: Option<ConfigCond>,
        audit: Option<AuditEvent>,
    ) -> Result<BucketConfig> {
        let op = Op::SetConfig {
            change,
            audit,
            cond,
        };
        match self.submit(op).await? {
            OpResult::Config(c) => Ok(c),
            _ => unreachable!(),
        }
    }

    /// Changes the retention; `audit` (completed by the writer with the
    /// version and both retentions) commits with the change.
    pub async fn set_retention(
        &self,
        key: String,
        version_id: Option<String>,
        retention: Option<Retention>,
        bypass_governance: bool,
        audit: Option<AuditEvent>,
    ) -> Result<RetentionChange> {
        match self
            .submit(Op::SetRetention {
                key,
                version_id,
                retention,
                bypass_governance,
                audit,
            })
            .await?
        {
            OpResult::Retention(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    /// Sets or clears the legal hold; returns the version id. `audit`
    /// (completed by the writer with the version and the previous state)
    /// commits with the change.
    pub async fn set_legal_hold(
        &self,
        key: String,
        version_id: Option<String>,
        on: bool,
        audit: Option<AuditEvent>,
    ) -> Result<String> {
        match self
            .submit(Op::SetLegalHold {
                key,
                version_id,
                on,
                audit,
            })
            .await?
        {
            OpResult::Version(v) => Ok(v),
            _ => unreachable!(),
        }
    }

    /// Records the bucket's registration in its database (P12).
    pub async fn set_identity(&self, record: &BucketRecord) -> Result<()> {
        let json = serde_json::to_string(record).map_err(|e| Error::Internal(e.to_string()))?;
        self.submit(Op::SetIdentity(json)).await.map(|_| ())
    }

    /// Audit entries waiting for delivery, oldest first. An entry that no
    /// longer decodes is returned as an error entry so that it is
    /// reported, not dropped; one whose seal does not check is marked.
    pub async fn pending_audit(self: &Arc<Self>, limit: usize) -> Result<Vec<PendingAudit>> {
        let key = self.audit_key.0;
        self.read(move |c| {
            let mut st =
                c.prepare("SELECT seq, time_ms, event FROM audit_outbox ORDER BY seq LIMIT ?1")?;
            let rows = st.query_map([limit as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (seq, time_ms, stored) = row?;
                let (json, seal) = writer::unseal(&key, seq, time_ms, &stored);
                let event =
                    serde_json::from_str::<AuditEvent>(&json).unwrap_or_else(|e| AuditEvent {
                        action: "s3.audit.undecodable".into(),
                        principal: None,
                        bucket: String::new(),
                        key: None,
                        version_id: None,
                        details: serde_json::json!({ "error": e.to_string(), "entry": json }),
                    });
                out.push(PendingAudit { seq, event, seal });
            }
            Ok(out)
        })
        .await
    }

    pub async fn ack_audit(&self, seq: i64) -> Result<()> {
        self.submit(Op::AckAudit(seq)).await.map(|_| ())
    }

    /// Replaces the tags of a version (empty removes them); returns its id.
    pub async fn set_tags(
        &self,
        key: String,
        version_id: Option<String>,
        tags: Tags,
        expects: Option<Expects>,
    ) -> Result<String> {
        match self
            .submit(Op::SetTags {
                key,
                version_id,
                tags,
                expects,
            })
            .await?
        {
            OpResult::Version(v) => Ok(v),
            _ => unreachable!(),
        }
    }

    /// Changes the description of a version, one its lock keeps as well: the
    /// content stays, and the history keeps what was there. Returns the
    /// version id.
    pub async fn describe(
        &self,
        key: String,
        version_id: Option<String>,
        set: Vec<(String, Option<String>)>,
        actor: Option<String>,
        expects: Option<Expects>,
    ) -> Result<String> {
        match self
            .submit(Op::Describe {
                key,
                version_id,
                set,
                actor,
                expects,
            })
            .await?
        {
            OpResult::Version(v) => Ok(v),
            _ => unreachable!(),
        }
    }

    /// How the description of a file changed, the newest first.
    pub async fn described(self: &Arc<Self>, key: String, limit: usize) -> Result<Vec<Described>> {
        self.read(move |c| {
            let mut st = c.prepare_cached(
                "SELECT time_ms, actor, version_id, name, old, old_version, new FROM described \
                 WHERE key = ?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = st.query_map(rusqlite::params![key, limit as i64], |r| {
                Ok(Described {
                    time_ms: r.get(0)?,
                    actor: r.get(1)?,
                    version_id: r.get(2)?,
                    name: r.get(3)?,
                    old: r.get(4)?,
                    old_version: r.get(5)?,
                    new: r.get(6)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// Says what stored files are, each while it still is the same file and
    /// nobody has said so before.
    pub async fn classify(&self, found: Vec<Classified>) -> Result<()> {
        self.submit(Op::Classify(found)).await.map(|_| ())
    }

    /// Writes down a file that was refused; `audit` goes to the outbox with
    /// it.
    pub async fn note_transfer(&self, line: Transfer, audit: Option<AuditEvent>) -> Result<()> {
        self.submit(Op::NoteTransfer(line, audit)).await.map(|_| ())
    }

    /// Drops the lines of the transfer journal older than `before_ms`.
    pub async fn forget_transfers(&self, before_ms: i64) -> Result<()> {
        self.submit(Op::ForgetTransfers(before_ms))
            .await
            .map(|_| ())
    }

    /// Whether the files of unknown SHA-256 are read that are older than the
    /// bucket counting them.
    pub async fn sum_everything(&self, on: bool) -> Result<()> {
        self.submit(Op::SumEverything(on)).await.map(|_| ())
    }

    /// Every file up to `seq` was read: the asked for work ends, unless there
    /// is more behind it by now.
    pub async fn sums_done(&self, seq: i64) -> Result<()> {
        self.submit(Op::SumsDone(seq)).await.map(|_| ())
    }

    pub async fn summed(&self, key: String, seq: i64, sha256: String) -> Result<()> {
        self.submit(Op::Summed { key, seq, sha256 })
            .await
            .map(|_| ())
    }

    pub(crate) async fn moved(&self, key: String, seq: i64, moving: Moving) -> Result<()> {
        self.submit(Op::Moved { key, seq, moving })
            .await
            .map(|_| ())
    }

    pub(crate) async fn keeping_ran(&self, progress: Progress) -> Result<()> {
        self.submit(Op::KeepingRan(progress)).await.map(|_| ())
    }

    /// Takes away files whose time is over at `at` and queues the audit entry
    /// about them, all in one transaction. Each is looked at once more in it.
    /// `None`: `keeping` is not what the bucket says any more.
    pub(crate) async fn leave(
        &self,
        bucket: String,
        keeping: Keeping,
        files: Vec<Leaving>,
        at: i64,
    ) -> Result<Option<Vec<Left>>> {
        let op = Op::Leave {
            bucket,
            keeping,
            files,
            at,
        };
        match self.submit(op).await? {
            OpResult::Left(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    pub async fn follow(&self, token: String) -> Result<()> {
        self.submit(Op::Follow(token)).await.map(|_| ())
    }

    pub async fn take_changes(&self, upto: i64, was: String, now: String) -> Result<()> {
        self.submit(Op::TakeChanges { upto, was, now })
            .await
            .map(|_| ())
    }

    pub async fn create_upload(&self, up: UploadRecord) -> Result<()> {
        self.submit(Op::CreateUpload(up)).await.map(|_| ())
    }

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
        lock: LockRequest,
        origin: Origin,
    ) -> Result<PutResult> {
        match self
            .submit(Op::FinishComplete {
                upload_id,
                rec,
                cond,
                lock,
                origin,
            })
            .await?
        {
            OpResult::Put(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    /// Ungated: the caller (`Engine::delete_bucket`) already holds a write
    /// permit, and a second read of the fair gate behind a waiting quiesce
    /// would deadlock.
    pub async fn close_if_empty(&self) -> Result<()> {
        self.submit_ungated(Op::CloseIfEmpty).await.map(|_| ())
    }

    /// Ungated for the same reason as `close_if_empty`.
    pub async fn reopen(&self) -> Result<()> {
        self.submit_ungated(Op::Reopen).await.map(|_| ())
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

    /// One lifecycle removal, done only if the version is still in the
    /// state it was selected in; `None` = it no longer is (skipped).
    pub async fn lifecycle_remove(&self, target: LifecycleTarget) -> Result<Option<DeleteResult>> {
        match self.submit(Op::Lifecycle(target)).await? {
            OpResult::Lifecycle(r) => Ok(r),
            _ => unreachable!(),
        }
    }

    /// Drops the outbox rows up to `seq` (delivered).
    pub async fn ack_events(&self, seq: i64) -> Result<()> {
        self.submit(Op::AckEvents(seq)).await.map(|_| ())
    }

    /// `wal_checkpoint(TRUNCATE)`. Not gated: the quiesce that holds the
    /// gate asks for it.
    pub async fn checkpoint(&self) -> Result<()> {
        self.submit_ungated(Op::Checkpoint).await.map(|_| ())
    }

    /// The oldest undelivered events, at most `limit`.
    pub async fn pending_events(self: &Arc<Self>, limit: usize) -> Result<Vec<ObjectEvent>> {
        self.read(move |c| {
            let mut st = c.prepare_cached(
                "SELECT seq, time_ms, kind, key, version_id, size, etag, actor FROM events \
                 ORDER BY seq LIMIT ?1",
            )?;
            let rows = st.query_map([limit as i64], |r| {
                Ok(ObjectEvent {
                    seq: r.get(0)?,
                    time_ms: r.get(1)?,
                    kind: r.get(2)?,
                    key: r.get(3)?,
                    version_id: r.get(4)?,
                    size: r.get::<_, i64>(5)? as u64,
                    etag: r.get(6)?,
                    actor: r.get(7)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn pending_event_count(self: &Arc<Self>) -> Result<u64> {
        self.read(|c| {
            Ok(c.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))? as u64)
        })
        .await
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
                    OpenFlags::SQLITE_OPEN_READ_ONLY
                        | OpenFlags::SQLITE_OPEN_NO_MUTEX
                        | OpenFlags::SQLITE_OPEN_NOFOLLOW,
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

    /// The current object (latest version unless that is a delete marker).
    pub async fn get(self: &Arc<Self>, key: String) -> Result<Option<ObjectRecord>> {
        self.read(move |c| get_current(c, &key)).await
    }

    /// The latest version, a delete marker included.
    pub async fn get_latest(self: &Arc<Self>, key: String) -> Result<Option<ObjectRecord>> {
        self.read(move |c| get_latest(c, &key)).await
    }

    pub async fn get_version(
        self: &Arc<Self>,
        key: String,
        version_id: String,
    ) -> Result<Option<ObjectRecord>> {
        self.read(move |c| get_version(c, &key, &version_id)).await
    }

    pub async fn config(self: &Arc<Self>) -> Result<BucketConfig> {
        self.read(load_config).await
    }

    pub async fn stats(self: &Arc<Self>) -> Result<BucketStats> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT objects, bytes, mpu_bytes, versions, version_bytes FROM stats WHERE id = 1",
                [],
                |r| {
                    Ok(BucketStats {
                        objects: r.get::<_, i64>(0)? as u64,
                        bytes: r.get::<_, i64>(1)? as u64,
                        mpu_bytes: r.get::<_, i64>(2)? as u64,
                        versions: r.get::<_, i64>(3)? as u64,
                        version_bytes: r.get::<_, i64>(4)? as u64,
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
                &format!("SELECT {UPLOAD_COLS}, state FROM uploads WHERE upload_id = ?1"),
                [&upload_id],
                |r| Ok((upload_from_row(r)?, r.get::<_, i64>(9)?)),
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
    user_meta, storage_class, checksum_alg, checksum_type, checksum_value, part_checksums, \
    is_latest, is_delete_marker, lock_mode, lock_until_ms, legal_hold, tags, \
    sse_mode, sse_wrapped_dek, sse_kek_id, sse_c_key_hmac, sse_parts, \
    kind, packing, doubt, sha256";

pub(crate) const UPLOAD_COLS: &str =
    "upload_id, key, initiated_ms, meta, checksum_alg, checksum_type, lock, tags, sse";

pub(crate) fn get_current(c: &Connection, key: &str) -> Result<Option<ObjectRecord>> {
    let sql = format!(
        "SELECT {VERSION_COLS} FROM versions WHERE key = ?1 AND seq = (SELECT seq FROM current WHERE key = ?1)"
    );
    c.query_row(&sql, [key], record_from_row)
        .optional()
        .map_err(Error::from)
}

/// Up to `limit` versions after `after` nobody has looked at.
pub(crate) fn unseen(
    c: &Connection,
    after: &(String, i64),
    limit: usize,
) -> Result<Vec<ObjectRecord>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {VERSION_COLS} FROM versions WHERE kind IS NULL AND is_delete_marker = 0 \
         AND (key, seq) > (?1, ?2) ORDER BY key, seq LIMIT ?3"
    ))?;
    let rows = st.query_map(
        rusqlite::params![after.0, after.1, limit as i64],
        record_from_row,
    )?;
    // A version that does not read keeps no other one from being looked at.
    Ok(rows.filter_map(|r| r.ok()).collect())
}

pub(crate) fn has_unseen(c: &Connection) -> Result<bool> {
    let sql = "SELECT EXISTS(SELECT 1 FROM versions WHERE kind IS NULL AND is_delete_marker = 0)";
    Ok(c.query_row(sql, [], |r| r.get(0))?)
}

pub(crate) fn get_latest(c: &Connection, key: &str) -> Result<Option<ObjectRecord>> {
    let sql =
        format!("SELECT {VERSION_COLS} FROM versions WHERE key = ?1 ORDER BY seq DESC LIMIT 1");
    c.query_row(&sql, [key], record_from_row)
        .optional()
        .map_err(Error::from)
}

pub(crate) fn get_seq(c: &Connection, key: &str, seq: i64) -> Result<Option<ObjectRecord>> {
    let sql = format!("SELECT {VERSION_COLS} FROM versions WHERE key = ?1 AND seq = ?2");
    c.query_row(&sql, rusqlite::params![key, seq], record_from_row)
        .optional()
        .map_err(Error::from)
}

pub(crate) fn get_version(
    c: &Connection,
    key: &str,
    version_id: &str,
) -> Result<Option<ObjectRecord>> {
    let sql = format!("SELECT {VERSION_COLS} FROM versions WHERE key = ?1 AND version_id = ?2");
    c.query_row(&sql, [key, version_id], record_from_row)
        .optional()
        .map_err(Error::from)
}

/// The object `key` names now. A write of an existing key continues it; after
/// a deletion the name is free and the next write begins another object.
pub(crate) fn object_id(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(c.prepare_cached(
        "SELECT COALESCE(v.object_id, v.data_id) FROM current c \
         JOIN versions v ON v.key = c.key AND v.seq = c.seq WHERE c.key = ?1",
    )?
    .query_row([key], |r| r.get(0))
    .optional()?
    .flatten())
}

/// The bucket settings. An unreadable row is an error, so a write that would
/// depend on it (versioning, locks) is refused rather than guessed.
/// Only the bucket's Public Access Block (a policy change checks it without
/// reading a stored policy that may no longer parse).
pub(crate) fn load_public_access_block(c: &Connection) -> Result<Option<PublicAccessBlock>> {
    let pab: Option<String> = c.query_row(
        "SELECT public_access_block FROM bucket_config WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    pab.map(|j| {
        serde_json::from_str::<PublicAccessBlock>(&j).map_err(|_| {
            Error::Internal("bucket configuration unreadable: public_access_block".into())
        })
    })
    .transpose()
}

const UNREADABLE: &str = "bucket configuration unreadable: ";

/// The part of the bucket's settings that does not read, when that is what
/// the error says.
pub fn unreadable_part(e: &Error) -> Option<&str> {
    match e {
        Error::Internal(m) => m.strip_prefix(UNREADABLE),
        _ => None,
    }
}

fn unreadable(what: &str) -> Error {
    tracing::error!("s3: bucket configuration unreadable ({what})");
    Error::Internal(format!("{UNREADABLE}{what}"))
}

/// One name for what a part of the settings says now; another one after any
/// change of it.
pub fn revision<T: Serialize>(part: &Option<T>) -> String {
    use sha2::{Digest, Sha256};
    let text = serde_json::to_vec(part).expect("bucket settings are plain data");
    hex::encode(&Sha256::digest(&text)[..16])
}

/// The bucket's policy alone, whatever the other settings are.
pub(crate) fn load_policy(c: &Connection) -> Result<Option<StoredPolicy>> {
    let (policy, principals) = c.query_row(
        "SELECT policy, policy_principals FROM bucket_config WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    policy_from(policy, principals)
}

/// A stored policy that no longer parses must not turn into "no policy" (its
/// Deny would be lost).
fn policy_from(policy: Option<String>, principals: Option<String>) -> Result<Option<StoredPolicy>> {
    let Some(p) = policy else {
        return Ok(None);
    };
    let bindings = match &principals {
        None => Default::default(),
        Some(j) => serde_json::from_str(j).map_err(|_| unreadable("policy_principals"))?,
    };
    StoredPolicy::bound(&p, PolicyKind::StoredBucket, bindings)
        .map(Some)
        .map_err(|_| unreadable("policy"))
}

pub(crate) fn load_config(c: &Connection) -> Result<BucketConfig> {
    type Row = (
        String,
        i64,
        Option<String>,
        Option<Vec<u8>>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    type Rest = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let (
        (v, lock, default, tags, lifecycle, cors, events),
        (encryption, policy, pab, principals, fields, transfer, naming, keeping),
    ): (Row, Rest) = c.query_row(
        "SELECT versioning, object_lock, default_retention, tags, lifecycle, cors, events, \
         encryption, policy, public_access_block, policy_principals, fields, \
         transfer, naming, keeping FROM bucket_config WHERE id = 1",
        [],
        |r| {
            Ok((
                (
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ),
                (
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                    r.get(14)?,
                ),
            ))
        },
    )?;
    let versioning = Versioning::parse(&v).ok_or_else(|| unreadable("versioning"))?;
    let object_lock = match lock {
        0 => false,
        1 => true,
        _ => return Err(unreadable("object_lock")),
    };
    let default_retention = match default {
        None => None,
        Some(j) => Some(
            serde_json::from_str::<DefaultRetention>(&j)
                .map_err(|_| unreadable("default_retention"))?,
        ),
    };
    let tags = match tags {
        None => None,
        Some(b) => Some(cbor_de::<Tags>(&b).ok_or_else(|| unreadable("tags"))?),
    };
    let lifecycle = lifecycle
        .map(|j| serde_json::from_str::<LifecycleConfig>(&j).map_err(|_| unreadable("lifecycle")))
        .transpose()?;
    let cors = cors
        .map(|j| serde_json::from_str::<CorsConfig>(&j).map_err(|_| unreadable("cors")))
        .transpose()?;
    let events = events
        .map(|j| serde_json::from_str::<EventsConfig>(&j).map_err(|_| unreadable("events")))
        .transpose()?;
    // Security settings fail closed like the rest.
    let encryption = encryption
        .map(|e| BucketEncryption::parse(&e).ok_or_else(|| unreadable("encryption")))
        .transpose()?;
    let policy = policy_from(policy, principals)?;
    let public_access_block = pab
        .map(|j| {
            serde_json::from_str::<PublicAccessBlock>(&j)
                .map_err(|_| unreadable("public_access_block"))
        })
        .transpose()?;
    let fields = fields
        .map(|j| serde_json::from_str::<Vec<Field>>(&j).map_err(|_| unreadable("fields")))
        .transpose()?;
    let transfer = transfer
        .map(|j| serde_json::from_str::<TransferRules>(&j).map_err(|_| unreadable("transfer")))
        .transpose()?;
    let naming = naming
        .map(|j| serde_json::from_str::<NameRules>(&j).map_err(|_| unreadable("naming")))
        .transpose()?;
    let keeping = keeping
        .map(|j| serde_json::from_str::<Keeping>(&j).map_err(|_| unreadable("keeping")))
        .transpose()?;
    Ok(BucketConfig {
        versioning,
        object_lock,
        default_retention,
        tags,
        lifecycle,
        cors,
        events,
        encryption,
        policy,
        public_access_block,
        fields,
        transfer,
        naming,
        keeping,
    })
}

pub(crate) fn record_from_row(r: &Row<'_>) -> rusqlite::Result<ObjectRecord> {
    let segments: Option<Vec<u8>> = r.get(7)?;
    let user_meta: Option<Vec<u8>> = r.get(14)?;
    let alg: Option<String> = r.get(16)?;
    let ty: Option<String> = r.get(17)?;
    let val: Option<String> = r.get(18)?;
    let part_checksums: Option<Vec<u8>> = r.get(19)?;
    // A version whose lock columns do not form a valid lock is not read at
    // all (fail closed, plan §6.5): no path may treat it as unlocked.
    let (retention, legal_hold) =
        lock_from_columns(r.get(22)?, r.get(23)?, r.get(24)?).map_err(|m| {
            tracing::error!("s3: unreadable Object Lock metadata ({m})");
            rusqlite::Error::FromSqlConversionFailure(
                22,
                rusqlite::types::Type::Text,
                format!("unreadable Object Lock metadata: {m}").into(),
            )
        })?;
    // Unreadable tags are an error like unreadable lock metadata: a policy
    // condition on `s3:ExistingObjectTag` must never see "no tags" instead.
    let tags: Tags = match r.get::<_, Option<Vec<u8>>>(25)? {
        None => Tags::default(),
        Some(b) => cbor_de(&b).ok_or_else(|| {
            tracing::error!("s3: unreadable object tags");
            rusqlite::Error::FromSqlConversionFailure(
                25,
                rusqlite::types::Type::Blob,
                "unreadable object tags".into(),
            )
        })?,
    };
    let sse = sse_from_columns(r.get(26)?, r.get(27)?, r.get(28)?, r.get(29)?, r.get(30)?)
        .map_err(|m| {
            tracing::error!("s3: unreadable encryption metadata ({m})");
            rusqlite::Error::FromSqlConversionFailure(
                26,
                rusqlite::types::Type::Text,
                format!("unreadable encryption metadata: {m}").into(),
            )
        })?;
    // A data id names a file under the volume: one this engine would not
    // write (a database copied in from elsewhere) is not read at all
    // (audit S3-6-3 N21).
    let data_id: Option<String> = r.get(6)?;
    if let Some(id) = &data_id {
        if !super::volume::is_data_id(id) {
            tracing::error!("s3: version with an invalid data id {id:?}");
            return Err(rusqlite::Error::FromSqlConversionFailure(
                6,
                rusqlite::types::Type::Text,
                format!("invalid data id {id:?}").into(),
            ));
        }
    }
    Ok(ObjectRecord {
        key: r.get(0)?,
        seq: r.get(1)?,
        version_id: r.get(2)?,
        size: r.get::<_, i64>(3)? as u64,
        etag: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        last_modified_ms: r.get(5)?,
        data_id,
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
        is_latest: r.get::<_, i64>(20)? != 0,
        is_delete_marker: r.get::<_, i64>(21)? != 0,
        retention,
        legal_hold,
        tags,
        sse,
        class: class_from_columns(r.get(31)?, r.get(32)?, r.get(33)?),
        sha256: r.get(34)?,
    })
}

/// What a file is, as `kind`, `packing` and `doubt` keep it. Columns that
/// say nothing readable count as a file nobody has looked at.
pub(crate) fn class_from_columns(
    kind: Option<String>,
    packing: Option<String>,
    doubt: Option<String>,
) -> Option<Class> {
    let kind = match kind?.as_str() {
        UNRECOGNISED => Err(serde_json::from_str::<Doubt>(&doubt?).ok()?),
        k => Ok(Kind::parse(k)?),
    };
    Some(Class {
        kind,
        packing: packing.as_deref().and_then(Packing::parse),
    })
}

/// `kind`, `packing` and `doubt` of a version.
pub(crate) type ClassColumns = (Option<&'static str>, Option<&'static str>, Option<String>);

pub(crate) fn class_columns(class: Option<&Class>) -> ClassColumns {
    let Some(c) = class else {
        return (None, None, None);
    };
    let doubt = c.kind.as_ref().err();
    let doubt = doubt.map(|d| serde_json::to_string(d).expect("a doubt is plain data"));
    (Some(c.kind_str()), c.packing.map(Packing::as_str), doubt)
}

/// The encryption columns of a version. Anything but "no columns at all" or
/// a complete record is an error: a version is never read as plain because
/// its key material is damaged (fail closed).
pub(crate) fn sse_from_columns(
    mode: Option<String>,
    wrapped: Option<Vec<u8>>,
    kek_id: Option<String>,
    key_check: Option<String>,
    parts: Option<Vec<u8>>,
) -> std::result::Result<Option<SseRecord>, &'static str> {
    let Some(mode) = mode else {
        if wrapped.is_some() || kek_id.is_some() || key_check.is_some() || parts.is_some() {
            return Err("key material without a mode");
        }
        return Ok(None);
    };
    let mode = SseMode::parse(&mode).ok_or("unknown mode")?;
    let wrapped_dek = wrapped.ok_or("no wrapped data key")?;
    match mode {
        SseMode::S3 if kek_id.is_none() => return Err("SSE-S3 without a KEK id"),
        SseMode::Customer if key_check.is_none() => return Err("SSE-C without a key check"),
        _ => {}
    }
    let parts = match parts {
        None => None,
        Some(b) => Some(cbor_de::<Vec<u32>>(&b).ok_or("unreadable part list")?),
    };
    Ok(Some(SseRecord {
        mode,
        wrapped_dek,
        kek_id,
        key_check,
        parts,
    }))
}

/// Columns [`UPLOAD_COLS`]. A stored lock request that does not decode is an
/// error: the Complete must not create an unlocked object instead.
pub(crate) fn upload_from_row(r: &Row<'_>) -> rusqlite::Result<UploadRecord> {
    let upload_id: String = r.get(0)?;
    if !super::volume::is_upload_id(&upload_id) {
        tracing::error!("s3: multipart upload with an invalid id {upload_id:?}");
        return Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("invalid upload id {upload_id:?}").into(),
        ));
    }
    let meta: Option<Vec<u8>> = r.get(3)?;
    let lock: Option<Vec<u8>> = r.get(6)?;
    let tags: Option<Vec<u8>> = r.get(7)?;
    let sse: Option<Vec<u8>> = r.get(8)?;
    let sse = match sse {
        None => None,
        Some(b) => Some(cbor_de::<SseRecord>(&b).ok_or_else(|| {
            tracing::error!("s3: unreadable encryption of a multipart upload");
            rusqlite::Error::FromSqlConversionFailure(
                8,
                rusqlite::types::Type::Blob,
                "unreadable encryption of the upload".into(),
            )
        })?),
    };
    let lock = match lock {
        None => LockRequest::default(),
        Some(b) => cbor_de(&b).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                6,
                rusqlite::types::Type::Blob,
                "unreadable Object Lock request of the upload".into(),
            )
        })?,
    };
    Ok(UploadRecord {
        upload_id,
        key: r.get(1)?,
        initiated_ms: r.get(2)?,
        meta: meta.and_then(|b| cbor_de(&b)).unwrap_or_default(),
        checksum_alg: r.get(4)?,
        checksum_type: r.get(5)?,
        lock,
        tags: tags.and_then(|b| cbor_de(&b)).unwrap_or_default(),
        sse,
    })
}

pub(crate) const PART_COLS: &str =
    "part_number, size, etag, checksum_value, tmp_path, uploaded_ms, claimed";

pub(crate) fn part_from_row(r: &Row<'_>) -> rusqlite::Result<PartRecord> {
    let stored: String = r.get(4)?;
    // Only a part file name this engine writes becomes a path (N21).
    let file_name = super::volume::part_file_name(&stored)
        .ok_or_else(|| {
            tracing::error!("s3: upload part with an invalid file name {stored:?}");
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                format!("invalid part file name {stored:?}").into(),
            )
        })?
        .to_string();
    Ok(PartRecord {
        part_number: r.get::<_, i64>(0)? as u32,
        size: r.get::<_, i64>(1)? as u64,
        etag: r.get(2)?,
        checksum_value: r.get(3)?,
        file_name,
        uploaded_ms: r.get(5)?,
        claimed: r.get(6)?,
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
