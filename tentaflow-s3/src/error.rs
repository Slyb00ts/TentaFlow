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
    /// `Content-MD5` did not match the received data.
    #[error("Content-MD5 does not match the received data")]
    BadDigest,
    /// An `x-amz-checksum-*` value (header or trailer) did not match.
    #[error("{0} checksum does not match the received data")]
    ChecksumMismatch(&'static str),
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
}
