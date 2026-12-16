// ===== File: metrics/traffic/store.rs - the per-node statistics file (`traffic-stats.db`) =====
//
// Traffic statistics cover flows as well as the bus, and they describe what THIS
// node measured, so they live in a SQLite file of their own next to the node's
// data, not in `tentaflow.db` (no migration there, nothing reaches the Sync Ledger)
// and not in a `tentabus.db` (which belongs to one bus instance). The file has its
// own schema ladder, like `bus/db.rs`, and is created by the first dump.
//
// Minute rows are written by the dump loop (`service`), folded into hour rows once
// the hour is over, and trimmed by the retention settings. A query reads minute
// rows for a short range and hour rows for a long one, and adds the minute still
// being counted in memory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};

use crate::addon::app_db;

use super::hist::DurHist;
use super::query::{
    matches_key, plan, Acc, Collector, HistoryBounds, Plan, TrafficQuery, TrafficResult,
    TrafficSource, HOUR_MS, MINUTE_MS,
};
use super::recorder::{CellSample, StatsKey, TrafficKind};
use super::settings::{StatsStorage, TrafficSettings};

pub const FILE_NAME: &str = "traffic-stats.db";
const SCHEMA_APP: &str = "traffic-stats";

const ROW_COLUMNS: &str = "calls INTEGER NOT NULL, records INTEGER NOT NULL, \
    errors INTEGER NOT NULL, bytes INTEGER NOT NULL, size_max INTEGER NOT NULL, \
    dur_sum_us INTEGER NOT NULL, dur_max_us INTEGER NOT NULL, \
    size_hist BLOB NOT NULL, dur_hist BLOB NOT NULL, hist_version INTEGER NOT NULL DEFAULT 1";

/// Schema steps, applied once each. Append-only: a change is a new step.
///
/// Step 1: one row per (org, instance, kind, subject, node, minute) and the same
/// per hour. `instance_id` is empty for what does not belong to a bus instance
/// (flows). The histograms are the sparse blobs of `hist` (`hist_version` 1).
///
/// Step 2: the progress of the shipper (`ship`) that moves the rows to the shared
/// PostgreSQL history: per table the highest `bucket_ms` that is in the database.
/// The rows of a table are shipped in the order of their bucket, whole buckets at
/// a time, so "everything up to the mark" is exactly what the database holds.
///
/// Step 3: single values that must survive a restart (`META_*`): how far the
/// dump got, which database the marks belong to, and the rows lost.
const STEPS: &[(i64, &str)] = &[(
    1,
    "CREATE TABLE IF NOT EXISTS traffic_stats_minute (
        org_id TEXT NOT NULL,
        instance_id TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('publish','consume','fetch','flow','step','bridge_out','bridge_in')),
        subject TEXT NOT NULL,
        node_id TEXT NOT NULL,
        bucket_ms INTEGER NOT NULL,
        @COLUMNS@,
        PRIMARY KEY (org_id, instance_id, kind, subject, node_id, bucket_ms)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS traffic_stats_minute_time ON traffic_stats_minute(bucket_ms);
    CREATE TABLE IF NOT EXISTS traffic_stats_hour (
        org_id TEXT NOT NULL,
        instance_id TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('publish','consume','fetch','flow','step','bridge_out','bridge_in')),
        subject TEXT NOT NULL,
        node_id TEXT NOT NULL,
        bucket_ms INTEGER NOT NULL,
        @COLUMNS@,
        PRIMARY KEY (org_id, instance_id, kind, subject, node_id, bucket_ms)
    ) WITHOUT ROWID;
    CREATE INDEX IF NOT EXISTS traffic_stats_hour_time ON traffic_stats_hour(bucket_ms);",
),
(
    2,
    "CREATE TABLE IF NOT EXISTS traffic_stats_ship (
        tbl TEXT NOT NULL PRIMARY KEY CHECK (tbl IN ('minute','hour')),
        shipped_through_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL
    ) WITHOUT ROWID;",
),
(
    3,
    "CREATE TABLE IF NOT EXISTS traffic_stats_meta (
        key TEXT NOT NULL PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;",
)];

/// The version a fresh file ends at.
pub const SCHEMA_VERSION: i64 = 3;

/// The minute up to which every counted call is written: a row at or before it
/// never changes again, so it may be shipped.
const META_DUMPED_THROUGH: &str = "dumped_through_ms";
/// The database the ship marks belong to.
const META_SHIP_TARGET: &str = "ship_target";
/// The highest bucket of each table a shipment was tried for.
const META_ATTEMPTED_MINUTE: &str = "attempted_minute_ms";
const META_ATTEMPTED_HOUR: &str = "attempted_hour_ms";
const META_LOST_ROWS: &str = "rows_lost";
const META_LOST_FIRST: &str = "rows_lost_first_ms";
const META_LOST_LAST: &str = "rows_lost_last_ms";

fn meta_get(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT value FROM traffic_stats_meta WHERE key = ?1",
        params![key],
        |r| r.get(0),
    )
    .optional()
}

fn meta_i64(conn: &Connection, key: &str) -> rusqlite::Result<Option<i64>> {
    Ok(meta_get(conn, key)?.and_then(|v| v.parse().ok()))
}

fn meta_set(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO traffic_stats_meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn attempted_key(table: ShipTable) -> &'static str {
    match table {
        ShipTable::Minute => META_ATTEMPTED_MINUTE,
        ShipTable::Hour => META_ATTEMPTED_HOUR,
    }
}

/// What a dump wrote.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Dumped {
    pub rows: usize,
    /// Rows of a minute that was already closed (the clock went back, a dump
    /// came late): they were counted in the first open minute instead.
    pub late_rows: usize,
}

/// The minute rows the retention removed before they reached the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loss {
    pub rows: u64,
    pub first_ms: i64,
    pub last_ms: i64,
}

/// Brings a statistics file up to date. Idempotent.
pub fn migrate(conn: &Connection) -> Result<()> {
    let steps: Vec<(i64, String)> = STEPS
        .iter()
        .map(|(version, sql)| (*version, sql.replace("@COLUMNS@", ROW_COLUMNS)))
        .collect();
    let steps: Vec<(i64, &str)> = steps.iter().map(|(v, s)| (*v, s.as_str())).collect();
    app_db::run_versioned_migrations(conn, SCHEMA_APP, &steps)
}

fn open_file(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
        row.get::<_, String>(0)
    })?;
    conn.execute_batch("PRAGMA synchronous = NORMAL;")?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn floor(t: i64, unit: i64) -> i64 {
    t.div_euclid(unit) * unit
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// One stored row, as read back.
struct StoredRow {
    calls: i64,
    records: i64,
    errors: i64,
    bytes: i64,
    size_max: i64,
    dur_sum_us: i64,
    dur_max_us: i64,
    size_hist: Vec<u8>,
    dur_hist: Vec<u8>,
    hist_version: i64,
}

const SELECT_VALUES: &str =
    "calls, records, errors, bytes, size_max, dur_sum_us, dur_max_us, size_hist, dur_hist, hist_version";

impl StoredRow {
    /// Reads the value columns starting at `first`.
    fn read(row: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            calls: row.get(first)?,
            records: row.get(first + 1)?,
            errors: row.get(first + 2)?,
            bytes: row.get(first + 3)?,
            size_max: row.get(first + 4)?,
            dur_sum_us: row.get(first + 5)?,
            dur_max_us: row.get(first + 6)?,
            size_hist: row.get(first + 7)?,
            dur_hist: row.get(first + 8)?,
            hist_version: row.get(first + 9)?,
        })
    }
}

impl Acc {
    fn add_stored(&mut self, row: &StoredRow) {
        self.calls += to_u64(row.calls);
        self.records += to_u64(row.records);
        self.errors += to_u64(row.errors);
        self.bytes += to_u64(row.bytes);
        self.size_max = self.size_max.max(to_u64(row.size_max));
        self.dur_sum_us += to_u64(row.dur_sum_us);
        self.dur_max_us = self.dur_max_us.max(to_u64(row.dur_max_us));
        if row.hist_version == i64::from(super::hist::HIST_VERSION) {
            // A damaged blob adds nothing; the counters above still count.
            let _ = self.size_hist.merge_blob(&row.size_hist);
            let _ = self.dur_hist.merge_blob(&row.dur_hist);
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RowKey {
    org_id: String,
    instance_id: String,
    kind: String,
    subject: String,
    node_id: String,
}

fn write_row(
    conn: &Connection,
    table: &str,
    key: &RowKey,
    bucket_ms: i64,
    acc: Acc,
) -> rusqlite::Result<()> {
    let totals = acc.finish();
    conn.prepare_cached(&format!(
        "INSERT OR REPLACE INTO {table} (org_id, instance_id, kind, subject, node_id, bucket_ms, \
         calls, records, errors, bytes, size_max, dur_sum_us, dur_max_us, size_hist, dur_hist, hist_version) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
    ))?
    .execute(params![
        key.org_id,
        key.instance_id,
        key.kind,
        key.subject,
        key.node_id,
        bucket_ms,
        to_i64(totals.calls),
        to_i64(totals.records),
        to_i64(totals.errors),
        to_i64(totals.bytes),
        to_i64(totals.size_max),
        to_i64(totals.dur_sum_us),
        to_i64(totals.dur_max_us),
        totals.size_hist.as_ref(),
        totals.dur_hist.as_ref(),
        i64::from(super::hist::HIST_VERSION),
    ])?;
    Ok(())
}

fn existing_row(
    conn: &Connection,
    table: &str,
    key: &RowKey,
    bucket_ms: i64,
) -> rusqlite::Result<Option<StoredRow>> {
    conn.prepare_cached(&format!(
        "SELECT {SELECT_VALUES} FROM {table} WHERE org_id = ?1 AND instance_id = ?2 AND kind = ?3 \
         AND subject = ?4 AND node_id = ?5 AND bucket_ms = ?6"
    ))?
    .query_row(
        params![
            key.org_id,
            key.instance_id,
            key.kind,
            key.subject,
            key.node_id,
            bucket_ms
        ],
        |row| StoredRow::read(row, 0),
    )
    .optional()
}

/// What a round of maintenance did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Maintenance {
    pub hours_rolled: usize,
    pub minute_rows_deleted: usize,
    pub hour_rows_deleted: usize,
    /// Minute rows the retention removed before they were shipped to PostgreSQL
    /// (the database was away longer than the buffer of the file).
    pub unshipped_minute_rows_dropped: usize,
}

/// What the file of the node holds at the moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub minute_rows: u64,
    pub hour_rows: u64,
    /// The database file and its write-ahead log.
    pub file_bytes: u64,
}

pub struct StatsStore {
    path: PathBuf,
    node_id: String,
    conn: Mutex<Option<Connection>>,
    settings: Mutex<TrafficSettings>,
    /// The hour the last successful maintenance ran in.
    last_maintenance_hour: Mutex<Option<i64>>,
}

impl StatsStore {
    /// A store over `path`. The file is not touched until the first dump.
    pub fn new(path: PathBuf, node_id: String) -> Self {
        Self {
            path,
            node_id,
            conn: Mutex::new(None),
            settings: Mutex::new(TrafficSettings::default()),
            last_maintenance_hour: Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    pub fn set_settings(&self, settings: TrafficSettings) {
        *self.settings.lock() = settings;
    }

    pub fn settings(&self) -> TrafficSettings {
        self.settings.lock().clone()
    }

    /// Runs `f` on the connection. `create` opens (and so creates) the file;
    /// without it a file that does not exist yet means `None`.
    fn with_conn<T>(
        &self,
        create: bool,
        f: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<Option<T>> {
        let mut guard = self.conn.lock();
        if guard.is_none() {
            if !create && !self.path.exists() {
                return Ok(None);
            }
            *guard = Some(open_file(&self.path)?);
        }
        let conn = guard.as_ref().expect("connection opened above");
        f(conn).map(Some)
    }

    /// Rows and bytes of the file; all zero before the first dump.
    pub fn usage(&self) -> Result<Usage> {
        let rows = self.with_conn(false, |conn| {
            let count = |table: &str| -> Result<u64> {
                let n: i64 =
                    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
                Ok(n.max(0) as u64)
            };
            Ok((count("traffic_stats_minute")?, count("traffic_stats_hour")?))
        })?;
        let Some((minute_rows, hour_rows)) = rows else {
            return Ok(Usage::default());
        };
        let mut wal = self.path.as_os_str().to_owned();
        wal.push("-wal");
        let size = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
        Ok(Usage {
            minute_rows,
            hour_rows,
            file_bytes: size(&self.path) + size(Path::new(&wal)),
        })
    }

    /// Writes what the recorder drained as the minute starting at `bucket_ms`,
    /// in one transaction. Rows already there for that minute (a dump retried
    /// after a failure, a restart inside the minute) are added to, not replaced.
    /// A minute that is closed (sealed, shipped or folded into its hour) is not
    /// written to any more: its samples go to the first open one, so nothing is
    /// lost and no row changes after it was shipped. Nothing is written, and no
    /// file created, for an empty drain.
    pub fn dump(&self, samples: &[(StatsKey, CellSample)], bucket_ms: i64) -> Result<Dumped> {
        if samples.is_empty() {
            return Ok(Dumped::default());
        }
        let written = self.with_conn(true, |conn| {
            let tx = conn.unchecked_transaction()?;
            let sealed = meta_i64(&tx, META_DUMPED_THROUGH)?;
            let shipped = ship_marker(&tx, ShipTable::Minute)?;
            let folded: Option<i64> =
                tx.query_row("SELECT MAX(bucket_ms) FROM traffic_stats_hour", [], |r| {
                    r.get(0)
                })?;
            let open_from = [
                sealed.map(|m| m + MINUTE_MS),
                shipped.map(|m| m + MINUTE_MS),
                folded.map(|h| h + HOUR_MS),
            ]
            .into_iter()
            .flatten()
            .max();
            let target = open_from.map_or(bucket_ms, |open| bucket_ms.max(open));
            for (key, sample) in samples {
                let row_key = RowKey {
                    org_id: key.org_id.clone(),
                    instance_id: key.instance_id.clone(),
                    kind: key.kind.as_str().to_string(),
                    subject: key.subject.clone(),
                    node_id: self.node_id.clone(),
                };
                let mut acc = Acc::from_sample(sample);
                if let Some(old) = existing_row(&tx, "traffic_stats_minute", &row_key, target)? {
                    acc.add_stored(&old);
                }
                write_row(&tx, "traffic_stats_minute", &row_key, target, acc)?;
            }
            tx.commit()?;
            Ok(Dumped {
                rows: samples.len(),
                late_rows: if target == bucket_ms {
                    0
                } else {
                    samples.len()
                },
            })
        })?;
        Ok(written.unwrap_or_default())
    }

    /// Records that every call counted up to and including the minute
    /// `through_ms` is written. A no-op without a file.
    pub fn seal(&self, through_ms: i64) -> Result<()> {
        self.with_conn(false, |conn| {
            let sealed = meta_i64(conn, META_DUMPED_THROUGH)?.unwrap_or(i64::MIN);
            if through_ms > sealed {
                meta_set(conn, META_DUMPED_THROUGH, &through_ms.to_string())?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// The minute up to which the rows of the file are final.
    pub fn sealed_through(&self) -> Result<Option<i64>> {
        Ok(self
            .with_conn(false, |conn| Ok(meta_i64(conn, META_DUMPED_THROUGH)?))?
            .flatten())
    }

    /// Adds to the count of minute rows that will never reach the database.
    pub fn note_rows_lost(&self, rows: u64, now_ms: i64) -> Result<()> {
        if rows == 0 {
            return Ok(());
        }
        self.with_conn(true, |conn| note_loss(conn, rows, now_ms))?;
        Ok(())
    }

    /// The rows lost since the file was made, `None` when none were.
    pub fn loss(&self) -> Result<Option<Loss>> {
        Ok(self
            .with_conn(false, |conn| {
                let Some(rows) = meta_i64(conn, META_LOST_ROWS)? else {
                    return Ok(None);
                };
                Ok(Some(Loss {
                    rows: to_u64(rows),
                    first_ms: meta_i64(conn, META_LOST_FIRST)?.unwrap_or(0),
                    last_ms: meta_i64(conn, META_LOST_LAST)?.unwrap_or(0),
                }))
            })?
            .flatten())
    }

    /// The durations of the calls of `kinds` (on `instance_id`, or on any) that
    /// this node counted since `since_ms`: the minute rows of every org plus
    /// the minute in memory.
    pub fn recent_durations(
        &self,
        kinds: &[TrafficKind],
        instance_id: Option<&str>,
        since_ms: i64,
        live: &[(StatsKey, CellSample)],
    ) -> Result<DurHist> {
        let mut durations = DurHist::new();
        self.with_conn(false, |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT instance_id, kind, dur_hist FROM traffic_stats_minute \
                 WHERE bucket_ms >= ?1 AND hist_version = ?2",
            )?;
            let mut rows = stmt.query(params![since_ms, i64::from(super::hist::HIST_VERSION)])?;
            while let Some(row) = rows.next()? {
                let instance: String = row.get(0)?;
                let kind: String = row.get(1)?;
                if instance_id.is_none_or(|wanted| wanted == instance)
                    && TrafficKind::parse(&kind).is_some_and(|k| kinds.contains(&k))
                {
                    // A damaged blob adds nothing.
                    let _ = durations.merge_blob(&row.get::<_, Vec<u8>>(2)?);
                }
            }
            Ok(())
        })?;
        for (key, sample) in live {
            if kinds.contains(&key.kind)
                && instance_id.is_none_or(|wanted| wanted == key.instance_id)
            {
                durations.merge(&sample.dur_hist);
            }
        }
        Ok(durations)
    }

    /// Hourly housekeeping, a no-op until the file exists and once per hour:
    /// folds every finished hour that has minute rows and no hour row yet into
    /// its hour row, then deletes what is past the retention settings. Call it
    /// after the dump of the minute that ends the hour.
    pub fn maintain(&self, now_ms: i64) -> Result<Maintenance> {
        let hour = floor(now_ms, HOUR_MS);
        if *self.last_maintenance_hour.lock() == Some(hour) {
            return Ok(Maintenance::default());
        }
        let settings = self.settings();
        let done = self.with_conn(false, |conn| {
            let mut report = Maintenance::default();
            report.hours_rolled = roll_up_hours(conn, floor(now_ms, MINUTE_MS))?;
            let minute_cutoff =
                now_ms - i64::from(settings.file_minute_retention_hours()) * HOUR_MS;
            let hour_cutoff = now_ms - i64::from(settings.hour_retention_days) * 24 * HOUR_MS;
            if settings.storage == StatsStorage::Postgres {
                // The buffer is shorter than the time the database was away: what
                // goes now was never shipped, and the alarm says so.
                let marker = ship_marker(conn, ShipTable::Minute)?.unwrap_or(-1);
                report.unshipped_minute_rows_dropped = conn.query_row(
                    "SELECT COUNT(*) FROM traffic_stats_minute WHERE bucket_ms > ?1 AND bucket_ms < ?2",
                    params![marker, minute_cutoff],
                    |r| r.get::<_, i64>(0),
                )? as usize;
                // Counted in the file before the rows go, so a restart in a long
                // outage does not forget that they are gone.
                if report.unshipped_minute_rows_dropped > 0 {
                    note_loss(conn, report.unshipped_minute_rows_dropped as u64, now_ms)?;
                }
            }
            report.minute_rows_deleted =
                delete_before(conn, "traffic_stats_minute", minute_cutoff)?;
            report.hour_rows_deleted = delete_before(conn, "traffic_stats_hour", hour_cutoff)?;
            Ok(report)
        })?;
        if done.is_some() {
            *self.last_maintenance_hour.lock() = Some(hour);
        }
        Ok(done.unwrap_or_default())
    }

    /// Answers `query` from this node: the file plus the minute being counted in
    /// the process-wide recorder.
    pub fn query(&self, query: &TrafficQuery) -> Result<TrafficResult> {
        self.query_at(query, now_ms(), &super::recorder::recorder().snapshot())
    }

    /// [`Self::query`] with the clock and the in-memory counters given.
    pub fn query_at(
        &self,
        query: &TrafficQuery,
        now_ms: i64,
        live: &[(StatsKey, CellSample)],
    ) -> Result<TrafficResult> {
        Ok(self.query_scoped(query, now_ms, live, Scope::All)?.0)
    }

    /// What the shared PostgreSQL history does not have yet: the rows of the file
    /// the shipper has not moved, and the minute in memory. The other half of an
    /// answer while the history is in PostgreSQL (`cluster`), with the bounds the
    /// database may be asked up to for this node: the marks and the rows are read
    /// under one lock, so adding the two counts every row once.
    pub fn query_unshipped(&self, query: &TrafficQuery) -> Result<(TrafficResult, HistoryBounds)> {
        self.query_unshipped_at(query, now_ms(), &super::recorder::recorder().snapshot())
    }

    pub fn query_unshipped_at(
        &self,
        query: &TrafficQuery,
        now_ms: i64,
        live: &[(StatsKey, CellSample)],
    ) -> Result<(TrafficResult, HistoryBounds)> {
        self.query_scoped(query, now_ms, live, Scope::Unshipped)
    }

    fn query_scoped(
        &self,
        query: &TrafficQuery,
        now_ms: i64,
        live: &[(StatsKey, CellSample)],
        scope: Scope,
    ) -> Result<(TrafficResult, HistoryBounds)> {
        if query.to_ms <= query.from_ms {
            bail!("statistics query: `to` must be after `from`");
        }
        let settings = self.settings();
        let Plan {
            source,
            from,
            to,
            width,
            with_live,
            current_minute,
            ..
        } = plan(query, settings.minute_retention_hours, now_ms);
        let mut collector = Collector::new(query, width);
        let mut bounds = HistoryBounds::default();

        self.with_conn(false, |conn| {
            // Where the database stops having rows: nothing at or before these
            // is read in the unshipped scope.
            let (minute_from, hour_from) = match scope {
                Scope::All => (i64::MIN, i64::MIN),
                Scope::Unshipped => {
                    bounds = history_bounds(conn)?;
                    (
                        ship_marker(conn, ShipTable::Minute)?.map_or(i64::MIN, |m| m + 1),
                        ship_marker(conn, ShipTable::Hour)?.map_or(i64::MIN, |m| m + 1),
                    )
                }
            };
            match source {
                TrafficSource::Minutes => {
                    read_rows(
                        conn,
                        "traffic_stats_minute",
                        query,
                        from.max(minute_from),
                        to,
                        &mut collector,
                    )?;
                }
                TrafficSource::Hours => {
                    read_rows(
                        conn,
                        "traffic_stats_hour",
                        query,
                        from.max(hour_from),
                        to,
                        &mut collector,
                    )?;
                    // Hours that are over but not folded yet exist only as minutes.
                    let last_hour: Option<i64> =
                        conn.query_row("SELECT MAX(bucket_ms) FROM traffic_stats_hour", [], |r| {
                            r.get(0)
                        })?;
                    let mut tail_from = last_hour.map_or(from, |h| from.max(h + HOUR_MS));
                    if scope == Scope::Unshipped && hour_from != i64::MIN {
                        // The database has the hours up to its mark; the minutes
                        // after the last of them are not in its hour table.
                        tail_from = tail_from.max(hour_from - 1 + HOUR_MS);
                    }
                    read_rows(
                        conn,
                        "traffic_stats_minute",
                        query,
                        tail_from,
                        to,
                        &mut collector,
                    )?;
                }
            }
            Ok(())
        })?;

        if with_live {
            for (key, sample) in live {
                if key.org_id != query.org_id || !matches_key(&query.filter, key, &self.node_id) {
                    continue;
                }
                let (row, point) =
                    collector.slots(key.kind, &key.subject, &self.node_id, current_minute);
                row.add_sample(sample);
                if let Some(point) = point {
                    point.add_sample(sample);
                }
            }
        }
        Ok((
            collector.finish(query.from_ms, query.to_ms, source, &self.node_id),
            bounds,
        ))
    }

    // -- shipping to the shared history ---------------------------------------

    /// The highest `bucket_ms` of `table` that is in the database, `None` when
    /// nothing was shipped (or the file does not exist yet).
    pub fn ship_mark(&self, table: ShipTable) -> Result<Option<i64>> {
        Ok(self
            .with_conn(false, |conn| ship_marker(conn, table))?
            .flatten())
    }

    /// The next whole buckets of `table` that were not shipped and ended before
    /// `before_ms`, up to about `max_rows` rows (always at least one bucket).
    /// `None` when there is nothing to ship.
    pub fn next_ship_batch(
        &self,
        table: ShipTable,
        before_ms: i64,
        max_rows: usize,
    ) -> Result<Option<ShipBatch>> {
        let batch = self.with_conn(false, |conn| {
            let mut after = ship_marker(conn, table)?.unwrap_or(-1);
            let mut rows: Vec<ShipRow> = Vec::new();
            let mut through = None;
            while rows.len() < max_rows {
                let next: Option<i64> = conn.query_row(
                    &format!(
                        "SELECT MIN(bucket_ms) FROM {} WHERE bucket_ms > ?1 AND bucket_ms < ?2",
                        table.table()
                    ),
                    params![after, before_ms],
                    |r| r.get(0),
                )?;
                let Some(bucket) = next else { break };
                read_bucket(conn, table, bucket, &mut rows)?;
                through = Some(bucket);
                after = bucket;
            }
            Ok(through.map(|through_ms| ShipBatch {
                table,
                rows,
                through_ms,
            }))
        })?;
        Ok(batch.flatten())
    }

    /// The database the marks belong to is `target` from now on. Marks made for
    /// another one are forgotten, so the new one is filled from the start of the
    /// file (rows it already has are left as they are); `true` then.
    pub fn bind_ship_target(&self, target: &str) -> Result<bool> {
        Ok(self
            .with_conn(true, |conn| {
                let held = meta_get(conn, META_SHIP_TARGET)?;
                if held.as_deref() == Some(target) {
                    return Ok(false);
                }
                let tx = conn.unchecked_transaction()?;
                if held.is_some() {
                    tx.execute("DELETE FROM traffic_stats_ship", [])?;
                    // The database may be one the node wrote to before: what is
                    // in the file now is not sent "for the first time".
                    for table in [ShipTable::Minute, ShipTable::Hour] {
                        let newest: Option<i64> = tx.query_row(
                            &format!("SELECT MAX(bucket_ms) FROM {}", table.table()),
                            [],
                            |r| r.get(0),
                        )?;
                        if let Some(newest) = newest {
                            meta_set(&tx, attempted_key(table), &newest.to_string())?;
                        }
                    }
                }
                meta_set(&tx, META_SHIP_TARGET, target)?;
                tx.commit()?;
                Ok(held.is_some())
            })?
            .unwrap_or(false))
    }

    /// Records that a shipment of `table` up to `through_ms` is about to be
    /// tried and returns how far one was tried before: rows at or before that
    /// may be in the database already.
    pub fn note_ship_attempt(&self, table: ShipTable, through_ms: i64) -> Result<Option<i64>> {
        Ok(self
            .with_conn(false, |conn| {
                let before = meta_i64(conn, attempted_key(table))?;
                if before.is_none_or(|b| through_ms > b) {
                    meta_set(conn, attempted_key(table), &through_ms.to_string())?;
                }
                Ok(before)
            })?
            .flatten())
    }

    /// Records that every row of `table` up to `through_ms` is in the database.
    pub fn mark_shipped(&self, table: ShipTable, through_ms: i64) -> Result<()> {
        self.with_conn(false, |conn| {
            conn.execute(
                "INSERT INTO traffic_stats_ship (tbl, shipped_through_ms, updated_at_ms) \
                 VALUES (?1, ?2, ?3) ON CONFLICT(tbl) DO UPDATE SET \
                 shipped_through_ms = MAX(shipped_through_ms, excluded.shipped_through_ms), \
                 updated_at_ms = excluded.updated_at_ms",
                params![table.as_str(), through_ms, now_ms()],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// How many rows of `table` ended before `before_ms` and are not in the
    /// database yet: the backlog the status shows.
    pub fn ship_backlog(&self, table: ShipTable, before_ms: i64) -> Result<u64> {
        Ok(self
            .with_conn(false, |conn| {
                let marker = ship_marker(conn, table)?.unwrap_or(-1);
                let count: i64 = conn.query_row(
                    &format!(
                        "SELECT COUNT(*) FROM {} WHERE bucket_ms > ?1 AND bucket_ms < ?2",
                        table.table()
                    ),
                    params![marker, before_ms],
                    |r| r.get(0),
                )?;
                Ok(to_u64(count))
            })?
            .unwrap_or(0))
    }
}

/// Which rows a local answer is made of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// The file and the minute in memory.
    All,
    /// Only what the shared history does not hold yet.
    Unshipped,
}

/// The two tables the shipper moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShipTable {
    Minute,
    Hour,
}

impl ShipTable {
    pub fn as_str(self) -> &'static str {
        match self {
            ShipTable::Minute => "minute",
            ShipTable::Hour => "hour",
        }
    }

    /// The step of the table's `bucket_ms`.
    pub fn step_ms(self) -> i64 {
        match self {
            ShipTable::Minute => MINUTE_MS,
            ShipTable::Hour => HOUR_MS,
        }
    }

    fn table(self) -> &'static str {
        match self {
            ShipTable::Minute => "traffic_stats_minute",
            ShipTable::Hour => "traffic_stats_hour",
        }
    }
}

/// One stored row, as the shipper hands it to the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipRow {
    pub org_id: String,
    pub instance_id: String,
    pub kind: String,
    pub subject: String,
    pub node_id: String,
    pub bucket_ms: i64,
    pub calls: i64,
    pub records: i64,
    pub errors: i64,
    pub bytes: i64,
    pub size_max: i64,
    pub dur_sum_us: i64,
    pub dur_max_us: i64,
    pub size_hist: Vec<u8>,
    pub dur_hist: Vec<u8>,
    pub hist_version: i64,
}

/// Whole buckets of one table; `through_ms` is the last of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipBatch {
    pub table: ShipTable,
    pub rows: Vec<ShipRow>,
    pub through_ms: i64,
}

fn ship_marker(conn: &Connection, table: ShipTable) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT shipped_through_ms FROM traffic_stats_ship WHERE tbl = ?1",
            params![table.as_str()],
            |r| r.get(0),
        )
        .optional()?)
}

fn note_loss(conn: &Connection, rows: u64, now_ms: i64) -> Result<()> {
    let total = to_u64(meta_i64(conn, META_LOST_ROWS)?.unwrap_or(0)).saturating_add(rows);
    meta_set(conn, META_LOST_ROWS, &to_i64(total).to_string())?;
    if meta_i64(conn, META_LOST_FIRST)?.is_none() {
        meta_set(conn, META_LOST_FIRST, &now_ms.to_string())?;
    }
    meta_set(conn, META_LOST_LAST, &now_ms.to_string())?;
    Ok(())
}

/// How far the shared history may be asked for this node's rows: up to the mark
/// of each table, or, where nothing was shipped to the bound database yet, up to
/// where the file begins.
fn history_bounds(conn: &Connection) -> Result<HistoryBounds> {
    let first = |table: &str| -> Result<Option<i64>> {
        Ok(
            conn.query_row(&format!("SELECT MIN(bucket_ms) FROM {table}"), [], |r| {
                r.get(0)
            })?,
        )
    };
    let first_minute = first("traffic_stats_minute")?;
    let minute_ms = match ship_marker(conn, ShipTable::Minute)? {
        Some(mark) => Some(mark),
        None => first_minute.map(|m| m - 1),
    };
    let hour_ms = match ship_marker(conn, ShipTable::Hour)? {
        Some(mark) => Some(mark),
        None => [
            first("traffic_stats_hour")?,
            first_minute.map(|m| floor(m, HOUR_MS)),
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|h| h - 1),
    };
    Ok(HistoryBounds { minute_ms, hour_ms })
}

fn read_bucket(
    conn: &Connection,
    table: ShipTable,
    bucket_ms: i64,
    out: &mut Vec<ShipRow>,
) -> Result<()> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT org_id, instance_id, kind, subject, node_id, {SELECT_VALUES} FROM {} \
         WHERE bucket_ms = ?1",
        table.table()
    ))?;
    let mut rows = stmt.query(params![bucket_ms])?;
    while let Some(row) = rows.next()? {
        let stored = StoredRow::read(row, 5)?;
        out.push(ShipRow {
            org_id: row.get(0)?,
            instance_id: row.get(1)?,
            kind: row.get(2)?,
            subject: row.get(3)?,
            node_id: row.get(4)?,
            bucket_ms,
            calls: stored.calls,
            records: stored.records,
            errors: stored.errors,
            bytes: stored.bytes,
            size_max: stored.size_max,
            dur_sum_us: stored.dur_sum_us,
            dur_max_us: stored.dur_max_us,
            size_hist: stored.size_hist,
            dur_hist: stored.dur_hist,
            hist_version: stored.hist_version,
        });
    }
    Ok(())
}

fn read_rows(
    conn: &Connection,
    table: &str,
    query: &TrafficQuery,
    from: i64,
    to: i64,
    collector: &mut Collector,
) -> Result<()> {
    if from >= to {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT instance_id, kind, subject, node_id, bucket_ms, {SELECT_VALUES} FROM {table} \
         WHERE org_id = ?1 AND bucket_ms >= ?2 AND bucket_ms < ?3"
    ))?;
    let mut rows = stmt.query(params![query.org_id, from, to])?;
    while let Some(row) = rows.next()? {
        let instance_id: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let subject: String = row.get(2)?;
        let node_id: String = row.get(3)?;
        let bucket_ms: i64 = row.get(4)?;
        let Some(kind) = TrafficKind::parse(&kind) else {
            continue;
        };
        if !query.filter.matches(kind, &instance_id, &subject, &node_id) {
            continue;
        }
        let stored = StoredRow::read(row, 5)?;
        let (acc_row, acc_point) = collector.slots(kind, &subject, &node_id, bucket_ms);
        acc_row.add_stored(&stored);
        if let Some(acc_point) = acc_point {
            acc_point.add_stored(&stored);
        }
    }
    Ok(())
}

/// Folds every finished hour (its end at or before `now_minute`) that has minute
/// rows and no hour row into hour rows. One transaction per hour.
fn roll_up_hours(conn: &Connection, now_minute: i64) -> Result<usize> {
    let mut hours: Vec<i64> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT (bucket_ms / ?1) * ?1 FROM traffic_stats_minute WHERE bucket_ms < ?2",
        )?;
        let found = stmt
            .query_map(params![HOUR_MS, floor(now_minute, HOUR_MS)], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        found
    };
    hours.sort_unstable();
    let mut rolled = 0;
    for hour in hours {
        if hour + HOUR_MS > now_minute {
            continue;
        }
        let present: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM traffic_stats_hour WHERE bucket_ms = ?1)",
            params![hour],
            |r| r.get(0),
        )?;
        if present {
            continue;
        }
        let tx = conn.unchecked_transaction()?;
        let mut groups: BTreeMap<RowKey, Acc> = BTreeMap::new();
        {
            let mut stmt = tx.prepare(&format!(
                "SELECT org_id, instance_id, kind, subject, node_id, {SELECT_VALUES} \
                 FROM traffic_stats_minute WHERE bucket_ms >= ?1 AND bucket_ms < ?2"
            ))?;
            let mut rows = stmt.query(params![hour, hour + HOUR_MS])?;
            while let Some(row) = rows.next()? {
                let key = RowKey {
                    org_id: row.get(0)?,
                    instance_id: row.get(1)?,
                    kind: row.get(2)?,
                    subject: row.get(3)?,
                    node_id: row.get(4)?,
                };
                groups
                    .entry(key)
                    .or_default()
                    .add_stored(&StoredRow::read(row, 5)?);
            }
        }
        for (key, acc) in groups {
            write_row(&tx, "traffic_stats_hour", &key, hour, acc)?;
        }
        tx.commit()?;
        rolled += 1;
    }
    Ok(rolled)
}

/// Deletes rows older than `cutoff_ms`, a day of them per statement so a large
/// backlog (a retention that was just shortened) never makes one huge transaction.
fn delete_before(conn: &Connection, table: &str, cutoff_ms: i64) -> Result<usize> {
    let mut deleted = 0;
    loop {
        let oldest: Option<i64> =
            conn.query_row(&format!("SELECT MIN(bucket_ms) FROM {table}"), [], |r| {
                r.get(0)
            })?;
        let Some(oldest) = oldest.filter(|oldest| *oldest < cutoff_ms) else {
            return Ok(deleted);
        };
        let upto = cutoff_ms.min(oldest + 24 * HOUR_MS);
        deleted += conn.execute(
            &format!("DELETE FROM {table} WHERE bucket_ms < ?1"),
            params![upto],
        )?;
    }
}

#[cfg(test)]
mod tests {
    use super::super::query::{SeriesKey, TrafficFilter};
    use super::super::recorder::TrafficRecorder;
    use super::*;

    const ORG: &str = "org-a";
    /// An hour boundary.
    const H: i64 = 1_700_000_000_000 / HOUR_MS * HOUR_MS;

    fn store(dir: &tempfile::TempDir) -> StatsStore {
        StatsStore::new(dir.path().join(FILE_NAME), "node-1".to_string())
    }

    fn query(from_ms: i64, to_ms: i64) -> TrafficQuery {
        TrafficQuery {
            org_id: ORG.to_string(),
            filter: TrafficFilter::default(),
            from_ms,
            to_ms,
            resolution_ms: None,
            per_node: false,
            series_keys: Vec::new(),
        }
    }

    /// `calls` timed calls of `bytes` bytes each on one publish key.
    fn record(rec: &TrafficRecorder, topic: &str, calls: u64, bytes: u64, dur_us: u64) {
        let cell = rec.cell(TrafficKind::Publish, "inst", ORG, topic);
        for _ in 0..calls {
            cell.record_size(bytes);
            cell.record_call(1, bytes, Some(dur_us), false);
        }
    }

    #[test]
    fn a_fresh_file_is_at_the_newest_schema_and_reopening_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        assert!(
            !store.path().exists(),
            "the file appears with the first dump"
        );
        let rec = TrafficRecorder::standalone();
        record(&rec, "t", 1, 10, 100);
        store.dump(&rec.drain(), H).unwrap();
        assert!(store.path().exists());

        for _ in 0..2 {
            let conn = open_file(store.path()).unwrap();
            let (newest, applied): (i64, i64) = conn
                .query_row(
                    "SELECT MAX(version), COUNT(*) FROM app_schema_version",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(newest, SCHEMA_VERSION);
            assert_eq!(applied, STEPS.len() as i64);
            assert_eq!(STEPS.last().unwrap().0, SCHEMA_VERSION);
            for table in ["traffic_stats_minute", "traffic_stats_hour"] {
                conn.prepare(&format!("SELECT hist_version FROM {table}"))
                    .unwrap();
            }
        }
    }

    #[test]
    fn folding_minutes_into_an_hour_keeps_sums_maxima_and_histograms() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        // Three minutes of one key with different sizes and times.
        for (minute, (calls, bytes, dur_us)) in [(5, 100, 1_000), (3, 4_000, 20_000), (2, 70, 300)]
            .into_iter()
            .enumerate()
        {
            record(&rec, "t", calls, bytes, dur_us);
            store
                .dump(&rec.drain(), H + minute as i64 * MINUTE_MS)
                .unwrap();
        }
        let now = H + HOUR_MS + 5_000;
        let range = (H, H + HOUR_MS);
        let from_minutes = store.query_at(&query(range.0, range.1), now, &[]).unwrap();
        assert_eq!(from_minutes.source, TrafficSource::Minutes);

        let report = store.maintain(now).unwrap();
        assert_eq!(report.hours_rolled, 1);
        // A range over 48 h is answered from the hour rows.
        let from_hours = store
            .query_at(&query(H - 50 * HOUR_MS, range.1), now, &[])
            .unwrap();
        assert_eq!(from_hours.source, TrafficSource::Hours);

        assert_eq!(from_minutes.rows.len(), 1);
        assert_eq!(from_hours.rows, from_minutes.rows);
        let totals = &from_hours.rows[0].totals;
        assert_eq!(
            (totals.calls, totals.records, totals.bytes),
            (10, 10, 5 * 100 + 3 * 4_000 + 2 * 70)
        );
        assert_eq!((totals.size_max, totals.dur_max_us), (4_000, 20_000));
        assert_eq!(totals.dur_sum_us, 5 * 1_000 + 3 * 20_000 + 2 * 300);
        assert_eq!(totals.dur_hist().total(), 10);
        assert_eq!(totals.size_hist().total(), 10);
        // The 8th of 10 calls sorted by time is one of the 20 ms calls.
        assert!(totals.dur_percentile_us(0.9) > 15_000);
        assert!(totals.dur_percentile_us(0.2) < 1_200);
    }

    #[test]
    fn dumps_of_two_minutes_plus_the_live_minute_match_the_recorder() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        let t0 = H + 10 * MINUTE_MS;

        record(&rec, "t", 4, 200, 1_000);
        // One call of a long-poll pull has no duration.
        let pull = rec.cell(
            TrafficKind::Fetch,
            "inst",
            ORG,
            &super::super::subject(&["t", "g"]),
        );
        pull.record_size(50);
        pull.record_call(1, 50, None, false);
        store.dump(&rec.drain(), t0).unwrap();

        record(&rec, "t", 6, 300, 5_000);
        store.dump(&rec.drain(), t0 + MINUTE_MS).unwrap();

        // The third minute is still being counted.
        record(&rec, "t", 2, 500, 9_000);
        let live = rec.snapshot();
        let now = t0 + 2 * MINUTE_MS + 20_000;
        let mut question = query(t0, now);
        question.series_keys = vec![SeriesKey {
            kind: TrafficKind::Publish,
            subject: vec!["t".to_string()],
        }];
        let result = store.query_at(&question, now, &live).unwrap();

        let find = |kind, subject: &[&str]| {
            result
                .rows
                .iter()
                .find(|row| row.kind == kind && row.subject == subject)
                .map(|row| &row.totals)
                .unwrap()
        };
        let publish = find(TrafficKind::Publish, &["t"]);
        assert_eq!(publish.calls, 12);
        assert_eq!(publish.bytes, 4 * 200 + 6 * 300 + 2 * 500);
        assert_eq!(publish.dur_sum_us, 4 * 1_000 + 6 * 5_000 + 2 * 9_000);
        assert_eq!(publish.dur_max_us, 9_000);
        assert_eq!(publish.avg_dur_us(), Some(52_000.0 / 12.0));
        // The mean divides by timed calls: the untimed pull read does not count.
        let fetch = find(TrafficKind::Fetch, &["t", "g"]);
        assert_eq!((fetch.calls, fetch.avg_dur_us()), (1, None));

        assert_eq!(result.series.len(), 3);
        let per_minute: Vec<u64> = result.series.iter().map(|p| p.totals.calls).collect();
        assert_eq!(per_minute, vec![4, 6, 2]);
        assert!(result.series.len() as i64 <= super::super::query::MAX_POINTS);

        // What the recorder counted in all: the dumps and the live minute add up.
        let total_calls: u64 = result.rows.iter().map(|r| r.totals.calls).sum();
        assert_eq!(total_calls, 4 + 1 + 6 + 2);
    }

    /// A sealed minute may have been shipped already: what is dumped for it later
    /// goes to the first open minute, and nothing is lost or counted twice.
    #[test]
    fn a_late_dump_of_a_closed_minute_is_counted_in_the_first_open_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        record(&rec, "t", 3, 10, 100);
        store.dump(&rec.drain(), H).unwrap();
        store.seal(H).unwrap();
        record(&rec, "t", 2, 10, 100);
        let late = store.dump(&rec.drain(), H).unwrap();
        assert_eq!(late.late_rows, 1);
        let calls = |minute: i64| -> u64 {
            let result = store
                .query_at(&query(minute, minute + MINUTE_MS), H + HOUR_MS, &[])
                .unwrap();
            result.rows.iter().map(|r| r.totals.calls).sum()
        };
        assert_eq!((calls(H), calls(H + MINUTE_MS)), (3, 2));
    }

    /// With the history in PostgreSQL, minutes the file has to drop before they
    /// were shipped are counted for good and their hours stay.
    #[test]
    fn minutes_dropped_unshipped_are_counted_and_their_hour_survives() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        store.set_settings(TrafficSettings {
            storage: StatsStorage::Postgres,
            ..TrafficSettings::default()
        });
        let rec = TrafficRecorder::standalone();
        record(&rec, "t", 3, 10, 100);
        store.dump(&rec.drain(), H).unwrap();
        let later = H + 60 * HOUR_MS;
        let report = store.maintain(later).unwrap();
        assert_eq!(report.unshipped_minute_rows_dropped, 1);
        let reopened = self::store(&dir);
        assert_eq!(reopened.loss().unwrap().unwrap().rows, 1);
        let hours = reopened
            .query_at(&query(H - 50 * HOUR_MS, H + HOUR_MS), later, &[])
            .unwrap();
        assert_eq!(hours.rows[0].totals.calls, 3);
    }
}
