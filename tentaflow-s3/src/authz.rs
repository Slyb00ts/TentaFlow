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

/// One question: may the caller run `operation` on `bucket`/`key`.
#[derive(Debug, Default)]
pub struct Question<'a> {
    /// s3s operation name, e.g. `GetObject`.
    pub operation: &'a str,
    pub bucket: Option<&'a str>,
    pub key: Option<&'a str>,
    /// `prefix` of a listing, for prefix-scoped keys of the platform.
    pub list_prefix: Option<&'a str>,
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

/// `Ok(())` allows; `Err(Error::AccessDenied)` denies.
pub async fn authorize(engine: &Engine, caller: &Caller, q: Question<'_>) -> Result<()> {
    let platform = engine.platform();
    let mut facts = q.facts;
    facts.source_ip = caller.conn.ip;
    facts.secure_transport = Some(caller.conn.secure);
    facts.now_ms = crate::store::volume::now_ms();
    let action = iam_action(q.operation, facts.version_id.is_some());
    let resource = resource_arn(q.bucket, q.key);

    let settings = match q.bucket {
        Some(b) => engine.bucket_settings(b).await?,
        None => None,
    };
    let pab = PublicAccessBlock::effective(
        settings.as_ref().and_then(|c| c.public_access_block),
        platform.security().block_public_access,
    );

    // 1. The caller's own rights.
    let grant = match &caller.principal {
        None => Grant::NeedsPolicy,
        Some(p) => {
            platform
                .authorize_grant(&AuthzRequest {
                    principal: Some(p),
                    operation: q.operation,
                    bucket: q.bucket,
                    key: q.key,
                    prefix: q.list_prefix,
                })
                .await?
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
            return Err(denied("Access denied by the session policy."));
        }
    }

    // 3. The bucket policy.
    let policy = settings.as_ref().and_then(|c| c.policy.clone());
    let decision = match &policy {
        None => Decision::NotApplicable,
        Some(p) => {
            if p.parsed.needs_existing_tags() && facts.existing_tags.is_none() {
                if let (Some(b), Some(k)) = (q.bucket, q.key) {
                    facts.existing_tags = engine
                        .get_object_tags(b, k, facts.version_id.clone())
                        .await
                        .ok()
                        .map(|(_, t)| t);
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
    match decision {
        Decision::Deny => {
            // Lockout protection: an instance administrator can always
            // repair a policy that denies everyone.
            if is_policy_operation(q.operation) {
                if let Some(p) = &caller.principal {
                    if p.session_key.is_none() && platform.is_policy_admin(p).await {
                        return Ok(());
                    }
                }
            }
            Err(denied("Access denied by the bucket policy."))
        }
        Decision::Allow => Ok(()),
        Decision::NotApplicable => match grant {
            Grant::Allowed => Ok(()),
            Grant::NeedsPolicy if caller.principal.is_none() => {
                Err(denied("Anonymous access is not allowed."))
            }
            Grant::NeedsPolicy => Err(denied("Access Denied")),
        },
    }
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
            p.access_key == "adm"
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
        async fn delete_bucket(&self, name: &str) -> Result<()> {
            self.inner.delete_bucket(name).await
        }
        fn token_key(&self) -> [u8; 32] {
            self.inner.token_key()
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
       "Resource":"arn:aws:s3:::b"}
    ]}"#;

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
            ["own", "oth", "ro", "adm"].map(|k| (k.to_string(), format!("{k}-secret"))),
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
}
