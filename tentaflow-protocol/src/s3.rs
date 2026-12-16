// =============================================================================
// File: s3.rs
// Purpose: binary protocol of the "Magazyn danych" native app (S3 object
//          storage, SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md §5.1, K2.6):
//          the instance on a node (settings, listener state, access log
//          check), buckets, access keys, bucket ACLs, quotas, object events
//          to TentaBus, write pause for snapshots, lifecycle runs and space
//          templates (S3-5). One `MessageBody`
//          variant (`S3Body`) carries the whole family; every request names
//          its instance, and the node comes from the envelope's routing.
//          Secrets travel only in the two responses that create one
//          (`KeyCreateResponse`, `KeyRotateResponse`), exactly once, and in
//          the key bundle requests (a passphrase in, a passphrase-sealed
//          bundle out; plan decision P9).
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
    /// Project the bucket counts toward (its quota is the sum of its
    /// buckets).
    #[serde(default)]
    pub project_id: Option<String>,
    /// The bucket's own quota.
    #[serde(default)]
    pub quota: S3QuotaLimits,
}

/// Quota limits; `None` = no limit on that axis. Bytes count every version
/// and the parts of incomplete multipart uploads; objects count versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3QuotaLimits {
    pub bytes: Option<u64>,
    pub objects: Option<u64>,
}

/// A quota and its usage on the answering node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3QuotaInfo {
    /// `instance`, `project:<id>` or `bucket:<name>`.
    pub scope: String,
    pub limits: S3QuotaLimits,
    /// `None` when the instance does not run on the answering node.
    pub used_bytes: Option<u64>,
    pub used_objects: Option<u64>,
}

/// Object events of a bucket published to a TentaBus topic (plan §7.9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3BucketEvents {
    /// `tentabus-<8 hex>`.
    pub bus_instance_id: String,
    pub topic: String,
    /// `ObjectCreated:*`.
    pub created: bool,
    /// `ObjectRemoved:*` and `LifecycleExpiration:*`.
    pub removed: bool,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
}

/// Delivery state of a bucket's events on the answering node.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3EventsStatus {
    /// Events in the bucket's outbox, not yet delivered.
    pub pending: u64,
    pub last_delivered_ms: Option<i64>,
    pub last_error: Option<String>,
}

/// What one lifecycle pass did.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3LifecycleReport {
    pub expired: u64,
    pub noncurrent: u64,
    pub expired_delete_markers: u64,
    pub aborted_uploads: u64,
    pub bytes: u64,
    /// Due versions kept by a retention or a legal hold.
    pub kept_locked: u64,
    /// Stopped early (access log full); the next pass continues.
    pub interrupted: bool,
}

/// A space template (ML 31): the settings a new bucket of that kind of data
/// gets. Names and descriptions are translated by the console from `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3SpaceTemplate {
    /// `dicom`, `omics`, `histopathology`, `his-fhir`, `bronze`, `silver`,
    /// `gold`, `projects`, `export`.
    pub id: String,
    pub versioning: bool,
    /// Suggested quota; the request may change it.
    pub quota_bytes: Option<u64>,
    /// Days after which noncurrent versions go (`None` = kept).
    pub noncurrent_days: Option<u32>,
    /// Days after which current objects expire (`None` = never).
    pub expire_days: Option<u32>,
    /// Days after which incomplete multipart uploads are aborted.
    pub abort_uploads_days: u32,
    /// Bucket tags (`tentaflow:space`, `tentaflow:data-type`).
    pub tags: Vec<(String, String)>,
}

/// A new space from a template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3SpaceSpec {
    pub template: String,
    pub name: String,
    pub project_id: Option<String>,
    /// Overrides the template's suggested quota; `Some(0)` = no quota.
    pub quota_bytes: Option<u64>,
    /// Group given `write` (and `read`) on the bucket.
    pub group_id: Option<String>,
    /// Owner: a service key's identity; `None` = the caller.
    pub owner_access_key_id: Option<String>,
}

/// A secret in transit: an access key's secret, shown once, or a key bundle
/// passphrase (plan decision P9). Redacted `Debug`, so a logged frame or
/// error never prints it.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct S3Secret(pub String);

impl S3Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The text, for the code that is about to use it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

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

/// Public Access Block flags (S3-6, plan §7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3PublicAccessBlock {
    pub block_public_acls: bool,
    pub ignore_public_acls: bool,
    pub block_public_policy: bool,
    pub restrict_public_buckets: bool,
}

/// Security settings of one bucket as its database holds them (S3-6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3BucketSecurity {
    /// `default` (SSE-S3 for new objects, nothing set) | `sse-s3`
    /// (PutBucketEncryption AES256) | `none` (the administrator's opt-out).
    pub encryption: String,
    /// The bucket policy (IAM JSON) as stored.
    pub policy: Option<String>,
    /// The policy grants something to everyone (`Principal: "*"`).
    pub policy_is_public: bool,
    /// The bucket's own flags (PutPublicAccessBlock).
    pub public_access_block: Option<S3PublicAccessBlock>,
    /// The flags in force: the bucket's own, all four while the instance
    /// switch "Blokuj dostęp publiczny" is on.
    pub effective_public_access_block: S3PublicAccessBlock,
    /// Is the volume holding the bucket encrypted on this node (plan
    /// decision P10: metadata such as object names are not encrypted by
    /// SSE)? `encrypted` (LUKS/dm-crypt, ZFS native encryption),
    /// `not_encrypted`, or `unknown` when it cannot be determined (never a
    /// guess). The console warns about personal data on anything but
    /// `encrypted`.
    #[serde(default)]
    pub volume_encryption: String,
    /// How it was determined (device, method), for the administrator.
    #[serde(default)]
    pub volume_encryption_detail: Option<String>,
}

/// Security settings of an instance (S3-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3SecuritySettings {
    /// "Blokuj dostęp publiczny": every bucket as if all four Public Access
    /// Block flags were set; a policy for everyone is refused.
    pub block_public_access: bool,
    /// STS AssumeRole answers and session credentials are accepted.
    pub sts_enabled: bool,
    /// Longest STS session, seconds (900-43200). Lowering it also ends
    /// older sessions.
    pub sts_max_session_secs: u32,
    /// Sessions issued at or before this instant (ms) are refused: set by
    /// switching STS on or off and by `StsRevokeRequest` for all sessions.
    /// Read only: ignored in `SecuritySetRequest`.
    #[serde(default)]
    pub sts_not_before_ms: i64,
}

/// One key of an instance (no key material).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3InstanceKeyInfo {
    /// `kek` (wraps the data keys of SSE-S3 objects) | `sts` (session
    /// credentials).
    pub kind: String,
    pub key_id: String,
    pub created_at_ms: i64,
    pub retired_at_ms: Option<i64>,
    /// The key new objects (or sessions) use.
    pub current: bool,
    /// KEKs: data keys on the answering node still wrapped by this key (a
    /// retired KEK should reach 0 after the re-wrap; what stays are data
    /// keys that do not open, see the audit log `s3.kek.rewrap`). `None`
    /// for STS keys or when the node does not run the instance.
    #[serde(default)]
    pub data_keys_here: Option<u64>,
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

    // ---- quotas (S3-5) ----
    /// The bucket's own quota and the project it counts toward.
    BucketQuotaSetRequest {
        instance_id: String,
        bucket: String,
        limits: S3QuotaLimits,
        /// `None` keeps the bucket's project, `""` clears it.
        project_id: Option<String>,
    },
    BucketQuotaSetResponse {
        instance_id: String,
        bucket: S3BucketInfo,
    },
    /// Quota of the instance (`scope` = `instance`) or of a project
    /// (`project:<id>`); all `None` removes it.
    QuotaSetRequest {
        instance_id: String,
        scope: String,
        limits: S3QuotaLimits,
    },
    QuotaSetResponse {
        instance_id: String,
        quota: S3QuotaInfo,
    },
    QuotaListRequest {
        instance_id: String,
    },
    QuotaListResponse {
        instance_id: String,
        quotas: Vec<S3QuotaInfo>,
    },

    // ---- object events to TentaBus (S3-5) ----
    BucketEventsGetRequest {
        instance_id: String,
        bucket: String,
    },
    BucketEventsGetResponse {
        instance_id: String,
        bucket: String,
        events: Option<S3BucketEvents>,
        status: S3EventsStatus,
    },
    /// `None` turns the events off and drops the undelivered ones.
    BucketEventsSetRequest {
        instance_id: String,
        bucket: String,
        events: Option<S3BucketEvents>,
    },
    BucketEventsSetResponse {
        instance_id: String,
        bucket: String,
    },

    // ---- consistent snapshots (S3-5, plan §6.8) ----
    /// Pauses the writes of the instance on the answering node for at most
    /// `hold_secs` (1-600): writes in flight finish, new ones wait, every
    /// bucket database is checkpointed and the volume flushed. The array
    /// snapshot is taken after the response; `ResumeRequest` (or the
    /// deadline) resumes.
    QuiesceRequest {
        instance_id: String,
        hold_secs: u32,
    },
    QuiesceResponse {
        instance_id: String,
        resumes_at_ms: i64,
    },
    ResumeRequest {
        instance_id: String,
    },
    ResumeResponse {
        instance_id: String,
        /// The writes were paused until now.
        was_paused: bool,
    },

    // ---- lifecycle (S3-5) ----
    /// Runs the bucket's lifecycle now (it also runs daily on its own).
    LifecycleRunRequest {
        instance_id: String,
        bucket: String,
    },
    LifecycleRunResponse {
        instance_id: String,
        bucket: String,
        report: S3LifecycleReport,
    },

    // ---- space templates (S3-5, ML 31) ----
    SpaceTemplateListRequest {
        instance_id: String,
    },
    SpaceTemplateListResponse {
        instance_id: String,
        templates: Vec<S3SpaceTemplate>,
    },
    SpaceCreateRequest {
        instance_id: String,
        spec: S3SpaceSpec,
    },
    SpaceCreateResponse {
        instance_id: String,
        bucket: S3BucketInfo,
    },

    // ---- security (S3-6, plan §7.4-7.6) ----
    /// Encryption default, policy and Public Access Block of a bucket.
    BucketSecurityGetRequest {
        instance_id: String,
        bucket: String,
    },
    BucketSecurityGetResponse {
        instance_id: String,
        bucket: String,
        security: S3BucketSecurity,
    },
    /// `mode`: `default` | `sse-s3` | `none` (the opt-out needs `s3.admin`).
    /// Applies to objects written from now on.
    BucketEncryptionSetRequest {
        instance_id: String,
        bucket: String,
        mode: String,
    },
    BucketEncryptionSetResponse {
        instance_id: String,
        bucket: String,
        security: S3BucketSecurity,
    },
    /// Sets (`Some`) or deletes (`None`) the bucket policy, validated like
    /// PutBucketPolicy; a policy for everyone is refused while public access
    /// is blocked.
    BucketPolicySetRequest {
        instance_id: String,
        bucket: String,
        policy: Option<String>,
    },
    BucketPolicySetResponse {
        instance_id: String,
        bucket: String,
        security: S3BucketSecurity,
    },
    /// The bucket's own Public Access Block; `None` deletes it.
    BucketPublicAccessBlockSetRequest {
        instance_id: String,
        bucket: String,
        block: Option<S3PublicAccessBlock>,
    },
    BucketPublicAccessBlockSetResponse {
        instance_id: String,
        bucket: String,
        security: S3BucketSecurity,
    },
    /// The instance's security settings and its keys (no key material).
    SecurityGetRequest {
        instance_id: String,
    },
    SecurityGetResponse {
        instance_id: String,
        settings: S3SecuritySettings,
        keys: Vec<S3InstanceKeyInfo>,
    },
    SecuritySetRequest {
        instance_id: String,
        settings: S3SecuritySettings,
    },
    SecuritySetResponse {
        instance_id: String,
        settings: S3SecuritySettings,
    },
    /// A new KEK for new objects; the data keys under the old ones are
    /// re-wrapped in the background (no object data is read).
    KekRotateRequest {
        instance_id: String,
    },
    KekRotateResponse {
        instance_id: String,
        kek_id: String,
        retired: Vec<String>,
    },

    // ---- S3-6 audit fixes (STS sessions W5, key backup P9) ----
    /// A new STS key; sessions made with the older ones are refused at once.
    /// Needs `s3.admin` and organization admin.
    StsRotateRequest {
        instance_id: String,
    },
    StsRotateResponse {
        instance_id: String,
        sts_key_id: String,
        retired: Vec<String>,
    },
    /// Ends the STS sessions issued until now: of one parent key, or every
    /// session of the instance (`None`).
    StsRevokeRequest {
        instance_id: String,
        parent_access_key_id: Option<String>,
    },
    StsRevokeResponse {
        instance_id: String,
        parent_access_key_id: Option<String>,
        /// Sessions issued at or before this instant (ms) are refused.
        revoked_before_ms: i64,
    },
    /// Every KEK and STS key of the instance, sealed with the passphrase
    /// (Argon2id, AES-256-GCM; plan decision P9), for a restore on another
    /// node. The bundle never leaves sealed keys in logs or the audit (key
    /// ids only).
    KeyBundleExportRequest {
        instance_id: String,
        passphrase: S3Secret,
    },
    KeyBundleExportResponse {
        instance_id: String,
        /// Armored text (`-----BEGIN TENTAFLOW S3 KEY BUNDLE-----`).
        bundle: String,
        key_ids: Vec<String>,
    },
    /// Restores the keys of a bundle into this instance. Keys already held
    /// are kept; a held key that does not open on this node is replaced; a
    /// bundle key never displaces the current key of a kind (it is stored
    /// retired then).
    KeyBundleImportRequest {
        instance_id: String,
        bundle: String,
        passphrase: S3Secret,
    },
    KeyBundleImportResponse {
        instance_id: String,
        /// The instance the bundle was exported from.
        source_instance_id: String,
        imported: Vec<String>,
        replaced: Vec<String>,
        already_present: Vec<String>,
    },
}

#[cfg(test)]
mod s3_secret_tests {
    use super::*;

    #[test]
    fn a_passphrase_is_redacted_in_debug_output() {
        let req = S3Payload::KeyBundleImportRequest {
            instance_id: "s3-1".into(),
            bundle: "b".into(),
            passphrase: S3Secret::new("correct horse battery staple"),
        };
        let shown = format!("{req:?} {req:#?}");
        assert!(!shown.contains("correct horse"), "{shown}");
        assert!(shown.contains("S3Secret(***)"));
        // Transparent on the wire: the same encoding as a plain string.
        let mut a = Vec::new();
        ciborium::ser::into_writer(&S3Secret::new("x"), &mut a).unwrap();
        let mut b = Vec::new();
        ciborium::ser::into_writer(&"x", &mut b).unwrap();
        assert_eq!(a, b);
    }
}
