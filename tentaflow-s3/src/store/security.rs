//! Bucket security settings kept in `bucket_config` (plan §7.3, §7.4,
//! decision P5): default encryption and the Public Access Block.

use serde::{Deserialize, Serialize};

/// Default encryption of a bucket, column `bucket_config.encryption`.
///
/// No value (`None` in `BucketConfig`) is the instance default: new objects
/// are encrypted with SSE-S3 (P5) and GetBucketEncryption reports no
/// configuration. `Aes256` is a configuration set by PutBucketEncryption;
/// `Off` an administrator's opt-out (wire request only), after which objects
/// are stored in plain unless the request asks for encryption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketEncryption {
    Aes256,
    Off,
}

impl BucketEncryption {
    pub fn as_str(self) -> &'static str {
        match self {
            BucketEncryption::Aes256 => "AES256",
            BucketEncryption::Off => "none",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "AES256" => Some(BucketEncryption::Aes256),
            "none" => Some(BucketEncryption::Off),
            _ => None,
        }
    }
}

/// Are new objects of a bucket with this setting encrypted by default?
pub fn encrypts_by_default(setting: Option<BucketEncryption>) -> bool {
    setting != Some(BucketEncryption::Off)
}

/// PutPublicAccessBlock of a bucket, column `bucket_config.public_access_block`
/// (JSON). The instance switch "Blokuj dostęp publiczny" acts on top of it:
/// while the switch is on every flag counts as set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicAccessBlock {
    pub block_public_acls: bool,
    pub ignore_public_acls: bool,
    pub block_public_policy: bool,
    pub restrict_public_buckets: bool,
}

impl PublicAccessBlock {
    /// Every flag set: what the instance switch enforces.
    pub const ALL: PublicAccessBlock = PublicAccessBlock {
        block_public_acls: true,
        ignore_public_acls: true,
        block_public_policy: true,
        restrict_public_buckets: true,
    };

    /// The flags in force: the bucket's, or all of them while the instance
    /// blocks public access.
    pub fn effective(bucket: Option<PublicAccessBlock>, instance_blocks: bool) -> Self {
        if instance_blocks {
            Self::ALL
        } else {
            bucket.unwrap_or_default()
        }
    }
}
