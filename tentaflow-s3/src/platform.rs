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

/// Who signed a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub access_key: String,
    /// Stable owner id, used as bucket owner and in listings.
    pub owner_id: String,
    pub display_name: String,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketRecord {
    pub name: String,
    /// Random 128-bit id naming the bucket's database and data directory.
    pub bucket_id: String,
    pub owner_id: String,
    pub created_ms: i64,
}

#[async_trait]
pub trait Platform: Send + Sync + 'static {
    /// Key lookup for signature verification; `None` = unknown key.
    async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>>;

    /// `Ok(())` allows, `Err(Error::AccessDenied)` denies.
    async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()>;

    async fn list_buckets(&self) -> Result<Vec<BucketRecord>>;
    async fn get_bucket(&self, name: &str) -> Result<Option<BucketRecord>>;
    /// Registers a new bucket. Fails with `BucketAlreadyOwnedByYou` /
    /// `BucketAlreadyExists` when the name is taken.
    async fn create_bucket(&self, record: BucketRecord) -> Result<()>;
    async fn delete_bucket(&self, name: &str) -> Result<()>;

    /// 32-byte key sealing listing continuation tokens of this instance.
    fn token_key(&self) -> [u8; 32];
}

/// Configuration-backed platform: fixed keys, every signed request allowed,
/// bucket registry persisted as JSON.
pub struct StaticPlatform {
    keys: HashMap<String, KeyEntry>,
    registry_path: Option<PathBuf>,
    buckets: RwLock<HashMap<String, BucketRecord>>,
    token_key: [u8; 32],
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
        let mut token_key = [0u8; 32];
        getrandom::fill(&mut token_key).map_err(|e| Error::Internal(e.to_string()))?;
        Ok(Self {
            keys,
            registry_path,
            buckets: RwLock::new(buckets),
            token_key,
        })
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

    async fn create_bucket(&self, record: BucketRecord) -> Result<()> {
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

    async fn delete_bucket(&self, name: &str) -> Result<()> {
        let mut g = self.buckets.write();
        if g.remove(name).is_none() {
            return Err(Error::NoSuchBucket);
        }
        self.persist(&g)
    }

    fn token_key(&self) -> [u8; 32] {
        self.token_key
    }
}
