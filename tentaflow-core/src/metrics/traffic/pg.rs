// ===== File: metrics/traffic/pg.rs - the shared PostgreSQL history of the traffic statistics =====
//
// PLAN-TB05-STATYSTYKI-DZIENNIK section 3.18. With `stats.storage = postgres`
// every node still writes its own file first; the shipper (`ship`) moves what the
// file holds into the two tables below, and a query for history reads them
// instead of asking every node (`cluster`).
//
//   Tables      `<schema>.traffic_minute` and `.traffic_hour`, the columns of
//               the file plus `node_id` in the key, partitioned by day on
//               `bucket_ms` (a bigint of milliseconds, so the key is the same in
//               the file and here) with a DEFAULT partition.
//   Writing     `INSERT ... SELECT FROM unnest(...) ON CONFLICT DO NOTHING`: a
//               row that is sent again changes nothing. The shipper only sends a
//               minute once it is over for good, so a row is final by then and
//               the role needs INSERT and SELECT only (no UPDATE).
//   Schema      `managed`: made or moved here (`migration`), with
//               `schema_version`, only when something is missing or not as this
//               layout has it (the statements take locks even where the object
//               is, and `CREATE SCHEMA IF NOT EXISTS` wants the right to create in
//               the database before it looks); the partitions of the days a batch
//               holds are made before it is written. `external`: the
//               administrator runs `external_script`, the same migration in one
//               transaction; nothing is changed here, a node only checks what it
//               finds (`check_tables`) and the maintenance only looks (and raises
//               `partition_missing`).
//   Migration   one transaction under the advisory lock of the statistics, so
//               two migrators, and the partitions any build makes, wait for each
//               other; the layout is read again under the lock. A newer layout
//               (`stats_schema_newer`) or a schema it does not move on its own
//               (`stats_schema_conflict`: a history under both the old and the new
//               names, a partition that is not what its name says) stops it with
//               nothing changed, and the layout is recorded only once the tables
//               are as it has them. Upgrades come from builds without these
//               statistics (decision 15 of the plan): a schema it refuses is one a
//               test build left, and the error points at the procedure that drops
//               the statistics and starts them again, never at a repair.
//   Maintenance every hour, under `pg_try_advisory_lock`, so of several nodes one
//               works: partitions for today and the next days, `DROP` of the ones
//               past the retention (the minute and hour settings of the fleet),
//               the DEFAULT partition cleaned. Every step is its own and a failed
//               one does not stop the rest. `lock_timeout` 5 s on the session, so a
//               write never waits long for the maintenance and the other way round.
//               A partition counts as the day its name says only when it is in
//               the schema of its table and its range is that UTC day; any other
//               one is reported (`partition_mismatch`) and never dropped.
//   Version     the version of this layout is kept in `<schema>.schema_version`,
//               the table the message journal keeps its version in, as the NEGATIVE
//               of the version (`-2`): the journal reads `max(version)` and so
//               never sees it, and this layout reads `min(version)`. A schema
//               of a newer layout is refused, in both modes.
//   Layout 1    kept the rows in `traffic_stats_minute` and `_hour`. Layout 2
//               binds a flow or step row to the topics of the definition that
//               ran (`metrics::traffic::flow_binding`), and builds of layout 1
//               would show such rows by the flow as it is now. They read those
//               tables by name, look at the version only when they connect in
//               `managed` mode and then only when all their tables exist, and
//               keep a connection for as long as it works. So the tables of
//               layout 1 move to the new names with every row (renamed, not
//               copied), and tables without columns take the old names: a
//               build of layout 1 that connects refuses the schema
//               (`stats_schema_newer`), and any of its statements fails,
//               whatever the mode and however old its connection.
//   Identity    a table counts as one of the statistics by its layout
//               (partitioned by range on `bucket_ms` bigint alone, with every
//               column of the statistics), never by its name alone: the table
//               of a message journal may have one of these names. A name the
//               statistics need held by a table that is not theirs
//               (`stats_name_taken`, SQLSTATE `TFS03`) refuses the schema with
//               nothing changed; such a table is never moved, renamed or
//               dropped, and the way out is another schema for the statistics
//               or another name for that table.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Datelike, NaiveDate};
use parking_lot::Mutex;
use serde_bytes::ByteBuf;
use tentaflow_protocol::environment::NodeEnvironment;
use tokio_postgres::types::ToSql;

use crate::bus::bridge::driver::{DriverError, ErrorClass, ResolvedHost};
use crate::bus::bridge::journal;
use crate::bus::bridge::model::BridgeSecret;
use crate::bus::bridge::tls::TlsBuilt;
use crate::pg::{connect, PgConnectOptions, PgConnection};

use super::hist::{DurHist, SizeHist, HIST_VERSION};
use super::query::{
    plan, Collector, HistoryBounds, Retention, Totals, TrafficQuery, TrafficResult, TrafficSource,
};
use super::store::{ShipBatch, ShipTable, TopicRows};
use super::{join_subject, TrafficKind, SUBJECT_SEP};

/// The layout this build writes; kept as `-STATS_SCHEMA_VERSION` in `schema_version`.
pub const STATS_SCHEMA_VERSION: i32 = 2;
/// PostgreSQL 13 or newer.
const MIN_SERVER_VERSION_NUM: i32 = 130_000;
/// Partitions are kept ready for today and this many days ahead.
const DAYS_AHEAD: i64 = 3;
const APPLICATION_NAME: &str = "tentaflow-traffic-stats";
/// How long a statement waits for a lock, on the session of the history.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// The most rows one statement carries.
const MAX_ROWS_PER_STATEMENT: usize = 5_000;
/// How often the maintenance runs.
pub const MAINTENANCE_EVERY: Duration = Duration::from_secs(3600);
const DAY_MS: i64 = 86_400_000;

pub const MINUTE_TABLE: &str = "traffic_minute";
pub const HOUR_TABLE: &str = "traffic_hour";
/// The tables of layout 1 and the ones of this layout their rows moved to.
const LAYOUT_1_TABLES: [(&str, &str); 2] = [
    ("traffic_stats_minute", MINUTE_TABLE),
    ("traffic_stats_hour", HOUR_TABLE),
];
/// The columns of a table of the statistics, the same in layout 1 and in this
/// one (`table_ddl`), with their types as `format_type` writes them.
const STATS_COLUMNS: [(&str, &str); 17] = [
    ("org_id", "text"),
    ("instance_id", "text"),
    ("kind", "text"),
    ("subject", "text"),
    ("node_id", "text"),
    ("bucket_ms", "bigint"),
    ("calls", "bigint"),
    ("records", "bigint"),
    ("errors", "bigint"),
    ("bytes", "bigint"),
    ("size_max", "bigint"),
    ("dur_sum_us", "bigint"),
    ("dur_max_us", "bigint"),
    ("size_hist", "bytea"),
    ("dur_hist", "bytea"),
    ("hist_version", "smallint"),
    ("shipped_at", "timestamp with time zone"),
];

fn table_name(table: ShipTable) -> &'static str {
    match table {
        ShipTable::Minute => MINUTE_TABLE,
        ShipTable::Hour => HOUR_TABLE,
    }
}

fn quoted(schema: &str, table: &str) -> String {
    format!("\"{schema}\".\"{table}\"")
}

/// Where and how to reach the database: what the shipper needs, wherever it was
/// taken from (the journal bridge of `stats.pg_bridge`, a test).
pub struct PgTarget {
    pub hosts: Vec<ResolvedHost>,
    pub database: String,
    pub user: String,
    /// `None` for a login with a client certificate.
    pub password: Option<BridgeSecret>,
    pub tls: Option<TlsBuilt>,
    pub env: NodeEnvironment,
    /// The administrator confirmed an unencrypted connection (`prod`).
    pub allow_unencrypted: bool,
    pub schema: String,
    /// The history makes and maintains its schema (`schema_mode = managed`);
    /// otherwise the administrator runs `external_script` and the history only
    /// checks.
    pub managed: bool,
}

impl PgTarget {
    /// How to connect; `application_name` is what the server shows.
    pub(crate) fn options(&self, application_name: &str) -> PgConnectOptions {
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
        options.tls = self.tls.clone();
        options.lock_timeout = Some(LOCK_TIMEOUT);
        options.allow_unencrypted = self.allow_unencrypted;
        options.application_name = application_name.to_string();
        options.require_read_write = true;
        options
    }

    /// Which database and schema the rows go to: what the ship marks of a node
    /// belong to.
    pub fn identity(&self) -> String {
        let mut hosts: Vec<String> = self
            .hosts
            .iter()
            .map(|h| {
                let port = h.addrs.first().map_or(0, |a| a.port());
                format!("{}:{port}", h.host)
            })
            .collect();
        hosts.sort();
        format!("{}/{}/{}", hosts.join(","), self.database, self.schema)
    }

    fn table(&self, table: &str) -> String {
        quoted(&self.schema, table)
    }

    fn lock_name(&self) -> String {
        lock_name(&self.schema)
    }
}

// ---------------------------------------------------------------------------
// Names and SQL
// ---------------------------------------------------------------------------

fn epoch() -> NaiveDate {
    NaiveDate::from_ymd_opt(1970, 1, 1).expect("the epoch is a date")
}

fn date_of(day: i64) -> NaiveDate {
    epoch() + chrono::Duration::days(day)
}

fn day_of_ms(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

fn partition_name(table: &str, day: i64) -> String {
    let date = date_of(day);
    format!(
        "{table}_p{:04}{:02}{:02}",
        date.year(),
        date.month(),
        date.day()
    )
}

/// The day (since the epoch) a partition name stands for; `None` for a name of
/// no date, such as `20260231`.
fn partition_day(table: &str, name: &str) -> Option<i64> {
    let digits = name.strip_prefix(table)?.strip_prefix("_p")?;
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(
        digits[..4].parse().ok()?,
        digits[4..6].parse().ok()?,
        digits[6..].parse().ok()?,
    )?;
    Some((date - epoch()).num_days())
}

fn bounds(day: i64) -> (i64, i64) {
    (day * DAY_MS, (day + 1) * DAY_MS)
}

/// The range `pg_get_expr` writes for a partition of a bigint key, `FOR VALUES
/// FROM ('a') TO ('b')`; `None` for any other bound (DEFAULT, MINVALUE, ...).
fn range_of(bound: &str) -> Option<(i64, i64)> {
    let rest = bound.strip_prefix("FOR VALUES FROM (")?;
    let (from, rest) = rest.split_once(") TO (")?;
    let to = rest.strip_suffix(')')?;
    let number = |text: &str| text.trim_matches('\'').parse::<i64>().ok();
    Some((number(from)?, number(to)?))
}

/// What a partition of a table of the statistics is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartitionOf {
    /// The day its name says, and its range is that UTC day.
    Day(i64),
    /// `<table>_default`, the DEFAULT partition.
    Default,
    /// In another schema, or its name and its range do not agree (a day that
    /// is not one, a range of another day or of more than one): not counted as
    /// a day and never dropped, since its name would drop other rows.
    Mismatch,
}

fn partition_of(table: &str, name: &str, same_schema: bool, bound: &str) -> PartitionOf {
    if !same_schema {
        return PartitionOf::Mismatch;
    }
    if name == format!("{table}_default") {
        return if bound == "DEFAULT" {
            PartitionOf::Default
        } else {
            PartitionOf::Mismatch
        };
    }
    match (partition_day(table, name), range_of(bound)) {
        (Some(day), Some(range)) if range == bounds(day) => PartitionOf::Day(day),
        _ => PartitionOf::Mismatch,
    }
}

/// The partitions of a table of the statistics, as the maintenance takes them.
#[derive(Debug, Default)]
struct Partitions {
    /// The ones that are the day their name says.
    days: Vec<(String, i64)>,
    /// The ones that are not (`PartitionOf::Mismatch`), by their schema and name.
    mismatched: Vec<String>,
}

fn table_ddl(schema: &str, table: &str) -> String {
    let full = quoted(schema, table);
    let default = quoted(schema, &format!("{table}_default"));
    format!(
        r#"CREATE TABLE IF NOT EXISTS {full} (
  org_id      text     NOT NULL,
  instance_id text     NOT NULL,
  kind        text     NOT NULL,
  subject     text     NOT NULL,
  node_id     text     NOT NULL,
  bucket_ms   bigint   NOT NULL,
  calls       bigint   NOT NULL,
  records     bigint   NOT NULL,
  errors      bigint   NOT NULL,
  bytes       bigint   NOT NULL,
  size_max    bigint   NOT NULL,
  dur_sum_us  bigint   NOT NULL,
  dur_max_us  bigint   NOT NULL,
  size_hist   bytea    NOT NULL,
  dur_hist    bytea    NOT NULL,
  hist_version smallint NOT NULL DEFAULT 1,
  shipped_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, instance_id, kind, subject, node_id, bucket_ms)
) PARTITION BY RANGE (bucket_ms);
CREATE INDEX IF NOT EXISTS "{table}_time" ON {full} (bucket_ms);
CREATE TABLE IF NOT EXISTS {default} PARTITION OF {full} DEFAULT;
"#
    )
}

/// SQLSTATEs the migration raises itself (`migration_error`): a schema of a
/// newer layout, one this build does not move on its own (a history under
/// both the old and the new names, a partition named another way, tables not
/// as this layout has them), and a name of the statistics a table that is not
/// theirs holds.
const STATE_NEWER: &str = "TFS01";
const STATE_CONFLICT: &str = "TFS02";
const STATE_NAME_TAKEN: &str = "TFS03";

/// The HINT of a refused schema (`TFS02`): the statistics of the schema are
/// dropped and made again, never repaired by hand (decision 15 of the plan).
/// Plain ASCII without quotes: it sits in a string literal of the script.
const RESET_HINT: &str = "Stop every node that writes statistics to this schema and every job that makes \
its partitions, drop the objects of the statistics in one transaction as docs/BUS_MOSTKI.md, section \
Odmowa TFS02, shows (the journal and its tables stay), and run the script again. The history of the \
statistics in this schema is lost.";

/// The HINT of a name of the statistics a table that is not theirs holds
/// (`TFS03`): nothing of the statistics is there to drop, the names must part.
/// Plain ASCII without quotes, as `RESET_HINT`.
const NAME_TAKEN_HINT: &str = "The statistics never move, rename or drop a table that is not theirs. Keep \
the statistics in another schema (choose for them a journal bridge of another schema), or give that table \
another name (for a message journal: the table in the settings of its bridge), and run the script again.";

/// The last day whose `YYYYMMDD` has four digits of year, in milliseconds.
const LAST_DAY_MS: i64 = 2_932_896 * DAY_MS;

fn literal(text: &str) -> String {
    text.replace('\'', "''")
}

/// The advisory lock of the statistics of `schema`: the maintenance, the
/// partitions every build makes and the migration all take it, and so does a
/// message journal of the schema while it makes its tables
/// (`bus::bridge::journal::postgres`): both make the schema and
/// `schema_version`. The name stays as it is in every release.
pub(crate) fn lock_name(schema: &str) -> String {
    format!("{schema}.traffic_stats")
}

/// The OID of the relation `table` of `schema` (NULL when there is none), as
/// SQL.
fn oid_sql(schema: &str, table: &str) -> String {
    format!(
        "(SELECT c.oid FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = '{}' AND c.relname = '{table}')",
        literal(schema)
    )
}

/// Whether the relation of `oid` (SQL, NULL: none) has every column of the
/// statistics, as SQL.
fn stats_columns_sql(oid: &str) -> String {
    let wanted: Vec<String> = STATS_COLUMNS
        .iter()
        .map(|(name, kind)| format!("('{name}', '{kind}')"))
        .collect();
    format!(
        "(NOT EXISTS (SELECT 1 FROM (VALUES {}) AS want(name, kind) WHERE NOT EXISTS \
         (SELECT 1 FROM pg_attribute a WHERE a.attrelid = {oid} AND a.attname = want.name \
         AND NOT a.attisdropped AND format_type(a.atttypid, a.atttypmod) = want.kind)))",
        wanted.join(", ")
    )
}

/// Whether the relation of `oid` (SQL, NULL: none) is a table of the
/// statistics, of layout 1 or this one: partitioned by range on `bucket_ms`
/// (bigint) alone, with every column of the statistics. The table of a
/// journal is partitioned on `published_at`, so one under a name of the
/// statistics is never taken for theirs.
fn stats_table_sql(oid: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM pg_partitioned_table pt JOIN pg_attribute k \
         ON k.attrelid = pt.partrelid AND k.attnum = pt.partattrs[0] \
         WHERE pt.partrelid = {oid} AND pt.partstrat = 'r' AND pt.partnatts = 1 \
         AND k.attname = 'bucket_ms' AND format_type(k.atttypid, k.atttypmod) = 'bigint') \
         AND {})",
        stats_columns_sql(oid)
    )
}

/// Whether the relation of `oid` (SQL, NULL: none) is a plain table without
/// columns that is no partition: what the move of layout 1 leaves under the
/// old names (`layout_1_moved`).
fn fence_sql(oid: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM pg_class f WHERE f.oid = {oid} AND f.relkind = 'r' \
         AND NOT f.relispartition AND NOT EXISTS (SELECT 1 FROM pg_attribute a \
         WHERE a.attrelid = f.oid AND a.attnum > 0 AND NOT a.attisdropped))"
    )
}

/// The names of the statistics in `schema` that a relation which is not
/// theirs holds, as a SQL expression of type `text[]` (`<schema>.<name>`;
/// empty: none). Theirs is: under `traffic_minute` and `traffic_hour` a table
/// of the statistics (`stats_table_sql`); under the names of layout 1 the
/// same, or a table without columns the move left; under the `_default` of
/// each a table with the columns of the statistics (a partition, or one that
/// was detached, which `problems_sql` refuses), or a table without columns
/// under the old names. Anything else (the table of a journal, its view, a
/// table of the administrator) is never moved, renamed or dropped, so the
/// schema is refused.
fn foreign_sql(schema: &str) -> String {
    let lit = literal(schema);
    let mut checks = Vec::new();
    for (old, new) in LAYOUT_1_TABLES {
        for (name, layout_1) in [(new, false), (old, true)] {
            for (table, parent) in [(name.to_string(), true), (format!("{name}_default"), false)] {
                let oid = oid_sql(schema, &table);
                let mut theirs = if parent {
                    stats_table_sql(&oid)
                } else {
                    stats_columns_sql(&oid)
                };
                if layout_1 {
                    theirs = format!("({theirs} OR {})", fence_sql(&oid));
                }
                checks.push(format!(
                    "CASE WHEN {oid} IS NOT NULL AND NOT {theirs} THEN '{lit}.{table}' END"
                ));
            }
        }
    }
    format!("array_remove(ARRAY[{}]::text[], NULL)", checks.join(", "))
}

/// The names of the statistics that relations which are not theirs hold in
/// `schema` (`foreign_sql`, what refuses the schema with `stats_name_taken`,
/// SQLSTATE `TFS03`), without the schema. The connection test of a journal
/// reads it, so the collision is said before the statistics are pointed at
/// the schema, not raised as their alarm afterwards.
pub(crate) async fn names_taken(
    conn: &PgConnection,
    schema: &str,
) -> Result<Vec<String>, DriverError> {
    let row = conn
        .timed(
            conn.client()
                .query_one(&format!("SELECT {}", foreign_sql(schema)), &[]),
        )
        .await?;
    let prefix = format!("{schema}.");
    Ok(row
        .get::<_, Vec<String>>(0)
        .into_iter()
        .map(|name| {
            name.strip_prefix(&prefix)
                .map_or(name.clone(), str::to_string)
        })
        .collect())
}

/// Refuses, before anything changes, a schema where a table that is not of
/// the statistics holds a name they need (`foreign_sql`).
fn foreign_refused(schema: &str) -> String {
    format!(
        r#"DO $tf$
DECLARE taken text[] := {foreign};
BEGIN
  IF cardinality(taken) > 0 THEN
    RAISE EXCEPTION 'a table that is not one of the traffic statistics holds a name they need: %; nothing was changed', array_to_string(taken, ', ')
      USING ERRCODE = '{STATE_NAME_TAKEN}', HINT = '{NAME_TAKEN_HINT}';
  END IF;
END $tf$;
"#,
        foreign = foreign_sql(schema),
    )
}

/// What keeps `schema` from being one of this layout, as a SQL expression of
/// type `text[]` (empty: nothing): both tables of the statistics
/// (`stats_table_sql`), each with its DEFAULT partition, and no name of
/// layout 1 holding a table of the statistics, which would be a history a run
/// that stopped halfway left behind. Read when a node opens the history, and
/// by the migration before it records the layout. A name a table that is not
/// of the statistics holds is `foreign_sql`.
fn problems_sql(schema: &str) -> String {
    let lit = literal(schema);
    let mut checks = Vec::new();
    for table in [MINUTE_TABLE, HOUR_TABLE] {
        checks.push(format!(
            "CASE WHEN NOT {} THEN '{table} is not a partitioned table of the statistics' END",
            stats_table_sql(&oid_sql(schema, table))
        ));
        checks.push(format!(
            "CASE WHEN NOT EXISTS (SELECT 1 FROM pg_inherits i JOIN pg_class p ON p.oid = i.inhparent \
             JOIN pg_class c ON c.oid = i.inhrelid JOIN pg_namespace n ON n.oid = p.relnamespace \
             WHERE n.nspname = '{lit}' AND p.relname = '{table}' AND c.relname = '{table}_default' \
             AND c.relnamespace = p.relnamespace AND pg_get_expr(c.relpartbound, c.oid) = 'DEFAULT') \
             THEN '{table}_default is not the DEFAULT partition of {table}' END"
        ));
    }
    for (old, _) in LAYOUT_1_TABLES {
        checks.push(format!(
            "CASE WHEN {} THEN '{old} is still a table of the statistics (a history of layout 1)' END",
            stats_table_sql(&oid_sql(schema, old))
        ));
    }
    format!("array_remove(ARRAY[{}]::text[], NULL)", checks.join(", "))
}

/// Refuses a schema of a newer layout before anything changes.
fn newer_refused(schema: &str) -> String {
    let versions = literal(&quoted(schema, "schema_version"));
    let lit = literal(schema);
    format!(
        r#"DO $tf$
DECLARE oldest integer;
BEGIN
  IF to_regclass('{versions}') IS NOT NULL THEN
    EXECUTE 'SELECT min(version) FROM {versions} WHERE version < 0' INTO oldest;
    IF oldest < -{STATS_SCHEMA_VERSION} THEN
      RAISE EXCEPTION 'the statistics in schema {lit} are of layout %, newer than this build knows ({STATS_SCHEMA_VERSION}); nothing was changed', -oldest
        USING ERRCODE = '{STATE_NEWER}';
    END IF;
  END IF;
END $tf$;
"#
    )
}

/// Moves a table of layout 1 to its name in this layout, with its partitions
/// (`<table>_pYYYYMMDD`, `<table>_default`) and its index, then puts a table
/// without columns under every old name (see the head of the file). The old
/// table is locked before its partitions are listed: a partition another
/// process (a build of layout 1, a job of the administrator) attaches
/// meanwhile is either listed and moved, or waits and then finds a table
/// without columns. Refused, with nothing changed, when the new name is taken
/// too, or a partition is not what its name says: the maintenance takes the
/// day of a partition from its name and drops it by that day, so a partition
/// in another schema, of a range that is not the UTC day of its name (a name
/// of no date, another day, more than a day), or whose new name another table
/// holds is not moved. Only a table of the statistics (`stats_table_sql`)
/// moves: the migration refused any other one under the old name before
/// (`foreign_refused`), and one without columns is what an earlier move left.
fn layout_1_moved(schema: &str, (old, new): (&str, &str)) -> String {
    let lit = literal(schema);
    let old_full = quoted(schema, old);
    let partition_hint = format!(
        "Each partition of {lit}.{old} must be in schema {lit} and cover one UTC day (bucket_ms from its \
         midnight to the next) and be named {old}_pYYYYMMDD after it, or be the DEFAULT partition {old}_default. \
         Rename a partition that covers one day; otherwise: {RESET_HINT}"
    );
    let mut sql = format!(
        r#"DO $tf$
DECLARE part record; span text[]; first_ms bigint; named text; target text;
BEGIN
  IF NOT {old_is_stats} THEN
    RETURN;
  END IF;
  IF {new_oid} IS NOT NULL THEN
    RAISE EXCEPTION 'both {lit}.{old} (layout 1) and {lit}.{new} exist: an earlier run stopped halfway or a test build left them; nothing was changed'
      USING ERRCODE = '{STATE_CONFLICT}', HINT = '{RESET_HINT}';
  END IF;
  LOCK TABLE {old_full} IN ACCESS EXCLUSIVE MODE;
  FOR part IN SELECT c.relname, n.nspname, c.relnamespace = p.relnamespace AS here,
                     pg_get_expr(c.relpartbound, c.oid) AS bound
              FROM pg_inherits i JOIN pg_class c ON c.oid = i.inhrelid
              JOIN pg_class p ON p.oid = i.inhparent JOIN pg_namespace n ON n.oid = c.relnamespace
              WHERE i.inhparent = '{old_full}'::regclass LOOP
    IF NOT part.here THEN
      RAISE EXCEPTION 'partition %.% of {lit}.{old} is in another schema; nothing was changed', part.nspname, part.relname
        USING ERRCODE = '{STATE_CONFLICT}', HINT = '{partition_hint}';
    END IF;
    named := NULL;
    IF part.bound = 'DEFAULT' THEN
      named := '{old}_default';
    ELSE
      span := regexp_match(part.bound, '^FOR VALUES FROM \(''?(-?[0-9]{{1,19}})''?\) TO \(''?(-?[0-9]{{1,19}})''?\)$');
      IF span IS NOT NULL THEN
        first_ms := span[1]::bigint;
        IF first_ms BETWEEN 0 AND {LAST_DAY_MS} AND first_ms % {DAY_MS} = 0 THEN
          IF span[2]::bigint = first_ms + {DAY_MS} THEN
            named := '{old}_p' || to_char(date '1970-01-01' + (first_ms / {DAY_MS})::integer, 'YYYYMMDD');
          END IF;
        END IF;
      END IF;
    END IF;
    IF named IS DISTINCT FROM part.relname THEN
      RAISE EXCEPTION 'partition {lit}.% of {lit}.{old} (%) is not named after the one UTC day its range covers; nothing was changed', part.relname, part.bound
        USING ERRCODE = '{STATE_CONFLICT}', HINT = '{partition_hint}';
    END IF;
    target := '{new}' || substr(part.relname, {cut});
    IF to_regclass(format('%I.%I', '{lit}', target)) IS NOT NULL THEN
      RAISE EXCEPTION 'partition {lit}.% of {lit}.{old} would take the name {lit}.%, which another table holds; nothing was changed', part.relname, target
        USING ERRCODE = '{STATE_CONFLICT}', HINT = '{RESET_HINT}';
    END IF;
    EXECUTE format('ALTER TABLE %I.%I RENAME TO %I', '{lit}', part.relname, target);
  END LOOP;
  ALTER TABLE {old_full} RENAME TO "{new}";
  ALTER INDEX IF EXISTS {old_index} RENAME TO "{new}_time";
END $tf$;
"#,
        old_is_stats = stats_table_sql(&oid_sql(schema, old)),
        new_oid = oid_sql(schema, new),
        cut = old.len() + 1,
        old_index = quoted(schema, &format!("{old}_time")),
    );
    for name in [old.to_string(), format!("{old}_default")] {
        let full = quoted(schema, &name);
        sql.push_str(&format!(
            "CREATE TABLE IF NOT EXISTS {full} ();\n\
             COMMENT ON TABLE {full} IS 'TentaFlow statistics of layout 1 moved to {new}; left without columns so that a build of layout 1 refuses this schema';\n"
        ));
    }
    sql
}

/// Makes the partition of `day` when it is missing, with the rows of that day
/// the DEFAULT partition holds (PostgreSQL refuses a partition whose range the
/// DEFAULT one has rows in), as `PgHistory::create_partition` does.
fn day_partition(schema: &str, table: &str, day: i64) -> String {
    let part = quoted(schema, &partition_name(table, day));
    let parent = quoted(schema, table);
    let default = quoted(schema, &format!("{table}_default"));
    let (from, to) = bounds(day);
    format!(
        r#"DO $tf$
BEGIN
  IF to_regclass('{part}') IS NULL THEN
    CREATE TABLE {part} (LIKE {parent} INCLUDING DEFAULTS);
    WITH moved AS (DELETE FROM {default} WHERE bucket_ms >= {from} AND bucket_ms < {to} RETURNING *)
      INSERT INTO {part} SELECT * FROM moved;
    ALTER TABLE {parent} ATTACH PARTITION {part} FOR VALUES FROM ({from}) TO ({to});
  END IF;
END $tf$;
"#
    )
}

/// The statements that bring `schema` to this layout, for one transaction:
/// one batch on a node (`PgHistory::migrate`), `BEGIN` ... `COMMIT` in the
/// script. The advisory lock comes first, so two migrators (and the
/// partitions any build makes under the same lock) wait for each other, and
/// the layout is read again under it. `partitions_from`: the day from which
/// the partitions of the first days are made (the script). The layout is
/// recorded last, once the tables are as it has them.
fn migration(schema: &str, with_schema: bool, partitions_from: Option<i64>) -> String {
    let mut sql = format!(
        "SELECT pg_advisory_xact_lock(hashtext('{}'));\n",
        literal(&lock_name(schema))
    );
    sql.push_str(&newer_refused(schema));
    sql.push_str(&foreign_refused(schema));
    if with_schema {
        sql.push_str(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\";\n"));
    }
    for tables in LAYOUT_1_TABLES {
        sql.push_str(&layout_1_moved(schema, tables));
    }
    sql.push_str(&table_ddl(schema, MINUTE_TABLE));
    sql.push_str(&table_ddl(schema, HOUR_TABLE));
    let versions = quoted(schema, "schema_version");
    sql.push_str(&format!(
        "CREATE TABLE IF NOT EXISTS {versions} (version integer PRIMARY KEY, installed_at timestamptz NOT NULL DEFAULT now());\n"
    ));
    if let Some(today) = partitions_from {
        for table in [MINUTE_TABLE, HOUR_TABLE] {
            for day in today..=today + DAYS_AHEAD {
                sql.push_str(&day_partition(schema, table, day));
            }
        }
    }
    sql.push_str(&format!(
        r#"DO $tf$
DECLARE problems text[] := {problems};
BEGIN
  IF cardinality(problems) > 0 THEN
    RAISE EXCEPTION 'the statistics in schema {lit} are not as layout {STATS_SCHEMA_VERSION} has them (%); nothing was changed', array_to_string(problems, '; ')
      USING ERRCODE = '{STATE_CONFLICT}', HINT = '{RESET_HINT}';
  END IF;
END $tf$;
INSERT INTO {versions} (version) VALUES (-{STATS_SCHEMA_VERSION}) ON CONFLICT DO NOTHING;
"#,
        problems = problems_sql(schema),
        lit = literal(schema),
    ));
    sql
}

/// What the administrator runs for a history in `external` mode ("Pokaz skrypt
/// SQL"): one transaction that makes or moves the schema (`migration`), the
/// partitions of the first days and the rights of the role the bridge logs in
/// as: `INSERT` and `SELECT` on the two tables and `SELECT` of the version
/// column, which a node reads when it connects; nothing that creates or
/// changes a table. A partition per day is then the job of the administrator
/// (a cron job or pg_partman); the node raises an alarm when tomorrow's is
/// missing.
///
/// The schema and the role end up in statements the administrator runs with
/// higher rights, so both must be plain identifiers (`[a-z_][a-z0-9_]*`).
///
/// `schema_version` is shared with the message journal and is often its
/// owner's. A `GRANT` of a right the role running the script holds without
/// the grant option only warns, so before `COMMIT` the script reads the
/// rights the role of the bridge ends up with (`granted`) and stops, with
/// nothing changed, when one is missing.
pub fn external_script(schema: &str, role: &str, today_ms: i64) -> Result<String, String> {
    journal::identifier("schema", schema, 40).map_err(|e| e.message)?;
    journal::identifier("role", role, 63).map_err(|e| e.message)?;
    let mut script = String::from(
        "-- TentaBus traffic statistics: schema for a database the node does not manage.\n\
         -- Run it as a role that has:\n\
         --   * CREATE on the database;\n\
         --   * CREATE on the schema and USAGE on it WITH GRANT OPTION, unless it owns the schema;\n\
         --   * the ownership of the tables of the statistics that exist already;\n\
         --   * SELECT and INSERT on schema_version, which the message journal shares, and\n\
         --     SELECT (version) on it WITH GRANT OPTION, unless it owns that table.\n\
         -- Simplest: the owner of the schema and of schema_version (the role that ran the script\n\
         -- of the journal), with CREATE on the database.\n\
         -- It is one transaction: when a statement fails, nothing changes (also in a client that\n\
         -- goes on after an error), and it can run again. Run it on its own, not inside an open\n\
         -- transaction. It refuses a schema of a newer layout (SQLSTATE TFS01), a schema it does\n\
         -- not move on its own (TFS02: a history under both the old and the new names, a partition\n\
         -- of the older layout that is not the UTC day its name says, or in another schema), a\n\
         -- name of the statistics held by a table that is not theirs, such as a message journal\n\
         -- (TFS03: it never moves, renames or drops such a table) and a role of the bridge that\n\
         -- would lack a right it grants (42501); the error and its hint say what to do. A table\n\
         -- counts as one of the statistics by its layout (partitioned by range on bucket_ms bigint,\n\
         -- with their columns), not by its name. Tables of the older layout (traffic_stats_minute,\n\
         -- traffic_stats_hour) move with their rows and partitions to traffic_minute and\n\
         -- traffic_hour; tables without columns stay under the old names, so a node of an older\n\
         -- build reads nothing. Rows the DEFAULT partition holds for a day the script makes a\n\
         -- partition for move into that partition: generate the script again right before\n\
         -- running it.\n\
         BEGIN;\n",
    );
    script.push_str(&migration(schema, true, Some(day_of_ms(today_ms))));
    script.push_str(&format!(
        "-- Partitions: one per UTC day named <table>_pYYYYMMDD (bucket_ms in milliseconds), from today\n\
         -- to three days ahead, and drop the ones past the retention of the statistics. A job that\n\
         -- makes them uses the new names and takes the advisory lock first:\n\
         -- SELECT pg_advisory_xact_lock(hashtext('{lock}'));\n\
         -- The role of the bridge writes and reads rows and reads the layout; it makes nothing.\n\
         GRANT USAGE ON SCHEMA \"{schema}\" TO \"{role}\";\n\
         GRANT INSERT, SELECT ON {}, {} TO \"{role}\";\n\
         GRANT SELECT (version) ON {} TO \"{role}\";\n",
        quoted(schema, MINUTE_TABLE),
        quoted(schema, HOUR_TABLE),
        quoted(schema, "schema_version"),
        lock = literal(&lock_name(schema)),
    ));
    script.push_str(&granted(schema, role));
    script.push_str("COMMIT;\n");
    Ok(script)
}

/// Stops the script, with nothing changed, when the role of the bridge would
/// lack a right it needs: what it holds in the end, by every way it holds it,
/// not what the `GRANT` statements said.
fn granted(schema: &str, role: &str) -> String {
    let lit = literal(schema);
    format!(
        r#"DO $tf$
DECLARE missing text[] := ARRAY[]::text[]; t text; p text;
BEGIN
  IF NOT has_schema_privilege('{role}', '{lit}', 'USAGE') THEN
    missing := missing || 'USAGE ON SCHEMA {lit}'::text;
  END IF;
  FOREACH t IN ARRAY ARRAY['{MINUTE_TABLE}', '{HOUR_TABLE}'] LOOP
    FOREACH p IN ARRAY ARRAY['INSERT', 'SELECT'] LOOP
      IF NOT has_table_privilege('{role}', format('%I.%I', '{lit}', t), p) THEN
        missing := missing || format('%s ON {lit}.%s', p, t);
      END IF;
    END LOOP;
  END LOOP;
  IF NOT has_column_privilege('{role}', format('%I.%I', '{lit}', 'schema_version'), 'version', 'SELECT') THEN
    missing := missing || 'SELECT (version) ON {lit}.schema_version'::text;
  END IF;
  IF cardinality(missing) > 0 THEN
    RAISE EXCEPTION 'the role {role} of the bridge would lack %: the role running the script cannot grant it; nothing was changed', array_to_string(missing, ', ')
      USING ERRCODE = '42501',
            HINT = 'Run the script as the owner of schema {lit} and of {lit}.schema_version (the role that ran the script of the journal), with CREATE on the database, or have that owner grant the role running it USAGE ON SCHEMA {lit} and SELECT (version) ON {lit}.schema_version WITH GRANT OPTION.';
  END IF;
END $tf$;
"#
    )
}

/// A failure of the migration: the refusals it raises itself have codes of
/// their own.
fn migration_error(error: &tokio_postgres::Error) -> DriverError {
    let Some(db) = error.as_db_error() else {
        return crate::pg::map_error(error);
    };
    match db.code().code() {
        STATE_NEWER => newer_layout(),
        STATE_CONFLICT => {
            // Our own text, naming tables of the schema only.
            tracing::warn!(
                detail = db.message(),
                "traffic statistics: the schema is not one this build moves"
            );
            schema_conflict()
        }
        STATE_NAME_TAKEN => {
            tracing::warn!(
                detail = db.message(),
                "traffic statistics: a table that is not theirs holds a name they need"
            );
            name_taken()
        }
        _ => crate::pg::map_error(error),
    }
}

/// A name of the statistics a table that is not theirs holds (`foreign_sql`):
/// no reset helps, the names must part.
fn name_taken() -> DriverError {
    DriverError::config(
        "stats_name_taken",
        "a table that is not one of the statistics (a message journal of that name, a table of the \
         administrator) holds a name they need; nothing was changed: keep the statistics in another \
         schema, or give that table another name",
    )
}

/// Refuses a schema where a table that is not of the statistics holds a name
/// they need (`foreign_sql`), whatever else it holds.
fn refuse_foreign(foreign: &[String]) -> Result<(), DriverError> {
    if foreign.is_empty() {
        return Ok(());
    }
    tracing::warn!(
        tables = ?foreign,
        "traffic statistics: tables that are not theirs hold names they need"
    );
    Err(name_taken())
}

fn newer_layout() -> DriverError {
    DriverError::config(
        "stats_schema_newer",
        "the schema of the statistics was made by a newer version",
    )
}

fn schema_conflict() -> DriverError {
    DriverError::config(
        "stats_schema_conflict",
        "the schema of the statistics is not one this version moves on its own; nothing was changed: \
         the script of the schema says why, and docs/BUS_MOSTKI.md (Odmowa TFS02) what to do",
    )
}

fn insert_sql(schema: &str, table: &str) -> String {
    format!(
        "INSERT INTO {} (org_id, instance_id, kind, subject, node_id, bucket_ms, calls, records, \
         errors, bytes, size_max, dur_sum_us, dur_max_us, size_hist, dur_hist, hist_version) \
         SELECT org_id, instance_id, kind, subject, node_id, bucket_ms, calls, records, errors, \
         bytes, size_max, dur_sum_us, dur_max_us, size_hist, dur_hist, hist_version \
         FROM unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::bigint[], \
         $7::bigint[], $8::bigint[], $9::bigint[], $10::bigint[], $11::bigint[], $12::bigint[], \
         $13::bigint[], $14::bytea[], $15::bytea[], $16::smallint[]) \
         AS u(org_id, instance_id, kind, subject, node_id, bucket_ms, calls, records, errors, \
         bytes, size_max, dur_sum_us, dur_max_us, size_hist, dur_hist, hist_version) \
         ON CONFLICT DO NOTHING",
        quoted(schema, table)
    )
}

/// A text for a `text` column: PostgreSQL has no NUL there.
fn clean(text: &str) -> String {
    if text.contains('\0') {
        text.replace('\0', "\u{FFFD}")
    } else {
        text.to_string()
    }
}

// ---------------------------------------------------------------------------
// Erasing
// ---------------------------------------------------------------------------

async fn connect_to_erase(target: &PgTarget) -> Result<PgConnection, DriverError> {
    let mut options = target.options(APPLICATION_NAME);
    options.application_name = "tentaflow-erasure".to_string();
    connect(&options).await
}

/// A deletion that did not get through, with what it had done by then.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct EraseStopped {
    pub error: DriverError,
    /// Rows that are gone for certain.
    pub deleted: u64,
    /// The database was reached, so more may have gone than `deleted`: of the
    /// table it broke off in, nobody knows how many.
    pub reached: bool,
}

/// Deletes the rows of `org_id` from `tables` of the target's schema (the two of
/// the statistics, or the table of a message journal). What is not there holds
/// nothing: the schema is never made for this.
pub async fn erase_org(
    target: &PgTarget,
    tables: &[&str],
    org_id: &str,
) -> Result<u64, EraseStopped> {
    let stopped = |error, deleted, reached| EraseStopped {
        error,
        deleted,
        reached,
    };
    let conn = connect_to_erase(target)
        .await
        .map_err(|e| stopped(e, 0, false))?;
    let mut deleted = 0;
    for table in tables {
        deleted +=
            crate::pg::delete_matching(&conn, &target.schema, table, "org_id = $1", &[&org_id])
                .await
                .map_err(|e| stopped(e, deleted, true))?;
    }
    Ok(deleted)
}

/// How many rows of `org_id` are in `tables`; a missing table has none.
pub async fn count_org(
    target: &PgTarget,
    tables: &[&str],
    org_id: &str,
) -> Result<u64, DriverError> {
    let conn = connect_to_erase(target).await?;
    let mut rows = 0;
    for table in tables {
        let counted = conn
            .timed(conn.client().query_one(
                &format!(
                    "SELECT count(*) FROM {} WHERE org_id = $1",
                    target.table(table)
                ),
                &[&org_id],
            ))
            .await;
        match counted {
            Ok(row) => rows += row.get::<_, i64>(0).max(0) as u64,
            Err(e) if e.code == "table_missing" => {}
            Err(e) => return Err(e),
        }
    }
    Ok(rows)
}

/// The script that does the same in a database the node may not delete from.
/// `tables` with `schema` are identifiers the bridge settings already checked;
/// the organization id goes in as a quoted text.
pub fn erase_org_script(schema: &str, tables: &[&str], org_id: &str) -> String {
    let mut script = String::from("BEGIN;\n");
    for table in tables {
        script.push_str(&format!(
            "DELETE FROM {} WHERE org_id = '{}';\n",
            quoted(schema, table),
            literal(org_id)
        ));
    }
    script.push_str("COMMIT;\n");
    script
}

/// Deletes the rows of a deleted topic from the shared history, whichever node
/// wrote them, and takes it out of the binding of the flow and step rows that
/// name it (`StatsStore::erase_topic` does the same in the file of a node). Only
/// rows of buckets that ended before the topic that has the name now was made:
/// a node that comes back late must not take what others wrote for that one. A
/// node that knows of the delete alone takes what `node_id` (itself) wrote and,
/// of the others, what ended before the delete: it cannot tell whether one of
/// them has the topic again.
pub async fn erase_topic(
    target: &PgTarget,
    rows: &TopicRows<'_>,
    node_id: &str,
) -> Result<u64, DriverError> {
    let conn = connect_to_erase(target).await?;
    let mut deleted = 0;
    for table in [ShipTable::Minute, ShipTable::Hour] {
        let (own, any) = rows.last_shared_buckets(table.step_ms());
        let node = clean(node_id);
        let name = table_name(table);
        let schema = &target.schema;
        deleted += crate::pg::delete_matching(
            &conn,
            schema,
            name,
            "org_id = $1 AND instance_id = $2 AND kind IN ('publish', 'consume', 'fetch') \
             AND (subject = $3 OR starts_with(subject, $3 || chr(31))) \
             AND (bucket_ms <= $4 OR (node_id = $5 AND bucket_ms <= $6))",
            &[
                &rows.org_id,
                &rows.instance_id,
                &rows.topic,
                &any,
                &node,
                &own,
            ],
        )
        .await?;
        let full = quoted(schema, name);
        let bound = conn
            .timed(conn.client().query(
                &format!(
                    "SELECT DISTINCT kind, subject FROM {full} \
                     WHERE org_id = $1 AND kind IN ('flow', 'step') \
                     AND (bucket_ms <= $2 OR (node_id = $3 AND bucket_ms <= $4))"
                ),
                &[&rows.org_id, &any, &node, &own],
            ))
            .await;
        let bound = match bound {
            Ok(bound) => bound,
            Err(e) if e.code == "table_missing" => continue,
            Err(e) => return Err(e),
        };
        for row in bound {
            let (kind, subject): (String, String) = (row.get(0), row.get(1));
            let Some(unbound) =
                TrafficKind::parse(&kind).and_then(|kind| rows.unbound(kind, &subject))
            else {
                continue;
            };
            conn.timed(conn.client().execute(
                &format!(
                    "INSERT INTO {full} (org_id, instance_id, kind, subject, node_id, bucket_ms, \
                     calls, records, errors, bytes, size_max, dur_sum_us, dur_max_us, size_hist, \
                     dur_hist, hist_version) \
                     SELECT org_id, instance_id, kind, $4, node_id, bucket_ms, calls, records, \
                     errors, bytes, size_max, dur_sum_us, dur_max_us, size_hist, dur_hist, \
                     hist_version FROM {full} \
                     WHERE org_id = $1 AND kind = $2 AND subject = $3 \
                     AND (bucket_ms <= $5 OR (node_id = $6 AND bucket_ms <= $7)) \
                     ON CONFLICT DO NOTHING"
                ),
                &[&rows.org_id, &kind, &subject, &unbound, &any, &node, &own],
            ))
            .await?;
            crate::pg::delete_matching(
                &conn,
                schema,
                name,
                "org_id = $1 AND kind = $2 AND subject = $3 \
                 AND (bucket_ms <= $4 OR (node_id = $5 AND bucket_ms <= $6))",
                &[&rows.org_id, &kind, &subject, &any, &node, &own],
            )
            .await?;
        }
    }
    Ok(deleted)
}

// ---------------------------------------------------------------------------
// The connection
// ---------------------------------------------------------------------------

/// What one run of the maintenance did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MaintenanceReport {
    /// Another node held the lock and did the work.
    pub skipped: bool,
    pub created: Vec<String>,
    pub dropped: Vec<String>,
    /// The steps that failed. A failed step does not stop the others.
    pub failed: Vec<FailedStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedStep {
    pub step: &'static str,
    pub code: String,
    /// `transient`, `auth`, `config` or `unsupported`.
    pub class: &'static str,
}

impl MaintenanceReport {
    fn fail(&mut self, step: &'static str, error: &DriverError) {
        tracing::warn!(step, code = %error.code, "traffic statistics: a step of the maintenance failed");
        self.failed.push(FailedStep {
            step,
            code: error.code.clone(),
            class: match error.class {
                ErrorClass::Transient => "transient",
                ErrorClass::Auth => "auth",
                ErrorClass::Config => "config",
                ErrorClass::Unsupported => "unsupported",
            },
        });
    }
}

/// What a shipped batch did in the database.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShipResult {
    pub sent: u64,
    /// Rows that were not there yet.
    pub inserted: u64,
}

/// What a node sees of the schema when it connects (`PgHistory::shape`).
struct Shape {
    schema: bool,
    /// Both tables of this layout exist.
    tables: bool,
    /// `schema_version` exists.
    versions: bool,
    /// The role may read the version column of `schema_version`: the script
    /// of this layout grants it, the one of the journal does not.
    versions_readable: bool,
    /// What `problems_sql` finds.
    problems: Vec<String>,
    /// The names of the statistics tables that are not theirs hold
    /// (`foreign_sql`).
    foreign: Vec<String>,
}

/// One connection to the shared history.
pub struct PgHistory {
    target: Arc<PgTarget>,
    conn: PgConnection,
    /// The days that are known to have a partition, per table.
    known: Mutex<BTreeMap<&'static str, BTreeSet<i64>>>,
}

impl PgHistory {
    /// Connects and makes sure the schema is there (`managed`) or checks it
    /// (`external`: a missing table is a configuration error, a missing partition
    /// of tomorrow is not, the maintenance reports it).
    pub async fn open(target: Arc<PgTarget>) -> Result<Self, DriverError> {
        let conn = connect(&target.options(APPLICATION_NAME)).await?;
        let version: String = conn
            .timed(conn.client().query_one("SHOW server_version_num", &[]))
            .await?
            .get(0);
        if version.parse::<i32>().unwrap_or(0) < MIN_SERVER_VERSION_NUM {
            return Err(DriverError::config(
                "pg_version_unsupported",
                "the statistics need PostgreSQL 13 or newer",
            ));
        }
        let history = Self {
            target,
            conn,
            known: Mutex::new(BTreeMap::new()),
        };
        if history.target.managed {
            history.ensure_schema().await?;
        } else {
            history.check_tables().await?;
        }
        Ok(history)
    }

    pub fn is_closed(&self) -> bool {
        self.conn.is_closed()
    }

    pub fn target(&self) -> &PgTarget {
        &self.target
    }

    /// `managed`: nothing is done when the schema is of this layout and as it
    /// has it; otherwise the migration runs (`migration`), which takes the
    /// advisory lock and reads the layout again first.
    async fn ensure_schema(&self) -> Result<(), DriverError> {
        let shape = self.shape().await?;
        // The version first, whatever tables there are: a newer layout may
        // keep its rows under other names.
        let layout = if shape.versions {
            self.layout().await?
        } else {
            None
        };
        refuse_foreign(&shape.foreign)?;
        if shape.problems.is_empty() && layout == Some(STATS_SCHEMA_VERSION) {
            return Ok(());
        }
        let sql = migration(&self.target.schema, !shape.schema, None);
        let client = self.conn.client();
        // One batch is one transaction: a refusal or a failure changes nothing.
        self.conn
            .timed(async { Ok::<_, tokio_postgres::Error>(client.batch_execute(&sql).await) })
            .await?
            .map_err(|error| migration_error(&error))
    }

    /// What the tables of the schema are, for this layout.
    async fn shape(&self) -> Result<Shape, DriverError> {
        let row = self
            .conn
            .timed(self.conn.client().query_one(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1::text), \
                     to_regclass($2::text) IS NOT NULL AND to_regclass($3::text) IS NOT NULL, \
                     to_regclass($4::text) IS NOT NULL, {}, \
                     CASE WHEN to_regclass($4::text) IS NOT NULL \
                     THEN has_column_privilege($4::text, 'version', 'SELECT') ELSE false END, {}",
                    problems_sql(&self.target.schema),
                    foreign_sql(&self.target.schema)
                ),
                &[
                    &self.target.schema,
                    &self.target.table(MINUTE_TABLE),
                    &self.target.table(HOUR_TABLE),
                    &self.target.table("schema_version"),
                ],
            ))
            .await?;
        Ok(Shape {
            schema: row.get(0),
            tables: row.get(1),
            versions: row.get(2),
            problems: row.get(3),
            versions_readable: row.get(4),
            foreign: row.get(5),
        })
    }

    /// The layout `schema_version` records (kept as a negative number, see
    /// the head of the file); `None` when it records none. A newer layout than
    /// this build writes is refused. Needs `SELECT` of the version column only,
    /// which the script grants the role of the bridge.
    async fn layout(&self) -> Result<Option<i32>, DriverError> {
        let oldest: Option<i32> = self
            .conn
            .timed(self.conn.client().query_one(
                &format!(
                    "SELECT min(version) FROM {} WHERE version < 0",
                    self.target.table("schema_version")
                ),
                &[],
            ))
            .await?
            .get(0);
        let layout = oldest.map(|v| -v);
        if layout.is_some_and(|v| v > STATS_SCHEMA_VERSION) {
            return Err(newer_layout());
        }
        Ok(layout)
    }

    /// `external`: the schema is one the script of this layout made, as it
    /// made it. A newer layout is refused; a history a run that stopped
    /// halfway left under both names is a conflict, not a schema to write to.
    /// A name of the statistics a table that is not theirs holds is refused
    /// whatever the role may read: running the script would not help. A
    /// `schema_version` the role may not read (the journal made it, the
    /// script of this layout grants the read) is a script that has not run
    /// while the tables are missing, and a right missing when they are there.
    async fn check_tables(&self) -> Result<(), DriverError> {
        let shape = self.shape().await?;
        let readable = shape.versions && shape.versions_readable;
        let layout = if readable { self.layout().await? } else { None };
        refuse_foreign(&shape.foreign)?;
        if shape.versions && !readable {
            return Err(if shape.tables {
                DriverError::config(
                    "permission_denied",
                    "the role may not read the layout (SELECT (version) on schema_version): run the script of the schema of this version",
                )
            } else {
                DriverError::config(
                    "table_missing",
                    "the tables of the statistics do not exist: run the script of the schema",
                )
            });
        }
        if !shape.tables {
            return Err(DriverError::config(
                "table_missing",
                "the tables of the statistics do not exist: run the script of the schema",
            ));
        }
        if !shape.problems.is_empty() {
            tracing::warn!(problems = ?shape.problems, "traffic statistics: the schema is not as this layout has it");
            return Err(schema_conflict());
        }
        if layout != Some(STATS_SCHEMA_VERSION) {
            return Err(DriverError::config(
                "table_missing",
                "the script of this layout has not run: run the script of the schema",
            ));
        }
        Ok(())
    }

    // -- partitions ---------------------------------------------------------

    /// The partitions of `table`, each taken by its schema, its name and its
    /// range (`partition_of`).
    async fn partitions(&self, table: &str) -> Result<Partitions, DriverError> {
        let rows = self
            .conn
            .timed(self.conn.client().query(
                "SELECT c.relname::text, cn.nspname::text, c.relnamespace = p.relnamespace, \
                 pg_get_expr(c.relpartbound, c.oid) FROM pg_inherits i \
                 JOIN pg_class c ON c.oid = i.inhrelid \
                 JOIN pg_namespace cn ON cn.oid = c.relnamespace \
                 JOIN pg_class p ON p.oid = i.inhparent \
                 JOIN pg_namespace n ON n.oid = p.relnamespace \
                 WHERE n.nspname = $1 AND p.relname = $2",
                &[&self.target.schema, &table],
            ))
            .await?;
        let mut partitions = Partitions::default();
        for row in rows {
            let name: String = row.get(0);
            let bound: Option<String> = row.get(3);
            match partition_of(table, &name, row.get(2), bound.as_deref().unwrap_or("")) {
                PartitionOf::Day(day) => partitions.days.push((name, day)),
                PartitionOf::Default => {}
                PartitionOf::Mismatch => partitions
                    .mismatched
                    .push(format!("{}.{name}", row.get::<_, String>(1))),
            }
        }
        Ok(partitions)
    }

    /// Says the partitions of `table` that are not what their names say: the
    /// administrator renames, moves or drops them, nothing here does.
    fn report_mismatched(table: &str, partitions: &Partitions, report: &mut MaintenanceReport) {
        if partitions.mismatched.is_empty() {
            return;
        }
        tracing::warn!(
            table,
            partitions = ?partitions.mismatched,
            "traffic statistics: partitions that are not the UTC day their names say are kept and not counted"
        );
        report.failed.push(FailedStep {
            step: "partition",
            code: "partition_mismatch".to_string(),
            class: "config",
        });
    }

    /// Makes the partitions of `days` that are missing (`managed` only): the
    /// batch that follows then never lands in the DEFAULT partition, which could
    /// not be partitioned later without moving its rows.
    async fn ensure_partitions(
        &self,
        table: &'static str,
        days: &BTreeSet<i64>,
    ) -> Result<Vec<String>, DriverError> {
        let missing = |known: &BTreeSet<i64>| -> Vec<i64> {
            days.iter()
                .copied()
                .filter(|d| !known.contains(d))
                .collect()
        };
        let mut need = missing(self.known.lock().entry(table).or_default());
        if need.is_empty() {
            return Ok(Vec::new());
        }
        // Another node may have made them, or the cache is cold: look.
        let have: BTreeSet<i64> = self
            .partitions(table)
            .await?
            .days
            .into_iter()
            .map(|(_, day)| day)
            .collect();
        self.known.lock().insert(table, have.clone());
        need = missing(&have);
        let mut created = Vec::new();
        for day in need {
            if self.create_partition(table, day).await? {
                created.push(partition_name(table, day));
            }
            self.known.lock().entry(table).or_default().insert(day);
        }
        Ok(created)
    }

    /// Makes the partition of `day`, under the advisory lock of the statistics
    /// (two nodes making the same partition is a race that ends in an error), and
    /// moves into it the rows of that day the DEFAULT partition holds (PostgreSQL
    /// refuses a partition whose range the DEFAULT one has rows in). `false`:
    /// somebody made it first.
    async fn create_partition(&self, table: &str, day: i64) -> Result<bool, DriverError> {
        let name = partition_name(table, day);
        let part = quoted(&self.target.schema, &name);
        let parent = self.target.table(table);
        let default = self.target.table(&format!("{table}_default"));
        let (from, to) = bounds(day);
        let client = self.conn.client();
        let run = async {
            self.conn.timed(client.batch_execute("BEGIN")).await?;
            self.conn
                .timed(client.query_one(
                    "SELECT pg_advisory_xact_lock(hashtext($1))",
                    &[&self.target.lock_name()],
                ))
                .await?;
            let exists: bool = self
                .conn
                .timed(client.query_one("SELECT to_regclass($1::text) IS NOT NULL", &[&part]))
                .await?
                .get(0);
            if exists {
                self.conn.timed(client.batch_execute("COMMIT")).await?;
                return Ok(false);
            }
            self.conn
                .timed(client.batch_execute(&format!(
                    "CREATE TABLE {part} (LIKE {parent} INCLUDING DEFAULTS)"
                )))
                .await?;
            self.conn
                .timed(client.query_one(
                    &format!(
                        "WITH moved AS (DELETE FROM {default} WHERE bucket_ms >= {from} \
                         AND bucket_ms < {to} RETURNING *), \
                         inserted AS (INSERT INTO {part} SELECT * FROM moved RETURNING 1) \
                         SELECT count(*) FROM inserted"
                    ),
                    &[],
                ))
                .await?;
            self.conn
                .timed(client.batch_execute(&format!(
                    "ALTER TABLE {parent} ATTACH PARTITION {part} FOR VALUES FROM ({from}) TO ({to})"
                )))
                .await?;
            self.conn.timed(client.batch_execute("COMMIT")).await?;
            Ok(true)
        };
        let result: Result<bool, DriverError> = run.await;
        if result.is_err() {
            let _ = client.batch_execute("ROLLBACK").await;
        }
        result
    }

    // -- writing ------------------------------------------------------------

    /// Writes a batch. Rows that are already there are left as they are, so a
    /// batch can be sent again (after an answer that was lost, by another run of
    /// the shipper, after a restart) and the database holds each row once.
    pub async fn ship(&self, batch: &ShipBatch) -> Result<ShipResult, DriverError> {
        let table = table_name(batch.table);
        if self.target.managed {
            let days: BTreeSet<i64> = batch
                .rows
                .iter()
                .map(|row| day_of_ms(row.bucket_ms))
                .collect();
            self.ensure_partitions(table, &days).await?;
        }
        let sql = insert_sql(&self.target.schema, table);
        let statement = self.conn.timed(self.conn.client().prepare(&sql)).await?;
        let mut result = ShipResult::default();
        for chunk in batch.rows.chunks(MAX_ROWS_PER_STATEMENT) {
            let org: Vec<String> = chunk.iter().map(|r| clean(&r.org_id)).collect();
            let instance: Vec<String> = chunk.iter().map(|r| clean(&r.instance_id)).collect();
            let kind: Vec<&str> = chunk.iter().map(|r| r.kind.as_str()).collect();
            let subject: Vec<String> = chunk.iter().map(|r| clean(&r.subject)).collect();
            let node: Vec<String> = chunk.iter().map(|r| clean(&r.node_id)).collect();
            let col = |f: fn(&super::store::ShipRow) -> i64| -> Vec<i64> {
                chunk.iter().map(f).collect()
            };
            let bucket = col(|r| r.bucket_ms);
            let calls = col(|r| r.calls);
            let records = col(|r| r.records);
            let errors = col(|r| r.errors);
            let bytes = col(|r| r.bytes);
            let size_max = col(|r| r.size_max);
            let dur_sum = col(|r| r.dur_sum_us);
            let dur_max = col(|r| r.dur_max_us);
            let size_hist: Vec<&[u8]> = chunk.iter().map(|r| r.size_hist.as_slice()).collect();
            let dur_hist: Vec<&[u8]> = chunk.iter().map(|r| r.dur_hist.as_slice()).collect();
            let hist_version: Vec<i16> = chunk
                .iter()
                .map(|r| i16::try_from(r.hist_version).unwrap_or(0))
                .collect();
            let params: [&(dyn ToSql + Sync); 16] = [
                &org,
                &instance,
                &kind,
                &subject,
                &node,
                &bucket,
                &calls,
                &records,
                &errors,
                &bytes,
                &size_max,
                &dur_sum,
                &dur_max,
                &size_hist,
                &dur_hist,
                &hist_version,
            ];
            let written = self
                .conn
                .timed(self.conn.client().execute(&statement, &params))
                .await?;
            result.sent += chunk.len() as u64;
            result.inserted += written;
        }
        Ok(result)
    }

    // -- reading ------------------------------------------------------------

    /// The history of the whole cluster for `query`, as the nodes would answer it
    /// together, without what the nodes named in `bounds` add from their own
    /// files (`StatsStore::query_unshipped`): their rows are read up to their
    /// bound only. `retention` is the setting of the fleet: it decides how much
    /// of the range is still kept and, unless the query carries the cut of its
    /// console (`TrafficQuery::cut`), as on a node, whether a range is
    /// answered from minute or hour rows.
    ///
    /// The database adds the rows up per key, node and chart bucket (one bucket
    /// for the whole range when no series is asked for), so a long range does
    /// not bring every stored row over the wire.
    pub async fn query(
        &self,
        query: &TrafficQuery,
        retention: Retention,
        now_ms: i64,
        bounds: &BTreeMap<String, HistoryBounds>,
    ) -> Result<TrafficResult, DriverError> {
        if query.to_ms <= query.from_ms {
            return Err(DriverError::config(
                "query_invalid",
                "`to` must be after `from`",
            ));
        }
        let plan = plan(query, retention, now_ms);
        let table = match plan.source {
            TrafficSource::Minutes => ShipTable::Minute,
            TrafficSource::Hours => ShipTable::Hour,
        };
        let (bound_nodes, bound_marks): (Vec<String>, Vec<i64>) = bounds
            .iter()
            .filter_map(|(node, bound)| {
                let mark = match table {
                    ShipTable::Minute => bound.minute_ms,
                    ShipTable::Hour => bound.hour_ms,
                };
                mark.map(|mark| (clean(node), mark))
            })
            .unzip();
        // Without a series every row of a key falls into one bucket.
        let width = if query.series_keys.is_empty() {
            i64::MAX / 2
        } else {
            plan.width
        };
        let mut conditions = format!(
            "org_id = $1 AND bucket_ms >= $2 AND bucket_ms < $3 AND NOT EXISTS \
             (SELECT 1 FROM unnest($4::text[], $5::bigint[]) AS mk(node, mark) \
             WHERE mk.node = t.node_id AND t.bucket_ms > mk.mark)"
        );
        let kinds: Vec<String> = query
            .filter
            .kinds
            .iter()
            .map(|k| k.as_str().to_string())
            .collect();
        let subject = query
            .filter
            .subject
            .as_ref()
            .filter(|parts| !parts.is_empty())
            .map(|parts| join_subject(parts));
        let subject_prefix = subject.as_ref().map(|s| format!("{s}{SUBJECT_SEP}"));
        let mut params: Vec<&(dyn ToSql + Sync)> = vec![
            &query.org_id,
            &plan.from,
            &plan.to,
            &bound_nodes,
            &bound_marks,
            &width,
        ];
        if !kinds.is_empty() {
            params.push(&kinds);
            conditions.push_str(&format!(" AND kind = ANY(${})", params.len()));
        }
        if let Some(instance) = &query.filter.instance_id {
            params.push(instance);
            conditions.push_str(&format!(
                " AND (instance_id = ${} OR instance_id = '')",
                params.len()
            ));
        }
        if !query.filter.nodes.is_empty() {
            params.push(&query.filter.nodes);
            conditions.push_str(&format!(" AND node_id = ANY(${})", params.len()));
        }
        if let (Some(whole), Some(prefix)) = (&subject, &subject_prefix) {
            params.push(whole);
            let whole_at = params.len();
            params.push(prefix);
            conditions.push_str(&format!(
                " AND (subject = ${whole_at} OR starts_with(subject, ${}))",
                params.len()
            ));
        }
        let sql = format!(
            "SELECT instance_id, kind, subject, node_id, (bucket_ms / $6::bigint) * $6::bigint AS at, \
             sum(calls)::bigint, sum(records)::bigint, sum(errors)::bigint, sum(bytes)::bigint, \
             max(size_max), sum(dur_sum_us)::bigint, max(dur_max_us), \
             array_agg(size_hist) FILTER (WHERE hist_version = {HIST_VERSION}), \
             array_agg(dur_hist) FILTER (WHERE hist_version = {HIST_VERSION}) \
             FROM {} AS t WHERE {conditions} GROUP BY 1, 2, 3, 4, 5",
            self.target.table(table_name(table))
        );
        let rows = self
            .conn
            .timed(self.conn.client().query(&sql, &params))
            .await?;
        let mut collector = Collector::new(query, plan.width);
        let mut nodes: BTreeSet<String> = BTreeSet::new();
        for row in rows {
            let instance_id: String = row.get(0);
            let kind: String = row.get(1);
            let subject: String = row.get(2);
            let node_id: String = row.get(3);
            // A bucket of the whole range starts at 0, which no series asks for.
            let at: i64 = row.get(4);
            let Some(kind) = TrafficKind::parse(&kind) else {
                continue;
            };
            if !query.filter.matches(kind, &instance_id, &subject, &node_id) {
                continue;
            }
            let count = |i: usize| u64::try_from(row.get::<_, i64>(i)).unwrap_or(0);
            let mut totals = Totals {
                calls: count(5),
                records: count(6),
                errors: count(7),
                bytes: count(8),
                size_max: count(9),
                dur_sum_us: count(10),
                dur_max_us: count(11),
                ..Totals::default()
            };
            let (mut sizes, mut durations) = (SizeHist::new(), DurHist::new());
            // A damaged blob adds nothing; the counters still count.
            for blob in row.get::<_, Option<Vec<Vec<u8>>>>(12).unwrap_or_default() {
                let _ = sizes.merge_blob(&blob);
            }
            for blob in row.get::<_, Option<Vec<Vec<u8>>>>(13).unwrap_or_default() {
                let _ = durations.merge_blob(&blob);
            }
            totals.size_hist = ByteBuf::from(sizes.encode());
            totals.dur_hist = ByteBuf::from(durations.encode());
            let (acc_row, acc_point) = collector.slots(kind, &subject, &node_id, at);
            acc_row.add_totals(&totals);
            if let Some(acc_point) = acc_point {
                acc_point.add_totals(&totals);
            }
            nodes.insert(node_id);
        }
        let mut result = collector.finish(query.from_ms, query.to_ms, plan.source, "");
        result.nodes = nodes.into_iter().collect();
        result.covered_from_ms = plan.covered_from;
        Ok(result)
    }

    // -- maintenance --------------------------------------------------------

    /// One run of the maintenance. `managed`: partitions for today and the days
    /// ahead, the partitions past the retention dropped, under the advisory lock
    /// (`skipped` when another node holds it). `external`: only looks, and says
    /// what is missing in `failed` (`table_missing`, `partition_missing`). In
    /// both, a partition that is not the day its name says is kept and said
    /// (`partition_mismatch`).
    pub async fn maintain(
        &self,
        now_ms: i64,
        minute_retention_hours: u32,
        hour_retention_days: u32,
    ) -> MaintenanceReport {
        let mut report = MaintenanceReport::default();
        if !self.target.managed {
            if let Err(e) = self.check_tables().await {
                report.fail("tables", &e);
                return report;
            }
            let tomorrow = day_of_ms(now_ms) + 1;
            for table in [MINUTE_TABLE, HOUR_TABLE] {
                match self.partitions(table).await {
                    Ok(partitions) => {
                        Self::report_mismatched(table, &partitions, &mut report);
                        if !partitions.days.iter().any(|(_, day)| *day == tomorrow) {
                            report.failed.push(FailedStep {
                                step: "partition",
                                code: "partition_missing".to_string(),
                                class: "config",
                            });
                        }
                    }
                    Err(e) => report.fail("list_partitions", &e),
                }
            }
            return report;
        }
        let lock_name = self.target.lock_name();
        let locked = self
            .conn
            .timed(
                self.conn
                    .client()
                    .query_one("SELECT pg_try_advisory_lock(hashtext($1))", &[&lock_name]),
            )
            .await;
        match locked {
            Ok(row) if row.get::<_, bool>(0) => {}
            Ok(_) => {
                report.skipped = true;
                return report;
            }
            Err(e) => {
                report.fail("lock", &e);
                return report;
            }
        }
        self.maintain_locked(
            now_ms,
            minute_retention_hours,
            hour_retention_days,
            &mut report,
        )
        .await;
        let _ = self
            .conn
            .timed(
                self.conn
                    .client()
                    .query_one("SELECT pg_advisory_unlock(hashtext($1))", &[&lock_name]),
            )
            .await;
        report
    }

    async fn maintain_locked(
        &self,
        now_ms: i64,
        minute_retention_hours: u32,
        hour_retention_days: u32,
        report: &mut MaintenanceReport,
    ) {
        if let Err(e) = self.ensure_schema().await {
            report.fail("schema", &e);
            return;
        }
        let today = day_of_ms(now_ms);
        for (table, cutoff_ms) in [
            (
                MINUTE_TABLE,
                now_ms - i64::from(minute_retention_hours) * 3_600_000,
            ),
            (HOUR_TABLE, now_ms - i64::from(hour_retention_days) * DAY_MS),
        ] {
            let existing = match self.partitions(table).await {
                Ok(partitions) => {
                    Self::report_mismatched(table, &partitions, report);
                    partitions.days
                }
                Err(e) => {
                    report.fail("list_partitions", &e);
                    continue;
                }
            };
            self.known
                .lock()
                .insert(table, existing.iter().map(|(_, day)| *day).collect());
            let have: BTreeSet<i64> = existing.iter().map(|(_, day)| *day).collect();
            for day in today..=today + DAYS_AHEAD {
                if have.contains(&day) {
                    continue;
                }
                match self.create_partition(table, day).await {
                    Ok(_) => {
                        self.known.lock().entry(table).or_default().insert(day);
                        report.created.push(partition_name(table, day));
                    }
                    Err(e) => report.fail("create_partition", &e),
                }
            }
            // Whole days only: a partition goes when its last millisecond is
            // past the cutoff. Only one that is the day its name says.
            for (name, day) in &existing {
                if bounds(*day).1 <= cutoff_ms {
                    let dropped = self
                        .conn
                        .timed(self.conn.client().batch_execute(&format!(
                            "DROP TABLE IF EXISTS {}",
                            quoted(&self.target.schema, name)
                        )))
                        .await;
                    match dropped {
                        Ok(()) => {
                            self.known.lock().entry(table).or_default().remove(day);
                            report.dropped.push(name.clone());
                        }
                        Err(e) => report.fail("drop_partition", &e),
                    }
                }
            }
            let cleaned = self
                .conn
                .timed(self.conn.client().execute(
                    &format!(
                        "DELETE FROM {} WHERE bucket_ms < {cutoff_ms}",
                        self.target.table(&format!("{table}_default"))
                    ),
                    &[],
                ))
                .await;
            if let Err(e) = cleaned {
                report.fail("clean_default", &e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The schema and the role end up in statements the administrator runs
    /// with higher rights: one with a quote, or not a plain name, gets no
    /// script.
    #[test]
    fn the_script_refuses_a_schema_or_a_role_that_is_not_a_plain_name() {
        assert!(external_script("tentabus", "stats_writer", 0).is_ok());
        for (schema, role) in [
            ("tenta\"bus", "stats_writer"),
            ("tentabus", "stats\"writer"),
            ("tentabus", "stats; DROP ROLE x"),
        ] {
            assert!(
                external_script(schema, role, 0).is_err(),
                "{schema} / {role}"
            );
        }
    }
}
