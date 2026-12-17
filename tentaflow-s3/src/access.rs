//! s3s `S3Access`: who is calling (a key, an STS session, or nobody), then
//! [`authz::authorize`] decides with the platform, the session policy and
//! the bucket policy (plan §7.4, §7.5).
//!
//! An unsigned request is served only when a bucket policy allows it to
//! everyone and public access is not blocked. One that merely looks unsigned
//! is refused: this closes two s3s 0.17.0 gaps fixed only on its `main`
//! (plan §3.6): an ambiguous `Authorization` header was served as anonymous
//! (#934), and an anonymous `STREAMING-UNSIGNED-PAYLOAD-TRAILER` upload
//! stored the chunk framing as the object body (#953). SigV2 is off in
//! `S3Config` (`enable_sig_v2 = false`).

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use s3s::access::{S3Access, S3AccessContext};
use s3s::{s3_error, S3Result};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::authz::{self, Caller, ConnInfo, Question};
use crate::error::Error;
use crate::platform::{Platform, Principal};
use crate::policy::{Facts, Kind as PolicyKind, Policy};
use crate::store::Engine;
use crate::sts;

/// What the access check learned about a request, for its access record.
/// `server.rs` puts one into every request's extensions; s3s hands the same
/// extensions to [`S3Access`].
#[derive(Default)]
pub struct AccessSlot {
    inner: Mutex<SlotData>,
}

#[derive(Default, Clone)]
pub(crate) struct SlotData {
    pub access_key: Option<String>,
    pub owner_id: Option<String>,
    pub operation: Option<String>,
    pub bucket: Option<String>,
    pub key: Option<String>,
}

impl AccessSlot {
    pub(crate) fn set_access_key(&self, ak: String) {
        self.inner.lock().access_key = Some(ak);
    }

    /// For requests s3s never sees (CORS preflight).
    pub(crate) fn set_target(&self, operation: &str, bucket: Option<String>) {
        let mut g = self.inner.lock();
        g.operation = Some(operation.to_string());
        g.bucket = bucket;
    }

    pub(crate) fn snapshot(&self) -> SlotData {
        self.inner.lock().clone()
    }
}

/// Held in the request extensions until s3s drops the request.
#[derive(Clone)]
struct KeyPermit {
    _held: Arc<OwnedSemaphorePermit>,
}

pub struct PlatformAccess {
    engine: Arc<Engine>,
    platform: Arc<dyn Platform>,
    /// Per-key in-flight limit (plan §7.2); entries exist only for known keys.
    per_key: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl PlatformAccess {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            platform: engine.platform().clone(),
            engine,
            per_key: Mutex::new(HashMap::new()),
        }
    }

    fn key_permit(&self, access_key: &str) -> Option<S3Result<KeyPermit>> {
        let limit = self.platform.max_requests_per_key();
        if limit == 0 {
            return None;
        }
        let sem = self
            .per_key
            .lock()
            .entry(access_key.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(limit)))
            .clone();
        Some(match sem.try_acquire_owned() {
            Ok(p) => Ok(KeyPermit { _held: Arc::new(p) }),
            Err(_) => Err(s3s::S3Error::with_message(
                s3s::S3ErrorCode::SlowDown,
                "Too many concurrent requests for this access key.",
            )),
        })
    }

    /// The parent key's identity and the session policy of STS session
    /// credentials (plan §7.5), after checking the session token.
    async fn session(
        &self,
        access_key: &str,
        token: Option<&str>,
    ) -> S3Result<(Principal, Option<Arc<Policy>>)> {
        let invalid = || {
            s3s::S3Error::with_message(
                s3s::S3ErrorCode::InvalidToken,
                "The provided token is malformed or otherwise invalid.",
            )
        };
        if !self.platform.security().sts_enabled {
            return Err(s3s::S3Error::with_message(
                s3s::S3ErrorCode::InvalidAccessKeyId,
                "STS sessions are disabled on this instance.",
            ));
        }
        let token = token.ok_or_else(|| {
            s3s::S3Error::with_message(
                s3s::S3ErrorCode::InvalidToken,
                "Session credentials need x-amz-security-token.",
            )
        })?;
        let kid = sts::key_id_of(access_key).ok_or_else(invalid)?;
        if sts::token_key_id(token).as_deref() != Some(kid) {
            return Err(invalid());
        }
        let key = self.platform.sts_key(Some(kid)).await.map_err(|e| {
            tracing::debug!("s3: STS key {kid} unavailable: {e}");
            invalid()
        })?;
        let claims = sts::open_token(&key, token).ok_or_else(invalid)?;
        if claims.access_key != access_key || sts::is_session_key(&claims.parent) {
            return Err(invalid());
        }
        if crate::store::volume::now_ms() >= claims.expires_ms {
            return Err(s3s::S3Error::with_message(
                s3s::S3ErrorCode::ExpiredToken,
                "The provided token has expired.",
            ));
        }
        // The parent key is looked up again on every request: revoking or
        // disabling it ends its sessions at once.
        let mut principal = match self.platform.lookup_key(&claims.parent).await {
            Ok(Some(e)) => e.principal,
            Ok(None) => {
                return Err(s3s::S3Error::with_message(
                    s3s::S3ErrorCode::InvalidToken,
                    "The key this session was made from is no longer valid.",
                ))
            }
            Err(e) => {
                tracing::warn!("s3 key lookup failed: {e}");
                return Err(s3_error!(InternalError));
            }
        };
        let policy = match &claims.policy {
            None => None,
            Some(text) => Some(Arc::new(
                Policy::parse(text, PolicyKind::Session).map_err(|_| invalid())?,
            )),
        };
        principal.session_key = Some(access_key.to_string());
        Ok((principal, policy))
    }
}

/// Unsigned requests that look signed are refused instead of being served
/// as anonymous (s3s #934, #953; plan §3.6).
fn reject_ambiguous_anonymous(headers: &http::HeaderMap, query: Option<&str>) -> S3Result<()> {
    let refuse = || {
        s3s::S3Error::with_message(
            s3s::S3ErrorCode::AccessDenied,
            "The request is neither validly signed nor anonymous.",
        )
    };
    if headers.contains_key(http::header::AUTHORIZATION) {
        return Err(refuse());
    }
    let streaming = headers
        .get("x-amz-content-sha256")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("STREAMING-"));
    if streaming || headers.contains_key("x-amz-security-token") {
        return Err(refuse());
    }
    let signed_query = query_pairs(query).any(|(k, _)| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "x-amz-credential"
                | "x-amz-signature"
                | "x-amz-algorithm"
                | "x-amz-security-token"
                | "awsaccesskeyid"
                | "signature"
        )
    });
    if signed_query {
        return Err(refuse());
    }
    Ok(())
}

fn query_pairs(query: Option<&str>) -> impl Iterator<Item = (String, String)> + '_ {
    query
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(k), percent_decode(v))
        })
}

/// The session token of a request (header, or query of a presigned URL).
fn security_token(headers: &http::HeaderMap, query: Option<&str>) -> Option<String> {
    if let Some(v) = headers.get("x-amz-security-token") {
        return v.to_str().ok().map(str::to_string);
    }
    query_pairs(query)
        .find(|(k, _)| k == "X-Amz-Security-Token")
        .map(|(_, v)| v)
}

/// Condition facts carried by the request itself (plan §7.4).
pub(crate) fn request_facts(op: &str, headers: &http::HeaderMap, query: Option<&str>) -> Facts {
    let mut f = Facts::default();
    let listing = matches!(
        op,
        "ListObjects" | "ListObjectsV2" | "ListObjectVersions" | "ListMultipartUploads"
    );
    for (k, v) in query_pairs(query) {
        match k.as_str() {
            "prefix" if listing => f.prefix = Some(v),
            "delimiter" if listing => f.delimiter = Some(v),
            "max-keys" if listing => f.max_keys = Some(v),
            "versionId" if !v.is_empty() => f.version_id = Some(v),
            _ => {}
        }
    }
    for name in [
        "x-amz-server-side-encryption",
        "x-amz-server-side-encryption-customer-algorithm",
        "x-amz-copy-source",
        "x-amz-metadata-directive",
        "x-amz-acl",
    ] {
        for v in headers.get_all(name) {
            if let Ok(v) = v.to_str() {
                f.headers.push((name.to_string(), v.to_string()));
            }
        }
    }
    if let Some(t) = headers.get("x-amz-tagging").and_then(|v| v.to_str().ok()) {
        f.request_tags = Some(query_pairs(Some(t)).collect());
    }
    f
}

#[async_trait::async_trait]
impl S3Access for PlatformAccess {
    async fn check(&self, cx: &mut S3AccessContext<'_>) -> S3Result<()> {
        let (bucket, key) = match cx.s3_path() {
            s3s::path::S3Path::Root => (None, None),
            s3s::path::S3Path::Bucket { bucket } => (Some(bucket.to_string()), None),
            s3s::path::S3Path::Object { bucket, key } => {
                (Some(bucket.to_string()), Some(key.to_string()))
            }
        };
        let op = cx.s3_op().name().to_string();
        let slot = cx.extensions_mut().get::<Arc<AccessSlot>>().cloned();
        if let Some(slot) = &slot {
            let mut d = slot.inner.lock();
            d.operation = Some(op.clone());
            d.bucket = bucket.clone();
            d.key = key.clone();
        }
        let conn = cx
            .extensions_mut()
            .get::<ConnInfo>()
            .copied()
            .unwrap_or_default();
        let query = cx.uri().query().map(str::to_string);
        let facts = request_facts(&op, cx.headers(), query.as_deref());
        let token = security_token(cx.headers(), query.as_deref());
        let caller = match cx.credentials() {
            None => {
                reject_ambiguous_anonymous(cx.headers(), query.as_deref())?;
                Caller {
                    principal: None,
                    session_policy: None,
                    conn,
                }
            }
            Some(cred) if sts::is_session_key(&cred.access_key) => {
                let ak = cred.access_key.clone();
                let (principal, session_policy) = self.session(&ak, token.as_deref()).await?;
                Caller {
                    principal: Some(principal),
                    session_policy,
                    conn,
                }
            }
            Some(cred) => {
                if token.as_deref().is_some_and(|t| !t.is_empty()) {
                    return Err(s3s::S3Error::with_message(
                        s3s::S3ErrorCode::InvalidToken,
                        "A security token is only valid with session credentials.",
                    ));
                }
                let principal = match self.platform.lookup_key(&cred.access_key).await {
                    Ok(Some(e)) => e.principal,
                    Ok(None) => return Err(s3_error!(InvalidAccessKeyId)),
                    Err(e) => {
                        tracing::warn!("s3 key lookup failed: {e}");
                        return Err(s3_error!(InternalError));
                    }
                };
                Caller {
                    principal: Some(principal),
                    session_policy: None,
                    conn,
                }
            }
        };
        if let (Some(slot), Some(p)) = (&slot, &caller.principal) {
            slot.inner.lock().owner_id = Some(p.owner_id.clone());
        }
        let prefix = list_prefix(&op, query.as_deref());
        let q = Question {
            operation: &op,
            bucket: bucket.as_deref(),
            key: key.as_deref(),
            list_prefix: prefix.as_deref(),
            facts,
        };
        match authz::authorize(&self.engine, &caller, q).await {
            Ok(()) => {}
            Err(Error::AccessDenied(msg)) => {
                return Err(s3s::S3Error::with_message(
                    s3s::S3ErrorCode::AccessDenied,
                    msg,
                ))
            }
            Err(e) => {
                tracing::warn!("s3 authorization failed: {e}");
                return Err(s3_error!(InternalError));
            }
        }
        if let Some(p) = &caller.principal {
            if let Some(permit) = self.key_permit(&p.access_key) {
                cx.extensions_mut().insert(permit?);
            }
        }
        cx.extensions_mut().insert(
            caller
                .principal
                .clone()
                .unwrap_or_else(Principal::anonymous),
        );
        cx.extensions_mut().insert(caller);
        Ok(())
    }
}

/// The decoded `prefix` query parameter of a listing operation; `Some("")`
/// when a listing has none (the whole bucket), `None` for other operations.
fn list_prefix(op: &str, query: Option<&str>) -> Option<String> {
    if !matches!(
        op,
        "ListObjects" | "ListObjectsV2" | "ListObjectVersions" | "ListMultipartUploads"
    ) {
        return None;
    }
    let found = query
        .unwrap_or("")
        .split('&')
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .find(|(k, _)| *k == "prefix")
        .map(|(_, v)| percent_decode(v));
    Some(found.unwrap_or_default())
}

fn percent_decode(s: &str) -> String {
    fn hex(c: u8) -> Option<u8> {
        (c as char).to_digit(16).map(|d| d as u8)
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => match (hex(b[i + 1]), hex(b[i + 2])) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 3;
                    continue;
                }
                _ => out.push(b'%'),
            },
            // Form encoding, as s3s reads the query.
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
