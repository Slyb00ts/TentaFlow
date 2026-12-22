// ============ File: weights.rs - Hold the base model of a speech training to one commit of its public repository ============
use crate::code_studio::fs::blob_sha;
use crate::hub::model_store::{
    own_copy, second_name, sha256_of, ModelDownloadSelection, ModelStore,
};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

pub(super) const WEIGHTS: &str = "model.safetensors";
/// Everything the trainer opens. The four published models hold these files under the same names.
pub(super) const FILES: [&str; 11] = [
    "added_tokens.json",
    "config.json",
    "generation_config.json",
    "merges.txt",
    WEIGHTS,
    "normalizer.json",
    "preprocessor_config.json",
    "special_tokens_map.json",
    "tokenizer.json",
    "tokenizer_config.json",
    "vocab.json",
];

fn snapshot(store: &ModelStore, model: &str, commit: &str) -> PathBuf {
    store.repo_dir(model).join("snapshots").join(commit)
}

fn complete(snapshot: &Path) -> bool {
    FILES.iter().all(|file| snapshot.join(file).is_file())
}

/// The commit a snapshot directory is named by.
fn named_by(snapshot: &Path) -> Option<String> {
    let name = snapshot.file_name()?.to_str()?;
    (name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| name.to_ascii_lowercase())
}

fn unavailable(model: &str, commit: Option<&str>) -> anyhow::Error {
    let named = commit.unwrap_or("main");
    anyhow::anyhow!("revision {named} of {model} is not available")
}

/// The hub's own switch for a machine that must not ask it.
fn offline() -> bool {
    std::env::var("HF_HUB_OFFLINE").is_ok_and(|value| {
        ["1", "true", "yes", "on"].contains(&value.trim().to_ascii_lowercase().as_str())
    })
}

/// A repository of a public model is asked for by its name alone: no token and nothing about the
/// project goes with the request.
async fn ask(
    store: &ModelStore,
    model: &str,
    commit: Option<&str>,
    files: &[&str],
) -> Result<PathBuf> {
    if offline() {
        return Err(unavailable(model, commit));
    }
    let files = files.iter().map(|file| file.to_string()).collect();
    let selection = ModelDownloadSelection::Files(files);
    let found = match commit {
        Some(commit) => {
            store
                .fetch_at_to_log(model, commit, None, selection, None, "speech")
                .await
        }
        None => {
            store
                .fetch_to_log(model, None, selection, None, "speech")
                .await
        }
    };
    found.map_err(|error| {
        tracing::warn!(model, %error, "base model of a speech training not fetched");
        unavailable(model, commit)
    })
}

/// The commit a training that nobody pinned starts from: the one this node holds in full, and only
/// without it the current one of the public repository.
pub(super) async fn commit(store: &ModelStore, model: &str) -> Result<String> {
    let held = store
        .held_file(model, WEIGHTS)
        .and_then(|file| file.parent().map(Path::to_owned));
    let snapshot = match held.filter(|snapshot| complete(snapshot)) {
        Some(snapshot) => snapshot,
        None => ask(store, model, None, &["config.json"]).await?,
    };
    named_by(&snapshot).ok_or_else(|| unavailable(model, None))
}

pub(super) async fn fetch(store: &ModelStore, model: &str, commit: &str) -> Result<()> {
    if !complete(&snapshot(store, model, commit)) {
        ask(store, model, Some(commit), &FILES).await?;
    }
    Ok(())
}

/// Lays the files of the commit out in `dir`, from which alone the trainer loads, and answers with
/// the SHA-256 of the weights. The cache names a file by the digest the hub gave for the commit: a
/// SHA-256 for a large one, a git blob id for a small one. Bytes that do not match stop the training.
pub(super) fn place(store: &ModelStore, model: &str, commit: &str, dir: &Path) -> Result<String> {
    let blobs = store.repo_dir(model).join("blobs");
    let held = snapshot(store, model, commit);
    let mut weights = String::new();
    for file in FILES {
        let (from, to) = (held.join(file), dir.join(file));
        let names = if file == WEIGHTS {
            second_name(&from, &to)?;
            weights = sha256_of(&to)?;
            vec![weights.clone()]
        } else {
            own_copy(&from, &to)?;
            vec![sha256_of(&to)?, blob_sha(&std::fs::read(&to)?)]
        };
        // Where the cache holds a link, its target is the blob the commit names. A system without
        // links keeps one more name of the file instead, so there any blob of these bytes counts.
        let linked = std::fs::symlink_metadata(&from)?.is_symlink();
        let target = std::fs::canonicalize(&from)?;
        let genuine = names.iter().any(|name| {
            blobs.join(name).is_file()
                && (!linked
                    || target
                        .file_name()
                        .is_some_and(|known| known == name.as_str()))
        });
        if !genuine {
            // Without links the blob still holds these bytes under the name of the good ones, and
            // the next download would take it for them.
            for blob in std::fs::read_dir(&blobs)?.flatten().filter(|_| !linked) {
                if sha256_of(&blob.path()).is_ok_and(|found| found == names[0]) {
                    let _ = std::fs::remove_file(blob.path());
                }
            }
            store.forget_file_at(model, commit, file);
            bail!("a cached file of {model} is damaged");
        }
    }
    Ok(weights)
}
