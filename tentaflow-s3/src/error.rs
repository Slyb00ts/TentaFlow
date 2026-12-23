//! Engine errors, independent of s3s. `service/` maps them to S3 error codes.

use std::io;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("bucket does not exist")]
    NoSuchBucket,
    #[error("key does not exist")]
    NoSuchKey,
    #[error("multipart upload does not exist")]
    NoSuchUpload,
    #[error("bucket already exists and is owned by you")]
    BucketAlreadyOwnedByYou,
    #[error("bucket name is taken")]
    BucketAlreadyExists,
    #[error("bucket is not empty")]
    BucketNotEmpty,
    #[error("invalid bucket name: {0}")]
    InvalidBucketName(String),
    #[error("precondition failed")]
    PreconditionFailed,
    #[error("not modified")]
    NotModified { etag: String, last_modified_ms: i64 },
    #[error("range not satisfiable (object size {size})")]
    InvalidRange { size: u64 },
    /// A checksum the sender gave (`Content-MD5`, `x-amz-checksum-*`, the
    /// SHA-256 of the source file) is not the one of the received data.
    #[error("{} checksum does not match the received data", .0.algorithm)]
    ChecksumMismatch(Box<crate::store::transfer::Checked>),
    /// The bucket takes only files whose sender gives a checksum (400).
    #[error("this bucket takes only files sent with a checksum")]
    ChecksumMissing,
    /// The bucket has this file already (409).
    #[error("the file is stored already")]
    AlreadyStored(Box<crate::store::transfer::Stored>),
    /// The bucket's files are named differently (400).
    #[error("{:?} is not how files are named in this bucket", .0.name)]
    NameRefused(Box<crate::store::naming::BadName>),
    #[error("invalid digest: {0}")]
    InvalidDigest(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("invalid part: {0}")]
    InvalidPart(String),
    #[error("part list is not in ascending order")]
    InvalidPartOrder,
    #[error("part {0} is smaller than the 5 MiB minimum")]
    EntityTooSmall(u32),
    #[error("entity too large")]
    EntityTooLarge,
    #[error("request body ended before Content-Length")]
    IncompleteBody,
    #[error("conflicting concurrent request: {0}")]
    ConditionalRequestConflict(String),
    #[error("access denied: {0}")]
    AccessDenied(String),
    #[error("version does not exist")]
    NoSuchVersion,
    /// The version asked for (or the latest one) is a delete marker.
    /// `by_version`: the request named that version (405), else 404.
    #[error("the object is a delete marker")]
    DeleteMarker {
        version_id: String,
        by_version: bool,
    },
    /// The operation does not fit the bucket's versioning or Object Lock state (409).
    #[error("invalid bucket state: {0}")]
    InvalidBucketState(String),
    /// The object version has no retention or legal hold to report (404).
    #[error("no object lock configuration: {0}")]
    NoSuchObjectLockConfiguration(String),
    #[error("invalid retention period: {0}")]
    InvalidRetentionPeriod(String),
    #[error("malformed XML: {0}")]
    MalformedXml(String),
    /// A bucket or session policy that does not validate (400 MalformedPolicy).
    #[error("malformed policy: {0}")]
    MalformedPolicy(String),
    #[error("invalid tag: {0}")]
    InvalidTag(String),
    #[error("the tag set does not exist")]
    NoSuchTagSet,
    #[error("not implemented: {0}")]
    NotImplemented(String),
    /// The request body failed (client gone, s3s chunk signature or digest
    /// check, size limit); the source keeps the s3s error type for mapping.
    #[error("request body stream failed: {0}")]
    BodyStream(#[source] Box<dyn std::error::Error + Send + Sync + 'static>),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("metadata database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("internal error: {0}")]
    Internal(String),
    /// The engine was closed (instance stopped or restarting).
    #[error("the storage engine is stopped")]
    Stopped,
    /// A write would exceed a bucket, project or instance quota (403).
    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),
    /// Writes are paused for a snapshot (`Engine::quiesce`) longer than a
    /// request waits (503 SlowDown; clients retry).
    #[error("writes are paused for a snapshot")]
    WritesPaused,
    /// Another node of the instance is needed and does not answer (503);
    /// the text names it.
    #[error("{0}")]
    NodeUnavailable(String),
    /// The node that keeps the bucket has no room for one more request now
    /// (503 SlowDown; clients retry).
    #[error("{0}")]
    Busy(String),
    /// The same bucket name is being created elsewhere right now (409).
    #[error("{0}")]
    OperationAborted(String),
    /// The path is not this instance's volume (owner decision P14): its
    /// identity file is missing although the instance keeps buckets there
    /// (not mounted, not unlocked, another path), names another instance, or
    /// cannot be read. Nothing was written to the path.
    #[error("volume identity: {0}")]
    VolumeIdentity(String),
    /// An engine that runs already, here or on another machine with the same
    /// network disk, or a claim holds the volume. Nothing was written to it.
    #[error("the volume at {0} is in use by a running S3 engine")]
    VolumeInUse(String),
}
