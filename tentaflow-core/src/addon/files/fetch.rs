// =============================================================================
// File: addon/files/fetch.rs - a reader's node fetches addon file bytes
// Purpose: what this node can do with a file it does not hold, and the fetch
//          that brings the bytes over the mesh. A reader (a user call, a
//          browser grant) of an on-demand file, or of a replicated file
//          whose ledger bytes did not come (missing or corrupt chunk,
//          compacted chunks, a node joined by baseline), starts one fetch
//          per (instance, digest): the holders are the file's origin node,
//          then for a replicated file the other nodes its sync policy gives
//          it, trusted and connected. A holder is opened with the reader's
//          assertion (`serve.rs` checks it), read in 4 MiB ranges, four in
//          flight, into `fetch/<sha>.tmp`; the whole file must match the
//          row's SHA-256 before it is moved into `blobs/`, otherwise it is
//          dropped and the next holder is asked. A call without a user never
//          starts a fetch. Nothing here blocks the caller: it reports
//          `Fetching` (with progress), `Remote` or, when no holder is
//          reachable, `Offline` with the holder and when it was last seen.
// Example: let seen = fetch::observe(&file, Some(user_id));
// =============================================================================

use std::collections::HashMap;
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tentaflow_protocol::mesh::{
    MeshCommandResponsePayload, MeshCommandType, ADDON_FILE_RANGE_MAX_BYTES,
};
use tentaflow_sdk_spec::protocol::ids::Hash32;
use tentaflow_sdk_spec::{FileAvailability, FileFetchOpen, FileMode};

use super::store::{self, now_ms, BlobOrigin, FileRow};
use super::{cache, valid_sha, FileError, FileStoreDecl};
use crate::db::DbPool;
use crate::mesh::iroh_manager::IrohMeshManager;

/// A replicated file younger than this waits for its bytes from the ledger
/// before a reader fetches them over the mesh.
pub const LEDGER_GRACE_MS: i64 = 30_000;
/// Ranges of one fetch in flight at once.
const RANGES_IN_FLIGHT: u64 = 4;
/// Fetches this node runs at once; more wait for a slot.
const FETCHES_PER_NODE: usize = 4;
/// After a failed fetch, readers see the failure this long before a read
/// tries again.
const RETRY_AFTER: Duration = Duration::from_secs(5);
const OPEN_TIMEOUT_SECS: u64 = 30;
const RANGE_TIMEOUT_SECS: u64 = 60;

static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Gives fetches the runtime they run on; host functions and handlers call
/// in from blocking threads. Called once at startup.
pub fn install_runtime(handle: tokio::runtime::Handle) {
    let _ = RUNTIME.set(handle);
}

type FlightKey = (String, String, String);

enum Flight {
    Running(Arc<AtomicU64>),
    Failed { at: Instant, offline: bool },
}

fn flights() -> &'static Mutex<HashMap<FlightKey, Flight>> {
    static FLIGHTS: OnceLock<Mutex<HashMap<FlightKey, Flight>>> = OnceLock::new();
    FLIGHTS.get_or_init(Default::default)
}

fn slots() -> &'static tokio::sync::Semaphore {
    static SLOTS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| tokio::sync::Semaphore::new(FETCHES_PER_NODE))
}

/// One file of one instance as a caller found it.
pub struct FileRef<'a> {
    pub org_id: &'a str,
    pub addon_id: &'a str,
    pub decl: &'a FileStoreDecl,
    pub dir: &'a Path,
    pub row: &'a FileRow,
}

/// What a caller is told about a file's bytes on this node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    pub availability: FileAvailability,
    pub holder_node_id: Option<String>,
    pub holder_last_seen_ms: Option<i64>,
    pub bytes_done: Option<u64>,
}

impl Observed {
    fn plain(availability: FileAvailability) -> Self {
        Self {
            availability,
            holder_node_id: None,
            holder_last_seen_ms: None,
            bytes_done: None,
        }
    }
}

/// The state of `file` here. With `reader` (the user a read is for, already
/// allowed by the addon) a missing file starts a fetch; without one this
/// only looks.
pub fn observe(file: &FileRef<'_>, reader: Option<&str>) -> Observed {
    let row = file.row;
    if row.deleted {
        return Observed::plain(FileAvailability::Deleted);
    }
    if !valid_sha(&row.sha256) {
        return Observed::plain(FileAvailability::NotFound);
    }
    if store::blob_path(file.dir, &row.sha256).is_file() {
        return Observed::plain(FileAvailability::Local);
    }
    let key = flight_key(file.org_id, file.addon_id, &row.sha256);
    let failed = match flights().lock().get(&key) {
        Some(Flight::Running(done)) => {
            return Observed {
                bytes_done: Some(done.load(Ordering::Relaxed)),
                ..Observed::plain(FileAvailability::Fetching)
            }
        }
        Some(Flight::Failed { at, offline }) if at.elapsed() < RETRY_AFTER => Some(*offline),
        _ => None,
    };
    if row.mode == FileMode::Replicated && now_ms() - row.created_at < LEDGER_GRACE_MS {
        return Observed::plain(FileAvailability::Fetching);
    }

    let node = crate::code_studio::remote_proxy::node_state().cloned();
    let mesh = node.as_ref().and_then(|state| state.quic_mesh.clone());
    let local = node
        .as_ref()
        .map(|state| state.local_node_id.to_string())
        .or_else(crate::sync::runtime::local_node_id)
        .unwrap_or_default();
    let candidates = holder_candidates(file, node.as_ref().map(|s| &s.db), &local, mesh.as_deref());
    let reachable: Vec<String> = candidates
        .iter()
        .filter(|id| {
            mesh.as_ref()
                .is_some_and(|mesh| mesh.connection_snapshot(id).is_some())
        })
        .cloned()
        .collect();
    let hint = reachable
        .first()
        .or(candidates.first())
        .cloned()
        .or_else(|| {
            (!row.origin_node_id.is_empty() && row.origin_node_id != local)
                .then(|| row.origin_node_id.clone())
        });
    let with_holder = |availability| Observed {
        availability,
        holder_last_seen_ms: match (&node, &hint) {
            (Some(state), Some(holder)) => {
                crate::db::repository::get_peer_last_seen_ms(&state.db, holder)
                    .ok()
                    .flatten()
            }
            _ => None,
        },
        holder_node_id: hint.clone(),
        bytes_done: None,
    };
    if reachable.is_empty() || failed == Some(true) {
        return with_holder(FileAvailability::Offline);
    }
    if failed == Some(false) {
        return with_holder(FileAvailability::Remote);
    }
    match (reader, node.as_ref(), mesh) {
        (Some(user_id), Some(state), Some(mesh)) => {
            let link = MeshLink {
                mesh,
                db: state.db.clone(),
                local_node_id: local,
                user_id: user_id.to_string(),
                org_id: file.org_id.to_string(),
            };
            match start(
                file,
                link,
                reachable,
                cache::budget(&state.db, file.addon_id),
            ) {
                Some(done) => Observed {
                    bytes_done: Some(done.load(Ordering::Relaxed)),
                    ..with_holder(FileAvailability::Fetching)
                },
                None => with_holder(FileAvailability::Remote),
            }
        }
        _ => with_holder(FileAvailability::Remote),
    }
}

/// Whether a fetch of `sha` for the instance is running in this process.
pub fn is_running(org_id: &str, addon_id: &str, sha: &str) -> bool {
    matches!(
        flights().lock().get(&flight_key(org_id, addon_id, sha)),
        Some(Flight::Running(_))
    )
}

fn flight_key(org_id: &str, addon_id: &str, sha: &str) -> FlightKey {
    (org_id.to_string(), addon_id.to_string(), sha.to_string())
}

/// Nodes that should hold the bytes, in the order they are asked: the
/// origin, then for a replicated file every node its policy sends the file
/// to. Never this node, and only trusted peers.
fn holder_candidates(
    file: &FileRef<'_>,
    db: Option<&DbPool>,
    local: &str,
    mesh: Option<&IrohMeshManager>,
) -> Vec<String> {
    let row = file.row;
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: String| {
        if !id.is_empty() && id != local && !out.contains(&id) {
            out.push(id);
        }
    };
    push(row.origin_node_id.clone());
    if let (FileMode::Replicated, Some(db)) = (row.mode, db) {
        let targets = crate::db::repository::list_sync_targets_for_resource(
            db,
            file.org_id,
            file.addon_id,
            &file.decl.table,
            &row.id,
        )
        .unwrap_or_default();
        for target in targets {
            push(target.node_id);
        }
    }
    out.retain(|id| mesh.is_some_and(|mesh| mesh.is_trusted(id)));
    out
}

/// What one fetch brings and where.
#[derive(Debug, Clone)]
pub struct FetchPlan {
    pub org_id: String,
    pub addon_id: String,
    pub store: String,
    pub file_id: String,
    pub sha256: String,
    pub size: u64,
    pub mode: FileMode,
    pub dir: PathBuf,
}

impl FetchPlan {
    fn of(file: &FileRef<'_>) -> Self {
        Self {
            org_id: file.org_id.to_string(),
            addon_id: file.addon_id.to_string(),
            store: file.decl.name.clone(),
            file_id: file.row.id.clone(),
            sha256: file.row.sha256.clone(),
            size: file.row.size,
            mode: file.row.mode,
            dir: file.dir.to_path_buf(),
        }
    }

    /// Cached bytes count against the budget; bytes of a replicated file
    /// belong here as if the ledger had brought them.
    fn origin(&self) -> BlobOrigin {
        match self.mode {
            FileMode::OnDemand => BlobOrigin::Cache,
            FileMode::Replicated => BlobOrigin::Replicated,
        }
    }
}

/// Starts the one fetch of the file's bytes, unless it runs already;
/// returns its progress. `None` when this node cannot run it (no runtime,
/// larger than the budget).
fn start<L: HolderLink + Send + 'static>(
    file: &FileRef<'_>,
    link: L,
    holders: Vec<String>,
    budget: Option<u64>,
) -> Option<Arc<AtomicU64>> {
    let handle = RUNTIME.get()?;
    let plan = FetchPlan::of(file);
    let key = flight_key(&plan.org_id, &plan.addon_id, &plan.sha256);
    if plan.origin() == BlobOrigin::Cache && budget.is_some_and(|b| plan.size > b) {
        flights().lock().insert(
            key,
            Flight::Failed {
                at: Instant::now(),
                offline: false,
            },
        );
        return None;
    }
    let done = Arc::new(AtomicU64::new(0));
    {
        let mut map = flights().lock();
        if let Some(Flight::Running(running)) = map.get(&key) {
            return Some(running.clone());
        }
        map.insert(key.clone(), Flight::Running(done.clone()));
    }
    let progress = done.clone();
    handle.spawn(async move {
        let outcome = match slots().acquire().await {
            Ok(_slot) => fetch_and_install(&link, &plan, &holders, &progress, budget).await,
            Err(_) => Err(LinkError::Refused),
        };
        let mut map = flights().lock();
        match outcome {
            Ok(()) => {
                map.remove(&key);
            }
            Err(error) => {
                tracing::warn!(
                    addon_id = %plan.addon_id,
                    file_id = %plan.file_id,
                    unreachable = error == LinkError::Unreachable,
                    "addon file fetch failed"
                );
                map.insert(
                    key,
                    Flight::Failed {
                        at: Instant::now(),
                        offline: error == LinkError::Unreachable,
                    },
                );
            }
        }
    });
    Some(done)
}

/// Why a holder gave nothing usable. `Unreachable` from every holder means
/// the file is offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    Unreachable,
    Refused,
}

/// The two calls a fetch makes to a holder.
pub trait HolderLink: Sync {
    fn open(
        &self,
        holder: &str,
        request: &FileFetchOpen,
    ) -> impl Future<Output = Result<(Vec<u8>, u64), LinkError>> + Send;
    fn range(
        &self,
        holder: &str,
        session: &[u8],
        offset: u64,
        len: u32,
    ) -> impl Future<Output = Result<Vec<u8>, LinkError>> + Send;
}

/// Holders over the mesh, for one reader.
struct MeshLink {
    mesh: Arc<IrohMeshManager>,
    db: DbPool,
    local_node_id: String,
    user_id: String,
    org_id: String,
}

impl HolderLink for MeshLink {
    async fn open(
        &self,
        holder: &str,
        request: &FileFetchOpen,
    ) -> Result<(Vec<u8>, u64), LinkError> {
        let request_cbor = minicbor::to_vec(request).map_err(|_| LinkError::Refused)?;
        let assertion = super::serve::mint_open_assertion(
            &self.db,
            &self.local_node_id,
            holder,
            &self.user_id,
            &self.org_id,
            &request_cbor,
        )
        .map_err(|_| LinkError::Refused)?;
        let reply = self
            .mesh
            .send_command_and_wait(
                holder,
                MeshCommandType::AddonFileOpen {
                    assertion,
                    request_cbor,
                },
                OPEN_TIMEOUT_SECS,
            )
            .await
            .map_err(|_| LinkError::Unreachable)?;
        match reply.payload {
            MeshCommandResponsePayload::AddonFileOpenResult {
                session_id,
                size,
                error: None,
            } if session_id.len() == 16 => Ok((session_id, size)),
            MeshCommandResponsePayload::AddonFileOpenResult { .. } => Err(LinkError::Refused),
            _ => Err(LinkError::Unreachable),
        }
    }

    async fn range(
        &self,
        holder: &str,
        session: &[u8],
        offset: u64,
        len: u32,
    ) -> Result<Vec<u8>, LinkError> {
        let reply = self
            .mesh
            .send_command_and_wait(
                holder,
                MeshCommandType::AddonFileRange {
                    session_id: session.to_vec(),
                    offset,
                    len,
                },
                RANGE_TIMEOUT_SECS,
            )
            .await
            .map_err(|_| LinkError::Unreachable)?;
        match reply.payload {
            MeshCommandResponsePayload::AddonFileRangeResult { bytes, error: None } => Ok(bytes),
            MeshCommandResponsePayload::AddonFileRangeResult { .. } => Err(LinkError::Refused),
            _ => Err(LinkError::Unreachable),
        }
    }
}

/// Brings the bytes from the first holder that serves the right ones and
/// moves them into the store.
pub async fn fetch_and_install<L: HolderLink>(
    link: &L,
    plan: &FetchPlan,
    holders: &[String],
    progress: &AtomicU64,
    budget: Option<u64>,
) -> Result<(), LinkError> {
    download(link, plan, holders, progress).await?;
    let plan = plan.clone();
    tokio::task::spawn_blocking(move || install(&plan, budget))
        .await
        .map_err(|_| LinkError::Refused)?
        .map_err(|_| LinkError::Refused)
}

async fn download<L: HolderLink>(
    link: &L,
    plan: &FetchPlan,
    holders: &[String],
    progress: &AtomicU64,
) -> Result<(), LinkError> {
    let mut digest = [0u8; 32];
    hex::decode_to_slice(&plan.sha256, &mut digest).map_err(|_| LinkError::Refused)?;
    let request = FileFetchOpen {
        org_id: plan.org_id.clone(),
        instance_id: plan.addon_id.clone(),
        store: plan.store.clone(),
        file_id: plan.file_id.clone(),
        sha256: Hash32(digest),
    };
    let tmp = store::fetch_path(&plan.dir, &plan.sha256);
    if let Some(parent) = tmp.parent() {
        std::fs::create_dir_all(parent).map_err(|_| LinkError::Refused)?;
    }
    let mut answered = false;
    for holder in holders {
        let (session, size) = match link.open(holder, &request).await {
            Ok(opened) => {
                answered = true;
                opened
            }
            Err(LinkError::Unreachable) => continue,
            Err(LinkError::Refused) => {
                answered = true;
                continue;
            }
        };
        if size != plan.size
            || copy_ranges(link, holder, &session, size, &tmp, progress)
                .await
                .is_err()
        {
            continue;
        }
        let path = tmp.clone();
        let proved = tokio::task::spawn_blocking(move || digest_of(&path))
            .await
            .ok()
            .flatten()
            .is_some_and(|sha| sha == plan.sha256);
        if proved {
            return Ok(());
        }
        // Resumed pieces may come from an earlier holder: start over clean.
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!(
            holder = %holder,
            file_id = %plan.file_id,
            "addon file fetch: bytes do not match the file digest"
        );
    }
    Err(if answered {
        LinkError::Refused
    } else {
        LinkError::Unreachable
    })
}

/// Appends the file from where `tmp` ends, `RANGES_IN_FLIGHT` ranges at a
/// time. A short or failed range stops it, keeping what came in order.
async fn copy_ranges<L: HolderLink>(
    link: &L,
    holder: &str,
    session: &[u8],
    size: u64,
    tmp: &Path,
    progress: &AtomicU64,
) -> Result<(), LinkError> {
    use tokio::io::AsyncWriteExt;
    let mut offset = tokio::fs::metadata(tmp).await.map(|m| m.len()).unwrap_or(0);
    if offset > size {
        let _ = tokio::fs::remove_file(tmp).await;
        offset = 0;
    }
    let mut out = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(tmp)
        .await
        .map_err(|_| LinkError::Refused)?;
    progress.store(offset, Ordering::Relaxed);
    let step = u64::from(ADDON_FILE_RANGE_MAX_BYTES);
    while offset < size {
        let window: Vec<(u64, u32)> = (0..RANGES_IN_FLIGHT)
            .map(|i| offset + i * step)
            .take_while(|start| *start < size)
            .map(|start| (start, (size - start).min(step) as u32))
            .collect();
        let replies = futures::future::join_all(
            window
                .iter()
                .map(|(start, len)| link.range(holder, session, *start, *len)),
        )
        .await;
        for ((_, len), reply) in window.iter().zip(replies) {
            match reply {
                Ok(bytes) if bytes.len() == *len as usize => {
                    out.write_all(&bytes)
                        .await
                        .map_err(|_| LinkError::Refused)?;
                    offset += u64::from(*len);
                    progress.store(offset, Ordering::Relaxed);
                }
                Ok(_) => return Err(LinkError::Refused),
                Err(error) => return Err(error),
            }
        }
    }
    out.flush().await.map_err(|_| LinkError::Refused)
}

fn digest_of(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Some(hex::encode(hasher.finalize()))
}

/// Moves proved bytes into `blobs/` when the file is still the live one,
/// making room in the cache first. Takes the instance lock, like every move.
fn install(plan: &FetchPlan, budget: Option<u64>) -> Result<(), FileError> {
    let lock = store::instance_lock(&plan.org_id, &plan.addon_id);
    let _guard = lock.lock();
    let tmp = store::fetch_path(&plan.dir, &plan.sha256);
    let live = crate::addon::storage_sql::open_addon_db(&plan.org_id, &plan.addon_id)
        .ok()
        .and_then(|pool| pool.file_store(&plan.store))
        .and_then(|decl| {
            store::load_row(&plan.org_id, &plan.addon_id, &decl, &plan.file_id).ok()?
        })
        .is_some_and(|row| !row.deleted && row.sha256 == plan.sha256);
    if !live {
        let _ = std::fs::remove_file(&tmp);
        return Err(FileError::NotFound);
    }
    let index = store::open_index(&plan.dir)?;
    let target = store::blob_path(&plan.dir, &plan.sha256);
    if !target.is_file() {
        if plan.origin() == BlobOrigin::Cache {
            if let Err(e) = cache::make_room(&index, &plan.dir, plan.size, budget) {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| FileError::Io)?;
        }
        std::fs::rename(&tmp, &target).map_err(|_| FileError::Io)?;
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
    store::record_blob(&index, &plan.sha256, plan.size, plan.origin())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon::files::serve::testing::{core_db, grants, HOLDER, READER};
    use crate::addon::files::serve::{self, HolderEnv};
    use crate::addon::files::testing::{commit_as, decl, instance, stage, with_home, ORG};

    /// A reader node talking to the real holder logic in this process.
    struct Loopback<'a> {
        env: HolderEnv<'a>,
        user: &'a str,
    }

    impl HolderLink for Loopback<'_> {
        async fn open(
            &self,
            holder: &str,
            request: &FileFetchOpen,
        ) -> Result<(Vec<u8>, u64), LinkError> {
            let cbor = minicbor::to_vec(request).expect("cbor");
            let minted =
                serve::mint_open_assertion(self.env.db, READER, holder, self.user, ORG, &cbor)
                    .expect("mint");
            crate::code_studio::assertion::ingest_peer_keys(
                READER,
                &crate::code_studio::assertion::local_advertise(),
            );
            serve::open_session(&self.env, READER, &minted, &cbor)
                .map(|(session, size)| (session.to_vec(), size))
                .map_err(|_| LinkError::Refused)
        }

        async fn range(
            &self,
            _holder: &str,
            session: &[u8],
            offset: u64,
            len: u32,
        ) -> Result<Vec<u8>, LinkError> {
            serve::range(READER, session, offset, len).map_err(|_| LinkError::Refused)
        }
    }

    /// Holders answering from memory; `tamper` flips the first byte served.
    struct Memory {
        holders: Vec<(&'static str, Vec<u8>, bool)>,
    }

    impl HolderLink for Memory {
        async fn open(&self, holder: &str, _: &FileFetchOpen) -> Result<(Vec<u8>, u64), LinkError> {
            let (_, bytes, _) = self
                .holders
                .iter()
                .find(|(id, _, _)| *id == holder)
                .ok_or(LinkError::Unreachable)?;
            Ok((holder.as_bytes().to_vec(), bytes.len() as u64))
        }

        async fn range(
            &self,
            _: &str,
            session: &[u8],
            offset: u64,
            len: u32,
        ) -> Result<Vec<u8>, LinkError> {
            let (_, bytes, tamper) = self
                .holders
                .iter()
                .find(|(id, _, _)| id.as_bytes() == session)
                .ok_or(LinkError::Refused)?;
            let start = offset as usize;
            let mut piece = bytes[start..(start + len as usize).min(bytes.len())].to_vec();
            if *tamper && offset == 0 {
                piece[0] ^= 0xff;
            }
            Ok(piece)
        }
    }

    fn plan_of(addon: &str, file_id: &str) -> FetchPlan {
        let decl = decl();
        let row = store::load_row(ORG, addon, &decl, file_id)
            .expect("row")
            .expect("present");
        let dir = store::files_dir(ORG, addon).expect("dir");
        FetchPlan::of(&FileRef {
            org_id: ORG,
            addon_id: addon,
            decl: &decl,
            dir: &dir,
            row: &row,
        })
    }

    fn bytes_of(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    /// The whole path a reader's node takes: an assertion for the reader,
    /// the holder's checks, ranges in flight across a range boundary, and
    /// the digest proved before the bytes are taken.
    #[test]
    fn mesh_fetch_round_trip() {
        with_home(|home| {
            let addon = instance("files-fetch-rt");
            let (db, user) = core_db(home, &addon);
            let bytes = bytes_of((ADDON_FILE_RANGE_MAX_BYTES + 7) as usize);
            let file = commit_as(&addon, &stage(&addon, &user, "up", &bytes), "n1", &user)
                .expect("commit");
            let plan = plan_of(&addon, &file);
            assert_eq!(plan.mode, FileMode::OnDemand);
            let access = grants(&user);
            let link = Loopback {
                env: HolderEnv {
                    db: &db,
                    local_node_id: HOLDER,
                    access: &access,
                },
                user: &user,
            };
            let progress = AtomicU64::new(0);
            let fetched = block_on(download(&link, &plan, &[HOLDER.to_string()], &progress));
            assert_eq!(fetched, Ok(()));
            assert_eq!(progress.load(Ordering::Relaxed), bytes.len() as u64);
            let tmp = store::fetch_path(&plan.dir, &plan.sha256);
            assert_eq!(std::fs::read(&tmp).expect("fetched"), bytes);
        });
    }

    /// Bytes that do not match the file's digest are never taken: alone they
    /// leave nothing behind, and the next holder's right bytes land in the
    /// cache.
    #[test]
    fn fetch_with_wrong_bytes_is_not_cached() {
        with_home(|_| {
            let addon = instance("files-fetch-bad");
            let bytes = bytes_of(3 << 20);
            let file =
                commit_as(&addon, &stage(&addon, "u1", "up", &bytes), "n1", "u1").expect("commit");
            let plan = plan_of(&addon, &file);
            // This node has the row but not the bytes.
            std::fs::remove_file(store::blob_path(&plan.dir, &plan.sha256)).expect("drop blob");
            store::open_index(&plan.dir)
                .expect("index")
                .execute("DELETE FROM local_blobs", [])
                .expect("drop index");
            let held = || -> Option<i64> {
                store::open_index(&plan.dir)
                    .expect("index")
                    .query_row(
                        "SELECT origin FROM local_blobs WHERE sha = ?1",
                        [&plan.sha256],
                        |r| r.get(0),
                    )
                    .ok()
            };
            let progress = AtomicU64::new(0);
            let bad = Memory {
                holders: vec![("bad", bytes.clone(), true)],
            };
            assert_eq!(
                block_on(fetch_and_install(
                    &bad,
                    &plan,
                    &["bad".into()],
                    &progress,
                    None
                )),
                Err(LinkError::Refused)
            );
            assert!(!store::blob_path(&plan.dir, &plan.sha256).exists());
            assert!(!store::fetch_path(&plan.dir, &plan.sha256).exists());
            assert_eq!(held(), None);

            let both = Memory {
                holders: vec![("bad", bytes.clone(), true), ("good", bytes.clone(), false)],
            };
            let holders = ["bad".to_string(), "good".to_string()];
            assert_eq!(
                block_on(fetch_and_install(&both, &plan, &holders, &progress, None)),
                Ok(())
            );
            let blob = store::blob_path(&plan.dir, &plan.sha256);
            assert_eq!(std::fs::read(blob).expect("cached"), bytes);
            assert_eq!(held(), Some(BlobOrigin::Cache as i64));
        });
    }
}
