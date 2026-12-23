// =============================================================================
// File: s3/index/file.rs - the index of files in a file of its own (SQLite).
//
//       Nothing here is worth repairing: a file of another layout, or one
//       that is damaged, is taken away and the index fills itself again. The
//       file is opened when it is first used, so a store whose index cannot
//       be opened still keeps and gives files.
// =============================================================================

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};
use rusqlite::{params, params_from_iter, Connection, OpenFlags, OptionalExtension};
use tentaflow_s3::search::{bucket_number, Place};

use super::plan::{Arg, Sql};
use super::{Batch, Row, State, Step};

/// Raised with every change of [`SCHEMA`].
const LAYOUT: i64 = 1;
const MAX_READERS: usize = 4;

const SCHEMA: &str = "
CREATE TABLE s3_file_buckets (
    bucket_id TEXT PRIMARY KEY,
    token     TEXT NOT NULL,
    was       TEXT,
    mark      INTEGER NOT NULL,
    step      INTEGER NOT NULL,
    at_key    TEXT,
    at_seq    INTEGER
) WITHOUT ROWID;
CREATE TABLE s3_files (
    id          INTEGER PRIMARY KEY,
    bucket      INTEGER NOT NULL,
    seq         INTEGER NOT NULL,
    key         TEXT NOT NULL,
    name        TEXT NOT NULL,
    latest      INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    modified_ms INTEGER NOT NULL,
    kind        TEXT,
    sha256      TEXT
);
CREATE UNIQUE INDEX s3_files_version ON s3_files(bucket, seq);
CREATE INDEX s3_files_modified ON s3_files(modified_ms, bucket, seq);
CREATE INDEX s3_files_kind ON s3_files(kind, modified_ms, bucket, seq);
CREATE INDEX s3_files_size ON s3_files(size);
CREATE INDEX s3_files_sha256 ON s3_files(sha256) WHERE sha256 IS NOT NULL;
-- What the fields and the tags of a file say.
CREATE TABLE s3_file_said (
    name        TEXT NOT NULL,
    value       TEXT NOT NULL,
    modified_ms INTEGER NOT NULL,
    bucket      INTEGER NOT NULL,
    seq         INTEGER NOT NULL,
    PRIMARY KEY (name, value, modified_ms, bucket, seq)
) WITHOUT ROWID;
CREATE INDEX s3_file_said_file ON s3_file_said(bucket, seq, name);
-- Every three characters of a name; the names themselves are in s3_files.
CREATE VIRTUAL TABLE s3_file_names USING fts5(
    name, content='', contentless_delete=1, detail='none',
    tokenize='trigram case_sensitive 1'
);
";

#[derive(Default)]
struct Readers {
    /// Goes up when the file is taken away: a connection to the one before
    /// is not kept.
    file: u64,
    idle: Vec<Connection>,
}

pub struct FileStore {
    path: PathBuf,
    readers: Mutex<Readers>,
    /// After the readers: the connection closed last tidies the journal of
    /// the file up, and one that only reads cannot.
    writer: Mutex<Option<Connection>>,
    /// Somebody came across a damaged place ([`FileStore::renew`]).
    damaged: AtomicBool,
}

fn configure(c: &Connection) -> rusqlite::Result<()> {
    c.pragma_update(None, "journal_mode", "WAL")?;
    // The bucket drops its note of a change once the index has it: the index
    // must have it on the disk by then.
    c.pragma_update(None, "synchronous", "FULL")?;
    c.pragma_update(None, "busy_timeout", 5000)?;
    c.pragma_update(None, "cache_size", -32768)
}

fn ready(path: &Path) -> rusqlite::Result<Option<Connection>> {
    let c = Connection::open(path)?;
    configure(&c)?;
    let layout: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if layout == LAYOUT {
        return Ok(Some(c));
    }
    let empty: bool = c.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_master)", [], |r| {
        r.get(0)
    })?;
    if !empty {
        return Ok(None);
    }
    let tx = c.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)?;
    tx.pragma_update(None, "user_version", LAYOUT)?;
    tx.commit()?;
    Ok(Some(c))
}

fn damaged(e: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase))
}

fn open(path: &Path) -> Result<Connection> {
    match ready(path) {
        Ok(Some(c)) => return Ok(c),
        Ok(None) => {}
        Err(e) if damaged(&e) => {}
        Err(e) => return Err(e).with_context(|| format!("index {}", path.display())),
    }
    tracing::warn!(
        "s3 index: {} is of another version or damaged; it is made anew",
        path.display()
    );
    take_away(path)?;
    ready(path)?.ok_or_else(|| anyhow!("a new index file is not empty"))
}

impl FileStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            readers: Default::default(),
            writer: Default::default(),
            damaged: AtomicBool::new(false),
        }
    }

    fn writer(&self) -> Result<MappedMutexGuard<'_, Connection>> {
        let mut writer = self.writer.lock();
        if writer.is_none() {
            *writer = Some(open(&self.path)?);
        }
        Ok(MutexGuard::map(writer, |w| {
            w.as_mut().expect("opened above")
        }))
    }

    /// Notes a damaged file.
    fn told<T>(&self, out: rusqlite::Result<T>) -> Result<T> {
        if out.as_ref().is_err_and(damaged) {
            self.damaged.store(true, Ordering::Relaxed);
        }
        Ok(out?)
    }

    /// Takes a damaged file away; `true` when there was one: the index knows
    /// nothing now.
    pub fn renew(&self) -> Result<bool> {
        if !self.damaged.load(Ordering::Relaxed) {
            return Ok(false);
        }
        tracing::warn!(
            "s3 index: {} is damaged; it is made anew",
            self.path.display()
        );
        let mut writer = self.writer.lock();
        let mut readers = self.readers.lock();
        readers.file += 1;
        readers.idle.clear();
        writer.take();
        take_away(&self.path)?;
        self.damaged.store(false, Ordering::Relaxed);
        Ok(true)
    }

    /// Runs `f` where it may wait for the disk.
    pub async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || f(&this))
            .await
            .context("index task")?
    }

    fn read<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let (file, idle) = {
            let mut readers = self.readers.lock();
            (readers.file, readers.idle.pop())
        };
        let c = match idle {
            Some(c) => c,
            None => {
                // Makes the file if there is none.
                drop(self.writer()?);
                let c = Connection::open_with_flags(
                    &self.path,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?;
                c.pragma_update(None, "busy_timeout", 5000)?;
                c.pragma_update(None, "cache_size", -32768)?;
                c
            }
        };
        let out = f(&c);
        let mut readers = self.readers.lock();
        if readers.file == file && readers.idle.len() < MAX_READERS {
            readers.idle.push(c);
        }
        drop(readers);
        self.told(out)
    }

    pub fn states(&self) -> Result<HashMap<String, State>> {
        self.read(|c| {
            let mut st = c.prepare_cached(
                "SELECT bucket_id, token, was, mark, step, at_key, at_seq FROM s3_file_buckets",
            )?;
            let rows = st.query_map([], |r| {
                let state = State {
                    token: r.get(1)?,
                    was: r.get(2)?,
                    mark: r.get(3)?,
                    step: Step::of(r.get(4)?, r.get(5)?, r.get(6)?),
                };
                Ok((r.get(0)?, state))
            })?;
            rows.collect()
        })
    }

    pub fn write(&self, batch: Batch<'_>) -> Result<()> {
        let out = store(&*self.writer()?, &batch);
        self.told(out)
    }

    pub fn clear(&self, bucket_id: &str, limit: usize) -> Result<bool> {
        let out = clear(&*self.writer()?, bucket_number(bucket_id), limit);
        self.told(out)
    }

    pub fn forget(&self, bucket_id: &str) -> Result<()> {
        let out = self.writer()?.execute(
            "DELETE FROM s3_file_buckets WHERE bucket_id = ?1",
            [bucket_id],
        );
        self.told(out).map(|_| ())
    }

    pub fn count(&self, sql: &Sql) -> Result<i64> {
        self.read(|c| {
            c.prepare_cached(&sql.text)?
                .query_row(params_from_iter(args(sql)), |r| r.get(0))
        })
    }

    pub fn places(&self, sql: &Sql) -> Result<Vec<(Place, Option<String>)>> {
        self.read(|c| {
            let mut st = c.prepare_cached(&sql.text)?;
            let rows = st.query_map(params_from_iter(args(sql)), |r| {
                let place = Place {
                    modified_ms: r.get(0)?,
                    bucket: r.get(1)?,
                    seq: r.get(2)?,
                };
                Ok((place, r.get(3)?))
            })?;
            rows.collect()
        })
    }
}

fn store(c: &Connection, batch: &Batch<'_>) -> rusqlite::Result<()> {
    let tx = c.unchecked_transaction()?;
    let bucket = bucket_number(batch.bucket_id);
    for seq in &batch.gone {
        remove(&tx, bucket, *seq)?;
    }
    for row in &batch.rows {
        put(&tx, bucket, row)?;
    }
    let (step, at_key, at_seq) = batch.state.step.columns();
    tx.prepare_cached(
        "INSERT INTO s3_file_buckets (bucket_id, token, was, mark, step, at_key, at_seq) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(bucket_id) DO UPDATE SET \
         token = excluded.token, was = excluded.was, mark = excluded.mark, \
         step = excluded.step, at_key = excluded.at_key, at_seq = excluded.at_seq",
    )?
    .execute(params![
        batch.bucket_id,
        batch.state.token,
        batch.state.was,
        batch.state.mark,
        step,
        at_key,
        at_seq
    ])?;
    tx.commit()
}

fn clear(c: &Connection, bucket: i64, limit: usize) -> rusqlite::Result<bool> {
    let tx = c.unchecked_transaction()?;
    let seqs = tx
        .prepare_cached("SELECT seq FROM s3_files WHERE bucket = ?1 LIMIT ?2")?
        .query_map(params![bucket, limit as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for seq in &seqs {
        remove(&tx, bucket, *seq)?;
    }
    tx.commit()?;
    Ok(seqs.len() < limit)
}

fn args(sql: &Sql) -> impl Iterator<Item = rusqlite::types::Value> + '_ {
    sql.args.iter().map(|a| match a {
        Arg::Int(n) => (*n).into(),
        Arg::Text(t) => t.clone().into(),
    })
}

/// Removes an index file with its companions; none is no error.
pub fn take_away(path: &Path) -> Result<()> {
    for end in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(end);
        match std::fs::remove_file(&name) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("remove {}", name.to_string_lossy()))
            }
            _ => {}
        }
    }
    Ok(())
}

fn remove(c: &Connection, bucket: i64, seq: i64) -> rusqlite::Result<()> {
    let id: Option<i64> = c
        .prepare_cached("DELETE FROM s3_files WHERE bucket = ?1 AND seq = ?2 RETURNING id")?
        .query_row([bucket, seq], |r| r.get(0))
        .optional()?;
    let Some(id) = id else {
        return Ok(());
    };
    c.prepare_cached("DELETE FROM s3_file_names WHERE rowid = ?1")?
        .execute([id])?;
    c.prepare_cached("DELETE FROM s3_file_said WHERE bucket = ?1 AND seq = ?2")?
        .execute([bucket, seq])?;
    Ok(())
}

fn put(c: &Connection, bucket: i64, row: &Row) -> rusqlite::Result<()> {
    // The name and the date of a version never change.
    let known = c
        .prepare_cached(
            "UPDATE s3_files SET latest = ?3, size = ?4, kind = ?5, sha256 = ?6 \
             WHERE bucket = ?1 AND seq = ?2",
        )?
        .execute(params![
            bucket, row.seq, row.latest, row.size, row.kind, row.sha256
        ])?;
    if known == 0 {
        c.prepare_cached(
            "INSERT INTO s3_files (bucket, seq, key, name, latest, size, modified_ms, kind, sha256) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            bucket,
            row.seq,
            row.key,
            row.name,
            row.latest,
            row.size,
            row.modified_ms,
            row.kind,
            row.sha256
        ])?;
        let id = c.last_insert_rowid();
        c.prepare_cached("INSERT INTO s3_file_names (rowid, name) VALUES (?1, ?2)")?
            .execute(params![id, row.name])?;
    } else {
        c.prepare_cached("DELETE FROM s3_file_said WHERE bucket = ?1 AND seq = ?2")?
            .execute([bucket, row.seq])?;
    }
    for (name, value) in &row.said {
        c.prepare_cached(
            "INSERT OR IGNORE INTO s3_file_said (name, value, modified_ms, bucket, seq) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![name, value, row.modified_ms, bucket, row.seq])?;
    }
    Ok(())
}
