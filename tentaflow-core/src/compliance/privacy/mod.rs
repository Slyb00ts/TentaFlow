// ============ File: privacy/mod.rs - Keep the trusted PII classifier inside the node and outside the model router. ============

pub(crate) mod aside;
pub(crate) mod inspection;
pub(crate) mod records;
mod unfolded;
use crate::compliance::governance::{Error, Result};
use crate::hub::model_store::{ModelDownloadSelection, ModelStore};
use parking_lot::Mutex;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tentaflow_privacy::{Detector, Reader, Scan, FILES, PROFILE, REPOSITORY, REVISION};
use zeroize::Zeroizing;

/// The one classifier of the process. The lock covers finding or loading it, never a reading.
static MODEL: Mutex<Option<(PathBuf, Arc<Classifier>)>> = Mutex::new(None);

struct Classifier {
    detector: Detector,
    secret: Zeroizing<[u8; 32]>,
    clean: Mutex<lru::LruCache<blake3::Hash, (Instant, Scan)>>,
}

impl Classifier {
    fn new(detector: Detector) -> Result<Self> {
        let mut secret = Zeroizing::new([0u8; 32]);
        getrandom::fill(secret.as_mut()).map_err(|_| Error::Unavailable)?;
        Ok(Self {
            detector,
            secret,
            clean: Mutex::new(lru::LruCache::new(NonZeroUsize::new(1024).unwrap())),
        })
    }

    fn lease(&self) -> Lease<'_> {
        Lease {
            classifier: self,
            reader: self.detector.reader(),
        }
    }
}

/// The part of one inspection in the shared classifier. Inspections that read at the same time
/// take turns after every pass of the model, so none of them waits for the whole text of another.
struct Lease<'a> {
    classifier: &'a Classifier,
    reader: Reader<'a>,
}

impl Lease<'_> {
    fn scan(&mut self, principal: &[u8], text: &str) -> Result<Scan> {
        let Classifier { secret, clean, .. } = self.classifier;
        // System instructions and tool schemas recur in every turn. No text,
        // marker or positive result is retained. The model lifetime and principal
        // bound every lookup.
        let mut tag = blake3::Hasher::new_keyed(secret);
        tag.update(&(principal.len() as u64).to_le_bytes());
        tag.update(principal);
        tag.update(text.as_bytes());
        let key = tag.finalize();
        if let Some((created, scan)) = clean.lock().get(&key) {
            if created.elapsed() < Duration::from_secs(900) {
                return Ok(scan.clone());
            }
        }
        let scan = self.reader.scan(text).map_err(|_| Error::Unavailable)?;
        if scan.review_reason().is_none() && scan.ranges().is_empty() {
            clean.lock().put(key, (Instant::now(), scan.clone()));
        }
        Ok(scan)
    }
}

fn snapshot() -> PathBuf {
    ModelStore::shared()
        .repo_dir(REPOSITORY)
        .join("snapshots")
        .join(REVISION)
}

/// The loaded classifier, also while others are reading. Only the first caller waits, for the
/// load, and whoever comes during it waits for the same copy.
fn classifier() -> Result<Arc<Classifier>> {
    let root = snapshot();
    let mut slot = MODEL.lock();
    if let Some((_, model)) = slot.as_ref().filter(|(path, _)| *path == root) {
        return Ok(model.clone());
    }
    if !root.is_dir() {
        return Err(Error::Unavailable);
    }
    crate::inference::onnxruntime::ensure_ort_dylib();
    let library = std::env::var_os("ORT_DYLIB_PATH")
        .map(PathBuf::from)
        .ok_or(Error::Unavailable)?;
    // Weights from another directory go first, or both copies would be in memory during the load.
    *slot = None;
    let detector = Detector::load(&root, &library).map_err(|error| {
        tracing::warn!(%error,"unable to initialize the local PII detector");
        Error::Unavailable
    })?;
    let model = Arc::new(Classifier::new(detector)?);
    *slot = Some((root, model.clone()));
    Ok(model)
}

/// The version every record of the local detector names: the exact weights and the rules applied
/// over them. A release can change the rules and keep the weights, and the outcome with them.
pub(crate) fn detector_version() -> String {
    format!("{REVISION}/{PROFILE}")
}

/// The same version together with the model it belongs to.
pub(crate) fn detector() -> String {
    format!("{REPOSITORY}@{}", detector_version())
}

pub(crate) fn installed_detector() -> Option<String> {
    classifier().is_ok().then(detector)
}

pub(crate) async fn install() -> Result<()> {
    let (progress_tx, mut progress) = tokio::sync::mpsc::channel(16);
    let listener = tokio::spawn(async move {
        while let Some(item) = progress.recv().await {
            let item: crate::hub::model_store::DownloadProgress = item;
            tracing::debug!(
                percent = item.percent,
                "installing the local PII classifier"
            );
        }
    });
    let selected =
        ModelDownloadSelection::Files(FILES.iter().map(|(name, _)| name.to_string()).collect());
    let result = ModelStore::shared()
        .download_at(REPOSITORY, REVISION, None, progress_tx, selected)
        .await;
    listener.await.map_err(|_| Error::Unavailable)?;
    result.map_err(|_| Error::Unavailable)?;
    tokio::task::spawn_blocking(installed_detector)
        .await
        .map_err(|_| Error::Unavailable)?
        .ok_or(Error::Unavailable)?;
    crate::compliance::governance::discovery::changed();
    Ok(())
}
