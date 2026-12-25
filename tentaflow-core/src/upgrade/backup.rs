// =============================================================================
// File: upgrade/backup.rs - the copy of the databases taken before an update
// =============================================================================
//
// What is copied: every SQLite database of the node (the data directory at any
// depth, and `<org>/addons/<addon>/*.db` under the addon data root) and the sync
// ledger. Those are what a new version migrates or rewrites at its first start.
// What is not: the objects of the S3 store, recordings, models, blobs - a new
// version does not migrate them, and they can run to terabytes. Their indexes
// are databases and are copied.
//
// The databases are copied with SQLite's backup API rather than as files: it
// reads through the WAL, so a copy holds every committed transaction even when
// the `-wal` was never checkpointed into the main file.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::{give_to, human_bytes, owner_of, sync_dir, sync_file, write_durably};

/// File name endings a database may have; anything else is not opened to check.
const DB_EXTENSIONS: [&str; 3] = ["db", "sqlite", "sqlite3"];
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const MANIFEST: &str = "manifest.json";

/// Room kept free beyond the copy itself: the databases may grow between the
/// check and the copy, and a disk filled to the last byte breaks the server too.
pub const SPARE_BYTES: u64 = 64 * 1024 * 1024;

/// Where the data an update must be able to put back lives.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DataSet {
    /// The data directory, searched for databases at any depth.
    pub data_dir: PathBuf,
    /// The addon data root (`<org>/addons/<addon>/*.db`).
    pub addon_dir: PathBuf,
    /// Directories copied whole: the sync ledger.
    pub dirs: Vec<PathBuf>,
}

impl DataSet {
    /// Every database in the set now, sorted. `skip` is left out (the update
    /// directory, should it sit inside the data directory).
    pub fn databases(&self, skip: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        find_databases(&self.data_dir, skip, usize::MAX, &mut out);
        // `<root>/<org>/addons/<addon>/<file>`: the documents, vectors and
        // graphs beside them are addon data, not databases, and can be large.
        for org in subdirs(&self.addon_dir) {
            for addon in subdirs(&org.join("addons")) {
                find_databases(&addon, skip, 0, &mut out);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Bytes the copy will take: the databases with their WAL, and the
    /// directories.
    pub fn bytes(&self, skip: &Path) -> u64 {
        let databases: u64 = self
            .databases(skip)
            .iter()
            .map(|db| file_len(db) + file_len(&sidecar(db, "-wal")))
            .sum();
        databases + self.dirs.iter().map(|dir| tree_len(dir)).sum::<u64>()
    }
}

/// One database in the copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopiedFile {
    pub original: PathBuf,
    /// Relative to the backup directory.
    pub copy: PathBuf,
    pub owner: Option<(u32, u32)>,
    pub mode: Option<u32>,
}

/// One directory in the copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopiedDir {
    pub original: PathBuf,
    /// Relative to the backup directory.
    pub copy: PathBuf,
    /// Whether the directory existed; one that did not is removed on restore.
    pub existed: bool,
}

/// What a finished copy holds. It is written last, so a backup directory
/// without it is a copy that was cut off and cannot be restored from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub created_at: String,
    pub set: DataSet,
    pub databases: Vec<CopiedFile>,
    pub dirs: Vec<CopiedDir>,
}

impl Manifest {
    /// The manifest of a finished copy in `dir`, `None` when there is none.
    pub fn load(dir: &Path) -> Result<Option<Manifest>> {
        let path = dir.join(MANIFEST);
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(
            serde_json::from_slice(&raw).with_context(|| format!("parsing {}", path.display()))?,
        ))
    }
}

/// Checks that the disk holding `at` has room for the copy of `set`, and
/// returns the bytes it needs. `free` answers how many bytes are free on the
/// disk of a path. Nothing is changed when this fails.
pub fn check_space(set: &DataSet, at: &Path, free: &dyn Fn(&Path) -> Option<u64>) -> Result<u64> {
    let copy = set.bytes(at);
    let needed = copy + copy / 10 + SPARE_BYTES;
    let Some(available) = free(at) else {
        bail!(
            "Could not read the free space on the disk of {}, so the update cannot tell whether \
             the copy of the databases ({}) fits there. Nothing was changed.",
            at.display(),
            human_bytes(copy)
        );
    };
    if available < needed {
        bail!(
            "Not enough free disk space for the copy of the databases the update takes first: \
             it needs {} and {} is free on the disk of {}. Nothing was changed; free up space and \
             run the update again.",
            human_bytes(needed),
            human_bytes(available),
            at.display()
        );
    }
    Ok(needed)
}

/// The directory settings (`*_dir`) of the settings table, where the addon
/// data root may have been moved, read without writing to the database.
pub fn directory_overrides(main_db: &Path) -> Result<std::collections::HashMap<String, String>> {
    use rusqlite::{Connection, OpenFlags};
    let owner = owner_of(main_db);
    let found = {
        let conn = Connection::open_with_flags(
            main_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(30))?;
        let mut stmt =
            conn.prepare("SELECT key, value FROM settings WHERE key LIKE '%\\_dir' ESCAPE '\\'")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?
    };
    for suffix in ["-wal", "-shm"] {
        let side = sidecar(main_db, suffix);
        if side.exists() {
            give_to(&side, owner)?;
        }
    }
    Ok(found)
}

/// Free bytes on the disk that holds `path`.
pub fn free_bytes(path: &Path) -> Option<u64> {
    crate::services::storage_admin::disk_space(path).map(|(_, free)| free)
}

/// Copies `set` into `dir`, replacing whatever an earlier update left there.
/// `owner` receives the copy, so a service restoring it on its own can read it.
/// Run with the server stopped: the ledger is copied as files.
pub fn take(set: &DataSet, dir: &Path, owner: Option<(u32, u32)>) -> Result<Manifest> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).with_context(|| format!("removing {}", dir.display()))?;
    }
    // All of it goes to the service at once: after a power cut it is the
    // service that puts the copy back, or removes one that is not complete.
    for part in ["db", "dirs", "added"] {
        std::fs::create_dir_all(dir.join(part))
            .with_context(|| format!("creating {}", dir.display()))?;
        give_to(&dir.join(part), owner)?;
    }
    give_to(dir, owner)?;

    let mut databases = Vec::new();
    for (index, original) in set.databases(dir).into_iter().enumerate() {
        let name = original
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let copy = PathBuf::from("db").join(format!("{index:04}-{name}"));
        copy_database(&original, &dir.join(&copy))
            .with_context(|| format!("copying the database {}", original.display()))?;
        give_to(&dir.join(&copy), owner)?;
        databases.push(CopiedFile {
            owner: owner_of(&original),
            mode: file_mode(&original),
            original,
            copy,
        });
    }

    let mut dirs = Vec::new();
    for (index, original) in set.dirs.iter().enumerate() {
        let name = original
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let copy = PathBuf::from("dirs").join(format!("{index:02}-{name}"));
        let existed = original.is_dir();
        if existed {
            copy_tree(original, &dir.join(&copy), owner)
                .with_context(|| format!("copying {}", original.display()))?;
        }
        dirs.push(CopiedDir {
            original: original.clone(),
            copy,
            existed,
        });
    }
    sync_dir(dir);

    let manifest = Manifest {
        created_at: chrono::Utc::now().to_rfc3339(),
        set: set.clone(),
        databases,
        dirs,
    };
    let path = dir.join(MANIFEST);
    write_durably(&path, &serde_json::to_vec_pretty(&manifest)?)?;
    give_to(&path, owner)?;
    Ok(manifest)
}

/// Puts the copy in `dir` back. Safe to run again after it was cut off: every
/// step either finished or is repeated. Databases that appeared since the copy
/// (made by the new version) are moved into `<dir>/added`, so the old version
/// does not meet a database it never had.
pub fn restore(manifest: &Manifest, dir: &Path) -> Result<()> {
    for file in &manifest.databases {
        restore_database(file, dir)
            .with_context(|| format!("restoring the database {}", file.original.display()))?;
    }

    let known: std::collections::HashSet<&Path> = manifest
        .databases
        .iter()
        .map(|f| f.original.as_path())
        .collect();
    let added = dir.join("added");
    for (index, extra) in manifest
        .set
        .databases(dir)
        .into_iter()
        .filter(|db| !known.contains(db.as_path()))
        .enumerate()
    {
        let name = extra
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let from = sidecar(&extra, suffix);
            if from.exists() {
                move_file(&from, &added.join(format!("{index:04}-{name}{suffix}")))?;
            }
        }
        tracing::info!(
            "update rollback: {} did not exist before the update, moved to {}",
            extra.display(),
            added.display()
        );
    }

    for entry in &manifest.dirs {
        restore_dir(entry, dir)
            .with_context(|| format!("restoring {}", entry.original.display()))?;
    }
    Ok(())
}

fn restore_database(file: &CopiedFile, dir: &Path) -> Result<()> {
    let copy = dir.join(&file.copy);
    if !copy.is_file() {
        bail!("the copy {} is missing", copy.display());
    }
    // The WAL of the new version goes first: SQLite would replay it onto the
    // restored file, and its frames belong to pages that file does not have.
    for suffix in ["-wal", "-shm", "-journal"] {
        let stale = sidecar(&file.original, suffix);
        if stale.exists() {
            std::fs::remove_file(&stale)
                .with_context(|| format!("removing {}", stale.display()))?;
        }
    }
    if let Some(parent) = file.original.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let staged = sidecar(&file.original, ".restoring");
    // One that a power cut left may be root's, which the service cannot write.
    let _ = std::fs::remove_file(&staged);
    std::fs::copy(&copy, &staged).with_context(|| format!("copying {}", copy.display()))?;
    sync_file(&staged)?;
    set_mode(&staged, file.mode)?;
    give_to(&staged, file.owner)?;
    std::fs::rename(&staged, &file.original)?;
    sync_dir(file.original.parent().unwrap_or(Path::new(".")));
    Ok(())
}

fn restore_dir(entry: &CopiedDir, dir: &Path) -> Result<()> {
    let set_aside = entry.original.with_extension("from-new-version");
    if set_aside.exists() {
        std::fs::remove_dir_all(&set_aside)?;
    }
    if entry.original.exists() {
        std::fs::rename(&entry.original, &set_aside)?;
    }
    if entry.existed {
        let staged = entry.original.with_extension("restoring");
        if staged.exists() {
            std::fs::remove_dir_all(&staged)?;
        }
        copy_tree(
            &dir.join(&entry.copy),
            &staged,
            owner_of(&dir.join(&entry.copy)),
        )?;
        std::fs::rename(&staged, &entry.original)?;
    }
    if set_aside.exists() {
        std::fs::remove_dir_all(&set_aside)?;
    }
    sync_dir(entry.original.parent().unwrap_or(Path::new(".")));
    Ok(())
}

/// A consistent copy of one database through SQLite's backup API: committed
/// transactions still in the `-wal` are in it.
fn copy_database(source_path: &Path, dest: &Path) -> Result<()> {
    use rusqlite::{Connection, OpenFlags};
    let owner = owner_of(source_path);
    {
        // Opened for writing, so SQLite may recover a WAL left by a crash; on
        // close it checkpoints and removes the `-wal` and `-shm`.
        let source = Connection::open_with_flags(
            source_path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        source.busy_timeout(Duration::from_secs(30))?;
        let mut target = Connection::open(dest)?;
        rusqlite::backup::Backup::new(&source, &mut target)?.run_to_completion(
            1024,
            Duration::from_millis(10),
            None,
        )?;
    }
    sync_file(dest)?;
    // Should the files outlive the connection, they must stay the service's.
    for suffix in ["-wal", "-shm"] {
        let side = sidecar(source_path, suffix);
        if side.exists() {
            give_to(&side, owner)?;
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path, owner: Option<(u32, u32)>) -> Result<()> {
    std::fs::create_dir_all(to)?;
    give_to(to, owner)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target, owner)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
            sync_file(&target)?;
            give_to(&target, owner)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &target)?;
                give_to(&target, owner)?;
            }
        }
    }
    sync_dir(to);
    Ok(())
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Another disk: rename cannot cross it.
    std::fs::copy(from, to)?;
    std::fs::remove_file(from)?;
    Ok(())
}

fn find_databases(dir: &Path, skip: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if dir.starts_with(skip) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            if depth > 0 && !path.starts_with(skip) {
                find_databases(&path, skip, depth - 1, out);
            }
        } else if kind.is_file() && is_database(&path) {
            out.push(path);
        }
    }
}

fn is_database(path: &Path) -> bool {
    use std::io::Read;
    let has_extension = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| DB_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
    if !has_extension {
        return false;
    }
    let mut magic = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_ok()
        && &magic == SQLITE_MAGIC
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

/// `<db><suffix>`: SQLite names its side files by appending to the full name.
fn sidecar(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn tree_len(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(entry.path()),
                Ok(kind) if kind.is_file() => {
                    total += entry.metadata().map(|m| m.len()).unwrap_or(0)
                }
                _ => {}
            }
        }
    }
    total
}

#[cfg(unix)]
fn file_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).ok().map(|m| m.permissions().mode())
}

#[cfg(not(unix))]
fn file_mode(_path: &Path) -> Option<u32> {
    None
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: Option<u32>) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = mode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| anyhow!("setting the mode of {}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: Option<u32>) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn wal_db(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        // Nothing reaches the main file until asked, as on a busy server.
        conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        conn.execute_batch("CREATE TABLE t (v TEXT NOT NULL)")
            .unwrap();
        conn
    }

    fn values(path: &Path) -> Vec<String> {
        let conn = Connection::open(path).unwrap();
        let mut stmt = conn.prepare("SELECT v FROM t ORDER BY rowid").unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(|v| v.unwrap())
            .collect()
    }

    fn set_in(home: &Path) -> DataSet {
        DataSet {
            data_dir: home.join("data"),
            addon_dir: home.join("orgs"),
            dirs: vec![home.join("sync")],
        }
    }

    #[test]
    fn the_copy_holds_what_is_still_only_in_the_wal() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        std::fs::create_dir_all(home.join("data")).unwrap();
        let db = home.join("data/tentaflow.db");
        let live = wal_db(&db);
        live.execute("INSERT INTO t VALUES ('before the update')", [])
            .unwrap();
        assert!(
            file_len(&sidecar(&db, "-wal")) > 0,
            "the row must sit in the WAL for this test to mean anything"
        );

        let backup = home.join("update/backup");
        let manifest = take(&set_in(home), &backup, None).unwrap();
        drop(live);

        assert_eq!(manifest.databases.len(), 1);
        assert_eq!(
            values(&backup.join(&manifest.databases[0].copy)),
            ["before the update"]
        );
    }

    #[test]
    fn restore_puts_back_databases_and_the_ledger_and_sets_new_ones_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let addon = home.join("orgs/org-default/addons/contacts");
        std::fs::create_dir_all(home.join("data/flow-jobs")).unwrap();
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(home.join("sync/ledger")).unwrap();
        std::fs::write(home.join("sync/ledger/0.jnl"), b"old journal").unwrap();
        for db in [
            home.join("data/tentaflow.db"),
            home.join("data/flow-jobs/jobs.db"),
            addon.join("data.db"),
        ] {
            let conn = wal_db(&db);
            conn.execute("INSERT INTO t VALUES ('old')", []).unwrap();
        }
        // Not a database, though it is in the data directory.
        std::fs::write(home.join("data/notes.db"), b"plain text").unwrap();

        let backup = home.join("update/backup");
        let manifest = take(&set_in(home), &backup, None).unwrap();
        assert_eq!(manifest.databases.len(), 3);

        // What the new version does at its first start.
        for db in [home.join("data/tentaflow.db"), addon.join("data.db")] {
            let conn = Connection::open(&db).unwrap();
            conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            conn.execute("INSERT INTO t VALUES ('migrated')", [])
                .unwrap();
            // Left open below: the restore must not take the new WAL along.
            std::mem::forget(conn);
        }
        wal_db(&home.join("data/added-by-new-version.db"));
        std::fs::write(home.join("sync/ledger/0.jnl"), b"new journal").unwrap();
        std::fs::write(home.join("sync/ledger/1.jnl"), b"new segment").unwrap();

        restore(&manifest, &backup).unwrap();

        assert_eq!(values(&home.join("data/tentaflow.db")), ["old"]);
        assert_eq!(values(&home.join("data/flow-jobs/jobs.db")), ["old"]);
        assert_eq!(values(&addon.join("data.db")), ["old"]);
        assert!(!home.join("data/added-by-new-version.db").exists());
        assert!(backup.join("added").read_dir().unwrap().count() > 0);
        assert_eq!(
            std::fs::read(home.join("sync/ledger/0.jnl")).unwrap(),
            b"old journal"
        );
        assert!(!home.join("sync/ledger/1.jnl").exists());
        assert_eq!(
            std::fs::read(home.join("data/notes.db")).unwrap(),
            b"plain text"
        );

        // Cut off and run again: the same result.
        restore(&manifest, &backup).unwrap();
        assert_eq!(values(&home.join("data/tentaflow.db")), ["old"]);
    }

    #[test]
    fn no_room_for_the_copy_refuses_with_both_numbers() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        std::fs::create_dir_all(home.join("data")).unwrap();
        let conn = wal_db(&home.join("data/tentaflow.db"));
        conn.execute("INSERT INTO t VALUES (?1)", [&"x".repeat(100_000)])
            .unwrap();
        drop(conn);

        let set = set_in(home);
        let at = home.join("update");
        let err = check_space(&set, &at, &|_| Some(1000))
            .unwrap_err()
            .to_string();
        assert!(err.contains("Not enough free disk space"), "{err}");
        assert!(err.contains("1000 B is free"), "{err}");
        assert!(err.contains("Nothing was changed"), "{err}");

        let err = check_space(&set, &at, &|_| None).unwrap_err().to_string();
        assert!(err.contains("Could not read the free space"), "{err}");

        let needed = check_space(&set, &at, &|_| Some(u64::MAX)).unwrap();
        assert!(needed > set.bytes(&at));
    }
}
