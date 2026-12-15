//! Volume layout and atomic file placement (plan §5.3).
//!
//! ```text
//! <root>/.tfs3/format.json              format version, instance and node id
//! <root>/.tfs3/meta/<bucket_id>.db      bucket metadata database
//! <root>/.tfs3/tmp/<rand>               writes in progress
//! <root>/.tfs3/tmp/mpu/<bucket_id>/<upload_id>/<part>-<rand>   uploaded parts
//! <root>/.tfs3/trash/<rand>             removed trees waiting for unlink
//! <root>/data/<bucket_id>/<aa>/<bb>/<data_id>        single-segment object
//! <root>/data/<bucket_id>/<aa>/<bb>/<data_id>.d/NNNNN multipart object segments
//! ```
//!
//! Durability order for every write: data `fdatasync` -> `rename` -> `fsync`
//! of the target directory (batched across concurrent writers) -> metadata
//! commit. A crash between rename and commit leaves an orphan file that the
//! sweeper removes; a metadata row without its file cannot arise from this order.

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
}

impl std::fmt::Debug for Volume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Volume").field("root", &self.root).field("durability", &self.durability).finish()
    }
}

impl Volume {
    /// Opens (or initializes) a volume. `ids` = (instance id, node id) for a new volume.
    pub fn open(root: &Path, durability: Durability, ids: Option<(String, String)>) -> Result<Arc<Self>> {
        let sys = root.join(".tfs3");
        for d in [sys.join("meta"), sys.join("tmp").join("mpu"), sys.join("trash"), root.join("data")] {
            fs::create_dir_all(&d)?;
        }
        let fpath = sys.join("format.json");
        let format = if fpath.exists() {
            let f: FormatFile = serde_json::from_slice(&fs::read(&fpath)?)
                .map_err(|e| Error::Internal(format!("{}: {e}", fpath.display())))?;
            if f.format > FORMAT_VERSION {
                return Err(Error::Internal(format!(
                    "volume format {} is newer than supported {FORMAT_VERSION}",
                    f.format
                )));
            }
            f
        } else {
            let (instance_id, node_id) = ids.unwrap_or_else(|| (random_hex(16), random_hex(16)));
            let f = FormatFile {
                format: FORMAT_VERSION,
                instance_id,
                node_id,
                created_ms: now_ms(),
            };
            let bytes = serde_json::to_vec_pretty(&f).map_err(|e| Error::Internal(e.to_string()))?;
            crate::platform::write_atomic(&fpath, &bytes)?;
            fsync_dir(root)?;
            f
        };

        let dir_sync = DirSyncer::start();
        let (dtx, drx) = std::sync::mpsc::channel::<PathBuf>();
        thread::Builder::new()
            .name("tfs3-deleter".into())
            .spawn(move || {
                while let Ok(p) = drx.recv() {
                    let r = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
                    if let Err(e) = r {
                        if e.kind() != io::ErrorKind::NotFound {
                            tracing::warn!(path = %p.display(), "s3 deleter: {e}");
                        }
                    }
                }
            })?;
        if durability == Durability::Relaxed {
            let r = root.to_path_buf();
            thread::Builder::new().name("tfs3-flusher".into()).spawn(move || loop {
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
        let mut p = self.bucket_data_dir(bucket_id).join(&data_id[0..2]).join(&data_id[2..4]);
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
    pub fn create_part_file(&self, bucket_id: &str, upload_id: &str, part: u32) -> Result<(PathBuf, File)> {
        let dir = self.upload_dir(bucket_id, upload_id);
        fs::create_dir_all(&dir)?;
        let p = dir.join(format!("{part:05}-{}", random_hex(8)));
        let f = OpenOptions::new().write(true).create_new(true).open(&p)?;
        Ok((p, f))
    }

    /// Moves a finished temporary file to `dest` and makes the rename durable.
    pub async fn place_file(&self, tmp: &Path, dest: &Path) -> Result<()> {
        let parent = dest.parent().ok_or_else(|| Error::Internal("destination without parent".into()))?;
        let new_dirs = self.ensure_dir(parent)?;
        fs::rename(tmp, dest)?;
        self.sync_dirs(std::iter::once(parent.to_path_buf()).chain(new_dirs)).await
    }

    /// Moves part files into a new segment directory `dest_dir/00001..` (multipart complete).
    pub async fn place_segments(&self, parts: &[PathBuf], dest_dir: &Path) -> Result<()> {
        let parent = dest_dir.parent().ok_or_else(|| Error::Internal("destination without parent".into()))?;
        let mut new_dirs = self.ensure_dir(parent)?;
        fs::create_dir(dest_dir)?;
        new_dirs.push(parent.to_path_buf());
        for (i, p) in parts.iter().enumerate() {
            fs::rename(p, dest_dir.join(segment_name(i)))?;
        }
        self.sync_dirs(std::iter::once(dest_dir.to_path_buf()).chain(new_dirs)).await
    }

    /// Undo of [`place_segments`] when the metadata commit is refused.
    pub fn unplace_segments(&self, parts: &[PathBuf], dest_dir: &Path) -> Result<()> {
        for (i, p) in parts.iter().enumerate() {
            fs::rename(dest_dir.join(segment_name(i)), p)?;
        }
        fs::remove_dir(dest_dir)?;
        Ok(())
    }

    /// Creates missing directories up to `dir`; returns the parents whose
    /// entries changed and therefore need an `fsync` too.
    fn ensure_dir(&self, dir: &Path) -> Result<Vec<PathBuf>> {
        if dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut created = Vec::new();
        let mut cur = dir.to_path_buf();
        while !cur.exists() {
            created.push(cur.clone());
            if !cur.pop() {
                break;
            }
        }
        fs::create_dir_all(dir)?;
        // Each created directory's entry lives in its parent.
        Ok(created.iter().filter_map(|d| d.parent().map(Path::to_path_buf)).collect())
    }

    async fn sync_dirs(&self, dirs: impl Iterator<Item = PathBuf>) -> Result<()> {
        if !self.strict() {
            return Ok(());
        }
        let waits: Vec<_> = dirs.map(|d| self.dir_sync.request(d)).collect();
        for w in waits {
            w.await.map_err(|_| Error::Internal("directory sync stopped".into()))??;
        }
        Ok(())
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
        fs::rename(path, &t)?;
        self.remove_later(t);
        Ok(())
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
            let _ = thread::Builder::new().name(format!("tfs3-dirsync-{i}")).spawn(move || s2.run());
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
