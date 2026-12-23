// =============================================================================
// File: s3/index/pg.rs - the index of files in a PostgreSQL database.
//
//       The nodes that chose the same database share its tables; each writes
//       and finds the files of its own buckets, whose ids are never the same.
//       The connection is the one of a message journal bridge, as for the
//       statistics (`metrics::traffic::ship::BridgeSource`), so there is no
//       second place to keep a password.
//
//       In a schema the bridge manages the tables are made here. Otherwise
//       the administrator runs `script`, and nothing is changed here. Tables
//       of another layout are dropped and made anew: the index fills itself.
// =============================================================================

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use tentaflow_protocol::s3::S3IndexDb;
use tentaflow_s3::search::{bucket_number, Place};
use tokio::sync::{Mutex, MutexGuard};
use tokio_postgres::types::ToSql;

use super::plan::{Arg, Dialect, Sql};
use super::{Batch, State, Step};
use crate::metrics::traffic::ship::TargetSource;
use crate::metrics::traffic::{PgBridgeRef, StatsStorage, TrafficSettings};
use crate::pg::{connect, PgConnection};

/// Raised with every change of [`script`].
const LAYOUT: i64 = 1;
const APPLICATION_NAME: &str = "tentaflow-s3-index";
/// A connection is made anew after this long, so a change of the bridge
/// (its address, its password) reaches the index.
const LIVES: Duration = Duration::from_secs(300);
/// How long a database that did not answer is left alone.
const RETRY: Duration = Duration::from_secs(10);
/// How long somebody who searches waits for one answer of the database.
const ANSWERS: Duration = Duration::from_secs(10);

/// The tables, for the schema the session is in.
const TABLES: &str = r#"
CREATE TABLE s3_file_layout (version bigint NOT NULL);
CREATE TABLE s3_file_buckets (
  bucket_id text PRIMARY KEY,
  node_id   text   NOT NULL,
  token     text   NOT NULL,
  was       text,
  mark      bigint NOT NULL,
  step      bigint NOT NULL,
  at_key    text,
  at_seq    bigint
);
CREATE TABLE s3_files (
  id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  bucket      bigint NOT NULL,
  seq         bigint NOT NULL,
  key         text   NOT NULL,
  name        text   COLLATE "C" NOT NULL,
  latest      bigint NOT NULL,
  size        bigint NOT NULL,
  modified_ms bigint NOT NULL,
  kind        text   COLLATE "C",
  sha256      text   COLLATE "C",
  UNIQUE (bucket, seq)
);
CREATE INDEX s3_files_modified ON s3_files (modified_ms, bucket, seq);
CREATE INDEX s3_files_kind ON s3_files (kind, modified_ms, bucket, seq);
CREATE INDEX s3_files_size ON s3_files (size);
CREATE INDEX s3_files_sha256 ON s3_files (sha256) WHERE sha256 IS NOT NULL;
CREATE TABLE s3_file_said (
  name        text   COLLATE "C" NOT NULL,
  value       text   COLLATE "C" NOT NULL,
  modified_ms bigint NOT NULL,
  bucket      bigint NOT NULL,
  seq         bigint NOT NULL,
  PRIMARY KEY (name, value, modified_ms, bucket, seq)
);
CREATE INDEX s3_file_said_file ON s3_file_said (bucket, seq, name);
"#;

/// The index of names. A server without `pg_trgm`, or a role that may not add
/// it, does without: a search by a rare name then takes longer. The extension
/// is there once for the whole database, in the schema it was first added to.
const TRIGRAMS: &str = "CREATE EXTENSION IF NOT EXISTS pg_trgm;
DO $$ BEGIN
  EXECUTE format('CREATE INDEX IF NOT EXISTS s3_files_name ON s3_files USING gin (name %I.gin_trgm_ops)',
    (SELECT n.nspname FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace
     WHERE e.extname = 'pg_trgm'));
END $$;";

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What the administrator runs in a schema the bridge does not manage, so
/// that `role`, the one the bridge connects as, can use the tables.
pub fn script(schema: &str, role: &str) -> String {
    let (schema, role) = (quoted(schema), quoted(role));
    format!(
        "BEGIN;\nCREATE SCHEMA IF NOT EXISTS {schema};\nSET LOCAL search_path TO {schema}, public;\n\
         {TABLES}INSERT INTO s3_file_layout VALUES ({LAYOUT});\n\
         GRANT USAGE ON SCHEMA {schema} TO {role};\n\
         GRANT SELECT ON s3_file_layout TO {role};\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON s3_file_buckets, s3_files, s3_file_said TO {role};\n\
         COMMIT;\n\
         -- Names are found faster with this; it may fail without harm.\n\
         SET search_path TO {schema}, public;\n{TRIGRAMS}\n",
    )
}

struct Open {
    conn: PgConnection,
    dialect: Dialect,
    since: Instant,
}

pub struct SharedStore {
    source: Arc<dyn TargetSource>,
    chosen: TrafficSettings,
    node_id: String,
    /// Writing and searching have a connection each: a long search keeps no
    /// change waiting.
    writes: Mutex<Option<Open>>,
    reads: Mutex<Option<Open>>,
    refused: parking_lot::Mutex<Option<(Instant, String)>>,
}

type Params<'a> = [&'a (dyn ToSql + Sync)];

impl Open {
    async fn execute(&self, sql: &str, params: &Params<'_>) -> Result<u64> {
        Ok(self
            .conn
            .timed(self.conn.client().execute(sql, params))
            .await?)
    }

    async fn query(&self, sql: &str, params: &Params<'_>) -> Result<Vec<tokio_postgres::Row>> {
        Ok(self
            .conn
            .timed(self.conn.client().query(sql, params))
            .await?)
    }

    async fn batch(&self, sql: &str) -> Result<()> {
        Ok(self
            .conn
            .timed(self.conn.client().batch_execute(sql))
            .await?)
    }

    async fn ask(&self, sql: &Sql) -> Result<Vec<tokio_postgres::Row>> {
        let params: Vec<&(dyn ToSql + Sync)> = sql
            .args
            .iter()
            .map(|a| match a {
                Arg::Int(n) => n as &(dyn ToSql + Sync),
                Arg::Text(t) => t as &(dyn ToSql + Sync),
            })
            .collect();
        self.query(&sql.text, &params).await
    }

    /// The layout of the tables; `None` = there are none.
    async fn layout(&self) -> Result<Option<i64>> {
        let there = "SELECT to_regclass('s3_file_layout') IS NOT NULL";
        if !self.query(there, &[]).await?[0].get::<_, bool>(0) {
            return Ok(None);
        }
        let rows = self
            .query("SELECT max(version) FROM s3_file_layout", &[])
            .await?;
        Ok(rows[0].get(0))
    }

    /// Makes sure the tables are there and of this layout.
    async fn prepare(&mut self, schema: &str, managed: bool) -> Result<()> {
        let schema = quoted(schema);
        if managed {
            // `CREATE SCHEMA IF NOT EXISTS` wants the right to create one also
            // when it is there.
            let there = "SELECT to_regnamespace($1) IS NOT NULL";
            if !self.query(there, &[&schema]).await?[0].get::<_, bool>(0) {
                self.batch(&format!("CREATE SCHEMA IF NOT EXISTS {schema}"))
                    .await?;
            }
        }
        self.batch(&format!("SET search_path TO {schema}, public"))
            .await?;
        match self.layout().await? {
            Some(LAYOUT) => {}
            Some(n) if n > LAYOUT => {
                bail!("the tables of the index were made by a newer version of TentaFlow")
            }
            _ if !managed => bail!(
                "the tables of the index are missing: the administrator of the database runs \
                 the script from the settings of the node"
            ),
            _ => self.make().await?,
        }
        let named = "SELECT to_regclass('s3_files_name') IS NOT NULL";
        let trigrams = self.query(named, &[]).await?[0].get(0);
        self.dialect = Dialect::Postgres { trigrams };
        Ok(())
    }

    /// Makes the tables, once also when several nodes come at the same time.
    async fn make(&self) -> Result<()> {
        self.batch("BEGIN").await?;
        self.batch("SELECT pg_advisory_xact_lock(hashtextextended('tentaflow s3 index', 0))")
            .await?;
        if self.layout().await? != Some(LAYOUT) {
            self.batch(
                "DROP TABLE IF EXISTS s3_file_layout, s3_file_buckets, s3_files, s3_file_said",
            )
            .await?;
            self.batch(TABLES).await?;
            self.execute("INSERT INTO s3_file_layout VALUES ($1)", &[&LAYOUT])
                .await?;
        }
        self.batch("COMMIT").await?;
        if let Err(e) = self.batch(TRIGRAMS).await {
            tracing::warn!("s3 index: names are searched without an index of their own: {e:#}");
        }
        Ok(())
    }
}

impl SharedStore {
    pub fn new(source: Arc<dyn TargetSource>, chosen: S3IndexDb, node_id: String) -> Self {
        Self {
            source,
            chosen: TrafficSettings {
                storage: StatsStorage::Postgres,
                pg_bridge: Some(PgBridgeRef {
                    instance_id: chosen.instance_id,
                    org_id: chosen.org_id,
                    bridge_id: chosen.bridge_id,
                }),
                ..Default::default()
            },
            node_id,
            writes: Mutex::new(None),
            reads: Mutex::new(None),
            refused: parking_lot::Mutex::new(None),
        }
    }

    async fn connect(&self) -> Result<Open> {
        let target = self.source.resolve(&self.chosen).await?;
        let conn = connect(&target.options(APPLICATION_NAME)).await?;
        let mut open = Open {
            conn,
            dialect: Dialect::Postgres { trigrams: false },
            since: Instant::now(),
        };
        open.prepare(&target.schema, target.managed).await?;
        Ok(open)
    }

    /// The connection of a slot, made when there is none that works.
    async fn open<'a>(
        &self,
        slot: &'a Mutex<Option<Open>>,
    ) -> Result<MutexGuard<'a, Option<Open>>> {
        let mut held = slot.lock().await;
        let works = held
            .as_ref()
            .is_some_and(|o| !o.conn.is_closed() && o.since.elapsed() < LIVES);
        if works {
            return Ok(held);
        }
        held.take();
        if let Some((at, why)) = self.refused.lock().as_ref() {
            if at.elapsed() < RETRY {
                bail!("{why}");
            }
        }
        match self.connect().await {
            Ok(open) => {
                self.refused.lock().take();
                *held = Some(open);
                Ok(held)
            }
            Err(e) => {
                let why = format!("the database of the index: {e:#}");
                *self.refused.lock() = Some((Instant::now(), why.clone()));
                Err(anyhow!(why))
            }
        }
    }

    pub async fn dialect(&self) -> Result<Dialect> {
        let held = self.open(&self.reads).await?;
        Ok(held.as_ref().expect("opened above").dialect)
    }

    async fn asked(&self, sql: &Sql) -> Result<Vec<tokio_postgres::Row>> {
        let mut held = self.open(&self.reads).await?;
        let open = held.as_ref().expect("opened above");
        let rows = tokio::time::timeout(ANSWERS, open.ask(sql))
            .await
            .unwrap_or_else(|_| Err(anyhow!("the database of the index did not answer in time")));
        // What a failed statement left the session in is not known.
        if rows.is_err() {
            held.take();
        }
        rows
    }

    pub async fn count(&self, sql: &Sql) -> Result<i64> {
        let rows = self.asked(sql).await?;
        Ok(rows.first().context("a count without a row")?.get(0))
    }

    pub async fn places(&self, sql: &Sql) -> Result<Vec<(Place, Option<String>)>> {
        let rows = self.asked(sql).await?;
        Ok(rows
            .iter()
            .map(|r| {
                let place = Place {
                    modified_ms: r.get(0),
                    bucket: r.get(1),
                    seq: r.get(2),
                };
                (place, r.get(3))
            })
            .collect())
    }

    pub async fn states(&self) -> Result<HashMap<String, State>> {
        let mut held = self.open(&self.writes).await?;
        let open = held.as_ref().expect("opened above");
        let rows = open
            .query(
                "SELECT bucket_id, token, was, mark, step, at_key, at_seq \
                 FROM s3_file_buckets WHERE node_id = $1",
                &[&self.node_id],
            )
            .await;
        if rows.is_err() {
            held.take();
        }
        Ok(rows?
            .iter()
            .map(|r| {
                let state = State {
                    token: r.get(1),
                    was: r.get(2),
                    mark: r.get(3),
                    step: Step::of(r.get(4), r.get(5), r.get(6)),
                };
                (r.get(0), state)
            })
            .collect())
    }

    pub async fn write(&self, batch: Batch<'_>) -> Result<()> {
        let mut held = self.open(&self.writes).await?;
        let done = self
            .write_on(held.as_ref().expect("opened above"), batch)
            .await;
        if done.is_err() {
            held.take();
        }
        done
    }

    async fn write_on(&self, open: &Open, batch: Batch<'_>) -> Result<()> {
        let bucket = bucket_number(batch.bucket_id);
        // PostgreSQL keeps no NUL in a text: a file whose name has one is not
        // found by a search, and keeps no other one from being found.
        let (rows, unfit): (Vec<_>, Vec<_>) =
            batch.rows.into_iter().partition(|r| !r.key.contains('\0'));
        let gone: Vec<i64> = batch
            .gone
            .into_iter()
            .chain(unfit.iter().map(|r| r.seq))
            .collect();
        open.batch("BEGIN").await?;
        if !gone.is_empty() {
            for table in ["s3_files", "s3_file_said"] {
                let sql = format!("DELETE FROM {table} WHERE bucket = $1 AND seq = ANY($2)");
                open.execute(&sql, &[&bucket, &gone]).await?;
            }
        }
        if !rows.is_empty() {
            let seqs: Vec<i64> = rows.iter().map(|r| r.seq).collect();
            let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
            let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            let latest: Vec<i64> = rows.iter().map(|r| r.latest as i64).collect();
            let sizes: Vec<i64> = rows.iter().map(|r| r.size).collect();
            let times: Vec<i64> = rows.iter().map(|r| r.modified_ms).collect();
            let kinds: Vec<Option<&str>> = rows.iter().map(|r| r.kind).collect();
            let sums: Vec<Option<&str>> = rows.iter().map(|r| r.sha256.as_deref()).collect();
            open.execute(
                "INSERT INTO s3_files \
                 (bucket, seq, key, name, latest, size, modified_ms, kind, sha256) \
                 SELECT $1, r.* FROM unnest($2::bigint[], $3::text[], $4::text[], $5::bigint[], \
                 $6::bigint[], $7::bigint[], $8::text[], $9::text[]) r \
                 ON CONFLICT (bucket, seq) DO UPDATE SET latest = excluded.latest, \
                 size = excluded.size, kind = excluded.kind, sha256 = excluded.sha256",
                &[
                    &bucket, &seqs, &keys, &names, &latest, &sizes, &times, &kinds, &sums,
                ],
            )
            .await?;
            open.execute(
                "DELETE FROM s3_file_said WHERE bucket = $1 AND seq = ANY($2)",
                &[&bucket, &seqs],
            )
            .await?;
            let said: Vec<_> = rows
                .iter()
                .flat_map(|r| {
                    r.said
                        .iter()
                        .map(move |(n, v)| (n, v, r.modified_ms, r.seq))
                })
                .filter(|(n, v, ..)| !n.contains('\0') && !v.contains('\0'))
                .collect();
            let names: Vec<&str> = said.iter().map(|s| s.0.as_str()).collect();
            let values: Vec<&str> = said.iter().map(|s| s.1.as_str()).collect();
            let times: Vec<i64> = said.iter().map(|s| s.2).collect();
            let seqs: Vec<i64> = said.iter().map(|s| s.3).collect();
            open.execute(
                "INSERT INTO s3_file_said (name, value, modified_ms, bucket, seq) \
                 SELECT r.n, r.v, r.t, $1, r.s FROM \
                 unnest($2::text[], $3::text[], $4::bigint[], $5::bigint[]) r(n, v, t, s) \
                 ON CONFLICT DO NOTHING",
                &[&bucket, &names, &values, &times, &seqs],
            )
            .await?;
        }
        let State {
            token, was, mark, ..
        } = batch.state;
        let (step, at_key, at_seq) = batch.state.step.columns();
        open.execute(
            "INSERT INTO s3_file_buckets \
             (bucket_id, node_id, token, was, mark, step, at_key, at_seq) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (bucket_id) DO UPDATE SET \
             node_id = excluded.node_id, token = excluded.token, was = excluded.was, \
             mark = excluded.mark, step = excluded.step, at_key = excluded.at_key, \
             at_seq = excluded.at_seq",
            &[
                &batch.bucket_id,
                &self.node_id,
                token,
                was,
                mark,
                &step,
                &at_key,
                &at_seq,
            ],
        )
        .await?;
        open.batch("COMMIT").await
    }

    /// Only the rows of a bucket this node still writes: one that moved
    /// belongs to the node that has it now.
    pub async fn clear(&self, bucket_id: &str, limit: usize) -> Result<bool> {
        let mut held = self.open(&self.writes).await?;
        let open = held.as_ref().expect("opened above");
        let gone = open
            .query(
                "WITH gone AS (DELETE FROM s3_files WHERE id = ANY(ARRAY( \
                 SELECT f.id FROM s3_files f WHERE f.bucket = $1 AND EXISTS ( \
                 SELECT 1 FROM s3_file_buckets b WHERE b.bucket_id = $2 AND b.node_id = $3) \
                 LIMIT $4)) RETURNING seq), \
                 said AS (DELETE FROM s3_file_said s USING gone \
                 WHERE s.bucket = $1 AND s.seq = gone.seq) \
                 SELECT count(*) FROM gone",
                &[
                    &bucket_number(bucket_id),
                    &bucket_id,
                    &self.node_id,
                    &(limit as i64),
                ],
            )
            .await;
        if gone.is_err() {
            held.take();
        }
        Ok(gone?[0].get::<_, i64>(0) < limit as i64)
    }

    pub async fn forget(&self, bucket_id: &str) -> Result<()> {
        let mut held = self.open(&self.writes).await?;
        let open = held.as_ref().expect("opened above");
        let done = open
            .execute(
                "DELETE FROM s3_file_buckets WHERE bucket_id = $1 AND node_id = $2",
                &[&bucket_id, &self.node_id],
            )
            .await;
        if done.is_err() {
            held.take();
        }
        done.map(|_| ())
    }
}
