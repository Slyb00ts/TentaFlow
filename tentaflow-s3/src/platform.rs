//! Boundary to the host application (`tentaflow-core/src/s3/` in S3-2).
//!
//! The engine never reads TentaFlow tables itself: access keys, authorization
//! and the bucket registry come through this trait. [`StaticPlatform`] is a
//! small in-crate implementation (keys from configuration, registry in a JSON
//! file on the volume) for tests and the development server.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::forward::{ForwardRequest, Forwarded, Placement};
use crate::search::{Asked, Found, Place};
use crate::store::lock::BucketConfig;
use crate::store::quota::{QuotaAlert, QuotaLimits, QuotaScope};

/// Who signed a request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub access_key: String,
    /// Stable owner id, used as bucket owner and in listings.
    pub owner_id: String,
    pub display_name: String,
    /// The names a bucket policy may give this caller (plan §7.4):
    /// `arn:aws:iam::<org>:user/<login>`, `arn:aws:iam::<org>:group/<name>`,
    /// `arn:aws:iam::<org>:key/<access key>`.
    #[serde(default)]
    pub policy_ids: Vec<String>,
    /// Set when the request was signed with STS session credentials: the
    /// temporary access key; `access_key` is then the parent key's.
    #[serde(default)]
    pub session_key: Option<String>,
    /// `RoleSessionName` of that session (audit entries name it, P11).
    #[serde(default)]
    pub session_name: Option<String>,
    /// The host's organization the caller acts in, when the host has
    /// several; a new bucket records it.
    #[serde(default)]
    pub tenant: Option<String>,
}

impl Principal {
    /// The caller of an unsigned request a bucket policy let through.
    pub fn anonymous() -> Self {
        Self {
            access_key: String::new(),
            owner_id: ANONYMOUS_OWNER.to_string(),
            display_name: "anonymous".to_string(),
            policy_ids: Vec::new(),
            session_key: None,
            session_name: None,
            tenant: None,
        }
    }

    pub fn is_anonymous(&self) -> bool {
        self.access_key.is_empty() && self.owner_id == ANONYMOUS_OWNER
    }
}

/// Owner id of anonymous callers (never a bucket owner).
pub const ANONYMOUS_OWNER: &str = "anonymous";

/// What identity-based rights say about a request (plan §7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    /// The caller's own rights (owner, ACL, key scope) allow it.
    Allowed,
    /// They do not, but nothing forbids it either: an Allow of the bucket
    /// policy may grant it.
    NeedsPolicy,
}

/// A 256-bit key of the instance: a KEK wrapping data keys (SSE-S3) or the
/// key of STS sessions. Shared by every node of the instance.
#[derive(Clone)]
pub struct InstanceKey {
    pub id: String,
    pub key: crate::store::sse::KeyBytes,
}

impl std::fmt::Debug for InstanceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// Instance-wide security settings (plan §7.4, §7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecuritySettings {
    /// "Blokuj dostęp publiczny": every bucket behaves as if all four Public
    /// Access Block flags were set. On by default.
    pub block_public_access: bool,
    /// STS AssumeRole answers (decision: on by default; sessions never
    /// exceed the parent key's rights).
    pub sts_enabled: bool,
    /// Longest STS session, seconds (900 ..= 43200). Applies to sessions
    /// already issued as well: lowering it ends the older ones.
    pub sts_max_session_secs: u32,
    /// Sessions issued at or before this instant (ms) are refused: set when
    /// STS is switched on or off and by "revoke all sessions", so a
    /// re-enabled STS never revives an old token. Not part of the stored
    /// settings: the host keeps it apart and only moves it forward (audit
    /// S3-6-2 N10), so a settings change made from an older copy never
    /// lowers it.
    #[serde(skip)]
    pub sts_not_before_ms: i64,
}

pub const STS_MIN_SESSION_SECS: u32 = 900;
pub const STS_MAX_SESSION_SECS: u32 = 43_200;

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            block_public_access: true,
            sts_enabled: true,
            sts_max_session_secs: STS_MAX_SESSION_SECS,
            sts_not_before_ms: 0,
        }
    }
}

impl SecuritySettings {
    /// Refuses values outside the documented ranges.
    pub fn validate(&self) -> Result<()> {
        if !(STS_MIN_SESSION_SECS..=STS_MAX_SESSION_SECS).contains(&self.sts_max_session_secs) {
            return Err(Error::InvalidArgument(format!(
                "the longest STS session must be between {STS_MIN_SESSION_SECS} and {STS_MAX_SESSION_SECS} seconds"
            )));
        }
        Ok(())
    }
}

/// Secret and identity behind an access key. The secret never leaves the engine.
#[derive(Clone)]
pub struct KeyEntry {
    pub secret: String,
    pub principal: Principal,
}

impl std::fmt::Debug for KeyEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyEntry")
            .field("principal", &self.principal)
            .finish_non_exhaustive()
    }
}

/// One authorization question: may `principal` run `operation` on `bucket`/`key`.
#[derive(Debug)]
pub struct AuthzRequest<'a> {
    pub principal: Option<&'a Principal>,
    /// S3 operation name, e.g. `PutObject`.
    pub operation: &'a str,
    pub bucket: Option<&'a str>,
    pub key: Option<&'a str>,
    /// `prefix` query parameter of a listing (ListObjects, ListObjectsV2,
    /// ListObjectVersions, ListMultipartUploads), for prefix-scoped keys.
    pub prefix: Option<&'a str>,
    /// Id of the bucket the engine holds under `bucket`; `None` = it holds
    /// none. A platform whose registry names another bucket answers
    /// `NoSuchBucket`: the rights it knows are not for this one.
    pub bucket_id: Option<&'a str>,
    /// The client's address, for keys that may be used from some only;
    /// `None` = not known.
    pub source_ip: Option<std::net::IpAddr>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketRecord {
    pub name: String,
    /// Random 128-bit id naming the bucket's database and data directory.
    pub bucket_id: String,
    pub owner_id: String,
    pub created_ms: i64,
    /// Plan decision P4: only a bucket the host marked as an archive without
    /// personal data may hold COMPLIANCE retention (it cannot be shortened,
    /// so it would block erasure under GDPR art. 17).
    #[serde(default)]
    pub compliance_archive: bool,
    /// The host's organization the bucket belongs to (its creator's), kept
    /// in the bucket's database so a bucket registered again from the
    /// volume stays in it.
    #[serde(default)]
    pub tenant: Option<String>,
}

/// A security-relevant change for the host's main audit log (not the access
/// log): GOVERNANCE bypass, retention and legal hold changes. Entries of
/// bucket changes pass through the bucket's audit outbox (stored as JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    /// E.g. `s3.lock.bypass`, `s3.retention.change`, `s3.legal_hold.set`.
    pub action: String,
    pub principal: Option<Principal>,
    pub bucket: String,
    pub key: Option<String>,
    pub version_id: Option<String>,
    /// Action-specific details (old and new retention, reason).
    pub details: serde_json::Value,
}

/// Where a queued audit entry comes from (audit S3-6-5 N39): its bucket and
/// its number there, both covered by the seal. Numbers of one bucket follow
/// one another without gaps.
#[derive(Debug, Clone, Copy)]
pub struct OutboxEntry<'a> {
    pub bucket_id: &'a str,
    pub seq: i64,
    /// Hex seal of the entry; `None` = it did not check, the event says so.
    pub seal: Option<&'a str>,
}

/// One served request, for the host's access log (plan §7.8). Recorded after
/// the response body ended or the connection dropped it.
#[derive(Debug, Clone)]
pub struct AccessRecord {
    pub time_ms: i64,
    pub request_id: String,
    /// From the request's credential, also when the signature failed.
    pub access_key: Option<String>,
    /// Set once the key was found (`Principal::owner_id`).
    pub owner_id: Option<String>,
    /// s3s operation name; `None` when the request never got that far.
    pub operation: Option<String>,
    pub bucket: Option<String>,
    pub key: Option<String>,
    pub status: u16,
    /// S3 error code of an error response.
    pub error_code: Option<String>,
    /// Declared body length (`x-amz-decoded-content-length` or `Content-Length`).
    pub bytes_in: u64,
    /// Response body bytes actually sent.
    pub bytes_out: u64,
    pub duration_us: u64,
    pub remote_ip: Option<std::net::IpAddr>,
    pub user_agent: Option<String>,
    /// STS session requests: the parent key the session acts for (the
    /// record's `access_key` is the session key).
    pub session_parent: Option<String>,
    /// `RoleSessionName` of the session.
    pub session_name: Option<String>,
    /// AssumeRole: the session key it issued.
    pub session_issued: Option<String>,
    /// Node that took the request and passed it to this one, the bucket's
    /// home; `remote_ip` is still the caller's address.
    pub forwarded_by: Option<String>,
    /// Number of the work the request was made for, when the client told one
    /// (`x-amzn-trace-id`): 32 hexadecimal digits. The client's own word, as
    /// the user agent.
    pub trace: Option<String>,
}

/// What [`Platform::withdraw_orphan`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrphanWithdrawal {
    /// A registration waited for its name and is gone now.
    Withdrawn,
    /// Nobody registered the bucket.
    Unknown,
    /// The bucket has its name: it is live, and its files stay.
    Registered,
}

#[async_trait]
pub trait Platform: Send + Sync + 'static {
    /// Key lookup for signature verification; `None` = unknown key.
    async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>>;

    /// Access key and secret for requests the engine makes for this caller
    /// (`Principal::owner_id`) on its own, long after the caller asked for it
    /// ([`crate::carry`]). `None` = the caller has no rights here any more.
    async fn key_of(
        &self,
        _owner_id: &str,
    ) -> Result<Option<(String, zeroize::Zeroizing<String>)>> {
        Ok(None)
    }

    /// `Ok(())` allows, `Err(Error::AccessDenied)` denies.
    async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()>;

    /// The buckets of this node.
    async fn list_buckets(&self) -> Result<Vec<BucketRecord>>;
    /// The buckets of every node of the instance, for ListBuckets.
    async fn list_all_buckets(&self) -> Result<Vec<BucketRecord>> {
        self.list_buckets().await
    }
    async fn get_bucket(&self, name: &str) -> Result<Option<BucketRecord>>;
    /// Registers a new bucket. Fails with `BucketAlreadyOwnedByYou` /
    /// `BucketAlreadyExists` when the name is taken.
    async fn create_bucket(&self, record: BucketRecord) -> Result<()>;
    /// Removes the registration of the bucket `bucket_id` kept here under
    /// `name`. The name may have gone to another bucket since the engine
    /// opened this one: any other registration stays and the delete fails
    /// with `OperationAborted`.
    async fn delete_bucket(&self, name: &str, bucket_id: &str) -> Result<()>;
    /// Takes back a registration of `bucket_id` that waits for its name, so
    /// the bucket's files may go (an orphan removed by hand). A registration
    /// that has its name is never touched. The default knows no waiting
    /// registrations.
    async fn withdraw_orphan(&self, bucket_id: &str) -> Result<OrphanWithdrawal> {
        let live = self.list_buckets().await?;
        Ok(if live.iter().any(|b| b.bucket_id == bucket_id) {
            OrphanWithdrawal::Registered
        } else {
            OrphanWithdrawal::Unknown
        })
    }
    /// Registers a bucket found on this node's volume again under its own id
    /// (restore, owner decision P12) and returns the registration as stored.
    /// The default registers it like a new bucket. A host that keeps
    /// registrations of other nodes refuses an id or a name registered
    /// anywhere (audit S3-6-3 N24, review W15): the bucket may be live on
    /// another node. `moved_from` names the node the caller confirmed the
    /// bucket moves from; a host without nodes ignores it.
    async fn adopt_bucket(
        &self,
        record: BucketRecord,
        _principal: Option<&Principal>,
        _moved_from: Option<&str>,
    ) -> Result<BucketRecord> {
        self.create_bucket(record.clone()).await?;
        Ok(record)
    }

    /// Read-only: the refusal [`Platform::adopt_bucket`] would give for
    /// `record` now, asked before the engine opens the orphan's database
    /// as a writer, so a refused adoption changes nothing on the volume
    /// (audit S3-6-4 N35). The adoption decides again. The default refuses
    /// a name registered here.
    async fn check_adopt(&self, record: &BucketRecord, _moved_from: Option<&str>) -> Result<()> {
        if self.get_bucket(&record.name).await?.is_some() {
            return Err(Error::BucketAlreadyExists);
        }
        Ok(())
    }

    /// 32 random bytes of this node's installation of the instance, never
    /// shared: they seal the audit entries queued in the bucket databases.
    fn node_secret(&self) -> [u8; 32];

    /// Keys sealing the listing continuation tokens, shared by every node
    /// of the instance, the one for new tokens first.
    async fn listing_keys(&self) -> Result<Vec<[u8; 32]>>;

    /// Where the requests of this bucket are served. Asked for every
    /// request that names a bucket, so a host answers from memory. `Here`
    /// also for a bucket nobody knows.
    async fn placement(&self, _bucket: &str) -> Result<Placement> {
        Ok(Placement::Here)
    }

    /// Where a bucket that does not exist yet is made when a client creates
    /// it.
    async fn place_new_bucket(&self, _bucket: &str) -> Result<Placement> {
        Ok(Placement::Here)
    }

    /// Passes a request on to the bucket's home node and its answer back,
    /// both bodies as streams. Never called for a request another node
    /// forwarded here. An error means no answer came: nothing is known
    /// about what the other node did.
    async fn forward(&self, node: &str, _request: ForwardRequest) -> Result<Forwarded> {
        Err(Error::NodeUnavailable(format!(
            "node {node} cannot be reached from here"
        )))
    }

    /// Looks for files in the host's index, the newest first, at most `limit`
    /// after the place `after`. Rights are not its matter: the engine asks
    /// about every file it names ([`crate::search`]).
    async fn find_files(
        &self,
        _asked: &Asked<'_>,
        _after: Option<Place>,
        _limit: usize,
    ) -> Result<Found> {
        Err(Error::NotImplemented(
            "This store keeps no index of its files.".into(),
        ))
    }

    /// The other nodes that keep buckets of the instance: a search asks them
    /// as well.
    async fn other_hosts(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    /// Room for one more access record. `false` = the log is full and the
    /// request is refused with 503 instead of being served unlogged.
    fn access_admit(&self) -> bool;

    /// Called exactly once per admitted request. Must not block.
    fn record_access(&self, rec: AccessRecord);

    /// Concurrent requests one access key may have in flight; 0 = no limit.
    fn max_requests_per_key(&self) -> usize;

    /// Writes an entry to the host's main audit log. An error fails the
    /// operation that needed the entry (a GOVERNANCE bypass is never done
    /// unrecorded).
    async fn audit(&self, ev: AuditEvent) -> Result<()> {
        tracing::info!(
            action = %ev.action,
            bucket = %ev.bucket,
            key = ev.key.as_deref().unwrap_or("-"),
            version_id = ev.version_id.as_deref().unwrap_or("-"),
            principal = ev.principal.as_ref().map(|p| p.owner_id.as_str()).unwrap_or("-"),
            details = %ev.details,
            "s3 audit"
        );
        Ok(())
    }

    /// Writes an entry a bucket queued in its outbox, like
    /// [`Platform::audit`]. A host that remembers the last entry of each
    /// bucket notices one that never came, or came twice
    /// ([`OutboxEntry`]).
    async fn audit_queued(&self, _entry: OutboxEntry<'_>, ev: AuditEvent) -> Result<()> {
        self.audit(ev).await
    }

    /// The bucket settings changed (versioning, Object Lock, tags); the
    /// bucket database is authoritative, the host keeps a copy for its
    /// console and replication. Called after the change committed, with the
    /// bucket that was changed: its name may belong to another one by now.
    async fn bucket_updated(
        &self,
        _bucket: &BucketRecord,
        _config: &BucketConfig,
        _principal: Option<&Principal>,
    ) -> Result<()> {
        Ok(())
    }

    /// Identity-based rights with room for the bucket policy: like
    /// [`Platform::authorize`], but a caller who lacks rights only because
    /// it does not own the bucket (and no ACL names it) gets
    /// [`Grant::NeedsPolicy`] instead of a denial. Restrictions that a bucket
    /// policy must not lift (key scope, disabled key) still deny. The default
    /// grants nothing beyond `authorize`.
    async fn authorize_grant(&self, req: &AuthzRequest<'_>) -> Result<Grant> {
        self.authorize(req).await.map(|()| Grant::Allowed)
    }

    /// May this caller read, replace and delete a bucket policy even when the
    /// policy denies it (lockout protection, plan §7.4)? Instance
    /// administrators only.
    async fn is_policy_admin(&self, _principal: &Principal) -> bool {
        false
    }

    /// Binds the principals a new bucket policy names (`arn:aws:iam::...`
    /// forms, the parser checked their syntax; `true` = a Deny names it) to
    /// the ids `Principal::policy_ids` carry: a `user/` or `group/` name to
    /// the immutable id of that account or group, so a rename keeps the
    /// policy's meaning and a name created later inherits nothing (audit
    /// S3-6-2 N9). A principal this instance does not know is refused with
    /// `MalformedPolicy`: a Deny naming it would deny nobody, an Allow of a
    /// login or group would wait for someone to take the name. An Allow of
    /// an unknown key (random ids, never reused) grants nothing and stays.
    /// The default binds every name to itself.
    async fn bind_principals(
        &self,
        principals: &[(&str, bool)],
    ) -> Result<std::collections::BTreeMap<String, String>> {
        Ok(principals
            .iter()
            .map(|(p, _)| (p.to_string(), p.to_string()))
            .collect())
    }

    /// STS sessions of this parent key issued at or before this instant
    /// (ms) are refused ("revoke the sessions of this key"); 0 = none.
    /// Instance-wide revocation is [`SecuritySettings::sts_not_before_ms`].
    async fn sessions_revoked_until(&self, _parent: &str) -> Result<i64> {
        Ok(0)
    }

    /// The KEK with this id, or the current one (`None`; created when the
    /// instance has none yet). An unknown id is an error: data whose key is
    /// gone is never served as anything else.
    async fn kek(&self, id: Option<&str>) -> Result<InstanceKey>;

    /// The STS key with this id, or the current one (`None`).
    async fn sts_key(&self, id: Option<&str>) -> Result<InstanceKey>;

    /// Instance-wide security settings.
    fn security(&self) -> SecuritySettings {
        SecuritySettings::default()
    }

    /// Which of these files of `bucket` something beyond the store names, a
    /// table of the host for one, and what does: their time does not take
    /// them away ([`crate::carry`]). An error keeps every file of the pass.
    async fn named_elsewhere(
        &self,
        _bucket: &str,
        _keys: &[String],
    ) -> Result<HashMap<String, String>> {
        Ok(HashMap::new())
    }

    /// The quotas a write to `bucket` falls under (its own, its project's,
    /// the instance's), each with the buckets it sums. Empty = no quota.
    async fn quota_scopes(&self, _bucket: &str) -> Result<Vec<QuotaScope>> {
        Ok(Vec::new())
    }

    /// A soft threshold (80 or 90 percent) was crossed upward. Must not block.
    fn quota_alert(&self, alert: &QuotaAlert) {
        tracing::warn!(
            scope = %alert.scope.id,
            percent = alert.percent,
            used_bytes = alert.used_bytes,
            used_objects = alert.used_objects,
            "s3 quota threshold crossed"
        );
    }
}

/// Configuration-backed platform: fixed keys, every signed request allowed,
/// bucket registry persisted as JSON, instance keys (KEKs, STS) in a JSON
/// file next to it (development only: in plain, unlike the host's sealed
/// `s3_instance_keys`).
pub struct StaticPlatform {
    keys: HashMap<String, KeyEntry>,
    registry_path: Option<PathBuf>,
    buckets: RwLock<HashMap<String, BucketRecord>>,
    token_key: [u8; 32],
    compliance_archives: bool,
    bucket_quotas: HashMap<String, QuotaLimits>,
    instance_keys: parking_lot::Mutex<StaticKeys>,
    security: RwLock<SecuritySettings>,
    revoked_sessions: RwLock<HashMap<String, i64>>,
    audit_fails: std::sync::atomic::AtomicBool,
    keks_unreadable: std::sync::atomic::AtomicBool,
    registry_fails: std::sync::atomic::AtomicBool,
    /// `(bucket, key)` and what names the file beyond the store.
    named: parking_lot::Mutex<HashMap<(String, String), String>>,
    named_fails: std::sync::atomic::AtomicBool,
    /// The latest audit entries, newest last (at most [`AUDIT_KEPT`]).
    audited: parking_lot::Mutex<std::collections::VecDeque<AuditEvent>>,
}

/// Audit entries a [`StaticPlatform`] keeps for inspection.
const AUDIT_KEPT: usize = 1000;

/// Instance keys of a [`StaticPlatform`]; the last of each list is current.
#[derive(Default, Serialize, Deserialize)]
struct StaticKeys {
    kek: Vec<(String, String)>,
    sts: Vec<(String, String)>,
}

fn decode_key(id: &str, hex_key: &str) -> Result<InstanceKey> {
    let raw = hex::decode(hex_key)
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .ok_or_else(|| Error::Internal(format!("instance key {id} is unreadable")))?;
    Ok(InstanceKey {
        id: id.to_string(),
        key: crate::store::sse::KeyBytes::new(raw),
    })
}

impl StaticPlatform {
    /// `keys`: `(access_key, secret)` pairs; each key is its own owner.
    pub fn new(
        keys: impl IntoIterator<Item = (String, String)>,
        registry_path: Option<PathBuf>,
    ) -> Result<Self> {
        let keys = keys
            .into_iter()
            .map(|(ak, sk)| {
                let principal = Principal {
                    access_key: ak.clone(),
                    owner_id: ak.clone(),
                    display_name: ak.clone(),
                    policy_ids: vec![format!("arn:aws:iam::{ak}:root")],
                    session_key: None,
                    session_name: None,
                    tenant: None,
                };
                (
                    ak,
                    KeyEntry {
                        secret: sk,
                        principal,
                    },
                )
            })
            .collect();
        let buckets = match &registry_path {
            Some(p) if p.exists() => {
                let list: Vec<BucketRecord> =
                    serde_json::from_slice(&std::fs::read(p)?).map_err(|e| {
                        Error::Internal(format!("bucket registry {}: {e}", p.display()))
                    })?;
                list.into_iter().map(|b| (b.name.clone(), b)).collect()
            }
            _ => HashMap::new(),
        };
        // Kept next to the registry, so a restart keeps continuation tokens
        // and the seals of queued audit entries valid.
        let token_path = registry_path
            .as_ref()
            .map(|p| p.with_file_name("token.key"));
        let stored = token_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|h| hex::decode(h.trim()).ok())
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
        let token_key = match stored {
            Some(k) => k,
            None => {
                let mut k = [0u8; 32];
                getrandom::fill(&mut k).map_err(|e| Error::Internal(e.to_string()))?;
                if let Some(p) = &token_path {
                    // The devserver keeps its registry inside a volume the
                    // engine has not made yet.
                    if let Some(dir) = p.parent() {
                        std::fs::create_dir_all(dir)?;
                    }
                    write_atomic(p, hex::encode(k).as_bytes())?;
                }
                k
            }
        };
        let instance_keys = match registry_path
            .as_ref()
            .map(|p| p.with_file_name("keys.json"))
        {
            Some(p) if p.exists() => serde_json::from_slice(&std::fs::read(&p)?)
                .map_err(|e| Error::Internal(format!("instance keys {}: {e}", p.display())))?,
            _ => StaticKeys::default(),
        };
        Ok(Self {
            keys,
            registry_path,
            buckets: RwLock::new(buckets),
            token_key,
            compliance_archives: true,
            bucket_quotas: HashMap::new(),
            instance_keys: parking_lot::Mutex::new(instance_keys),
            security: RwLock::new(SecuritySettings::default()),
            revoked_sessions: RwLock::new(HashMap::new()),
            audit_fails: std::sync::atomic::AtomicBool::new(false),
            keks_unreadable: std::sync::atomic::AtomicBool::new(false),
            registry_fails: std::sync::atomic::AtomicBool::new(false),
            named: Default::default(),
            named_fails: std::sync::atomic::AtomicBool::new(false),
            audited: Default::default(),
        })
    }

    /// The audit entries written so far (the latest [`AUDIT_KEPT`]).
    pub fn audited(&self) -> Vec<AuditEvent> {
        self.audited.lock().iter().cloned().collect()
    }

    /// Makes every audit entry fail (tests of "never unrecorded").
    pub fn fail_audit(&self, on: bool) {
        self.audit_fails
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Says that something beyond the store names the file, or no longer.
    pub fn name_elsewhere(&self, bucket: &str, key: &str, by: Option<&str>) {
        let at = (bucket.to_string(), key.to_string());
        let mut named = self.named.lock();
        match by {
            Some(by) => named.insert(at, by.to_string()),
            None => named.remove(&at),
        };
    }

    /// Makes every question about files named elsewhere fail.
    pub fn fail_named(&self, on: bool) {
        self.named_fails
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Makes every registration change fail (tests of a registry that is
    /// down or refuses).
    pub fn fail_registry(&self, on: bool) {
        self.registry_fails
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    fn registry_up(&self) -> Result<()> {
        if self
            .registry_fails
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::Internal("the bucket registry is unavailable".into()));
        }
        Ok(())
    }

    /// Makes every KEK unreadable, as on a node whose key rows do not open
    /// (tests of "never in plain text").
    pub fn fail_keks(&self, on: bool) {
        self.keks_unreadable
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Instance security settings (development server flags, tests).
    pub fn with_security(self, s: SecuritySettings) -> Self {
        *self.security.write() = s;
        self
    }

    pub fn set_security(&self, s: SecuritySettings) {
        *self.security.write() = s;
    }

    /// Makes a new KEK current (tests of the KEK rotation); returns its id.
    pub fn rotate_kek(&self) -> Result<String> {
        let mut g = self.instance_keys.lock();
        let id = self.new_key(&mut g, true)?;
        Ok(id)
    }

    /// Makes a new STS key current; sessions of the older ones are refused.
    pub fn rotate_sts(&self) -> Result<String> {
        let mut g = self.instance_keys.lock();
        let id = self.new_key(&mut g, false)?;
        Ok(id)
    }

    /// Revokes the STS sessions issued until now: of one parent key, or all
    /// of them (`None`).
    pub fn revoke_sessions(&self, parent: Option<&str>, now_ms: i64) {
        match parent {
            Some(p) => {
                self.revoked_sessions.write().insert(p.to_string(), now_ms);
            }
            None => self.security.write().sts_not_before_ms = now_ms,
        }
    }

    fn new_key(&self, g: &mut StaticKeys, kek: bool) -> Result<String> {
        let mut k = [0u8; 32];
        getrandom::fill(&mut k).map_err(|e| Error::Internal(e.to_string()))?;
        let id = if kek {
            format!("kek-{}", crate::store::volume::random_hex(8))
        } else {
            crate::sts::new_key_id()?
        };
        let list = if kek { &mut g.kek } else { &mut g.sts };
        list.push((id.clone(), hex::encode(k)));
        if let Some(p) = self
            .registry_path
            .as_ref()
            .map(|p| p.with_file_name("keys.json"))
        {
            let bytes = serde_json::to_vec(&*g).map_err(|e| Error::Internal(e.to_string()))?;
            write_atomic(&p, &bytes)?;
        }
        Ok(id)
    }

    fn instance_key(&self, kek: bool, id: Option<&str>) -> Result<InstanceKey> {
        let mut g = self.instance_keys.lock();
        let list = if kek { &g.kek } else { &g.sts };
        let found = match id {
            Some(id) => list.iter().find(|(i, _)| i == id).cloned(),
            None => list.last().cloned(),
        };
        match (found, id) {
            (Some((i, k)), _) => decode_key(&i, &k),
            (None, Some(id)) => Err(Error::Internal(format!("unknown instance key {id}"))),
            (None, None) => {
                let id = self.new_key(&mut g, kek)?;
                let list = if kek { &g.kek } else { &g.sts };
                let (i, k) = list
                    .iter()
                    .find(|(i, _)| *i == id)
                    .cloned()
                    .expect("just added");
                decode_key(&i, &k)
            }
        }
    }

    /// Whether new buckets may hold COMPLIANCE retention (plan decision P4).
    /// On by default: the development server and the conformance suites
    /// hold no personal data; the host (`tentaflow-core`) marks buckets one
    /// by one instead.
    pub fn with_compliance_archives(mut self, on: bool) -> Self {
        self.compliance_archives = on;
        self
    }

    /// A quota on one bucket (development server `--bucket-quota`, tests).
    pub fn with_bucket_quota(mut self, bucket: &str, limits: QuotaLimits) -> Self {
        self.bucket_quotas.insert(bucket.to_string(), limits);
        self
    }

    fn persist(&self, buckets: &HashMap<String, BucketRecord>) -> Result<()> {
        let Some(path) = &self.registry_path else {
            return Ok(());
        };
        let mut list: Vec<&BucketRecord> = buckets.values().collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        let bytes = serde_json::to_vec_pretty(&list).map_err(|e| Error::Internal(e.to_string()))?;
        write_atomic(path, &bytes)
    }
}

/// Write-then-rename with `fsync` of file and directory.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        crate::store::volume::fsync_dir(dir)?;
    }
    Ok(())
}

#[async_trait]
impl Platform for StaticPlatform {
    async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>> {
        Ok(self.keys.get(access_key).cloned())
    }

    async fn key_of(&self, owner_id: &str) -> Result<Option<(String, zeroize::Zeroizing<String>)>> {
        let mut keys = self.keys.values();
        let own = keys.find(|k| k.principal.owner_id == owner_id);
        Ok(own.map(|k| (k.principal.access_key.clone(), k.secret.clone().into())))
    }

    async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()> {
        match req.principal {
            Some(_) => Ok(()),
            None => Err(Error::AccessDenied("anonymous access is disabled".into())),
        }
    }

    async fn list_buckets(&self) -> Result<Vec<BucketRecord>> {
        let mut v: Vec<BucketRecord> = self.buckets.read().values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    async fn get_bucket(&self, name: &str) -> Result<Option<BucketRecord>> {
        Ok(self.buckets.read().get(name).cloned())
    }

    async fn create_bucket(&self, mut record: BucketRecord) -> Result<()> {
        self.registry_up()?;
        record.compliance_archive = self.compliance_archives;
        let mut g = self.buckets.write();
        if let Some(existing) = g.get(&record.name) {
            return Err(if existing.owner_id == record.owner_id {
                Error::BucketAlreadyOwnedByYou
            } else {
                Error::BucketAlreadyExists
            });
        }
        g.insert(record.name.clone(), record);
        self.persist(&g)
    }

    async fn adopt_bucket(
        &self,
        mut record: BucketRecord,
        _principal: Option<&Principal>,
        _moved_from: Option<&str>,
    ) -> Result<BucketRecord> {
        self.registry_up()?;
        record.compliance_archive = self.compliance_archives;
        let mut g = self.buckets.write();
        if g.contains_key(&record.name) || g.values().any(|b| b.bucket_id == record.bucket_id) {
            return Err(Error::BucketAlreadyExists);
        }
        g.insert(record.name.clone(), record.clone());
        self.persist(&g)?;
        Ok(record)
    }

    async fn check_adopt(&self, record: &BucketRecord, _moved_from: Option<&str>) -> Result<()> {
        let g = self.buckets.read();
        if g.contains_key(&record.name) || g.values().any(|b| b.bucket_id == record.bucket_id) {
            return Err(Error::BucketAlreadyExists);
        }
        Ok(())
    }

    async fn delete_bucket(&self, name: &str, bucket_id: &str) -> Result<()> {
        self.registry_up()?;
        let mut g = self.buckets.write();
        match g.get(name) {
            None => return Err(Error::NoSuchBucket),
            Some(b) if b.bucket_id != bucket_id => {
                return Err(Error::OperationAborted(format!(
                    "the name {name} belongs to another bucket now"
                )))
            }
            Some(_) => {
                g.remove(name);
            }
        }
        self.persist(&g)
    }

    fn node_secret(&self) -> [u8; 32] {
        self.token_key
    }

    async fn listing_keys(&self) -> Result<Vec<[u8; 32]>> {
        Ok(vec![self.token_key])
    }

    fn access_admit(&self) -> bool {
        true
    }

    fn record_access(&self, rec: AccessRecord) {
        tracing::debug!(
            request_id = %rec.request_id,
            op = rec.operation.as_deref().unwrap_or("-"),
            bucket = rec.bucket.as_deref().unwrap_or("-"),
            status = rec.status,
            bytes_in = rec.bytes_in,
            bytes_out = rec.bytes_out,
            duration_us = rec.duration_us,
            "s3 request"
        );
    }

    fn max_requests_per_key(&self) -> usize {
        0
    }

    /// The development server has no administrator roles: every key may
    /// manage bucket policies.
    async fn is_policy_admin(&self, principal: &Principal) -> bool {
        !principal.is_anonymous() && principal.session_key.is_none()
    }

    async fn audit(&self, ev: AuditEvent) -> Result<()> {
        if self.audit_fails.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Internal("the audit log is unavailable".into()));
        }
        tracing::info!(
            action = %ev.action,
            bucket = %ev.bucket,
            key = ev.key.as_deref().unwrap_or("-"),
            principal = ev.principal.as_ref().map(|p| p.owner_id.as_str()).unwrap_or("-"),
            details = %ev.details,
            "s3 audit"
        );
        let mut kept = self.audited.lock();
        if kept.len() == AUDIT_KEPT {
            kept.pop_front();
        }
        kept.push_back(ev);
        Ok(())
    }

    /// The callers of this platform are its keys, `arn:aws:iam::<key>:root`;
    /// their names never change, so each binds to itself.
    async fn bind_principals(
        &self,
        principals: &[(&str, bool)],
    ) -> Result<std::collections::BTreeMap<String, String>> {
        let mut out = std::collections::BTreeMap::new();
        for (p, deny) in principals {
            let known = self
                .keys
                .values()
                .any(|k| k.principal.policy_ids.iter().any(|id| id == p));
            if !known && (*deny || crate::policy::needs_binding(p)) {
                return Err(Error::MalformedPolicy(format!(
                    "the policy names {p}, which is not a principal of this instance"
                )));
            }
            out.insert(p.to_string(), p.to_string());
        }
        Ok(out)
    }

    async fn sessions_revoked_until(&self, parent: &str) -> Result<i64> {
        Ok(self
            .revoked_sessions
            .read()
            .get(parent)
            .copied()
            .unwrap_or(0))
    }

    async fn kek(&self, id: Option<&str>) -> Result<InstanceKey> {
        if self
            .keks_unreadable
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::Internal("the instance KEK does not open".into()));
        }
        self.instance_key(true, id)
    }

    async fn sts_key(&self, id: Option<&str>) -> Result<InstanceKey> {
        self.instance_key(false, id)
    }

    fn security(&self) -> SecuritySettings {
        *self.security.read()
    }

    async fn quota_scopes(&self, bucket: &str) -> Result<Vec<QuotaScope>> {
        Ok(self
            .bucket_quotas
            .get(bucket)
            .map(|l| QuotaScope {
                id: format!("bucket:{bucket}"),
                limits: *l,
                buckets: vec![bucket.to_string()],
            })
            .into_iter()
            .collect())
    }

    async fn named_elsewhere(
        &self,
        bucket: &str,
        keys: &[String],
    ) -> Result<HashMap<String, String>> {
        if self.named_fails.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Internal("nobody says what is named".into()));
        }
        let named = self.named.lock();
        let by = |key: &String| named.get(&(bucket.to_string(), key.clone()));
        let found = keys
            .iter()
            .filter_map(|k| Some((k.clone(), by(k)?.clone())));
        Ok(found.collect())
    }
}
