//! s3s `S3` implementation on top of [`Engine`]. All s3s DTO handling lives
//! here and in `convert.rs`; the engine never sees s3s types.

pub(crate) mod convert;
mod rules;

use std::sync::Arc;

use s3s::dto::*;
use s3s::{S3Error, S3ErrorCode, S3Request, S3Response, S3Result, S3};

use crate::authz::{self, Caller, Question};
use crate::carry::ON_DISK;
use crate::forward::Placement;
use crate::local::Expected;
use crate::platform::{self, AuthzRequest, Principal};
use crate::policy::Facts;
use crate::store::engine::{
    CompleteChecks, CompletePart, CopyParams, GetOutcome, GetParams, PutParams, SseRequest,
};
use crate::store::list::{ListEntry, ListPage, ListParams, VersionEntry, VersionParams};
use crate::store::lock::{
    parse_tagging_header, validate_bucket_tags, validate_object_tags, DefaultRetention, LockMode,
    LockRequest, Retention, Tags, Versioning,
};
use crate::store::meta::{Deletion, ObjectMeta, ObjectRecord};
use crate::store::security::{BucketEncryption, PublicAccessBlock};
use crate::store::sse::{CustomerKey, SseMode};
use crate::store::Engine;
use convert::*;

const MAX_KEYS: i32 = 1000;

/// The S3 front of one engine.
#[derive(Clone)]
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
    let access = crate::access::PlatformAccess::new(engine.clone());
    let mut b = s3s::service::S3ServiceBuilder::new(S3Engine::new(engine.clone()));
    b.set_config(Arc::new(s3s::config::StaticConfigProvider::new(Arc::new(
        s3_config(),
    ))));
    b.set_auth(crate::auth::PlatformAuth::new(engine.platform().clone()));
    b.set_access(access.clone());
    b.set_route(crate::search::Routes::new(engine, access));
    b.build()
}

/// s3s configuration matching the engine's expectations (plan §3.5, §3.6).
fn s3_config() -> s3s::config::S3Config {
    let mut c = s3s::config::S3Config::default();
    c.enable_sig_v2 = false;
    // Forms do not get this far (`refused_at_the_door`); see `post_object`.
    c.allow_post_signature = false;
    // Keep the wire Content-Length: a missing one is rejected (s3s #960).
    c.normalize_content_length = false;
    c.put_object_max_size = Some(5 << 30);
    c.aws_chunked_stream_max_chunk_size = 8 << 20;
    c.xml_max_body_size = 4 << 20;
    // A page learns the checksum of a file after its link was signed. All this
    // header can do is refuse data that is not what the page had.
    c.unsigned_amz_header_allowlist = vec!["x-amz-checksum-sha256".into()];
    // Of the custom routes only STS AssumeRole has a body.
    c.custom_route_max_body_size = Some(crate::auth::ASSUME_ROLE_MAX_BODY);
    c
}

/// Runs `f` as its own task from here on, so dropping the request future does
/// not cancel it. The task takes along what the request holds in its extensions (its
/// places under the limits of its key and of the node) and counts as work on
/// the volume, which a stopped engine keeps until the task is done.
fn detached<T: Send + 'static>(
    engine: &Engine,
    held: http::Extensions,
    f: impl std::future::Future<Output = crate::error::Result<T>> + Send + 'static,
) -> impl std::future::Future<Output = crate::error::Result<T>> + Send + 'static {
    let task = engine.work().map(|work| {
        tokio::spawn(crate::authz::Decided::inherit(async move {
            let out = f.await;
            drop((held, work));
            out
        }))
    });
    async move {
        task?
            .await
            .map_err(|e| crate::error::Error::Internal(format!("detached task failed: {e}")))?
    }
}

/// A file made of parts that takes longer to put together and to compare is
/// answered in a body that keeps the connection busy meanwhile, as on AWS:
/// clients give up on a silent one after a minute.
const ANSWERS_WITHIN: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// The caller as the access check established it.
fn caller<T>(req: &S3Request<T>) -> Caller {
    req.extensions
        .get::<Caller>()
        .cloned()
        .unwrap_or_else(|| Caller {
            principal: req.extensions.get::<Principal>().cloned(),
            session_policy: None,
            conn: Default::default(),
        })
}

/// What the console's own request is for, when it says so.
fn expected<T>(req: &S3Request<T>) -> Expected {
    req.extensions.get().cloned().unwrap_or_default()
}

/// Did the request come over TLS?
fn secure(ext: &http::Extensions) -> bool {
    ext.get::<Caller>().is_some_and(|c| c.conn.secure)
}

/// The SSE-C headers of a request; SSE-C is accepted over TLS only (the key
/// travels in the request).
fn customer_key(
    alg: Option<&String>,
    key: Option<&String>,
    md5: Option<&String>,
    secure: bool,
) -> S3Result<Option<CustomerKey>> {
    let ck = CustomerKey::from_headers(
        alg.map(String::as_str),
        key.map(String::as_str),
        md5.map(String::as_str),
    )
    .map_err(s3err)?;
    if ck.is_some() && !secure {
        return Err(S3Error::with_message(
            S3ErrorCode::InvalidRequest,
            "Requests specifying Server Side Encryption with Customer provided keys must be made over a secure connection.",
        ));
    }
    Ok(ck)
}

/// The encryption a write asks for. SSE-KMS is not offered (plan §7.6).
fn sse_request(
    sse: Option<&ServerSideEncryption>,
    kms_key_id: Option<&String>,
    ck: Option<CustomerKey>,
) -> S3Result<SseRequest> {
    match (sse.map(|s| s.as_str()), ck) {
        (Some(_), Some(_)) => Err(invalid_argument(
            "Server Side Encryption with Customer provided key is incompatible with the encryption method specified",
        )),
        (None, Some(ck)) if kms_key_id.is_none() => Ok(SseRequest::Customer(ck)),
        (Some(ServerSideEncryption::AES256), None) if kms_key_id.is_none() => Ok(SseRequest::S3),
        (Some(ServerSideEncryption::AWS_KMS | ServerSideEncryption::AWS_KMS_DSSE), None) => {
            Err(not_implemented("SSE-KMS"))
        }
        (None, None) if kms_key_id.is_none() => Ok(SseRequest::Default),
        (Some(ServerSideEncryption::AES256) | None, _) => Err(invalid_argument(
            "Server Side Encryption with KMS managed key requires HTTP header x-amz-server-side-encryption : aws:kms",
        )),
        (Some(_), None) => Err(invalid_argument(
            "The encryption method specified is not supported",
        )),
    }
}

/// Encryption response headers of a version or upload.
struct SseOut {
    sse: Option<ServerSideEncryption>,
    alg: Option<String>,
    key_md5: Option<String>,
}

fn sse_out(mode: Option<SseMode>, ck: Option<&CustomerKey>) -> SseOut {
    match mode {
        Some(SseMode::S3) => SseOut {
            sse: Some(ServerSideEncryption::from_static(
                ServerSideEncryption::AES256,
            )),
            alg: None,
            key_md5: None,
        },
        Some(SseMode::Customer) => SseOut {
            sse: None,
            alg: Some("AES256".into()),
            key_md5: ck.map(|c| c.key_md5()),
        },
        None => SseOut {
            sse: None,
            alg: None,
            key_md5: None,
        },
    }
}

macro_rules! set_sse {
    ($out:ident, $s:expr) => {{
        let s: SseOut = $s;
        $out.server_side_encryption = s.sse;
        $out.sse_customer_algorithm = s.alg;
        $out.sse_customer_key_md5 = s.key_md5;
    }};
}

/// GET and HEAD take no `x-amz-server-side-encryption` (it is a write header).
fn reject_sse_on_read(headers: &http::HeaderMap) -> S3Result<()> {
    if headers.contains_key("x-amz-server-side-encryption") {
        return Err(invalid_argument(
            "x-amz-server-side-encryption header is not supported for this operation.",
        ));
    }
    Ok(())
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

/// A `versionId` parameter; empty is none.
fn version_arg(v: Option<&String>) -> Option<String> {
    v.filter(|v| !v.is_empty()).cloned()
}

fn invalid_argument(msg: &str) -> S3Error {
    S3Error::with_message(S3ErrorCode::InvalidArgument, msg.to_string())
}

fn malformed_xml() -> S3Error {
    S3Error::with_message(
        S3ErrorCode::MalformedXML,
        "The XML you provided was not well-formed or did not validate against our published schema",
    )
}

/// `x-amz-object-lock-*` headers of PUT, CreateMultipartUpload and Copy.
fn lock_request(
    mode: Option<&ObjectLockMode>,
    until: Option<&Timestamp>,
    hold: Option<&ObjectLockLegalHoldStatus>,
) -> S3Result<LockRequest> {
    let retention = match (mode, until) {
        (None, None) => None,
        (Some(m), Some(u)) => Some(Retention {
            mode: LockMode::parse(m.as_str())
                .ok_or_else(|| invalid_argument("Unknown wormMode directive."))?,
            until_ms: ms(u),
        }),
        _ => return Err(invalid_argument(
            "x-amz-object-lock-retain-until-date and x-amz-object-lock-mode must both be supplied",
        )),
    };
    let legal_hold = hold
        .map(|h| {
            legal_hold_on(h.as_str())
                .ok_or_else(|| invalid_argument("Legal Hold must be either of 'ON' or 'OFF'"))
        })
        .transpose()?;
    Ok(LockRequest {
        retention,
        legal_hold,
    })
}

fn legal_hold_on(s: &str) -> Option<bool> {
    match s {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    }
}

fn tags_from_header(h: Option<&String>) -> S3Result<Tags> {
    match h {
        Some(v) => parse_tagging_header(v).map_err(s3err),
        None => Ok(Tags::new()),
    }
}

fn tags_from_dto(t: &Tagging) -> Tags {
    t.tag_set
        .iter()
        .map(|t| {
            (
                t.key.clone().unwrap_or_default(),
                t.value.clone().unwrap_or_default(),
            )
        })
        .collect()
}

fn tags_to_dto(t: Tags) -> TagSet {
    t.into_iter()
        .map(|(k, v)| Tag {
            key: Some(k),
            value: Some(v),
        })
        .collect()
}

/// `x-amz-version-id` of a read: the version's id, also `null` when asked for.
fn shown_version(rec: &ObjectRecord, requested: bool) -> Option<String> {
    (requested || rec.version_id != "null").then(|| rec.version_id.clone())
}

/// Lock headers of GET and HEAD.
fn lock_headers(
    rec: &ObjectRecord,
) -> (
    Option<ObjectLockMode>,
    Option<Timestamp>,
    Option<ObjectLockLegalHoldStatus>,
) {
    (
        rec.retention
            .map(|r| ObjectLockMode::from(r.mode.as_str().to_string())),
        rec.retention.map(|r| ts(r.until_ms)),
        rec.legal_hold
            .then(|| ObjectLockLegalHoldStatus::from_static(ObjectLockLegalHoldStatus::ON)),
    )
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

macro_rules! fill_version_output {
    ($out:ident, $rec:expr, $requested:expr) => {{
        let rec: &ObjectRecord = $rec;
        $out.version_id = shown_version(rec, $requested);
        let (mode, until, hold) = lock_headers(rec);
        $out.object_lock_mode = mode;
        $out.object_lock_retain_until_date = until;
        $out.object_lock_legal_hold_status = hold;
        $out.tag_count = (!rec.tags.is_empty()).then_some(rec.tags.len() as i32);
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

fn copy_source(cs: &CopySource) -> S3Result<(String, String, Option<String>)> {
    match cs {
        CopySource::Bucket {
            bucket,
            key,
            version_id,
        } => Ok((
            bucket.to_string(),
            key.to_string(),
            version_id
                .as_ref()
                .map(|v| v.to_string())
                .filter(|v| !v.is_empty()),
        )),
        _ => Err(not_implemented("Access point copy sources")),
    }
}

impl S3Engine {
    async fn bucket_exists(&self, bucket: &str) -> S3Result<crate::platform::BucketRecord> {
        self.engine.head_bucket(bucket).await.map_err(s3err)
    }

    /// The object (or that version) must exist; returns its bucket.
    async fn object_exists(
        &self,
        bucket: &str,
        key: &str,
        version_id: Option<String>,
    ) -> S3Result<crate::platform::BucketRecord> {
        let b = self.bucket_exists(bucket).await?;
        self.engine
            .head_object(
                bucket,
                key,
                GetParams {
                    version_id,
                    ..Default::default()
                },
            )
            .await
            .map_err(s3err)?;
        Ok(b)
    }

    /// `x-amz-bypass-governance-retention: true` needs its own permission
    /// (`s3:BypassGovernanceRetention`, TentaFlow `admin` on the bucket).
    /// Without it the header counts as absent: a request that touches no
    /// GOVERNANCE lock still succeeds, one that does gets AccessDenied from
    /// the lock check.
    async fn bypass(
        &self,
        c: &Caller,
        bucket: &str,
        key: Option<&str>,
        requested: Option<bool>,
    ) -> S3Result<bool> {
        if requested != Some(true) {
            return Ok(false);
        }
        match self
            .check(c, "BypassGovernanceRetention", bucket, key, None)
            .await
        {
            Ok(()) => Ok(true),
            Err(crate::Error::AccessDenied(_)) => Ok(false),
            Err(e) => Err(s3err(e)),
        }
    }

    /// What a request implies beyond its own operation (checked by
    /// `S3Access`): the same rules, bucket and session policies included.
    async fn check(
        &self,
        c: &Caller,
        operation: &str,
        bucket: &str,
        key: Option<&str>,
        version_id: Option<&str>,
    ) -> crate::Result<()> {
        authz::authorize(
            &self.engine,
            c,
            Question {
                operation,
                bucket: Some(bucket),
                key,
                list_prefix: None,
                away: false,
                facts: Facts {
                    version_id: version_id.map(str::to_string),
                    ..Default::default()
                },
            },
        )
        .await
    }

    /// Why a file was not taken. Where it lies already is told only to who
    /// may read it there.
    async fn not_taken(&self, c: &Caller, bucket: &str, e: crate::Error) -> S3Error {
        let crate::Error::AlreadyStored(there) = &e else {
            return s3err(e);
        };
        let may = self.check(c, "GetObject", bucket, Some(&there.key), None);
        already_stored(may.await.is_ok().then_some(there))
    }

    /// The destination is checked by `S3Access`; the copy source needs its own read check.
    ///
    /// A source another node keeps cannot be read from here. Its policy is
    /// on that node too, so the copy is refused as unsupported only to a
    /// caller whose own rights reach the source; anyone else learns nothing.
    async fn authorize_source(
        &self,
        c: &Caller,
        bucket: &str,
        key: &str,
        version_id: Option<&str>,
    ) -> S3Result<()> {
        let platform = self.engine.platform();
        if platform.placement(bucket).await.map_err(s3err)? != Placement::Here {
            let grant = platform
                .authorize_grant(&AuthzRequest {
                    principal: c.principal.as_ref(),
                    operation: "GetObject",
                    bucket: Some(bucket),
                    bucket_id: None,
                    key: Some(key),
                    prefix: None,
                    source_ip: c.conn.ip,
                })
                .await
                .map_err(s3err)?;
            return Err(match grant {
                platform::Grant::Allowed if c.session_policy.is_none() => S3Error::with_message(
                    S3ErrorCode::NotImplemented,
                    "The copy source is in a bucket kept on another node; copy it through the client.",
                ),
                _ => s3err(crate::Error::AccessDenied("Access Denied.".into())),
            });
        }
        self.check(c, "GetObject", bucket, Some(key), version_id)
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
            .platform()
            .list_all_buckets()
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
            .create_bucket(
                &i.bucket,
                &p,
                i.object_lock_enabled_for_bucket == Some(true),
            )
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
        detached(&self.engine, req.extensions, async move {
            engine.delete_bucket(&bucket).await
        })
        .await
        .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketOutput::default()))
    }

    // ---------------------------------------------------------------- objects

    /// The upload of a browser's form is not offered. s3s would pass it to
    /// `put_object` with its rights checked for the bucket only.
    async fn post_object(
        &self,
        _req: S3Request<PostObjectInput>,
    ) -> S3Result<S3Response<PostObjectOutput>> {
        Err(S3Error::new(S3ErrorCode::NotImplemented))
    }

    async fn put_object(
        &self,
        req: S3Request<PutObjectInput>,
    ) -> S3Result<S3Response<PutObjectOutput>> {
        let c = caller(&req);
        let S3Request {
            input: i,
            headers,
            trailing_headers,
            extensions,
            ..
        } = req;
        let actor = extensions.get::<Principal>().map(|p| p.owner_id.clone());
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            secure(&extensions),
        )?;
        let ck_echo = ck.clone();
        let sse = sse_request(
            i.server_side_encryption.as_ref(),
            i.ssekms_key_id.as_ref(),
            ck,
        )?;
        unsupported!(
            i.website_redirect_location.is_some() => "Website redirects",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
        );
        ensure_write_offset_absent(i.write_offset_bytes)?;
        let lock = lock_request(
            i.object_lock_mode.as_ref(),
            i.object_lock_retain_until_date.as_ref(),
            i.object_lock_legal_hold_status.as_ref(),
        )?;
        let tags = tags_from_header(i.tagging.as_ref())?;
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
        let params = PutParams {
            content_length: Some(len),
            content_md5: i.content_md5,
            checksum,
            meta,
            cond,
            lock,
            tags,
            actor,
            sse,
        };
        let put = self.engine.put_object(&i.bucket, &i.key, body, params);
        let out = match put.await {
            Ok(out) => out,
            Err(e) => return Err(self.not_taken(&c, &i.bucket, e).await),
        };
        let mut o = PutObjectOutput {
            e_tag: Some(etag(&out.etag)),
            size: Some(out.size as i64),
            version_id: out.version_id,
            expiration: rules::expiration_header(out.expiration),
            ..Default::default()
        };
        set_sse!(o, sse_out(out.sse, ck_echo.as_ref()));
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
        let S3Request {
            input: i,
            headers,
            extensions,
            ..
        } = req;
        reject_sse_on_read(&headers)?;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            secure(&extensions),
        )?;
        let params = GetParams {
            sse_c: ck.clone(),
            version_id: version_arg(i.version_id.as_ref()),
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
        let mut out = GetObjectOutput {
            expiration: rules::expiration_header(o.expiration.take()),
            ..Default::default()
        };
        set_sse!(
            out,
            sse_out(o.record.sse.as_ref().map(|s| s.mode), ck.as_ref())
        );
        fill_object_output!(out, h);
        fill_version_output!(out, &o.record, i.version_id.is_some());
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
        let S3Request {
            input: i,
            headers,
            extensions,
            ..
        } = req;
        reject_sse_on_read(&headers)?;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            secure(&extensions),
        )?;
        let params = GetParams {
            sse_c: ck.clone(),
            version_id: version_arg(i.version_id.as_ref()),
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
        let mut out = HeadObjectOutput {
            expiration: rules::expiration_header(o.expiration.clone()),
            ..Default::default()
        };
        set_sse!(
            out,
            sse_out(o.record.sse.as_ref().map(|s| s.mode), ck.as_ref())
        );
        fill_object_output!(out, h);
        fill_version_output!(out, &o.record, i.version_id.is_some());
        out.storage_class = o.record.meta.storage_class.clone().map(StorageClass::from);
        Ok(S3Response::new(out))
    }

    async fn delete_object(
        &self,
        req: S3Request<DeleteObjectInput>,
    ) -> S3Result<S3Response<DeleteObjectOutput>> {
        let p = principal(&req)?;
        let c = caller(&req);
        let i = req.input;
        unsupported!(
            i.if_match.is_some() || i.if_match_last_modified_time.is_some() || i.if_match_size.is_some()
                => "Conditional deletes",
        );
        let bypass = self
            .bypass(&c, &i.bucket, Some(&i.key), i.bypass_governance_retention)
            .await?;
        let out = self
            .engine
            .delete_object(
                &i.bucket,
                &i.key,
                version_arg(i.version_id.as_ref()),
                bypass,
                Some(&p),
            )
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteObjectOutput {
            version_id: out.version_id,
            delete_marker: out.delete_marker.then_some(true),
            ..Default::default()
        }))
    }

    async fn delete_objects(
        &self,
        req: S3Request<DeleteObjectsInput>,
    ) -> S3Result<S3Response<DeleteObjectsOutput>> {
        let p = principal(&req)?;
        let c = caller(&req);
        let mut expected = expected(&req);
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
            // Each key is asked about as its own request would be, the
            // GOVERNANCE bypass too: a policy may speak of some of them only.
            let vid = version_arg(o.version_id.as_ref());
            let allowed = self
                .check(&c, "DeleteObject", &i.bucket, Some(&o.key), vid.as_deref())
                .await;
            match allowed {
                Ok(()) => {
                    let asked = i.bypass_governance_retention;
                    let bypass = self.bypass(&c, &i.bucket, Some(&o.key), asked).await?;
                    let named = (o.key, vid);
                    let expects = expected.each.remove(&named);
                    keys.push(Deletion {
                        key: named.0,
                        version_id: named.1,
                        bypass,
                        expects,
                    });
                }
                Err(e) => {
                    let e = s3err(e);
                    errors.push(Error {
                        code: Some(e.code().as_str().to_string()),
                        key: Some(o.key),
                        message: e.message().map(str::to_string),
                        version_id: vid,
                    });
                }
            }
        }
        let named: Vec<_> = keys
            .iter()
            .map(|d| (d.key.clone(), d.version_id.clone()))
            .collect();
        let results = self
            .engine
            .delete_objects(&i.bucket, keys, expected.versions, Some(&p))
            .await
            .map_err(s3err)?;
        let mut deleted = Vec::new();
        for ((key, vid), r) in named.into_iter().zip(results) {
            match r {
                Ok(out) => {
                    if !quiet {
                        let marker_id = out.delete_marker.then(|| out.version_id.clone()).flatten();
                        deleted.push(DeletedObject {
                            key: Some(key),
                            version_id: vid,
                            delete_marker: out.delete_marker.then_some(true),
                            delete_marker_version_id: marker_id,
                        })
                    }
                }
                Err(e) => {
                    let e = s3err(e);
                    errors.push(Error {
                        code: Some(e.code().as_str().to_string()),
                        key: Some(key),
                        message: e.message().map(str::to_string),
                        version_id: vid,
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
        let c = caller(&req);
        let i = req.input;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            c.conn.secure,
        )?;
        let ck_echo = ck.clone();
        let sse = sse_request(
            i.server_side_encryption.as_ref(),
            i.ssekms_key_id.as_ref(),
            ck,
        )?;
        unsupported!(
            i.website_redirect_location.is_some() => "Website redirects",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
        );
        let lock = lock_request(
            i.object_lock_mode.as_ref(),
            i.object_lock_retain_until_date.as_ref(),
            i.object_lock_legal_hold_status.as_ref(),
        )?;
        let tags = tags_from_header(i.tagging.as_ref())?;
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
        let actor = c.principal.as_ref().map(|p| p.owner_id.as_str());
        let created = self
            .engine
            .create_multipart_sse(&i.bucket, &i.key, meta, alg, ty, lock, tags, sse, actor)
            .await;
        let (upload_id, mode) = match created {
            Ok(v) => v,
            Err(e) => return Err(self.not_taken(&c, &i.bucket, e).await),
        };
        let mut o = CreateMultipartUploadOutput {
            bucket: Some(i.bucket),
            key: Some(i.key),
            upload_id: Some(upload_id),
            checksum_algorithm: Some(ChecksumAlgorithm::from(eff_alg.as_str().to_string())),
            checksum_type: Some(ChecksumType::from(eff_ty.as_str().to_string())),
            ..Default::default()
        };
        set_sse!(o, sse_out(mode, ck_echo.as_ref()));
        Ok(S3Response::new(o))
    }

    async fn upload_part(
        &self,
        req: S3Request<UploadPartInput>,
    ) -> S3Result<S3Response<UploadPartOutput>> {
        let S3Request {
            input: i,
            headers,
            trailing_headers,
            extensions,
            ..
        } = req;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            secure(&extensions),
        )?;
        let actor = extensions.get::<Principal>().map(|p| p.owner_id.clone());
        let n = part_number(i.part_number)?;
        let len = body_length(i.content_length, &headers)?;
        let checksums = checksum_request(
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
            .upload_part_sse(
                &i.bucket,
                &i.key,
                &i.upload_id,
                n,
                body,
                Some(len),
                i.content_md5,
                checksums,
                ck.clone(),
                actor.as_deref(),
            )
            .await
            .map_err(s3err)?;
        let mut o = UploadPartOutput {
            e_tag: Some(etag(&out.etag)),
            ..Default::default()
        };
        set_sse!(o, sse_out(out.sse, ck.as_ref()));
        if let Some((alg, v)) = out.checksum {
            set_checksum!(o, alg.as_str(), v);
        }
        Ok(S3Response::new(o))
    }

    async fn complete_multipart_upload(
        &self,
        req: S3Request<CompleteMultipartUploadInput>,
    ) -> S3Result<S3Response<CompleteMultipartUploadOutput>> {
        let actor = req
            .extensions
            .get::<Principal>()
            .map(|p| p.owner_id.clone());
        let c = caller(&req);
        let is_secure = c.conn.secure;
        let (i, held) = (req.input, req.extensions);
        // SSE-C headers: required for an SSE-C upload (the engine checks
        // them against its key), refused for any other.
        let sse_c = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            is_secure,
        )?;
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
            actor,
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
            sse_c,
        };
        // Runs to the end even if the client disconnects: an interrupted
        // complete would leave the upload locked until the next restart.
        let engine = self.engine.clone();
        let (b, k, u) = (i.bucket.clone(), i.key.clone(), i.upload_id.clone());
        let done = detached(&self.engine, held, async move {
            engine
                .complete_multipart(&b, &k, &u, requested, whole, cond, checks)
                .await
        });
        let this = self.clone();
        let mut answer = Box::pin(async move {
            let out = match done.await {
                Ok(out) => out,
                Err(e) => return Err(this.not_taken(&c, &i.bucket, e).await),
            };
            let mut o = CompleteMultipartUploadOutput {
                bucket: Some(i.bucket),
                key: Some(i.key),
                e_tag: Some(etag(&out.etag)),
                version_id: out.version_id,
                expiration: rules::expiration_header(out.expiration),
                server_side_encryption: sse_out(out.sse, None).sse,
                ..Default::default()
            };
            if let Some(c) = out.checksum {
                o.checksum_type = Some(checksum_type_dto(&c));
                set_checksum!(o, c.algorithm.as_str(), c.value);
            }
            Ok(o)
        });
        match tokio::time::timeout(ANSWERS_WITHIN, &mut answer).await {
            Ok(answer) => answer.map(S3Response::new),
            Err(_) => Ok(S3Response::new(CompleteMultipartUploadOutput {
                future: Some(answer),
                ..Default::default()
            })),
        }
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
        let ck = customer_key(
            req.input.sse_customer_algorithm.as_ref(),
            req.input.sse_customer_key.as_ref(),
            req.input.sse_customer_key_md5.as_ref(),
            secure(&req.extensions),
        )?;
        let i = req.input;
        let max = max_keys(i.max_parts, "max-parts")?;
        let marker = i.part_number_marker.unwrap_or(0).max(0) as u32;
        let page = self
            .engine
            .list_parts(&i.bucket, &i.key, &i.upload_id, marker, max, ck.as_ref())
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
        let c = caller(&req);
        let i = req.input;
        acl_ok(i.acl.as_ref().map(|a| a.as_str()))?;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            c.conn.secure,
        )?;
        let ck_echo = ck.clone();
        let sse = sse_request(
            i.server_side_encryption.as_ref(),
            i.ssekms_key_id.as_ref(),
            ck,
        )?;
        let src_ck = customer_key(
            i.copy_source_sse_customer_algorithm.as_ref(),
            i.copy_source_sse_customer_key.as_ref(),
            i.copy_source_sse_customer_key_md5.as_ref(),
            c.conn.secure,
        )?;
        unsupported!(
            i.website_redirect_location.is_some() => "Website redirects",
            i.grant_full_control.is_some() || i.grant_read.is_some() || i.grant_read_acp.is_some()
                || i.grant_write_acp.is_some() => "ACL grants",
        );
        let (src_bucket, src_key, src_version_id) = copy_source(&i.copy_source)?;
        self.authorize_source(&c, &src_bucket, &src_key, src_version_id.as_deref())
            .await?;
        let lock = lock_request(
            i.object_lock_mode.as_ref(),
            i.object_lock_retain_until_date.as_ref(),
            i.object_lock_legal_hold_status.as_ref(),
        )?;
        let replace_tags = match i.tagging_directive.as_ref().map(|d| d.as_str()) {
            None | Some("COPY") => None,
            Some("REPLACE") => Some(tags_from_header(i.tagging.as_ref())?),
            Some(_) => return Err(invalid_argument("Unknown tagging directive.")),
        };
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
            src_version_id: src_version_id.clone(),
            replace_tags,
            lock,
            actor: Some(p.owner_id.clone()),
            sse,
            src_sse_c: src_ck,
        };
        let copied = self
            .engine
            .copy_object(&src_bucket, &src_key, &i.bucket, &i.key, params);
        let (out, src_vid) = match copied.await {
            Ok(v) => v,
            Err(e) => return Err(self.not_taken(&c, &i.bucket, e).await),
        };
        let mut r = CopyObjectResult {
            e_tag: Some(etag(&out.etag)),
            last_modified: Some(ts(out.last_modified_ms)),
            ..Default::default()
        };
        if let Some(c) = out.checksum {
            r.checksum_type = Some(checksum_type_dto(&c));
            set_checksum!(r, c.algorithm.as_str(), c.value);
        }
        let mut o = CopyObjectOutput {
            copy_object_result: Some(r),
            expiration: rules::expiration_header(out.expiration),
            version_id: out.version_id,
            copy_source_version_id: (src_version_id.is_some() || src_vid != "null")
                .then_some(src_vid),
            ..Default::default()
        };
        set_sse!(o, sse_out(out.sse, ck_echo.as_ref()));
        Ok(S3Response::new(o))
    }

    async fn upload_part_copy(
        &self,
        req: S3Request<UploadPartCopyInput>,
    ) -> S3Result<S3Response<UploadPartCopyOutput>> {
        let c = caller(&req);
        let i = req.input;
        let ck = customer_key(
            i.sse_customer_algorithm.as_ref(),
            i.sse_customer_key.as_ref(),
            i.sse_customer_key_md5.as_ref(),
            c.conn.secure,
        )?;
        let src_ck = customer_key(
            i.copy_source_sse_customer_algorithm.as_ref(),
            i.copy_source_sse_customer_key.as_ref(),
            i.copy_source_sse_customer_key_md5.as_ref(),
            c.conn.secure,
        )?;
        let (src_bucket, src_key, src_version_id) = copy_source(&i.copy_source)?;
        self.authorize_source(&c, &src_bucket, &src_key, src_version_id.as_deref())
            .await?;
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
                src_version_id,
                range,
                cond,
                &i.bucket,
                &i.key,
                &i.upload_id,
                n,
                src_ck,
                ck.clone(),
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
        let mut o = UploadPartCopyOutput {
            copy_part_result: Some(r),
            ..Default::default()
        };
        set_sse!(o, sse_out(out.sse, ck.as_ref()));
        Ok(S3Response::new(o))
    }

    // ------------------------------------------- versions and bucket settings
    //
    // Buckets have no ACL grants, website, replication or ownership
    // controls. The GET calls answer like AWS does for a bucket without that
    // setting (clients probe them: s3-tests cleanup, s3cmd info, mc, SDK
    // helpers).

    async fn list_object_versions(
        &self,
        req: S3Request<ListObjectVersionsInput>,
    ) -> S3Result<S3Response<ListObjectVersionsOutput>> {
        let i = req.input;
        let max = max_keys(i.max_keys, "max-keys")?;
        let enc = encoder(i.encoding_type.as_ref());
        let delimiter = i.delimiter.clone().filter(|d| !d.is_empty());
        let marker = i.key_marker.clone().filter(|m| !m.is_empty());
        let vid_marker = i.version_id_marker.clone().filter(|v| !v.is_empty());
        if vid_marker.is_some() && marker.is_none() {
            return Err(invalid_argument(
                "A version-id marker cannot be specified without a key marker.",
            ));
        }
        let (bucket, page) = self
            .engine
            .list_object_versions(
                &i.bucket,
                VersionParams {
                    prefix: i.prefix.clone().unwrap_or_default(),
                    delimiter: delimiter.clone(),
                    key_marker: marker,
                    after_seq: None,
                    max_keys: max,
                },
                vid_marker,
            )
            .await
            .map_err(s3err)?;
        let who = owner(&bucket.owner_id);
        let mut versions = Vec::new();
        let mut markers = Vec::new();
        let mut prefixes = Vec::new();
        for e in page.entries {
            match e {
                VersionEntry::Version(v) if v.is_delete_marker => markers.push(DeleteMarkerEntry {
                    key: Some(enc(v.key)),
                    version_id: Some(v.version_id),
                    is_latest: Some(v.is_latest),
                    last_modified: Some(ts(v.last_modified_ms)),
                    owner: Some(who.clone()),
                }),
                VersionEntry::Version(v) => versions.push(ObjectVersion {
                    key: Some(enc(v.key)),
                    version_id: Some(v.version_id),
                    is_latest: Some(v.is_latest),
                    size: Some(v.size as i64),
                    e_tag: Some(etag(&v.etag)),
                    last_modified: Some(ts(v.last_modified_ms)),
                    owner: Some(who.clone()),
                    storage_class: Some(ObjectVersionStorageClass::from(
                        v.storage_class.unwrap_or_else(|| "STANDARD".into()),
                    )),
                    ..Default::default()
                }),
                VersionEntry::CommonPrefix(p) => prefixes.push(CommonPrefix {
                    prefix: Some(enc(p)),
                }),
            }
        }
        Ok(S3Response::new(ListObjectVersionsOutput {
            name: Some(i.bucket),
            prefix: Some(enc(i.prefix.unwrap_or_default())),
            key_marker: Some(enc(i.key_marker.unwrap_or_default())),
            version_id_marker: Some(i.version_id_marker.unwrap_or_default()),
            max_keys: Some(max as i32),
            is_truncated: Some(page.truncated),
            next_key_marker: page.next_key_marker.map(|m| enc(m)),
            next_version_id_marker: page.next_version_id_marker,
            versions: Some(versions),
            delete_markers: (!markers.is_empty()).then_some(markers),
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
        let settles = req.headers.contains_key(ON_DISK);
        if settles {
            self.engine.volume().settle().await.map_err(s3err)?;
        }
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        let status = match cfg.versioning {
            Versioning::Off => None,
            Versioning::Enabled => Some(BucketVersioningStatus::from_static(
                BucketVersioningStatus::ENABLED,
            )),
            Versioning::Suspended => Some(BucketVersioningStatus::from_static(
                BucketVersioningStatus::SUSPENDED,
            )),
        };
        let mut answer = S3Response::new(GetBucketVersioningOutput {
            status,
            ..Default::default()
        });
        if settles {
            let done = http::HeaderValue::from_static("1");
            answer.headers.insert(ON_DISK, done);
        }
        Ok(answer)
    }

    async fn put_bucket_versioning(
        &self,
        req: S3Request<PutBucketVersioningInput>,
    ) -> S3Result<S3Response<PutBucketVersioningOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let c = &i.versioning_configuration;
        unsupported!(
            c.mfa_delete.as_ref().is_some_and(|m| m.as_str() == "Enabled") => "MFA delete",
        );
        let state = match c.status.as_ref().map(|s| s.as_str()) {
            Some("Enabled") => Versioning::Enabled,
            Some("Suspended") => Versioning::Suspended,
            _ => return Err(malformed_xml()),
        };
        self.engine
            .put_bucket_versioning(&i.bucket, state, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutBucketVersioningOutput::default()))
    }

    async fn get_object_lock_configuration(
        &self,
        req: S3Request<GetObjectLockConfigurationInput>,
    ) -> S3Result<S3Response<GetObjectLockConfigurationOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        if !cfg.object_lock {
            return Err(not_configured(
                S3ErrorCode::ObjectLockConfigurationNotFoundError,
                "Object Lock configuration does not exist for this bucket",
            ));
        }
        let rule = cfg.default_retention.map(|d| ObjectLockRule {
            default_retention: Some(s3s::dto::DefaultRetention {
                mode: Some(ObjectLockRetentionMode::from(d.mode.as_str().to_string())),
                days: d.days.map(|v| v as i32),
                years: d.years.map(|v| v as i32),
            }),
        });
        Ok(S3Response::new(GetObjectLockConfigurationOutput {
            object_lock_configuration: Some(ObjectLockConfiguration {
                object_lock_enabled: Some(ObjectLockEnabled::from_static(
                    ObjectLockEnabled::ENABLED,
                )),
                rule,
            }),
        }))
    }

    async fn put_object_lock_configuration(
        &self,
        req: S3Request<PutObjectLockConfigurationInput>,
    ) -> S3Result<S3Response<PutObjectLockConfigurationOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let c = i.object_lock_configuration.ok_or_else(malformed_xml)?;
        if c.object_lock_enabled.as_ref().map(|e| e.as_str()) != Some("Enabled") {
            return Err(malformed_xml());
        }
        let default = match c.rule {
            None => None,
            Some(rule) => {
                let d = rule.default_retention.ok_or_else(malformed_xml)?;
                let mode = d
                    .mode
                    .as_ref()
                    .and_then(|m| LockMode::parse(m.as_str()))
                    .ok_or_else(malformed_xml)?;
                Some(
                    DefaultRetention::new(mode, d.days.map(i64::from), d.years.map(i64::from))
                        .map_err(s3err)?,
                )
            }
        };
        self.engine
            .put_object_lock_config(&i.bucket, default, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutObjectLockConfigurationOutput::default()))
    }

    async fn get_object_retention(
        &self,
        req: S3Request<GetObjectRetentionInput>,
    ) -> S3Result<S3Response<GetObjectRetentionOutput>> {
        let i = req.input;
        let r = self
            .engine
            .get_object_retention(&i.bucket, &i.key, version_arg(i.version_id.as_ref()))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(GetObjectRetentionOutput {
            retention: Some(ObjectLockRetention {
                mode: Some(ObjectLockRetentionMode::from(r.mode.as_str().to_string())),
                retain_until_date: Some(ts(r.until_ms)),
            }),
        }))
    }

    async fn put_object_retention(
        &self,
        req: S3Request<PutObjectRetentionInput>,
    ) -> S3Result<S3Response<PutObjectRetentionOutput>> {
        let p = principal(&req)?;
        let c = caller(&req);
        let i = req.input;
        let retention = match i.retention {
            None => None,
            Some(r) => match (r.mode, r.retain_until_date) {
                (None, None) => None,
                (Some(m), Some(d)) => Some(Retention {
                    mode: LockMode::parse(m.as_str()).ok_or_else(malformed_xml)?,
                    until_ms: ms(&d),
                }),
                _ => return Err(malformed_xml()),
            },
        };
        let bypass = self
            .bypass(&c, &i.bucket, Some(&i.key), i.bypass_governance_retention)
            .await?;
        self.engine
            .put_object_retention(
                &i.bucket,
                &i.key,
                version_arg(i.version_id.as_ref()),
                retention,
                bypass,
                Some(&p),
            )
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutObjectRetentionOutput::default()))
    }

    async fn get_object_legal_hold(
        &self,
        req: S3Request<GetObjectLegalHoldInput>,
    ) -> S3Result<S3Response<GetObjectLegalHoldOutput>> {
        let i = req.input;
        let on = self
            .engine
            .get_object_legal_hold(&i.bucket, &i.key, version_arg(i.version_id.as_ref()))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(GetObjectLegalHoldOutput {
            legal_hold: Some(ObjectLockLegalHold {
                status: Some(ObjectLockLegalHoldStatus::from_static(if on {
                    ObjectLockLegalHoldStatus::ON
                } else {
                    ObjectLockLegalHoldStatus::OFF
                })),
            }),
        }))
    }

    async fn put_object_legal_hold(
        &self,
        req: S3Request<PutObjectLegalHoldInput>,
    ) -> S3Result<S3Response<PutObjectLegalHoldOutput>> {
        let p = principal(&req)?;
        let c = caller(&req);
        let i = req.input;
        let on = i
            .legal_hold
            .as_ref()
            .and_then(|h| h.status.as_ref())
            .and_then(|s| legal_hold_on(s.as_str()))
            .ok_or_else(malformed_xml)?;
        // Owner decisions P11 and P18: placing a hold is a write; removing
        // it is its own operation for a person with admin rights on the
        // bucket, never granted by a bucket policy (an explicit Deny of
        // s3:PutObjectLegalHold still applies). The access check let the
        // request through if either is allowed (`authz::authorize_access`),
        // so the one the body names is asked here.
        let operation = if on {
            "PutObjectLegalHold"
        } else {
            "RemoveObjectLegalHold"
        };
        self.check(
            &c,
            operation,
            &i.bucket,
            Some(&i.key),
            i.version_id.as_deref(),
        )
        .await
        .map_err(s3err)?;
        self.engine
            .put_object_legal_hold(
                &i.bucket,
                &i.key,
                version_arg(i.version_id.as_ref()),
                on,
                Some(&p),
            )
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutObjectLegalHoldOutput::default()))
    }

    async fn get_object_tagging(
        &self,
        req: S3Request<GetObjectTaggingInput>,
    ) -> S3Result<S3Response<GetObjectTaggingOutput>> {
        let i = req.input;
        let (vid, tags) = self
            .engine
            .get_object_tags(&i.bucket, &i.key, version_arg(i.version_id.as_ref()))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(GetObjectTaggingOutput {
            tag_set: tags_to_dto(tags),
            version_id: (vid != "null").then_some(vid),
        }))
    }

    async fn put_object_tagging(
        &self,
        req: S3Request<PutObjectTaggingInput>,
    ) -> S3Result<S3Response<PutObjectTaggingOutput>> {
        let mut expected = expected(&req);
        let i = req.input;
        let tags = tags_from_dto(&i.tagging);
        validate_object_tags(&tags).map_err(s3err)?;
        let vid = version_arg(i.version_id.as_ref());
        let expects = expected.each.remove(&(i.key.clone(), vid.clone()));
        let vid = self
            .engine
            .put_object_tags(&i.bucket, &i.key, vid, tags, expects)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutObjectTaggingOutput {
            version_id: (vid != "null").then_some(vid),
        }))
    }

    async fn delete_object_tagging(
        &self,
        req: S3Request<DeleteObjectTaggingInput>,
    ) -> S3Result<S3Response<DeleteObjectTaggingOutput>> {
        let mut expected = expected(&req);
        let i = req.input;
        let vid = version_arg(i.version_id.as_ref());
        let expects = expected.each.remove(&(i.key.clone(), vid.clone()));
        let vid = self
            .engine
            .put_object_tags(&i.bucket, &i.key, vid, Tags::new(), expects)
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteObjectTaggingOutput {
            version_id: (vid != "null").then_some(vid),
        }))
    }

    async fn get_bucket_tagging(
        &self,
        req: S3Request<GetBucketTaggingInput>,
    ) -> S3Result<S3Response<GetBucketTaggingOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        let tags = cfg
            .tags
            .ok_or_else(|| s3err(crate::error::Error::NoSuchTagSet))?;
        Ok(S3Response::new(GetBucketTaggingOutput {
            tag_set: tags_to_dto(tags),
        }))
    }

    async fn put_bucket_tagging(
        &self,
        req: S3Request<PutBucketTaggingInput>,
    ) -> S3Result<S3Response<PutBucketTaggingOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let tags = tags_from_dto(&i.tagging);
        validate_bucket_tags(&tags).map_err(s3err)?;
        self.engine
            .put_bucket_tags(&i.bucket, Some(tags), Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutBucketTaggingOutput::default()))
    }

    async fn delete_bucket_tagging(
        &self,
        req: S3Request<DeleteBucketTaggingInput>,
    ) -> S3Result<S3Response<DeleteBucketTaggingOutput>> {
        let p = principal(&req)?;
        self.engine
            .put_bucket_tags(&req.input.bucket, None, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketTaggingOutput::default()))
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
        let b = self
            .object_exists(&i.bucket, &i.key, version_arg(i.version_id.as_ref()))
            .await?;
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
        let b = self
            .object_exists(&i.bucket, &i.key, version_arg(i.version_id.as_ref()))
            .await?;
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
        let is_secure = secure(&req.extensions);
        let i = req.input;
        let params = GetParams {
            version_id: version_arg(i.version_id.as_ref()),
            sse_c: customer_key(
                i.sse_customer_algorithm.as_ref(),
                i.sse_customer_key.as_ref(),
                i.sse_customer_key_md5.as_ref(),
                is_secure,
            )?,
            ..Default::default()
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
            version_id: shown_version(rec, i.version_id.is_some()),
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
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        match cfg.policy {
            // The document exactly as it was stored.
            Some(p) => Ok(S3Response::new(GetBucketPolicyOutput {
                policy: Some(p.text),
            })),
            None => Err(not_configured(
                S3ErrorCode::NoSuchBucketPolicy,
                "The bucket policy does not exist",
            )),
        }
    }

    async fn put_bucket_policy(
        &self,
        req: S3Request<PutBucketPolicyInput>,
    ) -> S3Result<S3Response<PutBucketPolicyOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        self.engine
            .put_bucket_policy(&i.bucket, Some(&i.policy), Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutBucketPolicyOutput::default()))
    }

    async fn delete_bucket_policy(
        &self,
        req: S3Request<DeleteBucketPolicyInput>,
    ) -> S3Result<S3Response<DeleteBucketPolicyOutput>> {
        let p = principal(&req)?;
        self.engine
            .put_bucket_policy(&req.input.bucket, None, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketPolicyOutput::default()))
    }

    async fn get_bucket_policy_status(
        &self,
        req: S3Request<GetBucketPolicyStatusInput>,
    ) -> S3Result<S3Response<GetBucketPolicyStatusOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        match cfg.policy {
            Some(p) => Ok(S3Response::new(GetBucketPolicyStatusOutput {
                policy_status: Some(PolicyStatus {
                    is_public: Some(p.parsed.is_public()),
                }),
            })),
            None => Err(not_configured(
                S3ErrorCode::NoSuchBucketPolicy,
                "The bucket policy does not exist",
            )),
        }
    }

    async fn get_bucket_cors(
        &self,
        req: S3Request<GetBucketCorsInput>,
    ) -> S3Result<S3Response<GetBucketCorsOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        let c = cfg.cors.ok_or_else(|| {
            not_configured(
                S3ErrorCode::NoSuchCORSConfiguration,
                "The CORS configuration does not exist",
            )
        })?;
        Ok(S3Response::new(GetBucketCorsOutput {
            cors_rules: Some(rules::cors_to_dto(&c)),
        }))
    }

    async fn put_bucket_cors(
        &self,
        req: S3Request<PutBucketCorsInput>,
    ) -> S3Result<S3Response<PutBucketCorsOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let c = rules::cors_from_dto(&i.cors_configuration);
        self.engine
            .put_bucket_cors(&i.bucket, Some(c), Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutBucketCorsOutput::default()))
    }

    async fn delete_bucket_cors(
        &self,
        req: S3Request<DeleteBucketCorsInput>,
    ) -> S3Result<S3Response<DeleteBucketCorsOutput>> {
        let p = principal(&req)?;
        self.engine
            .put_bucket_cors(&req.input.bucket, None, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketCorsOutput::default()))
    }

    async fn get_bucket_lifecycle_configuration(
        &self,
        req: S3Request<GetBucketLifecycleConfigurationInput>,
    ) -> S3Result<S3Response<GetBucketLifecycleConfigurationOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        let c = cfg.lifecycle.ok_or_else(|| {
            not_configured(
                S3ErrorCode::NoSuchLifecycleConfiguration,
                "The lifecycle configuration does not exist",
            )
        })?;
        Ok(S3Response::new(GetBucketLifecycleConfigurationOutput {
            rules: Some(rules::lifecycle_to_dto(&c)),
            ..Default::default()
        }))
    }

    async fn put_bucket_lifecycle_configuration(
        &self,
        req: S3Request<PutBucketLifecycleConfigurationInput>,
    ) -> S3Result<S3Response<PutBucketLifecycleConfigurationOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let c = rules::lifecycle_from_dto(i.lifecycle_configuration)?;
        self.engine
            .put_bucket_lifecycle(&i.bucket, Some(c), Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(
            PutBucketLifecycleConfigurationOutput::default(),
        ))
    }

    async fn delete_bucket_lifecycle(
        &self,
        req: S3Request<DeleteBucketLifecycleInput>,
    ) -> S3Result<S3Response<DeleteBucketLifecycleOutput>> {
        let p = principal(&req)?;
        self.engine
            .put_bucket_lifecycle(&req.input.bucket, None, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketLifecycleOutput::default()))
    }

    /// Only a configuration set by PutBucketEncryption is reported; the
    /// instance default (SSE-S3 for new objects, P5) is not a configuration.
    async fn get_bucket_encryption(
        &self,
        req: S3Request<GetBucketEncryptionInput>,
    ) -> S3Result<S3Response<GetBucketEncryptionOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        match cfg.encryption {
            Some(BucketEncryption::Aes256) => Ok(S3Response::new(GetBucketEncryptionOutput {
                server_side_encryption_configuration: Some(ServerSideEncryptionConfiguration {
                    rules: vec![ServerSideEncryptionRule {
                        apply_server_side_encryption_by_default: Some(
                            ServerSideEncryptionByDefault {
                                kms_master_key_id: None,
                                sse_algorithm: ServerSideEncryption::from_static(
                                    ServerSideEncryption::AES256,
                                ),
                            },
                        ),
                        bucket_key_enabled: Some(false),
                        ..Default::default()
                    }],
                }),
            })),
            _ => Err(not_configured(
                S3ErrorCode::ServerSideEncryptionConfigurationNotFoundError,
                "The server side encryption configuration was not found",
            )),
        }
    }

    async fn put_bucket_encryption(
        &self,
        req: S3Request<PutBucketEncryptionInput>,
    ) -> S3Result<S3Response<PutBucketEncryptionOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let rules = &i.server_side_encryption_configuration.rules;
        let [rule] = rules.as_slice() else {
            return Err(malformed_xml());
        };
        let by_default = rule
            .apply_server_side_encryption_by_default
            .as_ref()
            .ok_or_else(malformed_xml)?;
        match by_default.sse_algorithm.as_str() {
            ServerSideEncryption::AES256 if by_default.kms_master_key_id.is_none() => {}
            ServerSideEncryption::AES256 => {
                return Err(invalid_argument(
                    "a KMS key is not allowed with the AES256 algorithm",
                ))
            }
            ServerSideEncryption::AWS_KMS | ServerSideEncryption::AWS_KMS_DSSE => {
                return Err(not_implemented("SSE-KMS"))
            }
            _ => return Err(malformed_xml()),
        }
        self.engine
            .put_bucket_encryption(&i.bucket, Some(BucketEncryption::Aes256), Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutBucketEncryptionOutput::default()))
    }

    /// Back to the instance default (SSE-S3 for new objects); an
    /// administrator's opt-out is cleared too.
    async fn delete_bucket_encryption(
        &self,
        req: S3Request<DeleteBucketEncryptionInput>,
    ) -> S3Result<S3Response<DeleteBucketEncryptionOutput>> {
        let p = principal(&req)?;
        self.engine
            .put_bucket_encryption(&req.input.bucket, None, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeleteBucketEncryptionOutput::default()))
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

    async fn get_public_access_block(
        &self,
        req: S3Request<GetPublicAccessBlockInput>,
    ) -> S3Result<S3Response<GetPublicAccessBlockOutput>> {
        let cfg = self
            .engine
            .bucket_config(&req.input.bucket)
            .await
            .map_err(s3err)?;
        match cfg.public_access_block {
            Some(b) => Ok(S3Response::new(GetPublicAccessBlockOutput {
                public_access_block_configuration: Some(PublicAccessBlockConfiguration {
                    block_public_acls: Some(b.block_public_acls),
                    ignore_public_acls: Some(b.ignore_public_acls),
                    block_public_policy: Some(b.block_public_policy),
                    restrict_public_buckets: Some(b.restrict_public_buckets),
                }),
            })),
            None => Err(not_configured(
                S3ErrorCode::Custom("NoSuchPublicAccessBlockConfiguration".into()),
                "The public access block configuration was not found",
            )),
        }
    }

    async fn put_public_access_block(
        &self,
        req: S3Request<PutPublicAccessBlockInput>,
    ) -> S3Result<S3Response<PutPublicAccessBlockOutput>> {
        let p = principal(&req)?;
        let i = req.input;
        let c = &i.public_access_block_configuration;
        let pab = PublicAccessBlock {
            block_public_acls: c.block_public_acls == Some(true),
            ignore_public_acls: c.ignore_public_acls == Some(true),
            block_public_policy: c.block_public_policy == Some(true),
            restrict_public_buckets: c.restrict_public_buckets == Some(true),
        };
        self.engine
            .put_public_access_block(&i.bucket, Some(pab), Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(PutPublicAccessBlockOutput::default()))
    }

    async fn delete_public_access_block(
        &self,
        req: S3Request<DeletePublicAccessBlockInput>,
    ) -> S3Result<S3Response<DeletePublicAccessBlockOutput>> {
        let p = principal(&req)?;
        self.engine
            .put_public_access_block(&req.input.bucket, None, Some(&p))
            .await
            .map_err(s3err)?;
        Ok(S3Response::new(DeletePublicAccessBlockOutput::default()))
    }
}
