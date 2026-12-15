//! s3s `S3Access`: every request must be signed, then the [`Platform`] decides.
//!
//! Anonymous requests are always refused here. This also closes two s3s 0.17.0
//! gaps fixed only on its `main` (plan §3.6): an ambiguous `Authorization`
//! header was served as anonymous (#934), and an anonymous
//! `STREAMING-UNSIGNED-PAYLOAD-TRAILER` upload stored the chunk framing as the
//! object body (#953). SigV2 is off in `S3Config` (`enable_sig_v2 = false`).

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use s3s::access::{S3Access, S3AccessContext};
use s3s::{s3_error, S3Result};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::Error;
use crate::platform::{AuthzRequest, Platform, Principal};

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
    platform: Arc<dyn Platform>,
    /// Per-key in-flight limit (plan §7.2); entries exist only for known keys.
    per_key: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl PlatformAccess {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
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
        let Some(cred) = cx.credentials() else {
            return Err(s3_error!(AccessDenied, "Anonymous access is not allowed."));
        };
        let principal: Principal = match self.platform.lookup_key(&cred.access_key).await {
            Ok(Some(e)) => e.principal,
            Ok(None) => return Err(s3_error!(InvalidAccessKeyId)),
            Err(e) => {
                tracing::warn!("s3 key lookup failed: {e}");
                return Err(s3_error!(InternalError));
            }
        };
        if let Some(slot) = &slot {
            slot.inner.lock().owner_id = Some(principal.owner_id.clone());
        }
        let prefix = list_prefix(&op, cx.uri().query());
        let req = AuthzRequest {
            principal: Some(&principal),
            operation: &op,
            bucket: bucket.as_deref(),
            key: key.as_deref(),
            prefix: prefix.as_deref(),
        };
        match self.platform.authorize(&req).await {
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
        if let Some(permit) = self.key_permit(&principal.access_key) {
            cx.extensions_mut().insert(permit?);
        }
        cx.extensions_mut().insert(principal);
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
