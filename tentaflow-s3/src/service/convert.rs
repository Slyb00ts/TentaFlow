//! Conversions between s3s DTOs and engine types, and error mapping.

use std::sync::Arc;

use s3s::dto::*;
use s3s::{S3Error, S3ErrorCode};

use crate::error::Error;
use crate::store::checksum::{ChecksumAlgorithm, ChecksumType};
use crate::store::engine::{ByteRange, ChecksumRequest, ReadConditions};
use crate::store::meta::{ObjectMeta, StoredChecksum, WriteCond};
use crate::store::naming::BadName;
use crate::store::transfer::Stored;

pub(crate) fn s3err(e: Error) -> S3Error {
    use S3ErrorCode as C;
    let (code, msg): (C, Option<String>) = match e {
        Error::NoSuchBucket => (C::NoSuchBucket, None),
        Error::NoSuchKey => (C::NoSuchKey, None),
        Error::NoSuchUpload => (C::NoSuchUpload, None),
        Error::BucketAlreadyOwnedByYou => (C::BucketAlreadyOwnedByYou, None),
        Error::BucketAlreadyExists => (C::BucketAlreadyExists, None),
        Error::BucketNotEmpty => (C::BucketNotEmpty, None),
        Error::InvalidBucketName(m) => (C::InvalidBucketName, Some(m)),
        Error::PreconditionFailed => (C::PreconditionFailed, None),
        Error::NotModified {
            etag,
            last_modified_ms,
        } => return not_modified(&etag, last_modified_ms),
        Error::InvalidRange { .. } => (C::InvalidRange, None),
        Error::ChecksumMismatch(c) => (
            C::BadDigest,
            Some(match &c.computed {
                Some(is) => format!(
                    "The {} of the data received is {is}, not {}. The file was not stored.",
                    c.algorithm, c.claimed
                ),
                None => format!("{} is not a value of {}.", c.claimed, c.algorithm),
            }),
        ),
        Error::ChecksumMissing => (
            C::InvalidRequest,
            Some(
                "This bucket takes only files sent with a checksum: an x-amz-checksum-* or \
                 Content-MD5 header (of every part, for a file sent in parts), or \
                 x-amz-meta-source-sha256 with the SHA-256 of the whole file."
                    .into(),
            ),
        ),
        Error::AlreadyStored(_) => return already_stored(None),
        Error::NameRefused(b) => return name_refused(&b),
        Error::InvalidDigest(m) => (C::InvalidDigest, Some(m)),
        Error::InvalidArgument(m) => (C::InvalidArgument, Some(m)),
        Error::InvalidRequest(m) => (C::InvalidRequest, Some(m)),
        Error::InvalidPart(m) => (C::InvalidPart, Some(m)),
        Error::InvalidPartOrder => (C::InvalidPartOrder, None),
        Error::EntityTooSmall(n) => (
            C::EntityTooSmall,
            Some(format!(
                "Part {n} is smaller than the minimum allowed object size."
            )),
        ),
        Error::EntityTooLarge => (C::EntityTooLarge, None),
        Error::IncompleteBody => (C::IncompleteBody, None),
        Error::ConditionalRequestConflict(m) => (C::ConditionalRequestConflict, Some(m)),
        Error::AccessDenied(m) => (C::AccessDenied, Some(m)),
        Error::NoSuchVersion => (C::NoSuchVersion, None),
        Error::DeleteMarker {
            version_id,
            by_version,
        } => return delete_marker(&version_id, by_version),
        Error::InvalidBucketState(m) => (C::InvalidBucketState, Some(m)),
        Error::NoSuchObjectLockConfiguration(m) => (C::NoSuchObjectLockConfiguration, Some(m)),
        Error::InvalidRetentionPeriod(m) => {
            let mut e = S3Error::with_message(C::Custom("InvalidRetentionPeriod".into()), m);
            e.set_status_code(http::StatusCode::BAD_REQUEST);
            return e;
        }
        Error::MalformedXml(m) => (C::MalformedXML, Some(m)),
        Error::MalformedPolicy(m) => (C::MalformedPolicy, Some(m)),
        Error::InvalidTag(m) => (C::InvalidTag, Some(m)),
        Error::NoSuchTagSet => (C::NoSuchTagSet, Some("The TagSet does not exist".into())),
        Error::NotImplemented(m) => (C::NotImplemented, Some(m)),
        Error::BodyStream(src) => return body_error(src),
        Error::Stopped | Error::VolumeIdentity(_) | Error::VolumeInUse(_) => {
            (C::ServiceUnavailable, None)
        }
        Error::QuotaExceeded(m) => {
            let mut e = S3Error::with_message(C::Custom("QuotaExceeded".into()), m);
            e.set_status_code(http::StatusCode::FORBIDDEN);
            return e;
        }
        // The text names a node of the instance: for the log only.
        Error::NodeUnavailable(m) => {
            tracing::warn!("s3: {m}");
            (C::ServiceUnavailable, None)
        }
        Error::Busy(m) => {
            tracing::warn!("s3: {m}");
            (C::SlowDown, None)
        }
        Error::OperationAborted(m) => (C::OperationAborted, Some(m)),
        Error::WritesPaused => (
            C::SlowDown,
            Some("Writes are paused for a snapshot; retry.".into()),
        ),
        e @ (Error::Io(_) | Error::Db(_) | Error::Internal(_)) => {
            tracing::error!("s3 internal error: {e}");
            (C::InternalError, None)
        }
    };
    match msg {
        Some(m) => S3Error::with_message(code, m),
        None => S3Error::new(code),
    }
}

/// A delete marker answers 404 NoSuchKey, or 405 MethodNotAllowed when the
/// request named it, with `x-amz-delete-marker` and its version id (as AWS).
fn delete_marker(version_id: &str, by_version: bool) -> S3Error {
    let mut e = if by_version {
        let mut e = S3Error::with_message(
            S3ErrorCode::MethodNotAllowed,
            "The specified method is not allowed against this resource.",
        );
        e.set_status_code(http::StatusCode::METHOD_NOT_ALLOWED);
        e
    } else {
        S3Error::new(S3ErrorCode::NoSuchKey)
    };
    let mut h = http::HeaderMap::new();
    h.insert(
        "x-amz-delete-marker",
        http::HeaderValue::from_static("true"),
    );
    if let Ok(v) = http::HeaderValue::from_str(version_id) {
        h.insert("x-amz-version-id", v);
    }
    e.set_headers(h);
    e
}

/// Custom code: S3 has none for a file that is refused because it is there.
pub(crate) const ALREADY_STORED: &str = "ObjectAlreadyStored";

/// 409 for a file the bucket has already. `there`: which one it is, for who
/// may read it; a program that sent it twice sees that it arrived.
pub(crate) fn already_stored(there: Option<&Stored>) -> S3Error {
    let text = match there {
        Some(s) => format!("The bucket has this file already, as {:?}.", s.key),
        None => "The bucket has this file already.".to_string(),
    };
    let mut e = S3Error::with_message(S3ErrorCode::Custom(ALREADY_STORED.into()), text);
    e.set_status_code(http::StatusCode::CONFLICT);
    if let Some(s) = there {
        let mut h = http::HeaderMap::new();
        for (name, value) in [
            ("x-tentaflow-stored-key", in_header(&s.key)),
            ("x-tentaflow-stored-version-id", s.version_id.clone()),
            ("x-tentaflow-stored-etag", format!("\"{}\"", s.etag)),
        ] {
            if let Ok(v) = http::HeaderValue::from_str(&value) {
                h.insert(name, v);
            }
        }
        e.set_headers(h);
    }
    e
}

/// A file's name as a header carries it: percent-encoded.
fn in_header(key: &str) -> String {
    let parts: Vec<_> = key.split('/').map(urlencoding::encode).collect();
    parts.join("/")
}

/// 400 for a file named differently than the bucket's files are, with a name
/// that would do.
fn name_refused(b: &BadName) -> S3Error {
    let mut text = format!(
        "Files here are named {}<file>. {:?} does not fit at {:?}",
        b.folders, b.name, b.part.label
    );
    if !b.part.values.is_empty() {
        text += &format!(" (one of: {})", b.part.values.join(", "));
    }
    text += &format!(". A good name: {:?}.", b.example);
    let mut e = S3Error::with_message(S3ErrorCode::Custom("InvalidObjectName".into()), text);
    e.set_status_code(http::StatusCode::BAD_REQUEST);
    if let Ok(v) = http::HeaderValue::from_str(&in_header(&b.example)) {
        let mut h = http::HeaderMap::new();
        h.insert("x-tentaflow-name-example", v);
        e.set_headers(h);
    }
    e
}

/// 304 must still carry the validators (RFC 9110 15.4.5).
fn not_modified(etag: &str, last_modified_ms: i64) -> S3Error {
    let mut e = S3Error::new(S3ErrorCode::NotModified);
    let mut h = http::HeaderMap::new();
    if let Ok(v) = http::HeaderValue::from_str(&format!("\"{etag}\"")) {
        h.insert(http::header::ETAG, v);
    }
    let mut lm = Vec::new();
    if ts(last_modified_ms.div_euclid(1000) * 1000)
        .format(s3s::dto::TimestampFormat::HttpDate, &mut lm)
        .is_ok()
    {
        if let Ok(v) = http::HeaderValue::from_bytes(&lm) {
            h.insert(http::header::LAST_MODIFIED, v);
        }
    }
    e.set_headers(h);
    e
}

/// Maps a failed request body to the code s3s would report for it.
fn body_error(src: Box<dyn std::error::Error + Send + Sync + 'static>) -> S3Error {
    use s3s::stream::aws_chunked_stream::AwsChunkedStreamError;
    use s3s::stream::upload_stream::UploadStreamError;
    if let Some(e) = src.downcast_ref::<S3Error>() {
        return S3Error::with_message(
            e.code().clone(),
            e.message().unwrap_or_default().to_string(),
        );
    }
    if let Some(e) = src.downcast_ref::<AwsChunkedStreamError>() {
        return S3Error::with_message(e.to_s3_error_code(), e.to_string());
    }
    if let Some(e) = src.downcast_ref::<UploadStreamError>() {
        return S3Error::with_message(e.to_s3_error_code(), e.to_string());
    }
    if src.downcast_ref::<s3s::BodySizeLimitExceeded>().is_some() {
        return S3Error::new(S3ErrorCode::EntityTooLarge);
    }
    tracing::debug!("s3 request body failed: {src}");
    S3Error::with_message(
        S3ErrorCode::IncompleteBody,
        "The request body terminated unexpectedly",
    )
}

pub(crate) fn not_implemented(what: &str) -> S3Error {
    S3Error::with_message(
        S3ErrorCode::NotImplemented,
        format!("{what} is not supported"),
    )
}

pub(crate) fn ts(ms: i64) -> Timestamp {
    let t = time::OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    Timestamp::from(t)
}

pub(crate) fn ms(t: &Timestamp) -> i64 {
    let o: time::OffsetDateTime = t.clone().into();
    (o.unix_timestamp_nanos() / 1_000_000) as i64
}

pub(crate) fn etag(e: &str) -> ETag {
    ETag::Strong(e.to_string())
}

fn cond_str(c: &ETagCondition) -> String {
    match c {
        ETagCondition::Any => "*".into(),
        ETagCondition::ETag(e) => e.value().to_string(),
    }
}

pub(crate) fn read_conditions(
    if_match: Option<&ETagCondition>,
    if_none_match: Option<&ETagCondition>,
    if_modified_since: Option<&Timestamp>,
    if_unmodified_since: Option<&Timestamp>,
) -> ReadConditions {
    ReadConditions {
        if_match: if_match.map(cond_str),
        if_none_match: if_none_match.map(cond_str),
        if_modified_since_ms: if_modified_since.map(ms),
        if_unmodified_since_ms: if_unmodified_since.map(ms),
    }
}

/// Conditional write: `If-None-Match: *` and `If-Match: "<etag>"`, as S3 supports.
pub(crate) fn write_cond(
    if_match: Option<&ETagCondition>,
    if_none_match: Option<&ETagCondition>,
) -> Result<WriteCond, S3Error> {
    match (if_match, if_none_match) {
        (None, None) => Ok(WriteCond::None),
        (None, Some(ETagCondition::Any)) => Ok(WriteCond::IfNoneMatchAny),
        (None, Some(ETagCondition::ETag(e))) => Ok(WriteCond::IfNoneMatch(e.value().to_string())),
        (Some(ETagCondition::ETag(e)), None) => Ok(WriteCond::IfMatch(e.value().to_string())),
        (Some(ETagCondition::Any), None) => Ok(WriteCond::IfMatchAny),
        _ => Err(not_implemented("If-Match together with If-None-Match")),
    }
}

pub(crate) fn byte_range(r: &Range) -> ByteRange {
    match r {
        Range::Int { first, last } => ByteRange::FromTo(*first, *last),
        Range::Suffix { length } => ByteRange::Suffix(*length),
    }
}

pub(crate) fn parse_copy_range(s: &str) -> Result<ByteRange, S3Error> {
    let bad = || {
        S3Error::with_message(
            S3ErrorCode::InvalidArgument,
            "The x-amz-copy-source-range value is invalid",
        )
    };
    let v = s.trim().strip_prefix("bytes=").ok_or_else(bad)?;
    let (a, b) = v.split_once('-').ok_or_else(bad)?;
    let first: u64 = a.parse().map_err(|_| bad())?;
    let last: u64 = b.parse().map_err(|_| bad())?;
    if last < first {
        return Err(bad());
    }
    Ok(ByteRange::FromTo(first, Some(last)))
}

pub(crate) fn storage_class_ok(sc: Option<&StorageClass>) -> Result<Option<String>, S3Error> {
    match sc.map(|s| s.as_str()) {
        None => Ok(None),
        Some("STANDARD") => Ok(Some("STANDARD".into())),
        Some(_) => Err(S3Error::new(S3ErrorCode::InvalidStorageClass)),
    }
}

/// Canned ACLs other than the owner-only ones are not supported (plan §16).
pub(crate) fn acl_ok(acl: Option<&str>) -> Result<(), S3Error> {
    match acl {
        None | Some("private") | Some("bucket-owner-full-control") => Ok(()),
        Some(other) => Err(not_implemented(&format!("Canned ACL {other}"))),
    }
}

/// `aws-chunked` describes the request framing, not the stored object, so it
/// is dropped from the persisted Content-Encoding (AWS does the same).
fn strip_aws_chunked(v: &str) -> Option<String> {
    let kept: Vec<&str> = v
        .split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("aws-chunked"))
        .collect();
    (!kept.is_empty()).then(|| kept.join(", "))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn object_meta(
    content_type: Option<String>,
    content_encoding: Option<String>,
    content_disposition: Option<String>,
    content_language: Option<String>,
    cache_control: Option<String>,
    expires: Option<String>,
    metadata: Option<Metadata>,
    storage_class: Option<String>,
) -> ObjectMeta {
    let mut user_meta: Vec<(String, String)> = metadata
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v))
        .collect();
    user_meta.sort();
    ObjectMeta {
        content_type,
        content_encoding: content_encoding.and_then(|v| strip_aws_chunked(&v)),
        content_disposition,
        content_language,
        cache_control,
        expires,
        user_meta,
        storage_class,
    }
}

pub(crate) fn metadata_map(m: &ObjectMeta) -> Option<Metadata> {
    if m.user_meta.is_empty() {
        None
    } else {
        Some(m.user_meta.iter().cloned().collect())
    }
}

fn parse_alg(s: &str) -> Result<ChecksumAlgorithm, S3Error> {
    ChecksumAlgorithm::parse(s).ok_or_else(|| not_implemented(&format!("Checksum algorithm {s}")))
}

/// Explicit `x-amz-checksum-*` values of a request, by algorithm.
pub(crate) struct ChecksumHeaders<'a> {
    pub crc32: Option<&'a String>,
    pub crc32c: Option<&'a String>,
    pub crc64nvme: Option<&'a String>,
    pub sha1: Option<&'a String>,
    pub sha256: Option<&'a String>,
}

impl ChecksumHeaders<'_> {
    pub fn single(&self) -> Result<Option<(ChecksumAlgorithm, String)>, S3Error> {
        let all = [
            (ChecksumAlgorithm::Crc32, self.crc32),
            (ChecksumAlgorithm::Crc32c, self.crc32c),
            (ChecksumAlgorithm::Crc64Nvme, self.crc64nvme),
            (ChecksumAlgorithm::Sha1, self.sha1),
            (ChecksumAlgorithm::Sha256, self.sha256),
        ];
        let mut found = all
            .into_iter()
            .filter_map(|(a, v)| v.map(|v| (a, v.clone())));
        let first = found.next();
        if found.next().is_some() {
            return Err(S3Error::with_message(
                S3ErrorCode::InvalidRequest,
                "Expecting a single x-amz-checksum- header. Multiple checksum Types are not allowed.",
            ));
        }
        Ok(first)
    }
}

/// Which checksum to compute and verify for a body: a trailer declared in
/// `x-amz-trailer` wins, then an explicit header value, then the algorithm
/// named by `x-amz-sdk-checksum-algorithm`.
pub(crate) fn checksum_request(
    headers: &http::HeaderMap,
    values: ChecksumHeaders<'_>,
    algorithm: Option<&s3s::dto::ChecksumAlgorithm>,
    trailing: Option<s3s::TrailingHeaders>,
) -> Result<ChecksumRequest, S3Error> {
    if let Some(decl) = headers.get("x-amz-trailer").and_then(|v| v.to_str().ok()) {
        let name = decl.trim().to_ascii_lowercase();
        if let Some(alg_name) = name.strip_prefix("x-amz-checksum-") {
            let alg = parse_alg(alg_name)?;
            let trailing = trailing.ok_or_else(|| {
                S3Error::with_message(
                    S3ErrorCode::InvalidRequest,
                    "x-amz-trailer requires an aws-chunked body",
                )
            })?;
            let header = alg.header_name();
            return Ok(ChecksumRequest {
                algorithm: Some(alg),
                expected: None,
                trailer: Some(Box::new(move || {
                    trailing
                        .read(|h| {
                            h.get(header)
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_string)
                        })
                        .flatten()
                })),
            });
        }
    }
    if let Some((alg, v)) = values.single()? {
        return Ok(ChecksumRequest {
            algorithm: Some(alg),
            expected: Some(v),
            trailer: None,
        });
    }
    Ok(ChecksumRequest {
        algorithm: algorithm.map(|a| parse_alg(a.as_str())).transpose()?,
        expected: None,
        trailer: None,
    })
}

pub(crate) fn checksum_type_from(
    t: Option<&s3s::dto::ChecksumType>,
) -> Result<Option<ChecksumType>, S3Error> {
    t.map(|t| {
        ChecksumType::parse(t.as_str()).ok_or_else(|| {
            S3Error::with_message(S3ErrorCode::InvalidRequest, "invalid checksum type")
        })
    })
    .transpose()
}

/// Fills the `checksum_*` and `checksum_type` fields of an output DTO.
macro_rules! set_checksum {
    ($out:expr, $alg:expr, $value:expr) => {{
        let v: String = $value;
        match $alg {
            "CRC32" => $out.checksum_crc32 = Some(v),
            "CRC32C" => $out.checksum_crc32c = Some(v),
            "CRC64NVME" => $out.checksum_crc64nvme = Some(v),
            "SHA1" => $out.checksum_sha1 = Some(v),
            "SHA256" => $out.checksum_sha256 = Some(v),
            _ => {}
        }
    }};
}
pub(crate) use set_checksum;

pub(crate) fn checksum_type_dto(c: &StoredChecksum) -> s3s::dto::ChecksumType {
    s3s::dto::ChecksumType::from(c.checksum_type.clone())
}

pub(crate) fn owner(id: &str) -> Owner {
    Owner {
        display_name: Some(id.to_string()),
        id: Some(id.to_string()),
    }
}

/// `encoding-type=url`: percent-encode everything but unreserved characters and `/`.
pub(crate) fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub(crate) type Enc = Arc<dyn Fn(String) -> String + Send + Sync>;

pub(crate) fn encoder(enc: Option<&EncodingType>) -> Enc {
    if enc.is_some_and(|e| e.as_str().eq_ignore_ascii_case("url")) {
        Arc::new(|s: String| url_encode(&s))
    } else {
        Arc::new(|s| s)
    }
}
