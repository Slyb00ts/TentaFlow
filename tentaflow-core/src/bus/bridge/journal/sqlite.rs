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

/// `<data dir>/bus-log/<bridge_id>.db`.
pub fn file_path(data_dir: &Path, bridge_id: &str) -> PathBuf {
    data_dir.join("bus-log").join(format!("{bridge_id}.db"))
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
        let path = if maintain {
            file_path(data_dir, bridge_id)
        } else {
            file_path(data_dir, &format!(".probe-{bridge_id}"))
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|_| {
                DriverError::config(
                    "file_unavailable",
                    "the directory of the journal cannot be made",
                )
            })?;
        }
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
        if deleted > 0 {
            let conn = self.conn.lock();
            conn.execute_batch(&format!("PRAGMA incremental_vacuum({VACUUM_PAGES});"))
                .map_err(db_error)?;
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
        self.check_size();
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
