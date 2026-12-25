// =============================================================================
// File: profiling/storage.rs - where measurements are kept:
//   <TENTAFLOW_HOME>/profiling/<node_id>/<session_id>/
//   ├── manifest.json     (what the list shows)
//   ├── summary.bin       (the report, CBOR `ProfileReportV2`)
//   └── raw/<source>/     (the files of the tools)
//
// Every id that comes from outside is checked before it becomes a path. The
// newest 20 measurements stay, each within its size limit.
// =============================================================================

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use tentaflow_protocol::profiling::{validate_collector_id, ProfileReportV2};
use tokio::fs;

// -----------------------------------------------------------------------------
// Constants & validators
// -----------------------------------------------------------------------------

/// FIFO retention per node - newest N sessions are kept, the rest deleted.
pub const DEFAULT_FIFO_LIMIT: usize = 20;

/// Disk budget of one measurement. The report is made by then, so files of the
/// tools above it are let go; what stays travels to the console as one archive.
pub const DEFAULT_PER_SESSION_SIZE_CAP: u64 = 256 << 20;

/// Schema version embedded in `SessionManifest`.
pub const MANIFEST_SCHEMA_VERSION: u32 = 2;

static SESSION_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-f0-9]{16,32}$").expect("valid session id regex"));

static NODE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").expect("valid node id regex"));

fn check_session_id(s: &str) -> Result<(), StorageError> {
    if SESSION_ID_RE.is_match(s) {
        Ok(())
    } else {
        Err(StorageError::InvalidSessionId(s.to_string()))
    }
}

fn check_node_id(s: &str) -> Result<(), StorageError> {
    if NODE_ID_RE.is_match(s) {
        Ok(())
    } else {
        Err(StorageError::InvalidNodeId(s.to_string()))
    }
}

fn check_collector_id(s: &str) -> Result<(), StorageError> {
    validate_collector_id(s).map_err(|_| StorageError::InvalidCollectorId(s.to_string()))
}

// -----------------------------------------------------------------------------
// Error type
// -----------------------------------------------------------------------------

#[derive(thiserror::Error, Debug)]
pub enum StorageError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid session id: {0}")]
    InvalidSessionId(String),
    #[error("invalid node id: {0}")]
    InvalidNodeId(String),
    #[error("invalid collector id: {0}")]
    InvalidCollectorId(String),
    #[error("manifest parse: {0}")]
    ManifestParse(String),
    #[error("CBOR: {0}")]
    Cbor(String),
    #[error("session size cap exceeded: {actual} > {cap}")]
    SizeCapExceeded { actual: u64, cap: u64 },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("path traversal attempt: {0}")]
    PathTraversal(String),
}

// -----------------------------------------------------------------------------
// Manifest types (serde JSON, NOT CBOR)
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    MultiSource,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SkippedCollector {
    pub id: String,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionManifest {
    pub schema_version: u32,
    pub session_id: String,
    pub label: String,
    pub node_id: String,
    pub kind: SessionKind,
    /// RFC3339 (UTC).
    pub started_at: String,
    pub duration_ns: u64,
    /// Free-form serialization of `ProfileScope` to keep manifest forward-compatible.
    pub scope: serde_json::Value,
    pub collectors_used: Vec<String>,
    pub collectors_skipped: Vec<SkippedCollector>,
    pub size_bytes: u64,
    pub warnings: Vec<String>,
}

/// Slim entry returned from `list_sessions`.
#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub session_id: String,
    pub label: String,
    pub started_at: String,
    pub duration_ns: u64,
    pub kind: SessionKind,
    pub collectors_used: Vec<String>,
    pub size_bytes: u64,
}

// -----------------------------------------------------------------------------
// Storage
// -----------------------------------------------------------------------------

pub struct ProfileStorage {
    root: PathBuf,
    fifo_limit: usize,
    per_session_size_cap: u64,
}

impl ProfileStorage {
    pub fn new(tentaflow_home: &Path) -> Self {
        Self::new_with_limits(
            tentaflow_home,
            DEFAULT_FIFO_LIMIT,
            DEFAULT_PER_SESSION_SIZE_CAP,
        )
    }

    pub fn new_with_limits(
        tentaflow_home: &Path,
        fifo_limit: usize,
        per_session_size_cap: u64,
    ) -> Self {
        Self {
            root: tentaflow_home.join("profiling"),
            fifo_limit,
            per_session_size_cap,
        }
    }

    fn node_dir(&self, node_id: &str) -> Result<PathBuf, StorageError> {
        check_node_id(node_id)?;
        Ok(self.root.join(node_id))
    }

    /// Validated session path without creating it - the only safe way to turn
    /// a wire-supplied `session_id` into a filesystem path.
    pub fn session_dir_path(
        &self,
        node_id: &str,
        session_id: &str,
    ) -> Result<PathBuf, StorageError> {
        check_session_id(session_id)?;
        Ok(self.node_dir(node_id)?.join(session_id))
    }

    /// Returns directory for a session, creating it on demand.
    pub async fn session_dir(
        &self,
        node_id: &str,
        session_id: &str,
    ) -> Result<PathBuf, StorageError> {
        let dir = self.session_dir_path(node_id, session_id)?;
        fs::create_dir_all(&dir).await?;
        Ok(dir)
    }

    /// Returns `raw/<collector_id>/` inside the session directory, creating it.
    pub async fn collector_raw_dir(
        &self,
        node_id: &str,
        session_id: &str,
        collector_id: &str,
    ) -> Result<PathBuf, StorageError> {
        check_collector_id(collector_id)?;
        let session_dir = self.session_dir(node_id, session_id).await?;
        let raw = session_dir.join("raw").join(collector_id);
        fs::create_dir_all(&raw).await?;
        // Anti-traversal: resolved path must stay under the session dir.
        ensure_under(&session_dir, &raw).await?;
        Ok(raw)
    }

    /// Removes what a measurement cut short (TentaFlow stopped, no space) left
    /// behind. Only when none is going on.
    pub async fn remove_unfinished(&self, node_id: &str) -> Result<(), StorageError> {
        let dir = self.node_dir(node_id)?;
        let Ok(mut entries) = fs::read_dir(&dir).await else { return Ok(()) };
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let done = ["manifest.json", "summary.bin"].iter().all(|f| entry.path().join(f).exists());
            if check_session_id(&name).is_ok() && !done {
                self.delete_session(node_id, &name).await?;
            }
        }
        Ok(())
    }

    /// Persist manifest + summary, then compute total size and rewrite manifest.
    pub async fn write_session(
        &self,
        node_id: &str,
        session_id: &str,
        manifest: &SessionManifest,
        report: &ProfileReportV2,
    ) -> Result<(), StorageError> {
        let dir = self.session_dir(node_id, session_id).await?;

        // 1) Write summary first; manifest size_bytes will include it.
        let bytes = tentaflow_protocol::cbor::encode(report)
            .map_err(|e| StorageError::Cbor(format!("encode: {e}")))?;
        fs::write(dir.join("summary.bin"), bytes.as_slice()).await?;

        // 2) Write manifest with placeholder size, then update.
        let mut manifest = manifest.clone();
        manifest.schema_version = MANIFEST_SCHEMA_VERSION;
        manifest.session_id = session_id.to_string();
        manifest.node_id = node_id.to_string();
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| StorageError::ManifestParse(format!("encode: {e}")))?;
        fs::write(dir.join("manifest.json"), &json).await?;

        let total = compute_dir_size(&dir).await?;
        manifest.size_bytes = total;
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| StorageError::ManifestParse(format!("encode: {e}")))?;
        fs::write(dir.join("manifest.json"), &json).await?;

        Ok(())
    }

    /// List sessions sorted by `started_at` desc.
    pub async fn list_sessions(&self, node_id: &str) -> Result<Vec<SessionEntry>, StorageError> {
        let dir = self.node_dir(node_id)?;
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut out: Vec<SessionEntry> = Vec::new();
        let mut rd = fs::read_dir(&dir).await?;
        while let Some(entry) = rd.next_entry().await? {
            if !entry.file_type().await?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if check_session_id(&name).is_err() {
                continue;
            }
            // Skip sessions without manifest (in-progress / crashed).
            let mp = entry.path().join("manifest.json");
            if !mp.exists() {
                continue;
            }
            // Skip sessions bez summary.bin - to oznacza ze stop() nie ukonczyl
            // zapisu (proces tentaflow zabity, panic, OOM itp.). Pokazywanie ich
            // w liscie powoduje "Failed to load report: NotFound" gdy user kliknie.
            // Active session jest pokazywana w banner'ze (osobny code path),
            // nie przez list_sessions.
            let sp = entry.path().join("summary.bin");
            if !sp.exists() {
                continue;
            }
            match self.read_manifest(node_id, &name).await {
                Ok(m) => out.push(SessionEntry {
                    session_id: m.session_id.clone(),
                    label: m.label.clone(),
                    started_at: m.started_at.clone(),
                    duration_ns: m.duration_ns,
                    kind: m.kind.clone(),
                    collectors_used: m.collectors_used.clone(),
                    size_bytes: m.size_bytes,
                }),
                Err(_) => continue,
            }
        }
        out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        Ok(out)
    }

    pub async fn read_manifest(
        &self,
        node_id: &str,
        session_id: &str,
    ) -> Result<SessionManifest, StorageError> {
        let dir = self.session_dir_path(node_id, session_id)?;
        let p = dir.join("manifest.json");
        if !p.exists() {
            return Err(StorageError::NotFound(format!(
                "manifest.json for {session_id}"
            )));
        }
        let bytes = fs::read(&p).await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| StorageError::ManifestParse(format!("decode: {e}")))
    }

    pub async fn read_report(
        &self,
        node_id: &str,
        session_id: &str,
    ) -> Result<ProfileReportV2, StorageError> {
        let dir = self.session_dir_path(node_id, session_id)?;
        let p = dir.join("summary.bin");
        if !p.exists() {
            return Err(StorageError::NotFound(format!(
                "summary.bin for {session_id}"
            )));
        }
        let bytes = fs::read(&p).await?;
        tentaflow_protocol::cbor::decode::<ProfileReportV2>(&bytes)
            .map_err(|e| StorageError::Cbor(format!("decode: {e}")))
    }

    /// Idempotent: delete a session directory if it exists.
    pub async fn delete_session(
        &self,
        node_id: &str,
        session_id: &str,
    ) -> Result<(), StorageError> {
        let dir = self.session_dir_path(node_id, session_id)?;
        if !dir.exists() {
            return Ok(());
        }
        // Resolve and ensure the path stays under the node dir.
        let node_dir = self.node_dir(node_id)?;
        ensure_under(&node_dir, &dir).await?;
        fs::remove_dir_all(&dir).await?;
        Ok(())
    }

    /// Keep newest `fifo_limit` sessions per node; delete older ones.
    /// Returns count of deleted sessions.
    pub async fn enforce_fifo(&self, node_id: &str) -> Result<usize, StorageError> {
        let entries = self.list_sessions(node_id).await?;
        if entries.len() <= self.fifo_limit {
            return Ok(0);
        }
        let mut deleted = 0usize;
        for old in entries.iter().skip(self.fifo_limit) {
            if self.delete_session(node_id, &old.session_id).await.is_ok() {
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// How much the tools of one source wrote.
    pub async fn raw_size(
        &self,
        node_id: &str,
        session_id: &str,
        collector_id: &str,
    ) -> Result<u64, StorageError> {
        check_collector_id(collector_id)?;
        let dir = self.session_dir_path(node_id, session_id)?;
        compute_dir_size(&dir.join("raw").join(collector_id)).await
    }

    /// Drops largest `raw/<collector>/` subdirectories until the session fits the cap.
    /// Whole subdirs are removed (raw artifacts cannot be safely truncated mid-file).
    pub async fn enforce_size_cap(
        &self,
        node_id: &str,
        session_id: &str,
    ) -> Result<u64, StorageError> {
        let dir = self.session_dir_path(node_id, session_id)?;
        let cap = self.per_session_size_cap;
        let mut total = compute_dir_size(&dir).await?;
        if total <= cap {
            return Ok(total);
        }

        let raw_root = dir.join("raw");
        if raw_root.exists() {
            // Collect (size, path) for each collector subdir.
            let mut subdirs: Vec<(u64, PathBuf)> = Vec::new();
            let mut rd = fs::read_dir(&raw_root).await?;
            while let Some(entry) = rd.next_entry().await? {
                if entry.file_type().await?.is_dir() {
                    let p = entry.path();
                    let s = compute_dir_size(&p).await?;
                    subdirs.push((s, p));
                }
            }
            // Largest first.
            subdirs.sort_by_key(|(sz, _)| std::cmp::Reverse(*sz));
            for (sz, p) in subdirs {
                if total <= cap {
                    break;
                }
                if fs::remove_dir_all(&p).await.is_ok() {
                    total = total.saturating_sub(sz);
                }
            }
        }

        if total > cap {
            return Err(StorageError::SizeCapExceeded { actual: total, cap });
        }
        // Recompute exactly post-removal so the manifest can be refreshed by the caller.
        let exact = compute_dir_size(&dir).await?;
        Ok(exact)
    }
}

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

async fn compute_dir_size(dir: &Path) -> Result<u64, StorageError> {
    // Whole walk runs on the blocking pool: sessions with thousands of raw
    // files would otherwise issue thousands of `tokio::fs` calls (each
    // `spawn_blocking` round-trip) and stall the runtime worker.
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || compute_dir_size_sync(&dir))
        .await
        .map_err(|e| StorageError::Io(std::io::Error::other(format!("join: {e}"))))?
}

fn compute_dir_size_sync(dir: &Path) -> Result<u64, StorageError> {
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    let mut total: u64 = 0;
    while let Some(d) = stack.pop() {
        let rd = match std::fs::read_dir(&d) {
            Ok(r) => r,
            // A symlink or vanished entry should not abort accounting.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(StorageError::Io(e)),
        };
        for entry in rd {
            let entry = entry?;
            let md = std::fs::symlink_metadata(entry.path())?;
            let ft = md.file_type();
            if ft.is_symlink() {
                // Skip symlinks - anti-traversal guard, also prevents double counting.
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                total = total.saturating_add(md.len());
            }
        }
    }
    Ok(total)
}

/// Ensure that `child` resolves to a path strictly under `parent` (anti path-traversal).
async fn ensure_under(parent: &Path, child: &Path) -> Result<(), StorageError> {
    let parent_canon = fs::canonicalize(parent).await.map_err(StorageError::Io)?;
    let child_canon = fs::canonicalize(child).await.map_err(StorageError::Io)?;
    if !child_canon.starts_with(&parent_canon) {
        return Err(StorageError::PathTraversal(
            child.to_string_lossy().into_owned(),
        ));
    }
    Ok(())
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_storage() -> (TempDir, ProfileStorage) {
        let tmp = tempfile::tempdir().unwrap();
        let st = ProfileStorage::new(tmp.path());
        (tmp, st)
    }

    #[tokio::test]
    async fn session_dir_rejects_path_traversal_node() {
        let (_tmp, st) = make_storage();
        let err = st
            .session_dir("../../../etc", "deadbeefdeadbeef")
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::InvalidNodeId(_)));
    }
}
