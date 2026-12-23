// ===== File: services/takeout/folder.rs - the folder a takeout is written to =====
//
// A file is first a part in `.unfinished` and gets its name when it is whole,
// so everything beside that folder can be trusted. The folder also says whose
// takeout this is: it goes away at the very end, and without it nothing is
// written, so a disk that was unplugged is never replaced by an empty folder
// on the disk of the server.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

const UNFINISHED: &str = ".unfinished";
const OWNER: &str = "takeout-id";

pub struct Folder {
    root: PathBuf,
    id: String,
    parts: AtomicU64,
}

impl Folder {
    /// Makes the folder of a new takeout; the one around it must exist.
    pub fn make(root: &Path, id: &str) -> io::Result<Self> {
        match private_dir(root) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => own_only(root),
            made => made?,
        }
        let unfinished = root.join(UNFINISHED);
        private_dir(&unfinished)?;
        let mut owner = private_file(&unfinished.join(OWNER))?;
        owner.write_all(id.as_bytes())?;
        owner.sync_all()?;
        Ok(Self::at(root, id))
    }

    /// The folder of a takeout that goes on; `None` when it is not there.
    pub fn open(root: &Path, id: &str) -> io::Result<Option<Self>> {
        let folder = Self::at(root, id);
        if !folder.is_there() {
            return Ok(None);
        }
        for entry in fs::read_dir(root.join(UNFINISHED))? {
            let entry = entry?;
            if entry.file_name() != OWNER {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(Some(folder))
    }

    fn at(root: &Path, id: &str) -> Self {
        Self {
            root: root.to_path_buf(),
            id: id.to_string(),
            parts: AtomicU64::new(0),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn is_there(&self) -> bool {
        is_of(&self.root, &self.id)
    }

    pub fn draft(&self) -> io::Result<Draft> {
        let part = self.parts.fetch_add(1, Ordering::Relaxed);
        let path = self.root.join(UNFINISHED).join(format!("{part}.part"));
        Ok(Draft {
            file: BufWriter::with_capacity(256 * 1024, private_file(&path)?),
            sum: Sha256::new(),
            size: 0,
            path,
            broken: false,
            modified: None,
        })
    }

    /// Gives a whole file its name. Another file under that name is one an
    /// interrupted run left: names are given out by `state`, each once.
    pub fn keep(&self, mut draft: Draft, path: &str) -> io::Result<Kept> {
        // Whatever made the path, nothing is ever written beside this folder.
        let plain = |part| matches!(part, Component::Normal(_));
        if !Path::new(path).components().all(plain) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        draft.file.flush()?;
        if let Some(at) = draft.modified {
            let _ = draft.file.get_ref().set_modified(at);
        }
        let target = self.root.join(path);
        if let Some(parent) = target.parent().filter(|p| !p.is_dir()) {
            if !self.is_there() {
                return Err(io::ErrorKind::NotFound.into());
            }
            private_dirs(parent)?;
        }
        fs::rename(&draft.path, &target)?;
        Ok(Kept {
            size: draft.size,
            sha256: hex::encode(std::mem::take(&mut draft.sum).finalize()),
        })
    }

    pub fn remove(&self, path: &str) -> io::Result<()> {
        match fs::remove_file(self.root.join(path)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        }
    }

    /// Waits until everything written so far is on the disk.
    pub fn settle(&self) -> io::Result<()> {
        settle(&self.root)
    }

    /// Opens a written file to be compared with what was written. After
    /// `settle` it is read from the disk, and not from the memory of the
    /// server, which would hide a disk that is going bad.
    pub fn reread(&self, path: &str) -> io::Result<File> {
        let file = File::open(self.root.join(path))?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: the descriptor is open for the whole call. A disk that
            // cannot do it is read as it is.
            unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        }
        Ok(file)
    }

    /// Everything is written: puts it on the disk for good, so the disk may be
    /// taken away, and ends the takeout.
    pub fn finish(self) -> io::Result<()> {
        settle(&self.root)?;
        fs::remove_dir_all(self.root.join(UNFINISHED))?;
        settle(&self.root)
    }
}

/// Whether `root` holds the unfinished takeout `id`.
pub fn is_of(root: &Path, id: &str) -> bool {
    fs::read_to_string(root.join(UNFINISHED).join(OWNER)).is_ok_and(|found| found == id)
}

pub struct Kept {
    pub size: u64,
    pub sha256: String,
}

/// A file being written. Dropped without `keep`, it leaves nothing behind.
pub struct Draft {
    file: BufWriter<File>,
    sum: Sha256,
    size: u64,
    path: PathBuf,
    broken: bool,
    modified: Option<SystemTime>,
}

impl Draft {
    /// Whether writing failed, and not reading what was to be written.
    pub fn broken(&self) -> bool {
        self.broken
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// The time the original was last changed. A disk may refuse it, and the
    /// lists say it anyway.
    pub fn modified(&mut self, at: SystemTime) {
        self.modified = Some(at);
    }
}

impl Write for Draft {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes).inspect_err(|_| self.broken = true)?;
        self.sum.update(&bytes[..written]);
        self.size += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush().inspect_err(|_| self.broken = true)
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        // After `keep` there is nothing under this name.
        let _ = fs::remove_file(&self.path);
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(path)
}

fn private_dirs(path: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.recursive(true).create(path)
}

pub(super) fn private_file(path: &Path) -> io::Result<File> {
    let mut file = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.write(true).create_new(true).open(path)
}

/// Closes a folder that was there before to other accounts. A disk without
/// rights refuses, and then the person was told before the start.
fn own_only(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(0o700)) {
            tracing::warn!(folder = %path.display(), "takeout: rights of the folder not set: {e}");
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Waits until the disk with `path` holds everything written to it.
fn settle(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let folder = File::open(path)?;
        // SAFETY: the descriptor is open for the whole call.
        if unsafe { libc::syncfs(folder.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let _ = path;
        // SAFETY: takes nothing and returns nothing.
        unsafe { libc::sync() };
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
