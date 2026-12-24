// =============================================================================
// File: services/local_model.rs
// Purpose: A model that comes from no hub: one lying in a folder of the server, or
//          sent from the browser. It is looked at before a deploy, so the person
//          hears what is wrong with it in the wizard and not from an engine that
//          will not start.
//          The deploy config names its place in `local_model`; `model_repo` beside
//          it is then only the name it is served under. A model under the models
//          root is kept relative to it, because that root can be moved.
// =============================================================================

use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use serde_json::Value;
use tentaflow_protocol::local_model::{File, Found, Model, Problem, Refusal};

use crate::deploy::vram_calculator::{self, ModelSpec};
use crate::services::manifest::{DiskModel, ServiceManifest};

pub const CONFIG_KEY: &str = "local_model";

/// Where a container finds a model that lies outside the models root.
pub const CONTAINER_PATH: &str = "/data/local-model";

/// Uploaded models lie in one folder of the models root, each under its name.
const UPLOADED: &str = "uploaded";
const STAGING_PREFIX: &str = ".incoming-";

const NAME_RULE: &str = "the name of the model may hold letters, digits and - _ .";
const MAX_FILES: usize = 4096;
/// An upload nobody has added to for this long is given up.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// What an earlier run of the server left half done is removed after this long. Not at
/// once: another node may keep its models in the same root.
const ABANDONED: Duration = Duration::from_secs(24 * 3600);
/// Left free on the disk beside the model.
const SPARE_BYTES: u64 = 1024 * 1024 * 1024;

fn refusal(problem: Problem, detail: impl Into<String>) -> Refusal {
    Refusal {
        problem,
        detail: detail.into(),
    }
}

fn refused(refusal: Refusal) -> Found {
    Found {
        refusal: Some(refusal),
        ..Found::default()
    }
}

// =============================================================================
// The place in a deploy config
// =============================================================================

/// The model's place, for a deploy that does not take one from a hub.
pub fn of_config(config: &Value) -> Option<PathBuf> {
    of_config_in(config, &crate::paths::models_root())
}

fn of_config_in(config: &Value, models_root: &Path) -> Option<PathBuf> {
    let text = config.get(CONFIG_KEY)?.as_str()?.trim();
    (!text.is_empty()).then(|| models_root.join(text))
}

/// Checks the model a config names and writes its place the way it is kept. `Ok(None)`
/// when the deploy takes its model from a hub.
pub fn settle(manifest: &ServiceManifest, config: &mut Value) -> Result<Option<PathBuf>, String> {
    settle_in(manifest, config, &crate::paths::models_root())
}

fn settle_in(
    manifest: &ServiceManifest,
    config: &mut Value,
    models_root: &Path,
) -> Result<Option<PathBuf>, String> {
    let Some(path) = of_config_in(config, models_root) else {
        return Ok(None);
    };
    let Some(kind) = manifest.engine.model_from_disk else {
        return Err(format!(
            "{} does not load a model from a folder",
            manifest.engine.name
        ));
    };
    let found = examine(kind, &path);
    if found.model.is_none() {
        return Err(format!(
            "there is no model {} can load at {}",
            manifest.engine.name,
            path.display()
        ));
    }
    let named = config["model_repo"].as_str().map(str::trim).unwrap_or("");
    if named.is_empty() {
        return Err("a model from a folder needs a name".into());
    }
    if served_name(named) != named {
        return Err(NAME_RULE.into());
    }
    let kept = path.strip_prefix(models_root).unwrap_or(&path);
    config[CONFIG_KEY] = Value::String(kept.to_string_lossy().into_owned());
    Ok(Some(path))
}

/// Where a container sees the model, and the folder of the host to mount for it
/// (read-only) when the models root does not hold it.
pub fn in_container(path: &Path) -> Result<(String, Option<PathBuf>), String> {
    in_container_of(path, &crate::paths::models_root())
}

fn in_container_of(path: &Path, models_root: &Path) -> Result<(String, Option<PathBuf>), String> {
    let gone = |e: std::io::Error| format!("the model at {} cannot be read: {e}", path.display());
    // The folder is resolved and the file's name is not: a file of the hub's cache is a
    // link to one named by its hash, and the parts of a split model find each other by name.
    let is_dir = path.metadata().map_err(gone)?.is_dir();
    let folder = if is_dir {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let folder = folder.canonicalize().map_err(gone)?;
    let model = match path.file_name() {
        Some(name) if !is_dir => folder.join(name),
        _ => folder.clone(),
    };
    let models_root = models_root
        .canonicalize()
        .unwrap_or_else(|_| models_root.to_path_buf());
    let mounted = if folder.starts_with(&models_root) {
        models_root.clone()
    } else {
        folder_holding_the_links(&folder)?
    };
    let at = if mounted == models_root {
        crate::paths::CONTAINER_MODELS_PATH
    } else {
        CONTAINER_PATH
    };
    let mut seen = String::from(at);
    for part in model.strip_prefix(&mounted).unwrap_or(&model).components() {
        seen.push('/');
        seen.push_str(&part.as_os_str().to_string_lossy());
    }
    Ok((seen, (mounted != models_root).then_some(mounted)))
}

/// The nearest folder that holds the model and everything its files link to (in the hub's
/// cache, the folder of the whole repository).
fn folder_holding_the_links(folder: &Path) -> Result<PathBuf, String> {
    let mut holds = folder.to_path_buf();
    for entry in std::fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let path = entry.path();
        let Ok(link) = std::fs::read_link(&path) else {
            continue;
        };
        let elsewhere = || {
            format!(
                "{} is a link the engine's container cannot follow",
                path.display()
            )
        };
        if link.is_absolute() {
            return Err(elsewhere());
        }
        let Ok(target) = path.canonicalize() else {
            continue;
        };
        while !target.starts_with(&holds) {
            if !holds.pop() {
                return Err(elsewhere());
            }
        }
    }
    if holds.parent().is_none() {
        return Err(format!(
            "the files of {} lie all over the disk",
            folder.display()
        ));
    }
    Ok(holds)
}

// =============================================================================
// Looking at a model
// =============================================================================

/// What lies at a path typed by a person.
pub fn check(kind: DiskModel, typed: &str) -> Found {
    let path = Path::new(typed.trim());
    if !path.is_absolute() {
        return refused(refusal(Problem::NotAbsolute, ""));
    }
    examine(kind, path)
}

fn examine(kind: DiskModel, path: &Path) -> Found {
    let is_dir = match path.metadata() {
        Ok(meta) => meta.is_dir(),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return refused(refusal(Problem::Unreadable, ""))
        }
        Err(_) => return refused(refusal(Problem::NotFound, "")),
    };
    let found = match kind {
        DiskModel::Folder | DiskModel::SafetensorsFolder if !is_dir => {
            Err(refusal(Problem::NotAFolder, ""))
        }
        DiskModel::Folder | DiskModel::SafetensorsFolder => examine_folder(kind, path),
        DiskModel::Gguf | DiskModel::Ggml => {
            return examine_file(kind, path, is_dir).unwrap_or_else(refused)
        }
    };
    found.map_or_else(refused, |model| Found {
        model: Some(model),
        ..Found::default()
    })
}

fn unreadable(e: std::io::Error) -> Refusal {
    refusal(Problem::Unreadable, e.to_string())
}

/// Names and sizes of the files right in a folder; hidden ones are nobody's model.
fn files_of(folder: &Path) -> Result<Vec<(String, u64)>, Refusal> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(unreadable)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Follows links: the hub's cache is made of them.
        match entry.path().metadata() {
            Ok(meta) if meta.is_file() && !name.starts_with('.') => files.push((name, meta.len())),
            _ => {}
        }
    }
    files.sort();
    Ok(files)
}

fn is_weights(kind: DiskModel, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    match kind {
        DiskModel::Folder => {
            name.ends_with(".safetensors")
                || (name.starts_with("pytorch_model") && name.ends_with(".bin"))
        }
        DiskModel::SafetensorsFolder => name.ends_with(".safetensors"),
        // A `mmproj` file is the eye of a model, not a model.
        DiskModel::Gguf => name.ends_with(".gguf") && !name.contains("mmproj"),
        DiskModel::Ggml => name.ends_with(".bin"),
    }
}

fn examine_folder(kind: DiskModel, path: &Path) -> Result<Model, Refusal> {
    let snapshot = hub_snapshot(path);
    let folder = snapshot.as_deref().unwrap_or(path);
    let files = files_of(folder)?;
    lacks_a_part(kind, files.iter().map(|(name, _)| name.as_str()))?;
    std::fs::File::open(folder.join("config.json")).map_err(unreadable)?;
    if let Some(index) = read_json(&folder.join("model.safetensors.index.json")) {
        let parts = index["weight_map"]
            .as_object()
            .into_iter()
            .flat_map(|map| map.values());
        for part in parts.filter_map(Value::as_str) {
            if !files.iter().any(|(name, _)| name == part) {
                return Err(refusal(Problem::MissingFile, part));
            }
        }
    }
    let name = match &snapshot {
        Some(_) => path.file_name().map(|n| {
            n.to_string_lossy()
                .trim_start_matches("models--")
                .replace("--", "/")
        }),
        None => path.file_name().map(|n| n.to_string_lossy().into_owned()),
    };
    Ok(Model {
        path: folder.to_string_lossy().into_owned(),
        name: served_name(&name.unwrap_or_default()),
        files: files.len() as u32,
        size_bytes: files.iter().map(|(_, size)| size).sum(),
    })
}

/// A model folder needs its configuration and its weights, on the disk and in an upload.
fn lacks_a_part<'a>(
    kind: DiskModel,
    names: impl Iterator<Item = &'a str> + Clone,
) -> Result<(), Refusal> {
    if !names.clone().any(|name| name == "config.json") {
        return Err(refusal(Problem::NoConfig, ""));
    }
    if !names.clone().any(|name| is_weights(kind, name)) {
        return Err(refusal(Problem::NoWeights, ""));
    }
    Ok(())
}

/// A person who points at the hub's cache points at `models--<org>--<name>`; the files lie
/// deeper, in the snapshot its `main` names.
fn hub_snapshot(path: &Path) -> Option<PathBuf> {
    if !path.file_name()?.to_string_lossy().starts_with("models--") {
        return None;
    }
    let commit = std::fs::read_to_string(path.join("refs/main")).ok()?;
    let snapshot = path.join("snapshots").join(commit.trim());
    snapshot.is_dir().then_some(snapshot)
}

fn examine_file(kind: DiskModel, path: &Path, is_dir: bool) -> Result<Found, Refusal> {
    let folder = if is_dir {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let files = files_of(folder)?;
    let names = || {
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| is_weights(kind, name))
    };
    let picked = if is_dir {
        let models: Vec<&str> = names().filter(|name| first_part(name)).collect();
        match models[..] {
            [] => return Err(refusal(Problem::NoWeights, "")),
            [one] => one.to_string(),
            _ => {
                let choices = models.iter().map(|name| File {
                    path: folder.join(name).to_string_lossy().into_owned(),
                    size_bytes: parts_of(name, &files).iter().map(|(_, size)| size).sum(),
                });
                return Ok(Found {
                    choices: choices.collect(),
                    ..Found::default()
                });
            }
        }
    } else {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    // An engine opens the first part and looks for the others by itself.
    let picked = match split_name(&picked) {
        Some((stem, _, of)) => part_name(stem, 1, of),
        None => picked,
    };
    let parts = parts_of(&picked, &files);
    if let Some(missing) = missing_part(&picked, &parts) {
        return Err(refusal(Problem::MissingFile, missing));
    }
    let path = folder.join(&picked);
    if !is_weights(kind, &picked) || !has_the_magic(kind, &path).map_err(unreadable)? {
        return Err(refusal(Problem::NoWeights, ""));
    }
    let stem = split_name(&picked).map_or_else(
        || {
            Path::new(&picked)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        },
        |(stem, _, _)| stem.to_string(),
    );
    Ok(Found {
        model: Some(Model {
            path: path.to_string_lossy().into_owned(),
            name: served_name(&stem),
            files: parts.len() as u32,
            size_bytes: parts.iter().map(|(_, size)| size).sum(),
        }),
        ..Found::default()
    })
}

/// `model-00002-of-00003.gguf` -> (`model`, 2, 3).
fn split_name(name: &str) -> Option<(&str, u32, u32)> {
    let stem = name.strip_suffix(".gguf")?;
    let (rest, of) = stem.rsplit_once("-of-")?;
    let (stem, part) = rest.rsplit_once('-')?;
    Some((stem, part.parse().ok()?, of.parse().ok()?))
}

fn first_part(name: &str) -> bool {
    split_name(name).is_none_or(|(_, part, _)| part == 1)
}

/// The file itself, or every part of the split model it belongs to.
fn parts_of<'a>(name: &str, files: &'a [(String, u64)]) -> Vec<&'a (String, u64)> {
    match split_name(name) {
        None => files.iter().filter(|(other, _)| other == name).collect(),
        Some((stem, _, of)) => files
            .iter()
            .filter(|(other, _)| split_name(other).is_some_and(|(s, _, o)| s == stem && o == of))
            .collect(),
    }
}

/// The first part of a split model that is not among `parts`.
fn missing_part(name: &str, parts: &[&(String, u64)]) -> Option<String> {
    let (stem, _, of) = split_name(name)?;
    let has = |part: u32| {
        parts
            .iter()
            .any(|(other, _)| split_name(other).is_some_and(|(_, p, _)| p == part))
    };
    (1..=of)
        .find(|part| !has(*part))
        .map(|part| part_name(stem, part, of))
}

fn part_name(stem: &str, part: u32, of: u32) -> String {
    format!("{stem}-{part:05}-of-{of:05}.gguf")
}

fn has_the_magic(kind: DiskModel, path: &Path) -> std::io::Result<bool> {
    let mut magic = [0u8; 4];
    let read = std::fs::File::open(path)?.read_exact(&mut magic);
    Ok(read.is_ok()
        && match kind {
            DiskModel::Gguf => &magic == b"GGUF",
            // 0x67676d6c, written little-endian.
            _ => &magic == b"lmgg",
        })
}

/// Folders are named freely; a served model's name travels in requests and in arguments.
fn served_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .map(|c| if name_char(c) { c } else { '-' })
        .collect();
    name.trim_matches(|c| c == '-' || c == '.' || c == '/')
        .to_string()
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')
}

// =============================================================================
// What the hub is asked about a repository, read from the disk
// =============================================================================

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The model's shape and the size of its weights, for the memory calculator.
pub fn spec(
    path: &Path,
    name: &str,
    quantization: Option<&str>,
) -> anyhow::Result<(ModelSpec, u64)> {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    if path.is_dir() {
        let config = std::fs::read(path.join("config.json"))?;
        let spec = vram_calculator::parse_hf_config_with_override(
            &serde_json::from_slice(&config)?,
            name,
            quantization,
        )?;
        let files = files_of(path).map_err(|e| anyhow::anyhow!(e.detail))?;
        let has_safetensors = files
            .iter()
            .any(|(name, _)| is_weights(DiskModel::SafetensorsFolder, name));
        let kind = if has_safetensors {
            DiskModel::SafetensorsFolder
        } else {
            DiskModel::Folder
        };
        return Ok((
            spec,
            files
                .iter()
                .filter(|(name, _)| is_weights(kind, name))
                .map(|(_, size)| size)
                .sum(),
        ));
    }
    // The tokenizer's tables are the bulk of a GGUF header; 8 MiB hold those of any model.
    let mut header = Vec::new();
    std::fs::File::open(path)?
        .take(8 * 1024 * 1024)
        .read_to_end(&mut header)?;
    let spec = vram_calculator::parse_gguf_header(&header, &file_name)?;
    let files = files_of(path.parent().unwrap_or(path)).map_err(|e| anyhow::anyhow!(e.detail))?;
    Ok((
        spec,
        parts_of(&file_name, &files)
            .iter()
            .map(|(_, size)| size)
            .sum(),
    ))
}

/// The chat template of a model folder; a GGUF carries its own, which its engine reads.
pub fn chat_template(path: &Path) -> Option<String> {
    vram_calculator::CHAT_TEMPLATE_FILES
        .iter()
        .find_map(|file| {
            vram_calculator::chat_template_in(file, &std::fs::read_to_string(path.join(file)).ok()?)
        })
}

/// The place of the model a service of this node already serves under `name`.
pub fn served_as(db: &crate::db::DbPool, name: &str) -> Option<PathBuf> {
    let conn = db.read().ok()?;
    let config: String = conn
        .query_row(
            "SELECT config_json FROM services
             WHERE json_valid(config_json) AND json_extract(config_json, '$.model_repo') = ?1
               AND json_extract(config_json, '$.local_model') IS NOT NULL
             ORDER BY id DESC LIMIT 1",
            [name],
            |row| row.get(0),
        )
        .ok()?;
    of_config(&serde_json::from_str(&config).ok()?).filter(|path| path.exists())
}

// =============================================================================
// Uploads
// =============================================================================

struct Upload {
    owner: String,
    kind: DiskModel,
    name: String,
    staging: PathBuf,
    files: Vec<Incoming>,
    touched: Instant,
}

struct Incoming {
    path: PathBuf,
    size: u64,
    received: u64,
}

type Uploads = Mutex<HashMap<String, Arc<Mutex<Upload>>>>;

fn uploads() -> &'static Uploads {
    static UPLOADS: OnceLock<Uploads> = OnceLock::new();
    UPLOADS.get_or_init(Default::default)
}

fn uploaded_dir() -> PathBuf {
    crate::paths::models_root().join(UPLOADED)
}

/// A path inside the model's folder, written the same way on every system.
fn inside(path: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = path.split('/').collect();
    let plain = |part: &&str| {
        !part.contains('\\')
            && !part.contains('\0')
            && matches!(Path::new(part).components().collect::<Vec<_>>()[..], [Component::Normal(name)] if name == *part)
    };
    parts
        .iter()
        .all(|part| plain(&part))
        .then(|| parts.iter().collect())
}

/// Opens an upload. `Err` is a request the wizard never sends; a refusal is for the person.
pub fn start(
    owner: &str,
    kind: DiskModel,
    name: &str,
    files: &[File],
) -> Result<Result<String, Refusal>, String> {
    start_in(&uploaded_dir(), owner, kind, name, files)
}

fn start_in(
    dir: &Path,
    owner: &str,
    kind: DiskModel,
    name: &str,
    files: &[File],
) -> Result<Result<String, Refusal>, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 96 || name.contains('/') || served_name(name) != name {
        return Err(NAME_RULE.into());
    }
    if files.is_empty() || files.len() > MAX_FILES {
        return Err("too many files for one model".into());
    }
    let mut incoming = Vec::with_capacity(files.len());
    for file in files {
        let path = inside(&file.path).ok_or("a file of the model has a path outside its folder")?;
        incoming.push(Incoming {
            path,
            size: file.size_bytes,
            received: 0,
        });
    }

    if let Err(refusal) = is_one_model(kind, files) {
        return Ok(Err(refusal));
    }
    forget_abandoned(dir);
    let place = dir.join(name);
    let mut uploads = uploads().lock();
    let coming = |upload: &Arc<Mutex<Upload>>| {
        let upload = upload.lock();
        upload.name == name && upload.staging.parent() == Some(dir)
    };
    if place.exists() || uploads.values().any(coming) {
        return Ok(Err(refusal(Problem::NameTaken, place.to_string_lossy())));
    }
    let wanted = files
        .iter()
        .fold(0u64, |sum, file| sum.saturating_add(file.size_bytes));
    if let Some((_, free)) = super::storage_admin::disk_space(dir) {
        if free < wanted.saturating_add(SPARE_BYTES) {
            return Ok(Err(refusal(Problem::NoSpace, free.to_string())));
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let staging = dir.join(format!("{STAGING_PREFIX}{id}"));
    std::fs::create_dir_all(&staging).map_err(|e| format!("create {}: {e}", staging.display()))?;
    let upload = Upload {
        owner: owner.to_string(),
        kind,
        name: name.to_string(),
        staging,
        files: incoming,
        touched: Instant::now(),
    };
    uploads.insert(id.clone(), Arc::new(Mutex::new(upload)));
    Ok(Ok(id))
}

/// Tells before a byte is sent that the picked files are not a model of this kind.
fn is_one_model(kind: DiskModel, files: &[File]) -> Result<(), Refusal> {
    let names = files.iter().map(|file| file.path.as_str());
    match kind {
        DiskModel::Folder | DiskModel::SafetensorsFolder => lacks_a_part(kind, names),
        DiskModel::Gguf | DiskModel::Ggml => {
            let mut models = names
                .clone()
                .filter(|name| is_weights(kind, name) && first_part(name));
            let Some(model) = models.next() else {
                return Err(refusal(Problem::NoWeights, ""));
            };
            if models.next().is_some() {
                return Err(refusal(Problem::SeveralModels, ""));
            }
            let named: Vec<(String, u64)> = files
                .iter()
                .map(|f| (f.path.clone(), f.size_bytes))
                .collect();
            missing_part(model, &parts_of(model, &named)).map_or(Ok(()), |missing| {
                Err(refusal(Problem::MissingFile, missing))
            })
        }
    }
}

/// The person's own upload; another's looks like one that is not there.
fn upload_of(owner: &str, id: &str) -> Result<Arc<Mutex<Upload>>, Refusal> {
    uploads()
        .lock()
        .get(id)
        .filter(|upload| upload.lock().owner == owner)
        .cloned()
        .ok_or_else(|| refusal(Problem::UploadGone, ""))
}

/// Writes a piece where the file ends. A piece from elsewhere is one whose answer was
/// lost: nothing is written, and the answer says where to go on from.
pub fn add(
    owner: &str,
    id: &str,
    file: u32,
    offset: u64,
    bytes: &[u8],
) -> Result<Result<u64, Refusal>, String> {
    let upload = match upload_of(owner, id) {
        Ok(upload) => upload,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let mut upload = upload.lock();
    let staging = upload.staging.clone();
    upload.touched = Instant::now();
    let file = upload
        .files
        .get_mut(file as usize)
        .ok_or("the upload has no such file")?;
    if offset != file.received {
        return Ok(Ok(file.received));
    }
    if offset + bytes.len() as u64 > file.size {
        return Err("more bytes than the file was said to have".into());
    }
    let path = staging.join(&file.path);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        })
        .and_then(|mut out| {
            // A piece that ran out of disk halfway is written over by its repetition.
            out.seek(std::io::SeekFrom::Start(offset))?;
            out.write_all(bytes)
        });
    match written {
        Ok(()) => {
            file.received += bytes.len() as u64;
            Ok(Ok(file.received))
        }
        Err(e) if e.kind() == std::io::ErrorKind::StorageFull => {
            Ok(Err(refusal(Problem::NoSpace, "0")))
        }
        Err(e) => Err(format!("write {}: {e}", path.display())),
    }
}

/// Puts a complete upload in its place, if an engine can load it.
pub fn finish(owner: &str, id: &str) -> Result<Found, String> {
    let upload = match upload_of(owner, id) {
        Ok(upload) => upload,
        Err(refusal) => return Ok(refused(refusal)),
    };
    let upload = upload.lock();
    // An empty file is sent in no piece.
    for file in &upload.files {
        if file.received < file.size {
            return Err("the upload is not complete yet".into());
        }
        if file.size == 0 {
            let path = upload.staging.join(&file.path);
            path.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::File::create(&path).map(drop))
                .map_err(|e| format!("write {}: {e}", path.display()))?;
        }
    }
    let mut found = examine(upload.kind, &upload.staging);
    if let Some(model) = &mut found.model {
        let place = upload.staging.with_file_name(&upload.name);
        std::fs::rename(&upload.staging, &place)
            .map_err(|e| format!("name {}: {e}", place.display()))?;
        let file = Path::new(&model.path)
            .strip_prefix(&upload.staging)
            .unwrap_or(Path::new(""));
        let path = if file.as_os_str().is_empty() {
            place
        } else {
            place.join(file)
        };
        model.path = path.to_string_lossy().into_owned();
        model.name = upload.name.clone();
    } else {
        remove(&upload.staging);
    }
    drop(upload);
    uploads().lock().remove(id);
    Ok(found)
}

pub fn cancel(owner: &str, id: &str) {
    if let Ok(upload) = upload_of(owner, id) {
        uploads().lock().remove(id);
        remove(&upload.lock().staging);
    }
}

fn remove(staging: &Path) {
    if let Err(e) = std::fs::remove_dir_all(staging) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!("an abandoned upload stays in {}: {e}", staging.display());
        }
    }
}

fn forget_abandoned(dir: &Path) {
    let mut live = uploads().lock();
    live.retain(|_, upload| {
        // One that is being written to this very moment is not idle.
        let Some(upload) = upload.try_lock() else {
            return true;
        };
        let keep = upload.touched.elapsed() < IDLE;
        if !keep {
            remove(&upload.staging);
        }
        keep
    });
    let old = |path: &Path| {
        let newest = std::iter::once(path.to_path_buf())
            .chain(
                std::fs::read_dir(path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path()),
            )
            .filter_map(|path| path.metadata().ok()?.modified().ok())
            .max();
        newest.is_some_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age > ABANDONED)
        })
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_prefix(STAGING_PREFIX) else {
            continue;
        };
        if !live.contains_key(id) && old(&entry.path()) {
            remove(&entry.path());
        }
    }
}

#[cfg(test)]
#[path = "local_model_tests.rs"]
mod tests;
