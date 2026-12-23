//! Volume layout and atomic file placement (plan §5.3).
//!
//! ```text
//! <root>/.tfs3/format.json              identity: format version, instance and node id
//! <root>/.tfs3/meta/<bucket_id>.db      bucket metadata database
//! <root>/.tfs3/clock.json               what the server's clock showed last
//! <root>/.tfs3/occupancy.db             what was held day by day
//! <root>/.tfs3/tmp/<rand>               writes in progress
//! <root>/.tfs3/tmp/mpu/<bucket_id>/<upload_id>/<part>-<rand>   uploaded parts
//! <root>/.tfs3/trash/<rand>             removed trees waiting for unlink
//! <root>/.tfs3/lock                     held (flock) by the engine running on the volume
//! <root>/.tfs3/tombstones/<bucket_id>.deleting  a bucket delete in progress (intent)
//! <root>/.tfs3/tombstones/<bucket_id>.deleted   registration removed, trees to remove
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
//!
//! Every name taken from a bucket database or a directory listing is
//! checked before it becomes a path ([`is_bucket_id`], [`is_data_id`],
//! [`is_upload_id`], [`part_file_name`]): a database copied in from
//! elsewhere cannot name a file outside the volume (audit S3-6-3 N21).
//! The volume's own directories and files above are real directories and
//! files, never symbolic links ([`check_layout`], at every open and every
//! sweeper pass): a link among them, restored from a crafted copy, would
//! lead removals and listings outside the volume (audit S3-6-4 N33).
//! Leftovers are removed only under the names the engine gives them, and
//! a delayed removal from `trash/` only while `trash/` is still the
//! directory the volume opened with (audit S3-6-5 N41).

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
    /// `.tfs3/lock`, held with an exclusive `flock` while this volume is
    /// open: a second engine on the same volume (another instance, a
    /// symlinked path) and a claim are refused meanwhile (audit S3-6-3
    /// N22, review W16). Released by [`Volume::release`] or on drop.
    lock: Mutex<Option<File>>,
    /// What [`Volume::settle`] syncs by in relaxed mode, open as long as the
    /// volume: Linux tells of a write that failed since only to who had the
    /// file system open then. `None` after such a write.
    pub(crate) settling: Mutex<Option<File>>,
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
    /// the volume. The refusals are settled before any directory or file is
    /// created; the identity of a new volume is written only under the
    /// volume lock, so of two first starts on one empty directory only the
    /// one holding the lock writes it.
    pub fn open(
        root: &Path,
        durability: Durability,
        ids: Option<(String, String)>,
        expect_initialized: bool,
    ) -> Result<Arc<Self>> {
        Self::open_inner(root, durability, ids, expect_initialized, DELETE_GRACE)
    }

    /// [`Volume::open`] whose delayed removals wait `grace` instead of
    /// [`DELETE_GRACE`].
    #[cfg(test)]
    pub(crate) fn open_with_grace(
        root: &Path,
        durability: Durability,
        ids: Option<(String, String)>,
        expect_initialized: bool,
        grace: Duration,
    ) -> Result<Arc<Self>> {
        Self::open_inner(root, durability, ids, expect_initialized, grace)
    }

    fn open_inner(
        root: &Path,
        durability: Durability,
        ids: Option<(String, String)>,
        expect_initialized: bool,
        grace: Duration,
    ) -> Result<Arc<Self>> {
        let sys = root.join(".tfs3");
        let fpath = sys.join("format.json");
        check_layout(root)?;
        check_identity(
            root,
            read_format(&fpath)?.as_ref(),
            ids.as_ref(),
            expect_initialized,
        )?;
        let lock = lock_volume(&sys)?;
        // Read again under the lock: a first start or a claim elsewhere may
        // have written the identity since.
        let format = match read_format(&fpath)? {
            Some(f) => {
                check_identity(root, Some(&f), ids.as_ref(), expect_initialized)?;
                f
            }
            None => {
                check_identity(root, None, ids.as_ref(), expect_initialized)?;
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
        let trash = TrashDir::capture(&sys)?;

        let dir_sync = DirSyncer::start();
        let (dtx, drx) = std::sync::mpsc::channel::<PathBuf>();
        let readers: Readers = Arc::default();
        let r2 = readers.clone();
        let t2 = trash.clone();
        thread::Builder::new()
            .name("tfs3-deleter".into())
            .spawn(move || run_deleter(drx, r2, t2, grace))?;
        if durability == Durability::Relaxed {
            let r = root.to_path_buf();
            thread::Builder::new()
                .name("tfs3-flusher".into())
                .spawn(move || loop {
                    thread::sleep(Duration::from_secs(1));
                    if let Ok(r) = File::open(&r) {
                        let _ = sync_filesystem(&r);
                    }
                })?;
        }
        let settling = match durability {
            Durability::Strict => None,
            Durability::Relaxed => File::open(root).ok(),
        };

        let vol = Arc::new(Self {
            root: root.to_path_buf(),
            sys,
            durability,
            format,
            dir_sync,
            deleter: dtx,
            fresh: Mutex::new(HashSet::new()),
            readers,
            lock: Mutex::new(Some(lock)),
            settling: Mutex::new(settling),
        });
        // Leftovers of removals interrupted by a crash. `trash/` is a real
        // directory (checked above), and the deleter never follows a link.
        // Only names `trash_tree` gives are removed: anyone writing to the
        // volume's storage chooses the others (`master.key`), and they stay
        // (audit S3-6-5 N41).
        if let Ok(rd) = fs::read_dir(&trash.path) {
            for e in rd.flatten() {
                if e.file_name().to_str().is_some_and(is_random_name) {
                    vol.remove_later(e.path());
                } else {
                    tracing::warn!(
                        entry = %e.path().display(),
                        "s3: an entry in .tfs3/trash this engine did not make is left in place"
                    );
                }
            }
        }
        Ok(vol)
    }

    /// Bytes an ordinary process may still write to the volume's file
    /// system.
    #[cfg(unix)]
    pub fn free_bytes(&self) -> io::Result<u64> {
        Ok(space(&self.root)?.free)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// [`check_layout`] of this volume: the sweeper asks before every pass,
    /// since the volume may change while the engine runs.
    pub fn check_layout(&self) -> Result<()> {
        check_layout(&self.root)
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

    /// What the clock of the server showed ([`super::clock`]).
    pub(super) fn clock_path(&self) -> PathBuf {
        self.sys.join("clock.json")
    }

    /// The database of what was held day by day ([`super::occupancy`]).
    pub(super) fn occupancy_path(&self) -> PathBuf {
        self.sys.join("occupancy.db")
    }

    /// Gives up the volume lock (the engine closed); a claim or another
    /// engine may then take the volume.
    pub fn release(&self) {
        self.lock.lock().take();
    }

    /// Delete marks of buckets (owner decision P12, review S3-6-3 B4): the
    /// sweeper removes only trees of a bucket whose delete committed, never
    /// a tree it merely does not know.
    pub fn tombstone_dir(&self) -> PathBuf {
        self.sys.join("tombstones")
    }

    fn mark_path(&self, bucket_id: &str, mark: DeleteMark) -> PathBuf {
        self.tombstone_dir().join(match mark {
            DeleteMark::Intent => format!("{bucket_id}.deleting"),
            DeleteMark::Committed => format!("{bucket_id}.deleted"),
        })
    }

    /// Marks a bucket whose delete begins, before its registration goes.
    /// The mark alone never lets anything remove the bucket: a delete a
    /// crash interrupted here may not have removed the registration, and
    /// the bucket may take writes again ([`Volume::clear_delete_marks`]).
    pub fn write_delete_intent(&self, bucket_id: &str) -> Result<()> {
        check_bucket_id(bucket_id)?;
        let dir = self.tombstone_dir();
        fs::create_dir_all(&dir)?;
        let f = File::create(self.mark_path(bucket_id, DeleteMark::Intent))?;
        f.sync_all()?;
        fsync_dir(&dir)?;
        Ok(())
    }

    /// Records that the bucket's registration is gone, so its trees may be
    /// removed (by the delete itself, or by the sweeper after a crash).
    pub fn commit_delete(&self, bucket_id: &str) -> Result<()> {
        check_bucket_id(bucket_id)?;
        let dir = self.tombstone_dir();
        fs::create_dir_all(&dir)?;
        let committed = self.mark_path(bucket_id, DeleteMark::Committed);
        match fs::rename(self.mark_path(bucket_id, DeleteMark::Intent), &committed) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                File::create(&committed)?.sync_all()?;
            }
            Err(e) => return Err(e.into()),
        }
        fsync_dir(&dir)?;
        Ok(())
    }

    /// The delete mark of a bucket. A committed mark wins over an intent;
    /// a mark written by an older build (`<id>`, no suffix) is an intent.
    /// A mark that cannot be checked is an error, never "no mark".
    pub fn delete_mark(&self, bucket_id: &str) -> Result<Option<DeleteMark>> {
        let dir = self.tombstone_dir();
        let exists = |p: PathBuf| match fs::symlink_metadata(&p) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::Io(e)),
        };
        if exists(self.mark_path(bucket_id, DeleteMark::Committed))? {
            return Ok(Some(DeleteMark::Committed));
        }
        if exists(self.mark_path(bucket_id, DeleteMark::Intent))? || exists(dir.join(bucket_id))? {
            return Ok(Some(DeleteMark::Intent));
        }
        Ok(None)
    }

    /// Removes every delete mark of a bucket and makes that durable: a
    /// registered bucket takes no write while a mark of it is on the disk.
    pub fn clear_delete_marks(&self, bucket_id: &str) -> Result<()> {
        check_bucket_id(bucket_id)?;
        let dir = self.tombstone_dir();
        let mut removed = false;
        for p in [
            self.mark_path(bucket_id, DeleteMark::Intent),
            self.mark_path(bucket_id, DeleteMark::Committed),
            dir.join(bucket_id),
        ] {
            match fs::remove_file(&p) {
                Ok(()) => removed = true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if removed {
            fsync_dir(&dir)?;
        }
        Ok(())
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
    /// A data id that is not one this engine generates (a database copied
    /// in from elsewhere) is refused instead of becoming a path.
    pub fn data_path(&self, bucket_id: &str, data_id: &str, multipart: bool) -> Result<PathBuf> {
        check_bucket_id(bucket_id)?;
        if !is_data_id(data_id) {
            return Err(Error::Internal(format!(
                "bucket {bucket_id}: data id {data_id:?} is not valid; the version is not read"
            )));
        }
        let mut p = self
            .bucket_data_dir(bucket_id)
            .join(&data_id[0..2])
            .join(&data_id[2..4]);
        if multipart {
            p.push(format!("{data_id}.d"));
        } else {
            p.push(data_id);
        }
        Ok(p)
    }

    /// Creates `tmp/<rand>` for a write in progress.
    pub fn create_tmp(&self) -> Result<(PathBuf, File)> {
        let p = self.tmp_dir().join(random_hex(16));
        let f = OpenOptions::new().write(true).create_new(true).open(&p)?;
        Ok((p, f))
    }

    /// `tmp/mpu/<bucket>/<upload>`; an upload id this engine would not
    /// generate is refused (it comes from a request or a database).
    pub fn upload_dir(&self, bucket_id: &str, upload_id: &str) -> Result<PathBuf> {
        check_bucket_id(bucket_id)?;
        if !is_upload_id(upload_id) {
            return Err(Error::NoSuchUpload);
        }
        Ok(self.mpu_root().join(bucket_id).join(upload_id))
    }

    /// Creates a file for one uploaded part. Re-uploads of the same number get a
    /// new file; the metadata row decides which one is current.
    pub fn create_part_file(
        &self,
        bucket_id: &str,
        upload_id: &str,
        part: u32,
    ) -> Result<(PathBuf, File)> {
        let dir = self.upload_dir(bucket_id, upload_id)?;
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

    /// Everything confirmed before this call is on the disk after it, in
    /// relaxed mode too. A disk that refused a write is not asked again until
    /// the volume is opened anew: what it lost still reads from memory.
    pub async fn settle(self: &Arc<Self>) -> Result<()> {
        if self.strict() {
            return Ok(());
        }
        let vol = self.clone();
        blocking(move || {
            let mut settling = vol.settling.lock();
            let synced = match settling.as_ref() {
                Some(root) => sync_filesystem(root),
                None => Err(io::Error::other("the disk did not take a write before")),
            };
            synced.map_err(|e| {
                tracing::error!(volume = %vol.root.display(), "s3: writes may not be on the disk: {e}");
                *settling = None;
                e.into()
            })
        })
        .await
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
        // Not `exists()`: a path that cannot be checked is an error, never
        // "already gone" (review S3-6-3 W14).
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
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

/// A directory's device and inode.
type DirId = (u64, u64);

/// The device and inode of `p` when it is a real directory, `None` for a
/// symbolic link or anything else (not followed).
fn dir_id(p: &Path) -> io::Result<Option<DirId>> {
    let m = fs::symlink_metadata(p)?;
    if !m.is_dir() {
        return Ok(None);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(Some((m.dev(), m.ino())))
    }
    #[cfg(not(unix))]
    {
        Ok(Some((0, 0)))
    }
}

/// `.tfs3` and `.tfs3/trash` as the volume opened them. The deleter
/// removes an entry of `trash/` only while both are still those real
/// directories: a `trash` (or `.tfs3`) swapped for a link during the
/// grace period, by anyone writing to the volume's storage, never leads a
/// removal outside the volume (audit S3-6-5 N41).
#[derive(Clone)]
struct TrashDir {
    sys: PathBuf,
    path: PathBuf,
    ids: [DirId; 2],
}

impl TrashDir {
    fn capture(sys: &Path) -> Result<Self> {
        let path = sys.join("trash");
        let id = |p: &Path| match dir_id(p) {
            Ok(Some(id)) => Ok(id),
            Ok(None) => Err(Error::VolumeIdentity(format!(
                "{} is a symbolic link or not a directory: the volume is refused",
                p.display()
            ))),
            Err(e) => Err(Error::VolumeIdentity(format!(
                "{} cannot be checked: {e}",
                p.display()
            ))),
        };
        Ok(Self {
            ids: [id(sys)?, id(&path)?],
            sys: sys.to_path_buf(),
            path,
        })
    }

    /// `p` is an entry of `trash/`, and `.tfs3` or `trash` changed since
    /// the open (or cannot be checked).
    fn moved_under(&self, p: &Path) -> bool {
        let same = |p: &Path, id: DirId| matches!(dir_id(p), Ok(Some(now)) if now == id);
        p.parent() == Some(self.path.as_path())
            && !(same(&self.sys, self.ids[0]) && same(&self.path, self.ids[1]))
    }
}

fn run_deleter(
    rx: std::sync::mpsc::Receiver<PathBuf>,
    readers: Readers,
    trash: TrashDir,
    grace: Duration,
) {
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
            Ok(p) => queue.push_back((Instant::now() + grace, p)),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) if queue.is_empty() => return,
            Err(RecvTimeoutError::Disconnected) => thread::sleep(wait),
        }
        while queue.front().is_some_and(|(due, _)| *due <= Instant::now()) {
            let (_, p) = queue.pop_front().expect("front checked");
            if readers.lock().contains_key(&p) {
                queue.push_back((Instant::now() + grace, p));
                continue;
            }
            if trash.moved_under(&p) {
                tracing::warn!(
                    path = %p.display(),
                    "s3 deleter: .tfs3/trash is no longer the directory the volume opened \
                     with; the entry is not removed"
                );
                continue;
            }
            // A link is removed itself, never what it points at.
            let r = match fs::symlink_metadata(&p) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(&p),
                Ok(_) => fs::remove_file(&p),
                Err(e) => Err(e),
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

/// Runs file work outside the threads that serve requests.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|e| Error::Internal(format!("file work: {e}")))?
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

/// Writes out all of the file system `root` is on, and waits for it.
#[cfg(target_os = "linux")]
pub(super) fn sync_filesystem(root: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: plain syscall on a valid descriptor.
    match unsafe { libc::syncfs(root.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(target_vendor = "apple")]
pub(super) fn sync_filesystem(root: &File) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn fsync_volume_np(fd: libc::c_int, flags: libc::c_int) -> libc::c_int;
    }
    /// `SYNC_VOLUME_FULLSYNC | SYNC_VOLUME_WAIT` of `unistd.h`.
    const TO_THE_DISK: libc::c_int = 0x01 | 0x02;
    // SAFETY: declared as in `unistd.h`, on a valid descriptor.
    match unsafe { fsync_volume_np(root.as_raw_fd(), TO_THE_DISK) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
pub(super) fn sync_filesystem(_root: &File) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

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

/// Refuses an identity that does not let `ids` open the volume: one naming
/// another instance, or none while the instance keeps buckets here.
fn check_identity(
    root: &Path,
    held: Option<&FormatFile>,
    ids: Option<&(String, String)>,
    expect_initialized: bool,
) -> Result<()> {
    match (held, ids) {
        (Some(f), Some((instance, _))) if &f.instance_id != instance => {
            Err(Error::VolumeIdentity(format!(
                "the volume at {} belongs to instance {}, not {instance}; \
                 claim it (S3VolumeClaim) to restore it into this instance",
                root.display(),
                f.instance_id
            )))
        }
        (None, _) if expect_initialized => Err(Error::VolumeIdentity(format!(
            "{} has no identity file although the instance keeps buckets on this \
             node: the volume is not mounted or not unlocked, or volume_path \
             changed; nothing was written to the path",
            root.display()
        ))),
        _ => Ok(()),
    }
}

/// The volume's own directories, and its identity and lock files, as far
/// as they exist, are real directories and regular files (audit S3-6-4
/// N33). A symbolic link among them would make the engine list, write and
/// remove wherever it points: `.tfs3/trash` pointing at the node's data
/// directory would have the deleter empty it. Refused with the path named;
/// nothing is created or changed.
pub fn check_layout(root: &Path) -> Result<()> {
    let sys = root.join(".tfs3");
    let dirs = [
        sys.clone(),
        sys.join("meta"),
        sys.join("tmp"),
        sys.join("tmp").join("mpu"),
        sys.join("trash"),
        sys.join("tombstones"),
        root.join("data"),
    ];
    let files = [
        sys.join("format.json"),
        sys.join("lock"),
        sys.join("clock.json"),
        sys.join("occupancy.db"),
    ];
    let wanted = dirs
        .iter()
        .map(|p| (p, true))
        .chain(files.iter().map(|p| (p, false)));
    for (p, dir) in wanted {
        let ok = match fs::symlink_metadata(p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(Error::VolumeIdentity(format!(
                    "{} cannot be checked: {e}",
                    p.display()
                )))
            }
            Ok(m) if dir => m.is_dir(),
            Ok(m) => m.is_file(),
        };
        if !ok {
            return Err(Error::VolumeIdentity(format!(
                "{} is a symbolic link or not a {}: the volume is refused; replace it \
                 with a real {} (a copy restored with its links, plan section 18.3)",
                p.display(),
                if dir { "directory" } else { "file" },
                if dir { "directory" } else { "file" },
            )));
        }
    }
    Ok(())
}

/// The room on the file system of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// What an ordinary process may still write.
    pub free: u64,
    pub total: u64,
}

#[cfg(unix)]
pub fn space(path: &Path) -> io::Result<Space> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `statvfs` is plain data, and the call writes it before it
    // returns 0.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[allow(clippy::unnecessary_cast)]
    let bytes = |blocks| (blocks as u64).saturating_mul(st.f_frsize as u64);
    Ok(Space {
        free: bytes(st.f_bavail),
        total: bytes(st.f_blocks),
    })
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
    check_layout(root)?;
    let Some(_) = read_format(&path)? else {
        return Err(Error::VolumeIdentity(format!(
            "{} has no identity file: nothing to claim",
            root.display()
        )));
    };
    // Held while the identity changes: an engine running on the volume
    // (under this path or another one) refuses the claim.
    let _lock = lock_volume(&root.join(".tfs3"))?;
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
            if is_bucket_id(n) {
                out.insert(n.to_string());
            }
        }
    }
    Ok(out)
}

/// A bucket delete's mark on the volume (review S3-6-3 B4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMark {
    /// The delete began; whether the registration went is not known. Never
    /// lets anything remove the bucket: an administrator decides.
    Intent,
    /// The registration is gone; the trees are to be removed.
    Committed,
}

fn lower_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A bucket id as [`Engine::create_bucket`] generates it: 32 lower-case
/// hex digits. Anything else found on a volume is foreign.
///
/// [`Engine::create_bucket`]: super::engine::Engine::create_bucket
pub fn is_bucket_id(s: &str) -> bool {
    s.len() == 32 && lower_hex(s)
}

/// A name [`random_hex`]`(16)` gives: a temporary file in `tmp/`, a
/// removed tree in `trash/`. Nothing else is removed there (audit S3-6-5
/// N41).
pub fn is_random_name(s: &str) -> bool {
    s.len() == 32 && lower_hex(s)
}

pub(crate) fn check_bucket_id(s: &str) -> Result<()> {
    if is_bucket_id(s) {
        Ok(())
    } else {
        Err(Error::InvalidArgument(format!("{s:?} is not a bucket id")))
    }
}

/// A data id: lower-case hex, 4 to 64 digits (this engine writes 32).
pub fn is_data_id(s: &str) -> bool {
    (4..=64).contains(&s.len()) && lower_hex(s)
}

/// An upload id: lower-case hex, 1 to 64 digits (this engine writes 36).
pub fn is_upload_id(s: &str) -> bool {
    (1..=64).contains(&s.len()) && lower_hex(s)
}

/// The file name of an uploaded part as stored in `parts.tmp_path`
/// (`NNNNN-<hex>`). Rows written before S3-3 hold an absolute path: only
/// its last component is used. `None` for anything else.
pub fn part_file_name(stored: &str) -> Option<&str> {
    let name = stored.rsplit('/').next()?;
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
        && !name.starts_with('-');
    ok.then_some(name)
}

/// Symbolic links at `path` or anywhere below it (not followed). A tree
/// that cannot be walked counts as holding one: it is not trusted.
pub fn symlinks_under(path: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => out.push(p),
            Ok(m) if m.file_type().is_symlink() => out.push(p),
            Ok(m) if m.is_dir() => match fs::read_dir(&p) {
                Ok(rd) => {
                    for e in rd {
                        match e {
                            Ok(e) => stack.push(e.path()),
                            Err(_) => out.push(p.clone()),
                        }
                    }
                }
                Err(_) => out.push(p),
            },
            Ok(_) => {}
        }
    }
    out
}

/// Opens a data file without following a symbolic link in its last
/// component (the volume layout never holds one).
pub fn open_data_file(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW);
    }
    o.open(path)
}

/// Takes `.tfs3/lock` exclusively, or refuses: another engine (or a claim)
/// holds the volume. A link in the lock's place is refused, never followed
/// to create or lock a file elsewhere (audit S3-6-4 N33).
fn lock_volume(sys: &Path) -> Result<File> {
    fs::create_dir_all(sys)?;
    let path = sys.join("lock");
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW);
    }
    let f = o.open(&path)?;
    #[cfg(unix)]
    {
        let mut looks = 0;
        while let Err(e) = flock(&f, libc::LOCK_EX) {
            if e.kind() != io::ErrorKind::WouldBlock {
                return Err(e.into());
            }
            // A look at the lock (`in_use`) is over in a moment.
            if looks == LOOKS_WAITED_FOR {
                let root = sys.parent().unwrap_or(sys);
                return Err(Error::VolumeInUse(root.display().to_string()));
            }
            looks += 1;
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(f)
}

#[cfg(unix)]
const LOOKS_WAITED_FOR: u32 = 3;

/// Takes a lock on `f` or says at once why not.
#[cfg(unix)]
fn flock(f: &File, how: libc::c_int) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: plain syscall on a descriptor owned by `f`.
    if unsafe { libc::flock(f.as_raw_fd(), how | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // The machine that shares the folder over NFS sees the locks of the others
    // as record locks, which `flock` on its own disk does not meet. A file
    // system without them keeps what `flock` alone gives.
    #[cfg(target_os = "linux")]
    {
        let kind = if how == libc::LOCK_EX {
            libc::F_WRLCK
        } else {
            libc::F_RDLCK
        };
        // SAFETY: all zeros is a valid `flock`: the whole file, no owner.
        let mut whole: libc::flock = unsafe { std::mem::zeroed() };
        whole.l_type = kind as libc::c_short;
        // SAFETY: a descriptor owned by `f` and a struct that outlives the call.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_OFD_SETLK, &whole) } != 0 {
            let e = io::Error::last_os_error();
            if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
        }
    }
    Ok(())
}

/// Whether an engine that runs, here or on another machine with the same
/// network disk, holds the volume at `root`. Nothing is written for the
/// question. A lock that cannot be looked at says no: the start of the
/// engine names what is wrong with it.
pub fn in_use(root: &Path) -> bool {
    #[cfg(unix)]
    {
        let Ok(f) = open_data_file(&root.join(".tfs3").join("lock")) else {
            return false;
        };
        matches!(flock(&f, libc::LOCK_SH), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        false
    }
}
