// =============================================================================
// File: upgrade/mod.rs - keeping the customer's data and setup across updates
// =============================================================================
//
// `tentaflow update` swaps the program, and the new version migrates the
// databases at its first start. An older version refuses a database a newer one
// has migrated, so going back by pointing `current` at the old directory is not
// a way back on its own. This module is what makes one:
//
// - `backup`: before anything changes, a copy of every SQLite database (the
//   WAL included, through SQLite's own backup API) and of the sync ledger, after
//   checking that the disk has room for it.
// - `inventory`: what the customer has set up - settings, flows and whether they
//   pass the check, addons and their state, services, API keys, buckets - taken
//   before the update and again after the new version started, and compared.
// - `journal`: a record on disk of how far an update got, so an update cut off
//   half way (a power cut, a killed process) is undone at the next start of the
//   service, and `apply`: the update itself, which goes back to the old version
//   and the copied databases when the new one does not come up or loses
//   something.
// - `server`: the running server's part - the two inventories, and finishing
//   the check when the updater went away before it did (Ctrl+C, a dropped SSH
//   session) while the new version runs on.
//
// Everything lives under `<TENTAFLOW_HOME>/update/`, which the service may
// write to even where the install prefix is read-only for it (the systemd unit
// allows only the home and the config directory).

pub mod apply;
pub mod backup;
pub mod inventory;
pub mod journal;
pub mod server;

use std::path::{Path, PathBuf};

/// The directory of one installation's update records: journal, lock, backup,
/// inventories.
pub fn update_dir(home: &Path) -> PathBuf {
    home.join("update")
}

/// Unix owner of a file, so that files the updater writes as root can be handed
/// to the user the service runs as. `None` elsewhere.
#[cfg(unix)]
pub(crate) fn owner_of(path: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.uid(), m.gid()))
}

#[cfg(not(unix))]
pub(crate) fn owner_of(_path: &Path) -> Option<(u32, u32)> {
    None
}

/// Gives `path` to `owner` when it belongs to someone else. A file root made in
/// the service's home would otherwise stay unwritable for the service: SQLite
/// then refuses to open a database whose `-shm` it cannot write.
#[cfg(unix)]
pub(crate) fn give_to(path: &Path, owner: Option<(u32, u32)>) -> std::io::Result<()> {
    let Some((uid, gid)) = owner else {
        return Ok(());
    };
    if owner_of(path) == Some((uid, gid)) {
        return Ok(());
    }
    std::os::unix::fs::lchown(path, Some(uid), Some(gid))
}

#[cfg(not(unix))]
pub(crate) fn give_to(_path: &Path, _owner: Option<(u32, u32)>) -> std::io::Result<()> {
    Ok(())
}

/// Writes `bytes` to `path` so that a reader sees the old file or the new one,
/// never half of one, and the new one survives a power cut once this returns.
pub(crate) fn write_durably(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    // One that a power cut left may be root's, and the service could not write
    // to it; the directory is the service's, so it may remove it.
    let _ = std::fs::remove_file(&tmp);
    {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    sync_dir(path.parent().unwrap_or(Path::new(".")));
    Ok(())
}

/// Flushes one file to disk. Windows flushes only through a handle that may
/// write; on Unix a program that runs cannot be opened for writing.
pub(crate) fn sync_file(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(path)?
        .sync_all()
}

/// Flushes every file under `dir` to disk, and the entry of `dir` itself.
/// Without it a power cut after the switch to a new version leaves its program
/// cut short on the disk: neither that version nor the way back would start.
pub(crate) fn sync_tree(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            sync_file(&entry.path())?;
        }
    }
    sync_dir(dir);
    if let Some(parent) = dir.parent() {
        sync_dir(parent);
    }
    Ok(())
}

/// Flushes a directory entry change (a rename, a new file) to disk. Windows has
/// no handle for a directory to flush; NTFS journals the rename itself.
pub fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = std::fs::File::open(dir) {
        let _ = handle.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Bytes as a person reads them in a message.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
