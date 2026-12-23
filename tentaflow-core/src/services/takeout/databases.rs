// ===== File: services/takeout/databases.rs - the step that takes one database, a file for every table =====

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::names;
use super::rows::{Omitted, Snapshot};
use super::run::{Halt, Rest, Run, Size};
use super::state::Lost;
use super::tables::{database, modules, Fate, Group, Table, Why};
use crate::sync::core_registry::is_core_sync_table;

/// The database of a module: its tables are judged by their columns.
pub const MODULE: &str = "data.db";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// Its name in the list of `tables`.
    pub file: String,
    pub path: PathBuf,
    /// Folder of its tables inside the folder of their group; empty for the
    /// main database. There is one database for every project, for instance.
    pub under: String,
}

impl Source {
    /// How the lists call it.
    pub fn name(&self) -> String {
        if self.under.is_empty() {
            self.file.clone()
        } else {
            format!("{}/{}", self.under, self.file)
        }
    }

    /// Modules choose the names of their tables, so they are cleaned too.
    fn place(&self, group: Group, table: &str, ending: &str) -> String {
        let name = if self.under.is_empty() {
            format!("{table}.{ending}")
        } else {
            format!("{}/{table}.{ending}", self.under)
        };
        names::path(group.folder(), name.as_bytes())
    }
}

/// What the description says about a file with rows of a table.
#[derive(Debug, Serialize, Deserialize)]
pub struct TableFile {
    pub database: String,
    pub table: String,
    pub about: String,
    pub rows: u64,
    /// Other servers of a cluster have the same rows.
    pub repeats: bool,
    /// Name and declared type, in the order of the file.
    pub columns: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftColumn>,
    /// By column, how many values lost a secret.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets_removed: BTreeMap<String, u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LeftColumn {
    pub column: String,
    pub why: Why,
}

/// What the description says about a database.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Note {
    pub database: String,
    /// All its tables show this moment.
    pub read_at: String,
    /// Tables that would be taken and have no rows.
    pub empty: Vec<String>,
    /// Tables that are not taken, by reason.
    pub left: BTreeMap<Why, Vec<String>>,
    /// By table, how many rows stay because they are private.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub withheld: BTreeMap<String, u64>,
}

pub fn take(run: &mut Run, step: i64, source: &Source) -> Result<Note> {
    // All tables of a database are from one moment, so an interrupted one
    // starts again.
    run.start_again(step)?;
    let mut note = Note {
        database: source.name(),
        ..Note::default()
    };
    let snapshot = match Snapshot::open(&source.path) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            tracing::warn!(database = %source.path.display(), "takeout: {e:#}");
            run.state.miss(step, &note.database, Lost::Unreadable)?;
            return Ok(note);
        }
    };
    note.read_at = super::now();
    let all = snapshot.tables()?;
    for name in &all {
        match fate(&source.file, &snapshot, &all, name)? {
            Fate::Taken(group, table) => {
                if !table_out(run, step, source, &snapshot, group, &table)? {
                    note.empty.push(name.clone());
                }
                let withheld = snapshot.withheld(&table)?;
                if withheld > 0 {
                    note.withheld.insert(name.clone(), withheld);
                }
            }
            Fate::Private(_) => note.leave(Why::Private, name),
            Fate::Left(why) => note.leave(why, name),
        }
    }
    Ok(note)
}

impl Note {
    fn leave(&mut self, why: Why, table: &str) {
        self.left.entry(why).or_default().push(table.to_string());
    }
}

/// What happens to a table of the database `file`.
pub fn fate<'a>(
    file: &str,
    snapshot: &Snapshot,
    all: &[String],
    table: &'a str,
) -> Result<Fate<'a>> {
    if file == MODULE {
        return Ok(modules::fate(all, table, &snapshot.columns(table)?));
    }
    match database(file) {
        Some(known) => Ok(known.fate(table)),
        None => anyhow::bail!("takeout: no list of tables for {file}"),
    }
}

/// Writes one table; `false` = it has no rows and there is no file.
fn table_out(
    run: &mut Run,
    step: i64,
    source: &Source,
    snapshot: &Snapshot,
    group: Group,
    table: &Table<'_>,
) -> Result<bool> {
    run.show(group, table.name);
    let mut pace = run.pace(Rest::Short, Some(&source.path));
    let mut lines = run.draft()?;
    let mut sheet = table.csv.then(|| run.draft()).transpose()?;
    let read = snapshot.write(
        table,
        &mut lines,
        sheet.as_mut().map(|sheet| sheet as &mut dyn Write),
        &mut |bytes| Ok(pace.beat(bytes)?),
    );
    let written = match read {
        Ok(written) => written,
        Err(e) => {
            if let Some(halt) = e.downcast_ref::<Halt>() {
                return Err((*halt).into());
            }
            if lines.broken() || sheet.as_ref().is_some_and(|sheet| sheet.broken()) {
                return Err(run.blocked(&e).into());
            }
            let name = format!("{}/{}", source.name(), table.name);
            tracing::warn!(table = name, "takeout: {e:#}");
            run.state.miss(step, &name, Lost::Unreadable)?;
            return Ok(true);
        }
    };
    if written.rows == 0 {
        return Ok(false);
    }
    let about = TableFile {
        database: source.name(),
        table: table.name.to_string(),
        about: table.about.to_string(),
        rows: written.rows,
        repeats: repeats(source, snapshot, table.name)?,
        columns: written
            .columns
            .into_iter()
            .map(|column| (column.name, column.kind))
            .collect(),
        left_out: written
            .left
            .into_iter()
            .map(|column| LeftColumn {
                why: match table.omits(&column.name) {
                    Some(Omitted::Personal) => Why::Private,
                    _ => Why::Secret,
                },
                column: column.name,
            })
            .collect(),
        secrets_removed: written.emptied,
    };
    let path = source.place(group, table.name, "jsonl");
    let named = |ending| format!("{}/{}.{ending}", source.name(), table.name);
    run.keep(step, group, &named("jsonl"), &path, lines, &about)?;
    if let Some(sheet) = sheet {
        let same = serde_json::json!({ "same_as": path });
        let path = source.place(group, table.name, "csv");
        run.keep(step, group, &named("csv"), &path, sheet, &same)?;
    }
    Ok(true)
}

const LOCAL_TABLES: &str = "__tentaflow_local_tables";

/// Whether servers of a cluster keep these rows in step. A module names the
/// tables it keeps out of that.
fn repeats(source: &Source, snapshot: &Snapshot, table: &str) -> Result<bool> {
    Ok(match source.file.as_str() {
        "tentaflow.db" => is_core_sync_table(table),
        // A module nobody has turned on since the last update has no list yet.
        MODULE if snapshot.columns(LOCAL_TABLES)?.is_empty() => true,
        MODULE => {
            let sql = format!("SELECT name, '', '', '' FROM {LOCAL_TABLES}");
            let own = snapshot.listed(&sql)?;
            !own.iter()
                .any(|[name, ..]| name.eq_ignore_ascii_case(table))
        }
        _ => false,
    })
}

pub fn measure(source: &Source) -> Result<Size> {
    let mut size = Size::default();
    let snapshot = Snapshot::open(&source.path)?;
    let all = snapshot.tables()?;
    for name in &all {
        let owned = match fate(&source.file, &snapshot, &all, name)? {
            Fate::Taken(group, table) => {
                *size.by_group.entry(group).or_default() += snapshot.about_bytes(&table)?;
                None
            }
            Fate::Private(table) => table.owner,
            Fate::Left(why) => {
                size.unknown += usize::from(why == Why::Unknown);
                None
            }
        };
        if let Some(owner) = owned {
            size.people.extend(snapshot.owners(name, owner)?);
        }
    }
    Ok(size)
}
