//! s3s `S3` implementation on top of [`Engine`]. All s3s DTO handling lives
//! here and in `convert.rs`; the engine never sees s3s types.

mod convert;

use std::sync::Arc;

use s3s::dto::*;
use s3s::{S3Error, S3ErrorCode, S3Request, S3Response, S3Result, S3};

use crate::platform::{AuthzRequest, Principal};
use crate::store::engine::{
    CompleteChecks, CompletePart, CopyParams, GetOutcome, GetParams, PutParams,
};
use crate::store::list::{ListEntry, ListPage, ListParams};
use crate::store::meta::ObjectMeta;
use crate::store::Engine;
use convert::*;

const MAX_KEYS: i32 = 1000;

/// The S3 front of one engine.
pub struct S3Engine {
    engine: Arc<Engine>,
}

impl S3Engine {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self { engine }
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }
}

/// The s3s service of one engine: its configuration, SigV4 secrets and
/// access checks come from the engine's platform.
pub fn s3_service(engine: Arc<Engine>) -> s3s::service::S3Service {
    let platform = engine.platform().clone();
    let mut b = s3s::service::S3ServiceBuilder::new(S3Engine::new(engine));
    b.set_config(Arc::new(s3s::config::StaticConfigProvider::new(Arc::new(
        s3_config(),
    ))));
    b.set_auth(crate::auth::PlatformAuth::new(platform.clone()));
    b.set_access(crate::access::PlatformAccess::new(platform));
    b.build()
}

/// s3s configuration matching the engine's expectations (plan §3.5, §3.6).
fn s3_config() -> s3s::config::S3Config {
    let mut c = s3s::config::S3Config::default();
    c.enable_sig_v2 = false;
    // Keep the wire Content-Length: a missing one is rejected (s3s #960).
    c.normalize_content_length = false;
    c.put_object_max_size = Some(5 << 30);
    c.aws_chunked_stream_max_chunk_size = 8 << 20;
    c.xml_max_body_size = 4 << 20;
    c
}

/// Runs `f` as its own task, so dropping the request future does not cancel it.
async fn detached<T: Send + 'static>(
    f: impl std::future::Future<Output = crate::error::Result<T>> + Send + 'static,
) -> crate::error::Result<T> {
    tokio::spawn(f)
        .await
        .map_err(|e| crate::error::Error::Internal(format!("detached task failed: {e}")))?
}

fn principal<T>(req: &S3Request<T>) -> S3Result<Principal> {
    req.extensions.get::<Principal>().cloned().ok_or_else(|| {
        S3Error::with_message(
            S3ErrorCode::AccessDenied,
            "Anonymous access is not allowed.",
        )
    })
}

fn max_keys(v: Option<i32>, name: &str) -> S3Result<usize> {
    match v {
        None => Ok(MAX_KEYS as usize),
        Some(n) if n < 0 => Err(S3Error::with_message(
            S3ErrorCode::InvalidArgument,
            format!("{name} must be a non-negative integer"),
        )),
        Some(n) => Ok(n.min(MAX_KEYS) as usize),
    }
}

fn no_version(v: Option<&String>) -> S3Result<()> {
    match v.map(String::as_str) {
        None | Some("null") => Ok(()),
        Some(_) => Err(S3Error::new(S3ErrorCode::NoSuchVersion)),
    }
}

fn part_number(n: i32) -> S3Result<u32> {
    if (1..=10_000).contains(&n) {
        Ok(n as u32)
    } else {
        Err(S3Error::with_message(
            S3ErrorCode::InvalidArgument,
            "Part number must be an integer between 1 and 10000, inclusive",
        ))
    }
}

/// Request body length: the wire `Content-Length` (s3s replaces it with the
/// decoded length for aws-chunked bodies), else `x-amz-decoded-content-length`.
fn body_length(cl: Option<i64>, headers: &http::HeaderMap) -> S3Result<u64> {
    if let Some(n) = cl {
        return u64::try_from(n).map_err(|_| S3Error::new(S3ErrorCode::InvalidArgument));
    }
    headers
        .get("x-amz-decoded-content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| S3Error::new(S3ErrorCode::MissingContentLength))
}

macro_rules! unsupported {
    ($($cond:expr => $what:literal),* $(,)?) => {
        $(if $cond { return Err(not_implemented($what)); })*
    };
}

fn ensure_write_offset_absent(v: Option<i64>) -> S3Result<()> {
    if v.is_some() {
        return Err(not_implemented("x-amz-write-offset-bytes"));
    }
    Ok(())
}

fn http_date(t: &Timestamp) -> Option<String> {
    let mut buf = Vec::new();
    t.format(s3s::dto::TimestampFormat::HttpDate, &mut buf)
        .ok()?;
    String::from_utf8(buf).ok()
}

fn content_range(o: &GetOutcome) -> Option<String> {
    o.partial.then(|| {
        format!(
            "bytes {}-{}/{}",
            o.start,
            o.end.saturating_sub(1),
            o.record.size
        )
    })
}

fn checksum_enabled(mode: Option<&ChecksumMode>) -> bool {
    mode.is_some_and(|m| m.as_str().eq_ignore_ascii_case("ENABLED"))
}

/// Checksum of part `n` (1-based) of a multipart object, if stored.
fn part_checksum(
    rec: &crate::store::meta::ObjectRecord,
    n: u32,
) -> Option<crate::store::meta::StoredChecksum> {
    let whole = rec.checksum.as_ref()?;
    let value = rec
        .part_checksums
        .as_ref()?
        .get(n.checked_sub(1)? as usize)?;
    Some(crate::store::meta::StoredChecksum {
        algorithm: whole.algorithm.clone(),
        checksum_type: whole.checksum_type.clone(),
        value: value.clone(),
    })
}

/// The response headers shared by GET and HEAD.
struct ObjectHeaders {
    meta: ObjectMeta,
    etag: ETag,
    last_modified: Timestamp,
    content_length: i64,
    content_range: Option<String>,
    parts_count: Option<i32>,
    checksum: Option<crate::store::meta::StoredChecksum>,
}

#[allow(clippy::too_many_arguments)]
fn object_headers(
    o: &GetOutcome,
    checksum_mode: Option<&ChecksumMode>,
    rcc: Option<String>,
    rcd: Option<String>,
    rce: Option<String>,
    rcl: Option<String>,
    rct: Option<String>,
    rex: Option<&Timestamp>,
) -> ObjectHeaders {
    let mut meta = o.record.meta.clone();
    if rcc.is_some() {
        meta.cache_control = rcc;
    }
    if rcd.is_some() {
        meta.content_disposition = rcd;
    }
    if rce.is_some() {
        meta.content_encoding = rce;
    }
    if rcl.is_some() {
        meta.content_language = rcl;
    }
    if rct.is_some() {
        meta.content_type = rct;
    }
    if let Some(e) = rex.and_then(http_date) {
        meta.expires = Some(e);
    }
    let whole = o.start == 0 && o.end == o.record.size;
    ObjectHeaders {
        etag: etag(&o.record.etag),
        last_modified: ts(o.record.last_modified_ms),
        content_length: (o.end - o.start) as i64,
        content_range: content_range(o),
        parts_count: o.parts_count.map(|n| n as i32),
        checksum: if !checksum_enabled(checksum_mode) {
            None
        } else if whole {
            o.record.checksum.clone()
        } else {
            // A part of a multipart object carries the part's own checksum.
            o.part_number.and_then(|n| part_checksum(&o.record, n))
        },
        meta,
    }
}

macro_rules! fill_object_output {
    ($out:ident, $h:expr) => {{
        let h = $h;
        $out.accept_ranges = Some("bytes".into());
        $out.e_tag = Some(h.etag);
        $out.last_modified = Some(h.last_modified);
        $out.content_length = Some(h.content_length);
        $out.content_range = h.content_range;
        $out.parts_count = h.parts_count;
        $out.metadata = metadata_map(&h.meta);
        $out.content_type = h.meta.content_type.clone();
        $out.content_encoding = h.meta.content_encoding.clone();
        $out.content_disposition = h.meta.content_disposition.clone();
        $out.content_language = h.meta.content_language.clone();
        $out.cache_control = h.meta.cache_control.clone();
        $out.expires = h.meta.expires.clone();
        if let Some(c) = h.checksum {
            $out.checksum_type = Some(checksum_type_dto(&c));
            set_checksum!($out, c.algorithm.as_str(), c.value);
        }
    }};
}

fn list_contents(
    page: &ListPage,
    enc: &Enc,
    owner_id: Option<&str>,
) -> (Vec<Object>, Vec<CommonPrefix>) {
    let mut contents = Vec::new();
    let mut prefixes = Vec::new();
    for e in &page.entries {
        match e {
            ListEntry::Object(r) => contents.push(Object {
                key: Some(enc(r.key.clone())),
                size: Some(r.size as i64),
                e_tag: Some(etag(&r.etag)),
                last_modified: Some(ts(r.last_modified_ms)),
                storage_class: Some(ObjectStorageClass::from(
                    r.storage_class.clone().unwrap_or_else(|| "STANDARD".into()),
                )),
                owner: owner_id.map(owner),
                ..Default::default()
            }),
            ListEntry::CommonPrefix(p) => prefixes.push(CommonPrefix {
                prefix: Some(enc(p.clone())),
            }),
        }
    }
    (contents, prefixes)
}

/// A "no such configuration" answer: 404 with the given S3 code.
fn not_configured(code: S3ErrorCode, msg: &'static str) -> S3Error {
    let mut e = S3Error::with_message(code, msg);
    e.set_status_code(http::StatusCode::NOT_FOUND);
    e
}

/// The only ACL there is before S3-2: the owner has FULL_CONTROL.
fn full_control(owner_id: &str) -> Grant {
    Grant {
        grantee: Some(Grantee {
            display_name: Some(owner_id.to_string()),
            id: Some(owner_id.to_string()),
            type_: Type::from_static(Type::CANONICAL_USER),
            email_address: None,
            uri: None,
        }),
        permission: Some(Permission::from_static(Permission::FULL_CONTROL)),
    }
}

/// An `AccessControlPolicy` body that grants only FULL_CONTROL to the owner.
fn owner_only(p: &AccessControlPolicy, owner_id: &str) -> bool {
    p.grants.as_ref().is_none_or(|g| {
        g.iter().all(|g| {
            g.permission.as_ref().map(|p| p.as_str()) == Some(Permission::FULL_CONTROL)
                && g.grantee
                    .as_ref()
                    .is_some_and(|e| e.id.as_deref() == Some(owner_id))
        })
    })
}

fn copy_source(cs: &CopySource) -> S3Result<(String, String)> {
    match cs {
        CopySource::Bucket {
            bucket,
            key,
            version_id,
        } => {
            no_version(version_id.as_ref().map(|v| v.to_string()).as_ref())?;
            Ok((bucket.to_string(), key.to_string()))
        }
        _ => Err(not_implemented("Access point copy sources")),
    }
}

impl S3Engine {
    async fn bucket_exists(&self, bucket: &str) -> S3Result<crate::platform::BucketRecord> {
        self.engine.head_bucket(bucket).await.map_err(s3err)
    }

    /// The object must exist (NoSuchKey otherwise); returns its bucket.
    async fn object_exists(
        &self,
        bucket: &str,
        key: &str,
    ) -> S3Result<crate::platform::BucketRecord> {
        let b = self.bucket_exists(bucket).await?;
        self.engine
            .head_object(bucket, key, GetParams::default())
            .await
            .map_err(s3err)?;
        Ok(b)
    }

    /// The destination is checked by `S3Access`; the copy source needs its own read check.
    async fn authorize_source(&self, p: &Principal, bucket: &str, key: &str) -> S3Result<()> {
        self.engine
            .platform()
            .authorize(&AuthzRequest {
                principal: Some(p),
                operation: "GetObject",
                bucket: Some(bucket),
                key: Some(key),
                prefix: None,
            })
            .await
            .map_err(s3err)
    }
}

#[async_trait::async_trait]
impl S3 for S3Engine {
    // ---------------------------------------------------------------- buckets

    async fn list_buckets(
        &self,
        req: S3Request<ListBucketsInput>,
    ) -> S3Result<S3Response<ListBucketsOutput>> {
        let p = principal(&req)?;
        let prefix = req.input.prefix.clone();
        let mut buckets: Vec<_> = self
            .engine
            .list_buckets()
            .await
            .map_err(s3err)?
            .into_iter()
            .filter(|b| b.owner_id == p.owner_id)
            .filter(|b| prefix.as_deref().is_none_or(|pre| b.name.starts_with(pre)))
            .collect();
        buckets.sort_by(|a, b| a.name.cmp(&b.name));
        let region = self.engine.region().to_string();
        Ok(S3Response::new(ListBucketsOutput {
            buckets: Some(
                buckets
                    .into_iter()
                    .map(|b| Bucket {
                        name: Some(b.name),
                        creation_date: Some(ts(b.created_ms)),
                        bucket_region: Some(region.clone()),
                        ..Default::default()
                    })
                    .collect(),
            ),
            owner: Some(owner(&p.owner_id)),
            prefix,
            ..Default::default()
        }))
    }

    async fn create_bucket(
        &self,
        req: S3Request<CreateBucketInput>,
    ) -> S3Result<S3Response<CreateBucketOutput>> {
        let p = principal(&req)?;
        let i = &req.input;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        unsupported!(
            i.object_lock_enabled_for_bucket == Some(true) => "Object lock",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write.is_some() || i.grant_write_acp.is_some() => "ACL grants",
        );
        if let Some(lc) = i
            .create_bucket_configuration
            .as_ref()
            .and_then(|c| c.location_constraint.as_ref())
        {
            if lc.as_str() != self.engine.region() {
                return Err(S3Error::with_message(
                    S3ErrorCode::InvalidLocationConstraint,
                    "The specified location-constraint is not valid",
                ));
            }
        }
        self.engine
            .create_bucket(&i.bucket, &p)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(CreateBucketOutput {
            location: Some(format!("/{}", i.bucket)),
            ..Default::default()
        }))
    }

    async fn head_bucket(
        &self,
        req: S3Request<HeadBucketInput>,
    ) -> S3Result<S3Response<HeadBucketOutput>> {
        self.engine
            .head_bucket(&req.input.bucket)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(HeadBucketOutput {
            bucket_region: Some(self.engine.region().to_string()),
            ..Default::default()
        }))
    }

    async fn get_bucket_location(
        &self,
        req: S3Request<GetBucketLocationInput>,
    ) -> S3Result<S3Response<GetBucketLocationOutput>> {
        self.engine
            .head_bucket(&req.input.bucket)
            .await
            .map_err(s3err)?;
        let region = self.engine.region();
        Ok(S3Response::new(GetBucketLocationOutput {
            // us-east-1 is reported as an empty constraint.
            location_constraint: (region != "us-east-1")
                .then(|| BucketLocationConstraint::from(region.to_string())),
        }))
    }

    async fn delete_bucket(
        &self,
        req: S3Request<DeleteBucketInput>,
    ) -> S3Result<S3Response<DeleteBucketOutput>> {
        let engine = self.engine.clone();
        let bucket = req.input.bucket.clone();
        detached(async move { engine.delete_bucket(&bucket).await })
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketOutput::default()))
    }

    // ---------------------------------------------------------------- objects

    async fn put_object(
        &self,
        req: S3Request<PutObjectInput>,
    ) -> S3Result<S3Response<PutObjectOutput>> {
        let S3Request {
            input: i,
            headers,
            trailing_headers,
            ..
        } = req;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        unsupported!(
            i.server_side_encryption.is_some() || i.sse_customer_algorithm.is_some() || i.ssekms_key_id.is_some()
                => "Server-side encryption",
            i.tagging.is_some() => "Object tagging",
            i.object_lock_mode.is_some() || i.object_lock_legal_hold_status.is_some()
                || i.object_lock_retain_until_date.is_some() => "Object lock",
            i.website_redirect_location.is_some() => "Website redirects",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
        );
        ensure_write_offset_absent(i.write_offset_bytes)?;
        let len = body_length(i.content_length, &headers)?;
        let checksum = checksum_request(
            &headers,
            ChecksumHeaders {
                crc32: i.checksum_crc32.as_ref(),
                crc32c: i.checksum_crc32c.as_ref(),
                crc64nvme: i.checksum_crc64nvme.as_ref(),
                sha1: i.checksum_sha1.as_ref(),
                sha256: i.checksum_sha256.as_ref(),
            },
            i.checksum_algorithm.as_ref(),
            trailing_headers,
        )?;
        let storage_class = storage_class_ok(i.storage_class.as_ref())?;
        let cond = write_cond(i.if_match.as_ref(), i.if_none_match.as_ref())?;
        let meta = object_meta(
            i.content_type,
            i.content_encoding,
            i.content_disposition,
            i.content_language,
            i.cache_control,
            i.expires,
            i.metadata,
            storage_class,
        );
        let body: crate::store::io::BodyStream = match i.body {
            Some(b) => Box::pin(b),
            None => Box::pin(futures::stream::empty()),
        };
        let out = self
            .engine
            .put_object(
                &i.bucket,
                &i.key,
                body,
                PutParams {
                    content_length: Some(len),
                    content_md5: i.content_md5,
                    checksum,
                    meta,
                    cond,
                },
            )
            .await
            .map_err(s3err)?;
        let mut o = PutObjectOutput {
            e_tag: Some(etag(&out.etag)),
            size: Some(out.size as i64),
            ..Default::default()
        };
        if let Some(c) = out.checksum {
            o.checksum_type = Some(checksum_type_dto(&c));
            set_checksum!(o, c.algorithm.as_str(), c.value);
        }
        Ok(S3Response::new(o))
    }

    async fn get_object(
        &self,
        req: S3Request<GetObjectInput>,
    ) -> S3Result<S3Response<GetObjectOutput>> {
        let i = req.input;
        no_version(i.version_id.as_ref())?;
        unsupported!(i.sse_customer_algorithm.is_some() => "Server-side encryption");
        let params = GetParams {
            cond: read_conditions(
                i.if_match.as_ref(),
                i.if_none_match.as_ref(),
                i.if_modified_since.as_ref(),
                i.if_unmodified_since.as_ref(),
            ),
            range: i.range.as_ref().map(byte_range),
            part_number: i.part_number.map(part_number).transpose()?,
        };
        let mut o = self
            .engine
            .get_object(&i.bucket, &i.key, params)
            .await
            .map_err(s3err)?;
        let h = object_headers(
            &o,
            i.checksum_mode.as_ref(),
            i.response_cache_control,
            i.response_content_disposition,
            i.response_content_encoding,
            i.response_content_language,
            i.response_content_type,
            i.response_expires.as_ref(),
        );
        let mut out = GetObjectOutput::default();
        fill_object_output!(out, h);
        out.storage_class = o.record.meta.storage_class.clone().map(StorageClass::from);
        out.body = Some(match o.body.take() {
            Some(s) => StreamingBlob::wrap(s),
            None => StreamingBlob::from_bytes(bytes::Bytes::new()),
        });
        Ok(S3Response::new(out))
    }

    async fn head_object(
        &self,
        req: S3Request<HeadObjectInput>,
    ) -> S3Result<S3Response<HeadObjectOutput>> {
        let i = req.input;
        no_version(i.version_id.as_ref())?;
        unsupported!(i.sse_customer_algorithm.is_some() => "Server-side encryption");
        let params = GetParams {
            cond: read_conditions(
                i.if_match.as_ref(),
                i.if_none_match.as_ref(),
                i.if_modified_since.as_ref(),
                i.if_unmodified_since.as_ref(),
            ),
            range: i.range.as_ref().map(byte_range),
            part_number: i.part_number.map(part_number).transpose()?,
        };
        let o = self
            .engine
            .head_object(&i.bucket, &i.key, params)
            .await
            .map_err(s3err)?;
        let h = object_headers(
            &o,
            i.checksum_mode.as_ref(),
            i.response_cache_control,
            i.response_content_disposition,
            i.response_content_encoding,
            i.response_content_language,
            i.response_content_type,
            i.response_expires.as_ref(),
        );
        let mut out = HeadObjectOutput::default();
        fill_object_output!(out, h);
        out.storage_class = o.record.meta.storage_class.clone().map(StorageClass::from);
        Ok(S3Response::new(out))
    }

    async fn delete_object(
        &self,
        req: S3Request<DeleteObjectInput>,
    ) -> S3Result<S3Response<DeleteObjectOutput>> {
        let i = req.input;
        no_version(i.version_id.as_ref())?;
        unsupported!(
            i.if_match.is_some() || i.if_match_last_modified_time.is_some() || i.if_match_size.is_some()
                => "Conditional deletes",
        );
        self.engine
            .delete_object(&i.bucket, &i.key)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteObjectOutput::default()))
    }

    async fn delete_objects(
        &self,
        req: S3Request<DeleteObjectsInput>,
    ) -> S3Result<S3Response<DeleteObjectsOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        if i.delete.objects.len() > 1000 {
            return Err(S3Error::with_message(
                S3ErrorCode::MalformedXML,
                "The request must contain no more than 1000 keys",
            ));
        }
        let quiet = i.delete.quiet == Some(true);
        let mut errors = Vec::new();
        let mut keys = Vec::new();
        for o in i.delete.objects {
            if no_version(o.version_id.as_ref()).is_err() {
                errors.push(Error {
                    code: Some("NoSuchVersion".into()),
                    key: Some(o.key),
                    message: Some("The specified version does not exist.".into()),
                    version_id: o.version_id,
                });
                continue;
            }
            // `S3Access` checked DeleteObjects on the bucket; each key is checked as DeleteObject.
            let allowed = self
                .engine
                .platform()
                .authorize(&AuthzRequest {
                    principal: Some(&p),
                    operation: "DeleteObject",
                    bucket: Some(&i.bucket),
                    key: Some(&o.key),
                    prefix: None,
                })
                .await;
            match allowed {
                Ok(()) => keys.push(o.key),
                Err(e) => {
                    let e = s3err(e);
                    errors.push(Error {
                        code: Some(e.code().as_str().to_string()),
                        key: Some(o.key),
                        message: e.message().map(str::to_string),
                        version_id: None,
                    });
                }
            }
        }
        let results = self
            .engine
            .delete_objects(&i.bucket, keys)
            .await
            .map_err(s3err)?;
        let mut deleted = Vec::new();
        for (key, r) in results {
            match r {
                Ok(()) => {
                    if !quiet {
                        deleted.push(DeletedObject {
                            key: Some(key),
                            ..Default::default()
                        })
                    }
                }
                Err(e) => {
                    let e = s3err(e);
                    errors.push(Error {
                        code: Some(e.code().as_str().to_string()),
                        key: Some(key),
                        message: e.message().map(str::to_string),
                        version_id: None,
                    });
                }
            }
        }
        Ok(S3Response::new(DeleteObjectsOutput {
            deleted: Some(deleted),
            errors: (!errors.is_empty()).then_some(errors),
            ..Default::default()
        }))
    }

    // ---------------------------------------------------------------- listing

    async fn list_objects(
        &self,
        req: S3Request<ListObjectsInput>,
    ) -> S3Result<S3Response<ListObjectsOutput>> {
        let i = req.input;
        let max = max_keys(i.max_keys, "max-keys")?;
        let enc = encoder(i.encoding_type.as_ref());
        let prefix = i.prefix.clone().unwrap_or_default();
        let delimiter = i.delimiter.clone().filter(|d| !d.is_empty());
        let (bucket, page) = self
            .engine
            .list_objects(
                &i.bucket,
                ListParams {
                    prefix,
                    delimiter: delimiter.clone(),
                    marker: i.marker.clone().filter(|m| !m.is_empty()),
                    max_keys: max,
                },
            )
            .await
            .map_err(s3err)?;
        let (contents, prefixes) = list_contents(&page, &enc, Some(&bucket.owner_id));
        Ok(S3Response::new(ListObjectsOutput {
            name: Some(i.bucket),
            prefix: Some(enc(i.prefix.unwrap_or_default())),
            marker: Some(enc(i.marker.unwrap_or_default())),
            max_keys: Some(max as i32),
            is_truncated: Some(page.truncated),
            next_marker: if page.truncated && delimiter.is_some() {
                page.next_marker.clone().map(|m| enc(m))
            } else {
                None
            },
            contents: Some(contents),
            common_prefixes: Some(prefixes),
            delimiter: delimiter.map(|d| enc(d)),
            encoding_type: i.encoding_type,
            ..Default::default()
        }))
    }

    async fn list_objects_v2(
        &self,
        req: S3Request<ListObjectsV2Input>,
    ) -> S3Result<S3Response<ListObjectsV2Output>> {
        let i = req.input;
        let max = max_keys(i.max_keys, "max-keys")?;
        let enc = encoder(i.encoding_type.as_ref());
        let prefix = i.prefix.clone().unwrap_or_default();
        let delimiter = i.delimiter.clone().filter(|d| !d.is_empty());
        // An empty token is no token (AWS and s3-tests).
        let marker = match i.continuation_token.as_ref().filter(|t| !t.is_empty()) {
            Some(t) => Some(self.engine.open_token(&i.bucket, t).await.map_err(s3err)?),
            None => i.start_after.clone().filter(|s| !s.is_empty()),
        };
        let (bucket, page) = self
            .engine
            .list_objects(
                &i.bucket,
                ListParams {
                    prefix,
                    delimiter: delimiter.clone(),
                    marker,
                    max_keys: max,
                },
            )
            .await
            .map_err(s3err)?;
        let next = match (&page.next_marker, page.truncated) {
            (Some(m), true) => Some(self.engine.seal_token(&i.bucket, m).await.map_err(s3err)?),
            _ => None,
        };
        let owner_id = (i.fetch_owner == Some(true)).then_some(bucket.owner_id.as_str());
        let (contents, prefixes) = list_contents(&page, &enc, owner_id);
        Ok(S3Response::new(ListObjectsV2Output {
            name: Some(i.bucket),
            prefix: Some(enc(i.prefix.unwrap_or_default())),
            max_keys: Some(max as i32),
            key_count: Some(page.entries.len() as i32),
            continuation_token: i.continuation_token,
            is_truncated: Some(page.truncated),
            next_continuation_token: next,
            contents: Some(contents),
            common_prefixes: Some(prefixes),
            delimiter: delimiter.map(|d| enc(d)),
            encoding_type: i.encoding_type,
            start_after: i.start_after.map(|s| enc(s)),
            ..Default::default()
        }))
    }

    // -------------------------------------------------------------- multipart

    async fn create_multipart_upload(
        &self,
        req: S3Request<CreateMultipartUploadInput>,
    ) -> S3Result<S3Response<CreateMultipartUploadOutput>> {
        let i = req.input;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        unsupported!(
            i.server_side_encryption.is_some() || i.sse_customer_algorithm.is_some() || i.ssekms_key_id.is_some()
                => "Server-side encryption",
            i.tagging.is_some() => "Object tagging",
            i.object_lock_mode.is_some() || i.object_lock_legal_hold_status.is_some()
                || i.object_lock_retain_until_date.is_some() => "Object lock",
            i.website_redirect_location.is_some() => "Website redirects",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
        );
        let alg = i
            .checksum_algorithm
            .as_ref()
            .map(|a| {
                crate::store::checksum::ChecksumAlgorithm::parse(a.as_str())
                    .ok_or_else(|| not_implemented(&format!("Checksum algorithm {}", a.as_str())))
            })
            .transpose()?;
        let ty = checksum_type_from(i.checksum_type.as_ref())?;
        let storage_class = storage_class_ok(i.storage_class.as_ref())?;
        let meta = object_meta(
            i.content_type,
            i.content_encoding,
            i.content_disposition,
            i.content_language,
            i.cache_control,
            i.expires,
            i.metadata,
            storage_class,
        );
        // Same defaults as the engine: CRC64NVME, full-object unless stated otherwise.
        let eff_alg = alg.unwrap_or(crate::store::checksum::ChecksumAlgorithm::Crc64Nvme);
        let eff_ty = ty.unwrap_or_else(|| eff_alg.default_multipart_type());
        let upload_id = self
            .engine
            .create_multipart(&i.bucket, &i.key, meta, alg, ty)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(CreateMultipartUploadOutput {
            bucket: Some(i.bucket),
            key: Some(i.key),
            upload_id: Some(upload_id),
            checksum_algorithm: Some(ChecksumAlgorithm::from(eff_alg.as_str().to_string())),
            checksum_type: Some(ChecksumType::from(eff_ty.as_str().to_string())),
            ..Default::default()
        }))
    }

    async fn upload_part(
        &self,
        req: S3Request<UploadPartInput>,
    ) -> S3Result<S3Response<UploadPartOutput>> {
        let S3Request {
            input: i,
            headers,
            trailing_headers,
            ..
        } = req;
        unsupported!(i.sse_customer_algorithm.is_some() => "Server-side encryption");
        let n = part_number(i.part_number)?;
        let len = body_length(i.content_length, &headers)?;
        let ck = checksum_request(
            &headers,
            ChecksumHeaders {
                crc32: i.checksum_crc32.as_ref(),
                crc32c: i.checksum_crc32c.as_ref(),
                crc64nvme: i.checksum_crc64nvme.as_ref(),
                sha1: i.checksum_sha1.as_ref(),
                sha256: i.checksum_sha256.as_ref(),
            },
            i.checksum_algorithm.as_ref(),
            trailing_headers,
        )?;
        let body: crate::store::io::BodyStream = match i.body {
            Some(b) => Box::pin(b),
            None => Box::pin(futures::stream::empty()),
        };
        let out = self
            .engine
            .upload_part(
                &i.bucket,
                &i.key,
                &i.upload_id,
                n,
                body,
                Some(len),
                i.content_md5,
                ck,
            )
            .await
            .map_err(s3err)?;
        let mut o = UploadPartOutput {
            e_tag: Some(etag(&out.etag)),
            ..Default::default()
        };
        if let Some((alg, v)) = out.checksum {
            set_checksum!(o, alg.as_str(), v);
        }
        Ok(S3Response::new(o))
    }

    async fn complete_multipart_upload(
        &self,
        req: S3Request<CompleteMultipartUploadInput>,
    ) -> S3Result<S3Response<CompleteMultipartUploadOutput>> {
        let i = req.input;
        unsupported!(i.sse_customer_algorithm.is_some() => "Server-side encryption");
        let parts = i
            .multipart_upload
            .and_then(|m| m.parts)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                S3Error::with_message(
                    S3ErrorCode::MalformedXML,
                    "The XML you provided was not well-formed or did not validate against our published schema",
                )
            })?;
        let mut requested = Vec::with_capacity(parts.len());
        for p in parts {
            let n = p
                .part_number
                .ok_or_else(|| S3Error::new(S3ErrorCode::InvalidPart))?;
            use crate::store::checksum::ChecksumAlgorithm as A;
            let checksum = [
                (A::Crc32, p.checksum_crc32),
                (A::Crc32c, p.checksum_crc32c),
                (A::Crc64Nvme, p.checksum_crc64nvme),
                (A::Sha1, p.checksum_sha1),
                (A::Sha256, p.checksum_sha256),
            ]
            .into_iter()
            .find_map(|(a, v)| v.map(|v| (a, v)));
            requested.push(CompletePart {
                part_number: part_number(n).map_err(|_| S3Error::new(S3ErrorCode::InvalidPart))?,
                etag: p.e_tag.map(|e| e.value().to_string()).unwrap_or_default(),
                checksum,
            });
        }
        let whole = ChecksumHeaders {
            crc32: i.checksum_crc32.as_ref(),
            crc32c: i.checksum_crc32c.as_ref(),
            crc64nvme: i.checksum_crc64nvme.as_ref(),
            sha1: i.checksum_sha1.as_ref(),
            sha256: i.checksum_sha256.as_ref(),
        }
        .single()?;
        let cond = write_cond(i.if_match.as_ref(), i.if_none_match.as_ref())?;
        let checks = CompleteChecks {
            checksum_type: checksum_type_from(i.checksum_type.as_ref())?,
            object_size: i
                .mpu_object_size
                .map(|n| {
                    u64::try_from(n).map_err(|_| {
                        S3Error::with_message(
                            S3ErrorCode::InvalidRequest,
                            "x-amz-mp-object-size must be a non-negative integer",
                        )
                    })
                })
                .transpose()?,
        };
        // Runs to the end even if the client disconnects: an interrupted
        // complete would leave the upload locked until the next restart.
        let engine = self.engine.clone();
        let (b, k, u) = (i.bucket.clone(), i.key.clone(), i.upload_id.clone());
        let out = detached(async move {
            engine
                .complete_multipart(&b, &k, &u, requested, whole, cond, checks)
                .await
        })
        .await
        .map_err(s3err)?;
        let mut o = CompleteMultipartUploadOutput {
            bucket: Some(i.bucket),
            key: Some(i.key),
            e_tag: Some(etag(&out.etag)),
            ..Default::default()
        };
        if let Some(c) = out.checksum {
            o.checksum_type = Some(checksum_type_dto(&c));
            set_checksum!(o, c.algorithm.as_str(), c.value);
        }
        Ok(S3Response::new(o))
    }

    async fn abort_multipart_upload(
        &self,
        req: S3Request<AbortMultipartUploadInput>,
    ) -> S3Result<S3Response<AbortMultipartUploadOutput>> {
        let i = req.input;
        unsupported!(i.if_match_initiated_time.is_some() => "x-amz-if-match-initiated-time");
        self.engine
            .abort_multipart(&i.bucket, &i.key, &i.upload_id)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(AbortMultipartUploadOutput::default()))
    }

    async fn list_parts(
        &self,
        req: S3Request<ListPartsInput>,
    ) -> S3Result<S3Response<ListPartsOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let max = max_keys(i.max_parts, "max-parts")?;
        let marker = i.part_number_marker.unwrap_or(0).max(0) as u32;
        let page = self
            .engine
            .list_parts(&i.bucket, &i.key, &i.upload_id, marker, max)
            .await
            .map_err(s3err)?;
        let (eff_alg, eff_ty, _) = crate::store::engine::upload_checksum(&page.upload);
        let alg = Some(eff_alg.as_str().to_string());
        let parts = page
            .parts
            .into_iter()
            .map(|r| {
                let mut part = Part {
                    part_number: Some(r.part_number as i32),
                    size: Some(r.size as i64),
                    e_tag: Some(etag(&r.etag)),
                    last_modified: Some(ts(r.uploaded_ms)),
                    ..Default::default()
                };
                if let (Some(a), Some(v)) = (alg.as_deref(), r.checksum_value) {
                    set_checksum!(part, a, v);
                }
                part
            })
            .collect();
        let who = owner(&p.owner_id);
        Ok(S3Response::new(ListPartsOutput {
            bucket: Some(i.bucket),
            key: Some(i.key),
            upload_id: Some(i.upload_id),
            part_number_marker: Some(marker as i32),
            next_part_number_marker: page.next_marker.map(|n| n as i32),
            max_parts: Some(max as i32),
            is_truncated: Some(page.truncated),
            parts: Some(parts),
            checksum_algorithm: alg.map(ChecksumAlgorithm::from),
            checksum_type: Some(ChecksumType::from(eff_ty.as_str().to_string())),
            initiator: Some(Initiator {
                display_name: who.display_name.clone(),
                id: who.id.clone(),
            }),
            owner: Some(who),
            storage_class: Some(StorageClass::from(
                page.upload
                    .meta
                    .storage_class
                    .unwrap_or_else(|| "STANDARD".into()),
            )),
            ..Default::default()
        }))
    }

    async fn list_multipart_uploads(
        &self,
        req: S3Request<ListMultipartUploadsInput>,
    ) -> S3Result<S3Response<ListMultipartUploadsOutput>> {
        let i = req.input;
        let max = max_keys(i.max_uploads, "max-uploads")?;
        let enc = encoder(i.encoding_type.as_ref());
        let delimiter = i.delimiter.clone().filter(|d| !d.is_empty());
        let (bucket, page) = self
            .engine
            .list_uploads(
                &i.bucket,
                i.prefix.clone().unwrap_or_default(),
                delimiter.clone(),
                i.key_marker.clone().filter(|m| !m.is_empty()),
                i.upload_id_marker.clone().filter(|m| !m.is_empty()),
                max,
            )
            .await
            .map_err(s3err)?;
        let who = owner(&bucket.owner_id);
        let uploads = page
            .uploads
            .into_iter()
            .map(|u| {
                let (alg, ty, _) = crate::store::engine::upload_checksum(&u);
                (u, alg, ty)
            })
            .map(|(u, alg, ty)| MultipartUpload {
                key: Some(enc(u.key)),
                upload_id: Some(u.upload_id),
                initiated: Some(ts(u.initiated_ms)),
                checksum_algorithm: Some(ChecksumAlgorithm::from(alg.as_str().to_string())),
                checksum_type: Some(ChecksumType::from(ty.as_str().to_string())),
                initiator: Some(Initiator {
                    display_name: who.display_name.clone(),
                    id: who.id.clone(),
                }),
                owner: Some(who.clone()),
                storage_class: Some(StorageClass::from(
                    u.meta.storage_class.unwrap_or_else(|| "STANDARD".into()),
                )),
            })
            .collect();
        Ok(S3Response::new(ListMultipartUploadsOutput {
            bucket: Some(i.bucket),
            prefix: i.prefix.map(|p| enc(p)),
            delimiter: delimiter.map(|d| enc(d)),
            key_marker: i.key_marker.map(|k| enc(k)),
            upload_id_marker: i.upload_id_marker,
            next_key_marker: page.next_key_marker.map(|k| enc(k)),
            next_upload_id_marker: page.next_upload_id_marker,
            max_uploads: Some(max as i32),
            is_truncated: Some(page.truncated),
            uploads: Some(uploads),
            common_prefixes: Some(
                page.common_prefixes
                    .into_iter()
                    .map(|p| CommonPrefix {
                        prefix: Some(enc(p)),
                    })
                    .collect(),
            ),
            encoding_type: i.encoding_type,
            ..Default::default()
        }))
    }

    // ------------------------------------------------------------------ copy

    async fn copy_object(
        &self,
        req: S3Request<CopyObjectInput>,
    ) -> S3Result<S3Response<CopyObjectOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        unsupported!(
            i.server_side_encryption.is_some() || i.sse_customer_algorithm.is_some() || i.ssekms_key_id.is_some()
                || i.copy_source_sse_customer_algorithm.is_some() => "Server-side encryption",
            i.tagging.is_some() || i.tagging_directive.is_some() => "Object tagging",
            i.object_lock_mode.is_some() || i.object_lock_legal_hold_status.is_some()
                || i.object_lock_retain_until_date.is_some() => "Object lock",
            i.website_redirect_location.is_some() => "Website redirects",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
        );
        let (src_bucket, src_key) = copy_source(&i.copy_source)?;
        self.authorize_source(&p, &src_bucket, &src_key).await?;
        let storage_class = storage_class_ok(i.storage_class.as_ref())?;
        let replace = match i.metadata_directive.as_ref().map(|d| d.as_str()) {
            None | Some("COPY") => false,
            Some("REPLACE") => true,
            Some(_) => return Err(S3Error::new(S3ErrorCode::InvalidArgument)),
        };
        let replace_meta = replace.then(|| {
            object_meta(
                i.content_type,
                i.content_encoding,
                i.content_disposition,
                i.content_language,
                i.cache_control,
                i.expires,
                i.metadata,
                storage_class.clone(),
            )
        });
        let checksum_algorithm = i
            .checksum_algorithm
            .as_ref()
            .map(|a| {
                crate::store::checksum::ChecksumAlgorithm::parse(a.as_str())
                    .ok_or_else(|| not_implemented(&format!("Checksum algorithm {}", a.as_str())))
            })
            .transpose()?;
        let params = CopyParams {
            cond: read_conditions(
                i.copy_source_if_match.as_ref(),
                i.copy_source_if_none_match.as_ref(),
                i.copy_source_if_modified_since.as_ref(),
                i.copy_source_if_unmodified_since.as_ref(),
            ),
            replace_meta,
            checksum_algorithm,
            dest_cond: write_cond(i.if_match.as_ref(), i.if_none_match.as_ref())?,
        };
        let out = self
            .engine
            .copy_object(&src_bucket, &src_key, &i.bucket, &i.key, params)
            .await
            .map_err(s3err)?;
        let mut r = CopyObjectResult {
            e_tag: Some(etag(&out.etag)),
            last_modified: Some(ts(out.last_modified_ms)),
            ..Default::default()
        };
        if let Some(c) = out.checksum {
            r.checksum_type = Some(checksum_type_dto(&c));
            set_checksum!(r, c.algorithm.as_str(), c.value);
        }
        Ok(S3Response::new(CopyObjectOutput {
            copy_object_result: Some(r),
            ..Default::default()
        }))
    }

    async fn upload_part_copy(
        &self,
        req: S3Request<UploadPartCopyInput>,
    ) -> S3Result<S3Response<UploadPartCopyOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        unsupported!(
            i.sse_customer_algorithm.is_some() || i.copy_source_sse_customer_algorithm.is_some()
                => "Server-side encryption",
        );
        let (src_bucket, src_key) = copy_source(&i.copy_source)?;
        self.authorize_source(&p, &src_bucket, &src_key).await?;
        let n = part_number(i.part_number)?;
        let range = i
            .copy_source_range
            .as_deref()
            .map(parse_copy_range)
            .transpose()?;
        let cond = read_conditions(
            i.copy_source_if_match.as_ref(),
            i.copy_source_if_none_match.as_ref(),
            i.copy_source_if_modified_since.as_ref(),
            i.copy_source_if_unmodified_since.as_ref(),
        );
        let out = self
            .engine
            .upload_part_copy(
                &src_bucket,
                &src_key,
                range,
                cond,
                &i.bucket,
                &i.key,
                &i.upload_id,
                n,
            )
            .await
            .map_err(s3err)?;
        let mut r = CopyPartResult {
            e_tag: Some(etag(&out.etag)),
            last_modified: Some(ts(out.last_modified_ms)),
            ..Default::default()
        };
        if let Some((alg, v)) = out.checksum {
            set_checksum!(r, alg.as_str(), v);
        }
        Ok(S3Response::new(UploadPartCopyOutput {
            copy_part_result: Some(r),
            ..Default::default()
        }))
    }

    // ------------------------------------------- versions and bucket settings
    //
    // Buckets are never versioned before S3-4 and have no ACL grants, policy,
    // CORS, lifecycle, tags or encryption configuration before S3-4..S3-6.
    // The GET calls answer like AWS does for a bucket without that setting
    // (clients probe them: s3-tests cleanup, s3cmd info, mc, SDK helpers).

    async fn list_object_versions(
        &self,
        req: S3Request<ListObjectVersionsInput>,
    ) -> S3Result<S3Response<ListObjectVersionsOutput>> {
        // An unversioned bucket lists each object once, with version id "null".
        let i = req.input;
        let max = max_keys(i.max_keys, "max-keys")?;
        let enc = encoder(i.encoding_type.as_ref());
        let delimiter = i.delimiter.clone().filter(|d| !d.is_empty());
        let marker = i.key_marker.clone().filter(|m| !m.is_empty());
        if let Some(v) = i.version_id_marker.as_deref().filter(|v| !v.is_empty()) {
            if marker.is_none() {
                return Err(S3Error::with_message(
                    S3ErrorCode::InvalidArgument,
                    "A version-id marker cannot be specified without a key marker.",
                ));
            }
            no_version(Some(&v.to_string()))?;
        }
        let (bucket, page) = self
            .engine
            .list_objects(
                &i.bucket,
                ListParams {
                    prefix: i.prefix.clone().unwrap_or_default(),
                    delimiter: delimiter.clone(),
                    marker,
                    max_keys: max,
                },
            )
            .await
            .map_err(s3err)?;
        let (contents, prefixes) = list_contents(&page, &enc, Some(&bucket.owner_id));
        let versions = contents
            .into_iter()
            .map(|o| ObjectVersion {
                key: o.key,
                size: o.size,
                e_tag: o.e_tag,
                last_modified: o.last_modified,
                owner: o.owner,
                is_latest: Some(true),
                version_id: Some("null".into()),
                storage_class: o
                    .storage_class
                    .map(|c| ObjectVersionStorageClass::from(c.as_str().to_string())),
                ..Default::default()
            })
            .collect();
        let next = page.truncated.then(|| page.next_marker.clone()).flatten();
        Ok(S3Response::new(ListObjectVersionsOutput {
            name: Some(i.bucket),
            prefix: Some(enc(i.prefix.unwrap_or_default())),
            key_marker: Some(enc(i.key_marker.unwrap_or_default())),
            version_id_marker: Some(i.version_id_marker.unwrap_or_default()),
            max_keys: Some(max as i32),
            is_truncated: Some(page.truncated),
            next_version_id_marker: next.as_ref().map(|_| "null".to_string()),
            next_key_marker: next.map(|m| enc(m)),
            versions: Some(versions),
            common_prefixes: Some(prefixes),
            delimiter: delimiter.map(|d| enc(d)),
            encoding_type: i.encoding_type,
            ..Default::default()
        }))
    }

    async fn get_bucket_versioning(
        &self,
        req: S3Request<GetBucketVersioningInput>,
    ) -> S3Result<S3Response<GetBucketVersioningOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Ok(S3Response::new(GetBucketVersioningOutput::default()))
    }

    async fn get_bucket_acl(
        &self,
        req: S3Request<GetBucketAclInput>,
    ) -> S3Result<S3Response<GetBucketAclOutput>> {
        let b = self.bucket_exists(&req.input.bucket).await?;
        Ok(S3Response::new(GetBucketAclOutput {
            grants: Some(vec![full_control(&b.owner_id)]),
            owner: Some(owner(&b.owner_id)),
        }))
    }

    async fn put_bucket_acl(
        &self,
        req: S3Request<PutBucketAclInput>,
    ) -> S3Result<S3Response<PutBucketAclOutput>> {
        let i = &req.input;
        let b = self.bucket_exists(&i.bucket).await?;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        unsupported!(
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write.is_some() || i.grant_write_acp.is_some() => "ACL grants",
            i.access_control_policy.as_ref().is_some_and(|p| !owner_only(p, &b.owner_id)) => "ACL grants",
        );
        Ok(S3Response::new(PutBucketAclOutput::default()))
    }

    async fn get_object_acl(
        &self,
        req: S3Request<GetObjectAclInput>,
    ) -> S3Result<S3Response<GetObjectAclOutput>> {
        let i = &req.input;
        no_version(i.version_id.as_ref())?;
        let b = self.object_exists(&i.bucket, &i.key).await?;
        Ok(S3Response::new(GetObjectAclOutput {
            grants: Some(vec![full_control(&b.owner_id)]),
            owner: Some(owner(&b.owner_id)),
            ..Default::default()
        }))
    }

    async fn put_object_acl(
        &self,
        req: S3Request<PutObjectAclInput>,
    ) -> S3Result<S3Response<PutObjectAclOutput>> {
        let i = &req.input;
        no_version(i.version_id.as_ref())?;
        let b = self.object_exists(&i.bucket, &i.key).await?;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        unsupported!(
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
            i.access_control_policy.as_ref().is_some_and(|p| !owner_only(p, &b.owner_id)) => "ACL grants",
        );
        Ok(S3Response::new(PutObjectAclOutput::default()))
    }

    async fn get_object_attributes(
        &self,
        req: S3Request<GetObjectAttributesInput>,
    ) -> S3Result<S3Response<GetObjectAttributesOutput>> {
        let i = req.input;
        no_version(i.version_id.as_ref())?;
        unsupported!(i.sse_customer_algorithm.is_some() => "Server-side encryption");
        let params = GetParams {
            cond: Default::default(),
            range: None,
            part_number: None,
        };
        let o = self
            .engine
            .head_object(&i.bucket, &i.key, params)
            .await
            .map_err(s3err)?;
        let rec = &o.record;
        // One comma-separated header; split and trim whatever s3s left joined.
        let want = |a: &str| {
            i.object_attributes
                .iter()
                .flat_map(|x| x.as_str().split(','))
                .any(|x| x.trim().eq_ignore_ascii_case(a))
        };
        let mut out = GetObjectAttributesOutput {
            last_modified: Some(ts(rec.last_modified_ms)),
            ..Default::default()
        };
        if want(ObjectAttributes::ETAG) {
            out.e_tag = Some(etag(&rec.etag));
        }
        if want(ObjectAttributes::OBJECT_SIZE) {
            out.object_size = Some(rec.size as i64);
        }
        if want(ObjectAttributes::STORAGE_CLASS) {
            out.storage_class = Some(StorageClass::from(
                rec.meta
                    .storage_class
                    .clone()
                    .unwrap_or_else(|| "STANDARD".into()),
            ));
        }
        if want(ObjectAttributes::CHECKSUM) {
            if let Some(c) = &rec.checksum {
                let mut ck = Checksum {
                    checksum_type: Some(checksum_type_dto(c)),
                    ..Default::default()
                };
                set_checksum!(ck, c.algorithm.as_str(), c.value.clone());
                out.checksum = Some(ck);
            }
        }
        if let (true, Some(sizes)) = (want(ObjectAttributes::OBJECT_PARTS), &rec.segments) {
            let marker = i.part_number_marker.unwrap_or(0).max(0) as usize;
            let max = i.max_parts.unwrap_or(1000).clamp(0, 1000) as usize;
            let parts: Vec<ObjectPart> = sizes
                .iter()
                .enumerate()
                .skip(marker)
                .take(max)
                .map(|(idx, size)| {
                    let mut part = ObjectPart {
                        part_number: Some(idx as i32 + 1),
                        size: Some(*size as i64),
                        ..Default::default()
                    };
                    if let Some(c) = part_checksum(rec, idx as u32 + 1) {
                        set_checksum!(part, c.algorithm.as_str(), c.value);
                    }
                    part
                })
                .collect();
            let truncated = marker + parts.len() < sizes.len();
            out.object_parts = Some(GetObjectAttributesParts {
                total_parts_count: Some(sizes.len() as i32),
                part_number_marker: Some(marker as i32),
                next_part_number_marker: parts.last().and_then(|p| p.part_number),
                max_parts: Some(max as i32),
                is_truncated: Some(truncated),
                parts: Some(parts),
            });
        }
        Ok(S3Response::new(out))
    }

    async fn get_object_tagging(
        &self,
        req: S3Request<GetObjectTaggingInput>,
    ) -> S3Result<S3Response<GetObjectTaggingOutput>> {
        let i = &req.input;
        no_version(i.version_id.as_ref())?;
        self.object_exists(&i.bucket, &i.key).await?;
        Ok(S3Response::new(GetObjectTaggingOutput::default()))
    }

    async fn get_bucket_request_payment(
        &self,
        req: S3Request<GetBucketRequestPaymentInput>,
    ) -> S3Result<S3Response<GetBucketRequestPaymentOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Ok(S3Response::new(GetBucketRequestPaymentOutput {
            payer: Some(Payer::from_static(Payer::BUCKET_OWNER)),
        }))
    }

    async fn get_bucket_logging(
        &self,
        req: S3Request<GetBucketLoggingInput>,
    ) -> S3Result<S3Response<GetBucketLoggingOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Ok(S3Response::new(GetBucketLoggingOutput::default()))
    }

    async fn get_bucket_accelerate_configuration(
        &self,
        req: S3Request<GetBucketAccelerateConfigurationInput>,
    ) -> S3Result<S3Response<GetBucketAccelerateConfigurationOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Ok(S3Response::new(
            GetBucketAccelerateConfigurationOutput::default(),
        ))
    }

    async fn get_bucket_notification_configuration(
        &self,
        req: S3Request<GetBucketNotificationConfigurationInput>,
    ) -> S3Result<S3Response<GetBucketNotificationConfigurationOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Ok(S3Response::new(
            GetBucketNotificationConfigurationOutput::default(),
        ))
    }

    async fn get_bucket_policy(
        &self,
        req: S3Request<GetBucketPolicyInput>,
    ) -> S3Result<S3Response<GetBucketPolicyOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::NoSuchBucketPolicy,
            "The bucket policy does not exist",
        ))
    }

    async fn get_bucket_policy_status(
        &self,
        req: S3Request<GetBucketPolicyStatusInput>,
    ) -> S3Result<S3Response<GetBucketPolicyStatusOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::NoSuchBucketPolicy,
            "The bucket policy does not exist",
        ))
    }

    async fn get_bucket_cors(
        &self,
        req: S3Request<GetBucketCorsInput>,
    ) -> S3Result<S3Response<GetBucketCorsOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::NoSuchCORSConfiguration,
            "The CORS configuration does not exist",
        ))
    }

    async fn get_bucket_lifecycle_configuration(
        &self,
        req: S3Request<GetBucketLifecycleConfigurationInput>,
    ) -> S3Result<S3Response<GetBucketLifecycleConfigurationOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::NoSuchLifecycleConfiguration,
            "The lifecycle configuration does not exist",
        ))
    }

    async fn get_bucket_encryption(
        &self,
        req: S3Request<GetBucketEncryptionInput>,
    ) -> S3Result<S3Response<GetBucketEncryptionOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::ServerSideEncryptionConfigurationNotFoundError,
            "The server side encryption configuration was not found",
        ))
    }

    async fn get_bucket_tagging(
        &self,
        req: S3Request<GetBucketTaggingInput>,
    ) -> S3Result<S3Response<GetBucketTaggingOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::NoSuchTagSet,
            "The TagSet does not exist",
        ))
    }

    async fn get_bucket_website(
        &self,
        req: S3Request<GetBucketWebsiteInput>,
    ) -> S3Result<S3Response<GetBucketWebsiteOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::NoSuchWebsiteConfiguration,
            "The specified bucket does not have a website configuration",
        ))
    }

    async fn get_bucket_replication(
        &self,
        req: S3Request<GetBucketReplicationInput>,
    ) -> S3Result<S3Response<GetBucketReplicationOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::ReplicationConfigurationNotFoundError,
            "The replication configuration was not found",
        ))
    }

    async fn get_bucket_ownership_controls(
        &self,
        req: S3Request<GetBucketOwnershipControlsInput>,
    ) -> S3Result<S3Response<GetBucketOwnershipControlsOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::OwnershipControlsNotFoundError,
            "The bucket ownership controls were not found",
        ))
    }

    async fn get_object_lock_configuration(
        &self,
        req: S3Request<GetObjectLockConfigurationInput>,
    ) -> S3Result<S3Response<GetObjectLockConfigurationOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::ObjectLockConfigurationNotFoundError,
            "Object Lock configuration does not exist for this bucket",
        ))
    }

    async fn get_public_access_block(
        &self,
        req: S3Request<GetPublicAccessBlockInput>,
    ) -> S3Result<S3Response<GetPublicAccessBlockOutput>> {
        self.bucket_exists(&req.input.bucket).await?;
        Err(not_configured(
            S3ErrorCode::Custom("NoSuchPublicAccessBlockConfiguration".into()),
            "The public access block configuration was not found",
        ))
    }
}
