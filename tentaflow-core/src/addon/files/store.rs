// =============================================================================
// File: addon/files/store.rs - bytes and metadata of the addon file store
// Purpose: everything under `<addon_data_dir>/files/` of one instance:
//            blobs/aa/bb/<sha>.bin   verified bytes (local, replicated, cache)
//            staging/<ref>.partial   an upload in progress (in memory: offset,
//                                    running SHA-256, owner)
//            staging/<ref>.bin       a finished upload waiting for a commit
//            incoming/<sha>/<n>.part replicated chunks before their manifest
//            fetch/<sha>.tmp         a mesh fetch in progress (`fetch.rs`)
//            files.db                local_blobs + staged (never replicated)
//          and the metadata rows Core writes into the store tables of the
//          addon database (commit, tombstone). Deduplication is per
//          instance only: a digest never tells whether another instance or
//          organization holds the same bytes.
// Example: let out = store::commit(&request)?;
// =============================================================================

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rusqlite::OptionalExtension;
use serde_json::Value as JsonValue;
use sha2::{Digest, Sha256};
use tentaflow_sdk_spec::protocol::ids::Hash32;
use tentaflow_sdk_spec::{FileDeleteTarget, FileMode};

use super::{file_id, valid_sha, FileError, FileStoreDecl};
use crate::addon::fs_sandbox::addon_data_dir;
use crate::addon::storage_sql_exec::CollabStatement;

/// Largest chunk of one upload call (`file_put_v1`, a browser chunk).
pub const MAX_PUT_CHUNK_BYTES: usize = 8 * 1024 * 1024;
/// Largest piece `file_read_v1` returns in one call.
pub const MAX_READ_BYTES: u32 = 4 * 1024 * 1024;
const MAX_TOTAL_CHUNKS: u32 = 100_000;
const MAX_UPLOAD_ID_LEN: usize = 128;
const MAX_MIME_LEN: usize = 255;
const MAX_SCOPE_ID_LEN: usize = 256;
const MAX_NAME_LEN: usize = 1024;
/// Unfinished uploads one instance may hold at once.
pub(crate) const MAX_PENDING_PER_INSTANCE: usize = 8;
/// Bytes of unfinished uploads the whole process holds on disk.
const MAX_PENDING_BYTES_TOTAL: u64 = 4 * 1024 * 1024 * 1024;
/// An idle upload and an uncommitted staged file live this long.
pub const STAGING_TTL_MS: i64 = 60 * 60 * 1000;
/// Commits one user may make per minute in one instance.
pub(super) const COMMITS_PER_MINUTE: usize = 64;

/// Where the bytes of a stored file come from (`local_blobs.origin`). A
/// lower number is held more firmly: only `Cache` is ever evicted, and bytes
/// recorded twice keep the lower origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobOrigin {
    Local = 0,
    Replicated = 1,
    /// Fetched over the mesh for a reader of an on-demand file.
    Cache = 2,
}

/// Who uploads: the browser binds the staged file to its user, bytes the
/// addon produced itself are bound to the instance only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stager {
    Browser { user_id: String, connection_id: u64 },
    Addon,
}

impl Stager {
    fn user_id(&self) -> Option<&str> {
        match self {
            Self::Browser { user_id, .. } => Some(user_id),
            Self::Addon => None,
        }
    }

    fn key(&self) -> String {
        match self {
            Self::Browser {
                user_id,
                connection_id,
            } => format!("b:{user_id}:{connection_id}"),
            Self::Addon => "a".to_string(),
        }
    }
}

/// Result of one upload chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageOutcome {
    Buffered,
    Staged {
        staged_ref: String,
        size: u64,
        sha256: String,
    },
}

/// One metadata row of a store table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub id: String,
    pub scope_id: String,
    pub sha256: String,
    pub size: u64,
    pub mime: String,
    pub name: String,
    pub mode: FileMode,
    pub origin_node_id: String,
    /// When the file was committed (Unix ms, the committing node's clock).
    pub created_at: i64,
    pub deleted: bool,
}

/// `file_commit_v1` after the host function checked its caller.
pub struct CommitRequest<'a> {
    pub org_id: &'a str,
    pub addon_id: &'a str,
    pub decl: &'a FileStoreDecl,
    pub staged_ref: &'a str,
    pub scope_id: &'a str,
    pub name: &'a str,
    pub mode: Option<FileMode>,
    /// The user of the call; `None` for a call without one.
    pub user_id: Option<&'a str>,
    /// Sum of live files of the instance it may reach, `None` = no limit.
    pub quota_bytes: Option<u64>,
    pub phone: bool,
    /// A caller that may lose its right to write while the commit runs.
    pub guard: Option<&'a CommitGuard<'a>>,
}

/// Anything whose lifetime is a lease (a held lock guard).
pub trait Lease {}
impl<T> Lease for T {}

/// A lease that keeps the writer able to write while it lives.
pub type WriterLease<'a> = Box<dyn Lease + 'a>;

/// What a collab handle adds to a commit: the handle held open across the
/// metadata write, and a draft's parent row written with the file row.
pub struct CommitGuard<'a> {
    pub(crate) authorization: Option<crate::collab::store::WriteGuard<'a>>,
    pub key: &'a crate::collab::RoomKey,
    pub decl: &'a crate::collab::CollabStoreDecl,
    /// `None` once the writer lost its right to write. The lease is held
    /// from before the metadata write until the row is read back, so the
    /// handle cannot close in between: a commit is written whole while the
    /// handle is open, or not at all - nothing is ever taken back.
    pub hold: &'a dyn Fn() -> Option<WriterLease<'a>>,
    /// The parent row (query, params, parent table) inserted in the same
    /// transaction as the file's metadata.
    pub create_row: Option<(&'a str, &'a [JsonValue], &'a str)>,
    /// Set once the transaction carrying `create_row` committed.
    pub parent_written: std::cell::Cell<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub file_id: String,
    pub sha256: Hash32,
    pub size: u64,
    pub mode: FileMode,
}

// -----------------------------------------------------------------------------
// Paths and the node-local index
// -----------------------------------------------------------------------------

/// `<addon_data_dir>/files`, created on first use.
pub fn files_dir(org_id: &str, addon_id: &str) -> Result<PathBuf, FileError> {
    crate::addon::fs_sandbox::validate_addon_id(org_id).map_err(|_| FileError::Invalid)?;
    let dir = addon_data_dir(org_id, addon_id)
        .map_err(|_| FileError::Invalid)?
        .join("files");
    std::fs::create_dir_all(&dir).map_err(|_| FileError::Io)?;
    Ok(dir)
}

pub fn blob_path(dir: &Path, sha: &str) -> PathBuf {
    dir.join("blobs")
        .join(&sha[0..2])
        .join(&sha[2..4])
        .join(format!("{sha}.bin"))
}

pub fn incoming_dir(dir: &Path, sha: &str) -> PathBuf {
    dir.join("incoming").join(sha)
}

/// Where a mesh fetch of `sha` writes before the digest is proved.
pub fn fetch_path(dir: &Path, sha: &str) -> PathBuf {
    dir.join("fetch").join(format!("{sha}.tmp"))
}

fn staging_dir(dir: &Path) -> PathBuf {
    dir.join("staging")
}

/// `files.db` of the instance: what this node holds and what waits for a
/// commit. Never replicated.
pub fn open_index(dir: &Path) -> Result<rusqlite::Connection, FileError> {
    let conn = rusqlite::Connection::open(dir.join("files.db")).map_err(|_| FileError::Io)?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|_| FileError::Io)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS local_blobs (
             sha TEXT PRIMARY KEY,
             size INTEGER NOT NULL,
             origin INTEGER NOT NULL,
             last_access_ms INTEGER NOT NULL,
             created_ms INTEGER NOT NULL,
             unreferenced_since_ms INTEGER
         );
         CREATE TABLE IF NOT EXISTS staged (
             staged_ref TEXT PRIMARY KEY,
             user_id TEXT,
             connection_id INTEGER,
             store TEXT NOT NULL,
             sha TEXT NOT NULL,
             size INTEGER NOT NULL,
             mime TEXT NOT NULL,
             expires_ms INTEGER NOT NULL
         );",
    )
    .map_err(|_| FileError::Io)?;
    Ok(conn)
}

/// Records bytes this node now holds under `blobs/`.
pub fn record_blob(
    index: &rusqlite::Connection,
    sha: &str,
    size: u64,
    origin: BlobOrigin,
) -> Result<(), FileError> {
    let now = now_ms();
    index
        .execute(
            "INSERT INTO local_blobs (sha, size, origin, last_access_ms, created_ms) \
             VALUES (?1, ?2, ?3, ?4, ?4) \
             ON CONFLICT(sha) DO UPDATE SET unreferenced_since_ms = NULL, \
             origin = MIN(origin, excluded.origin)",
            rusqlite::params![sha, size as i64, origin as i64, now],
        )
        .map_err(|_| FileError::Io)?;
    Ok(())
}

/// Stamps a read of cached bytes, so eviction drops the least recently read
/// first. At most once a minute per blob: a large file is read in many
/// pieces.
pub fn touch(dir: &Path, sha: &str) {
    let now = now_ms();
    if let Ok(index) = open_index(dir) {
        let _ = index.execute(
            "UPDATE local_blobs SET last_access_ms = ?1 \
             WHERE sha = ?2 AND origin = ?3 AND last_access_ms < ?1 - 60000",
            rusqlite::params![now, sha, BlobOrigin::Cache as i64],
        );
    }
}

/// Serializes the moves of one instance's bytes (stage, commit, replicated
/// manifest, sweep), so a sweep never removes a blob a commit is taking.
pub fn instance_lock(org_id: &str, addon_id: &str) -> Arc<Mutex<()>> {
    type Locks = HashMap<(String, String), Arc<Mutex<()>>>;
    static LOCKS: OnceLock<Mutex<Locks>> = OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .entry((org_id.to_string(), addon_id.to_string()))
        .or_default()
        .clone()
}

pub fn now_ms() -> i64 {
    crate::sync::runtime::now_ms()
}

// -----------------------------------------------------------------------------
// Upload
// -----------------------------------------------------------------------------

struct Pending {
    path: PathBuf,
    store: String,
    mime: String,
    user_id: Option<String>,
    connection_id: Option<u64>,
    next_seq: u32,
    total: u32,
    size: u64,
    hasher: Sha256,
    touched: Instant,
}

type PendingKey = (String, String, String, String);

fn pending() -> &'static Mutex<HashMap<PendingKey, Pending>> {
    static PENDING: OnceLock<Mutex<HashMap<PendingKey, Pending>>> = OnceLock::new();
    PENDING.get_or_init(Default::default)
}

fn random_ref() -> String {
    format!("st-{}", uuid::Uuid::new_v4().simple())
}

fn valid_staged_ref(staged_ref: &str) -> bool {
    staged_ref.len() == 35
        && staged_ref.starts_with("st-")
        && staged_ref[3..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Takes one chunk of an upload into `staging/`. Chunks `0..total` come in
/// order; the last one hashes nothing again (the digest runs along) and
/// leaves a staged file valid for [`STAGING_TTL_MS`].
#[allow(clippy::too_many_arguments)]
pub fn stage_chunk(
    org_id: &str,
    addon_id: &str,
    decl: &FileStoreDecl,
    stager: &Stager,
    upload_id: &str,
    seq: u32,
    total: u32,
    mime: &str,
    chunk: &[u8],
    phone: bool,
) -> Result<StageOutcome, FileError> {
    if upload_id.is_empty()
        || upload_id.len() > MAX_UPLOAD_ID_LEN
        || total == 0
        || total > MAX_TOTAL_CHUNKS
        || seq >= total
        || mime.len() > MAX_MIME_LEN
    {
        return Err(FileError::Invalid);
    }
    if chunk.len() > MAX_PUT_CHUNK_BYTES {
        return Err(FileError::TooLarge);
    }
    if !decl.mime_allowed(mime) {
        return Err(FileError::MimeRefused);
    }
    let dir = files_dir(org_id, addon_id)?;
    let staging = staging_dir(&dir);
    std::fs::create_dir_all(&staging).map_err(|_| FileError::Io)?;
    let key: PendingKey = (
        org_id.to_string(),
        addon_id.to_string(),
        stager.key(),
        upload_id.to_string(),
    );
    let limit = decl.max_bytes(phone);
    let mut map = pending().lock();
    expire_pending(&mut map);
    if seq == 0 {
        if let Some(old) = map.remove(&key) {
            let _ = std::fs::remove_file(&old.path);
        }
        let held = map
            .keys()
            .filter(|(o, a, _, _)| o == org_id && a == addon_id)
            .count();
        if held >= MAX_PENDING_PER_INSTANCE {
            return Err(FileError::QuotaExceeded);
        }
        map.insert(
            key.clone(),
            Pending {
                path: staging.join(format!("{}.partial", random_ref())),
                store: decl.name.clone(),
                mime: mime.to_string(),
                user_id: stager.user_id().map(str::to_string),
                connection_id: match stager {
                    Stager::Browser { connection_id, .. } => Some(*connection_id),
                    Stager::Addon => None,
                },
                next_seq: 0,
                total,
                size: 0,
                hasher: Sha256::new(),
                touched: Instant::now(),
            },
        );
    }
    let total_bytes: u64 = map.values().map(|p| p.size).sum();
    let Some(entry) = map.get_mut(&key) else {
        return Err(FileError::Invalid);
    };
    if entry.next_seq != seq || entry.total != total || entry.store != decl.name {
        if let Some(old) = map.remove(&key) {
            let _ = std::fs::remove_file(&old.path);
        }
        return Err(FileError::Invalid);
    }
    let size = entry.size + chunk.len() as u64;
    let refusal = if size > limit {
        Some(if phone && size <= decl.max_file_bytes {
            FileError::TooLargeOnPhone
        } else {
            FileError::TooLarge
        })
    } else if total_bytes + chunk.len() as u64 > MAX_PENDING_BYTES_TOTAL {
        Some(FileError::QuotaExceeded)
    } else {
        None
    };
    let appended = refusal.is_none()
        && std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&entry.path)
            .and_then(|mut f| f.write_all(chunk))
            .is_ok();
    if !appended {
        if let Some(old) = map.remove(&key) {
            let _ = std::fs::remove_file(&old.path);
        }
        return Err(refusal.unwrap_or(FileError::Io));
    }
    entry.hasher.update(chunk);
    entry.size = size;
    entry.next_seq += 1;
    entry.touched = Instant::now();
    if entry.next_seq < entry.total {
        return Ok(StageOutcome::Buffered);
    }
    let done = map.remove(&key).expect("present above");
    drop(map);
    finish_stage(&dir, done)
}

/// Drops an unfinished upload of `stager`: a cancelled upload frees its slot
/// (one of [`MAX_PENDING_PER_INSTANCE`]) now instead of after the TTL. The
/// key carries the stager, so nobody else's upload is reachable. Returns
/// whether one was held.
pub fn abort_upload(org_id: &str, addon_id: &str, stager: &Stager, upload_id: &str) -> bool {
    let key: PendingKey = (
        org_id.to_string(),
        addon_id.to_string(),
        stager.key(),
        upload_id.to_string(),
    );
    let removed = pending().lock().remove(&key);
    if let Some(old) = &removed {
        let _ = std::fs::remove_file(&old.path);
    }
    removed.is_some()
}

/// Drops every unfinished upload of a closed browser connection: nobody can
/// send its remaining chunks any more.
pub fn release_connection(connection_id: u64) {
    super::archive::release_connection(connection_id);
    let mut map = pending().lock();
    map.retain(|_, p| {
        let keep = p.connection_id != Some(connection_id);
        if !keep {
            let _ = std::fs::remove_file(&p.path);
        }
        keep
    });
}

/// Consume the private upload only on the connection that supplied it.
/// The opened file survives unlinking until the transfer is closed.
pub(super) fn take_upload(
    org_id: &str,
    addon_id: &str,
    store: &str,
    staged_ref: &str,
    user_id: &str,
    connection_id: u64,
) -> Result<std::fs::File, FileError> {
    if !valid_staged_ref(staged_ref) {
        return Err(FileError::NotFound);
    }
    let dir = files_dir(org_id, addon_id)?;
    let lock = instance_lock(org_id, addon_id);
    let _guard = lock.lock();
    let index = open_index(&dir)?;
    let owned = index
        .execute(
            "DELETE FROM staged WHERE staged_ref=?1 AND store=?2 AND user_id=?3 \
          AND connection_id=?4 AND expires_ms>?5",
            rusqlite::params![staged_ref, store, user_id, connection_id as i64, now_ms()],
        )
        .map_err(|_| FileError::Io)?;
    if owned != 1 {
        return Err(FileError::NotFound);
    }
    let path = staging_dir(&dir).join(format!("{staged_ref}.bin"));
    let file = std::fs::File::open(&path).map_err(|_| FileError::Io)?;
    std::fs::remove_file(&path).map_err(|_| FileError::Io)?;
    Ok(file)
}

fn finish_stage(dir: &Path, done: Pending) -> Result<StageOutcome, FileError> {
    let sha = hex::encode(done.hasher.finalize());
    let staged_ref = random_ref();
    let staged_path = staging_dir(dir).join(format!("{staged_ref}.bin"));
    if std::fs::rename(&done.path, &staged_path).is_err() {
        let _ = std::fs::remove_file(&done.path);
        return Err(FileError::Io);
    }
    let index = open_index(dir)?;
    let recorded = index.execute(
        "INSERT INTO staged (staged_ref, user_id, connection_id, store, sha, size, mime, expires_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            staged_ref,
            done.user_id,
            done.connection_id.map(|c| c as i64),
            done.store,
            sha,
            done.size as i64,
            done.mime,
            now_ms() + STAGING_TTL_MS,
        ],
    );
    if recorded.is_err() {
        let _ = std::fs::remove_file(&staged_path);
        return Err(FileError::Io);
    }
    Ok(StageOutcome::Staged {
        staged_ref,
        size: done.size,
        sha256: sha,
    })
}

fn expire_pending(map: &mut HashMap<PendingKey, Pending>) {
    let ttl = Duration::from_millis(STAGING_TTL_MS as u64);
    map.retain(|_, p| {
        let keep = p.touched.elapsed() < ttl;
        if !keep {
            let _ = std::fs::remove_file(&p.path);
        }
        keep
    });
}

/// Removes staged files past their TTL and partial uploads nobody tracks
/// any more (a restart forgets the in-memory state).
pub fn sweep_staging(dir: &Path, now: i64) -> Result<usize, FileError> {
    let index = open_index(dir)?;
    let expired: Vec<String> = {
        let mut stmt = index
            .prepare("SELECT staged_ref FROM staged WHERE expires_ms <= ?1")
            .map_err(|_| FileError::Io)?;
        let rows = stmt
            .query_map([now], |row| row.get::<_, String>(0))
            .map_err(|_| FileError::Io)?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(|_| FileError::Io)?
    };
    for staged_ref in &expired {
        let _ = std::fs::remove_file(staging_dir(dir).join(format!("{staged_ref}.bin")));
        index
            .execute("DELETE FROM staged WHERE staged_ref = ?1", [staged_ref])
            .map_err(|_| FileError::Io)?;
    }
    let tracked: Vec<PathBuf> = pending().lock().values().map(|p| p.path.clone()).collect();
    let mut removed = expired.len();
    if let Ok(entries) = std::fs::read_dir(staging_dir(dir)) {
        for entry in entries.flatten() {
            let path = entry.path();
            let stale = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_millis() as i64 >= STAGING_TTL_MS);
            let orphan_partial =
                path.extension().is_some_and(|e| e == "partial") && !tracked.contains(&path);
            let orphan_staged = path.extension().is_some_and(|e| e == "bin")
                && path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|stem| {
                        index
                            .query_row("SELECT 1 FROM staged WHERE staged_ref = ?1", [stem], |_| {
                                Ok(())
                            })
                            .optional()
                            .ok()
                            .flatten()
                            .is_none()
                    });
            if stale && (orphan_partial || orphan_staged) && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

// -----------------------------------------------------------------------------
// Commit
// -----------------------------------------------------------------------------

/// Budget before a commit. An import can defer a document until it has room
/// for all its files, but each commit still atomically charges this window.
pub(super) fn commit_budget(org_id: &str, addon_id: &str, user: &str, charge: bool) -> usize {
    type Windows = HashMap<(String, String, String), VecDeque<Instant>>;
    static WINDOWS: OnceLock<Mutex<Windows>> = OnceLock::new();
    let mut map = WINDOWS.get_or_init(Default::default).lock();
    let window = map
        .entry((org_id.to_string(), addon_id.to_string(), user.to_string()))
        .or_default();
    while window
        .front()
        .is_some_and(|t| t.elapsed() >= Duration::from_secs(60))
    {
        window.pop_front();
    }
    let remaining = COMMITS_PER_MINUTE.saturating_sub(window.len());
    if charge && remaining != 0 {
        window.push_back(Instant::now());
    }
    remaining
}

fn quote(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// Turns a staged upload into a file of a scope: bytes into `blobs/`, the
/// metadata row (captured, replicated, actor = the user of the call), then,
/// for a replicated file, its chunks into the Sync Ledger. Committing the
/// same content into the same scope again answers the file it already is
/// (a tombstoned one comes back).
pub fn commit(request: &CommitRequest<'_>) -> Result<Committed, FileError> {
    let CommitRequest {
        org_id,
        addon_id,
        decl,
        staged_ref,
        scope_id,
        name,
        ..
    } = *request;
    if !valid_staged_ref(staged_ref)
        || scope_id.is_empty()
        || scope_id.len() > MAX_SCOPE_ID_LEN
        || name.len() > MAX_NAME_LEN
        || name.chars().any(char::is_control)
    {
        return Err(FileError::Invalid);
    }
    let dir = files_dir(org_id, addon_id)?;
    let lock = instance_lock(org_id, addon_id);
    let _guard = lock.lock();
    let index = open_index(&dir)?;
    let staged = index
        .query_row(
            "SELECT user_id, store, sha, size, mime, expires_ms FROM staged WHERE staged_ref = ?1",
            [staged_ref],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()
        .map_err(|_| FileError::Io)?;
    // A reference of another instance is not in this index at all; one a
    // browser staged belongs to that user only.
    let Some((owner, store, sha, size, mime, expires_ms)) = staged else {
        return Err(FileError::NotFound);
    };
    if store != decl.name
        || expires_ms <= now_ms()
        || owner
            .as_deref()
            .is_some_and(|owner| Some(owner) != request.user_id)
    {
        return Err(FileError::NotFound);
    }
    let size = size.max(0) as u64;
    if !valid_sha(&sha) || !decl.mime_allowed(&mime) {
        return Err(FileError::Invalid);
    }
    let mode = decl.resolve_mode(size, request.mode, request.phone)?;
    let id = file_id(&decl.name, scope_id, &sha);
    let existing = load_row(org_id, addon_id, decl, &id)?;
    if !existing.as_ref().is_some_and(|row| !row.deleted) {
        if commit_budget(org_id, addon_id, request.user_id.unwrap_or("system"), true) == 0 {
            return Err(FileError::RateLimited);
        }
        if let Some(limit) = request.quota_bytes {
            if live_bytes(org_id, addon_id)?.saturating_add(size) > limit {
                return Err(FileError::QuotaExceeded);
            }
        }
        if mode == FileMode::Replicated {
            crate::sync::storage_monitor::ensure_large_blob_allowed(size)
                .map_err(|_| FileError::QuotaExceeded)?;
        }
    }

    if request.guard.is_some_and(|g| (g.hold)().is_none()) {
        return Err(FileError::NotFound);
    }
    let staged_path = staging_dir(&dir).join(format!("{staged_ref}.bin"));
    let target = blob_path(&dir, &sha);
    if target.is_file() {
        let _ = std::fs::remove_file(&staged_path);
    } else {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| FileError::Io)?;
        }
        std::fs::rename(&staged_path, &target).map_err(|_| FileError::Io)?;
    }
    record_blob(&index, &sha, size, BlobOrigin::Local)?;
    index
        .execute("DELETE FROM staged WHERE staged_ref = ?1", [staged_ref])
        .map_err(|_| FileError::Io)?;

    let author = request.user_id.unwrap_or("system").to_string();
    let lease = match request.guard {
        Some(guard) => Some((guard.hold)().ok_or(FileError::NotFound)?),
        None => None,
    };
    let guard = request.guard;
    let stamp = now_ms();
    let local_node = crate::sync::runtime::local_node_id().unwrap_or_default();
    // Whether this commit wrote the file row (revived a tombstone or
    // inserted it) - only then is it this commit's to take back.
    let attempted = match &existing {
        Some(row) if !row.deleted => {
            if guard.is_some_and(|g| g.create_row.is_some()) {
                write_rows(org_id, addon_id, guard, None, &author)?;
            }
            false
        }
        Some(_) => {
            let sql = format!(
                "UPDATE {} SET deleted_at = NULL, name = ?1, author_user_id = ?2, created_at = ?3 \
                 WHERE id = ?4",
                quote(&decl.table)
            );
            let params = vec![
                JsonValue::from(name),
                JsonValue::from(author.clone()),
                JsonValue::from(stamp),
                JsonValue::from(id.clone()),
            ];
            write_rows(org_id, addon_id, guard, Some((&sql, params)), &author)?;
            true
        }
        None => {
            let sql = format!(
                "INSERT OR IGNORE INTO {} (id, {}, sha256, size, mime, name, mode, origin_node_id, \
                 author_user_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                quote(&decl.table),
                quote(&decl.scope_column)
            );
            let params = vec![
                JsonValue::from(id.clone()),
                JsonValue::from(scope_id),
                JsonValue::from(sha.clone()),
                JsonValue::from(size),
                JsonValue::from(mime.clone()),
                JsonValue::from(name),
                JsonValue::from(mode.number()),
                JsonValue::from(local_node.clone()),
                JsonValue::from(author.clone()),
                JsonValue::from(stamp),
            ];
            write_rows(org_id, addon_id, guard, Some((&sql, params)), &author)?;
            true
        }
    };
    if let Some(guard) = request.guard {
        guard.parent_written.set(guard.create_row.is_some());
    }
    // The stored row decides: a concurrent commit of the same file may have
    // written it with the other mode, a replica may have inserted it first
    // (another node and time), and an addon trigger may have kept it a
    // tombstone (a purged scope). Replicated writes of the table wait for
    // the instance lock, so what is read here is this commit's outcome.
    let row = load_row(org_id, addon_id, decl, &id)?.ok_or(FileError::NotFound)?;
    if row.deleted {
        return Err(FileError::NotFound);
    }
    // A revive keeps the row's origin; an insert names this node.
    drop(lease);
    let wrote = attempted
        && row.created_at == stamp
        && (existing.is_some() || row.origin_node_id == local_node);
    if wrote && row.mode == FileMode::Replicated {
        super::replicate::replicate_file(org_id, addon_id, decl, &row, &target, Some(&author));
    }
    let mut digest = [0u8; 32];
    hex::decode_to_slice(&row.sha256, &mut digest).map_err(|_| FileError::Invalid)?;
    Ok(Committed {
        file_id: row.id,
        sha256: Hash32(digest),
        size: row.size,
        mode: row.mode,
    })
}

fn write_rows(
    org_id: &str,
    addon_id: &str,
    guard: Option<&CommitGuard<'_>>,
    statement: Option<(&str, Vec<JsonValue>)>,
    actor: &str,
) -> Result<i64, FileError> {
    let statements: Vec<CollabStatement> = statement
        .map(|(sql, params)| CollabStatement {
            query: sql.to_string(),
            params,
            actor: None,
            skip_check: None,
        })
        .into_iter()
        .collect();
    crate::addon::storage_sql_exec::transaction_for_collab(
        org_id,
        addon_id,
        guard.and_then(|g| g.create_row),
        &statements,
        guard.map(|g| crate::addon::storage_sql_exec::CollabTarget {
            key: g.key,
            decl: g.decl,
            materialize: false,
            guard: g.authorization.clone(),
        }),
        Some(actor.to_string()),
    )
    .map_err(|e| {
        tracing::warn!(addon_id, error = %e.kind(), "file store: metadata write failed");
        FileError::Io
    })
}

/// Bytes of the live files of every store of the instance. The tables
/// replicate, so every node counts the same total for the organization.
pub fn live_bytes(org_id: &str, addon_id: &str) -> Result<u64, FileError> {
    let pool =
        crate::addon::storage_sql::open_addon_db(org_id, addon_id).map_err(|_| FileError::Io)?;
    let conn = pool.get().map_err(|_| FileError::Io)?;
    let mut total = 0u64;
    for decl in pool.file_stores().iter() {
        let sum: i64 = conn
            .query_row(
                &format!(
                    "SELECT COALESCE(SUM(size), 0) FROM {} WHERE deleted_at IS NULL",
                    quote(&decl.table)
                ),
                [],
                |row| row.get(0),
            )
            .map_err(|_| FileError::Io)?;
        total = total.saturating_add(sum.max(0) as u64);
    }
    Ok(total)
}

// -----------------------------------------------------------------------------
// Rows, reads and tombstones
// -----------------------------------------------------------------------------

/// The metadata row of `file_id` in `decl`'s table.
pub fn load_row(
    org_id: &str,
    addon_id: &str,
    decl: &FileStoreDecl,
    file_id: &str,
) -> Result<Option<FileRow>, FileError> {
    let pool =
        crate::addon::storage_sql::open_addon_db(org_id, addon_id).map_err(|_| FileError::Io)?;
    let conn = pool.get().map_err(|_| FileError::Io)?;
    conn.query_row(
        &format!(
            "SELECT id, {}, sha256, size, mime, mode, origin_node_id, created_at, \
             deleted_at IS NOT NULL, name FROM {} WHERE id = ?1",
            quote(&decl.scope_column),
            quote(&decl.table)
        ),
        [file_id],
        |row| {
            Ok(FileRow {
                id: row.get(0)?,
                scope_id: row.get(1)?,
                sha256: row.get(2)?,
                size: row.get::<_, i64>(3)?.max(0) as u64,
                mime: row.get(4)?,
                name: row.get(9)?,
                mode: if row.get::<_, i64>(5)? == i64::from(FileMode::OnDemand.number()) {
                    FileMode::OnDemand
                } else {
                    FileMode::Replicated
                },
                origin_node_id: row.get(6)?,
                created_at: row.get(7)?,
                deleted: row.get(8)?,
            })
        },
    )
    .optional()
    .map_err(|_| FileError::Io)
}

/// Up to `max_len` bytes of a local file from `offset`. Reads a slice, never
/// the whole file.
pub fn read_range(dir: &Path, sha: &str, offset: u64, max_len: u32) -> Result<Vec<u8>, FileError> {
    if !valid_sha(sha) {
        return Err(FileError::Invalid);
    }
    let mut file = std::fs::File::open(blob_path(dir, sha)).map_err(|_| FileError::NotFound)?;
    read_file_range(&mut file, offset, max_len)
}

pub(super) fn read_file_range(
    file: &mut std::fs::File,
    offset: u64,
    max_len: u32,
) -> Result<Vec<u8>, FileError> {
    let size = file.metadata().map_err(|_| FileError::Io)?.len();
    let len = size.saturating_sub(offset).min(u64::from(max_len)) as usize;
    let mut buf = vec![0u8; len];
    if len > 0 {
        file.seek(SeekFrom::Start(offset))
            .map_err(|_| FileError::Io)?;
        file.read_exact(&mut buf).map_err(|_| FileError::Io)?;
    }
    Ok(buf)
}

/// Tombstones one file or every live file of a scope (replicated, actor =
/// `actor`). The bytes go with the sweep. Returns how many were live.
pub fn delete(
    org_id: &str,
    addon_id: &str,
    decl: &FileStoreDecl,
    target: &FileDeleteTarget,
    actor: &str,
) -> Result<u32, FileError> {
    let (column, key) = match target {
        FileDeleteTarget::File { file_id } => ("id", file_id.as_str()),
        FileDeleteTarget::Scope { scope_id } => (decl.scope_column.as_str(), scope_id.as_str()),
    };
    if key.is_empty() || key.len() > MAX_SCOPE_ID_LEN {
        return Err(FileError::Invalid);
    }
    let live: i64 = {
        let pool = crate::addon::storage_sql::open_addon_db(org_id, addon_id)
            .map_err(|_| FileError::Io)?;
        let conn = pool.get().map_err(|_| FileError::Io)?;
        conn.query_row(
            &format!(
                "SELECT COUNT(*) FROM {} WHERE {} = ?1 AND deleted_at IS NULL",
                quote(&decl.table),
                quote(column)
            ),
            [key],
            |row| row.get(0),
        )
        .map_err(|_| FileError::Io)?
    };
    if live == 0 {
        return Ok(0);
    }
    // COALESCE keeps an earlier tombstone and still matches the row on a
    // replica that tombstoned it already; an UPDATE matching nothing there
    // would wait for a row forever.
    let sql = format!(
        "UPDATE {} SET deleted_at = COALESCE(deleted_at, ?1) WHERE {} = ?2",
        quote(&decl.table),
        quote(column)
    );
    write_rows(
        org_id,
        addon_id,
        None,
        Some((&sql, vec![JsonValue::from(now_ms()), JsonValue::from(key)])),
        actor,
    )?;
    Ok(live as u32)
}
