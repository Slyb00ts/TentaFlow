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

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use parking_lot::{Mutex, RwLock};
use rusqlite::{params, Connection, OptionalExtension};

use crate::addon::app_db;

use super::hist::DurHist;
use super::query::{
    matches_key, plan, Acc, Collector, HistoryBounds, Plan, TrafficQuery, TrafficResult,
    TrafficSource, HOUR_MS, MINUTE_MS,
};
use super::recorder::{CellSample, StatsKey, TrafficKind, TrafficRecorder};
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
///
/// Step 4: the rows move to `traffic_minute` and `traffic_hour`. A flow or step
/// row is now bound to the topics of the definition that ran (the third part
/// of its subject), and who may see it depends on that binding. Builds before
/// this step read `traffic_stats_*` by name and never check the version of the
/// file, so under the old names they would show such rows by the flow as it
/// is now; under the new names they find no table and read nothing. Rows of
/// the older layout move along: a flow or step row without a binding is shown
/// to an org admin who reads every topic only, the other kinds are unchanged.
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
),
(
    4,
    "ALTER TABLE traffic_stats_minute RENAME TO traffic_minute;
    ALTER TABLE traffic_stats_hour RENAME TO traffic_hour;",
)];

/// The version a fresh file ends at.
pub const SCHEMA_VERSION: i64 = 4;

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

/// Minutes whose write failed and are tried again with the next dump; older
/// ones are dropped, so a file that cannot be written does not grow memory.
pub const MAX_PENDING_MINUTES: usize = 5;

/// Counters drained from the recorder, by the minute they belong to.
type Drained = Vec<(i64, Vec<(StatsKey, CellSample)>)>;

/// The statistics of a deleted topic: what was counted under its name before the
/// topic that has the name now was made. The numbers are not split by topic
/// incarnation, so the bucket in which the name changed hands holds both topics
/// and stays with the one that has the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopicRows<'a> {
    pub instance_id: &'a str,
    pub org_id: &'a str,
    pub topic: &'a str,
    /// When the topic that has the name now was made; `None` when this node
    /// knows of none, so it never counted one and all its own rows go.
    pub before_ms: Option<i64>,
    /// When the topic was deleted. In the history the nodes share, this bounds
    /// what goes of the others' rows while `before_ms` is `None`: one of them may
    /// have made the topic again already and be counting it.
    pub deleted_at_ms: i64,
}

impl TopicRows<'_> {
    /// Whether the key counts calls of the topic itself.
    fn counts(&self, key: &StatsKey) -> bool {
        matches!(
            key.kind,
            TrafficKind::Publish | TrafficKind::Consume | TrafficKind::Fetch
        ) && key.org_id == self.org_id
            && key.instance_id == self.instance_id
            && key.subject.split(super::SUBJECT_SEP).next() == Some(self.topic)
    }

    /// The subject of a flow or step row bound to the topic, without the
    /// binding: who may read the topic that has the name now must not see the
    /// runs that read the deleted one. An unbound row is shown to an
    /// administrator who reads every topic only.
    pub(super) fn unbound<'s>(&self, kind: TrafficKind, subject: &'s str) -> Option<&'s str> {
        let unbound = super::without_binding(kind, subject)?;
        let binding = &subject[unbound.len() + super::SUBJECT_SEP.len_utf8()..];
        super::binding_refs(binding)?
            .iter()
            .any(|(instance, topic)| instance == self.instance_id && topic == self.topic)
            .then_some(unbound)
    }

    /// Whether the minute ended before the topic that has the name now was made.
    fn covers(&self, minute_ms: i64) -> bool {
        self.before_ms
            .is_none_or(|before| minute_ms + MINUTE_MS <= before)
    }

    /// The last bucket of `step_ms` that goes from the shared history: `(of the
    /// rows this node wrote, of the rows any node wrote)`.
    pub(super) fn last_shared_buckets(&self, step_ms: i64) -> (i64, i64) {
        let own = self.before_ms.map_or(i64::MAX, |before| before - step_ms);
        let any = self.before_ms.unwrap_or(self.deleted_at_ms) - step_ms;
        (own, any)
    }
}

/// What [`StatsStore::dump_recorder`] did.
#[derive(Debug, Default)]
pub struct DumpOutcome {
    /// The minutes written, with what each write reported.
    pub written: Vec<(i64, Dumped)>,
    /// Minutes given up on (their writes failed too long), with their rows.
    pub dropped: Vec<(i64, usize)>,
    /// Why the writing stopped; what was not written is still pending.
    pub error: Option<anyhow::Error>,
}

/// The minute rows the retention removed before they reached the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loss {
    pub rows: u64,
    pub first_ms: i64,
    pub last_ms: i64,
}

/// Brings a statistics file up to date. Idempotent. A file a newer build
/// wrote is refused, not read: its rows may follow rules this build does not
/// know. Asked again once the steps ran: a newer build that moved the file
/// while this one waited for the write lock leaves this one's steps skipped,
/// not refused.
pub fn migrate(conn: &Connection) -> Result<()> {
    refuse_newer(conn)?;
    let steps: Vec<(i64, String)> = STEPS
        .iter()
        .map(|(version, sql)| (*version, sql.replace("@COLUMNS@", ROW_COLUMNS)))
        .collect();
    let steps: Vec<(i64, &str)> = steps.iter().map(|(v, s)| (*v, s.as_str())).collect();
    app_db::run_versioned_migrations(conn, SCHEMA_APP, &steps)?;
    refuse_newer(conn)
}

fn refuse_newer(conn: &Connection) -> Result<()> {
    let versioned: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'app_schema_version')",
        [],
        |row| row.get(0),
    )?;
    if versioned {
        let written_by: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM app_schema_version",
            [],
            |row| row.get(0),
        )?;
        if written_by > SCHEMA_VERSION {
            bail!(
                "the statistics file was written by a newer build (layout {written_by}, this build knows {SCHEMA_VERSION})"
            );
        }
    }
    Ok(())
}

pub(crate) fn open_file(path: &Path) -> Result<Connection> {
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

/// Removes from `table` the rows of a deleted topic and takes it out of the
/// binding of the flow and step rows that name it.
fn erase_topic_rows(conn: &Connection, table: &str, rows: &TopicRows<'_>) -> Result<u64> {
    // The end of what goes: minutes that ended before the name changed hands.
    let before = rows
        .before_ms
        .map_or(i64::MAX, |before| floor(before, MINUTE_MS));
    const OF_THE_TOPIC: &str = "org_id = ?1 AND instance_id = ?2 \
         AND kind IN ('publish', 'consume', 'fetch') \
         AND (subject = ?3 OR substr(subject, 1, length(?3) + 1) = ?3 || char(31))";
    // The hour in which the name changed hands holds both topics in one row.
    // Its minutes tell them apart, as far as the file still has them.
    let shared_hour = (table == "traffic_hour")
        .then(|| floor(before, HOUR_MS))
        .filter(|hour| rows.before_ms.is_some() && *hour < before);
    let mut shared: Vec<RowKey> = Vec::new();
    if let Some(hour) = shared_hour {
        shared = conn
            .prepare(&format!(
                "SELECT kind, subject, node_id FROM {table} WHERE {OF_THE_TOPIC} AND bucket_ms = ?4"
            ))?
            .query_map(
                params![rows.org_id, rows.instance_id, rows.topic, hour],
                |r| {
                    Ok(RowKey {
                        org_id: rows.org_id.to_string(),
                        instance_id: rows.instance_id.to_string(),
                        kind: r.get(0)?,
                        subject: r.get(1)?,
                        node_id: r.get(2)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?;
    }
    let mut erased = conn.execute(
        &format!("DELETE FROM {table} WHERE {OF_THE_TOPIC} AND bucket_ms < ?4"),
        params![rows.org_id, rows.instance_id, rows.topic, before],
    )?;
    for (key, hour) in shared.iter().zip(shared_hour.iter().cycle()) {
        let mut acc = Acc::default();
        let mut left = 0;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {SELECT_VALUES} FROM traffic_minute WHERE org_id = ?1 AND instance_id = ?2 \
             AND kind = ?3 AND subject = ?4 AND node_id = ?5 AND bucket_ms >= ?6 AND bucket_ms < ?7"
        ))?;
        let mut minutes = stmt.query(params![
            key.org_id,
            key.instance_id,
            key.kind,
            key.subject,
            key.node_id,
            hour,
            hour + HOUR_MS
        ])?;
        while let Some(row) = minutes.next()? {
            acc.add_stored(&StoredRow::read(row, 0)?);
            left += 1;
        }
        if left > 0 {
            write_row(conn, table, key, *hour, acc)?;
            erased = erased.saturating_sub(1);
        }
    }
    let bound: Vec<(String, String)> = conn
        .prepare(&format!(
            "SELECT DISTINCT kind, subject FROM {table} \
             WHERE org_id = ?1 AND kind IN ('flow', 'step') AND bucket_ms < ?2"
        ))?
        .query_map(params![rows.org_id, before], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (kind, subject) in bound {
        let Some(unbound) = TrafficKind::parse(&kind).and_then(|kind| rows.unbound(kind, &subject))
        else {
            continue;
        };
        let moved: Vec<(String, String, i64, StoredRow)> = conn
            .prepare_cached(&format!(
                "SELECT instance_id, node_id, bucket_ms, {SELECT_VALUES} FROM {table} \
                 WHERE org_id = ?1 AND kind = ?2 AND subject = ?3 AND bucket_ms < ?4"
            ))?
            .query_map(params![rows.org_id, kind, subject, before], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, StoredRow::read(r, 3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for (instance_id, node_id, bucket_ms, row) in moved {
            let key = RowKey {
                org_id: rows.org_id.to_string(),
                instance_id,
                kind: kind.clone(),
                subject: unbound.to_string(),
                node_id,
            };
            let mut acc = Acc::default();
            acc.add_stored(&row);
            if let Some(held) = existing_row(conn, table, &key, bucket_ms)? {
                acc.add_stored(&held);
            }
            write_row(conn, table, &key, bucket_ms, acc)?;
        }
        conn.execute(
            &format!(
                "DELETE FROM {table} \
                 WHERE org_id = ?1 AND kind = ?2 AND subject = ?3 AND bucket_ms < ?4"
            ),
            params![rows.org_id, kind, subject, before],
        )?;
    }
    Ok(erased as u64)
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
    /// Held for writing while counters move from the recorder into the file
    /// (drain, pending, write), for reading while a query reads the recorder,
    /// the pending minutes and the file: a call is then in exactly one of the
    /// three, never in two and never in none.
    gate: RwLock<()>,
    /// Drained minutes whose write failed; every read counts them too.
    pending: Mutex<Drained>,
    /// Organizations that are deleted: what their flows still count is not kept.
    deleted_orgs: Mutex<HashSet<String>>,
    /// Held while a batch of rows goes to the shared history (from its read out
    /// of the file to its mark) and while rows are erased there, so a batch read
    /// before an erasure cannot bring the rows back after it.
    shipping: tokio::sync::Mutex<()>,
    #[cfg(test)]
    hooks: Hooks,
}

/// Places a test stops a dump or a query at, to run the other one there.
#[cfg(test)]
#[derive(Default)]
struct Hooks {
    after_drain: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    after_snapshot: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[cfg(test)]
fn run_hook(hook: &Mutex<Option<Box<dyn FnOnce() + Send>>>) {
    let hook = hook.lock().take();
    if let Some(hook) = hook {
        hook();
    }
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
            gate: RwLock::new(()),
            pending: Mutex::new(Vec::new()),
            deleted_orgs: Mutex::new(HashSet::new()),
            shipping: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            hooks: Hooks::default(),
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
            Ok((count("traffic_minute")?, count("traffic_hour")?))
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
                tx.query_row("SELECT MAX(bucket_ms) FROM traffic_hour", [], |r| r.get(0))?;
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
                if let Some(old) = existing_row(&tx, "traffic_minute", &row_key, target)? {
                    acc.add_stored(&old);
                }
                write_row(&tx, "traffic_minute", &row_key, target, acc)?;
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

    /// Drains `recorder` as the minute starting at `bucket_ms` and writes it,
    /// with every minute still pending before it, oldest first. A minute whose
    /// write fails stays pending (still counted by every read) and is tried
    /// again by the next call; past [`MAX_PENDING_MINUTES`] the oldest are given
    /// up on. Done under the gate, so no read sees a call twice or not at all.
    pub fn dump_recorder(&self, recorder: &TrafficRecorder, bucket_ms: i64) -> DumpOutcome {
        let _moving = self.gate.write();
        let mut drained = recorder.drain();
        {
            let deleted = self.deleted_orgs.lock();
            if !deleted.is_empty() {
                drained.retain(|(key, _)| !deleted.contains(&key.org_id));
            }
        }
        #[cfg(test)]
        run_hook(&self.hooks.after_drain);
        let mut pending = self.pending.lock();
        if !drained.is_empty() {
            pending.push((bucket_ms, drained));
        }
        let mut outcome = DumpOutcome::default();
        while pending.len() > MAX_PENDING_MINUTES {
            let (minute, samples) = pending.remove(0);
            outcome.dropped.push((minute, samples.len()));
        }
        while let Some((minute, samples)) = pending.first() {
            match self.dump(samples, *minute) {
                Ok(dumped) => {
                    outcome.written.push((*minute, dumped));
                    pending.remove(0);
                }
                Err(e) => {
                    outcome.error = Some(e);
                    break;
                }
            }
        }
        outcome
    }

    /// Which organizations are deleted, as the node knows it now.
    pub fn set_deleted_orgs(&self, orgs: Vec<String>) {
        *self.deleted_orgs.lock() = orgs.into_iter().collect();
    }

    /// Keeps batches of rows from being sent to the shared history until the
    /// guard is dropped.
    pub async fn hold_shipping(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.shipping.lock().await
    }

    /// Removes the statistics of a deleted topic from this node: the minute in
    /// `recorder`, the minutes not yet written and the file. Rows of the topic
    /// that has the name now stay. Safe to repeat.
    pub fn erase_topic(
        &self,
        recorder: &TrafficRecorder,
        rows: &TopicRows<'_>,
        now_ms: i64,
    ) -> Result<u64> {
        let _moving = self.gate.write();
        let this_minute = floor(now_ms, MINUTE_MS);
        let split = |samples: Vec<(StatsKey, CellSample)>| -> Vec<(StatsKey, CellSample)> {
            samples
                .into_iter()
                .filter(|(key, _)| !rows.counts(key))
                .map(|(mut key, sample)| {
                    if key.org_id == rows.org_id {
                        if let Some(unbound) = rows.unbound(key.kind, &key.subject) {
                            key.subject = unbound.to_string();
                        }
                    }
                    (key, sample)
                })
                .collect()
        };
        {
            let mut pending = self.pending.lock();
            for (minute, samples) in pending.iter_mut() {
                if rows.covers(*minute) {
                    *samples = split(std::mem::take(samples));
                }
            }
            if rows.covers(this_minute) {
                let taken = recorder.take_where(|key| {
                    key.org_id == rows.org_id
                        && (rows.counts(key) || rows.unbound(key.kind, &key.subject).is_some())
                });
                let kept = split(taken);
                if !kept.is_empty() {
                    pending.push((this_minute, kept));
                }
            }
        }
        let erased = self.with_conn(false, |conn| {
            let tx = conn.unchecked_transaction()?;
            let mut erased = 0;
            for table in ["traffic_minute", "traffic_hour"] {
                erased += erase_topic_rows(&tx, table, rows)?;
            }
            tx.commit()?;
            Ok(erased)
        })?;
        Ok(erased.unwrap_or(0))
    }

    /// Removes everything counted for `org_id` from this node, on every
    /// instance, and keeps nothing it still counts. Safe to repeat.
    pub fn erase_org(&self, recorder: &TrafficRecorder, org_id: &str) -> Result<u64> {
        let _moving = self.gate.write();
        self.deleted_orgs.lock().insert(org_id.to_string());
        recorder.take_where(|key| key.org_id == org_id);
        for (_, samples) in self.pending.lock().iter_mut() {
            samples.retain(|(key, _)| key.org_id != org_id);
        }
        let erased = self.with_conn(false, |conn| {
            let tx = conn.unchecked_transaction()?;
            let mut erased = 0;
            for table in ["traffic_minute", "traffic_hour"] {
                erased += tx.execute(
                    &format!("DELETE FROM {table} WHERE org_id = ?1"),
                    params![org_id],
                )?;
            }
            tx.commit()?;
            Ok(erased as u64)
        })?;
        Ok(erased.unwrap_or(0))
    }

    /// How many rows of the file belong to `org_id`.
    pub fn org_rows(&self, org_id: &str) -> Result<u64> {
        Ok(self
            .with_conn(false, |conn| {
                let mut rows = 0;
                for table in ["traffic_minute", "traffic_hour"] {
                    rows += conn.query_row(
                        &format!("SELECT COUNT(*) FROM {table} WHERE org_id = ?1"),
                        params![org_id],
                        |r| r.get::<_, i64>(0),
                    )?;
                }
                Ok(to_u64(rows))
            })?
            .unwrap_or(0))
    }

    /// Whether drained minutes are still waiting to be written.
    pub fn has_pending(&self) -> bool {
        !self.pending.lock().is_empty()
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
    /// the minutes in memory (`recorder` and the pending ones), read as one.
    pub fn recent_durations(
        &self,
        kinds: &[TrafficKind],
        instance_id: Option<&str>,
        since_ms: i64,
        recorder: &TrafficRecorder,
    ) -> Result<DurHist> {
        let _reading = self.gate.read();
        let mut live = recorder.snapshot();
        live.extend(
            self.pending
                .lock()
                .iter()
                .filter(|(minute, _)| *minute >= since_ms)
                .flat_map(|(_, samples)| samples.iter().cloned()),
        );
        let mut durations = DurHist::new();
        self.with_conn(false, |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT instance_id, kind, dur_hist FROM traffic_minute \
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
        for (key, sample) in &live {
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
                // goes now was never shipped, and the alarm says so. Counted in
                // the file in the transaction that deletes those rows, so a
                // restart in a long outage does not forget that they are gone,
                // and a failure before the delete does not count them twice.
                let tx = conn.unchecked_transaction()?;
                let marker = ship_marker(&tx, ShipTable::Minute)?.unwrap_or(-1);
                report.unshipped_minute_rows_dropped = tx.execute(
                    "DELETE FROM traffic_minute WHERE bucket_ms > ?1 AND bucket_ms < ?2",
                    params![marker, minute_cutoff],
                )?;
                if report.unshipped_minute_rows_dropped > 0 {
                    note_loss(&tx, report.unshipped_minute_rows_dropped as u64, now_ms)?;
                }
                tx.commit()?;
            }
            report.minute_rows_deleted = report.unshipped_minute_rows_dropped
                + delete_before(conn, "traffic_minute", minute_cutoff)?;
            report.hour_rows_deleted = delete_before(conn, "traffic_hour", hour_cutoff)?;
            Ok(report)
        })?;
        if done.is_some() {
            *self.last_maintenance_hour.lock() = Some(hour);
        }
        Ok(done.unwrap_or_default())
    }

    /// Answers `query` from this node: the file plus the minutes in memory
    /// (being counted in the process-wide recorder, or drained and not written).
    pub fn query(&self, query: &TrafficQuery) -> Result<TrafficResult> {
        Ok(self
            .read_live(query, Scope::All, super::recorder::recorder(), now_ms())?
            .0)
    }

    /// [`Self::query`] with the clock and the in-memory counters given.
    pub fn query_at(
        &self,
        query: &TrafficQuery,
        now_ms: i64,
        live: &[(StatsKey, CellSample)],
    ) -> Result<TrafficResult> {
        Ok(self.query_scoped(query, now_ms, live, &[], Scope::All)?.0)
    }

    /// What the shared PostgreSQL history does not have yet: the rows of the file
    /// the shipper has not moved, and the minutes in memory. The other half of an
    /// answer while the history is in PostgreSQL (`cluster`), with the bounds the
    /// database may be asked up to for this node: the marks and the rows are read
    /// under one lock, so adding the two counts every row once.
    pub fn query_unshipped(&self, query: &TrafficQuery) -> Result<(TrafficResult, HistoryBounds)> {
        self.read_live(
            query,
            Scope::Unshipped,
            super::recorder::recorder(),
            now_ms(),
        )
    }

    pub fn query_unshipped_at(
        &self,
        query: &TrafficQuery,
        now_ms: i64,
        live: &[(StatsKey, CellSample)],
    ) -> Result<(TrafficResult, HistoryBounds)> {
        self.query_scoped(query, now_ms, live, &[], Scope::Unshipped)
    }

    /// Reads `recorder`, the pending minutes and the file under the gate, so a
    /// dump cannot move a call from one to another in between.
    fn read_live(
        &self,
        query: &TrafficQuery,
        scope: Scope,
        recorder: &TrafficRecorder,
        now_ms: i64,
    ) -> Result<(TrafficResult, HistoryBounds)> {
        let _reading = self.gate.read();
        let live = recorder.snapshot();
        #[cfg(test)]
        run_hook(&self.hooks.after_snapshot);
        let pending = self.pending.lock().clone();
        self.query_scoped(query, now_ms, &live, &pending, scope)
    }

    fn query_scoped(
        &self,
        query: &TrafficQuery,
        now_ms: i64,
        live: &[(StatsKey, CellSample)],
        pending: &[(i64, Vec<(StatsKey, CellSample)>)],
        scope: Scope,
    ) -> Result<(TrafficResult, HistoryBounds)> {
        if query.to_ms <= query.from_ms {
            bail!("statistics query: `to` must be after `from`");
        }
        // The file's own retention: while the history goes to PostgreSQL the
        // file keeps its minutes for the buffer only, whatever the database does.
        let settings = self.settings();
        let Plan {
            source,
            from,
            to,
            width,
            with_live,
            current_minute,
            covered_from,
        } = plan(query, settings.file_retention(), now_ms);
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
                        "traffic_minute",
                        query,
                        from.max(minute_from),
                        to,
                        &mut collector,
                    )?;
                }
                TrafficSource::Hours => {
                    read_rows(
                        conn,
                        "traffic_hour",
                        query,
                        from.max(hour_from),
                        to,
                        &mut collector,
                    )?;
                    // Hours that are over but not folded yet exist only as minutes.
                    let last_hour: Option<i64> =
                        conn.query_row("SELECT MAX(bucket_ms) FROM traffic_hour", [], |r| {
                            r.get(0)
                        })?;
                    let mut tail_from = last_hour.map_or(from, |h| from.max(h + HOUR_MS));
                    if scope == Scope::Unshipped && hour_from != i64::MIN {
                        // The database has the hours up to its mark; the minutes
                        // after the last of them are not in its hour table.
                        tail_from = tail_from.max(hour_from - 1 + HOUR_MS);
                    }
                    read_rows(conn, "traffic_minute", query, tail_from, to, &mut collector)?;
                }
            }
            Ok(())
        })?;

        // The minute being counted, then the drained minutes not written yet
        // (in no file, so in no shared history either), each in its own bucket.
        let live = live
            .iter()
            .filter(|_| with_live)
            .map(|sample| (current_minute, sample));
        let pending = pending
            .iter()
            .filter(|(minute, _)| *minute >= from && *minute < to)
            .flat_map(|(minute, samples)| samples.iter().map(move |sample| (*minute, sample)));
        for (bucket, (key, sample)) in live.chain(pending) {
            if key.org_id != query.org_id || !matches_key(&query.filter, key, &self.node_id) {
                continue;
            }
            let (row, point) = collector.slots(key.kind, &key.subject, &self.node_id, bucket);
            row.add_sample(sample);
            if let Some(point) = point {
                point.add_sample(sample);
            }
        }
        let mut result = collector.finish(query.from_ms, query.to_ms, source, &self.node_id);
        // What is unshipped is the recent end of the range; how far back the
        // history reaches is the shared database's to say.
        if scope == Scope::All {
            result.covered_from_ms = covered_from;
        }
        Ok((result, bounds))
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
    /// file (rows it already has are left as they are); `true` then. Marks of
    /// no recorded database (a file from before the marks named it) are taken
    /// for another one's: they may well be.
    pub fn bind_ship_target(&self, target: &str) -> Result<bool> {
        Ok(self
            .with_conn(true, |conn| {
                let held = meta_get(conn, META_SHIP_TARGET)?;
                if held.as_deref() == Some(target) {
                    return Ok(false);
                }
                let marked: bool =
                    conn.query_row("SELECT EXISTS(SELECT 1 FROM traffic_stats_ship)", [], |r| {
                        r.get(0)
                    })?;
                let moved = held.is_some() || marked;
                let tx = conn.unchecked_transaction()?;
                if moved {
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
                Ok(moved)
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
            ShipTable::Minute => "traffic_minute",
            ShipTable::Hour => "traffic_hour",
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
/// where the file begins; with the database the marks were made for.
fn history_bounds(conn: &Connection) -> Result<HistoryBounds> {
    let first = |table: &str| -> Result<Option<i64>> {
        Ok(
            conn.query_row(&format!("SELECT MIN(bucket_ms) FROM {table}"), [], |r| {
                r.get(0)
            })?,
        )
    };
    let first_minute = first("traffic_minute")?;
    let marks = [
        ship_marker(conn, ShipTable::Minute)?,
        ship_marker(conn, ShipTable::Hour)?,
    ];
    let target = marks
        .iter()
        .any(Option::is_some)
        .then(|| meta_get(conn, META_SHIP_TARGET))
        .transpose()?
        .map(Option::unwrap_or_default);
    let minute_ms = match ship_marker(conn, ShipTable::Minute)? {
        Some(mark) => Some(mark),
        None => first_minute.map(|m| m - 1),
    };
    let hour_ms = match ship_marker(conn, ShipTable::Hour)? {
        Some(mark) => Some(mark),
        None => [
            first("traffic_hour")?,
            first_minute.map(|m| floor(m, HOUR_MS)),
        ]
        .into_iter()
        .flatten()
        .min()
        .map(|h| h - 1),
    };
    Ok(HistoryBounds {
        minute_ms,
        hour_ms,
        target,
    })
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
            "SELECT DISTINCT (bucket_ms / ?1) * ?1 FROM traffic_minute WHERE bucket_ms < ?2",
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
            "SELECT EXISTS(SELECT 1 FROM traffic_hour WHERE bucket_ms = ?1)",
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
                 FROM traffic_minute WHERE bucket_ms >= ?1 AND bucket_ms < ?2"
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
            write_row(&tx, "traffic_hour", &key, hour, acc)?;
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
            cut: None,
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
            for table in ["traffic_minute", "traffic_hour"] {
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

    /// The loss of rows that never reached the database is counted in the
    /// transaction that deletes them: a delete that fails counts nothing, the
    /// next round counts them once.
    #[test]
    fn rows_lost_are_counted_once_when_their_delete_fails_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        store.set_settings(TrafficSettings {
            storage: StatsStorage::Postgres,
            ..TrafficSettings::default()
        });
        let rec = TrafficRecorder::standalone();
        record(&rec, "t", 3, 10, 100);
        store.dump(&rec.drain(), H).unwrap();
        {
            let conn = Connection::open(store.path()).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER held BEFORE DELETE ON traffic_minute \
                 BEGIN SELECT RAISE(ABORT, 'held'); END;",
            )
            .unwrap();
        }
        let later = H + 60 * HOUR_MS;
        assert!(store.maintain(later).is_err());
        assert_eq!(store.loss().unwrap(), None, "nothing deleted, nothing lost");
        {
            let conn = Connection::open(store.path()).unwrap();
            conn.execute_batch("DROP TRIGGER held;").unwrap();
        }
        assert_eq!(
            store.maintain(later).unwrap().unshipped_minute_rows_dropped,
            1
        );
        assert_eq!(store.loss().unwrap().unwrap().rows, 1);
    }

    /// A file shipped from before the marks named their database (S2p): the
    /// first database it is bound to gets the whole file again, as a move to
    /// another database does; the bounds name the database of the marks.
    #[test]
    fn marks_of_no_recorded_database_are_taken_for_another_ones() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        for minute in 0..3 {
            record(&rec, "t", 1, 10, 100);
            store.dump(&rec.drain(), H + minute * MINUTE_MS).unwrap();
        }
        store.seal(H + 2 * MINUTE_MS).unwrap();
        store
            .mark_shipped(ShipTable::Minute, H + MINUTE_MS)
            .unwrap();
        let bounds = |store: &StatsStore| {
            store
                .query_unshipped_at(&query(H, H + HOUR_MS), H + 2 * HOUR_MS, &[])
                .unwrap()
                .1
        };
        assert_eq!(bounds(&store).target.as_deref(), Some(""));

        assert!(
            store.bind_ship_target("db-b").unwrap(),
            "marks of unknown origin"
        );
        assert_eq!(store.ship_mark(ShipTable::Minute).unwrap(), None);
        let batch = store
            .next_ship_batch(ShipTable::Minute, H + 3 * MINUTE_MS, 100)
            .unwrap()
            .unwrap();
        assert_eq!(batch.rows[0].bucket_ms, H, "from the start of the file");
        // Not "for the first time": the rows may be in that database already.
        assert_eq!(
            store
                .note_ship_attempt(ShipTable::Minute, batch.through_ms)
                .unwrap(),
            Some(H + 2 * MINUTE_MS)
        );
        store
            .mark_shipped(ShipTable::Minute, batch.through_ms)
            .unwrap();
        assert_eq!(bounds(&store).target.as_deref(), Some("db-b"));
        assert!(!store.bind_ship_target("db-b").unwrap());
    }

    /// A short range whose minutes are past the retention is answered from the
    /// hour rows that are still there, not as an empty minute range.
    #[test]
    fn an_old_short_range_is_answered_from_its_hours() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        record(&rec, "t", 4, 10, 100);
        store.dump(&rec.drain(), H + 5 * MINUTE_MS).unwrap();
        let week_later = H + 7 * 24 * HOUR_MS;
        let report = store.maintain(week_later).unwrap();
        assert_eq!((report.hours_rolled, report.minute_rows_deleted), (1, 1));
        let result = store
            .query_at(&query(H, H + HOUR_MS), week_later, &[])
            .unwrap();
        assert_eq!(result.source, TrafficSource::Hours);
        assert_eq!(result.rows[0].totals.calls, 4);
        assert_eq!(result.covered_from_ms, None);
    }

    /// A query reads the recorder, the drained minutes and the file as one: a
    /// dump that runs between the query's look at the recorder and its read of
    /// the file, a query that comes between a drain and its write, and a write
    /// that failed all count every call once.
    #[test]
    fn a_dump_and_a_query_that_meet_count_every_call_once() {
        use std::sync::Arc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(store(&dir));
        let rec = Arc::new(TrafficRecorder::standalone());
        let minute = H + 10 * MINUTE_MS;
        let now = minute + 30_000;
        let question = query(H, now);
        let calls =
            |result: &TrafficResult| -> u64 { result.rows.iter().map(|r| r.totals.calls).sum() };
        let read = |store: &StatsStore, rec: &TrafficRecorder| {
            store.read_live(&question, Scope::All, rec, now).unwrap().0
        };

        // The dump comes while the query holds its look at the recorder.
        record(&rec, "t", 3, 10, 100);
        let dumper: Arc<Mutex<Option<std::thread::JoinHandle<DumpOutcome>>>> = Default::default();
        {
            let (store2, rec2, slot) = (store.clone(), rec.clone(), dumper.clone());
            *store.hooks.after_snapshot.lock() = Some(Box::new(move || {
                *slot.lock() = Some(std::thread::spawn(move || {
                    store2.dump_recorder(&rec2, minute)
                }));
                std::thread::sleep(Duration::from_millis(300));
            }));
        }
        assert_eq!(calls(&read(&store, &rec)), 3);
        let written = dumper.lock().take().unwrap().join().unwrap();
        assert_eq!(written.written.len(), 1);
        assert_eq!(calls(&read(&store, &rec)), 3);

        // The query comes between a drain and its write.
        record(&rec, "t", 2, 10, 100);
        let reader: Arc<Mutex<Option<std::thread::JoinHandle<u64>>>> = Default::default();
        {
            let (store2, rec2, slot) = (store.clone(), rec.clone(), reader.clone());
            let question = question.clone();
            *store.hooks.after_drain.lock() = Some(Box::new(move || {
                *slot.lock() = Some(std::thread::spawn(move || {
                    let result = store2
                        .read_live(&question, Scope::All, &rec2, now)
                        .unwrap()
                        .0;
                    result.rows.iter().map(|r| r.totals.calls).sum()
                }));
                std::thread::sleep(Duration::from_millis(300));
            }));
        }
        let outcome = store.dump_recorder(&rec, minute);
        assert!(outcome.error.is_none());
        assert_eq!(reader.lock().take().unwrap().join().unwrap(), 5);

        // A write that fails keeps the minute pending, and counted.
        {
            let conn = Connection::open(store.path()).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER held BEFORE INSERT ON traffic_minute \
                 BEGIN SELECT RAISE(ABORT, 'held'); END;",
            )
            .unwrap();
        }
        record(&rec, "t", 4, 10, 100);
        let failed = store.dump_recorder(&rec, minute);
        assert!(failed.error.is_some());
        assert!(store.has_pending());
        assert_eq!(calls(&read(&store, &rec)), 9);
        {
            let conn = Connection::open(store.path()).unwrap();
            conn.execute_batch("DROP TRIGGER held;").unwrap();
        }
        let retried = store.dump_recorder(&rec, minute);
        assert!(retried.error.is_none() && !store.has_pending());
        assert_eq!(calls(&read(&store, &rec)), 9);
    }

    /// Two opens of one file of the older layout at once (a restart that
    /// overlaps the old process, two services on one data directory): both
    /// read layout 3 while somebody else holds the write lock, then wait for
    /// it. The one that gets it second reads the layout again and finds the
    /// tables moved; both open, and the row is kept once.
    #[test]
    fn two_opens_of_an_older_file_at_once_both_open_and_move_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let hold = Connection::open(&path).unwrap();
        hold.busy_timeout(Duration::from_secs(5)).unwrap();
        hold.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
            .unwrap();
        let older: Vec<(i64, String)> = STEPS[..3]
            .iter()
            .map(|(v, sql)| (*v, sql.replace("@COLUMNS@", ROW_COLUMNS)))
            .collect();
        let older: Vec<(i64, &str)> = older.iter().map(|(v, s)| (*v, s.as_str())).collect();
        app_db::run_versioned_migrations(&hold, SCHEMA_APP, &older).unwrap();
        hold.execute(
            "INSERT INTO traffic_stats_minute (org_id, instance_id, kind, subject, node_id, \
             bucket_ms, calls, records, errors, bytes, size_max, dur_sum_us, dur_max_us, \
             size_hist, dur_hist) VALUES (?1, 'inst', 'publish', 'orders', 'node-1', ?2, 3, 3, 0, 0, 0, 0, 0, x'', x'')",
            params![ORG, H],
        )
        .unwrap();

        hold.execute_batch("BEGIN IMMEDIATE").unwrap();
        let opens: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || open_file(&path).map(|_| ()))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(300));
        hold.execute_batch("COMMIT").unwrap();
        for open in opens {
            open.join().unwrap().expect("both opens of the file");
        }

        let count = |sql: &str| -> i64 { hold.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM traffic_minute"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM app_schema_version WHERE version = 4"),
            1
        );
        assert_eq!(
            count(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('traffic_stats_minute', 'traffic_stats_hour')"
            ),
            0
        );
    }

    /// A newer build moves the file while this one waits for the write lock to
    /// move it: the step this one waited for is done by then, and the file is
    /// of a layout this build does not know, so the open is refused.
    #[test]
    fn an_open_that_waited_while_a_newer_build_moved_the_file_refuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let hold = Connection::open(&path).unwrap();
        hold.busy_timeout(Duration::from_secs(5)).unwrap();
        hold.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))
            .unwrap();
        let older: Vec<(i64, String)> = STEPS[..3]
            .iter()
            .map(|(v, sql)| (*v, sql.replace("@COLUMNS@", ROW_COLUMNS)))
            .collect();
        let older: Vec<(i64, &str)> = older.iter().map(|(v, s)| (*v, s.as_str())).collect();
        app_db::run_versioned_migrations(&hold, SCHEMA_APP, &older).unwrap();

        hold.execute_batch("BEGIN IMMEDIATE").unwrap();
        let open = std::thread::spawn({
            let path = path.clone();
            move || open_file(&path).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(300));
        // What a newer build does under the write lock: the steps up to a
        // layout this one does not know.
        hold.execute_batch(&format!(
            "{} INSERT INTO app_schema_version (version) VALUES ({SCHEMA_VERSION}), ({});",
            STEPS[3].1,
            SCHEMA_VERSION + 1
        ))
        .unwrap();
        hold.execute_batch("COMMIT").unwrap();
        let refused = open
            .join()
            .unwrap()
            .expect_err("a file of a newer layout is refused");
        assert!(refused.to_string().contains("newer build"), "{refused:#}");
    }

    /// A file the older builds left (steps 1 to 3) keeps its rows under the
    /// new table names, a two-part flow row as it was, and the table names an
    /// older build reads are gone. A file a newer build wrote is refused and
    /// left as it is.
    #[test]
    fn an_older_file_moves_to_the_new_tables_and_a_newer_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        {
            let conn = Connection::open(&path).unwrap();
            let older: Vec<(i64, String)> = STEPS[..3]
                .iter()
                .map(|(v, sql)| (*v, sql.replace("@COLUMNS@", ROW_COLUMNS)))
                .collect();
            let older: Vec<(i64, &str)> = older.iter().map(|(v, s)| (*v, s.as_str())).collect();
            app_db::run_versioned_migrations(&conn, SCHEMA_APP, &older).unwrap();
            for (kind, instance, subject, calls) in [
                ("publish", "inst", "orders".to_string(), 3),
                ("flow", "", super::super::subject(&["flow-1", "manual"]), 2),
            ] {
                conn.execute(
                    "INSERT INTO traffic_stats_minute (org_id, instance_id, kind, subject, node_id, \
                     bucket_ms, calls, records, errors, bytes, size_max, dur_sum_us, dur_max_us, \
                     size_hist, dur_hist) VALUES (?1, ?2, ?3, ?4, 'node-1', ?5, ?6, ?6, 0, 0, 0, 0, 0, x'', x'')",
                    params![ORG, instance, kind, subject, H, calls],
                )
                .unwrap();
            }
        }
        let tables = |conn: &Connection| -> Vec<String> {
            conn.prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'traffic%' ORDER BY name",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let rows = |store: &StatsStore| -> Result<Vec<(TrafficKind, Vec<String>, u64)>> {
            let read = store.query_at(&query(H, H + MINUTE_MS), H + 10 * MINUTE_MS, &[])?;
            let mut rows: Vec<_> = read
                .rows
                .iter()
                .map(|r| (r.kind, r.subject.clone(), r.totals.calls))
                .collect();
            rows.sort();
            Ok(rows)
        };
        let moved = vec![
            (TrafficKind::Publish, vec!["orders".to_string()], 3),
            (
                TrafficKind::Flow,
                vec!["flow-1".to_string(), "manual".to_string()],
                2,
            ),
        ];
        assert_eq!(rows(&store(&dir)).unwrap(), moved);
        let conn = Connection::open(&path).unwrap();
        assert_eq!(
            tables(&conn),
            [
                "traffic_hour",
                "traffic_minute",
                "traffic_stats_meta",
                "traffic_stats_ship"
            ]
        );

        conn.execute(
            "INSERT INTO app_schema_version (version) VALUES (?1)",
            params![SCHEMA_VERSION + 1],
        )
        .unwrap();
        let refused = format!("{:#}", rows(&store(&dir)).unwrap_err());
        assert!(refused.contains("newer build"), "{refused}");
        let newest: i64 = conn
            .query_row("SELECT MAX(version) FROM app_schema_version", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(newest, SCHEMA_VERSION + 1);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM traffic_minute", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 2);
    }

    /// The rows left in the file and in memory: `(organization, instance,
    /// subject, minute after H)`.
    fn left(store: &StatsStore) -> Vec<(String, String, String, i64)> {
        let conn = Connection::open(store.path()).unwrap();
        let rows = conn
            .prepare(
                "SELECT org_id, instance_id, subject, (bucket_ms - ?1) / 60000 \
                 FROM traffic_minute ORDER BY 1, 2, 3, 4",
            )
            .unwrap()
            .query_map([H], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows
    }

    #[test]
    fn the_rows_of_a_deleted_topic_go_and_those_of_its_namesakes_stay() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        let group = format!("t{}lab", super::super::SUBJECT_SEP);
        let count = |minute: i64| {
            for (org, instance, kind, subject) in [
                (ORG, "inst", TrafficKind::Publish, "t"),
                (ORG, "inst", TrafficKind::Consume, group.as_str()),
                (ORG, "inst", TrafficKind::Publish, "t-2"),
                (ORG, "inst-2", TrafficKind::Publish, "t"),
                ("org-a-2", "inst", TrafficKind::Publish, "t"),
            ] {
                rec.cell(kind, instance, org, subject)
                    .record_call(1, 1, Some(1), false);
            }
            store.dump(&rec.drain(), H + minute * MINUTE_MS).unwrap();
        };
        count(0);
        count(5);
        let others = |minute: i64| {
            [
                ("org-a", "inst", "t-2"),
                ("org-a", "inst-2", "t"),
                ("org-a-2", "inst", "t"),
            ]
            .map(|(org, instance, subject)| {
                (
                    org.to_string(),
                    instance.to_string(),
                    subject.to_string(),
                    minute,
                )
            })
        };
        let rows = |before_ms| TopicRows {
            instance_id: "inst",
            org_id: ORG,
            topic: "t",
            before_ms,
            deleted_at_ms: H + 2 * MINUTE_MS,
        };

        // Created again in minute 3: what was counted since is the new topic's.
        let made_again = Some(H + 3 * MINUTE_MS);
        assert_eq!(
            store
                .erase_topic(&rec, &rows(made_again), H + 6 * MINUTE_MS)
                .unwrap(),
            2
        );
        let mut expected: Vec<_> = others(0).into_iter().chain(others(5)).collect();
        expected.push((ORG.into(), "inst".into(), "t".into(), 5));
        expected.push((ORG.into(), "inst".into(), group.clone(), 5));
        expected.sort();
        assert_eq!(left(&store), expected);

        // Deleted for good, with a minute still in memory.
        rec.cell(TrafficKind::Publish, "inst", ORG, "t")
            .record_call(1, 1, Some(1), false);
        store
            .erase_topic(&rec, &rows(None), H + 6 * MINUTE_MS)
            .unwrap();
        store.dump_recorder(&rec, H + 6 * MINUTE_MS);
        let mut expected: Vec<_> = others(0).into_iter().chain(others(5)).collect();
        expected.sort();
        assert_eq!(left(&store), expected);
    }

    /// Deleted and made again within a minute: what is counted of that minute is
    /// both topics', and the one that has the name keeps it, whether it is still
    /// in memory or written down.
    #[test]
    fn the_minute_in_which_a_topic_was_made_again_stays() {
        for dumped in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = store(&dir);
            let rec = TrafficRecorder::standalone();
            let count = || {
                rec.cell(TrafficKind::Publish, "inst", ORG, "t")
                    .record_call(1, 1, Some(1), false);
            };
            count();
            store.dump(&rec.drain(), H + 2 * MINUTE_MS).unwrap();
            let minute = H + 3 * MINUTE_MS;
            count();
            if dumped {
                store.dump(&rec.drain(), minute).unwrap();
            }
            let rows = TopicRows {
                instance_id: "inst",
                org_id: ORG,
                topic: "t",
                before_ms: Some(minute + 20_000),
                deleted_at_ms: minute + 10_000,
            };
            store.erase_topic(&rec, &rows, minute + 30_000).unwrap();
            store.dump_recorder(&rec, minute);
            assert_eq!(
                left(&store),
                [(ORG.to_string(), "inst".to_string(), "t".to_string(), 3)],
                "written down: {dumped}"
            );
        }
    }

    #[test]
    fn a_deleted_organization_is_not_counted_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(&dir);
        let rec = TrafficRecorder::standalone();
        let count = |org: &str| {
            rec.cell(TrafficKind::Publish, "inst", org, "t")
                .record_call(1, 1, Some(1), false);
        };
        count(ORG);
        count("org-a-2");
        store.dump_recorder(&rec, H);
        count(ORG);
        assert_eq!(store.org_rows(ORG).unwrap(), 1);
        store.erase_org(&rec, ORG).unwrap();
        // A call that was on its way when the organization was deleted.
        count(ORG);
        count("org-a-2");
        store.dump_recorder(&rec, H + MINUTE_MS);
        assert_eq!(store.org_rows(ORG).unwrap(), 0);
        assert_eq!(store.org_rows("org-a-2").unwrap(), 2);
    }
}
