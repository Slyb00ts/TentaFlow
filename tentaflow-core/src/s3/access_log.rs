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
//
//       Each complete UTC day is also exported (`export_day`, NDJSON with the
//       batch hashes) to a WORM bucket by `s3/archive.rs`; retention never
//       deletes a batch that is not archived yet (`archive_state`).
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
-- S3-4: batches exported to the WORM archive bucket, one row per file (a
-- day normally has one; batches stamped into an archived day after a clock
-- step get a file of their own).
CREATE TABLE IF NOT EXISTS archive_state (
    first_batch INTEGER PRIMARY KEY,
    day         TEXT NOT NULL,
    last_batch  INTEGER NOT NULL,
    records     INTEGER NOT NULL,
    object_key  TEXT NOT NULL,
    version_id  TEXT,
    archived_ms INTEGER NOT NULL
);
";

/// One stored record, as the chain hashes it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    /// STS session requests: the parent key the session acts for (audit
    /// D10). The three session fields are absent from records without a
    /// session, so older chains and archives keep their hashes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_parent: Option<String>,
    /// `RoleSessionName` of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    /// AssumeRole: the session key it issued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_issued: Option<String>,
    /// Node the client sent the request to, when it was not this one
    /// (S3-8); it vouches for `remote_ip`. Absent like the session fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_by: Option<String>,
    /// Number of the work the client made the request for, a query for
    /// example. Absent like the session fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<String>,
}

impl StoredRecord {
    pub(super) fn from_access(node_id: &str, r: AccessRecord) -> Self {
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
            session_parent: r.session_parent,
            session_name: r.session_name,
            session_issued: r.session_issued,
            forwarded_by: r.forwarded_by,
            trace: r.trace,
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
        // Added with S3-6 (audit D10): only when the request had a session,
        // so records written before hash as they did.
        if self.session_parent.is_some()
            || self.session_name.is_some()
            || self.session_issued.is_some()
        {
            out.push(2);
            s(out, self.session_parent.as_deref());
            s(out, self.session_name.as_deref());
            s(out, self.session_issued.as_deref());
        }
        if self.forwarded_by.is_some() {
            out.push(3);
            s(out, self.forwarded_by.as_deref());
        }
        if self.trace.is_some() {
            out.push(4);
            s(out, self.trace.as_deref());
        }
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
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; \
         PRAGMA busy_timeout = 5000;",
    )?;
    conn.execute_batch(SCHEMA)?;
    // Columns added after S3-5, for logs created before.
    for col in ADDED_COLUMNS {
        let present: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('records') WHERE name = ?1",
                [col],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)?;
        if !present {
            conn.execute_batch(&format!("ALTER TABLE records ADD COLUMN {col} TEXT"))?;
        }
    }
    Ok(conn)
}

/// Of S3-6 (audit D10) and later.
const ADDED_COLUMNS: [&str; 5] = [
    "session_parent",
    "session_name",
    "session_issued",
    "forwarded_by",
    "trace",
];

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
                if let Err(e) = apply_retention(&mut conn, cutoff, true) {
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

pub(super) fn append_batch(conn: &mut Connection, records: &[StoredRecord]) -> Result<()> {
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
             duration_us, remote_ip, user_agent, session_parent, session_name, session_issued, \
             forwarded_by, trace) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
             ?18, ?19, ?20, ?21, ?22)",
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
                r.session_parent,
                r.session_name,
                r.session_issued,
                r.forwarded_by,
                r.trace,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Deletes batches created before `cutoff_ms`; the newest deleted batch's
/// hash becomes the anchor. `keep_unarchived`: batches not yet in the WORM
/// archive stay, however old (an archive that cannot be written keeps the
/// log growing rather than losing it).
pub fn apply_retention(
    conn: &mut Connection,
    cutoff_ms: i64,
    keep_unarchived: bool,
) -> Result<u64> {
    let tx = conn.transaction()?;
    let newest_old: Option<(i64, Vec<u8>)> = tx
        .query_row(
            "SELECT batch_id, hash FROM batches WHERE created_ms < ?1 \
             AND (?2 = 0 OR batch_id <= (SELECT COALESCE(MAX(last_batch), 0) FROM archive_state)) \
             ORDER BY batch_id DESC LIMIT 1",
            params![cutoff_ms, keep_unarchived as i64],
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
         object_key, status, error_code, bytes_in, bytes_out, duration_us, remote_ip, user_agent, \
         session_parent, session_name, session_issued, forwarded_by, trace \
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
            .query_map([id], record_from_row)?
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

const DAY_MS: i64 = 86_400_000;

/// `YYYY-MM-DD` (UTC) of a time in milliseconds.
pub fn utc_day(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms.div_euclid(DAY_MS) * DAY_MS)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".into())
}

/// One day of the log as exported to the WORM archive.
#[derive(Debug, Clone)]
pub struct DayExport {
    pub day: String,
    pub first_batch: i64,
    pub last_batch: i64,
    pub records: u64,
    /// NDJSON: a header line, then per batch a `batch` line (with its
    /// `prev_hash` and `hash`, hex) followed by its `record` lines. The
    /// chain can be checked from the file alone (`verify_export`).
    pub ndjson: Vec<u8>,
}

/// The last batch already archived (0 = none).
pub fn archived_upto(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(last_batch), 0) FROM archive_state",
        [],
        |r| r.get(0),
    )?)
}

/// The next unarchived day that ended before `before_ms`: the batches after
/// the archived ones, in order, as long as they belong to the day of the
/// first one (a batch from a clock that went back stays with it). `None`
/// when there is nothing complete to archive.
pub fn export_day(
    conn: &Connection,
    node_id: &str,
    instance_id: &str,
    before_ms: i64,
) -> Result<Option<DayExport>> {
    let after = archived_upto(conn)?;
    let mut st = conn.prepare(
        "SELECT batch_id, created_ms, first_ms, last_ms, records, prev_hash, hash FROM batches \
         WHERE batch_id > ?1 ORDER BY batch_id",
    )?;
    type Batch = (i64, i64, i64, i64, i64, Vec<u8>, Vec<u8>);
    let mut rows = st.query([after])?;
    let mut batches: Vec<Batch> = Vec::new();
    let mut day_end = None;
    while let Some(r) = rows.next()? {
        let b: Batch = (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        );
        let end = *day_end.get_or_insert((b.1.div_euclid(DAY_MS) + 1) * DAY_MS);
        if end > before_ms || b.1 >= end {
            break;
        }
        batches.push(b);
    }
    let Some(first) = batches.first() else {
        return Ok(None);
    };
    let day = utc_day(first.1);
    let mut out = Vec::new();
    let header = serde_json::json!({
        "type": "header",
        "format": 1,
        "instance": instance_id,
        "node": node_id,
        "day": day,
        "first_batch": first.0,
        "last_batch": batches.last().map(|b| b.0),
    });
    out.extend_from_slice(header.to_string().as_bytes());
    out.push(b'\n');
    let mut rec_st = conn.prepare(
        "SELECT time_ms, node_id, request_id, access_key, principal, operation, bucket, \
         object_key, status, error_code, bytes_in, bytes_out, duration_us, remote_ip, user_agent, \
         session_parent, session_name, session_issued, forwarded_by, trace \
         FROM records WHERE batch_id = ?1 ORDER BY seq",
    )?;
    let mut total = 0u64;
    for (id, created, first_ms, last_ms, count, prev, hash) in &batches {
        let line = serde_json::json!({
            "type": "batch",
            "batch_id": id,
            "created_ms": created,
            "first_ms": first_ms,
            "last_ms": last_ms,
            "records": count,
            "prev_hash": hex::encode(prev),
            "hash": hex::encode(hash),
        });
        out.extend_from_slice(line.to_string().as_bytes());
        out.push(b'\n');
        let recs = rec_st
            .query_map([id], record_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for r in recs {
            let mut v = serde_json::to_value(&r)?;
            v["type"] = "record".into();
            v["batch_id"] = (*id).into();
            out.extend_from_slice(v.to_string().as_bytes());
            out.push(b'\n');
            total += 1;
        }
    }
    Ok(Some(DayExport {
        day,
        first_batch: first.0,
        last_batch: batches.last().map(|b| b.0).unwrap_or(first.0),
        records: total,
        ndjson: out,
    }))
}

/// Records that the exported batches are in the archive; retention may then
/// delete them.
pub fn mark_archived(
    conn: &Connection,
    e: &DayExport,
    object_key: &str,
    version_id: Option<&str>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO archive_state (day, first_batch, last_batch, records, object_key, version_id, archived_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(first_batch) DO NOTHING",
        params![
            e.day,
            e.first_batch,
            e.last_batch,
            e.records as i64,
            object_key,
            version_id,
            now_ms()
        ],
    )?;
    Ok(())
}

/// Recomputes the chain of an exported day from the file alone; returns the
/// batch count and the hash of the last batch (the next day's first
/// `prev_hash`).
pub fn verify_export(ndjson: &[u8]) -> Result<(u64, Vec<u8>)> {
    struct Open {
        id: i64,
        count: u64,
        prev: Vec<u8>,
        hash: Vec<u8>,
        records: Vec<StoredRecord>,
    }
    fn close(b: Open) -> Result<Vec<u8>> {
        if b.records.len() as u64 != b.count || batch_hash(&b.prev, &b.records) != b.hash {
            return Err(anyhow!("archived batch {} does not match its hash", b.id));
        }
        Ok(b.hash)
    }
    let mut open: Option<Open> = None;
    let mut last: Option<Vec<u8>> = None;
    let mut n = 0u64;
    for line in ndjson.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
        let v: serde_json::Value = serde_json::from_slice(line)?;
        match v["type"].as_str() {
            Some("header") => {}
            Some("batch") => {
                if let Some(b) = open.take() {
                    last = Some(close(b)?);
                    n += 1;
                }
                let hexf = |k: &str| -> Result<Vec<u8>> {
                    Ok(hex::decode(
                        v[k].as_str().ok_or_else(|| anyhow!("{k} missing"))?,
                    )?)
                };
                let prev = hexf("prev_hash")?;
                if last.as_ref().is_some_and(|l| *l != prev) {
                    return Err(anyhow!("archived batch {} does not link", v["batch_id"]));
                }
                open = Some(Open {
                    id: v["batch_id"].as_i64().unwrap_or_default(),
                    count: v["records"].as_u64().unwrap_or_default(),
                    prev,
                    hash: hexf("hash")?,
                    records: Vec::new(),
                });
            }
            Some("record") => {
                let b = open
                    .as_mut()
                    .ok_or_else(|| anyhow!("record before its batch"))?;
                b.records.push(serde_json::from_value(v)?);
            }
            _ => return Err(anyhow!("unknown archive line")),
        }
    }
    if let Some(b) = open.take() {
        last = Some(close(b)?);
        n += 1;
    }
    Ok((n, last.unwrap_or_default()))
}

fn record_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRecord> {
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
        session_parent: r.get(15)?,
        session_name: r.get(16)?,
        session_issued: r.get(17)?,
        forwarded_by: r.get(18)?,
        trace: r.get(19)?,
    })
}

/// Where a page of the log starts: after this record, going back in time.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Before {
    pub time_ms: i64,
    pub request_id: String,
}

/// What [`page_of_file`] is asked for.
#[derive(Debug, Clone, Default)]
pub struct PageQuery {
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    /// Owners and access keys, one of which made the request.
    pub made_by: Option<Vec<String>>,
    /// Part of the bucket's name.
    pub bucket: Option<String>,
    pub refused: bool,
    pub before: Option<Before>,
    pub limit: usize,
}

/// The records of an instance's log file, newest first.
pub fn page_of_file(path: &Path, q: &PageQuery) -> Result<Vec<StoredRecord>> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let made_by = q.made_by.as_ref().map(serde_json::to_string).transpose()?;
    let mut st = conn.prepare(
        "SELECT time_ms, node_id, request_id, access_key, principal, operation, bucket, \
         object_key, status, error_code, bytes_in, bytes_out, duration_us, remote_ip, user_agent, \
         session_parent, session_name, session_issued, forwarded_by, trace \
         FROM records \
         WHERE time_ms >= ?1 AND time_ms <= ?2 \
         AND (time_ms < ?3 OR (time_ms = ?3 AND request_id < ?4)) \
         AND (?5 IS NULL OR principal IN (SELECT value FROM json_each(?5)) \
              OR access_key IN (SELECT value FROM json_each(?5))) \
         AND (?6 IS NULL OR instr(bucket, ?6)) \
         AND (?7 = 0 OR status >= 400) \
         ORDER BY time_ms DESC, request_id DESC LIMIT ?8",
    )?;
    let start = q.before.clone().unwrap_or(Before {
        time_ms: i64::MAX,
        request_id: String::new(),
    });
    let rows = st
        .query_map(
            params![
                q.from_ms.unwrap_or(i64::MIN),
                q.to_ms.unwrap_or(i64::MAX),
                start.time_ms,
                start.request_id,
                made_by,
                q.bucket,
                q.refused,
                q.limit as i64,
            ],
            record_from_row,
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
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
            session_parent: None,
            session_name: None,
            session_issued: None,
            forwarded_by: None,
            trace: None,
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
        assert_eq!(apply_retention(&mut conn, 1, false).unwrap(), 1);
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

    /// The WORM export of a day carries its batch chain (a changed record
    /// fails the check from the file alone), and retention keeps every batch
    /// until its day is archived.
    #[test]
    fn day_export_verifies_and_retention_waits_for_the_archive() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = open_db(&dir.path().join("access_log.db")).unwrap();
        for b in 0..3u64 {
            let records: Vec<_> = (0..2)
                .map(|i| StoredRecord::from_access("n1", rec(b * 10 + i)))
                .collect();
            append_batch(&mut conn, &records).unwrap();
        }
        // Batches 1-2 on day 0 (1970-01-01), batch 3 on day 1.
        conn.execute_batch(
            "UPDATE batches SET created_ms = 1000 WHERE batch_id IN (1, 2);
             UPDATE batches SET created_ms = 86400000 + 5 WHERE batch_id = 3;",
        )
        .unwrap();
        assert_eq!(apply_retention(&mut conn, i64::MAX, true).unwrap(), 0);

        // Day 1 is not over yet: only day 0 is exported.
        let e = export_day(&conn, "n1", "s3-x", 2 * 86_400_000 - 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            (e.day.as_str(), e.first_batch, e.last_batch, e.records),
            ("1970-01-01", 1, 2, 4)
        );
        let (n, last) = verify_export(&e.ndjson).unwrap();
        let head: Vec<u8> = conn
            .query_row("SELECT hash FROM batches WHERE batch_id = 2", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!((n, last), (2, head));
        let tampered = String::from_utf8(e.ndjson.clone()).unwrap().replacen(
            "\"bytes_out\":1",
            "\"bytes_out\":7",
            1,
        );
        assert!(verify_export(tampered.as_bytes()).is_err());

        mark_archived(
            &conn,
            &e,
            "access-log/n1/1970-01-01/batches-1-2.ndjson.zst",
            None,
        )
        .unwrap();
        assert_eq!(apply_retention(&mut conn, i64::MAX, true).unwrap(), 2);
        assert!(export_day(&conn, "n1", "s3-x", 2 * 86_400_000 - 1)
            .unwrap()
            .is_none());
        assert_eq!(verify(&conn).unwrap(), (1, None));
    }

    /// Audit D10: a session request records its parent key and session
    /// name, an AssumeRole the key it issued. A log written before keeps its
    /// chain (the columns are added, records without a session hash as
    /// before), and a changed session field breaks the chain and the export.
    #[test]
    fn session_requests_are_logged_and_older_logs_still_verify() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("access_log.db");
        // A log of S3-5: no session columns.
        {
            let mut old = Connection::open(&path).unwrap();
            old.execute_batch(SCHEMA).unwrap();
            let r = StoredRecord::from_access("n1", rec(1));
            let hash = batch_hash(&[0u8; 32], std::slice::from_ref(&r));
            let tx = old.transaction().unwrap();
            tx.execute(
                "INSERT INTO batches (created_ms, first_ms, last_ms, records, prev_hash, hash) \
                 VALUES (1000, ?1, ?1, 1, ?2, ?3)",
                params![r.time_ms, vec![0u8; 32], hash],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO records (batch_id, seq, time_ms, node_id, request_id, access_key, \
                 principal, operation, bucket, object_key, status, error_code, bytes_in, \
                 bytes_out, duration_us, remote_ip, user_agent) \
                 VALUES (1, 0, ?1, 'n1', 'R1', 'TFKEY', 'user:u1', 'GetObject', 'b', 'k1', 200, \
                 NULL, 0, 1, 10, NULL, NULL)",
                params![r.time_ms],
            )
            .unwrap();
            tx.commit().unwrap();
        }
        // Without a session the canonical bytes are those of S3-5: the
        // session block is only appended when there is one.
        let plain = StoredRecord::from_access("n1", rec(1));
        let mut a = Vec::new();
        plain.canonical(&mut a);
        assert_eq!(a.last(), Some(&0u8), "ends with the user agent (None)");

        let mut conn = open_db(&path).unwrap();
        assert_eq!(verify(&conn).unwrap(), (1, None));
        let mut session = rec(2);
        session.access_key = Some("TSAAAA00000000000000".into());
        session.session_parent = Some("TFKEY".into());
        session.session_name = Some("spark-job".into());
        let mut assume = rec(3);
        assume.operation = Some("AssumeRole".into());
        assume.session_issued = Some("TSAAAA11111111111111".into());
        let mut forwarded = rec(4);
        forwarded.forwarded_by = Some("n2".into());
        let mut for_a_query = rec(5);
        for_a_query.trace = Some("7f".repeat(16));
        append_batch(
            &mut conn,
            &[
                StoredRecord::from_access("n1", session),
                StoredRecord::from_access("n1", assume),
                StoredRecord::from_access("n1", forwarded),
                StoredRecord::from_access("n1", for_a_query),
            ],
        )
        .unwrap();
        assert_eq!(verify(&conn).unwrap(), (2, None));
        let stored: Vec<(Option<String>, Option<String>, Option<String>)> = conn
            .prepare(
                "SELECT session_parent, session_name, session_issued FROM records \
                 ORDER BY batch_id, seq",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(
            stored,
            vec![
                (None, None, None),
                (Some("TFKEY".into()), Some("spark-job".into()), None),
                (None, None, Some("TSAAAA11111111111111".into())),
                (None, None, None),
                (None, None, None),
            ]
        );

        // Both batches on day 0, so one export holds them.
        conn.execute(
            "UPDATE batches SET created_ms = 2000 WHERE batch_id = 2",
            [],
        )
        .unwrap();
        let e = export_day(&conn, "n1", "s3-x", i64::MAX).unwrap().unwrap();
        assert_eq!(verify_export(&e.ndjson).unwrap().0, 2);
        let text = String::from_utf8(e.ndjson.clone()).unwrap();
        assert!(text.contains("\"session_name\":\"spark-job\""), "{text}");
        let tampered = text.replacen("spark-job", "other-job", 1);
        assert!(verify_export(tampered.as_bytes()).is_err());
        assert!(text.contains("\"forwarded_by\":\"n2\""), "{text}");
        let tampered = text.replacen("\"forwarded_by\":\"n2\"", "\"forwarded_by\":\"n3\"", 1);
        assert!(verify_export(tampered.as_bytes()).is_err());
        let tampered = text.replacen("\"trace\":\"7f", "\"trace\":\"8f", 1);
        assert_ne!(tampered, text);
        assert!(verify_export(tampered.as_bytes()).is_err());

        conn.execute(
            "UPDATE records SET session_name = 'other-job' WHERE batch_id = 2 AND seq = 0",
            [],
        )
        .unwrap();
        assert_eq!(
            verify(&conn).unwrap().1,
            Some(ChainBreak::Content { batch_id: 2 })
        );
    }
}
