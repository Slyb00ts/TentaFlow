// =============================================================================
// File: s3/platform.rs - `tentaflow_s3::Platform` for one instance on this
//       node: access keys and their secrets, the caller's own rights (plan
//       LH-01 §7.3; bucket policies and STS sessions are evaluated on top of
//       them in `tentaflow_s3::authz`, S3-6), the bucket registry in
//       `tentaflow.db`, the instance keys and security settings
//       (`security.rs`), the access log and the instance's counters.
//
//       The caller's own rights, every layer must allow:
//         1. key active and not expired, its owner active (user account,
//            project membership, service API key), instance running here;
//         2. key scope (`scope_json`): actions, buckets, `bucket/prefix`,
//            client addresses;
//         3. user, project and console keys: the instance matrix
//            `s3.read` / `s3.write` / `s3.admin` (site admins pass it);
//         4. the bucket: its owner may do everything, anyone else needs a
//            bucket ACL row (`resource_permissions`, type `s3_bucket`,
//            user > group, deny wins) or an Allow of the bucket policy
//            (`Grant::NeedsPolicy`); an explicit ACL deny is final. Site
//            admins get no data access of their own.
//
//       A bucket policy names callers `arn:aws:iam::<org>:user/<login>`,
//       `arn:aws:iam::<org>:group/<group name>` and
//       `arn:aws:iam::<org>:key/<access key>`; `s3.admin` holders are the
//       policy administrators of lockout protection.
//
//       Quotas (S3-5): the bucket's own, its project's and the instance's,
//       each over the buckets of this node (`quota.rs`).
//
//       Cluster mode (S3-8): the registry names each bucket's home node. A
//       request is served there; this module says where a bucket is, places
//       a new one on the host with the most free space, and keeps two hosts
//       from registering one name at once. The transport is `cluster.rs`.
// =============================================================================

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use parking_lot::Mutex;
use tentaflow_protocol::s3::S3KeyScope;
use tentaflow_s3::forward::{
    is_create_bucket, is_delete_bucket, path_bucket, ForwardRequest, Forwarded, HomeNote, Placement,
};
use tentaflow_s3::platform::OutboxEntry;
use tentaflow_s3::search::{Asked, Found, Place};
use tentaflow_s3::store::engine::TRANSFER_REFUSED;
use tentaflow_s3::store::lock::BucketConfig;
use tentaflow_s3::store::quota::{QuotaAlert, QuotaLimits, QuotaScope};
use tentaflow_s3::store::security::encrypts_by_default;
use tentaflow_s3::{
    AccessRecord, AuditEvent, AuthzRequest, BucketRecord, Grant, InstanceKey, KeyEntry, Platform,
    Principal, SecuritySettings,
};

use crate::addon::permissions::{PermissionChecker, PermissionResult};
use crate::auth::actor::ActorKind;
use crate::db::repository::{self, s3 as repo};
use crate::db::DbPool;

use super::access_log::AccessLog;
use super::cluster::{self, NameAnswer};
use super::index::Index;
use super::security::{self, OpenedKey};

/// A cached key is re-read after this long even without a change seen here,
/// so a change no generation bump announces (a user account disabled, a
/// membership removed in Projekty) takes effect within it.
const KEY_CACHE_TTL: Duration = Duration::from_secs(15);

/// `last_used_at` is written at most this often per key.
const TOUCH_EVERY_MS: i64 = 60_000;

/// In-flight requests one key may have (plan §7.2).
pub const MAX_REQUESTS_PER_KEY: usize = 256;

/// Project membership of a user: `None` = not a member (or no longer),
/// `Some(None)` = member without an end, `Some(Some(ms))` = member until `ms`.
pub type MembershipFn = dyn Fn(&str, &str) -> anyhow::Result<Option<Option<i64>>> + Send + Sync;

/// Membership read from Projekty (`project_members`).
pub fn project_membership(project_id: &str, user_id: &str) -> anyhow::Result<Option<Option<i64>>> {
    let Some(m) = crate::project_studio::repository::member_access(project_id, user_id)? else {
        return Ok(None);
    };
    if !m.is_active() {
        return Ok(None);
    }
    Ok(Some(m.expires_at.as_deref().and_then(|e| {
        chrono::DateTime::parse_from_rfc3339(e)
            .ok()
            .map(|t| t.timestamp_millis())
    })))
}

/// Counters of one instance on this node (`tentaflow_s3_*`).
#[derive(Default)]
pub struct InstanceMetrics {
    pub requests: AtomicU64,
    pub errors_4xx: AtomicU64,
    pub errors_5xx: AtomicU64,
    pub denied: AtomicU64,
    pub bytes_in: AtomicU64,
    pub bytes_out: AtomicU64,
    pub duration_us: AtomicU64,
    /// Soft quota thresholds (80/90 %) crossed upward.
    pub quota_alerts: AtomicU64,
}

/// What the quota checks read: the buckets of this node and the limits,
/// refreshed when the registry changes or after `QUOTA_VIEW_TTL`.
struct QuotaView {
    generation: u64,
    loaded: Instant,
    buckets: Vec<repo::DbS3Bucket>,
    instance: Option<QuotaLimits>,
    projects: HashMap<String, QuotaLimits>,
}

/// Limits set on another node arrive by replication without a local
/// generation bump; they apply within this.
const QUOTA_VIEW_TTL: Duration = Duration::from_secs(5);

/// The instance keys as opened on this node.
struct KeysView {
    generation: u64,
    loaded: Instant,
    keys: Arc<Vec<OpenedKey>>,
}

/// An unknown key id re-reads the keys at most this often (a session token
/// names its key; a forged one must not turn every request into a re-read).
const KEYS_REREAD_MIN: Duration = Duration::from_secs(1);

struct SecurityView {
    generation: u64,
    loaded: Instant,
    settings: SecuritySettings,
    /// Per-parent STS revocations; `None` when unreadable (sessions are
    /// then refused).
    revoked: Option<Arc<HashMap<String, i64>>>,
}

/// The node that keeps a bucket and the bucket's id, when it is known here.
type Kept = (String, Option<String>);

/// Where the buckets of other nodes are and who the instance's hosts are.
struct ClusterView {
    generation: u64,
    loaded: Instant,
    /// Home node and id of every bucket not kept here, by name.
    elsewhere: HashMap<String, (String, String)>,
    /// The hosts, this node included when it is one.
    hosts: BTreeSet<String>,
}

/// How long a bucket made on another node through this one is looked for
/// there before its registration has arrived here.
const MADE_THERE: Duration = Duration::from_secs(60);
/// The longest an answer to a forwarded CreateBucket or DeleteBucket waits for
/// the ledger to bring the change back (normally a fraction of a second).
const SETTLE_WAIT: Duration = Duration::from_secs(2);

/// How long the free space another host reported is used to place buckets.
const SPACE_TTL: Duration = Duration::from_secs(30);

struct CachedKey {
    entry: KeyEntry,
    row: repo::DbS3AccessKey,
    scope: S3KeyScope,
    generation: u64,
    loaded: Instant,
    /// The earliest of the key's and the membership's end.
    valid_until_ms: Option<i64>,
}

pub struct CorePlatform {
    db: DbPool,
    instance_id: String,
    node_id: String,
    cipher: Option<Arc<crate::crypto::SettingsCipher>>,
    checker: Arc<PermissionChecker>,
    membership: Arc<MembershipFn>,
    cache: Mutex<HashMap<String, CachedKey>>,
    touched: Mutex<HashMap<String, i64>>,
    node_secret: [u8; 32],
    log: Option<Arc<AccessLog>>,
    /// Whether `log` gets anything.
    is_logged: crate::audit::data::Switch,
    pub metrics: Arc<InstanceMetrics>,
    quota_view: Mutex<Option<Arc<QuotaView>>>,
    keys_view: Mutex<Option<KeysView>>,
    /// Serializes making the first key of a kind on this node.
    key_create: Mutex<()>,
    security_view: Mutex<Option<SecurityView>>,
    cluster_view: Mutex<Option<Arc<ClusterView>>>,
    /// Buckets made on another node through this one: the node and when.
    made_there: Mutex<HashMap<String, (Kept, Instant)>>,
    space: Mutex<HashMap<String, (u64, Instant)>>,
    index: Option<Arc<Index>>,
    notices: super::notices::Notices,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The action an S3 operation needs (plan §7.3): `read` = Get/Head/List,
/// `write` = object writes and multipart, `admin` = everything else (bucket
/// configuration, creating and deleting buckets).
pub fn op_action(op: &str) -> &'static str {
    const WRITE: &[&str] = &[
        "PutObject",
        "DeleteObject",
        "DeleteObjects",
        "CopyObject",
        "CreateMultipartUpload",
        "UploadPart",
        "UploadPartCopy",
        "CompleteMultipartUpload",
        "AbortMultipartUpload",
        "PutObjectTagging",
        "DeleteObjectTagging",
        "PutObjectAcl",
        "PutObjectRetention",
        "PutObjectLegalHold",
        "RestoreObject",
    ];
    if WRITE.contains(&op) {
        "write"
    } else if op.starts_with("Get") || op.starts_with("Head") || op.starts_with("List") {
        "read"
    } else {
        "admin"
    }
}

fn is_listing(op: &str) -> bool {
    matches!(
        op,
        "ListObjects" | "ListObjectsV2" | "ListObjectVersions" | "ListMultipartUploads"
    )
}

/// On what the caller's own rights rest, or what they fail on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ground {
    /// Nobody's rights are in question: no bucket is named, it may be
    /// created, or there is none (the engine answers NoSuchBucket).
    NoBucket,
    Owner,
    /// An allow row of the bucket ACL.
    Acl,
    /// `s3.admin` in the bucket's organization, for removing a legal hold.
    OrgAdmin,
    /// No ACL row speaks of the caller: only the bucket policy may allow it.
    NoGrant,
    /// The key's scope leaves it out.
    Scope,
    /// The key may not be used from this address.
    Address,
    /// The instance matrix lacks `s3.<action>`.
    Role(&'static str),
    /// The bucket keeps the tables of "Tabele i zapytania": its files are for
    /// the programs of that app, people reach the tables through it.
    Tables,
    AclDeny,
    MayNotCreate,
    /// Removing a legal hold: an ACL deny, a session, a program, or a person
    /// who administers neither the bucket nor its organization.
    HoldAclDeny,
    Session,
    NotAPerson,
    NotAdministrator,
}

impl Ground {
    /// `None` = refused.
    pub fn grant(self) -> Option<Grant> {
        match self {
            Self::NoBucket | Self::Owner | Self::Acl | Self::OrgAdmin => Some(Grant::Allowed),
            Self::NoGrant => Some(Grant::NeedsPolicy),
            _ => None,
        }
    }

    fn refusal(self) -> &'static str {
        match self {
            Self::Scope => "The access key's scope does not allow this request.",
            Self::Address => "The access key may not be used from this address.",
            Self::MayNotCreate => "The access key may not create buckets.",
            Self::Tables => "The files of the tables are open to their own programs only.",
            Self::Session => "A legal hold is not removed through a session: use your own key.",
            Self::HoldAclDeny | Self::NotAPerson | Self::NotAdministrator => {
                "Removing a legal hold needs admin rights on the bucket."
            }
            _ => "Access Denied.",
        }
    }
}

/// Whether a key with this scope may be used from `ip`. An address that is
/// not known, or a list that does not read, allows nothing.
fn address_allowed(scope: &S3KeyScope, ip: Option<std::net::IpAddr>) -> bool {
    scope.source_ips.is_empty()
        || ip.is_some_and(|ip| {
            scope
                .source_ips
                .iter()
                .filter_map(|s| tentaflow_s3::policy::parse_cidr(s))
                .any(|net| net.contains(ip))
        })
}

fn denied(msg: &str) -> tentaflow_s3::Error {
    tentaflow_s3::Error::AccessDenied(msg.to_string())
}

/// Step 2: the key's own scope. `prefix` is the listing prefix of a listing.
pub fn scope_allows(
    scope: &S3KeyScope,
    action: &str,
    op: &str,
    bucket: Option<&str>,
    key: Option<&str>,
    prefix: Option<&str>,
) -> bool {
    if !scope.actions.is_empty() && !scope.actions.iter().any(|a| a == action) {
        return false;
    }
    let Some(bucket) = bucket else {
        return true;
    };
    if !scope.buckets.is_empty() && !scope.buckets.iter().any(|b| b == bucket) {
        return false;
    }
    if scope.prefixes.is_empty() {
        return true;
    }
    let mine: Vec<&str> = scope
        .prefixes
        .iter()
        .filter_map(|p| p.split_once('/'))
        .filter(|(b, _)| *b == bucket)
        .map(|(_, p)| p)
        .collect();
    if mine.is_empty() {
        return false;
    }
    match (key, prefix) {
        (Some(k), _) => mine.iter().any(|p| k.starts_with(p)),
        (None, Some(lp)) if is_listing(op) => mine.iter().any(|p| lp.starts_with(p)),
        // The service checks every key of the batch again as DeleteObject.
        (None, _) if op == "DeleteObjects" => true,
        // Other bucket-level operations: only reads (HeadBucket,
        // GetBucketLocation, ...); configuration needs the whole bucket.
        _ => action == "read",
    }
}

impl CorePlatform {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: DbPool,
        instance_id: String,
        node_id: String,
        cipher: Option<Arc<crate::crypto::SettingsCipher>>,
        checker: Arc<PermissionChecker>,
        membership: Arc<MembershipFn>,
        node_secret: [u8; 32],
        log: Option<Arc<AccessLog>>,
    ) -> Self {
        Self {
            is_logged: crate::audit::data::Switch::new(db.clone()),
            db,
            instance_id,
            node_id,
            cipher,
            checker,
            membership,
            cache: Mutex::new(HashMap::new()),
            touched: Mutex::new(HashMap::new()),
            node_secret,
            log,
            metrics: Arc::new(InstanceMetrics::default()),
            quota_view: Mutex::new(None),
            keys_view: Mutex::new(None),
            key_create: Mutex::new(()),
            security_view: Mutex::new(None),
            cluster_view: Mutex::new(None),
            made_there: Mutex::new(HashMap::new()),
            space: Mutex::new(HashMap::new()),
            index: None,
            notices: Default::default(),
        }
    }

    /// The index of files a search asks; the running instance has one.
    pub fn with_index(self, index: Arc<Index>) -> Self {
        Self {
            index: Some(index),
            ..self
        }
    }

    /// Asked for every request, so a current view costs no database access.
    fn cluster_view(&self) -> anyhow::Result<Arc<ClusterView>> {
        let generation = repo::s3_generation();
        if let Some(v) = self.cluster_view.lock().as_ref() {
            if v.generation == generation && v.loaded.elapsed() < QUOTA_VIEW_TTL {
                return Ok(v.clone());
            }
        }
        let v = blocking(|| -> anyhow::Result<_> {
            Ok(Arc::new(ClusterView {
                generation,
                loaded: Instant::now(),
                elsewhere: repo::s3_buckets_elsewhere(&self.db, &self.instance_id, &self.node_id)?,
                hosts: repo::s3_instance_nodes(&self.db, &self.instance_id)?,
            }))
        })?;
        *self.cluster_view.lock() = Some(v.clone());
        Ok(v)
    }

    /// The node a bucket was just made on through this one, until its
    /// registration is here.
    fn made_there(&self, bucket: &str) -> anyhow::Result<Option<Kept>> {
        let kept = {
            let mut made = self.made_there.lock();
            if made.is_empty() {
                return Ok(None);
            }
            made.retain(|_, (_, at)| at.elapsed() < MADE_THERE);
            match made.get(bucket) {
                Some((kept, _)) => kept.clone(),
                None => return Ok(None),
            }
        };
        // The registry knows better once it names the bucket, even when it
        // is kept here. Its own answer counts, not the cluster view's: the
        // registration may have arrived since the view was read.
        let known = blocking(|| repo::s3_bucket_get(&self.db, &self.instance_id, bucket))?;
        Ok(match known {
            None => Some(kept),
            Some(b) => (b.home_node != self.node_id).then_some((b.home_node, Some(b.bucket_id))),
        })
    }

    /// Waits until a bucket made or deleted through this node is so in its
    /// own registry too, which ListBuckets reads: a client that lists after
    /// its change finds the change. Not longer than [`SETTLE_WAIT`]; the
    /// change itself is done either way.
    async fn settled(&self, bucket: &str, made: bool) {
        let until = Instant::now() + SETTLE_WAIT;
        while Instant::now() < until {
            match blocking(|| repo::s3_bucket_get(&self.db, &self.instance_id, bucket)) {
                Ok(known) if known.is_some() != made => {
                    tokio::time::sleep(Duration::from_millis(20)).await
                }
                _ => return,
            }
        }
    }

    /// Free bytes on the volume of every host that answers, this one
    /// included.
    pub async fn free_space(&self, hosts: &BTreeSet<String>) -> Vec<(String, u64)> {
        let ask = hosts.iter().map(|node| async move {
            if *node == self.node_id {
                let run = super::running(&self.instance_id)?;
                let free = blocking(|| run.engine.volume().free_bytes());
                return Some((node.clone(), free.ok()?));
            }
            if let Some((free, at)) = self.space.lock().get(node) {
                if at.elapsed() < SPACE_TTL {
                    return Some((node.clone(), *free));
                }
            }
            match cluster::free_space(&self.instance_id, node).await {
                Ok(free) => {
                    self.space
                        .lock()
                        .insert(node.clone(), (free, Instant::now()));
                    Some((node.clone(), free))
                }
                Err(e) => {
                    tracing::info!(
                        instance = %self.instance_id, peer = %node,
                        "s3: no new bucket is placed there: {e:#}"
                    );
                    None
                }
            }
        });
        futures::future::join_all(ask)
            .await
            .into_iter()
            .flatten()
            .collect()
    }

    /// What this node answers a host that asks for a bucket name.
    pub fn name_asked(
        &self,
        bucket: &str,
        bucket_id: &str,
        peer: &str,
    ) -> anyhow::Result<NameAnswer> {
        let held = blocking(|| repo::s3_bucket_get(&self.db, &self.instance_id, bucket))?;
        match held {
            // A row of the asking node's own is one it deleted and this
            // node has not heard of it.
            Some(b) if b.home_node != peer && b.bucket_id != bucket_id => Ok(NameAnswer::Taken {
                owner: b.owner_subject(),
            }),
            _ if cluster::claim_here(&self.instance_id, bucket, peer, bucket_id) => {
                Ok(NameAnswer::Yours)
            }
            _ => Ok(NameAnswer::Busy),
        }
    }

    /// Asks every host that answers for the name before it is registered
    /// here, one after another in the order of their ids: of two nodes
    /// registering one name at the same moment, the second to ask the first
    /// host gives up. A host that does not answer is passed over, so one
    /// node down does not stop new buckets; if two buckets of one name come
    /// of it, the earlier registration keeps the name
    /// (`repository::s3::s3_bucket_apply_tx`).
    ///
    /// Returns the hosts that keep the name for this bucket now; when one
    /// refuses, the others are told at once that they need not.
    async fn claim_name(&self, record: &BucketRecord) -> tentaflow_s3::Result<Vec<String>> {
        let mut given = Vec::new();
        let view = self.cluster_view().map_err(internal)?;
        if view.hosts.iter().all(|h| *h == self.node_id) {
            return Ok(given);
        }
        for node in &view.hosts {
            let answer = if *node == self.node_id {
                self.name_asked(&record.name, &record.bucket_id, node)
            } else {
                cluster::claim_name(&self.instance_id, node, &record.name, &record.bucket_id).await
            };
            let refused = match answer {
                Ok(NameAnswer::Yours) => {
                    given.push(node.clone());
                    continue;
                }
                Err(e) => {
                    tracing::warn!(
                        instance = %self.instance_id, peer = %node, bucket = %record.name,
                        "s3: the node was not asked for the bucket name: {e:#}"
                    );
                    continue;
                }
                Ok(NameAnswer::Busy) => tentaflow_s3::Error::OperationAborted(
                    "Another node is creating a bucket of this name. Please try again.".into(),
                ),
                Ok(NameAnswer::Taken { owner }) if owner == record.owner_id => {
                    tentaflow_s3::Error::BucketAlreadyOwnedByYou
                }
                Ok(NameAnswer::Taken { .. }) => tentaflow_s3::Error::BucketAlreadyExists,
            };
            self.release_name(&given, record).await;
            return Err(refused);
        }
        Ok(given)
    }

    /// Gives back the name the hosts `given` keep for a bucket that is not
    /// registered after all (review S3-8-1-2 I3). Only a host that does not
    /// answer now keeps it until its time limit.
    async fn release_name(&self, given: &[String], record: &BucketRecord) {
        let (id, bucket) = (self.instance_id.as_str(), record.name.as_str());
        let each = given.iter().map(|node| async move {
            if *node == self.node_id {
                cluster::forget_claim(id, bucket, &record.bucket_id);
            } else if let Err(e) = cluster::release_name(id, node, bucket, &record.bucket_id).await
            {
                tracing::warn!(
                    instance = %id, peer = %node, %bucket,
                    "s3: the bucket name was not given back: {e:#}"
                );
            }
        });
        futures::future::join_all(each).await;
    }

    /// The entry for the main audit log: resource and details.
    fn audit_entry(ev: &AuditEvent) -> (String, serde_json::Value) {
        let resource = match &ev.key {
            Some(k) => format!("s3_object:{}/{k}", ev.bucket),
            None => format!("s3_bucket:{}", ev.bucket),
        };
        let p = ev.principal.as_ref();
        let details = serde_json::json!({
            "principal": p.map(|p| p.owner_id.as_str()),
            "access_key": p.map(|p| p.access_key.as_str()),
            "session_key": p.and_then(|p| p.session_key.as_deref()),
            "session_name": p.and_then(|p| p.session_name.as_deref()),
            "version_id": ev.version_id,
            "details": ev.details,
        });
        (resource, details)
    }

    /// The instance keys; `reread` ignores a current cache (not more often
    /// than [`KEYS_REREAD_MIN`]). A changed generation (a rotation, a key
    /// adopted from a peer) always reloads, so new objects never get a
    /// retired KEK from the cache.
    fn keys(&self, reread: bool) -> anyhow::Result<Arc<Vec<OpenedKey>>> {
        let generation = repo::s3_generation();
        if let Some(v) = self.keys_view.lock().as_ref() {
            let fresh = v.generation == generation && v.loaded.elapsed() < KEY_CACHE_TTL;
            if fresh && (!reread || v.loaded.elapsed() < KEYS_REREAD_MIN) {
                return Ok(v.keys.clone());
            }
        }
        let Some(cipher) = &self.cipher else {
            anyhow::bail!("no settings cipher, instance keys cannot be opened");
        };
        let keys = Arc::new(security::load_keys(&self.db, cipher, &self.instance_id)?);
        *self.keys_view.lock() = Some(KeysView {
            generation,
            loaded: Instant::now(),
            keys: keys.clone(),
        });
        Ok(keys)
    }

    /// The key `id` of `kind`, or the current one. The instance's first host
    /// makes it when there is none; any other host waits until the keys
    /// arrive. A key that does not open here is an error, never another key.
    fn instance_key(&self, kind: &str, id: Option<&str>) -> anyhow::Result<InstanceKey> {
        let pick = |keys: &[OpenedKey]| -> Option<OpenedKey> {
            match id {
                Some(id) => keys.iter().find(|k| k.kind == kind && k.id == id).cloned(),
                None => security::current(keys, kind).cloned(),
            }
        };
        let mut found = pick(&self.keys(false)?);
        if found.is_none() {
            found = pick(&self.keys(true)?);
        }
        if found.is_none() && id.is_none() {
            let _one = self.key_create.lock();
            *self.keys_view.lock() = None;
            found = pick(&self.keys(true)?);
            if found.is_none() {
                let Some(cipher) = &self.cipher else {
                    anyhow::bail!("no settings cipher, instance keys cannot be made");
                };
                let first = repo::s3_first_host(&self.db, &self.instance_id)?;
                if first.is_some_and(|first| first != self.node_id) {
                    anyhow::bail!("the instance's {kind} key has not reached this node yet");
                }
                security::create_first(&self.db, cipher, &self.instance_id, kind)?;
                *self.keys_view.lock() = None;
                found = pick(&self.keys(true)?);
            }
        }
        let k = found
            .ok_or_else(|| anyhow::anyhow!("unknown {kind} key {}", id.unwrap_or("(current)")))?;
        let key = k
            .key
            .ok_or_else(|| anyhow::anyhow!("{kind} key {} does not open on this node", k.id))?;
        Ok(InstanceKey { id: k.id, key })
    }

    /// The instance's security settings (replicated `addon_config`, re-read
    /// within [`QUOTA_VIEW_TTL`]); unreadable ones fail closed.
    fn security_settings(&self) -> SecuritySettings {
        self.security_view().0
    }

    /// The settings and the per-parent STS revocations, cached together.
    fn security_view(&self) -> (SecuritySettings, Option<Arc<HashMap<String, i64>>>) {
        let generation = repo::s3_generation();
        if let Some(v) = self.security_view.lock().as_ref() {
            if v.generation == generation && v.loaded.elapsed() < QUOTA_VIEW_TTL {
                return (v.settings, v.revoked.clone());
            }
        }
        let revoked = match security::session_revocations(&self.db, &self.instance_id) {
            Ok(m) => Some(Arc::new(m)),
            Err(e) => {
                tracing::warn!(
                    "s3 {}: STS revocations unreadable ({e:#}), sessions refused",
                    self.instance_id
                );
                None
            }
        };
        let settings = match security::settings(&self.db, &self.instance_id) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(
                    "s3 {}: security settings unreadable ({e:#}), public access blocked and STS off",
                    self.instance_id
                );
                security::fail_closed()
            }
        };
        *self.security_view.lock() = Some(SecurityView {
            generation,
            loaded: Instant::now(),
            settings,
            revoked: revoked.clone(),
        });
        (settings, revoked)
    }

    /// What a principal a bucket policy names binds to (audit S3-6-2 N9):
    /// `arn:aws:iam::<org>:user/<login>` to `...:user-id/<account id>`
    /// (logins compare exactly as at sign-in), `group/<name>` to
    /// `...:group-id/<group id>`, `key/<access key>` (a key of this instance
    /// in that organization) to itself. The ids never change, so a rename
    /// keeps the policy's meaning and a name taken later inherits nothing.
    /// The organization must be the instance's; `None` when this instance
    /// does not know the principal (`:root` names nobody in TentaFlow).
    fn bind_principal(&self, arn: &str) -> anyhow::Result<Option<String>> {
        let Some(rest) = arn.strip_prefix("arn:aws:iam::") else {
            return Ok(None);
        };
        let Some((org, who)) = rest.split_once(':') else {
            return Ok(None);
        };
        // Whether anybody has a key yet does not matter: the console writes
        // policies before the first one is made.
        if repo::s3_instance_org(&self.db, &self.instance_id)?.as_deref() != Some(org) {
            return Ok(None);
        }
        let conn = self
            .db
            .read()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        let one = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> anyhow::Result<Option<String>> {
            use rusqlite::OptionalExtension;
            Ok(conn.query_row(sql, params, |r| r.get(0)).optional()?)
        };
        Ok(match who.split_once('/') {
            Some(("user", login)) => one(
                "SELECT id FROM user_accounts WHERE username = ?1",
                &[&login],
            )?
            .map(|id| format!("arn:aws:iam::{org}:user-id/{id}")),
            Some(("group", name)) => one("SELECT id FROM user_groups WHERE name = ?1", &[&name])?
                .map(|id| format!("arn:aws:iam::{org}:group-id/{id}")),
            Some(("key", akid)) => one(
                "SELECT access_key_id FROM s3_access_keys \
                 WHERE access_key_id = ?1 AND instance_id = ?2 AND org_id = ?3",
                &[&akid, &self.instance_id, &org],
            )?
            .map(|_| arn.to_string()),
            _ => None,
        })
    }

    /// The ids a bucket policy may match the key's caller by (see
    /// [`Self::bind_principal`]).
    fn policy_ids(&self, row: &repo::DbS3AccessKey) -> anyhow::Result<Vec<String>> {
        let org = &row.org_id;
        let mut ids = vec![format!("arn:aws:iam::{org}:key/{}", row.access_key_id)];
        if row.kind != "service" {
            if let Some(uid) = row.user_id.as_deref() {
                ids.push(format!("arn:aws:iam::{org}:user-id/{uid}"));
                for g in repository::get_user_groups(&self.db, uid)? {
                    ids.push(format!("arn:aws:iam::{org}:group-id/{}", g.id));
                }
            }
        }
        Ok(ids)
    }

    fn quota_view(&self) -> anyhow::Result<Arc<QuotaView>> {
        let generation = repo::s3_generation();
        if let Some(v) = self.quota_view.lock().as_ref() {
            if v.generation == generation && v.loaded.elapsed() < QUOTA_VIEW_TTL {
                return Ok(v.clone());
            }
        }
        let buckets = repo::s3_bucket_list(&self.db, &self.instance_id)?
            .into_iter()
            .filter(|b| b.home_node == self.node_id)
            .collect();
        let mut instance = None;
        let mut projects = HashMap::new();
        for (scope, limits) in super::quota::list(&self.db, &self.instance_id)? {
            match scope.strip_prefix(super::quota::PROJECT_SCOPE_PREFIX) {
                Some(p) => {
                    projects.insert(p.to_string(), limits);
                }
                None => instance = Some(limits),
            }
        }
        let v = Arc::new(QuotaView {
            generation,
            loaded: Instant::now(),
            buckets,
            instance,
            projects,
        });
        *self.quota_view.lock() = Some(v.clone());
        Ok(v)
    }

    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn access_log(&self) -> Option<&Arc<AccessLog>> {
        self.log.as_ref()
    }

    /// Reads, checks and caches a key. `None` = unknown here, inactive,
    /// expired, without a valid owner or of another organization than the
    /// instance's (owner decision P20: such a key is listed in the node
    /// status for a platform administrator to clean up, never used).
    fn load_key(&self, access_key: &str) -> anyhow::Result<Option<CachedKey>> {
        let generation = repo::s3_generation();
        let Some(row) = repo::s3_key_get(&self.db, access_key)? else {
            return Ok(None);
        };
        if row.instance_id != self.instance_id || row.status != "active" {
            return Ok(None);
        }
        if repo::s3_instance_org(&self.db, &self.instance_id)?.as_deref() != Some(&row.org_id) {
            tracing::debug!(
                "s3 {}: key {access_key} of organization {} refused (P20)",
                self.instance_id,
                row.org_id
            );
            return Ok(None);
        }
        let now = now_ms();
        if row.expires_at.is_some_and(|e| e <= now) {
            return Ok(None);
        }
        let mut valid_until = row.expires_at;
        match row.kind.as_str() {
            "service" => {
                let Some(uid) = row.api_key_uid.as_deref() else {
                    return Ok(None);
                };
                if !repository::get_api_key_by_uid(&self.db, uid)?.is_some_and(|k| k.is_active) {
                    return Ok(None);
                }
            }
            _ => {
                let Some(user) = row.user_id.as_deref() else {
                    return Ok(None);
                };
                if !self.user_active(user)? {
                    return Ok(None);
                }
                if row.kind == "project" {
                    let Some(project) = row.project_id.as_deref() else {
                        return Ok(None);
                    };
                    match (self.membership)(project, user)? {
                        None => return Ok(None),
                        Some(Some(end)) if end <= now => return Ok(None),
                        Some(end) => {
                            valid_until = match (valid_until, end) {
                                (Some(a), Some(b)) => Some(a.min(b)),
                                (a, b) => a.or(b),
                            }
                        }
                    }
                }
            }
        }
        let Some(cipher) = &self.cipher else {
            tracing::warn!(
                "s3 {}: no settings cipher, keys cannot be opened",
                self.instance_id
            );
            return Ok(None);
        };
        let Some(sealed) = repo::s3_secret_get(&self.db, access_key)? else {
            // The secret has not reached this node yet (SharedSecretsSync).
            return Ok(None);
        };
        let opened = cipher.decrypt_bound(
            &sealed.encrypted_secret,
            &repo::secret_context(&row.instance_id, &row.org_id, &row.access_key_id),
        )?;
        if !opened.bound {
            tracing::warn!("s3 key {access_key}: secret is not bound to the key, refused");
            return Ok(None);
        }
        // An unreadable scope must not widen into "no limits": refuse the key.
        let scope: S3KeyScope = match serde_json::from_str(&row.scope_json) {
            Ok(scope) => scope,
            Err(e) => {
                tracing::warn!("s3 key {access_key}: unreadable scope ({e}), refused");
                return Ok(None);
            }
        };
        Ok(Some(CachedKey {
            entry: KeyEntry {
                secret: opened.value,
                principal: self.principal_of(&row)?,
            },
            row,
            scope,
            generation,
            loaded: Instant::now(),
            valid_until_ms: valid_until,
        }))
    }

    /// The caller a key stands for.
    pub fn principal_of(&self, row: &repo::DbS3AccessKey) -> anyhow::Result<Principal> {
        Ok(Principal {
            access_key: row.access_key_id.clone(),
            owner_id: row.subject(),
            display_name: row.name.clone(),
            policy_ids: self.policy_ids(row)?,
            session_key: None,
            session_name: None,
            tenant: Some(row.org_id.clone()),
        })
    }

    fn user_active(&self, user_id: &str) -> anyhow::Result<bool> {
        let conn = self
            .db
            .read()
            .map_err(|_| anyhow::anyhow!("db lock poisoned"))?;
        Ok(conn
            .query_row(
                "SELECT is_active FROM user_accounts WHERE id = ?1",
                rusqlite::params![user_id],
                |r| r.get::<_, i64>(0),
            )
            .map(|a| a != 0)
            .unwrap_or(false))
    }

    /// The key from the cache when still fresh, otherwise re-read.
    fn key(
        &self,
        access_key: &str,
    ) -> anyhow::Result<Option<(KeyEntry, repo::DbS3AccessKey, S3KeyScope)>> {
        let generation = repo::s3_generation();
        let now = now_ms();
        {
            let cache = self.cache.lock();
            if let Some(c) = cache.get(access_key) {
                if c.generation == generation
                    && c.loaded.elapsed() < KEY_CACHE_TTL
                    && c.valid_until_ms.is_none_or(|v| v > now)
                {
                    return Ok(Some((c.entry.clone(), c.row.clone(), c.scope.clone())));
                }
            }
        }
        let loaded = self.load_key(access_key)?;
        let mut cache = self.cache.lock();
        match loaded {
            Some(c) => {
                let out = (c.entry.clone(), c.row.clone(), c.scope.clone());
                cache.insert(access_key.to_string(), c);
                Ok(Some(out))
            }
            None => {
                cache.remove(access_key);
                Ok(None)
            }
        }
    }

    fn touch(&self, access_key: &str) {
        let now = now_ms();
        {
            let mut t = self.touched.lock();
            match t.get(access_key) {
                Some(at) if now - at < TOUCH_EVERY_MS => return,
                _ => {
                    t.insert(access_key.to_string(), now);
                }
            }
        }
        let db = self.db.clone();
        let ak = access_key.to_string();
        let write = move || {
            if let Err(e) = repo::s3_key_touch(&db, &ak, now) {
                tracing::debug!("s3 key {ak}: last_used_at not written: {e}");
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn_blocking(write);
            }
            Err(_) => write(),
        }
    }

    /// The instance matrix gives the person `s3.<action>`.
    pub fn matrix(&self, user_id: &str, action: &str) -> bool {
        matches!(
            self.checker
                .check(&self.instance_id, user_id, &format!("s3.{action}"), None),
            PermissionResult::Granted
        )
    }

    /// The matrix as the database has it now; the process refreshes the
    /// checker it shares, a test has one for each instance.
    #[cfg(test)]
    pub fn refresh_matrix(&self) {
        self.checker.refresh_all();
    }

    /// A request signed with the key would be accepted now.
    pub fn usable(&self, access_key: &str) -> anyhow::Result<bool> {
        Ok(self.key(access_key)?.is_some())
    }

    /// Steps 2-4 for an already valid key.
    fn decide(
        &self,
        row: &repo::DbS3AccessKey,
        scope: &S3KeyScope,
        req: &AuthzRequest<'_>,
    ) -> tentaflow_s3::Result<Grant> {
        let ground = self.weigh(row, scope, req)?;
        ground.grant().ok_or_else(|| denied(ground.refusal()))
    }

    /// [`Self::decide`] with what the decision rests on.
    pub fn weigh(
        &self,
        row: &repo::DbS3AccessKey,
        scope: &S3KeyScope,
        req: &AuthzRequest<'_>,
    ) -> tentaflow_s3::Result<Ground> {
        let op = req.operation;
        let action = op_action(op);
        if !scope_allows(scope, action, op, req.bucket, req.key, req.prefix) {
            return Ok(Ground::Scope);
        }
        if !address_allowed(scope, req.source_ip) {
            return Ok(Ground::Address);
        }
        let user = (row.kind != "service")
            .then_some(row.user_id.as_deref())
            .flatten();
        if op == "RemoveObjectLegalHold" {
            // Owner decision P19: never through an STS session, not even
            // one a person's own key issued.
            if req.principal.is_some_and(|p| p.session_key.is_some()) {
                return Ok(Ground::Session);
            }
            return self.may_remove_legal_hold(row, user, req);
        }
        if let Some(user) = user {
            if !self.matrix(user, action) {
                return Ok(Ground::Role(action));
            }
        }
        let Some(bucket) = req.bucket else {
            // ListBuckets: the engine lists only the caller's own buckets.
            return Ok(Ground::NoBucket);
        };
        if op == "CreateBucket" {
            let may = scope.create_buckets
                && (row.kind == "service" || user.is_some_and(|u| self.matrix(u, "admin")));
            return Ok(if may {
                Ground::NoBucket
            } else {
                Ground::MayNotCreate
            });
        }
        let Some(record) = self.registered(bucket, req.bucket_id)? else {
            return Ok(Ground::NoBucket);
        };
        if self.kept_from(&record, row)? {
            return Ok(Ground::Tables);
        }
        if record.owner_subject() == row.subject() {
            return Ok(Ground::Owner);
        }
        let (kind, subject) = match (row.kind.as_str(), &row.api_key_uid, user) {
            ("service", Some(uid), _) => (ActorKind::ApiKey, uid.as_str()),
            (_, _, Some(u)) => (ActorKind::User, u),
            _ => return Ok(Ground::AclDeny),
        };
        Ok(match self.acl(&record, action, kind, subject)? {
            Some(true) => Ground::Acl,
            Some(false) => Ground::AclDeny,
            // No entry speaks of the caller, so the bucket policy may.
            None => Ground::NoGrant,
        })
    }

    /// Whether the bucket keeps the tables and the key is not one of theirs.
    fn kept_from(
        &self,
        bucket: &repo::DbS3Bucket,
        key: &repo::DbS3AccessKey,
    ) -> tentaflow_s3::Result<bool> {
        let tables = repository::tables::tables_in(&self.db, bucket).map_err(internal)?;
        Ok(tables.is_some_and(|t| !t.keys.contains(&key.access_key_id)))
    }

    /// What the bucket's access entries say about `subject` doing `action`.
    fn acl(
        &self,
        bucket: &repo::DbS3Bucket,
        action: &str,
        kind: ActorKind,
        subject: &str,
    ) -> tentaflow_s3::Result<Option<bool>> {
        let internal = |e: anyhow::Error| tentaflow_s3::Error::Internal(e.to_string());
        let conn = self.db.read().map_err(|e| internal(e.into()))?;
        repository::resource_permissions::rule(
            &conn,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(&self.instance_id, &bucket.bucket_id),
            action,
            kind,
            subject,
        )
        .map_err(internal)
    }

    /// The registration of `bucket`, when it is the bucket the engine holds
    /// under that name (`held`): the rights the registry knows are for no
    /// other one. `None` = neither of them knows the name.
    fn registered(
        &self,
        bucket: &str,
        held: Option<&str>,
    ) -> tentaflow_s3::Result<Option<repo::DbS3Bucket>> {
        let row = repo::s3_bucket_get(&self.db, &self.instance_id, bucket)
            .map_err(|e| tentaflow_s3::Error::Internal(e.to_string()))?;
        if held.is_some_and(|id| row.as_ref().map(|r| r.bucket_id.as_str()) != Some(id)) {
            return Err(tentaflow_s3::Error::NoSuchBucket);
        }
        Ok(row)
    }

    /// Owner decision P18 (refines P11; review S3-6-3 W12, audit N32): a
    /// legal hold is removed by a person only, through a user key whose
    /// scope allows it and never through a session (P19, both checked
    /// before), who is the bucket's owner, holds an
    /// effective ACL `admin` on the bucket, or holds `s3.admin` in the
    /// bucket's organization. A service key may set a hold but never remove
    /// one, not even on its own bucket. An ACL deny row stops every one of
    /// them; a bucket policy never grants it, and its explicit Deny still
    /// applies (`tentaflow_s3::authz`).
    fn may_remove_legal_hold(
        &self,
        row: &repo::DbS3AccessKey,
        user: Option<&str>,
        req: &AuthzRequest<'_>,
    ) -> tentaflow_s3::Result<Ground> {
        let (Some(user), Some(bucket)) = (user, req.bucket) else {
            return Ok(Ground::NotAPerson);
        };
        let Some(record) = self.registered(bucket, req.bucket_id)? else {
            return Ok(Ground::NoBucket);
        };
        if self.kept_from(&record, row)? {
            return Ok(Ground::Tables);
        }
        match self.acl(&record, "admin", ActorKind::User, user)? {
            Some(true) => return Ok(Ground::Acl),
            Some(false) => return Ok(Ground::HoldAclDeny),
            None => {}
        }
        if record.owner_subject() == format!("user:{user}") {
            return Ok(Ground::Owner);
        }
        Ok(
            if self.matrix(user, "admin") && record.org_id == row.org_id {
                Ground::OrgAdmin
            } else {
                Ground::NotAdministrator
            },
        )
    }

    /// The registry row of a bucket of this node (new, or registered again).
    fn new_row(&self, record: &BucketRecord) -> tentaflow_s3::Result<repo::DbS3Bucket> {
        let (owner_kind, owner_id) = record
            .owner_id
            .split_once(':')
            .ok_or_else(|| tentaflow_s3::Error::Internal("bucket owner has no kind".into()))?;
        let now = now_ms();
        Ok(repo::DbS3Bucket {
            instance_id: self.instance_id.clone(),
            bucket: record.name.clone(),
            bucket_id: record.bucket_id.clone(),
            // The creator's organization; the access log archive, made by
            // the system, belongs to the default one.
            org_id: record
                .tenant
                .clone()
                .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string()),
            owner_kind: owner_kind.to_string(),
            owner_id: owner_id.to_string(),
            project_id: None,
            created_at: record.created_ms,
            versioning: "off".into(),
            object_lock_enabled: false,
            default_retention_json: None,
            lifecycle_json: None,
            policy_json: None,
            cors_json: None,
            // New buckets encrypt at rest (plan decision P5).
            sse_default: "sse-s3".into(),
            quota_bytes: None,
            quota_objects: None,
            tags_json: None,
            home_node: self.node_id.clone(),
            replica_node: None,
            generation: 1,
            updated_at: now,
            // False for a new bucket and for one adopted without a
            // registration: the copy's database is not trusted for it
            // (audit S3-6-4 N34). A registration keeps its own.
            compliance_archive: record.compliance_archive,
            registered_at: repo::s3_registration_stamp(),
        })
    }

    fn to_record(&self, b: repo::DbS3Bucket) -> BucketRecord {
        BucketRecord {
            owner_id: b.owner_subject(),
            name: b.bucket,
            bucket_id: b.bucket_id,
            created_ms: b.created_at,
            compliance_archive: b.compliance_archive,
            tenant: Some(b.org_id),
        }
    }
}

/// The engine error for a refused adoption.
fn adopt_refused(name: &str, refused: repo::BucketAdopt) -> tentaflow_s3::Error {
    use tentaflow_s3::Error as E;
    match refused {
        repo::BucketAdopt::NameTaken => E::BucketAlreadyExists,
        repo::BucketAdopt::RegisteredElsewhere(why) => E::AccessDenied(why.to_string()),
        repo::BucketAdopt::MoveNotConfirmed(node) => E::InvalidRequest(format!(
            "the bucket is registered on node {node}: type {name}@{node} to move it here"
        )),
        repo::BucketAdopt::HomeStillHosts(node) => E::AccessDenied(format!(
            "the bucket is registered on node {node}, which still hosts the instance: \
             remove the instance from that node first"
        )),
        repo::BucketAdopt::Adopted { .. } => E::Internal("an adoption is no refusal".into()),
    }
}

/// The user behind a principal, for `audit_log.user_id` (service keys have
/// none; their identity goes into the details).
fn principal_user(p: Option<&Principal>) -> Option<&str> {
    p.and_then(|p| p.owner_id.strip_prefix("user:"))
}

/// Bucket settings as mirrored in `s3_buckets`.
pub fn bucket_settings(cfg: &BucketConfig) -> repo::BucketSettings {
    repo::BucketSettings {
        versioning: cfg.versioning.as_str().to_string(),
        object_lock_enabled: cfg.object_lock,
        default_retention_json: cfg
            .default_retention
            .and_then(|d| serde_json::to_string(&d).ok()),
        tags_json: cfg.tags.as_ref().map(|t| {
            serde_json::Value::Array(
                t.iter()
                    .map(|(k, v)| serde_json::json!({ "key": k, "value": v }))
                    .collect(),
            )
            .to_string()
        }),
        lifecycle_json: cfg
            .lifecycle
            .as_ref()
            .and_then(|l| serde_json::to_string(l).ok()),
        cors_json: cfg
            .cors
            .as_ref()
            .and_then(|c| serde_json::to_string(c).ok()),
        policy_json: cfg.policy.as_ref().map(|p| p.text.clone()),
        sse_default: if encrypts_by_default(cfg.encryption) {
            "sse-s3"
        } else {
            "none"
        }
        .to_string(),
    }
}

fn internal(e: anyhow::Error) -> tentaflow_s3::Error {
    tentaflow_s3::Error::Internal(e.to_string())
}

/// Runs synchronous database work called from a request future without
/// stalling the runtime: on a multi-thread runtime the worker hands its other
/// tasks over first (`block_in_place`); elsewhere (tests on a current-thread
/// runtime) it runs inline.
fn blocking<R>(f: impl FnOnce() -> R) -> R {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

#[async_trait]
impl Platform for CorePlatform {
    async fn lookup_key(&self, access_key: &str) -> tentaflow_s3::Result<Option<KeyEntry>> {
        let found = blocking(|| self.key(access_key)).map_err(internal)?;
        if found.is_some() {
            self.touch(access_key);
        }
        Ok(found.map(|(entry, _, _)| entry))
    }

    /// Requests of the engine for a person are signed with the key of their
    /// console session.
    async fn key_of(
        &self,
        owner_id: &str,
    ) -> tentaflow_s3::Result<Option<(String, zeroize::Zeroizing<String>)>> {
        let (Some(user), Some(cipher)) = (owner_id.strip_prefix("user:"), &self.cipher) else {
            return Ok(None);
        };
        let key = blocking(|| -> anyhow::Result<_> {
            let org = repo::s3_instance_org(&self.db, &self.instance_id)?;
            let (Some(org), true) = (org, self.user_active(user)?) else {
                return Ok(None);
            };
            super::console::signing_key(&self.db, cipher, &self.instance_id, &org, user).map(Some)
        });
        key.map_err(internal)
    }

    async fn authorize(&self, req: &AuthzRequest<'_>) -> tentaflow_s3::Result<()> {
        match self.authorize_grant(req).await? {
            Grant::Allowed => Ok(()),
            Grant::NeedsPolicy => Err(denied("Access Denied.")),
        }
    }

    async fn authorize_grant(&self, req: &AuthzRequest<'_>) -> tentaflow_s3::Result<Grant> {
        let Some(p) = req.principal else {
            return Err(denied("anonymous access is disabled"));
        };
        // Re-validated on every request (not only at signature check): a key
        // disabled while requests of a keep-alive connection run stops here,
        // and so do the STS sessions it issued (`p.access_key` is the parent).
        let Some((_, row, scope)) = blocking(|| self.key(&p.access_key)).map_err(internal)? else {
            return Err(denied("The access key is not valid."));
        };
        blocking(|| self.decide(&row, &scope, req))
    }

    /// Holders of `s3.admin` (through a user key of their own, not a
    /// session); they may always repair a bucket policy that locks everyone
    /// out.
    async fn is_policy_admin(&self, p: &Principal) -> bool {
        if p.session_key.is_some() || p.is_anonymous() {
            return false;
        }
        match blocking(|| self.key(&p.access_key)) {
            Ok(Some((_, row, _))) if row.kind != "service" => row
                .user_id
                .as_deref()
                .is_some_and(|u| blocking(|| self.matrix(u, "admin"))),
            _ => false,
        }
    }

    async fn kek(&self, id: Option<&str>) -> tentaflow_s3::Result<InstanceKey> {
        blocking(|| self.instance_key(security::KIND_KEK, id)).map_err(internal)
    }

    async fn sts_key(&self, id: Option<&str>) -> tentaflow_s3::Result<InstanceKey> {
        blocking(|| self.instance_key(security::KIND_STS, id)).map_err(internal)
    }

    fn security(&self) -> SecuritySettings {
        blocking(|| self.security_settings())
    }

    async fn sessions_revoked_until(&self, parent: &str) -> tentaflow_s3::Result<i64> {
        match blocking(|| self.security_view()).1 {
            Some(m) => Ok(m.get(parent).copied().unwrap_or(0)),
            None => Err(tentaflow_s3::Error::Internal(
                "STS revocations are unreadable".into(),
            )),
        }
    }

    async fn bind_principals(
        &self,
        principals: &[(&str, bool)],
    ) -> tentaflow_s3::Result<std::collections::BTreeMap<String, String>> {
        let mut out = std::collections::BTreeMap::new();
        for (p, deny) in principals {
            match blocking(|| self.bind_principal(p)).map_err(internal)? {
                Some(id) => {
                    out.insert(p.to_string(), id);
                }
                None if *deny || tentaflow_s3::policy::needs_binding(p) => {
                    return Err(tentaflow_s3::Error::MalformedPolicy(format!(
                        "the policy names {p}, which is not a user, group or key of this instance"
                    )))
                }
                // An Allow of an unknown key grants nothing: key ids are
                // random and never reused.
                None => {
                    out.insert(p.to_string(), p.to_string());
                }
            }
        }
        Ok(out)
    }

    async fn list_buckets(&self) -> tentaflow_s3::Result<Vec<BucketRecord>> {
        let rows =
            blocking(|| repo::s3_bucket_list(&self.db, &self.instance_id)).map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter(|b| b.home_node == self.node_id)
            .map(|b| self.to_record(b))
            .collect())
    }

    async fn list_all_buckets(&self) -> tentaflow_s3::Result<Vec<BucketRecord>> {
        let rows =
            blocking(|| repo::s3_bucket_list(&self.db, &self.instance_id)).map_err(internal)?;
        Ok(rows.into_iter().map(|b| self.to_record(b)).collect())
    }

    async fn get_bucket(&self, name: &str) -> tentaflow_s3::Result<Option<BucketRecord>> {
        // A bucket of another node is served there ([`Self::placement`]).
        Ok(
            blocking(|| repo::s3_bucket_get(&self.db, &self.instance_id, name))
                .map_err(internal)?
                .filter(|b| b.home_node == self.node_id)
                .map(|b| self.to_record(b)),
        )
    }

    async fn create_bucket(&self, record: BucketRecord) -> tentaflow_s3::Result<()> {
        // The access log archives' names stay free for their archivers.
        if record
            .name
            .starts_with(&super::archive::archive_bucket(&self.instance_id))
            && record.owner_id != super::archive::SYSTEM_OWNER
        {
            return Err(tentaflow_s3::Error::BucketAlreadyExists);
        }
        let row = self.new_row(&record)?;
        let given = self.claim_name(&record).await?;
        let actor = (row.owner_kind == "user").then_some(row.owner_id.as_str());
        let insert = || repo::s3_bucket_insert(&self.db, &row, actor, Some(&self.node_id));
        let refused = match blocking(insert).map_err(internal) {
            Ok(repo::BucketInsert::Created) => return Ok(()),
            Ok(repo::BucketInsert::OwnedByYou) => tentaflow_s3::Error::BucketAlreadyOwnedByYou,
            Ok(repo::BucketInsert::Taken) => tentaflow_s3::Error::BucketAlreadyExists,
            Err(e) => e,
        };
        self.release_name(&given, &record).await;
        Err(refused)
    }

    /// Registers a bucket of this node's volume again (owner decision
    /// P12) and returns the row as stored: a registration with the same id
    /// keeps its owner and settings, and moves here only from a node that
    /// no longer hosts the instance, confirmed by the caller (audit S3-6-3
    /// N24, review W15). `s3.bucket.adopt` is written with the row.
    async fn adopt_bucket(
        &self,
        record: BucketRecord,
        principal: Option<&Principal>,
        moved_from: Option<&str>,
    ) -> tentaflow_s3::Result<BucketRecord> {
        let row = self.new_row(&record)?;
        let actor = principal_user(principal);
        match blocking(|| {
            repo::s3_bucket_adopt(&self.db, &row, moved_from, actor, Some(&self.node_id))
        })
        .map_err(internal)?
        {
            repo::BucketAdopt::Adopted { row, .. } => Ok(self.to_record(row)),
            refused => Err(adopt_refused(&record.name, refused)),
        }
    }

    /// The registry's refusal before the engine opens the bucket's database
    /// as a writer (audit S3-6-4 N35); [`Self::adopt_bucket`] checks again
    /// in the transaction that writes.
    async fn check_adopt(
        &self,
        record: &BucketRecord,
        moved_from: Option<&str>,
    ) -> tentaflow_s3::Result<()> {
        let row = self.new_row(record)?;
        match blocking(|| repo::s3_bucket_adopt_refusal(&self.db, &row, moved_from))
            .map_err(internal)?
        {
            None => Ok(()),
            Some(refused) => Err(adopt_refused(&record.name, refused)),
        }
    }

    async fn delete_bucket(&self, name: &str, bucket_id: &str) -> tentaflow_s3::Result<()> {
        match blocking(|| {
            repo::s3_bucket_delete(
                &self.db,
                &self.instance_id,
                name,
                bucket_id,
                None,
                &self.node_id,
            )
        })
        .map_err(internal)?
        {
            repo::BucketRemoval::Removed => {
                cluster::forget_claim(&self.instance_id, name, bucket_id);
                Ok(())
            }
            repo::BucketRemoval::Unknown => Err(tentaflow_s3::Error::NoSuchBucket),
            repo::BucketRemoval::Another => Err(tentaflow_s3::Error::OperationAborted(
                "The bucket name belongs to another bucket now; nothing was deleted.".into(),
            )),
        }
    }

    async fn withdraw_orphan(
        &self,
        bucket_id: &str,
    ) -> tentaflow_s3::Result<tentaflow_s3::platform::OrphanWithdrawal> {
        use tentaflow_s3::platform::OrphanWithdrawal;
        let out = blocking(|| {
            repo::s3_bucket_withdraw(&self.db, &self.instance_id, bucket_id, &self.node_id)
        });
        Ok(match out.map_err(internal)? {
            repo::OrphanRegistration::Withdrawn => OrphanWithdrawal::Withdrawn,
            repo::OrphanRegistration::Unknown => OrphanWithdrawal::Unknown,
            repo::OrphanRegistration::Live => OrphanWithdrawal::Registered,
        })
    }

    fn node_secret(&self) -> [u8; 32] {
        self.node_secret
    }

    async fn listing_keys(&self) -> tentaflow_s3::Result<Vec<[u8; 32]>> {
        blocking(|| {
            let now = self.instance_key(security::KIND_TOKEN, None)?;
            let mut out = vec![*now.key.0];
            let keys = self.keys(false)?;
            let older = keys
                .iter()
                .filter(|k| k.kind == security::KIND_TOKEN && k.id != now.id);
            out.extend(older.filter_map(|k| k.key.as_ref().map(|key| *key.0)));
            Ok(out)
        })
        .map_err(internal)
    }

    async fn placement(&self, bucket: &str) -> tentaflow_s3::Result<Placement> {
        let view = self.cluster_view().map_err(internal)?;
        let (home, bucket_id) = match view.elsewhere.get(bucket) {
            Some((home, id)) => (home.clone(), Some(id.clone())),
            None => match self.made_there(bucket).map_err(internal)? {
                Some(kept) => kept,
                None => return Ok(Placement::Here),
            },
        };
        Ok(if view.hosts.contains(&home) {
            Placement::Node {
                node: home,
                bucket_id,
            }
        } else {
            Placement::Unavailable(format!(
                "The bucket is kept on node {home}, which is no host of this instance now."
            ))
        })
    }

    /// The host with the most free space that answers; this node
    /// when it is the only one.
    async fn place_new_bucket(&self, _bucket: &str) -> tentaflow_s3::Result<Placement> {
        let view = self.cluster_view().map_err(internal)?;
        if view.hosts.iter().all(|h| *h == self.node_id) {
            return Ok(Placement::Here);
        }
        let most = self
            .free_space(&view.hosts)
            .await
            .into_iter()
            .max_by(|(a, free_a), (b, free_b)| free_a.cmp(free_b).then_with(|| b.cmp(a)));
        Ok(match most {
            Some((node, _)) if node != self.node_id => Placement::Node {
                node,
                bucket_id: None,
            },
            _ => Placement::Here,
        })
    }

    async fn forward(
        &self,
        node: &str,
        request: ForwardRequest,
    ) -> tentaflow_s3::Result<Forwarded> {
        let (method, uri) = (&request.parts.method, &request.parts.uri);
        let made = is_create_bucket(method, uri);
        let changed = (made || is_delete_bucket(method, uri))
            .then(|| path_bucket(uri))
            .flatten();
        let done = cluster::forward(&self.instance_id, node, request).await?;
        if let (Some(bucket), Forwarded::Response(r)) = (changed, &done) {
            if r.status().is_success() {
                if made {
                    let id = r
                        .extensions()
                        .get::<HomeNote>()
                        .and_then(|n| n.made.clone());
                    self.made_there
                        .lock()
                        .insert(bucket.clone(), ((node.to_string(), id), Instant::now()));
                }
                self.settled(&bucket, made).await;
            }
        }
        Ok(done)
    }

    async fn find_files(
        &self,
        asked: &Asked<'_>,
        after: Option<Place>,
        limit: usize,
    ) -> tentaflow_s3::Result<Found> {
        let index = self.index.as_ref().ok_or_else(|| {
            tentaflow_s3::Error::NotImplemented("This store keeps no index of its files.".into())
        })?;
        // The index may be in a database elsewhere: a client asks again.
        index
            .find(asked, after, limit)
            .await
            .map_err(|e| tentaflow_s3::Error::NodeUnavailable(format!("the index of files: {e:#}")))
    }

    async fn other_hosts(&self) -> tentaflow_s3::Result<Vec<String>> {
        let view = self.cluster_view().map_err(internal)?;
        let others = view.hosts.iter().filter(|h| **h != self.node_id);
        Ok(others.cloned().collect())
    }

    fn access_admit(&self) -> bool {
        self.log.as_ref().is_none_or(|l| l.admit())
    }

    fn record_access(&self, rec: AccessRecord) {
        let m = &self.metrics;
        m.requests.fetch_add(1, Ordering::Relaxed);
        // Every denial: the key's own rights, a bucket policy, a session
        // policy, anonymous access.
        if rec.error_code.as_deref() == Some("AccessDenied") {
            m.denied.fetch_add(1, Ordering::Relaxed);
        }
        match rec.status {
            400..=499 => {
                m.errors_4xx.fetch_add(1, Ordering::Relaxed);
            }
            500..=599 => {
                m.errors_5xx.fetch_add(1, Ordering::Relaxed);
            }
            _ => {}
        }
        m.bytes_in.fetch_add(rec.bytes_in, Ordering::Relaxed);
        m.bytes_out.fetch_add(rec.bytes_out, Ordering::Relaxed);
        m.duration_us.fetch_add(rec.duration_us, Ordering::Relaxed);
        crate::audit::access::s3_request(&self.db, &self.instance_id, &rec);
        if let Some(log) = self.log.as_ref().filter(|_| self.is_logged.is_on()) {
            log.record(rec);
        }
    }

    fn max_requests_per_key(&self) -> usize {
        MAX_REQUESTS_PER_KEY
    }

    /// The main audit log (`audit_log`, hash-chained), not the access log:
    /// GOVERNANCE bypass, retention and legal hold changes. The write is
    /// synchronous, so a bypass is never done unrecorded.
    async fn audit(&self, ev: AuditEvent) -> tentaflow_s3::Result<()> {
        let (resource, details) = Self::audit_entry(&ev);
        blocking(|| {
            repository::log_audit(
                &self.db,
                principal_user(ev.principal.as_ref()),
                Some(&self.instance_id),
                &ev.action,
                Some(&resource),
                Some(&details.to_string()),
                None,
                Some(&self.node_id),
            )
        })
        .map_err(internal)
    }

    /// With the bucket's last entry remembered, so one that went missing on
    /// the volume is seen (audit S3-6-4 N39).
    async fn audit_queued(
        &self,
        entry: OutboxEntry<'_>,
        ev: AuditEvent,
    ) -> tentaflow_s3::Result<()> {
        let (resource, details) = Self::audit_entry(&ev);
        blocking(|| {
            repo::s3_outbox_audit(
                &self.db,
                &repo::OutboxAudit {
                    instance_id: &self.instance_id,
                    bucket_id: entry.bucket_id,
                    seq: entry.seq,
                    seal: entry.seal,
                    user_id: principal_user(ev.principal.as_ref()),
                    action: &ev.action,
                    resource: &resource,
                    details,
                    node_id: &self.node_id,
                },
            )?;
            if let (TRANSFER_REFUSED, Some(key)) = (ev.action.as_str(), &ev.key) {
                let (db, checker) = (&self.db, &self.checker);
                self.notices
                    .damaged(db, checker, &self.instance_id, &ev.bucket, key);
            }
            Ok(())
        })
        .map_err(internal)
    }

    /// A file a table of "Tabele i zapytania" names stays, whatever its time.
    async fn named_elsewhere(
        &self,
        bucket: &str,
        keys: &[String],
    ) -> tentaflow_s3::Result<HashMap<String, String>> {
        let named = || crate::tables::files::named_in(&self.db, &self.instance_id, bucket, keys);
        blocking(named).map_err(internal)
    }

    async fn quota_scopes(&self, bucket: &str) -> tentaflow_s3::Result<Vec<QuotaScope>> {
        let view = blocking(|| self.quota_view()).map_err(internal)?;
        let Some(b) = view.buckets.iter().find(|b| b.bucket == bucket) else {
            return Ok(Vec::new());
        };
        let names = |f: &dyn Fn(&repo::DbS3Bucket) -> bool| -> Vec<String> {
            view.buckets
                .iter()
                .filter(|x| f(x))
                .map(|x| x.bucket.clone())
                .collect()
        };
        let mut out = Vec::new();
        let own = QuotaLimits {
            bytes: b.quota_bytes.and_then(|v| u64::try_from(v).ok()),
            objects: b.quota_objects.and_then(|v| u64::try_from(v).ok()),
        };
        if !own.is_unlimited() {
            out.push(QuotaScope {
                id: format!("bucket:{bucket}"),
                limits: own,
                buckets: vec![bucket.to_string()],
            });
        }
        if let Some(p) = &b.project_id {
            if let Some(l) = view.projects.get(p) {
                out.push(QuotaScope {
                    id: format!("{}{p}", super::quota::PROJECT_SCOPE_PREFIX),
                    limits: *l,
                    buckets: names(&|x| x.project_id.as_deref() == Some(p)),
                });
            }
        }
        if let Some(l) = view.instance {
            out.push(QuotaScope {
                id: super::quota::INSTANCE_SCOPE.to_string(),
                limits: l,
                buckets: names(&|_| true),
            });
        }
        Ok(out)
    }

    /// A soft threshold: a counter for the metrics and a main audit entry
    /// (written off the request path).
    fn quota_alert(&self, alert: &QuotaAlert) {
        self.metrics.quota_alerts.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            instance = %self.instance_id,
            scope = %alert.scope.id,
            percent = alert.percent,
            "s3 quota threshold crossed"
        );
        let (db, instance, node) = (
            self.db.clone(),
            self.instance_id.clone(),
            self.node_id.clone(),
        );
        let details = serde_json::json!({
            "scope": alert.scope.id,
            "percent": alert.percent,
            "used_bytes": alert.used_bytes,
            "used_objects": alert.used_objects,
            "limit_bytes": alert.scope.limits.bytes,
            "limit_objects": alert.scope.limits.objects,
        })
        .to_string();
        let write = move || {
            if let Err(e) = repository::log_audit(
                &db,
                None,
                Some(&instance),
                "s3.quota.threshold",
                Some(&format!("s3_instance:{instance}")),
                Some(&details),
                None,
                Some(&node),
            ) {
                tracing::warn!("s3 quota threshold audit failed: {e:#}");
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn_blocking(write);
            }
            Err(_) => write(),
        }
    }

    async fn bucket_updated(
        &self,
        bucket: &BucketRecord,
        config: &BucketConfig,
        principal: Option<&Principal>,
    ) -> tentaflow_s3::Result<()> {
        let settings = bucket_settings(config);
        blocking(|| {
            repo::s3_bucket_update_settings(
                &self.db,
                &self.instance_id,
                &bucket.bucket_id,
                &settings,
                principal_user(principal),
                &self.node_id,
            )
        })
        .map_err(internal)?
        // Deleted, or moved to another node, while the change ran.
        .map(|_| ())
        .ok_or(tentaflow_s3::Error::NoSuchBucket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_protocol::s3::S3KeySpec;

    const INSTANCE: &str = "s3-aaaaaaaa";

    fn db() -> DbPool {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO user_accounts (id, username, password_hash, role, is_admin) VALUES \
               ('alice', 'alice', 'h', 'user', 0), ('bob', 'bob', 'h', 'user', 0), \
               ('root', 'root', 'h', 'admin', 1);
             INSERT INTO addon_permissions (addon_id, subject_type, subject_id, permission_id, grant_mode) VALUES \
               ('s3-aaaaaaaa', 'user', 'alice', 's3.read', 'allow'), \
               ('s3-aaaaaaaa', 'user', 'alice', 's3.write', 'allow'), \
               ('s3-aaaaaaaa', 'user', 'bob', 's3.read', 'allow');
             INSERT INTO addons (addon_id, name, version, package_id, package_version, \
               runtime, is_enabled, manifest_json) \
               VALUES ('s3-aaaaaaaa', 's3', '1.0.0', 's3', '1.0.0', 'native', 1, '');",
        )
        .unwrap();
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn cipher() -> Arc<crate::crypto::SettingsCipher> {
        Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]))
    }

    fn spec(kind: &str, scope: S3KeyScope) -> S3KeySpec {
        S3KeySpec {
            kind: kind.into(),
            name: format!("{kind} key"),
            project_id: (kind == "project").then(|| "proj-1".to_string()),
            scope,
            expires_at_ms: None,
        }
    }

    fn key(db: &DbPool, kind: &str, user: Option<&str>, scope: S3KeyScope) -> repo::DbS3AccessKey {
        let (row, _) = super::super::keys::create(
            db,
            &cipher(),
            INSTANCE,
            "org-default",
            &spec(kind, scope),
            &[],
            user,
            "root",
            None,
        )
        .unwrap();
        row
    }

    fn bucket(db: &DbPool, name: &str, owner: &str) {
        let (kind, id) = owner.split_once(':').unwrap();
        let row = repo::DbS3Bucket {
            instance_id: INSTANCE.into(),
            bucket: name.into(),
            bucket_id: format!("id-{name}"),
            org_id: "org-default".into(),
            owner_kind: kind.into(),
            owner_id: id.into(),
            project_id: None,
            created_at: 1,
            versioning: "off".into(),
            object_lock_enabled: false,
            default_retention_json: None,
            lifecycle_json: None,
            policy_json: None,
            cors_json: None,
            sse_default: "none".into(),
            quota_bytes: None,
            quota_objects: None,
            tags_json: None,
            home_node: "local".into(),
            replica_node: None,
            generation: 1,
            updated_at: 1,
            compliance_archive: false,
            registered_at: 1,
        };
        assert_eq!(
            repo::s3_bucket_insert(db, &row, None, None).unwrap(),
            repo::BucketInsert::Created
        );
    }

    /// One case per rule of plan §7.3 (without bucket policies, S3-6), then
    /// the two revocations that must not wait for the key cache: a key
    /// disabled while its entry is warm, and a project key whose membership
    /// ends.
    #[tokio::test]
    async fn authorization_follows_scope_matrix_owner_and_acl() {
        let db = db();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        checker.refresh_all();
        let membership_end: Arc<Mutex<Option<i64>>> = Arc::new(Mutex::new(None));
        let end = membership_end.clone();
        let membership: Arc<MembershipFn> = Arc::new(move |project: &str, user: &str| {
            Ok((project == "proj-1" && user == "alice").then(|| *end.lock()))
        });
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker,
            membership,
            [0u8; 32],
            None,
        );

        let alice = key(&db, "user", Some("alice"), S3KeyScope::default());
        let bob = key(&db, "user", Some("bob"), S3KeyScope::default());
        let root = key(&db, "user", Some("root"), S3KeyScope::default());
        let svc = key(
            &db,
            "service",
            None,
            S3KeyScope {
                create_buckets: true,
                ..Default::default()
            },
        );
        let gold = key(
            &db,
            "user",
            Some("alice"),
            S3KeyScope {
                prefixes: vec!["data/gold/".into()],
                actions: vec!["read".into()],
                ..Default::default()
            },
        );
        bucket(&db, "data", "user:alice");
        repository::resource_permissions::set_with_action(
            &db,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(INSTANCE, "id-data"),
            "user",
            "bob",
            "read",
            "allow",
        )
        .unwrap();

        let check =
            |k: &repo::DbS3AccessKey, op: &str, object: Option<&str>, prefix: Option<&str>| {
                let k = k.clone();
                let (op, object, prefix) = (
                    op.to_string(),
                    object.map(str::to_string),
                    prefix.map(str::to_string),
                );
                let p = &p;
                async move {
                    let entry = p.lookup_key(&k.access_key_id).await.unwrap();
                    let Some(entry) = entry else { return false };
                    let bucket = (op != "ListBuckets").then_some("data");
                    p.authorize(&AuthzRequest {
                        principal: Some(&entry.principal),
                        operation: &op,
                        bucket,
                        key: object.as_deref(),
                        prefix: prefix.as_deref(),
                        bucket_id: None,
                        source_ip: None,
                    })
                    .await
                    .is_ok()
                }
            };

        // Owner: everything the matrix lets the user do.
        assert!(check(&alice, "PutObject", Some("x"), None).await);
        // ACL read row: reads only, and the matrix still decides writes.
        assert!(check(&bob, "GetObject", Some("x"), None).await);
        assert!(!check(&bob, "PutObject", Some("x"), None).await);
        // The rights are those of the registered bucket: for another one the
        // engine holds under its name (made again meanwhile, or never
        // registered) there are none, whoever owns the name.
        let entry = p.lookup_key(&alice.access_key_id).await.unwrap().unwrap();
        for (bucket, held, ok) in [
            ("data", "id-data", true),
            ("data", "id-of-a-new-one", false),
            ("unregistered", "id-unregistered", false),
        ] {
            let rights = p
                .authorize(&AuthzRequest {
                    principal: Some(&entry.principal),
                    operation: "GetObject",
                    bucket: Some(bucket),
                    key: Some("x"),
                    prefix: None,
                    bucket_id: Some(held),
                    source_ip: None,
                })
                .await;
            match rights {
                Ok(()) => assert!(ok, "{bucket} {held}"),
                Err(e) => assert!(
                    !ok && matches!(e, tentaflow_s3::Error::NoSuchBucket),
                    "{bucket} {held}: {e}"
                ),
            }
        }
        // A site admin passes the matrix but owns no data access.
        assert!(!check(&root, "GetObject", Some("x"), None).await);
        // A service key: ACL only, default deny, one action per row.
        assert!(!check(&svc, "GetObject", Some("x"), None).await);
        let uid = repo::s3_key_get(&db, &svc.access_key_id)
            .unwrap()
            .unwrap()
            .api_key_uid
            .unwrap();
        repository::resource_permissions::set_with_action(
            &db,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(INSTANCE, "id-data"),
            "api_key",
            &uid,
            "read",
            "allow",
        )
        .unwrap();
        assert!(check(&svc, "GetObject", Some("x"), None).await);
        assert!(!check(&svc, "PutObject", Some("x"), None).await);
        // Scope: prefix and action limits, listings by their prefix.
        assert!(check(&gold, "GetObject", Some("gold/a"), None).await);
        assert!(!check(&gold, "GetObject", Some("silver/a"), None).await);
        assert!(!check(&gold, "PutObject", Some("gold/a"), None).await);
        assert!(check(&gold, "ListObjectsV2", None, Some("gold/2026")).await);
        assert!(!check(&gold, "ListObjectsV2", None, Some("")).await);
        // Creating buckets needs the scope flag.
        assert!(!check(&alice, "CreateBucket", None, None).await);
        assert!(check(&svc, "CreateBucket", None, None).await);

        // A key disabled while its cache entry is warm stops at once.
        assert!(check(&alice, "GetObject", Some("x"), None).await);
        repo::s3_key_set_status(&db, &alice.access_key_id, false, true, None, None).unwrap();
        assert!(!check(&alice, "GetObject", Some("x"), None).await);

        // A project key needs the project's buckets in its scope and ends
        // with its membership, cached or not.
        let project_scope = S3KeyScope {
            buckets: vec!["data".into()],
            ..S3KeyScope::default()
        };
        assert!(super::super::keys::create(
            &db,
            &cipher(),
            INSTANCE,
            "org-default",
            &spec("project", S3KeyScope::default()),
            &[],
            Some("alice"),
            "root",
            None,
        )
        .is_err());
        let project = key(&db, "project", Some("alice"), project_scope);
        *membership_end.lock() = Some(now_ms() + 300);
        assert!(check(&project, "GetObject", Some("x"), None).await);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!check(&project, "GetObject", Some("x"), None).await);
    }

    /// Audit S3-6-4 N39: the node remembers the last entry each bucket's
    /// queue handed over, so a queue that lost entries or came back from an
    /// old copy of the volume leaves a trace, and a crash between writing an
    /// entry and removing it from the queue writes nothing twice.
    #[test]
    fn a_lost_or_returned_audit_entry_leaves_a_trace() {
        let db = db();
        let deliver = |seq: i64, seal: Option<&str>| {
            repo::s3_outbox_audit(
                &db,
                &repo::OutboxAudit {
                    instance_id: INSTANCE,
                    bucket_id: "id-data",
                    seq,
                    seal,
                    user_id: None,
                    action: "s3.object.governance_bypass",
                    resource: "s3_bucket:data",
                    details: serde_json::json!({ "seq": seq }),
                    node_id: "local",
                },
            )
            .unwrap()
        };
        let mut seen = 0;
        let mut written = || {
            let conn = db.read().unwrap();
            let mut st = conn
                .prepare("SELECT action FROM audit_log WHERE action LIKE 's3.%' ORDER BY id")
                .unwrap();
            let all: Vec<String> = st
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let new = all[seen..].to_vec();
            seen = all.len();
            new
        };
        const ENTRY: &str = "s3.object.governance_bypass";
        deliver(1, Some("a"));
        deliver(2, Some("b"));
        assert_eq!(written(), [ENTRY, ENTRY]);
        // Handed over again after a crash.
        deliver(2, Some("b"));
        assert!(written().is_empty());
        // 3 never came.
        deliver(4, Some("d"));
        assert_eq!(written(), ["s3.audit.outbox_gap", ENTRY]);
        // The number of an unsealed entry is nobody's word: no false gap.
        deliver(900, None);
        deliver(5, Some("e"));
        assert_eq!(written(), [ENTRY, ENTRY]);
        // An old copy of the volume delivers its entries again.
        deliver(3, Some("other"));
        assert_eq!(written(), ["s3.audit.outbox_repeat", ENTRY]);
        // What follows it in that copy is old as well, and the next new
        // entry is no gap (review S3-8-1 R-7).
        deliver(4, Some("d"));
        assert_eq!(written(), ["s3.audit.outbox_repeat", ENTRY]);
        deliver(5, Some("e"));
        assert!(written().is_empty());
        deliver(6, Some("f"));
        assert_eq!(written(), [ENTRY]);
    }

    /// S3-6, what bucket policies and sessions build on: a caller without an
    /// ACL row gets `NeedsPolicy` (an Allow of the bucket policy may grant
    /// it), an explicit ACL deny and the matrix stay denials; the policy
    /// names of a key; `s3.admin` holders (not their sessions) are policy
    /// administrators; instance keys are made on first use, a rotated KEK
    /// stays readable, and a sealed key never opens under another id;
    /// unreadable security settings fail closed.
    #[tokio::test]
    async fn grants_policy_names_instance_keys_and_settings() {
        let db = db();
        db.write()
            .unwrap()
            .execute_batch(
                "INSERT INTO user_groups (id, name) VALUES ('g1', 'analysts');
                 INSERT INTO group_members (group_id, user_id) VALUES ('g1', 'bob');",
            )
            .unwrap();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        checker.refresh_all();
        let membership: Arc<MembershipFn> =
            Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None::<Option<i64>>));
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker,
            membership,
            [0u8; 32],
            None,
        );
        let alice = key(&db, "user", Some("alice"), S3KeyScope::default());
        let bob = key(&db, "user", Some("bob"), S3KeyScope::default());
        let root = key(&db, "user", Some("root"), S3KeyScope::default());
        let svc = key(&db, "service", None, S3KeyScope::default());
        bucket(&db, "data", "user:alice");
        let uid = repo::s3_key_get(&db, &svc.access_key_id)
            .unwrap()
            .unwrap()
            .api_key_uid
            .unwrap();
        repository::resource_permissions::set_with_action(
            &db,
            repo::S3_BUCKET_ACL_TYPE,
            &repo::acl_resource_id(INSTANCE, "id-data"),
            "api_key",
            &uid,
            "read",
            "deny",
        )
        .unwrap();
        let principal = |k: &repo::DbS3AccessKey| {
            let ak = k.access_key_id.clone();
            let p = &p;
            async move { p.lookup_key(&ak).await.unwrap().unwrap().principal }
        };
        let grant = |pr: Principal, op: &'static str| {
            let p = &p;
            async move {
                p.authorize_grant(&AuthzRequest {
                    principal: Some(&pr),
                    operation: op,
                    bucket: Some("data"),
                    key: Some("x"),
                    prefix: None,
                    bucket_id: None,
                    source_ip: None,
                })
                .await
            }
        };
        let (a, b, r, s) = (
            principal(&alice).await,
            principal(&bob).await,
            principal(&root).await,
            principal(&svc).await,
        );
        assert_eq!(grant(a.clone(), "GetObject").await.unwrap(), Grant::Allowed);
        assert_eq!(
            grant(b.clone(), "GetObject").await.unwrap(),
            Grant::NeedsPolicy
        );
        // bob has only `s3.read`: no policy lifts the matrix.
        assert!(grant(b.clone(), "PutObject").await.is_err());
        // An explicit ACL deny is final; a missing row is not.
        assert!(grant(s.clone(), "GetObject").await.is_err());
        assert_eq!(
            grant(s.clone(), "PutObject").await.unwrap(),
            Grant::NeedsPolicy
        );
        // `authorize` (no policy in the picture) still denies what needs one.
        assert!(p
            .authorize(&AuthzRequest {
                principal: Some(&b),
                operation: "GetObject",
                bucket: Some("data"),
                key: Some("x"),
                prefix: None,
                bucket_id: None,
                source_ip: None,
            })
            .await
            .is_err());

        // Matched by ids that never change (audit S3-6-2 N9).
        assert_eq!(
            b.policy_ids,
            vec![
                format!("arn:aws:iam::org-default:key/{}", bob.access_key_id),
                "arn:aws:iam::org-default:user-id/bob".to_string(),
                "arn:aws:iam::org-default:group-id/g1".to_string(),
            ]
        );
        assert_eq!(
            s.policy_ids,
            vec![format!(
                "arn:aws:iam::org-default:key/{}",
                svc.access_key_id
            )]
        );

        assert!(p.is_policy_admin(&r).await);
        assert!(!p.is_policy_admin(&a).await);
        assert!(!p.is_policy_admin(&s).await);
        let mut session = r.clone();
        session.session_key = Some("TSAAAAAAAAAAAAAAAAAA".into());
        assert!(!p.is_policy_admin(&session).await);

        let k1 = p.kek(None).await.unwrap();
        assert_eq!(p.kek(None).await.unwrap().id, k1.id);
        assert_eq!(*p.kek(Some(&k1.id)).await.unwrap().key.0, *k1.key.0);
        assert!(p.kek(Some("kek-unknown")).await.is_err());
        let s1 = p.sts_key(None).await.unwrap();
        assert_ne!(s1.id, k1.id);
        assert_eq!(p.sts_key(None).await.unwrap().id, s1.id);
        db.write()
            .unwrap()
            .execute(
                "UPDATE s3_instance_keys SET created_at = created_at - ?1",
                [super::super::security::KEK_ROTATE_MIN_INTERVAL_MS],
            )
            .unwrap();
        let (k2, retired) =
            super::super::security::rotate_kek(&db, &cipher(), INSTANCE, "root", "local").unwrap();
        assert_eq!(retired, vec![k1.id.clone()]);
        assert_eq!(p.kek(None).await.unwrap().id, k2);
        assert_eq!(*p.kek(Some(&k1.id)).await.unwrap().key.0, *k1.key.0);
        assert_eq!(p.sts_key(None).await.unwrap().id, s1.id);
        let mut moved = repo::s3_instance_key_list(&db, Some(INSTANCE))
            .unwrap()
            .into_iter()
            .find(|k| k.key_id == k2)
            .unwrap();
        moved.key_id = "kek-moved".into();
        assert!(repo::s3_instance_key_adopt(&db, &moved).unwrap());
        assert!(p.kek(Some("kek-moved")).await.is_err());

        assert_eq!(p.security(), SecuritySettings::default());
        let mine = SecuritySettings {
            block_public_access: false,
            sts_enabled: true,
            sts_max_session_secs: 3600,
            ..SecuritySettings::default()
        };
        // STS was on already: the session cutoff stays.
        let stored =
            super::super::security::set_settings(&db, INSTANCE, &mine, "root", "local").unwrap();
        assert_eq!(stored, mine);
        assert_eq!(p.security(), mine);
        // Switching it off ends every session issued before (audit W5).
        let off = super::super::security::set_settings(
            &db,
            INSTANCE,
            &SecuritySettings {
                sts_enabled: false,
                ..mine
            },
            "root",
            "local",
        )
        .unwrap();
        assert!(off.sts_not_before_ms > 0);
        assert_eq!(p.security(), off);
        assert!(super::super::security::set_settings(
            &db,
            INSTANCE,
            &SecuritySettings {
                sts_max_session_secs: 10,
                ..mine
            },
            "root",
            "local"
        )
        .is_err());
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            super::super::security::SETTINGS_KEY,
            "{not json",
            false,
            None,
        )
        .unwrap();
        repo::bump_s3_generation();
        assert_eq!(p.security(), super::super::security::fail_closed());
    }

    /// Review S3-8-1 B1: between the engine opening a bucket and its delete
    /// the name went to another registration (the earlier one of another
    /// host arrived). The delete takes neither that one nor its grants.
    #[tokio::test]
    async fn a_delete_takes_only_the_bucket_it_was_asked_for() {
        let db = db();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        let membership: Arc<MembershipFn> =
            Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None::<Option<i64>>));
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker,
            membership,
            [0u8; 32],
            None,
        );
        let rows = || repo::s3_bucket_list(&db, INSTANCE).unwrap();
        bucket(&db, "data", "user:alice");
        let held = rows()[0].clone();
        for (what, name, id) in [
            ("another id", "data", "0123456789abcdef0123456789abcdef"),
            ("another name", "other", held.bucket_id.as_str()),
        ] {
            assert!(p.delete_bucket(name, id).await.is_err(), "{what}");
            assert_eq!(rows(), std::slice::from_ref(&held), "{what}");
        }
        db.write()
            .unwrap()
            .execute("UPDATE s3_buckets SET home_node = 'node-b'", [])
            .unwrap();
        assert!(matches!(
            p.delete_bucket("data", &held.bucket_id).await,
            Err(tentaflow_s3::Error::OperationAborted(_))
        ));
        assert_eq!(rows().len(), 1, "a bucket of another node");
        db.write()
            .unwrap()
            .execute("UPDATE s3_buckets SET home_node = 'local'", [])
            .unwrap();
        p.delete_bucket("data", &held.bucket_id).await.unwrap();
        assert!(rows().is_empty());
    }

    /// Owner decision P20: a key of another organization than the
    /// instance's, left from before P16 or brought by a sync, is unknown to
    /// the S3 API (`InvalidAccessKeyId`, `tentaflow_s3::auth`), whatever its
    /// user's rights; a key of the instance's organization is not.
    #[tokio::test]
    async fn a_key_of_another_organization_is_unknown() {
        let db = db();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        checker.refresh_all();
        let membership: Arc<MembershipFn> =
            Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None::<Option<i64>>));
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker,
            membership,
            [0u8; 32],
            None,
        );
        db.write()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                 VALUES ('org-other', 'org-other', 'org-other', datetime('now'))",
                [],
            )
            .unwrap();
        let (foreign, _) = super::super::keys::create(
            &db,
            &cipher(),
            INSTANCE,
            "org-other",
            &spec("user", S3KeyScope::default()),
            &[],
            Some("root"),
            "root",
            None,
        )
        .unwrap();
        let own = key(&db, "user", Some("root"), S3KeyScope::default());
        assert!(p
            .lookup_key(&foreign.access_key_id)
            .await
            .unwrap()
            .is_none());
        assert!(p.lookup_key(&own.access_key_id).await.unwrap().is_some());
    }

    /// Owner decision P18 (refines P11; review S3-6-3 W12, audit N32): a
    /// legal hold is removed by a person only: the bucket's owner, a user
    /// with an effective ACL `admin` on the bucket (no `s3.admin` needed),
    /// or an `s3.admin` of the bucket's organization. A service key never,
    /// not as the owner and not with an ACL `admin` row; an administrator
    /// of another organization never; a bucket policy never (`NeedsPolicy`
    /// is never answered, so a policy Allow cannot grant it); an explicit
    /// ACL deny stops even the owner. Owner decision P19: no STS session,
    /// not even one an owner's or administrator's own key issued.
    #[tokio::test]
    async fn removing_a_legal_hold_needs_admin_rights_on_the_bucket() {
        let db = db();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        checker.refresh_all();
        let membership: Arc<MembershipFn> =
            Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None::<Option<i64>>));
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker.clone(),
            membership,
            [0u8; 32],
            None,
        );
        let alice = key(&db, "user", Some("alice"), S3KeyScope::default());
        let bob = key(&db, "user", Some("bob"), S3KeyScope::default());
        let root = key(&db, "user", Some("root"), S3KeyScope::default());
        let svc = key(&db, "service", None, S3KeyScope::default());
        bucket(&db, "data", "user:alice");
        bucket(&db, "svcb", &svc.subject());
        // A bucket of another organization (the registry names it by a
        // foreign key of the ledger).
        bucket(&db, "theirs", "user:bob");
        db.write()
            .unwrap()
            .execute_batch(
                "INSERT OR IGNORE INTO organizations (org_id, name, slug, created_at) \
                 VALUES ('org-other', 'org-other', 'org-other', datetime('now'));
                 UPDATE s3_buckets SET org_id = 'org-other' WHERE bucket = 'theirs';",
            )
            .unwrap();
        repo::bump_s3_generation();
        let request = |k: &repo::DbS3AccessKey, bucket: &'static str, session: bool| {
            let ak = k.access_key_id.clone();
            let p = &p;
            async move {
                let mut pr = p.lookup_key(&ak).await.unwrap().unwrap().principal;
                if session {
                    pr.session_key = Some(format!("TFS{ak}"));
                    pr.session_name = Some("hold-review".into());
                }
                p.authorize_grant(&AuthzRequest {
                    principal: Some(&pr),
                    operation: "RemoveObjectLegalHold",
                    bucket: Some(bucket),
                    key: Some("x"),
                    prefix: None,
                    bucket_id: None,
                    source_ip: None,
                })
                .await
            }
        };
        let remove = |k: &repo::DbS3AccessKey, bucket: &'static str| request(k, bucket, false);
        let in_session = |k: &repo::DbS3AccessKey, bucket: &'static str| request(k, bucket, true);
        let acl = |subject_type: &str, subject: &str, bucket: &str, effect: &str| {
            repository::resource_permissions::set_with_action(
                &db,
                repo::S3_BUCKET_ACL_TYPE,
                &repo::acl_resource_id(INSTANCE, &format!("id-{bucket}")),
                subject_type,
                subject,
                "admin",
                effect,
            )
            .unwrap();
            repo::bump_s3_generation();
        };
        assert_eq!(op_action("RemoveObjectLegalHold"), "admin");
        assert_eq!(op_action("PutObjectLegalHold"), "write");
        // The owner, a person with read and write rights only.
        assert_eq!(remove(&alice, "data").await.unwrap(), Grant::Allowed);
        // An `s3.admin` of the bucket's organization, without an ACL row.
        assert_eq!(remove(&root, "data").await.unwrap(), Grant::Allowed);
        // Neither through a session their own key issued (P19).
        assert!(matches!(
            in_session(&alice, "data").await,
            Err(tentaflow_s3::Error::AccessDenied(_))
        ));
        assert!(in_session(&root, "data").await.is_err());
        // An `s3.admin` of another organization than the bucket's.
        assert!(remove(&root, "theirs").await.is_err());
        // A reader: refused, and never left to a bucket policy (an Allow in
        // one would otherwise grant it).
        assert!(matches!(
            remove(&bob, "data").await,
            Err(tentaflow_s3::Error::AccessDenied(_))
        ));
        // A user with an ACL `admin` row and no `s3.admin`.
        acl("user", "bob", "data", "allow");
        assert_eq!(remove(&bob, "data").await.unwrap(), Grant::Allowed);
        // A service key: not as the owner of its bucket, not with an ACL
        // `admin` row.
        assert!(remove(&svc, "svcb").await.is_err());
        acl(
            "api_key",
            svc.api_key_uid.as_deref().unwrap(),
            "svcb",
            "allow",
        );
        acl(
            "api_key",
            svc.api_key_uid.as_deref().unwrap(),
            "data",
            "allow",
        );
        assert!(remove(&svc, "svcb").await.is_err());
        assert!(remove(&svc, "data").await.is_err());
        // An explicit deny row is final, for an administrator and the owner.
        acl("user", "root", "data", "deny");
        acl("user", "alice", "data", "deny");
        assert!(remove(&root, "data").await.is_err());
        assert!(remove(&alice, "data").await.is_err());
    }

    /// A key whose scope leaves out the bucket removes no legal hold there,
    /// whatever its user's rights (owner decision P18).
    #[tokio::test]
    async fn removing_a_legal_hold_stays_within_the_key_scope() {
        let db = db();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        checker.refresh_all();
        let membership: Arc<MembershipFn> =
            Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None::<Option<i64>>));
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker.clone(),
            membership,
            [0u8; 32],
            None,
        );
        let scoped = key(
            &db,
            "user",
            Some("alice"),
            S3KeyScope {
                buckets: vec!["other".into()],
                ..S3KeyScope::default()
            },
        );
        bucket(&db, "data", "user:alice");
        let pr = p
            .lookup_key(&scoped.access_key_id)
            .await
            .unwrap()
            .unwrap()
            .principal;
        assert!(p
            .authorize_grant(&AuthzRequest {
                principal: Some(&pr),
                operation: "RemoveObjectLegalHold",
                bucket: Some("data"),
                key: Some("x"),
                prefix: None,
                bucket_id: None,
                source_ip: None,
            })
            .await
            .is_err());
    }

    /// Audit W1, W5, D13 and S3-6-2 N9, W8: a policy may name only users,
    /// groups and keys of this instance's organization (logins compared
    /// exactly), bound to ids that a rename or a new name does not move;
    /// per-parent session revocations reach the platform; the first instance
    /// keys leave an audit row; rotations too close together are refused.
    #[tokio::test]
    async fn policy_principals_revocations_key_audit_and_rotation_limits() {
        use super::super::security;
        let db = db();
        db.write()
            .unwrap()
            .execute_batch("INSERT INTO user_groups (id, name) VALUES ('g1', 'analysts');")
            .unwrap();
        let checker = Arc::new(PermissionChecker::new(db.clone()));
        checker.refresh_all();
        let membership: Arc<MembershipFn> =
            Arc::new(|_: &str, _: &str| Ok::<_, anyhow::Error>(None::<Option<i64>>));
        let p = CorePlatform::new(
            db.clone(),
            INSTANCE.into(),
            "local".into(),
            Some(cipher()),
            checker,
            membership,
            [0u8; 32],
            None,
        );
        let alice = key(&db, "user", Some("alice"), S3KeyScope::default());
        let gone = key(&db, "service", None, S3KeyScope::default());
        repo::s3_key_delete(&db, &gone.access_key_id, Some("root"), None)
            .unwrap()
            .unwrap();
        let org = &alice.org_id;
        let bind = |arn: String, deny: bool| {
            let p = &p;
            async move { p.bind_principals(&[(arn.as_str(), deny)]).await }
        };
        for (known, id) in [
            (
                format!("arn:aws:iam::{org}:user/alice"),
                format!("arn:aws:iam::{org}:user-id/alice"),
            ),
            (
                format!("arn:aws:iam::{org}:group/analysts"),
                format!("arn:aws:iam::{org}:group-id/g1"),
            ),
            (
                format!("arn:aws:iam::{org}:key/{}", alice.access_key_id),
                format!("arn:aws:iam::{org}:key/{}", alice.access_key_id),
            ),
        ] {
            for deny in [true, false] {
                let got = bind(known.clone(), deny)
                    .await
                    .unwrap_or_else(|e| panic!("{known}: {e}"));
                assert_eq!(got.get(&known), Some(&id), "{known}");
            }
        }
        for unknown in [
            format!("arn:aws:iam::{org}:user/Alice"),
            format!("arn:aws:iam::{org}:user/nobody"),
            format!("arn:aws:iam::{org}:group/Analysts"),
            format!("arn:aws:iam::{org}:key/{}", gone.access_key_id),
            format!("arn:aws:iam::{org}:role/alice"),
            "arn:aws:iam::org-other:user/alice".to_string(),
            "arn:aws:iam::org-default".to_string(),
        ] {
            match bind(unknown.clone(), true).await {
                Err(tentaflow_s3::Error::MalformedPolicy(m)) => assert!(m.contains(&unknown)),
                other => panic!("{unknown}: {other:?}"),
            }
        }
        // Audit S3-6-2 N9: an Allow naming a login or a group nobody has
        // yet is refused (whoever takes the name later would inherit it);
        // an Allow of an unknown key grants nothing and stays.
        for waiting in [
            format!("arn:aws:iam::{org}:user/nobody"),
            format!("arn:aws:iam::{org}:group/later"),
        ] {
            assert!(bind(waiting, false).await.is_err());
        }
        let stale = format!("arn:aws:iam::{org}:key/{}", gone.access_key_id);
        assert_eq!(
            bind(stale.clone(), false).await.unwrap().get(&stale),
            Some(&stale)
        );
        // A renamed group keeps its members matched by the binding made
        // before; a new group under the old name does not inherit it.
        let bound = bind(format!("arn:aws:iam::{org}:group/analysts"), true)
            .await
            .unwrap();
        db.write()
            .unwrap()
            .execute_batch(
                "UPDATE user_groups SET name = 'analysts-2027' WHERE id = 'g1';
                 INSERT INTO group_members (group_id, user_id) VALUES ('g1', 'alice');
                 INSERT INTO user_groups (id, name) VALUES ('g2', 'analysts');
                 INSERT INTO group_members (group_id, user_id) VALUES ('g2', 'bob');",
            )
            .unwrap();
        repo::bump_s3_generation();
        let bob = key(&db, "user", Some("bob"), S3KeyScope::default());
        let ids_of = |ak: String| {
            let p = &p;
            async move {
                p.lookup_key(&ak)
                    .await
                    .unwrap()
                    .unwrap()
                    .principal
                    .policy_ids
            }
        };
        let id = bound.values().next().unwrap();
        assert!(ids_of(alice.access_key_id.clone()).await.contains(id));
        assert!(!ids_of(bob.access_key_id.clone()).await.contains(id));

        assert_eq!(
            p.sessions_revoked_until(&alice.access_key_id)
                .await
                .unwrap(),
            0
        );
        let at =
            security::revoke_sessions(&db, INSTANCE, Some(&alice.access_key_id), "root", "local")
                .unwrap();
        assert_eq!(
            p.sessions_revoked_until(&alice.access_key_id)
                .await
                .unwrap(),
            at
        );
        assert_eq!(p.sessions_revoked_until("TFOTHER").await.unwrap(), 0);
        // An unreadable revocation fails closed for its own key: every
        // session of it stamped until the moment of reading is refused. The
        // other keys' revocations still read (audit S3-6-3 N26).
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            &format!("{}{}", security::STS_REVOKED_PREFIX, alice.access_key_id),
            "soon",
            false,
            None,
        )
        .unwrap();
        repo::bump_s3_generation();
        let read_from = chrono::Utc::now().timestamp_millis();
        assert!(
            p.sessions_revoked_until(&alice.access_key_id)
                .await
                .unwrap()
                >= read_from
        );
        assert_eq!(p.sessions_revoked_until("TFOTHER").await.unwrap(), 0);

        let kek = p.kek(None).await.unwrap();
        let sts = p.sts_key(None).await.unwrap();
        let created: Vec<String> = db
            .read()
            .unwrap()
            .prepare(
                "SELECT details FROM audit_log WHERE action = 's3.instance_key.create' ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(created.len(), 2, "{created:?}");
        assert!(created[0].contains(&kek.id) && created[1].contains(&sts.id));
        assert!(created.iter().all(|d| !d.contains("encrypted")));

        // Rotations too close together are refused, checked inside the
        // rotation's transaction (audit S3-6-2 W8).
        let too_soon = |r: anyhow::Result<(String, Vec<String>)>| {
            r.expect_err("rotation accepted")
                .downcast_ref::<security::RotationTooSoon>()
                .is_some()
        };
        assert!(too_soon(security::rotate_kek(
            &db,
            &cipher(),
            INSTANCE,
            "root",
            "local"
        )));
        assert!(too_soon(security::rotate_sts(
            &db,
            &cipher(),
            INSTANCE,
            "root",
            "local"
        )));
        db.write()
            .unwrap()
            .execute(
                "UPDATE s3_instance_keys SET created_at = created_at - ?1 WHERE kind = 'sts'",
                [security::STS_ROTATE_MIN_INTERVAL_MS],
            )
            .unwrap();
        security::rotate_sts(&db, &cipher(), INSTANCE, "root", "local").unwrap();
        assert!(too_soon(security::rotate_kek(
            &db,
            &cipher(),
            INSTANCE,
            "root",
            "local"
        )));
        db.write()
            .unwrap()
            .execute(
                "UPDATE s3_instance_keys SET created_at = created_at - ?1 WHERE kind = 'kek'",
                [security::KEK_ROTATE_MIN_INTERVAL_MS],
            )
            .unwrap();
        security::rotate_kek(&db, &cipher(), INSTANCE, "root", "local").unwrap();
    }

    /// The secret is returned once and kept only sealed: no table but the
    /// secret table holds it in any form, it is not in the audit log or the
    /// ledger capture, and `Debug` of every type that carries it hides it.
    #[test]
    fn secret_stays_out_of_ledger_audit_and_debug() {
        let db = db();
        let (row, secret) = super::super::keys::create(
            &db,
            &cipher(),
            INSTANCE,
            "org-default",
            &spec("service", S3KeyScope::default()),
            &[],
            None,
            "root",
            None,
        )
        .unwrap();
        let (rotated, secret2, _) =
            super::super::keys::rotate(&db, &cipher(), &row, 60, None, "root", None).unwrap();
        let conn = db.read().unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for table in tables {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
            let n = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(r) = rows.next().unwrap() {
                for i in 0..n {
                    let text = match r.get_ref(i).unwrap() {
                        rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) => {
                            String::from_utf8_lossy(t).into_owned()
                        }
                        _ => continue,
                    };
                    for s in [secret.as_str(), secret2.as_str()] {
                        assert!(!text.contains(s), "secret found in table {table}");
                    }
                }
            }
        }
        drop(conn);
        let response = tentaflow_protocol::s3::S3Payload::KeyRotateResponse {
            instance_id: INSTANCE.into(),
            key: super::super::keys::to_info(&rotated),
            secret: tentaflow_protocol::s3::S3Secret(secret2.to_string()),
            old_expires_at_ms: 0,
        };
        let shown = format!(
            "{response:?} {rotated:?} {:?}",
            repo::s3_secret_get(&db, &rotated.access_key_id).unwrap()
        );
        assert!(!shown.contains(secret2.as_str()));
    }
}
