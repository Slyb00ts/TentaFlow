//! Authorization of one request (plan §7.4): the caller's own rights from
//! the platform, the session policy of an STS session, the bucket policy and
//! the Public Access Block, always in this order and in one place.
//!
//! - An explicit Deny of the bucket policy wins over everything, the bucket
//!   owner included; only an instance administrator may still read, replace
//!   or delete that policy (lockout protection).
//! - An STS session may do only what both its parent key and its session
//!   policy allow (no bucket policy lifts a session policy).
//! - An Allow of the bucket policy grants what the caller's own rights lack
//!   ([`Grant::NeedsPolicy`]); statements open to everyone (`Principal: "*"`)
//!   grant nothing while RestrictPublicBuckets is in force (the instance
//!   switch "Blokuj dostęp publiczny" or the bucket's own flag).
//!
//! `access.rs` asks for every request; the service asks again for what a
//! request implies (the copy source, each key of DeleteObjects, the
//! GOVERNANCE bypass).

use std::net::IpAddr;
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::platform::{AuthzRequest, Grant, Principal};
use crate::policy::{iam_action, resource_arn, Decision, Facts, Policy, Request};
use crate::store::security::PublicAccessBlock;
use crate::store::Engine;

/// The connection a request came on (inserted by `server.rs`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ConnInfo {
    pub ip: Option<IpAddr>,
    /// TLS (`aws:SecureTransport`).
    pub secure: bool,
}

/// The caller as the access check established it; kept in the request
/// extensions for the service's own checks.
#[derive(Debug, Clone)]
pub struct Caller {
    /// `None` = an unsigned request.
    pub principal: Option<Principal>,
    /// Session policy of an STS session (`None`: no session, or a session
    /// without a policy, which has the parent key's rights).
    pub session_policy: Option<Arc<Policy>>,
    pub conn: ConnInfo,
}

impl Caller {
    pub fn principal_ids(&self) -> &[String] {
        self.principal
            .as_ref()
            .map(|p| p.policy_ids.as_slice())
            .unwrap_or(&[])
    }
}

tokio::task_local! {
    static DECIDED: Decided;
}

/// The buckets this request's rights were decided for, by name, with the id
/// each had then (`None` = there was none). Between the decision and the
/// operation a bucket can be deleted and another one made under its name;
/// the operation must not reach that one.
#[derive(Clone)]
pub(crate) struct Decided(Arc<parking_lot::Mutex<Vec<(String, Option<String>)>>>);

impl Decided {
    /// The record of a new request. `bucket` (name and id) is the one it is
    /// for already: the node that took the request resolved the name, or the
    /// host looked the bucket up itself.
    pub(crate) fn of(bucket: Option<(&str, &str)>) -> Self {
        let held = bucket.map(|(name, id)| (name.to_string(), Some(id.to_string())));
        Self(Arc::new(parking_lot::Mutex::new(
            held.into_iter().collect(),
        )))
    }

    /// Runs one request with this record.
    pub(crate) async fn scope<T>(self, f: impl std::future::Future<Output = T>) -> T {
        DECIDED.scope(self, f).await
    }

    /// `f` with the record of the current request, for a task of its own.
    pub(crate) fn inherit<T>(
        f: impl std::future::Future<Output = T> + Send,
    ) -> impl std::future::Future<Output = T> + Send {
        let held = DECIDED.try_with(Clone::clone).ok();
        async move {
            match held {
                Some(d) => DECIDED.scope(d, f).await,
                None => f.await,
            }
        }
    }

    /// Records the bucket a decision is for. `false` = an earlier decision
    /// of this request was for another one.
    fn record(name: &str, id: Option<&str>) -> bool {
        DECIDED
            .try_with(|d| {
                let mut held = d.0.lock();
                match held.iter().find(|(n, _)| n == name) {
                    Some((_, first)) => first.as_deref() == id,
                    None => {
                        held.push((name.to_string(), id.map(str::to_string)));
                        true
                    }
                }
            })
            .unwrap_or(true)
    }

    /// Whether this request may use the bucket `id` under `name`: always
    /// when nothing was decided about the name (the quota of a neighbour,
    /// the node's own work).
    pub(crate) fn allows(name: &str, id: &str) -> bool {
        DECIDED
            .try_with(|d| {
                d.0.lock()
                    .iter()
                    .find(|(n, _)| n == name)
                    .is_none_or(|(_, held)| held.as_deref() == Some(id))
            })
            .unwrap_or(true)
    }
}

/// Runs a host's own work on one bucket, the one it looked up before: what
/// `f` does in the engine under `name` reaches the bucket `id` or fails with
/// `NoSuchBucket`, never a bucket made under that name since.
pub async fn on_bucket<T>(name: &str, id: &str, f: impl std::future::Future<Output = T>) -> T {
    Decided::of(Some((name, id))).scope(f).await
}

/// One question: may the caller run `operation` on `bucket`/`key`.
#[derive(Debug, Default)]
pub struct Question<'a> {
    /// s3s operation name, e.g. `GetObject`.
    pub operation: &'a str,
    pub bucket: Option<&'a str>,
    pub key: Option<&'a str>,
    /// `prefix` of a listing, for prefix-scoped keys of the platform.
    pub list_prefix: Option<&'a str>,
    /// The bucket is kept by a node that cannot be asked now. What its policy
    /// might allow a signed caller is left open; the rest is refused as ever.
    pub away: bool,
    /// Request facts for policy conditions; the connection and the time are
    /// filled in here.
    pub facts: Facts,
}

fn denied(msg: &str) -> Error {
    Error::AccessDenied(msg.to_string())
}

/// Is `operation` one of the bucket policy's own operations?
fn is_policy_operation(operation: &str) -> bool {
    matches!(
        operation,
        "GetBucketPolicy" | "PutBucketPolicy" | "DeleteBucketPolicy" | "GetBucketPolicyStatus"
    )
}

/// Operations that weaken or change Object Lock protection. A bucket policy
/// never grants them (plan decision P4): the caller's own rights must allow
/// them, a policy can only deny them, so `s3:*` or `s3:PutObject*` for
/// someone else never reaches the lock.
fn is_lock_operation(operation: &str) -> bool {
    matches!(
        operation,
        "BypassGovernanceRetention"
            | "PutObjectRetention"
            | "PutObjectLegalHold"
            | "RemoveObjectLegalHold"
            | "PutObjectLockConfiguration"
    )
}

/// The access check's question (`access.rs`). One s3s operation,
/// `PutObjectLegalHold`, both places and removes a hold, and only its body
/// says which: it passes here when the caller may do either, and the service
/// asks again for the one the body names. Owner decision P18: a person who
/// may remove a hold (the bucket's owner, an effective ACL `admin`, an
/// `s3.admin` of the bucket's organization) needs no write rights on the
/// bucket for it.
pub async fn authorize_access(engine: &Engine, caller: &Caller, q: Question<'_>) -> Result<()> {
    match q.operation {
        "PutObjectLegalHold" => {}
        "DeleteObjects" => return authorize_batch(engine, caller, q).await,
        _ => return authorize(engine, caller, q).await,
    }
    let removal = Question {
        operation: "RemoveObjectLegalHold",
        bucket: q.bucket,
        key: q.key,
        list_prefix: q.list_prefix,
        away: q.away,
        facts: q.facts.clone(),
    };
    match authorize(engine, caller, q).await {
        Err(Error::AccessDenied(placing)) => match authorize(engine, caller, removal).await {
            Err(Error::AccessDenied(_)) => Err(Error::AccessDenied(placing)),
            other => other,
        },
        other => other,
    }
}

/// DeleteObjects names its files in the body, and a policy speaks of files:
/// what it says about the bucket says nothing about them. The service asks
/// about each as DeleteObject, so a person with rights to one folder deletes
/// there as with single requests. Here the batch is refused only when no file
/// could pass: the caller's own rights forbid it, or only a policy could
/// allow it and the bucket has none. An unsigned request must pass for the
/// whole bucket, before its body is read.
async fn authorize_batch(engine: &Engine, caller: &Caller, q: Question<'_>) -> Result<()> {
    let bucket = q.bucket;
    let answer = judge(engine, caller, q, None).await?;
    let by_file = caller.principal.is_some()
        && match &answer {
            Answer::Refused(Refusal::SessionPolicy | Refusal::BucketPolicy) => true,
            Answer::Refused(Refusal::Nothing) => match bucket {
                Some(b) => engine
                    .bucket_settings(b)
                    .await?
                    .is_some_and(|(_, c)| c.policy.is_some()),
                None => false,
            },
            _ => false,
        };
    if by_file {
        return Ok(());
    }
    answer.result()
}

/// How a question was answered, and by what. The console shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Allowed by the caller's own rights.
    Own,
    /// Allowed by the bucket policy.
    Policy,
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The caller's own rights forbid it, with the platform's words.
    Own(String),
    SessionPolicy,
    BucketPolicy,
    /// Only a policy would allow it, and a policy never grants this.
    LockByPolicy,
    /// Nothing allows it.
    Nothing,
    Anonymous,
}

impl Answer {
    fn result(self) -> Result<()> {
        let Answer::Refused(why) = self else {
            return Ok(());
        };
        Err(denied(match &why {
            Refusal::Own(text) => text.as_str(),
            Refusal::SessionPolicy => "Access denied by the session policy.",
            Refusal::BucketPolicy => "Access denied by the bucket policy.",
            Refusal::LockByPolicy => {
                "A bucket policy cannot grant Object Lock changes or the GOVERNANCE bypass."
            }
            Refusal::Nothing => "Access Denied",
            Refusal::Anonymous => "Anonymous access is not allowed.",
        }))
    }
}

/// The caller's own rights, as the platform sees them.
type OwnRights<'a> = &'a (dyn Fn(&AuthzRequest<'_>) -> Result<Grant> + Send + Sync);

/// `Ok(())` allows; `Err(Error::AccessDenied)` denies.
pub async fn authorize(engine: &Engine, caller: &Caller, q: Question<'_>) -> Result<()> {
    judge(engine, caller, q, None).await?.result()
}

/// Whether the bucket certainly holds nothing the caller could open or list:
/// their own rights refuse every reading of it, or leave it to a policy it
/// does not have. A search then need not look at its files one by one.
pub(crate) async fn closed_to(engine: &Engine, caller: &Caller, bucket: &str) -> Result<bool> {
    let q = Question {
        operation: "HeadBucket",
        bucket: Some(bucket),
        ..Default::default()
    };
    match judge(engine, caller, q, None).await {
        Ok(Answer::Refused(Refusal::Own(_))) => Ok(true),
        Ok(Answer::Refused(Refusal::Nothing)) => {
            let settings = engine.bucket_settings(bucket).await?;
            Ok(settings.is_none_or(|(_, c)| c.policy.is_none()))
        }
        Ok(_) => Ok(false),
        Err(Error::NoSuchBucket) => Ok(true),
        Err(e) => Err(e),
    }
}

/// What [`authorize`] would answer a caller whose own rights are `own`, and
/// why, without a request of theirs.
pub async fn explain(
    engine: &Engine,
    caller: &Caller,
    q: Question<'_>,
    own: OwnRights<'_>,
) -> Result<Answer> {
    judge(engine, caller, q, Some(own)).await
}

async fn judge(
    engine: &Engine,
    caller: &Caller,
    q: Question<'_>,
    own: Option<OwnRights<'_>>,
) -> Result<Answer> {
    let platform = engine.platform();
    let mut facts = q.facts;
    facts.source_ip = caller.conn.ip;
    facts.secure_transport = Some(caller.conn.secure);
    facts.now_ms = crate::store::volume::now_ms();
    let action = iam_action(q.operation, facts.version_id.is_some());
    let resource = resource_arn(q.bucket, q.key);

    let (bucket_id, settings) = match q.bucket {
        Some(b) => engine.bucket_settings(b).await?.unzip(),
        None => (None, None),
    };
    if let Some(b) = q.bucket.filter(|_| q.operation != "CreateBucket") {
        if !Decided::record(b, bucket_id.as_deref()) {
            return Err(Error::NoSuchBucket);
        }
    }
    let pab = PublicAccessBlock::effective(
        settings.as_ref().and_then(|c| c.public_access_block),
        platform.security().block_public_access,
    );

    // 1. The caller's own rights.
    let grant = match &caller.principal {
        None => Grant::NeedsPolicy,
        Some(p) => {
            let req = AuthzRequest {
                principal: Some(p),
                operation: q.operation,
                bucket: q.bucket,
                key: q.key,
                prefix: q.list_prefix,
                bucket_id: bucket_id.as_deref(),
                source_ip: caller.conn.ip,
            };
            let grant = match own {
                Some(own) => own(&req),
                None => platform.authorize_grant(&req).await,
            };
            match grant {
                Err(Error::AccessDenied(text)) => {
                    return Ok(Answer::Refused(Refusal::Own(text)));
                }
                other => other?,
            }
        }
    };

    // 2. The session policy narrows an STS session.
    if let Some(sp) = &caller.session_policy {
        let d = sp.evaluate(&Request {
            principal_ids: &[],
            anonymous: false,
            action: &action,
            resource: &resource,
            facts: &facts,
            ignore_public_allow: false,
        });
        if d != Decision::Allow {
            return Ok(Answer::Refused(Refusal::SessionPolicy));
        }
    }

    // 3. The bucket policy.
    let policy = settings.as_ref().and_then(|c| c.policy.clone());
    let decision = match &policy {
        None => Decision::NotApplicable,
        Some(p) => {
            if p.parsed.needs_existing_tags() && facts.existing_tags.is_none() {
                if let (Some(b), Some(k)) = (q.bucket, q.key) {
                    // No object: no tags. Any other failure (unreadable
                    // tags, a database error) refuses the request rather
                    // than letting a tag-conditioned Deny miss.
                    facts.existing_tags =
                        match engine.get_object_tags(b, k, facts.version_id.clone()).await {
                            Ok((_, t)) => Some(t),
                            Err(
                                Error::NoSuchBucket
                                | Error::NoSuchKey
                                | Error::NoSuchVersion
                                | Error::DeleteMarker { .. }
                                | Error::InvalidArgument(_),
                            ) => None,
                            Err(e) => return Err(e),
                        };
                }
            }
            p.parsed.evaluate(&Request {
                principal_ids: caller.principal_ids(),
                anonymous: caller.principal.is_none(),
                action: &action,
                resource: &resource,
                facts: &facts,
                ignore_public_allow: pab.restrict_public_buckets,
            })
        }
    };
    Ok(match decision {
        Decision::Deny => {
            // Lockout protection: an instance administrator whose own
            // rights allow the policy operation can always repair a policy
            // that denies everyone. A Deny never gives more than no policy:
            // an administrator without rights on the bucket uses the
            // console request (`BucketPolicySet`) instead.
            if is_policy_operation(q.operation) && grant == Grant::Allowed {
                if let Some(p) = &caller.principal {
                    if p.session_key.is_none() && platform.is_policy_admin(p).await {
                        return Ok(Answer::Own);
                    }
                }
            }
            Answer::Refused(Refusal::BucketPolicy)
        }
        Decision::Allow if grant == Grant::NeedsPolicy && is_lock_operation(q.operation) => {
            Answer::Refused(Refusal::LockByPolicy)
        }
        Decision::Allow if grant == Grant::NeedsPolicy => Answer::Policy,
        Decision::Allow => Answer::Own,
        Decision::NotApplicable => match grant {
            Grant::Allowed => Answer::Own,
            Grant::NeedsPolicy if caller.principal.is_none() => Answer::Refused(Refusal::Anonymous),
            Grant::NeedsPolicy if q.away => Answer::Policy,
            Grant::NeedsPolicy => Answer::Refused(Refusal::Nothing),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::platform::{
        AccessRecord, AuthzRequest, BucketRecord, InstanceKey, KeyEntry, Platform,
        SecuritySettings, StaticPlatform,
    };
    use crate::policy::Kind;
    use crate::store::security::PublicAccessBlock;
    use crate::store::EngineConfig;
    use async_trait::async_trait;

    /// Owner model of the host in small: `own` and `adm` have rights of
    /// their own, `ro` may only read and only through a policy, everyone
    /// else needs the bucket policy; `adm` is an instance administrator.
    /// `hld` may remove a legal hold and nothing else of its own, as an
    /// `s3.admin` of the bucket's organization without write rights on the
    /// bucket (owner decision P18).
    struct TablePlatform {
        inner: StaticPlatform,
        security: parking_lot::RwLock<SecuritySettings>,
    }

    #[async_trait]
    impl Platform for TablePlatform {
        async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>> {
            self.inner.lookup_key(access_key).await
        }
        async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()> {
            match self.authorize_grant(req).await? {
                Grant::Allowed => Ok(()),
                Grant::NeedsPolicy => Err(Error::AccessDenied("not the owner".into())),
            }
        }
        async fn authorize_grant(&self, req: &AuthzRequest<'_>) -> Result<Grant> {
            let ak = req.principal.map(|p| p.access_key.as_str()).unwrap_or("");
            match ak {
                "own" | "adm" => Ok(Grant::Allowed),
                "hld" if req.operation == "RemoveObjectLegalHold" => Ok(Grant::Allowed),
                "ro" if !req.operation.starts_with("Get")
                    && !req.operation.starts_with("List")
                    && !req.operation.starts_with("Head") =>
                {
                    Err(Error::AccessDenied("read-only key".into()))
                }
                _ => Ok(Grant::NeedsPolicy),
            }
        }
        async fn is_policy_admin(&self, p: &Principal) -> bool {
            // `adx`: an administrator without rights of its own on the bucket.
            p.access_key == "adm" || p.access_key == "adx"
        }
        async fn list_buckets(&self) -> Result<Vec<BucketRecord>> {
            self.inner.list_buckets().await
        }
        async fn get_bucket(&self, name: &str) -> Result<Option<BucketRecord>> {
            self.inner.get_bucket(name).await
        }
        async fn create_bucket(&self, record: BucketRecord) -> Result<()> {
            self.inner.create_bucket(record).await
        }
        async fn delete_bucket(&self, name: &str, bucket_id: &str) -> Result<()> {
            self.inner.delete_bucket(name, bucket_id).await
        }
        fn node_secret(&self) -> [u8; 32] {
            self.inner.node_secret()
        }
        async fn listing_keys(&self) -> Result<Vec<[u8; 32]>> {
            self.inner.listing_keys().await
        }
        fn access_admit(&self) -> bool {
            true
        }
        fn record_access(&self, _rec: AccessRecord) {}
        fn max_requests_per_key(&self) -> usize {
            0
        }
        async fn kek(&self, id: Option<&str>) -> Result<InstanceKey> {
            self.inner.kek(id).await
        }
        async fn sts_key(&self, id: Option<&str>) -> Result<InstanceKey> {
            self.inner.sts_key(id).await
        }
        fn security(&self) -> SecuritySettings {
            *self.security.read()
        }
    }

    fn who(ak: &str) -> Principal {
        Principal {
            access_key: ak.into(),
            owner_id: ak.into(),
            display_name: ak.into(),
            policy_ids: vec![format!("arn:aws:iam::t:user/{ak}")],
            session_key: None,
            session_name: None,
            tenant: None,
        }
    }

    fn caller(ak: Option<&str>, session: Option<&str>, secure: bool) -> Caller {
        Caller {
            principal: ak.map(|a| {
                let mut p = who(a);
                if session.is_some() {
                    p.session_key = Some("TSAAAAAAAAAAAAAAAAAA".into());
                }
                p
            }),
            session_policy: session
                .filter(|s| !s.is_empty())
                .map(|s| Arc::new(Policy::parse(s, Kind::Session).unwrap())),
            conn: ConnInfo {
                ip: Some("10.0.0.1".parse().unwrap()),
                secure,
            },
        }
    }

    const BUCKET_POLICY: &str = r#"{"Version":"2012-10-17","Statement":[
      {"Effect":"Allow","Principal":{"AWS":["arn:aws:iam::t:user/oth"]},
       "Action":["s3:GetObject","s3:ListBucket"],"Resource":["arn:aws:s3:::b","arn:aws:s3:::b/shared/*"]},
      {"Effect":"Allow","Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/public/*"},
      {"Effect":"Deny","Principal":"*","Action":"s3:DeleteObject","Resource":"arn:aws:s3:::b/locked/*"},
      {"Effect":"Deny","Principal":"*","Action":"s3:*","Resource":"arn:aws:s3:::b/secure/*",
       "Condition":{"Bool":{"aws:SecureTransport":"false"}}},
      {"Effect":"Deny","Principal":"*","Action":["s3:PutBucketPolicy","s3:DeleteBucketPolicy","s3:GetBucketPolicy"],
       "Resource":"arn:aws:s3:::b"},
      {"Effect":"Allow","Principal":{"AWS":["arn:aws:iam::t:user/oth"]},"Action":"s3:*","Resource":"arn:aws:s3:::b/wide/*"},
      {"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::t:user/oth"},"Action":"s3:PutObject*","Resource":"arn:aws:s3:::b/put/*"},
      {"Effect":"Deny","Principal":"*","NotAction":"s3:GetObject","Resource":"arn:aws:s3:::b/ro/*"},
      {"Effect":"Deny","Principal":{"AWS":"arn:aws:iam::t:user/oth"},"Action":"s3:GetObject",
       "NotResource":["arn:aws:s3:::b/shared/*","arn:aws:s3:::b/wide/*","arn:aws:s3:::b/put/*"]},
      {"Effect":"Allow","Principal":{"AWS":"*"},"Action":"s3:GetObject","Resource":"arn:aws:s3:::b/aws-public/*"},
      {"Effect":"Deny","Principal":"*","Action":"s3:PutObjectLegalHold","Resource":"arn:aws:s3:::b/held/*"}
    ]}"#;

    const SESSION_DENY_SHARED: &str = r#"{"Statement":[
      {"Effect":"Allow","Action":"s3:*","Resource":"*"},
      {"Effect":"Deny","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/shared/*"}]}"#;

    const SESSION_READ_X: &str = r#"{"Statement":[{"Effect":"Allow","Action":"s3:GetObject","Resource":"arn:aws:s3:::b/x/*"}]}"#;
    const SESSION_ALL: &str =
        r#"{"Statement":[{"Effect":"Allow","Action":"s3:*","Resource":"*"}]}"#;

    /// The authorization table of plan §11.1: identity rights, bucket
    /// policy (explicit Deny over the owner, Allow for others and for
    /// everyone), Public Access Block, STS sessions (parent ∩ session
    /// policy) and lockout protection, in one place.
    #[tokio::test]
    async fn authorization_table_with_policies_and_sts_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let inner = StaticPlatform::new(
            ["own", "oth", "ro", "adm", "adx"].map(|k| (k.to_string(), format!("{k}-secret"))),
            Some(dir.path().join("registry.json")),
        )
        .unwrap();
        let platform = Arc::new(TablePlatform {
            inner,
            security: parking_lot::RwLock::new(SecuritySettings::default()),
        });
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        engine.create_bucket("b", &who("own"), false).await.unwrap();

        // A public policy is refused while the instance blocks public access.
        assert!(matches!(
            engine
                .put_bucket_policy("b", Some(BUCKET_POLICY), None)
                .await,
            Err(Error::AccessDenied(_))
        ));
        platform.security.write().block_public_access = false;
        engine
            .put_bucket_policy("b", Some(BUCKET_POLICY), None)
            .await
            .unwrap();

        let table: &[(&str, Caller, &str, Option<&str>, bool)] = &[
            (
                "owner reads",
                caller(Some("own"), None, true),
                "GetObject",
                Some("x/1"),
                true,
            ),
            (
                "other without policy",
                caller(Some("oth"), None, true),
                "GetObject",
                Some("x/1"),
                false,
            ),
            (
                "other via policy",
                caller(Some("oth"), None, true),
                "GetObject",
                Some("shared/1"),
                true,
            ),
            (
                "other lists via policy",
                caller(Some("oth"), None, true),
                "ListObjectsV2",
                None,
                true,
            ),
            (
                "other cannot write",
                caller(Some("oth"), None, true),
                "PutObject",
                Some("shared/1"),
                false,
            ),
            (
                "anonymous public",
                caller(None, None, true),
                "GetObject",
                Some("public/1"),
                true,
            ),
            (
                "anonymous elsewhere",
                caller(None, None, true),
                "GetObject",
                Some("x/1"),
                false,
            ),
            (
                "anonymous cannot list",
                caller(None, None, true),
                "ListObjectsV2",
                None,
                false,
            ),
            (
                "deny beats owner",
                caller(Some("own"), None, true),
                "DeleteObject",
                Some("locked/1"),
                false,
            ),
            (
                "owner deletes elsewhere",
                caller(Some("own"), None, true),
                "DeleteObject",
                Some("x/1"),
                true,
            ),
            (
                "plain HTTP denied",
                caller(Some("own"), None, false),
                "GetObject",
                Some("secure/1"),
                false,
            ),
            (
                "TLS allowed",
                caller(Some("own"), None, true),
                "GetObject",
                Some("secure/1"),
                true,
            ),
            (
                "owner locked out of policy",
                caller(Some("own"), None, true),
                "PutBucketPolicy",
                None,
                false,
            ),
            (
                "admin repairs policy",
                caller(Some("adm"), None, true),
                "PutBucketPolicy",
                None,
                true,
            ),
            (
                "admin deletes policy",
                caller(Some("adm"), None, true),
                "DeleteBucketPolicy",
                None,
                true,
            ),
            (
                "read-only key via public",
                caller(Some("ro"), None, true),
                "GetObject",
                Some("public/1"),
                true,
            ),
            (
                "scope not lifted by policy",
                caller(Some("ro"), None, true),
                "PutObject",
                Some("public/1"),
                false,
            ),
            (
                "session inside its policy",
                caller(Some("own"), Some(SESSION_READ_X), true),
                "GetObject",
                Some("x/1"),
                true,
            ),
            (
                "session outside its policy",
                caller(Some("own"), Some(SESSION_READ_X), true),
                "GetObject",
                Some("y/1"),
                false,
            ),
            (
                "session cannot write",
                caller(Some("own"), Some(SESSION_READ_X), true),
                "PutObject",
                Some("x/1"),
                false,
            ),
            (
                "session not above parent",
                caller(Some("oth"), Some(SESSION_ALL), true),
                "GetObject",
                Some("x/1"),
                false,
            ),
            (
                "session with parent's policy grant",
                caller(Some("oth"), Some(SESSION_ALL), true),
                "GetObject",
                Some("shared/1"),
                true,
            ),
            (
                "session bucket deny",
                caller(Some("own"), Some(SESSION_ALL), true),
                "DeleteObject",
                Some("locked/1"),
                false,
            ),
            (
                "admin session no lockout bypass",
                caller(Some("adm"), Some(SESSION_ALL), true),
                "PutBucketPolicy",
                None,
                false,
            ),
            (
                "admin session without policy",
                caller(Some("adm"), Some(""), true),
                "DeleteBucketPolicy",
                None,
                false,
            ),
            (
                "session without policy = parent",
                caller(Some("oth"), Some(""), true),
                "GetObject",
                Some("shared/1"),
                true,
            ),
            // A policy never grants Object Lock changes (W2, decision P4).
            (
                "policy s3:* grants a write",
                caller(Some("oth"), None, true),
                "PutObject",
                Some("wide/1"),
                true,
            ),
            (
                "policy s3:* grants no bypass",
                caller(Some("oth"), None, true),
                "BypassGovernanceRetention",
                Some("wide/1"),
                false,
            ),
            (
                "policy s3:* grants no retention change",
                caller(Some("oth"), None, true),
                "PutObjectRetention",
                Some("wide/1"),
                false,
            ),
            (
                "policy s3:PutObject* grants no legal hold",
                caller(Some("oth"), None, true),
                "PutObjectLegalHold",
                Some("put/1"),
                false,
            ),
            (
                "policy s3:PutObject* grants no retention change",
                caller(Some("oth"), None, true),
                "PutObjectRetention",
                Some("put/1"),
                false,
            ),
            (
                "owner keeps the retention change",
                caller(Some("own"), None, true),
                "PutObjectRetention",
                Some("wide/1"),
                true,
            ),
            (
                "owner keeps the bypass",
                caller(Some("own"), None, true),
                "BypassGovernanceRetention",
                Some("wide/1"),
                true,
            ),
            (
                "session policy without the bypass",
                caller(Some("own"), Some(SESSION_READ_X), true),
                "BypassGovernanceRetention",
                Some("x/1"),
                false,
            ),
            // Owner decision P11: removing a legal hold is its own
            // operation; no bucket policy grants it, a Deny of
            // s3:PutObjectLegalHold covers it, a session needs the action.
            (
                "owner removes a legal hold",
                caller(Some("own"), None, true),
                "RemoveObjectLegalHold",
                Some("wide/1"),
                true,
            ),
            (
                "policy s3:* grants no legal hold removal",
                caller(Some("oth"), None, true),
                "RemoveObjectLegalHold",
                Some("wide/1"),
                false,
            ),
            (
                "policy s3:PutObject* grants no legal hold removal",
                caller(Some("oth"), None, true),
                "RemoveObjectLegalHold",
                Some("put/1"),
                false,
            ),
            (
                "deny of s3:PutObjectLegalHold covers the removal",
                caller(Some("own"), None, true),
                "RemoveObjectLegalHold",
                Some("held/1"),
                false,
            ),
            (
                "session without the action removes no legal hold",
                caller(Some("own"), Some(SESSION_READ_X), true),
                "RemoveObjectLegalHold",
                Some("x/1"),
                false,
            ),
            (
                "session with the action removes a legal hold",
                caller(Some("own"), Some(SESSION_ALL), true),
                "RemoveObjectLegalHold",
                Some("x/1"),
                true,
            ),
            // Lockout protection only for the policy operations, only with
            // the administrator's own rights (D3).
            (
                "admin gets no data under deny",
                caller(Some("adm"), None, true),
                "DeleteObject",
                Some("locked/1"),
                false,
            ),
            (
                "admin without own rights gets no lockout bypass",
                caller(Some("adx"), None, true),
                "PutBucketPolicy",
                None,
                false,
            ),
            (
                "deny NotAction refuses writes",
                caller(Some("own"), None, true),
                "PutObject",
                Some("ro/1"),
                false,
            ),
            (
                "deny NotAction lets reads through",
                caller(Some("own"), None, true),
                "GetObject",
                Some("ro/1"),
                true,
            ),
            (
                "deny NotResource covers the public object",
                caller(Some("oth"), None, true),
                "GetObject",
                Some("public/1"),
                false,
            ),
            (
                "deny NotResource leaves the shared object",
                caller(Some("oth"), None, true),
                "GetObject",
                Some("wide/1"),
                true,
            ),
            (
                "AWS * statement is public",
                caller(None, None, true),
                "GetObject",
                Some("aws-public/1"),
                true,
            ),
            (
                "session policy deny beats bucket allow",
                caller(Some("oth"), Some(SESSION_DENY_SHARED), true),
                "GetObject",
                Some("shared/1"),
                false,
            ),
        ];
        for (what, c, op, key, want) in table {
            let r = authorize(
                &engine,
                c,
                Question {
                    operation: op,
                    bucket: Some("b"),
                    key: *key,
                    list_prefix: None,
                    away: false,
                    facts: Facts::default(),
                },
            )
            .await;
            match r {
                Ok(()) => assert!(*want, "{what}: allowed, expected a denial"),
                Err(Error::AccessDenied(_)) => assert!(!*want, "{what}: denied, expected access"),
                Err(e) => panic!("{what}: {e}"),
            }
        }

        // RestrictPublicBuckets: the public statement grants nothing more.
        engine
            .put_public_access_block(
                "b",
                Some(PublicAccessBlock {
                    restrict_public_buckets: true,
                    ..Default::default()
                }),
                None,
            )
            .await
            .unwrap();
        let ask = |c: Caller, key: &'static str| {
            let engine = engine.clone();
            async move {
                authorize(
                    &engine,
                    &c,
                    Question {
                        operation: "GetObject",
                        bucket: Some("b"),
                        key: Some(key),
                        ..Default::default()
                    },
                )
                .await
                .is_ok()
            }
        };
        assert!(!ask(caller(None, None, true), "public/1").await);
        assert!(!ask(caller(None, None, true), "aws-public/1").await);
        assert!(ask(caller(Some("own"), None, true), "public/1").await);
        assert!(ask(caller(Some("oth"), None, true), "shared/1").await);
        // The instance switch acts the same on every bucket.
        engine
            .put_public_access_block("b", None, None)
            .await
            .unwrap();
        assert!(ask(caller(None, None, true), "public/1").await);
        platform.security.write().block_public_access = true;
        assert!(!ask(caller(None, None, true), "public/1").await);
        engine.close();
    }

    /// A batch of deletions passes to the question about each file whenever a
    /// policy may speak of some of them, and no further than that: not for a
    /// caller whose own rights forbid deleting, not without any policy, and
    /// not for an unsigned request.
    #[tokio::test]
    async fn a_batch_of_deletions_is_decided_file_by_file() {
        const IN_A_FOLDER: &str = r#"{"Version":"2012-10-17","Statement":[
          {"Effect":"Allow","Principal":{"AWS":"arn:aws:iam::t:user/oth"},
           "Action":"s3:DeleteObject","Resource":"arn:aws:s3:::b/folder/*"},
          {"Effect":"Allow","Principal":"*","Action":"s3:DeleteObject",
           "Resource":"arn:aws:s3:::b/open/*"}]}"#;
        const TO_NOBODY: &str = r#"{"Version":"2012-10-17","Statement":[
          {"Effect":"Deny","Principal":"*","Action":"s3:DeleteObject",
           "Resource":["arn:aws:s3:::b","arn:aws:s3:::b/*"]}]}"#;
        const SESSION_FOLDER: &str = r#"{"Statement":[{"Effect":"Allow",
          "Action":"s3:DeleteObject","Resource":"arn:aws:s3:::b/folder/*"}]}"#;
        let dir = tempfile::tempdir().unwrap();
        let inner = StaticPlatform::new(
            ["own", "oth", "ro"].map(|k| (k.to_string(), format!("{k}-secret"))),
            Some(dir.path().join("registry.json")),
        )
        .unwrap();
        let platform = Arc::new(TablePlatform {
            inner,
            security: parking_lot::RwLock::new(SecuritySettings {
                block_public_access: false,
                ..Default::default()
            }),
        });
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        engine.create_bucket("b", &who("own"), false).await.unwrap();
        let passes = |who: Option<&'static str>, session: Option<&'static str>| {
            let (engine, c) = (engine.clone(), caller(who, session, true));
            async move {
                let q = Question {
                    operation: "DeleteObjects",
                    bucket: Some("b"),
                    ..Default::default()
                };
                match authorize_access(&engine, &c, q).await {
                    Ok(()) => true,
                    Err(Error::AccessDenied(_)) => false,
                    Err(e) => panic!("{e}"),
                }
            }
        };
        assert!(passes(Some("own"), None).await);
        assert!(passes(Some("own"), Some(SESSION_FOLDER)).await);
        assert!(!passes(Some("oth"), None).await, "no policy, no right");
        engine
            .put_bucket_policy("b", Some(IN_A_FOLDER), None)
            .await
            .unwrap();
        assert!(passes(Some("oth"), None).await);
        assert!(!passes(Some("ro"), None).await, "a key that only reads");
        assert!(!passes(None, None).await, "an unsigned request");
        // Also where a policy denies something to everybody.
        engine
            .put_bucket_policy("b", Some(TO_NOBODY), None)
            .await
            .unwrap();
        assert!(passes(Some("own"), None).await, "each file is refused");
        assert!(!passes(None, None).await, "an unsigned request");
        engine.close();
    }

    /// A tag-conditioned Deny never misses because the tags could not be
    /// read (D1): no object means no tags, unreadable tags refuse.
    #[tokio::test]
    async fn existing_object_tag_conditions_fail_closed() {
        use crate::store::engine::{ChecksumRequest, PutParams};
        use crate::store::meta::{ObjectMeta, WriteCond};

        let dir = tempfile::tempdir().unwrap();
        let inner = StaticPlatform::new(
            [("own".to_string(), "s".to_string())],
            Some(dir.path().join("registry.json")),
        )
        .unwrap();
        let platform = Arc::new(TablePlatform {
            inner,
            security: parking_lot::RwLock::new(SecuritySettings::default()),
        });
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        let rec = engine.create_bucket("t", &who("own"), false).await.unwrap();
        engine
            .put_bucket_policy(
                "t",
                Some(
                    r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:GetObject",
                    "Resource":"arn:aws:s3:::t/*",
                    "Condition":{"StringEquals":{"s3:ExistingObjectTag/poufne":"tak"}}}]}"#,
                ),
                None,
            )
            .await
            .unwrap();
        for (key, tags) in [
            ("secret", vec![("poufne".to_string(), "tak".to_string())]),
            ("plain", Vec::new()),
            ("broken", vec![("poufne".to_string(), "tak".to_string())]),
        ] {
            let stream: crate::store::io::BodyStream = Box::pin(futures::stream::iter([Ok::<
                _,
                Box<dyn std::error::Error + Send + Sync>,
            >(
                bytes::Bytes::from_static(b"x"),
            )]));
            engine
                .put_object(
                    "t",
                    key,
                    stream,
                    PutParams {
                        content_length: Some(1),
                        content_md5: None,
                        checksum: ChecksumRequest::default(),
                        meta: ObjectMeta::default(),
                        cond: WriteCond::None,
                        lock: Default::default(),
                        tags,
                        actor: None,
                        sse: Default::default(),
                    },
                )
                .await
                .unwrap();
        }
        let db = engine
            .volume()
            .meta_dir()
            .join(format!("{}.db", rec.bucket_id));
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        conn.execute("UPDATE versions SET tags = x'ff' WHERE key = 'broken'", [])
            .unwrap();
        drop(conn);

        let ask = |key: &'static str| {
            let engine = engine.clone();
            async move {
                authorize(
                    &engine,
                    &caller(Some("own"), None, true),
                    Question {
                        operation: "GetObject",
                        bucket: Some("t"),
                        key: Some(key),
                        ..Default::default()
                    },
                )
                .await
            }
        };
        assert!(matches!(ask("secret").await, Err(Error::AccessDenied(_))));
        assert!(ask("plain").await.is_ok());
        assert!(ask("missing").await.is_ok(), "no object, no tags");
        // Refused (an internal error), never let through.
        assert!(
            ask("broken").await.is_err(),
            "unreadable tags let the tag-conditioned Deny miss"
        );
        engine.close();
    }

    /// One `PutObjectLegalHold` request of the service: the access check
    /// first, as `access.rs` asks it, then the handler. `None` = done.
    async fn legal_hold(
        svc: &crate::service::S3Engine,
        ak: &str,
        key: &str,
        status: &str,
    ) -> Option<s3s::S3ErrorCode> {
        use s3s::dto::{ObjectLockLegalHold, ObjectLockLegalHoldStatus, PutObjectLegalHoldInput};
        use s3s::S3;
        let c = caller(Some(ak), None, true);
        let access = authorize_access(
            svc.engine(),
            &c,
            Question {
                operation: "PutObjectLegalHold",
                bucket: Some("b"),
                key: Some(key),
                ..Default::default()
            },
        )
        .await;
        match access {
            Ok(()) => {}
            Err(Error::AccessDenied(_)) => return Some(s3s::S3ErrorCode::AccessDenied),
            Err(e) => panic!("{ak} {key} {status}: {e}"),
        }
        let mut extensions = http::Extensions::new();
        extensions.insert(c.principal.clone().unwrap());
        extensions.insert(c);
        let req = s3s::S3Request {
            input: PutObjectLegalHoldInput {
                bucket: "b".into(),
                key: key.into(),
                legal_hold: Some(ObjectLockLegalHold {
                    status: Some(ObjectLockLegalHoldStatus::from(status.to_string())),
                }),
                ..Default::default()
            },
            method: http::Method::PUT,
            uri: http::Uri::from_static("/b?legal-hold"),
            headers: http::HeaderMap::new(),
            extensions,
            credentials: None,
            region: None,
            service: None,
            trailing_headers: None,
        };
        svc.put_object_legal_hold(req)
            .await
            .err()
            .map(|e| e.code().clone())
    }

    /// Owner decision P18 (binary gates G2 and G5, 17.12.2026): the access
    /// check asked only whether the caller may write, so a person who may
    /// remove a hold without write rights on the bucket (an `s3.admin` of
    /// the bucket's organization) was refused before the removal check.
    /// Now the access check lets the request through when either is
    /// allowed and the handler asks for what the body names: that person
    /// removes a hold but never places one, a writer places one, and a
    /// bucket policy or its explicit Deny gives neither.
    #[tokio::test]
    async fn a_legal_hold_request_is_judged_by_what_its_body_asks() {
        use crate::store::engine::{ChecksumRequest, PutParams};
        use crate::store::meta::{ObjectMeta, WriteCond};
        use s3s::S3ErrorCode as C;

        let dir = tempfile::tempdir().unwrap();
        let inner = StaticPlatform::new(
            ["own", "oth", "hld"].map(|k| (k.to_string(), format!("{k}-secret"))),
            Some(dir.path().join("registry.json")),
        )
        .unwrap();
        let platform = Arc::new(TablePlatform {
            inner,
            security: parking_lot::RwLock::new(SecuritySettings::default()),
        });
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        engine.create_bucket("b", &who("own"), true).await.unwrap();
        platform.security.write().block_public_access = false;
        engine
            .put_bucket_policy("b", Some(BUCKET_POLICY), None)
            .await
            .unwrap();
        for key in ["x/1", "held/1", "wide/1"] {
            let stream: crate::store::io::BodyStream = Box::pin(futures::stream::iter([Ok::<
                _,
                Box<dyn std::error::Error + Send + Sync>,
            >(
                bytes::Bytes::from_static(b"x"),
            )]));
            engine
                .put_object(
                    "b",
                    key,
                    stream,
                    PutParams {
                        content_length: Some(1),
                        content_md5: None,
                        checksum: ChecksumRequest::default(),
                        meta: ObjectMeta::default(),
                        cond: WriteCond::None,
                        lock: Default::default(),
                        tags: Vec::new(),
                        actor: None,
                        sse: Default::default(),
                    },
                )
                .await
                .unwrap();
        }
        let svc = crate::service::S3Engine::new(engine.clone());
        let held = |key: &'static str| {
            let engine = engine.clone();
            async move { engine.get_object_legal_hold("b", key, None).await.unwrap() }
        };

        // The person who may only remove a hold places none.
        assert_eq!(
            legal_hold(&svc, "hld", "x/1", "ON").await,
            Some(C::AccessDenied)
        );
        assert!(!held("x/1").await);
        // A writer places it; that person removes it.
        assert_eq!(legal_hold(&svc, "own", "x/1", "ON").await, None);
        assert!(held("x/1").await);
        assert_eq!(legal_hold(&svc, "hld", "x/1", "OFF").await, None);
        assert!(
            !held("x/1").await,
            "the person with the removal right was refused"
        );

        // A bucket policy grants neither (`oth` has s3:* on wide/ by policy).
        assert_eq!(legal_hold(&svc, "own", "wide/1", "ON").await, None);
        assert_eq!(
            legal_hold(&svc, "oth", "wide/1", "OFF").await,
            Some(C::AccessDenied)
        );
        assert_eq!(
            legal_hold(&svc, "oth", "wide/1", "ON").await,
            Some(C::AccessDenied)
        );
        assert!(held("wide/1").await);
        // An explicit Deny of s3:PutObjectLegalHold stops the removal too.
        assert_eq!(
            legal_hold(&svc, "own", "held/1", "ON").await,
            Some(C::AccessDenied)
        );
        assert_eq!(
            legal_hold(&svc, "hld", "held/1", "OFF").await,
            Some(C::AccessDenied)
        );
        // Only the legal hold request is widened.
        let put = authorize_access(
            &engine,
            &caller(Some("hld"), None, true),
            Question {
                operation: "PutObject",
                bucket: Some("b"),
                key: Some("x/1"),
                ..Default::default()
            },
        )
        .await;
        assert!(matches!(put, Err(Error::AccessDenied(_))));
        engine.close();
    }
}
