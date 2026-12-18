// =============================================================================
// File: bus/bridge/journal/postgres.rs - the message journal in PostgreSQL
// =============================================================================
// PLAN-TB05-STATYSTYKI-DZIENNIK sections 3.10 to 3.13.
//
//   Writing     one statement per batch, prepared once per connection:
//               `INSERT ... SELECT ... FROM unnest(...) ON CONFLICT DO NOTHING`.
//               The rows that were already there (a record that comes again) are
//               counted as `deduplicated`. A batch the database refuses as data
//               (SQLSTATE class 22, 23, 54000) is split in halves down to the
//               record; that one is written as metadata only (`omitted_error`),
//               and when even that fails it is the only record that is refused
//               for good. Nothing else is held back by it.
//   Connection  one per node and bridge (`pg::connect`). A failure of the
//               connection or a timeout is `Err`/`Transient`: the pump drops the
//               connection, the backlog grows in the topic and goes on when
//               PostgreSQL is back.
//   Schema      `managed`: this driver makes the schema, the table partitioned by
//               day with a DEFAULT partition, the view and `schema_version` (only
//               when something of it is missing: the statements take locks even
//               when the object is there, and `CREATE SCHEMA IF NOT EXISTS` asks
//               for the right to create in the database before it looks), keeps
//               partitions for today and three days ahead (moving the rows of the
//               DEFAULT partition into them), and drops the partitions older than
//               the retention. All of it runs at start and every hour, on its own
//               connection and under `pg_try_advisory_lock`, so of several nodes
//               one works and the rest skip the run. What makes the schema runs
//               in one transaction under the advisory lock of the schema the
//               traffic statistics take for their migration
//               (`metrics::traffic::pg::lock_name`), so journals of other tables
//               and the statistics, which share the schema and `schema_version`,
//               make them in turn and not side by side. The session has a
//               `lock_timeout`: a DROP or DDL that cannot get its lock fails (and
//               is tried again next hour) instead of holding up the writers.
//               Every step is its own: a failed one does not stop the others, and
//               any failure raises the alarm `journal_maintenance_failed` in the
//               status of the route (with the audit `bus.log.maintenance`) until
//               a run goes through. `external`: nothing is changed
//               (`external_script` is what the administrator runs); the driver
//               only raises an alarm when tomorrow's partition is missing.
//   No partition  A row of a day no partition covers (23514 without a constraint
//               name) is no bad record: the batch is not split and not refused, it
//               waits. A managed journal runs the maintenance at once and tries
//               again; an external one raises the alarm `partition_missing`.
// =============================================================================

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use chrono::{Datelike, NaiveDate};
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::task::JoinHandle;
use tokio_postgres::types::ToSql;

use crate::bus::bridge::driver::{
    AckToken, AuditNote, BridgeDriver, DriverError, DriverRoute, DriverSpec, EndpointFault,
    ErrorClass, InMessage, OutMessage, PlaceState, ReceiveLimits, ResolvedHost, SendOutcome,
};
use crate::bus::bridge::model::BridgeSecret;
use crate::bus::bridge::tls::TlsBuilt;
use crate::pg::{connect, PgConnectOptions, PgConnection};

use super::{identifier, JournalConfigError, PgLogin, PgSettings, Row, SCHEMA_VERSION};

/// PostgreSQL 13 or newer (declarative partitioning with the features used).
const MIN_SERVER_VERSION_NUM: i32 = 130_000;
/// Partitions are kept for today and this many days ahead.
const DAYS_AHEAD: i64 = 3;
/// How often the maintenance runs.
pub const MAINTENANCE_EVERY: Duration = Duration::from_secs(3600);
/// How long a statement of the journal waits for a lock, on both connections:
/// a DROP of a partition that is held up by a long query of the lakehouse fails
/// after this, and a write never waits longer for a lock of the maintenance.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// How far back the DEFAULT partition is searched for rows that belong in a
/// partition of their own.
const MAX_MOVED_DAYS: i64 = 64;

pub(super) fn quoted(schema: &str, table: &str) -> String {
    format!("\"{schema}\".\"{table}\"")
}

fn partition_name(table: &str, day: NaiveDate) -> String {
    format!(
        "{table}_p{:04}{:02}{:02}",
        day.year(),
        day.month(),
        day.day()
    )
}

/// The day a partition name stands for.
fn partition_day(table: &str, name: &str) -> Option<NaiveDate> {
    let digits = name.strip_prefix(table)?.strip_prefix("_p")?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    NaiveDate::from_ymd_opt(
        digits[..4].parse().ok()?,
        digits[4..6].parse().ok()?,
        digits[6..].parse().ok()?,
    )
}

fn day_of_ms(ms: i64) -> NaiveDate {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.date_naive())
        .unwrap_or_default()
}

/// A timestamp literal for the bound of a partition (UTC midnight).
fn bound(day: NaiveDate) -> String {
    format!(
        "'{:04}-{:02}-{:02} 00:00:00+00'",
        day.year(),
        day.month(),
        day.day()
    )
}

fn system_time(ms: i64) -> SystemTime {
    match u64::try_from(ms) {
        Ok(ms) => UNIX_EPOCH + Duration::from_millis(ms),
        Err(_) => UNIX_EPOCH - Duration::from_millis(ms.unsigned_abs()),
    }
}

// ---------------------------------------------------------------------------
// SQL
// ---------------------------------------------------------------------------

/// The statements of the managed schema: all of them `IF NOT EXISTS`, so they
/// can run again and again (the maintenance runs them only when something is
/// missing). `with_schema` adds `CREATE SCHEMA`: not when the schema is there.
fn schema_ddl(schema: &str, table: &str, with_schema: bool) -> String {
    let full = quoted(schema, table);
    let create_schema = if with_schema {
        format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\";\n")
    } else {
        String::new()
    };
    let default = quoted(schema, &format!("{table}_default"));
    let versions = quoted(schema, "schema_version");
    let view = quoted(schema, &format!("{table}_json"));
    format!(
        r#"{create_schema}CREATE TABLE IF NOT EXISTS {full} (
  source_id        text        NOT NULL,
  org_id           text        NOT NULL,
  topic            text        NOT NULL,
  topic_generation bigint      NOT NULL,
  topic_partition  integer     NOT NULL,
  msg_offset       bigint      NOT NULL,
  published_at     timestamptz NOT NULL,
  logged_at        timestamptz NOT NULL DEFAULT now(),
  logged_by        text        NOT NULL,
  key_hash         bytea,
  size_bytes       integer     NOT NULL,
  content_type     text,
  schema_id        integer,
  correlation_id   text,
  trace_id         text,
  producer         text,
  headers          jsonb,
  payload          bytea,
  payload_state    text        NOT NULL,
  PRIMARY KEY (source_id, org_id, topic, topic_generation, topic_partition, msg_offset, published_at)
) PARTITION BY RANGE (published_at);
CREATE INDEX IF NOT EXISTS "{table}_topic_time" ON {full} (org_id, topic, published_at DESC);
CREATE INDEX IF NOT EXISTS "{table}_corr" ON {full} (correlation_id, published_at) WHERE correlation_id IS NOT NULL;
CREATE TABLE IF NOT EXISTS {default} PARTITION OF {full} DEFAULT;
CREATE TABLE IF NOT EXISTS {versions} (version integer PRIMARY KEY, installed_at timestamptz NOT NULL DEFAULT now());
CREATE OR REPLACE VIEW {view} AS
  SELECT *, CASE WHEN payload_state IN ('masked', 'full') AND payload IS NOT NULL
                 THEN convert_from(payload, 'UTF8')::jsonb END AS payload_json
  FROM {full} WHERE content_type LIKE '%json%';
INSERT INTO {versions} (version) VALUES ({SCHEMA_VERSION}) ON CONFLICT DO NOTHING;
"#
    )
}

/// What the administrator runs for a journal in `external` mode ("Pokaz
/// skrypt SQL"): the schema, the table with its DEFAULT partition and the
/// partitions of the first days, and the rights of the role the bridge logs in
/// as (`INSERT` and `SELECT` only). A partition per day is then the job of the
/// administrator (a cron job or pg_partman); the bridge raises an alarm when
/// tomorrow's partition is missing.
///
/// The schema, the table and the role end up in statements the administrator
/// runs with higher rights, so all three must be plain identifiers (the rule of
/// the settings: `[a-z_][a-z0-9_]*`), and they are quoted all the same.
pub fn external_script(
    schema: &str,
    table: &str,
    role: &str,
    today: NaiveDate,
) -> Result<String, JournalConfigError> {
    identifier("schema", schema, 40)?;
    identifier("table", table, 40)?;
    identifier("role", role, 63)?;
    let full = quoted(schema, table);
    let mut script = String::from(
        "-- TentaBus message journal: schema for a database the bridge does not manage.\n\
         -- Run it as a role that may create objects in the database.\n",
    );
    script.push_str(&schema_ddl(schema, table, true));
    for offset in 0..=DAYS_AHEAD {
        let day = today + chrono::Duration::days(offset);
        let next = day + chrono::Duration::days(1);
        script.push_str(&format!(
            "CREATE TABLE IF NOT EXISTS {} PARTITION OF {full} FOR VALUES FROM ({}) TO ({});\n",
            quoted(schema, &partition_name(table, day)),
            bound(day),
            bound(next),
        ));
    }
    script.push_str(&format!(
        "-- Partitions: one per UTC day named {table}_pYYYYMMDD, from today to three days ahead,\n\
         -- and drop the ones older than the retention of the bridge.\n\
         GRANT USAGE ON SCHEMA \"{schema}\" TO \"{role}\";\n\
         GRANT INSERT, SELECT ON {full} TO \"{role}\";\n"
    ));
    Ok(script)
}

fn insert_sql(schema: &str, table: &str) -> String {
    format!(
        "INSERT INTO {} (source_id, org_id, topic, topic_generation, topic_partition, \
         msg_offset, published_at, logged_by, key_hash, size_bytes, content_type, schema_id, \
         correlation_id, trace_id, producer, headers, payload, payload_state) \
         SELECT source_id, org_id, topic, topic_generation, topic_partition, msg_offset, \
         published_at, logged_by, key_hash, size_bytes, content_type, schema_id, correlation_id, \
         trace_id, producer, headers::jsonb, payload, payload_state \
         FROM unnest($1::text[], $2::text[], $3::text[], $4::bigint[], $5::int[], $6::bigint[], \
         $7::timestamptz[], $8::text[], $9::bytea[], $10::int[], $11::text[], $12::int[], \
         $13::text[], $14::text[], $15::text[], $16::text[], $17::bytea[], $18::text[]) \
         AS u(source_id, org_id, topic, topic_generation, topic_partition, msg_offset, \
         published_at, logged_by, key_hash, size_bytes, content_type, schema_id, correlation_id, \
         trace_id, producer, headers, payload, payload_state) \
         ON CONFLICT DO NOTHING",
        quoted(schema, table)
    )
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

/// Everything needed to open another connection to the same server (the
/// maintenance has one of its own).
struct Recipe {
    hosts: Vec<ResolvedHost>,
    database: String,
    user: String,
    password: Option<BridgeSecret>,
    tls: Option<TlsBuilt>,
    /// `PgSettings::allow_unencrypted`.
    allow_unencrypted: bool,
    env: NodeEnvironment,
    application_name: String,
}

impl Recipe {
    fn options(&self) -> PgConnectOptions {
        let mut options = PgConnectOptions::new(
            self.hosts.clone(),
            self.database.clone(),
            self.user.clone(),
            self.env,
        );
        options.password = self
            .password
            .as_ref()
            .map(|secret| BridgeSecret::new(secret.expose().to_string()));
        options.lock_timeout = Some(LOCK_TIMEOUT);
        options.tls = self.tls.clone();
        // Allowed in the settings of the bridge, and audited when it was.
        options.allow_unencrypted = self.allow_unencrypted;
        options.application_name = self.application_name.clone();
        options.require_read_write = true;
        options
    }
}

#[derive(Default)]
struct RouteCounters {
    deduplicated: u64,
    degraded: u64,
}

struct Inner {
    settings: PgSettings,
    retention_days: u32,
    recipe: Recipe,
    conn: PgConnection,
    insert_sql: String,
    statement: tokio::sync::OnceCell<tokio_postgres::Statement>,
    counters: parking_lot::Mutex<HashMap<String, RouteCounters>>,
    notes: parking_lot::Mutex<Vec<AuditNote>>,
    /// What the maintenance says is wrong (`journal_maintenance_failed`, or in
    /// the `external` mode a missing table or partition of tomorrow).
    alarm: parking_lot::Mutex<Option<DriverError>>,
    /// A write that waits for a partition of its day (`partition_missing`),
    /// until a write goes through.
    write_alarm: parking_lot::Mutex<Option<DriverError>>,
    rows_written: AtomicU64,
}

pub struct PostgresDriver {
    inner: Arc<Inner>,
    maintenance: parking_lot::Mutex<Option<JoinHandle<()>>>,
}

/// What one run of the maintenance did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MaintenanceReport {
    pub created: Vec<String>,
    pub dropped: Vec<String>,
    /// Rows moved out of the DEFAULT partition.
    pub moved: u64,
    /// The steps that failed, `(step, code)`. A failed step does not stop the
    /// others: the partitions of the next days, the retention and the cleaning
    /// of the DEFAULT partition are each their own.
    pub failed: Vec<(&'static str, String)>,
}

impl MaintenanceReport {
    fn fail(&mut self, step: &'static str, error: &DriverError) {
        tracing::warn!(step, code = %error.code, "journal: a step of the maintenance failed");
        self.failed.push((step, error.code.clone()));
    }
}

impl PostgresDriver {
    /// Opens the connection. `maintain`: this is a running bridge (not the
    /// connection test): the schema is made and kept, the first run is waited
    /// for so the first batch finds its partitions.
    pub async fn open(
        spec: &DriverSpec,
        settings: PgSettings,
        retention_days: u32,
        maintain: bool,
    ) -> Result<Self, DriverError> {
        let recipe = Recipe {
            hosts: spec.addresses.clone(),
            database: settings.database.clone(),
            user: settings.user.clone(),
            password: match settings.login {
                PgLogin::Scram => Some(BridgeSecret::new(
                    spec.secrets
                        .get("password")
                        .ok_or_else(|| {
                            DriverError::auth("the password of the database role is not set")
                        })?
                        .expose()
                        .to_string(),
                )),
                PgLogin::Certificate => None,
            },
            tls: spec.tls.clone(),
            allow_unencrypted: settings.allow_unencrypted,
            env: spec.env,
            application_name: "tentaflow-bus-log".to_string(),
        };
        let conn = connect(&recipe.options()).await?;
        let version = server_version(&conn).await?;
        if version < MIN_SERVER_VERSION_NUM {
            return Err(DriverError::config(
                "pg_version_unsupported",
                "the journal needs PostgreSQL 13 or newer",
            ));
        }
        let inner = Arc::new(Inner {
            insert_sql: insert_sql(&settings.schema, &settings.table),
            settings,
            retention_days,
            recipe,
            conn,
            statement: tokio::sync::OnceCell::new(),
            counters: parking_lot::Mutex::new(HashMap::new()),
            notes: parking_lot::Mutex::new(Vec::new()),
            alarm: parking_lot::Mutex::new(None),
            write_alarm: parking_lot::Mutex::new(None),
            rows_written: AtomicU64::new(0),
        });
        let driver = Self {
            inner: inner.clone(),
            maintenance: parking_lot::Mutex::new(None),
        };
        if maintain {
            // Several nodes start at once: the one that holds the lock works,
            // the others wait a little for it to be done.
            for attempt in 0..20 {
                match inner.maintain_once().await {
                    Ok(true) => break,
                    Ok(false) if attempt < 19 => {
                        tokio::time::sleep(Duration::from_millis(500)).await
                    }
                    Ok(false) => {}
                    // The alarm and the audit note are already set.
                    Err(e) => {
                        tracing::warn!(error = %e, "journal: the first maintenance failed");
                        break;
                    }
                }
            }
            let task = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(MAINTENANCE_EVERY).await;
                    if let Err(e) = inner.maintain_once().await {
                        tracing::warn!(error = %e, "journal: the maintenance failed");
                    }
                }
            });
            *driver.maintenance.lock() = Some(task);
        }
        Ok(driver)
    }

    /// One run of the maintenance now. `Ok(false)`: another node holds the lock
    /// and does the work. For tests and for a manual "maintain now".
    pub async fn maintain_now(&self) -> Result<bool, DriverError> {
        self.inner.maintain_once().await
    }

    /// How many rows this driver made new in the table since it was opened.
    pub fn rows_written(&self) -> u64 {
        self.inner.rows_written.load(Ordering::Relaxed)
    }
}

async fn server_version(conn: &PgConnection) -> Result<i32, DriverError> {
    let row = conn
        .timed(conn.client().query_one("SHOW server_version_num", &[]))
        .await?;
    let text: String = row.get(0);
    Ok(text.parse().unwrap_or(0))
}

impl Inner {
    fn table(&self) -> String {
        quoted(&self.settings.schema, &self.settings.table)
    }

    fn default_table(&self) -> String {
        quoted(
            &self.settings.schema,
            &format!("{}_default", self.settings.table),
        )
    }

    async fn statement(&self) -> Result<&tokio_postgres::Statement, DriverError> {
        self.statement
            .get_or_try_init(|| async {
                self.conn
                    .timed(self.conn.client().prepare(&self.insert_sql))
                    .await
            })
            .await
    }

    /// One `INSERT` of `rows`; how many of them were new.
    async fn insert(&self, rows: &[&Row]) -> Result<u64, DriverError> {
        let statement = self.statement().await?;
        let col = |f: fn(&Row) -> String| rows.iter().map(|r| f(r)).collect::<Vec<_>>();
        let source_id = col(|r| r.source_id.clone());
        let org_id = col(|r| r.org_id.clone());
        let topic = col(|r| r.topic.clone());
        let generation: Vec<i64> = rows.iter().map(|r| r.topic_generation).collect();
        let partition: Vec<i32> = rows.iter().map(|r| r.topic_partition).collect();
        let offset: Vec<i64> = rows.iter().map(|r| r.msg_offset).collect();
        let published: Vec<SystemTime> = rows
            .iter()
            .map(|r| system_time(r.published_at_ms))
            .collect();
        let logged_by = col(|r| r.logged_by.clone());
        let key_hash: Vec<Option<&[u8]>> = rows.iter().map(|r| r.key_hash.as_deref()).collect();
        let size: Vec<i32> = rows.iter().map(|r| r.size_bytes).collect();
        let content_type: Vec<Option<&str>> =
            rows.iter().map(|r| r.content_type.as_deref()).collect();
        let schema_id: Vec<Option<i32>> = rows.iter().map(|r| r.schema_id).collect();
        let correlation: Vec<Option<&str>> =
            rows.iter().map(|r| r.correlation_id.as_deref()).collect();
        let trace: Vec<Option<&str>> = rows.iter().map(|r| r.trace_id.as_deref()).collect();
        let producer: Vec<Option<&str>> = rows.iter().map(|r| r.producer.as_deref()).collect();
        let headers: Vec<Option<String>> = rows.iter().map(|r| r.headers_json()).collect();
        let payload: Vec<Option<&[u8]>> = rows.iter().map(|r| r.payload.as_deref()).collect();
        let state: Vec<&str> = rows.iter().map(|r| r.payload_state.as_str()).collect();
        let params: [&(dyn ToSql + Sync); 18] = [
            &source_id,
            &org_id,
            &topic,
            &generation,
            &partition,
            &offset,
            &published,
            &logged_by,
            &key_hash,
            &size,
            &content_type,
            &schema_id,
            &correlation,
            &trace,
            &producer,
            &headers,
            &payload,
            &state,
        ];
        let written = self
            .conn
            .timed(self.conn.client().execute(statement, &params))
            .await?;
        self.rows_written.fetch_add(written, Ordering::Relaxed);
        Ok(written)
    }

    fn count(&self, route: &DriverRoute, f: impl FnOnce(&mut RouteCounters)) {
        f(self
            .counters
            .lock()
            .entry(route.route_id.clone())
            .or_default());
    }

    // -- maintenance --------------------------------------------------------

    /// A run of the maintenance now. `Ok(false)`: another node holds the lock
    /// and does the work. `Err`: the run could not start (no connection, no
    /// lock); a step that failed does not make it an `Err`, it raises the alarm
    /// (`settle`). A managed journal sets the alarm for both.
    async fn maintain_once(&self) -> Result<bool, DriverError> {
        match self.run_maintenance().await {
            Ok(Some(report)) => {
                if self.settings.managed {
                    self.settle(report);
                }
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(e) => {
                if self.settings.managed {
                    let mut report = MaintenanceReport::default();
                    report.fail("run", &e);
                    self.settle(report);
                }
                Err(e)
            }
        }
    }

    /// The alarm and the audit note of a managed run: any failed step raises
    /// `journal_maintenance_failed` (the last failure and when), a run without
    /// one clears it. A run that did nothing and follows a good one says
    /// nothing in the audit log.
    fn settle(&self, report: MaintenanceReport) {
        let failed = !report.failed.is_empty();
        let was_failing = {
            let mut alarm = self.alarm.lock();
            let was = alarm.is_some();
            *alarm = report.failed.last().map(|(step, code)| {
                DriverError::config(
                    "journal_maintenance_failed",
                    format!(
                        "failed={} step={step} error={code} at_ms={}",
                        report.failed.len(),
                        crate::bus::now_ms()
                    ),
                )
            });
            was
        };
        let worked = !report.created.is_empty() || !report.dropped.is_empty() || report.moved > 0;
        if !(failed || was_failing || worked) {
            return;
        }
        let mut details = format!(
            "table={}.{} created={} dropped={} moved={}",
            self.settings.schema,
            self.settings.table,
            report.created.join(","),
            report.dropped.join(","),
            report.moved
        );
        if failed {
            let steps: Vec<String> = report
                .failed
                .iter()
                .map(|(step, code)| format!("{step}:{code}"))
                .collect();
            details.push_str(&format!(" failed={}", steps.join(",")));
        }
        self.notes.lock().push(AuditNote {
            action: "bus.log.maintenance",
            details,
        });
    }

    /// The run itself, on a connection of its own. A managed journal works
    /// under the advisory lock of the table (`None`: somebody else holds it); an
    /// external one only looks, which is no work for one node alone, so every
    /// node does it and shows the alarm.
    async fn run_maintenance(&self) -> Result<Option<MaintenanceReport>, DriverError> {
        let conn = connect(&self.recipe.options()).await?;
        if !self.settings.managed {
            let today = day_of_ms(crate::bus::now_ms());
            self.check_external(&conn, today).await?;
            return Ok(Some(MaintenanceReport::default()));
        }
        let lock_name = format!("{}.{}", self.settings.schema, self.settings.table);
        let row = conn
            .timed(
                conn.client()
                    .query_one("SELECT pg_try_advisory_lock(hashtext($1))", &[&lock_name]),
            )
            .await?;
        if !row.get::<_, bool>(0) {
            return Ok(None);
        }
        let report = self.maintain_locked(&conn).await;
        let _ = conn
            .timed(
                conn.client()
                    .query_one("SELECT pg_advisory_unlock(hashtext($1))", &[&lock_name]),
            )
            .await;
        Ok(Some(report))
    }

    /// The work of a managed run. Each step records its failure in the report
    /// and the others go on: a partition that cannot be made does not keep the
    /// old ones from being dropped (a table that keeps its rows past the
    /// retention is the failure that matters most).
    async fn maintain_locked(&self, conn: &PgConnection) -> MaintenanceReport {
        let schema = &self.settings.schema;
        let table = &self.settings.table;
        let today = day_of_ms(crate::bus::now_ms());
        let mut report = MaintenanceReport::default();
        if let Err(e) = self.ensure_schema(conn).await {
            // Nothing else can work without the table.
            report.fail("schema", &e);
            return report;
        }
        let existing = match self.partition_days(conn).await {
            Ok(existing) => existing,
            Err(e) => {
                report.fail("list_partitions", &e);
                return report;
            }
        };
        let have: BTreeSet<NaiveDate> = existing.iter().map(|(_, d)| *d).collect();
        let cutoff = today - chrono::Duration::days(i64::from(self.retention_days));

        // The days that need a partition: today and the days ahead, and the days
        // of the rows the DEFAULT partition holds (a backlog that was written
        // after a long outage, a clock that was off), within the retention.
        let mut wanted: BTreeSet<NaiveDate> = (0..=DAYS_AHEAD)
            .map(|offset| today + chrono::Duration::days(offset))
            .collect();
        let stray = conn
            .timed(conn.client().query(
                &format!(
                    "SELECT DISTINCT (published_at AT TIME ZONE 'UTC')::date FROM {} \
                     WHERE published_at >= {} LIMIT {MAX_MOVED_DAYS}",
                    self.default_table(),
                    bound(cutoff)
                ),
                &[],
            ))
            .await;
        match stray {
            Ok(rows) => {
                for row in rows {
                    let day: NaiveDate = row.get(0);
                    if day <= today + chrono::Duration::days(DAYS_AHEAD) {
                        wanted.insert(day);
                    }
                }
            }
            Err(e) => report.fail("list_default", &e),
        }
        for day in wanted.difference(&have) {
            let name = partition_name(table, *day);
            match self.create_partition(conn, &name, *day).await {
                Ok(moved) => {
                    report.moved += moved;
                    report.created.push(name);
                }
                Err(e) => report.fail("create_partition", &e),
            }
        }
        // Retention: whole days are dropped, never a part of one.
        for (name, day) in &existing {
            if *day < cutoff {
                let dropped = conn
                    .timed(
                        conn.client().batch_execute(&format!(
                            "DROP TABLE IF EXISTS {}",
                            quoted(schema, name)
                        )),
                    )
                    .await;
                match dropped {
                    Ok(()) => report.dropped.push(name.clone()),
                    Err(e) => report.fail("drop_partition", &e),
                }
            }
        }
        let cleaned = conn
            .timed(conn.client().execute(
                &format!(
                    "DELETE FROM {} WHERE published_at < {}",
                    self.default_table(),
                    bound(cutoff)
                ),
                &[],
            ))
            .await;
        if let Err(e) = cleaned {
            report.fail("clean_default", &e);
        }
        report
    }

    /// Makes what is missing of the schema: only then (the statements take locks
    /// even where the object exists, and `CREATE SCHEMA IF NOT EXISTS` asks for
    /// the right to create in the database before it looks), and `CREATE SCHEMA`
    /// only when the schema is not there. A schema made by a newer version is
    /// refused; one made by an older is brought up to date.
    async fn ensure_schema(&self, conn: &PgConnection) -> Result<(), DriverError> {
        let (schema, table) = (&self.settings.schema, &self.settings.table);
        let names = [
            self.table(),
            self.default_table(),
            quoted(schema, "schema_version"),
            quoted(schema, &format!("{table}_json")),
        ];
        let row = conn
            .timed(conn.client().query_one(
                "SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1::text), \
                 to_regclass($2::text) IS NOT NULL, to_regclass($3::text) IS NOT NULL, \
                 to_regclass($4::text) IS NOT NULL, to_regclass($5::text) IS NOT NULL",
                &[schema, &names[0], &names[1], &names[2], &names[3]],
            ))
            .await?;
        let schema_exists: bool = row.get(0);
        let all_there = (1..=4).all(|i| row.get::<_, bool>(i));
        let mut upgrade = false;
        if all_there {
            let newest: Option<i32> = conn
                .timed(
                    conn.client()
                        .query_one(&format!("SELECT max(version) FROM {}", names[2]), &[]),
                )
                .await?
                .get(0);
            if newest.is_some_and(|v| v > SCHEMA_VERSION) {
                return Err(DriverError::config(
                    "journal_schema_newer",
                    "the schema of the journal was made by a newer version",
                ));
            }
            upgrade = newest.is_none_or(|v| v < SCHEMA_VERSION);
        }
        if !all_there || upgrade {
            // One batch is one transaction, and it begins with the lock of the
            // schema (the lock of this table is held already): two `CREATE ...
            // IF NOT EXISTS` of the schema or of `schema_version` at once fail
            // with SQLSTATE 23505 on the one that comes second.
            let sql = format!(
                "SELECT pg_advisory_xact_lock(hashtext('{}'));\n{}",
                crate::metrics::traffic::pg::lock_name(schema).replace('\'', "''"),
                schema_ddl(schema, table, !schema_exists)
            );
            conn.timed(conn.client().batch_execute(&sql)).await?;
        }
        Ok(())
    }

    /// Makes the partition of `day` and moves into it the rows of that day that
    /// the DEFAULT partition holds (PostgreSQL refuses a partition whose range
    /// the DEFAULT one has rows in). One transaction on the connection of the
    /// maintenance; answers how many rows were moved.
    async fn create_partition(
        &self,
        conn: &PgConnection,
        name: &str,
        day: NaiveDate,
    ) -> Result<u64, DriverError> {
        let part = quoted(&self.settings.schema, name);
        let (from, to) = (bound(day), bound(day + chrono::Duration::days(1)));
        let run = async {
            conn.timed(conn.client().batch_execute(&format!(
                "BEGIN; CREATE TABLE {part} (LIKE {} INCLUDING DEFAULTS);",
                self.table()
            )))
            .await?;
            let moved: i64 = conn
                .timed(conn.client().query_one(
                    &format!(
                        "WITH moved AS (DELETE FROM {} WHERE published_at >= {from} \
                         AND published_at < {to} RETURNING *), \
                         inserted AS (INSERT INTO {part} SELECT * FROM moved RETURNING 1) \
                         SELECT count(*) FROM inserted",
                        self.default_table()
                    ),
                    &[],
                ))
                .await?
                .get(0);
            conn.timed(conn.client().batch_execute(&format!(
                "ALTER TABLE {} ATTACH PARTITION {part} FOR VALUES FROM ({from}) TO ({to}); COMMIT;",
                self.table()
            )))
            .await?;
            Ok(u64::try_from(moved).unwrap_or(0))
        };
        let result: Result<u64, DriverError> = run.await;
        if result.is_err() {
            let _ = conn.client().batch_execute("ROLLBACK").await;
        }
        result
    }

    /// `external`: the alarm is raised when the table is not there or the
    /// partition of tomorrow is missing.
    async fn check_external(
        &self,
        conn: &PgConnection,
        today: NaiveDate,
    ) -> Result<(), DriverError> {
        let exists = conn
            .timed(
                conn.client()
                    .query_one("SELECT to_regclass($1) IS NOT NULL", &[&self.table()]),
            )
            .await?
            .get::<_, bool>(0);
        let tomorrow = today + chrono::Duration::days(1);
        let alarm = if !exists {
            Some(DriverError::config(
                "table_missing",
                "the table of the journal does not exist: run the script of the schema",
            ))
        } else if !self
            .partition_days(conn)
            .await?
            .iter()
            .any(|(_, day)| *day == tomorrow)
        {
            Some(DriverError::config(
                "partition_missing",
                "the partition of tomorrow does not exist yet: records go to the default partition",
            ))
        } else {
            None
        };
        *self.alarm.lock() = alarm;
        Ok(())
    }

    /// The daily partitions of the table: name and day.
    async fn partition_days(
        &self,
        conn: &PgConnection,
    ) -> Result<Vec<(String, NaiveDate)>, DriverError> {
        let rows = conn
            .timed(conn.client().query(
                "SELECT c.relname FROM pg_inherits i \
                 JOIN pg_class c ON c.oid = i.inhrelid \
                 JOIN pg_class p ON p.oid = i.inhparent \
                 JOIN pg_namespace n ON n.oid = p.relnamespace \
                 WHERE n.nspname = $1 AND p.relname = $2",
                &[&self.settings.schema, &self.settings.table],
            ))
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let name: String = row.get(0);
                partition_day(&self.settings.table, &name).map(|day| (name, day))
            })
            .collect())
    }
}

fn is_data_error(e: &DriverError) -> bool {
    e.class == ErrorClass::Config && e.code == "data_error"
}

fn is_table_missing(e: &DriverError) -> bool {
    e.class == ErrorClass::Config && e.code == "table_missing"
}

/// A row of a day no partition covers: the table is not ready for it yet.
fn is_partition_missing(e: &DriverError) -> bool {
    e.code == "partition_missing"
}

#[async_trait]
impl BridgeDriver for PostgresDriver {
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        let inner = &self.inner;
        let mut outcomes = vec![SendOutcome::Delivered; batch.len()];
        let mut rows: Vec<(usize, Row)> = Vec::with_capacity(batch.len());
        for (i, message) in batch.iter().enumerate() {
            match Row::of_message(message) {
                Some(row) => rows.push((i, row)),
                None => {
                    outcomes[i] =
                        SendOutcome::Permanent("the message carries no journal record".into())
                }
            }
        }
        // Ranges of `rows` still to write; the left half is taken first.
        let mut pending: Vec<std::ops::Range<usize>> = vec![0..rows.len()];
        let mut ensured = false;
        let mut delivered_any = false;
        let mut deduplicated = 0u64;
        let mut degraded = 0u64;
        let mut failure: Option<DriverError> = None;
        while let Some(range) = pending.pop() {
            if range.is_empty() {
                continue;
            }
            let refs: Vec<&Row> = rows[range.clone()].iter().map(|(_, r)| r).collect();
            match inner.insert(&refs).await {
                Ok(written) => {
                    delivered_any = true;
                    deduplicated += refs.len() as u64 - written.min(refs.len() as u64);
                    *inner.write_alarm.lock() = None;
                }
                Err(e) if is_partition_missing(&e) => {
                    if inner.settings.managed && !ensured {
                        // The maintenance makes the partitions (and the
                        // DEFAULT one, when it is gone): then again.
                        ensured = true;
                        match inner.maintain_once().await {
                            Ok(_) => {
                                pending.push(range);
                                continue;
                            }
                            Err(m) => {
                                failure = Some(m);
                                pending.push(range);
                                break;
                            }
                        }
                    }
                    // Not a bad record: it waits for its partition (the
                    // administrator's or the maintenance of the next run), and
                    // is never split, refused or sent to the DLQ.
                    *inner.write_alarm.lock() = Some(DriverError::config(
                        "partition_missing",
                        "a record waits: no partition covers its day (create the partition)",
                    ));
                    failure = Some(e);
                    pending.push(range);
                    break;
                }
                Err(e) if is_table_missing(&e) && inner.settings.managed && !ensured => {
                    ensured = true;
                    // The table is gone (or never was): make it, and again.
                    match inner.maintain_once().await {
                        Ok(_) => pending.push(range),
                        Err(e) => {
                            failure = Some(e);
                            pending.push(range);
                            break;
                        }
                    }
                }
                Err(e) if is_data_error(&e) && range.len() > 1 => {
                    let mid = range.start + range.len() / 2;
                    pending.push(mid..range.end);
                    pending.push(range.start..mid);
                }
                Err(e) if is_data_error(&e) => {
                    // The one record the database refuses: its metadata is
                    // still worth keeping.
                    let (index, row) = &rows[range.start];
                    let slim = row.without_content();
                    if &slim == row {
                        outcomes[*index] = SendOutcome::Permanent(e.message.clone());
                        continue;
                    }
                    match inner.insert(&[&slim]).await {
                        Ok(written) => {
                            delivered_any = true;
                            degraded += 1;
                            deduplicated += 1 - written.min(1);
                        }
                        Err(e2) if is_data_error(&e2) => {
                            outcomes[*index] = SendOutcome::Permanent(e2.message.clone());
                        }
                        Err(e2) => {
                            failure = Some(e2);
                            pending.push(range);
                            break;
                        }
                    }
                }
                Err(e) => {
                    failure = Some(e);
                    pending.push(range);
                    break;
                }
            }
        }
        inner.count(route, |c| {
            c.deduplicated += deduplicated;
            c.degraded += degraded;
        });
        if let Some(e) = failure {
            // What was not written yet waits for the next round; a failure
            // before anything was written is the failure of the call.
            if !delivered_any {
                return Err(e);
            }
            for range in pending {
                for (index, _) in &rows[range] {
                    outcomes[*index] = SendOutcome::Transient(e.message.clone());
                }
            }
        }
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
        let maintenance = self.inner.alarm.lock().clone();
        maintenance.or_else(|| self.inner.write_alarm.lock().clone())
    }

    fn take_deduplicated(&self, route: &DriverRoute) -> u64 {
        self.inner
            .counters
            .lock()
            .get_mut(&route.route_id)
            .map_or(0, |c| std::mem::take(&mut c.deduplicated))
    }

    fn take_degraded(&self, route: &DriverRoute) -> u64 {
        self.inner
            .counters
            .lock()
            .get_mut(&route.route_id)
            .map_or(0, |c| std::mem::take(&mut c.degraded))
    }

    fn take_audit(&self) -> Vec<AuditNote> {
        std::mem::take(&mut *self.inner.notes.lock())
    }

    /// The table of the journal: whether it exists and whether the login may
    /// write to it. A managed journal whose table is missing will make it, if
    /// the login may.
    async fn probe(
        &self,
        routes: &[DriverRoute],
    ) -> Vec<(String, Result<PlaceState, DriverError>)> {
        let state = self.inner.probe_table().await;
        routes
            .iter()
            .map(|route| (route.route_id.clone(), state.clone()))
            .collect()
    }

    /// The version of the server: the journal needs PostgreSQL 13 or newer. The
    /// connection itself (TLS, login) was proven by the connect before.
    async fn check_endpoints(&self) -> Result<usize, EndpointFault> {
        match server_version(&self.inner.conn).await {
            Ok(version) if version >= MIN_SERVER_VERSION_NUM => Ok(0),
            Ok(_) => Err(EndpointFault {
                endpoint: "server_version".to_string(),
                error: DriverError::config(
                    "pg_version_unsupported",
                    "the journal needs PostgreSQL 13 or newer",
                ),
            }),
            Err(error) => Err(EndpointFault {
                endpoint: "server".to_string(),
                error,
            }),
        }
    }

    /// The names of the traffic statistics that tables of the schema which
    /// are not theirs hold: the statistics may share the schema of a journal.
    async fn names_taken(&self) -> Option<Result<Vec<String>, DriverError>> {
        Some(
            crate::metrics::traffic::pg::names_taken(&self.inner.conn, &self.inner.settings.schema)
                .await,
        )
    }

    async fn close(&self) {
        if let Some(task) = self.maintenance.lock().take() {
            task.abort();
        }
    }

    fn protocol(&self) -> Option<String> {
        Some("postgresql".to_string())
    }
}

impl Drop for PostgresDriver {
    fn drop(&mut self) {
        if let Some(task) = self.maintenance.lock().take() {
            task.abort();
        }
    }
}

impl Inner {
    async fn probe_table(&self) -> Result<PlaceState, DriverError> {
        let full = self.table();
        let row = self
            .conn
            .timed(self.conn.client().query_one(
                "SELECT to_regclass($1::text) IS NOT NULL, \
                 CASE WHEN to_regclass($1::text) IS NULL THEN false \
                      ELSE has_table_privilege($1::text, 'INSERT') END, \
                 has_database_privilege(current_database(), 'CREATE'), \
                 EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $2::text), \
                 CASE WHEN EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $2::text) \
                      THEN has_schema_privilege($2::text, 'CREATE') ELSE false END, \
                 CASE WHEN to_regclass($1::text) IS NULL THEN false \
                      ELSE pg_has_role(current_user, \
                           (SELECT relowner FROM pg_class WHERE oid = to_regclass($1::text)), \
                           'USAGE') END",
                &[&full, &self.settings.schema],
            ))
            .await?;
        let (
            exists,
            may_insert,
            may_create_in_database,
            schema_exists,
            may_create_in_schema,
            owns_table,
        ) = (
            row.get::<_, bool>(0),
            row.get::<_, bool>(1),
            row.get::<_, bool>(2),
            row.get::<_, bool>(3),
            row.get::<_, bool>(4),
            row.get::<_, bool>(5),
        );
        if exists {
            if !may_insert {
                return Err(DriverError::config(
                    "permission_denied",
                    "the role may not write to the table of the journal",
                ));
            }
            // A managed journal keeps its partitions: new ones need CREATE on
            // the schema, the retention drops old ones, which only the owner of
            // the table (or a member of the owning role) may. Without them the
            // writes work and the table fills up past the retention.
            if self.settings.managed && !(may_create_in_schema && owns_table) {
                return Err(DriverError::config(
                    "maintenance_permission_denied",
                    "the role may not maintain the partitions of the journal: it needs CREATE on the schema and to own the table",
                ));
            }
            return Ok(PlaceState::Exists);
        }
        if !self.settings.managed {
            return Err(DriverError::config(
                "table_missing",
                "the table of the journal does not exist: run the script of the schema",
            ));
        }
        // Whether the schema exists decides which right makes the table.
        if (schema_exists && may_create_in_schema) || (!schema_exists && may_create_in_database) {
            Ok(PlaceState::WillCreate)
        } else {
            Err(DriverError::config(
                "permission_denied",
                "the role may not create the schema or the table of the journal",
            ))
        }
    }
}
