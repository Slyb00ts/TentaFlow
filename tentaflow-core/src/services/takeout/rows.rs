// ===== File: services/takeout/rows.rs - a database read once, table by table, into open files =====
//
// Each database is read in one transaction of a connection of its own, open
// only for reading, so all its tables show the same moment and nobody's write
// waits. While it lasts the write-ahead log of that database cannot shrink:
// here rows only go to files, and whatever takes longer is done later.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use super::clean;
use super::tables::{sounds_secret, Table};
use crate::code_studio::redact::REDACTED;
use crate::external_services::soap::files_without_keys;
use crate::services::org_structure::import::export::guard_formula;

/// One database as it was when it was opened.
pub struct Snapshot {
    conn: Connection,
}

impl Snapshot {
    pub fn open(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)
            .with_context(|| format!("open {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // In any other mode a long read makes writers wait.
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            bail!("{} is not in WAL mode ({mode})", path.display());
        }
        conn.execute_batch("PRAGMA query_only = ON; BEGIN;")?;
        // `BEGIN` alone takes no snapshot, the first read does.
        conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))?;
        Ok(Self { conn })
    }

    /// The tables with rows of their own: not those SQLite keeps for itself
    /// and not the inner tables of a full-text index.
    pub fn tables(&self) -> Result<Vec<String>> {
        let mut found = self.conn.prepare(
            "SELECT name FROM pragma_table_list \
             WHERE schema = 'main' AND type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             ORDER BY name",
        )?;
        let names = found.query_map([], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    pub fn columns(&self, table: &str) -> Result<Vec<Column>> {
        let mut found = self
            .conn
            .prepare("SELECT name, type FROM pragma_table_info(?1) ORDER BY cid")?;
        let columns = found.query_map([table], |row| {
            Ok(Column {
                name: row.get(0)?,
                kind: row.get(1)?,
            })
        })?;
        Ok(columns.collect::<rusqlite::Result<_>>()?)
    }

    /// The accounts whose rows of `table` stay because they are private.
    pub fn owners(&self, table: &Table<'_>) -> Result<Vec<String>> {
        let Some(owner) = table.owner else {
            return Ok(Vec::new());
        };
        let stay = match table.only {
            Some((column, holds)) => format!(" AND ({} {holds}) IS NOT TRUE", quoted(column)),
            None => String::new(),
        };
        let sql = format!(
            "SELECT DISTINCT CAST({0} AS TEXT) FROM {1} WHERE {0} IS NOT NULL AND {0} <> ''{stay}",
            quoted(owner),
            quoted(table.name)
        );
        let mut found = self.conn.prepare(&sql)?;
        let names = found.query_map([], |row| row.get::<_, String>(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    /// How many rows `write` leaves out because they are private.
    pub fn withheld(&self, table: &Table<'_>) -> Result<u64> {
        let Some((column, holds)) = table.only else {
            return Ok(0);
        };
        let sql = format!(
            "SELECT COUNT(*) FROM {} WHERE ({} {holds}) IS NOT TRUE",
            quoted(table.name),
            quoted(column)
        );
        let rows: i64 = self.conn.query_row(&sql, [], |row| row.get(0))?;
        Ok(rows.unsigned_abs())
    }

    /// The tables the rows of `table` belong to, by its foreign keys.
    pub fn parents(&self, table: &str) -> Result<Vec<String>> {
        let mut found = self
            .conn
            .prepare("SELECT DISTINCT \"table\" FROM pragma_foreign_key_list(?1)")?;
        let names = found.query_map([table], |row| row.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    /// The answer to a question with four columns, all read as text.
    pub fn listed(&self, sql: &str) -> Result<Vec<[String; 4]>> {
        let mut query = self.conn.prepare(sql)?;
        let rows = query.query_map([], |row| {
            Ok([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?])
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Writes every row of `table`, one JSON object in a line, and beside it a
    /// CSV when the table asks for one. `beat` is told the bytes of each row
    /// and may stop the work.
    pub fn write(
        &self,
        table: &Table<'_>,
        json: &mut dyn Write,
        csv: Option<&mut dyn Write>,
        beat: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<Written> {
        self.send(table, "", json, csv, beat)
    }

    /// About how many bytes `write` will make of a table, from its first rows.
    pub fn about_bytes(&self, table: &Table<'_>) -> Result<u64> {
        let (mut lines, mut sheet) = (Vec::new(), Vec::new());
        let csv = table.csv.then_some(&mut sheet as &mut dyn Write);
        let first = self.send(table, " LIMIT 50", &mut lines, csv, &mut |_| Ok(()))?;
        let bytes = (lines.len() + sheet.len()) as u64;
        if first.rows < 50 {
            return Ok(bytes);
        }
        // Counting would read the whole table. Numbers of deleted rows are
        // counted in, so this errs on the safe side.
        let name = quoted(table.name);
        let numbered = format!("SELECT MAX(rowid) - MIN(rowid) + 1 FROM {name}");
        let rows: i64 = match self.conn.query_row(&numbered, [], |row| row.get(0)) {
            Ok(rows) => rows,
            // A table without row numbers.
            Err(_) => self
                .conn
                .query_row(&format!("SELECT COUNT(*) FROM {name}"), [], |row| {
                    row.get(0)
                })?,
        };
        Ok(rows.unsigned_abs().saturating_mul(bytes / first.rows))
    }

    fn send(
        &self,
        table: &Table<'_>,
        limit: &str,
        json: &mut dyn Write,
        csv: Option<&mut dyn Write>,
        beat: &mut dyn FnMut(usize) -> Result<()>,
    ) -> Result<Written> {
        let all = self.columns(table.name)?;
        let flagged = all.iter().any(|c| c.name == "is_secret");
        let (taken, left): (Vec<Column>, Vec<Column>) = all
            .into_iter()
            .partition(|c| table.omits(&c.name).is_none());
        let place = |name: &str| taken.iter().position(|c| c.name == name);
        let keyed = table
            .keyed
            .and_then(|(key, value)| Some((place(key)?, place(value)?)));
        let flag = if flagged { place("is_secret") } else { None };
        let packed = table.packed.and_then(place);

        let list: Vec<String> = taken.iter().map(|c| quoted(&c.name)).collect();
        let rows = match table.only {
            Some((column, holds)) => format!(" WHERE {} {holds}", quoted(column)),
            None => String::new(),
        };
        let sql = format!(
            "SELECT {} FROM {}{rows}{limit}",
            list.join(", "),
            quoted(table.name)
        );
        let names: Vec<String> = taken
            .iter()
            .map(|c| serde_json::to_string(&c.name))
            .collect::<serde_json::Result<_>>()?;
        let mut sheet = csv.map(csv::Writer::from_writer);
        if let Some(sheet) = &mut sheet {
            sheet.write_record(taken.iter().map(|c| &c.name))?;
        }

        let mut written = Written::default();
        let mut query = self.conn.prepare(&sql)?;
        let mut rows = query.query([])?;
        let mut line = Vec::new();
        while let Some(row) = rows.next()? {
            let secret = match keyed {
                Some((key, value)) => {
                    let named = row.get_ref(key)?.as_str().is_ok_and(clean::keeps_secret);
                    let marked = match flag {
                        Some(flag) => row.get_ref(flag)?.as_i64().unwrap_or(0) != 0,
                        None => false,
                    };
                    (named || marked).then_some(value)
                }
                None => None,
            };
            line.clear();
            for (i, column) in taken.iter().enumerate() {
                line.push(if i == 0 { b'{' } else { b',' });
                line.extend_from_slice(names[i].as_bytes());
                line.push(b':');
                let held = row.get_ref(i)?;
                let cell = if packed == Some(i) {
                    Cell::packed(held.as_str()?)?
                } else {
                    Cell::of(held, secret == Some(i))?
                };
                if cell.cleaned {
                    *written.cleaned.entry(column.name.clone()).or_default() += 1;
                }
                line.extend_from_slice(cell.json.as_bytes());
                if let Some(sheet) = &mut sheet {
                    sheet.write_field(&cell.sheet)?;
                }
            }
            line.extend_from_slice(b"}\n");
            json.write_all(&line)?;
            if let Some(sheet) = &mut sheet {
                sheet.write_record(None::<&[u8]>)?;
            }
            written.rows += 1;
            beat(line.len())?;
        }
        if let Some(sheet) = &mut sheet {
            sheet.flush()?;
        }
        written.columns = taken;
        written.left = left;
        Ok(written)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// As the table declares it.
    pub kind: String,
}

#[derive(Debug, Default)]
pub struct Written {
    pub rows: u64,
    pub columns: Vec<Column>,
    /// Columns that are not in the file.
    pub left: Vec<Column>,
    /// By column, how many values lost a secret.
    pub cleaned: BTreeMap<String, u64>,
}

/// Why a column is not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Omitted {
    Secret,
    Personal,
}

impl Table<'_> {
    pub fn omits(&self, column: &str) -> Option<Omitted> {
        if self.secret.contains(&column) || sounds_secret(column) {
            Some(Omitted::Secret)
        } else if self.personal.contains(&column) {
            Some(Omitted::Personal)
        } else {
            None
        }
    }
}

struct Cell {
    json: String,
    sheet: String,
    /// Whether a secret was taken out of it.
    cleaned: bool,
}

impl Cell {
    fn of(held: ValueRef<'_>, secret: bool) -> Result<Self> {
        let plain = |text: String| Self {
            sheet: text.clone(),
            json: text,
            cleaned: false,
        };
        Ok(match held {
            ValueRef::Null => Self {
                json: "null".to_string(),
                sheet: String::new(),
                cleaned: false,
            },
            _ if secret => Self {
                json: serde_json::to_string(REDACTED)?,
                sheet: REDACTED.to_string(),
                cleaned: true,
            },
            ValueRef::Integer(number) => plain(number.to_string()),
            // JSON has no word for infinity.
            ValueRef::Real(number) if !number.is_finite() => Self {
                json: format!("\"{number}\""),
                sheet: number.to_string(),
                cleaned: false,
            },
            ValueRef::Real(number) => plain(serde_json::to_string(&number)?),
            ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => {
                    let clean = clean::text(text);
                    Self {
                        json: serde_json::to_string(clean.as_ref())?,
                        sheet: guard_formula(&clean),
                        cleaned: clean != text,
                    }
                }
                Err(_) => Self::binary(bytes),
            },
            ValueRef::Blob(bytes) => Self::binary(bytes),
        })
    }

    fn packed(text: &str) -> Result<Self> {
        let clean = files_without_keys(text);
        let clean = clean.as_deref().unwrap_or(REDACTED);
        Ok(Self {
            json: serde_json::to_string(clean)?,
            sheet: clean.to_string(),
            cleaned: clean != text,
        })
    }

    fn binary(bytes: &[u8]) -> Self {
        let text = BASE64.encode(bytes);
        Self {
            json: format!("{{\"base64\":\"{text}\"}}"),
            sheet: text,
            cleaned: false,
        }
    }
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
