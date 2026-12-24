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
//          (`KeyCreateResponse`, `KeyRotateResponse`), exactly once, in the
//          links of `ObjectPresignResponse`, which are as good as a key for
//          the one thing they do, and in the key bundle requests (a
//          passphrase in, a passphrase-sealed bundle out; plan decision
//          P9). A passphrase or secret is wiped from memory when its value
//          is dropped.
// =============================================================================

use serde::{Deserialize, Serialize};

use crate::message_body::ErrorReason;

/// What of the access log is asked for; every empty field is no condition.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3AccessLogFilters {
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    /// Part of the name of a person or a key, or an access key id.
    pub person: Option<String>,
    /// Part of the name of a bucket.
    pub bucket: Option<String>,
    /// Only requests that were refused or failed.
    pub refused: bool,
}

/// One request to a store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3AccessEntry {
    pub time_ms: i64,
    pub request_id: String,
    /// The person or the key by name; `None` for one that is gone and for a
    /// request without a valid key.
    pub who: Option<String>,
    pub access_key: Option<String>,
    /// The name the client gave its session.
    pub session_name: Option<String>,
    /// The address the request came from.
    pub from: Option<String>,
    /// The S3 operation, e.g. `GetObject`; `None` for a request refused
    /// before it was known.
    pub operation: Option<String>,
    pub bucket: Option<String>,
    /// The name of the object, or its mark (`names_hidden`).
    pub object: Option<String>,
    /// The HTTP status and, for a refusal, the S3 code of it.
    pub status: u16,
    pub error_code: Option<String>,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub node: S3NodeRef,
    /// Number of the work the client made the request for; the journal of
    /// queries of "Tabele i zapytania" has the same one.
    #[serde(default)]
    pub trace: Option<String>,
}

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
    /// The address clients use, e.g. `https://s3.hospital.example`, when it
    /// is not this node's name and the port of `bind` (a proxy, a name of
    /// its own). Links and the connection details show it.
    #[serde(default)]
    pub public_url: Option<String>,
    /// `strict` (default) | `relaxed` (plan §5.3).
    pub durability: String,
    /// Days the node keeps the access log (plan §7.8, default 30).
    pub access_log_retention_days: u32,
    /// COMPLIANCE retention, in days, of each day of the access log in the
    /// WORM archive bucket (S3-4, default 365). Absent in older settings.
    #[serde(default = "default_archive_days")]
    pub access_log_archive_days: u32,
    /// `false` = an administrator turned the store off on this node: the
    /// settings and the files stay, and the node serves nothing until it is
    /// turned on again. Absent in older settings.
    #[serde(default = "turned_on")]
    pub enabled: bool,
    /// The PostgreSQL database that keeps the node's index of files; `None`
    /// = a file next to the node's other data.
    #[serde(default)]
    pub index_db: Option<S3IndexDb>,
}

/// A PostgreSQL database reached over the connection of a message journal
/// bridge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3IndexDb {
    pub instance_id: String,
    pub org_id: String,
    pub bridge_id: String,
}

/// A database a node may keep its index of files in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3IndexDbChoice {
    pub db: S3IndexDb,
    /// The bridge's name.
    pub name: String,
    /// `host:port`, database and schema.
    pub address: String,
    pub database: String,
    pub schema: String,
    /// What the administrator of the database runs first; `None` = the node
    /// makes the tables itself.
    pub script: Option<String>,
}

fn default_archive_days() -> u32 {
    365
}

fn turned_on() -> bool {
    true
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
    /// Addresses and networks (`10.20.0.0/16`) it may be used from; empty =
    /// any.
    pub source_ips: Vec<String>,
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
    /// `service` (a technical account, needs `s3.keys` and `s3.admin`).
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
    /// The files everybody sees and their size. `None` = the node that keeps
    /// the bucket did not say, like the other fields filled only there.
    pub objects: Option<u64>,
    pub bytes: Option<u64>,
    /// What counts toward the quota: every version, deleted files and
    /// unfinished uploads included.
    #[serde(default)]
    pub used: Option<S3Usage>,
    /// The kind of data: the id of the template it was made from. `None` for
    /// a bucket made without one, too.
    #[serde(default)]
    pub template: Option<String>,
    /// The part of its settings that does not read (`policy`, `lifecycle`,
    /// ..., or `database` for all of it): nobody is let in before it is
    /// repaired.
    #[serde(default)]
    pub unreadable: Option<String>,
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
    /// The node that holds the bucket's data and serves its requests; every
    /// other host of the instance forwards them to it (S3-8).
    #[serde(default)]
    pub home_node: String,
    /// `off` | `enabled` | `suspended`.
    #[serde(default)]
    pub versioning: String,
    /// Versions can be kept from deletion (retention, legal hold).
    #[serde(default)]
    pub object_lock: bool,
    /// Files refused within the last week because they were not what their
    /// sender said.
    #[serde(default)]
    pub damaged: u64,
}

/// Quota limits; `None` = no limit on that axis. Bytes count every version
/// and the parts of incomplete multipart uploads; objects count versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3QuotaLimits {
    pub bytes: Option<u64>,
    pub objects: Option<u64>,
}

/// What something takes up, counted as [`S3QuotaLimits`] count it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Usage {
    pub bytes: u64,
    pub objects: u64,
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
    /// `dicom`, `omics`, `histopathology`, `descriptions`, `his-fhir`,
    /// `bronze`, `silver`, `gold`, `projects`, `export`.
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
    /// The host that keeps the data, as in `BucketCreateRequest`.
    #[serde(default)]
    pub node_id: Option<String>,
    /// As in `BucketCreateRequest`.
    #[serde(default)]
    pub object_lock: bool,
    #[serde(default)]
    pub default_retention: Option<S3DefaultRetention>,
}

/// A secret in transit: an access key's secret, shown once, or a key bundle
/// passphrase (plan decision P9). Redacted `Debug`, so a logged frame or
/// error never prints it; wiped from memory when dropped (audit S3-6-2
/// N18).
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct S3Secret(pub String);

impl Drop for S3Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl zeroize::ZeroizeOnDrop for S3Secret {}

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
    /// guess; also what an answer without the field means). The console
    /// warns about personal data on anything but `encrypted`.
    #[serde(default = "unknown_encryption")]
    pub volume_encryption: String,
    /// How it was determined (device, method), for the administrator.
    #[serde(default)]
    pub volume_encryption_detail: Option<String>,
    /// The same for the instance's data directory under `TENTAFLOW_HOME` on
    /// this node. It holds the access log (object names, client addresses,
    /// keys, session names) beside the core database, which the volume's
    /// encryption does not cover (audit S3-6-2 N6); the console warns when
    /// either of the two is not `encrypted`.
    #[serde(default = "unknown_encryption")]
    pub data_dir_encryption: String,
    #[serde(default)]
    pub data_dir_encryption_detail: Option<String>,
}

fn unknown_encryption() -> String {
    "unknown".to_string()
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
    /// Sessions issued at or before this instant (ms) are refused: moved
    /// forward (never back) by switching STS on or off and by
    /// `StsRevokeRequest` for all sessions, a few seconds ahead of the
    /// clock. Read only: ignored in `SecuritySetRequest`.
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

/// A bucket whose settings cannot be read on the answering node: it fails
/// closed (no policy applies, public access blocked) until an administrator
/// replaces them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3UnreadableSettings {
    pub bucket: String,
    pub reason: String,
}

/// A host of an instance: a paired node with settings for it (S3-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3HostInfo {
    pub node_id: String,
    /// When it became a host; 0 = before that was recorded.
    pub since_ms: i64,
    /// The answering node itself.
    pub local: bool,
    /// The answering node has a connection to it now (always, for itself).
    pub online: bool,
    /// Free bytes on the volume it keeps buckets on, in the answer to
    /// `HostListRequest`; `None` = it did not say.
    #[serde(default)]
    pub free_bytes: Option<u64>,
    /// Whether the volume it keeps buckets on is encrypted, as
    /// `S3BucketSecurity::volume_encryption` says it (`encrypted`,
    /// `not_encrypted`, `unknown`), in the answer to `HostListRequest`;
    /// `None` = it did not say. A new bucket for patient data is placed by it.
    #[serde(default)]
    pub volume_encryption: Option<String>,
    /// Empty when the answering node knows no name for it.
    #[serde(default)]
    pub name: String,
    /// Turned on by an administrator (`S3NodeSettings::enabled`).
    #[serde(default = "turned_on")]
    pub enabled: bool,
    /// Whether it serves the instance now; `None` = it did not say.
    #[serde(default)]
    pub running: Option<bool>,
    /// Why it does not serve although it is turned on.
    #[serde(default)]
    pub problem: Option<ErrorReason>,
    /// The folder it keeps the files in.
    #[serde(default)]
    pub volume_path: String,
    /// The size of the disk that folder is on; `None` = it did not say.
    #[serde(default)]
    pub total_bytes: Option<u64>,
    /// The buckets it keeps, in the answer to `HostListRequest`: what stops
    /// being available when it is turned off.
    #[serde(default)]
    pub buckets: Vec<String>,
    /// Its index of files; `None` = it did not say.
    #[serde(default)]
    pub index: Option<S3IndexHealth>,
}

/// How a node's index of files is doing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3IndexHealth {
    /// Buckets it is reading: a search may miss files of theirs.
    pub building: u32,
    /// Why it does not take changes over now.
    pub problem: Option<ErrorReason>,
}

/// A key or bucket of the instance recorded for another organization than
/// the instance's (owner decision P20): the S3 API refuses such a key, and
/// a platform administrator cleans them up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3ForeignOrgEntry {
    /// The access key id, or the bucket name.
    pub name: String,
    pub org_id: String,
}

/// A bucket tree or database on the volume that no bucket of the instance
/// owns (owner decision P12): left in place and reported, never deleted
/// automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3VolumeOrphan {
    pub bucket_id: String,
    /// What is there: the bucket database, object data, upload parts.
    pub database: bool,
    pub data: bool,
    pub uploads: bool,
    /// The bucket's name and owner as its database recorded them, when it
    /// reads.
    pub name: Option<String>,
    pub owner: Option<String>,
    pub versions: Option<u64>,
    /// Versions under a legal hold or a retention not yet past: the bucket
    /// cannot be deleted by hand while any is.
    pub locked: Option<u64>,
    pub uploads_open: Option<u64>,
    /// Why the database does not read, when it does not.
    pub error: Option<String>,
    /// A delete of this bucket was started and not finished: kept for an
    /// administrator, never removed automatically (review S3-6-3 B4).
    #[serde(default)]
    pub delete_intent: bool,
    /// Symbolic links in the tree (relative to the volume): such a tree is
    /// neither registered nor removed (audit S3-6-3 N21).
    #[serde(default)]
    pub symlinks: Vec<String>,
    /// Versions whose lock metadata does not read, and rows that name a
    /// path outside the volume: either refuses adoption and removal.
    #[serde(default)]
    pub unreadable_locks: Option<u64>,
    #[serde(default)]
    pub invalid_paths: Option<u64>,
    /// Audit entries the database brought along; delivered marked as
    /// untrusted on adoption or removal (N25).
    #[serde(default)]
    pub audit_pending: Option<u64>,
    /// The bucket policy the database holds (SHA-256 of its text, length)
    /// and its Public Access Block: adoption blocks public access in full
    /// whatever the database says (N30).
    #[serde(default)]
    pub policy_sha256: Option<String>,
    #[serde(default)]
    pub policy_len: Option<u64>,
    #[serde(default)]
    pub public_access_block: Option<String>,
    /// The node another registration of this bucket id names, when there
    /// is one: adoption then has to be confirmed as `<name>@<node>` and is
    /// refused while that node hosts the instance (N24).
    #[serde(default)]
    pub registered_on: Option<String>,
}

/// Keys of a removed instance kept on the answering node (owner decision
/// P13; no key material).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3RemovedInstanceKeys {
    pub instance_id: String,
    pub removed_at_ms: Option<i64>,
    pub keys: Vec<S3InstanceKeyInfo>,
    /// The organization the instance was installed in, as recorded when it
    /// was removed (owner decision P17).
    #[serde(default)]
    pub org_id: Option<String>,
    /// `false` = removed before the organization was recorded reliably:
    /// shown to platform administrators only.
    #[serde(default)]
    pub org_trusted: bool,
    /// An administrator purged the keys on another host: they go here too
    /// after a grace period, unless it is stopped
    /// (`RemovedInstanceKeysPurgeStopRequest`).
    #[serde(default)]
    pub pending_purge: Option<S3PendingPurge>,
}

/// A purge of a removed instance's keys another host asked for (S3-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3PendingPurge {
    pub from_node: String,
    pub requested_at_ms: i64,
    /// When the answering node deletes its copies.
    pub delete_after_ms: i64,
    /// Set once an administrator stopped it: the keys stay here.
    pub stopped_at_ms: Option<i64>,
    pub stopped_by: Option<String>,
}

/// A name and its value: an object tag, a piece of metadata, a header.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Pair {
    pub name: String,
    pub value: String,
}

/// What a file is, told from its content.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3FileKind {
    /// `fastq`, `bam`, `cram`, `vcf`, `bcf`, `dicom`, `png`, ... or
    /// `unrecognised`.
    pub kind: String,
    /// `gzip` | `bgzip`.
    pub packing: Option<String>,
    /// Why it was not recognised: `empty`, `unknown`, `not_what_named`,
    /// `another_kind`, `truncated`, `damaged`, `customer_key`, with the kinds
    /// its content (`looks`) and its name (`named`) speak of.
    pub doubt: Option<ErrorReason>,
}

/// A field the files of a bucket are described with. Its value is the
/// metadata of the same name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Field {
    pub name: String,
    /// `None` = one of the usual fields, which the console has words for.
    pub label: Option<String>,
    /// `text` | `list` | `number` | `date`.
    pub holds: String,
    /// The values of a list.
    pub options: Vec<String>,
}

/// A field of a description and what to put in it; `None` takes it away.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3FieldValue {
    pub name: String,
    pub value: Option<String>,
}

/// One change of the description of a file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3FieldChange {
    pub at_ms: i64,
    /// `user:<id>` or `key:<api key uid>`, and their name.
    pub by: Option<String>,
    pub by_name: Option<String>,
    pub version_id: Option<String>,
    pub name: String,
    /// `None` = there was none, or it was taken away.
    pub old: Option<String>,
    pub new: Option<String>,
}

/// What files are looked for; all of it at once.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct S3FileQuery {
    /// Part of the name with its folders, in any case.
    pub name: Option<String>,
    pub bucket: Option<String>,
    /// As in [`S3FileKind`].
    pub kind: Option<String>,
    /// Saved at this moment or later, and before `to_ms`.
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Values of descriptive fields in any case; one that ends with `*` is
    /// the beginning of a value.
    pub fields: Vec<S3Pair>,
    pub tags: Vec<S3Pair>,
    /// Previous versions too.
    pub versions: bool,
}

/// A file a search found.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3FoundFile {
    pub bucket: String,
    pub key: String,
    /// `None` in a bucket without versions.
    pub version_id: Option<String>,
    pub latest: bool,
    pub size: u64,
    pub modified_at_ms: i64,
    /// `None` = nobody has looked at it yet.
    pub kind: Option<S3FileKind>,
    pub metadata: Vec<S3Pair>,
}

/// What keeps a version from being deleted.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Protection {
    /// `false` = the caller may not read it (or it does not read): the
    /// version may be protected although nothing is set below.
    pub known: bool,
    /// `GOVERNANCE` | `COMPLIANCE`.
    pub mode: Option<String>,
    pub until_ms: Option<i64>,
    pub legal_hold: bool,
}

/// What is known about a deleted file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3DeletedFile {
    /// Who deleted it (`user:<id>` or `key:<api key uid>`); `None` = the
    /// bucket's cleanup rules, or before that was recorded.
    pub by: Option<String>,
    /// That person's or program's name.
    pub by_name: Option<String>,
    /// The version a restore brings back; `None` = nothing is left.
    pub last_version_id: Option<String>,
    /// When the cleanup rules take that version for good; `None` = never.
    pub restorable_until_ms: Option<i64>,
}

/// A file, or one version of it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3ObjectEntry {
    pub key: String,
    /// `null` in a bucket without versions.
    pub version_id: String,
    /// The version everybody sees.
    pub latest: bool,
    /// Of the hidden version for a deleted file.
    pub size: u64,
    /// When it was written; of a deleted file, when it was deleted.
    pub modified_at_ms: i64,
    pub etag: String,
    pub protection: S3Protection,
    /// Set when this is a deletion (a delete marker).
    pub deleted: Option<S3DeletedFile>,
    /// When the cleanup rules take this previous version for good, if
    /// nothing protects it longer.
    pub removed_at_ms: Option<i64>,
    /// Who wrote it; of a deleted file, the hidden version. `None` = written
    /// before this was kept, or by somebody who is gone.
    #[serde(default)]
    pub by_name: Option<String>,
    /// `None` = nobody has looked at it yet, or the caller may not open it.
    #[serde(default)]
    pub kind: Option<S3FileKind>,
}

/// The file somebody means by its name: the version and the contents they
/// saw. A part that is not given is not compared.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3ExpectedFile {
    pub key: String,
    #[serde(default)]
    pub version_id: Option<String>,
    /// With or without its quotes.
    #[serde(default)]
    pub etag: Option<String>,
}

/// One version in full.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3ObjectDetail {
    pub entry: S3ObjectEntry,
    pub content_type: Option<String>,
    pub cache_control: Option<String>,
    pub content_disposition: Option<String>,
    pub content_encoding: Option<String>,
    pub content_language: Option<String>,
    /// `x-amz-meta-*` without the prefix.
    pub metadata: Vec<S3Pair>,
    /// `None` = the caller may not read them.
    pub tags: Option<Vec<S3Pair>>,
    /// `SHA256`, `CRC64NVME`, ... and the sum in hex. Of an upload in parts
    /// it may be the sum of the parts' sums (`checksum_type` `COMPOSITE`).
    pub checksum_algorithm: Option<String>,
    pub checksum_hex: Option<String>,
    pub checksum_type: Option<String>,
    /// SHA-256 of the whole contents, in hex; `None` = not computed.
    #[serde(default)]
    pub sha256: Option<String>,
    /// The fields the files of its bucket are described with; their values
    /// are in `metadata`.
    #[serde(default)]
    pub fields: Vec<S3Field>,
    /// `AES256` (SSE-S3); `None` = not encrypted by the storage.
    pub encryption: Option<String>,
    /// When the cleanup rules delete the current version, and the rule.
    pub expires_at_ms: Option<i64>,
    pub expiry_rule: Option<String>,
    /// Of this very version. The catalogue reads only current ones, so it may
    /// know nothing about a previous one.
    #[serde(default)]
    pub catalogue: Option<S3CatalogueKey>,
    /// `None` = the cleanup rules of the bucket decide.
    #[serde(default)]
    pub keeping: Option<S3FileKeeping>,
}

/// What the data catalogue of the organization knows a file by.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3CatalogueKey {
    pub bucket_id: String,
    pub native_id: String,
    /// This write of the file.
    pub source_version: String,
}

/// A link that does one thing with one file, as the person it was made for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3Link {
    /// Whoever has it can use it, so it is redacted in `Debug` output.
    pub url: S3Secret,
    pub method: String,
    /// Headers the request must carry exactly like this.
    pub headers: Vec<S3Pair>,
    /// The part of an upload it takes.
    pub part_number: Option<u32>,
}

/// What became of one file of a delete request.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3DeleteResult {
    pub key: String,
    /// The deletion, when the file can be brought back.
    pub marker_version_id: Option<String>,
    /// Why it was not deleted.
    pub error: Option<ErrorReason>,
}

/// A version that stays although its deletion was asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3KeptVersion {
    pub version_id: String,
    pub reason: ErrorReason,
}

/// What somebody may do in a bucket, and why (or why not).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3Right {
    /// `read`, `write`, `delete`, `purge` (deleting for good), `protect`
    /// (setting a retention or a legal hold), `settings`, `bypass_governance`
    /// (deleting before the end of a GOVERNANCE retention),
    /// `delete_compliance`, `remove_legal_hold`.
    pub action: String,
    /// In the whole bucket.
    pub allowed: bool,
    /// What decided about the whole bucket: `owner`, `org_admin`, `acl` and
    /// `acl_deny` (`via` `own` | `group`, `group`), `policy`, `policy_deny`,
    /// `policy_no_lock`, `role` (`permission`), `key_scope`, `no_grant`,
    /// `person_only`, `not_administrator`, `compliance_never`.
    pub reason: ErrorReason,
    /// Where it is allowed although around it it is not: folders, ending with
    /// `/` as a rule, names of files, or patterns with `*` and `?`.
    pub folders: Vec<String>,
    /// Where it is not allowed although around it it is.
    pub except: Vec<String>,
}

/// A bucket somebody may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3SharedBucket {
    pub name: String,
    /// `user:<id>` or `key:<api key uid>`.
    pub owner: String,
    pub owner_name: Option<String>,
    /// The caller owns it.
    pub mine: bool,
    pub home_node: String,
    /// `off` | `enabled` | `suspended`.
    pub versioning: String,
    pub object_lock: bool,
    pub read: S3Right,
    pub write: S3Right,
    /// As in [`S3BucketInfo`].
    #[serde(default)]
    pub template: Option<String>,
    /// Only for a caller who administers the bucket.
    #[serde(default)]
    pub admin: Option<S3SharedBucketAdmin>,
}

/// What a bucket's administrators see of it in the list, and its readers do
/// not.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3SharedBucketAdmin {
    /// No limit on an axis = none of the bucket's own.
    pub quota: S3QuotaLimits,
    /// `None` = it cannot be told now.
    pub used: Option<S3Usage>,
    pub project_id: Option<String>,
}

/// A node of the instance.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3NodeRef {
    pub node_id: String,
    /// Empty when this node knows no name for it.
    pub name: String,
}

/// What a key may do in one bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3KeyBucketRights {
    pub bucket: String,
    pub read: S3Right,
    pub write: S3Right,
}

/// The buckets a key reaches; the rest of them it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3KeyRights {
    pub access_key_id: String,
    pub buckets: Vec<S3KeyBucketRights>,
    /// When it was last used, as far as the nodes that answered know. Each
    /// node knows only of the requests it served itself.
    #[serde(default)]
    pub last_used_at_ms: Option<i64>,
}

/// Where clients connect to one host of the instance.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Address {
    pub node_id: String,
    pub name: String,
    pub url: String,
    pub region: String,
    /// The host answers: this node serves the instance, or is connected to
    /// the one that does.
    pub running: bool,
}

/// The retention a new file gets when its upload names none: exactly one of
/// `days` and `years`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3DefaultRetention {
    /// `GOVERNANCE` | `COMPLIANCE`.
    pub mode: String,
    pub days: Option<u32>,
    pub years: Option<u32>,
}

/// One rule of the automatic cleanup (a lifecycle rule of the S3 API). It
/// names the files it is about (`prefix`, `tags`, sizes; nothing = all) and
/// at least one thing it removes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3CleanupRule {
    /// Its name, unique in the bucket.
    pub id: String,
    pub enabled: bool,
    pub prefix: String,
    /// Files with all of these tags.
    #[serde(default)]
    pub tags: Vec<S3Pair>,
    /// Files larger than this many bytes.
    #[serde(default)]
    pub larger_than: Option<u64>,
    /// Files smaller than this many bytes.
    #[serde(default)]
    pub smaller_than: Option<u64>,
    /// Files this many days after they were written. With versions on the
    /// file is marked as deleted and its version stays.
    #[serde(default)]
    pub expire_days: Option<u32>,
    /// Files from this day on (midnight UTC); set through the S3 API.
    #[serde(default)]
    pub expire_date_ms: Option<i64>,
    /// Marks of deleted files with no version left.
    #[serde(default)]
    pub expire_delete_markers: bool,
    /// Previous versions this many days after they were replaced or deleted.
    #[serde(default)]
    pub noncurrent_days: Option<u32>,
    /// Keeps this many newest previous versions whatever their age.
    #[serde(default)]
    pub noncurrent_keep: Option<u32>,
    /// Uploads not finished this many days after they began.
    #[serde(default)]
    pub abort_uploads_days: Option<u32>,
}

/// Web pages that may use the bucket from a browser (a CORS rule). It gives
/// nobody access by itself.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3CorsRule {
    #[serde(default)]
    pub id: Option<String>,
    /// `https://host[:port]`, at most one `*` in each.
    pub origins: Vec<String>,
    /// `GET`, `PUT`, `POST`, `DELETE`, `HEAD`.
    pub methods: Vec<String>,
    #[serde(default)]
    pub allowed_headers: Vec<String>,
    #[serde(default)]
    pub expose_headers: Vec<String>,
    #[serde(default)]
    pub max_age_secs: Option<i32>,
}

/// The settings of a bucket that are saved one by one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3BucketConfig {
    /// `off` | `enabled` | `suspended`.
    pub versioning: String,
    /// Versions can be kept from deletion. Never off again once on.
    pub object_lock: bool,
    pub default_retention: Option<S3DefaultRetention>,
    /// Marked as an archive without personal data: COMPLIANCE is allowed.
    pub compliance_archive: bool,
    pub cleanup: Vec<S3CleanupRule>,
    pub cors: Vec<S3CorsRule>,
    pub tags: Vec<S3Pair>,
    /// The tags TentaFlow keeps itself (`tentaflow:`); not for changing.
    pub system_tags: Vec<S3Pair>,
    /// The state of each part as it was read, for the request that changes
    /// it.
    #[serde(default)]
    pub cleanup_revision: String,
    #[serde(default)]
    pub cors_revision: String,
    #[serde(default)]
    pub tags_revision: String,
    /// What the files are described with.
    #[serde(default)]
    pub fields: Vec<S3Field>,
    #[serde(default)]
    pub fields_revision: String,
    #[serde(default)]
    pub transfer: S3TransferRules,
    #[serde(default)]
    pub transfer_revision: String,
    #[serde(default)]
    pub naming: S3NameRules,
    #[serde(default)]
    pub naming_revision: String,
    /// How long the files stay; `None` = as the cleanup rules say.
    #[serde(default)]
    pub keeping: Option<S3Keeping>,
    #[serde(default)]
    pub keeping_revision: String,
}

/// How long the current files of a bucket stay in it and what comes then. A
/// file may have a time of its own (`keep-days` in its metadata: `30`, `60`,
/// `90` or `forever`), which goes before those here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct S3Keeping {
    /// 30, 60 or 90; 0 = forever.
    pub days: u32,
    pub kinds: Vec<S3KindTerm>,
    /// The bucket the files go to; `None` = they are deleted.
    pub archive: Option<String>,
    /// No file goes sooner, whatever its age. Of a setting that is saved
    /// already; not read in a request.
    pub starts_ms: i64,
}

/// Another time for one kind of files.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3KindTerm {
    pub kind: String,
    pub days: u32,
}

/// So many current files of a bucket are alike in what their time depends on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3FilesAlike {
    /// `None` = not recognised yet; `unrecognised` = it was no known kind.
    pub kind: Option<String>,
    /// Their own time.
    pub days: Option<u32>,
    /// They are kept from deletion now.
    pub locked: bool,
    /// Encrypted with the key of whoever sent them: no archive can take them.
    pub sealed: bool,
    pub files: u64,
    pub bytes: u64,
    pub oldest_ms: i64,
}

/// How the files of a bucket went whose time was over, the last time any were.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3KeepingProgress {
    pub ran_ms: i64,
    /// None goes before: the server was off for long, or its clock was set.
    pub rests_until_ms: Option<i64>,
    /// Why none of them goes.
    pub problem: Option<ErrorReason>,
    /// Files that went since it was set, and of those whose time is over the
    /// ones that go next and the ones that stay for a reason of their own.
    pub gone: u64,
    pub waiting: u64,
    pub staying: u64,
    /// The first of the last.
    pub stay: Vec<S3FileStays>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3FileStays {
    pub key: String,
    pub why: ErrorReason,
}

/// How long one file stays.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3FileKeeping {
    /// The time of its own, when it has one, the one it would have without
    /// it, and the one that holds; 0 = forever.
    pub own_days: Option<u32>,
    pub usual_days: u32,
    pub days: u32,
    /// When it goes; `None` = never.
    pub due_ms: Option<i64>,
    /// It does not go sooner by any other time it is given now.
    pub starts_ms: i64,
    /// To the archive; otherwise it is deleted.
    pub archive: bool,
    pub locked: bool,
    /// Why it is still there although it was tried.
    pub problem: Option<ErrorReason>,
}

/// How the files of a bucket are named: folders one after another, the
/// file's own name at the end. A file named differently is refused; what is
/// in the bucket already stays.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct S3NameRules {
    pub enabled: bool,
    pub parts: Vec<S3NamePart>,
}

/// One folder of a name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3NamePart {
    /// "Project", "Kind of examination".
    pub label: String,
    /// What it may be; empty = anything.
    pub values: Vec<String>,
}

/// What was held at the end of a day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3HeldDay {
    /// Noon UTC, so that it is the same day wherever it is read.
    pub at_ms: i64,
    pub bytes: u64,
}

/// What is to come if it goes on like lately. The days are noon UTC.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct S3Outlook {
    /// `early` (too few days are known), `unsteady` (it shrinks or leaps, so
    /// no day is named), `open` (nothing limits it), `full`, `far` (the room
    /// is enough for longer than anybody can tell) or `ends`.
    pub state: String,
    /// `early`: the first day it can be told.
    pub from_ms: Option<i64>,
    /// `ends`: around `likely_ms`, between the other two.
    pub first_ms: Option<i64>,
    pub likely_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// So many bytes come in a week; `None` = they do not come steadily.
    pub weekly: Option<u64>,
}

/// Something of a bucket that could go when room is short.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Spare {
    pub bucket: String,
    /// `versions` (earlier versions and deleted files), `old` (files nobody
    /// has written for a year) or `uploads` (unfinished for a day).
    pub what: String,
    pub bytes: u64,
}

/// What a bucket asks of those who send files to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct S3TransferRules {
    /// A file without a checksum of its sender is refused, every comparison
    /// is written down, and a source file is kept once.
    pub checksum_required: bool,
    /// A file is refused when the bucket has one of the same content.
    pub refuse_same_content: bool,
}

/// A file somebody sent to a bucket, and what came of it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3Transfer {
    pub id: i64,
    pub at_ms: i64,
    /// Under what name it was sent.
    pub key: String,
    pub size: Option<u64>,
    /// `match`: stored; refused: `mismatch`, `missing` (no checksum came
    /// with it) or `repeated` (the bucket has it already).
    pub outcome: String,
    /// What was compared, in the sender's words and, for a mismatch, as the
    /// data had it.
    pub algorithm: Option<String>,
    pub claimed: Option<String>,
    pub computed: Option<String>,
    /// What the file is called where it comes from.
    pub source_id: Option<String>,
    /// `user:<id>` or `key:<api key uid>`, and their name.
    pub by: Option<String>,
    pub by_name: Option<String>,
    /// The part of a file sent in parts that was refused.
    pub part: Option<u32>,
    /// The version stored, or the one that is there already.
    pub version_id: Option<String>,
    /// Under what name the file is there already.
    pub stored_as: Option<String>,
}

/// A file that is put together of its parts and compared right now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3TransferChecking {
    pub key: String,
    pub size: u64,
}

/// Somebody who has, or may be given, access to a bucket.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3SubjectName {
    /// `user` | `group` | `key`, as in [`S3AclGrant`].
    pub subject_type: String,
    pub subject_id: String,
    /// Empty for one that is gone.
    pub name: String,
    /// The login of a person; empty for others.
    #[serde(default)]
    pub login: String,
    /// How many people of the organization are in the group.
    pub members: Option<u64>,
    /// The principal to write in a policy; empty for one that is gone.
    #[serde(default)]
    pub arn: String,
    /// The principals by which the bucket's policy names them now. Not
    /// always `arn`: a policy keeps the login or group name it was written
    /// with, and goes on meaning the same person.
    #[serde(default)]
    pub in_policy: Vec<String>,
}

/// Who may use a bucket: its access list and its policy, as one thing that
/// is read and saved together.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct S3BucketAccess {
    /// Names this state of both. A save gives it back, and is refused when
    /// somebody changed either in the meantime.
    pub revision: String,
    /// `user:<id>` or `key:<api key uid>`; may do everything.
    pub owner: String,
    pub owner_name: Option<String>,
    pub grants: Vec<S3AclGrant>,
    /// Everybody the list or the policy names.
    pub names: Vec<S3SubjectName>,
    /// JSON, for rights in a folder and conditions.
    pub policy: Option<String>,
    pub policy_is_public: bool,
}

/// The rights a new service key gets in one bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3KeyGrant {
    pub bucket: String,
    /// Any of `read`, `write`, `admin`.
    pub actions: Vec<String>,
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
        /// Buckets whose settings do not read (they fail closed).
        #[serde(default)]
        unreadable_settings: Vec<S3UnreadableSettings>,
        /// Bucket trees on the volume no bucket owns (`VolumeOrphansRequest`
        /// lists them); `None` when the instance does not run here.
        #[serde(default)]
        volume_orphans: Option<u64>,
        /// The hosts of the instance as the answering node knows them.
        #[serde(default)]
        hosts: Vec<S3HostInfo>,
        /// Entries on the volume that are no bucket tree (a stray file),
        /// relative to the volume: reported, never removed (review D5).
        #[serde(default)]
        volume_foreign: Vec<String>,
        /// Keys of another organization than the instance's, which the S3
        /// API refuses (owner decision P20); for a platform administrator
        /// only, empty for anyone else.
        #[serde(default)]
        foreign_org_keys: Vec<S3ForeignOrgEntry>,
        /// Buckets of another organization than the instance's (P20); for a
        /// platform administrator only, empty for anyone else.
        #[serde(default)]
        foreign_org_buckets: Vec<S3ForeignOrgEntry>,
    },
    NodeSettingsSetRequest {
        instance_id: String,
        settings: S3NodeSettings,
    },
    NodeSettingsSetResponse {
        instance_id: String,
        running: bool,
        error: Option<String>,
        /// `error` for a person: why the store does not run yet.
        #[serde(default)]
        problem: Option<ErrorReason>,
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
    /// The requests the caller's organization made to its stores, on every
    /// node that keeps them, newest first.
    AccessLogRequest {
        filters: S3AccessLogFilters,
        /// `next` of the page before.
        before: Option<String>,
        limit: u32,
    },
    AccessLogResponse {
        records: Vec<S3AccessEntry>,
        /// `None` = there is nothing older.
        next: Option<String>,
        /// The caller sees a mark in place of the name of an object, always
        /// the same one for the same object.
        names_hidden: bool,
        /// Nodes that did not answer: what they served is missing here.
        away: Vec<S3NodeRef>,
    },

    // ---- buckets ----
    BucketListRequest {
        instance_id: String,
    },
    BucketListResponse {
        instance_id: String,
        buckets: Vec<S3BucketInfo>,
        /// Nodes that did not answer: their buckets are listed as this node
        /// knows them, without what only they know.
        #[serde(default)]
        away: Vec<S3NodeRef>,
    },
    BucketCreateRequest {
        instance_id: String,
        name: String,
        /// Owner: a service key's identity; `None` = the caller.
        owner_access_key_id: Option<String>,
        /// The host that keeps the bucket's data (S3-8); `None` = the host
        /// with the most free space. Refused, naming the node, when that
        /// node is not a host or cannot be reached.
        #[serde(default)]
        node_id: Option<String>,
        /// Keeps previous versions.
        #[serde(default)]
        versioning: bool,
        /// Versions can be kept from deletion; turns versions on.
        #[serde(default)]
        object_lock: bool,
        /// Needs `object_lock`. COMPLIANCE is refused: a new bucket is not
        /// marked as an archive yet.
        #[serde(default)]
        default_retention: Option<S3DefaultRetention>,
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
    /// `grants`: the rights of a service key, saved together with it: all of
    /// them and the key, or nothing. Other keys have their person's rights.
    KeyCreateRequest {
        instance_id: String,
        spec: S3KeySpec,
        #[serde(default)]
        grants: Vec<S3KeyGrant>,
    },
    KeyCreateResponse {
        instance_id: String,
        key: S3KeyInfo,
        /// Shown once; never stored or sent again in clear.
        secret: S3Secret,
    },
    /// New key for the same identity; the old one stays valid for
    /// `overlap_secs` and then stops working. `revoke_sessions` also ends
    /// the STS sessions made with the key (after a leak; the console of
    /// S3-7 sets it by default).
    KeyRotateRequest {
        instance_id: String,
        access_key_id: String,
        overlap_secs: u32,
        #[serde(default)]
        revoke_sessions: bool,
        /// The end of the new key: `None` = that of the old one, `Some(0)` =
        /// none. A project key never outlives its person's part in the
        /// project: a later end is refused, no end means that one.
        #[serde(default)]
        new_expires_at_ms: Option<i64>,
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
        /// `None` keeps the limits the bucket has.
        #[serde(default)]
        limits: Option<S3QuotaLimits>,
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
        /// The repair of a policy that does not read: refused with
        /// `policy_readable`, and nothing changed, when it does.
        #[serde(default)]
        only_if_unreadable: bool,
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
    /// Ends the STS sessions issued until now: of one parent key (its owner
    /// or `s3.admin`), or every session of the instance (`None`, `s3.admin`
    /// and organization admin).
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
    /// Every KEK of the instance, sealed with the passphrase (Argon2id,
    /// AES-256-GCM; plan decision P9), for a restore on another node. No
    /// STS key: whoever holds one can forge sessions, and a restore makes a
    /// new one (owner decision P15). Key ids only in logs and the audit.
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
    /// Restores the KEKs of a bundle into this instance and makes a new STS
    /// key, so every session issued before ends (owner decision P15). Keys
    /// already held are kept; a held key that does not open on this node is
    /// replaced; a bundle key never displaces the current KEK (it is stored
    /// retired then). STS keys in an older bundle are ignored and named in
    /// the answer.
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
        /// STS keys found in the bundle (an older export) and not imported.
        #[serde(default)]
        ignored_sts: Vec<String>,
        /// The STS key the import made current.
        #[serde(default)]
        sts_key_id: String,
    },

    // ---- S3-6 second audit (owner decisions P12-P14) ----
    /// Bucket trees and databases on the answering node's volume that no
    /// bucket of the instance owns (`s3.admin`).
    VolumeOrphansRequest {
        instance_id: String,
    },
    VolumeOrphansResponse {
        instance_id: String,
        orphans: Vec<S3VolumeOrphan>,
        /// Entries that are no bucket tree, relative to the volume.
        #[serde(default)]
        foreign: Vec<String>,
    },
    /// Registers an orphan again under its own bucket id, so its objects
    /// still decrypt and its legal holds, retention and versions stay.
    /// `name`: `None` = the name its database recorded. `s3.admin` and
    /// organization admin. Public access to the bucket is blocked in full
    /// and a policy its database holds is removed, its text kept in the
    /// audit log; an administrator sets them again after review.
    VolumeOrphanAdoptRequest {
        instance_id: String,
        bucket_id: String,
        name: Option<String>,
        /// Owner: a service key's identity; `None` = the owner of the
        /// bucket's registration, else the caller. Never the owner the
        /// bucket's database recorded.
        owner_access_key_id: Option<String>,
        /// The bucket name typed again; `<name>@<node>` when another node
        /// registered the bucket (`S3VolumeOrphan::registered_on`), which
        /// moves the registration here. Refused while that node hosts the
        /// instance.
        #[serde(default)]
        confirm: String,
    },
    VolumeOrphanAdoptResponse {
        instance_id: String,
        bucket: S3BucketInfo,
        /// The node the registration moved from, when it moved.
        #[serde(default)]
        previous_home_node: Option<String>,
    },
    /// Deletes an orphan by hand. `confirm` must repeat the bucket id;
    /// refused while any version in it is under a legal hold or a retention
    /// not yet past, or when its database does not read. `s3.admin` and
    /// organization admin.
    VolumeOrphanPurgeRequest {
        instance_id: String,
        bucket_id: String,
        confirm: String,
    },
    VolumeOrphanPurgeResponse {
        instance_id: String,
        bucket_id: String,
    },
    /// Takes over a volume whose identity file names another instance (a
    /// restore onto a new instance, owner decision P14). `confirm` must
    /// repeat the instance id the file names. The instance then starts on
    /// it. `s3.admin` and organization admin.
    VolumeClaimRequest {
        instance_id: String,
        confirm: String,
    },
    VolumeClaimResponse {
        instance_id: String,
        previous_instance_id: String,
        running: bool,
        error: Option<String>,
    },
    /// Keys of removed instances of the caller's organization kept on the
    /// answering node (owner decision P13). Organization admin.
    RemovedInstanceKeysListRequest {},
    RemovedInstanceKeysListResponse {
        instances: Vec<S3RemovedInstanceKeys>,
    },
    /// The KEKs of a removed instance sealed with the passphrase, as
    /// `KeyBundleExportRequest` does for an installed one.
    RemovedInstanceKeysExportRequest {
        instance_id: String,
        passphrase: S3Secret,
    },
    RemovedInstanceKeysExportResponse {
        instance_id: String,
        bundle: String,
        key_ids: Vec<String>,
    },
    /// Deletes the keys of a removed instance from the answering node.
    /// `confirm` must repeat the instance id. Data on a volume that only
    /// these keys decrypt becomes unreadable for good.
    RemovedInstanceKeysPurgeRequest {
        instance_id: String,
        confirm: String,
    },
    RemovedInstanceKeysPurgeResponse {
        instance_id: String,
        purged: u64,
        /// The node whose copies were deleted. The other hosts are told and
        /// delete theirs after a grace period (audits S3-6-3 N29, S3-6-4
        /// N36).
        #[serde(default)]
        node_id: String,
    },

    // ---- S3-8 cluster ----
    /// The hosts of the instance (`s3.admin`).
    HostListRequest {
        instance_id: String,
    },
    HostListResponse {
        instance_id: String,
        hosts: Vec<S3HostInfo>,
        /// The nodes the store can be turned on for the first time: this one
        /// and the paired ones it is connected to, without the hosts.
        #[serde(default)]
        candidates: Vec<S3NodeRef>,
        /// Whether the caller may turn the store on and off on them, which
        /// takes an organization admin too.
        #[serde(default)]
        manage: bool,
    },
    /// Keeps the keys of a removed instance on the answering node although
    /// another host purged its own (`S3RemovedInstanceKeys::pending_purge`).
    /// Same rights as the purge.
    RemovedInstanceKeysPurgeStopRequest {
        instance_id: String,
    },
    RemovedInstanceKeysPurgeStopResponse {
        instance_id: String,
    },
    /// Removes a host that is gone for good: its settings for the instance are
    /// deleted everywhere, its buckets stay registered. Needs `s3.admin` and
    /// organization admin; `confirm` must repeat the node id. Refused while
    /// the node is connected.
    HostRemoveRequest {
        instance_id: String,
        node_id: String,
        confirm: String,
    },
    HostRemoveResponse {
        instance_id: String,
        node_id: String,
        /// Buckets that stay registered on the removed node, unreachable
        /// until its volume is brought to another host.
        buckets: Vec<String>,
    },

    // ---- files (S3-7) ----
    // A request on a file is the S3 request of the person who makes it,
    // served by the node that keeps the bucket: the same policies, locks,
    // quotas, events and access log.
    /// One page of a folder. `view`: `current` (what is there), `latest`
    /// (deleted files too). `prefix` ends with `/` for a folder; more text
    /// after it finds the names that begin with it.
    ObjectListRequest {
        instance_id: String,
        bucket: String,
        prefix: String,
        view: String,
        cursor: Option<String>,
        /// 1-1000.
        limit: u32,
    },
    ObjectListResponse {
        instance_id: String,
        bucket: String,
        /// Full prefixes, each ending with `/`.
        folders: Vec<String>,
        objects: Vec<S3ObjectEntry>,
        next_cursor: Option<String>,
    },
    /// The versions of one file, newest first, deletions included.
    ObjectVersionListRequest {
        instance_id: String,
        bucket: String,
        key: String,
        cursor: Option<String>,
        /// 1-1000.
        limit: u32,
    },
    ObjectVersionListResponse {
        instance_id: String,
        bucket: String,
        key: String,
        versions: Vec<S3ObjectEntry>,
        next_cursor: Option<String>,
    },
    /// One version, or the current one.
    ObjectHeadRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: Option<String>,
        /// Instead of `version_id`: the version the data catalogue knows by
        /// this (`S3CatalogueKey::source_version`). Refused once it is gone;
        /// no other version is ever shown for it.
        #[serde(default)]
        source_version: Option<String>,
    },
    ObjectHeadResponse {
        instance_id: String,
        bucket: String,
        object: S3ObjectDetail,
    },
    /// Which versions of a file the caller may open now, asked by the page of
    /// the data catalogue. It knows the bucket by its id and each version by
    /// `S3CatalogueKey::source_version`; at most 100 of them.
    ObjectOpenableRequest {
        bucket_id: String,
        key: String,
        source_versions: Vec<String>,
    },
    /// Those that open, with the place to open them in. Why another one does
    /// not (no right to it, no such version or bucket, a node that is away)
    /// is not told, and without any the place is empty.
    ObjectOpenableResponse {
        instance_id: String,
        bucket: String,
        source_versions: Vec<String>,
    },
    /// Links the browser (or whoever gets one) uses without signing in.
    /// `operation`: `download`, `upload`, `upload_start`, `upload_part` (one
    /// link per number in `part_numbers`), `upload_complete`,
    /// `upload_abort`. A link ends with the rights of the person who made
    /// it: they are checked when it is used.
    ObjectPresignRequest {
        instance_id: String,
        bucket: String,
        key: String,
        operation: String,
        /// `download`: an older version.
        version_id: Option<String>,
        upload_id: Option<String>,
        part_numbers: Vec<u32>,
        /// `upload`, `upload_start`: the type of the file.
        content_type: Option<String>,
        /// `download`: save under this name instead of showing the file.
        download_name: Option<String>,
        /// At most 7 days (604800).
        ttl_secs: u32,
        /// Origin of the console page that will use the link from its own
        /// script; `None` for a link a person gives to somebody. A link
        /// without it, or valid for more than an hour, is in the audit log.
        origin: Option<String>,
        /// `upload`, `upload_complete`: the link writes the file only while
        /// there is none of this name. The store answers 412 otherwise.
        #[serde(default)]
        only_new: bool,
        /// `upload`, `upload_complete`: the link replaces only the file with
        /// this ETag (412, or 404 when there is none any more).
        #[serde(default)]
        expected_etag: Option<String>,
    },
    ObjectPresignResponse {
        instance_id: String,
        bucket: String,
        key: String,
        links: Vec<S3Link>,
        expires_at_ms: i64,
    },
    /// Deletes up to 1000 files. In a bucket that keeps versions each can be
    /// brought back; in any other the deletion is for good and needs
    /// `permanent`.
    ObjectDeleteRequest {
        instance_id: String,
        bucket: String,
        keys: Vec<String>,
        permanent: bool,
        /// The files the person saw, for any of the keys. One whose current
        /// file is another by now stays: `object_changed`.
        #[serde(default)]
        expected: Vec<S3ExpectedFile>,
    },
    ObjectDeleteResponse {
        instance_id: String,
        bucket: String,
        results: Vec<S3DeleteResult>,
    },
    /// Brings back a deleted file (`version_id` `None`), or makes an older
    /// version the current one as a copy.
    ObjectRestoreRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: Option<String>,
    },
    ObjectRestoreResponse {
        instance_id: String,
        bucket: String,
        key: String,
        /// The current version now; `None` while `done` is `false`.
        version_id: Option<String>,
        /// `false` = a large file is still being copied; it goes on without
        /// the console.
        done: bool,
    },
    /// Deletes versions of one file for good: those named, or all of them
    /// when none is. `confirm` must repeat the file name (the part of the key
    /// after the last `/`); a `dry_run` needs none and only counts.
    /// `bypass_governance`: also versions under a GOVERNANCE retention, for
    /// whoever may bypass it. `plan` is the one a `dry_run` answered with:
    /// refused with `plan_changed`, and nothing removed, when the versions it
    /// counted are not the ones there any more.
    ObjectPurgeRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_ids: Vec<String>,
        bypass_governance: bool,
        dry_run: bool,
        confirm: String,
        #[serde(default)]
        plan: Option<String>,
    },
    ObjectPurgeResponse {
        instance_id: String,
        bucket: String,
        key: String,
        /// Versions with contents removed (or that would be).
        removed: u64,
        /// Deletions (delete markers) removed. The one that hides the file
        /// stays, and is not counted, while a version of it stays.
        #[serde(default)]
        markers: u64,
        bytes: u64,
        /// What was to be removed and stays, at most 1000 of them by name.
        kept: Vec<S3KeptVersion>,
        kept_total: u64,
        dry_run: bool,
        /// `false` = there is much to remove; it goes on without the console
        /// and the numbers are those of this moment.
        done: bool,
        /// Of a `dry_run`: the versions it counted, for the confirmation.
        #[serde(default)]
        plan: Option<String>,
        /// What to ask about by `ObjectPurgeStatusRequest` while `done` is
        /// `false`.
        #[serde(default)]
        work: Option<String>,
    },
    /// How a purge that goes on without the console is getting on; answered
    /// with `ObjectPurgeResponse`, for an hour after its end. `work_unknown`
    /// = the node does not know of it (any more): look at the file itself.
    ObjectPurgeStatusRequest {
        instance_id: String,
        bucket: String,
        key: String,
        work: String,
    },
    /// Sets how long a version is kept; `mode` and `until_ms` `None` lifts the
    /// retention. Shortening, lifting or changing the mode of one in force
    /// needs the right to bypass it and `confirm` with the file name.
    ObjectRetentionSetRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: Option<String>,
        /// `GOVERNANCE` | `COMPLIANCE`.
        mode: Option<String>,
        until_ms: Option<i64>,
        confirm: Option<String>,
    },
    ObjectRetentionSetResponse {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: String,
        protection: S3Protection,
    },
    /// Places a legal hold, or removes it with `confirm` repeating the file
    /// name.
    ObjectLegalHoldSetRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: Option<String>,
        on: bool,
        confirm: Option<String>,
    },
    ObjectLegalHoldSetResponse {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: String,
        protection: S3Protection,
    },
    /// Replaces the tags of a version (at most 10).
    ObjectTagsSetRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: Option<String>,
        tags: Vec<S3Pair>,
        /// Refused with `object_changed` when the version meant has another
        /// ETag.
        #[serde(default)]
        expected_etag: Option<String>,
    },
    ObjectTagsSetResponse {
        instance_id: String,
        bucket: String,
        key: String,
        tags: Vec<S3Pair>,
    },

    // ---- rights and connection (S3-7) ----
    /// What somebody may do in a bucket: `subject_type` `me`, or `user` /
    /// `key` with `subject_id`. Anybody may ask about themselves and their
    /// own keys, the bucket's administrators about everybody.
    BucketRightsRequest {
        instance_id: String,
        bucket: String,
        subject_type: String,
        subject_id: String,
    },
    BucketRightsResponse {
        instance_id: String,
        bucket: String,
        subject_name: String,
        /// `false` = the account or the key does not work now; the rights are
        /// those it has when it does.
        usable: bool,
        rights: Vec<S3Right>,
        /// How the files are named, for who may send some; `None` = in any way.
        #[serde(default)]
        naming: Option<S3NameRules>,
    },
    /// The buckets the caller may use: their own and those shared with them
    /// by the access list, a group or a policy. With `person` those of
    /// somebody else, for whoever reads the rights of people.
    SharedBucketListRequest {
        instance_id: String,
        #[serde(default)]
        person: Option<String>,
    },
    SharedBucketListResponse {
        instance_id: String,
        buckets: Vec<S3SharedBucket>,
        /// Nodes that keep buckets the caller knows of and did not answer.
        away: Vec<S3NodeRef>,
        /// Some other node did not answer: there may be more buckets.
        incomplete: bool,
    },
    /// What keys may do in every bucket. The caller's own keys; with
    /// `s3.admin` any of the organization. At most 100.
    KeyRightsRequest {
        instance_id: String,
        access_key_ids: Vec<String>,
    },
    KeyRightsResponse {
        instance_id: String,
        keys: Vec<S3KeyRights>,
        away: Vec<S3NodeRef>,
        incomplete: bool,
    },
    /// How to connect; nothing only an administrator may see.
    InstanceOverviewRequest {
        instance_id: String,
    },
    InstanceOverviewResponse {
        instance_id: String,
        addresses: Vec<S3Address>,
        /// Buckets are addressed as `<url>/<bucket>`.
        path_style: bool,
        /// The caller runs the store: only then is there a list of nodes to
        /// ask for.
        administers: bool,
    },
    /// The certificate of a host's S3 port; `node_id` `None` = this node.
    CertificateGetRequest {
        instance_id: String,
        node_id: Option<String>,
    },
    CertificateGetResponse {
        instance_id: String,
        node_id: String,
        /// The chain, without the private key.
        pem: String,
        /// SHA-256 of the certificate, in hex.
        sha256: String,
        not_after_ms: i64,
        /// No authority stands behind it: clients must be told to trust it.
        self_signed: bool,
    },

    // ---- bucket settings (S3-7) ----
    // Each part is saved by itself; every answer carries all of them.
    BucketConfigGetRequest {
        instance_id: String,
        bucket: String,
    },
    BucketConfigGetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// Keeps previous versions from now on, or stops keeping new ones (those
    /// there are stay).
    BucketVersioningSetRequest {
        instance_id: String,
        bucket: String,
        enabled: bool,
    },
    BucketVersioningSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// The lock that keeps versions from deletion, and the retention new
    /// files get. The lock needs versions on and is never off again. A
    /// COMPLIANCE retention is for an archive without personal data only and
    /// needs `confirm`, the name of the bucket.
    BucketLockSetRequest {
        instance_id: String,
        bucket: String,
        object_lock: bool,
        default_retention: Option<S3DefaultRetention>,
        confirm: Option<String>,
    },
    BucketLockSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// All the rules of the automatic cleanup; none = nothing is removed.
    BucketCleanupSetRequest {
        instance_id: String,
        bucket: String,
        rules: Vec<S3CleanupRule>,
        /// `cleanup_revision` of the configuration the person changes:
        /// refused with `cleanup_changed` when it is another one now.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketCleanupSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    BucketCorsSetRequest {
        instance_id: String,
        bucket: String,
        rules: Vec<S3CorsRule>,
        /// `cors_revision`, as in the cleanup: `cors_changed`.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketCorsSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// The user's tags of the bucket; TentaFlow's own stay.
    BucketTagsSetRequest {
        instance_id: String,
        bucket: String,
        tags: Vec<S3Pair>,
        /// `tags_revision`, as in the cleanup: `tags_changed`.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketTagsSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    BucketAccessGetRequest {
        instance_id: String,
        bucket: String,
    },
    BucketAccessGetResponse {
        instance_id: String,
        bucket: String,
        access: S3BucketAccess,
    },
    /// Saves the access list and the policy as a whole. Refused with
    /// `access_changed`, and nothing saved, when `revision` is not the
    /// current one. A changed policy needs `s3.admin`.
    BucketAccessSetRequest {
        instance_id: String,
        bucket: String,
        revision: String,
        grants: Vec<S3AclGrant>,
        policy: Option<String>,
    },
    BucketAccessSetResponse {
        instance_id: String,
        bucket: String,
        access: S3BucketAccess,
    },
    /// People and groups of the caller's organization whose name or login
    /// contains `text` (at least 2 characters), for whoever may change who
    /// uses some bucket.
    SubjectFindRequest {
        instance_id: String,
        text: String,
    },
    SubjectFindResponse {
        instance_id: String,
        /// At most 20, those that begin with the text first.
        subjects: Vec<S3SubjectName>,
        /// There are more of them.
        more: bool,
    },
    /// A request that names a bucket, for the one with this id only: when the
    /// name belongs to another bucket by now, nothing is done
    /// (`no_such_bucket`). The node that takes a request passes it on to the
    /// bucket's home like this. The answer is that of `request`.
    BoundRequest {
        bucket_id: String,
        request: Box<S3Payload>,
    },
    /// Whether the store could keep its files on the answering node with
    /// these settings; `None` = with the ones the node has, or, for a node
    /// that is no host yet, with ones it proposes. Changes nothing, also not
    /// on the disk. Needs `s3.admin` and organization admin.
    NodeCheckRequest {
        instance_id: String,
        settings: Option<S3NodeSettings>,
    },
    NodeCheckResponse {
        instance_id: String,
        node_id: String,
        /// What was checked.
        settings: S3NodeSettings,
        /// The folder is there; one that is not is made when the store is
        /// turned on.
        folder_exists: bool,
        /// Of the disk the folder is or will be on; `None` = not known.
        free_bytes: Option<u64>,
        total_bytes: Option<u64>,
        /// What keeps the store from working with them; `None` = nothing.
        problem: Option<ErrorReason>,
        /// Databases the index of files may be kept in instead of a file.
        #[serde(default)]
        index_dbs: Vec<S3IndexDbChoice>,
    },
    /// Turns the store on the answering node, which has settings for it, off
    /// or on again. Settings and files stay. Needs `s3.admin` and
    /// organization admin.
    HostSwitchRequest {
        instance_id: String,
        on: bool,
    },
    HostSwitchResponse {
        instance_id: String,
        running: bool,
        /// Why it does not run although it is turned on.
        problem: Option<ErrorReason>,
    },
    /// What the files of the bucket are described with. Values that files
    /// have already stay as they are.
    BucketFieldsSetRequest {
        instance_id: String,
        bucket: String,
        fields: Vec<S3Field>,
        /// `fields_revision`, as in the cleanup: `fields_changed`.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketFieldsSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// The caller's files in every bucket of the instance that meet the
    /// query, the newest first. A file is there when they may list it and
    /// open it.
    ObjectSearchRequest {
        instance_id: String,
        query: S3FileQuery,
        limit: u32,
        /// `next` of the answer before, for the same query.
        #[serde(default)]
        after: Option<String>,
    },
    ObjectSearchResponse {
        instance_id: String,
        files: Vec<S3FoundFile>,
        /// `None` = these were the last. There may be a `next` after an answer
        /// without files: it looked as long as it may.
        next: Option<String>,
        /// The fields of the buckets that were looked in, each once.
        fields: Vec<S3Field>,
        /// An index of files is being made or catches up: new files may be
        /// missing.
        indexing: bool,
        /// Nodes that keep buckets the caller knows of and did not answer.
        away: Vec<S3NodeRef>,
        /// Some other node did not answer: there may be more files.
        incomplete: bool,
    },
    /// The part of one node, for the node that was asked: the engine's own
    /// query and answer (`tentaflow_s3::search`) in JSON.
    ObjectSearchPartRequest {
        instance_id: String,
        query: String,
    },
    ObjectSearchPartResponse {
        instance_id: String,
        found: String,
    },
    /// Sets fields of a version's description, or takes them away (`None`).
    /// The contents stay, and so does the version, also one that is locked.
    ObjectDescribeRequest {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: Option<String>,
        set: Vec<S3FieldValue>,
        /// Refused with `object_changed` when the version meant has another
        /// ETag.
        #[serde(default)]
        expected_etag: Option<String>,
    },
    ObjectDescribeResponse {
        instance_id: String,
        bucket: String,
        key: String,
        version_id: String,
    },
    /// How the description of a file changed, the newest first.
    ObjectDescribedRequest {
        instance_id: String,
        bucket: String,
        key: String,
    },
    ObjectDescribedResponse {
        instance_id: String,
        bucket: String,
        key: String,
        changes: Vec<S3FieldChange>,
    },
    /// What the bucket asks of those who send files to it.
    BucketTransferSetRequest {
        instance_id: String,
        bucket: String,
        transfer: S3TransferRules,
        /// `transfer_revision`, as in the cleanup: `transfer_changed`.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketTransferSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// The files sent to the bucket and what came of them, the newest first.
    TransferListRequest {
        instance_id: String,
        bucket: String,
        /// Part of the name or of the source's id, in any case.
        text: Option<String>,
        /// Only those refused for their checksum.
        refused: bool,
        /// `next` of the answer before.
        before: Option<i64>,
        limit: u32,
    },
    TransferListResponse {
        instance_id: String,
        bucket: String,
        transfers: Vec<S3Transfer>,
        /// With the first answer for the whole list only.
        checking: Vec<S3TransferChecking>,
        /// There may be more, also when fewer came than were asked for.
        next: Option<i64>,
    },
    /// The files of the bucket whose SHA-256 is not known. `run`: begin to
    /// read them, or stop; `None` = only ask.
    BucketSumsRequest {
        instance_id: String,
        bucket: String,
        run: Option<bool>,
    },
    BucketSumsResponse {
        instance_id: String,
        bucket: String,
        files: u64,
        bytes: u64,
        running: bool,
    },
    /// How the files of the bucket are named.
    BucketNamingSetRequest {
        instance_id: String,
        bucket: String,
        naming: S3NameRules,
        /// `naming_revision`, as in the cleanup: `naming_changed`.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketNamingSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// What the bucket holds, for whoever says how long it stays, and how
    /// the last files went to the archive.
    BucketKeepingGetRequest {
        instance_id: String,
        bucket: String,
        /// Count the files too; it reads the whole list of them.
        count: bool,
    },
    BucketKeepingGetResponse {
        instance_id: String,
        bucket: String,
        /// Empty when they were not asked for.
        files: Vec<S3FilesAlike>,
        /// `S3Keeping::starts_ms` of a setting saved now.
        starts_ms: i64,
        progress: Option<S3KeepingProgress>,
    },
    /// How long the files of the bucket stay; `None` leaves it to the
    /// cleanup rules.
    BucketKeepingSetRequest {
        instance_id: String,
        bucket: String,
        keeping: Option<S3Keeping>,
        /// The person was told that files which are there will be deleted;
        /// without it `keeping_removes`.
        #[serde(default)]
        understood: bool,
        /// `keeping_revision`, as in the cleanup: `keeping_changed`.
        #[serde(default)]
        revision: Option<String>,
    },
    BucketKeepingSetResponse {
        instance_id: String,
        bucket: String,
        config: S3BucketConfig,
    },
    /// What was held day by day and what is to come: with `disk` on the disk
    /// of the node that is asked, otherwise in the bucket, or in all of the
    /// organization without one.
    OccupancyRequest {
        instance_id: String,
        disk: bool,
        bucket: Option<String>,
    },
    OccupancyResponse {
        instance_id: String,
        /// The oldest first.
        days: Vec<S3HeldDay>,
        /// So much can be held; `None` = nothing limits it.
        room: Option<u64>,
        outlook: S3Outlook,
        /// Nodes that did not say what their buckets held.
        away: Vec<S3NodeRef>,
    },
    /// What could go there when room is short.
    SpareListRequest {
        instance_id: String,
        disk: bool,
        bucket: Option<String>,
    },
    SpareListResponse {
        instance_id: String,
        /// The largest first.
        spare: Vec<S3Spare>,
        away: Vec<S3NodeRef>,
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

    /// Audit S3-6-2 N18: a passphrase or secret does not stay in memory
    /// after its value is dropped.
    #[test]
    fn a_secret_is_wiped_on_drop() {
        fn wiped_on_drop<T: zeroize::ZeroizeOnDrop>() {}
        wiped_on_drop::<S3Secret>();
    }

    /// Audit S3-6-2 D3: an answer of an older node, without the encryption
    /// states, reads as `unknown` (never as an empty state the console
    /// might take for an answer).
    #[test]
    fn an_older_bucket_security_answer_reads_as_unknown_encryption() {
        #[derive(Serialize)]
        struct Older {
            encryption: String,
            policy: Option<String>,
            policy_is_public: bool,
            public_access_block: Option<S3PublicAccessBlock>,
            effective_public_access_block: S3PublicAccessBlock,
        }
        let mut cbor = Vec::new();
        ciborium::ser::into_writer(
            &Older {
                encryption: "default".into(),
                policy: None,
                policy_is_public: false,
                public_access_block: None,
                effective_public_access_block: S3PublicAccessBlock::default(),
            },
            &mut cbor,
        )
        .unwrap();
        let read: S3BucketSecurity = ciborium::de::from_reader(cbor.as_slice()).unwrap();
        assert_eq!(read.volume_encryption, "unknown");
        assert_eq!(read.data_dir_encryption, "unknown");
        assert_eq!(read.volume_encryption_detail, None);
    }

    /// The requests added for the console of S3-7 keep older senders
    /// readable: a key rotation without `revoke_sessions` does not end
    /// sessions, an import answer without the new fields has none.
    #[test]
    fn requests_of_older_senders_still_read() {
        #[derive(Serialize)]
        enum Older {
            KeyRotateRequest {
                instance_id: String,
                access_key_id: String,
                overlap_secs: u32,
            },
        }
        let mut cbor = Vec::new();
        ciborium::ser::into_writer(
            &Older::KeyRotateRequest {
                instance_id: "s3-1".into(),
                access_key_id: "TFKEY".into(),
                overlap_secs: 60,
            },
            &mut cbor,
        )
        .unwrap();
        match ciborium::de::from_reader::<S3Payload, _>(cbor.as_slice()).unwrap() {
            S3Payload::KeyRotateRequest {
                revoke_sessions, ..
            } => assert!(!revoke_sessions),
            other => panic!("{other:?}"),
        }
    }

    /// Settings stored before a host could be turned off, and the answer of
    /// a node that does not know of it: the host is on.
    #[test]
    fn a_host_of_an_older_node_is_turned_on() {
        let settings: S3NodeSettings = serde_json::from_str(
            r#"{"volume_path":"/srv/s3","bind":"0.0.0.0:9000","plain_bind":null,
                "region":"us-east-1","tls_cert_path":null,"tls_key_path":null,
                "durability":"strict","access_log_retention_days":30}"#,
        )
        .unwrap();
        assert!(settings.enabled);
        let host: S3HostInfo = serde_json::from_str(
            r#"{"node_id":"n2","since_ms":0,"local":false,"online":true,"free_bytes":5}"#,
        )
        .unwrap();
        assert!(host.enabled);
        assert_eq!(host.running, None, "whether it works is not guessed");
    }
}
