// =============================================================================
// File: s3.rs
// Purpose: binary protocol of the "Magazyn danych" native app (S3 object
//          storage, SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md §5.1, K2.6):
//          the instance on a node (settings, listener state, access log
//          check), buckets, access keys and bucket ACLs. One `MessageBody`
//          variant (`S3Body`) carries the whole family; every request names
//          its instance, and the node comes from the envelope's routing.
//          Secrets travel only in the two responses that create one
//          (`KeyCreateResponse`, `KeyRotateResponse`), exactly once.
// =============================================================================

use serde::{Deserialize, Serialize};

/// Per-node settings of an instance (plan §5.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3NodeSettings {
    /// Directory of the data volume (XFS on the array in production).
    pub volume_path: String,
    /// TLS listener, e.g. `0.0.0.0:9000`.
    pub bind: String,
    /// Optional plain-HTTP listener on the same engine, for clients inside a
    /// trusted network segment only.
    pub plain_bind: Option<String>,
    pub region: String,
    /// PEM certificate chain and key; both empty = the node's own
    /// per-installation certificate.
    pub tls_cert_path: Option<String>,
    pub tls_key_path: Option<String>,
    /// `strict` (default) | `relaxed` (plan §5.3).
    pub durability: String,
    /// Days the node keeps the access log (plan §7.8, default 30).
    pub access_log_retention_days: u32,
    /// COMPLIANCE retention, in days, of each day of the access log in the
    /// WORM archive bucket (S3-4, default 365). Absent in older settings.
    #[serde(default = "default_archive_days")]
    pub access_log_archive_days: u32,
}

fn default_archive_days() -> u32 {
    365
}

/// Scope of one access key (plan §7.3 step 2). Empty lists mean no limit on
/// that axis; the key's identity still needs the matrix and bucket ACLs.
/// `serde(default)`: a scope written by an older node (fewer axes) still
/// parses; a missing axis means no limit only on that axis.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct S3KeyScope {
    /// Bucket names the key may touch.
    pub buckets: Vec<String>,
    /// `bucket/prefix` pairs: object operations and listings must stay
    /// inside one of them.
    pub prefixes: Vec<String>,
    /// Subset of `read`, `write`, `admin`.
    pub actions: Vec<String>,
    /// The key may create buckets (it then owns them).
    pub create_buckets: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3KeyInfo {
    pub access_key_id: String,
    /// `user` | `project` | `service`.
    pub kind: String,
    pub name: String,
    pub user_id: Option<String>,
    pub project_id: Option<String>,
    /// Identity the key acts as: `user:<id>` or `key:<api key uid>`.
    pub subject: String,
    pub scope: S3KeyScope,
    /// `active` | `inactive`.
    pub status: String,
    pub created_at_ms: i64,
    pub created_by: String,
    pub expires_at_ms: Option<i64>,
    pub last_used_at_ms: Option<i64>,
}

/// What a new key is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3KeySpec {
    /// `user` (the caller's own), `project` (the caller in a project) or
    /// `service` (a technical account, needs `s3.keys`).
    pub kind: String,
    pub name: String,
    pub project_id: Option<String>,
    pub scope: S3KeyScope,
    pub expires_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3BucketInfo {
    pub name: String,
    pub bucket_id: String,
    /// `user:<id>` or `key:<api key uid>`.
    pub owner: String,
    pub created_at_ms: i64,
    /// Filled when the instance runs on the answering node.
    pub objects: Option<u64>,
    pub bytes: Option<u64>,
    /// Plan decision P4: the bucket may hold COMPLIANCE retention (an
    /// archive without personal data).
    #[serde(default)]
    pub compliance_archive: bool,
}

/// An access key's secret in transit, shown once. Redacted `Debug`, so a
/// logged frame or error never prints it.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct S3Secret(pub String);

impl std::fmt::Debug for S3Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("S3Secret(***)")
    }
}

/// One bucket ACL entry (plan §7.3 step 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3AclGrant {
    /// `user` | `group` | `key` (a service key; stored for its identity, so a
    /// rotated key keeps the grant).
    pub subject_type: String,
    /// User id, group id or access key id.
    pub subject_id: String,
    /// `read` | `write` | `admin`.
    pub action: String,
    /// `allow` | `deny`.
    pub effect: String,
}

/// S3 message family (request + response). ciborium encodes variants
/// external-tagged by variant NAME: append only, never rename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum S3Payload {
    // ---- the instance on the answering node ----
    NodeStatusRequest {
        instance_id: String,
    },
    NodeStatusResponse {
        instance_id: String,
        node_id: String,
        settings: Option<S3NodeSettings>,
        running: bool,
        /// Why the listener is not running although the instance is enabled.
        error: Option<String>,
        endpoint: Option<String>,
        plain_endpoint: Option<String>,
        /// Access log records waiting for the writer.
        access_log_pending: u64,
    },
    NodeSettingsSetRequest {
        instance_id: String,
        settings: S3NodeSettings,
    },
    NodeSettingsSetResponse {
        instance_id: String,
        running: bool,
        error: Option<String>,
    },
    AccessLogVerifyRequest {
        instance_id: String,
    },
    AccessLogVerifyResponse {
        instance_id: String,
        batches: u64,
        intact: bool,
        /// First batch whose link or content does not match.
        broken_batch: Option<i64>,
    },

    // ---- buckets ----
    BucketListRequest {
        instance_id: String,
    },
    BucketListResponse {
        instance_id: String,
        buckets: Vec<S3BucketInfo>,
    },
    BucketCreateRequest {
        instance_id: String,
        name: String,
        /// Owner: a service key's identity; `None` = the caller.
        owner_access_key_id: Option<String>,
    },
    BucketCreateResponse {
        instance_id: String,
        bucket: S3BucketInfo,
    },
    BucketDeleteRequest {
        instance_id: String,
        name: String,
    },
    BucketDeleteResponse {
        instance_id: String,
    },

    // ---- access keys ----
    KeyListRequest {
        instance_id: String,
    },
    KeyListResponse {
        instance_id: String,
        keys: Vec<S3KeyInfo>,
    },
    KeyCreateRequest {
        instance_id: String,
        spec: S3KeySpec,
    },
    KeyCreateResponse {
        instance_id: String,
        key: S3KeyInfo,
        /// Shown once; never stored or sent again in clear.
        secret: S3Secret,
    },
    /// New key for the same identity; the old one stays valid for
    /// `overlap_secs` and then stops working.
    KeyRotateRequest {
        instance_id: String,
        access_key_id: String,
        overlap_secs: u32,
    },
    KeyRotateResponse {
        instance_id: String,
        key: S3KeyInfo,
        secret: S3Secret,
        old_expires_at_ms: i64,
    },
    KeySetStatusRequest {
        instance_id: String,
        access_key_id: String,
        active: bool,
    },
    KeySetStatusResponse {
        instance_id: String,
        key: S3KeyInfo,
    },
    KeyDeleteRequest {
        instance_id: String,
        access_key_id: String,
    },
    KeyDeleteResponse {
        instance_id: String,
    },

    // ---- bucket ACL ----
    AclListRequest {
        instance_id: String,
        bucket: String,
    },
    AclListResponse {
        instance_id: String,
        bucket: String,
        grants: Vec<S3AclGrant>,
    },
    AclSetRequest {
        instance_id: String,
        bucket: String,
        grant: S3AclGrant,
    },
    AclSetResponse {
        instance_id: String,
    },
    AclClearRequest {
        instance_id: String,
        bucket: String,
        subject_type: String,
        subject_id: String,
        action: String,
    },
    AclClearResponse {
        instance_id: String,
    },

    // ---- bucket settings ----
    /// Marks a bucket as an archive without personal data, the only kind
    /// that may hold COMPLIANCE retention (plan decision P4). Clearing is
    /// refused while the bucket's default retention is COMPLIANCE.
    BucketSetArchiveRequest {
        instance_id: String,
        bucket: String,
        archive: bool,
    },
    BucketSetArchiveResponse {
        instance_id: String,
        bucket: S3BucketInfo,
    },
}
