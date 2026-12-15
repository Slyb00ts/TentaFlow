// =============================================================================
// File: s3/access_log.rs - the S3 data access log of one instance on this node
//       (plan LH-01 §7.8, owner decision P6).
//
//       Every request the S3 listener serves becomes one record. Records are
//       written in batches (every second or every 5000 records) into the
//       node-local `access_log.db` of the instance, and each batch carries
//       SHA-256(previous batch hash || canonical bytes of its records), so a
//       changed, removed or reordered record and a removed batch break the
//       chain. Retention deletes the oldest batches and keeps the hash of the
//       last deleted one as the anchor the remaining chain starts from.
//
//       The log never drops a record: `admit` refuses new requests (the
//       listener answers 503 SlowDown) while too many records wait for the
//       writer, instead of serving requests nobody could account for later.
// =============================================================================

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use tentaflow_s3::AccessRecord;

/// A batch closes after this long or this many records, whichever is first.
const BATCH_WINDOW: Duration = Duration::from_secs(1);
const BATCH_MAX: usize = 5_000;
/// Records waiting for the writer before new requests are refused.
const MAX_PENDING: usize = 100_000;
/// How often the writer applies the retention.
const RETENTION_EVERY: Duration = Duration::from_secs(3600);

pub const DEFAULT_RETENTION_DAYS: u32 = 30;

const SCHEMA: &str = "
-- AUTOINCREMENT: ids never restart, also after retention deleted every
-- batch, so the next batch still links to the anchor (anchor id + 1).
CREATE TABLE IF NOT EXISTS batches (
    batch_id   INTEGER PRIMARY KEY AUTOINCREMENT,
    created_ms INTEGER NOT NULL,
    first_ms   INTEGER NOT NULL,
    last_ms    INTEGER NOT NULL,
    records    INTEGER NOT NULL,
    prev_hash  BLOB NOT NULL,
    hash       BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS records (
    batch_id     INTEGER NOT NULL REFERENCES batches(batch_id) ON DELETE CASCADE,
    seq          INTEGER NOT NULL,
    time_ms      INTEGER NOT NULL,
    node_id      TEXT NOT NULL,
    request_id   TEXT NOT NULL,
    access_key   TEXT,
    principal    TEXT,
    operation    TEXT,
    bucket       TEXT,
    object_key   TEXT,
    status       INTEGER NOT NULL,
    error_code   TEXT,
    bytes_in     INTEGER NOT NULL,
    bytes_out    INTEGER NOT NULL,
    duration_us  INTEGER NOT NULL,
    remote_ip    TEXT,
    user_agent   TEXT,
    PRIMARY KEY (batch_id, seq)
);
CREATE INDEX IF NOT EXISTS records_time ON records(time_ms);
CREATE INDEX IF NOT EXISTS records_bucket ON records(bucket, time_ms);
-- One row: the hash of the newest batch retention deleted (zero bytes before
-- the first deletion), where the remaining chain starts.
CREATE TABLE IF NOT EXISTS anchor (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    batch_id INTEGER NOT NULL,
    hash     BLOB NOT NULL
);
";

/// One stored record, as the chain hashes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRecord {
    pub time_ms: i64,
    pub node_id: String,
    pub request_id: String,
    pub access_key: Option<String>,
    pub principal: Option<String>,
    pub operation: Option<String>,
    pub bucket: Option<String>,
    pub object_key: Option<String>,
    pub status: u16,
    pub error_code: Option<String>,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub duration_us: u64,
    pub remote_ip: Option<String>,
    pub user_agent: Option<String>,
}

impl StoredRecord {
    fn from_access(node_id: &str, r: AccessRecord) -> Self {
        Self {
            time_ms: r.time_ms,
            node_id: node_id.to_string(),
            request_id: r.request_id,
            access_key: r.access_key,
            principal: r.owner_id,
            operation: r.operation,
            bucket: r.bucket,
            object_key: r.key,
            status: r.status,
            error_code: r.error_code,
            bytes_in: r.bytes_in,
            bytes_out: r.bytes_out,
            duration_us: r.duration_us,
            remote_ip: r.remote_ip.map(|ip| ip.to_string()),
            user_agent: r.user_agent,
        }
    }

    /// Length-prefixed fields in a fixed order: no separator ambiguity, and
    /// `None` differs from an empty string.
    fn canonical(&self, out: &mut Vec<u8>) {
        fn s(out: &mut Vec<u8>, v: Option<&str>) {
            match v {
                None => out.push(0),
                Some(v) => {
                    out.push(1);
                    out.extend_from_slice(&(v.len() as u32).to_be_bytes());
                    out.extend_from_slice(v.as_bytes());
                }
            }
        }
        out.extend_from_slice(&self.time_ms.to_be_bytes());
        s(out, Some(&self.node_id));
        s(out, Some(&self.request_id));
        s(out, self.access_key.as_deref());
        s(out, self.principal.as_deref());
        s(out, self.operation.as_deref());
        s(out, self.bucket.as_deref());
        s(out, self.object_key.as_deref());
        out.extend_from_slice(&self.status.to_be_bytes());
        s(out, self.error_code.as_deref());
        out.extend_from_slice(&self.bytes_in.to_be_bytes());
        out.extend_from_slice(&self.bytes_out.to_be_bytes());
        out.extend_from_slice(&self.duration_us.to_be_bytes());
        s(out, self.remote_ip.as_deref());
        s(out, self.user_agent.as_deref());
    }
}

fn batch_hash(prev: &[u8], records: &[StoredRecord]) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(prev);
    let mut buf = Vec::with_capacity(256);
    for r in records {
        buf.clear();
        r.canonical(&mut buf);
        h.update((buf.len() as u32).to_be_bytes());
        h.update(&buf);
    }
    h.finalize().to_vec()
}

enum Msg {
    Record(Box<AccessRecord>),
    Flush(mpsc::Sender<()>),
}

/// Counters the metrics read; updated by the listener and the writer.
#[derive(Default)]
pub struct LogCounters {
    pub pending: AtomicUsize,
    pub refused: AtomicU64,
    pub written: AtomicU64,
    pub write_errors: AtomicU64,
}

/// The access log writer of one instance on this node.
pub struct AccessLog {
    tx: parking_lot::Mutex<Option<mpsc::Sender<Msg>>>,
    thread: parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>,
    pub counters: Arc<LogCounters>,
    path: PathBuf,
}

impl AccessLog {
    /// Opens (creating) `path` and starts the writer thread.
    pub fn open(path: &Path, node_id: String, retention_days: u32) -> Result<Arc<Self>> {
        let conn = open_db(path)?;
        let (tx, rx) = mpsc::channel();
        let counters = Arc::new(LogCounters::default());
        let c = counters.clone();
        let thread = std::thread::Builder::new()
            .name("s3-access-log".into())
            .spawn(move || writer(conn, rx, c, node_id, retention_days))
            .context("access log writer thread")?;
        Ok(Arc::new(Self {
            tx: parking_lot::Mutex::new(Some(tx)),
            thread: parking_lot::Mutex::new(Some(thread)),
            counters,
            path: path.to_path_buf(),
        }))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Room for one more record (plan §7.8: refuse rather than lose).
    pub fn admit(&self) -> bool {
        let ok = self.counters.pending.load(Ordering::Relaxed) < MAX_PENDING;
        if !ok {
            self.counters.refused.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    pub fn record(&self, rec: AccessRecord) {
        let g = self.tx.lock();
        if let Some(tx) = g.as_ref() {
            self.counters.pending.fetch_add(1, Ordering::Relaxed);
            if tx.send(Msg::Record(Box::new(rec))).is_err() {
                self.counters.pending.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    /// Waits until every record sent so far is written.
    pub fn flush(&self) {
        let (ack, done) = mpsc::channel();
        let sent = self
            .tx
            .lock()
            .as_ref()
            .is_some_and(|tx| tx.send(Msg::Flush(ack)).is_ok());
        if sent {
            let _ = done.recv_timeout(Duration::from_secs(30));
        }
    }

    /// Writes what is queued and stops the writer. Idempotent.
    pub fn close(&self) {
        drop(self.tx.lock().take());
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
    }
}

impl Drop for AccessLog {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
    )?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

fn writer(
    mut conn: Connection,
    rx: mpsc::Receiver<Msg>,
    counters: Arc<LogCounters>,
    node_id: String,
    retention_days: u32,
) {
    let mut batch: Vec<StoredRecord> = Vec::with_capacity(BATCH_MAX);
    let mut opened: Option<Instant> = None;
    let mut acks: Vec<mpsc::Sender<()>> = Vec::new();
    let mut last_retention = Instant::now() - RETENTION_EVERY;
    loop {
        let wait = opened
            .map(|t| BATCH_WINDOW.saturating_sub(t.elapsed()))
            .unwrap_or(Duration::from_secs(60));
        let (closed, disconnected) = match rx.recv_timeout(wait) {
            Ok(Msg::Record(r)) => {
                batch.push(StoredRecord::from_access(&node_id, *r));
                opened.get_or_insert_with(Instant::now);
                (batch.len() >= BATCH_MAX, false)
            }
            Ok(Msg::Flush(ack)) => {
                acks.push(ack);
                (true, false)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => (true, false),
            Err(mpsc::RecvTimeoutError::Disconnected) => (true, true),
        };
        if closed {
            if !batch.is_empty() {
                let n = batch.len();
                match append_batch(&mut conn, &batch) {
                    Ok(()) => {
                        counters.written.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Err(e) => {
                        // Kept for the next attempt: losing records is worse
                        // than refusing requests while the disk recovers.
                        counters.write_errors.fetch_add(1, Ordering::Relaxed);
                        tracing::error!("s3 access log: batch of {n} not written: {e:#}");
                        std::thread::sleep(Duration::from_millis(500));
                        if !disconnected {
                            continue;
                        }
                    }
                }
                counters.pending.fetch_sub(n, Ordering::Relaxed);
                batch.clear();
            }
            opened = None;
            for a in acks.drain(..) {
                let _ = a.send(());
            }
            if last_retention.elapsed() >= RETENTION_EVERY {
                last_retention = Instant::now();
                let cutoff = now_ms() - i64::from(retention_days) * 86_400_000;
                if let Err(e) = apply_retention(&mut conn, cutoff) {
                    tracing::warn!("s3 access log: retention failed: {e:#}");
                }
            }
        }
        if disconnected {
            return;
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn head_hash(tx: &rusqlite::Transaction<'_>) -> Result<Vec<u8>> {
    let last: Option<Vec<u8>> = tx
        .query_row(
            "SELECT hash FROM batches ORDER BY batch_id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(h) = last {
        return Ok(h);
    }
    let anchor: Option<Vec<u8>> = tx
        .query_row("SELECT hash FROM anchor WHERE id = 1", [], |r| r.get(0))
        .optional()?;
    Ok(anchor.unwrap_or_else(|| vec![0u8; 32]))
}

fn append_batch(conn: &mut Connection, records: &[StoredRecord]) -> Result<()> {
    let tx = conn.transaction()?;
    let prev = head_hash(&tx)?;
    let hash = batch_hash(&prev, records);
    let first = records.iter().map(|r| r.time_ms).min().unwrap_or(0);
    let last = records.iter().map(|r| r.time_ms).max().unwrap_or(0);
    tx.execute(
        "INSERT INTO batches (created_ms, first_ms, last_ms, records, prev_hash, hash) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![now_ms(), first, last, records.len() as i64, prev, hash],
    )?;
    let batch_id = tx.last_insert_rowid();
    {
        let mut st = tx.prepare_cached(
            "INSERT INTO records (batch_id, seq, time_ms, node_id, request_id, access_key, \
             principal, operation, bucket, object_key, status, error_code, bytes_in, bytes_out, \
             duration_us, remote_ip, user_agent) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        )?;
        for (seq, r) in records.iter().enumerate() {
            st.execute(params![
                batch_id,
                seq as i64,
                r.time_ms,
                r.node_id,
                r.request_id,
                r.access_key,
                r.principal,
                r.operation,
                r.bucket,
                r.object_key,
                r.status,
                r.error_code,
                r.bytes_in as i64,
                r.bytes_out as i64,
                r.duration_us as i64,
                r.remote_ip,
                r.user_agent,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Deletes batches created before `cutoff_ms`; the newest deleted batch's
/// hash becomes the anchor.
pub fn apply_retention(conn: &mut Connection, cutoff_ms: i64) -> Result<u64> {
    let tx = conn.transaction()?;
    let newest_old: Option<(i64, Vec<u8>)> = tx
        .query_row(
            "SELECT batch_id, hash FROM batches WHERE created_ms < ?1 \
             ORDER BY batch_id DESC LIMIT 1",
            [cutoff_ms],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, hash)) = newest_old else {
        return Ok(0);
    };
    tx.execute(
        "INSERT INTO anchor (id, batch_id, hash) VALUES (1, ?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET batch_id = excluded.batch_id, hash = excluded.hash",
        params![id, hash],
    )?;
    let n = tx.execute("DELETE FROM batches WHERE batch_id <= ?1", [id])?;
    tx.commit()?;
    Ok(n as u64)
}

/// Where the chain broke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainBreak {
    /// The batch does not follow the previous one (a batch is missing).
    Link { batch_id: i64 },
    /// The batch's records do not give its hash (changed, added or removed).
    Content { batch_id: i64 },
}

/// Recomputes the whole chain; `Ok(None)` = intact, with the batch count.
pub fn verify(conn: &Connection) -> Result<(u64, Option<ChainBreak>)> {
    let anchor: Option<(i64, Vec<u8>)> = conn
        .query_row("SELECT batch_id, hash FROM anchor WHERE id = 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let (mut prev_id, mut prev) = anchor.unwrap_or((0, vec![0u8; 32]));
    let mut batches =
        conn.prepare("SELECT batch_id, records, prev_hash, hash FROM batches ORDER BY batch_id")?;
    let mut rows = conn.prepare(
        "SELECT time_ms, node_id, request_id, access_key, principal, operation, bucket, \
         object_key, status, error_code, bytes_in, bytes_out, duration_us, remote_ip, user_agent \
         FROM records WHERE batch_id = ?1 ORDER BY seq",
    )?;
    let list: Vec<(i64, i64, Vec<u8>, Vec<u8>)> = batches
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut checked = 0u64;
    for (id, count, prev_hash, hash) in list {
        // Batch ids are assigned in order; a gap is a deleted batch even if
        // someone recomputed the following link.
        if prev_hash != prev || (prev_id != 0 && id != prev_id + 1) {
            return Ok((checked, Some(ChainBreak::Link { batch_id: id })));
        }
        let records: Vec<StoredRecord> = rows
            .query_map([id], |r| {
                Ok(StoredRecord {
                    time_ms: r.get(0)?,
                    node_id: r.get(1)?,
                    request_id: r.get(2)?,
                    access_key: r.get(3)?,
                    principal: r.get(4)?,
                    operation: r.get(5)?,
                    bucket: r.get(6)?,
                    object_key: r.get(7)?,
                    status: r.get(8)?,
                    error_code: r.get(9)?,
                    bytes_in: r.get::<_, i64>(10)? as u64,
                    bytes_out: r.get::<_, i64>(11)? as u64,
                    duration_us: r.get::<_, i64>(12)? as u64,
                    remote_ip: r.get(13)?,
                    user_agent: r.get(14)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        if records.len() as i64 != count || batch_hash(&prev_hash, &records) != hash {
            return Ok((checked, Some(ChainBreak::Content { batch_id: id })));
        }
        prev = hash;
        prev_id = id;
        checked += 1;
    }
    Ok((checked, None))
}

/// Read-only check of an instance's log file (for the handler).
pub fn verify_file(path: &Path) -> Result<(u64, Option<ChainBreak>)> {
    if !path.exists() {
        return Err(anyhow!("no access log on this node"));
    }
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    verify(&conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(i: u64) -> AccessRecord {
        AccessRecord {
            time_ms: 1_700_000_000_000 + i as i64,
            request_id: format!("R{i}"),
            access_key: Some("TFKEY".into()),
            owner_id: Some("user:u1".into()),
            operation: Some("GetObject".into()),
            bucket: Some("b".into()),
            key: Some(format!("k{i}")),
            status: 200,
            error_code: None,
            bytes_in: 0,
            bytes_out: i,
            duration_us: 10,
            remote_ip: None,
            user_agent: None,
        }
    }

    /// Plan §11.1: the batch chain detects a changed record and a removed batch.
    #[test]
    fn chain_detects_changed_record_and_removed_batch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("access_log.db");
        let mut conn = open_db(&path).unwrap();
        for b in 0..4u64 {
            let records: Vec<_> = (0..3)
                .map(|i| StoredRecord::from_access("n1", rec(b * 10 + i)))
                .collect();
            append_batch(&mut conn, &records).unwrap();
        }
        assert_eq!(verify(&conn).unwrap(), (4, None));

        // Retention moves the anchor; the rest of the chain stays valid.
        conn.execute("UPDATE batches SET created_ms = 0 WHERE batch_id = 1", [])
            .unwrap();
        assert_eq!(apply_retention(&mut conn, 1).unwrap(), 1);
        assert_eq!(verify(&conn).unwrap(), (3, None));

        conn.execute(
            "UPDATE records SET bytes_out = 999 WHERE batch_id = 3 AND seq = 1",
            [],
        )
        .unwrap();
        assert_eq!(
            verify(&conn).unwrap().1,
            Some(ChainBreak::Content { batch_id: 3 })
        );
        conn.execute(
            "UPDATE records SET bytes_out = 21 WHERE batch_id = 3 AND seq = 1",
            [],
        )
        .unwrap();
        assert_eq!(verify(&conn).unwrap(), (3, None));

        conn.execute("DELETE FROM batches WHERE batch_id = 3", [])
            .unwrap();
        assert_eq!(
            verify(&conn).unwrap().1,
            Some(ChainBreak::Link { batch_id: 4 })
        );
    }
}
