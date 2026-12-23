// ===== File: services/takeout/place.rs - whether a takeout may be written to a folder =====

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::folder;
use crate::db::DbPool;
use crate::paths;

/// Left free on a disk the server keeps its own data on.
const KEPT_FOR_SERVER: u64 = 2 << 30;
/// Left free on any other disk, for the lists written at the end.
const KEPT_ELSEWHERE: u64 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("the path must be absolute")]
    NotAbsolute,
    /// Neither the folder nor the one around it exists.
    #[error("there is no such folder")]
    Missing,
    #[error("this is a file, not a folder")]
    NotAFolder,
    #[error("the program keeps its own data here")]
    ProgramData,
    #[error("the folder is not empty")]
    NotEmpty,
    #[error("the server may not write here")]
    NoWriting,
}

impl Problem {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotAbsolute => "not_absolute",
            Self::Missing => "missing",
            Self::NotAFolder => "not_a_folder",
            Self::ProgramData => "program_data",
            Self::NotEmpty => "not_empty",
            Self::NoWriting => "no_writing",
        }
    }
}

#[derive(Debug)]
pub struct Place {
    /// Without links on the way.
    pub root: PathBuf,
    /// Bytes a takeout may use.
    pub room: u64,
    /// Whether files there can be closed to other accounts. exFAT and many
    /// network shares cannot do it.
    pub keeps_rights: bool,
}

/// A folder that is not there yet, for a takeout made today inside `around`.
pub fn new_folder(around: &Path) -> PathBuf {
    let name = format!("tentaflow-{}", chrono::Local::now().format("%Y-%m-%d"));
    let mut folder = around.join(&name);
    let mut next = 2;
    while fs::symlink_metadata(&folder).is_ok() {
        folder = around.join(format!("{name}-{next}"));
        next += 1;
    }
    folder
}

/// Looks at a folder chosen for a new takeout and changes nothing in it.
pub fn check(db: &DbPool, chosen: &Path) -> Result<Place, Problem> {
    if !chosen.is_absolute() || chosen.components().any(|c| c == Component::ParentDir) {
        return Err(Problem::NotAbsolute);
    }
    let (root, there) = real(chosen)?;
    if inside_program_data(&root) || crate::s3::check_category_move(db, &root, &root).is_err() {
        return Err(Problem::ProgramData);
    }
    if there {
        let mut held = fs::read_dir(&root).map_err(|_| Problem::NoWriting)?;
        if held.next().is_some() {
            return Err(Problem::NotEmpty);
        }
    }
    let around = if there {
        root.as_path()
    } else {
        root.parent().ok_or(Problem::Missing)?
    };
    let keeps_rights = try_writing(around).map_err(|_| Problem::NoWriting)?;
    Ok(Place {
        room: room(around).unwrap_or(0),
        keeps_rights,
        root,
    })
}

/// The path without links, and whether the folder is there already.
fn real(chosen: &Path) -> Result<(PathBuf, bool), Problem> {
    match fs::canonicalize(chosen) {
        Ok(root) if root.is_dir() => Ok((root, true)),
        Ok(_) => Err(Problem::NotAFolder),
        Err(_) => {
            let (around, name) = chosen
                .parent()
                .zip(chosen.file_name())
                .ok_or(Problem::Missing)?;
            // A link that leads nowhere is not a free name.
            if fs::symlink_metadata(chosen).is_ok() {
                return Err(Problem::Missing);
            }
            let around = fs::canonicalize(around).map_err(|_| Problem::Missing)?;
            if around.is_dir() {
                Ok((around.join(name), false))
            } else {
                Err(Problem::Missing)
            }
        }
    }
}

fn inside_program_data(root: &Path) -> bool {
    let own: Vec<PathBuf> = std::iter::once(paths::tentaflow_home().to_path_buf())
        .chain(paths::ALL_STORAGE_CATEGORIES.map(paths::category_dir))
        .chain([paths::cache_dir(), crate::addon::bundled::packages_root()])
        .collect();
    root.ancestors()
        .any(|around| own.iter().any(|own| same(around, own)))
}

/// Whether two paths lead to one folder or file, also one mounted a second
/// time under another path.
pub fn same(one: &Path, other: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(one), Ok(other)) = (fs::metadata(one), fs::metadata(other)) {
            return (one.dev(), one.ino()) == (other.dev(), other.ino());
        }
    }
    match (fs::canonicalize(one), fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => one == other,
    }
}

/// Writes a file and takes it away. Says whether it could be closed to others.
fn try_writing(folder: &Path) -> io::Result<bool> {
    let probe = folder.join(format!(".tentaflow-{}", uuid::Uuid::new_v4().simple()));
    let file = folder::private_file(&probe)?;
    let read = file.metadata().map(|found| closed(&found));
    drop(file);
    fs::remove_file(&probe)?;
    read
}

#[cfg(unix)]
fn closed(file: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    file.permissions().mode() & 0o077 == 0
}

/// Elsewhere the rights come from the folder around, which is not known.
#[cfg(not(unix))]
fn closed(_file: &fs::Metadata) -> bool {
    false
}

/// Bytes that may still be written to the disk with `path`: some stay free,
/// more of them where the server itself writes.
pub fn room(path: &Path) -> Option<u64> {
    let kept = if on_disk_of_server(path) {
        KEPT_FOR_SERVER
    } else {
        KEPT_ELSEWHERE
    };
    Some(free(path)?.saturating_sub(kept))
}

#[cfg(unix)]
fn on_disk_of_server(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let disk = |path: &Path| fs::metadata(path).ok().map(|found| found.dev());
    let disk_of_path = disk(path);
    disk_of_path.is_some()
        && paths::ALL_STORAGE_CATEGORIES
            .iter()
            .any(|kind| disk(&paths::category_dir(*kind)) == disk_of_path)
}

#[cfg(not(unix))]
fn on_disk_of_server(_path: &Path) -> bool {
    true
}

#[cfg(unix)]
fn free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut found = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends with a zero and `found` has room for the answer,
    // which is read only after the call says it was written.
    let found = unsafe {
        if libc::statvfs(path.as_ptr(), found.as_mut_ptr()) != 0 {
            return None;
        }
        found.assume_init()
    };
    #[allow(clippy::unnecessary_cast)] // u32 on macOS
    Some(found.f_bavail as u64 * found.f_frsize as u64)
}

#[cfg(not(unix))]
fn free(path: &Path) -> Option<u64> {
    crate::services::storage_admin::disk_space(path).map(|(_, free)| free)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::StorageCategory;

    #[cfg(unix)]
    #[test]
    fn a_folder_of_the_program_is_refused_also_through_a_link() {
        let _alone = paths::lock_category_overrides();
        let own = tempfile::tempdir().unwrap();
        let disk = tempfile::tempdir().unwrap();
        let before = paths::category_override(StorageCategory::Recordings);
        paths::set_category_override(
            StorageCategory::Recordings,
            Some(own.path().to_string_lossy().into_owned()),
        );
        let link = disk.path().join("nagrania");
        std::os::unix::fs::symlink(own.path(), &link).unwrap();
        fs::write(disk.path().join("plik"), "x").unwrap();

        let db = crate::db::init(&disk.path().join("test.db")).unwrap();
        let refused = |path: &Path| check(&db, path).unwrap_err();
        assert_eq!(refused(&own.path().join("export")), Problem::ProgramData);
        assert_eq!(refused(&link), Problem::ProgramData);
        assert_eq!(refused(&link.join("export")), Problem::ProgramData);
        assert_eq!(refused(disk.path()), Problem::NotEmpty);
        assert_eq!(refused(&disk.path().join("plik")), Problem::NotAFolder);
        assert_eq!(refused(&disk.path().join("a/b")), Problem::Missing);
        assert_eq!(refused(&disk.path().join("a/../b")), Problem::NotAbsolute);
        assert_eq!(refused(Path::new("export")), Problem::NotAbsolute);

        let place = check(&db, &disk.path().join("export")).unwrap();
        assert!(place.keeps_rights);
        assert!(!place.root.exists(), "looking must not make the folder");

        let first = new_folder(disk.path());
        fs::write(&first, "x").unwrap();
        let second = new_folder(disk.path());
        assert!(first != second && !second.exists());
        assert!(check(&db, &second).is_ok());
        assert_eq!(refused(&new_folder(own.path())), Problem::ProgramData);
        paths::set_category_override(
            StorageCategory::Recordings,
            before.map(|path| path.to_string_lossy().into_owned()),
        );
    }
}
