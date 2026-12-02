// ===== File: project_studio/ingest.rs - chunked uploads + knowledge-source ingest jobs =====
//
// Three responsibilities:
//   1. Chunked uploads persist owner metadata and committed offsets next to
//      part files, then publish verified content-addressed originals.
//   2. Ingest jobs: extract → chunk → embed → vector-store pipeline per file,
//      run as a spawned task with its own cancel registry, progress re-emitted
//      over `log_bus` (key = job_id) for the ingest stream handler, and
//      per-file progress committed in one transaction per file.
//   3. Vector-store plumbing shared with KbSearch and the delete paths
//      (deterministic ref ids, cleanup-then-reingest, scope `ps-<project_id>`,
//      namespace `passages` under `<dir_path>/vectors`).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::repository;
use crate::api::openai::types::{EmbeddingInput, EmbeddingRequest};
use crate::db::DbPool;
use crate::deploy::log_bus::{self, BusMessage, LogLine};
use crate::routing::router::Router;
use crate::services::document::extract::{
    classify_source, split_into_chunks, SourceKind, CHUNK_OVERLAP_CHARS, CHUNK_SIZE_CHARS,
};
use crate::services::ingest_jobs;
use crate::services::knowledge::project_vector_scope;
use crate::services::vector::backend::{Field, FieldSpec, Metric, UpsertItem};
use crate::services::vector::error::VectorError;
use tentaflow_sdk_spec::{FieldType, FieldValue};

/// Embeddings model alias resolved by the platform (same alias the RAG addon
/// uses, so one embedding space serves both).
pub const EMBEDDINGS_ALIAS: &str = "rag-embeddings";

/// Vector namespace holding the project's knowledge chunks.
pub const VECTOR_NAMESPACE: &str = "passages";

/// Project setting deciding whether an ingest of THIS project also builds its
/// TentaGraf. Stored in the project's own `settings` table, written by
/// `SettingsSaveRequest` and read by [`graph_extraction_enabled`]. The key keeps
/// its name: it is part of the settings wire.
pub const GRAPH_EXTRACTION_SETTING: &str = "graph_extraction";

/// Value of [`GRAPH_EXTRACTION_SETTING`] for a project that never set it. On a
/// computer or server TentaGraf is part of every project's knowledge base and
/// a project opts OUT; on a phone two model calls per fragment cost battery
/// and minutes per document, so a project there opts IN.
///
/// This is the DEFAULT OF THE SETTING, not a second switch: nothing outside
/// [`graph_extraction_enabled`] reads it, so a stored value always wins and the
/// two cannot disagree.
const PROJECT_GRAPH_EXTRACTION_DEFAULT: bool =
    !cfg!(any(target_os = "ios", target_os = "android"));

/// Reads the project's graph-extraction toggle. The only reader of
/// [`PROJECT_GRAPH_EXTRACTION_DEFAULT`].
///
/// An unreadable setting means OFF, not the default: a database hiccup must not
/// spend model calls for a project that may have opted out.
pub fn graph_extraction_enabled(project_pool: &DbPool) -> bool {
    match repository::get_setting(project_pool, GRAPH_EXTRACTION_SETTING) {
        Ok(Some(raw)) => parse_graph_extraction(&raw),
        Ok(None) => PROJECT_GRAPH_EXTRACTION_DEFAULT,
        Err(e) => {
            tracing::warn!("project graph-extraction setting unreadable: {e}");
            false
        }
    }
}

/// Stored spelling of the toggle. Only the two canonical truthy spellings count;
/// anything else (including a value written by an older build) means off, which
/// is the safe side of a setting that spends model calls.
fn parse_graph_extraction(raw: &str) -> bool {
    matches!(raw.trim(), "1" | "true")
}

/// Stored spelling written by the settings handler.
pub fn graph_extraction_value(enabled: bool) -> &'static str {
    if enabled {
        "1"
    } else {
        "0"
    }
}

/// Chunks per embeddings request - bounds request size and lets cancel react
/// between batches on large files.
const EMBED_BATCH: usize = 16;

// =============================================================================
// Global ingest concurrency gate
// =============================================================================

// =============================================================================
// Cancel registry (module-local mirror of dispatch/benchmark.rs)
// =============================================================================

/// Anulowanie biezacych zadan tego procesu. Wspolny typ z
/// `services::cancel_registry` - kazda z trzech kopii tej mapy miala wlasna
/// implementacje, a ta w Project Studio wprost nazywala sie lustrem benchmarku.
static INGEST_CANCEL: crate::services::cancel_registry::CancelRegistry =
    crate::services::cancel_registry::CancelRegistry::new();

fn register_cancel(job_id: &str) -> Arc<AtomicBool> {
    INGEST_CANCEL.register(job_id)
}

fn unregister_cancel(job_id: &str) {
    INGEST_CANCEL.unregister(job_id)
}

/// Cancels a job wherever it currently is. `false` = nothing to cancel (the
/// job is already terminal, or was never queued here).
///
/// Three places have to agree, because a job now has three lives: waiting in
/// the queue, claimed by a worker, and running inside this process.
///   * waiting  - the queue row is removed here and now and the job is closed
///     as cancelled, because the callers that cancel (project delete, source
///     delete) then WAIT for a terminal status, and leaving the row for a busy
///     worker would make that wait depend on unrelated ingest.
///   * claimed  - the request is persisted on the row; the worker's next
///     heartbeat turns it into its local flag.
///   * running here - the in-memory token is tripped, which is what reaches a
///     job already inside a file (the flow cancel path).
pub fn signal_cancel(job_id: &str) -> bool {
    let outcome = ingest_jobs::pool()
        .and_then(|pool| ingest_jobs::request_cancel(&pool, job_id))
        .unwrap_or_else(|e| {
            tracing::error!(job_id, error = %e, "ingest queue cancel failed");
            ingest_jobs::CancelOutcome::Unknown
        });
    let signalled = INGEST_CANCEL.signal(job_id);
    match outcome {
        ingest_jobs::CancelOutcome::Dequeued(payload_json) => {
            close_dequeued_job(&payload_json);
            true
        }
        ingest_jobs::CancelOutcome::Signalled => true,
        ingest_jobs::CancelOutcome::Unknown => signalled,
    }
}

/// Closes a job cancelled before any worker claimed it: nothing will ever run
/// it, so the terminal record is written right here, in the same shape a worker
/// would have produced.
fn close_dequeued_job(payload_json: &str) {
    let Ok(payload) = serde_json::from_str::<JobPayload>(payload_json) else {
        return;
    };
    let Ok(project_pool) = super::project_db::open(&payload.project_id) else {
        return;
    };
    close_job_as_cancelled(&project_pool, &payload);
}

fn close_job_as_cancelled(project_pool: &DbPool, payload: &JobPayload) {
    // The source follows the JOB row: if the job was already terminal, this
    // cancel lost the race and must not relabel a source the finished run left
    // `ready`.
    if repository::finish_ingest_job(project_pool, &payload.job_id, "cancelled", "")
        .unwrap_or(false)
    {
        let _ = repository::set_source_status(project_pool, &payload.source_id, "cancelled", "");
    }
    let tx = log_bus::sender_for(&payload.job_id);
    emit_end_and_close(&tx, &payload.job_id, "cancelled", "");
    unregister_cancel(&payload.job_id);
}

// =============================================================================
// Durable chunked uploads
// =============================================================================

pub const MAX_UPLOAD_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const UPLOAD_TTL_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Serialize, Deserialize)]
pub struct UploadState {
    pub org_id: String,
    pub user_id: String,
    pub project_id: String,
    pub upload_id: String,
    pub filename: String,
    pub mime: String,
    pub sha256: String,
    pub total_size: u64,
    pub next_offset: u64,
    pub next_seq: u32,
    pub complete: bool,
    pub expires_at_ms: i64,
    total_chunks: Option<u32>,
    declared_size: Option<u64>,
    last_offset: u64,
    last_chunk_sha256: String,
}

pub enum UploadPosition<'a> {
    Sequence {
        seq: u32,
        total_chunks: u32,
    },
    Offset {
        offset: u64,
        total_size: u64,
        sha256: &'a str,
    },
}

pub struct UploadChunk<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub project_id: &'a str,
    pub dir_path: &'a Path,
    pub upload_id: &'a str,
    pub filename: &'a str,
    pub mime: &'a str,
    pub position: UploadPosition<'a>,
    pub bytes: &'a [u8],
    pub allowed: &'a dyn Fn() -> Result<()>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct FileMeta {
    pub filename: String,
    pub mime: String,
    pub size_bytes: u64,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn validate_upload_id(upload_id: &str) -> Result<()> {
    if upload_id.is_empty()
        || upload_id.len() > 128
        || !upload_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(anyhow!("invalid upload_id"));
    }
    Ok(())
}

fn upload_key(org: &str, user: &str, project: &str, id: &str) -> String {
    let mut hasher = Sha256::new();
    for value in [org, user, project, id] {
        hasher.update((value.len() as u64).to_le_bytes());
        hasher.update(value.as_bytes());
    }
    hex::encode(hasher.finalize())
}

fn upload_lock(key: &str) -> &'static std::sync::Mutex<()> {
    static LOCKS: OnceLock<[std::sync::Mutex<()>; 64]> = OnceLock::new();
    let index = key
        .bytes()
        .fold(0usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize))
        % 64;
    &LOCKS.get_or_init(|| std::array::from_fn(|_| std::sync::Mutex::new(())))[index]
}

fn uploads_dir(dir_path: &Path) -> Result<PathBuf> {
    let files = super::media::safe_directory(dir_path, "files")?;
    super::media::safe_directory(&files, ".uploads")
}

fn load_upload(path: &Path) -> Result<Option<UploadState>> {
    match super::media::open_regular(path) {
        Ok(file) => {
            if file.metadata()?.len() > 16 * 1024 {
                return Err(anyhow!("upload metadata exceeds limit"));
            }
            Ok(Some(serde_json::from_reader(file)?))
        }
        Err(e) if !path.exists() && std::fs::symlink_metadata(path).is_err() => {
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                Ok(None)
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}

fn save_upload(path: &Path, state: &UploadState) -> Result<()> {
    super::media::write_metadata(path, state)
}

fn recover_upload(dir: &Path, key: &str, state: &mut UploadState) -> Result<()> {
    let part = dir.join(format!("{key}.part"));
    if state.complete {
        return Ok(());
    }
    if state.declared_size == Some(state.next_offset)
        && super::media::is_sha256(&state.sha256)
        && !part.exists()
    {
        let blob = dir
            .parent()
            .ok_or_else(|| anyhow!("invalid upload directory"))?
            .join(&state.sha256);
        let file = super::media::open_regular(&blob)?;
        if file.metadata()?.len() != state.next_offset
            || super::media::hash_file(&blob, &|| Ok(()))? != state.sha256
        {
            return Err(anyhow!(
                "published upload does not match committed metadata"
            ));
        }
        state.complete = true;
        save_upload(&dir.join(format!("{key}.json")), state)?;
        save_blob_meta(dir, state)?;
        return Ok(());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    let file = super::media::open_options_regular(&part, &mut options)?;
    let size = file.metadata()?.len();
    if size < state.next_offset {
        return Err(anyhow!("upload is shorter than its committed offset"));
    }
    if size > state.next_offset {
        file.set_len(state.next_offset)?;
        file.sync_all()?;
    }
    Ok(())
}

fn blob_metadata_lock(key: &str) -> &'static std::sync::Mutex<()> {
    static LOCKS: OnceLock<[std::sync::Mutex<()>; 64]> = OnceLock::new();
    let index = key
        .bytes()
        .fold(0usize, |n, b| n.wrapping_mul(31).wrapping_add(b as usize))
        % 64;
    &LOCKS.get_or_init(|| std::array::from_fn(|_| std::sync::Mutex::new(())))[index]
}

fn save_blob_meta(dir: &Path, state: &UploadState) -> Result<()> {
    let key = upload_key(
        &state.org_id,
        &state.user_id,
        &state.project_id,
        &state.sha256,
    );
    let _guard = blob_metadata_lock(&key)
        .lock()
        .map_err(|_| anyhow!("blob metadata lock poisoned"))?;
    save_upload(&dir.join(format!("{key}.blob.json")), state)
}

pub fn upload_status(
    org: &str,
    user: &str,
    project: &str,
    dir_path: &Path,
    id: &str,
) -> Result<Option<UploadState>> {
    validate_upload_id(id)?;
    let key = upload_key(org, user, project, id);
    let _guard = upload_lock(&key)
        .lock()
        .map_err(|_| anyhow!("upload lock poisoned"))?;
    let dir = uploads_dir(dir_path)?;
    let Some(mut state) = load_upload(&dir.join(format!("{key}.json")))? else {
        return Ok(None);
    };
    if state.org_id != org
        || state.user_id != user
        || state.project_id != project
        || state.upload_id != id
    {
        return Err(anyhow!("upload identity does not match"));
    }
    if state.expires_at_ms <= now_ms() {
        return Err(anyhow!("upload expired"));
    }
    recover_upload(&dir, &key, &mut state)?;
    Ok(Some(state))
}

pub fn cancel_upload(
    org: &str,
    user: &str,
    project: &str,
    dir_path: &Path,
    id: &str,
) -> Result<bool> {
    validate_upload_id(id)?;
    let key = upload_key(org, user, project, id);
    let _guard = upload_lock(&key)
        .lock()
        .map_err(|_| anyhow!("upload lock poisoned"))?;
    let dir = uploads_dir(dir_path)?;
    let meta = dir.join(format!("{key}.json"));
    if load_upload(&meta)?.is_none() {
        return Ok(false);
    }
    let part = dir.join(format!("{key}.part"));
    if std::fs::symlink_metadata(&part).is_ok() {
        std::fs::remove_file(part)?;
    }
    std::fs::remove_file(meta)?;
    Ok(true)
}

/// A committed offset is acknowledged only after both bytes and metadata reach disk.
pub fn accept_upload_chunk(chunk: &UploadChunk<'_>) -> Result<UploadState> {
    (chunk.allowed)()?;
    validate_upload_id(chunk.upload_id)?;
    if chunk.bytes.len() > MAX_UPLOAD_CHUNK_BYTES {
        return Err(anyhow!("chunk exceeds 4 MiB limit"));
    }
    let filename = chunk.filename.trim();
    if filename.is_empty()
        || filename.chars().count() > 255
        || filename.chars().any(char::is_control)
        || chunk.mime.len() > 127
        || chunk.mime.chars().any(char::is_control)
    {
        return Err(anyhow!("invalid upload filename or MIME"));
    }
    let (offset, seq, total_chunks, declared_size, declared_sha) = match &chunk.position {
        UploadPosition::Sequence { seq, total_chunks } => {
            if *total_chunks == 0 || *seq >= *total_chunks {
                return Err(anyhow!("invalid chunk sequence"));
            }
            (None, Some(*seq), Some(*total_chunks), None, "")
        }
        UploadPosition::Offset {
            offset,
            total_size,
            sha256,
        } => {
            if !super::media::is_sha256(sha256)
                || offset
                    .checked_add(chunk.bytes.len() as u64)
                    .is_none_or(|end| end > *total_size)
            {
                return Err(anyhow!("invalid upload hash, offset or size"));
            }
            (Some(*offset), None, None, Some(*total_size), *sha256)
        }
    };
    let key = upload_key(
        chunk.org_id,
        chunk.user_id,
        chunk.project_id,
        chunk.upload_id,
    );
    let _guard = upload_lock(&key)
        .lock()
        .map_err(|_| anyhow!("upload lock poisoned"))?;
    let dir = uploads_dir(chunk.dir_path)?;
    let meta_path = dir.join(format!("{key}.json"));
    let part = dir.join(format!("{key}.part"));
    let mut state = match load_upload(&meta_path)? {
        Some(mut state) => {
            recover_upload(&dir, &key, &mut state)?;
            state
        }
        None => {
            if offset.is_some_and(|v| v != 0) || seq.is_some_and(|v| v != 0) {
                return Err(anyhow!("upload has not started"));
            }
            if std::fs::symlink_metadata(&part).is_ok() {
                if super::media::open_regular(&part)?.metadata()?.len() != 0 {
                    return Err(anyhow!("upload has bytes without committed metadata"));
                }
                std::fs::remove_file(&part)?;
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            super::media::open_options_regular(&part, &mut options)?.sync_all()?;
            let state = UploadState {
                org_id: chunk.org_id.into(),
                user_id: chunk.user_id.into(),
                project_id: chunk.project_id.into(),
                upload_id: chunk.upload_id.into(),
                filename: filename.into(),
                mime: chunk.mime.into(),
                sha256: declared_sha.into(),
                total_size: declared_size.unwrap_or(0),
                next_offset: 0,
                next_seq: 0,
                complete: false,
                expires_at_ms: now_ms() + UPLOAD_TTL_MS,
                total_chunks,
                declared_size,
                last_offset: 0,
                last_chunk_sha256: String::new(),
            };
            save_upload(&meta_path, &state)?;
            state
        }
    };
    if state.org_id != chunk.org_id
        || state.user_id != chunk.user_id
        || state.project_id != chunk.project_id
        || state.upload_id != chunk.upload_id
        || state.filename != filename
        || state.mime != chunk.mime
        || state.total_chunks != total_chunks
        || (declared_size.is_some() && state.declared_size != declared_size)
        || (!declared_sha.is_empty() && state.sha256 != declared_sha)
    {
        return Err(anyhow!("upload metadata does not match"));
    }
    if state.expires_at_ms <= now_ms() {
        return Err(anyhow!("upload expired"));
    }
    let digest = hex::encode(Sha256::digest(chunk.bytes));
    let replay = offset.is_some_and(|v| v == state.last_offset)
        || seq.is_some_and(|v| state.next_seq > 0 && v == state.next_seq - 1);
    if replay && state.last_chunk_sha256 == digest {
        return Ok(state);
    }
    if state.complete
        || offset.is_some_and(|v| v != state.next_offset)
        || seq.is_some_and(|v| v != state.next_seq)
    {
        return Err(anyhow!("out-of-order upload chunk"));
    }
    super::media::ensure_write_space(chunk.dir_path, chunk.bytes.len() as u64)?;
    (chunk.allowed)()?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).append(true);
    let mut file = super::media::open_options_regular(&part, &mut options)?;
    file.write_all(chunk.bytes)?;
    file.sync_all()?;
    state.last_offset = state.next_offset;
    state.next_offset = state
        .next_offset
        .checked_add(chunk.bytes.len() as u64)
        .ok_or_else(|| anyhow!("upload size overflow"))?;
    state.next_seq = state
        .next_seq
        .checked_add(1)
        .ok_or_else(|| anyhow!("upload sequence overflow"))?;
    state.last_chunk_sha256 = digest;
    state.expires_at_ms = now_ms() + UPLOAD_TTL_MS;
    let complete = state.declared_size == Some(state.next_offset)
        || state.total_chunks == Some(state.next_seq);
    if complete {
        let sha = super::media::hash_file(&part, chunk.allowed)?;
        if !declared_sha.is_empty() && sha != declared_sha {
            return Err(anyhow!("upload SHA-256 mismatch"));
        }
        (chunk.allowed)()?;
        state.sha256 = sha;
        state.total_size = state.next_offset;
        state.declared_size = Some(state.next_offset);
        save_upload(&meta_path, &state)?;
        let blob = dir
            .parent()
            .ok_or_else(|| anyhow!("invalid upload directory"))?
            .join(&state.sha256);
        if std::fs::symlink_metadata(&blob).is_ok() {
            if super::media::hash_file(&blob, chunk.allowed)? != state.sha256 {
                return Err(anyhow!("existing blob does not match its SHA-256"));
            }
            std::fs::remove_file(&part)?;
        } else {
            std::fs::rename(&part, &blob)?;
        }
        (chunk.allowed)()?;
        state.complete = true;
        save_blob_meta(&dir, &state)?;
    }
    (chunk.allowed)()?;
    save_upload(&meta_path, &state)?;
    Ok(state)
}

pub fn finalized_meta(
    org: &str,
    user: &str,
    project: &str,
    dir_path: &Path,
    sha256: &str,
) -> Option<FileMeta> {
    if !super::media::is_sha256(sha256) {
        return None;
    }
    let dir = uploads_dir(dir_path).ok()?;
    let key = upload_key(org, user, project, sha256);
    let state = load_upload(&dir.join(format!("{key}.blob.json"))).ok()??;
    if !state.complete
        || state.sha256 != sha256
        || state.org_id != org
        || state.user_id != user
        || state.project_id != project
        || state.expires_at_ms <= now_ms()
    {
        return None;
    }
    Some(FileMeta {
        filename: state.filename,
        mime: state.mime,
        size_bytes: state.total_size,
    })
}

fn cleanup_uploads(dir_path: &Path) -> Result<std::collections::HashSet<String>> {
    let dir = uploads_dir(dir_path)?;
    let mut protected = std::collections::HashSet::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        let (key, blob_meta) = if let Some(key) = name.strip_suffix(".blob.json") {
            (key, true)
        } else if let Some(key) = name.strip_suffix(".json") {
            (key, false)
        } else {
            continue;
        };
        if !super::media::is_sha256(key) {
            continue;
        }
        let mutex = if blob_meta {
            blob_metadata_lock(key)
        } else {
            upload_lock(key)
        };
        let _guard = mutex
            .lock()
            .map_err(|_| anyhow!("upload cleanup lock poisoned"))?;
        let Some(state) = load_upload(&entry.path())? else {
            continue;
        };
        if state.expires_at_ms > now_ms() {
            if super::media::is_sha256(&state.sha256) {
                protected.insert(state.sha256);
            }
        } else {
            if !blob_meta {
                let part = dir.join(format!("{key}.part"));
                if std::fs::symlink_metadata(&part).is_ok() {
                    std::fs::remove_file(part)?;
                }
            }
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(protected)
}

/// Old source-upload part files predate the durable metadata directory and
/// can only be abandoned uploads; live uploads are protected by their state.
const PART_FILE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// How old an unreferenced `files/<sha256>` blob must be before the GC removes
/// it. Active durable uploads and every current or historical attachment
/// reference protect originals independently of this orphan age.
const ORPHAN_BLOB_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Best-effort GC of the project `files/` directory, run when a project pool
/// is freshly opened: stale part files (aborted uploads, restarts) and blobs
/// that neither a `source_files` row nor any attachments_json entry (cases,
/// run items, run steps, tasks - risk F.6) references any more. Never fails
/// the open.
pub fn cleanup_files_dir(pool: &DbPool, dir_path: &Path) {
    let files_dir = dir_path.join("files");
    let Ok(entries) = std::fs::read_dir(&files_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    // One pass over the reference tables instead of a per-blob count query.
    // A read failure disables blob GC for this run - never treat a blob as
    // orphaned on uncertainty (stale part cleanup still proceeds).
    let referenced = repository::referenced_blob_sha256s(pool).ok();
    let staged = cleanup_uploads(dir_path).ok();
    let mut removed = 0u32;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();
        let name = entry.file_name().to_string_lossy().to_string();
        let stale_part =
            name.starts_with(".upload-") && name.ends_with(".part") && age > PART_FILE_MAX_AGE;
        let orphan_blob = name.len() == 64
            && name.bytes().all(|b| b.is_ascii_hexdigit())
            && age > ORPHAN_BLOB_MAX_AGE
            && referenced.as_ref().is_some_and(|set| !set.contains(&name))
            && staged.as_ref().is_some_and(|set| !set.contains(&name));
        if (stale_part || orphan_blob) && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        tracing::info!(
            dir = %files_dir.display(),
            removed,
            "project files GC removed stale upload parts / unreferenced blobs"
        );
    }
}

/// Startup recovery, run when a project pool is freshly opened: a 'running'
/// job the QUEUE no longer holds has no future - either its worker died
/// mid-job or it was never enqueued - so it is closed as failed, otherwise
/// pollers and the delete paths would wait on it forever.
///
/// The queue is the authority, not the in-process cancel registry: a job that
/// outlived a restart is still queued here and has not started yet, and killing
/// it because no task of THIS process holds it would defeat the whole point of
/// persisting it.
///
/// THIS FUNCTION OWNS THE TERMINAL WRITE for an orphan - the job row AND the
/// source it was indexing. A source left at `indexing` is a document that is
/// forever mid-ingest in the UI, and no other caller is in a position to close
/// it: the write is guarded (`finish_ingest_job` only lands on a row still
/// `running`), so it happens exactly once, and whoever calls first is the one
/// that lands it. A second writer elsewhere would have to guess whether the
/// guard had already fired for it, which is precisely how the source used to be
/// left behind.
pub fn recover_orphaned_jobs(pool: &DbPool) {
    let Ok(jobs) = repository::running_jobs(pool) else {
        return;
    };
    let Ok(queue) = ingest_jobs::pool() else {
        return;
    };
    for (job_id, source_id) in jobs {
        if ingest_jobs::is_pending(&queue, &job_id).unwrap_or(true) {
            continue;
        }
        if repository::finish_ingest_job(pool, &job_id, "failed", "interrupted by restart")
            .unwrap_or(false)
        {
            tracing::warn!(job_id, "marked orphaned ingest job as failed");
            let _ =
                repository::set_source_status(pool, &source_id, "error", "interrupted by restart");
        }
    }
}

// =============================================================================
// Embeddings
// =============================================================================

/// Embeds `texts` through the platform executor under the shared
/// `rag-embeddings` alias. Order of the returned vectors matches `texts`.
pub async fn embed_texts(router: &Router, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let executor = router
        .executor()
        .ok_or_else(|| anyhow!("model runtime executor not available"))?;
    let expected = texts.len();
    let input = if expected == 1 {
        EmbeddingInput::Single(texts.into_iter().next().expect("len checked"))
    } else {
        EmbeddingInput::Multiple(texts)
    };
    let request = EmbeddingRequest {
        model: EMBEDDINGS_ALIAS.to_string(),
        input,
        encoding_format: None,
        dimensions: None,
        user: None,
        extra: serde_json::Map::new(),
    };
    // §2.5 - project ingest / retrieval embeddings run on behalf of a project,
    // not of the user who happened to trigger the job.
    let mut rctx = crate::services::runtime::context::ExecutionContext::new(
        None,
        crate::flow_engine::dispatcher::FlowOrigin::Project,
        crate::flow_engine::dispatcher::FlowActor::system_component("project_studio"),
    );
    let response = executor
        .execute_embeddings(request, &mut rctx)
        .await
        .map_err(|e| anyhow!("embeddings ({EMBEDDINGS_ALIAS}): {e}"))?;
    let mut data = response.data;
    data.sort_by_key(|d| d.index);
    if data.len() != expected {
        return Err(anyhow!(
            "embeddings returned {} vectors for {expected} inputs",
            data.len()
        ));
    }
    Ok(data.into_iter().map(|d| d.embedding).collect())
}

// =============================================================================
// Vector store plumbing
// =============================================================================

/// Metadata schema of the `passages` namespace. The same names feed `KbHit`
/// mapping in the dispatcher.
pub fn passage_field_specs() -> Vec<FieldSpec> {
    vec![
        FieldSpec {
            name: "doc_id".to_string(),
            field_type: FieldType::Str,
            indexed: true,
        },
        FieldSpec {
            name: "chunk_index".to_string(),
            field_type: FieldType::Int,
            indexed: true,
        },
        FieldSpec {
            name: "text".to_string(),
            field_type: FieldType::Str,
            indexed: false,
        },
        FieldSpec {
            name: "source_id".to_string(),
            field_type: FieldType::Str,
            indexed: true,
        },
        FieldSpec {
            name: "path".to_string(),
            field_type: FieldType::Str,
            indexed: false,
        },
        FieldSpec {
            name: "location".to_string(),
            field_type: FieldType::Str,
            indexed: false,
        },
    ]
}

/// Deletes every vector of `doc_id` (= file_id) from the project's passage
/// namespace. A missing namespace means there is nothing to clean. Delete
/// paths have no real embedding at hand, so the probe is the zero vector.
pub fn delete_file_vectors(
    core_db: &DbPool,
    org_id: &str,
    project_id: &str,
    file_id: &str,
) -> Result<()> {
    let mgr = crate::services::vector_namespace_manager(core_db);
    let scope = project_vector_scope(project_id);
    let backend = match mgr.get(org_id, &scope, VECTOR_NAMESPACE) {
        Ok(b) => b,
        Err(VectorError::NamespaceNotFound { .. }) => return Ok(()),
        Err(e) => return Err(anyhow!("vector namespace open: {e}")),
    };
    crate::services::vector::doc_vectors::delete_doc_vectors(&*backend, file_id, None)
        .map_err(|e| anyhow!("vector cleanup: {e}"))
}

/// Drops every namespace of the project scope `ps-<project_id>` (registry row
/// + on-disk data). Returns how many namespaces were removed.
pub fn drop_project_namespaces(core_db: &DbPool, org_id: &str, project_id: &str) -> Result<u32> {
    let scope = project_vector_scope(project_id);
    let namespaces: Vec<String> = {
        let conn = core_db.read().map_err(|e| anyhow!("core db read: {e}"))?;
        let mut stmt = conn.prepare(
            "SELECT namespace FROM addon_vector_namespaces WHERE org_id = ?1 AND addon_id = ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![org_id, scope], |row| {
            row.get::<_, String>(0)
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
    };
    let mgr = crate::services::vector_namespace_manager(core_db);
    let mut dropped = 0u32;
    for ns in namespaces {
        mgr.delete_namespace(org_id, &scope, &ns)
            .map_err(|e| anyhow!("drop namespace '{ns}': {e}"))?;
        dropped += 1;
    }
    Ok(dropped)
}

/// One extracted chunk ready for embedding + storage.
struct ChunkText {
    index: u64,
    text: String,
    location: String,
}

/// Writes all chunks of one file: cleanup-then-reingest (old vectors of the
/// doc removed first, so a shrinking re-ingest leaves no orphans) + rollback
/// of every ref on batch failure - no partial file ingest, mirroring the
/// `store` node adapter semantics.
#[allow(clippy::too_many_arguments)]
fn store_chunks_blocking(
    core_db: &DbPool,
    org_id: &str,
    project_id: &str,
    dir_path: &Path,
    source_id: &str,
    file_id: &str,
    path: &str,
    chunks: &[ChunkText],
    vectors: &[Vec<f32>],
) -> Result<()> {
    debug_assert_eq!(chunks.len(), vectors.len());
    let dim = vectors
        .first()
        .map(|v| v.len() as u32)
        .ok_or_else(|| anyhow!("no vectors to store"))?;

    let mgr = crate::services::vector_namespace_manager(core_db);
    let scope = project_vector_scope(project_id);
    // Cleanup-then-reingest with a REAL embedding as the search probe - the
    // zero vector degenerates under cosine, a fresh vector of the same doc
    // lands near the old ones and maximises cleanup recall (store.rs pattern).
    match mgr.get(org_id, &scope, VECTOR_NAMESPACE) {
        Ok(backend) => crate::services::vector::doc_vectors::delete_doc_vectors(
            &*backend,
            file_id,
            Some(vectors[0].as_slice()),
        )?,
        Err(VectorError::NamespaceNotFound { .. }) => {}
        Err(e) => return Err(anyhow!("vector namespace open: {e}")),
    }
    let specs = passage_field_specs();
    let vectors_dir = dir_path.join("vectors");
    // Ensure the namespace exists AT the project directory before the quota
    // path (`upsert_batch_with_quota` → `get_or_create`) would create it in
    // the default addon tree.
    mgr.get_or_create_at(
        org_id,
        &scope,
        VECTOR_NAMESPACE,
        dim,
        Metric::Cosine,
        &specs,
        false,
        &vectors_dir,
    )
    .map_err(|e| anyhow!("vector namespace create: {e}"))?;

    let mut fields_per_chunk: Vec<Vec<Field>> = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        fields_per_chunk.push(vec![
            Field {
                name: "doc_id".to_string(),
                value: FieldValue::Str(file_id.to_string()),
            },
            Field {
                name: "chunk_index".to_string(),
                value: FieldValue::Int(chunk.index as i64),
            },
            Field {
                name: "text".to_string(),
                value: FieldValue::Str(chunk.text.clone()),
            },
            Field {
                name: "source_id".to_string(),
                value: FieldValue::Str(source_id.to_string()),
            },
            Field {
                name: "path".to_string(),
                value: FieldValue::Str(path.to_string()),
            },
            Field {
                name: "location".to_string(),
                value: FieldValue::Str(chunk.location.clone()),
            },
        ]);
    }
    let items: Vec<UpsertItem<'_>> = chunks
        .iter()
        .zip(vectors.iter())
        .zip(fields_per_chunk.iter())
        .map(|((chunk, vector), fields)| UpsertItem {
            ref_id: crate::services::vector::doc_vectors::ref_id_for(file_id, chunk.index),
            vector,
            fields: fields.as_slice(),
            sparse: None,
        })
        .collect();

    if let Err(e) = mgr.upsert_batch_with_quota(
        org_id,
        &scope,
        VECTOR_NAMESPACE,
        dim,
        Metric::Cosine,
        &specs,
        false,
        &items,
        None,
    ) {
        // No partial ingest: best-effort delete of every ref of this file.
        if let Ok(backend) = mgr.get(org_id, &scope, VECTOR_NAMESPACE) {
            for item in &items {
                let _ = backend.delete(item.ref_id);
            }
        }
        return Err(anyhow!("vector batch upsert: {e}"));
    }
    Ok(())
}

// =============================================================================
// Extraction
// =============================================================================

/// File extensions treated as source code - chunked line-based with a path
/// header so the embedding carries file identity and line provenance.
const CODE_EXTS: &[&str] = &[
    "rs",
    "py",
    "js",
    "ts",
    "tsx",
    "jsx",
    "java",
    "cs",
    "cpp",
    "cc",
    "c",
    "h",
    "hpp",
    "go",
    "rb",
    "php",
    "swift",
    "kt",
    "kts",
    "scala",
    "sql",
    "sh",
    "bash",
    "zsh",
    "ps1",
    "yaml",
    "yml",
    "toml",
    "ini",
    "css",
    "scss",
    "html",
    "xml",
    "proto",
    "gradle",
    "cmake",
    "dockerfile",
];

fn code_ext(path: &str) -> Option<&'static str> {
    let ext = path.rsplit('.').next()?.to_ascii_lowercase();
    CODE_EXTS.iter().find(|e| **e == ext).copied()
}

/// Whether a blob may be shown by the text-only preview endpoint: source code
/// by extension, or anything the classifier recognises as plain text.
pub fn is_text_preview(path: &str, mime: &str, bytes: &[u8]) -> bool {
    code_ext(path).is_some() || classify_source(mime, bytes) == SourceKind::Text
}

// =============================================================================
// Code-tree ingestion (git / zip sources)
// =============================================================================

/// Per-file size cap of a code source. Bigger files are generated artifacts,
/// minified bundles or binaries - never useful knowledge chunks (risk R8).
pub const MAX_TREE_FILE_BYTES: u64 = 512 * 1024;
/// Entry cap of one code tree.
pub const MAX_TREE_FILES: usize = 5_000;
/// Total ingested-bytes budget of one code tree.
pub const MAX_TREE_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

/// Directories never walked: VCS metadata plus dependency/build output that
/// would blow the entry budget without carrying project knowledge.
const SKIPPED_TREE_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "bin",
    "obj",
    "__pycache__",
    ".venv",
    "venv",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".gradle",
    ".next",
    ".nuxt",
    ".idea",
    ".vscode",
    "vendor",
    "coverage",
];

/// One file of a code tree, already content-addressed into the project's blob
/// store so the regular ingest pipeline can process it unchanged.
#[derive(Debug, Clone)]
pub struct CollectedFile {
    pub rel_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub mime: String,
}

fn tree_mime(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "csv" => "text/csv",
        _ => "text/plain",
    }
}

/// MIME of a prose/data file by extension, or "" for anything else. A tree file
/// has no declared type, and the content classifier alone only recognises
/// binary formats, so without this a README.md or notes.txt inside a ZIP or a
/// repository would be dropped as "unknown". Other extensions stay "" so the
/// classifier still decides, instead of `tree_mime`'s text/plain default
/// admitting binaries.
fn tree_text_mime(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "text/markdown",
        "json" => "application/json",
        "csv" | "tsv" => "text/csv",
        "txt" | "rst" | "log" => "text/plain",
        _ => "",
    }
}

/// Walks an extracted/cloned source tree, keeps the text and source-code files
/// within the budgets and writes each one into `<dir_path>/files/<sha256>`.
/// Returns the collected files in stable path order. Blocking IO - call from
/// `spawn_blocking`.
pub fn collect_tree_files(root: &Path, dir_path: &Path) -> Result<Vec<CollectedFile>> {
    let files_dir = dir_path.join("files");
    std::fs::create_dir_all(&files_dir)?;
    let mut out: Vec<CollectedFile> = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            // symlink_metadata: a symlink is never followed - a repo may point
            // one at /etc and the walk must not read through it.
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if !SKIPPED_TREE_DIRS.contains(&name.as_str()) {
                    stack.push(path);
                }
                continue;
            }
            if !meta.is_file() || meta.len() > MAX_TREE_FILE_BYTES {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_path = rel.to_string_lossy().replace('\\', "/");
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if !is_text_preview(&rel_path, tree_text_mime(&rel_path), &bytes) {
                continue;
            }
            if out.len() >= MAX_TREE_FILES {
                return Err(anyhow!(
                    "source tree exceeds {MAX_TREE_FILES} indexable files"
                ));
            }
            total_bytes += bytes.len() as u64;
            if total_bytes > MAX_TREE_TOTAL_BYTES {
                return Err(anyhow!(
                    "source tree exceeds the {MAX_TREE_TOTAL_BYTES} byte budget"
                ));
            }
            let sha256 = hex::encode(Sha256::digest(&bytes));
            let blob_path = files_dir.join(&sha256);
            if !blob_path.exists() {
                std::fs::write(&blob_path, &bytes)?;
            }
            out.push(CollectedFile {
                mime: tree_mime(&rel_path).to_string(),
                size_bytes: bytes.len() as u64,
                sha256,
                rel_path,
            });
        }
    }
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

/// Writes one generated text document (e.g. the api_spec endpoint digest) into
/// the project's blob store and returns its collected-file descriptor.
pub fn store_generated_text(
    dir_path: &Path,
    rel_path: &str,
    content: &str,
) -> Result<CollectedFile> {
    let files_dir = dir_path.join("files");
    std::fs::create_dir_all(&files_dir)?;
    let bytes = content.as_bytes();
    let sha256 = hex::encode(Sha256::digest(bytes));
    let blob_path = files_dir.join(&sha256);
    if !blob_path.exists() {
        std::fs::write(&blob_path, bytes)?;
    }
    Ok(CollectedFile {
        rel_path: rel_path.to_string(),
        sha256,
        size_bytes: bytes.len() as u64,
        mime: tree_mime(rel_path).to_string(),
    })
}

/// Difference between the file set recorded in `source_files` and the current
/// tree, used by the git refresh: only these paths are re-embedded.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TreeDelta {
    /// Paths present only in the new tree.
    pub added: Vec<String>,
    /// Paths whose content hash changed.
    pub changed: Vec<String>,
    /// Paths that vanished from the tree (their rows + vectors are dropped).
    pub removed: Vec<String>,
}

impl TreeDelta {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

/// Computes the delta between the stored `(path, sha256)` pairs and the freshly
/// collected tree.
pub fn diff_tree(stored: &HashMap<String, String>, current: &[CollectedFile]) -> TreeDelta {
    let mut delta = TreeDelta::default();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for file in current {
        seen.insert(file.rel_path.as_str());
        match stored.get(&file.rel_path) {
            None => delta.added.push(file.rel_path.clone()),
            Some(sha) if *sha != file.sha256 => delta.changed.push(file.rel_path.clone()),
            Some(_) => {}
        }
    }
    for path in stored.keys() {
        if !seen.contains(path.as_str()) {
            delta.removed.push(path.clone());
        }
    }
    delta.added.sort();
    delta.changed.sort();
    delta.removed.sort();
    delta
}

/// Line-based chunker for code files: each chunk is prefixed with a
/// `// <path>:<start>-<end>` header line and reports its line range as the
/// human-readable location ("l. 10–42").
fn chunk_code(path: &str, content: &str) -> Vec<ChunkText> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut start_line = 1usize;
    let mut line_no = 0usize;
    for line in &lines {
        line_no += 1;
        if !buf.is_empty() && buf.chars().count() + line.chars().count() + 1 > CHUNK_SIZE_CHARS {
            let end_line = line_no - 1;
            out.push(ChunkText {
                index: out.len() as u64,
                text: format!("// {path}:{start_line}-{end_line}\n{buf}"),
                location: format!("l. {start_line}–{end_line}"),
            });
            buf.clear();
            start_line = line_no;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        // Oversized single line: hard-cut so no chunk exceeds the embedding
        // context budget.
        if line.chars().count() > CHUNK_SIZE_CHARS {
            buf.push_str(&line.chars().take(CHUNK_SIZE_CHARS).collect::<String>());
        } else {
            buf.push_str(line);
        }
    }
    if !buf.trim().is_empty() {
        let end_line = line_no.max(start_line);
        out.push(ChunkText {
            index: out.len() as u64,
            text: format!("// {path}:{start_line}-{end_line}\n{buf}"),
            location: format!("l. {start_line}–{end_line}"),
        });
    }
    out
}

fn prose_chunks(text: &str) -> Vec<ChunkText> {
    split_into_chunks(text, CHUNK_SIZE_CHARS, CHUNK_OVERLAP_CHARS)
        .into_iter()
        .enumerate()
        .map(|(i, text)| ChunkText {
            index: i as u64,
            text,
            location: String::new(),
        })
        .collect()
}

enum ExtractOutcome {
    Chunks(Vec<ChunkText>),
    Skip(String),
}

/// Where the bytes of one work item come from.
#[derive(Serialize, Deserialize)]
pub enum WorkPayload {
    /// Content-addressed blob `<dir_path>/files/<sha256>`.
    Blob,
    /// Single public web page, fetched through the web_research SSRF guard.
    Url(String),
}

/// One file to process in an ingest job.
#[derive(Serialize, Deserialize)]
pub struct FileWork {
    pub file_id: String,
    pub path: String,
    pub sha256: String,
    pub mime: String,
    pub payload: WorkPayload,
}

/// Blocking extraction of one work item into chunks. Office formats go
/// through the pure-Rust extractors, PDFs use the native pdfium text layer;
/// scans/images are skipped until the vision pipeline is callable from a
/// native core job.
fn extract_file(dir_path: &Path, work: &FileWork) -> Result<ExtractOutcome> {
    match &work.payload {
        WorkPayload::Url(url) => {
            let request = crate::web_research::types::ReadUrlRequest {
                url: url.clone(),
                max_chars: 200_000,
                mode: Default::default(),
                user_id: None,
            };
            let page = crate::web_research::reader::read_url(&request)
                .map_err(|e| anyhow!("url fetch: {e}"))?;
            if page.text.trim().is_empty() {
                return Ok(ExtractOutcome::Skip("page has no extractable text".into()));
            }
            Ok(ExtractOutcome::Chunks(prose_chunks(&page.text)))
        }
        // Tu trafiaja juz TYLKO pliki kodu - `process_file` kieruje kazdy inny blob
        // do wspolnego flow-ingestu. Proza, office, PDF, skany i obrazy sa jego
        // sprawa; ta sciezka zostaje wylacznie dla chunkowania po liniach z
        // zakresem linii jako `location`, ktorego wezel `chunk` nie odtwarza.
        WorkPayload::Blob => {
            let blob_path = dir_path.join("files").join(&work.sha256);
            let bytes =
                std::fs::read(&blob_path).map_err(|e| anyhow!("blob {} read: {e}", work.sha256))?;
            let content = String::from_utf8_lossy(&bytes);
            Ok(ExtractOutcome::Chunks(chunk_code(&work.path, &content)))
        }
    }
}

// =============================================================================
// Job runner
// =============================================================================

/// Everything a job needs, captured at the call site. `core_db` and `router`
/// are process-wide handles and do NOT travel through the queue - they are
/// published for the workers (see [`WorkerRuntime`]); the rest is the durable
/// payload.
pub struct IngestTask {
    pub core_db: DbPool,
    pub router: Arc<Router>,
    pub project_pool: DbPool,
    pub org_id: String,
    pub project_id: String,
    pub dir_path: PathBuf,
    pub source_id: String,
    pub job_id: String,
    pub files: Vec<FileWork>,
    pub mode: JobMode,
}

/// What a queued job does. All three share the queue and the document gate:
/// each spends model or embedding calls on the same backends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobMode {
    /// Index the files: dense, word index and (when switched on) TentaGraf.
    #[default]
    Ingest,
    /// Build the TentaGraf of files indexed before, without writing their
    /// dense index again unless it no longer matches the file.
    TentaGrafBuild,
    /// Recompute the TentaGraf vectors with the current embedding model. Has
    /// no files and no source.
    TentaGrafReembed,
}

fn emit_line(
    tx: &tokio::sync::broadcast::Sender<BusMessage>,
    job_id: &str,
    kind: &str,
    phase: &str,
    line: String,
    progress_pct: u32,
) {
    let _ = tx.send(BusMessage::Line(LogLine {
        deploy_id: job_id.to_string(),
        kind: kind.to_string(),
        line,
        phase: phase.to_string(),
        progress_pct,
        ts_ms: log_bus::now_ms(),
    }));
}

/// Everything a queued job needs to run in a process that never saw the
/// request that created it. Serialized into the durable queue, so the fields
/// are data only: the runtime handles (`core_db`, `router`) are process-wide
/// and come from [`WorkerRuntime`].
#[derive(Serialize, Deserialize)]
struct JobPayload {
    org_id: String,
    project_id: String,
    dir_path: PathBuf,
    source_id: String,
    job_id: String,
    files: Vec<FileWork>,
    /// Absent in a job queued before the field existed: those were ingests.
    #[serde(default)]
    mode: JobMode,
}

/// Handles a queue worker cannot obtain from a request context - a job
/// recovered after a restart has no session behind it. Published by whichever
/// runs first: the startup wiring (`start_workers`) or the first enqueue in an
/// embedding that has no startup hook.
struct WorkerRuntime {
    core_db: DbPool,
    router: Arc<Router>,
}

static WORKER_RUNTIME: OnceLock<WorkerRuntime> = OnceLock::new();
static WORKERS_STARTED: AtomicBool = AtomicBool::new(false);

/// Woken on every enqueue so a waiting worker starts immediately instead of at
/// the next poll.
fn wake() -> &'static tokio::sync::Notify {
    static WAKE: OnceLock<tokio::sync::Notify> = OnceLock::new();
    WAKE.get_or_init(tokio::sync::Notify::new)
}

/// Safety net behind the wake signal: a job enqueued by ANOTHER process run -
/// i.e. one that outlived a restart - has no live notifier behind it.
const IDLE_POLL: std::time::Duration = std::time::Duration::from_secs(30);

fn publish_runtime(core_db: DbPool, router: Arc<Router>) {
    let _ = WORKER_RUNTIME.set(WorkerRuntime { core_db, router });
}

/// Clears the queue of every job it was still holding for a process run that no
/// longer exists, and drives the per-project recovery for each one. Startup
/// only: a row claimed by THIS run is supervised by definition, and the queue's
/// own `reconcile_orphans` never touches it.
///
/// It does NOT write the terminal job or source status itself. Deleting the
/// queue row is what turns the job into an orphan, and `recover_orphaned_jobs`
/// is the single owner of what that means for the project - it also runs from
/// `project_db::open`'s fresh-open hook, so a project this queue sweep never
/// names still gets recovered. Writing the row here as well produced the bug
/// this ordering exists to prevent: the open below fires that hook, the hook's
/// guarded write lands, and a second guarded write here then returned `false`
/// and skipped the source, leaving the document at `indexing` forever.
///
/// The explicit call after `open` is therefore load-bearing rather than
/// belt-and-braces: `open` only runs the hook on a FRESH open, and a project
/// already in the pool cache would otherwise be swept in the queue and left
/// untouched in its own database.
pub fn reconcile_orphans() {
    let Ok(pool) = ingest_jobs::pool() else {
        return;
    };
    let orphans = match ingest_jobs::reconcile_orphans(&pool, ingest_jobs::QUEUE_PROJECT_STUDIO) {
        Ok(o) => o,
        Err(e) => {
            tracing::error!(error = %e, "ingest queue reconciliation failed");
            return;
        }
    };
    for job in orphans {
        let Ok(payload) = serde_json::from_str::<JobPayload>(&job.payload_json) else {
            continue;
        };
        let Ok(project_pool) = super::project_db::open(&payload.project_id) else {
            continue;
        };
        tracing::warn!(job_id = %payload.job_id, "closing an ingest job orphaned by a restart");
        // An orphaned QUEUE row does not prove the job failed: the worker
        // writes the project row terminal and only then deletes the queue row,
        // so a crash in between leaves exactly this state behind a SUCCESS.
        // The guarded write inside decides; a recorded success survives.
        recover_orphaned_jobs(&project_pool);
    }
}

/// How many jobs may be IN PROGRESS at once in this process: as many as the
/// document gate admits (`ingest_gate::CONCURRENCY_SETTING`), since a job runs
/// its documents one after another and a worker beyond the gate could only
/// wait. They still bound different things - the gate in `execute_ingest`
/// counts DOCUMENTS across Project Studio and the RAG addon, so a worker CAN
/// sit idle holding a job while the addon holds every document permit. A job
/// waiting for a worker is reported as queued (`start_job`), which is the only
/// honest thing to say about it.
fn workers() -> usize {
    crate::services::ingest_gate::limit()
}

/// Delay before a worker task that died is replaced, so a worker panicking on
/// every pass degrades to a slow retry instead of a hot loop.
const WORKER_RESTART_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

/// Starts the queue workers for this process.
pub fn start_workers(core_db: DbPool, router: Arc<Router>) {
    let stored = crate::db::repository::get_setting(
        &core_db,
        crate::services::ingest_gate::CONCURRENCY_SETTING,
    )
    .ok()
    .flatten();
    crate::services::ingest_gate::configure(crate::services::ingest_gate::parse_limit(
        stored.as_deref(),
    ));
    publish_runtime(core_db, router);
    if WORKERS_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    for _ in 0..workers() {
        tokio::spawn(supervise_worker());
    }
}

/// Keeps one worker slot filled. `worker_loop` never returns, so its task
/// ending at all means it panicked somewhere the per-job guard does not cover
/// (the claim, the wake, the select). Without this the pool would shrink
/// silently - one worker per panic - until nothing ingested for the life of the
/// process, and `WORKERS_STARTED` would block any restart.
async fn supervise_worker() {
    loop {
        match tokio::spawn(worker_loop()).await {
            Ok(()) => return,
            Err(e) if e.is_cancelled() => return,
            Err(_) => {
                tracing::error!("ingest worker task panicked; restarting the worker");
                tokio::time::sleep(WORKER_RESTART_DELAY).await;
            }
        }
    }
}

async fn worker_loop() {
    loop {
        // Armed BEFORE the claim attempt, so an enqueue that lands while we are
        // draining cannot be missed between "queue empty" and "waiting".
        // `enable` is what arms it: `notify_waiters` only reaches futures that
        // are already registered, and a `Notified` registers when first polled.
        let notified = wake().notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        loop {
            let Ok(pool) = ingest_jobs::pool() else {
                break;
            };
            retry_undeleted(&pool);
            match ingest_jobs::claim(&pool, ingest_jobs::QUEUE_PROJECT_STUDIO) {
                Ok(Some(job)) => run_supervised(job).await,
                Ok(None) => break,
                Err(e) => {
                    tracing::error!(error = %e, "ingest queue claim failed");
                    break;
                }
            }
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep(IDLE_POLL) => {}
        }
    }
}

/// Runs `fut` on its own task so a panic inside it is captured instead of
/// unwinding into the caller. `false` = it panicked.
async fn supervised<F>(job_id: &str, stage: &str, fut: F) -> bool
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    match tokio::spawn(fut).await {
        Ok(()) => true,
        Err(e) if e.is_cancelled() => false,
        Err(_) => {
            tracing::error!(job_id, stage, "ingest job panicked");
            false
        }
    }
}

/// Supervises the WHOLE of `run_claimed`, not just the pipeline: opening the
/// project database, reading back the terminal row and closing the log channel
/// are as able to panic as the pipeline is, and such a panic used to escape
/// into `worker_loop` and kill the worker for the life of the process.
async fn run_supervised(job: crate::services::ingest_jobs::QueuedJob) {
    let job_id = job.job_id.clone();
    let recovery_job = job.clone();
    if supervised(&job_id, "job", run_claimed(job)).await {
        return;
    }
    // The recovery runs supervised too: it opens the same project database
    // that may be what panicked.
    supervised(&job_id, "panic recovery", async move {
        close_panicked_job(&recovery_job);
    })
    .await;
}

/// Accounts for a job whose `run_claimed` panicked. A panic must not leave the
/// job merely swallowed: the queue row goes (nothing will run it again, and a
/// `running` row owned by a LIVE instance is invisible to reconciliation), the
/// project row is closed if the pipeline had not closed it already, and the
/// stream is ended with whatever the row actually says.
fn close_panicked_job(job: &crate::services::ingest_jobs::QueuedJob) {
    let job_id = job.job_id.as_str();
    if let Ok(pool) = ingest_jobs::pool() {
        finish_queue_row(&pool, job);
    }
    let mut status = "failed".to_string();
    let mut error = PANIC_ERROR.to_string();
    if let Ok(payload) = serde_json::from_str::<JobPayload>(&job.payload_json) {
        if let Ok(project_pool) = super::project_db::open(&payload.project_id) {
            if repository::finish_ingest_job(&project_pool, job_id, "failed", PANIC_ERROR)
                .unwrap_or(false)
            {
                let _ = repository::set_source_status(
                    &project_pool,
                    &payload.source_id,
                    "error",
                    PANIC_ERROR,
                );
            }
            // The panic may have happened AFTER the pipeline wrote a real
            // terminal status; the bus must report that one, not a made-up
            // failure.
            if let Ok(Some(row)) = repository::get_ingest_job(&project_pool, job_id) {
                status = row.status;
                error = row.error;
            }
        }
    }
    let tx = log_bus::sender_for(job_id);
    emit_end_and_close(&tx, job_id, &status, &error);
    unregister_cancel(job_id);
}

const PANIC_ERROR: &str = "ingest worker panicked";

/// Queue rows whose job is already accounted for in its project but whose
/// deletion failed. Discarding that error would make the row immortal: `claim`
/// only takes `queued`, `is_pending` keeps answering yes, and nothing in this
/// process would ever look at the row again.
fn undeleted() -> &'static std::sync::Mutex<
    std::collections::HashMap<String, crate::services::ingest_jobs::QueuedJob>,
> {
    static UNDELETED: OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<String, crate::services::ingest_jobs::QueuedJob>,
        >,
    > = OnceLock::new();
    UNDELETED.get_or_init(Default::default)
}

fn undeleted_lock() -> std::sync::MutexGuard<
    'static,
    std::collections::HashMap<String, crate::services::ingest_jobs::QueuedJob>,
> {
    undeleted()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Deletes the queue row of a job that is already recorded in its project. A
/// failure is REMEMBERED rather than retried on the spot - the worker loop
/// tries again on its next pass, which bounds the retry to the loop's own
/// cadence instead of spinning on a file that is not writable.
fn finish_queue_row(pool: &DbPool, job: &crate::services::ingest_jobs::QueuedJob) {
    let job_id = job.job_id.as_str();
    match ingest_jobs::finish(pool, job) {
        Ok(()) => {
            undeleted_lock().remove(job_id);
        }
        Err(e) => {
            tracing::error!(
                job_id,
                error = %e,
                "ingest queue row not deleted; retrying on the next worker pass"
            );
            undeleted_lock().insert(job_id.to_string(), job.clone());
        }
    }
}

/// One delete attempt per remembered row per worker pass.
fn retry_undeleted(pool: &DbPool) {
    let pending: Vec<_> = undeleted_lock().values().cloned().collect();
    for job in pending {
        finish_queue_row(pool, &job);
    }
}

/// Panic injected into `run_claimed` OUTSIDE the pipeline, so the guard that is
/// supposed to keep a worker alive through a finalizer panic can be exercised
/// at all. Consumed by the first job that reads it.
#[cfg(test)]
static PANIC_AFTER_PROJECT_OPEN: AtomicBool = AtomicBool::new(false);

/// Runs one claimed job. Every step is inside the supervision of
/// [`run_supervised`], so a panic here ends the job rather than the worker.
async fn run_claimed(job: crate::services::ingest_jobs::QueuedJob) {
    let Ok(pool) = ingest_jobs::pool() else {
        return;
    };
    let payload: JobPayload = match serde_json::from_str(&job.payload_json) {
        Ok(p) => p,
        Err(e) => {
            // Nothing can ever run this row; leaving it would make it a job
            // claimed and released forever.
            tracing::error!(job_id = %job.job_id, error = %e, "unreadable ingest job payload");
            finish_queue_row(&pool, &job);
            return;
        }
    };
    let job_id = payload.job_id.clone();
    let cancel = register_cancel(&job_id);
    let tx = log_bus::sender_for(&job_id);
    // Closes the claim window: a cancel that landed between the claim and the
    // registration above exists ONLY in the queue row.
    if !matches!(
        ingest_jobs::heartbeat(&pool, &job),
        Ok(ingest_jobs::JobLiveness::Running)
    ) {
        cancel.store(true, Ordering::Relaxed);
    }

    let project_pool = match super::project_db::open(&payload.project_id) {
        Ok(p) => p,
        Err(e) => {
            tracing::error!(job_id = %job_id, error = %e, "ingest job project unavailable");
            finish_queue_row(&pool, &job);
            emit_end_and_close(&tx, &job_id, "failed", &format!("project unavailable: {e}"));
            unregister_cancel(&job_id);
            return;
        }
    };

    if let Err(error) =
        require_ingest_access(&project_pool, &payload.org_id, &payload.project_id, &job_id)
    {
        tracing::info!(job_id = %job_id, error = %error, "ingest access revoked");
        cancel.store(true, Ordering::Relaxed);
    }

    #[cfg(test)]
    if PANIC_AFTER_PROJECT_OPEN.swap(false, Ordering::SeqCst) {
        panic!("finalizer blew up");
    }

    // Wspolbieznosc ogranicza JEDNA bramka w `execute_ingest`
    // (`services::ingest_gate`), przez ktora przechodzi tez addon RAG - a
    // liczy ona DOKUMENTY, czyli to, co realnie ogranicza pamiec.
    //
    // Zadanie anulowane, zanim tknelo jakikolwiek plik, konczy sie terminalnie
    // bez przetwarzania - na tym opieraja sie sciezki kasowania - bo `run_job`
    // sprawdza flage przed kazdym plikiem.
    if cancel.load(Ordering::Relaxed) {
        let _ = repository::finish_ingest_job(&project_pool, &job_id, "cancelled", "");
        let _ = repository::set_source_status(&project_pool, &payload.source_id, "cancelled", "");
    } else {
        if crate::services::ingest_gate::would_wait() {
            emit_line(
                &tx,
                &job_id,
                "log",
                "queue",
                "waiting for a free ingest slot".to_string(),
                0,
            );
        }
        let org_id = payload.org_id.clone();
        let project_id = payload.project_id.clone();
        let task = IngestTask {
            core_db: runtime_core_db(),
            router: runtime_router(),
            project_pool: project_pool.clone(),
            org_id: payload.org_id,
            project_id: payload.project_id,
            dir_path: payload.dir_path,
            source_id: payload.source_id,
            job_id: job_id.clone(),
            files: payload.files,
            mode: payload.mode,
        };
        let tx_run = tx.clone();
        let cancel_run = cancel.clone();
        let queue_claim = job.clone();
        run_guarded(&project_pool, &job_id, async move {
            let content = task.project_pool.clone();
            let run_id = task.job_id.clone();
            let pipeline: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
                match task.mode {
                    JobMode::TentaGrafReembed => Box::pin(run_reembed_job(task, tx_run)),
                    JobMode::Ingest | JobMode::TentaGrafBuild => {
                        Box::pin(run_job(task, tx_run, cancel_run.clone(), queue_claim))
                    }
                };
            tokio::pin!(pipeline);
            loop {
                tokio::select! {
                    () = &mut pipeline => break,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                        if require_ingest_access(&content, &org_id, &project_id, &run_id).is_err() {
                            cancel_run.store(true, Ordering::Relaxed);
                        }
                    }
                }
            }
        })
        .await;
    }

    // Terminal from the DB row - the single source of truth the polling
    // endpoint also reads (success | failed | cancelled).
    let (status, error) = match repository::get_ingest_job(&project_pool, &job_id) {
        Ok(Some(job)) => (job.status, job.error),
        _ => ("failed".to_string(), "job record missing".to_string()),
    };
    // The queue row goes only AFTER the project row is terminal: a missing
    // queue row must always mean the job is accounted for elsewhere.
    finish_queue_row(&pool, &job);
    emit_end_and_close(&tx, &job_id, &status, &error);
    unregister_cancel(&job_id);
}

/// Runs the pipeline supervised and turns a panic in it into a terminal job
/// status - a panicking job must end FAILED, never stay `running` forever.
async fn run_guarded<F>(project_pool: &DbPool, job_id: &str, fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if !supervised(job_id, "pipeline", fut).await {
        let _ =
            repository::finish_ingest_job(project_pool, job_id, "failed", "ingest task panicked");
    }
}

/// Runtime handles for a claimed job. A worker only runs after
/// `start_workers`/`start_job` published them, so the expectation holds.
fn runtime_core_db() -> DbPool {
    WORKER_RUNTIME
        .get()
        .expect("ingest worker runtime published before any job is claimed")
        .core_db
        .clone()
}

fn runtime_router() -> Arc<Router> {
    WORKER_RUNTIME
        .get()
        .expect("ingest worker runtime published before any job is claimed")
        .router
        .clone()
}

/// Emits the terminal bus message and closes the channel. The 100 ms pause
/// gives live subscribers a chance to drain `End` first; a subscriber that
/// still misses it reconciles through `IngestStatusRequest`.
fn emit_end_and_close(
    tx: &tokio::sync::broadcast::Sender<BusMessage>,
    job_id: &str,
    status: &str,
    error: &str,
) {
    let _ = tx.send(BusMessage::End {
        deploy_id: job_id.to_string(),
        final_status: status.to_string(),
        image_tag: String::new(),
        container_name: String::new(),
        error_message: error.to_string(),
        duration_ms: 0,
    });
    let job_id = job_id.to_string();
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                log_bus::close(&job_id);
            });
        }
        Err(_) => log_bus::close(&job_id),
    }
}

/// Persists the job and returns; a worker drains the queue. The job outlives
/// the process that accepted it, which is the whole point - before this it was
/// a `tokio::spawn` that a restart dropped silently.
///
/// The log_bus channel is opened BEFORE returning (the response reaches the
/// frontend before any worker picks the job up - an immediate stream subscribe
/// must find the channel), and the cancel token is NOT registered here: a
/// cancel arriving while the job waits is persisted in the queue row instead,
/// which is the only representation that survives a restart.
pub fn start_job(task: IngestTask) {
    let IngestTask {
        core_db,
        router,
        project_pool,
        org_id,
        project_id,
        dir_path,
        source_id,
        job_id,
        files,
        mode,
    } = task;
    publish_runtime(core_db, router);
    let payload = JobPayload {
        org_id,
        project_id,
        dir_path,
        source_id: source_id.clone(),
        job_id: job_id.clone(),
        files,
        mode,
    };
    let tx = log_bus::sender_for(&job_id);

    let queued = ingest_jobs::pool().and_then(|pool| {
        let json = serde_json::to_string(&payload)?;
        ingest_jobs::enqueue(&pool, ingest_jobs::QUEUE_PROJECT_STUDIO, &job_id, &json)
    });
    match queued {
        Ok(()) => {
            wake().notify_waiters();
            announce_queue_wait(&tx, &job_id);
        }
        Err(e) => {
            tracing::error!(job_id = %job_id, error = %e, "ingest job could not be queued");
            let message = format!("ingest queue unavailable: {e}");
            let _ = repository::finish_ingest_job(&project_pool, &job_id, "failed", &message);
            let _ = repository::set_source_status(&project_pool, &source_id, "error", &message);
            emit_end_and_close(&tx, &job_id, "failed", &message);
        }
    }
}

/// Reports a job that will WAIT for a worker. Before the queue, a job that
/// could not start said so through the document gate; now it can also sit in
/// the queue with nobody working on it, and saying nothing would leave the
/// stream blank until a worker got to it.
///
/// It reports only what the queue can prove - how many jobs are outstanding
/// ahead of this one - and never that the job is running: fewer outstanding
/// jobs than workers means one is free, so there is no wait worth announcing.
fn announce_queue_wait(tx: &tokio::sync::broadcast::Sender<BusMessage>, job_id: &str) {
    let Ok(pool) = ingest_jobs::pool() else {
        return;
    };
    // A failed read is not an empty queue. Defaulting to 0 turned "the queue
    // could not be read" into the positive claim "nothing is ahead of you", so
    // the one case where the depth is worth knowing was the one case that
    // silently reported no wait. Unknown depth says nothing and is logged.
    let ahead = match ingest_jobs::jobs_ahead(&pool, ingest_jobs::QUEUE_PROJECT_STUDIO, job_id) {
        Ok(ahead) => ahead,
        Err(e) => {
            tracing::warn!(job_id = %job_id, error = %e, "ingest queue depth unreadable");
            return;
        }
    };
    if (ahead as usize) < workers() {
        return;
    }
    emit_line(
        tx,
        job_id,
        "log",
        "queue",
        format!("queued behind {ahead} ingest job(s)"),
        0,
    );
}

fn require_ingest_access(
    pool: &DbPool,
    org_id: &str,
    project_id: &str,
    job_id: &str,
) -> Result<()> {
    let project =
        repository::get_project(org_id, project_id)?.ok_or_else(|| anyhow!("project not found"))?;
    let job =
        repository::get_ingest_job(pool, job_id)?.ok_or_else(|| anyhow!("ingest job not found"))?;
    // A job without a source (recomputing the graph's vectors) writes the
    // project's knowledge base as a whole.
    let area = if job.source_id.is_empty() {
        tentaflow_protocol::project_studio::access::ProjectArea::Knowledge
    } else {
        let source = repository::get_source(pool, &job.source_id)?
            .ok_or_else(|| anyhow!("source not found"))?;
        super::models::source_write_area(&source.kind)
    };
    let access = repository::project_access(&project, &job.started_by, false)?;
    if !access.allows(
        area,
        tentaflow_protocol::project_studio::access::ProjectPermissionLevel::Write,
    ) {
        return Err(anyhow!("project source write access revoked"));
    }
    Ok(())
}

/// Recomputes the project's TentaGraf vectors with the current embedding
/// model. The job has no source, so no source status changes.
async fn run_reembed_job(task: IngestTask, tx: tokio::sync::broadcast::Sender<BusMessage>) {
    let IngestTask {
        router,
        project_pool,
        project_id,
        job_id,
        ..
    } = task;
    emit_line(
        &tx,
        &job_id,
        "phase",
        "store",
        "recomputing TentaGraf vectors".to_string(),
        0,
    );
    let (status, error) =
        match super::tentagraf::reembed(&router, &project_pool, &project_id, false).await {
            Ok(report) => {
                if let Some(report) = report {
                    emit_line(
                        &tx,
                        &job_id,
                        "progress",
                        "store",
                        format!(
                            "{} fragment(s), {} entities, {} facts, {} synonym pair(s)",
                            report.passages, report.entities, report.facts, report.synonym_pairs
                        ),
                        100,
                    );
                }
                ("success", String::new())
            }
            Err(e) => ("failed", format!("TentaGraf: {e:#}")),
        };
    let _ = repository::finish_ingest_job(&project_pool, &job_id, status, &error);
}

/// Queues the TentaGraf build `scope` asks for and returns the job ids: one
/// job per source holding files to build (the job of a source shares its
/// access rule), or one source-less job that recomputes the vectors. Nothing
/// to build queues nothing.
#[allow(clippy::too_many_arguments)]
pub fn start_tentagraf_jobs(
    core_db: &DbPool,
    router: &Arc<Router>,
    project_pool: &DbPool,
    org_id: &str,
    project_id: &str,
    dir_path: &Path,
    user_id: &str,
    scope: Option<super::tentagraf::BuildScope>,
) -> Result<Vec<String>> {
    let task = |source_id: String, job_id: String, files: Vec<FileWork>, mode: JobMode| IngestTask {
        core_db: core_db.clone(),
        router: router.clone(),
        project_pool: project_pool.clone(),
        org_id: org_id.to_string(),
        project_id: project_id.to_string(),
        dir_path: dir_path.to_path_buf(),
        source_id,
        job_id,
        files,
        mode,
    };
    let Some(scope) = scope else {
        let job_id = uuid::Uuid::new_v4().to_string();
        repository::create_ingest_job(project_pool, &job_id, "", 0, user_id)?;
        start_job(task(
            String::new(),
            job_id.clone(),
            Vec::new(),
            JobMode::TentaGrafReembed,
        ));
        return Ok(vec![job_id]);
    };
    let mut by_source: Vec<(String, Vec<FileWork>)> = Vec::new();
    for file in super::tentagraf::build_files(project_pool, scope)? {
        let payload = if file.source_kind == "url" {
            let url = serde_json::from_str::<serde_json::Value>(&file.source_config)
                .ok()
                .and_then(|v| v.get("url").and_then(|u| u.as_str()).map(str::to_string));
            match url {
                Some(url) => WorkPayload::Url(url),
                None => continue,
            }
        } else {
            WorkPayload::Blob
        };
        let work = FileWork {
            file_id: file.file_id,
            path: file.path,
            sha256: file.sha256,
            mime: file.mime,
            payload,
        };
        match by_source.last_mut() {
            Some((source, files)) if *source == file.source_id => files.push(work),
            _ => by_source.push((file.source_id, vec![work])),
        }
    }
    let mut jobs = Vec::with_capacity(by_source.len());
    for (source_id, files) in by_source {
        let job_id = uuid::Uuid::new_v4().to_string();
        repository::create_ingest_job(project_pool, &job_id, &source_id, files.len() as u32, user_id)?;
        start_job(task(source_id, job_id.clone(), files, JobMode::TentaGrafBuild));
        jobs.push(job_id);
    }
    Ok(jobs)
}

async fn run_job(
    task: IngestTask,
    tx: tokio::sync::broadcast::Sender<BusMessage>,
    cancel: Arc<AtomicBool>,
    queue_claim: crate::services::ingest_jobs::QueuedJob,
) {
    let IngestTask {
        core_db,
        router,
        project_pool,
        org_id,
        project_id,
        dir_path,
        source_id,
        job_id,
        files,
        mode,
    } = task;

    if require_ingest_access(&project_pool, &org_id, &project_id, &job_id).is_err() {
        cancel.store(true, Ordering::Relaxed);
    } else {
        let _ = repository::set_source_status(&project_pool, &source_id, "indexing", "");
    }
    emit_line(
        &tx,
        &job_id,
        "phase",
        "extract",
        format!("indexing {} file(s)", files.len()),
        0,
    );

    // Read once per job, not per file: a switch flipped mid-job would otherwise
    // give one source a graph for half of its files. A build of the graph of
    // indexed files was asked for explicitly, so it ignores the switch.
    let run = match mode {
        JobMode::TentaGrafBuild => FileRun {
            tentagraf: true,
            graph_only: true,
        },
        _ => FileRun {
            tentagraf: graph_extraction_enabled(&project_pool),
            graph_only: false,
        },
    };
    if run.tentagraf {
        emit_line(
            &tx,
            &job_id,
            "log",
            "extract",
            "TentaGraf is on - up to two model calls per new fragment".to_string(),
            0,
        );
        // A graph whose vectors came from another embedding model (an imported
        // archive) refuses every write until they are recomputed; doing it
        // first costs embeddings only.
        match super::tentagraf::reembed(&router, &project_pool, &project_id, true).await {
            Ok(Some(report)) => emit_line(
                &tx,
                &job_id,
                "log",
                "extract",
                format!(
                    "TentaGraf vectors recomputed: {} fragment(s), {} entities, {} facts",
                    report.passages, report.entities, report.facts
                ),
                0,
            ),
            Ok(None) => {}
            Err(e) => emit_line(
                &tx,
                &job_id,
                "log",
                "extract",
                format!("TentaGraf vectors could not be recomputed: {e:#}"),
                0,
            ),
        }
    }

    let total = files.len().max(1) as u32;
    let mut done = 0u32;
    let mut failed = 0u32;
    let mut graph_failed = 0u32;
    let mut dense_rewritten = 0u32;
    let mut cancelled = false;
    let mut summary_targets: Vec<super::summary::SummaryTarget> = Vec::new();
    // One outage spans files: a backend that is down for the first file is
    // still down for the next, and the budget bounds the whole outage.
    let mut outage = BackendOutage::default();

    for work in files {
        // One beat per file: it records that this worker is alive AND reports a
        // cancel that arrived through the queue (another process, or the window
        // between the claim and the local registration).
        if let Ok(queue) = ingest_jobs::pool() {
            if !matches!(
                ingest_jobs::heartbeat(&queue, &queue_claim),
                Ok(ingest_jobs::JobLiveness::Running)
            ) {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        if require_ingest_access(&project_pool, &org_id, &project_id, &job_id).is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let _ = repository::mark_file_indexing(&project_pool, &work.file_id);
        emit_line(
            &tx,
            &job_id,
            "file",
            "extract",
            work.path.clone(),
            done * 100 / total,
        );

        let mut last_beat = std::time::Instant::now();
        let outcome = ingest_with_backend_retry(
            &BACKEND_RETRY,
            &mut outage,
            || {
                if cancel.load(Ordering::Relaxed) {
                    return true;
                }
                // The wait can last many minutes, and a cancel sent through
                // another process reaches this job only through its queue row.
                if last_beat.elapsed() >= BACKEND_WAIT_HEARTBEAT {
                    last_beat = std::time::Instant::now();
                    if let Ok(queue) = ingest_jobs::pool() {
                        if !matches!(
                            ingest_jobs::heartbeat(&queue, &queue_claim),
                            Ok(ingest_jobs::JobLiveness::Running)
                        ) {
                            cancel.store(true, Ordering::Relaxed);
                            return true;
                        }
                    }
                }
                false
            },
            |message, delay| {
                emit_line(
                    &tx,
                    &job_id,
                    "log",
                    "extract",
                    format!(
                        "{}: model backend unavailable, retrying in {} s ({message})",
                        work.path,
                        delay.as_secs()
                    ),
                    done * 100 / total,
                );
            },
            || {
                process_file(
                    &core_db,
                    &router,
                    &project_pool,
                    &job_id,
                    &org_id,
                    &project_id,
                    &dir_path,
                    &source_id,
                    &work,
                    run,
                    &cancel,
                )
            },
        )
        .await;
        done += 1;
        let progress = done * 100 / total;
        match outcome {
            FileResult::Ready(stored) => {
                let chunks = stored.chunks;
                dense_rewritten += u32::from(stored.dense_rewritten);
                if let Some(error) = &stored.graph_error {
                    graph_failed += 1;
                    // The file stays ready and searchable; only its graph is
                    // recorded as failed, with no partial graph left behind.
                    if let Err(e) = super::tentagraf::mark_file_failed(
                        &project_pool,
                        &project_id,
                        &work.file_id,
                        error,
                    )
                    .await
                    {
                        tracing::warn!(job_id = %job_id, error = %e, "TentaGraf failure not recorded");
                    }
                    emit_line(
                        &tx,
                        &job_id,
                        "log",
                        "store",
                        format!("{}: TentaGraf failed: {error}", work.path),
                        progress,
                    );
                }
                summary_targets.push(super::summary::SummaryTarget {
                    file_id: work.file_id.clone(),
                    source_id: source_id.clone(),
                    path: work.path.clone(),
                    sha256: work.sha256.clone(),
                    chunk_count: chunks,
                });
                let _ = repository::record_file_progress(
                    &project_pool,
                    &job_id,
                    &work.file_id,
                    "ready",
                    "",
                    chunks,
                    chunks,
                );
                emit_line(
                    &tx,
                    &job_id,
                    "progress",
                    "store",
                    format!("{} - {} chunks", work.path, chunks),
                    progress,
                );
            }
            FileResult::Skipped(reason) => {
                let _ = repository::record_file_progress(
                    &project_pool,
                    &job_id,
                    &work.file_id,
                    "skipped",
                    &reason,
                    0,
                    0,
                );
                emit_line(
                    &tx,
                    &job_id,
                    "log",
                    "extract",
                    format!("{} skipped: {}", work.path, reason),
                    progress,
                );
            }
            // The retry hands back an outage only as `Error` once its budget
            // is spent; both are a failed file.
            FileResult::Error(message) | FileResult::BackendUnavailable(message) => {
                failed += 1;
                let _ = repository::record_file_progress(
                    &project_pool,
                    &job_id,
                    &work.file_id,
                    "error",
                    &message,
                    0,
                    0,
                );
                emit_line(
                    &tx,
                    &job_id,
                    "log",
                    "extract",
                    format!("{} failed: {}", work.path, message),
                    progress,
                );
            }
            FileResult::Cancelled => {
                cancelled = true;
                break;
            }
        }
    }

    if dense_rewritten > 0 {
        emit_line(
            &tx,
            &job_id,
            "log",
            "store",
            format!(
                "{dense_rewritten} file(s) were indexed with fragments that no longer match the \
                 file; their dense and word index was written again"
            ),
            100,
        );
    }
    let JobOutcome {
        job_status,
        job_error,
        source_status,
        source_error,
    } = job_outcome(cancelled, failed, graph_failed, total);
    let _ = repository::finish_ingest_job(&project_pool, &job_id, job_status, &job_error);
    let _ = repository::set_source_status(&project_pool, &source_id, source_status, &source_error);
    // The entity matrix of the synonym search only saves work between the
    // files of a job; an idle project does not keep it in memory.
    if run.tentagraf {
        crate::services::tentagraf::release_write_memory(&project_id);
    }

    // Summaries trail the ingest: the source is searchable the moment it is
    // `ready`, and a slow model must not hold the job (or its worker slot) open.
    if !summary_targets.is_empty() {
        // The summaries are written for whoever added the source.
        let attribution = repository::get_source(&project_pool, &source_id)
            .ok()
            .flatten()
            .map(|source| {
                crate::auth::acl::UserContext::new(source.created_by, "user")
                    .with_org(org_id.clone())
            });
        let reasoning_effort = super::rag_settings::summary_reasoning_effort(&project_pool);
        tokio::spawn(super::summary::summarize_targets(
            core_db,
            Arc::new(super::summary::RouterModel {
                router,
                attribution,
                reasoning_effort,
            }),
            project_pool,
            org_id,
            project_id,
            summary_targets,
        ));
    }
}

/// A file whose dense and word index holds its fragments.
#[derive(Debug, PartialEq)]
struct Stored {
    chunks: u32,
    /// The stored fragments of an indexed file did not match and the file was
    /// written again (a TentaGraf build only).
    dense_rewritten: bool,
    /// The file's TentaGraf could not be built.
    graph_error: Option<String>,
}

/// What one file of a job builds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileRun {
    /// Build the file's TentaGraf.
    tentagraf: bool,
    /// Build only the TentaGraf of a file indexed before; its dense index is
    /// verified and written again only when out of date.
    graph_only: bool,
}

/// The result of a file whose index was written. A TentaGraf failure the
/// backend's outage caused is waited for like any other: the retry takes the
/// extraction from the cache and costs embeddings only.
fn stored_file(chunks: u32, dense_rewritten: bool, graph_error: Option<String>) -> FileResult {
    match graph_error {
        Some(error) if crate::error::is_backend_unavailable_text(&error) => {
            FileResult::BackendUnavailable(error)
        }
        graph_error => FileResult::Ready(Stored {
            chunks,
            dense_rewritten,
            graph_error,
        }),
    }
}

/// Whether the project's index already holds exactly these fragments of
/// `file_id` (index, text, vector).
fn stored_chunks_match(
    core_db: &DbPool,
    org_id: &str,
    project_id: &str,
    file_id: &str,
    expected: &[(u64, String, Vec<f32>)],
) -> Result<bool> {
    let mgr = crate::services::vector_namespace_manager(core_db);
    let backend = match mgr.get(org_id, &project_vector_scope(project_id), VECTOR_NAMESPACE) {
        Ok(backend) => backend,
        Err(VectorError::NamespaceNotFound { .. }) => return Ok(false),
        Err(e) => return Err(anyhow!("vector namespace open: {e}")),
    };
    let fragments: Vec<_> = expected
        .iter()
        .map(|(index, text, vector)| crate::services::vector::doc_vectors::ExpectedFragment {
            index: *index,
            text,
            vector,
        })
        .collect();
    Ok(crate::services::vector::doc_vectors::document_matches(
        &*backend, file_id, &fragments,
    )?)
}

enum FileResult {
    /// Stored (and searchable).
    Ready(Stored),
    Skipped(String),
    /// The file itself failed (unreadable, refused, invalid); another attempt
    /// would fail the same way.
    Error(String),
    /// A model backend the file needs was down (`backend.unavailable` /
    /// `backend.busy`); the same file can succeed once it is back.
    BackendUnavailable(String),
    Cancelled,
}

/// Turns the text of a failed model call into a file result: an unavailable
/// backend is waited for, anything else fails the file at once.
fn model_call_failure(message: String) -> FileResult {
    if crate::error::is_backend_unavailable_text(&message) {
        FileResult::BackendUnavailable(message)
    } else {
        FileResult::Error(message)
    }
}

/// The terminal state of a job and of its source.
#[derive(Debug, PartialEq, Eq)]
struct JobOutcome {
    job_status: &'static str,
    job_error: String,
    source_status: &'static str,
    source_error: String,
}

/// Decides how a job ends from what happened to its files. A job is a success
/// only when no file failed: one ready file among eighteen failures used to
/// report `success`, and the dashboard said "done" over a source that held a
/// nineteenth of its documents. A file whose TentaGraf failed is searchable but
/// incomplete, so it fails the job too - with its own message, because nothing
/// is missing from the search. Cancel keeps everything already ingested; the
/// job and source just stop.
fn job_outcome(cancelled: bool, failed: u32, graph_failed: u32, total: u32) -> JobOutcome {
    if cancelled {
        return JobOutcome {
            job_status: "cancelled",
            job_error: String::new(),
            source_status: "cancelled",
            source_error: String::new(),
        };
    }
    let mut problems = Vec::new();
    if failed > 0 {
        problems.push(format!("{failed} of {total} file(s) failed"));
    }
    if graph_failed > 0 {
        problems.push(format!("TentaGraf failed for {graph_failed} of {total} file(s)"));
    }
    if !problems.is_empty() {
        let message = problems.join("; ");
        return JobOutcome {
            job_status: "failed",
            job_error: message.clone(),
            source_status: "error",
            source_error: message,
        };
    }
    JobOutcome {
        job_status: "success",
        job_error: String::new(),
        source_status: "ready",
        source_error: String::new(),
    }
}

/// How long and how often an ingest waits for a model backend that is down.
pub(super) struct BackendRetry {
    /// Pause before the first retry; every later one doubles it.
    pub initial_delay: std::time::Duration,
    /// Longest single pause.
    pub max_delay: std::time::Duration,
    /// Longest an outage is waited out in total before the file fails anyway.
    pub budget: std::time::Duration,
}

/// The first pause outlasts a few seconds of flapping, and the doubling meets
/// the circuit breaker's 60 s open window on the third retry. Thirty minutes is
/// a backend restart or a model reload on another machine; an outage longer
/// than that needs a person, and the job should say so instead of holding a
/// worker for hours.
pub(super) const BACKEND_RETRY: BackendRetry = BackendRetry {
    initial_delay: std::time::Duration::from_secs(15),
    max_delay: std::time::Duration::from_secs(300),
    budget: std::time::Duration::from_secs(30 * 60),
};

/// How often a waiting job looks at the cancel flag.
const BACKEND_WAIT_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// How often a waiting job beats its queue row, which is also how a cancel
/// sent through another process reaches it.
const BACKEND_WAIT_HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(5);

/// One backend outage as one job (or summary pass) sees it.
#[derive(Debug, Default)]
pub(super) struct BackendOutage {
    waited: std::time::Duration,
    pauses: u32,
}

impl BackendOutage {
    /// The pause before the next attempt, or `None` once the budget is spent.
    pub(super) fn next_delay(&self, policy: &BackendRetry) -> Option<std::time::Duration> {
        let left = policy.budget.checked_sub(self.waited)?;
        if left.is_zero() {
            return None;
        }
        let doubled = policy
            .initial_delay
            .saturating_mul(1u32 << self.pauses.min(16));
        Some(doubled.min(policy.max_delay).min(left))
    }

    /// Sleeps `delay`, looking at `cancelled` between short slices. `false` =
    /// cancelled before the pause ran out.
    pub(super) async fn pause(
        &mut self,
        delay: std::time::Duration,
        mut cancelled: impl FnMut() -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + delay;
        loop {
            if cancelled() {
                return false;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            tokio::time::sleep((deadline - now).min(BACKEND_WAIT_POLL)).await;
        }
        self.waited += delay;
        self.pauses += 1;
        true
    }

    /// The backend answered: a later outage gets the whole budget again.
    pub(super) fn end(&mut self) {
        *self = Self::default();
    }
}

/// Runs `attempt` until it stops reporting an unavailable backend. Each such
/// report pauses with backoff (cancellable through `cancelled`) and tries the
/// whole file again - re-ingesting a file withdraws its previous vectors and
/// graph first, so a retry cannot double anything. A file failing for its own
/// reasons fails at once; an outage that outlasts the budget fails the file
/// with the backend's error.
async fn ingest_with_backend_retry<F, Fut>(
    policy: &BackendRetry,
    outage: &mut BackendOutage,
    mut cancelled: impl FnMut() -> bool,
    mut on_wait: impl FnMut(&str, std::time::Duration),
    mut attempt: F,
) -> FileResult
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = FileResult>,
{
    loop {
        match attempt().await {
            FileResult::BackendUnavailable(message) => {
                let Some(delay) = outage.next_delay(policy) else {
                    return FileResult::Error(format!(
                        "{message} (model backend still unavailable after {} min)",
                        policy.budget.as_secs() / 60
                    ));
                };
                on_wait(&message, delay);
                if !outage.pause(delay, &mut cancelled).await {
                    return FileResult::Cancelled;
                }
            }
            ready @ FileResult::Ready(_) => {
                outage.end();
                return ready;
            }
            other => return other,
        }
    }
}

/// `IngestRequest.options` for one file. They are copied verbatim into
/// `envelope.meta`, so this carries only vector METADATA, the TentaGraf switch
/// and which indexes to build - never a decision about WHERE anything is
/// written or which model writes it (both ride on the request's knowledge
/// scope, which no node can rewrite).
fn ingest_flow_options(
    file_id: &str,
    source_id: &str,
    path: &str,
    run: FileRun,
) -> serde_json::Map<String, serde_json::Value> {
    let mut options = serde_json::Map::new();
    options.insert(
        "doc_id".to_string(),
        serde_json::Value::String(file_id.to_string()),
    );
    options.insert(
        "source_id".to_string(),
        serde_json::Value::String(source_id.to_string()),
    );
    options.insert(
        "path".to_string(),
        serde_json::Value::String(path.to_string()),
    );
    // A project ingest carries a knowledge source bound for writing, so the
    // TentaGraf blocks are armed here; whether they run is the project's own
    // setting. Stamped explicitly in BOTH directions because the blocks read
    // an absent key as ON.
    options.insert(
        crate::flow_engine::node_adapters::tentagraf_openie::META_TENTAGRAF_ENABLED.to_string(),
        serde_json::Value::Bool(run.tentagraf),
    );
    if run.graph_only {
        // A TentaGraf build of an indexed file: `store` verifies the stored
        // fragments instead of writing them again.
        options.insert(
            crate::flow_engine::node_adapters::store::META_INDEX_TARGETS.to_string(),
            serde_json::json!(["tentagraf"]),
        );
    }
    options
}

/// Ingestuje JEDEN plik przez wspolny flow zamiast wlasnej sciezki
/// extract -> chunk -> embed -> store.
///
/// What the flow writes into rides on the request's `KnowledgeScope` (the
/// project bound for writing), not in the options: `options` are copied
/// verbatim into `envelope.meta`, which any node may rewrite.
/// `doc_id`/`source_id`/`path` go through meta on purpose - they are vector
/// metadata the `store` block records, not a decision about WHERE it writes.
///
/// Anulowanie: `execute_ingest` nie widzi naszej flagi, wiec pilnujemy jej obok i
/// przewracamy token. Bez tego zatrzymany job dalej mielilby model do konca pliku.
#[allow(clippy::too_many_arguments)]
async fn ingest_file_via_flow(
    core_db: &DbPool,
    router: &Arc<Router>,
    project_pool: &DbPool,
    job_id: &str,
    org_id: &str,
    project_id: &str,
    source_id: &str,
    work: &FileWork,
    bytes: Vec<u8>,
    run: FileRun,
    cancel: &Arc<AtomicBool>,
) -> FileResult {
    let Some(executor) = router.executor() else {
        return FileResult::Error("model runtime executor not available".to_string());
    };
    if cancel.load(Ordering::Relaxed)
        || require_ingest_access(project_pool, org_id, project_id, job_id).is_err()
    {
        cancel.store(true, Ordering::Relaxed);
        return FileResult::Cancelled;
    }
    let options = ingest_flow_options(&work.file_id, source_id, &work.path, run);
    // Write access was checked when the job was queued and again just above;
    // the scope is minted only here, on the job's own path.
    let knowledge = match crate::services::knowledge::KnowledgeScope::for_project_ingest(
        org_id, project_id,
    ) {
        Ok(scope) => Arc::new(scope),
        Err(e) => return FileResult::Error(e.to_string()),
    };
    let flow_model = match super::rag_settings::ingest_flow_model(core_db, project_pool) {
        Ok(model) => model,
        Err(e) => return FileResult::Error(e),
    };

    let token = tokio_util::sync::CancellationToken::new();
    let request = crate::services::runtime::executor::IngestRequest {
        model: flow_model,
        document_bytes: bytes,
        mime: work.mime.clone(),
        options,
        knowledge: Some(knowledge),
        cancel_token: Some(token.clone()),
        flow_depth: 0,
    };

    // §2.5 - the acting identity is the project: an ingest job outlives the
    // session that queued it, so the project id is the honest actor.
    let mut rctx = crate::services::runtime::context::ExecutionContext::new(
        None,
        crate::flow_engine::dispatcher::FlowOrigin::Project,
        crate::flow_engine::dispatcher::FlowActor::system_component(format!(
            "project:{project_id}"
        )),
    );
    rctx.org_id = Some(org_id.to_string());

    let fut = executor.execute_ingest(request, &mut rctx);
    tokio::pin!(fut);
    let result = loop {
        tokio::select! {
            result = &mut fut => break result,
            _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                if cancel.load(Ordering::Relaxed) {
                    token.cancel();
                }
            }
        }
    };
    // The run's `store` may have written the file's fragments again before
    // the graph branch failed or the run was cancelled; the graph row of the
    // previous text goes then, so the file counts as a missing graph. A
    // cancelled run does not say how far it got, so it is treated as written.
    let graph_built = matches!(&result, Ok(response) if response.tentagraf_error.is_none());
    if !graph_built && (cancel.load(Ordering::Relaxed) || result.is_ok()) {
        super::tentagraf::withdraw_stale_graph(project_pool, project_id, &work.file_id).await;
    }
    match result {
        Ok(response) => {
            if cancel.load(Ordering::Relaxed) {
                FileResult::Cancelled
            } else if response.chunks == 0 {
                FileResult::Skipped("no text content".to_string())
            } else {
                stored_file(response.chunks, response.dense_rewritten, response.tentagraf_error)
            }
        }
        Err(e) => {
            if cancel.load(Ordering::Relaxed) {
                FileResult::Cancelled
            } else {
                model_call_failure(e.to_string())
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn process_file(
    core_db: &DbPool,
    router: &Arc<Router>,
    project_pool: &DbPool,
    job_id: &str,
    org_id: &str,
    project_id: &str,
    dir_path: &Path,
    source_id: &str,
    work: &FileWork,
    run: FileRun,
    cancel: &Arc<AtomicBool>,
) -> FileResult {
    // Pliki binarne, ktore umie wspolny flow (proza / office / PDF / skan /
    // obraz), ida przez NIEGO - jedna implementacja parsowania, chunkingu,
    // embeddingu i zapisu, wspolna z addonem RAG. Natywnie zostaja tylko dwa
    // przypadki bez odpowiednika we flow: kod (chunkowany po liniach, z zakresem
    // linii jako `location`) i zrodla URL (trigger flow-ingestu przyjmuje wylacznie
    // blob binarny).
    if matches!(work.payload, WorkPayload::Blob) && code_ext(&work.path).is_none() {
        let blob_path = dir_path.join("files").join(&work.sha256);
        let bytes = match tokio::task::spawn_blocking(move || std::fs::read(&blob_path)).await {
            Ok(Ok(b)) => b,
            Ok(Err(e)) => return FileResult::Error(format!("blob read: {e}")),
            Err(_) => return FileResult::Error("blob read task panicked".to_string()),
        };
        if cancel.load(Ordering::Relaxed)
            || require_ingest_access(project_pool, org_id, project_id, job_id).is_err()
        {
            cancel.store(true, Ordering::Relaxed);
            return FileResult::Cancelled;
        }
        return ingest_file_via_flow(
            core_db,
            router,
            project_pool,
            job_id,
            org_id,
            project_id,
            source_id,
            work,
            bytes,
            run,
            cancel,
        )
        .await;
    }

    // Extraction is CPU/IO heavy (pdfium, zip, blocking HTTP) - off the
    // async worker.
    let extracted = {
        let dir = dir_path.to_path_buf();
        let work_clone = FileWork {
            file_id: work.file_id.clone(),
            path: work.path.clone(),
            sha256: work.sha256.clone(),
            mime: work.mime.clone(),
            payload: match &work.payload {
                WorkPayload::Blob => WorkPayload::Blob,
                WorkPayload::Url(u) => WorkPayload::Url(u.clone()),
            },
        };
        match tokio::task::spawn_blocking(move || extract_file(&dir, &work_clone)).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(e)) => return FileResult::Error(e.to_string()),
            Err(_) => return FileResult::Error("extraction task panicked".to_string()),
        }
    };

    let chunks = match extracted {
        ExtractOutcome::Skip(reason) => return FileResult::Skipped(reason),
        ExtractOutcome::Chunks(chunks) if chunks.is_empty() => {
            return FileResult::Skipped("no text content".to_string())
        }
        ExtractOutcome::Chunks(chunks) => chunks,
    };

    let mut vectors: Vec<Vec<f32>> = Vec::with_capacity(chunks.len());
    for batch in chunks.chunks(EMBED_BATCH) {
        if cancel.load(Ordering::Relaxed)
            || require_ingest_access(project_pool, org_id, project_id, job_id).is_err()
        {
            cancel.store(true, Ordering::Relaxed);
            return FileResult::Cancelled;
        }
        let texts: Vec<String> = batch.iter().map(|c| c.text.clone()).collect();
        match embed_texts(router, texts).await {
            Ok(mut vecs) => vectors.append(&mut vecs),
            Err(e) => return model_call_failure(format!("{e:#}")),
        }
    }

    // Shared with the blocking store task; TentaGraf reads them afterwards.
    let chunks = Arc::new(chunks);
    let vectors = Arc::new(vectors);
    // A TentaGraf build of an indexed file writes the dense index again only
    // when the stored fragments are not the ones this file produces today.
    let dense_current = run.graph_only && {
        let core_db = core_db.clone();
        let org_id = org_id.to_string();
        let project_id = project_id.to_string();
        let file_id = work.file_id.clone();
        let expected: Vec<(u64, String, Vec<f32>)> = chunks
            .iter()
            .zip(vectors.iter())
            .map(|(c, v)| (c.index, c.text.clone(), v.clone()))
            .collect();
        tokio::task::spawn_blocking(move || {
            stored_chunks_match(&core_db, &org_id, &project_id, &file_id, &expected)
        })
        .await
        .unwrap_or(Ok(false))
        .unwrap_or(false)
    };
    if !dense_current {
        let store_result = {
            let core_db = core_db.clone();
            let project_pool = project_pool.clone();
            let job_id = job_id.to_string();
            let persist_cancel = cancel.clone();
            let org_id = org_id.to_string();
            let project_id = project_id.to_string();
            let dir = dir_path.to_path_buf();
            let src = source_id.to_string();
            let file_id = work.file_id.clone();
            let path = work.path.clone();
            let chunk_count = chunks.len() as u32;
            let chunks = chunks.clone();
            let vectors = vectors.clone();
            match tokio::task::spawn_blocking(move || {
                if persist_cancel.load(Ordering::Relaxed)
                    || require_ingest_access(&project_pool, &org_id, &project_id, &job_id).is_err()
                {
                    persist_cancel.store(true, Ordering::Relaxed);
                    return Err(anyhow!("ingest cancelled before vector persistence"));
                }
                store_chunks_blocking(
                    &core_db,
                    &org_id,
                    &project_id,
                    &dir,
                    &src,
                    &file_id,
                    &path,
                    &chunks,
                    &vectors,
                )
                .map(|_| chunk_count)
            })
            .await
            {
                Ok(r) => r,
                Err(_) => Err(anyhow!("vector store task panicked")),
            }
        };
        match store_result {
            Ok(_) => {}
            Err(_) if cancel.load(Ordering::Relaxed) => return FileResult::Cancelled,
            Err(e) => return FileResult::Error(e.to_string()),
        }
    }
    let count = chunks.len() as u32;
    // Fragments written again leave the graph row of the previous text behind
    // unless this run builds the graph anew; every exit below that does not
    // end in a successful build takes that row out first.
    let dense_written = !dense_current;
    if !run.tentagraf {
        if dense_written {
            super::tentagraf::withdraw_stale_graph(project_pool, project_id, &work.file_id).await;
        }
        return stored_file(count, false, None);
    }
    if cancel.load(Ordering::Relaxed)
        || require_ingest_access(project_pool, org_id, project_id, job_id).is_err()
    {
        cancel.store(true, Ordering::Relaxed);
        if dense_written {
            super::tentagraf::withdraw_stale_graph(project_pool, project_id, &work.file_id).await;
        }
        return FileResult::Cancelled;
    }
    let kind = match work.payload {
        WorkPayload::Url(_) => super::tentagraf::NativeKind::Page,
        WorkPayload::Blob => super::tentagraf::NativeKind::Code,
    };
    let fragments: Vec<super::tentagraf::NativeFragment<'_>> = chunks
        .iter()
        .zip(vectors.iter())
        .map(|(c, v)| super::tentagraf::NativeFragment {
            index: c.index,
            text: &c.text,
            vector: v,
        })
        .collect();
    let model_hint = super::rag_settings::project_model(project_pool);
    let graph = super::tentagraf::build_native(
        core_db,
        router,
        project_pool,
        org_id,
        project_id,
        model_hint.as_deref(),
        &work.file_id,
        kind,
        &fragments,
    )
    .await
    .err()
    .map(|e| format!("TentaGraf: {e:#}"));
    if graph.is_some() && dense_written {
        super::tentagraf::withdraw_stale_graph(project_pool, project_id, &work.file_id).await;
    }
    if cancel.load(Ordering::Relaxed) {
        return FileResult::Cancelled;
    }
    stored_file(count, run.graph_only && dense_written, graph)
}

#[cfg(test)]
pub(crate) mod access_test_support {
    use crate::dispatch::state::AppState;
    use crate::services::vector::backend::{Field, Metric, UpsertItem};
    use std::io::{Read, Write};
    use std::sync::{mpsc, Arc};
    use tentaflow_sdk_spec::FieldValue;

    pub enum ModelReply {
        Embedding,
        ChatToken,
        IdleChat,
    }

    pub struct DelayedModel {
        pub endpoint: String,
        started: Option<mpsc::Receiver<serde_json::Value>>,
        release: mpsc::Sender<()>,
        thread: std::thread::JoinHandle<()>,
    }

    impl DelayedModel {
        pub fn new(model: &str, reply: ModelReply) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("model listener");
            listener.set_nonblocking(true).expect("nonblocking accept");
            let endpoint = format!("http://{}", listener.local_addr().expect("model address"));
            let model = model.to_string();
            let (started_tx, started) = mpsc::channel();
            let (release, release_rx) = mpsc::channel();
            let thread = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "model request never arrived"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(error) => panic!("model accept: {error}"),
                    }
                };
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .expect("read timeout");
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                let header_end = loop {
                    let count = socket.read(&mut buffer).expect("request headers");
                    assert!(count > 0, "request closed before headers");
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(offset) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                    {
                        break offset + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().expect("request length"))
                    })
                    .expect("content length");
                while request.len() < header_end + length {
                    let count = socket.read(&mut buffer).expect("request body");
                    assert!(count > 0, "request closed before body");
                    request.extend_from_slice(&buffer[..count]);
                }
                let body: serde_json::Value =
                    serde_json::from_slice(&request[header_end..header_end + length])
                        .expect("model body");
                assert_eq!(body["model"], model);
                if matches!(reply, ModelReply::Embedding) {
                    assert!(headers.starts_with("POST /embeddings "));
                } else {
                    assert!(headers.starts_with("POST /chat/completions "));
                    assert_eq!(body["stream"], true);
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").expect("stream headers");
                    socket.flush().expect("flush stream headers");
                }
                started_tx
                    .send(body)
                    .expect("signal in-flight model request");
                release_rx
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .expect("release model response");
                match reply {
                    ModelReply::Embedding => {
                        let response = serde_json::json!({
                            "object": "list", "model": model,
                            "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3]}],
                            "usage": {"prompt_tokens": 1, "total_tokens": 1},
                        }).to_string();
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).expect("embedding response");
                    }
                    ModelReply::ChatToken => {
                        let delta = serde_json::json!({"id":"access-test", "object":"chat.completion.chunk", "created":0, "model":model,
                            "choices":[{"index":0,"delta":{"content":"Generated project reply"},"finish_reason":null}]}).to_string();
                        let final_delta = serde_json::json!({"id":"access-test", "object":"chat.completion.chunk", "created":0, "model":model,
                            "choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}).to_string();
                        write!(
                            socket,
                            "data: {delta}\n\ndata: {final_delta}\n\ndata: [DONE]\n\n"
                        )
                        .expect("chat tokens");
                        socket.flush().expect("flush chat tokens");
                    }
                    ModelReply::IdleChat => {}
                }
            });
            Self {
                endpoint,
                started: Some(started),
                release,
                thread,
            }
        }

        pub async fn wait_request(&mut self) -> serde_json::Value {
            let started = self.started.take().expect("one request receiver");
            tokio::task::spawn_blocking(move || {
                started.recv_timeout(std::time::Duration::from_secs(15))
            })
            .await
            .expect("model signal task")
            .expect("real model request is in flight")
        }

        pub fn release(&self) {
            self.release
                .send(())
                .expect("complete delayed model response");
        }

        pub fn finish(self) {
            self.thread.join().expect("model HTTP server");
        }
    }

    pub fn advertise_model(state: &Arc<AppState>, category: &str, model: &str, endpoint: &str) {
        use crate::config::{ConnectionType, ServiceBackend};
        use crate::services::backend::client::BackendClient;
        use crate::services::handles_cache::BackendHandle;
        use crate::services::transport::Transport;
        use crate::services_repo::services::{DeployMethod, NewService, ServiceStatus};
        let mut service = NewService::minimal(
            "project-access-test",
            DeployMethod::External,
            Transport::HttpDirect,
        );
        service.category = category.into();
        service.status = ServiceStatus::Running;
        service.endpoint_url = Some(endpoint.to_string());
        let service_id = {
            let conn = state.db.write().expect("core write");
            let service_id =
                crate::services_repo::services::insert(&conn, &service).expect("model service");
            crate::services_repo::models::insert(
                &conn,
                &crate::services_repo::models::NewModel {
                    service_id,
                    model_name: model.into(),
                    display_name: None,
                    capabilities: "[]".into(),
                    context_length: None,
                    quantization: None,
                    is_default: false,
                },
            )
            .expect("service model");
            service_id
        };
        let node_id = state.local_node_id.to_string();
        let registry = state.mesh_services_registry.clone();
        registry.replace_local(
            node_id.clone(),
            crate::services::snapshot_builder::build_local_snapshot(&state.db, &node_id)
                .expect("snapshot"),
        );
        state
            .service_manager
            .set_mesh_services_registry(registry.clone());
        state
            .router
            .catalog_provider()
            .rebuild(&registry, &state.db)
            .expect("catalog");
        let client = BackendClient::new(
            ServiceBackend {
                connection: ConnectionType::OpenAIApi {
                    url: endpoint.into(),
                    api_key: Some(String::new()),
                    api_key_env: None,
                    extra_headers: vec![],
                    custom_endpoint: None,
                    request_format: None,
                    tts_config: None,
                },
                max_concurrent: 1,
                timeout_ms: 15_000,
                weight: 1,
                model_name_override: None,
                health_check_path: None,
            },
            None,
        )
        .expect("HTTP model client");
        state
            .live_handles
            .insert(node_id, service_id, BackendHandle::Http(Arc::new(client)));
    }

    pub fn seed_passage(
        vectors: &crate::services::vector::NamespaceManager,
        org_id: &str,
        project_id: &str,
        text: &str,
    ) {
        let specs = super::passage_field_specs();
        let fields = vec![
            Field {
                name: "doc_id".into(),
                value: FieldValue::Str("access-file".into()),
            },
            Field {
                name: "chunk_index".into(),
                value: FieldValue::Int(0),
            },
            Field {
                name: "text".into(),
                value: FieldValue::Str(text.into()),
            },
            Field {
                name: "source_id".into(),
                value: FieldValue::Str("access-source".into()),
            },
            Field {
                name: "path".into(),
                value: FieldValue::Str("private.md".into()),
            },
            Field {
                name: "location".into(),
                value: FieldValue::Str(String::new()),
            },
        ];
        let vector = [0.1_f32, 0.2, 0.3];
        let items = [UpsertItem {
            ref_id: 1,
            vector: &vector,
            fields: &fields,
            sparse: None,
        }];
        vectors
            .upsert_batch_with_quota(
                org_id,
                &crate::services::knowledge::project_vector_scope(project_id),
                super::VECTOR_NAMESPACE,
                3,
                Metric::Cosine,
                &specs,
                false,
                &items,
                None,
            )
            .expect("real project passage");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Publishes ONE process-wide queue for the whole test binary, exactly as
    /// startup does - `start_job`, `signal_cancel` and `recover_orphaned_jobs`
    /// read the global handle, and a per-test pool would not exercise them.
    /// The guard makes queue tests exclusive: they assert on WHICH job a claim
    /// returns, and a parallel test's job in the same queue would decide that
    /// for them. The queue is drained before each one for the same reason.
    fn exclusive_queue() -> (std::sync::MutexGuard<'static, ()>, DbPool) {
        static QUEUE: OnceLock<(tempfile::TempDir, DbPool)> = OnceLock::new();
        static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
        let guard = LOCK
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (_dir, pool) = QUEUE.get_or_init(|| {
            let dir = tempfile::tempdir().expect("queue tempdir");
            let pool = ingest_jobs::init(&dir.path().join("jobs.db")).expect("queue init");
            (dir, pool)
        });
        while let Some(job) =
            ingest_jobs::claim(pool, ingest_jobs::QUEUE_PROJECT_STUDIO).expect("drain claim")
        {
            ingest_jobs::finish(pool, &job).expect("drain finish");
        }
        (guard, pool.clone())
    }

    /// A project database with one source and one job row, WITHOUT the central
    /// registry - enough for everything that writes a terminal job status.
    fn project_db_with_job(dir: &Path, job_id: &str) -> DbPool {
        std::fs::create_dir_all(dir.join("files")).expect("files dir");
        let (pool, _) = super::super::project_db::open_pool_at(dir).expect("project db");
        {
            let conn = pool.write().expect("write");
            conn.execute(
                "INSERT INTO sources (source_id, kind, name, created_by) \
                 VALUES ('src-1', 'document', 'Spec', 'tester')",
                [],
            )
            .expect("source");
        }
        repository::create_ingest_job(&pool, job_id, "src-1", 1, "tester").expect("job row");
        pool
    }

    fn task_for(
        state: &Arc<crate::dispatch::state::AppState>,
        dir: &Path,
        project_pool: &DbPool,
        project_id: &str,
        job_id: &str,
    ) -> IngestTask {
        IngestTask {
            core_db: state.db.clone(),
            router: state.router.clone(),
            project_pool: project_pool.clone(),
            org_id: "org-1".to_string(),
            project_id: project_id.to_string(),
            dir_path: dir.to_path_buf(),
            source_id: "src-1".to_string(),
            job_id: job_id.to_string(),
            files: vec![FileWork {
                file_id: "f-1".to_string(),
                path: "spec.txt".to_string(),
                sha256: "deadbeef".to_string(),
                mime: "text/plain".to_string(),
                payload: WorkPayload::Blob,
            }],
            mode: JobMode::Ingest,
        }
    }

    /// R1: the job is persisted by `start_job`, outlives the process that
    /// accepted it (the startup reconciliation leaves it alone) and is still
    /// there to be claimed and run afterwards.
    #[test]
    fn a_queued_job_outlives_the_process_that_accepted_it() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let project_id = format!("p-{}", uuid::Uuid::new_v4());
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        let project_pool = project_db_with_job(tmp.path(), &job_id);

        start_job(task_for(
            &state,
            tmp.path(),
            &project_pool,
            &project_id,
            &job_id,
        ));
        assert!(
            ingest_jobs::is_pending(&queue, &job_id).expect("pending"),
            "start_job must persist the job instead of only spawning it"
        );

        // Startup after a restart: reconciliation must not touch work that has
        // not started, and the project row must stay open for it.
        reconcile_orphans();
        recover_orphaned_jobs(&project_pool);
        let row = repository::get_ingest_job(&project_pool, &job_id)
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "running", "a queued job is still outstanding");

        let claimed = ingest_jobs::claim(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO)
            .expect("claim")
            .expect("the job survived");
        assert_eq!(claimed.job_id, job_id);
        let payload: JobPayload = serde_json::from_str(&claimed.payload_json).expect("payload");
        assert_eq!(payload.project_id, project_id);
        assert_eq!(payload.files.len(), 1);
        assert_eq!(payload.dir_path, tmp.path());
        ingest_jobs::finish(&queue, &claimed).expect("finish");
    }

    /// A `running` project row whose job the queue no longer holds belongs to a
    /// worker that died; one still in the queue does not.
    #[test]
    fn recovery_closes_only_jobs_the_queue_no_longer_holds() {
        let (_guard, queue) = exclusive_queue();
        let tmp = tempfile::tempdir().expect("tempdir");
        let queued_id = format!("job-{}", uuid::Uuid::new_v4());
        let project_pool = project_db_with_job(tmp.path(), &queued_id);
        let dead_id = format!("job-{}", uuid::Uuid::new_v4());
        repository::create_ingest_job(&project_pool, &dead_id, "src-1", 1, "tester").expect("row");
        ingest_jobs::enqueue(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO, &queued_id, "{}")
            .expect("enqueue");

        recover_orphaned_jobs(&project_pool);

        let queued = repository::get_ingest_job(&project_pool, &queued_id)
            .expect("read")
            .expect("row");
        assert_eq!(queued.status, "running", "queued work must not be killed");
        let dead = repository::get_ingest_job(&project_pool, &dead_id)
            .expect("read")
            .expect("row");
        assert_eq!(dead.status, "failed");
        assert_eq!(dead.error, "interrupted by restart");
        ingest_jobs::finish(
            &queue,
            &ingest_jobs::job(&queue, &queued_id)
                .expect("read queue")
                .expect("queued claim record"),
        )
        .expect("finish");
    }

    /// Cancellation of a job nobody has claimed: it leaves the queue at once
    /// (the delete paths wait for a terminal status) and the project row and its
    /// source are closed as cancelled.
    #[test]
    fn cancelling_a_waiting_job_closes_it_without_running_it() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let project_id = format!("p-{}", uuid::Uuid::new_v4());
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        let project_pool = project_db_with_job(tmp.path(), &job_id);
        start_job(task_for(
            &state,
            tmp.path(),
            &project_pool,
            &project_id,
            &job_id,
        ));

        // `signal_cancel` resolves the project through the central registry;
        // the terminal write itself is what this asserts.
        let outcome = ingest_jobs::request_cancel(&queue, &job_id).expect("cancel");
        let ingest_jobs::CancelOutcome::Dequeued(payload_json) = outcome else {
            panic!("a job nobody claimed must leave the queue");
        };
        let payload: JobPayload = serde_json::from_str(&payload_json).expect("payload");
        close_job_as_cancelled(&project_pool, &payload);

        assert!(
            ingest_jobs::claim(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO)
                .expect("claim")
                .is_none(),
            "a cancelled job must never be handed to a worker"
        );
        let row = repository::get_ingest_job(&project_pool, &job_id)
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "cancelled");
        assert!(row.finished_at.is_some());
        let source = repository::get_source(&project_pool, "src-1")
            .expect("read")
            .expect("source");
        assert_eq!(source.status, "cancelled");
    }

    /// A cancel that lands on a CLAIMED job is persisted on the row, because the
    /// worker may be in another process; the worker sees it at its next beat.
    #[test]
    fn cancelling_a_claimed_job_reaches_it_through_the_queue() {
        let (_guard, queue) = exclusive_queue();
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        ingest_jobs::enqueue(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO, &job_id, "{}")
            .expect("enqueue");
        let claim = ingest_jobs::claim(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO)
            .expect("claim")
            .expect("job");
        assert_eq!(
            ingest_jobs::request_cancel(&queue, &job_id).expect("cancel"),
            ingest_jobs::CancelOutcome::Signalled
        );
        assert_eq!(
            ingest_jobs::heartbeat(&queue, &claim).expect("beat"),
            ingest_jobs::JobLiveness::CancelRequested
        );
        ingest_jobs::finish(&queue, &claim).expect("finish");
    }

    /// A panicking pipeline must leave the job FAILED. Without the guard the row
    /// would stay `running` and every poller and delete path would wait on it.
    #[tokio::test]
    async fn a_panicking_job_is_recorded_as_failed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        let project_pool = project_db_with_job(tmp.path(), &job_id);

        run_guarded(&project_pool, &job_id, async {
            panic!("ingest blew up");
        })
        .await;

        let row = repository::get_ingest_job(&project_pool, &job_id)
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "failed");
        assert_eq!(row.error, "ingest task panicked");
    }

    /// A project that exists BOTH in the central registry and on disk, so
    /// `project_db::open` - the call the worker path makes, having no request
    /// context to inherit a pool from - resolves it exactly as in production.
    /// Returns the project id, its directory and the sha of one empty code
    /// blob the pipeline can run on.
    fn registered_project(root: &Path) -> (String, PathBuf, String) {
        let _ = super::super::db::init(&root.join("projects.db"));
        let project_id = format!("p-{}", uuid::Uuid::new_v4());
        let dir = root.join(&project_id);
        std::fs::create_dir_all(dir.join("files")).expect("project dir");
        repository::create_project(
            &project_id,
            "org-1",
            &format!("Projekt {project_id}"),
            "",
            "knowledge",
            "[\"knowledge\"]",
            "tester",
            &dir.to_string_lossy(),
            "",
            None,
            false,
            false,
            false,
            &[],
        )
        .expect("registry row");
        let pool = super::super::project_db::open(&project_id).expect("project db");
        repository::create_source(&pool, "src-1", "document", "Spec", "{}", "tester")
            .expect("source");
        // An EMPTY source file: the real pipeline extracts it, finds no text
        // and truthfully skips it, so the job completes without a model
        // runtime instead of being faked past the pipeline.
        let sha = hex::encode(Sha256::digest(b""));
        std::fs::write(dir.join("files").join(&sha), b"").expect("blob");
        (project_id, dir, sha)
    }

    /// Registers one more job (row + file) on an already registered project.
    fn queued_task(
        state: &Arc<crate::dispatch::state::AppState>,
        project_id: &str,
        dir: &Path,
        sha: &str,
        job_id: &str,
        path: &str,
    ) -> IngestTask {
        let pool = super::super::project_db::open(project_id).expect("project db");
        let file_id = repository::upsert_source_file(&pool, "src-1", path, sha, 0, "text/x-rust")
            .expect("file row");
        repository::create_ingest_job(&pool, job_id, "src-1", 1, "tester").expect("job row");
        IngestTask {
            core_db: state.db.clone(),
            router: state.router.clone(),
            project_pool: pool,
            org_id: "org-1".to_string(),
            project_id: project_id.to_string(),
            dir_path: dir.to_path_buf(),
            source_id: "src-1".to_string(),
            job_id: job_id.to_string(),
            files: vec![FileWork {
                file_id,
                path: path.to_string(),
                sha256: sha.to_string(),
                mime: "text/x-rust".to_string(),
                payload: WorkPayload::Blob,
            }],
            mode: JobMode::Ingest,
        }
    }

    /// Waits for the project row to leave `running`. The re-notify covers the
    /// window in which a worker has not yet registered for the wake signal -
    /// production closes it with `IDLE_POLL`, which no test wants to sit
    /// through.
    async fn await_terminal(
        project_id: &str,
        job_id: &str,
    ) -> super::super::models::IngestJobRecord {
        for _ in 0..600 {
            let pool = super::super::project_db::open(project_id).expect("project db");
            if let Ok(Some(row)) = repository::get_ingest_job(&pool, job_id) {
                if row.status != "running" {
                    return row;
                }
            }
            wake().notify_waiters();
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("the job never reached a terminal status");
    }

    /// R1 end to end: `start_job` persists the job, it survives the project
    /// pool being closed and reopened plus a full startup reconciliation, and
    /// the REAL worker path (`worker_loop` → `run_claimed` → `run_job`) carries
    /// it to a terminal project row and clears the queue.
    #[tokio::test]
    async fn a_persisted_job_is_completed_by_the_worker_after_a_reopen() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());
        let job_id = format!("job-{}", uuid::Uuid::new_v4());

        start_job(queued_task(
            &state,
            &project_id,
            &dir,
            &sha,
            &job_id,
            "main.rs",
        ));
        assert!(
            ingest_jobs::is_pending(&queue, &job_id).expect("pending"),
            "start_job must persist the job instead of only spawning it"
        );

        // The process that accepted the request is gone: its project pool is
        // closed, and the next one starts with reconciliation and recovery.
        super::super::project_db::close(&project_id);
        reconcile_orphans();
        let reopened = super::super::project_db::open(&project_id).expect("reopen");
        recover_orphaned_jobs(&reopened);
        assert_eq!(
            repository::get_ingest_job(&reopened, &job_id)
                .expect("read")
                .expect("row")
                .status,
            "running",
            "work that has not started must survive the restart intact"
        );

        let worker = tokio::spawn(worker_loop());
        let row = await_terminal(&project_id, &job_id).await;
        worker.abort();

        assert_eq!(row.status, "success", "error: {}", row.error);
        assert_eq!(row.files_done, 1, "the pipeline really ran the file");
        assert!(row.finished_at.is_some());
        assert!(
            !ingest_jobs::is_pending(&queue, &job_id).expect("pending"),
            "a completed job must leave the queue"
        );
        let source = repository::get_source(&reopened, "src-1")
            .expect("read")
            .expect("source");
        assert_eq!(source.status, "ready");
    }

    /// `signal_cancel` is the entry point the dispatch layer calls, and it has
    /// to handle both lives of a job: waiting in the queue (removed and closed
    /// here and now) and claimed by a worker (persisted on the row, so a worker
    /// in another process still sees it).
    #[test]
    fn signal_cancel_closes_a_waiting_job_and_flags_a_claimed_one() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());

        let waiting = format!("job-{}", uuid::Uuid::new_v4());
        start_job(queued_task(
            &state,
            &project_id,
            &dir,
            &sha,
            &waiting,
            "waiting.rs",
        ));
        assert!(signal_cancel(&waiting), "a queued job is cancellable");
        assert!(
            !ingest_jobs::is_pending(&queue, &waiting).expect("pending"),
            "a cancelled job must never be handed to a worker"
        );
        let project_pool = super::super::project_db::open(&project_id).expect("project db");
        let row = repository::get_ingest_job(&project_pool, &waiting)
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "cancelled");
        assert_eq!(
            repository::get_source(&project_pool, "src-1")
                .expect("read")
                .expect("source")
                .status,
            "cancelled"
        );

        // Claimed: the worker may live in another process, so the request is
        // persisted on the row rather than resolved here.
        let claimed = format!("job-{}", uuid::Uuid::new_v4());
        start_job(queued_task(
            &state,
            &project_id,
            &dir,
            &sha,
            &claimed,
            "claimed.rs",
        ));
        let claim = ingest_jobs::claim(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO)
            .expect("claim")
            .expect("job");
        assert!(signal_cancel(&claimed), "a claimed job is cancellable");
        assert_eq!(
            ingest_jobs::heartbeat(&queue, &claim).expect("beat"),
            ingest_jobs::JobLiveness::CancelRequested,
            "the worker learns about the cancel at its next beat"
        );
        assert_eq!(
            repository::get_ingest_job(&project_pool, &claimed)
                .expect("read")
                .expect("row")
                .status,
            "running",
            "a claimed job is closed by its worker, not by the cancel"
        );
        ingest_jobs::finish(&queue, &claim).expect("finish");
    }

    /// A panic OUTSIDE the pipeline - in `run_claimed` itself, where the
    /// project database, the terminal read and the stream close live - must not
    /// take the worker down with it. The job is recorded, the queue row goes,
    /// and the SAME worker completes the next job.
    #[tokio::test]
    async fn a_panic_in_a_finalizer_records_the_job_and_spares_the_worker() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());

        let worker = tokio::spawn(worker_loop());

        let exploding = format!("job-{}", uuid::Uuid::new_v4());
        PANIC_AFTER_PROJECT_OPEN.store(true, Ordering::SeqCst);
        start_job(queued_task(
            &state,
            &project_id,
            &dir,
            &sha,
            &exploding,
            "boom.rs",
        ));
        let row = await_terminal(&project_id, &exploding).await;
        assert_eq!(row.status, "failed");
        assert_eq!(
            row.error, PANIC_ERROR,
            "the panic is recorded, not swallowed"
        );
        assert!(
            !ingest_jobs::is_pending(&queue, &exploding).expect("pending"),
            "a panicked job must not stay claimed forever"
        );

        // The proof that the worker is alive: it claims and completes the next
        // job. Before the guard, one panic ended ingest for the process.
        let after = format!("job-{}", uuid::Uuid::new_v4());
        start_job(queued_task(
            &state,
            &project_id,
            &dir,
            &sha,
            &after,
            "after.rs",
        ));
        let next = await_terminal(&project_id, &after).await;
        worker.abort();
        assert_eq!(next.status, "success", "error: {}", next.error);
    }

    /// Leaves behind exactly what a worker killed mid-ingest leaves: a project
    /// job row still `running`, the source it was writing still `indexing`, and
    /// a queue row claimed by a process run that no longer exists.
    fn orphan_mid_ingest(queue: &DbPool, project_id: &str, dir: &Path, sha: &str, job_id: &str) {
        let pool = super::super::project_db::open(project_id).expect("project db");
        let file_id =
            repository::upsert_source_file(&pool, "src-1", "spec.rs", sha, 0, "text/x-rust")
                .expect("file row");
        repository::create_ingest_job(&pool, job_id, "src-1", 1, "tester").expect("job row");
        repository::set_source_status(&pool, "src-1", "indexing", "").expect("source indexing");
        let payload = serde_json::to_string(&JobPayload {
            org_id: "org-1".to_string(),
            project_id: project_id.to_string(),
            dir_path: dir.to_path_buf(),
            source_id: "src-1".to_string(),
            job_id: job_id.to_string(),
            files: vec![FileWork {
                file_id,
                path: "spec.rs".to_string(),
                sha256: sha.to_string(),
                mime: "text/x-rust".to_string(),
                payload: WorkPayload::Blob,
            }],
            mode: JobMode::Ingest,
        })
        .expect("payload");
        let conn = queue.write().expect("write");
        conn.execute(
            "INSERT INTO ingest_jobs (job_id, queue, payload_json, status, owner_instance, \
             enqueued_at_ms, claimed_at_ms) \
             VALUES (?1, ?2, ?3, 'running', 'gone-instance', 1, 1)",
            rusqlite::params![job_id, ingest_jobs::QUEUE_PROJECT_STUDIO, payload],
        )
        .expect("orphan row");
    }

    /// Asserts the ONE outcome an orphan may end in: the job failed with the
    /// restart reason and the source it was indexing failed with it too.
    fn assert_closed_by_restart(pool: &DbPool, job_id: &str) {
        let row = repository::get_ingest_job(pool, job_id)
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "failed", "error: {}", row.error);
        assert_eq!(row.error, "interrupted by restart");
        assert!(row.finished_at.is_some());
        let source = repository::get_source(pool, "src-1")
            .expect("read")
            .expect("source");
        assert_eq!(
            source.status, "error",
            "a source left at `indexing` is a document forever mid-ingest"
        );
        assert_eq!(source.error, "interrupted by restart");
    }

    /// The crash shape the reconciliation exists for, with the project pool
    /// CLOSED - so `project_db::open` inside the sweep is a fresh one and fires
    /// its recovery hook. That hook used to close the job first, after which the
    /// sweep's own guarded write found nothing left to guard and skipped the
    /// source: the job ended `failed` and the document stayed `indexing` for the
    /// life of the installation.
    #[test]
    fn a_restart_never_leaves_a_source_stuck_indexing() {
        let (_guard, queue) = exclusive_queue();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        orphan_mid_ingest(&queue, &project_id, &dir, &sha, &job_id);

        // The process that owned the job is gone, and so is its project pool.
        super::super::project_db::close(&project_id);
        reconcile_orphans();

        // Read the project file through a plain pool, NOT `project_db::open`:
        // that call would fire the fresh-open recovery hook a second time and
        // do the sweep's work for it, hiding a sweep that skipped the project.
        let (pool, _) = super::super::project_db::open_pool_at(&dir).expect("project db");
        assert_closed_by_restart(&pool, &job_id);
        assert!(
            !ingest_jobs::is_pending(&queue, &job_id).expect("pending"),
            "the orphaned queue row is cleared"
        );
    }

    /// The same orphan on a project pool this process ALREADY holds open - the
    /// case the fresh-open hook does not cover, because there is no fresh open.
    /// The sweep must recover it through its own explicit call, or the queue row
    /// disappears while the project database still claims the job is running.
    #[test]
    fn reconciliation_recovers_an_orphan_on_an_already_open_project() {
        let (_guard, queue) = exclusive_queue();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        orphan_mid_ingest(&queue, &project_id, &dir, &sha, &job_id);

        let pool = super::super::project_db::open(&project_id).expect("project db");
        reconcile_orphans();

        assert_closed_by_restart(&pool, &job_id);
        assert!(
            !ingest_jobs::is_pending(&queue, &job_id).expect("pending"),
            "the orphaned queue row is cleared"
        );
    }

    /// The crash window: the worker wrote the terminal project row and died
    /// before deleting its queue row. The next startup sees a `running` row of
    /// a dead instance - and must NOT rewrite a recorded success as
    /// "interrupted by restart".
    #[test]
    fn reconciliation_never_rewrites_a_recorded_success() {
        let (_guard, queue) = exclusive_queue();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());
        let job_id = format!("job-{}", uuid::Uuid::new_v4());
        let project_pool = super::super::project_db::open(&project_id).expect("project db");
        let file_id = repository::upsert_source_file(
            &project_pool,
            "src-1",
            "done.rs",
            &sha,
            0,
            "text/x-rust",
        )
        .expect("file row");
        repository::create_ingest_job(&project_pool, &job_id, "src-1", 1, "tester")
            .expect("job row");

        // What the worker had already done before the crash.
        assert!(
            repository::finish_ingest_job(&project_pool, &job_id, "success", "").expect("finish"),
            "the first terminal write lands"
        );
        repository::set_source_status(&project_pool, "src-1", "ready", "").expect("source");

        // What the crash left behind: a claimed row of a process run that is
        // gone, holding the very payload the job succeeded with.
        let payload = serde_json::to_string(&JobPayload {
            org_id: "org-1".to_string(),
            project_id: project_id.clone(),
            dir_path: dir.clone(),
            source_id: "src-1".to_string(),
            job_id: job_id.clone(),
            files: vec![FileWork {
                file_id,
                path: "done.rs".to_string(),
                sha256: sha.clone(),
                mime: "text/x-rust".to_string(),
                payload: WorkPayload::Blob,
            }],
            mode: JobMode::Ingest,
        })
        .expect("payload");
        {
            let conn = queue.write().expect("write");
            conn.execute(
                "INSERT INTO ingest_jobs (job_id, queue, payload_json, status, owner_instance, \
                 enqueued_at_ms, claimed_at_ms) VALUES (?1, ?2, ?3, 'running', 'gone-instance', 1, 1)",
                rusqlite::params![job_id, ingest_jobs::QUEUE_PROJECT_STUDIO, payload],
            )
            .expect("orphan row");
        }

        reconcile_orphans();
        recover_orphaned_jobs(&project_pool);

        let row = repository::get_ingest_job(&project_pool, &job_id)
            .expect("read")
            .expect("row");
        assert_eq!(
            row.status, "success",
            "a recorded success survives recovery"
        );
        assert_eq!(row.error, "");
        assert_eq!(
            repository::get_source(&project_pool, "src-1")
                .expect("read")
                .expect("source")
                .status,
            "ready",
            "the source must not be relabelled either"
        );
        assert!(
            !ingest_jobs::is_pending(&queue, &job_id).expect("pending"),
            "the stale queue row is still cleared"
        );
    }

    /// A job that has to WAIT for a worker says so on its own stream. Before the
    /// queue, a job that could not start reported it through the document gate;
    /// with workers bounded, a job can now wait in the QUEUE instead and used to
    /// emit nothing at all. The line states what the queue can prove - the work
    /// ahead of it - and claims no progress.
    #[test]
    fn a_job_queued_behind_others_reports_the_wait() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, sha) = registered_project(tmp.path());

        // Enough outstanding work that no worker could be free.
        for i in 0..workers() {
            let busy = format!("job-{}", uuid::Uuid::new_v4());
            start_job(queued_task(
                &state,
                &project_id,
                &dir,
                &sha,
                &busy,
                &format!("busy{i}.rs"),
            ));
        }

        let waiting = format!("job-{}", uuid::Uuid::new_v4());
        let mut rx = log_bus::sender_for(&waiting).subscribe();
        start_job(queued_task(
            &state,
            &project_id,
            &dir,
            &sha,
            &waiting,
            "waiting.rs",
        ));

        let mut lines = Vec::new();
        while let Ok(BusMessage::Line(line)) = rx.try_recv() {
            lines.push(line);
        }
        assert!(
            lines.iter().any(|l| l.phase == "queue"
                && l.line == format!("queued behind {} ingest job(s)", workers())),
            "a job waiting for a worker must say so; got {} line(s)",
            lines.len()
        );
        assert!(
            lines.iter().all(|l| l.progress_pct == 0),
            "a queued job has made no progress to report"
        );

        while let Some(job) =
            ingest_jobs::claim(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO).expect("drain claim")
        {
            ingest_jobs::finish(&queue, &job).expect("drain finish");
        }
    }

    #[test]
    fn ref_id_matches_store_adapter_deterministics() {
        // Same doc + index → same id; different index/doc → different id;
        // never zero (reserved by zvec).
        let a = crate::services::vector::doc_vectors::ref_id_for("doc-1", 0);
        assert_eq!(
            a,
            crate::services::vector::doc_vectors::ref_id_for("doc-1", 0)
        );
        assert_ne!(
            a,
            crate::services::vector::doc_vectors::ref_id_for("doc-1", 1)
        );
        assert_ne!(
            a,
            crate::services::vector::doc_vectors::ref_id_for("doc-2", 0)
        );
        assert_ne!(crate::services::vector::doc_vectors::ref_id_for("", 0), 0);
    }

    #[test]
    fn chunk_code_headers_carry_path_and_line_ranges() {
        let content = (1..=200)
            .map(|i| format!("let x{i} = {i};"))
            .collect::<Vec<_>>()
            .join("\n");
        let chunks = chunk_code("src/lib.rs", &content);
        assert!(!chunks.is_empty());
        assert!(chunks[0].text.starts_with("// src/lib.rs:1-"));
        assert!(chunks[0].location.starts_with("l. 1–"));
        for c in &chunks {
            assert!(
                c.text.chars().count() <= CHUNK_SIZE_CHARS + 64,
                "header + body bounded"
            );
        }
    }

    fn sequence_chunk<'a>(
        dir: &'a Path,
        user: &'a str,
        id: &'a str,
        seq: u32,
        total_chunks: u32,
        bytes: &'a [u8],
    ) -> UploadChunk<'a> {
        UploadChunk {
            org_id: "org",
            user_id: user,
            project_id: "p1",
            dir_path: dir,
            upload_id: id,
            filename: "a.txt",
            mime: "text/plain",
            position: UploadPosition::Sequence { seq, total_chunks },
            bytes,
            allowed: &|| Ok(()),
        }
    }

    #[test]
    fn upload_orders_limits_identity_and_finalizes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        assert!(accept_upload_chunk(&sequence_chunk(dir, "u1", "up1", 1, 2, b"x")).is_err());
        let first =
            accept_upload_chunk(&sequence_chunk(dir, "u1", "up1", 0, 2, b"hello ")).expect("first");
        assert!(!first.complete);
        assert_eq!(first.next_seq, 1);
        assert_eq!(first.next_offset, 6);
        let replay = accept_upload_chunk(&sequence_chunk(dir, "u1", "up1", 0, 2, b"hello "))
            .expect("retry first");
        assert_eq!(replay.next_offset, 6);
        assert!(accept_upload_chunk(&sequence_chunk(dir, "u1", "up1", 0, 2, b"other")).is_err());
        let final_state =
            accept_upload_chunk(&sequence_chunk(dir, "u1", "up1", 1, 2, b"world")).expect("last");
        assert!(final_state.complete);
        assert_eq!(final_state.total_size, 11);
        assert_eq!(
            std::fs::read(dir.join("files").join(&final_state.sha256)).expect("blob"),
            b"hello world"
        );
        assert!(
            accept_upload_chunk(&sequence_chunk(dir, "u1", "up1", 1, 2, b"world"))
                .expect("retry final")
                .complete
        );
        let meta =
            finalized_meta("org", "u1", "p1", dir, &final_state.sha256).expect("durable metadata");
        assert_eq!(meta.filename, "a.txt");
        assert_eq!(meta.size_bytes, 11);
        assert!(finalized_meta("org", "u2", "p1", dir, &final_state.sha256).is_none());
        for (user, first) in [("ua", b"aaa"), ("ub", b"bbb")] {
            accept_upload_chunk(&sequence_chunk(dir, user, "shared", 0, 2, first))
                .expect("separate owner upload");
        }
        let a = accept_upload_chunk(&sequence_chunk(dir, "ua", "shared", 1, 2, b"111")).expect("a");
        let b = accept_upload_chunk(&sequence_chunk(dir, "ub", "shared", 1, 2, b"222")).expect("b");
        assert_ne!(a.sha256, b.sha256);
        assert_eq!(
            std::fs::read(dir.join("files").join(a.sha256)).expect("a bytes"),
            b"aaa111"
        );
        assert_eq!(
            std::fs::read(dir.join("files").join(b.sha256)).expect("b bytes"),
            b"bbb222"
        );
        assert!(accept_upload_chunk(&sequence_chunk(dir, "u1", "../evil", 0, 1, b"x")).is_err());
        let big = vec![0u8; MAX_UPLOAD_CHUNK_BYTES + 1];
        assert!(accept_upload_chunk(&sequence_chunk(dir, "u1", "big", 0, 1, &big)).is_err());
    }

    #[test]
    fn upload_over_64_mib_resumes_committed_disk_offsets_and_checks_hash() {
        use std::io::Read;
        let tmp = tempfile::tempdir().expect("tempdir");
        let bytes = vec![0x39u8; MAX_UPLOAD_CHUNK_BYTES];
        let total = 17 * bytes.len() as u64;
        let mut digest = Sha256::new();
        for _ in 0..17 {
            digest.update(&bytes);
        }
        let sha = hex::encode(digest.finalize());
        let send = |offset| {
            accept_upload_chunk(&UploadChunk {
                org_id: "org",
                user_id: "u1",
                project_id: "p1",
                dir_path: tmp.path(),
                upload_id: "large",
                filename: "recording.bin",
                mime: "application/octet-stream",
                position: UploadPosition::Offset {
                    offset,
                    total_size: total,
                    sha256: &sha,
                },
                bytes: &bytes,
                allowed: &|| Ok(()),
            })
        };
        for index in 0..5 {
            assert_eq!(
                send(index * bytes.len() as u64)
                    .expect("first session")
                    .next_offset,
                (index + 1) * bytes.len() as u64
            );
        }
        let key = upload_key("org", "u1", "p1", "large");
        let part = uploads_dir(tmp.path())
            .expect("staging")
            .join(format!("{key}.part"));
        let mut interrupted = std::fs::OpenOptions::new()
            .append(true)
            .open(&part)
            .expect("uncommitted write");
        interrupted
            .write_all(b"bytes written before metadata commit")
            .expect("write");
        interrupted.sync_all().expect("sync");
        drop(interrupted);
        let recovered = upload_status("org", "u1", "p1", tmp.path(), "large")
            .expect("new session disk recovery")
            .expect("state");
        assert_eq!(recovered.next_offset, 5 * bytes.len() as u64);
        assert_eq!(
            std::fs::metadata(&part).expect("part").len(),
            recovered.next_offset
        );
        assert!(
            upload_status("org", "other-user", "p1", tmp.path(), "large")
                .expect("scope")
                .is_none()
        );
        for index in 5..17 {
            send(index * bytes.len() as u64).expect("resumed session");
        }
        let completed = upload_status("org", "u1", "p1", tmp.path(), "large")
            .expect("load completed disk record")
            .expect("completed");
        assert!(completed.complete);
        assert!(completed.total_size > 64 * 1024 * 1024);
        assert_eq!(completed.sha256, sha);
        let blob = tmp.path().join("files").join(&sha);
        let mut file = super::super::media::open_regular(&blob).expect("original");
        let mut read_hash = Sha256::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let n = file.read(&mut buffer).expect("bounded read");
            if n == 0 {
                break;
            }
            read_hash.update(&buffer[..n]);
        }
        assert_eq!(hex::encode(read_hash.finalize()), sha);
        assert!(cancel_upload("org", "u1", "p1", tmp.path(), "large").expect("clear own staging"));
        assert_eq!(
            std::fs::metadata(blob)
                .expect("cancel preserves original")
                .len(),
            total
        );
    }

    #[test]
    fn upload_rejects_hash_changes_revocation_and_recovers_initial_crash() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let key = upload_key("org", "u1", "p1", "initial-crash");
        let orphan = uploads_dir(tmp.path())
            .expect("dir")
            .join(format!("{key}.part"));
        std::fs::File::create(&orphan)
            .expect("initial write before metadata")
            .sync_all()
            .expect("sync");
        assert!(
            accept_upload_chunk(&sequence_chunk(
                tmp.path(),
                "u1",
                "initial-crash",
                0,
                1,
                b"hello"
            ))
            .expect("restart first chunk")
            .complete
        );
        let wrong_sha = "a".repeat(64);
        assert!(accept_upload_chunk(&UploadChunk {
            org_id: "org",
            user_id: "u1",
            project_id: "p1",
            dir_path: tmp.path(),
            upload_id: "wrong-hash",
            filename: "wrong.bin",
            mime: "application/octet-stream",
            position: UploadPosition::Offset {
                offset: 0,
                total_size: 5,
                sha256: &wrong_sha
            },
            bytes: b"hello",
            allowed: &|| Ok(())
        })
        .is_err());
        assert!(!tmp.path().join("files").join(wrong_sha).exists());
        let mut denied = sequence_chunk(tmp.path(), "u1", "revoked", 0, 1, b"hello");
        denied.allowed = &|| Err(anyhow!("access expired"));
        assert!(accept_upload_chunk(&denied).is_err());
        assert!(upload_status("org", "u1", "p1", tmp.path(), "revoked")
            .expect("status")
            .is_none());
    }
    /// The TentaGraf decision is the project's and travels explicitly in both
    /// directions: the blocks read an absent key as ON, so a project that opted
    /// out must say so. The project's model never rides in
    /// the options: it reaches the blocks through the run's knowledge scope.
    #[test]
    fn project_ingest_options_state_the_graph_decision_in_both_directions() {
        let key = crate::flow_engine::node_adapters::tentagraf_openie::META_TENTAGRAF_ENABLED;
        let targets = crate::flow_engine::node_adapters::store::META_INDEX_TARGETS;
        let run = |tentagraf, graph_only| FileRun {
            tentagraf,
            graph_only,
        };
        let off = super::ingest_flow_options("file-1", "src-1", "docs/a.pdf", run(false, false));
        assert_eq!(
            off.get(key),
            Some(&serde_json::Value::Bool(false)),
            "Projects ingest must state the TentaGraf decision, not stay silent - an \
             absent key means ON in the blocks"
        );
        let on = super::ingest_flow_options("file-1", "src-1", "docs/a.pdf", run(true, false));
        assert_eq!(on.get(key), Some(&serde_json::Value::Bool(true)));
        assert!(
            !on.contains_key(targets),
            "a plain ingest builds every index, so it names none"
        );
        let build = super::ingest_flow_options("file-1", "src-1", "docs/a.pdf", run(true, true));
        assert_eq!(build.get(targets), Some(&serde_json::json!(["tentagraf"])));
        assert!(!on.contains_key("project_model"));
        assert!(!on.contains_key("project_id"));
        assert_eq!(off.get("doc_id").and_then(|v| v.as_str()), Some("file-1"));
        assert_eq!(off.get("source_id").and_then(|v| v.as_str()), Some("src-1"));
        assert_eq!(off.get("path").and_then(|v| v.as_str()), Some("docs/a.pdf"));
    }

    /// The default lives in exactly one place: it is the fallback of the READER,
    /// so a project that never touched the setting builds a graph on a computer
    /// and none on a phone, and a stored value always wins.
    #[test]
    fn graph_extraction_defaults_by_platform_and_a_stored_value_wins() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (pool, _) = super::super::project_db::open_pool_at(tmp.path()).expect("project db");

        assert_eq!(
            super::graph_extraction_enabled(&pool),
            !cfg!(any(target_os = "ios", target_os = "android")),
            "a project that never set the switch follows the platform default"
        );

        repository::set_setting(
            &pool,
            super::GRAPH_EXTRACTION_SETTING,
            super::graph_extraction_value(true),
        )
        .expect("store on");
        assert!(
            super::graph_extraction_enabled(&pool),
            "enabling must be reachable - this is the whole point of the setting"
        );

        repository::set_setting(
            &pool,
            super::GRAPH_EXTRACTION_SETTING,
            super::graph_extraction_value(false),
        )
        .expect("store off");
        assert!(
            !super::graph_extraction_enabled(&pool),
            "turning it back off must stick"
        );

        // A value no build ever writes is not a licence to spend model calls.
        repository::set_setting(&pool, super::GRAPH_EXTRACTION_SETTING, "yes").expect("store junk");
        assert!(
            !super::graph_extraction_enabled(&pool),
            "an unrecognised stored value must fall to the safe side"
        );
    }

    #[tokio::test]
    async fn worker_cancels_revoked_source_access_and_keeps_devops_git_ingest() {
        let (_guard, queue) = exclusive_queue();
        let state = crate::dispatch::state::AppState::for_test();
        let tmp = tempfile::tempdir().expect("tempdir");
        for scenario in [
            "archived",
            "disabled",
            "expired",
            "devops_document",
            "devops_git",
        ] {
            let (project_id, dir, sha) = registered_project(tmp.path());
            let job_id = format!("job-{}", uuid::Uuid::new_v4());
            let task = queued_task(&state, &project_id, &dir, &sha, &job_id, "spec.rs");
            if scenario.starts_with("devops") || scenario == "expired" {
                repository::add_members(
                    &project_id,
                    &[super::super::models::MemberInput {
                        user_id: "ingest-devops".into(),
                        functions: vec!["devops".into()],
                        project_admin: false,
                        expires_at: None,
                    }],
                    "tester",
                )
                .expect("DevOps member");
                task.project_pool
                    .write()
                    .expect("write")
                    .execute(
                        "UPDATE ingest_jobs SET started_by = 'ingest-devops' WHERE job_id = ?1",
                        [&job_id],
                    )
                    .expect("job actor");
                if scenario != "devops_document" {
                    task.project_pool
                        .write()
                        .expect("write")
                        .execute(
                            "UPDATE sources SET kind = 'git' WHERE source_id = 'src-1'",
                            [],
                        )
                        .expect("git source");
                }
            }
            match scenario {
                "archived" => {
                    repository::set_project_archived(
                        "org-1",
                        &project_id,
                        true,
                        tentaflow_protocol::project_studio::ProjectTreeScope::Node,
                        &[project_id.to_string()],
                    )
                    .expect("archive");
                }
                "disabled" => {
                    repository::update_project_modules("org-1", &project_id, "[]")
                        .expect("disable");
                }
                "expired" => {
                    super::super::db::pool().expect("registry").write().expect("write")
                    .execute("UPDATE project_members SET expires_at = '2000-01-01T00:00:00Z' WHERE project_id = ?1 AND user_id = 'ingest-devops'", [&project_id]).expect("expire");
                }
                _ => {}
            }
            start_job(task);
            let claimed = ingest_jobs::claim(&queue, ingest_jobs::QUEUE_PROJECT_STUDIO)
                .expect("claim")
                .expect("job");
            run_supervised(claimed).await;
            let pool = super::super::project_db::open(&project_id).expect("content");
            let row = repository::get_ingest_job(&pool, &job_id)
                .expect("job")
                .expect("row");
            if scenario == "devops_git" {
                assert_eq!(row.status, "success", "{}", row.error);
                assert_eq!(row.files_done, 1);
            } else {
                assert_eq!(
                    row.status, "cancelled",
                    "scenario {scenario}: {}",
                    row.error
                );
                assert_eq!(row.files_done, 0);
            }
            assert!(!ingest_jobs::is_pending(&queue, &job_id).expect("queue closed"));
        }
        std::mem::forget(tmp);
    }
    #[tokio::test]
    async fn cancellation_during_the_final_embedding_prevents_vector_persistence() {
        use crate::config::{ConnectionType, ServiceBackend};
        use crate::services::backend::client::BackendClient;
        use crate::services::handles_cache::BackendHandle;
        use crate::services::transport::Transport;
        use crate::services_repo::services::{DeployMethod, NewService, ServiceStatus};
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("embedding listener");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let endpoint = format!("http://{}", listener.local_addr().expect("address"));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "embedding request never arrived"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept: {error}"),
                }
            };
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("read timeout");
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            let header_end = loop {
                let count = socket.read(&mut buffer).expect("request headers");
                assert!(count > 0, "request closed before headers");
                request.extend_from_slice(&buffer[..count]);
                if let Some(offset) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                    break offset + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            assert!(headers.starts_with("POST /embeddings "));
            let content_len: usize = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().expect("length"))
                })
                .expect("content length");
            while request.len() < header_end + content_len {
                let count = socket.read(&mut buffer).expect("request body");
                assert!(count > 0, "request closed before body");
                request.extend_from_slice(&buffer[..count]);
            }
            let request: serde_json::Value =
                serde_json::from_slice(&request[header_end..header_end + content_len])
                    .expect("embedding body");
            assert_eq!(request["model"], EMBEDDINGS_ALIAS);
            started_tx
                .send(())
                .expect("signal in-flight final embedding");
            release_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("release embedding");
            let body = serde_json::json!({
                "object": "list", "model": EMBEDDINGS_ALIAS,
                "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3]}],
                "usage": {"prompt_tokens": 1, "total_tokens": 1},
            })
            .to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).expect("embedding response");
        });
        let state = crate::dispatch::state::AppState::for_test();
        let mut service = NewService::minimal(
            "ingest-test-embeddings",
            DeployMethod::External,
            Transport::HttpDirect,
        );
        service.category = "embeddings".into();
        service.status = ServiceStatus::Running;
        service.endpoint_url = Some(endpoint.clone());
        let service_id = {
            let conn = state.db.write().expect("core write");
            let service_id =
                crate::services_repo::services::insert(&conn, &service).expect("embedding service");
            crate::services_repo::models::insert(
                &conn,
                &crate::services_repo::models::NewModel {
                    service_id,
                    model_name: EMBEDDINGS_ALIAS.into(),
                    display_name: None,
                    capabilities: "[]".into(),
                    context_length: None,
                    quantization: None,
                    is_default: false,
                },
            )
            .expect("embedding model");
            service_id
        };
        let node_id = "ingest-embedding-node".to_string();
        let registry = state.mesh_services_registry.clone();
        registry.replace_local(
            node_id.clone(),
            crate::services::snapshot_builder::build_local_snapshot(&state.db, &node_id)
                .expect("snapshot"),
        );
        state
            .service_manager
            .set_mesh_services_registry(registry.clone());
        state
            .router
            .catalog_provider()
            .rebuild(&registry, &state.db)
            .expect("catalog");
        let client = BackendClient::new(
            ServiceBackend {
                connection: ConnectionType::OpenAIApi {
                    url: endpoint,
                    api_key: Some(String::new()),
                    api_key_env: None,
                    extra_headers: vec![],
                    custom_endpoint: None,
                    request_format: None,
                    tts_config: None,
                },
                max_concurrent: 1,
                timeout_ms: 10_000,
                weight: 1,
                model_name_override: None,
                health_check_path: None,
            },
            None,
        )
        .expect("embedding client");
        state
            .live_handles
            .insert(node_id, service_id, BackendHandle::Http(Arc::new(client)));
        let tmp = tempfile::tempdir().expect("tempdir");
        let (project_id, dir, _) = registered_project(tmp.path());
        let text = b"fn main() { println!(\"final embedding\"); }\n";
        let sha = hex::encode(Sha256::digest(text));
        std::fs::write(dir.join("files").join(&sha), text).expect("code blob");
        let job_id = format!("embedding-job-{}", uuid::Uuid::new_v4());
        let mut task = queued_task(&state, &project_id, &dir, &sha, &job_id, "main.rs");
        let work = task.files.remove(0);
        let cancel = Arc::new(AtomicBool::new(false));
        let processing_cancel = cancel.clone();
        let processing = tokio::spawn(async move {
            process_file(
                &task.core_db,
                &task.router,
                &task.project_pool,
                &task.job_id,
                &task.org_id,
                &task.project_id,
                &task.dir_path,
                &task.source_id,
                &work,
                FileRun {
                    tentagraf: false,
                    graph_only: false,
                },
                &processing_cancel,
            )
            .await
        });
        tokio::task::spawn_blocking(move || {
            started_rx.recv_timeout(std::time::Duration::from_secs(10))
        })
        .await
        .expect("signal task")
        .expect("real embedding is in flight");
        cancel.store(true, Ordering::Relaxed);
        release_tx.send(()).expect("complete final embedding");
        let outcome = processing.await.expect("process file");
        assert!(matches!(outcome, FileResult::Cancelled));
        assert!(
            !dir.join("vectors").exists(),
            "cancelled embedding must not create or mutate the index"
        );
        server.join().expect("embedding server");
        std::mem::forget(tmp);
    }
    #[tokio::test]
    async fn cancelled_or_revoked_ingest_never_dispatches_a_flow() {
        for boundary in ["cancelled", "module"] {
            let state = crate::dispatch::state::AppState::for_test();
            let root = tempfile::tempdir().expect("tempdir");
            let (project_id, dir, sha) = registered_project(root.path());
            let job_id = format!("cleanup-boundary-{}", uuid::Uuid::new_v4());
            let mut task = queued_task(&state, &project_id, &dir, &sha, &job_id, "spec.md");
            let work = task.files.remove(0);
            let cancel = Arc::new(AtomicBool::new(boundary == "cancelled"));
            if boundary == "module" {
                repository::update_project_modules("org-1", &project_id, "[]")
                    .expect("knowledge disabled during cleanup boundary");
            }
            let before: i64 = state
                .db
                .read()
                .expect("read")
                .query_row("SELECT COUNT(*) FROM flow_executions", [], |row| row.get(0))
                .expect("execution count");
            let result = ingest_file_via_flow(
                &task.core_db,
                &task.router,
                &task.project_pool,
                &task.job_id,
                &task.org_id,
                &task.project_id,
                &task.source_id,
                &work,
                b"The cancelled project specification must never be dispatched.".to_vec(),
                FileRun {
                    tentagraf: false,
                    graph_only: false,
                },
                &cancel,
            )
            .await;
            assert!(matches!(result, FileResult::Cancelled));
            assert!(cancel.load(Ordering::Relaxed));
            let after: i64 = state
                .db
                .read()
                .expect("read")
                .query_row("SELECT COUNT(*) FROM flow_executions", [], |row| row.get(0))
                .expect("execution count");
            assert_eq!(
                after, before,
                "a cancelled or revoked file must not launch a fresh uncancelled flow"
            );
            std::mem::forget(root);
        }
    }
}

#[cfg(test)]
mod tree_collect_tests {
    use super::*;

    #[test]
    fn tree_keeps_prose_and_data_files_but_not_binaries() {
        let root = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("docs/policy.md", b"# Policy".as_slice()),
            ("docs/notes.txt", b"plain notes"),
            ("data/servers.csv", b"a,b\n1,2\n"),
            ("src/main.py", b"print(1)"),
            ("bin_like.dat", &[0u8, 159, 146, 150, 0, 1, 2]),
        ] {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let files = collect_tree_files(root.path(), dir.path()).unwrap();
        let paths: Vec<_> = files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "data/servers.csv",
                "docs/notes.txt",
                "docs/policy.md",
                "src/main.py"
            ]
        );
    }
}

#[cfg(test)]
mod backend_retry_tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    /// Short enough that a test waits milliseconds, not minutes.
    const QUICK: BackendRetry = BackendRetry {
        initial_delay: Duration::from_millis(10),
        max_delay: Duration::from_millis(40),
        budget: Duration::from_millis(200),
    };

    const DOWN: &str = "ingest flow failed: dispatch failed for http target (1 attempts): \
         internal error: backend.unavailable: circuit breaker open (http://10.0.0.9:8011/v1)";

    #[test]
    fn a_job_with_a_failed_file_does_not_report_success() {
        let outcome = job_outcome(false, 18, 0, 19);
        assert_eq!(outcome.job_status, "failed");
        assert_eq!(outcome.source_status, "error");
        assert_eq!(outcome.job_error, "18 of 19 file(s) failed");
        // One failure among many ready files still fails the job.
        assert_eq!(job_outcome(false, 1, 0, 19).job_status, "failed");
        assert_eq!(job_outcome(false, 0, 0, 19).job_status, "success");
        assert_eq!(job_outcome(false, 0, 0, 19).source_status, "ready");
        assert_eq!(job_outcome(true, 3, 0, 19).job_status, "cancelled");
        // Searchable files whose TentaGraf failed still fail the job, and say so.
        let graph = job_outcome(false, 0, 2, 19);
        assert_eq!(graph.job_status, "failed");
        assert_eq!(graph.job_error, "TentaGraf failed for 2 of 19 file(s)");
        assert_eq!(
            job_outcome(false, 1, 2, 19).job_error,
            "1 of 19 file(s) failed; TentaGraf failed for 2 of 19 file(s)"
        );
    }

    #[test]
    fn only_an_unavailable_backend_is_waited_for() {
        assert!(matches!(
            model_call_failure(DOWN.to_string()),
            FileResult::BackendUnavailable(_)
        ));
        assert!(matches!(
            model_call_failure("backend.busy: retry after 3000 ms".to_string()),
            FileResult::BackendUnavailable(_)
        ));
        // Free wording that merely mentions unavailability is not the code.
        assert!(matches!(
            model_call_failure("ingest flow failed: document unavailable in archive".to_string()),
            FileResult::Error(_)
        ));
    }

    #[tokio::test]
    async fn a_backend_outage_is_waited_out_and_the_file_succeeds_when_it_returns() {
        let attempts = Cell::new(0u32);
        let waits = Cell::new(0u32);
        let mut outage = BackendOutage::default();
        let result = ingest_with_backend_retry(
            &QUICK,
            &mut outage,
            || false,
            |_, _| waits.set(waits.get() + 1),
            || {
                attempts.set(attempts.get() + 1);
                let n = attempts.get();
                async move {
                    if n < 3 {
                        FileResult::BackendUnavailable(DOWN.to_string())
                    } else {
                        stored_file(7, false, None)
                    }
                }
            },
        )
        .await;
        assert!(matches!(result, FileResult::Ready(Stored { chunks: 7, .. })));
        assert_eq!(attempts.get(), 3);
        assert_eq!(waits.get(), 2);
        // The backend answered, so the next outage starts with a full budget.
        assert_eq!(outage.next_delay(&QUICK), Some(QUICK.initial_delay));
    }

    #[tokio::test]
    async fn a_document_failure_is_not_retried() {
        let attempts = Cell::new(0u32);
        let mut outage = BackendOutage::default();
        let result = ingest_with_backend_retry(
            &QUICK,
            &mut outage,
            || false,
            |_, _| panic!("a document failure must not wait"),
            || {
                attempts.set(attempts.get() + 1);
                async { FileResult::Error("blob read: no such file".to_string()) }
            },
        )
        .await;
        assert!(matches!(result, FileResult::Error(ref m) if m == "blob read: no such file"));
        assert_eq!(attempts.get(), 1);
    }

    #[tokio::test]
    async fn an_outage_longer_than_the_budget_fails_the_file() {
        let attempts = Cell::new(0u32);
        let mut outage = BackendOutage::default();
        let started = std::time::Instant::now();
        let result = ingest_with_backend_retry(
            &QUICK,
            &mut outage,
            || false,
            |_, _| {},
            || {
                attempts.set(attempts.get() + 1);
                async { FileResult::BackendUnavailable(DOWN.to_string()) }
            },
        )
        .await;
        let FileResult::Error(message) = result else {
            panic!("an exhausted outage fails the file");
        };
        assert!(message.contains("backend.unavailable"), "{message}");
        assert!(started.elapsed() >= QUICK.budget);
        // 10 + 20 + 40 + 40 + 40 + 40 + 10 ms: doubling, capped, cut to the budget.
        assert_eq!(attempts.get(), 8);
        assert_eq!(outage.next_delay(&QUICK), None);
        // The next file of the same job does not get a fresh half hour.
        let again = ingest_with_backend_retry(
            &QUICK,
            &mut outage,
            || false,
            |_, _| panic!("the spent budget allows no further wait"),
            || async { FileResult::BackendUnavailable(DOWN.to_string()) },
        )
        .await;
        assert!(matches!(again, FileResult::Error(_)));
    }

    #[tokio::test]
    async fn a_cancel_during_the_wait_ends_the_file_as_cancelled() {
        let slow = BackendRetry {
            initial_delay: Duration::from_secs(60),
            max_delay: Duration::from_secs(60),
            budget: Duration::from_secs(600),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            flag.store(true, Ordering::Relaxed);
        });
        let attempts = Cell::new(0u32);
        let mut outage = BackendOutage::default();
        let started = std::time::Instant::now();
        let result = ingest_with_backend_retry(
            &slow,
            &mut outage,
            || cancel.load(Ordering::Relaxed),
            |_, _| {},
            || {
                attempts.set(attempts.get() + 1);
                async { FileResult::BackendUnavailable(DOWN.to_string()) }
            },
        )
        .await;
        assert!(matches!(result, FileResult::Cancelled));
        assert_eq!(attempts.get(), 1, "a cancelled wait does not try again");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the cancel ended a 60 s pause early"
        );
    }
}
