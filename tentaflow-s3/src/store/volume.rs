//! Volume layout and atomic file placement (plan §5.3).
//!
//! ```text
//! <root>/.tfs3/format.json              identity: format version, instance and node id
//! <root>/.tfs3/meta/<bucket_id>.db      bucket metadata database
//! <root>/.tfs3/tmp/<rand>               writes in progress
//! <root>/.tfs3/tmp/mpu/<bucket_id>/<upload_id>/<part>-<rand>   uploaded parts
//! <root>/.tfs3/trash/<rand>             removed trees waiting for unlink
//! <root>/.tfs3/tombstones/<bucket_id>   bucket deleted by this engine, trees to remove
//! <root>/data/<bucket_id>/<aa>/<bb>/<data_id>        single-segment object
//! <root>/data/<bucket_id>/<aa>/<bb>/<data_id>.d/NNNNN multipart object segments
//! ```
//!
//! Durability order for every write: data `fdatasync` -> `rename` -> `fsync`
//! of the target directory (batched across concurrent writers) -> metadata
//! commit. A crash between rename and commit leaves an orphan file that the
//! sweeper removes; a metadata row without its file cannot arise from this order.
//!
//! `format.json` is the volume's identity (owner decision P14): written on
//! the first start, compared on every later one. A path whose identity is
//! missing while the instance keeps buckets there (a volume not mounted or
//! not unlocked, a changed `volume_path`) or names another instance is
//! refused before anything is written to it, so no metadata lands on the
//! disk underneath an absent volume.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::error::{Error, Result};

pub const FORMAT_VERSION: u32 = 1;
const DIR_SYNC_THREADS: usize = 4;

/// `Strict`: a 200 means data and metadata are on disk. `Relaxed`: no per-object
/// `fdatasync`; a flusher syncs the file system every second (scratch zones only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Durability {
    #[default]
    Strict,
    Relaxed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatFile {
    pub format: u32,
    pub instance_id: String,
    pub node_id: String,
    pub created_ms: i64,
}

pub struct Volume {
    root: PathBuf,
    sys: PathBuf,
    durability: Durability,
    format: FormatFile,
    dir_sync: Arc<DirSyncer>,
    deleter: std::sync::mpsc::Sender<PathBuf>,
    /// Directories created whose entry in the parent is not yet known to be
    /// durable (strict mode). A writer that finds such a directory already
    /// present syncs its parents too, instead of trusting a creator that may
    /// not have finished its `fsync` (writers race on new `aa/bb` levels).
    fresh: Mutex<HashSet<PathBuf>>,
    /// Open readers per data path; delayed deletes wait for them.
    readers: Readers,
}

type Readers = Arc<Mutex<HashMap<PathBuf, usize>>>;

/// Keeps a data path from being unlinked while a reader streams it.
#[derive(Debug)]
pub struct ReadGuard {
    readers: Readers,
    path: PathBuf,
}

impl Drop for ReadGuard {
    fn drop(&mut self) {
        let mut g = self.readers.lock();
        if let Some(n) = g.get_mut(&self.path) {
            *n -= 1;
            if *n == 0 {
                g.remove(&self.path);
            }
        }
    }
}

impl std::fmt::Debug for Volume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Volume")
            .field("root", &self.root)
            .field("durability", &self.durability)
            .finish()
    }
}

impl Volume {
    /// Opens a volume, or initializes a new one. `ids` = (instance id, node
    /// id): written into a new volume's identity file and compared with an
    /// existing one (another instance's volume is refused). With
    /// `expect_initialized` (the instance already keeps buckets on this
    /// volume) a missing identity file is refused too: the path is then not
    /// the volume. The identity is settled before any directory or file is
    /// created.
    pub fn open(
        root: &Path,
        durability: Durability,
        ids: Option<(String, String)>,
        expect_initialized: bool,
    ) -> Result<Arc<Self>> {
        let sys = root.join(".tfs3");
        let fpath = sys.join("format.json");
        let format = match read_format(&fpath)? {
            Some(f) => {
                if let Some((instance, _)) = &ids {
                    if &f.instance_id != instance {
                        return Err(Error::VolumeIdentity(format!(
                            "the volume at {} belongs to instance {}, not {instance}; \
                             claim it (S3VolumeClaim) to restore it into this instance",
                            root.display(),
                            f.instance_id
                        )));
                    }
                }
                f
            }
            None if expect_initialized => {
                return Err(Error::VolumeIdentity(format!(
                    "{} has no identity file although the instance keeps buckets on this \
                     node: the volume is not mounted or not unlocked, or volume_path \
                     changed; nothing was written to the path",
                    root.display()
                )));
            }
            None => {
                fs::create_dir_all(&sys)?;
                let (instance_id, node_id) =
                    ids.unwrap_or_else(|| (random_hex(16), random_hex(16)));
                let f = FormatFile {
                    format: FORMAT_VERSION,
                    instance_id,
                    node_id,
                    created_ms: now_ms(),
                };
                write_format(root, &fpath, &f)?;
                f
            }
        };
        for d in [
            sys.join("meta"),
            sys.join("tmp").join("mpu"),
            sys.join("trash"),
            sys.join("tombstones"),
            root.join("data"),
        ] {
            fs::create_dir_all(&d)?;
        }

        let dir_sync = DirSyncer::start();
        let (dtx, drx) = std::sync::mpsc::channel::<PathBuf>();
        let readers: Readers = Arc::default();
        let r2 = readers.clone();
        thread::Builder::new()
            .name("tfs3-deleter".into())
            .spawn(move || run_deleter(drx, r2))?;
        if durability == Durability::Relaxed {
            let r = root.to_path_buf();
            thread::Builder::new()
                .name("tfs3-flusher".into())
                .spawn(move || loop {
                    thread::sleep(Duration::from_secs(1));
                    sync_filesystem(&r);
                })?;
        }

        let vol = Arc::new(Self {
            root: root.to_path_buf(),
            sys,
            durability,
            format,
            dir_sync,
            deleter: dtx,
            fresh: Mutex::new(HashSet::new()),
            readers,
        });
        // Leftovers of removals interrupted by a crash.
        if let Ok(rd) = fs::read_dir(vol.sys.join("trash")) {
            for e in rd.flatten() {
                vol.remove_later(e.path());
            }
        }
        Ok(vol)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn format(&self) -> &FormatFile {
        &self.format
    }

    pub fn durability(&self) -> Durability {
        self.durability
    }

    pub fn strict(&self) -> bool {
        self.durability == Durability::Strict
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.sys.join("meta")
    }

    /// Tombstones of buckets this engine deleted (owner decision P12): the
    /// sweeper removes only trees of a bucket with a tombstone, never a tree
    /// it merely does not know.
    pub fn tombstone_dir(&self) -> PathBuf {
        self.sys.join("tombstones")
    }

    /// Marks a bucket as deleted by this engine before its database and
    /// trees go, so a removal a crash interrupted is finished by the sweeper.
    pub fn write_tombstone(&self, bucket_id: &str) -> Result<()> {
        let dir = self.tombstone_dir();
        fs::create_dir_all(&dir)?;
        let path = dir.join(bucket_id);
        let f = File::create(&path)?;
        f.sync_all()?;
        fsync_dir(&dir)?;
        Ok(())
    }

    pub fn has_tombstone(&self, bucket_id: &str) -> bool {
        self.tombstone_dir().join(bucket_id).exists()
    }

    pub fn remove_tombstone(&self, bucket_id: &str) -> Result<()> {
        match fs::remove_file(self.tombstone_dir().join(bucket_id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.sys.join("tmp")
    }

    pub fn mpu_root(&self) -> PathBuf {
        self.sys.join("tmp").join("mpu")
    }

    pub fn data_root(&self) -> PathBuf {
        self.root.join("data")
    }

    pub fn bucket_data_dir(&self, bucket_id: &str) -> PathBuf {
        self.data_root().join(bucket_id)
    }

    /// `data/<bucket>/<aa>/<bb>/<data_id>`; multipart objects add `.d`.
    pub fn data_path(&self, bucket_id: &str, data_id: &str, multipart: bool) -> PathBuf {
        let mut p = self
            .bucket_data_dir(bucket_id)
            .join(&data_id[0..2])
            .join(&data_id[2..4]);
        if multipart {
            p.push(format!("{data_id}.d"));
        } else {
            p.push(data_id);
        }
        p
    }

    /// Creates `tmp/<rand>` for a write in progress.
    pub fn create_tmp(&self) -> Result<(PathBuf, File)> {
        let p = self.tmp_dir().join(random_hex(16));
        let f = OpenOptions::new().write(true).create_new(true).open(&p)?;
        Ok((p, f))
    }

    pub fn upload_dir(&self, bucket_id: &str, upload_id: &str) -> PathBuf {
        self.mpu_root().join(bucket_id).join(upload_id)
    }

    /// Creates a file for one uploaded part. Re-uploads of the same number get a
    /// new file; the metadata row decides which one is current.
    pub fn create_part_file(
        &self,
        bucket_id: &str,
        upload_id: &str,
        part: u32,
    ) -> Result<(PathBuf, File)> {
        let dir = self.upload_dir(bucket_id, upload_id);
        self.ensure_dir(&dir)?;
        let p = dir.join(format!("{part:05}-{}", random_hex(8)));
        let f = OpenOptions::new().write(true).create_new(true).open(&p)?;
        Ok((p, f))
    }

    /// Moves a finished temporary file to `dest` and makes the rename durable.
    pub async fn place_file(&self, tmp: &Path, dest: &Path) -> Result<()> {
        let parent = dest
            .parent()
            .ok_or_else(|| Error::Internal("destination without parent".into()))?;
        self.ensure_dir(parent)?;
        fs::rename(tmp, dest)?;
        self.make_durable(parent).await
    }

    /// Links part files into a new segment directory `dest_dir/00001..`
    /// (multipart complete). The part files stay where they are until the
    /// metadata commit succeeded, so an interrupted complete loses nothing.
    pub async fn place_segments(&self, parts: &[PathBuf], dest_dir: &Path) -> Result<()> {
        let parent = dest_dir
            .parent()
            .ok_or_else(|| Error::Internal("destination without parent".into()))?;
        self.ensure_dir(parent)?;
        fs::create_dir(dest_dir)?;
        if self.strict() {
            self.fresh.lock().insert(dest_dir.to_path_buf());
        }
        for (i, p) in parts.iter().enumerate() {
            fs::hard_link(p, dest_dir.join(segment_name(i)))?;
        }
        self.make_durable(dest_dir).await
    }

    /// Undo of [`place_segments`] when the metadata commit is refused.
    pub fn unplace_segments(&self, dest_dir: &Path) -> Result<()> {
        self.fresh.lock().remove(dest_dir);
        match fs::remove_dir_all(dest_dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Creates missing directories up to `dir`, remembering them as fresh.
    fn ensure_dir(&self, dir: &Path) -> Result<()> {
        if dir.is_dir() {
            return Ok(());
        }
        let mut created = Vec::new();
        let mut cur = dir.to_path_buf();
        while !cur.exists() {
            created.push(cur.clone());
            if !cur.pop() {
                break;
            }
        }
        // Registered before creation: a concurrent writer that sees the
        // directory also sees it as fresh.
        if self.strict() {
            self.fresh.lock().extend(created.iter().cloned());
        }
        fs::create_dir_all(dir)?;
        Ok(())
    }

    /// Makes a new entry in `dir` durable: syncs `dir` and, for `dir` and each
    /// ancestor still fresh, the parent holding its entry.
    pub async fn make_durable(&self, dir: &Path) -> Result<()> {
        if !self.strict() {
            return Ok(());
        }
        let mut to_sync = vec![dir.to_path_buf()];
        let mut settled = Vec::new();
        {
            let fresh = self.fresh.lock();
            let mut cur = Some(dir);
            while let Some(d) = cur {
                if !fresh.contains(d) {
                    break;
                }
                settled.push(d.to_path_buf());
                if let Some(p) = d.parent() {
                    to_sync.push(p.to_path_buf());
                }
                cur = d.parent();
            }
        }
        let waits: Vec<_> = to_sync
            .into_iter()
            .map(|d| self.dir_sync.request(d))
            .collect();
        for w in waits {
            w.await
                .map_err(|_| Error::Internal("directory sync stopped".into()))??;
        }
        let mut fresh = self.fresh.lock();
        for d in settled {
            fresh.remove(&d);
        }
        Ok(())
    }

    /// Registers a reader of `path` (a data file or segment directory).
    pub fn read_guard(&self, path: PathBuf) -> ReadGuard {
        *self.readers.lock().entry(path.clone()).or_insert(0) += 1;
        ReadGuard {
            readers: self.readers.clone(),
            path,
        }
    }

    /// Unlinks a file or tree in the background (after the metadata commit).
    pub fn remove_later(&self, path: PathBuf) {
        let _ = self.deleter.send(path);
    }

    /// Moves a tree to `trash/` right away (cheap rename) and unlinks it later.
    pub fn trash_tree(&self, path: &Path) -> Result<()> {
        if !path.exists() {
            return Ok(());
        }
        let t = self.sys.join("trash").join(random_hex(16));
        match fs::rename(path, &t) {
            Ok(()) => {}
            // Removed meanwhile (the sweeper finishing an older delete).
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        self.remove_later(t);
        Ok(())
    }
}

/// Unlinks removed data after `DELETE_GRACE`: a GET or copy that resolved the
/// old version a moment before an overwrite can still open its segments.
/// Paths with registered readers wait until the last reader is gone.
/// Anything lost in a crash is an orphan for the sweeper.
const DELETE_GRACE: Duration = Duration::from_secs(30);

fn run_deleter(rx: std::sync::mpsc::Receiver<PathBuf>, readers: Readers) {
    use std::collections::VecDeque;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Instant;
    let mut queue: VecDeque<(Instant, PathBuf)> = VecDeque::new();
    loop {
        let wait = queue
            .front()
            .map(|(due, _)| due.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3600));
        match rx.recv_timeout(wait) {
            Ok(p) => queue.push_back((Instant::now() + DELETE_GRACE, p)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) if queue.is_empty() => return,
            Err(RecvTimeoutError::Disconnected) => thread::sleep(wait),
        }
        while queue.front().is_some_and(|(due, _)| *due <= Instant::now()) {
            let (_, p) = queue.pop_front().expect("front checked");
            if readers.lock().contains_key(&p) {
                queue.push_back((Instant::now() + DELETE_GRACE, p));
                continue;
            }
            let r = if p.is_dir() {
                fs::remove_dir_all(&p)
            } else {
                fs::remove_file(&p)
            };
            if let Err(e) = r {
                if e.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(path = %p.display(), "s3 deleter: {e}");
                }
            }
        }
    }
}

pub fn segment_name(i: usize) -> String {
    format!("{:05}", i + 1)
}

/// Batches directory `fsync`s of concurrent writers: each worker takes all
/// pending requests, syncs every distinct directory once and answers all.
struct DirSyncer {
    queue: Mutex<Vec<(PathBuf, oneshot::Sender<io::Result<()>>)>>,
    cv: Condvar,
}

impl DirSyncer {
    fn start() -> Arc<Self> {
        let s = Arc::new(Self {
            queue: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });
        for i in 0..DIR_SYNC_THREADS {
            let s2 = s.clone();
            let _ = thread::Builder::new()
                .name(format!("tfs3-dirsync-{i}"))
                .spawn(move || s2.run());
        }
        s
    }

    fn request(&self, dir: PathBuf) -> oneshot::Receiver<io::Result<()>> {
        let (tx, rx) = oneshot::channel();
        self.queue.lock().push((dir, tx));
        self.cv.notify_one();
        rx
    }

    fn run(&self) {
        loop {
            let batch = {
                let mut q = self.queue.lock();
                while q.is_empty() {
                    self.cv.wait(&mut q);
                }
                std::mem::take(&mut *q)
            };
            let mut by_dir: HashMap<PathBuf, Vec<oneshot::Sender<io::Result<()>>>> = HashMap::new();
            for (d, tx) in batch {
                by_dir.entry(d).or_default().push(tx);
            }
            for (d, waiters) in by_dir {
                let r = fsync_dir(&d);
                for w in waiters {
                    let _ = w.send(match &r {
                        Ok(()) => Ok(()),
                        Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
                    });
                }
            }
        }
    }
}

#[cfg(unix)]
pub fn fsync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
pub fn fsync_dir(_dir: &Path) -> io::Result<()> {
    // Windows has no directory fsync; NTFS journals the rename itself.
    Ok(())
}

#[cfg(target_os = "linux")]
fn sync_filesystem(root: &Path) {
    use std::os::fd::AsRawFd;
    if let Ok(f) = File::open(root) {
        // SAFETY: plain syscall on a valid descriptor.
        unsafe {
            libc::syncfs(f.as_raw_fd());
        }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn sync_filesystem(_root: &Path) {
    // SAFETY: sync(2) takes no arguments and cannot fail.
    unsafe { libc::sync() };
}

#[cfg(not(unix))]
fn sync_filesystem(_root: &Path) {}

/// The identity file, `None` when it does not exist. Any other read error
/// refuses the volume: an unreadable identity is not a missing one.
fn read_format(path: &Path) -> Result<Option<FormatFile>> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Error::VolumeIdentity(format!(
                "{} cannot be read: {e}",
                path.display()
            )))
        }
    };
    let f: FormatFile = serde_json::from_slice(&bytes)
        .map_err(|e| Error::VolumeIdentity(format!("{}: {e}", path.display())))?;
    if f.format > FORMAT_VERSION {
        return Err(Error::Internal(format!(
            "volume format {} is newer than supported {FORMAT_VERSION}",
            f.format
        )));
    }
    Ok(Some(f))
}

fn write_format(root: &Path, path: &Path, f: &FormatFile) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(f).map_err(|e| Error::Internal(e.to_string()))?;
    crate::platform::write_atomic(path, &bytes)?;
    fsync_dir(root)?;
    Ok(())
}

/// The identity of the volume at `root`, `None` when it has none.
pub fn identity(root: &Path) -> Result<Option<FormatFile>> {
    read_format(&root.join(".tfs3").join("format.json"))
}

/// Restore of a copied volume into another instance (plan §18.3): rewrites
/// the identity of the volume at `root`, which must belong to `from`, so
/// that it belongs to `to` (instance id, node id). Bucket ids, data and
/// locks stay as they are. No engine may run on the volume meanwhile.
pub fn claim(root: &Path, from: &str, to: (String, String)) -> Result<FormatFile> {
    let path = root.join(".tfs3").join("format.json");
    let Some(old) = read_format(&path)? else {
        return Err(Error::VolumeIdentity(format!(
            "{} has no identity file: nothing to claim",
            root.display()
        )));
    };
    if old.instance_id != from {
        return Err(Error::VolumeIdentity(format!(
            "the volume at {} belongs to instance {}, not {from}",
            root.display(),
            old.instance_id
        )));
    }
    let f = FormatFile {
        format: old.format,
        instance_id: to.0,
        node_id: to.1,
        created_ms: old.created_ms,
    };
    write_format(root, &path, &f)?;
    Ok(f)
}

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("OS random source");
    hex::encode(b)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Directories whose names are bucket ids present on the volume.
pub fn bucket_dirs(vol: &Volume) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for e in fs::read_dir(vol.data_root())?.flatten() {
        if let Some(n) = e.file_name().to_str() {
            out.insert(n.to_string());
        }
    }
    Ok(out)
}
