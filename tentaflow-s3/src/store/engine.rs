//! The storage engine: buckets, objects, conditions, ranges, listing,
//! multipart uploads and copies on top of the volume and bucket databases.
//! No s3s types here; `service/` maps requests and errors.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

use super::checksum::{self, ChecksumAlgorithm, ChecksumType};
use super::cors::CorsConfig;
use super::events::{EventsConfig, ObjectEvent, Origin, Via};
use super::fields::Described;
use super::io::{write_body, BodyStream, ReadStream, Segment, WriteOutcome};
use super::kind::{Class, Ends};
use super::lifecycle::{started_by, LifecycleConfig, LifecycleReport, LifecycleRule};
use super::list::{
    list_current, list_versions, successor, ListPage, ListParams, VersionPage, VersionParams,
};
use super::lock::{
    BucketConfig, DefaultRetention, LockMode, LockRequest, Retention, Tags, Versioning,
};
use super::meta::{
    BucketStats, Classified, ConfigChange, ConfigCond, DataRef, DeleteResult, Deletion, Expects,
    LifecycleTarget, MetaDb, ObjectMeta, ObjectRecord, PartRecord, PutResult, StoredChecksum,
    UploadRecord, VersionSet, WriteCond, WriteGate,
};
use super::quota::{Counted, QuotaBook, QuotaHold};
use super::security::{encrypts_by_default, BucketEncryption, PublicAccessBlock};
use super::sse::{self, CustomerKey, Dek, ReadKey, SegmentSealer, SseMode, SseRecord};
use super::transfer::{self, Checked, Outcome, Source, Transfer, TransferRules, Unsummed};
use super::volume::{now_ms, random_hex, segment_name, Durability, Volume};
use crate::error::{Error, Result};
use crate::platform::{
    AccessRecord, AuditEvent, BucketRecord, OrphanWithdrawal, OutboxEntry, Platform, Principal,
};
use crate::policy::{Kind as PolicyKind, StoredPolicy};
use rusqlite::types::Value;

pub const MAX_PARTS: u32 = 10_000;

/// Actions a bucket's audit outbox holds; anything else found there is not
/// this engine's (audit S3-6-3 N25).
const OUTBOX_ACTIONS: &[&str] = &[
    "s3.bucket.encryption",
    "s3.bucket.policy",
    "s3.bucket.public_access_block",
    "s3.retention.change",
    "s3.legal_hold.set",
    "s3.legal_hold.clear",
    "s3.lock.bypass",
    "s3.lifecycle.apply",
    "s3.volume.adopt.public_access_block",
    "s3.volume.adopt.policy_set_aside",
    TRANSFER_REFUSED,
    super::keeping::APPLIED,
];

/// A file that did not arrive as its sender has it.
pub const TRANSFER_REFUSED: &str = "s3.transfer.refused";

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub volume: PathBuf,
    pub durability: Durability,
    pub region: String,
    /// Minimum size of every part but the last (S3: 5 MiB).
    pub min_part_size: u64,
    /// (instance id, node id) written into a new volume's identity file
    /// (`format.json`) and compared with an existing one.
    pub ids: Option<(String, String)>,
    /// The instance already keeps buckets on this volume: a missing identity
    /// file refuses the start instead of initializing an empty directory
    /// (owner decision P14, see [`Volume::open`]).
    pub expect_initialized: bool,
    /// How long a CompleteMultipartUpload waits for another Complete of the
    /// same upload still running in this process before it answers 409.
    /// SDKs give up on a response after about 60 s (boto3, AWS CLI defaults).
    pub complete_wait: std::time::Duration,
}

impl EngineConfig {
    pub fn new(volume: impl Into<PathBuf>) -> Self {
        Self {
            volume: volume.into(),
            durability: Durability::Strict,
            region: "us-east-1".into(),
            min_part_size: 5 << 20,
            ids: None,
            expect_initialized: false,
            complete_wait: std::time::Duration::from_secs(60),
        }
    }
}

/// Value read from the trailer section after the body ended (aws-chunked).
pub type TrailerFn = Box<dyn FnOnce() -> Option<String> + Send>;

/// Which additional checksum to compute and what the client claimed.
#[derive(Default)]
pub struct ChecksumRequest {
    pub algorithm: Option<ChecksumAlgorithm>,
    /// Base64 value from an `x-amz-checksum-*` header.
    pub expected: Option<String>,
    /// Declared in `x-amz-trailer`: the value must arrive in the trailer.
    pub trailer: Option<TrailerFn>,
}

impl ChecksumRequest {
    /// The checksum of data that is at hand, for a write of the host itself.
    pub fn of(data: &[u8]) -> Self {
        use sha2::Digest;
        Self {
            algorithm: Some(ChecksumAlgorithm::Sha256),
            expected: Some(checksum::b64(&sha2::Sha256::digest(data))),
            trailer: None,
        }
    }

    /// The sender gives a value, now or after the data.
    fn is_claimed(&self) -> bool {
        self.expected.is_some() || self.trailer.is_some()
    }

    /// The SHA-256 (hex) when it is given before the data.
    fn sha256(&self) -> Option<String> {
        let value = self
            .expected
            .as_ref()
            .filter(|_| self.algorithm == Some(ChecksumAlgorithm::Sha256))?;
        checksum::unb64(value).map(hex::encode)
    }
}

/// A file somebody sends, for the journal when it is refused.
struct Sent {
    key: String,
    size: Option<u64>,
    source_id: Option<String>,
    actor: Option<String>,
    part: Option<u32>,
}

impl Sent {
    fn new(key: &str, size: Option<u64>, meta: Option<&ObjectMeta>, actor: Option<&str>) -> Self {
        Self {
            key: key.to_string(),
            size,
            source_id: meta.and_then(transfer::source_id).map(str::to_string),
            actor: actor.map(str::to_string),
            part: None,
        }
    }
}

/// Encryption a write asks for (plan §7.6).
#[derive(Debug, Clone, Default)]
pub enum SseRequest {
    /// The bucket's default: SSE-S3 unless an administrator opted out (P5).
    #[default]
    Default,
    /// `x-amz-server-side-encryption: AES256`.
    S3,
    /// The SSE-C headers.
    Customer(CustomerKey),
}

pub struct PutParams {
    pub content_length: Option<u64>,
    /// Base64 `Content-MD5` header.
    pub content_md5: Option<String>,
    pub checksum: ChecksumRequest,
    pub meta: ObjectMeta,
    pub cond: WriteCond,
    /// `x-amz-object-lock-*` headers.
    pub lock: LockRequest,
    /// `x-amz-tagging` (validated).
    pub tags: Tags,
    /// Who writes (`Principal::owner_id`), for the object event.
    pub actor: Option<String>,
    pub sse: SseRequest,
}

#[derive(Debug, Clone)]
pub struct PutOutcome {
    pub etag: String,
    pub size: u64,
    pub checksum: Option<StoredChecksum>,
    pub last_modified_ms: i64,
    /// `x-amz-version-id` of the new version; `None` in a bucket that never
    /// had versioning (no header, as in S3).
    pub version_id: Option<String>,
    /// `x-amz-expiration`: when a lifecycle rule expires the new version
    /// (due time, rule id).
    pub expiration: Option<(i64, String)>,
    /// How the new version is encrypted.
    pub sse: Option<SseMode>,
}

/// Result of a delete as S3 reports it.
#[derive(Debug, Clone, Default)]
pub struct DeleteOutcome {
    /// `x-amz-version-id`: the version removed or the delete marker created.
    pub version_id: Option<String>,
    /// `x-amz-delete-marker`.
    pub delete_marker: bool,
}

/// HTTP conditional request headers of GET/HEAD (ETags unquoted, `*` = any).
#[derive(Debug, Clone, Default)]
pub struct ReadConditions {
    pub if_match: Option<String>,
    pub if_none_match: Option<String>,
    pub if_modified_since_ms: Option<i64>,
    pub if_unmodified_since_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
pub enum ByteRange {
    /// Inclusive first byte, optional inclusive last byte.
    FromTo(u64, Option<u64>),
    Suffix(u64),
}

#[derive(Debug, Clone, Default)]
pub struct GetParams {
    /// `versionId`: that version instead of the current one.
    pub version_id: Option<String>,
    pub cond: ReadConditions,
    pub range: Option<ByteRange>,
    pub part_number: Option<u32>,
    /// The SSE-C headers (required for an SSE-C version, refused otherwise).
    pub sse_c: Option<CustomerKey>,
}

pub struct GetOutcome {
    pub record: ObjectRecord,
    /// Half-open byte range served.
    pub start: u64,
    pub end: u64,
    pub partial: bool,
    pub parts_count: Option<u32>,
    /// The part served by a `partNumber` request.
    pub part_number: Option<u32>,
    pub body: Option<ReadStream>,
    /// `x-amz-expiration` of a current version (due time, rule id).
    pub expiration: Option<(i64, String)>,
}

#[derive(Debug, Clone)]
pub struct CompletePart {
    pub part_number: u32,
    pub etag: String,
    /// Part checksum named in the request, with its algorithm.
    pub checksum: Option<(ChecksumAlgorithm, String)>,
}

/// Optional statements of the client checked by CompleteMultipartUpload.
#[derive(Debug, Clone, Default)]
pub struct CompleteChecks {
    /// `x-amz-checksum-type`: must equal the upload's checksum type.
    pub checksum_type: Option<ChecksumType>,
    /// `x-amz-mp-object-size`: must equal the assembled object size.
    pub object_size: Option<u64>,
    /// Who completes the upload (`Principal::owner_id`), for the object event.
    pub actor: Option<String>,
    /// SSE-C headers of the Complete: required for an SSE-C upload and
    /// checked against its key, refused for any other upload (as in AWS).
    pub sse_c: Option<CustomerKey>,
}

#[derive(Debug, Clone)]
pub struct PartOutcome {
    pub etag: String,
    pub checksum: Option<(ChecksumAlgorithm, String)>,
    pub last_modified_ms: i64,
    /// How the upload is encrypted.
    pub sse: Option<SseMode>,
}

#[derive(Debug, Clone)]
pub struct UploadsPage {
    pub uploads: Vec<UploadRecord>,
    pub common_prefixes: Vec<String>,
    pub truncated: bool,
    pub next_key_marker: Option<String>,
    pub next_upload_id_marker: Option<String>,
}

/// What one [`Engine::rewrap_bucket`] run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RewrapReport {
    pub rewrapped: u64,
    /// Data keys that did not open with the retired KEK (damaged rows),
    /// left as they are and reported.
    pub skipped: u64,
}

#[derive(Debug, Clone)]
pub struct PartsPage {
    pub upload: UploadRecord,
    pub parts: Vec<PartRecord>,
    pub truncated: bool,
    pub next_marker: Option<u32>,
}

pub struct CopyParams {
    pub cond: CopySourceConditions,
    /// `Some` = `x-amz-metadata-directive: REPLACE` with the new metadata.
    pub replace_meta: Option<ObjectMeta>,
    pub checksum_algorithm: Option<ChecksumAlgorithm>,
    pub dest_cond: WriteCond,
    /// `versionId` of the copy source.
    pub src_version_id: Option<String>,
    /// `Some` = `x-amz-tagging-directive: REPLACE` with these tags; `None`
    /// copies the source's tags.
    pub replace_tags: Option<Tags>,
    pub lock: LockRequest,
    /// Who copies (`Principal::owner_id`), for the object event.
    pub actor: Option<String>,
    /// Encryption of the copy.
    pub sse: SseRequest,
    /// SSE-C headers of the source (`x-amz-copy-source-server-side-encryption-customer-*`).
    pub src_sse_c: Option<CustomerKey>,
}

pub type CopySourceConditions = ReadConditions;

pub(crate) struct BucketHandle {
    pub record: BucketRecord,
    pub db: Arc<MetaDb>,
    /// The bucket settings as last read, for the per-request lookups
    /// (`x-amz-expiration`, CORS); dropped on every settings change.
    settings: Mutex<(u64, Option<Arc<BucketConfig>>)>,
    /// One delivery of the audit outbox at a time (an entry is delivered
    /// once per attempt, not once per concurrent caller).
    audit_delivery: tokio::sync::Mutex<()>,
    /// One change of the policy at a time: who read it before changing it
    /// compares and writes in one step.
    policy_change: tokio::sync::Mutex<()>,
}

impl BucketHandle {
    fn new(record: BucketRecord, db: Arc<MetaDb>) -> Self {
        Self {
            record,
            db,
            settings: Mutex::new((0, None)),
            audit_delivery: tokio::sync::Mutex::new(()),
            policy_change: tokio::sync::Mutex::new(()),
        }
    }

    async fn settings(&self) -> Result<Arc<BucketConfig>> {
        let generation = {
            let g = self.settings.lock();
            if let Some(c) = &g.1 {
                return Ok(c.clone());
            }
            g.0
        };
        let cfg = Arc::new(self.db.config().await?);
        let mut g = self.settings.lock();
        // A change committed while this read ran: do not keep the old value.
        if g.0 == generation {
            g.1 = Some(cfg.clone());
        }
        Ok(cfg)
    }

    fn settings_changed(&self) {
        let mut g = self.settings.lock();
        g.0 += 1;
        g.1 = None;
    }
}

/// Writes paused by [`Engine::quiesce`]; dropping it resumes them.
pub struct QuiesceGuard {
    _gate: tokio::sync::OwnedRwLockWriteGuard<()>,
}

pub struct Engine {
    vol: Arc<Volume>,
    platform: Arc<dyn Platform>,
    config: EngineConfig,
    /// Held shared by every metadata write, exclusively by `quiesce`.
    gate: WriteGate,
    quota: Arc<Mutex<QuotaBook>>,
    buckets: Mutex<HashMap<String, Arc<BucketHandle>>>,
    /// Ids of buckets deleted by this process. A request that looked the
    /// bucket up before the delete must not cache a handle afterwards
    /// (lock order: `buckets`, then `dead`).
    dead: Mutex<std::collections::HashSet<String>>,
    open_lock: tokio::sync::Mutex<()>,
    /// Held while a bucket's trees and its registration change together
    /// (create, delete, register again, remove by hand) and while the volume
    /// is searched for orphans: a search never sees a bucket between its
    /// database and its registration, so a bucket being created is neither
    /// reported nor removed by hand as an orphan (lock order: `trees`, then
    /// the write gate).
    trees: tokio::sync::Mutex<()>,
    /// One lock per upload with a Complete in flight, keyed `bucket_id/upload_id`.
    completing: CompletingMap,
    /// Held once more by every body being received or sent: what reads files
    /// on its own account ([`Engine::run_sums`]) steps back for them.
    bodies: Arc<()>,
    /// Buckets with files whose SHA-256 is to be computed now.
    to_sum: Mutex<std::collections::BTreeSet<String>>,
    summing: tokio::sync::Notify,
    /// Closed by `close`: no bucket database is opened again afterwards, so a
    /// request still in flight on a stopped instance cannot reopen one (and
    /// reset uploads another engine on the same volume is completing).
    works: Arc<Works>,
}

/// The work under way on the volume that does not end with the request that
/// asked for it. The volume lock is given back when the last of it is done:
/// another engine never works on the volume beside it (review S3-8-1-2 B5).
#[derive(Default)]
struct Works {
    closed: std::sync::atomic::AtomicBool,
    running: Mutex<usize>,
    idle: parking_lot::Condvar,
}

impl Works {
    fn closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Work counted by its engine ([`Engine::work`]) until dropped.
pub struct Work {
    works: Arc<Works>,
    vol: Arc<Volume>,
}

impl Drop for Work {
    fn drop(&mut self) {
        let mut running = self.works.running.lock();
        *running -= 1;
        if *running == 0 && self.works.closed() {
            self.vol.release();
            self.works.idle.notify_all();
        }
    }
}

type CompletingMap = Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>;

/// A Complete's place in the per-upload queue; the last one out removes the entry.
struct CompleteSlot {
    map: CompletingMap,
    key: String,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for CompleteSlot {
    fn drop(&mut self) {
        let mut m = self.map.lock();
        // The map and this slot: nobody else waits on the lock.
        if Arc::strong_count(&self.lock) == 2 {
            m.remove(&self.key);
        }
    }
}

impl Engine {
    pub fn open(config: EngineConfig, platform: Arc<dyn Platform>) -> Result<Arc<Self>> {
        let vol = Volume::open(
            &config.volume,
            config.durability,
            config.ids.clone(),
            config.expect_initialized,
        )?;
        Ok(Arc::new(Self {
            vol,
            platform,
            config,
            buckets: Mutex::new(HashMap::new()),
            dead: Mutex::new(Default::default()),
            open_lock: tokio::sync::Mutex::new(()),
            trees: tokio::sync::Mutex::new(()),
            completing: Arc::new(Mutex::new(HashMap::new())),
            bodies: Arc::default(),
            to_sum: Mutex::default(),
            summing: tokio::sync::Notify::new(),
            works: Arc::default(),
            gate: Arc::new(tokio::sync::RwLock::new(())),
            quota: Arc::new(Mutex::new(QuotaBook::default())),
        }))
    }

    pub fn volume(&self) -> &Arc<Volume> {
        &self.vol
    }

    pub fn platform(&self) -> &Arc<dyn Platform> {
        &self.platform
    }

    pub fn region(&self) -> &str {
        &self.config.region
    }

    /// Closes all bucket databases (writers flush and checkpoint). The volume
    /// is given back at once, or when the work still under way is done
    /// ([`Engine::wait_idle`]).
    pub fn close(&self) {
        let own = {
            let mut running = self.works.running.lock();
            *running += 1;
            self.works
                .closed
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Work {
                works: self.works.clone(),
                vol: self.vol.clone(),
            }
        };
        let all: Vec<_> = self.buckets.lock().drain().collect();
        for (_, h) in all {
            h.db.close();
        }
        drop(own);
    }

    /// Counts work that may outlive the request it belongs to: from before
    /// it starts until the guard goes. A closed engine takes none.
    pub fn work(&self) -> Result<Work> {
        let mut running = self.works.running.lock();
        if self.works.closed() {
            return Err(Error::Stopped);
        }
        *running += 1;
        Ok(Work {
            works: self.works.clone(),
            vol: self.vol.clone(),
        })
    }

    /// After [`Engine::close`]: waits until the last work is done and the
    /// volume is given back. Blocks the thread. `false` = work still runs.
    pub fn wait_idle(&self, limit: std::time::Duration) -> bool {
        let until = std::time::Instant::now() + limit;
        let mut running = self.works.running.lock();
        while *running > 0 {
            if self.works.idle.wait_until(&mut running, until).timed_out() {
                return *running == 0;
            }
        }
        true
    }

    /// Keeps the handle of a bucket under its name and returns the one it
    /// takes the place of. On an engine closed meanwhile its database closes
    /// like the others did.
    fn keep_handle(&self, name: &str, h: Arc<BucketHandle>) -> Option<Arc<BucketHandle>> {
        let mut g = self.buckets.lock();
        if self.works.closed() {
            drop(g);
            h.db.close();
            return None;
        }
        g.insert(name.to_string(), h)
    }

    // ---------------------------------------------------------------- buckets

    /// The bucket `name`. Within a request only the one its rights were
    /// decided for: a bucket made under that name since answers
    /// `NoSuchBucket` ([`crate::authz::Decided`]).
    pub(crate) async fn bucket(&self, name: &str) -> Result<Arc<BucketHandle>> {
        let h = self.open_bucket(name).await?;
        if crate::authz::Decided::allows(name, &h.record.bucket_id) {
            Ok(h)
        } else {
            Err(Error::NoSuchBucket)
        }
    }

    async fn open_bucket(&self, name: &str) -> Result<Arc<BucketHandle>> {
        if self.works.closed() {
            return Err(Error::Stopped);
        }
        if let Some(h) = self.buckets.lock().get(name) {
            return Ok(h.clone());
        }
        // One cold open at a time: opening resets interrupted completes,
        // which is only safe while no handle of that bucket exists.
        let _open = self.open_lock.lock().await;
        // Shared with the blocking task, which ends on its own time.
        let work = Arc::new(self.work()?);
        if let Some(h) = self.buckets.lock().get(name) {
            return Ok(h.clone());
        }
        let mut record = self
            .platform
            .get_bucket(name)
            .await?
            .ok_or(Error::NoSuchBucket)?;
        if self.vol.delete_mark(&record.bucket_id)?.is_some() {
            record = self.abandon_delete(name, &record.bucket_id).await?;
        }
        let path = self.vol.meta_dir().join(format!("{}.db", record.bucket_id));
        let strict = self.vol.strict();
        // Opening may migrate the database or reset interrupted completes:
        // writes, so during a quiesce only a database that needs neither
        // opens at once (reads go on); the others wait for the gate.
        let key = self.audit_key(&record.bucket_id);
        let open = |may_write: bool| {
            let (path, gate, work) = (path.clone(), self.gate.clone(), work.clone());
            async move {
                tokio::task::spawn_blocking(move || {
                    let db = MetaDb::open_existing(&path, strict, gate, may_write, key);
                    (db, work)
                })
                .await
                .map_err(|e| Error::Internal(e.to_string()))?
                .0
            }
        };
        let db = match self.gate.try_read() {
            Ok(_w) => open(true).await?,
            Err(_) => match open(false).await {
                Err(Error::WritesPaused) => {
                    let _w = self.write_permit().await?;
                    open(true).await?
                }
                r => r?,
            },
        };
        let mut g = self.buckets.lock();
        if self.works.closed() {
            drop(g);
            db.close();
            return Err(Error::Stopped);
        }
        if self.dead.lock().contains(&record.bucket_id) {
            drop(g);
            db.close();
            return Err(Error::NoSuchBucket);
        }
        // Registered meanwhile with its handle (an adoption): one writer
        // per database.
        if let Some(h) = g.get(name).cloned() {
            drop(g);
            db.close();
            return Ok(h);
        }
        let h = Arc::new(BucketHandle::new(record, db));
        g.insert(name.to_string(), h.clone());
        Ok(h)
    }

    /// A registered bucket with a delete mark on the volume: a delete that
    /// a crash (or a failed registry call) interrupted before the
    /// registration went. The bucket stays, so its mark goes first, durably:
    /// it takes no write while the mark is on the disk, and a copy of the
    /// volume taken afterwards cannot lose its data to the sweeper (review
    /// S3-6-3 B4). A mark that cannot be removed refuses the open. Runs
    /// under the `trees` lock, after any delete in flight finished, and
    /// returns the registration as it is then.
    async fn abandon_delete(&self, name: &str, bucket_id: &str) -> Result<BucketRecord> {
        let _trees = self.trees.lock().await;
        let record = self
            .platform
            .get_bucket(name)
            .await?
            .ok_or(Error::NoSuchBucket)?;
        if record.bucket_id != bucket_id {
            return Ok(record);
        }
        if self.vol.delete_mark(bucket_id)?.is_some() {
            self.vol.clear_delete_marks(bucket_id).map_err(|e| {
                tracing::error!(
                    bucket = %name,
                    "s3: an interrupted delete left its mark and the mark cannot be \
                     removed; the bucket takes no writes: {e}"
                );
                e
            })?;
            tracing::warn!(
                bucket = %name,
                "s3: a bucket delete was interrupted before the registration went; \
                 the bucket stays and its delete mark was removed"
            );
        }
        Ok(record)
    }

    /// Creates a bucket; `object_lock` (`x-amz-bucket-object-lock-enabled`)
    /// also enables versioning, for good.
    pub async fn create_bucket(
        &self,
        name: &str,
        owner: &Principal,
        object_lock: bool,
    ) -> Result<BucketRecord> {
        let work = Arc::new(self.work()?);
        let record = BucketRecord {
            name: name.to_string(),
            bucket_id: random_hex(16),
            owner_id: owner.owner_id.clone(),
            created_ms: now_ms(),
            compliance_archive: false,
            tenant: owner.tenant.clone(),
        };
        let _trees = self.trees.lock().await;
        // Database first: a registered bucket always has its database.
        let path = self.vol.meta_dir().join(format!("{}.db", record.bucket_id));
        let strict = self.vol.strict();
        let p2 = path.clone();
        let gate = self.gate.clone();
        let w = self.write_permit().await?;
        let key = self.audit_key(&record.bucket_id);
        let held = work.clone();
        let db = tokio::task::spawn_blocking(move || (MetaDb::open(&p2, strict, gate, key), held))
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
            .0?;
        drop(w);
        // The database names its bucket, so it can be registered again from
        // the volume alone (restore, owner decision P12).
        if let Err(e) = db.set_identity(&record).await {
            db.close();
            let _ = remove_db_files(&path);
            return Err(e);
        }
        let mut lock_config = None;
        if object_lock {
            match db.set_config(ConfigChange::CreatedWithLock, None).await {
                Ok(c) => lock_config = Some(c),
                Err(e) => {
                    db.close();
                    let _ = remove_db_files(&path);
                    return Err(e);
                }
            }
        }
        if let Err(e) = self.platform.create_bucket(record.clone()).await {
            db.close();
            let _ = remove_db_files(&path);
            return Err(e);
        }
        if let Some(c) = &lock_config {
            self.platform
                .bucket_updated(&record, c, Some(owner))
                .await?;
        }
        let before = self.keep_handle(name, Arc::new(BucketHandle::new(record.clone(), db)));
        // A bucket that had the name until another node's took it, opened
        // here before that.
        if let Some(old) = before {
            old.db.close();
        }
        Ok(record)
    }

    /// Closes the open handle of a bucket that is an orphan now (its name
    /// went to another node's bucket): its database gets one writer.
    fn close_orphan_handle(&self, bucket_id: &str) {
        let held = {
            let mut g = self.buckets.lock();
            let name = g
                .iter()
                .find(|(_, h)| h.record.bucket_id == bucket_id)
                .map(|(n, _)| n.clone());
            name.and_then(|n| g.remove(&n))
        };
        if let Some(h) = held {
            h.db.close();
        }
    }

    /// A shared hold on the write gate for work outside the bucket writers
    /// (opening or removing a bucket database).
    async fn write_permit(&self) -> Result<tokio::sync::RwLockReadGuard<'_, ()>> {
        tokio::time::timeout(std::time::Duration::from_secs(30), self.gate.read())
            .await
            .map_err(|_| Error::WritesPaused)
    }

    pub async fn head_bucket(&self, name: &str) -> Result<BucketRecord> {
        Ok(self.bucket(name).await?.record.clone())
    }

    pub async fn list_buckets(&self) -> Result<Vec<BucketRecord>> {
        self.platform.list_buckets().await
    }

    pub async fn bucket_stats(&self, name: &str) -> Result<BucketStats> {
        self.bucket(name).await?.db.stats().await
    }

    pub async fn delete_bucket(&self, name: &str) -> Result<()> {
        let _work = self.work()?;
        let h = self.bucket(name).await?;
        // The database goes with the bucket: its undelivered audit entries
        // go to the log first, or the delete is refused (review S3-6-3 W13).
        self.deliver_audit_logged(&h).await;
        let _trees = self.trees.lock().await;
        // Held from the emptiness check to the removal of the files, so a
        // quiesce cannot leave a bucket unregistered but not removed.
        let _w = self.write_permit().await?;
        // Emptiness check and closing are one step in the writer: a write
        // either commits before it (and the delete is refused) or fails after.
        h.db.close_if_empty().await?;
        #[cfg(test)]
        failpoints::after_close_if_empty(&self.vol).await;
        // Nothing was removed yet, so a stop ends the delete here: the next
        // engine on the volume keeps the bucket with what it takes since.
        if self.works.closed() {
            return Err(Error::Stopped);
        }
        let id = h.record.bucket_id.clone();
        // Intent before the registration goes, committed after it went
        // (owner decision P12, review S3-6-3 B4): only a committed mark lets
        // the sweeper remove the trees. An intent a crash leaves behind is
        // removed by the next open of the still registered bucket, or shown
        // to an administrator when the registration is gone too.
        if let Err(e) = self.vol.write_delete_intent(&id) {
            self.keep_after_failed_delete(name, &h).await;
            return Err(e);
        }
        #[cfg(test)]
        if failpoints::crash_after_delete_intent() {
            return Err(Error::Internal(
                "failpoint: crash after the delete intent".into(),
            ));
        }
        if let Err(e) = self.platform.delete_bucket(name, &id).await {
            self.keep_after_failed_delete(name, &h).await;
            return Err(e);
        }
        {
            let mut g = self.buckets.lock();
            self.dead.lock().insert(id.clone());
            if g.get(name).is_some_and(|c| Arc::ptr_eq(c, &h)) {
                g.remove(name);
            }
        }
        h.db.close();
        // The registration is gone: the trees go now. A failure of any step
        // leaves the committed mark, and the sweeper finishes the removal.
        self.vol.commit_delete(&id)?;
        remove_db_files(&self.vol.meta_dir().join(format!("{id}.db")))?;
        self.vol.trash_tree(&self.vol.bucket_data_dir(&id))?;
        self.vol.trash_tree(&self.vol.mpu_root().join(&id))?;
        self.vol.clear_delete_marks(&id)?;
        Ok(())
    }

    /// A delete refused after its intent mark may have been written: the
    /// bucket stays registered. Its mark goes before the bucket takes a
    /// write again; when it cannot be removed the handle is dropped (its
    /// database stays closed), so the next request opens the bucket anew
    /// and is refused until the mark is gone.
    async fn keep_after_failed_delete(&self, name: &str, h: &Arc<BucketHandle>) {
        match self.vol.clear_delete_marks(&h.record.bucket_id) {
            Ok(()) => {
                if let Err(e) = h.db.reopen().await {
                    tracing::error!(bucket = %name, "s3: bucket database not reopened: {e}");
                    self.evict(name, h);
                }
            }
            Err(e) => {
                tracing::error!(
                    bucket = %name,
                    "s3: the delete mark of a bucket kept after a failed delete cannot \
                     be removed; the bucket takes no writes until it is: {e}"
                );
                self.evict(name, h);
            }
        }
    }

    fn evict(&self, name: &str, h: &Arc<BucketHandle>) {
        {
            let mut g = self.buckets.lock();
            if g.get(name).is_some_and(|c| Arc::ptr_eq(c, h)) {
                g.remove(name);
            }
        }
        h.db.close();
    }

    // ------------------------------------------------- buckets found on the volume

    /// Bucket trees on the volume that no registered bucket of this node
    /// owns and whose delete did not commit (owner decision P12, review
    /// S3-6-3 B4): the sweeper leaves them alone, an administrator
    /// registers them again ([`Engine::adopt_orphan`]) or removes them
    /// ([`Engine::purge_orphan`]). A directory that cannot be read is an
    /// error, never "no orphans".
    pub async fn orphans(&self) -> Result<Vec<OrphanBucket>> {
        Ok(self.scan_volume().await?.orphans)
    }

    /// The orphans with what each database holds, and the entries on the
    /// volume that are not bucket trees at all (review S3-6-3 D5).
    ///
    /// The volume is listed under the `trees` lock, the databases are read
    /// without it, and the volume is listed again under the lock, so a
    /// long listing (many orphans, a database another process holds
    /// locked) never holds the creation, deletion, registration or removal
    /// of buckets (review S3-6-3 D6). An orphan registered or removed
    /// meanwhile is not reported. The answer is advice: registration and
    /// removal examine their orphan again under the lock.
    pub async fn scan_volume(&self) -> Result<VolumeScan> {
        let first = {
            let _trees = self.trees.lock().await;
            self.scan_locked(Scan::Tops).await?
        };
        let wanted = readable_orphans(&first, |_| true);
        let mut read = summarize_orphans(&self.vol, wanted).await?;
        let mut last = {
            let _trees = self.trees.lock().await;
            self.scan_locked(Scan::Tops).await?
        };
        // Orphans that appeared, or lost their links, during the read.
        let late = readable_orphans(&last, |id| !read.contains_key(id));
        read.extend(summarize_orphans(&self.vol, late).await?);
        for o in &mut last.orphans {
            if o.database && o.symlinks.is_empty() {
                match read.remove(&o.bucket_id) {
                    Some(Ok(s)) => o.summary = Some(s),
                    Some(Err(e)) => o.error = Some(e),
                    None => {}
                }
            }
        }
        Ok(last)
    }

    /// The ids of the orphans only, without opening their databases.
    pub async fn orphan_ids(&self) -> Result<Vec<String>> {
        Ok(self
            .scan_ids()
            .await?
            .orphans
            .into_iter()
            .map(|o| o.bucket_id)
            .collect())
    }

    /// [`Engine::scan_volume`] without opening any database: the orphans
    /// carry their id and what is on the volume only (review S3-6-3 D6).
    pub async fn scan_ids(&self) -> Result<VolumeScan> {
        let _trees = self.trees.lock().await;
        self.scan_locked(Scan::IdsOnly).await
    }

    /// One orphan with what its database holds, every link in its tree
    /// found; only that bucket's database is opened.
    pub async fn orphan(&self, bucket_id: &str) -> Result<OrphanBucket> {
        let _trees = self.trees.lock().await;
        self.orphan_locked(bucket_id).await
    }

    /// [`Engine::scan_volume`] for a caller holding the `trees` lock.
    async fn scan_locked(&self, scan: Scan) -> Result<VolumeScan> {
        let live: std::collections::HashSet<String> = self
            .list_buckets()
            .await?
            .into_iter()
            .map(|b| b.bucket_id)
            .collect();
        let vol = self.vol.clone();
        tokio::task::spawn_blocking(move || orphans_on(&vol, &live, scan))
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
    }

    /// Registered buckets whose stored settings this build does not read
    /// (a policy stored before a stricter parser, audit S3-6-2 N16, W5):
    /// their requests fail closed until an administrator replaces the
    /// setting. (bucket, reason).
    pub async fn unreadable_settings(&self) -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        for b in self.list_buckets().await? {
            let h = match self.bucket(&b.name).await {
                Ok(h) => h,
                Err(Error::NoSuchBucket) => continue,
                Err(e) => {
                    out.push((b.name, e.to_string()));
                    continue;
                }
            };
            if let Err(e) = h.settings().await {
                out.push((b.name, e.to_string()));
            }
        }
        Ok(out)
    }

    /// One orphan, examined in full (its database read, its trees walked
    /// for symbolic links); the others are not opened (review S3-6-3 D6).
    async fn orphan_locked(&self, bucket_id: &str) -> Result<OrphanBucket> {
        if !super::volume::is_bucket_id(bucket_id) {
            return Err(Error::NoSuchBucket);
        }
        self.scan_locked(Scan::One(bucket_id.to_string()))
            .await?
            .orphans
            .into_iter()
            .find(|o| o.bucket_id == bucket_id)
            .ok_or(Error::NoSuchBucket)
    }

    /// Registers a bucket found on the volume again under its own id (owner
    /// decision P12): the id is part of the data keys' associated data, so
    /// its SSE-S3 objects decrypt with the instance's keys; versions, legal
    /// holds and retention stay as they are. `record.bucket_id` names the
    /// orphan, `record.name` the bucket to register (the one its database
    /// recorded, unless the administrator gives another). Returns the
    /// registration as the platform stored it.
    ///
    /// Refused for a database that cannot be read, names a path outside
    /// the volume, or sits in a tree with symbolic links (audit S3-6-3
    /// N21). Audit entries waiting in the database's outbox were written
    /// wherever the volume was before: they are delivered marked as
    /// untrusted before anything else (N25). A bucket policy the database
    /// holds never takes effect: it is removed before the bucket is
    /// registered, its full text kept in the audit entry
    /// `s3.volume.adopt.policy_set_aside` for an administrator to review and
    /// set again (audit S3-6-4 N34); public access is blocked in full as
    /// well (N30). The database's schema is not trusted to keep these
    /// changes (audit S3-6-5 N38): one holding a trigger, view or virtual
    /// table is refused before the first write, each change is read back
    /// with its audit entry, and both are read again before the
    /// registration. Nothing in the database names the bucket anew unless the
    /// platform registered it (review W15). `moved_from`: the node the
    /// caller confirmed the bucket moves from, when another node registered
    /// it (audit S3-6-3 N24); the platform decides whether that is allowed,
    /// and is asked before the database is opened as a writer, so a
    /// refusal leaves it untouched (audit S3-6-4 N35).
    pub async fn adopt_orphan(
        &self,
        record: BucketRecord,
        principal: Option<&Principal>,
        moved_from: Option<&str>,
    ) -> Result<BucketRecord> {
        let work = Arc::new(self.work()?);
        let _trees = self.trees.lock().await;
        let orphan = self.orphan_locked(&record.bucket_id).await?;
        if !orphan.database {
            return Err(Error::InvalidRequest(format!(
                "bucket {} has no database on the volume: nothing to register",
                record.bucket_id
            )));
        }
        orphan.refuse_untrusted()?;
        self.platform.check_adopt(&record, moved_from).await?;
        self.close_orphan_handle(&record.bucket_id);
        let path = self.vol.meta_dir().join(format!("{}.db", record.bucket_id));
        let (strict, gate, key) = (
            self.vol.strict(),
            self.gate.clone(),
            self.audit_key(&record.bucket_id),
        );
        let w = self.write_permit().await?;
        // A schema with triggers, views or virtual tables is refused here,
        // before the first write (audit S3-6-5 N38).
        let held = work.clone();
        let db = tokio::task::spawn_blocking(move || {
            (MetaDb::open_orphan(&path, strict, gate, key), held)
        })
        .await
        .map_err(|e| Error::Internal(e.to_string()))?
        .0?;
        drop(w);
        let h = Arc::new(BucketHandle::new(record.clone(), db));
        let policy = orphan.summary.as_ref().and_then(|s| s.policy.clone());
        let prepared = async {
            self.deliver_untrusted_audit(&h).await?;
            if let Some((sha256, len)) = &policy {
                // Removed whether it parses or not; the writer keeps the
                // stored document in the entry (`previous_policy`).
                let ev = AuditEvent {
                    action: "s3.volume.adopt.policy_set_aside".into(),
                    principal: principal.cloned(),
                    bucket: record.name.clone(),
                    key: None,
                    version_id: None,
                    details: serde_json::json!({
                        "bucket_id": record.bucket_id,
                        "policy_sha256": sha256,
                        "policy_len": len,
                    }),
                };
                h.db.set_config_audited(ConfigChange::Policy(None), None, Some(ev))
                    .await?;
                h.settings_changed();
            }
            let cfg = h.settings().await?;
            if cfg.public_access_block != Some(PublicAccessBlock::ALL) {
                let ev = AuditEvent {
                    action: "s3.volume.adopt.public_access_block".into(),
                    principal: principal.cloned(),
                    bucket: record.name.clone(),
                    key: None,
                    version_id: None,
                    details: serde_json::json!({
                        "bucket_id": record.bucket_id,
                        "previous": cfg.public_access_block,
                        "public_access_block": PublicAccessBlock::ALL,
                        "policy_sha256": orphan.summary.as_ref()
                            .and_then(|s| s.policy.as_ref()).map(|p| p.0.clone()),
                    }),
                };
                h.db.set_config_audited(
                    ConfigChange::PublicAccessBlock(Some(PublicAccessBlock::ALL)),
                    None,
                    Some(ev),
                )
                .await?;
                h.settings_changed();
            }
            // Delivered now, while they are known to be this engine's: an
            // entry left behind would count as the volume's next time.
            self.deliver_audit(&h).await?;
            // What the registration exposes is what the database holds,
            // read again (not the cached settings): no policy and public
            // access blocked in full, or no registration (audit S3-6-5 N38).
            let held = h.db.config().await?;
            if held.policy.is_some() || held.public_access_block != Some(PublicAccessBlock::ALL) {
                return Err(Error::AccessDenied(format!(
                    "the database of bucket {} still holds a bucket policy or less than a \
                     full Public Access Block after the adoption removed them; it is not \
                     registered",
                    record.bucket_id
                )));
            }
            // An interrupted delete's intent goes before the bucket can
            // take writes again.
            self.vol.clear_delete_marks(&record.bucket_id)
        }
        .await;
        if let Err(e) = prepared {
            h.db.close();
            return Err(e);
        }
        let stored = match self
            .platform
            .adopt_bucket(record.clone(), principal, moved_from)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                h.db.close();
                return Err(e);
            }
        };
        if stored.bucket_id != record.bucket_id {
            h.db.close();
            return Err(Error::Internal(format!(
                "the platform registered bucket {} under id {}",
                stored.name, stored.bucket_id
            )));
        }
        if let Err(e) = h.db.set_identity(&stored).await {
            // The sweeper records it on its next pass.
            tracing::warn!(bucket = %stored.name, "s3: registration not recorded in the database: {e}");
        }
        let h = Arc::new(BucketHandle::new(stored.clone(), h.db.clone()));
        self.dead.lock().remove(&stored.bucket_id);
        self.keep_handle(&stored.name, h.clone());
        self.deliver_audit_logged(&h).await;
        // The host's copy of the settings. The bucket is registered either
        // way: a failure here is logged, and the next settings change or
        // start sends them again.
        match h.settings().await {
            Ok(cfg) => {
                if let Err(e) = self.platform.bucket_updated(&stored, &cfg, principal).await {
                    tracing::warn!(bucket = %stored.name, "s3: settings of a registered bucket not sent: {e}");
                }
            }
            Err(e) => tracing::warn!(
                bucket = %stored.name,
                "s3: registered bucket has unreadable settings: {e}"
            ),
        }
        Ok(stored)
    }

    /// Delivers the audit entries an adopted database brought along, each
    /// wrapped as untrusted (it was written wherever the volume was before;
    /// audit S3-6-3 N25), and drops each one delivered. Fails on the first
    /// entry the log refuses.
    async fn deliver_untrusted_audit(&self, h: &BucketHandle) -> Result<()> {
        loop {
            let batch = h.db.pending_audit(64).await?;
            if batch.is_empty() {
                return Ok(());
            }
            for super::meta::PendingAudit { seq, event: ev, .. } in batch {
                let entry = serde_json::to_value(&ev).unwrap_or(serde_json::Value::Null);
                self.platform
                    .audit(AuditEvent {
                        action: "s3.volume.untrusted_audit_entry".into(),
                        principal: None,
                        bucket: h.record.name.clone(),
                        key: None,
                        version_id: None,
                        details: serde_json::json!({
                            "untrusted": true,
                            "bucket_id": h.record.bucket_id,
                            "outbox": format!("{}/{seq}", h.record.bucket_id),
                            "entry": entry,
                        }),
                    })
                    .await?;
                h.db.ack_audit(seq).await?;
            }
        }
    }

    /// The orphan `bucket_id` if an administrator may remove it: refused
    /// while its database holds a version under legal hold or retention (as
    /// a delete would be), a version whose lock cannot be read, a path
    /// outside the volume, when the database cannot be read, when data
    /// files exist without a database (nothing tells their locks), or when
    /// its trees hold symbolic links.
    pub async fn check_orphan_purge(&self, bucket_id: &str) -> Result<OrphanBucket> {
        let _trees = self.trees.lock().await;
        self.purgeable_locked(bucket_id).await
    }

    /// [`Engine::check_orphan_purge`] for a caller holding the `trees` lock.
    async fn purgeable_locked(&self, bucket_id: &str) -> Result<OrphanBucket> {
        let o = self.orphan_locked(bucket_id).await?;
        o.refuse_untrusted()?;
        if !o.database && o.data {
            return Err(Error::AccessDenied(format!(
                "bucket {bucket_id} has data files but no database: their locks are unknown"
            )));
        }
        if let Some(sum) = &o.summary {
            if sum.locked > 0 {
                return Err(Error::AccessDenied(format!(
                    "bucket {bucket_id} holds {} versions under legal hold or retention",
                    sum.locked
                )));
            }
        }
        Ok(o)
    }

    /// Removes an orphan that [`Engine::check_orphan_purge`] allows: its
    /// database, data and upload trees. Audit entries waiting in its
    /// outbox are delivered (marked untrusted) first, or the removal is
    /// refused (review S3-6-3 W13).
    ///
    /// A registration of the bucket may wait for its name and get it at any
    /// moment (review S3-8-1 B2), so the steps are those of a delete: an
    /// intent mark, which keeps the bucket from being opened; then the
    /// waiting registration goes, only if it still waits
    /// ([`Platform::withdraw_orphan`]); then the mark is committed and the
    /// files go. A crash before the registration went leaves an intent, which
    /// the next open of the bucket removes, or an orphan to ask for again; a
    /// crash after the commit, or a failed unlink, is finished by the sweeper.
    /// A bucket that has its name back keeps everything. Any failure is
    /// reported, never a success with files left behind (W14).
    pub async fn purge_orphan(&self, bucket_id: &str) -> Result<OrphanBucket> {
        let _work = self.work()?;
        let _trees = self.trees.lock().await;
        self.purgeable_locked(bucket_id).await?;
        let marked = self.vol.delete_mark(bucket_id)?.is_some();
        {
            let _w = self.write_permit().await?;
            self.vol.write_delete_intent(bucket_id)?;
        }
        #[cfg(test)]
        failpoints::before_orphan_removal();
        match self.withdraw_orphan_locked(bucket_id).await {
            Ok((o, _w)) => {
                self.vol.commit_delete(bucket_id)?;
                // An open that started while the bucket had its name must
                // not keep a handle of it.
                {
                    let _g = self.buckets.lock();
                    self.dead.lock().insert(bucket_id.to_string());
                }
                self.close_orphan_handle(bucket_id);
                remove_db_files(&self.vol.meta_dir().join(format!("{bucket_id}.db")))?;
                self.vol.trash_tree(&self.vol.bucket_data_dir(bucket_id))?;
                self.vol.trash_tree(&self.vol.mpu_root().join(bucket_id))?;
                self.vol.clear_delete_marks(bucket_id)?;
                Ok(o)
            }
            Err(e) => {
                // An intent of an earlier delete stays: it tells the
                // administrator how far that one got.
                if !marked {
                    if let Err(left) = self.vol.clear_delete_marks(bucket_id) {
                        tracing::error!(
                            bucket_id,
                            "s3: the delete mark of an orphan kept after a refused removal \
                             cannot be removed: {left}"
                        );
                    }
                }
                Err(e)
            }
        }
    }

    /// The part of [`Engine::purge_orphan`] that can still be taken back,
    /// with the intent mark on the volume: nothing opens the bucket now, so
    /// what this reads of it is final. Returns the hold on the write gate the
    /// registration went under, for the rest of the removal.
    async fn withdraw_orphan_locked(
        &self,
        bucket_id: &str,
    ) -> Result<(OrphanBucket, tokio::sync::RwLockReadGuard<'_, ()>)> {
        self.close_orphan_handle(bucket_id);
        let back = || {
            Error::OperationAborted(format!(
                "bucket {bucket_id} has its name back: nothing was removed"
            ))
        };
        let live = self.platform.list_buckets().await?;
        if live.iter().any(|b| b.bucket_id == bucket_id) {
            return Err(back());
        }
        let o = self.purgeable_locked(bucket_id).await?;
        let db_path = self.vol.meta_dir().join(format!("{bucket_id}.db"));
        if o.summary.as_ref().is_some_and(|s| s.audit_pending > 0) {
            let (strict, gate, p) = (self.vol.strict(), self.gate.clone(), db_path.clone());
            let key = self.audit_key(bucket_id);
            let w = self.write_permit().await?;
            let held = self.work()?;
            let db = tokio::task::spawn_blocking(move || {
                (MetaDb::open_existing(&p, strict, gate, true, key), held)
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))?
            .0?;
            drop(w);
            let name = o
                .summary
                .as_ref()
                .and_then(|s| s.record.as_ref())
                .map(|r| r.name.clone())
                .unwrap_or_default();
            let h = BucketHandle::new(
                BucketRecord {
                    name,
                    bucket_id: bucket_id.to_string(),
                    owner_id: String::new(),
                    created_ms: 0,
                    compliance_archive: false,
                    tenant: None,
                },
                db,
            );
            let r = self.deliver_untrusted_audit(&h).await;
            h.db.close();
            r?;
        }
        // Not held while the entries were delivered: their writer passes the
        // same gate.
        let w = self.write_permit().await?;
        match self.platform.withdraw_orphan(bucket_id).await? {
            OrphanWithdrawal::Withdrawn | OrphanWithdrawal::Unknown => Ok((o, w)),
            OrphanWithdrawal::Registered => Err(back()),
        }
    }

    // ----------------------------------------------------------------- quotas

    /// Reserves `bytes` and `objects` under every quota the bucket falls
    /// under, or refuses with `QuotaExceeded`; the hold is released when
    /// dropped, after the write committed (its usage then counts) or failed.
    pub(crate) async fn reserve(
        &self,
        bucket: &str,
        bytes: u64,
        objects: u64,
    ) -> Result<QuotaHold> {
        let scopes = self.platform.quota_scopes(bucket).await?;
        if scopes.iter().all(|s| s.limits.is_unlimited()) {
            return Ok(QuotaHold::none());
        }
        let mut counted = Vec::with_capacity(scopes.len());
        for scope in scopes.into_iter().filter(|s| !s.limits.is_unlimited()) {
            let mut cells = Vec::with_capacity(scope.buckets.len());
            for b in &scope.buckets {
                match self.bucket(b).await {
                    Ok(h) => cells.push(h.db.usage()),
                    // Deleted meanwhile: it holds nothing.
                    Err(Error::NoSuchBucket) => {}
                    Err(e) => return Err(e),
                }
            }
            counted.push(Counted { scope, cells });
        }
        let alerts = self
            .quota
            .lock()
            .reserve(&counted, bytes, objects)
            .map_err(Error::QuotaExceeded)?;
        for a in &alerts {
            self.platform.quota_alert(a);
        }
        let ids = counted.into_iter().map(|c| c.scope.id).collect();
        Ok(QuotaHold::new(self.quota.clone(), ids, bytes, objects))
    }

    /// Usage of a bucket under its quotas: (bytes of all versions and
    /// incomplete uploads, versions).
    pub async fn bucket_usage(&self, bucket: &str) -> Result<(u64, u64)> {
        Ok(self.bucket(bucket).await?.db.usage().get())
    }

    // ---------------------------------------------------------------- quiesce

    /// Pauses every metadata write of this engine (writes in flight finish
    /// first, new ones wait up to 30 s, then answer 503 SlowDown),
    /// checkpoints each open bucket database and flushes the file system, so
    /// a snapshot of the volume taken while the guard lives is consistent.
    /// Reads go on. `wait` bounds the wait for the writes in flight.
    pub async fn quiesce(&self, wait: std::time::Duration) -> Result<QuiesceGuard> {
        let gate = tokio::time::timeout(wait, self.gate.clone().write_owned())
            .await
            .map_err(|_| {
                Error::ConditionalRequestConflict("writes did not drain in time".into())
            })?;
        let open: Vec<Arc<BucketHandle>> = self.buckets.lock().values().cloned().collect();
        for h in open {
            match h.db.checkpoint().await {
                Ok(()) | Err(Error::NoSuchBucket) | Err(Error::Stopped) => {}
                Err(e) => return Err(e),
            }
        }
        let vol = self.vol.root().to_path_buf();
        tokio::task::spawn_blocking(move || sync_filesystem(&vol))
            .await
            .map_err(|e| Error::Internal(e.to_string()))??;
        Ok(QuiesceGuard { _gate: gate })
    }

    /// Writes are paused (or a quiesce waits for the writes in flight).
    pub fn writes_paused(&self) -> bool {
        self.gate.try_read().is_err()
    }

    // ------------------------------------------------- lifecycle, CORS, events

    pub async fn put_bucket_lifecycle(
        &self,
        bucket: &str,
        config: Option<LifecycleConfig>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_config(bucket, ConfigChange::Lifecycle(config), None, principal)
            .await
    }

    pub async fn put_bucket_cors(
        &self,
        bucket: &str,
        config: Option<CorsConfig>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_config(bucket, ConfigChange::Cors(config), None, principal)
            .await
    }

    pub async fn put_bucket_events(
        &self,
        bucket: &str,
        config: Option<EventsConfig>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_config(bucket, ConfigChange::Events(config), None, principal)
            .await
    }

    // ------------------------------------------------- encryption, policy

    /// The id and the settings of a bucket (cached) for the per-request
    /// authorization; `None` when the bucket does not exist.
    pub async fn bucket_settings(
        &self,
        bucket: &str,
    ) -> Result<Option<(String, Arc<BucketConfig>)>> {
        match self.bucket(bucket).await {
            Ok(h) => Ok(Some((h.record.bucket_id.clone(), h.settings().await?))),
            Err(Error::NoSuchBucket) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// PutBucketEncryption / DeleteBucketEncryption / the opt-out.
    pub async fn put_bucket_encryption(
        &self,
        bucket: &str,
        setting: Option<BucketEncryption>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_security(
            bucket,
            ConfigChange::Encryption(setting),
            "s3.bucket.encryption",
            principal,
            serde_json::json!({ "encryption": setting.map(|e| e.as_str()).unwrap_or("default") }),
            None,
        )
        .await
    }

    /// Applies a change of a bucket's security settings together with its
    /// main audit entry: both commit in one transaction of the bucket
    /// database (audit D12), so a setting never applies unrecorded. The
    /// entry then goes to the host's audit log; while the log is
    /// unavailable it waits in the bucket's outbox.
    async fn change_security(
        &self,
        bucket: &str,
        change: ConfigChange,
        action: &str,
        principal: Option<&Principal>,
        details: serde_json::Value,
        cond: Option<ConfigCond>,
    ) -> Result<BucketConfig> {
        let h = self.bucket(bucket).await?;
        let ev = AuditEvent {
            action: action.to_string(),
            principal: principal.cloned(),
            bucket: bucket.to_string(),
            key: None,
            version_id: None,
            details,
        };
        let cfg = h.db.set_config_audited(change, cond, Some(ev)).await;
        h.settings_changed();
        let cfg = cfg?;
        self.deliver_audit_logged(&h).await;
        self.platform
            .bucket_updated(&h.record, &cfg, principal)
            .await?;
        Ok(cfg)
    }

    /// Delivers the audit entries the bucket's changes left in its outbox
    /// to the host's audit log, oldest first, dropping each one delivered.
    /// Stops at the first failure; the rest waits for the next delivery
    /// (the next audited change of the bucket, or the sweeper). Returns the
    /// number delivered.
    pub(crate) async fn deliver_audit(&self, h: &BucketHandle) -> Result<usize> {
        let _one = h.audit_delivery.lock().await;
        let mut delivered = 0;
        loop {
            let batch = h.db.pending_audit(64).await?;
            if batch.is_empty() {
                return Ok(delivered);
            }
            for super::meta::PendingAudit {
                seq,
                event: mut ev,
                mut seal,
            } in batch
            {
                // An entry this engine did not queue (no valid seal: a row
                // written onto the volume, a copy from elsewhere) or with
                // an action a bucket never queues reaches the log only as
                // an untrusted record of what the row said (audit S3-6-3
                // N25).
                if seal.is_none() || !OUTBOX_ACTIONS.contains(&ev.action.as_str()) {
                    let sealed = seal.take().is_some();
                    ev = AuditEvent {
                        action: "s3.volume.untrusted_audit_entry".into(),
                        principal: None,
                        bucket: h.record.name.clone(),
                        key: None,
                        version_id: None,
                        details: serde_json::json!({
                            "untrusted": true,
                            "sealed": sealed,
                            "entry": serde_json::to_value(&ev).unwrap_or_default(),
                        }),
                    };
                }
                if !ev.details.is_object() {
                    ev.details = serde_json::json!({ "details": ev.details });
                }
                // Tells a redelivery (a crash between delivery and the drop
                // of the entry) from a second change.
                ev.details["outbox"] =
                    serde_json::Value::String(format!("{}/{seq}", h.record.bucket_id));
                ev.details["source"] = serde_json::Value::String("bucket_outbox".into());
                ev.details["bucket_id"] = serde_json::Value::String(h.record.bucket_id.clone());
                self.platform
                    .audit_queued(
                        OutboxEntry {
                            bucket_id: &h.record.bucket_id,
                            seq,
                            seal: seal.as_deref(),
                        },
                        ev,
                    )
                    .await?;
                h.db.ack_audit(seq).await?;
                delivered += 1;
            }
        }
    }

    /// The key sealing the audit entries queued in this bucket's database.
    fn audit_key(&self, bucket_id: &str) -> super::meta::AuditKey {
        super::meta::AuditKey::derive(&self.platform.node_secret(), bucket_id)
    }

    /// [`Engine::deliver_audit`] after a change that already committed with
    /// its entry: a failure leaves the entry in the outbox and is logged.
    pub(super) async fn deliver_audit_logged(&self, h: &BucketHandle) {
        if let Err(e) = self.deliver_audit(h).await {
            tracing::warn!(
                bucket = %h.record.name,
                "s3: audit entries wait in the bucket outbox: {e}"
            );
        }
    }

    /// PutBucketPolicy / DeleteBucketPolicy. A policy open to everyone is
    /// refused while public access is blocked (the instance switch or the
    /// bucket's BlockPublicPolicy).
    pub async fn put_bucket_policy(
        &self,
        bucket: &str,
        policy: Option<&str>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        let h = self.bucket(bucket).await?;
        let _one = h.policy_change.lock().await;
        self.store_bucket_policy(bucket, policy, principal, None)
            .await
    }

    /// [`Self::put_bucket_policy`] in place of a policy that does not read:
    /// `PreconditionFailed`, and nothing done, when it does.
    pub async fn repair_bucket_policy(
        &self,
        bucket: &str,
        policy: Option<&str>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        let h = self.bucket(bucket).await?;
        let _one = h.policy_change.lock().await;
        let cond = Some(ConfigCond::PolicyUnreadable);
        self.store_bucket_policy(bucket, policy, principal, cond)
            .await
    }

    /// [`Self::put_bucket_policy`] for somebody who read the policy before
    /// and changes it: `None`, and nothing done, when it is not `expected`
    /// any more.
    pub async fn replace_bucket_policy(
        &self,
        bucket: &str,
        expected: Option<&str>,
        policy: Option<&str>,
        principal: Option<&Principal>,
    ) -> Result<Option<BucketConfig>> {
        let h = self.bucket(bucket).await?;
        let _one = h.policy_change.lock().await;
        let now = h.db.config().await?.policy;
        if now.as_ref().map(|p| p.text.as_str()) != expected {
            return Ok(None);
        }
        self.store_bucket_policy(bucket, policy, principal, None)
            .await
            .map(Some)
    }

    async fn store_bucket_policy(
        &self,
        bucket: &str,
        policy: Option<&str>,
        principal: Option<&Principal>,
        cond: Option<ConfigCond>,
    ) -> Result<BucketConfig> {
        let policy = match policy {
            None => None,
            Some(text) => {
                let parsed = crate::policy::Policy::parse(text, PolicyKind::Bucket(bucket))
                    .map_err(Error::MalformedPolicy)?;
                // Names become ids (a rename keeps the meaning); a principal
                // this instance does not know is refused.
                let bindings = self
                    .platform
                    .bind_principals(&parsed.named_principals())
                    .await?;
                let p = StoredPolicy {
                    text: text.to_string(),
                    parsed: Arc::new(parsed.bind(bindings).map_err(Error::MalformedPolicy)?),
                };
                if p.parsed.is_public() {
                    // Only the Public Access Block is read: a stored policy
                    // that no longer parses must not block its replacement.
                    let h = self.bucket(bucket).await?;
                    let stored = h.db.read(super::meta::load_public_access_block).await?;
                    let pab = PublicAccessBlock::effective(
                        stored,
                        self.platform.security().block_public_access,
                    );
                    if pab.block_public_policy {
                        return Err(Error::AccessDenied(
                            "Public access is blocked: a policy granting access to everyone (Principal \"*\") is not allowed."
                                .into(),
                        ));
                    }
                }
                Some(p)
            }
        };
        let details = serde_json::json!({
            "policy": policy.as_ref().map(|p| p.text.as_str()),
        });
        self.change_security(
            bucket,
            ConfigChange::Policy(policy),
            "s3.bucket.policy",
            principal,
            details,
            cond,
        )
        .await
    }

    /// PutPublicAccessBlock / DeletePublicAccessBlock.
    pub async fn put_public_access_block(
        &self,
        bucket: &str,
        pab: Option<PublicAccessBlock>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_security(
            bucket,
            ConfigChange::PublicAccessBlock(pab),
            "s3.bucket.public_access_block",
            principal,
            serde_json::json!({ "public_access_block": pab }),
            None,
        )
        .await
    }

    /// The CORS rules of a bucket (cached), for preflight and responses.
    pub async fn cors_of(&self, bucket: &str) -> Result<Option<CorsConfig>> {
        let h = self.bucket(bucket).await?;
        Ok(h.settings().await?.cors.clone())
    }

    /// The oldest undelivered object events of a bucket, at most `limit`.
    pub async fn pending_events(&self, bucket: &str, limit: usize) -> Result<Vec<ObjectEvent>> {
        self.bucket(bucket).await?.db.pending_events(limit).await
    }

    pub async fn pending_event_count(&self, bucket: &str) -> Result<u64> {
        self.bucket(bucket).await?.db.pending_event_count().await
    }

    /// Acknowledges delivery of the events up to `seq` (they are dropped).
    pub async fn ack_events(&self, bucket: &str, seq: i64) -> Result<()> {
        self.bucket(bucket).await?.db.ack_events(seq).await
    }

    /// `x-amz-expiration` of a current version.
    async fn expiration_of(
        h: &BucketHandle,
        key: &str,
        tags: &Tags,
        size: u64,
        last_modified_ms: i64,
    ) -> Option<(i64, String)> {
        let cfg = h.settings().await.ok()?;
        if cfg.keeping.is_some() {
            return None;
        }
        let lc = cfg.lifecycle.as_ref()?;
        lc.expiration_of(key, tags, size, last_modified_ms)
            .map(|(d, id)| (d, id.to_string()))
    }

    /// One lifecycle pass over a bucket at time `now` (the rules' clock;
    /// retention is always judged on the wall clock). Every removal goes
    /// through the writer's lock check like a client's delete: a version
    /// under retention or legal hold is counted in `kept_locked` and stays.
    /// Each removal is an access-log record; a non-empty pass is one entry
    /// of the main audit log.
    pub async fn apply_lifecycle(&self, bucket: &str, now: i64) -> Result<LifecycleReport> {
        let h = self.bucket(bucket).await?;
        let mut report = LifecycleReport::default();
        let settings = h.settings().await?;
        let Some(mut lc) = settings.lifecycle.clone() else {
            return Ok(report);
        };
        if settings.keeping.is_some() {
            // How long the current files stay is set apart from the rules.
            for rule in &mut lc.rules {
                rule.expiration = rule
                    .expiration
                    .take()
                    .filter(|e| e.expired_object_delete_marker.is_some());
            }
        }
        let res = self.lifecycle_pass(&h, &lc, now, &mut report).await;
        if !report.is_empty() {
            let ev = AuditEvent {
                action: "s3.lifecycle.apply".into(),
                principal: None,
                bucket: bucket.to_string(),
                key: None,
                version_id: None,
                details: serde_json::json!({
                    "expired": report.expired,
                    "noncurrent": report.noncurrent,
                    "expired_delete_markers": report.markers,
                    "aborted_uploads": report.aborted,
                    "bytes": report.bytes,
                    "kept_locked": report.kept_locked,
                    "interrupted": report.interrupted,
                }),
            };
            self.platform.audit(ev).await?;
        }
        res.map(|_| report)
    }

    async fn lifecycle_pass(
        &self,
        h: &Arc<BucketHandle>,
        lc: &LifecycleConfig,
        now: i64,
        report: &mut LifecycleReport,
    ) -> Result<()> {
        for rule in lc.rules.iter().filter(|r| r.enabled) {
            let rule = Arc::new(rule.clone());
            let prefix = rule.key_prefix().to_string();
            let end = successor(&prefix);
            if let Some(e) = &rule.expiration {
                // Current versions written at or before `cutoff` are due.
                let cutoff = match (e.days, e.date_ms) {
                    (Some(d), _) => Some(started_by(now, d)),
                    (None, Some(date)) if date <= now => Some(i64::MAX),
                    _ => None,
                };
                if let Some(cutoff) = cutoff {
                    let sql = "SELECT key, seq FROM current WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) \
                               AND key > ?3 AND last_modified_ms <= ?4 ORDER BY key LIMIT 1000";
                    let mut after = String::new();
                    loop {
                        let binds = vec![
                            Value::from(prefix.clone()),
                            end.clone().map_or(Value::Null, Value::from),
                            Value::from(after.clone()),
                            Value::from(cutoff),
                        ];
                        let rows = Self::lifecycle_rows(h, sql, binds).await?;
                        let Some(last) = rows.last() else { break };
                        after = last.0.clone();
                        let full = rows.len() == 1000;
                        for (key, seq) in rows {
                            let t = LifecycleTarget::Current {
                                key,
                                seq,
                                rule: rule.clone(),
                                at: now,
                            };
                            if !self.lifecycle_one(h, t, report).await? {
                                return Ok(());
                            }
                        }
                        if !full {
                            break;
                        }
                    }
                }
            }
            if let Some(n) = &rule.noncurrent {
                let cutoff = started_by(now, n.days);
                let sql =
                    "SELECT key, seq FROM versions WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) \
                           AND (key, seq) > (?3, ?4) AND is_latest = 0 \
                           AND COALESCE(noncurrent_since_ms, last_modified_ms) <= ?5 \
                           ORDER BY key, seq LIMIT 1000";
                let (mut after, mut after_seq) = (String::new(), -1i64);
                loop {
                    let binds = vec![
                        Value::from(prefix.clone()),
                        end.clone().map_or(Value::Null, Value::from),
                        Value::from(after.clone()),
                        Value::from(after_seq),
                        Value::from(cutoff),
                    ];
                    let rows = Self::lifecycle_rows(h, sql, binds).await?;
                    let Some(last) = rows.last() else { break };
                    (after, after_seq) = last.clone();
                    let full = rows.len() == 1000;
                    for (key, seq) in rows {
                        let t = LifecycleTarget::Noncurrent {
                            key,
                            seq,
                            rule: rule.clone(),
                            at: now,
                        };
                        if !self.lifecycle_one(h, t, report).await? {
                            return Ok(());
                        }
                    }
                    if !full {
                        break;
                    }
                }
            }
            if rule.expires_markers() {
                let sql = "SELECT v.key, v.seq FROM versions v WHERE v.key >= ?1 \
                           AND (?2 IS NULL OR v.key < ?2) AND v.key > ?3 \
                           AND v.is_latest = 1 AND v.is_delete_marker = 1 \
                           AND NOT EXISTS (SELECT 1 FROM versions w WHERE w.key = v.key AND w.seq <> v.seq) \
                           ORDER BY v.key LIMIT 1000";
                let mut after = String::new();
                loop {
                    let binds = vec![
                        Value::from(prefix.clone()),
                        end.clone().map_or(Value::Null, Value::from),
                        Value::from(after.clone()),
                    ];
                    let rows = Self::lifecycle_rows(h, sql, binds).await?;
                    let Some(last) = rows.last() else { break };
                    after = last.0.clone();
                    let full = rows.len() == 1000;
                    for (key, seq) in rows {
                        let t = LifecycleTarget::ExpiredMarker {
                            key,
                            seq,
                            rule: rule.clone(),
                        };
                        if !self.lifecycle_one(h, t, report).await? {
                            return Ok(());
                        }
                    }
                    if !full {
                        break;
                    }
                }
            }
            if let Some(d) = rule.abort_mpu_days {
                if !self
                    .lifecycle_abort(h, &rule, &prefix, &end, started_by(now, d), report)
                    .await?
                {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// A page of (key, seq) for a lifecycle scan.
    async fn lifecycle_rows(
        h: &Arc<BucketHandle>,
        sql: &'static str,
        binds: Vec<Value>,
    ) -> Result<Vec<(String, i64)>> {
        h.db.read(move |c| {
            let mut st = c.prepare_cached(sql)?;
            let rows = st.query_map(rusqlite::params_from_iter(binds), |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    /// One lifecycle removal with its access-log record. `false` = the
    /// access log is full: the pass stops (the next one continues).
    async fn lifecycle_one(
        &self,
        h: &Arc<BucketHandle>,
        target: LifecycleTarget,
        report: &mut LifecycleReport,
    ) -> Result<bool> {
        if !self.platform.access_admit() {
            report.interrupted = true;
            return Ok(false);
        }
        let (key, kind) = match &target {
            LifecycleTarget::Current { key, .. } => (key.clone(), 0),
            LifecycleTarget::Noncurrent { key, .. } => (key.clone(), 1),
            LifecycleTarget::ExpiredMarker { key, .. } => (key.clone(), 2),
        };
        match h.db.lifecycle_remove(target).await {
            Ok(None) => {}
            Ok(Some(r)) => {
                if let Some(old) = &r.removed {
                    self.remove_data(h, old);
                }
                match kind {
                    0 => report.expired += 1,
                    1 => report.noncurrent += 1,
                    _ => report.markers += 1,
                }
                report.bytes += r.bytes;
                self.lifecycle_record(h, "LifecycleExpiration", &key, r.bytes);
            }
            Err(Error::AccessDenied(_)) => report.kept_locked += 1,
            Err(e) => return Err(e),
        }
        Ok(true)
    }

    /// Aborts the incomplete uploads under `prefix` initiated at or before
    /// `cutoff`. `false` = the access log is full.
    #[allow(clippy::too_many_arguments)]
    async fn lifecycle_abort(
        &self,
        h: &Arc<BucketHandle>,
        _rule: &LifecycleRule,
        prefix: &str,
        end: &Option<String>,
        cutoff: i64,
        report: &mut LifecycleReport,
    ) -> Result<bool> {
        let (p, e) = (prefix.to_string(), end.clone());
        let uploads: Vec<(String, String)> =
            h.db.read(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT upload_id, key FROM uploads WHERE state = 0 AND initiated_ms <= ?3 \
                    AND key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY initiated_ms",
                )?;
                let rows = st.query_map(rusqlite::params![p, e, cutoff], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;
        for (upload_id, key) in uploads {
            if !self.platform.access_admit() {
                report.interrupted = true;
                return Ok(false);
            }
            match h.db.abort_upload(upload_id.clone()).await {
                Ok(parts) => {
                    self.vol
                        .remove_later(self.vol.upload_dir(&h.record.bucket_id, &upload_id)?);
                    let bytes: u64 = parts.iter().map(|p| p.size).sum();
                    report.aborted += 1;
                    report.bytes += bytes;
                    self.lifecycle_record(h, "LifecycleAbortMultipartUpload", &key, bytes);
                }
                // Completed or aborted meanwhile, or being completed.
                Err(Error::NoSuchUpload | Error::ConditionalRequestConflict(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    pub(super) fn lifecycle_record(
        &self,
        h: &BucketHandle,
        operation: &str,
        key: &str,
        bytes: u64,
    ) {
        self.platform.record_access(AccessRecord {
            time_ms: now_ms(),
            request_id: random_hex(8).to_uppercase(),
            access_key: None,
            owner_id: None,
            operation: Some(operation.to_string()),
            bucket: Some(h.record.name.clone()),
            key: Some(key.to_string()),
            status: 200,
            error_code: None,
            bytes_in: 0,
            bytes_out: bytes,
            duration_us: 0,
            remote_ip: None,
            user_agent: Some("tentaflow-s3/lifecycle".into()),
            session_parent: None,
            session_name: None,
            session_issued: None,
            forwarded_by: None,
        });
    }

    /// Runs the lifecycle of every bucket once a day (checked hourly) until
    /// the engine closes. The host spawns it and aborts it on shutdown.
    pub async fn run_lifecycle(self: Arc<Self>) {
        let mut done: HashMap<String, i64> = HashMap::new();
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if self.works.closed() {
                return;
            }
            let today = super::lifecycle::floor_midnight(now_ms());
            let buckets = match self.platform.list_buckets().await {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(error = %e, "s3 lifecycle: bucket list failed");
                    continue;
                }
            };
            for b in buckets {
                if done.get(&b.bucket_id).is_some_and(|d| *d >= today) {
                    continue;
                }
                match self.apply_lifecycle(&b.name, now_ms()).await {
                    Ok(r) if r.interrupted => {}
                    Ok(_) => {
                        done.insert(b.bucket_id, today);
                    }
                    Err(Error::NoSuchBucket) => {}
                    Err(e) => tracing::warn!(bucket = %b.name, error = %e, "s3 lifecycle failed"),
                }
            }
        }
    }

    /// Looks at the files of a bucket nobody has looked at (stored by a build
    /// that did not) and says what they are. Reads the two ends of each, one
    /// file after another. Returns how many it recognised or could not.
    pub async fn recognise_bucket(&self, bucket: &str) -> Result<u64> {
        const PAGE: usize = 200;
        let h = self.bucket(bucket).await?;
        let bucket_id = h.record.bucket_id.clone();
        let mut after = (String::new(), 0i64);
        let mut looked = 0;
        loop {
            let from = after.clone();
            let page =
                h.db.read(move |c| super::meta::unseen(c, &from, PAGE))
                    .await?;
            let Some(last) = page.last() else {
                return Ok(looked);
            };
            after = (last.key.clone(), last.seq);
            let mut found = Vec::with_capacity(page.len());
            for rec in page {
                // A stopped engine gives the volume away.
                let _work = self.work()?;
                match self.class_of(&bucket_id, &rec).await {
                    Ok(class) => found.push(Classified {
                        key: rec.key,
                        seq: rec.seq,
                        class,
                    }),
                    Err(e) => tracing::warn!(%bucket, key = %rec.key, "s3: not recognised: {e}"),
                }
            }
            looked += found.len() as u64;
            h.db.classify(found).await?;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Whether the bucket has files nobody has looked at yet.
    pub async fn has_unlooked(&self, bucket: &str) -> Result<bool> {
        match self.bucket(bucket).await {
            Ok(h) => h.db.read(super::meta::has_unseen).await,
            Err(Error::NoSuchBucket) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn class_of(&self, bucket_id: &str, rec: &ObjectRecord) -> Result<Class> {
        if rec
            .sse
            .as_ref()
            .is_some_and(|s| s.mode == SseMode::Customer)
        {
            return Ok(Class::unreadable(&rec.key));
        }
        let key = self.read_key(bucket_id, rec, None).await?;
        let ends = read_ends(rec.size, |from, to| {
            self.read_stream(bucket_id, rec, from, to, key.clone())
        })
        .await?;
        classify(ends, rec.key.clone()).await
    }

    /// Goes through the files nobody has looked at, once an hour, until the
    /// engine closes. The host spawns it and aborts it on shutdown.
    pub async fn run_recognition(self: Arc<Self>) {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            if self.works.closed() {
                return;
            }
            let buckets = match self.platform.list_buckets().await {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(error = %e, "s3: recognition: bucket list failed");
                    continue;
                }
            };
            for b in buckets {
                match self.recognise_bucket(&b.name).await {
                    Ok(_) | Err(Error::NoSuchBucket | Error::Stopped) => {}
                    Err(e) => tracing::warn!(bucket = %b.name, "s3: recognition stopped: {e}"),
                }
            }
        }
    }

    // ---------------------------------------------------------------- objects

    /// Streams `body` to a new file and verifies length and checksums.
    /// The file is removed on any error, so a rejected body leaves nothing.
    /// With the data comes what the sender said of it, when it said anything.
    /// `name`: the key of an object written whole, to say what it is.
    #[allow(clippy::too_many_arguments)]
    async fn receive(
        &self,
        tmp: PathBuf,
        file: std::fs::File,
        body: BodyStream,
        content_length: Option<u64>,
        content_md5: Option<String>,
        mut ck: ChecksumRequest,
        default_alg: Option<ChecksumAlgorithm>,
        extra: Option<ChecksumAlgorithm>,
        seal: Option<SegmentSealer>,
        name: Option<&str>,
    ) -> Result<(WriteOutcome, Option<Checked>)> {
        let _body = self.bodies.clone();
        let res = async {
            let want_md5 = match &content_md5 {
                Some(s) => {
                    let raw = checksum::unb64(s).filter(|r| r.len() == 16);
                    Some(raw.ok_or_else(|| {
                        Error::InvalidDigest("Content-MD5 is not a base64 MD5".into())
                    })?)
                }
                None => None,
            };
            let alg = ck.algorithm.or(default_alg);
            // A value that cannot be a checksum of this algorithm cannot
            // match the body either: BadDigest before the body is read.
            if let (Some(a), Some(v)) = (alg, &ck.expected) {
                if checksum::unb64(v).map(|r| r.len()) != Some(a.raw_len()) {
                    return Err(Checked::malformed(a, v));
                }
            }
            let out = write_body(
                body,
                file,
                alg,
                extra,
                content_length,
                self.vol.strict(),
                seal,
                name.map(str::to_string),
            )
            .await?;
            let mut checked = None;
            if let Some(m) = want_md5 {
                let (claimed, computed) = (hex::encode(m), checksum::md5_hex(&out.md5));
                checked = Some(Checked::hex(transfer::MD5, &claimed, &computed)?);
            }
            if let Some((a, raw)) = &out.checksum {
                let claimed = match ck.trailer.take() {
                    Some(read) => Some(read().ok_or_else(|| {
                        Error::InvalidRequest(format!(
                            "trailer {} declared but not received",
                            a.header_name()
                        ))
                    })?),
                    None => ck.expected.clone(),
                };
                if let Some(c) = claimed {
                    checked = Some(Checked::header(*a, &c, raw)?);
                }
            }
            Ok((out, checked))
        }
        .await;
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }

    pub async fn put_object(
        &self,
        bucket: &str,
        key: &str,
        body: BodyStream,
        p: PutParams,
    ) -> Result<PutOutcome> {
        validate_key(key)?;
        let h = self.bucket(bucket).await?;
        let sent = Sent::new(key, p.content_length, Some(&p.meta), p.actor.as_deref());
        let out = self.store_object(&h, key, body, p).await;
        self.note_refused(&h, sent, out).await
    }

    async fn store_object(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        body: BodyStream,
        p: PutParams,
    ) -> Result<PutOutcome> {
        let bucket = h.record.name.as_str();
        let settings = h.settings().await?;
        settings.check_name(key)?;
        settings.check_meta(&p.meta)?;
        let rules = settings.transfer();
        let source = rules.source(&p.meta)?;
        let claimed = source.sha256.is_some() || p.content_md5.is_some() || p.checksum.is_claimed();
        if rules.checksum_required && !claimed {
            return Err(Error::ChecksumMissing);
        }
        let known = source.sha256.clone().or_else(|| p.checksum.sha256());
        self.refuse_repeated(h, rules, &source, known).await?;
        if p.lock.wants_compliance() {
            self.require_compliance_archive(h).await?;
        }
        let enc = self.new_data_key(h, &p.sse).await?;
        let seal = enc
            .as_ref()
            .map(|(dek, _)| SegmentSealer::new(dek, 0))
            .transpose()?;
        let declared = p.content_length.unwrap_or(0);
        let _hold = self.reserve(bucket, declared, 1).await?;
        let (tmp, file) = self.vol.create_tmp()?;
        let (out, checked) = self
            .receive(
                tmp.clone(),
                file,
                body,
                p.content_length,
                p.content_md5,
                p.checksum,
                Some(ChecksumAlgorithm::Crc64Nvme),
                own_sha256(enc.as_ref())
                    .or_else(|| source.sha256.as_ref().map(|_| ChecksumAlgorithm::Sha256)),
                seal,
                Some(key),
            )
            .await?;
        let checked = match compared_with(&source, computed_sha256(&out).as_deref()) {
            Ok(c) => c.or(checked),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        // A body without a declared length is checked once its size is known.
        let _more = match self
            .reserve(bucket, out.size.saturating_sub(declared), 0)
            .await
        {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        let data_id = random_hex(16);
        let dest = self.vol.data_path(&h.record.bucket_id, &data_id, false)?;
        if let Err(e) = self.vol.place_file(&tmp, &dest).await {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let rec = ObjectRecord {
            key: key.to_string(),
            seq: 0,
            version_id: "null".into(),
            size: out.size,
            etag: version_etag(enc.as_ref(), &out.md5),
            last_modified_ms: now_ms(),
            data_id: Some(data_id),
            segments: None,
            part_checksums: None,
            meta: p.meta,
            checksum: out.checksum.as_ref().map(|(a, raw)| StoredChecksum {
                algorithm: a.as_str().into(),
                checksum_type: ChecksumType::FullObject.as_str().into(),
                value: checksum::b64(raw),
            }),
            is_latest: true,
            is_delete_marker: false,
            retention: None,
            legal_hold: false,
            tags: p.tags,
            class: out.class,
            sha256: stored_sha256(enc.as_ref(), &out),
            sse: enc.map(|(_, r)| r),
        };
        let origin = Origin {
            checked,
            ..Origin::new(Via::Put, p.actor.as_deref())
        };
        self.commit(h, rec, p.cond, p.lock, origin, Some(dest))
            .await
    }

    /// Refuses a file the bucket has already, when its sender says its
    /// SHA-256 before the data. The writer asks once more when it is stored.
    async fn refuse_repeated(
        &self,
        h: &Arc<BucketHandle>,
        rules: TransferRules,
        source: &Source,
        sha256: Option<String>,
    ) -> Result<()> {
        if sha256.is_none() || rules == TransferRules::default() {
            return Ok(());
        }
        let id = source.id.clone();
        let there =
            h.db.read(move |c| transfer::repeated(c, &rules, id.as_deref(), sha256.as_deref()))
                .await?;
        there.map_or(Ok(()), |t| Err(Error::AlreadyStored(Box::new(t))))
    }

    /// Writes down why a file was not taken, when that is about its checksum
    /// or because the bucket has it. The sender gets the refusal also when
    /// that fails.
    async fn note_refused<T>(
        &self,
        h: &Arc<BucketHandle>,
        sent: Sent,
        out: Result<T>,
    ) -> Result<T> {
        let mut line = Transfer {
            id: 0,
            time_ms: now_ms(),
            key: sent.key,
            size: sent.size,
            outcome: Outcome::Missing,
            algorithm: None,
            claimed: None,
            computed: None,
            source_id: sent.source_id,
            actor: sent.actor,
            part: sent.part,
            version_id: None,
            stored_as: None,
        };
        let mut audit = None;
        match &out {
            Err(Error::ChecksumMissing) => {}
            Err(Error::AlreadyStored(there)) => {
                line.outcome = Outcome::Repeated;
                line.version_id = Some(there.version_id.clone());
                line.stored_as = Some(there.key.clone());
            }
            Err(Error::ChecksumMismatch(c)) => {
                line.outcome = Outcome::Mismatch;
                line.algorithm = Some(c.algorithm.to_string());
                line.claimed = Some(c.claimed.clone());
                line.computed = c.computed.clone();
                audit = Some(AuditEvent {
                    action: TRANSFER_REFUSED.into(),
                    principal: line.actor.clone().map(|owner_id| Principal {
                        owner_id,
                        ..Default::default()
                    }),
                    bucket: h.record.name.clone(),
                    key: Some(line.key.clone()),
                    version_id: None,
                    details: serde_json::json!({
                        "source_id": line.source_id,
                        "part": line.part,
                        "algorithm": line.algorithm,
                        "claimed": line.claimed,
                        "computed": line.computed,
                    }),
                });
            }
            _ => return out,
        }
        let rejected = audit.is_some();
        match h.db.note_transfer(line, audit).await {
            Ok(()) if rejected => self.deliver_audit_logged(h).await,
            Ok(()) => {}
            Err(e) => tracing::error!(
                bucket = %h.record.name,
                "s3: a refused file is missing in the transfer journal: {e}"
            ),
        }
        out
    }

    /// The transfer journal of a bucket, a page at a time.
    pub async fn transfers(&self, bucket: &str, q: transfer::Lines) -> Result<transfer::Page> {
        let h = self.bucket(bucket).await?;
        h.db.read(move |c| transfer::page(c, &q)).await
    }

    /// Files refused since then because they were not what their sender said.
    pub async fn damaged_since(&self, bucket: &str, time_ms: i64) -> Result<u64> {
        let h = self.bucket(bucket).await?;
        h.db.read(move |c| transfer::damaged_since(c, time_ms))
            .await
    }

    // ---------------------------------------------------- SHA-256 afterwards

    /// How many files of the bucket have no SHA-256, and how much there is to
    /// read for it.
    pub async fn unsummed(&self, bucket: &str) -> Result<Unsummed> {
        self.bucket(bucket).await?.db.read(transfer::unsummed).await
    }

    /// Begins to compute the SHA-256 of the older files that have none, or
    /// stops doing it. What was computed stays, so beginning again goes on.
    pub async fn sum_older(&self, bucket: &str, on: bool) -> Result<()> {
        let h = self.bucket(bucket).await?;
        h.db.sum_everything(on).await?;
        if on {
            self.sum_soon(&h.record.name);
        }
        Ok(())
    }

    fn sum_soon(&self, bucket: &str) {
        self.to_sum.lock().insert(bucket.to_string());
        self.summing.notify_one();
    }

    /// Computes the SHA-256 of files that have none: of those put together of
    /// parts soon afterwards, of the older ones when somebody asked. Drops
    /// old lines of the transfer journals too. Runs until the engine closes;
    /// the host spawns it and aborts it on shutdown.
    pub async fn run_sums(self: Arc<Self>) {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            let hourly = tokio::select! {
                _ = tick.tick() => true,
                _ = self.summing.notified() => false,
            };
            if self.works.closed() {
                return;
            }
            let mut buckets = std::mem::take(&mut *self.to_sum.lock());
            if hourly {
                match self.platform.list_buckets().await {
                    Ok(all) => buckets.extend(all.into_iter().map(|b| b.name)),
                    Err(e) => tracing::warn!("s3: checksums: bucket list failed: {e}"),
                }
            }
            for name in buckets {
                if hourly {
                    if let Ok(h) = self.bucket(&name).await {
                        let kept = h.db.forget_transfers(now_ms() - transfer::KEPT_MS).await;
                        if let Err(e) = kept {
                            tracing::warn!(bucket = %name, "s3: transfer journal not shortened: {e}");
                        }
                    }
                }
                match self.sum_bucket(&name).await {
                    Ok(()) | Err(Error::NoSuchBucket | Error::Stopped) => {}
                    Err(e) => tracing::warn!(bucket = %name, "s3: checksums stopped: {e}"),
                }
            }
        }
    }

    /// One file after another. A file that does not read is passed over and
    /// tried again another time.
    pub(crate) async fn sum_bucket(&self, bucket: &str) -> Result<()> {
        let h = self.bucket(bucket).await?;
        let everything = h.db.read(transfer::sums_from).await? == 0;
        let mut after = 0;
        while let Some((key, seq)) =
            h.db.read(move |c| transfer::next_unsummed(c, after))
                .await?
        {
            after = seq;
            // A stopped engine gives the volume away.
            let _work = self.work()?;
            match self.sum_in_background(&h, &key, seq, false).await {
                Ok(Some(sum)) => h.db.summed(key, seq, sum).await?,
                Ok(None) => {}
                Err(Error::Stopped) => return Err(Error::Stopped),
                Err(e) => tracing::warn!(%bucket, %key, "s3: checksum not computed: {e}"),
            }
        }
        if everything {
            h.db.sums_done(after).await?;
        }
        Ok(())
    }

    /// Steps back for the requests after a read of its own that began then: one
    /// block is always on the way already, so this never waits for them, it only
    /// leaves them most of the disk. `own`: so many of the counted bodies belong
    /// to the reader itself.
    pub(crate) async fn give_way(&self, began: std::time::Instant, own: usize) -> Result<()> {
        if self.works.closed() {
            return Err(Error::Stopped);
        }
        if Arc::strong_count(&self.bodies) > 1 + own {
            tokio::time::sleep(began.elapsed() * 4).await;
        }
        Ok(())
    }

    /// The SHA-256 of a version, computed now when it is not known.
    pub(crate) async fn sum_of(
        &self,
        h: &Arc<BucketHandle>,
        rec: &ObjectRecord,
    ) -> Result<Option<String>> {
        if rec.sha256.is_some() {
            return Ok(rec.sha256.clone());
        }
        let sum = self.sum_in_background(h, &rec.key, rec.seq, true).await?;
        if let Some(sum) = &sum {
            h.db.summed(rec.key.clone(), rec.seq, sum.clone()).await?;
        }
        Ok(sum)
    }

    /// `None`: the version is gone, or nobody wants its checksum any more.
    /// `anyway`: somebody does.
    async fn sum_in_background(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        seq: i64,
        anyway: bool,
    ) -> Result<Option<String>> {
        /// So many blocks between two looks whether it is still wanted.
        const LOOKS_EVERY: u64 = 256;
        let name = key.to_string();
        let rec =
            h.db.read(move |c| super::meta::get_seq(c, &name, seq))
                .await?;
        let Some(rec) = rec else {
            return Ok(None);
        };
        let bucket_id = &h.record.bucket_id;
        let key = self.read_key(bucket_id, &rec, None).await?;
        let mut stream = self.read_stream(bucket_id, &rec, 0, rec.size, key)?;
        let mut sum = <sha2::Sha256 as sha2::Digest>::new();
        let mut blocks = 0;
        loop {
            let began = std::time::Instant::now();
            let Some(block) = futures::StreamExt::next(&mut stream).await else {
                return Ok(Some(hex::encode(sha2::Digest::finalize(sum))));
            };
            sha2::Digest::update(&mut sum, &block?);
            blocks += 1;
            if !anyway && blocks % LOOKS_EVERY == 0 && h.db.read(transfer::sums_from).await? > seq {
                return Ok(None);
            }
            self.give_way(began, 0).await?;
        }
    }

    /// Commits a version whose data is already placed; on refusal the placed
    /// data is removed, on success the replaced data is.
    async fn commit(
        &self,
        h: &BucketHandle,
        rec: ObjectRecord,
        cond: WriteCond,
        lock: LockRequest,
        origin: Origin,
        placed: Option<PathBuf>,
    ) -> Result<PutOutcome> {
        let mut outcome = PutOutcome {
            etag: rec.etag.clone(),
            size: rec.size,
            checksum: rec.checksum.clone(),
            last_modified_ms: rec.last_modified_ms,
            version_id: None,
            expiration: Self::expiration_of(h, &rec.key, &rec.tags, rec.size, rec.last_modified_ms)
                .await,
            sse: rec.sse.as_ref().map(|s| s.mode),
        };
        #[cfg(test)]
        if failpoints::crash_before_commit() {
            return Err(Error::Internal(
                "failpoint: crash before metadata commit".into(),
            ));
        }
        match h.db.put(rec, cond, lock, origin).await {
            Ok(r) => {
                if let Some(old) = &r.replaced {
                    self.remove_data(h, old);
                }
                outcome.version_id = reported_version(&r);
                Ok(outcome)
            }
            Err(e) => {
                if let Some(p) = placed {
                    let _ = std::fs::remove_file(&p);
                }
                Err(e)
            }
        }
    }

    pub(super) fn remove_data(&self, h: &BucketHandle, old: &DataRef) {
        match self
            .vol
            .data_path(&h.record.bucket_id, &old.data_id, old.multipart)
        {
            Ok(p) => self.vol.remove_later(p),
            Err(e) => tracing::error!(bucket = %h.record.name, "s3: data not removed: {e}"),
        }
    }

    /// Plan decision P4: COMPLIANCE retention only in a bucket the host marked
    /// as an archive without personal data. Asked fresh from the platform, not
    /// from the cached handle, so a cleared mark takes effect at once.
    async fn require_compliance_archive(&self, h: &BucketHandle) -> Result<()> {
        // The mark of this bucket, not of one that has its name by now.
        let rec = self
            .platform
            .get_bucket(&h.record.name)
            .await?
            .filter(|r| r.bucket_id == h.record.bucket_id)
            .ok_or(Error::NoSuchBucket)?;
        if rec.compliance_archive {
            return Ok(());
        }
        Err(Error::InvalidRequest(
            "COMPLIANCE retention is allowed only in a bucket marked as an archive without \
             personal data (it cannot be shortened, so it would block erasure requests). Use \
             GOVERNANCE, or ask an administrator to mark the bucket as such an archive."
                .into(),
        ))
    }

    /// The data key and its record for a new version or upload (plan §7.6).
    async fn new_data_key(
        &self,
        h: &BucketHandle,
        req: &SseRequest,
    ) -> Result<Option<(Dek, SseRecord)>> {
        let bucket_id = &h.record.bucket_id;
        match req {
            SseRequest::Customer(ck) => {
                let dek = Dek::random()?;
                let wrapped = ck.wrap(bucket_id, &dek)?;
                let rec = SseRecord {
                    mode: SseMode::Customer,
                    key_check: Some(ck.key_check(bucket_id, &wrapped)),
                    wrapped_dek: wrapped,
                    kek_id: None,
                    parts: None,
                };
                return Ok(Some((dek, rec)));
            }
            SseRequest::S3 => {}
            SseRequest::Default => {
                if !encrypts_by_default(h.settings().await?.encryption) {
                    return Ok(None);
                }
            }
        }
        let kek = self.platform.kek(None).await?;
        let dek = Dek::random()?;
        let wrapped = sse::wrap_with_kek(&kek.key, &kek.id, bucket_id, &dek)?;
        Ok(Some((
            dek,
            SseRecord {
                mode: SseMode::S3,
                wrapped_dek: wrapped,
                kek_id: Some(kek.id),
                key_check: None,
                parts: None,
            },
        )))
    }

    /// The data key of a stored version or upload: SSE-C needs the
    /// customer's key, SSE-S3 refuses one.
    async fn stored_data_key(
        &self,
        bucket_id: &str,
        rec: &SseRecord,
        ck: Option<&CustomerKey>,
    ) -> Result<Dek> {
        match rec.mode {
            SseMode::Customer => ck.ok_or_else(needs_customer_key)?.unwrap(bucket_id, rec),
            SseMode::S3 => {
                if ck.is_some() {
                    return Err(not_applicable());
                }
                let id = rec
                    .kek_id
                    .as_deref()
                    .ok_or_else(|| Error::Internal("an SSE-S3 version names no KEK".into()))?;
                let kek = self.platform.kek(Some(id)).await?;
                sse::unwrap_with_kek(&kek.key, id, bucket_id, &rec.wrapped_dek)
            }
        }
    }

    /// The key to read a version with; `None` for one stored in plain.
    pub(crate) async fn read_key(
        &self,
        bucket_id: &str,
        rec: &ObjectRecord,
        ck: Option<&CustomerKey>,
    ) -> Result<Option<Arc<ReadKey>>> {
        let Some(s) = &rec.sse else {
            if ck.is_some() {
                return Err(not_applicable());
            }
            return Ok(None);
        };
        let dek = self.stored_data_key(bucket_id, s, ck).await?;
        let parts = match (&s.parts, &rec.segments) {
            (Some(p), Some(seg)) if p.len() == seg.len() => p.clone(),
            (None, None) => vec![0],
            _ => {
                tracing::error!(key = %rec.key, "s3: encryption metadata does not match the segments");
                return Err(Error::Internal(
                    "encryption metadata does not match the object's segments".into(),
                ));
            }
        };
        Ok(Some(Arc::new(ReadKey { dek, parts })))
    }

    /// Re-wraps the data keys of every SSE-S3 version and upload of a bucket
    /// that a retired KEK wrapped with the current KEK (rotation, plan §7.6).
    /// Reads no object data. A data key that does not open (a damaged row)
    /// is skipped and counted, the others are still moved: one bad row never
    /// keeps a whole bucket under the old KEK.
    pub async fn rewrap_bucket(&self, bucket: &str, retired_kek: &str) -> Result<RewrapReport> {
        const BATCH: usize = 256;
        let h = self.bucket(bucket).await?;
        let bucket_id = h.record.bucket_id.clone();
        let old = self.platform.kek(Some(retired_kek)).await?;
        let new = self.platform.kek(None).await?;
        let mut report = RewrapReport::default();
        if new.id == old.id {
            return Ok(report);
        }
        // Rows at or before the cursor were handled (or skipped) already.
        let mut after: Option<(String, i64)> = None;
        loop {
            let old_id = old.id.clone();
            let from = after.clone();
            let rows: Vec<(String, i64, Vec<u8>)> =
                h.db.read(move |c| {
                    let (k, q) = match from {
                        Some((k, q)) => (Some(k), q),
                        None => (None, 0),
                    };
                    let mut st = c.prepare_cached(
                        "SELECT key, seq, sse_wrapped_dek FROM versions \
                         WHERE sse_kek_id = ?1 AND sse_mode = 'sse-s3' \
                         AND (?2 IS NULL OR key > ?2 OR (key = ?2 AND seq > ?3)) \
                         ORDER BY key, seq LIMIT ?4",
                    )?;
                    let rows = st
                        .query_map(rusqlite::params![old_id, k, q, BATCH as i64], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    Ok(rows)
                })
                .await?;
            let Some((last_key, last_seq, _)) = rows.last() else {
                break;
            };
            after = Some((last_key.clone(), *last_seq));
            let mut items = Vec::with_capacity(rows.len());
            for (key, seq, wrapped) in rows {
                let dek = match sse::unwrap_with_kek(&old.key, &old.id, &bucket_id, &wrapped) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::error!(bucket, key = %key, seq, kek = %old.id, "s3 re-wrap: data key skipped: {e}");
                        report.skipped += 1;
                        continue;
                    }
                };
                items.push(super::meta::Rewrap::Version {
                    key,
                    seq,
                    old_kek: old.id.clone(),
                    new_kek: new.id.clone(),
                    wrapped: sse::wrap_with_kek(&new.key, &new.id, &bucket_id, &dek)?,
                });
            }
            if !items.is_empty() {
                // Rows changed meanwhile (overwritten, deleted) are left out.
                report.rewrapped += h.db.rewrap(items).await?;
            }
        }
        // Uploads in progress keep their data key in `uploads.sse`.
        let uploads: Vec<UploadRecord> =
            h.db.read(|c| {
                let mut st = c.prepare_cached(&format!(
                    "SELECT {} FROM uploads WHERE sse IS NOT NULL",
                    super::meta::UPLOAD_COLS
                ))?;
                let rows = st
                    .query_map([], super::meta::upload_from_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await?;
        let mut items = Vec::new();
        for up in uploads {
            let Some(mut rec) = up.sse else { continue };
            if rec.mode != SseMode::S3 || rec.kek_id.as_deref() != Some(old.id.as_str()) {
                continue;
            }
            let dek = match sse::unwrap_with_kek(&old.key, &old.id, &bucket_id, &rec.wrapped_dek) {
                Ok(d) => d,
                Err(e) => {
                    tracing::error!(bucket, upload = %up.upload_id, kek = %old.id, "s3 re-wrap: data key skipped: {e}");
                    report.skipped += 1;
                    continue;
                }
            };
            rec.wrapped_dek = sse::wrap_with_kek(&new.key, &new.id, &bucket_id, &dek)?;
            rec.kek_id = Some(new.id.clone());
            items.push(super::meta::Rewrap::Upload {
                upload_id: up.upload_id,
                old_kek: old.id.clone(),
                sse: rec,
            });
        }
        if !items.is_empty() {
            report.rewrapped += h.db.rewrap(items).await?;
        }
        Ok(report)
    }

    /// How many data keys of the bucket each KEK wraps (versions and uploads
    /// in progress), for the console's view of a rotation.
    pub async fn kek_usage(&self, bucket: &str) -> Result<HashMap<String, u64>> {
        let h = self.bucket(bucket).await?;
        h.db.read(|c| {
            let mut out: HashMap<String, u64> = HashMap::new();
            let mut st = c.prepare_cached(
                "SELECT sse_kek_id, COUNT(*) FROM versions \
                 WHERE sse_kek_id IS NOT NULL GROUP BY sse_kek_id",
            )?;
            for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (k, n) = row?;
                *out.entry(k).or_default() += n.max(0) as u64;
            }
            let mut st = c.prepare_cached("SELECT sse FROM uploads WHERE sse IS NOT NULL")?;
            for blob in st.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
                if let Some(id) = super::meta::cbor_de::<SseRecord>(&blob?).and_then(|r| r.kek_id) {
                    *out.entry(id).or_default() += 1;
                }
            }
            Ok(out)
        })
        .await
    }

    /// Does any version or upload of the bucket still use this KEK?
    pub async fn uses_kek(&self, bucket: &str, kek_id: &str) -> Result<bool> {
        let h = self.bucket(bucket).await?;
        let id = kek_id.to_string();
        h.db.read(move |c| {
            let v: bool = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM versions WHERE sse_kek_id = ?1)",
                [&id],
                |r| r.get(0),
            )?;
            if v {
                return Ok(true);
            }
            let mut st = c.prepare_cached("SELECT sse FROM uploads WHERE sse IS NOT NULL")?;
            let blobs = st
                .query_map([], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(blobs.iter().any(|b| {
                super::meta::cbor_de::<SseRecord>(b)
                    .is_none_or(|r| r.kek_id.as_deref() == Some(id.as_str()))
            }))
        })
        .await
    }

    /// Read stream over `start..end` of a version; its data is not unlinked
    /// by a concurrent overwrite or delete until the stream is dropped.
    pub(crate) fn read_stream(
        &self,
        bucket_id: &str,
        rec: &ObjectRecord,
        start: u64,
        end: u64,
        key: Option<Arc<ReadKey>>,
    ) -> Result<ReadStream> {
        let stream = ReadStream::new(self.segments_of(bucket_id, rec)?, start, end);
        let stream = match key {
            Some(k) => stream.with_key(k),
            None => stream,
        };
        Ok(match &rec.data_id {
            Some(id) => stream.with_guard(self.vol.read_guard(self.vol.data_path(
                bucket_id,
                id,
                rec.segments.is_some(),
            )?)),
            None => stream,
        })
    }

    fn segments_of(&self, bucket_id: &str, rec: &ObjectRecord) -> Result<Vec<Segment>> {
        let Some(data_id) = &rec.data_id else {
            return Ok(Vec::new());
        };
        Ok(match &rec.segments {
            None => vec![Segment {
                path: self.vol.data_path(bucket_id, data_id, false)?,
                len: rec.size,
            }],
            Some(sizes) => segments_in(&self.vol.data_path(bucket_id, data_id, true)?, sizes),
        })
    }

    pub async fn head_object(&self, bucket: &str, key: &str, p: GetParams) -> Result<GetOutcome> {
        self.resolve(bucket, key, p, false).await
    }

    pub async fn get_object(&self, bucket: &str, key: &str, p: GetParams) -> Result<GetOutcome> {
        self.resolve(bucket, key, p, true).await
    }

    async fn resolve(
        &self,
        bucket: &str,
        key: &str,
        p: GetParams,
        with_body: bool,
    ) -> Result<GetOutcome> {
        let h = self.bucket(bucket).await?;
        let rec = self.read_version(&h, key, p.version_id.clone()).await?;
        let parts_count = rec.segments.as_ref().map(|s| s.len() as u32);
        // A part number out of range is refused before the SSE-C key is
        // asked for (as in S3).
        if let (Some(n), None) = (p.part_number, &p.range) {
            if n == 0 || n > parts_count.unwrap_or(1) {
                return Err(part_not_satisfiable());
            }
        }
        // SSE-C needs the customer's key also without a body (HEAD); an
        // SSE-S3 data key is opened only to read.
        let read_key = match &rec.sse {
            Some(s) if s.mode == SseMode::S3 && !with_body && p.sse_c.is_none() => None,
            _ => {
                self.read_key(&h.record.bucket_id, &rec, p.sse_c.as_ref())
                    .await?
            }
        };
        evaluate_read_conditions(&p.cond, &rec.etag, rec.last_modified_ms, false)?;
        let size = rec.size;
        let (start, end, partial) = match (p.part_number, p.range) {
            (Some(_), Some(_)) => {
                return Err(Error::InvalidRequest(
                    "Cannot specify both Range header and partNumber".into(),
                ))
            }
            (Some(n), None) => {
                let sizes = rec.segments.clone().unwrap_or_else(|| vec![size]);
                if n == 0 || n as usize > sizes.len() {
                    return Err(part_not_satisfiable());
                }
                let start: u64 = sizes[..n as usize - 1].iter().sum();
                (start, start + sizes[n as usize - 1], rec.segments.is_some())
            }
            (None, Some(r)) => {
                let (s, e) = resolve_range(r, size)?;
                (s, e, true)
            }
            (None, None) => (0, size, false),
        };
        let body = if with_body && end > start {
            let stream = self.read_stream(&h.record.bucket_id, &rec, start, end, read_key)?;
            Some(stream.counted(self.bodies.clone()))
        } else {
            None
        };
        let expiration = if rec.is_latest {
            Self::expiration_of(&h, key, &rec.tags, rec.size, rec.last_modified_ms).await
        } else {
            None
        };
        Ok(GetOutcome {
            expiration,
            record: rec,
            start,
            end,
            partial,
            parts_count,
            part_number: p.part_number,
            body,
        })
    }

    /// A version by id, or the current object. A delete marker in its place
    /// is `Error::DeleteMarker` (S3 answers with its id).
    async fn read_version(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        version_id: Option<String>,
    ) -> Result<ObjectRecord> {
        match version_id {
            Some(v) => {
                let rec =
                    h.db.get_version(key.to_string(), v.clone())
                        .await?
                        .ok_or(Error::NoSuchVersion)?;
                if rec.is_delete_marker {
                    return Err(Error::DeleteMarker {
                        version_id: v,
                        by_version: true,
                    });
                }
                Ok(rec)
            }
            None => {
                if let Some(rec) = h.db.get(key.to_string()).await? {
                    return Ok(rec);
                }
                match h.db.get_latest(key.to_string()).await? {
                    Some(m) if m.is_delete_marker => Err(Error::DeleteMarker {
                        version_id: m.version_id,
                        by_version: false,
                    }),
                    _ => Err(Error::NoSuchKey),
                }
            }
        }
    }

    /// Deletes the current object (a delete marker under versioning) or, with
    /// a version id, that version for good. Deleting a missing key succeeds
    /// (S3). `bypass`: the caller checked `s3:BypassGovernanceRetention`.
    pub async fn delete_object(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
        bypass: bool,
        principal: Option<&Principal>,
    ) -> Result<DeleteOutcome> {
        let h = self.bucket(bucket).await?;
        let item = Deletion {
            key: key.to_string(),
            version_id,
            bypass,
            expects: None,
        };
        self.delete_one(&h, item, principal).await
    }

    /// Lifecycle expiration (S3-5): the same delete as a client's, through the
    /// same lock check, never bypassing a retention.
    pub async fn lifecycle_delete(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
    ) -> Result<DeleteOutcome> {
        let h = self.bucket(bucket).await?;
        let item = Deletion {
            key: key.to_string(),
            version_id,
            ..Default::default()
        };
        let origin = Origin::new(Via::Lifecycle, None);
        let r = h.db.delete(item, origin).await?;
        Ok(self.deleted(&h, r))
    }

    /// Drops the data a committed delete left without a version.
    fn deleted(&self, h: &Arc<BucketHandle>, r: DeleteResult) -> DeleteOutcome {
        if let Some(old) = &r.removed {
            self.remove_data(h, old);
        }
        DeleteOutcome {
            version_id: r.version_id,
            delete_marker: r.delete_marker,
        }
    }

    async fn delete_one(
        &self,
        h: &Arc<BucketHandle>,
        item: Deletion,
        principal: Option<&Principal>,
    ) -> Result<DeleteOutcome> {
        let item = self.audited(h, item, principal).await?;
        let origin = Origin::new(Via::Delete, principal.map(|p| p.owner_id.as_str()));
        let r = h.db.delete(item, origin).await?;
        Ok(self.deleted(h, r))
    }

    /// The writer may bypass only what was audited first: a lock set after
    /// the pre-read refuses the delete, and the client's retry sees it and
    /// audits it.
    async fn audited(
        &self,
        h: &Arc<BucketHandle>,
        mut item: Deletion,
        principal: Option<&Principal>,
    ) -> Result<Deletion> {
        if item.bypass {
            let version_id = item.version_id.as_deref();
            item.bypass = self
                .audit_bypass(h, &item.key, version_id, principal, "delete")
                .await?;
        }
        Ok(item)
    }

    /// Before a request with `x-amz-bypass-governance-retention` removes or
    /// weakens a version under active GOVERNANCE retention, the bypass goes
    /// to the main audit log; no entry, no bypass. Returns whether an entry
    /// was written, which is the bypass the writer may then use.
    async fn audit_bypass(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        version_id: Option<&str>,
        principal: Option<&Principal>,
        what: &str,
    ) -> Result<bool> {
        let target = match version_id {
            Some(v) => h.db.get_version(key.to_string(), v.to_string()).await,
            None => {
                let cfg = h.db.config().await?;
                match cfg.versioning {
                    // A plain delete only adds a marker: nothing is bypassed.
                    Versioning::Enabled if what == "delete" => Ok(None),
                    Versioning::Enabled => h.db.get_latest(key.to_string()).await,
                    _ if what == "delete" => h.db.get_version(key.to_string(), "null".into()).await,
                    _ => h.db.get_latest(key.to_string()).await,
                }
            }
        };
        // An unreadable lock refuses in the writer anyway; nothing to record.
        let Ok(Some(rec)) = target else {
            return Ok(false);
        };
        let governed = rec
            .retention
            .is_some_and(|r| r.mode == LockMode::Governance && r.active(now_ms()));
        if !governed {
            return Ok(false);
        }
        let ev = bypass_event(h, key, Some(&rec.version_id), principal, what);
        self.platform.audit(ev).await?;
        Ok(true)
    }

    /// DeleteObjects: each of the items has its own result, in their order.
    /// With `versions` they are versions of one file, and nothing is deleted
    /// (`PreconditionFailed`) when the file does not have those any more.
    pub async fn delete_objects(
        &self,
        bucket: &str,
        items: Vec<Deletion>,
        versions: Option<VersionSet>,
        principal: Option<&Principal>,
    ) -> Result<Vec<Result<DeleteOutcome>>> {
        let h = self.bucket(bucket).await?;
        if let Some(versions) = versions {
            let mut audited = Vec::with_capacity(items.len());
            for item in items {
                audited.push(self.audited(&h, item, principal).await?);
            }
            let origin = Origin::new(Via::Delete, principal.map(|p| p.owner_id.as_str()));
            let done = h.db.delete_many(audited, versions, origin).await?;
            return Ok(done
                .into_iter()
                .map(|r| r.map(|r| self.deleted(&h, r)))
                .collect());
        }
        // All deletes are queued at once, so the writer commits them in a few batches.
        let each = items
            .into_iter()
            .map(|item| self.delete_one(&h, item, principal));
        Ok(futures::future::join_all(each).await)
    }

    /// ListObjectVersions; `version_id_marker` resumes inside `key_marker`.
    pub async fn list_object_versions(
        &self,
        bucket: &str,
        mut params: VersionParams,
        version_id_marker: Option<String>,
    ) -> Result<(BucketRecord, VersionPage)> {
        let h = self.bucket(bucket).await?;
        let page =
            h.db.read(move |c| {
                if let (Some(v), Some(k)) = (&version_id_marker, &params.key_marker) {
                    params.after_seq = Some(marker_seq(c, k, v)?);
                }
                list_versions(c, &params)
            })
            .await?;
        Ok((h.record.clone(), page))
    }

    // ------------------------------------------------- bucket settings, locks

    pub async fn bucket_config(&self, bucket: &str) -> Result<BucketConfig> {
        self.bucket(bucket).await?.db.config().await
    }

    /// Changes a part of the settings. `seen` (for the cleanup rules, the
    /// CORS rules and the tags) is the revision of it that whoever asks has
    /// read ([`super::meta::revision`]): `PreconditionFailed`, and nothing
    /// done, when it is another one now.
    pub async fn change_config(
        &self,
        bucket: &str,
        change: ConfigChange,
        seen: Option<String>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        match &change {
            ConfigChange::Lifecycle(Some(c)) => c.validate()?,
            ConfigChange::Cors(Some(c)) => c.validate()?,
            ConfigChange::Fields(Some(f)) => super::fields::validate(f)?,
            ConfigChange::Naming(Some(n)) => n.validate()?,
            ConfigChange::Keeping(Some(k)) => k.validate(bucket)?,
            _ => {}
        }
        let h = self.bucket(bucket).await?;
        let cond = seen.map(ConfigCond::Revision);
        let cfg = h.db.set_config(change, cond).await;
        h.settings_changed();
        let cfg = cfg?;
        self.platform
            .bucket_updated(&h.record, &cfg, principal)
            .await?;
        Ok(cfg)
    }

    pub async fn put_bucket_versioning(
        &self,
        bucket: &str,
        state: Versioning,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_config(bucket, ConfigChange::Versioning(state), None, principal)
            .await
    }

    pub async fn put_object_lock_config(
        &self,
        bucket: &str,
        default: Option<DefaultRetention>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        if default.is_some_and(|d| d.mode == LockMode::Compliance) {
            let h = self.bucket(bucket).await?;
            self.require_compliance_archive(&h).await?;
        }
        self.change_config(bucket, ConfigChange::ObjectLock(default), None, principal)
            .await
    }

    pub async fn put_bucket_tags(
        &self,
        bucket: &str,
        tags: Option<Tags>,
        principal: Option<&Principal>,
    ) -> Result<BucketConfig> {
        self.change_config(bucket, ConfigChange::Tags(tags), None, principal)
            .await
    }

    /// The version a lock or tag request is about: by id, else the latest.
    async fn lock_target(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        version_id: Option<String>,
        lock_only: bool,
    ) -> Result<ObjectRecord> {
        if lock_only && !h.db.config().await?.object_lock {
            return Err(Error::InvalidRequest(
                "Bucket is missing Object Lock Configuration".into(),
            ));
        }
        match version_id {
            Some(v) => self.read_version(h, key, Some(v)).await,
            None => match h.db.get_latest(key.to_string()).await? {
                Some(m) if m.is_delete_marker => Err(Error::DeleteMarker {
                    version_id: m.version_id,
                    by_version: false,
                }),
                Some(r) => Ok(r),
                None => Err(Error::NoSuchKey),
            },
        }
    }

    pub async fn get_object_retention(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
    ) -> Result<Retention> {
        let h = self.bucket(bucket).await?;
        let rec = self.lock_target(&h, key, version_id, true).await?;
        rec.retention.ok_or_else(|| {
            Error::NoSuchObjectLockConfiguration(
                "The specified object does not have a ObjectLock configuration".into(),
            )
        })
    }

    /// PutObjectRetention; `None` removes the retention (GOVERNANCE with
    /// bypass only). Returns the version id.
    pub async fn put_object_retention(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
        retention: Option<Retention>,
        bypass: bool,
        principal: Option<&Principal>,
    ) -> Result<String> {
        let h = self.bucket(bucket).await?;
        if retention.is_some_and(|r| r.mode == LockMode::Compliance) {
            self.require_compliance_archive(&h).await?;
        }
        // As in `delete_one`: only an audited bypass reaches the writer.
        let audited = if bypass {
            self.audit_bypass(&h, key, version_id.as_deref(), principal, "retention")
                .await?
        } else {
            false
        };
        // The entry commits with the change (the writer adds the version and
        // both retentions), then goes to the host's audit log.
        let ev = AuditEvent {
            action: "s3.retention.change".into(),
            principal: principal.cloned(),
            bucket: h.record.name.clone(),
            key: Some(key.to_string()),
            version_id: None,
            details: serde_json::Value::Null,
        };
        let ch =
            h.db.set_retention(key.to_string(), version_id, retention, audited, Some(ev))
                .await?;
        self.deliver_audit_logged(&h).await;
        Ok(ch.version_id)
    }

    pub async fn get_object_legal_hold(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
    ) -> Result<bool> {
        let h = self.bucket(bucket).await?;
        Ok(self
            .lock_target(&h, key, version_id, true)
            .await?
            .legal_hold)
    }

    pub async fn put_object_legal_hold(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
        on: bool,
        principal: Option<&Principal>,
    ) -> Result<String> {
        let h = self.bucket(bucket).await?;
        // Owner decision P11: the entry (who, which key and session, the
        // version, the state before) commits with the change; if it cannot
        // be written the change is rolled back with it.
        let ev = AuditEvent {
            action: if on {
                "s3.legal_hold.set".into()
            } else {
                "s3.legal_hold.clear".into()
            },
            principal: principal.cloned(),
            bucket: h.record.name.clone(),
            key: Some(key.to_string()),
            version_id: None,
            details: serde_json::json!({
                "access_key": principal.map(|p| p.access_key.as_str()),
                "session_key": principal.and_then(|p| p.session_key.as_deref()),
                "session_name": principal.and_then(|p| p.session_name.as_deref()),
            }),
        };
        let vid =
            h.db.set_legal_hold(key.to_string(), version_id, on, Some(ev))
                .await?;
        self.deliver_audit_logged(&h).await;
        Ok(vid)
    }

    /// Tags of a version: (version id, tags).
    pub async fn get_object_tags(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
    ) -> Result<(String, Tags)> {
        let h = self.bucket(bucket).await?;
        let rec = self.lock_target(&h, key, version_id, false).await?;
        Ok((rec.version_id, rec.tags))
    }

    /// Replaces the tags of a version (empty = DeleteObjectTagging).
    pub async fn put_object_tags(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
        tags: Tags,
        expects: Option<Expects>,
    ) -> Result<String> {
        let h = self.bucket(bucket).await?;
        h.db.set_tags(key.to_string(), version_id, tags, expects)
            .await
    }

    /// Sets fields of a version's description or takes them away (`None`).
    pub async fn describe_object(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
        set: Vec<(String, Option<String>)>,
        actor: Option<String>,
        expects: Option<Expects>,
    ) -> Result<String> {
        let h = self.bucket(bucket).await?;
        h.db.describe(key.to_string(), version_id, set, actor, expects)
            .await
    }

    /// How the description of the file changed, the newest first.
    pub async fn object_described(
        &self,
        bucket: &str,
        key: &str,
        limit: usize,
    ) -> Result<Vec<Described>> {
        let h = self.bucket(bucket).await?;
        h.db.described(key.to_string(), limit).await
    }

    pub async fn list_objects(
        &self,
        bucket: &str,
        params: ListParams,
    ) -> Result<(BucketRecord, ListPage)> {
        let h = self.bucket(bucket).await?;
        let page = h.db.read(move |c| list_current(c, &params)).await?;
        Ok((h.record.clone(), page))
    }

    pub async fn seal_token(&self, bucket: &str, marker: &str) -> Result<String> {
        let h = self.bucket(bucket).await?;
        let keys = self.platform.listing_keys().await?;
        let key = keys
            .first()
            .ok_or_else(|| Error::Internal("no key for continuation tokens".into()))?;
        Ok(super::token::seal(key, &h.record.bucket_id, marker))
    }

    pub async fn open_token(&self, bucket: &str, token: &str) -> Result<String> {
        let h = self.bucket(bucket).await?;
        super::token::open(
            &self.platform.listing_keys().await?,
            &h.record.bucket_id,
            token,
        )
    }

    // -------------------------------------------------------------- multipart

    #[allow(clippy::too_many_arguments)]
    pub async fn create_multipart(
        &self,
        bucket: &str,
        key: &str,
        meta: ObjectMeta,
        algorithm: Option<ChecksumAlgorithm>,
        checksum_type: Option<ChecksumType>,
        lock: LockRequest,
        tags: Tags,
    ) -> Result<String> {
        self.create_multipart_sse(
            bucket,
            key,
            meta,
            algorithm,
            checksum_type,
            lock,
            tags,
            SseRequest::Default,
            None,
        )
        .await
        .map(|(id, _)| id)
    }

    /// CreateMultipartUpload with its encryption; returns the upload id and
    /// how the parts will be encrypted.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_multipart_sse(
        &self,
        bucket: &str,
        key: &str,
        meta: ObjectMeta,
        algorithm: Option<ChecksumAlgorithm>,
        checksum_type: Option<ChecksumType>,
        lock: LockRequest,
        tags: Tags,
        sse: SseRequest,
        actor: Option<&str>,
    ) -> Result<(String, Option<SseMode>)> {
        validate_key(key)?;
        let h = self.bucket(bucket).await?;
        let settings = h.settings().await?;
        settings.check_name(key)?;
        settings.check_meta(&meta)?;
        let rules = settings.transfer();
        let source = rules.source(&meta)?;
        let sent = Sent::new(key, None, Some(&meta), actor);
        let known = self
            .refuse_repeated(&h, rules, &source, source.sha256.clone())
            .await;
        self.note_refused(&h, sent, known).await?;
        if lock.wants_compliance() {
            self.require_compliance_archive(&h).await?;
        }
        if !lock.is_empty() && !h.db.config().await?.object_lock {
            return Err(Error::InvalidRequest(
                "Bucket is missing Object Lock Configuration".into(),
            ));
        }
        // Without an algorithm, AWS applies CRC64NVME as a full-object checksum
        // and still accepts parts sent with any other checksum. Such an upload
        // stores no algorithm (see `upload_checksum`).
        let alg = algorithm.unwrap_or(ChecksumAlgorithm::Crc64Nvme);
        let ty = checksum_type.unwrap_or_else(|| alg.default_multipart_type());
        if !alg.supports(ty) {
            return Err(Error::InvalidRequest(format!(
                "checksum type {} is not supported for {}",
                ty.as_str(),
                alg.as_str()
            )));
        }
        // Time-ordered ids: uploads of one key list oldest first, and the
        // (key, upload id) paging order is the listing order.
        let initiated_ms = now_ms();
        let upload_id = format!("{initiated_ms:012x}{}", random_hex(12));
        let enc = self.new_data_key(&h, &sse).await?.map(|(_, r)| r);
        let mode = enc.as_ref().map(|r| r.mode);
        h.db.create_upload(UploadRecord {
            upload_id: upload_id.clone(),
            key: key.to_string(),
            initiated_ms,
            meta,
            checksum_alg: algorithm.map(|a| a.as_str().into()),
            checksum_type: algorithm.map(|_| ty.as_str().into()),
            lock,
            tags,
            sse: enc,
        })
        .await?;
        Ok((upload_id, mode))
    }

    /// The data key of an upload's parts (`None`: stored in plain).
    async fn upload_data_key(
        &self,
        h: &BucketHandle,
        up: &UploadRecord,
        ck: Option<&CustomerKey>,
    ) -> Result<Option<(Dek, SseMode)>> {
        match &up.sse {
            None if ck.is_some() => Err(not_applicable()),
            None => Ok(None),
            Some(s) => Ok(Some((
                self.stored_data_key(&h.record.bucket_id, s, ck).await?,
                s.mode,
            ))),
        }
    }

    async fn upload_for(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        upload_id: &str,
    ) -> Result<UploadRecord> {
        if !super::volume::is_upload_id(upload_id) {
            return Err(Error::NoSuchUpload);
        }
        match h.db.get_upload(upload_id.to_string()).await? {
            Some((u, 0)) if u.key == key => Ok(u),
            Some((u, _)) if u.key == key => Err(Error::ConditionalRequestConflict(
                "upload is being completed".into(),
            )),
            _ => Err(Error::NoSuchUpload),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload_part(
        &self,
        bucket: &str,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: BodyStream,
        content_length: Option<u64>,
        content_md5: Option<String>,
        ck: ChecksumRequest,
    ) -> Result<PartOutcome> {
        self.upload_part_sse(
            bucket,
            key,
            upload_id,
            part_number,
            body,
            content_length,
            content_md5,
            ck,
            None,
            None,
        )
        .await
    }

    /// UploadPart with the SSE-C headers (required for an SSE-C upload).
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_part_sse(
        &self,
        bucket: &str,
        key: &str,
        upload_id: &str,
        part_number: u32,
        body: BodyStream,
        content_length: Option<u64>,
        content_md5: Option<String>,
        ck: ChecksumRequest,
        sse_c: Option<CustomerKey>,
        actor: Option<&str>,
    ) -> Result<PartOutcome> {
        if !(1..=MAX_PARTS).contains(&part_number) {
            return Err(Error::InvalidArgument(
                "Part number must be an integer between 1 and 10000".into(),
            ));
        }
        let h = self.bucket(bucket).await?;
        let up = self.upload_for(&h, key, upload_id).await?;
        let sent = Sent {
            part: Some(part_number),
            ..Sent::new(key, content_length, Some(&up.meta), actor)
        };
        let out = self
            .store_part(
                &h,
                &up,
                part_number,
                body,
                content_length,
                content_md5,
                ck,
                sse_c,
            )
            .await;
        self.note_refused(&h, sent, out).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn store_part(
        &self,
        h: &Arc<BucketHandle>,
        up: &UploadRecord,
        part_number: u32,
        body: BodyStream,
        content_length: Option<u64>,
        content_md5: Option<String>,
        mut ck: ChecksumRequest,
        sse_c: Option<CustomerKey>,
    ) -> Result<PartOutcome> {
        let (bucket, upload_id) = (h.record.name.as_str(), up.upload_id.as_str());
        let claimed = content_md5.is_some() || ck.is_claimed();
        if !claimed && parts_need_checksum(h.settings().await?.transfer(), up)? {
            return Err(Error::ChecksumMissing);
        }
        let enc = self.upload_data_key(h, up, sse_c.as_ref()).await?;
        let seal = enc
            .as_ref()
            .map(|(dek, _)| SegmentSealer::new(dek, part_number))
            .transpose()?;
        let (up_alg, _, explicit) = upload_checksum(up);
        let extra = if explicit {
            if let Some(a) = ck.algorithm.filter(|a| *a != up_alg) {
                return Err(Error::InvalidRequest(format!(
                    "checksum algorithm {} does not match the upload's {}",
                    a.as_str(),
                    up_alg.as_str()
                )));
            }
            ck.algorithm = Some(up_alg);
            None
        } else {
            // The client's checksum is verified; the implicit one is stored.
            Some(up_alg)
        };
        let declared = content_length.unwrap_or(0);
        let _hold = self.reserve(bucket, declared, 0).await?;
        let (path, file) =
            self.vol
                .create_part_file(&h.record.bucket_id, upload_id, part_number)?;
        let (out, checked) = self
            .receive(
                path.clone(),
                file,
                body,
                content_length,
                content_md5,
                ck,
                None,
                extra,
                seal,
                None,
            )
            .await?;
        let _more = match self
            .reserve(bucket, out.size.saturating_sub(declared), 0)
            .await
        {
            Ok(m) => m,
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        };
        self.record_part(
            h,
            upload_id,
            part_number,
            path,
            out,
            checked.is_some(),
            up_alg,
            enc.as_ref(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_part(
        &self,
        h: &Arc<BucketHandle>,
        upload_id: &str,
        part_number: u32,
        path: PathBuf,
        out: WriteOutcome,
        claimed: bool,
        store_alg: ChecksumAlgorithm,
        enc: Option<&(Dek, SseMode)>,
    ) -> Result<PartOutcome> {
        // The part file and its (possibly new) upload directory must be
        // durable before the part row is committed and 200 is returned.
        if let Some(dir) = path.parent() {
            if let Err(e) = self.vol.make_durable(dir).await {
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        }
        let now = now_ms();
        let etag = match enc {
            Some((dek, SseMode::Customer)) => hex::encode(dek.customer_etag(&out.md5)),
            _ => checksum::md5_hex(&out.md5),
        };
        let stored = [&out.checksum, &out.extra]
            .into_iter()
            .flatten()
            .find(|(a, _)| *a == store_alg)
            .map(|(_, raw)| checksum::b64(raw));
        // Echo the client's checksum when it sent one, else the stored one.
        let ck = out
            .checksum
            .as_ref()
            .map(|(a, raw)| (*a, checksum::b64(raw)))
            .or_else(|| stored.clone().map(|v| (store_alg, v)));
        let file_name = path
            .file_name()
            .ok_or_else(|| Error::Internal("part file without a name".into()))?
            .to_string_lossy()
            .into_owned();
        let rec = PartRecord {
            part_number,
            size: out.size,
            etag: etag.clone(),
            checksum_value: stored,
            file_name,
            uploaded_ms: now,
            claimed,
        };
        match h.db.put_part(upload_id.to_string(), rec).await {
            Ok(old) => {
                if let Some(old) = old.as_deref().and_then(super::volume::part_file_name) {
                    let dir = self.vol.upload_dir(&h.record.bucket_id, upload_id)?;
                    let _ = std::fs::remove_file(dir.join(old));
                }
                Ok(PartOutcome {
                    etag,
                    checksum: ck,
                    last_modified_ms: now,
                    sse: enc.map(|(_, m)| *m),
                })
            }
            Err(e) => {
                let _ = std::fs::remove_file(&path);
                Err(e)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn complete_multipart(
        &self,
        bucket: &str,
        key: &str,
        upload_id: &str,
        requested: Vec<CompletePart>,
        whole_checksum: Option<(ChecksumAlgorithm, String)>,
        cond: WriteCond,
        checks: CompleteChecks,
    ) -> Result<PutOutcome> {
        let h = self.bucket(bucket).await?;
        let upload = h.db.get_upload(upload_id.to_string()).await?;
        let meta = upload.as_ref().map(|(up, _)| &up.meta);
        let sent = Sent::new(key, None, meta, checks.actor.as_deref());
        let settings = h.settings().await?;
        if upload.is_some() {
            settings.check_name(key)?;
        }
        let rules = settings.transfer();
        // The parts' bytes are counted already; the object is one version
        // more. A retry of a Complete that already succeeded (no upload any
        // more) adds nothing, so it is not refused at the limit.
        let hold = match &upload {
            Some(_) => self.reserve(bucket, 0, 1).await?,
            None => QuotaHold::none(),
        };
        let mut dek = None;
        // P4 again at Complete: the archive mark may be gone since Create.
        if let Some((up, _)) = &upload {
            if up.lock.wants_compliance() {
                self.require_compliance_archive(&h).await?;
            }
            // SSE-C: only the holder of the upload's key may complete it.
            let customer = up.sse.as_ref().is_some_and(|s| s.mode == SseMode::Customer);
            let key = self.upload_data_key(&h, up, checks.sse_c.as_ref()).await;
            dek = match key {
                Err(e) if customer || checks.sse_c.is_some() => return Err(e),
                // Only looking at the content needs the instance's key here.
                Err(_) => None,
                Ok(k) => k.map(|(dek, _)| dek),
            };
        }
        // A Complete retried while the first one still runs (the SDK timed
        // out, or the first response was lost) waits for it and then sees
        // its stored result, or runs itself if the first one failed. SDKs do
        // not retry the 409 the upload's `completing` state would give.
        let key_slot = format!("{}/{}", h.record.bucket_id, upload_id);
        let lock = self
            .completing
            .lock()
            .entry(key_slot.clone())
            .or_default()
            .clone();
        let slot = CompleteSlot {
            map: self.completing.clone(),
            key: key_slot,
            lock,
        };
        let turn = tokio::time::timeout(self.config.complete_wait, slot.lock.clone().lock_owned())
            .await
            .map_err(|_| {
                Error::ConditionalRequestConflict("upload is already being completed".into())
            })?;
        // Past this point the Complete runs to its end even when the client
        // goes away (hyper drops this future): an interrupted one would leave
        // the upload `completing`, and its retry would get 409 until the
        // bucket database is reopened. A stop closes the database: a Complete
        // not stored by then takes its segments back, under the volume lock
        // it still holds.
        let work = self.work()?;
        let job = complete_locked(
            self.vol.clone(),
            h.clone(),
            rules,
            self.config.min_part_size,
            upload_id.to_string(),
            key.to_string(),
            requested,
            whole_checksum,
            cond,
            checks,
            dek,
        );
        let out = tokio::spawn(async move {
            let out = job.await;
            drop(turn);
            drop(slot);
            drop(hold);
            drop(work);
            out
        })
        .await
        .map_err(|e| Error::Internal(format!("complete task: {e}")))?;
        let (out, summed) = self.note_refused(&h, sent, out).await?;
        if !summed {
            self.sum_soon(bucket);
        }
        Ok(out)
    }

    pub async fn abort_multipart(&self, bucket: &str, key: &str, upload_id: &str) -> Result<()> {
        let h = self.bucket(bucket).await?;
        self.upload_for(&h, key, upload_id).await?;
        h.db.abort_upload(upload_id.to_string()).await?;
        self.vol
            .remove_later(self.vol.upload_dir(&h.record.bucket_id, upload_id)?);
        Ok(())
    }

    /// ListParts. The parts' checksums of an SSE-C upload are values of
    /// the plaintext: they are listed only with the upload's key (a wrong
    /// key is refused), and left out without one.
    pub async fn list_parts(
        &self,
        bucket: &str,
        key: &str,
        upload_id: &str,
        marker: u32,
        max_parts: usize,
        ck: Option<&CustomerKey>,
    ) -> Result<PartsPage> {
        let h = self.bucket(bucket).await?;
        let upload = match h.db.get_upload(upload_id.to_string()).await? {
            Some((u, _)) if u.key == key => u,
            _ => return Err(Error::NoSuchUpload),
        };
        let hide_checksums = match upload.sse.as_ref() {
            Some(s) if s.mode == SseMode::Customer => match ck {
                Some(ck) => {
                    ck.unwrap(&h.record.bucket_id, s)?;
                    false
                }
                None => true,
            },
            _ => false,
        };
        let uid = upload_id.to_string();
        let mut parts =
            h.db.read(move |c| {
                let mut st = c.prepare_cached(&format!(
                    "SELECT {} FROM parts \
                     WHERE upload_id = ?1 AND part_number > ?2 ORDER BY part_number LIMIT ?3",
                    super::meta::PART_COLS
                ))?;
                let rows = st.query_map(
                    rusqlite::params![uid, marker, max_parts as i64 + 1],
                    super::meta::part_from_row,
                )?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;
        let truncated = parts.len() > max_parts;
        parts.truncate(max_parts);
        if hide_checksums {
            for p in &mut parts {
                p.checksum_value = None;
            }
        }
        let next_marker = if truncated {
            parts.last().map(|p| p.part_number)
        } else {
            None
        };
        Ok(PartsPage {
            upload,
            parts,
            truncated,
            next_marker,
        })
    }

    pub async fn list_uploads(
        &self,
        bucket: &str,
        prefix: String,
        delimiter: Option<String>,
        key_marker: Option<String>,
        upload_id_marker: Option<String>,
        max_uploads: usize,
    ) -> Result<(BucketRecord, UploadsPage)> {
        let h = self.bucket(bucket).await?;
        let page =
            h.db.read(move |c| {
                list_uploads_sql(
                    c,
                    &prefix,
                    delimiter.as_deref(),
                    key_marker,
                    upload_id_marker,
                    max_uploads,
                )
            })
            .await?;
        Ok((h.record.clone(), page))
    }

    // ------------------------------------------------------------------ copy

    #[allow(clippy::too_many_arguments)]
    async fn open_copy_source(
        &self,
        src_bucket: &str,
        src_key: &str,
        src_version_id: Option<String>,
        cond: &CopySourceConditions,
        range: Option<ByteRange>,
        src_ck: Option<&CustomerKey>,
    ) -> Result<(ObjectRecord, BodyStream, u64)> {
        let sh = self.bucket(src_bucket).await?;
        let src = match self.read_version(&sh, src_key, src_version_id).await {
            // A delete marker as copy source is "no such key/version" (400 in S3
            // for a version id naming a marker; RGW answers 404).
            Err(Error::DeleteMarker { by_version, .. }) => {
                return Err(if by_version {
                    Error::InvalidRequest(
                        "The source of a copy request may not specifically refer to a delete marker by version id."
                            .into(),
                    )
                } else {
                    Error::NoSuchKey
                })
            }
            r => r?,
        };
        let read_key = self.read_key(&sh.record.bucket_id, &src, src_ck).await?;
        evaluate_read_conditions(cond, &src.etag, src.last_modified_ms, true)?;
        let (start, end) = match range {
            // A copy range must lie inside the source (no clamping as in GET).
            Some(ByteRange::FromTo(_, Some(last))) if last >= src.size => {
                return Err(Error::InvalidRange { size: src.size })
            }
            Some(r) => resolve_range(r, src.size)?,
            None => (0, src.size),
        };
        let stream = self.read_stream(&sh.record.bucket_id, &src, start, end, read_key)?;
        let body: BodyStream = Box::pin(futures::StreamExt::map(stream, |r| {
            r.map_err(|e| Box::new(e) as _)
        }));
        Ok((src, body, end - start))
    }

    /// CopyObject; returns the outcome and the source's version id.
    pub async fn copy_object(
        &self,
        src_bucket: &str,
        src_key: &str,
        dst_bucket: &str,
        dst_key: &str,
        p: CopyParams,
    ) -> Result<(PutOutcome, String)> {
        validate_key(dst_key)?;
        let dh = self.bucket(dst_bucket).await?;
        let mut sent = Sent::new(dst_key, None, None, p.actor.as_deref());
        let out = self
            .copy_into(&dh, src_bucket, src_key, dst_key, p, &mut sent)
            .await;
        self.note_refused(&dh, sent, out).await
    }

    async fn copy_into(
        &self,
        dh: &Arc<BucketHandle>,
        src_bucket: &str,
        src_key: &str,
        dst_key: &str,
        p: CopyParams,
        sent: &mut Sent,
    ) -> Result<(PutOutcome, String)> {
        let dst_bucket = dh.record.name.as_str();
        let in_place = src_bucket == dst_bucket && src_key == dst_key;
        if in_place
            && p.src_version_id.is_none()
            && p.replace_meta.is_none()
            && p.replace_tags.is_none()
            && p.checksum_algorithm.is_none()
            && matches!(p.sse, SseRequest::Default)
        {
            return Err(Error::InvalidRequest(
                "This copy request is illegal because it is trying to copy an object to itself without changing \
                 the object's metadata, storage class, website redirect location or encryption attributes."
                    .into(),
            ));
        }
        // A file that is here already keeps its name.
        if !in_place {
            dh.settings().await?.check_name(dst_key)?;
        }
        if p.lock.wants_compliance() {
            self.require_compliance_archive(dh).await?;
        }
        let (src, body, len) = self
            .open_copy_source(
                src_bucket,
                src_key,
                p.src_version_id,
                &p.cond,
                None,
                p.src_sse_c.as_ref(),
            )
            .await?;
        let meta = p.replace_meta.unwrap_or_else(|| src.meta.clone());
        dh.settings().await?.check_meta(&meta)?;
        sent.size = Some(src.size);
        sent.source_id = transfer::source_id(&meta).map(str::to_string);
        let mut source = Source::default();
        if !in_place {
            let rules = dh.settings().await?.transfer();
            source = rules.source(&meta)?;
            self.refuse_repeated(dh, rules, &source, src.sha256.clone())
                .await?;
        }
        let enc = self.new_data_key(dh, &p.sse).await?;
        let seal = enc
            .as_ref()
            .map(|(dek, _)| SegmentSealer::new(dek, 0))
            .transpose()?;
        let _hold = self.reserve(dst_bucket, len, 1).await?;
        let alg = p
            .checksum_algorithm
            .or_else(|| {
                src.checksum
                    .as_ref()
                    .and_then(|c| ChecksumAlgorithm::parse(&c.algorithm))
            })
            .unwrap_or(ChecksumAlgorithm::Crc64Nvme);
        let (tmp, file) = self.vol.create_tmp()?;
        let ck = ChecksumRequest {
            algorithm: Some(alg),
            ..Default::default()
        };
        let (out, _) = self
            .receive(
                tmp.clone(),
                file,
                body,
                Some(len),
                None,
                ck,
                None,
                own_sha256(enc.as_ref())
                    .or_else(|| source.sha256.as_ref().map(|_| ChecksumAlgorithm::Sha256)),
                seal,
                Some(dst_key),
            )
            .await?;
        // The sender is the stored source here: what it says of itself.
        let sha256 = computed_sha256(&out);
        let checked = transfer::copied(&src, sha256.as_deref(), out.checksum.as_ref(), &out.md5)
            .and_then(|c| Ok(compared_with(&source, sha256.as_deref())?.or(c)));
        let checked = match checked {
            Ok(c) => c,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        let data_id = random_hex(16);
        let dest = self.vol.data_path(&dh.record.bucket_id, &data_id, false)?;
        if let Err(e) = self.vol.place_file(&tmp, &dest).await {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let rec = ObjectRecord {
            key: dst_key.to_string(),
            seq: 0,
            version_id: "null".into(),
            size: out.size,
            etag: version_etag(enc.as_ref(), &out.md5),
            last_modified_ms: now_ms(),
            data_id: Some(data_id),
            segments: None,
            part_checksums: None,
            meta,
            checksum: out.checksum.as_ref().map(|(a, raw)| StoredChecksum {
                algorithm: a.as_str().into(),
                checksum_type: ChecksumType::FullObject.as_str().into(),
                value: checksum::b64(raw),
            }),
            is_latest: true,
            is_delete_marker: false,
            // The lock is not copied (S3): the request's, or the default.
            retention: None,
            legal_hold: false,
            tags: p.replace_tags.unwrap_or(src.tags),
            class: out.class,
            sha256: stored_sha256(enc.as_ref(), &out),
            sse: enc.map(|(_, r)| r),
        };
        let origin = Origin {
            checked,
            in_place,
            ..Origin::new(Via::Copy, p.actor.as_deref())
        };
        let out = self
            .commit(dh, rec, p.dest_cond, p.lock, origin, Some(dest))
            .await?;
        Ok((out, src.version_id))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload_part_copy(
        &self,
        src_bucket: &str,
        src_key: &str,
        src_version_id: Option<String>,
        range: Option<ByteRange>,
        cond: CopySourceConditions,
        bucket: &str,
        key: &str,
        upload_id: &str,
        part_number: u32,
        src_sse_c: Option<CustomerKey>,
        sse_c: Option<CustomerKey>,
    ) -> Result<PartOutcome> {
        if !(1..=MAX_PARTS).contains(&part_number) {
            return Err(Error::InvalidArgument(
                "Part number must be an integer between 1 and 10000".into(),
            ));
        }
        let h = self.bucket(bucket).await?;
        let up = self.upload_for(&h, key, upload_id).await?;
        // A part of a file says nothing of itself to compare it with.
        if parts_need_checksum(h.settings().await?.transfer(), &up)? {
            return Err(Error::ChecksumMissing);
        }
        let enc = self.upload_data_key(&h, &up, sse_c.as_ref()).await?;
        let seal = enc
            .as_ref()
            .map(|(dek, _)| SegmentSealer::new(dek, part_number))
            .transpose()?;
        let (_, body, len) = self
            .open_copy_source(
                src_bucket,
                src_key,
                src_version_id,
                &cond,
                range,
                src_sse_c.as_ref(),
            )
            .await?;
        let _hold = self.reserve(bucket, len, 0).await?;
        let (up_alg, _, _) = upload_checksum(&up);
        let ck = ChecksumRequest {
            algorithm: Some(up_alg),
            ..Default::default()
        };
        let (path, file) =
            self.vol
                .create_part_file(&h.record.bucket_id, upload_id, part_number)?;
        let (out, _) = self
            .receive(
                path.clone(),
                file,
                body,
                Some(len),
                None,
                ck,
                None,
                None,
                seal,
                None,
            )
            .await?;
        self.record_part(
            &h,
            upload_id,
            part_number,
            path,
            out,
            false,
            up_alg,
            enc.as_ref(),
        )
        .await
    }
}

/// The ETag of a new single-file version: the MD5 of the plaintext, also
/// under SSE-S3; under SSE-C a keyed value (the MD5 is not revealed).
fn version_etag(enc: Option<&(Dek, SseRecord)>, md5: &[u8; 16]) -> String {
    match enc {
        Some((dek, r)) if r.mode == SseMode::Customer => hex::encode(dek.customer_etag(md5)),
        _ => checksum::md5_hex(md5),
    }
}

/// The SHA-256 of a whole object is computed while it is written. Not under
/// SSE-C: it would tell which file lies there without the client's key.
fn own_sha256(enc: Option<&(Dek, SseRecord)>) -> Option<ChecksumAlgorithm> {
    let hidden = enc.is_some_and(|(_, r)| r.mode == SseMode::Customer);
    (!hidden).then_some(ChecksumAlgorithm::Sha256)
}

fn stored_sha256(enc: Option<&(Dek, SseRecord)>, out: &WriteOutcome) -> Option<String> {
    own_sha256(enc).and_then(|_| computed_sha256(out))
}

fn computed_sha256(out: &WriteOutcome) -> Option<String> {
    [&out.checksum, &out.extra]
        .into_iter()
        .flatten()
        .find(|(a, _)| *a == ChecksumAlgorithm::Sha256)
        .map(|(_, raw)| hex::encode(raw))
}

/// Compares the file with the SHA-256 it has where it comes from. `None`: the
/// sender did not say one.
fn compared_with(source: &Source, computed: Option<&str>) -> Result<Option<Checked>> {
    let Some(claimed) = &source.sha256 else {
        return Ok(None);
    };
    let computed =
        computed.ok_or_else(|| Error::Internal("the SHA-256 was not computed".into()))?;
    Checked::sha256(claimed, computed).map(Some)
}

/// SHA-256 (hex) of everything the stream gives.
async fn sha256_of(mut stream: ReadStream) -> Result<String> {
    let mut sum = <sha2::Sha256 as sha2::Digest>::new();
    while let Some(block) = futures::StreamExt::next(&mut stream).await {
        sha2::Digest::update(&mut sum, &block?);
    }
    Ok(hex::encode(sha2::Digest::finalize(sum)))
}

/// The two ends of a stored version; `read` gives a stream of a range of it.
async fn read_ends(size: u64, read: impl Fn(u64, u64) -> Result<ReadStream>) -> Result<Ends> {
    let end = super::kind::END as u64;
    let mut parts = [Vec::new(), Vec::new()];
    for (out, (from, to)) in parts
        .iter_mut()
        .zip([(0, size.min(end)), (size.saturating_sub(end), size)])
    {
        let mut stream = read(from, to)?;
        while let Some(block) = futures::StreamExt::next(&mut stream).await {
            out.extend_from_slice(&block?);
        }
    }
    let [head, tail] = parts;
    Ok(Ends::new(head, tail, size))
}

/// What the file of these ends is, without holding up the other requests: a
/// packed one is unpacked first.
async fn classify(ends: Ends, name: String) -> Result<Class> {
    tokio::task::spawn_blocking(move || ends.classify(&name))
        .await
        .map_err(|e| Error::Internal(format!("recognising a file: {e}")))
}

fn needs_customer_key() -> Error {
    Error::InvalidRequest(
        "The object was stored using a form of Server Side Encryption. The correct parameters must be provided to retrieve the object."
            .into(),
    )
}

/// RGW and ceph/s3-tests answer 400 InvalidPart for a part number out of
/// range (AWS uses 416 InvalidPartNumber); no client relies on either, the
/// gate suite decides.
fn part_not_satisfiable() -> Error {
    Error::InvalidPart("The requested partnumber is not satisfiable".into())
}

fn not_applicable() -> Error {
    Error::InvalidRequest("The encryption parameters are not applicable to this object.".into())
}

/// Sequence number behind a `version-id-marker`: the hex prefix of our
/// version ids, or the `null` version's row.
fn marker_seq(c: &rusqlite::Connection, key: &str, marker: &str) -> Result<i64> {
    use rusqlite::OptionalExtension;
    let bad = || Error::InvalidArgument("Invalid version id specified".into());
    if marker == "null" {
        let seq: Option<i64> = c
            .query_row(
                "SELECT seq FROM versions WHERE key = ?1 AND version_id = 'null'",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        // The null version is gone: resume after the whole key.
        return Ok(seq.unwrap_or(0));
    }
    let hex = marker.get(..16).ok_or_else(bad)?;
    i64::from_str_radix(hex, 16).map_err(|_| bad())
}

/// `x-amz-version-id` of a write: none in a bucket that never had
/// versioning, `null` while suspended.
fn reported_version(r: &PutResult) -> Option<String> {
    (r.versioning != Versioning::Off).then(|| r.version_id.clone())
}

fn bypass_event(
    h: &BucketHandle,
    key: &str,
    version_id: Option<&str>,
    principal: Option<&Principal>,
    what: &str,
) -> AuditEvent {
    AuditEvent {
        action: "s3.lock.bypass".into(),
        principal: principal.cloned(),
        bucket: h.record.name.clone(),
        key: Some(key.to_string()),
        version_id: version_id.map(str::to_string),
        details: serde_json::json!({ "operation": what, "mode": "GOVERNANCE" }),
    }
}

/// Flushes the file system holding the volume (quiesce).
fn sync_filesystem(path: &std::path::Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let dir = std::fs::File::open(path)?;
        let fd = std::os::fd::AsRawFd::as_raw_fd(&dir);
        // SAFETY: `fd` is an open descriptor owned by `dir` for the call.
        if unsafe { libc::syncfs(fd) } != 0 {
            return Err(Error::Io(std::io::Error::last_os_error()));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        // SAFETY: sync(2) takes no arguments and cannot fail.
        unsafe { libc::sync() };
    }
    Ok(())
}

/// A bucket tree on the volume without a registration on this node and
/// without a committed delete (see [`Engine::orphans`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanBucket {
    /// The bucket id (32 hex digits; any other name is a foreign entry).
    pub bucket_id: String,
    /// `.tfs3/meta/<id>.db` exists.
    pub database: bool,
    /// `data/<id>` exists.
    pub data: bool,
    /// `.tfs3/tmp/mpu/<id>` exists.
    pub uploads: bool,
    /// A delete of this bucket began and was interrupted before it was
    /// known whether the registration went (review S3-6-3 B4): kept for an
    /// administrator, never removed automatically.
    pub delete_intent: bool,
    /// Symbolic links in the bucket's trees, relative to the volume root
    /// (audit S3-6-3 N21): such a bucket is neither registered nor removed
    /// by the engine.
    pub symlinks: Vec<String>,
    /// What the database holds (read only).
    pub summary: Option<super::meta::DbSummary>,
    /// Why the database could not be read.
    pub error: Option<String>,
}

impl OrphanBucket {
    /// Refuses an orphan whose content cannot be trusted to stay inside
    /// the volume, or whose locks are unknown.
    fn refuse_untrusted(&self) -> Result<()> {
        let id = &self.bucket_id;
        if let Some(e) = &self.error {
            return Err(Error::AccessDenied(format!(
                "the database of bucket {id} cannot be read ({e}); its locks are unknown"
            )));
        }
        if !self.symlinks.is_empty() {
            return Err(Error::AccessDenied(format!(
                "bucket {id} holds symbolic links ({}); remove them by hand first",
                self.symlinks.join(", ")
            )));
        }
        if let Some(sum) = &self.summary {
            if sum.unreadable_locks > 0 {
                return Err(Error::AccessDenied(format!(
                    "bucket {id} holds {} versions whose Object Lock metadata cannot be read",
                    sum.unreadable_locks
                )));
            }
            if sum.invalid_paths > 0 {
                return Err(Error::AccessDenied(format!(
                    "the database of bucket {id} names {} files outside the volume layout",
                    sum.invalid_paths
                )));
            }
        }
        Ok(())
    }
}

/// The orphans on a volume and its foreign entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VolumeScan {
    pub orphans: Vec<OrphanBucket>,
    /// Entries where only bucket trees belong whose names are not bucket
    /// ids (a `.DS_Store`, a copy's leftovers), relative to the volume root
    /// (review S3-6-3 D5). Reported, never removed or registered.
    pub foreign: Vec<String>,
}

#[derive(Debug, Clone)]
enum Scan {
    /// Every orphan with the symbolic links at the top of its trees; no
    /// database is opened.
    Tops,
    /// Ids only.
    IdsOnly,
    /// This orphan in full (database summary and a walk of its trees).
    One(String),
}

fn orphans_on(
    vol: &Volume,
    live: &std::collections::HashSet<String>,
    scan: Scan,
) -> Result<VolumeScan> {
    use super::volume::{is_bucket_id, symlinks_under, DeleteMark};
    let mut found: std::collections::BTreeMap<String, OrphanBucket> = Default::default();
    let mut foreign = Vec::new();
    fn entry<'a>(
        found: &'a mut std::collections::BTreeMap<String, OrphanBucket>,
        id: &str,
    ) -> &'a mut OrphanBucket {
        found.entry(id.to_string()).or_insert_with(|| OrphanBucket {
            bucket_id: id.to_string(),
            database: false,
            data: false,
            uploads: false,
            delete_intent: false,
            symlinks: Vec::new(),
            summary: None,
            error: None,
        })
    }
    let names = |dir: PathBuf| -> Result<Vec<String>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir)? {
            out.push(e?.file_name().to_string_lossy().into_owned());
        }
        Ok(out)
    };
    let root = vol.root().to_path_buf();
    let rel = |p: &std::path::Path| -> String {
        p.strip_prefix(&root)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned()
    };
    // `Some(true)`: an orphan; `Some(false)`: registered or being removed.
    let classify = |id: &str| -> Result<bool> {
        if live.contains(id) {
            return Ok(false);
        }
        Ok(vol.delete_mark(id)? != Some(DeleteMark::Committed))
    };
    let meta = vol.meta_dir();
    for name in names(meta.clone())? {
        // `<id>.db` with its `-wal` and `-shm`.
        let id = ["", "-wal", "-shm"]
            .iter()
            .find_map(|sfx| name.strip_suffix(&format!(".db{sfx}")))
            .filter(|id| is_bucket_id(id));
        let Some(id) = id else {
            foreign.push(rel(&meta.join(&name)));
            continue;
        };
        if classify(id)? {
            let e = entry(&mut found, id);
            if name == format!("{id}.db") {
                e.database = true;
            }
        }
    }
    for (dir, uploads) in [(vol.data_root(), false), (vol.mpu_root(), true)] {
        for id in names(dir.clone())? {
            if !is_bucket_id(&id) {
                foreign.push(rel(&dir.join(&id)));
                continue;
            }
            if classify(&id)? {
                let e = entry(&mut found, &id);
                if uploads {
                    e.uploads = true;
                } else {
                    e.data = true;
                }
            }
        }
    }
    let tomb = vol.tombstone_dir();
    for name in names(tomb.clone())? {
        let id = name
            .strip_suffix(".deleting")
            .or_else(|| name.strip_suffix(".deleted"))
            .unwrap_or(&name);
        if !is_bucket_id(id) {
            foreign.push(rel(&tomb.join(&name)));
        }
    }
    let now = now_ms();
    let mut out: Vec<OrphanBucket> = found.into_values().collect();
    for o in &mut out {
        o.delete_intent = vol.delete_mark(&o.bucket_id)? == Some(DeleteMark::Intent);
        let id = o.bucket_id.clone();
        let db = meta.join(format!("{id}.db"));
        let mut tops = vec![db.clone()];
        for sfx in ["-wal", "-shm"] {
            tops.push(meta.join(format!("{id}.db{sfx}")));
        }
        match &scan {
            Scan::IdsOnly => continue,
            Scan::One(only) if *only != id => continue,
            Scan::One(_) => {
                tops.push(vol.bucket_data_dir(&id));
                tops.push(vol.mpu_root().join(&id));
                for t in &tops {
                    o.symlinks.extend(symlinks_under(t).iter().map(|p| rel(p)));
                }
            }
            Scan::Tops => {
                // Top level only; a removal or registration walks the trees.
                tops.push(vol.bucket_data_dir(&id));
                tops.push(vol.mpu_root().join(&id));
                for t in &tops {
                    if std::fs::symlink_metadata(t).is_ok_and(|m| m.file_type().is_symlink()) {
                        o.symlinks.push(rel(t));
                    }
                }
                continue;
            }
        }
        if o.database && o.symlinks.is_empty() {
            match super::meta::summarize(&db, now) {
                Ok(s) => o.summary = Some(s),
                Err(e) => o.error = Some(e.to_string()),
            }
        }
    }
    foreign.sort();
    Ok(VolumeScan {
        orphans: out,
        foreign,
    })
}

/// The orphans of `scan` whose database can be read (one exists, no link
/// at the top of their trees) and `want` selects.
fn readable_orphans(scan: &VolumeScan, want: impl Fn(&str) -> bool) -> Vec<String> {
    scan.orphans
        .iter()
        .filter(|o| o.database && o.symlinks.is_empty() && want(&o.bucket_id))
        .map(|o| o.bucket_id.clone())
        .collect()
}

/// Reads the databases of orphans without the `trees` lock (review S3-6-3
/// D6). An orphan removed while its database was read may have had its
/// `-wal` and `-shm` created again by the read; those are removed, as a
/// bucket id is never used again.
async fn summarize_orphans(
    vol: &Arc<Volume>,
    ids: Vec<String>,
) -> Result<HashMap<String, std::result::Result<super::meta::DbSummary, String>>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let vol = vol.clone();
    tokio::task::spawn_blocking(move || {
        let now = now_ms();
        let meta = vol.meta_dir();
        ids.into_iter()
            .map(|id| {
                let db = meta.join(format!("{id}.db"));
                let read = super::meta::summarize(&db, now).map_err(|e| e.to_string());
                if std::fs::symlink_metadata(&db).is_err() {
                    for sfx in ["-wal", "-shm"] {
                        let _ = std::fs::remove_file(meta.join(format!("{id}.db{sfx}")));
                    }
                }
                (id, read)
            })
            .collect()
    })
    .await
    .map_err(|e| Error::Internal(e.to_string()))
}

/// Removes a bucket database with its `-wal` and `-shm`. Only a file that
/// is already gone is not an error (review S3-6-3 W14).
fn remove_db_files(db: &std::path::Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut p = db.as_os_str().to_owned();
        p.push(suffix);
        match std::fs::remove_file(PathBuf::from(p)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > 1024 {
        return Err(Error::InvalidArgument(
            "object key must be 1 to 1024 bytes".into(),
        ));
    }
    Ok(())
}

/// Half-open `[start, end)` for a range over an object of `size` bytes.
fn resolve_range(r: ByteRange, size: u64) -> Result<(u64, u64)> {
    match r {
        ByteRange::FromTo(first, last) => {
            if first >= size {
                return Err(Error::InvalidRange { size });
            }
            let end = last.map(|l| l.min(size - 1) + 1).unwrap_or(size);
            if end <= first {
                return Err(Error::InvalidRange { size });
            }
            Ok((first, end))
        }
        ByteRange::Suffix(n) => {
            if n == 0 || size == 0 {
                return Err(Error::InvalidRange { size });
            }
            Ok((size.saturating_sub(n), size))
        }
    }
}

fn etag_matches(cond: &str, etag: &str) -> bool {
    cond.split(',')
        .map(|s| s.trim().trim_start_matches("W/").trim_matches('"'))
        .any(|c| c == "*" || c.eq_ignore_ascii_case(etag))
}

/// RFC 9110 evaluation order as S3 applies it. For copy sources every failure
/// is 412; for GET/HEAD a matching `If-None-Match` / unmodified
/// `If-Modified-Since` is 304.
pub(crate) fn evaluate_read_conditions(
    c: &ReadConditions,
    etag: &str,
    last_modified_ms: i64,
    copy: bool,
) -> Result<()> {
    let lm_s = last_modified_ms.div_euclid(1000);
    let mut if_match_ok = false;
    if let Some(m) = &c.if_match {
        if !etag_matches(m, etag) {
            return Err(Error::PreconditionFailed);
        }
        if_match_ok = true;
    }
    if !if_match_ok {
        if let Some(t) = c.if_unmodified_since_ms {
            if lm_s > t.div_euclid(1000) {
                return Err(Error::PreconditionFailed);
            }
        }
    }
    let not_modified = if copy {
        Error::PreconditionFailed
    } else {
        Error::NotModified {
            etag: etag.to_string(),
            last_modified_ms,
        }
    };
    if let Some(m) = &c.if_none_match {
        if etag_matches(m, etag) {
            return Err(not_modified);
        }
    } else if let Some(t) = c.if_modified_since_ms {
        if lm_s <= t.div_euclid(1000) {
            return Err(not_modified);
        }
    }
    Ok(())
}

/// First half of a multipart object's data id: derived from the upload id so
/// a retried Complete can recognise its own result, hashed so the volume
/// fan-out stays uniform (upload ids start with a timestamp).
fn mpu_data_prefix(upload_id: &str) -> String {
    use sha2::Digest;
    hex::encode(&sha2::Sha256::digest(upload_id.as_bytes())[..8])
}

/// Effective checksum of an upload: (algorithm, type, requested explicitly).
/// An upload created without an algorithm gets CRC64NVME full-object.
pub fn upload_checksum(up: &UploadRecord) -> (ChecksumAlgorithm, ChecksumType, bool) {
    match up
        .checksum_alg
        .as_deref()
        .and_then(ChecksumAlgorithm::parse)
    {
        Some(a) => {
            let ty = up
                .checksum_type
                .as_deref()
                .and_then(ChecksumType::parse)
                .unwrap_or_else(|| a.default_multipart_type());
            (a, ty, true)
        }
        None => (
            ChecksumAlgorithm::Crc64Nvme,
            ChecksumType::FullObject,
            false,
        ),
    }
}

/// Whether every part must come with a checksum: the bucket asks for one,
/// and none was announced for the whole file.
fn parts_need_checksum(rules: TransferRules, up: &UploadRecord) -> Result<bool> {
    let (_, ty, explicit) = upload_checksum(up);
    let of_the_whole =
        rules.source(&up.meta)?.sha256.is_some() || explicit && ty == ChecksumType::FullObject;
    Ok(rules.checksum_required && !of_the_whole)
}

/// Validates the CompleteMultipartUpload part list against the stored parts
/// and computes the object's ETag (`-N`) and checksum. Returns the parts to
/// place, in order, and the record (without data id).
pub(crate) fn assemble(
    up: &UploadRecord,
    stored: &[PartRecord],
    requested: &[CompletePart],
    whole: Option<&(ChecksumAlgorithm, String)>,
    checks: &CompleteChecks,
    min_part_size: u64,
) -> Result<(Vec<PartRecord>, ObjectRecord)> {
    let (alg, ty, _) = upload_checksum(up);
    if let Some(t) = checks.checksum_type.filter(|t| *t != ty) {
        return Err(Error::InvalidRequest(format!(
            "The upload was created using the {} checksum mode. The complete request must use the same checksum mode, not {}.",
            ty.as_str(),
            t.as_str()
        )));
    }
    if requested.is_empty() {
        return Err(Error::InvalidRequest(
            "You must specify at least one part".into(),
        ));
    }
    if requested.len() > MAX_PARTS as usize {
        return Err(Error::InvalidRequest("too many parts".into()));
    }
    let by_number: HashMap<u32, &PartRecord> = stored.iter().map(|p| (p.part_number, p)).collect();
    let mut chosen = Vec::with_capacity(requested.len());
    let mut prev = 0u32;
    for r in requested {
        if r.part_number <= prev {
            return Err(Error::InvalidPartOrder);
        }
        prev = r.part_number;
        let p = by_number.get(&r.part_number).ok_or_else(|| {
            Error::InvalidPart(format!("part {} was not uploaded", r.part_number))
        })?;
        let want = r.etag.trim().trim_matches('"');
        if !want.eq_ignore_ascii_case(&p.etag) {
            return Err(Error::InvalidPart(format!(
                "ETag of part {} does not match",
                r.part_number
            )));
        }
        // Part checksums in another algorithm (implicit CRC64NVME uploads) are not stored.
        if let (Some((a, c)), Some(have)) = (&r.checksum, &p.checksum_value) {
            if *a == upload_checksum(up).0 && c.trim() != have {
                return Err(Error::InvalidPart(format!(
                    "checksum of part {} does not match",
                    r.part_number
                )));
            }
        }
        chosen.push((*p).clone());
    }
    for p in &chosen[..chosen.len() - 1] {
        if p.size < min_part_size {
            return Err(Error::EntityTooSmall(p.part_number));
        }
    }

    let n = chosen.len();
    let md5s: Vec<[u8; 16]> = chosen
        .iter()
        .map(|p| {
            let raw = hex::decode(&p.etag)
                .ok()
                .and_then(|v| <[u8; 16]>::try_from(v).ok());
            raw.ok_or_else(|| {
                Error::Internal(format!(
                    "stored part {} has a malformed ETag",
                    p.part_number
                ))
            })
        })
        .collect::<Result<_>>()?;
    let etag = checksum::multipart_etag(&md5s);
    let size: u64 = chosen.iter().map(|p| p.size).sum();
    if let Some(want) = checks.object_size.filter(|w| *w != size) {
        return Err(Error::InvalidRequest(format!(
            "The provided 'x-amz-mp-object-size' header value {want} does not match the object size {size}"
        )));
    }
    let stored_checksum = {
        {
            let raws: Vec<Vec<u8>> = chosen
                .iter()
                .map(|p| p.checksum_value.as_deref().and_then(checksum::unb64))
                .collect::<Option<_>>()
                .ok_or_else(|| {
                    Error::InvalidPart("a part has no checksum in the upload's algorithm".into())
                })?;
            let (raw, value) = match ty {
                ChecksumType::FullObject => {
                    let mut acc = raws[0].clone();
                    for (raw, p) in raws.iter().zip(&chosen).skip(1) {
                        acc = checksum::crc_combine(alg, &acc, raw, p.size)
                            .ok_or_else(|| Error::Internal("checksum combine".into()))?;
                    }
                    let v = checksum::b64(&acc);
                    (acc, v)
                }
                ChecksumType::Composite => {
                    let c = checksum::composite(alg, &raws);
                    let v = format!("{}-{n}", checksum::b64(&c));
                    (c, v)
                }
            };
            if let Some((walg, wval)) = whole {
                if *walg != alg {
                    return Err(Checked::malformed(*walg, wval));
                }
                // The value of parts ends with their number.
                Checked::header(alg, wval.split('-').next().unwrap_or_default(), &raw)?;
            }
            Some(StoredChecksum {
                algorithm: alg.as_str().into(),
                checksum_type: ty.as_str().into(),
                value,
            })
        }
    };

    let rec = ObjectRecord {
        key: up.key.clone(),
        seq: 0,
        version_id: "null".into(),
        size,
        etag,
        last_modified_ms: now_ms(),
        data_id: None,
        segments: Some(chosen.iter().map(|p| p.size).collect()),
        part_checksums: chosen.iter().map(|p| p.checksum_value.clone()).collect(),
        meta: up.meta.clone(),
        checksum: stored_checksum,
        is_latest: true,
        is_delete_marker: false,
        retention: None,
        legal_hold: false,
        tags: up.tags.clone(),
        // Each segment file names its upload part number; the reader checks
        // it against this list, so parts cannot be swapped.
        sse: up.sse.clone().map(|mut s| {
            s.parts = Some(chosen.iter().map(|p| p.part_number).collect());
            s
        }),
        class: None,
        sha256: None,
    };
    Ok((chosen, rec))
}

fn list_uploads_sql(
    c: &rusqlite::Connection,
    prefix: &str,
    delimiter: Option<&str>,
    key_marker: Option<String>,
    upload_id_marker: Option<String>,
    max: usize,
) -> Result<UploadsPage> {
    // Upload counts per bucket are small (in-progress multipart uploads), so a
    // straightforward ordered scan over the prefix range is enough here.
    let upper = super::list::successor(prefix);
    let mut st = c.prepare_cached(&format!(
        "SELECT {} FROM uploads WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY key, upload_id",
        super::meta::UPLOAD_COLS
    ))?;
    let rows = st
        .query_map(
            rusqlite::params![prefix, upper],
            super::meta::upload_from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let delim = delimiter.filter(|d| !d.is_empty());
    let mut page = UploadsPage {
        uploads: Vec::new(),
        common_prefixes: Vec::new(),
        truncated: false,
        next_key_marker: None,
        next_upload_id_marker: None,
    };
    let mut count = 0usize;
    for u in rows {
        // Resume after (key_marker, upload_id_marker); without an id marker
        // every upload of key_marker itself is skipped.
        if let Some(km) = &key_marker {
            match (u.key.as_str().cmp(km.as_str()), &upload_id_marker) {
                (std::cmp::Ordering::Less, _) => continue,
                (std::cmp::Ordering::Equal, None) => continue,
                (std::cmp::Ordering::Equal, Some(um)) if u.upload_id.as_str() <= um.as_str() => {
                    continue
                }
                _ => {}
            }
        }
        if let Some(d) = delim {
            if let Some(pos) = u.key[prefix.len()..].find(d) {
                let cp = u.key[..prefix.len() + pos + d.len()].to_string();
                if key_marker.as_deref().is_some_and(|m| cp.as_str() <= m) {
                    continue;
                }
                if page.common_prefixes.last() == Some(&cp) {
                    continue;
                }
                if count == max {
                    page.truncated = true;
                    break;
                }
                page.common_prefixes.push(cp.clone());
                page.next_key_marker = Some(cp);
                page.next_upload_id_marker = None;
                count += 1;
                continue;
            }
        }
        if count == max {
            page.truncated = true;
            break;
        }
        page.next_key_marker = Some(u.key.clone());
        page.next_upload_id_marker = Some(u.upload_id.clone());
        page.uploads.push(u);
        count += 1;
    }
    if !page.truncated {
        page.next_key_marker = None;
        page.next_upload_id_marker = None;
    }
    Ok(page)
}

/// Reads a range of a file put together of parts in `dir` and not stored yet.
fn read_parts(
    dir: &Path,
    rec: &ObjectRecord,
    dek: Option<Dek>,
) -> Result<impl Fn(u64, u64) -> Result<ReadStream>> {
    let key = match (&rec.sse, dek) {
        (None, _) => None,
        (Some(s), Some(dek)) => Some(Arc::new(ReadKey {
            dek,
            parts: s.parts.clone().unwrap_or_default(),
        })),
        (Some(_), None) => return Err(Error::Internal("its key could not be read".into())),
    };
    let segments = segments_in(dir, rec.segments.as_deref().unwrap_or_default());
    Ok(move |from, to| {
        let stream = ReadStream::new(segments.clone(), from, to);
        Ok(match &key {
            Some(k) => stream.with_key(k.clone()),
            None => stream,
        })
    })
}

/// What an upload made of parts is, from its two ends.
async fn class_of_parts(
    rec: &ObjectRecord,
    read: impl Fn(u64, u64) -> Result<ReadStream>,
) -> Result<Class> {
    let ends = read_ends(rec.size, read).await?;
    classify(ends, rec.key.clone()).await
}

fn segments_in(dir: &Path, sizes: &[u64]) -> Vec<Segment> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, len)| Segment {
            path: dir.join(segment_name(i)),
            len: *len,
        })
        .collect()
}

/// The part of CompleteMultipartUpload that runs under the upload's turn, in
/// its own task (see `Engine::complete_multipart`). `false`: the SHA-256 of
/// the new file is to be computed yet.
#[allow(clippy::too_many_arguments)]
async fn complete_locked(
    vol: Arc<Volume>,
    h: Arc<BucketHandle>,
    rules: TransferRules,
    min_part_size: u64,
    upload_id: String,
    key: String,
    requested: Vec<CompletePart>,
    whole_checksum: Option<(ChecksumAlgorithm, String)>,
    cond: WriteCond,
    checks: CompleteChecks,
    dek: Option<Dek>,
) -> Result<(PutOutcome, bool)> {
    let (up, stored) = match h.db.begin_complete(upload_id.clone(), key.clone()).await {
        Ok(v) => v,
        Err(Error::NoSuchUpload) => {
            // A retried Complete (the first answer was lost) must see the
            // same success, as on AWS; SDKs retry it on timeouts.
            return match h.db.get(key.clone()).await? {
                Some(rec)
                    if rec.segments.is_some()
                        && rec
                            .data_id
                            .as_deref()
                            .is_some_and(|d| d.starts_with(&mpu_data_prefix(&upload_id))) =>
                {
                    // The retry needs the key of an SSE-C object like the
                    // first Complete did (and refuses one otherwise).
                    match (rec.sse.as_ref(), checks.sse_c.as_ref()) {
                        (Some(s), ck) if s.mode == SseMode::Customer => {
                            ck.ok_or_else(needs_customer_key)?
                                .unwrap(&h.record.bucket_id, s)?;
                        }
                        (_, Some(_)) => return Err(not_applicable()),
                        _ => {}
                    }
                    let out = PutOutcome {
                        version_id: (rec.version_id != "null").then(|| rec.version_id.clone()),
                        expiration: Engine::expiration_of(
                            &h,
                            &rec.key,
                            &rec.tags,
                            rec.size,
                            rec.last_modified_ms,
                        )
                        .await,
                        sse: rec.sse.as_ref().map(|s| s.mode),
                        etag: rec.etag,
                        size: rec.size,
                        checksum: rec.checksum,
                        last_modified_ms: rec.last_modified_ms,
                    };
                    Ok((out, true))
                }
                _ => Err(Error::NoSuchUpload),
            };
        }
        Err(e) => return Err(e),
    };
    let assembled = assemble(
        &up,
        &stored,
        &requested,
        whole_checksum.as_ref(),
        &checks,
        min_part_size,
    )
    .and_then(|(parts, rec)| {
        let (alg, _, _) = upload_checksum(&up);
        let said = whole_checksum.is_some() || parts.iter().all(|p| p.claimed);
        let value = rec.checksum.as_ref().filter(|_| said).map(|c| &c.value);
        let checked = value.map(|v| Checked {
            algorithm: alg.as_str(),
            claimed: v.clone(),
            computed: Some(v.clone()),
        });
        let source = rules.source(&up.meta)?;
        if rules.checksum_required && checked.is_none() && source.sha256.is_none() {
            return Err(Error::ChecksumMissing);
        }
        Ok((parts, rec, source, checked))
    });
    let (rec_parts, mut rec, source, mut checked) = match assembled {
        Ok(v) => v,
        Err(e) => {
            h.db.cancel_complete(upload_id.clone()).await?;
            return Err(e);
        }
    };
    let data_id = format!("{}{}", mpu_data_prefix(&upload_id), random_hex(8));
    let (dest, dir) = match (
        vol.data_path(&h.record.bucket_id, &data_id, true),
        vol.upload_dir(&h.record.bucket_id, &upload_id),
    ) {
        (Ok(d), Ok(u)) => (d, u),
        (Err(e), _) | (_, Err(e)) => {
            h.db.cancel_complete(upload_id.clone()).await?;
            return Err(e);
        }
    };
    let paths: Vec<PathBuf> = rec_parts.iter().map(|p| dir.join(&p.file_name)).collect();
    if let Err(e) = vol.place_segments(&paths, &dest).await {
        let _ = vol.unplace_segments(&dest);
        h.db.cancel_complete(upload_id.clone()).await?;
        return Err(e);
    }
    rec.data_id = Some(data_id);
    rec.key = key;
    let read = read_parts(&dest, &rec, dek);
    let class = match &read {
        Ok(read) => class_of_parts(&rec, read).await,
        Err(e) => Err(Error::Internal(e.to_string())),
    };
    rec.class = match class {
        Ok(c) => Some(c),
        // The file is whole either way; it is looked at again later.
        Err(e) => {
            tracing::warn!(key = %rec.key, "s3: a finished upload was not recognised: {e}");
            None
        }
    };
    let hidden = rec
        .sse
        .as_ref()
        .is_some_and(|s| s.mode == SseMode::Customer);
    // Only a file that has to be compared before it is stored keeps its
    // sender waiting; the others are read afterwards.
    let compares = rules.refuse_same_content || source.id.is_some();
    if source.sha256.is_some() || compares && !hidden {
        let sum = match read.and_then(|read| read(0, rec.size)) {
            Ok(all) => sha256_of(all).await,
            Err(e) => Err(e),
        };
        let compared = sum.and_then(|s| Ok((compared_with(&source, Some(&s))?, s)));
        match compared {
            Ok((c, sum)) => {
                checked = c.or(checked);
                rec.sha256 = (!hidden).then_some(sum);
            }
            Err(e) => {
                let _ = vol.unplace_segments(&dest);
                h.db.cancel_complete(upload_id.clone()).await?;
                return Err(e);
            }
        }
    }
    let summed = hidden || rec.sha256.is_some();
    let mut outcome = PutOutcome {
        etag: rec.etag.clone(),
        size: rec.size,
        checksum: rec.checksum.clone(),
        last_modified_ms: rec.last_modified_ms,
        version_id: None,
        expiration: Engine::expiration_of(&h, &rec.key, &rec.tags, rec.size, rec.last_modified_ms)
            .await,
        sse: rec.sse.as_ref().map(|s| s.mode),
    };
    let lock = up.lock;
    let origin = Origin {
        checked,
        ..Origin::new(Via::Complete, checks.actor.as_deref())
    };
    match h
        .db
        .finish_complete(upload_id.clone(), rec, cond, lock, origin)
        .await
    {
        Ok(r) => {
            if let Some(old) = &r.replaced {
                if let Ok(p) = vol.data_path(&h.record.bucket_id, &old.data_id, old.multipart) {
                    vol.remove_later(p);
                }
            }
            outcome.version_id = reported_version(&r);
            // Parts uploaded but not listed in the request.
            vol.remove_later(dir);
            Ok((outcome, summed))
        }
        Err(e) => {
            let _ = vol.unplace_segments(&dest);
            h.db.cancel_complete(upload_id.clone()).await?;
            Err(e)
        }
    }
}

#[cfg(test)]
pub(crate) mod failpoints {
    use std::cell::{Cell, RefCell};

    use tokio::sync::oneshot;

    use super::Volume;

    /// Where a delete of a bucket on that volume stops once.
    type Barrier = (
        std::path::PathBuf,
        oneshot::Sender<()>,
        oneshot::Receiver<()>,
    );
    static AFTER_CLOSE_IF_EMPTY: parking_lot::Mutex<Option<Barrier>> =
        parking_lot::Mutex::new(None);

    /// The next bucket delete on the volume at `root` stops between the
    /// closing of the empty database and its first lasting step: the receiver
    /// tells that it got there, the sender lets it go on.
    pub fn stop_after_close_if_empty(
        root: &std::path::Path,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (there, reached) = oneshot::channel();
        let (go, on) = oneshot::channel();
        *AFTER_CLOSE_IF_EMPTY.lock() = Some((root.to_path_buf(), there, on));
        (reached, go)
    }

    pub async fn after_close_if_empty(vol: &Volume) {
        let barrier = {
            let mut b = AFTER_CLOSE_IF_EMPTY.lock();
            b.take_if(|(root, ..)| root == vol.root())
        };
        if let Some((_, there, on)) = barrier {
            let _ = there.send(());
            let _ = on.await;
        }
    }

    thread_local! {
        static CRASH_BEFORE_COMMIT: Cell<bool> = const { Cell::new(false) };
        static CRASH_AFTER_DELETE_INTENT: Cell<bool> = const { Cell::new(false) };
        static BEFORE_ORPHAN_REMOVAL: RefCell<Option<Box<dyn FnOnce()>>> =
            const { RefCell::new(None) };
    }

    /// Runs `f` once in the next orphan removal on this thread, between its
    /// checks and the first step that cannot be taken back.
    pub fn on_orphan_removal(f: impl FnOnce() + 'static) {
        BEFORE_ORPHAN_REMOVAL.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    }

    pub fn before_orphan_removal() {
        if let Some(f) = BEFORE_ORPHAN_REMOVAL.with(|h| h.borrow_mut().take()) {
            f()
        }
    }

    /// Makes the next bucket delete on this thread stop right after its
    /// intent mark, as if the process died before the registration went.
    pub fn arm_crash_after_delete_intent() {
        CRASH_AFTER_DELETE_INTENT.with(|c| c.set(true));
    }

    pub fn crash_after_delete_intent() -> bool {
        CRASH_AFTER_DELETE_INTENT.with(|c| c.replace(false))
    }

    /// Makes the next commit on this thread fail as if the process died
    /// between the rename of the data file and the metadata commit.
    pub fn arm_crash_before_commit() {
        CRASH_BEFORE_COMMIT.with(|c| c.set(true));
    }

    pub fn crash_before_commit() -> bool {
        CRASH_BEFORE_COMMIT.with(|c| c.replace(false))
    }
}
