// ===== File: flow_engine/places.rs - the folder or bucket a block of a flow reads and writes =====
//
// A block names its place itself: a folder of this server or a bucket of the data storage
// of this node. Only an administrator may give a folder, and a bucket only somebody who
// may read or write there; the save of a flow checks it and keeps in the block who chose
// the bucket. A bucket is then read and written as that person, by the data storage
// itself, on every run: their rights decide, and its access log names them and the flow.
// A folder may not overlap the data of this node, a name never leads out of its place
// (`..`, a link), and a file is written whole or not at all.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::s3::console::{Person, Refused, Whole};

/// The largest file a flow reads or writes. Documents travel whole in a run.
pub const LARGEST: u64 = 64 * 1024 * 1024;
/// A dictionary of codes (the table of LOINC, the concepts of SNOMED CT) is larger.
pub const LARGEST_DICTIONARY: u64 = 1024 * 1024 * 1024;
const LONGEST_NAME: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Place {
    /// A folder of this server.
    Folder { path: String },
    /// A bucket of the data storage of this node; names begin with `prefix`.
    Bucket {
        instance: String,
        bucket: String,
        #[serde(default)]
        prefix: String,
    },
}

/// Who a bucket is read or written for: the person who chose it in the block, and the
/// flow of the block.
#[derive(Clone, Copy)]
pub struct Grant<'a> {
    pub db: &'a DbPool,
    /// The account of the person.
    pub by: &'a str,
    pub flow: &'a str,
    /// The cipher of the settings of this node, which keeps the person's key. `None`
    /// while the node has none.
    pub cipher: Option<&'a std::sync::Arc<SettingsCipher>>,
}

/// Why a file could not be read or written. Never holds the name of the file: it may
/// name a patient.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlaceError {
    #[error("the folder is not one flows may use: {0}")]
    Folder(&'static str),
    #[error("the name of the file is not one a place can hold")]
    Name,
    #[error("there is no such file")]
    Missing,
    #[error("the file is larger than {0} bytes")]
    TooLarge(u64),
    #[error("the data storage of this place is not running")]
    NotRunning,
    #[error("the bucket is not kept on this node")]
    NoBucket,
    #[error("the person who chose the bucket may no longer use it there; choose the bucket again")]
    Grantor,
    #[error("the file could not be read or written")]
    Failed,
}

/// What is wrong with a place, before any file is read: `code` for the console, which
/// words it in the reader's language.
pub fn check(place: &Place) -> Result<(), (&'static str, &'static str)> {
    match place {
        Place::Folder { path } => check_folder(Path::new(path)),
        Place::Bucket {
            instance,
            bucket,
            prefix,
        } => {
            if instance.trim().is_empty() || bucket.trim().is_empty() {
                return Err(("bucket", "choose the bucket"));
            }
            if !prefix.is_empty() && relative(prefix.trim_end_matches('/')).is_err() {
                return Err(("prefix", "the folder in the bucket is not valid"));
            }
            Ok(())
        }
    }
}

/// A folder of flows is a whole folder of its own, away from what this node keeps.
fn check_folder(path: &Path) -> Result<(), (&'static str, &'static str)> {
    if !path.is_absolute() {
        return Err(("folder_whole", "a folder is given by its whole path"));
    }
    let real = path.canonicalize().map_err(|_| {
        (
            "folder_missing",
            "the folder does not exist or cannot be opened",
        )
    })?;
    if !real.is_dir() {
        return Err(("folder_missing", "the path is not a folder"));
    }
    if real.parent().is_none() {
        return Err(("folder_disk", "the whole disk cannot be a place for files"));
    }
    let ours = std::iter::once(crate::paths::tentaflow_home().to_path_buf()).chain(
        crate::paths::ALL_STORAGE_CATEGORIES
            .iter()
            .map(|category| crate::paths::category_dir(*category)),
    );
    for dir in ours {
        let dir = dir.canonicalize().unwrap_or(dir);
        if real.starts_with(&dir) || dir.starts_with(&real) {
            return Err(("folder_ours", "the folder holds data of this server"));
        }
    }
    Ok(())
}

/// The name split into its folders, each a plain name.
pub(crate) fn relative(name: &str) -> Result<PathBuf, PlaceError> {
    let is_plain = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.chars().any(|c| c.is_control() || c == '\\')
    };
    if name.len() > LONGEST_NAME || name.starts_with('/') || !name.split('/').all(is_plain) {
        return Err(PlaceError::Name);
    }
    let path = PathBuf::from(name);
    if !path
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(PlaceError::Name);
    }
    Ok(path)
}

/// Reads a whole file of a place.
pub async fn read(
    place: &Place,
    name: &str,
    largest: u64,
    grant: Option<Grant<'_>>,
) -> Result<Vec<u8>, PlaceError> {
    let inside = relative(name)?;
    match place {
        Place::Folder { path } => {
            // The folder is asked again: it may have become a link to data of this node.
            check_folder(Path::new(path)).map_err(|(_, says)| PlaceError::Folder(says))?;
            let root = PathBuf::from(path);
            tokio::task::spawn_blocking(move || read_file(&root, &inside, largest))
                .await
                .map_err(|_| PlaceError::Failed)?
        }
        Place::Bucket {
            instance,
            bucket,
            prefix,
        } => {
            let person = as_grantor(instance, bucket, grant)?;
            let key = key_of(prefix, name);
            match person.get(bucket, &key, largest).await {
                Ok(Whole::Read(bytes)) => Ok(bytes),
                Ok(Whole::TooLarge) => Err(PlaceError::TooLarge(largest)),
                Ok(Whole::Refused(refused)) => Err(refusal(&refused)),
                Err(_) => Err(PlaceError::Failed),
            }
        }
    }
}

fn read_file(root: &Path, inside: &Path, largest: u64) -> Result<Vec<u8>, PlaceError> {
    let root = root.canonicalize().map_err(|_| PlaceError::Failed)?;
    let file = root
        .join(inside)
        .canonicalize()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => PlaceError::Missing,
            _ => PlaceError::Failed,
        })?;
    // A link inside the folder may lead anywhere.
    if !file.starts_with(&root) {
        return Err(PlaceError::Name);
    }
    let size = std::fs::metadata(&file)
        .map_err(|_| PlaceError::Failed)?
        .len();
    if size > largest {
        return Err(PlaceError::TooLarge(largest));
    }
    std::fs::read(&file).map_err(|_| PlaceError::Failed)
}

/// Writes a whole file of a place, in place of one of that name.
pub async fn write(
    place: &Place,
    name: &str,
    bytes: Vec<u8>,
    grant: Option<Grant<'_>>,
) -> Result<(), PlaceError> {
    let inside = relative(name)?;
    if bytes.len() as u64 > LARGEST {
        return Err(PlaceError::TooLarge(LARGEST));
    }
    match place {
        Place::Folder { path } => {
            check_folder(Path::new(path)).map_err(|(_, says)| PlaceError::Folder(says))?;
            let root = PathBuf::from(path);
            tokio::task::spawn_blocking(move || write_file(&root, &inside, &bytes))
                .await
                .map_err(|_| PlaceError::Failed)?
        }
        Place::Bucket {
            instance,
            bucket,
            prefix,
        } => {
            let person = as_grantor(instance, bucket, grant)?;
            match person.put(bucket, &key_of(prefix, name), bytes).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(refused)) => Err(refusal(&refused)),
                Err(_) => Err(PlaceError::Failed),
            }
        }
    }
}

/// Whether the person who chose a bucket may still read, or write, the file there. Asked
/// on every run of what a block keeps from an earlier one, so that what was read for them
/// is not used once they may not read it.
pub async fn still_allowed(
    place: &Place,
    name: &str,
    write: bool,
    grant: Option<Grant<'_>>,
) -> Result<(), PlaceError> {
    let Place::Bucket {
        instance,
        bucket,
        prefix,
    } = place
    else {
        return Ok(());
    };
    let person = as_grantor(instance, bucket, grant)?;
    let operation = if write { "PutObject" } else { "GetObject" };
    match person
        .may(operation, bucket, Some(&key_of(prefix, name)), None)
        .await
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(PlaceError::Grantor),
        Err(_) => Err(PlaceError::Failed),
    }
}

/// The name of a file in a bucket: the folder of the block, then the name.
fn key_of(prefix: &str, name: &str) -> String {
    match prefix {
        "" => name.to_string(),
        folder if folder.ends_with('/') => format!("{folder}{name}"),
        folder => format!("{folder}/{name}"),
    }
}

/// The person who chose the bucket, as a client of the data storage of this node. Nobody
/// may be, when nobody chose it here, or when their account is closed.
fn as_grantor(
    instance: &str,
    bucket: &str,
    grant: Option<Grant<'_>>,
) -> Result<Person, PlaceError> {
    let grant = grant.ok_or(PlaceError::Grantor)?;
    let account = crate::db::repository::get_user_account_by_id(grant.db, grant.by)
        .map_err(|_| PlaceError::Failed)?;
    if !account.is_some_and(|account| account.is_active) {
        return Err(PlaceError::Grantor);
    }
    let row = crate::db::repository::s3::s3_bucket_get(grant.db, instance, bucket)
        .map_err(|_| PlaceError::Failed)?
        .filter(|row| row.home_node == crate::s3::local_node_id())
        .ok_or(PlaceError::NoBucket)?;
    let cipher = grant.cipher.ok_or(PlaceError::NotRunning)?;
    let kept = Some((row.bucket.clone(), row.bucket_id.clone()));
    let person = Person::open(grant.db, cipher, instance, &row.org_id, grant.by, kept)
        .map_err(|_| PlaceError::Failed)?
        .ok_or(PlaceError::NotRunning)?;
    Ok(person.on_behalf_of(format!("TentaFlow flow {}", grant.flow)))
}

/// Why the data storage refused the person.
fn refusal(refused: &Refused) -> PlaceError {
    match (refused.code.as_str(), refused.status) {
        ("NoSuchBucket", _) => PlaceError::NoBucket,
        ("NoSuchKey" | "NoSuchVersion", _) | ("", 404) => PlaceError::Missing,
        ("AccessDenied", _) | ("", 403) => PlaceError::Grantor,
        _ if refused.delete_marker => PlaceError::Missing,
        _ => PlaceError::Failed,
    }
}

fn write_file(root: &Path, inside: &Path, bytes: &[u8]) -> Result<(), PlaceError> {
    let root = root.canonicalize().map_err(|_| PlaceError::Failed)?;
    let target = root.join(inside);
    let folder = target.parent().ok_or(PlaceError::Name)?;
    std::fs::create_dir_all(folder).map_err(|_| PlaceError::Failed)?;
    let folder = folder.canonicalize().map_err(|_| PlaceError::Failed)?;
    if !folder.starts_with(&root) {
        return Err(PlaceError::Name);
    }
    let file_name = target.file_name().ok_or(PlaceError::Name)?;
    let mut temporary = tempfile::NamedTempFile::new_in(&folder).map_err(|_| PlaceError::Failed)?;
    temporary.write_all(bytes).map_err(|_| PlaceError::Failed)?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|_| PlaceError::Failed)?;
    // A rename puts the new file in place of a link of that name, never behind it.
    temporary
        .persist(folder.join(file_name))
        .map_err(|_| PlaceError::Failed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &Path) -> Place {
        Place::Folder {
            path: path.to_string_lossy().into_owned(),
        }
    }

    #[tokio::test]
    async fn a_name_never_leads_out_of_its_place() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("tajne.txt"), "x").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let place = folder(dir.path());
        for name in [
            "../tajne.txt",
            "/etc/passwd",
            "a/../../tajne.txt",
            "",
            "a//b",
            "a\\b",
        ] {
            assert_eq!(
                read(&place, name, LARGEST, None).await,
                Err(PlaceError::Name),
                "{name}"
            );
            assert_eq!(
                write(&place, name, vec![1], None).await,
                Err(PlaceError::Name),
                "{name}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
            let led = read(&place, "link/tajne.txt", LARGEST, None).await;
            assert_eq!(led, Err(PlaceError::Name));
            assert_eq!(
                write(&place, "link/nowy.txt", vec![1], None).await,
                Err(PlaceError::Name)
            );
            assert!(!outside.path().join("nowy.txt").exists());
        }

        write(&place, "2026/12/pacjent.json", b"{}".to_vec(), None)
            .await
            .unwrap();
        let back = read(&place, "2026/12/pacjent.json", LARGEST, None)
            .await
            .unwrap();
        assert_eq!(back, b"{}");
        assert_eq!(
            read(&place, "brak.json", LARGEST, None).await,
            Err(PlaceError::Missing)
        );
        assert_eq!(
            read(&place, "2026/12/pacjent.json", 1, None).await,
            Err(PlaceError::TooLarge(1))
        );
    }

    #[tokio::test]
    async fn a_folder_of_this_server_is_not_a_place() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(check(&folder(dir.path())), Ok(()));
        let code = |path: &Path| check(&folder(path)).unwrap_err().0;
        let home = crate::paths::tentaflow_home();
        if home.is_dir() {
            assert_eq!(code(home), "folder_ours");
            let refused = read(&folder(home), "x.json", LARGEST, None).await;
            assert!(matches!(refused, Err(PlaceError::Folder(_))), "{refused:?}");
        }
        assert_eq!(code(Path::new("/")), "folder_disk");
        assert_eq!(code(Path::new("wzgledna")), "folder_whole");
        let bucket = |bucket: &str, prefix: &str| Place::Bucket {
            instance: "s3-1".into(),
            bucket: bucket.into(),
            prefix: prefix.into(),
        };
        assert_eq!(check(&bucket("wyniki", "2026/")), Ok(()));
        assert_eq!(check(&bucket("", "")).unwrap_err().0, "bucket");
        assert_eq!(check(&bucket("wyniki", "../")).unwrap_err().0, "prefix");
    }

    /// A bucket is used only for the person who chose it, and a name stays under the
    /// folder of the block whoever chose it.
    #[tokio::test]
    async fn a_bucket_nobody_chose_is_not_used_and_a_name_stays_in_its_folder() {
        let place = Place::Bucket {
            instance: "s3-1".into(),
            bucket: "wyniki".into(),
            prefix: "fhir/".into(),
        };
        let unread = read(&place, "wynik.json", LARGEST, None).await;
        assert_eq!(unread, Err(PlaceError::Grantor));
        let unwritten = write(&place, "wynik.json", vec![1], None).await;
        assert_eq!(unwritten, Err(PlaceError::Grantor));
        for name in ["../wynik.json", "/wynik.json", "a/../../wynik.json"] {
            assert_eq!(
                read(&place, name, LARGEST, None).await,
                Err(PlaceError::Name)
            );
            let out = write(&place, name, vec![1], None).await;
            assert_eq!(out, Err(PlaceError::Name), "{name}");
        }
        assert_eq!(key_of("fhir/", "a.json"), "fhir/a.json");
        assert_eq!(key_of("fhir", "a.json"), "fhir/a.json");
        assert_eq!(key_of("", "a.json"), "a.json");
    }
}
