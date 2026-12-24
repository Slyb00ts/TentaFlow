// ===== File: flow_engine/places.rs - the folders and buckets an administrator lets flows read and write =====
//
// A flow names a place by its id and a file inside it by a relative name; it never names
// a path of the server. A folder may not overlap the data of this node, a name never
// leads out of its place (`..`, a link), and a file is written whole or not at all.
//
// The list is one setting of this node: a folder is a path of this machine, so it is
// not handed to other nodes.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use bytes::Bytes;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use tentaflow_s3::store::engine::{GetParams, PutParams};
use tentaflow_s3::store::io::BoxError;

use crate::db::{repository, DbPool};

/// The key of the setting that holds the list.
pub const SETTING: &str = "flows.file_places";
/// The largest file a flow reads or writes. Documents travel whole in a run.
pub const LARGEST: u64 = 64 * 1024 * 1024;
/// A dictionary of codes (the table of LOINC, the concepts of SNOMED CT) is larger.
pub const LARGEST_DICTIONARY: u64 = 1024 * 1024 * 1024;
const MOST_PLACES: usize = 100;
const LONGEST_NAME: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Where {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub id: String,
    /// What people call it: "Wyniki z laboratorium".
    pub name: String,
    #[serde(flatten)]
    pub at: Where,
    /// Flows may also write there, not only read.
    #[serde(default)]
    pub writable: bool,
}

/// Why a file could not be read or written. Never holds the name of the file: it may
/// name a patient.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlaceError {
    #[error("there is no such place for files, or it was removed")]
    Unknown,
    #[error("flows may only read from this place")]
    ReadOnly,
    #[error("the name of the file is not one a place can hold")]
    Name,
    #[error("there is no such file")]
    Missing,
    #[error("the file is larger than {0} bytes")]
    TooLarge(u64),
    #[error("the data storage of this place is not running")]
    NotRunning,
    #[error("the file could not be read or written")]
    Failed,
}

/// The places of this node, as the administrator left them.
pub fn all(db: &DbPool) -> Vec<Place> {
    let stored = repository::get_setting(db, SETTING).ok().flatten();
    stored
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn find(db: &DbPool, id: &str) -> Result<Place, PlaceError> {
    all(db)
        .into_iter()
        .find(|place| place.id == id)
        .ok_or(PlaceError::Unknown)
}

/// Why a list of places is not stored. `code` is for the console, which words it in the
/// reader's language; `place` names the place it is about.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("refusal:file_places_{code} {place:?}: {says}")]
pub struct Refused {
    pub code: &'static str,
    pub place: String,
    says: &'static str,
}

fn refused(code: &'static str, place: &Place, says: &'static str) -> Refused {
    Refused {
        code,
        place: place.name.clone(),
        says,
    }
}

/// Refuses a list that could not be used, before it is stored. `is_running` says whether
/// an instance of the data storage runs on this node; a bucket it lacks is said when a
/// flow first reaches for it.
pub fn check_setting(value: &str, is_running: impl Fn(&str) -> bool) -> Result<(), Refused> {
    let whole = |code, says| Refused {
        code,
        place: String::new(),
        says,
    };
    let places: Vec<Place> = serde_json::from_str(value)
        .map_err(|_| whole("list", "the list of places is not valid"))?;
    if places.len() > MOST_PLACES {
        return Err(whole("too_many", "there may be at most 100 places"));
    }
    let mut ids = std::collections::HashSet::new();
    for place in &places {
        if place.id.trim().is_empty() || !ids.insert(place.id.as_str()) {
            return Err(refused("id", place, "every place needs an id of its own"));
        }
        if place.name.trim().is_empty() {
            return Err(refused("name", place, "every place needs a name"));
        }
        match &place.at {
            Where::Folder { path } => {
                check_folder(Path::new(path)).map_err(|(code, says)| refused(code, place, says))?
            }
            Where::Bucket {
                instance,
                bucket,
                prefix,
            } => {
                if bucket.trim().is_empty() {
                    return Err(refused("bucket", place, "the place needs a bucket"));
                }
                if !is_running(instance) {
                    let says = "the data storage is not running on this node";
                    return Err(refused("not_running", place, says));
                }
                if !prefix.is_empty() && relative(prefix.trim_end_matches('/')).is_err() {
                    let says = "the folder in the bucket is not valid";
                    return Err(refused("prefix", place, says));
                }
            }
        }
    }
    Ok(())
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
fn relative(name: &str) -> Result<PathBuf, PlaceError> {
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
pub async fn read(place: &Place, name: &str, largest: u64) -> Result<Vec<u8>, PlaceError> {
    let inside = relative(name)?;
    match &place.at {
        Where::Folder { path } => {
            let root = PathBuf::from(path);
            tokio::task::spawn_blocking(move || read_file(&root, &inside, largest))
                .await
                .map_err(|_| PlaceError::Failed)?
        }
        Where::Bucket {
            instance,
            bucket,
            prefix,
        } => {
            let store = crate::s3::running(instance).ok_or(PlaceError::NotRunning)?;
            let key = format!("{prefix}{name}");
            let got = store
                .engine
                .get_object(bucket, &key, GetParams::default())
                .await
                .map_err(|e| match e {
                    tentaflow_s3::Error::NoSuchKey | tentaflow_s3::Error::NoSuchVersion => {
                        PlaceError::Missing
                    }
                    _ => PlaceError::Failed,
                })?;
            if got.record.size > largest {
                return Err(PlaceError::TooLarge(largest));
            }
            let mut body = got.body.ok_or(PlaceError::Failed)?;
            let mut bytes = Vec::with_capacity(got.record.size as usize);
            while let Some(part) = body.next().await {
                bytes.extend_from_slice(&part.map_err(|_| PlaceError::Failed)?);
                if bytes.len() as u64 > largest {
                    return Err(PlaceError::TooLarge(largest));
                }
            }
            Ok(bytes)
        }
    }
}

fn read_file(root: &Path, inside: &Path, largest: u64) -> Result<Vec<u8>, PlaceError> {
    let root = root.canonicalize().map_err(|_| PlaceError::Unknown)?;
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
pub async fn write(place: &Place, name: &str, bytes: Vec<u8>) -> Result<(), PlaceError> {
    if !place.writable {
        return Err(PlaceError::ReadOnly);
    }
    let inside = relative(name)?;
    if bytes.len() as u64 > LARGEST {
        return Err(PlaceError::TooLarge(LARGEST));
    }
    match &place.at {
        Where::Folder { path } => {
            let root = PathBuf::from(path);
            tokio::task::spawn_blocking(move || write_file(&root, &inside, &bytes))
                .await
                .map_err(|_| PlaceError::Failed)?
        }
        Where::Bucket {
            instance,
            bucket,
            prefix,
        } => {
            let store = crate::s3::running(instance).ok_or(PlaceError::NotRunning)?;
            let params = PutParams {
                content_length: Some(bytes.len() as u64),
                content_md5: None,
                checksum: Default::default(),
                meta: Default::default(),
                cond: tentaflow_s3::store::meta::WriteCond::None,
                lock: Default::default(),
                tags: Vec::new(),
                actor: None,
                sse: Default::default(),
            };
            let body = futures::stream::iter([Ok::<_, BoxError>(Bytes::from(bytes))]);
            store
                .engine
                .put_object(bucket, &format!("{prefix}{name}"), Box::pin(body), params)
                .await
                .map(|_| ())
                .map_err(|_| PlaceError::Failed)
        }
    }
}

fn write_file(root: &Path, inside: &Path, bytes: &[u8]) -> Result<(), PlaceError> {
    let root = root.canonicalize().map_err(|_| PlaceError::Unknown)?;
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

    fn folder(path: &Path, writable: bool) -> Place {
        Place {
            id: "p1".into(),
            name: "Wyniki".into(),
            at: Where::Folder {
                path: path.to_string_lossy().into_owned(),
            },
            writable,
        }
    }

    #[tokio::test]
    async fn a_name_never_leads_out_of_its_place() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("tajne.txt"), "x").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let place = folder(dir.path(), true);
        for name in [
            "../tajne.txt",
            "/etc/passwd",
            "a/../../tajne.txt",
            "",
            "a//b",
            "a\\b",
        ] {
            assert_eq!(
                read(&place, name, LARGEST).await,
                Err(PlaceError::Name),
                "{name}"
            );
            assert_eq!(
                write(&place, name, vec![1]).await,
                Err(PlaceError::Name),
                "{name}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
            let led = read(&place, "link/tajne.txt", LARGEST).await;
            assert_eq!(led, Err(PlaceError::Name));
            assert_eq!(
                write(&place, "link/nowy.txt", vec![1]).await,
                Err(PlaceError::Name)
            );
            assert!(!outside.path().join("nowy.txt").exists());
        }

        write(&place, "2026/12/pacjent.json", b"{}".to_vec())
            .await
            .unwrap();
        let back = read(&place, "2026/12/pacjent.json", LARGEST).await.unwrap();
        assert_eq!(back, b"{}");
        assert_eq!(
            read(&place, "brak.json", LARGEST).await,
            Err(PlaceError::Missing)
        );
        assert_eq!(
            read(&place, "2026/12/pacjent.json", 1).await,
            Err(PlaceError::TooLarge(1))
        );
        let read_only = folder(dir.path(), false);
        assert_eq!(
            write(&read_only, "x.json", vec![1]).await,
            Err(PlaceError::ReadOnly)
        );
    }

    #[test]
    fn a_folder_of_this_server_is_not_a_place() {
        let no_bucket = |_: &str| false;
        let list = |path: &Path| {
            serde_json::json!([{ "id": "a", "name": "A", "kind": "folder", "path": path }])
                .to_string()
        };
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(check_setting(&list(dir.path()), no_bucket), Ok(()));
        let code = |path: &Path| check_setting(&list(path), no_bucket).unwrap_err().code;
        let home = crate::paths::tentaflow_home();
        if home.is_dir() {
            assert_eq!(code(home), "folder_ours");
        }
        assert_eq!(code(Path::new("/")), "folder_disk");
        assert_eq!(code(Path::new("wzgledna")), "folder_whole");
        let bucket = serde_json::json!([
            { "id": "b", "name": "B", "kind": "bucket", "instance": "s3", "bucket": "wyniki" }
        ]);
        assert!(check_setting(&bucket.to_string(), no_bucket).is_err());
        assert_eq!(check_setting(&bucket.to_string(), |i| i == "s3"), Ok(()));
    }
}
