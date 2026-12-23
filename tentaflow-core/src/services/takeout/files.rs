// ===== File: services/takeout/files.rs - the steps that take stored files as they are =====
//
// Some folders already hold files under names people gave them. Others name a
// file by the checksum of its content and keep its real name in a table: there
// the table says what to take, and the file gets its real name back. Every such
// folder of the takeout has a list beside it, with the real name of each file.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::clean;
use super::databases::MODULE;
use super::names;
use super::rows::Snapshot;
use super::run::{Pace, Rest, Run};
use super::state::{Filed, Lost};
use super::tables::{database, modules, Fate, Group};

const LIST: &str = "list.jsonl";
const PIECE: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub group: Group,
    /// Folder inside the folder of the group.
    pub under: String,
    /// What the files are, for the description.
    pub about: String,
    /// Where they lie on this server.
    pub root: PathBuf,
    pub named: Named,
}

/// Where the names of the files come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum Named {
    /// The folder itself.
    Folder,
    /// The same, with settings of git that may hold a sign-in.
    Code,
    /// Tables of this database.
    Table { database: PathBuf, which: Which },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Which {
    FormFiles,
    Templates,
    Generated,
    ProjectSources,
    /// Added to tasks, test cases, results and service reports.
    ProjectAttachments,
    /// Files a module keeps in the store it shares with other servers.
    ModuleFiles,
    /// Files put into a module on this server.
    ModuleDocuments,
}

/// One file to take.
struct Item {
    /// Names it among all files of all steps.
    source: String,
    /// Its real name, as bytes: some systems allow names that are not text.
    name: Vec<u8>,
    from: PathBuf,
    /// The checksum the program wrote down when it stored the file.
    sha256: Option<String>,
    /// Only the server that got the file has to have it.
    elsewhere: bool,
    about: Value,
}

impl Source {
    pub fn place(&self) -> String {
        format!("{}/{}", self.group.folder(), self.under)
    }
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Value> {
    let place = source.place();
    let mut pace = run.pace(Rest::Long, None);
    match &source.named {
        Named::Folder | Named::Code => {
            let walk = walkdir::WalkDir::new(&source.root)
                .min_depth(1)
                .sort_by_file_name();
            for entry in walk {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => {
                        let at = e.path().unwrap_or(&source.root).display().to_string();
                        run.state
                            .miss(step, &format!("{place}/{at}"), reason(&e.into()))?;
                        continue;
                    }
                };
                if entry.file_type().is_dir() {
                    continue;
                }
                let Ok(inside) = entry.path().strip_prefix(&source.root) else {
                    continue;
                };
                let name = raw(inside);
                let item = Item {
                    source: format!("{place}/{}", shown(&name)),
                    name,
                    from: entry.path().to_path_buf(),
                    sha256: None,
                    elsewhere: false,
                    about: json!({}),
                };
                if entry.file_type().is_file() {
                    one(run, &mut pace, step, source, item)?;
                } else {
                    run.state.miss(step, &item.source, Lost::NotAFile)?;
                }
            }
        }
        Named::Table { database, which } => match listed(database, *which, &source.root) {
            Ok(items) => {
                for mut item in items {
                    item.source = format!("{place}/{}", item.source);
                    one(run, &mut pace, step, source, item)?;
                }
            }
            Err(e) => {
                tracing::warn!(database = %database.display(), "takeout: {e:#}");
                run.state.miss(step, &place, Lost::Unreadable)?;
            }
        },
    }
    let files = list(run, step, source.group, &place)?;
    let repeats = matches!(
        source.named,
        Named::Table {
            which: Which::ModuleFiles | Which::Templates,
            ..
        }
    );
    Ok(json!({
        "folder": place,
        "about": source.about,
        "files": files,
        "repeats": repeats,
    }))
}

fn one(run: &mut Run, pace: &mut Pace, step: i64, of: &Source, item: Item) -> Result<()> {
    if run.state.has(&item.source)? {
        return Ok(());
    }
    let opened = File::open(&item.from).and_then(|file| {
        let modified = file.metadata()?.modified().ok();
        Ok((file, modified))
    });
    let (mut file, modified) = match opened {
        Ok(opened) => opened,
        Err(e) if item.elsewhere && e.kind() == io::ErrorKind::NotFound => {
            return run.state.miss(step, &item.source, Lost::NotHere)
        }
        Err(e) => return run.state.miss(step, &item.source, reason(&e)),
    };
    let mut about = item.about;
    about["name"] = shown(&item.name).into();
    let settings = of.named == Named::Code && is_git_settings(&item.from);
    let taken = Original {
        group: of.group,
        source: &item.source,
        wanted: names::path(&of.place(), &item.name),
        modified,
        about,
    };
    let kept = if settings {
        let mut held = String::new();
        if file.read_to_string(&mut held).is_err() {
            return run.state.miss(step, &item.source, Lost::Unreadable);
        }
        let mut left = Some(clean::git_settings(&held).into_bytes());
        original(run, pace, step, taken, &mut || Ok(left.take()))?
    } else {
        let mut piece = vec![0; PIECE];
        original(run, pace, step, taken, &mut || {
            let read = file.read(&mut piece)?;
            Ok((read > 0).then(|| piece[..read].to_vec()))
        })?
    };
    if let (Some(kept), Some(stored)) = (kept, item.sha256) {
        if kept != stored {
            run.state.miss(step, &item.source, Lost::Damaged)?;
        }
    }
    Ok(())
}

/// The settings of a repository, of a module inside it or of one more working
/// folder, and not any file somebody called `config`.
fn is_git_settings(path: &Path) -> bool {
    let (Some(name), Some(folder)) = (path.file_name(), path.parent()) else {
        return false;
    };
    let extra = name == "config.worktree";
    (name == "config" || extra)
        && (folder.file_name().is_some_and(|name| name == ".git")
            || folder.join("HEAD").is_file() && (extra || folder.join("objects").is_dir()))
}

/// A file taken as it is.
pub struct Original<'a> {
    pub group: Group,
    pub source: &'a str,
    pub wanted: String,
    pub modified: Option<SystemTime>,
    pub about: Value,
}

/// Writes a file piece by piece and says its checksum. `None` = it could not be
/// read to the end, and is on the list of what is missing.
pub fn original(
    run: &mut Run,
    pace: &mut Pace,
    step: i64,
    file: Original<'_>,
    next: &mut dyn FnMut() -> io::Result<Option<Vec<u8>>>,
) -> Result<Option<String>> {
    run.show(file.group, &file.wanted);
    let mut draft = run.draft()?;
    loop {
        match next() {
            Ok(Some(piece)) => {
                draft.write_all(&piece).map_err(|e| run.blocked(&e))?;
                pace.beat(piece.len())?;
            }
            Ok(None) => break,
            Err(e) => {
                tracing::warn!(file = file.source, "takeout: {e}");
                run.state.miss(step, file.source, reason(&e))?;
                return Ok(None);
            }
        }
    }
    // Also for an empty file: thousands of them are work too.
    pace.beat(0)?;
    if let Some(modified) = file.modified {
        draft.modified(modified);
    }
    let sha256 = run.keep(
        step,
        file.group,
        file.source,
        &file.wanted,
        draft,
        &file.about,
    )?;
    Ok(Some(sha256))
}

/// Writes the list of the files of one step beside them.
pub fn list(run: &mut Run, step: i64, group: Group, place: &str) -> Result<u64> {
    let source = format!("{place}/ {LIST}");
    let mut files = 0;
    let mut empty = true;
    if run.state.has(&source)? {
        run.state.each_file(Some(step), 0, |_, _| {
            files += 1;
            Ok(())
        })?;
        return Ok(files - 1);
    }
    let mut draft = run.draft()?;
    let written = run
        .state
        .each_file(Some(step), 0, |_, file| {
            files += 1;
            empty = false;
            Ok(line(&mut draft, &file)?)
        })
        .and_then(|()| {
            run.state.each_mark(step, |about| {
                empty = false;
                draft.write_all(about.as_bytes())?;
                Ok(draft.write_all(b"\n")?)
            })
        });
    if let Err(e) = written {
        return Err(if draft.broken() {
            run.blocked(&e).into()
        } else {
            e
        });
    }
    if !empty {
        let about = json!({ "about": "The files in this folder, with their real names" });
        run.keep(
            step,
            group,
            &source,
            &format!("{place}/{LIST}"),
            draft,
            &about,
        )?;
    }
    Ok(files)
}

fn line(to: &mut impl Write, file: &Filed) -> io::Result<()> {
    serde_json::to_writer(&mut *to, &entry(file))?;
    to.write_all(b"\n")
}

/// A file as the lists have it.
pub fn entry(file: &Filed) -> Value {
    let mut entry = json!({ "file": file.path, "size": file.size, "sha256": file.sha256 });
    if let (Some(entry), Ok(Value::Object(about))) =
        (entry.as_object_mut(), serde_json::from_str(&file.about))
    {
        entry.extend(about);
    }
    entry
}

/// What a table says there is to take.
fn listed(path: &Path, which: Which, root: &Path) -> Result<Vec<Item>> {
    let snapshot = Snapshot::open(path)?;
    // Documents have their names in the database of the module.
    let mut names = match which {
        Which::ModuleDocuments => document_names(path)?,
        _ => HashMap::new(),
    };
    // Always: a key, the checksum, the real name, one more word.
    let (table, sql) = match which {
        Which::FormFiles => (
            "app_form_files",
            "SELECT file_id, sha256, name, '' FROM app_form_files".to_string(),
        ),
        Which::Templates => (
            "document_files",
            "SELECT sha256, sha256, file_name, '' FROM document_files".to_string(),
        ),
        Which::Generated => (
            "generated_documents",
            "SELECT id, sha256, file_name, format FROM generated_documents".to_string(),
        ),
        Which::ProjectSources => (
            "source_files",
            "SELECT f.file_id, f.sha256, f.path, '' FROM source_files f \
             JOIN sources s USING (source_id) WHERE f.sha256 <> '' AND s.kind <> 'url'"
                .to_string(),
        ),
        Which::ProjectAttachments => ("attachments_json", attachments(&snapshot)?),
        Which::ModuleFiles => ("data.db", module_files(&snapshot)?),
        // A recording of somebody's voice is shown only to that person.
        Which::ModuleDocuments => (
            "documents",
            format!(
                "SELECT doc_id, sha256, doc_id, mime FROM documents WHERE source <> '{}'",
                tentaflow_protocol::UPLOAD_SOURCE_AUDIO_CAPTURE
            ),
        ),
    };
    if sql.is_empty() {
        return Ok(Vec::new());
    }
    let rows = snapshot.listed(&sql)?;
    Ok(rows
        .into_iter()
        .map(|[key, sha256, name, more]| {
            let from = match which {
                Which::Templates | Which::ModuleFiles | Which::ModuleDocuments => root
                    .join(sha256.get(..2).unwrap_or_default())
                    .join(sha256.get(2..4).unwrap_or_default())
                    .join(format!("{sha256}.bin")),
                Which::Generated => root.join(format!("{key}.{more}")),
                _ => root.join(&sha256),
            };
            Item {
                about: match which {
                    Which::ProjectAttachments => json!({ "column": table }),
                    Which::ModuleDocuments => json!({ "document": key, "type": more }),
                    _ => json!({ "table": table, "key": key }),
                },
                source: format!("{key} {name}"),
                elsewhere: which == Which::ModuleFiles && more == "1",
                name: names.remove(&key).unwrap_or(name).into_bytes(),
                from,
                sha256: Some(sha256),
            }
        })
        .collect())
}

/// Every table of a project with a column of attachments, also one added later.
fn attachments(snapshot: &Snapshot) -> Result<String> {
    let known = database("project.db");
    let mut parts = Vec::new();
    for table in snapshot.tables()? {
        let taken = known.is_some_and(|known| matches!(known.fate(&table), Fate::Taken(..)));
        let columns = snapshot.columns(&table)?;
        if taken && columns.iter().any(|c| c.name == "attachments_json") {
            parts.push(format!(
                "SELECT attachments_json AS held FROM \"{table}\" WHERE json_valid(attachments_json)"
            ));
        }
    }
    if parts.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "SELECT DISTINCT json_extract(v.value, '$.sha256') AS sum, \
             json_extract(v.value, '$.sha256'), \
             COALESCE(json_extract(v.value, '$.name'), 'file'), '' \
         FROM ({}) AS rows_with_files, json_each(rows_with_files.held) AS v WHERE sum IS NOT NULL",
        parts.join(" UNION ALL ")
    ))
}

/// The stores of files of a module, which all have the same columns.
fn module_files(snapshot: &Snapshot) -> Result<String> {
    let mut parts = Vec::new();
    let all = snapshot.tables()?;
    for name in &all {
        let columns = snapshot.columns(name)?;
        let is_store = [
            "id",
            "sha256",
            "name",
            "mode",
            "origin_node_id",
            "deleted_at",
        ]
        .iter()
        .all(|wanted| columns.iter().any(|column| column.name == *wanted));
        if !is_store {
            continue;
        }
        if let Fate::Taken(_, table) = modules::fate(snapshot, &all, name)? {
            let only = table
                .only
                .map(|(column, holds)| format!(" AND {column} {holds}"))
                .unwrap_or_default();
            parts.push(format!(
                "SELECT id, sha256, name, CAST(mode AS TEXT) FROM \"{name}\" \
                 WHERE deleted_at IS NULL{only}"
            ));
        }
    }
    Ok(parts.join(" UNION ALL "))
}

/// By document, the name somebody gave it, where the module keeps one.
fn document_names(registry: &Path) -> Result<HashMap<String, String>> {
    let Some(beside) = registry.ancestors().nth(2) else {
        return Ok(HashMap::new());
    };
    let database = beside.join(MODULE);
    if !database.is_file() {
        return Ok(HashMap::new());
    }
    let snapshot = Snapshot::open(&database)?;
    let columns = snapshot.columns("documents")?;
    let named = ["doc_id_blob", "filename"]
        .iter()
        .all(|wanted| columns.iter().any(|column| column.name == *wanted));
    if !named {
        return Ok(HashMap::new());
    }
    let rows = snapshot
        .listed("SELECT doc_id_blob, filename, '', '' FROM documents WHERE filename <> ''")?;
    Ok(rows.into_iter().map(|[id, name, ..]| (id, name)).collect())
}

/// How many bytes a step will take.
pub fn measure(source: &Source) -> Result<u64> {
    let size = |path: &Path| std::fs::metadata(path).map_or(0, |found| found.len());
    Ok(match &source.named {
        Named::Folder | Named::Code => held(&source.root),
        Named::Table { database, which } => listed(database, *which, &source.root)?
            .iter()
            .map(|item| size(&item.from))
            .sum(),
    })
}

/// Bytes of all files in a folder.
pub fn held(folder: &Path) -> u64 {
    walkdir::WalkDir::new(folder)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.metadata().map_or(0, |found| found.len()))
        .sum()
}

fn reason(error: &io::Error) -> Lost {
    if error.kind() == io::ErrorKind::NotFound {
        Lost::Gone
    } else {
        Lost::Unreadable
    }
}

/// A path inside a folder as bytes with `/` between its parts.
fn raw(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    path.to_string_lossy().replace('\\', "/").into_bytes()
}

/// A name for the lists. One that is not text keeps a mark, so two of them do
/// not look the same.
fn shown(name: &[u8]) -> String {
    match std::str::from_utf8(name) {
        Ok(name) => name.to_string(),
        Err(_) => names::marked_text(name),
    }
}
