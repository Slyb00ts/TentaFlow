// ============ File: artifact.rs - Record the weights opened by a local runtime at load time. ============

use crate::hub::model_store::sha256_of;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    fs::Metadata,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Version {
    pub value: String,
    pub source: &'static str,
}

impl Version {
    pub async fn load(path: &Path) -> Result<Self> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || Self::measure(&path)).await?
    }

    #[cfg(any(
        feature = "inference-vision-gpu",
        not(any(target_os = "macos", target_os = "ios"))
    ))]
    pub(crate) fn with_classes(weights: &Path, classes: &[u8]) -> Result<Self> {
        Ok(Self::with_label_digest(&sha256_of(weights)?, classes))
    }

    pub(crate) fn with_label_digest(checkpoint_sha256: &str, classes: &[u8]) -> Self {
        let mut state = Sha256::new();
        state.update(b"TentaFlow.Vision.ModelAndLabels");
        state.update(checkpoint_sha256.as_bytes());
        state.update(classes);
        Self {
            value: hex::encode(state.finalize()),
            source: "sha256",
        }
    }

    /// A model that belongs to Apple's system has no files to measure: it
    /// changes only with the system, so the system's release identifies it.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn of_system() -> Result<Self> {
        let release = sysinfo::System::os_version().context("unknown Apple OS version")?;
        let build = sysinfo::System::kernel_version().context("unknown Apple OS build")?;
        Ok(Self {
            value: format!("{}-{release}-{build}", std::env::consts::OS),
            source: "os_release",
        })
    }

    /// One voice of the system. Its better tiers are installed and removed
    /// without a system update, so the release alone does not say which spoke.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    pub(crate) fn of_system_voice(voice_id: &str) -> Result<Self> {
        let mut version = Self::of_system()?;
        version.value = format!("{}:{voice_id}", version.value);
        Ok(version)
    }

    pub(crate) fn measure(path: &Path) -> Result<Self> {
        ensure!(path.exists(), "model artifact unavailable");
        // Only a snapshot inside this node's managed cache can vouch for a hub revision.
        let root = crate::paths::models_root();
        if let Ok(relative) = path.strip_prefix(root) {
            let mut parts = relative.iter().filter_map(|s| s.to_str());
            if let (Some(repo), Some("snapshots"), Some(revision)) =
                (parts.next(), parts.next(), parts.next())
            {
                if repo.starts_with("models--")
                    && revision.len() == 40
                    && revision.bytes().all(|b| b.is_ascii_hexdigit())
                    && !parts.any(|s| s == "..")
                {
                    return Ok(Self {
                        value: revision.to_ascii_lowercase(),
                        source: "revision",
                    });
                }
            }
        }
        if path.is_file() {
            return Ok(Self {
                value: sha256_of(path)?,
                source: "sha256",
            });
        }
        let mut files = Vec::<(String, PathBuf)>::new();
        for entry in walkdir::WalkDir::new(path).follow_links(false) {
            let entry = entry?;
            if entry.file_type().is_dir() {
                continue;
            }
            let file = entry.path();
            ensure!(file.is_file(), "unsupported model artifact");
            let name = file
                .strip_prefix(path)?
                .to_str()
                .context("invalid artifact path")?
                .replace(std::path::MAIN_SEPARATOR, "/");
            files.push((name, file.to_owned()));
        }
        ensure!(!files.is_empty(), "empty model directory");
        files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut hash = Sha256::new();
        hash.update(b"TentaFlow.Model\0");
        for (name, file) in files {
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            hash.update(sha256_of(&file)?.as_bytes());
        }
        Ok(Self {
            value: hex::encode(hash.finalize()),
            source: "sha256",
        })
    }
}

/// One file as the file system describes it. Writing to it, replacing it or setting its dates back
/// leaves another description.
type Mark = (PathBuf, u64, SystemTime, [i64; 4]);

#[cfg(unix)]
fn place(file: &Metadata) -> [i64; 4] {
    use std::os::unix::fs::MetadataExt;
    [
        file.dev() as i64,
        file.ino() as i64,
        file.ctime(),
        file.ctime_nsec(),
    ]
}

#[cfg(windows)]
fn place(file: &Metadata) -> [i64; 4] {
    use std::os::windows::fs::MetadataExt;
    [
        file.creation_time() as i64,
        file.last_write_time() as i64,
        file.file_attributes().into(),
        0,
    ]
}

fn marks(path: &Path) -> Result<Vec<Mark>> {
    let mut marks = Vec::new();
    for entry in walkdir::WalkDir::new(path).sort_by_file_name() {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        // The files of a hub snapshot are links, and what counts is what they lead to.
        let file = std::fs::metadata(entry.path())?;
        let changed = file.modified()?;
        marks.push((entry.into_path(), file.len(), changed, place(&file)));
    }
    ensure!(!marks.is_empty(), "empty model directory");
    Ok(marks)
}

/// Weights that are opened by code which cannot say what it read. Core measures the files first and
/// looks at them again once they are loaded: files that did not change in between hold the version
/// that is running.
#[derive(Debug)]
pub(crate) struct Weights {
    path: PathBuf,
    marks: Vec<Mark>,
    version: Version,
}

impl Weights {
    pub(crate) fn measure(path: &Path) -> Result<Self> {
        let marks = marks(path)?;
        let weights = Self {
            path: path.to_owned(),
            version: Version::measure(path)?,
            marks,
        };
        ensure!(weights.unchanged(), "model files changed while being read");
        Ok(weights)
    }

    pub(crate) fn unchanged(&self) -> bool {
        marks(&self.path).is_ok_and(|now| now == self.marks)
    }

    pub(crate) fn version(&self) -> &Version {
        &self.version
    }
}
