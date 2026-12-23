// ===== File: services/takeout/state.rs - what a takeout has done so far, in a small database of its own =====
//
// One takeout at a time. A file has a row before it has a name on the disk, so
// after a crash every file there is either known as whole or known as not.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::names;
use super::tables::Group;

pub const FILE_NAME: &str = "takeout.db";

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS job (
        one         INTEGER PRIMARY KEY CHECK (one = 1),
        id          TEXT NOT NULL,
        folder      TEXT NOT NULL,
        language    TEXT NOT NULL,
        started_by  TEXT NOT NULL,
        started_at  TEXT NOT NULL,
        ended_at    TEXT,
        phase       TEXT NOT NULL,
        problem     TEXT,
        server      TEXT NOT NULL,
        left_behind TEXT,
        checked     INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE IF NOT EXISTS step (
        ord         INTEGER PRIMARY KEY,
        work        TEXT NOT NULL,
        done        INTEGER NOT NULL DEFAULT 0,
        note        TEXT
    ) STRICT;
    CREATE TABLE IF NOT EXISTS total (
        part        TEXT PRIMARY KEY,
        expected    INTEGER NOT NULL DEFAULT 0,
        last_step   INTEGER,
        files       INTEGER NOT NULL DEFAULT 0,
        bytes       INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE IF NOT EXISTS file (
        id          INTEGER PRIMARY KEY,
        path        TEXT NOT NULL,
        folded      TEXT NOT NULL UNIQUE,
        source      TEXT NOT NULL UNIQUE,
        step        INTEGER NOT NULL,
        part        TEXT NOT NULL,
        size        INTEGER,
        sha256      TEXT,
        about       TEXT
    ) STRICT;
    CREATE INDEX IF NOT EXISTS file_step ON file(step);
    CREATE TABLE IF NOT EXISTS folder (
        folded      TEXT PRIMARY KEY
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS mark (
        source      TEXT PRIMARY KEY,
        step        INTEGER NOT NULL,
        about       TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS missed (
        source      TEXT PRIMARY KEY,
        step        INTEGER NOT NULL,
        why         TEXT NOT NULL
    ) STRICT;
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Working,
    Paused,
    /// Something is in the way; `Job::problem` says what.
    Stopped,
    Done,
}

impl Phase {
    pub fn code(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Done => "done",
        }
    }

    fn read(code: &str) -> Result<Self> {
        Ok(match code {
            "working" => Self::Working,
            "paused" => Self::Paused,
            "stopped" => Self::Stopped,
            "done" => Self::Done,
            other => bail!("takeout: unknown phase {other}"),
        })
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: String,
    pub folder: PathBuf,
    pub language: String,
    /// The account that started it, as the audit log knows it.
    pub started_by: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub phase: Phase,
    pub problem: Option<String>,
    /// The name of the server, for the description.
    pub server: String,
    /// Folders that stay, as JSON; `None` until the steps are known.
    pub left: Option<String>,
}

/// Why something that should be in the takeout is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    Gone,
    Unreadable,
    Damaged,
    NotHere,
    NotRunning,
    NotAFile,
    NotBpmn,
    NoRight,
    KeyOfSender,
    GoneThere,
    ChangedThere,
}

impl Lost {
    pub const ALL: [Self; 11] = [
        Self::Gone,
        Self::Unreadable,
        Self::Damaged,
        Self::NotHere,
        Self::NotRunning,
        Self::NotAFile,
        Self::NotBpmn,
        Self::NoRight,
        Self::KeyOfSender,
        Self::GoneThere,
        Self::ChangedThere,
    ];

    /// The code in the lists and what it means there.
    pub fn said(self) -> (&'static str, &'static str) {
        match self {
            Self::Gone => ("gone", "Deleted before the takeout reached it"),
            Self::Unreadable => ("unreadable", "The server could not read it"),
            Self::Damaged => (
                "damaged",
                "Taken, but it is not the file that was once stored",
            ),
            Self::NotHere => ("not_here", "Only another server of the cluster has it"),
            Self::NotRunning => (
                "not_running",
                "The part of the program that keeps it is turned off",
            ),
            Self::NotAFile => ("not_a_file", "A link or a device, not a file"),
            Self::NotBpmn => (
                "not_bpmn",
                "Could not be written as a BPMN file; the tables have it",
            ),
            Self::NoRight => ("no_right", "Whoever started the takeout has no right to it"),
            Self::KeyOfSender => ("key_of_sender", "Encrypted with a key only the sender has"),
            Self::GoneThere => (
                "gone_there",
                "Written, but not in the folder at the final check",
            ),
            Self::ChangedThere => (
                "changed_there",
                "The final check did not read what was written",
            ),
        }
    }
}

pub struct Step<W> {
    pub ord: i64,
    pub work: W,
}

/// A file of the takeout: whole, with its checksum.
pub struct Filed {
    pub path: String,
    pub source: String,
    pub size: u64,
    pub sha256: String,
    /// What the lists say about it, as JSON.
    pub about: String,
}

/// About how much a part has, and the last step that adds something to it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Share {
    pub bytes: u64,
    pub last_step: usize,
}

pub struct Total {
    pub part: String,
    pub expected: u64,
    pub files: u64,
    pub bytes: u64,
    /// Nothing more comes to it.
    pub whole: bool,
}

pub struct State {
    conn: Connection,
}

impl State {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    pub fn job(&self) -> Result<Option<Job>> {
        let found = self
            .conn
            .query_row("SELECT * FROM job", [], |row| {
                let job = Job {
                    id: row.get("id")?,
                    folder: PathBuf::from(row.get::<_, String>("folder")?),
                    language: row.get("language")?,
                    started_by: row.get("started_by")?,
                    started_at: row.get("started_at")?,
                    ended_at: row.get("ended_at")?,
                    phase: Phase::Working,
                    problem: row.get("problem")?,
                    server: row.get("server")?,
                    left: row.get("left_behind")?,
                };
                Ok((job, row.get::<_, String>("phase")?))
            })
            .optional()?;
        let Some((mut job, phase)) = found else {
            return Ok(None);
        };
        job.phase = Phase::read(&phase)?;
        Ok(Some(job))
    }

    /// Starts a new takeout and forgets the one before; its files stay where
    /// they are.
    pub fn begin(&mut self, job: &Job) -> Result<()> {
        let folder = job
            .folder
            .to_str()
            .context("the folder has no plain name")?;
        let tx = self.conn.transaction()?;
        for table in ["job", "step", "total", "file", "folder", "mark", "missed"] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        tx.execute(
            "INSERT INTO job (one, id, folder, language, started_by, started_at, phase, server) \
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                job.id,
                folder,
                job.language,
                job.started_by,
                job.started_at,
                job.phase.code(),
                job.server
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Writes down what the takeout consists of: its steps, its parts and the
    /// folders that stay.
    pub fn plan<W: Serialize>(
        &mut self,
        steps: &[W],
        parts: &[(&str, Share)],
        left: &impl Serialize,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        for (ord, work) in steps.iter().enumerate() {
            tx.execute(
                "INSERT INTO step (ord, work) VALUES (?1, ?2)",
                params![i64::try_from(ord)?, serde_json::to_string(work)?],
            )?;
        }
        for (part, share) in parts {
            tx.execute(
                "INSERT INTO total (part, expected, last_step) VALUES (?1, ?2, ?3)",
                params![
                    part,
                    i64::try_from(share.bytes)?,
                    i64::try_from(share.last_step)?
                ],
            )?;
        }
        tx.execute(
            "UPDATE job SET left_behind = ?1",
            [serde_json::to_string(left)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn enter(&self, phase: Phase, problem: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE job SET phase = ?1, problem = ?2, ended_at = ?3",
            params![
                phase.code(),
                problem,
                (phase == Phase::Done).then(super::now)
            ],
        )?;
        Ok(())
    }

    pub fn next_step<W: for<'de> Deserialize<'de>>(&self) -> Result<Option<Step<W>>> {
        let next = self
            .conn
            .query_row(
                "SELECT ord, work FROM step WHERE done = 0 ORDER BY ord LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        next.map(|(ord, work)| {
            Ok(Step {
                ord,
                work: serde_json::from_str(&work)?,
            })
        })
        .transpose()
    }

    /// The steps with what they noted, for the description at the end.
    pub fn steps<W: for<'de> Deserialize<'de>>(
        &self,
    ) -> Result<Vec<(Step<W>, bool, Option<String>)>> {
        let mut query = self
            .conn
            .prepare("SELECT ord, work, done, note FROM step ORDER BY ord")?;
        let mut rows = query.query([])?;
        let mut steps = Vec::new();
        while let Some(row) = rows.next()? {
            let step = Step {
                ord: row.get(0)?,
                work: serde_json::from_str(&row.get::<_, String>(1)?)?,
            };
            steps.push((step, row.get(2)?, row.get(3)?));
        }
        Ok(steps)
    }

    pub fn finish_step(&self, ord: i64, note: &impl Serialize) -> Result<()> {
        self.conn.execute(
            "UPDATE step SET done = 1, note = ?2 WHERE ord = ?1",
            params![ord, serde_json::to_string(note)?],
        )?;
        Ok(())
    }

    /// Whether the file made from `source` is whole already.
    pub fn has(&self, source: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT 1 FROM file WHERE source = ?1 AND size IS NOT NULL")?
            .exists([source])?)
    }

    /// What was written down about the last whole file made from a source that
    /// starts like this.
    pub fn last_about(&self, start: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT about FROM file WHERE source >= ?1 AND source < ?1 || char(0x10FFFF) \
                 AND size IS NOT NULL ORDER BY id DESC LIMIT 1",
            )?
            .query_row([start], |row| row.get(0))
            .optional()?)
    }

    /// Gives the file made from `source` a path nobody else has, `wanted` when
    /// it is free, also on a disk that does not tell `a` from `A`.
    pub fn claim(&mut self, step: i64, group: Group, source: &str, wanted: &str) -> Result<String> {
        let tx = self.conn.transaction()?;
        let path = {
            let mut is_file = tx.prepare_cached("SELECT 1 FROM file WHERE folded = ?1")?;
            let mut is_folder = tx.prepare_cached("SELECT 1 FROM folder WHERE folded = ?1")?;
            let mut add_folder =
                tx.prepare_cached("INSERT OR IGNORE INTO folder (folded) VALUES (?1)")?;
            let (folders, name) = wanted.rsplit_once('/').unwrap_or(("", wanted));
            let mut path = String::new();
            for part in folders.split('/').filter(|part| !part.is_empty()) {
                let mut inner = join(&path, part);
                if is_file.exists([names::folded(&inner)])? {
                    inner = join(&path, &names::marked(part, inner.as_bytes()));
                }
                add_folder.execute([names::folded(&inner)])?;
                path = inner;
            }
            let mut whole = join(&path, name);
            let mut tried = 0;
            loop {
                let folded = names::folded(&whole);
                if !is_file.exists([&folded])? && !is_folder.exists([&folded])? {
                    break;
                }
                let raw = format!("{source}\n{tried}");
                whole = join(&path, &names::marked(name, raw.as_bytes()));
                tried += 1;
            }
            tx.prepare_cached(
                "INSERT INTO file (path, folded, source, step, part) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                whole,
                names::folded(&whole),
                source,
                step,
                group.folder()
            ])?;
            whole
        };
        tx.commit()?;
        Ok(path)
    }

    /// The file made from `source` is whole and has its name.
    pub fn filed(
        &mut self,
        source: &str,
        size: u64,
        sha256: &str,
        about: &impl Serialize,
    ) -> Result<()> {
        let size = i64::try_from(size)?;
        let tx = self.conn.transaction()?;
        let part: String = tx
            .prepare_cached(
                "UPDATE file SET size = ?2, sha256 = ?3, about = ?4 WHERE source = ?1 \
                 RETURNING part",
            )?
            .query_row(
                params![source, size, sha256, serde_json::to_string(about)?],
                |row| row.get(0),
            )?;
        tx.prepare_cached(
            "INSERT INTO total (part, files, bytes) VALUES (?1, 1, ?2) \
             ON CONFLICT (part) DO UPDATE SET files = files + 1, bytes = bytes + ?2",
        )?
        .execute(params![part, size])?;
        tx.commit()?;
        Ok(())
    }

    /// Something for the lists that has no file: that an object was deleted.
    pub fn mark(&self, step: i64, source: &str, about: &impl Serialize) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO mark (source, step, about) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![source, step, serde_json::to_string(about)?])?;
        Ok(())
    }

    pub fn each_mark(&self, step: i64, mut take: impl FnMut(&str) -> Result<()>) -> Result<()> {
        let mut query = self
            .conn
            .prepare("SELECT about FROM mark WHERE step = ?1 ORDER BY rowid")?;
        let mut rows = query.query([step])?;
        while let Some(row) = rows.next()? {
            take(row.get_ref(0)?.as_str()?)?;
        }
        Ok(())
    }

    /// Something that could not be taken, listed once.
    pub fn miss(&self, step: i64, source: &str, why: Lost) -> Result<()> {
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO missed (source, step, why) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![source, step, why.said().0])?;
        Ok(())
    }

    /// Files that never got whole, or with `step` every file of that step, to
    /// be removed from the disk and then forgotten.
    pub fn unfinished(&self, step: Option<i64>) -> Result<Vec<(i64, String)>> {
        let mut query = self
            .conn
            .prepare("SELECT id, path FROM file WHERE size IS NULL OR step = ?1")?;
        let rows = query.query_map([step], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn forget(&mut self, file: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE total SET files = files - 1, bytes = bytes - found.size \
             FROM (SELECT part, size FROM file WHERE id = ?1 AND size IS NOT NULL) AS found \
             WHERE total.part = found.part",
        )?
        .execute([file])?;
        tx.prepare_cached("DELETE FROM file WHERE id = ?1")?
            .execute([file])?;
        tx.commit()?;
        Ok(())
    }

    pub fn totals(&self) -> Result<Vec<Total>> {
        // Of a part nobody could measure the last step is not known.
        let mut query = self.conn.prepare(
            "SELECT part, expected, files, bytes, NOT EXISTS (\
                 SELECT 1 FROM step WHERE done = 0 AND ord <= ifnull(last_step, ord)\
             ) FROM total ORDER BY rowid",
        )?;
        let rows = query.query_map([], |row| {
            Ok(Total {
                part: row.get(0)?,
                expected: row.get::<_, i64>(1)?.unsigned_abs(),
                files: row.get::<_, i64>(2)?.unsigned_abs(),
                bytes: row.get::<_, i64>(3)?.unsigned_abs(),
                whole: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Hands over every whole file, of one step or of all, in the order they
    /// were written, starting after `after`.
    pub fn each_file(
        &self,
        step: Option<i64>,
        after: i64,
        mut take: impl FnMut(i64, Filed) -> Result<()>,
    ) -> Result<()> {
        let mut query = self.conn.prepare(
            "SELECT id, path, source, size, sha256, about FROM file \
             WHERE id > ?1 AND (?2 IS NULL OR step = ?2) AND size IS NOT NULL ORDER BY id",
        )?;
        let mut rows = query.query(params![after, step])?;
        while let Some(row) = rows.next()? {
            take(
                row.get(0)?,
                Filed {
                    path: row.get(1)?,
                    source: row.get(2)?,
                    size: row.get::<_, i64>(3)?.unsigned_abs(),
                    sha256: row.get(4)?,
                    about: row.get(5)?,
                },
            )?;
        }
        Ok(())
    }

    /// The last file the final check found whole, and the bytes up to it.
    pub fn checked(&self) -> Result<(i64, u64)> {
        Ok(self.conn.query_row(
            "SELECT checked, (SELECT COALESCE(SUM(size), 0) FROM file WHERE id <= checked) \
             FROM job",
            [],
            |row| Ok((row.get(0)?, row.get::<_, i64>(1)?.unsigned_abs())),
        )?)
    }

    pub fn check_from(&self, file: i64) -> Result<()> {
        self.conn.execute("UPDATE job SET checked = ?1", [file])?;
        Ok(())
    }

    /// What could not be taken, and why.
    pub fn each_missed(&self, mut take: impl FnMut(&str, &str) -> Result<()>) -> Result<()> {
        let mut query = self
            .conn
            .prepare("SELECT source, why FROM missed ORDER BY source")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            take(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?)?;
        }
        Ok(())
    }
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_gets_a_path_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::open(&dir.path().join(FILE_NAME)).unwrap();
        let mut claim =
            |source: &str, wanted: &str| state.claim(1, Group::Files, source, wanted).unwrap();
        assert_eq!(claim("1", "files/a/Wynik.txt"), "files/a/Wynik.txt");
        let second = claim("2", "files/a/wynik.TXT");
        assert!(second.starts_with("files/a/wynik~"), "{second}");
        assert_ne!(names::folded(&second), names::folded("files/a/Wynik.txt"));
        // In a store of objects `a` and `a/b` are both files.
        assert_eq!(claim("3", "files/a/dane"), "files/a/dane");
        let inside = claim("4", "files/a/dane/b");
        assert!(
            inside.starts_with("files/a/dane~") && inside.ends_with("/b"),
            "{inside}"
        );
        assert_eq!(claim("5", "files/x/y"), "files/x/y");
        assert!(claim("6", "files/X").starts_with("files/X~"));
    }

    #[test]
    fn what_is_not_whole_is_known_after_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let mut state = State::open(&path).unwrap();
        state.claim(1, Group::Files, "a", "files/a").unwrap();
        state.filed("a", 7, "00", &()).unwrap();
        state.claim(1, Group::Files, "b", "files/b").unwrap();
        drop(state);

        let mut state = State::open(&path).unwrap();
        assert!(state.has("a").unwrap() && !state.has("b").unwrap());
        let left = state.unfinished(None).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].1, "files/b");
        state.forget(left[0].0).unwrap();
        assert_eq!(
            state.claim(1, Group::Files, "b", "files/b").unwrap(),
            "files/b"
        );
        let total = |state: &State| state.totals().unwrap()[0].bytes;
        assert_eq!(total(&state), 7);
        let all = state.unfinished(Some(1)).unwrap();
        assert_eq!(all.len(), 2);
        for (id, _) in all {
            state.forget(id).unwrap();
        }
        assert_eq!(total(&state), 0);
    }

    #[test]
    fn a_part_is_whole_after_the_last_step_that_adds_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::open(&dir.path().join(FILE_NAME)).unwrap();
        let share = |last_step| Share {
            bytes: 1,
            last_step,
        };
        let parts = [("people", share(0)), ("projects", share(1))];
        state
            .plan(&["main", "projects", "s3"], &parts, &())
            .unwrap();
        // Something that nobody could measure.
        state.claim(2, Group::Files, "a", "files/a").unwrap();
        state.filed("a", 7, "00", &()).unwrap();
        let whole = |state: &State| -> Vec<String> {
            let totals = state.totals().unwrap().into_iter();
            totals.filter(|t| t.whole).map(|t| t.part).collect()
        };
        assert!(whole(&state).is_empty());
        state.finish_step(0, &()).unwrap();
        assert_eq!(whole(&state), ["people"]);
        state.finish_step(1, &()).unwrap();
        assert_eq!(whole(&state), ["people", "projects"]);
        state.finish_step(2, &()).unwrap();
        assert_eq!(whole(&state), ["people", "projects", "files"]);
    }
}
