//! s3s `S3Auth`: secrets for SigV4 verification come from the [`Platform`].

use std::sync::Arc;

use s3s::auth::{S3Auth, SecretKey};
use s3s::{s3_error, S3Result};

use crate::platform::Platform;

pub struct PlatformAuth {
    platform: Arc<dyn Platform>,
}

impl PlatformAuth {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self { platform }
    }
}

#[async_trait::async_trait]
impl S3Auth for PlatformAuth {
    async fn get_secret_key(&self, access_key: &str) -> S3Result<SecretKey> {
        match self.platform.lookup_key(access_key).await {
            Ok(Some(entry)) => Ok(SecretKey::from(entry.secret)),
            Ok(None) => Err(s3_error!(InvalidAccessKeyId)),
            Err(e) => {
                tracing::warn!("s3 key lookup failed: {e}");
                Err(s3_error!(InternalError))
            }
        }
    }
}
