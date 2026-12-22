// =============================================================================
// File: bus/bridge/journal/sqlite.rs - the message journal in a SQLite file of
//       the node
// =============================================================================
// PLAN-TB05-STATYSTYKI-DZIENNIK section 3.18 (D2s). The file is
// `<data dir>/bus-log/<bridge_id>.db`, on every node that hosts the bridge: the
// pump of a route writes the records of the partitions its node leads, so the
// journal spreads over the nodes with the leaders (the browser of D3 asks them
// all and merges; a record that was written by two leaders in turn is in two
// files and is the same row).
//
//   Table      the one of PostgreSQL without partitions, the same key, so a
//              record that comes again is `INSERT OR IGNORE`d. Timestamps are
//              milliseconds (INTEGER), the headers a JSON text.
//   Retention  rows of whole UTC days older than the retention are deleted in
//              batches (the writer is never held for long), then
//              `incremental_vacuum` gives the pages back to the file system.
//   Limit      `endpoint.max_file_mb`: a file above it raises an alarm in the
//              status of the route (`route_fault`); nothing is refused or lost.
//   Maintenance at start and every hour, on the same connection the writes use.
//   Files      what the journal holds is the metadata of medical records (and, in
//              the content mode, their masked payload): the directory is 0700, the
//              file and its `-wal` and `-shm` 0600, set explicitly and not left to
//              the umask of the process.
// =============================================================================

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{params, Connection};
use tokio::task::JoinHandle;

use crate::bus::bridge::driver::{
    AckToken, AuditNote, BridgeDriver, DriverError, DriverRoute, InMessage, OutMessage, PlaceState,
    ReceiveLimits, SendOutcome,
};

use super::Row;

/// How often the retention and the size check run.
pub const MAINTENANCE_EVERY: Duration = Duration::from_secs(3600);
/// Rows deleted per statement by the retention.
const DELETE_BATCH: i64 = 5_000;
/// Pages given back per `incremental_vacuum` call.
const VACUUM_PAGES: i64 = 4_000;
/// Calls per run (the writer gets the file in between): about 4 GiB of pages.
const VACUUM_ROUNDS: usize = 256;
const DAY_MS: i64 = 86_400_000;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS message_log (
  source_id        TEXT    NOT NULL,
  org_id           TEXT    NOT NULL,
  topic            TEXT    NOT NULL,
  topic_generation INTEGER NOT NULL,
  topic_partition  INTEGER NOT NULL,
  msg_offset       INTEGER NOT NULL,
  published_at     INTEGER NOT NULL,
  logged_at        INTEGER NOT NULL,
  logged_by        TEXT    NOT NULL,
  key_hash         BLOB,
  size_bytes       INTEGER NOT NULL,
  content_type     TEXT,
  schema_id        INTEGER,
  correlation_id   TEXT,
  trace_id         TEXT,
  producer         TEXT,
  headers          TEXT,
  payload          BLOB,
  payload_state    TEXT    NOT NULL,
  PRIMARY KEY (source_id, org_id, topic, topic_generation, topic_partition, msg_offset, published_at)
);
CREATE INDEX IF NOT EXISTS message_log_published ON message_log (published_at);
CREATE INDEX IF NOT EXISTS message_log_topic_time ON message_log (org_id, topic, published_at DESC);
CREATE INDEX IF NOT EXISTS message_log_corr ON message_log (correlation_id, published_at)
  WHERE correlation_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS schema_version (
  version      INTEGER PRIMARY KEY,
  installed_at INTEGER NOT NULL
);
"#;

/// `<data dir>/bus-log/<bridge_id>.db`. The id is a name of a file: `open`
/// refuses one that is not plain (`valid_file_id`).
pub fn file_path(data_dir: &Path, bridge_id: &str) -> PathBuf {
    data_dir.join("bus-log").join(format!("{bridge_id}.db"))
}

/// The journal file of `bridge_id` when this node has one (it led a partition
/// of a route of the bridge at some time): never made here, and `None` for an id
/// that is no file name.
pub fn existing_file(data_dir: &Path, bridge_id: &str) -> Option<PathBuf> {
    if !valid_file_id(bridge_id) {
        return None;
    }
    let path = file_path(data_dir, bridge_id);
    path.is_file().then_some(path)
}

/// An id that is safe as a part of a file name: letters, digits, `-` and `_`.
/// The id of a bridge is a UUID, but a row also arrives from the replication.
fn valid_file_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// What [`erase_org`] removed, or would.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrgJournals {
    pub files: u64,
    pub rows: u64,
}

/// The journal files of this node that hold rows of `org_id`: `(path, its rows,
/// rows of others)`. Found by their rows, not by the bridges: a bridge deleted
/// earlier left its file.
fn files_of_org(
    data_dir: &Path,
    org_id: &str,
) -> Result<Vec<(PathBuf, u64, u64)>, JournalFileError> {
    let entries = match std::fs::read_dir(data_dir.join("bus-log")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(JournalFileError::new(&data_dir.join("bus-log"), e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|e| JournalFileError::new(&data_dir.join("bus-log"), e))?
            .path();
        let is_journal = path.extension().is_some_and(|ext| ext == "db")
            && path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(valid_file_id);
        if !is_journal {
            continue;
        }
        let count = || -> rusqlite::Result<(u64, u64)> {
            let conn = Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(Duration::from_secs(5))?;
            let has_table: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'message_log')",
                [],
                |r| r.get(0),
            )?;
            if !has_table {
                return Ok((0, 0));
            }
            conn.query_row(
                "SELECT COALESCE(SUM(org_id = ?1), 0), COALESCE(SUM(org_id != ?1), 0) \
                 FROM message_log",
                params![org_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?.max(0) as u64,
                        r.get::<_, i64>(1)?.max(0) as u64,
                    ))
                },
            )
        };
        let (own, others) = count().map_err(|e| JournalFileError::new(&path, e))?;
        if own > 0 {
            found.push((path, own, others));
        }
    }
    Ok(found)
}

/// A journal file that could not be read or removed.
#[derive(Debug, thiserror::Error)]
#[error("the journal file {file}: {reason}")]
pub struct JournalFileError {
    file: String,
    reason: String,
}

impl JournalFileError {
    fn new(path: &Path, reason: impl std::fmt::Display) -> Self {
        Self {
            file: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            reason: reason.to_string(),
        }
    }
}

/// How much the journals of this node hold of `org_id`.
pub fn org_journals(data_dir: &Path, org_id: &str) -> Result<OrgJournals, JournalFileError> {
    let files = files_of_org(data_dir, org_id)?;
    Ok(OrgJournals {
        files: files.len() as u64,
        rows: files.iter().map(|(_, own, _)| own).sum(),
    })
}

/// Removes what the journals of this node hold of a deleted organization: the
/// file as a whole, or only the rows when the file has rows of another one too.
/// Safe to repeat. Call it once no bridge of the organization writes any more.
pub fn erase_org(data_dir: &Path, org_id: &str) -> Result<OrgJournals, JournalFileError> {
    let mut erased = OrgJournals::default();
    for (path, own, others) in files_of_org(data_dir, org_id)? {
        if others > 0 {
            let delete = || -> rusqlite::Result<()> {
                let conn = Connection::open(&path)?;
                conn.busy_timeout(Duration::from_secs(5))?;
                // The pages are overwritten, not only given back.
                conn.execute_batch("PRAGMA secure_delete = ON;")?;
                while conn.execute(
                    "DELETE FROM message_log WHERE rowid IN \
                     (SELECT rowid FROM message_log WHERE org_id = ?1 LIMIT ?2)",
                    params![org_id, DELETE_BATCH],
                )? > 0
                {}
                conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            };
            delete().map_err(|e| JournalFileError::new(&path, e))?;
        } else {
            // The file with the rows goes last, so one that stopped in between
            // is found again by them.
            for suffix in ["-wal", "-shm", ""] {
                let mut name = path.clone().into_os_string();
                name.push(suffix);
                match std::fs::remove_file(&name) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(JournalFileError::new(&path, e))
                    }
                    _ => {}
                }
            }
        }
        erased.files += 1;
        erased.rows += own;
    }
    Ok(erased)
}

/// The directory of the journal files: 0700, also when it was there before
/// with another mode.
fn make_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// The file made (empty) with 0600 before SQLite opens it, so there is no
/// moment it is readable by others, whatever the umask.
fn make_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path)
            .map(|_| ())
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map(|_| ())
    }
}

/// 0600 on the file and on its `-wal` and `-shm`, as far as they exist.
fn restrict_files(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for suffix in ["", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_os_string();
            name.push(suffix);
            let name = PathBuf::from(name);
            if name.exists() {
                let _ = std::fs::set_permissions(&name, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn db_error(e: rusqlite::Error) -> DriverError {
    use rusqlite::ErrorCode;
    let code = match &e {
        rusqlite::Error::SqliteFailure(f, _) => Some(f.code),
        _ => None,
    };
    match code {
        // Another connection holds the file for long, or the disk is full: it
        // may pass, and the pump waits and tries again.
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::DiskFull) => {
            DriverError::transient("file_busy", "the journal file is busy or the disk is full")
        }
        Some(ErrorCode::ReadOnly | ErrorCode::CannotOpen | ErrorCode::PermissionDenied) => {
            DriverError::config("file_unavailable", "the journal file cannot be written")
        }
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
            DriverError::config("file_corrupt", "the journal file is damaged")
        }
        _ => DriverError::transient("file_error", "the journal file refused the write"),
    }
}

/// The journal file open for writing.
pub struct SqliteDriver {
    inner: Arc<Inner>,
    maintenance: parking_lot::Mutex<Option<JoinHandle<()>>>,
    /// The file is a scratch one of the connection test.
    scratch: bool,
}

struct Inner {
    conn: parking_lot::Mutex<Connection>,
    path: PathBuf,
    retention_days: u32,
    max_file_bytes: u64,
    alarm: parking_lot::Mutex<Option<DriverError>>,
    counters: parking_lot::Mutex<HashMap<String, u64>>,
    notes: parking_lot::Mutex<Vec<AuditNote>>,
}

impl SqliteDriver {
    /// Opens (and makes, when it is not there) the file of `bridge_id`. With
    /// `maintain` the retention runs now and every hour; without it (the
    /// connection test) the file is only proven writable.
    pub fn open(
        data_dir: &Path,
        bridge_id: &str,
        retention_days: u32,
        max_file_bytes: u64,
        maintain: bool,
    ) -> Result<Self, DriverError> {
        // The connection test only proves the directory writable: it works on a
        // file of its own, which `close` removes.
        if !valid_file_id(bridge_id) {
            return Err(DriverError::config(
                "file_unavailable",
                "the id of the bridge is not usable as a file name",
            ));
        }
        // Parallel tests of a new bridge each get a file of their own.
        let path = if maintain {
            file_path(data_dir, bridge_id)
        } else {
            file_path(
                data_dir,
                &format!(".probe-{}", uuid::Uuid::new_v4().simple()),
            )
        };
        if let Some(dir) = path.parent() {
            make_dir(dir).map_err(|_| {
                DriverError::config(
                    "file_unavailable",
                    "the directory of the journal cannot be made",
                )
            })?;
        }
        make_file(&path).map_err(|_| {
            DriverError::config("file_unavailable", "the journal file cannot be made")
        })?;
        let conn = Connection::open(&path).map_err(db_error)?;
        // `auto_vacuum` can only be chosen before the first table exists.
        conn.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(db_error)?;
        conn.execute_batch(SCHEMA).map_err(db_error)?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_version (version, installed_at) VALUES (?1, ?2)",
            params![super::SCHEMA_VERSION, crate::bus::now_ms()],
        )
        .map_err(db_error)?;
        // The `-wal` and `-shm` exist now.
        restrict_files(&path);
        let inner = Arc::new(Inner {
            conn: parking_lot::Mutex::new(conn),
            path,
            retention_days,
            max_file_bytes,
            alarm: parking_lot::Mutex::new(None),
            counters: parking_lot::Mutex::new(HashMap::new()),
            notes: parking_lot::Mutex::new(Vec::new()),
        });
        let driver = Self {
            inner: inner.clone(),
            maintenance: parking_lot::Mutex::new(None),
            scratch: !maintain,
        };
        if maintain {
            // Off the connect path: a big file may take a while to trim.
            let task = tokio::spawn(async move {
                loop {
                    let run = inner.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = run.maintain(crate::bus::now_ms()) {
                            tracing::warn!(error = %e, "journal: the maintenance of the file failed");
                        }
                    })
                    .await;
                    tokio::time::sleep(MAINTENANCE_EVERY).await;
                }
            });
            *driver.maintenance.lock() = Some(task);
        }
        Ok(driver)
    }

    /// One run of the retention and the size check, at `now_ms`. For tests and
    /// for a manual "maintain now".
    pub fn maintain_at(&self, now_ms: i64) -> Result<u64, DriverError> {
        self.inner.maintain(now_ms)
    }

    /// How many rows the file holds.
    pub fn row_count(&self) -> Result<u64, DriverError> {
        let n: i64 = self
            .inner
            .conn
            .lock()
            .query_row("SELECT count(*) FROM message_log", [], |r| r.get(0))
            .map_err(db_error)?;
        Ok(u64::try_from(n).unwrap_or(0))
    }
}

impl Inner {
    /// Rows of whole UTC days older than the retention go, `DELETE_BATCH` at a
    /// time; then the pages the deletes freed are given back. Answers how many
    /// rows were deleted.
    fn maintain(&self, now_ms: i64) -> Result<u64, DriverError> {
        let today_start = now_ms.div_euclid(DAY_MS) * DAY_MS;
        let cutoff = today_start - i64::from(self.retention_days) * DAY_MS;
        let mut deleted = 0u64;
        loop {
            let n = self
                .conn
                .lock()
                .execute(
                    "DELETE FROM message_log WHERE rowid IN \
                     (SELECT rowid FROM message_log WHERE published_at < ?1 \
                      ORDER BY published_at LIMIT ?2)",
                    params![cutoff, DELETE_BATCH],
                )
                .map_err(db_error)?;
            deleted += n as u64;
            if (n as i64) < DELETE_BATCH {
                break;
            }
        }
        // Whatever the deletes (this run's or an earlier one's) left free goes
        // back to the file system: a call gives back a few pages, so a big
        // retention is worked off over several, the writer getting the file
        // in between.
        let mut vacuumed = false;
        for _ in 0..VACUUM_ROUNDS {
            let conn = self.conn.lock();
            let free: i64 = conn
                .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                .map_err(db_error)?;
            if free <= 0 {
                break;
            }
            conn.execute_batch(&format!("PRAGMA incremental_vacuum({VACUUM_PAGES});"))
                .map_err(db_error)?;
            vacuumed = true;
        }
        if vacuumed || deleted > 0 {
            let _ = self
                .conn
                .lock()
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
        restrict_files(&self.path);
        let alarmed = self.alarm.lock().is_some();
        self.check_size();
        // The audit log hears of a run that did something, or that moved the
        // alarm of the size: not of every idle hour on every node.
        if deleted > 0 || alarmed != self.alarm.lock().is_some() {
            self.notes.lock().push(AuditNote {
                action: "bus.log.maintenance",
                details: format!(
                    "file={} deleted_rows={deleted} retention_days={}",
                    self.path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    self.retention_days
                ),
            });
        }
        Ok(deleted)
    }

    /// Raises or clears the alarm of the size of the file.
    fn check_size(&self) {
        let size = std::fs::metadata(&self.path).map_or(0, |m| m.len());
        *self.alarm.lock() = (size > self.max_file_bytes).then(|| {
            DriverError::config(
                "journal_file_limit",
                format!(
                    "size_mb={} limit_mb={}",
                    size / (1024 * 1024),
                    self.max_file_bytes / (1024 * 1024)
                ),
            )
        });
    }

    /// Writes `rows` in one transaction; how many of them were new.
    fn write(&self, rows: &[Row]) -> Result<u64, DriverError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction().map_err(db_error)?;
        let mut written = 0u64;
        {
            let mut statement = tx
                .prepare_cached(
                    "INSERT OR IGNORE INTO message_log (source_id, org_id, topic, \
                     topic_generation, topic_partition, msg_offset, published_at, logged_at, \
                     logged_by, key_hash, size_bytes, content_type, schema_id, correlation_id, \
                     trace_id, producer, headers, payload, payload_state) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
                     ?16, ?17, ?18, ?19)",
                )
                .map_err(db_error)?;
            let logged_at = crate::bus::now_ms();
            for row in rows {
                written += statement
                    .execute(params![
                        row.source_id,
                        row.org_id,
                        row.topic,
                        row.topic_generation,
                        row.topic_partition,
                        row.msg_offset,
                        row.published_at_ms,
                        logged_at,
                        row.logged_by,
                        row.key_hash,
                        row.size_bytes,
                        row.content_type,
                        row.schema_id,
                        row.correlation_id,
                        row.trace_id,
                        row.producer,
                        row.headers_json(),
                        row.payload,
                        row.payload_state.as_str(),
                    ])
                    .map_err(db_error)? as u64;
            }
        }
        tx.commit().map_err(db_error)?;
        Ok(written)
    }
}

#[async_trait]
impl BridgeDriver for SqliteDriver {
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        let mut outcomes = vec![SendOutcome::Delivered; batch.len()];
        let mut rows = Vec::with_capacity(batch.len());
        for (i, message) in batch.iter().enumerate() {
            match Row::of_message(message) {
                Some(row) => rows.push(row),
                None => {
                    outcomes[i] =
                        SendOutcome::Permanent("the message carries no journal record".into())
                }
            }
        }
        let inner = self.inner.clone();
        let count = rows.len() as u64;
        let written = tokio::task::spawn_blocking(move || {
            let written = inner.write(&rows)?;
            inner.check_size();
            Ok::<u64, DriverError>(written)
        })
        .await
        .map_err(|_| DriverError::transient("file_error", "the write did not finish"))??;
        *self
            .inner
            .counters
            .lock()
            .entry(route.route_id.clone())
            .or_default() += count - written.min(count);
        Ok(outcomes)
    }

    async fn receive(
        &self,
        _route: &DriverRoute,
        _limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        Err(DriverError::unsupported("a journal has no in routes"))
    }

    async fn ack(&self, _route: &DriverRoute, _tokens: &[AckToken]) -> Result<(), DriverError> {
        Ok(())
    }

    async fn reject(&self, _route: &DriverRoute, _tokens: &[AckToken]) -> Result<(), DriverError> {
        Ok(())
    }

    async fn release(&self, _route: &DriverRoute) {}

    fn route_fault(&self, _route: &DriverRoute) -> Option<DriverError> {
        self.inner.alarm.lock().clone()
    }

    fn take_deduplicated(&self, route: &DriverRoute) -> u64 {
        self.inner
            .counters
            .lock()
            .get_mut(&route.route_id)
            .map_or(0, std::mem::take)
    }

    fn take_audit(&self) -> Vec<AuditNote> {
        std::mem::take(&mut *self.inner.notes.lock())
    }

    /// The file is there and writable (it was opened for writing).
    async fn probe(
        &self,
        routes: &[DriverRoute],
    ) -> Vec<(String, Result<PlaceState, DriverError>)> {
        routes
            .iter()
            .map(|route| (route.route_id.clone(), Ok(PlaceState::Exists)))
            .collect()
    }

    async fn close(&self) {
        if let Some(task) = self.maintenance.lock().take() {
            task.abort();
        }
        if self.scratch {
            for suffix in ["", "-wal", "-shm"] {
                let mut name = self.inner.path.as_os_str().to_os_string();
                name.push(suffix);
                let _ = std::fs::remove_file(name);
            }
        }
    }

    fn protocol(&self) -> Option<String> {
        Some("sqlite".to_string())
    }
}

impl Drop for SqliteDriver {
    fn drop(&mut self) {
        if let Some(task) = self.maintenance.lock().take() {
            task.abort();
        }
    }
}
