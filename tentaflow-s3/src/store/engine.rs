//! The storage engine: buckets, objects, conditions, ranges, listing,
//! multipart uploads and copies on top of the volume and bucket databases.
//! No s3s types here; `service/` maps requests and errors.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;

use super::checksum::{self, ChecksumAlgorithm, ChecksumType};
use super::io::{write_body, BodyStream, ReadStream, Segment, WriteOutcome};
use super::list::{list_current, ListPage, ListParams};
use super::meta::{
    BucketStats, MetaDb, ObjectMeta, ObjectRecord, PartRecord, PutResult, StoredChecksum,
    UploadRecord, WriteCond,
};
use super::volume::{now_ms, random_hex, segment_name, Durability, Volume};
use crate::error::{Error, Result};
use crate::platform::{BucketRecord, Platform, Principal};

pub const MAX_PARTS: u32 = 10_000;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub volume: PathBuf,
    pub durability: Durability,
    pub region: String,
    /// Minimum size of every part but the last (S3: 5 MiB).
    pub min_part_size: u64,
    /// (instance id, node id) written into a new volume's `format.json`.
    pub ids: Option<(String, String)>,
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

pub struct PutParams {
    pub content_length: Option<u64>,
    /// Base64 `Content-MD5` header.
    pub content_md5: Option<String>,
    pub checksum: ChecksumRequest,
    pub meta: ObjectMeta,
    pub cond: WriteCond,
}

#[derive(Debug, Clone)]
pub struct PutOutcome {
    pub etag: String,
    pub size: u64,
    pub checksum: Option<StoredChecksum>,
    pub last_modified_ms: i64,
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
    pub cond: ReadConditions,
    pub range: Option<ByteRange>,
    pub part_number: Option<u32>,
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
}

#[derive(Debug, Clone)]
pub struct PartOutcome {
    pub etag: String,
    pub checksum: Option<(ChecksumAlgorithm, String)>,
    pub last_modified_ms: i64,
}

#[derive(Debug, Clone)]
pub struct UploadsPage {
    pub uploads: Vec<UploadRecord>,
    pub common_prefixes: Vec<String>,
    pub truncated: bool,
    pub next_key_marker: Option<String>,
    pub next_upload_id_marker: Option<String>,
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
}

pub type CopySourceConditions = ReadConditions;

pub(crate) struct BucketHandle {
    pub record: BucketRecord,
    pub db: Arc<MetaDb>,
}

pub struct Engine {
    vol: Arc<Volume>,
    platform: Arc<dyn Platform>,
    config: EngineConfig,
    buckets: Mutex<HashMap<String, Arc<BucketHandle>>>,
    /// Ids of buckets deleted by this process. A request that looked the
    /// bucket up before the delete must not cache a handle afterwards
    /// (lock order: `buckets`, then `dead`).
    dead: Mutex<std::collections::HashSet<String>>,
    open_lock: tokio::sync::Mutex<()>,
    /// One lock per upload with a Complete in flight, keyed `bucket_id/upload_id`.
    completing: CompletingMap,
    /// Set by `close`: no bucket database is opened again afterwards, so a
    /// request still in flight on a stopped instance cannot reopen one (and
    /// reset uploads another engine on the same volume is completing).
    closed: std::sync::atomic::AtomicBool,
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
        std::fs::create_dir_all(&config.volume)?;
        let vol = Volume::open(&config.volume, config.durability, config.ids.clone())?;
        Ok(Arc::new(Self {
            vol,
            platform,
            config,
            buckets: Mutex::new(HashMap::new()),
            dead: Mutex::new(Default::default()),
            open_lock: tokio::sync::Mutex::new(()),
            completing: Arc::new(Mutex::new(HashMap::new())),
            closed: std::sync::atomic::AtomicBool::new(false),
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

    /// Closes all bucket databases (writers flush and checkpoint).
    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        let all: Vec<_> = self.buckets.lock().drain().collect();
        for (_, h) in all {
            h.db.close();
        }
    }

    // ---------------------------------------------------------------- buckets

    pub(crate) async fn bucket(&self, name: &str) -> Result<Arc<BucketHandle>> {
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Stopped);
        }
        if let Some(h) = self.buckets.lock().get(name) {
            return Ok(h.clone());
        }
        // One cold open at a time: opening resets interrupted completes,
        // which is only safe while no handle of that bucket exists.
        let _open = self.open_lock.lock().await;
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Stopped);
        }
        if let Some(h) = self.buckets.lock().get(name) {
            return Ok(h.clone());
        }
        let record = self
            .platform
            .get_bucket(name)
            .await?
            .ok_or(Error::NoSuchBucket)?;
        let path = self.vol.meta_dir().join(format!("{}.db", record.bucket_id));
        let strict = self.vol.strict();
        let db = tokio::task::spawn_blocking(move || MetaDb::open_existing(&path, strict))
            .await
            .map_err(|e| Error::Internal(e.to_string()))??;
        let mut g = self.buckets.lock();
        if self.dead.lock().contains(&record.bucket_id) {
            drop(g);
            db.close();
            return Err(Error::NoSuchBucket);
        }
        let h = Arc::new(BucketHandle { record, db });
        g.insert(name.to_string(), h.clone());
        Ok(h)
    }

    pub async fn create_bucket(&self, name: &str, owner: &Principal) -> Result<BucketRecord> {
        let record = BucketRecord {
            name: name.to_string(),
            bucket_id: random_hex(16),
            owner_id: owner.owner_id.clone(),
            created_ms: now_ms(),
        };
        // Database first: a registered bucket always has its database.
        let path = self.vol.meta_dir().join(format!("{}.db", record.bucket_id));
        let strict = self.vol.strict();
        let p2 = path.clone();
        let db = tokio::task::spawn_blocking(move || MetaDb::open(&p2, strict))
            .await
            .map_err(|e| Error::Internal(e.to_string()))??;
        if let Err(e) = self.platform.create_bucket(record.clone()).await {
            db.close();
            remove_db_files(&path);
            return Err(e);
        }
        self.buckets.lock().insert(
            name.to_string(),
            Arc::new(BucketHandle {
                record: record.clone(),
                db,
            }),
        );
        Ok(record)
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
        let h = self.bucket(name).await?;
        // Emptiness check and closing are one step in the writer: a write
        // either commits before it (and the delete is refused) or fails after.
        h.db.close_if_empty().await?;
        if let Err(e) = self.platform.delete_bucket(name).await {
            let _ = h.db.reopen().await;
            return Err(e);
        }
        let id = h.record.bucket_id.clone();
        {
            let mut g = self.buckets.lock();
            self.dead.lock().insert(id.clone());
            if g.get(name).is_some_and(|c| Arc::ptr_eq(c, &h)) {
                g.remove(name);
            }
        }
        h.db.close();
        remove_db_files(&self.vol.meta_dir().join(format!("{id}.db")));
        self.vol.trash_tree(&self.vol.bucket_data_dir(&id))?;
        self.vol.trash_tree(&self.vol.mpu_root().join(&id))?;
        Ok(())
    }

    // ---------------------------------------------------------------- objects

    /// Streams `body` to a new file and verifies length and checksums.
    /// The file is removed on any error, so a rejected body leaves nothing.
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
    ) -> Result<WriteOutcome> {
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
                    return Err(Error::ChecksumMismatch(a.as_str()));
                }
            }
            let out = write_body(body, file, alg, extra, content_length, self.vol.strict()).await?;
            if let Some(m) = want_md5 {
                if m != out.md5 {
                    return Err(Error::BadDigest);
                }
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
                    if checksum::unb64(&c).as_deref() != Some(raw.as_slice()) {
                        return Err(Error::ChecksumMismatch(a.as_str()));
                    }
                }
            }
            Ok(out)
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
        let (tmp, file) = self.vol.create_tmp()?;
        let out = self
            .receive(
                tmp.clone(),
                file,
                body,
                p.content_length,
                p.content_md5,
                p.checksum,
                Some(ChecksumAlgorithm::Crc64Nvme),
                None,
            )
            .await?;
        let data_id = random_hex(16);
        let dest = self.vol.data_path(&h.record.bucket_id, &data_id, false);
        if let Err(e) = self.vol.place_file(&tmp, &dest).await {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let rec = ObjectRecord {
            key: key.to_string(),
            seq: 0,
            version_id: "null".into(),
            size: out.size,
            etag: checksum::md5_hex(&out.md5),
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
        };
        self.commit(&h, rec, p.cond, Some(dest)).await
    }

    /// Commits a version whose data is already placed; on refusal the placed
    /// data is removed, on success the replaced data is.
    async fn commit(
        &self,
        h: &BucketHandle,
        rec: ObjectRecord,
        cond: WriteCond,
        placed: Option<PathBuf>,
    ) -> Result<PutOutcome> {
        let outcome = PutOutcome {
            etag: rec.etag.clone(),
            size: rec.size,
            checksum: rec.checksum.clone(),
            last_modified_ms: rec.last_modified_ms,
        };
        #[cfg(test)]
        if failpoints::crash_before_commit() {
            return Err(Error::Internal(
                "failpoint: crash before metadata commit".into(),
            ));
        }
        match h.db.put(rec, cond).await {
            Ok(PutResult { replaced, .. }) => {
                if let Some(old) = replaced {
                    self.vol.remove_later(self.vol.data_path(
                        &h.record.bucket_id,
                        &old.data_id,
                        old.multipart,
                    ));
                }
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

    /// Read stream over `start..end` of a version; its data is not unlinked
    /// by a concurrent overwrite or delete until the stream is dropped.
    fn read_stream(&self, bucket_id: &str, rec: &ObjectRecord, start: u64, end: u64) -> ReadStream {
        let stream = ReadStream::new(self.segments_of(bucket_id, rec), start, end);
        match &rec.data_id {
            Some(id) => stream.with_guard(self.vol.read_guard(self.vol.data_path(
                bucket_id,
                id,
                rec.segments.is_some(),
            ))),
            None => stream,
        }
    }

    fn segments_of(&self, bucket_id: &str, rec: &ObjectRecord) -> Vec<Segment> {
        let Some(data_id) = &rec.data_id else {
            return Vec::new();
        };
        match &rec.segments {
            None => vec![Segment {
                path: self.vol.data_path(bucket_id, data_id, false),
                len: rec.size,
            }],
            Some(sizes) => {
                let dir = self.vol.data_path(bucket_id, data_id, true);
                sizes
                    .iter()
                    .enumerate()
                    .map(|(i, len)| Segment {
                        path: dir.join(segment_name(i)),
                        len: *len,
                    })
                    .collect()
            }
        }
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
        let rec = h.db.get(key.to_string()).await?.ok_or(Error::NoSuchKey)?;
        evaluate_read_conditions(&p.cond, &rec.etag, rec.last_modified_ms, false)?;
        let size = rec.size;
        let parts_count = rec.segments.as_ref().map(|s| s.len() as u32);
        let (start, end, partial) = match (p.part_number, p.range) {
            (Some(_), Some(_)) => {
                return Err(Error::InvalidRequest(
                    "Cannot specify both Range header and partNumber".into(),
                ))
            }
            (Some(n), None) => {
                let sizes = rec.segments.clone().unwrap_or_else(|| vec![size]);
                if n == 0 || n as usize > sizes.len() {
                    // RGW and ceph/s3-tests answer 400 InvalidPart here
                    // (AWS uses 416 InvalidPartNumber); no client relies on
                    // either, the gate suite decides.
                    return Err(Error::InvalidPart(
                        "The requested partnumber is not satisfiable".into(),
                    ));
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
            Some(self.read_stream(&h.record.bucket_id, &rec, start, end))
        } else {
            None
        };
        Ok(GetOutcome {
            record: rec,
            start,
            end,
            partial,
            parts_count,
            part_number: p.part_number,
            body,
        })
    }

    /// Deletes the current object; deleting a missing key succeeds (S3).
    pub async fn delete_object(&self, bucket: &str, key: &str) -> Result<()> {
        let h = self.bucket(bucket).await?;
        if let Some(old) = h.db.delete(key.to_string()).await? {
            self.vol.remove_later(self.vol.data_path(
                &h.record.bucket_id,
                &old.data_id,
                old.multipart,
            ));
        }
        Ok(())
    }

    pub async fn delete_objects(
        &self,
        bucket: &str,
        keys: Vec<String>,
    ) -> Result<Vec<(String, Result<()>)>> {
        let h = self.bucket(bucket).await?;
        // All deletes are queued at once, so the writer commits them in a few batches.
        let futs = keys.into_iter().map(|k| {
            let db = h.db.clone();
            async move {
                let r = db.delete(k.clone()).await;
                (k, r)
            }
        });
        let results = futures::future::join_all(futs).await;
        Ok(results
            .into_iter()
            .map(|(k, r)| {
                let r = r.map(|old| {
                    if let Some(old) = old {
                        self.vol.remove_later(self.vol.data_path(
                            &h.record.bucket_id,
                            &old.data_id,
                            old.multipart,
                        ));
                    }
                });
                (k, r)
            })
            .collect())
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
        Ok(super::token::seal(
            &self.platform.token_key(),
            &h.record.bucket_id,
            marker,
        ))
    }

    pub async fn open_token(&self, bucket: &str, token: &str) -> Result<String> {
        let h = self.bucket(bucket).await?;
        super::token::open(&self.platform.token_key(), &h.record.bucket_id, token)
    }

    // -------------------------------------------------------------- multipart

    pub async fn create_multipart(
        &self,
        bucket: &str,
        key: &str,
        meta: ObjectMeta,
        algorithm: Option<ChecksumAlgorithm>,
        checksum_type: Option<ChecksumType>,
    ) -> Result<String> {
        validate_key(key)?;
        let h = self.bucket(bucket).await?;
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
        h.db.create_upload(UploadRecord {
            upload_id: upload_id.clone(),
            key: key.to_string(),
            initiated_ms,
            meta,
            checksum_alg: algorithm.map(|a| a.as_str().into()),
            checksum_type: algorithm.map(|_| ty.as_str().into()),
        })
        .await?;
        Ok(upload_id)
    }

    async fn upload_for(
        &self,
        h: &Arc<BucketHandle>,
        key: &str,
        upload_id: &str,
    ) -> Result<UploadRecord> {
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
        mut ck: ChecksumRequest,
    ) -> Result<PartOutcome> {
        if !(1..=MAX_PARTS).contains(&part_number) {
            return Err(Error::InvalidArgument(
                "Part number must be an integer between 1 and 10000".into(),
            ));
        }
        let h = self.bucket(bucket).await?;
        let up = self.upload_for(&h, key, upload_id).await?;
        let (up_alg, _, explicit) = upload_checksum(&up);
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
        let (path, file) =
            self.vol
                .create_part_file(&h.record.bucket_id, upload_id, part_number)?;
        let out = self
            .receive(
                path.clone(),
                file,
                body,
                content_length,
                content_md5,
                ck,
                None,
                extra,
            )
            .await?;
        self.record_part(&h, upload_id, part_number, path, out, up_alg)
            .await
    }

    async fn record_part(
        &self,
        h: &Arc<BucketHandle>,
        upload_id: &str,
        part_number: u32,
        path: PathBuf,
        out: WriteOutcome,
        store_alg: ChecksumAlgorithm,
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
        let etag = checksum::md5_hex(&out.md5);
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
        };
        match h.db.put_part(upload_id.to_string(), rec).await {
            Ok(old) => {
                if let Some(old) = old {
                    let dir = self.vol.upload_dir(&h.record.bucket_id, upload_id);
                    let _ = std::fs::remove_file(dir.join(old));
                }
                Ok(PartOutcome {
                    etag,
                    checksum: ck,
                    last_modified_ms: now,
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
        // bucket database is reopened.
        let job = complete_locked(
            self.vol.clone(),
            h,
            self.config.min_part_size,
            upload_id.to_string(),
            key.to_string(),
            requested,
            whole_checksum,
            cond,
            checks,
        );
        tokio::spawn(async move {
            let out = job.await;
            drop(turn);
            drop(slot);
            out
        })
        .await
        .map_err(|e| Error::Internal(format!("complete task: {e}")))?
    }

    pub async fn abort_multipart(&self, bucket: &str, key: &str, upload_id: &str) -> Result<()> {
        let h = self.bucket(bucket).await?;
        self.upload_for(&h, key, upload_id).await?;
        h.db.abort_upload(upload_id.to_string()).await?;
        self.vol
            .remove_later(self.vol.upload_dir(&h.record.bucket_id, upload_id));
        Ok(())
    }

    pub async fn list_parts(
        &self,
        bucket: &str,
        key: &str,
        upload_id: &str,
        marker: u32,
        max_parts: usize,
    ) -> Result<PartsPage> {
        let h = self.bucket(bucket).await?;
        let upload = match h.db.get_upload(upload_id.to_string()).await? {
            Some((u, _)) if u.key == key => u,
            _ => return Err(Error::NoSuchUpload),
        };
        let uid = upload_id.to_string();
        let mut parts = h
            .db
            .read(move |c| {
                let mut st = c.prepare_cached(
                    "SELECT part_number, size, etag, checksum_value, tmp_path, uploaded_ms FROM parts \
                     WHERE upload_id = ?1 AND part_number > ?2 ORDER BY part_number LIMIT ?3",
                )?;
                let rows = st.query_map(
                    rusqlite::params![uid, marker, max_parts as i64 + 1],
                    super::meta::part_from_row,
                )?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await?;
        let truncated = parts.len() > max_parts;
        parts.truncate(max_parts);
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
        cond: &CopySourceConditions,
        range: Option<ByteRange>,
    ) -> Result<(ObjectRecord, BodyStream, u64)> {
        let sh = self.bucket(src_bucket).await?;
        let src = sh
            .db
            .get(src_key.to_string())
            .await?
            .ok_or(Error::NoSuchKey)?;
        evaluate_read_conditions(cond, &src.etag, src.last_modified_ms, true)?;
        let (start, end) = match range {
            // A copy range must lie inside the source (no clamping as in GET).
            Some(ByteRange::FromTo(_, Some(last))) if last >= src.size => {
                return Err(Error::InvalidRange { size: src.size })
            }
            Some(r) => resolve_range(r, src.size)?,
            None => (0, src.size),
        };
        let stream = self.read_stream(&sh.record.bucket_id, &src, start, end);
        let body: BodyStream = Box::pin(futures::StreamExt::map(stream, |r| {
            r.map_err(|e| Box::new(e) as _)
        }));
        Ok((src, body, end - start))
    }

    pub async fn copy_object(
        &self,
        src_bucket: &str,
        src_key: &str,
        dst_bucket: &str,
        dst_key: &str,
        p: CopyParams,
    ) -> Result<PutOutcome> {
        validate_key(dst_key)?;
        if src_bucket == dst_bucket
            && src_key == dst_key
            && p.replace_meta.is_none()
            && p.checksum_algorithm.is_none()
        {
            return Err(Error::InvalidRequest(
                "This copy request is illegal because it is trying to copy an object to itself without changing \
                 the object's metadata, storage class, website redirect location or encryption attributes."
                    .into(),
            ));
        }
        let dh = self.bucket(dst_bucket).await?;
        let (src, body, len) = self
            .open_copy_source(src_bucket, src_key, &p.cond, None)
            .await?;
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
        let out = self
            .receive(tmp.clone(), file, body, Some(len), None, ck, None, None)
            .await?;
        let data_id = random_hex(16);
        let dest = self.vol.data_path(&dh.record.bucket_id, &data_id, false);
        if let Err(e) = self.vol.place_file(&tmp, &dest).await {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let rec = ObjectRecord {
            key: dst_key.to_string(),
            seq: 0,
            version_id: "null".into(),
            size: out.size,
            etag: checksum::md5_hex(&out.md5),
            last_modified_ms: now_ms(),
            data_id: Some(data_id),
            segments: None,
            part_checksums: None,
            meta: p.replace_meta.unwrap_or(src.meta),
            checksum: out.checksum.as_ref().map(|(a, raw)| StoredChecksum {
                algorithm: a.as_str().into(),
                checksum_type: ChecksumType::FullObject.as_str().into(),
                value: checksum::b64(raw),
            }),
        };
        self.commit(&dh, rec, p.dest_cond, Some(dest)).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upload_part_copy(
        &self,
        src_bucket: &str,
        src_key: &str,
        range: Option<ByteRange>,
        cond: CopySourceConditions,
        bucket: &str,
        key: &str,
        upload_id: &str,
        part_number: u32,
    ) -> Result<PartOutcome> {
        if !(1..=MAX_PARTS).contains(&part_number) {
            return Err(Error::InvalidArgument(
                "Part number must be an integer between 1 and 10000".into(),
            ));
        }
        let h = self.bucket(bucket).await?;
        let up = self.upload_for(&h, key, upload_id).await?;
        let (_, body, len) = self
            .open_copy_source(src_bucket, src_key, &cond, range)
            .await?;
        let (up_alg, _, _) = upload_checksum(&up);
        let ck = ChecksumRequest {
            algorithm: Some(up_alg),
            ..Default::default()
        };
        let (path, file) =
            self.vol
                .create_part_file(&h.record.bucket_id, upload_id, part_number)?;
        let out = self
            .receive(path.clone(), file, body, Some(len), None, ck, None, None)
            .await?;
        self.record_part(&h, upload_id, part_number, path, out, up_alg)
            .await
    }
}

fn remove_db_files(db: &std::path::Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut p = db.as_os_str().to_owned();
        p.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(p));
    }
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
                let wraw = wval.split('-').next().and_then(checksum::unb64);
                if *walg != alg || wraw.as_deref() != Some(raw.as_slice()) {
                    return Err(Error::ChecksumMismatch(walg.as_str()));
                }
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
    let mut st = c.prepare_cached(
        "SELECT upload_id, key, initiated_ms, meta, checksum_alg, checksum_type FROM uploads \
         WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY key, upload_id",
    )?;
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

/// The part of CompleteMultipartUpload that runs under the upload's turn, in
/// its own task (see `Engine::complete_multipart`).
#[allow(clippy::too_many_arguments)]
async fn complete_locked(
    vol: Arc<Volume>,
    h: Arc<BucketHandle>,
    min_part_size: u64,
    upload_id: String,
    key: String,
    requested: Vec<CompletePart>,
    whole_checksum: Option<(ChecksumAlgorithm, String)>,
    cond: WriteCond,
    checks: CompleteChecks,
) -> Result<PutOutcome> {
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
                    Ok(PutOutcome {
                        etag: rec.etag,
                        size: rec.size,
                        checksum: rec.checksum,
                        last_modified_ms: rec.last_modified_ms,
                    })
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
    );
    let (rec_parts, mut rec) = match assembled {
        Ok(v) => v,
        Err(e) => {
            h.db.cancel_complete(upload_id.clone()).await?;
            return Err(e);
        }
    };
    let data_id = format!("{}{}", mpu_data_prefix(&upload_id), random_hex(8));
    let dest = vol.data_path(&h.record.bucket_id, &data_id, true);
    let dir = vol.upload_dir(&h.record.bucket_id, &upload_id);
    let paths: Vec<PathBuf> = rec_parts.iter().map(|p| dir.join(&p.file_name)).collect();
    if let Err(e) = vol.place_segments(&paths, &dest).await {
        let _ = vol.unplace_segments(&dest);
        h.db.cancel_complete(upload_id.clone()).await?;
        return Err(e);
    }
    rec.data_id = Some(data_id);
    rec.key = key;
    let outcome = PutOutcome {
        etag: rec.etag.clone(),
        size: rec.size,
        checksum: rec.checksum.clone(),
        last_modified_ms: rec.last_modified_ms,
    };
    match h.db.finish_complete(upload_id.clone(), rec, cond).await {
        Ok(r) => {
            if let Some(old) = r.replaced {
                vol.remove_later(vol.data_path(&h.record.bucket_id, &old.data_id, old.multipart));
            }
            // Parts uploaded but not listed in the request.
            vol.remove_later(vol.upload_dir(&h.record.bucket_id, &upload_id));
            Ok(outcome)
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
    use std::cell::Cell;

    thread_local! {
        static CRASH_BEFORE_COMMIT: Cell<bool> = const { Cell::new(false) };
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
