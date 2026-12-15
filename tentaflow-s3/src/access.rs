//! s3s `S3Access`: every request must be signed, then the [`Platform`] decides.
//!
//! Anonymous requests are always refused here. This also closes two s3s 0.17.0
//! gaps fixed only on its `main` (plan §3.6): an ambiguous `Authorization`
//! header was served as anonymous (#934), and an anonymous
//! `STREAMING-UNSIGNED-PAYLOAD-TRAILER` upload stored the chunk framing as the
//! object body (#953). SigV2 is off in `S3Config` (`enable_sig_v2 = false`).

use std::sync::Arc;

use s3s::access::{S3Access, S3AccessContext};
use s3s::{s3_error, S3Result};

use crate::error::Error;
use crate::platform::{AuthzRequest, Platform, Principal};

pub struct PlatformAccess {
    platform: Arc<dyn Platform>,
}

impl PlatformAccess {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self { platform }
    }
}

#[async_trait::async_trait]
impl S3Access for PlatformAccess {
    async fn check(&self, cx: &mut S3AccessContext<'_>) -> S3Result<()> {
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
        let (bucket, key) = match cx.s3_path() {
            s3s::path::S3Path::Root => (None, None),
            s3s::path::S3Path::Bucket { bucket } => (Some(bucket.to_string()), None),
            s3s::path::S3Path::Object { bucket, key } => {
                (Some(bucket.to_string()), Some(key.to_string()))
            }
        };
        let op = cx.s3_op().name();
        let req = AuthzRequest {
            principal: Some(&principal),
            operation: op,
            bucket: bucket.as_deref(),
            key: key.as_deref(),
        };
        match self.platform.authorize(&req).await {
            Ok(()) => {
                cx.extensions_mut().insert(principal);
                Ok(())
            }
            Err(Error::AccessDenied(msg)) => Err(s3s::S3Error::with_message(
                s3s::S3ErrorCode::AccessDenied,
                msg,
            )),
            Err(e) => {
                tracing::warn!("s3 authorization failed: {e}");
                Err(s3_error!(InternalError))
            }
        }
    }
}
