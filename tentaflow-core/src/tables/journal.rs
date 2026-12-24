// =============================================================================
// File: tables/journal.rs - who asked about which tables, and how it ended.
//
//       An entry is there before the query starts, so no query runs that could
//       not be written down; the end fills it in. What was asked is not kept,
//       and nothing of the answer but the number of rows. `query` is the
//       number of the query in Trino, `trace` the one the store wrote down
//       beside every file the query read.
//
//       The file is beside the database of the list of tables, on the node
//       that runs the queries.
// =============================================================================

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, Row};
use tentaflow_protocol::tables::TablesFile;

const HOUR_SECS: u64 = 3600;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// The query runs, or ran when the program was cut off.
pub const RUNNING: &str = "running";
/// The program stopped before the query ended.
const CUT_OFF: &str = "cut_off";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS queries (
    id TEXT PRIMARY KEY NOT NULL,
    time_ms INTEGER NOT NULL,
    query TEXT,
    trace TEXT NOT NULL,
    user_id TEXT NOT NULL,
    tables TEXT NOT NULL,
    rows INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    source TEXT
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_queries_time ON queries(time_ms DESC, id DESC);
";

const COLUMNS: &str =
    "id, time_ms, query, trace, user_id, tables, rows, duration_ms, outcome, source";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub time_ms: i64,
    pub id: String,
    pub query: Option<String>,
    pub trace: String,
    pub user_id: String,
    pub tables: Vec<Used>,
    pub rows: u64,
    pub duration_ms: u64,
    pub outcome: String,
    /// The file whose rows Spark added; `None` for a query.
    pub source: Option<TablesFile>,
}

/// A table a query was let into, or was refused.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Used {
    pub schema: String,
    pub table: String,
    pub changed: bool,
    /// The query was not let into it; entries written before have none.
    #[serde(default)]
    pub refused: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Question {
    /// Only these people; `None` = everybody.
    pub people: Option<Vec<String>>,
    /// A part of the name of a schema or a table.
    pub table: String,
    pub outcomes: Vec<String>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    /// The last entry of the page before.
    pub before: Option<(i64, String)>,
    pub limit: usize,
}

pub struct Journal {
    file: Mutex<Connection>,
    keep_days: AtomicU32,
    cleaned: Mutex<Option<Instant>>,
}

impl Journal {
    /// Nothing else writes to the file, so what is still running in it was
    /// cut off.
    pub fn open(path: &Path) -> Result<Self> {
        let file = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        file.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
        )?;
        file.execute_batch(SCHEMA)?;
        // A journal from before the files whose rows Spark added were named.
        let named = "SELECT 1 FROM pragma_table_info('queries') WHERE name = 'source'";
        if !file.prepare(named)?.exists([])? {
            file.execute_batch("ALTER TABLE queries ADD COLUMN source TEXT")?;
        }
        file.execute(
            "UPDATE queries SET outcome = ?1 WHERE outcome = ?2",
            [CUT_OFF, RUNNING],
        )?;
        Ok(Self {
            file: Mutex::new(file),
            keep_days: AtomicU32::new(u32::MAX),
            cleaned: Mutex::new(None),
        })
    }

    /// Entries older than this go; the next one that is written takes them
    /// away.
    pub fn keep(&self, days: u32) {
        if self.keep_days.swap(days, Ordering::Relaxed) != days {
            *self.cleaned.lock() = None;
        }
    }

    /// Writes an entry, or the end of one that is there.
    pub fn put(&self, entry: &Entry) -> Result<()> {
        let file = self.file.lock();
        file.prepare_cached(&format!(
            "INSERT OR REPLACE INTO queries ({COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)"
        ))?
        .execute(params![
            entry.id,
            entry.time_ms,
            entry.query,
            entry.trace,
            entry.user_id,
            serde_json::to_string(&entry.tables)?,
            entry.rows as i64,
            entry.duration_ms as i64,
            entry.outcome,
            entry
                .source
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        ])?;
        let mut cleaned = self.cleaned.lock();
        if cleaned.is_none_or(|at| at.elapsed().as_secs() > HOUR_SECS) {
            *cleaned = Some(Instant::now());
            let days = i64::from(self.keep_days.load(Ordering::Relaxed));
            file.execute(
                "DELETE FROM queries WHERE time_ms < ?1",
                [entry.time_ms - days * DAY_MS],
            )?;
        }
        Ok(())
    }

    /// The entries, newest first.
    pub fn page(&self, question: &Question) -> Result<Vec<Entry>> {
        let (conditions, mut args) = question.conditions();
        args.push(Value::from(question.limit as i64));
        let sql = format!(
            "SELECT {COLUMNS} FROM queries WHERE {conditions} \
             ORDER BY time_ms DESC, id DESC LIMIT ?"
        );
        let file = self.file.lock();
        let mut found = file.prepare(&sql)?;
        let rows = found.query_map(params_from_iter(args), read)?;
        let mut entries = Vec::new();
        for row in rows {
            let (mut entry, tables) = row?;
            entry.tables = serde_json::from_str(&tables)?;
            entries.push(entry);
        }
        Ok(entries)
    }
}

/// The entry without its tables, and their text.
fn read(row: &Row<'_>) -> rusqlite::Result<(Entry, String)> {
    let number = |at| row.get::<_, i64>(at).map(|n| n.max(0) as u64);
    let entry = Entry {
        id: row.get(0)?,
        time_ms: row.get(1)?,
        query: row.get(2)?,
        trace: row.get(3)?,
        user_id: row.get(4)?,
        tables: Vec::new(),
        rows: number(6)?,
        duration_ms: number(7)?,
        outcome: row.get(8)?,
        // An entry is read whole even when its file no longer reads.
        source: row
            .get::<_, Option<String>>(9)?
            .and_then(|text| serde_json::from_str(&text).ok()),
    };
    Ok((entry, row.get(5)?))
}

impl Question {
    fn conditions(&self) -> (String, Vec<Value>) {
        let mut said = vec!["1".to_string()];
        let mut args = Vec::new();
        let mut one_of = |column: &str, values: &[String]| {
            let places = vec!["?"; values.len()].join(",");
            args.extend(values.iter().cloned().map(Value::from));
            said.push(format!("{column} IN ({places})"));
        };
        if let Some(people) = &self.people {
            one_of("user_id", people);
        }
        if !self.outcomes.is_empty() {
            one_of("outcome", &self.outcomes);
        }
        let table = self.table.trim().to_lowercase();
        if !table.is_empty() {
            // Names are kept as JSON; `instr` takes the text as it stands.
            said.push(
                "EXISTS (SELECT 1 FROM json_each(queries.tables) AS t \
                 WHERE instr(lower(t.value ->> 'schema' || '.' || (t.value ->> 'table')), ?) > 0)"
                    .to_string(),
            );
            args.push(Value::from(table));
        }
        for (sign, moment) in [(">=", self.from_ms), ("<=", self.to_ms)] {
            if let Some(ms) = moment {
                said.push(format!("time_ms {sign} ?"));
                args.push(Value::from(ms));
            }
        }
        if let Some((time_ms, id)) = &self.before {
            said.push("(time_ms, id) < (?, ?)".to_string());
            args.extend([Value::from(*time_ms), Value::from(id.clone())]);
        }
        (said.join(" AND "), args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, time_ms: i64, user: &str, table: &str, outcome: &str) -> Entry {
        Entry {
            time_ms,
            id: id.into(),
            query: Some(format!("20261223_{id}")),
            trace: "ab".into(),
            user_id: user.into(),
            tables: vec![Used {
                schema: "onkologia".into(),
                table: table.into(),
                changed: false,
                refused: false,
            }],
            rows: 3,
            duration_ms: 10,
            outcome: outcome.into(),
            source: None,
        }
    }

    fn ids(journal: &Journal, question: Question) -> Vec<String> {
        let limit = if question.limit == 0 {
            10
        } else {
            question.limit
        };
        let page = journal.page(&Question { limit, ..question }).unwrap();
        page.into_iter().map(|e| e.id).collect()
    }

    #[test]
    fn a_query_cut_off_by_a_restart_is_not_running_for_ever() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queries.db");
        let day = 24 * 3600 * 1000;
        let journal = Journal::open(&path).unwrap();
        journal.keep(30);
        journal
            .put(&entry("old", 1, "ewa", "badania", "whole"))
            .unwrap();
        journal
            .put(&entry("a", 40 * day, "ewa", "badania", RUNNING))
            .unwrap();
        journal
            .put(&entry("b", 40 * day, "jan", "leki", RUNNING))
            .unwrap();
        let done = entry("b", 40 * day, "jan", "leki", "whole");
        journal.put(&done).unwrap();
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        journal.keep(30);
        let page = |q| ids(&journal, q);
        let outcome = |o: &str| Question {
            outcomes: vec![o.into()],
            ..Default::default()
        };
        assert_eq!(page(outcome(CUT_OFF)), ["a"]);
        assert_eq!(page(outcome(RUNNING)), [""; 0]);
        // The first entry after a start takes the old ones away.
        journal
            .put(&entry("c", 40 * day + 1, "ewa", "badania", "whole"))
            .unwrap();
        assert_eq!(page(Question::default()), ["c", "b", "a"]);

        let one = Question {
            limit: 1,
            before: Some((40 * day + 1, "c".into())),
            ..Default::default()
        };
        assert_eq!(page(one), ["b"], "the next page");
        let leki = Question {
            table: "IA.LEK".into(),
            ..Default::default()
        };
        assert_eq!(page(leki), ["b"]);
        let nobody = Question {
            people: Some(Vec::new()),
            ..Default::default()
        };
        assert_eq!(page(nobody), [""; 0]);
    }

    #[test]
    fn an_entry_names_the_file_whose_rows_spark_added() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queries.db");
        // A journal from before the files were named in it.
        let before = Connection::open(&path).unwrap();
        before
            .execute_batch(
                "CREATE TABLE queries (id TEXT PRIMARY KEY NOT NULL, time_ms INTEGER NOT NULL, \
                 query TEXT, trace TEXT NOT NULL, user_id TEXT NOT NULL, tables TEXT NOT NULL, \
                 rows INTEGER NOT NULL, duration_ms INTEGER NOT NULL, outcome TEXT NOT NULL) \
                 WITHOUT ROWID; \
                 INSERT INTO queries VALUES ('q', 1, '20261223_q', 'ab', 'ewa', '[]', 3, 10, 'whole');",
            )
            .unwrap();
        drop(before);

        let journal = Journal::open(&path).unwrap();
        let file = TablesFile {
            instance_id: "s3-1".into(),
            bucket: "badania-z-poradni".into(),
            key: "2026/badania-2026-12.csv".into(),
            version_id: Some("v7".into()),
        };
        let added = Entry {
            query: None,
            rows: 12052,
            source: Some(file.clone()),
            ..entry("j", 2, "ewa", "badania", "whole")
        };
        journal.put(&added).unwrap();
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        let page = journal
            .page(&Question {
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        let sources: Vec<_> = page
            .iter()
            .map(|e| (e.id.as_str(), e.source.clone()))
            .collect();
        assert_eq!(sources, [("j", Some(file)), ("q", None)]);
    }
}
