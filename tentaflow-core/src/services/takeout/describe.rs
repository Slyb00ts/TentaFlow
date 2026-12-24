// ===== File: services/takeout/describe.rs - the end of a takeout: every file read once more, then what is in it and what is not =====

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::databases::Note;
use super::files::entry;
use super::folder::Draft;
use super::run::{Halt, Rest, Run, Work};
use super::state::{Job, Lost};
use super::tables::Why;

const SUMS: &str = "SHA256SUMS";
const PIECE: usize = 1 << 20;
/// Files found whole are written down after this much, not one by one.
const REMEMBER: u64 = 256 << 20;

/// Folders that stay, noted at the start.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Left {
    pub paths: BTreeMap<Why, Vec<String>>,
    pub unknown: Vec<String>,
}

pub fn finish(run: &mut Run) -> Result<()> {
    check(run)?;
    let job = run.state.job()?.context("there is no takeout")?;
    let left = job.left.as_deref().context("the takeout has no plan")?;
    let left: Left = serde_json::from_str(left)?;
    let ended = super::now();

    let mut missing = 0;
    run.state.each_missed(|_, _| {
        missing += 1;
        Ok(())
    })?;
    let mut unknown = left.unknown.clone();
    for (_, _, note) in run.state.steps::<Work>()? {
        // Only notes of databases have such a list.
        if let Some(mut note) = note.and_then(|note| serde_json::from_str::<Note>(&note).ok()) {
            let tables = note.left.remove(&Why::Unknown).unwrap_or_default();
            unknown.extend(
                tables
                    .iter()
                    .map(|table| format!("{}/{table}", note.database)),
            );
        }
    }

    let mut written = Vec::new();
    let readme = |language: &str| {
        readme(language)
            .replace("{server}", &job.server)
            .replace("{started}", &job.started_at)
            .replace("{finished}", &ended)
            .replace("{unknown}", &unknown.len().to_string())
            .replace("{missing}", &missing.to_string())
    };
    let own = readme(&job.language);
    let mut texts = vec![("README.txt", own)];
    if job.language != "en" {
        // Also for whoever gets the disk.
        texts.push(("README.en.txt", readme("en")));
    }
    for (name, text) in &texts {
        let sum = put(run, name, |_, to| Ok(to.write_all(text.as_bytes())?))?;
        written.push((*name, sum));
    }
    let sum = put(run, "manifest.json", |run, to| {
        manifest(run, to, &job, &ended, &left, &unknown)
    })?;
    written.push(("manifest.json", sum));
    put(run, SUMS, |run, to| {
        for (name, sum) in &written {
            writeln!(to, "{sum}  {name}")?;
        }
        run.state.each_file(None, 0, |_, file| {
            Ok(writeln!(to, "{}  {}", file.sha256, file.path)?)
        })
    })?;
    Ok(())
}

/// Reads every file back from the disk: one that is not what was written would
/// be found out only when somebody needs it.
fn check(run: &Run) -> Result<()> {
    let mut pace = run.pace(Rest::Long, None);
    let mut piece = vec![0; PIECE];
    let mut since = 0;
    let (after, before) = run.state.checked()?;
    let mut last = after;
    run.live.check(before);
    run.folder.settle().map_err(|e| run.blocked(&e))?;
    run.state.each_file(None, after, |id, file| {
        run.live.checking(&file.path);
        let mut sum = Sha256::new();
        let mut held = match run.folder.reread(&file.path) {
            Ok(held) => held,
            Err(e) if e.kind() == ErrorKind::NotFound && run.folder.is_there() => {
                return run.state.miss(-1, &file.path, Lost::GoneThere);
            }
            Err(e) => return Err(run.blocked(&e).into()),
        };
        loop {
            let read = match held.read(&mut piece) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) => return Err(run.blocked(&e).into()),
            };
            sum.update(&piece[..read]);
            run.live.found_whole(read as u64);
            pace.beat(read)?;
        }
        if hex::encode(sum.finalize()) != file.sha256 {
            run.state.miss(-1, &file.path, Lost::ChangedThere)?;
        }
        last = id;
        since += file.size;
        if since >= REMEMBER {
            since = 0;
            run.state.check_from(id)?;
        }
        Ok(())
    })?;
    run.state.check_from(last)
}

/// Writes a file of the description beside the folders and says its checksum.
fn put(
    run: &Run,
    name: &str,
    write: impl FnOnce(&Run, &mut Draft) -> Result<()>,
) -> Result<String> {
    let mut draft = run.draft()?;
    if let Err(e) = write(run, &mut draft) {
        return Err(if draft.broken() {
            run.blocked(&e).into()
        } else {
            e
        });
    }
    let kept = run
        .folder
        .keep(draft, name)
        .map_err(|e| -> Halt { run.blocked(&e) })?;
    Ok(kept.sha256)
}

/// Written piece by piece: a server with thousands of projects has hundreds of
/// thousands of tables.
fn manifest(
    run: &Run,
    to: &mut Draft,
    job: &Job,
    ended: &str,
    left: &Left,
    unknown: &[String],
) -> Result<()> {
    let head = json!({
        "program": "TentaFlow",
        "version": env!("CARGO_PKG_VERSION"),
        "format": 1,
        "server": job.server,
        "started_at": job.started_at,
        "finished_at": ended,
        "encrypted": false,
    });
    let head = serde_json::to_string(&head)?;
    to.write_all(head.trim_end_matches('}').as_bytes())?;

    let steps = run.state.steps::<Work>()?;
    let of_database = |work: &Work| matches!(work, Work::Database(_));
    let notes = |databases: bool| {
        steps
            .iter()
            .filter(move |(step, ..)| of_database(&step.work) == databases)
            .filter_map(|(_, _, note)| note.as_deref())
            .map(serde_json::from_str::<Value>)
    };
    let mut list = List::open(to, "folders")?;
    for note in notes(false) {
        list.add(&note?)?;
    }
    list.close()?;
    let mut list = List::open(to, "databases")?;
    for note in notes(true) {
        list.add(&note?)?;
    }
    list.close()?;
    let mut list = List::open(to, "tables")?;
    for (step, ..) in steps.iter().filter(|(step, ..)| of_database(&step.work)) {
        run.state
            .each_file(Some(step.ord), 0, |_, file| list.add(&entry(&file)))?;
    }
    list.close()?;
    let mut list = List::open(to, "missing")?;
    run.state
        .each_missed(|source, why| list.add(&json!({ "what": source, "why": why })))?;
    list.close()?;

    let words: BTreeMap<&str, &str> = Why::ALL
        .map(Why::said)
        .into_iter()
        .chain(Lost::ALL.map(Lost::said))
        .collect();
    let end = json!({ "not_taken": left.paths, "unknown": unknown, "reasons": words });
    let end = serde_json::to_string(&end)?;
    to.write_all(b",\n")?;
    to.write_all(end.trim_start_matches('{').as_bytes())?;
    Ok(to.write_all(b"\n")?)
}

/// A list inside the description, one entry in a line.
struct List<'a> {
    to: &'a mut Draft,
    any: bool,
}

impl<'a> List<'a> {
    fn open(to: &'a mut Draft, name: &str) -> Result<Self> {
        write!(to, ",\n\"{name}\":[")?;
        Ok(Self { to, any: false })
    }

    fn add(&mut self, entry: &Value) -> Result<()> {
        self.to.write_all(if self.any { b",\n" } else { b"\n" })?;
        self.any = true;
        Ok(serde_json::to_writer(&mut *self.to, entry)?)
    }

    fn close(self) -> Result<()> {
        Ok(self.to.write_all(b"]")?)
    }
}

fn readme(language: &str) -> &'static str {
    match language {
        "pl" => include_str!("readme/pl.txt"),
        "de" => include_str!("readme/de.txt"),
        "es" => include_str!("readme/es.txt"),
        "fr" => include_str!("readme/fr.txt"),
        _ => include_str!("readme/en.txt"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a translation must not lose.
    #[test]
    fn every_language_says_the_same_things() {
        for language in crate::db::repository::SUPPORTED_USER_LANGUAGES {
            let text = readme(language);
            for held in [
                "{server}",
                "{started}",
                "{finished}",
                "{unknown}",
                "{missing}",
                "manifest.json",
                "sha256sum -c SHA256SUMS",
                "\"repeats\": true",
                "people/data-protection",
            ] {
                assert!(text.contains(held), "{language}: no {held}");
            }
            assert_eq!(
                text.lines().filter(|line| line.starts_with("- ")).count(),
                11,
                "{language}"
            );
        }
        assert_ne!(readme("pl"), readme("en"));
    }
}
