// =============================================================================
// File: hub/model_store.rs
// Description: The node's one model store. Every file TentaFlow downloads
//              from a Hugging Face repository lands in the hub's own cache
//              layout at the models root:
//                <root>/models--<org>--<name>/blobs/<etag>
//                <root>/models--<org>--<name>/snapshots/<commit>/<path>  (a link)
//                <root>/models--<org>--<name>/refs/main
//              the same layout, in the same directory, the engines that fetch
//              for themselves write (vLLM, transformers, TentaForge). A file
//              is therefore held once on a node whatever its format (GGUF,
//              safetensors, ONNX) and whichever engine or deploy road asked
//              for it. An engine that loads from a path is handed the path of
//              the file, or of the directory, inside a snapshot.
// =============================================================================

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const HUB: &str = "https://huggingface.co";
const USER_AGENT: &str = "TentaFlow-AI/1.0";
/// The branch a download reads where its caller names no revision.
const MAIN: &str = "main";

/// The hub cache of the node.
#[derive(Debug, Clone)]
pub struct ModelStore {
    /// The hub cache directory: a repository lies at
    /// `<base_dir>/models--<org>--<name>/`.
    pub base_dir: PathBuf,
    endpoint: String,
}

/// Progress of one file of a download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub file_name: String,
    pub bytes_downloaded: u64,
    pub bytes_total: u64,
    pub percent: f32,
}

/// Which files of a repository a caller needs.
#[derive(Debug, Clone)]
pub enum ModelDownloadSelection {
    /// Every weight, configuration and tokenizer file, in every directory of
    /// the repository. The answer is the snapshot directory.
    All,
    /// Exactly these repository paths, of any kind. The answer is the
    /// snapshot directory.
    Files(Vec<String>),
    /// Every file in these directories of the repository, of any kind. The
    /// answer is the snapshot directory.
    Under(Vec<String>),
    /// One GGUF file by its repository path. The answer is that file.
    ExactFile(String),
    /// The GGUF file whose name carries this quantization (every part of it
    /// where the file is split). The answer is the file, its first part.
    GgufQuantization(String),
}

/// What the hub says a revision of a repository holds.
#[derive(Deserialize)]
struct Revision {
    sha: String,
    #[serde(default)]
    siblings: Vec<Sibling>,
}

#[derive(Deserialize)]
struct Sibling {
    rfilename: String,
    size: Option<u64>,
    #[serde(rename = "blobId")]
    blob_id: Option<String>,
    lfs: Option<LargeFile>,
}

#[derive(Deserialize)]
struct LargeFile {
    sha256: String,
}

impl Sibling {
    /// The name the hub's cache keeps this file's bytes under: the SHA-256 of
    /// a large file, the git blob id of a small one (the hub's etag of each).
    fn blob_name(&self) -> Option<&str> {
        self.lfs
            .as_ref()
            .map(|large| large.sha256.as_str())
            .or(self.blob_id.as_deref())
            .filter(|name| is_hex(name))
    }
}

impl ModelStore {
    /// The store every engine of this node shares: the models root.
    pub fn shared() -> Self {
        Self::new(crate::paths::models_root())
    }

    /// A store over the given hub cache directory.
    pub fn new(base_dir: PathBuf) -> Self {
        let endpoint = std::env::var("HF_ENDPOINT")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| HUB.to_string());
        Self { base_dir, endpoint }
    }

    /// `<base_dir>/models--<org>--<name>`, the hub's directory of a repository.
    pub fn repo_dir(&self, model_id: &str) -> PathBuf {
        self.base_dir
            .join(format!("models--{}", model_id.replace('/', "--")))
    }

    /// Downloads every supported file of a repository; the answer is its
    /// snapshot directory.
    pub async fn download_model(
        &self,
        model_id: &str,
        hf_token: Option<&str>,
        progress_tx: mpsc::Sender<DownloadProgress>,
    ) -> Result<PathBuf, String> {
        self.download_model_selection(model_id, hf_token, progress_tx, ModelDownloadSelection::All)
            .await
    }

    /// Brings the selected files of a repository's `main` into the hub cache
    /// and answers where they are: a file for a GGUF selection, the snapshot
    /// directory otherwise. A file the cache holds already (whoever fetched
    /// it) is not downloaded again; a large file is checked against the
    /// SHA-256 the hub names before it takes its place.
    pub async fn download_model_selection(
        &self,
        model_id: &str,
        hf_token: Option<&str>,
        progress_tx: mpsc::Sender<DownloadProgress>,
        selection: ModelDownloadSelection,
    ) -> Result<PathBuf, String> {
        self.download_at(model_id, MAIN, hf_token, progress_tx, selection)
            .await
    }

    /// The same for the revision the caller names: a branch, or the commit
    /// an engine pins its files to. A commit's snapshot is named by the
    /// commit, as the hub's own library names it, and no branch is written.
    async fn download_at(
        &self,
        model_id: &str,
        named: &str,
        hf_token: Option<&str>,
        progress_tx: mpsc::Sender<DownloadProgress>,
        selection: ModelDownloadSelection,
    ) -> Result<PathBuf, String> {
        if !valid_hf_relative_path(model_id) {
            return Err(format!("invalid model repository '{model_id}'"));
        }
        if !valid_revision(named) {
            return Err(format!("invalid revision '{named}' of {model_id}"));
        }
        // Files may be many GB: no overall timeout, only a connect timeout so
        // a dead connection does not hang the deploy.
        let download_client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| format!("Download client error: {e}"))?;

        // A hub that does not answer (no network, a busy or failing server)
        // is no reason to refuse what the cache holds: a node starts its
        // engines without the network. A hub that answers "no" is believed.
        let revision = match self.revision(model_id, named, hf_token).await {
            Ok(revision) => revision,
            Err(Unanswered::Silent(why)) => {
                return self
                    .held_without_the_hub(model_id, named, &selection)
                    .ok_or(why);
            }
            Err(Unanswered::Refused(why)) => return Err(why),
        };

        let listed: Vec<&str> = revision
            .siblings
            .iter()
            .map(|sibling| sibling.rfilename.as_str())
            .collect();
        let chosen: Vec<&Sibling> = chosen_paths(&listed, &selection)?
            .into_iter()
            .filter_map(|path| {
                revision
                    .siblings
                    .iter()
                    .find(|sibling| sibling.rfilename == path)
            })
            .collect();

        let repo_dir = self.repo_dir(model_id);
        let blobs = repo_dir.join("blobs");
        std::fs::create_dir_all(&blobs)
            .map_err(|e| format!("Cannot create {}: {e}", blobs.display()))?;
        for sibling in &chosen {
            let blob_name = sibling
                .blob_name()
                .ok_or_else(|| format!("HF API named no blob for {}", sibling.rfilename))?;
            let blob = blobs.join(blob_name);
            // One writer a blob: another deploy of this process, another
            // TentaFlow, or an engine's own hub library waits here.
            let _held = lock_blob(&self.base_dir, model_id, blob_name).await;
            if blob.is_file() {
                debug!(file = %sibling.rfilename, "already in the hub cache");
            } else {
                let file_url = self.resolve_url(model_id, &revision.sha, &sibling.rfilename)?;
                fetch_blob(
                    &download_client,
                    file_url,
                    hf_token,
                    model_id,
                    sibling,
                    &blob,
                    &progress_tx,
                )
                .await?;
            }
            link_snapshot(&repo_dir, &revision.sha, &sibling.rfilename, blob_name)
                .map_err(|e| format!("Cannot link {}: {e}", sibling.rfilename))?;
        }
        if !is_commit(named) {
            let refs = repo_dir.join("refs");
            std::fs::create_dir_all(&refs)
                .and_then(|()| std::fs::write(refs.join(named), &revision.sha))
                .map_err(|e| format!("Cannot write {}: {e}", refs.display()))?;
        }

        let snapshot = repo_dir.join("snapshots").join(&revision.sha);
        info!(model_id = %model_id, path = %snapshot.display(), "model in the hub cache");
        Ok(answer(&snapshot, &selection, &chosen[0].rfilename))
    }

    /// **The paths of a repository's `main`**, as the hub lists them: what
    /// an engine reads to choose its files before it asks for them.
    pub async fn listing(
        &self,
        model_id: &str,
        hf_token: Option<&str>,
    ) -> Result<Vec<String>, String> {
        if !valid_hf_relative_path(model_id) {
            return Err(format!("invalid model repository '{model_id}'"));
        }
        match self.revision(model_id, MAIN, hf_token).await {
            Ok(revision) => Ok(revision
                .siblings
                .into_iter()
                .map(|sibling| sibling.rfilename)
                .collect()),
            Err(Unanswered::Silent(why) | Unanswered::Refused(why)) => Err(why),
        }
    }

    /// **An engine's own directory of a repository's files.** The `required`
    /// paths and those of `optional` the repository holds come into the hub
    /// cache, and `dir` names each under its own path: the weights
    /// (`.safetensors`) as one more name of the blob, every other file as a
    /// copy, since an engine may write its small files. A node the hub does
    /// not answer lays out what the cache holds.
    pub async fn lay_out(
        &self,
        model_id: &str,
        required: &[&str],
        optional: &[&str],
        dir: &Path,
        log: Option<&crate::services::deploy::LogSink>,
        tag: &str,
    ) -> Result<(), String> {
        let held = |path: &&&str| self.held_file(model_id, path).is_some();
        let mut paths: Vec<String> = required.iter().map(|path| path.to_string()).collect();
        match self.listing(model_id, None).await {
            Ok(listed) => paths.extend(
                optional
                    .iter()
                    .filter(|path| listed.iter().any(|name| name == *path))
                    .map(|path| path.to_string()),
            ),
            Err(_) => paths.extend(optional.iter().filter(held).map(|path| path.to_string())),
        }
        if paths.is_empty() {
            return Ok(());
        }
        let named = ModelDownloadSelection::Files(paths.clone());
        let snapshot = self.fetch_to_log(model_id, None, named, log, tag).await?;
        for path in paths {
            let (from, to) = (snapshot.join(&path), dir.join(&path));
            let placed = if path.ends_with(".safetensors") {
                second_name(&from, &to)
            } else {
                own_copy(&from, &to)
            };
            placed.map_err(|e| format!("place {} at {}: {e}", from.display(), to.display()))?;
        }
        Ok(())
    }

    /// The commit of a repository's revision and its files, asked of the hub.
    async fn revision(
        &self,
        model_id: &str,
        named: &str,
        hf_token: Option<&str>,
    ) -> Result<Revision, Unanswered> {
        use Unanswered::{Refused, Silent};
        // A short request: a 30 s timeout is enough.
        let api_client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .map_err(|e| Refused(format!("HTTP client error: {e}")))?;
        let url = format!(
            "{}/api/models/{}/revision/{}?blobs=true",
            self.endpoint, model_id, named
        );
        let mut request = api_client.get(&url).header("User-Agent", USER_AGENT);
        if let Some(token) = hf_token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = request
            .send()
            .await
            .map_err(|e| Silent(format!("HF revision request failed: {e}")))?;
        let status = response.status();
        if status.is_server_error() || status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(Silent(format!("HF API returned {status}")));
        }
        if !status.is_success() {
            return Err(Refused(format!("HF API returned {status}")));
        }
        let revision: Revision = response
            .json()
            .await
            .map_err(|e| Refused(format!("HF revision parse error: {e}")))?;
        if !is_commit(&revision.sha) {
            return Err(Refused(format!("HF API named no commit for {model_id}")));
        }
        Ok(revision)
    }

    /// **A file of a repository the cache holds**, asked without the
    /// network: `None` until a download has brought it.
    pub fn held_file(&self, model_id: &str, path: &str) -> Option<PathBuf> {
        let named = ModelDownloadSelection::Files(vec![path.to_string()]);
        Some(self.held(model_id, MAIN, &named)?.join(path))
    }

    /// **Forgets a file of the cache whose bytes turned out wrong** (an
    /// engine's own pin refused them): the blob and its snapshot entry go, so
    /// the next download fetches the file again. Other names of the bytes
    /// are their holders' to remove.
    pub fn forget_file_at(&self, model_id: &str, named: &str, path: &str) {
        let selection = ModelDownloadSelection::Files(vec![path.to_string()]);
        let Some(snapshot) = self.held(model_id, named, &selection) else {
            return;
        };
        let entry = snapshot.join(path);
        if let Ok(blob) = std::fs::canonicalize(&entry) {
            let _ = std::fs::remove_file(blob);
        }
        let _ = std::fs::remove_file(entry);
    }

    /// The cache's answer to a download the hub did not answer, said in the
    /// log.
    fn held_without_the_hub(
        &self,
        model_id: &str,
        named: &str,
        selection: &ModelDownloadSelection,
    ) -> Option<PathBuf> {
        let held = self.held(model_id, named, selection)?;
        warn!(
            model_id = %model_id,
            path = %held.display(),
            "the hub does not answer; the model is taken from the cache"
        );
        Some(held)
    }

    /// **What the cache holds of a selection**: the snapshot of the commit
    /// (the one a branch's `refs/` entry names, or the commit asked for),
    /// where the selection finds its files in it (every part of a
    /// split GGUF). A selection of named files is proved by the files; a
    /// directory is believed where it holds a file, and its engine names
    /// what it lacks. "Every file of the repository" is the hub's to list,
    /// so it is not answered here: the snapshot may hold a narrower
    /// selection of the same commit.
    fn held(
        &self,
        model_id: &str,
        named: &str,
        selection: &ModelDownloadSelection,
    ) -> Option<PathBuf> {
        if matches!(selection, ModelDownloadSelection::All) {
            return None;
        }
        let repo_dir = self.repo_dir(model_id);
        let commit = if is_commit(named) {
            named.to_string()
        } else {
            std::fs::read_to_string(repo_dir.join("refs").join(named)).ok()?
        };
        let commit = commit.trim();
        if !is_commit(commit) {
            return None;
        }
        let snapshot = repo_dir.join("snapshots").join(commit);
        let mut listed = Vec::new();
        list_files(&snapshot, "", &mut listed);
        listed.sort();
        let listed: Vec<&str> = listed.iter().map(String::as_str).collect();
        let chosen = chosen_paths(&listed, selection).ok()?;
        if let Some((_, count)) = split_gguf(chosen[0]) {
            if count.parse::<usize>().ok() != Some(chosen.len()) {
                return None;
            }
        }
        Some(answer(&snapshot, selection, chosen[0]))
    }
}

/// Why the hub named no revision: it did not answer (no network, a busy or
/// failing server), or it answered and what it said is the answer.
enum Unanswered {
    Silent(String),
    Refused(String),
}

/// Where a selection's files are: the file of a GGUF selection, the snapshot
/// directory otherwise.
fn answer(snapshot: &Path, selection: &ModelDownloadSelection, first: &str) -> PathBuf {
    match selection {
        ModelDownloadSelection::All
        | ModelDownloadSelection::Files(_)
        | ModelDownloadSelection::Under(_) => snapshot.to_path_buf(),
        ModelDownloadSelection::ExactFile(_) | ModelDownloadSelection::GgufQuantization(_) => {
            snapshot.join(first)
        }
    }
}

/// **The paths a selection takes of a repository's listing**, never none: a
/// selection that asks for what the listing lacks is refused by name. A
/// quantization takes one GGUF, with every part of a split one.
fn chosen_paths<'a>(
    listed: &[&'a str],
    selection: &ModelDownloadSelection,
) -> Result<Vec<&'a str>, String> {
    let mut chosen: Vec<&str> = listed
        .iter()
        .copied()
        .filter(|path| selected_hf_path(path, selection))
        .collect();
    if let ModelDownloadSelection::GgufQuantization(_) = selection {
        chosen.sort_unstable();
        if let Some(first) = chosen.first().copied() {
            chosen.retain(|path| same_gguf(first, path));
        }
    }
    let missing = match selection {
        ModelDownloadSelection::Files(files) => files
            .iter()
            .find(|file| !chosen.contains(&file.as_str()))
            .map(|file| format!("HF repo does not contain selected file '{file}'")),
        ModelDownloadSelection::Under(directories) => directories
            .iter()
            .find(|directory| !chosen.iter().any(|path| lies_under(path, directory)))
            .map(|directory| format!("HF repo has no file under '{directory}'")),
        ModelDownloadSelection::All if chosen.is_empty() => {
            Some("HF repo has no supported model files".to_string())
        }
        ModelDownloadSelection::ExactFile(file) if chosen.is_empty() => {
            Some(format!("HF repo does not contain selected file '{file}'"))
        }
        ModelDownloadSelection::GgufQuantization(quant) if chosen.is_empty() => Some(format!(
            "HF repo has no GGUF file matching quantization '{quant}'"
        )),
        _ => None,
    };
    match missing {
        Some(missing) => Err(missing),
        None if chosen.is_empty() => Err("the selection names no file".to_string()),
        None => Ok(chosen),
    }
}

/// The files of a snapshot by their repository paths (a link to a blob that
/// is there is a file; one whose blob is gone is not).
fn list_files(directory: &Path, prefix: &str, listed: &mut Vec<String>) {
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let path = entry.path();
        if path.is_dir() {
            list_files(&path, &format!("{prefix}{name}/"), listed);
        } else if path.is_file() {
            listed.push(format!("{prefix}{name}"));
        }
    }
}

impl ModelStore {
    /// **A download whose progress a deploy's window shows**: every embedded
    /// engine fetches its repository through this one call. `tag` names the
    /// engine in the lines (`[stt]`, `[tts]`).
    pub async fn fetch_to_log(
        &self,
        model_id: &str,
        hf_token: Option<&str>,
        selection: ModelDownloadSelection,
        log: Option<&crate::services::deploy::LogSink>,
        tag: &str,
    ) -> Result<PathBuf, String> {
        self.fetch_at_to_log(model_id, MAIN, hf_token, selection, log, tag)
            .await
    }

    /// The same for a revision the caller names (a commit an engine pins).
    pub async fn fetch_at_to_log(
        &self,
        model_id: &str,
        named: &str,
        hf_token: Option<&str>,
        selection: ModelDownloadSelection,
        log: Option<&crate::services::deploy::LogSink>,
        tag: &str,
    ) -> Result<PathBuf, String> {
        if let Some(log) = log {
            log.phase("download-model", &format!("[{tag}] downloading {model_id}"));
        }
        let (progress_tx, mut progress_rx) = mpsc::channel::<DownloadProgress>(128);
        let window = log.cloned();
        let tag = tag.to_string();
        let shown = tokio::spawn(async move {
            while let Some(progress) = progress_rx.recv().await {
                if let Some(window) = &window {
                    window.progress(
                        "download-model",
                        progress.percent.round().clamp(0.0, 100.0) as u8,
                        &format!("[{tag}] {} {:.1}%", progress.file_name, progress.percent),
                    );
                }
            }
        });
        let fetched = self
            .download_at(model_id, named, hf_token, progress_tx, selection)
            .await;
        let _ = shown.await;
        fetched
    }

    /// `<endpoint>/<org>/<name>/resolve/<commit>/<path>`, each part of the
    /// path a segment of its own: a `#`, `?` or `%` in a file's name is the
    /// name, never the URL's.
    fn resolve_url(
        &self,
        model_id: &str,
        commit: &str,
        path: &str,
    ) -> Result<reqwest::Url, String> {
        let mut url = reqwest::Url::parse(&self.endpoint)
            .map_err(|e| format!("invalid hub endpoint {}: {e}", self.endpoint))?;
        url.path_segments_mut()
            .map_err(|()| format!("invalid hub endpoint {}", self.endpoint))?
            .pop_if_empty()
            .extend(model_id.split('/'))
            .push("resolve")
            .push(commit)
            .extend(path.split('/'));
        Ok(url)
    }
}

/// The lock of one blob, held until dropped: this process's own turn, and on
/// a system with `flock` the hub's lock file
/// (`.locks/models--<org>--<name>/<etag>.lock`), which the hub's own library
/// takes for the same blob.
struct BlobLock {
    _turn: tokio::sync::OwnedMutexGuard<()>,
    _file: Option<std::fs::File>,
}

/// Waits for a blob's lock. The wait is a poll, so a deploy that is dropped
/// while another process downloads the blob leaves nothing waiting behind it.
/// A lock file that cannot be opened (its directory is still an engine
/// container's root's) leaves this process's own turn alone: the download
/// says what it cannot write.
async fn lock_blob(base_dir: &Path, model_id: &str, blob_name: &str) -> BlobLock {
    static TURNS: std::sync::Mutex<
        Option<std::collections::HashMap<PathBuf, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::Mutex::new(None);
    let path = base_dir
        .join(".locks")
        .join(format!("models--{}", model_id.replace('/', "--")))
        .join(format!("{blob_name}.lock"));
    let turn = TURNS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get_or_insert_with(Default::default)
        .entry(path.clone())
        .or_default()
        .clone();
    let turn = turn.lock_owned().await;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        // A lock file an engine's container left as its root is locked as it
        // is.
        .or_else(|_| std::fs::File::open(&path));
    let file = match file {
        Ok(file) => {
            while !try_lock_exclusive(&file) {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            Some(file)
        }
        Err(e) => {
            warn!(lock = %path.display(), "no hub lock for the blob: {e}");
            None
        }
    };
    BlobLock {
        _turn: turn,
        _file: file,
    }
}

/// Takes the lock the hub's library takes with `flock`, where it is free;
/// closing the file gives it back. A file system without `flock` has no lock
/// to wait for.
#[cfg(unix)]
fn try_lock_exclusive(file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    // SAFETY: `flock` on a descriptor this function borrows for the call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return true;
    }
    let refused = std::io::Error::last_os_error();
    !matches!(
        refused.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
    )
}

/// A system without `flock` has this process's own turn alone.
#[cfg(not(unix))]
fn try_lock_exclusive(_file: &std::fs::File) -> bool {
    true
}

/// Downloads one file to `<blob>.incomplete`, resuming what an interrupted
/// download left, and gives it the blob's name once its length (and, for a
/// large file, its SHA-256) is what the hub named.
async fn fetch_blob(
    client: &reqwest::Client,
    url: reqwest::Url,
    hf_token: Option<&str>,
    model_id: &str,
    sibling: &Sibling,
    blob: &Path,
    progress_tx: &mpsc::Sender<DownloadProgress>,
) -> Result<(), String> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

    let file_name = sibling.rfilename.as_str();
    let mut partial = blob.as_os_str().to_owned();
    partial.push(".incomplete");
    let partial = PathBuf::from(partial);
    let mut have = partial.metadata().map(|meta| meta.len()).unwrap_or(0);
    if sibling.size.is_some_and(|size| have > size) {
        have = 0;
    }

    if sibling.size != Some(have) || have == 0 {
        info!(file = %file_name, size = ?sibling.size, resume_from = have, "downloading model file");
        let mut request = client.get(url).header("User-Agent", USER_AGENT);
        if let Some(token) = hf_token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        if have > 0 {
            request = request.header("Range", format!("bytes={have}-"));
        }
        let response = request
            .send()
            .await
            .map_err(|e| format!("Download failed for {file_name}: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Download of {file_name} answered {status}"));
        }
        // A server that ignores the range sends the whole file again.
        let resumed = have > 0 && status == reqwest::StatusCode::PARTIAL_CONTENT;
        if !resumed {
            have = 0;
        }
        let total = sibling
            .size
            .or_else(|| response.content_length().map(|rest| rest + have))
            .unwrap_or(0);
        let mut options = tokio::fs::OpenOptions::new();
        options.create(true).write(true).append(resumed).truncate(!resumed);
        #[cfg(unix)]
        options.mode(OWNER_ALONE_WRITES);
        let mut file = options
            .open(&partial)
            .await
            .map_err(|e| format!("Cannot open {}: {e}", partial.display()))?;
        let mut stream = response.bytes_stream();
        let mut last_report = have;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("Download stream error for {file_name}: {e}"))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("Write error for {file_name}: {e}"))?;
            have += chunk.len() as u64;
            // One report a megabyte, and one at the end.
            if have - last_report >= 1_048_576 || have == total {
                last_report = have;
                let percent = if total > 0 {
                    (have as f32 / total as f32) * 100.0
                } else {
                    0.0
                };
                let _ = progress_tx
                    .send(DownloadProgress {
                        model_id: model_id.to_string(),
                        file_name: file_name.to_string(),
                        bytes_downloaded: have,
                        bytes_total: total,
                        percent,
                    })
                    .await;
            }
        }
        file.flush()
            .await
            .map_err(|e| format!("Flush error for {file_name}: {e}"))?;
    }

    if let Some(size) = sibling.size {
        if have != size {
            return Err(format!(
                "Download of {file_name} ended at {have} of {size} bytes"
            ));
        }
    }
    owner_alone_writes(&partial).map_err(|e| format!("Cannot close {file_name}: {e}"))?;
    if let Some(large) = &sibling.lfs {
        let hashed = partial.clone();
        let digest = tokio::task::spawn_blocking(move || sha256_of(&hashed))
            .await
            .map_err(|e| format!("Hash task for {file_name}: {e}"))?
            .map_err(|e| format!("Cannot hash {file_name}: {e}"))?;
        if !digest.eq_ignore_ascii_case(&large.sha256) {
            let _ = std::fs::remove_file(&partial);
            return Err(format!(
                "Download of {file_name} does not match the SHA-256 the hub names"
            ));
        }
    }
    std::fs::rename(&partial, blob).map_err(|e| format!("Cannot place {file_name}: {e}"))
}

/// The mode of a blob. A system whose users have a group each creates files
/// their group may write; an engine that takes a blob as one more name of its
/// bytes (TentaForge) does so only where nobody but the owner may write them,
/// and copies the file otherwise.
#[cfg(unix)]
const OWNER_ALONE_WRITES: u32 = 0o644;

/// Takes the write bits of the group and of everybody off a file this store
/// wrote (one it began under another mode and resumes).
#[cfg(unix)]
fn owner_alone_writes(file: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(file)?.permissions().mode() & 0o7777;
    if mode & 0o022 == 0 {
        return Ok(());
    }
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode & !0o022))
}

/// A system without modes has nothing to take off.
#[cfg(not(unix))]
fn owner_alone_writes(_file: &Path) -> std::io::Result<()> {
    Ok(())
}

pub(crate) fn sha256_of(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Makes `snapshots/<commit>/<path>` the hub's link to `blobs/<blob_name>`. A
/// path that is there already is kept.
fn link_snapshot(
    repo_dir: &Path,
    commit: &str,
    path: &str,
    blob_name: &str,
) -> std::io::Result<()> {
    let pointer = repo_dir.join("snapshots").join(commit).join(path);
    if std::fs::symlink_metadata(&pointer).is_ok() {
        return Ok(());
    }
    if let Some(parent) = pointer.parent() {
        std::fs::create_dir_all(parent)?;
    }
    place_link(
        &repo_dir.join("blobs").join(blob_name),
        &pointer,
        path,
        blob_name,
    )
}

/// The hub's relative link, valid wherever the cache is mounted. A system that
/// refuses links (an iOS sandbox; Windows, where none is tried) gets the next
/// best name of the same bytes, a hard link and then a copy, as the hub's own
/// tools do there. A name another writer placed meanwhile is kept: nothing is
/// ever written through it.
fn place_link(blob: &Path, pointer: &Path, path: &str, blob_name: &str) -> std::io::Result<()> {
    use std::io::ErrorKind::AlreadyExists;
    // From `snapshots/<commit>/<path's directories>` up to the repository.
    let up = "../".repeat(2 + path.matches('/').count());
    // A name that is there already is the answer, whoever placed it.
    let or_kept = |tried: std::io::Result<()>| match tried {
        Err(refused) if refused.kind() == AlreadyExists => Ok(()),
        other => other,
    };
    if or_kept(symlink(&format!("{up}blobs/{blob_name}"), pointer)).is_ok()
        || or_kept(std::fs::hard_link(blob, pointer)).is_ok()
    {
        return Ok(());
    }
    // A copy is whole or absent: written beside the name, then renamed.
    let partial = pointer.with_extension("incomplete-copy");
    std::fs::copy(blob, &partial)
        .and_then(|_| std::fs::rename(&partial, pointer))
        .inspect_err(|_| drop(std::fs::remove_file(&partial)))
}

#[cfg(unix)]
fn symlink(relative: &str, pointer: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(relative, pointer)
}


/// No link elsewhere: a Linux container that is given the models root of a
/// Windows host cannot follow a Windows link, and a hard link is a file to
/// everyone.
#[cfg(not(unix))]
fn symlink(_relative: &str, _pointer: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// A full commit id, as against a branch's name.
fn is_commit(named: &str) -> bool {
    named.len() == 40 && is_hex(named)
}

/// A branch's or a commit's name as a download may ask it: one path segment
/// of the characters such names are made of.
fn valid_revision(named: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    !named.is_empty() && named != "." && named != ".." && named.chars().all(plain)
}

/// **One more name of a cache file's bytes**, for an engine that reads its
/// files by names of its own: `to` becomes a hard link of the blob behind
/// `file` (the cache's link is followed first), and a copy where the system
/// gives no link. A file at `to` is replaced.
pub(crate) fn second_name(file: &Path, to: &Path) -> std::io::Result<()> {
    name_at(file, to, true)
}

/// **A copy of a cache file under an engine's own name**, for a file the
/// engine writes afterwards: the cache's bytes stay as they are.
pub(crate) fn own_copy(file: &Path, to: &Path) -> std::io::Result<()> {
    name_at(file, to, false)
}

/// The name is made beside `to` and takes its place in one step. Nothing is
/// ever copied onto `to` itself: `to` may already be a name of the blob (two
/// deploys of one engine at once), and a copy onto it would empty the blob.
fn name_at(file: &Path, to: &Path, shared: bool) -> std::io::Result<()> {
    static TURN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let blob = std::fs::canonicalize(file)?;
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let turn = TURN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut beside = to.as_os_str().to_owned();
    beside.push(format!(".{}-{turn}.naming", std::process::id()));
    let beside = PathBuf::from(beside);
    let _ = std::fs::remove_file(&beside);
    if !shared || std::fs::hard_link(&blob, &beside).is_err() {
        std::fs::copy(&blob, &beside)?;
    }
    let placed = std::fs::rename(&beside, to);
    // A rename onto another name of the same bytes does nothing and leaves
    // the name it was given.
    let _ = std::fs::remove_file(&beside);
    placed
}

fn is_hex(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// `<stem>-00001-of-00003.gguf` → `<stem>` and `00003`: the parts of one split
/// GGUF share both.
fn split_gguf(path: &str) -> Option<(&str, &str)> {
    let stem = path.strip_suffix(".gguf")?;
    let (rest, count) = stem.rsplit_once("-of-")?;
    let (stem, part) = rest.rsplit_once('-')?;
    let digits = |text: &str| text.len() == 5 && text.bytes().all(|byte| byte.is_ascii_digit());
    (digits(part) && digits(count)).then_some((stem, count))
}

/// Whether `other` is `first` itself or another part of the same split GGUF.
fn same_gguf(first: &str, other: &str) -> bool {
    first == other || split_gguf(first).is_some_and(|set| split_gguf(other) == Some(set))
}

fn selected_hf_path(path: &str, selection: &ModelDownloadSelection) -> bool {
    if !valid_hf_relative_path(path) {
        return false;
    }
    match selection {
        ModelDownloadSelection::All => {
            path.ends_with(".safetensors")
                || path.ends_with(".gguf")
                || path.ends_with(".json")
                // The chat template of newer repos is a file of its own; the
                // prompt format is read from it.
                || path.ends_with(".jinja")
                || path.ends_with(".txt")
                || path.ends_with(".model")
                || path.ends_with(".tiktoken")
        }
        ModelDownloadSelection::Files(files) => files.iter().any(|file| file == path),
        ModelDownloadSelection::Under(directories) => directories
            .iter()
            .any(|directory| lies_under(path, directory)),
        ModelDownloadSelection::ExactFile(file) => {
            valid_hf_relative_path(file) && path == file && path.ends_with(".gguf")
        }
        ModelDownloadSelection::GgufQuantization(quant) => {
            let path_lc = path.to_ascii_lowercase();
            path_lc.ends_with(".gguf") && path_lc.contains(&quant.to_ascii_lowercase())
        }
    }
}

/// Whether a repository path lies in a directory of the repository, at any
/// depth.
fn lies_under(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory.trim_end_matches('/'))
        .is_some_and(|rest| rest.starts_with('/'))
}

pub fn valid_hf_relative_path(path: &str) -> bool {
    let trimmed = path.trim();
    !trimmed.is_empty()
        && !trimmed.starts_with('/')
        && !trimmed.starts_with('\\')
        && !trimmed.contains('\\')
        // A colon is a drive or a stream on Windows: `C:x` leaves the cache.
        && !trimmed.contains(':')
        && !trimmed
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn store_at(dir: &Path, server: &MockServer) -> ModelStore {
        ModelStore {
            base_dir: dir.to_path_buf(),
            endpoint: server.uri(),
        }
    }

    fn hex_sha256(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// A repository with a large GGUF in two parts, another quantization, a
    /// small configuration file and a file in a directory.
    async fn repository(server: &MockServer, weights: &[u8]) {
        let large = hex_sha256(weights);
        let siblings = serde_json::json!({
            "sha": COMMIT,
            "siblings": [
                {"rfilename": "config.json", "size": 2, "blobId": "aa11"},
                {"rfilename": "1_Pooling/config.json", "size": 3, "blobId": "bb22"},
                {"rfilename": "model-Q4_K_M-00001-of-00002.gguf", "size": weights.len(),
                 "blobId": "cc33", "lfs": {"sha256": large, "size": weights.len()}},
                {"rfilename": "model-Q4_K_M-00002-of-00002.gguf", "size": 4, "blobId": "dd44"},
                {"rfilename": "model-Q8_0.gguf", "size": 5, "blobId": "ee55"},
                {"rfilename": "README.md", "size": 6, "blobId": "ff66"},
            ]
        });
        Mock::given(method("GET"))
            .and(path("/api/models/org/name/revision/main"))
            .and(query_param("blobs", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(siblings))
            .mount(server)
            .await;
        for (file, body) in [
            ("config.json", b"{}".to_vec()),
            ("1_Pooling/config.json", b"{ }".to_vec()),
            ("model-Q4_K_M-00001-of-00002.gguf", weights.to_vec()),
            ("model-Q4_K_M-00002-of-00002.gguf", b"part".to_vec()),
            ("model-Q8_0.gguf", b"eight".to_vec()),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/org/name/resolve/{COMMIT}/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
                .mount(server)
                .await;
        }
    }

    fn progress() -> mpsc::Sender<DownloadProgress> {
        let (sender, mut receiver) = mpsc::channel(64);
        tokio::spawn(async move { while receiver.recv().await.is_some() {} });
        sender
    }

    /// **A downloaded model lies in the hub's own cache layout**: the bytes
    /// under `blobs/<etag>` (the SHA-256 of a large file, the blob id of a
    /// small one), every repository path a relative link under
    /// `snapshots/<commit>/`, `refs/main` naming the commit. A split GGUF
    /// comes whole, a file in a directory is not skipped, and nothing the
    /// cache holds already is asked of the hub again.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_download_lands_in_the_hubs_cache_layout_once() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let weights = vec![7_u8; 3_000_000];
        repository(&server, &weights).await;
        let store = store_at(dir.path(), &server);

        let gguf = store
            .download_model_selection(
                "org/name",
                None,
                progress(),
                ModelDownloadSelection::GgufQuantization("q4_k_m".into()),
            )
            .await
            .unwrap();
        let repo = dir.path().join("models--org--name");
        let snapshot = repo.join("snapshots").join(COMMIT);
        assert_eq!(gguf, snapshot.join("model-Q4_K_M-00001-of-00002.gguf"));
        assert_eq!(std::fs::read(&gguf).unwrap(), weights);
        assert_eq!(
            std::fs::read_link(&gguf).unwrap(),
            PathBuf::from(format!("../../blobs/{}", hex_sha256(&weights)))
        );
        assert_eq!(
            std::fs::read(snapshot.join("model-Q4_K_M-00002-of-00002.gguf")).unwrap(),
            b"part",
            "the second part of a split GGUF comes with the first"
        );
        assert!(!snapshot.join("model-Q8_0.gguf").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("refs/main")).unwrap(),
            COMMIT
        );

        // The whole repository next: the two GGUF parts are in the cache.
        let fetched_before = server.received_requests().await.unwrap().len();
        let all = store
            .download_model("org/name", None, progress())
            .await
            .unwrap();
        assert_eq!(all, snapshot);
        assert_eq!(
            std::fs::read_link(snapshot.join("1_Pooling/config.json")).unwrap(),
            PathBuf::from("../../../blobs/bb22"),
            "a file in a directory is fetched and linked from its depth"
        );
        assert!(!snapshot.join("README.md").exists());
        let asked: Vec<String> = server.received_requests().await.unwrap()[fetched_before..]
            .iter()
            .map(|request| request.url.path().to_string())
            .collect();
        assert!(
            !asked.iter().any(|path| path.contains("Q4_K_M")),
            "a file the cache holds is not downloaded again: {asked:?}"
        );
        assert_eq!(
            asked.len(),
            4,
            "the revision and three new files: {asked:?}"
        );
        let names = |directory: &Path| {
            let mut names: Vec<String> = std::fs::read_dir(directory)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let mut blobs = vec![
            "aa11".to_string(),
            "bb22".into(),
            "dd44".into(),
            "ee55".into(),
        ];
        blobs.push(hex_sha256(&weights));
        blobs.sort();
        assert_eq!(names(&repo.join("blobs")), blobs, "no partial file is left");
    }

    /// **A large file that is not the bytes the hub names never takes its
    /// place**, and a file the hub refuses fails the download instead of
    /// leaving a model without it.
    #[tokio::test]
    async fn a_file_that_fails_its_sha256_or_its_request_fails_the_download() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let named = hex_sha256(b"the bytes the hub names");
        Mock::given(method("GET"))
            .and(path("/api/models/org/name/revision/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": COMMIT,
                "siblings": [
                    {"rfilename": "model.gguf", "size": 5, "blobId": "cc33",
                     "lfs": {"sha256": named, "size": 5}},
                    {"rfilename": "gone.gguf", "size": 5, "blobId": "dd44"},
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/org/name/resolve/{COMMIT}/model.gguf")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"other".to_vec()))
            .mount(&server)
            .await;
        let store = store_at(dir.path(), &server);

        let refused = store
            .download_model_selection(
                "org/name",
                None,
                progress(),
                ModelDownloadSelection::ExactFile("model.gguf".into()),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("SHA-256"), "{refused}");
        let blobs = dir.path().join("models--org--name/blobs");
        assert_eq!(
            std::fs::read_dir(&blobs).unwrap().count(),
            0,
            "nothing is kept"
        );
        assert!(!dir.path().join("models--org--name/snapshots").exists());

        let refused = store
            .download_model_selection(
                "org/name",
                None,
                progress(),
                ModelDownloadSelection::ExactFile("gone.gguf".into()),
            )
            .await
            .unwrap_err();
        assert!(refused.contains("404"), "{refused}");
        assert!(!dir.path().join("models--org--name/refs").exists());
    }

    /// **An interrupted download goes on from where it stopped**, and the
    /// token is sent to the hub with every request that needs it.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_interrupted_download_resumes_and_carries_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let weights = b"0123456789".to_vec();
        Mock::given(method("GET"))
            .and(path("/api/models/org/name/revision/main"))
            .and(header("Authorization", "Bearer a-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": COMMIT,
                "siblings": [{"rfilename": "model.gguf", "size": 10, "blobId": "cc33",
                              "lfs": {"sha256": hex_sha256(&weights), "size": 10}}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/org/name/resolve/{COMMIT}/model.gguf")))
            .and(header("Authorization", "Bearer a-token"))
            .and(header("Range", "bytes=4-"))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(weights[4..].to_vec()))
            .mount(&server)
            .await;
        let blobs = dir.path().join("models--org--name/blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::write(
            blobs.join(format!("{}.incomplete", hex_sha256(&weights))),
            &weights[..4],
        )
        .unwrap();

        let file = store_at(dir.path(), &server)
            .download_model_selection(
                "org/name",
                Some("a-token"),
                progress(),
                ModelDownloadSelection::Files(vec!["model.gguf".into()]),
            )
            .await
            .unwrap()
            .join("model.gguf");
        assert_eq!(std::fs::read(file).unwrap(), weights);
    }

    /// **A file an engine pins to a commit lands in that commit's snapshot**,
    /// as the hub's own library keeps it: no branch is written for it, bytes
    /// an engine's pin refused are fetched again, and a node without the hub
    /// is answered from the snapshot.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_pinned_commits_file_lands_in_its_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let weights = b"pinned weights".to_vec();
        let pinned = "89abcdef0123456789abcdef0123456789abcdef";
        Mock::given(method("GET"))
            .and(path(format!("/api/models/org/name/revision/{pinned}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": pinned,
                "siblings": [{"rfilename": "onnx/model.onnx", "size": weights.len(),
                              "blobId": "cc33",
                              "lfs": {"sha256": hex_sha256(&weights), "size": weights.len()}}]
            })))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        // After its two answers the hub is a failing server.
        Mock::given(method("GET"))
            .and(path(format!("/api/models/org/name/revision/{pinned}")))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/org/name/resolve/{pinned}/onnx/model.onnx")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(weights.clone()))
            .expect(2)
            .mount(&server)
            .await;
        let store = store_at(dir.path(), &server);
        let named = || ModelDownloadSelection::Files(vec!["onnx/model.onnx".into()]);
        let snapshot = store
            .fetch_at_to_log("org/name", pinned, None, named(), None, "test")
            .await
            .unwrap();
        let repo = dir.path().join("models--org--name");
        assert_eq!(snapshot, repo.join("snapshots").join(pinned));
        assert_eq!(std::fs::read(snapshot.join("onnx/model.onnx")).unwrap(), weights);
        assert!(!repo.join("refs").exists(), "a commit is no branch");

        // Bytes an engine's pin refused are forgotten and fetched again.
        let blob = repo.join("blobs").join(hex_sha256(&weights));
        store.forget_file_at("org/name", pinned, "onnx/model.onnx");
        assert!(!blob.exists() && !snapshot.join("onnx/model.onnx").exists());
        store
            .fetch_at_to_log("org/name", pinned, None, named(), None, "test")
            .await
            .unwrap();
        assert_eq!(std::fs::read(&blob).unwrap(), weights);

        // A hub that does not answer: the commit's snapshot is the answer.
        let held = store
            .fetch_at_to_log("org/name", pinned, None, named(), None, "test")
            .await
            .unwrap();
        assert_eq!(held, snapshot);
        let refused = store
            .fetch_at_to_log("org/name", "a/branch", None, named(), None, "test")
            .await;
        assert!(refused.unwrap_err().contains("invalid revision"));
    }

    /// **An engine's own directory is laid out from the hub cache**: the
    /// required files and the optional ones the repository holds, the
    /// weights as names of their blobs and the small files as copies. An
    /// optional file the repository lacks is no error; a required one is.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_engines_directory_is_laid_out_from_the_hub_cache() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let files: [(&str, &[u8]); 3] = [
            ("model.safetensors", b"the weights"),
            ("config.json", b"{}"),
            ("voices/one.safetensors", b"a voice"),
        ];
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let siblings: Vec<_> = files
            .iter()
            .map(|(name, bytes)| {
                serde_json::json!({"rfilename": name, "size": bytes.len(),
                    "blobId": hex_sha256(bytes),
                    "lfs": {"sha256": hex_sha256(bytes), "size": bytes.len()}})
            })
            .collect();
        Mock::given(method("GET"))
            .and(path("/api/models/org/name/revision/main"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"sha": commit, "siblings": siblings})),
            )
            .mount(&server)
            .await;
        for (name, bytes) in files {
            Mock::given(method("GET"))
                .and(path(format!("/org/name/resolve/{commit}/{name}")))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
                .expect(1)
                .mount(&server)
                .await;
        }
        let store = store_at(dir.path(), &server);
        let own = dir.path().join("engine/org_name");
        let optional = ["voices/one.safetensors", "voices/absent.safetensors"];
        let lay_out = |required: &'static [&'static str]| {
            let (store, own) = (&store, &own);
            async move { store.lay_out("org/name", required, &optional, own, None, "test").await }
        };
        lay_out(&["model.safetensors", "config.json"]).await.unwrap();

        let blobs = dir.path().join("models--org--name/blobs");
        let inode = |path: PathBuf| std::fs::metadata(path).unwrap().ino();
        for (name, bytes) in files {
            assert_eq!(std::fs::read(own.join(name)).unwrap(), bytes, "{name}");
            let shared = inode(own.join(name)) == inode(blobs.join(hex_sha256(bytes)));
            assert_eq!(shared, name.ends_with(".safetensors"), "{name}");
        }
        assert!(!own.join("voices/absent.safetensors").exists());

        // Laid out again, nothing is fetched again (each file was served once).
        lay_out(&["model.safetensors", "config.json"]).await.unwrap();
        let missing = lay_out(&["model.safetensors", "tokenizer.json"]).await;
        assert!(missing.unwrap_err().contains("tokenizer.json"));
    }

    /// A revision is one plain name: nothing of a URL's or a path's syntax.
    #[test]
    fn a_revision_is_one_plain_name() {
        for named in ["main", "v1.0", "refs-pr-3", "89abcdef0123456789abcdef0123456789abcdef"] {
            assert!(valid_revision(named), "{named}");
        }
        for odd in ["a/branch", "main?download=true", "main#x", "a b", "..", ".", "", "%2e"] {
            assert!(!valid_revision(odd), "{odd}");
        }
    }

    /// **An engine's own name for a cache file never costs the cache its
    /// bytes.** The name is a second name of the blob; named again where it
    /// is the blob's already (two deploys at once end there), the blob is
    /// whole and nothing is left beside it; a copy is a file of its own.
    #[cfg(unix)]
    #[test]
    fn an_engines_own_name_leaves_the_blob_whole() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let weights = b"the weights".to_vec();
        let blob = dir.path().join("models--org--name/blobs/aa11");
        let entry = dir.path().join("models--org--name/snapshots/c0/onnx/model.onnx");
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&blob, &weights).unwrap();
        std::os::unix::fs::symlink("../../../blobs/aa11", &entry).unwrap();
        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();

        let own = dir.path().join("vision/model.onnx");
        second_name(&entry, &own).unwrap();
        assert_eq!(inode(&own), inode(&blob));
        second_name(&entry, &own).unwrap();
        assert_eq!(std::fs::read(&blob).unwrap(), weights);
        assert_eq!(inode(&own), inode(&blob));

        let stale = dir.path().join("vision/stale.onnx");
        std::fs::write(&stale, b"x").unwrap();
        second_name(&entry, &stale).unwrap();
        assert_eq!(inode(&stale), inode(&blob));

        let copy = dir.path().join("vision/copy.onnx");
        own_copy(&entry, &copy).unwrap();
        own_copy(&entry, &own).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), weights);
        assert_ne!(inode(&copy), inode(&blob));
        assert_ne!(inode(&own), inode(&blob));
        assert_eq!(std::fs::read(&blob).unwrap(), weights);

        let mut names: Vec<_> = std::fs::read_dir(dir.path().join("vision"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["copy.onnx", "model.onnx", "stale.onnx"]);
    }

    /// **A blob is its owner's alone to write**, whatever mode the system
    /// gives a new file and whatever mode an interrupted download was begun
    /// under: an engine that shares a blob's bytes by a second name asks it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_blob_is_its_owners_alone_to_write() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let weights = vec![7u8; 4096];
        repository(&server, &weights).await;
        let begun = b"0123456789".to_vec();
        Mock::given(method("GET"))
            .and(path("/api/models/org/begun/revision/main"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "sha": COMMIT,
                "siblings": [{"rfilename": "model.gguf", "size": 10, "blobId": "cc33",
                              "lfs": {"sha256": hex_sha256(&begun), "size": 10}}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/org/begun/resolve/{COMMIT}/model.gguf")))
            .respond_with(ResponseTemplate::new(206).set_body_bytes(begun[4..].to_vec()))
            .mount(&server)
            .await;
        let blobs = dir.path().join("models--org--begun/blobs");
        std::fs::create_dir_all(&blobs).unwrap();
        let partial = blobs.join(format!("{}.incomplete", hex_sha256(&begun)));
        std::fs::write(&partial, &begun[..4]).unwrap();
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o666)).unwrap();

        // The mask of a system whose users have a group each, for this fetch.
        // SAFETY: `umask` only swaps the process's file mode mask.
        let mask = unsafe { libc::umask(0o002) };
        let store = store_at(dir.path(), &server);
        let fetched = store
            .download_model_selection(
                "org/name",
                None,
                progress(),
                ModelDownloadSelection::Files(vec![
                    "config.json".into(),
                    "model-Q4_K_M-00001-of-00002.gguf".into(),
                ]),
            )
            .await;
        let resumed = store
            .download_model_selection(
                "org/begun",
                None,
                progress(),
                ModelDownloadSelection::Files(vec!["model.gguf".into()]),
            )
            .await;
        // SAFETY: as above; the mask the process had is put back.
        unsafe { libc::umask(mask) };

        let mut seen = 0;
        for snapshot in [fetched.unwrap(), resumed.unwrap()] {
            let blobs = snapshot.parent().unwrap().parent().unwrap().join("blobs");
            for blob in std::fs::read_dir(blobs).unwrap().flatten() {
                let mode = blob.metadata().unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o644, "{:?}", blob.path());
                seen += 1;
            }
        }
        assert!(seen >= 3);
    }

    /// The real hub: a voice of a public repository (one small file the hub
    /// keeps in git, one large file it keeps in large-file storage, both in
    /// directories) lands in the layout the hub's own tools read.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "needs the network: downloads 60 MB from the hub"]
    async fn a_real_repository_lands_in_the_hubs_cache_layout() {
        let dir = tempfile::tempdir().unwrap();
        let voice = "pl/pl_PL/darkman/medium/pl_PL-darkman-medium.onnx";
        let snapshot = ModelStore::new(dir.path().to_path_buf())
            .download_model_selection(
                "rhasspy/piper-voices",
                None,
                progress(),
                ModelDownloadSelection::Files(vec![voice.to_string(), format!("{voice}.json")]),
            )
            .await
            .unwrap();
        let repo = dir.path().join("models--rhasspy--piper-voices");
        assert!(snapshot.starts_with(repo.join("snapshots")));
        let large = std::fs::read_link(snapshot.join(voice)).unwrap();
        let name = large.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(
            name.len(),
            64,
            "a large file's blob is named by its SHA-256"
        );
        assert_eq!(sha256_of(&snapshot.join(voice)).unwrap(), name);
        let small = std::fs::read_link(snapshot.join(format!("{voice}.json"))).unwrap();
        assert_eq!(
            small.file_name().unwrap().len(),
            40,
            "a small file's blob is named by its git id"
        );
        let commit = std::fs::read_to_string(repo.join("refs/main")).unwrap();
        assert_eq!(snapshot.file_name().unwrap().to_string_lossy(), commit);
        println!(
            "LIVE_STORE {} {} B",
            snapshot.display(),
            std::fs::metadata(snapshot.join(voice)).unwrap().len()
        );
    }

    #[test]
    fn exact_file_selection_accepts_only_selected_gguf() {
        let selection = ModelDownloadSelection::ExactFile("model-Q4_K_M.gguf".to_string());
        assert!(selected_hf_path("model-Q4_K_M.gguf", &selection));
        assert!(!selected_hf_path("model-Q4_K_S.gguf", &selection));
        assert!(!selected_hf_path("config.json", &selection));
    }

    #[test]
    fn quantization_selection_matches_one_gguf_family() {
        let selection = ModelDownloadSelection::GgufQuantization("Q4_K_M".to_string());
        assert!(selected_hf_path("repo/model-Q4_K_M.gguf", &selection));
        assert!(!selected_hf_path("repo/model-Q4_K_S.gguf", &selection));
        assert!(!selected_hf_path(
            "repo/model-Q4_K_M.safetensors",
            &selection
        ));
    }

    #[test]
    fn the_parts_of_one_split_gguf_are_one_file() {
        assert!(same_gguf("m-00001-of-00003.gguf", "m-00003-of-00003.gguf"));
        assert!(same_gguf("m.gguf", "m.gguf"));
        assert!(!same_gguf("m-00001-of-00003.gguf", "n-00001-of-00003.gguf"));
        assert!(!same_gguf("m-00001-of-00003.gguf", "m-00001-of-00002.gguf"));
        assert!(!same_gguf("m-Q4_K_M.gguf", "m-Q4_K_M-fixed.gguf"));
    }

    #[test]
    fn hf_relative_path_rejects_traversal() {
        assert!(valid_hf_relative_path("nested/model.gguf"));
        assert!(!valid_hf_relative_path("../model.gguf"));
        assert!(!valid_hf_relative_path("nested/../model.gguf"));
        assert!(!valid_hf_relative_path("/tmp/model.gguf"));
        assert!(!valid_hf_relative_path("nested\\model.gguf"));
        assert!(!valid_hf_relative_path("C:model.gguf"));
    }

    /// **Whole directories of a repository come with every file in them**,
    /// of any kind, and nothing beside them; a directory the repository lacks
    /// fails the download.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_files_under_a_directory_come_whole() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        repository(&server, b"unused").await;
        let store = store_at(dir.path(), &server);
        let under = |names: &[&str]| {
            ModelDownloadSelection::Under(names.iter().map(|name| name.to_string()).collect())
        };
        let snapshot = store
            .fetch_to_log("org/name", None, under(&["1_Pooling"]), None, "test")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(snapshot.join("1_Pooling/config.json")).unwrap(),
            b"{ }"
        );
        assert!(!snapshot.join("config.json").exists(), "only the directory");
        assert_eq!(server.received_requests().await.unwrap().len(), 2);

        let lacking = store
            .fetch_to_log(
                "org/name",
                None,
                under(&["1_Pooling", "1_Pool"]),
                None,
                "test",
            )
            .await;
        assert_eq!(lacking.unwrap_err(), "HF repo has no file under '1_Pool'");
    }

    /// **A hub that does not answer is no reason to refuse what the cache
    /// holds**: the same snapshot and the same file are named, a split GGUF
    /// only whole. What the cache lacks is still refused, and a hub that
    /// answers "no" is believed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_node_without_the_hub_is_answered_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        repository(&server, b"weights").await;
        let store = store_at(dir.path(), &server);
        let files = |names: &[&str]| {
            ModelDownloadSelection::Files(names.iter().map(|name| name.to_string()).collect())
        };
        let quantization = |name: &str| ModelDownloadSelection::GgufQuantization(name.to_string());
        let fetch = |store: &ModelStore, selection| {
            let store = store.clone();
            async move {
                store
                    .download_model_selection("org/name", None, progress(), selection)
                    .await
            }
        };
        let snapshot = fetch(&store, files(&["config.json"])).await.unwrap();
        let split = fetch(&store, quantization("Q4_K_M")).await.unwrap();
        assert_eq!(
            store.listing("org/name", None).await.unwrap(),
            [
                "config.json",
                "1_Pooling/config.json",
                "model-Q4_K_M-00001-of-00002.gguf",
                "model-Q4_K_M-00002-of-00002.gguf",
                "model-Q8_0.gguf",
                "README.md"
            ]
        );
        // what is held is named without a request
        let asked = server.received_requests().await.unwrap().len();
        assert_eq!(
            store.held_file("org/name", "config.json"),
            Some(snapshot.join("config.json"))
        );
        assert_eq!(store.held_file("org/name", "1_Pooling/config.json"), None);
        assert_eq!(store.held_file("org/other", "config.json"), None);
        assert_eq!(server.received_requests().await.unwrap().len(), asked);

        // a busy hub, then no hub at all
        let busy = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&busy)
            .await;
        let gone = ModelStore {
            base_dir: dir.path().to_path_buf(),
            endpoint: "http://127.0.0.1:9".to_string(),
        };
        for offline in [store_at(dir.path(), &busy), gone] {
            assert_eq!(fetch(&offline, files(&["config.json"])).await, Ok(snapshot.clone()));
            assert_eq!(fetch(&offline, quantization("Q4_K_M")).await, Ok(split.clone()));
            // every file of a repository is the hub's to list
            assert!(fetch(&offline, ModelDownloadSelection::All).await.is_err());
            assert!(fetch(&offline, files(&["config.json", "1_Pooling/config.json"]))
                .await
                .is_err());
            assert!(fetch(&offline, quantization("Q8_0")).await.is_err());
        }

        // a split GGUF that lost a part is not one
        std::fs::remove_file(snapshot.join("model-Q4_K_M-00002-of-00002.gguf")).unwrap();
        assert!(fetch(&store_at(dir.path(), &busy), quantization("Q4_K_M"))
            .await
            .is_err());

        // a hub that answers "no" is believed, whatever the cache holds
        let refusing = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&refusing)
            .await;
        assert_eq!(
            fetch(&store_at(dir.path(), &refusing), files(&["config.json"])).await,
            Err("HF API returned 404 Not Found".to_string())
        );
    }

    /// A file's name is a segment of the URL, whatever characters it holds.
    #[test]
    fn a_files_name_is_one_segment_of_its_url() {
        let store = ModelStore {
            base_dir: PathBuf::from("unused"),
            endpoint: "https://hub.example/".to_string(),
        };
        let url = store
            .resolve_url("org/name", COMMIT, "dir/a#b ?.json")
            .unwrap();
        assert_eq!(
            url.as_str(),
            format!("https://hub.example/org/name/resolve/{COMMIT}/dir/a%23b%20%3F.json")
        );
    }

    /// **A blob the hub's own tools hold the lock of is waited for**: the
    /// download starts when the lock is given back, never beside its holder.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_blob_the_hubs_own_tools_hold_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        repository(&server, b"unused").await;
        let store = store_at(dir.path(), &server);
        let locks = dir.path().join(".locks/models--org--name");
        std::fs::create_dir_all(&locks).unwrap();
        let theirs = std::fs::File::create(locks.join("aa11.lock")).unwrap();
        assert!(try_lock_exclusive(&theirs));

        let fetching = tokio::spawn(async move {
            let only = ModelDownloadSelection::Files(vec!["config.json".into()]);
            store
                .download_model_selection("org/name", None, progress(), only)
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        assert!(!fetching.is_finished(), "it waits for the lock's holder");
        assert!(!dir.path().join("models--org--name/blobs/aa11").exists());

        drop(theirs);
        let snapshot = fetching.await.unwrap().unwrap();
        assert_eq!(std::fs::read(snapshot.join("config.json")).unwrap(), b"{}");
    }

    /// **Two deploys of one repository at once leave one whole copy**: each
    /// blob has one writer, the second finds it placed, and a snapshot name
    /// the other placed meanwhile is kept, never written through.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_downloads_at_once_leave_one_whole_copy() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let weights = vec![9_u8; 2_000_000];
        repository(&server, &weights).await;
        let store = store_at(dir.path(), &server);
        let fetch = || {
            let store = store.clone();
            tokio::spawn(async move { store.download_model("org/name", None, progress()).await })
        };
        let all: Vec<_> = (0..6).map(|_| fetch()).collect();
        let mut snapshot = PathBuf::new();
        for one in all {
            snapshot = one.await.unwrap().unwrap();
        }
        assert_eq!(
            std::fs::read(snapshot.join("model-Q4_K_M-00001-of-00002.gguf")).unwrap(),
            weights
        );
        assert_eq!(std::fs::read(snapshot.join("config.json")).unwrap(), b"{}");
        let asked = server.received_requests().await.unwrap();
        let fetched = |file: &str| {
            asked
                .iter()
                .filter(|request| request.url.path().ends_with(file))
                .count()
        };
        assert_eq!(fetched("00001-of-00002.gguf"), 1, "one writer a blob");
        assert_eq!(
            fetched("/config.json"),
            2,
            "the two config files, once each"
        );

        // A name that is there already is kept and its bytes are untouched.
        let blob = dir.path().join("models--org--name/blobs/aa11");
        let pointer = snapshot.join("config.json");
        place_link(&blob, &pointer, "config.json", "aa11").unwrap();
        assert_eq!(std::fs::read(&blob).unwrap(), b"{}");
    }
}
