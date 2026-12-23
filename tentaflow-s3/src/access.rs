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
use crate::relay::UploadPlaces;
use crate::store::Engine;
use crate::sts;

/// What the access check learned about a request, for its access record.
/// `server.rs` puts one into every request's extensions; s3s hands the same
/// extensions to [`S3Access`].
#[derive(Default)]
pub struct AccessSlot {
    inner: Mutex<SlotData>,
    /// The access check was reached: the signature is valid, or there is
    /// none, and nothing more is read of the body before the rights are known.
    checked: std::sync::atomic::AtomicBool,
}

#[derive(Default, Clone)]
pub(crate) struct SlotData {
    /// Only a key whose signature was verified.
    pub access_key: Option<String>,
    pub owner_id: Option<String>,
    pub operation: Option<String>,
    pub bucket: Option<String>,
    pub key: Option<String>,
    /// STS session requests: the parent key.
    pub session_parent: Option<String>,
    pub session_name: Option<String>,
    /// AssumeRole: the session key it issued.
    pub session_issued: Option<String>,
}

/// A request this node does not serve after all, mostly one whose bucket
/// another node keeps, with no answer from there. It runs here through the
/// signature check only, with its body left out, and never reaches an
/// operation ([`PlatformAccess`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unserved {
    /// The node cannot be reached, or gave no answer.
    Unavailable,
    /// Too many requests of this client are in flight there, or the node
    /// has no room for one more.
    SlowDown,
    /// The name belongs to another bucket than the one it was taken for.
    Replaced,
}

impl Unserved {
    pub(crate) fn of(e: &Error) -> Self {
        match e {
            Error::WritesPaused | Error::Busy(_) => Self::SlowDown,
            _ => Self::Unavailable,
        }
    }

    fn answer(self) -> s3s::S3Error {
        match self {
            Self::Unavailable => s3s::S3Error::with_message(
                s3s::S3ErrorCode::ServiceUnavailable,
                "The bucket cannot be reached now; please retry.",
            ),
            Self::SlowDown => s3s::S3Error::with_message(
                s3s::S3ErrorCode::SlowDown,
                "Too many requests in flight; please retry.",
            ),
            Self::Replaced => s3s::S3Error::with_message(
                s3s::S3ErrorCode::OperationAborted,
                "The bucket of this name was replaced by another one; please retry.",
            ),
        }
    }
}

impl AccessSlot {
    pub(crate) fn set_session(
        &self,
        parent: Option<String>,
        name: Option<String>,
        issued: Option<String>,
    ) {
        let mut g = self.inner.lock();
        g.session_parent = parent;
        g.session_name = name;
        g.session_issued = issued;
    }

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

    /// The key whose signature was verified; for a session its parent key.
    pub(crate) fn caller(&self) -> Option<String> {
        let g = self.inner.lock();
        g.session_parent.clone().or_else(|| g.access_key.clone())
    }

    /// The signature of the request was checked; `key` is the one it has.
    pub(crate) fn set_checked(&self, key: Option<&str>) {
        self.checked
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(key) = key {
            self.set_access_key(key.to_string());
        }
    }

    /// Ends when the signature was not checked within `limit`.
    pub(crate) async fn unchecked_for(&self, limit: std::time::Duration) {
        tokio::time::sleep(limit).await;
        if self.checked.load(std::sync::atomic::Ordering::Acquire) {
            std::future::pending::<()>().await;
        }
    }
}

/// What tells who sent a request; s3s verified the signature.
pub(crate) struct Signed<'a> {
    pub credentials: Option<&'a s3s::auth::Credentials>,
    pub headers: &'a http::HeaderMap,
    pub query: Option<&'a str>,
    pub conn: ConnInfo,
    pub slot: Option<&'a AccessSlot>,
}

/// Held in the request extensions until s3s drops the request.
#[derive(Clone)]
pub(crate) struct KeyPermit {
    _held: Arc<OwnedSemaphorePermit>,
}

/// The clones of one share its limits.
#[derive(Clone)]
pub struct PlatformAccess {
    engine: Arc<Engine>,
    platform: Arc<dyn Platform>,
    /// Per-key in-flight limit (plan §7.2): entries for known keys and, for
    /// unsigned requests, per client address (`anon:<ip>`).
    per_key: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
    /// Parsed session policies by the SHA-256 of their text: a session
    /// sends the same policy with every request.
    session_policies: Arc<Mutex<HashMap<[u8; 32], Arc<Policy>>>>,
}

/// Idle entries of `per_key` are dropped once it holds this many.
const PER_KEY_ENTRIES: usize = 4096;
/// Parsed session policies kept (cleared when full).
const SESSION_POLICY_CACHE: usize = 1024;

impl PlatformAccess {
    pub fn new(engine: Arc<Engine>) -> Self {
        Self {
            platform: engine.platform().clone(),
            engine,
            per_key: Default::default(),
            session_policies: Default::default(),
        }
    }

    fn key_permit(&self, access_key: &str) -> Option<S3Result<KeyPermit>> {
        let limit = self.platform.max_requests_per_key();
        if limit == 0 {
            return None;
        }
        let sem = {
            let mut map = self.per_key.lock();
            if !map.contains_key(access_key) && map.len() >= PER_KEY_ENTRIES {
                // Nothing in flight and nobody holding it: forget it.
                map.retain(|_, s| Arc::strong_count(s) > 1 || s.available_permits() < limit);
            }
            map.entry(access_key.to_string())
                .or_insert_with(|| Arc::new(Semaphore::new(limit)))
                .clone()
        };
        Some(match sem.try_acquire_owned() {
            Ok(p) => Ok(KeyPermit { _held: Arc::new(p) }),
            Err(_) => Err(s3s::S3Error::with_message(
                s3s::S3ErrorCode::SlowDown,
                "Too many concurrent requests for this access key.",
            )),
        })
    }

    /// The caller's place under the limit of requests in flight; unsigned
    /// requests (a public bucket) are limited per client address.
    pub(crate) fn permit(&self, caller: &Caller) -> S3Result<Option<KeyPermit>> {
        let key = match (&caller.principal, caller.conn.ip) {
            (Some(p), _) => p.access_key.clone(),
            (None, Some(ip)) => anonymous_permit_key(ip),
            (None, None) => return Ok(None),
        };
        self.key_permit(&key).transpose()
    }

    /// Who sent the request: a key, an STS session or nobody. Notes them in
    /// the request's access record.
    pub(crate) async fn caller(&self, req: Signed<'_>) -> S3Result<Caller> {
        let token = security_token(req.headers, req.query);
        let mut session_policy = None;
        let principal = match req.credentials {
            None => {
                reject_ambiguous_anonymous(req.headers, req.query)?;
                None
            }
            Some(cred) if sts::is_session_key(&cred.access_key) => {
                let (principal, claims) = verify_session(
                    &*self.platform,
                    &cred.access_key,
                    token.as_deref(),
                    crate::store::volume::now_ms(),
                )
                .await?;
                if let Some(text) = &claims.policy {
                    let policy = self.session_policy(text);
                    let policy =
                        policy.ok_or_else(|| invalid_token("The session policy is not valid."))?;
                    session_policy = Some(policy);
                }
                if let Some(slot) = req.slot {
                    slot.set_session(Some(claims.parent), claims.session_name, None);
                }
                Some(principal)
            }
            Some(cred) => {
                if token.as_deref().is_some_and(|t| !t.is_empty()) {
                    return Err(invalid_token(
                        "A security token is only valid with session credentials.",
                    ));
                }
                match self.platform.lookup_key(&cred.access_key).await {
                    Ok(Some(e)) => Some(e.principal),
                    Ok(None) => return Err(s3_error!(InvalidAccessKeyId)),
                    Err(e) => {
                        tracing::warn!("s3 key lookup failed: {e}");
                        return Err(s3_error!(InternalError));
                    }
                }
            }
        };
        if let (Some(slot), Some(p)) = (req.slot, &principal) {
            slot.inner.lock().owner_id = Some(p.owner_id.clone());
        }
        Ok(Caller {
            principal,
            session_policy,
            conn: req.conn,
        })
    }

    /// The parsed session policy, from the cache when this text was seen.
    fn session_policy(&self, text: &str) -> Option<Arc<Policy>> {
        use sha2::Digest as _;
        let digest: [u8; 32] = sha2::Sha256::digest(text.as_bytes()).into();
        if let Some(p) = self.session_policies.lock().get(&digest) {
            return Some(p.clone());
        }
        let parsed = Arc::new(Policy::parse(text, PolicyKind::Session).ok()?);
        let mut cache = self.session_policies.lock();
        if cache.len() >= SESSION_POLICY_CACHE {
            cache.clear();
        }
        cache.insert(digest, parsed.clone());
        Some(parsed)
    }
}

fn invalid_token(msg: &'static str) -> s3s::S3Error {
    s3s::S3Error::with_message(s3s::S3ErrorCode::InvalidToken, msg)
}

/// Checks STS session credentials at `now_ms` (plan §7.5) and returns the
/// parent key's identity and the session's claims. A session is refused
/// when STS is off, its token does not open with the CURRENT STS key (a
/// rotation ends the sessions of the older keys), it has expired, it is
/// older than the instance's longest session now allows (lowering it
/// applies to issued sessions), it was issued at or before a revocation
/// (instance-wide: [`crate::platform::SecuritySettings::sts_not_before_ms`],
/// set again whenever STS is switched on; per parent key:
/// [`Platform::sessions_revoked_until`]), or its parent key is gone.
pub(crate) async fn verify_session(
    platform: &dyn Platform,
    access_key: &str,
    token: Option<&str>,
    now_ms: i64,
) -> S3Result<(Principal, sts::Claims)> {
    const MALFORMED: &str = "The provided token is malformed or otherwise invalid.";
    let security = platform.security();
    if !security.sts_enabled {
        return Err(s3s::S3Error::with_message(
            s3s::S3ErrorCode::InvalidAccessKeyId,
            "STS sessions are disabled on this instance.",
        ));
    }
    let token =
        token.ok_or_else(|| invalid_token("Session credentials need x-amz-security-token."))?;
    let kid = sts::key_id_of(access_key).ok_or_else(|| invalid_token(MALFORMED))?;
    if sts::token_key_id(token).as_deref() != Some(kid) {
        return Err(invalid_token(MALFORMED));
    }
    let key = platform.sts_key(Some(kid)).await.map_err(|e| {
        tracing::debug!("s3: STS key {kid} unavailable: {e}");
        invalid_token(MALFORMED)
    })?;
    let claims = sts::open_token(&key, token).ok_or_else(|| invalid_token(MALFORMED))?;
    if claims.access_key != access_key || sts::is_session_key(&claims.parent) {
        return Err(invalid_token(MALFORMED));
    }
    match platform.sts_key(None).await {
        Ok(current) if current.id == kid => {}
        Ok(_) => {
            return Err(invalid_token(
                "The STS key of this session was rotated; assume the role again.",
            ))
        }
        Err(e) => {
            tracing::warn!("s3: no current STS key: {e}");
            return Err(s3_error!(InternalError));
        }
    }
    // A token issued by a node whose clock runs ahead would outlive the
    // revocations of the others by the difference (audit S3-6-2 N11).
    if claims.issued_ms > now_ms + MAX_ISSUED_AHEAD_MS {
        return Err(invalid_token(
            "The session was issued in the future; check the clocks of the nodes.",
        ));
    }
    let longest_ms = i64::from(security.sts_max_session_secs) * 1000;
    if now_ms >= claims.expires_ms || now_ms - claims.issued_ms >= longest_ms {
        return Err(s3s::S3Error::with_message(
            s3s::S3ErrorCode::ExpiredToken,
            "The provided token has expired.",
        ));
    }
    if claims.issued_ms <= security.sts_not_before_ms {
        return Err(invalid_token("The sessions of this instance were revoked."));
    }
    match platform.sessions_revoked_until(&claims.parent).await {
        Ok(until) if claims.issued_ms <= until => {
            return Err(invalid_token("The sessions of this key were revoked."))
        }
        Ok(_) => {}
        Err(e) => {
            tracing::warn!("s3: session revocations unreadable: {e}");
            return Err(s3_error!(InternalError));
        }
    }
    // The parent key is looked up again on every request: revoking or
    // disabling it ends its sessions at once.
    let mut principal = match platform.lookup_key(&claims.parent).await {
        Ok(Some(e)) => e.principal,
        Ok(None) => {
            return Err(invalid_token(
                "The key this session was made from is no longer valid.",
            ))
        }
        Err(e) => {
            tracing::warn!("s3 key lookup failed: {e}");
            return Err(s3_error!(InternalError));
        }
    };
    principal.session_key = Some(access_key.to_string());
    principal.session_name = claims.session_name.clone();
    Ok((principal, claims))
}

/// How far ahead of this node's clock a session's issue time may be: the
/// tolerance of the instance keys' dates (`MAX_VERSION_LEAD_MS` of the
/// host's key sync).
pub const MAX_ISSUED_AHEAD_MS: i64 = 120_000;

/// The in-flight limit's key of an unsigned request: the client address,
/// for IPv6 its /64 (one host gets a whole /64 and could take a new
/// address per request, audit S3-6-2 N17).
fn anonymous_permit_key(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V4(v4) => format!("anon:{v4}"),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => format!("anon:{v4}"),
            None => {
                let s = v6.segments();
                format!("anon:{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        },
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
    if is_signed_link(query) {
        return Err(refuse());
    }
    Ok(())
}

/// Whose share of the uploads from other nodes a request takes (audits N2,
/// R4): that of the person or service behind the caller's key, which all
/// of their keys share, or for an unsigned caller that of its address. And
/// the link it came through, which has a smaller part of its owner's share:
/// every use of one URL, by anybody, is the same link.
fn upload_share(
    principal: Option<&Principal>,
    ip: Option<std::net::IpAddr>,
    query: Option<&str>,
) -> (String, Option<String>) {
    let Some(p) = principal else {
        return (ip.map(anonymous_permit_key).unwrap_or_default(), None);
    };
    let owner = match p.owner_id.as_str() {
        "" | crate::platform::ANONYMOUS_OWNER => format!("access:{}", p.access_key),
        owner => format!("owner:{owner}"),
    };
    let link = query_pairs(query)
        .find(|(k, _)| {
            matches!(
                k.to_ascii_lowercase().as_str(),
                "x-amz-signature" | "signature"
            )
        })
        .map(|(_, signature)| format!("link:{signature}"));
    (owner, link)
}

/// Does the query sign the request, or try to?
pub fn is_signed_link(query: Option<&str>) -> bool {
    query_pairs(query).any(|(k, _)| {
        matches!(
            k.to_ascii_lowercase().as_str(),
            "x-amz-credential"
                | "x-amz-signature"
                | "x-amz-algorithm"
                | "x-amz-security-token"
                | "awsaccesskeyid"
                | "signature"
        )
    })
}

pub(crate) fn query_pairs(query: Option<&str>) -> impl Iterator<Item = (String, String)> + '_ {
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
            slot.set_checked(cx.credentials().map(|c| c.access_key.as_str()));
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
        let unserved = cx.extensions_mut().get::<Unserved>().copied();
        let query = cx.uri().query().map(str::to_string);
        let facts = request_facts(&op, cx.headers(), query.as_deref());
        let caller = self
            .caller(Signed {
                credentials: cx.credentials(),
                headers: cx.headers(),
                query: query.as_deref(),
                conn,
                slot: slot.as_deref(),
            })
            .await?;
        let prefix = list_prefix(&op, query.as_deref());
        let q = Question {
            operation: &op,
            bucket: bucket.as_deref(),
            key: key.as_deref(),
            list_prefix: prefix.as_deref(),
            away: unserved.is_some(),
            facts,
        };
        match authz::authorize_access(&self.engine, &caller, q).await {
            Ok(()) => {}
            Err(Error::AccessDenied(msg)) => {
                return Err(s3s::S3Error::with_message(
                    s3s::S3ErrorCode::AccessDenied,
                    msg,
                ))
            }
            // The bucket whose rights were asked for is gone, or another one
            // has its name by now.
            Err(Error::NoSuchBucket) => return Err(s3_error!(NoSuchBucket)),
            Err(e) => {
                tracing::warn!("s3 authorization failed: {e}");
                return Err(s3_error!(InternalError));
            }
        }
        // Only a caller with a valid signature and a key whose scope allows
        // this bucket comes here and is told that it cannot be reached
        // (audits S3-8-1 A-2, S3-8-1-3 W2); anybody else was answered as for
        // any bucket this node does not have. The body was left out: the
        // request never gets as far as the operation.
        if let Some(u) = unserved {
            return Err(u.answer());
        }
        if let Some(permit) = self.permit(&caller)? {
            cx.extensions_mut().insert(permit);
        }
        // An upload passed on by another node, in the share of its owner.
        if let Some(places) = cx.extensions_mut().get::<UploadPlaces>().cloned() {
            let (owner, link) = upload_share(caller.principal.as_ref(), conn.ip, query.as_deref());
            let Some(place) = places.enter(&owner, link.as_deref()).await else {
                tracing::warn!("s3: no place for one more upload from another node");
                return Err(Unserved::SlowDown.answer());
            };
            cx.extensions_mut().insert(place);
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
    // The name decoded as well, as s3s reads it (audit N3).
    let found = query_pairs(query)
        .find(|(k, _)| k == "prefix")
        .map(|(_, v)| v);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{SecuritySettings, StaticPlatform};

    const T0: i64 = 1_700_000_000_000;
    const HOUR_MS: i64 = 3_600_000;

    fn platform() -> StaticPlatform {
        StaticPlatform::new(
            [
                ("AKPARENT".to_string(), "s1".to_string()),
                ("AKOTHER".to_string(), "s2".to_string()),
            ],
            None,
        )
        .unwrap()
    }

    async fn session(p: &StaticPlatform, parent: &str, secs: u32, at: i64) -> sts::Issued {
        let key = p.sts_key(None).await.unwrap();
        sts::issue(&key, parent, secs, None, None, Some("s".into()), at).unwrap()
    }

    async fn check(p: &StaticPlatform, s: &sts::Issued, at: i64) -> S3Result<Principal> {
        verify_session(p, &s.access_key, Some(&s.token), at)
            .await
            .map(|(pr, _)| pr)
    }

    fn code(r: S3Result<Principal>) -> s3s::S3ErrorCode {
        r.expect_err("session accepted").code().clone()
    }

    /// Audit R4: the uploads of all the keys of one owner count against one
    /// share, and those through one link against a part of it as well; an
    /// unsigned caller has the share of its address.
    #[test]
    fn uploads_count_against_the_owner_and_the_link() {
        let key = |access: &str, owner: &str| Principal {
            access_key: access.into(),
            owner_id: owner.into(),
            ..Principal::anonymous()
        };
        let ip = Some("10.0.0.1".parse().unwrap());
        let (owner, link) = upload_share(Some(&key("AK1", "user:7")), ip, None);
        assert_eq!(link, None);
        let other = upload_share(Some(&key("AK2", "user:7")), None, Some("prefix=x"));
        assert_eq!(
            other,
            (owner.clone(), None),
            "another key of the same person"
        );
        assert_ne!(upload_share(Some(&key("AK1", "user:8")), ip, None).0, owner);
        let v4 = "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AK1%2Fx&X-Amz-Signature=abc";
        let by_link = upload_share(Some(&key("AK1", "user:7")), ip, Some(v4));
        assert_eq!(by_link, (owner.clone(), Some("link:abc".to_string())));
        let v2 = "AWSAccessKeyId=AK1&Expires=1&Signature=de%2Bf";
        let by_link = upload_share(Some(&key("AK1", "user:7")), ip, Some(v2));
        assert_eq!(by_link.1.as_deref(), Some("link:de+f"));
        assert_eq!(
            upload_share(None, ip, Some(v4)),
            ("anon:10.0.0.1".to_string(), None)
        );
        assert_eq!(
            upload_share(Some(&key("AK9", "")), ip, None).0,
            "access:AK9"
        );
    }

    /// W5: every way a session ends, with the time injected.
    #[tokio::test]
    async fn sessions_end_on_expiry_rotation_revocation_and_lowered_maximum() {
        use s3s::S3ErrorCode as C;
        let p = platform();
        let s = session(&p, "AKPARENT", 3600, T0).await;
        let who = check(&p, &s, T0 + 1).await.unwrap();
        assert_eq!(who.access_key, "AKPARENT");
        assert_eq!(who.session_key.as_deref(), Some(s.access_key.as_str()));
        assert_eq!(who.session_name.as_deref(), Some("s"));

        // Audit S3-6-2 N11: a session issued by a node whose clock runs
        // ahead is refused beyond the tolerance, not kept alive past the
        // revocations of the others.
        let ahead = session(&p, "AKPARENT", 3600, T0 + 10 * 60_000).await;
        assert_eq!(code(check(&p, &ahead, T0).await), C::InvalidToken);
        let near = session(&p, "AKPARENT", 3600, T0 + 60_000).await;
        assert!(check(&p, &near, T0).await.is_ok());

        // Expired.
        assert_eq!(code(check(&p, &s, T0 + HOUR_MS).await), C::ExpiredToken);
        // Older than the lowered longest session (15 min) although its own
        // expiry is an hour.
        p.set_security(SecuritySettings {
            sts_max_session_secs: 900,
            ..Default::default()
        });
        assert_eq!(code(check(&p, &s, T0 + 901_000).await), C::ExpiredToken);
        assert!(check(&p, &s, T0 + 899_000).await.is_ok());
        p.set_security(SecuritySettings::default());

        // Revoked for the whole instance (also what switching STS on again
        // sets): older sessions refused, newer ones accepted.
        p.revoke_sessions(None, T0 + 10);
        assert_eq!(code(check(&p, &s, T0 + 20).await), C::InvalidToken);
        let s2 = session(&p, "AKPARENT", 3600, T0 + 11).await;
        assert!(check(&p, &s2, T0 + 20).await.is_ok());

        // Revoked for one parent key only.
        let other = session(&p, "AKOTHER", 3600, T0 + 11).await;
        p.revoke_sessions(Some("AKPARENT"), T0 + 30);
        assert_eq!(code(check(&p, &s2, T0 + 40).await), C::InvalidToken);
        assert!(check(&p, &other, T0 + 40).await.is_ok());
        let s3 = session(&p, "AKPARENT", 3600, T0 + 31).await;
        assert!(check(&p, &s3, T0 + 40).await.is_ok());

        // STS off: every session refused.
        p.set_security(SecuritySettings {
            sts_enabled: false,
            sts_not_before_ms: T0 + 10,
            ..Default::default()
        });
        assert_eq!(code(check(&p, &s3, T0 + 40).await), C::InvalidAccessKeyId);
        p.set_security(SecuritySettings {
            sts_not_before_ms: T0 + 10,
            ..Default::default()
        });

        // A rotated STS key ends the sessions made with the old one.
        p.rotate_sts().unwrap();
        assert_eq!(code(check(&p, &s3, T0 + 40).await), C::InvalidToken);
        assert_eq!(code(check(&p, &other, T0 + 40).await), C::InvalidToken);
        let s4 = session(&p, "AKOTHER", 3600, T0 + 41).await;
        assert!(check(&p, &s4, T0 + 50).await.is_ok());
    }

    /// Tokens and keys that do not belong together are refused.
    #[tokio::test]
    async fn mismatched_forged_and_orphaned_sessions_are_refused() {
        use s3s::S3ErrorCode as C;
        let p = platform();
        let a = session(&p, "AKPARENT", 3600, T0).await;
        let b = session(&p, "AKPARENT", 3600, T0).await;
        // The token of one session with the access key of another.
        let swapped = verify_session(&p, &a.access_key, Some(&b.token), T0 + 1)
            .await
            .map(|(pr, _)| pr);
        assert_eq!(code(swapped), C::InvalidToken);
        // No token.
        let none = verify_session(&p, &a.access_key, None, T0 + 1)
            .await
            .map(|(pr, _)| pr);
        assert_eq!(code(none), C::InvalidToken);
        // A forged key id in the access key (another one, or none known).
        let real = sts::key_id_of(&a.access_key).unwrap().to_string();
        for kid in ["ZZZZ", "AAAA"].into_iter().filter(|k| *k != real) {
            let forged = format!("TS{kid}{}", &a.access_key[6..]);
            let r = verify_session(&p, &forged, Some(&a.token), T0 + 1)
                .await
                .map(|(pr, _)| pr);
            assert_eq!(code(r), C::InvalidToken, "{forged}");
        }
        // A session of a parent key that is gone.
        let orphan = session(&p, "AKGONE", 3600, T0).await;
        assert_eq!(code(check(&p, &orphan, T0 + 1).await), C::InvalidToken);
        // A session cannot be the parent of a session (no chaining).
        let chained = session(&p, &a.access_key, 3600, T0).await;
        assert_eq!(code(check(&p, &chained, T0 + 1).await), C::InvalidToken);
    }

    /// Audit S3-6-2 N17: unsigned requests share one in-flight limit per
    /// IPv4 address and per IPv6 /64.
    #[test]
    fn anonymous_requests_are_limited_per_address_and_ipv6_prefix() {
        let k = |s: &str| anonymous_permit_key(s.parse().unwrap());
        assert_eq!(k("192.0.2.7"), "anon:192.0.2.7");
        assert_ne!(k("192.0.2.7"), k("192.0.2.8"));
        assert_eq!(k("2001:db8:1:2::1"), k("2001:db8:1:2:ffff:1:2:3"));
        assert_ne!(k("2001:db8:1:2::1"), k("2001:db8:1:3::1"));
        assert_eq!(k("::ffff:192.0.2.7"), "anon:192.0.2.7");
    }

    /// Audit N3: the prefix of a listing is the one s3s lists, also when its
    /// name is encoded: `+` is a space, `%2B` a plus. The conditions of a
    /// policy see the same.
    #[test]
    fn the_prefix_of_a_listing_is_read_as_s3s_reads_it() {
        for (query, prefix) in [
            ("prefix=a%2Fb+c", "a/b c"),
            ("pre%66ix=a%2Fb+c", "a/b c"),
            ("list-type=2&%70refix=x%2By", "x+y"),
            ("prefixes=x", ""),
            ("", ""),
        ] {
            let listed = list_prefix("ListObjectsV2", Some(query));
            assert_eq!(listed.as_deref(), Some(prefix), "{query}");
            let facts = request_facts("ListObjectsV2", &http::HeaderMap::new(), Some(query));
            assert_eq!(facts.prefix.as_deref().unwrap_or(""), prefix, "{query}");
        }
        assert_eq!(list_prefix("GetObject", Some("prefix=a")), None);
    }
}
