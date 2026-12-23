// =============================================================================
// File: api/request_log/pg.rs - the requests of all nodes in one PostgreSQL
//       database
//
// The connection is the one of a message journal bridge of TentaBus, as for the
// statistics (`metrics::traffic::ship::BridgeSource`). The table is made in the
// schema that bridge manages. Every node writes its own requests and deletes
// the old ones of all nodes.
// =============================================================================

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use tokio::sync::{Mutex, MutexGuard};
use tokio_postgres::types::ToSql;

use super::plan::{Arg, Sql, COLUMNS};
use super::{Kept, Row, TooLong};
use crate::bus::bridge::store as bridge_store;
use crate::db::DbPool;
use crate::metrics::traffic::ship::{pg_journal, TargetSource};
use crate::metrics::traffic::{PgBridgeRef, StatsStorage, TrafficSettings};
use crate::pg::{connect, PgConnection};
use crate::services::environment::get_node_environment;

const APPLICATION_NAME: &str = "tentaflow-api-requests";
/// A connection is made anew after this long, so a change of the bridge
/// (its address, its password) reaches it.
const LIVES: Duration = Duration::from_secs(300);
/// How long a database that did not answer is left alone.
const RETRY: Duration = Duration::from_secs(10);
/// How long a reader waits for one answer of the database.
const ANSWERS: Duration = Duration::from_secs(10);
/// Above this the number of requests is the estimate of the server.
const COUNTED: i64 = 1_000_000;

const TABLE: &str = r#"
CREATE TABLE IF NOT EXISTS api_requests (
  time_ms     bigint NOT NULL,
  id          text   COLLATE "C" NOT NULL,
  method      text   NOT NULL,
  route       text   NOT NULL,
  path        text   NOT NULL,
  status      bigint NOT NULL,
  duration_ms bigint NOT NULL,
  ip          text,
  user_id     text,
  key_name    text,
  node_id     text   NOT NULL,
  PRIMARY KEY (time_ms, id)
);
"#;

/// The databases an administrator of the organization may choose from: the
/// bridge is on, leads to PostgreSQL and may make tables there.
pub fn choices(db: &DbPool, org_id: &str) -> Result<Vec<(PgBridgeRef, String)>> {
    let env = get_node_environment(db);
    let usable = bridge_store::list_org(db, org_id)?
        .into_iter()
        .filter(|row| {
            let journal = pg_journal(row, env).ok().and_then(|(_, j)| j.postgres);
            row.enabled && journal.is_some_and(|pg| pg.managed)
        })
        .map(|row| {
            let bridge = PgBridgeRef {
                instance_id: row.instance_id,
                org_id: row.org_id,
                bridge_id: row.bridge_id,
            };
            (bridge, row.name)
        });
    Ok(usable.collect())
}

/// The name of the bridge; `None` when it is no longer there.
pub fn name_of(db: &DbPool, bridge: &PgBridgeRef) -> Result<Option<String>> {
    let (instance, org, id) = (&bridge.instance_id, &bridge.org_id, &bridge.bridge_id);
    Ok(bridge_store::get(db, instance, org, id)?.map(|row| row.name))
}

struct Open {
    conn: PgConnection,
    bridge: PgBridgeRef,
    since: Instant,
}

impl Open {
    async fn execute(&self, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Result<u64> {
        let done = self.conn.client().execute(sql, params);
        Ok(self.conn.timed(done).await?)
    }

    async fn query(
        &self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<tokio_postgres::Row>> {
        let rows = self.conn.client().query(sql, params);
        Ok(self.conn.timed(rows).await?)
    }

    async fn batch(&self, sql: &str) -> Result<()> {
        let done = self.conn.client().batch_execute(sql);
        Ok(self.conn.timed(done).await?)
    }

    async fn is_there(&self, sql: &str, name: &str) -> Result<bool> {
        Ok(self.query(sql, &[&name]).await?[0].get(0))
    }

    /// Makes sure that the table is there. A role that may not create asks for
    /// nothing when it is.
    async fn prepare(&self, schema: &str, managed: bool) -> Result<()> {
        let quoted = format!("\"{}\"", schema.replace('"', "\"\""));
        let known = "SELECT to_regnamespace($1) IS NOT NULL";
        if managed && !self.is_there(known, &quoted).await? {
            self.batch(&format!("CREATE SCHEMA IF NOT EXISTS {quoted}"))
                .await?;
        }
        self.batch(&format!("SET search_path TO {quoted}")).await?;
        let known = "SELECT to_regclass($1) IS NOT NULL";
        if self.is_there(known, "api_requests").await? {
            return Ok(());
        }
        if !managed {
            bail!("the bridge may not make a table in this database");
        }
        // Several nodes may come at the same time.
        self.batch(&format!(
            "BEGIN; \
             SELECT pg_advisory_xact_lock(hashtextextended('tentaflow api requests', 0)); \
             {TABLE} COMMIT;"
        ))
        .await
    }
}

pub struct Database {
    source: Arc<dyn TargetSource>,
    node_id: String,
    /// A long search keeps no request waiting to be written.
    writes: Mutex<Option<Open>>,
    reads: Mutex<Option<Open>>,
    refused: parking_lot::Mutex<Option<(Instant, PgBridgeRef, String)>>,
}

impl Database {
    pub fn new(source: Arc<dyn TargetSource>, node_id: String) -> Self {
        Self {
            source,
            node_id,
            writes: Mutex::new(None),
            reads: Mutex::new(None),
            refused: parking_lot::Mutex::new(None),
        }
    }

    async fn connect(&self, bridge: &PgBridgeRef) -> Result<Open> {
        let chosen = TrafficSettings {
            storage: StatsStorage::Postgres,
            pg_bridge: Some(bridge.clone()),
            ..Default::default()
        };
        let target = self.source.resolve(&chosen).await?;
        let open = Open {
            conn: connect(&target.options(APPLICATION_NAME)).await?,
            bridge: bridge.clone(),
            since: Instant::now(),
        };
        open.prepare(&target.schema, target.managed).await?;
        Ok(open)
    }

    /// The connection of a slot, made when there is none that works, and the
    /// slot to put it back to. After an error it is not put back: what a failed
    /// statement left it in is not known.
    async fn taken<'a>(
        &self,
        slot: &'a Mutex<Option<Open>>,
        bridge: &PgBridgeRef,
    ) -> Result<(MutexGuard<'a, Option<Open>>, Open)> {
        let mut slot = slot.lock().await;
        let works = slot.take().filter(|open| {
            !open.conn.is_closed() && open.since.elapsed() < LIVES && open.bridge == *bridge
        });
        let open = match works {
            Some(open) => open,
            None => self.opened(bridge).await?,
        };
        Ok((slot, open))
    }

    async fn opened(&self, bridge: &PgBridgeRef) -> Result<Open> {
        if let Some((at, of, why)) = self.refused.lock().as_ref() {
            if of == bridge && at.elapsed() < RETRY {
                bail!("{why}");
            }
        }
        match self.connect(bridge).await {
            Ok(open) => {
                self.refused.lock().take();
                Ok(open)
            }
            Err(e) => {
                let why = format!("{e:#}");
                *self.refused.lock() = Some((Instant::now(), bridge.clone(), why.clone()));
                Err(anyhow!(why))
            }
        }
    }

    /// Whether requests could be kept there: connects and makes the table.
    pub async fn try_out(&self, bridge: &PgBridgeRef) -> Result<()> {
        self.refused.lock().take();
        let (mut slot, open) = self.taken(&self.writes, bridge).await?;
        open.batch("SELECT 1 FROM api_requests LIMIT 0").await?;
        *slot = Some(open);
        Ok(())
    }

    /// Requests that are there already stay as they are.
    pub async fn put(&self, bridge: &PgBridgeRef, rows: &[Row]) -> Result<()> {
        let times: Vec<i64> = rows.iter().map(|r| r.time_ms).collect();
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        let methods: Vec<&str> = rows.iter().map(|r| r.method.as_str()).collect();
        let routes: Vec<&str> = rows.iter().map(|r| r.route.as_str()).collect();
        let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
        let statuses: Vec<i64> = rows.iter().map(|r| i64::from(r.status)).collect();
        let durations: Vec<i64> = rows.iter().map(|r| r.duration_ms).collect();
        let ips: Vec<Option<&str>> = rows.iter().map(|r| r.ip.as_deref()).collect();
        let people: Vec<Option<&str>> = rows.iter().map(|r| r.user_id.as_deref()).collect();
        // PostgreSQL keeps no NUL in a text, and a name is free text.
        let keys: Vec<Option<String>> = rows
            .iter()
            .map(|r| r.key_name.as_ref().map(|name| name.replace('\0', "")))
            .collect();
        let sql = format!(
            "INSERT INTO api_requests ({COLUMNS}, node_id) \
             SELECT r.*, $11::text FROM unnest($1::bigint[], $2::text[], $3::text[], \
             $4::text[], $5::text[], $6::bigint[], $7::bigint[], $8::text[], $9::text[], \
             $10::text[]) r ON CONFLICT DO NOTHING"
        );
        let params: [&(dyn ToSql + Sync); 11] = [
            &times,
            &ids,
            &methods,
            &routes,
            &paths,
            &statuses,
            &durations,
            &ips,
            &people,
            &keys,
            &self.node_id,
        ];
        let (mut slot, open) = self.taken(&self.writes, bridge).await?;
        open.execute(&sql, &params).await?;
        *slot = Some(open);
        Ok(())
    }

    /// Deletes up to `limit` requests before `cutoff_ms`, and those of the same
    /// moment as the last of them; `true` = there are more.
    pub async fn clean(&self, bridge: &PgBridgeRef, cutoff_ms: i64, limit: i64) -> Result<bool> {
        let (mut slot, open) = self.taken(&self.writes, bridge).await?;
        let last = "SELECT time_ms FROM api_requests WHERE time_ms < $1 \
                    ORDER BY time_ms LIMIT 1 OFFSET $2";
        let last = open.query(last, &[&cutoff_ms, &limit]).await?;
        let up_to = last.first().map(|row| row.get::<_, i64>(0));
        let delete = "DELETE FROM api_requests WHERE time_ms <= $1";
        open.execute(delete, &[&up_to.unwrap_or(cutoff_ms - 1)])
            .await?;
        *slot = Some(open);
        Ok(up_to.is_some())
    }

    async fn ask(&self, bridge: &PgBridgeRef, sql: &Sql) -> Result<Vec<tokio_postgres::Row>> {
        let params: Vec<&(dyn ToSql + Sync)> = sql
            .args
            .iter()
            .map(|arg| match arg {
                Arg::Int(n) => n as &(dyn ToSql + Sync),
                Arg::Text(text) => text as &(dyn ToSql + Sync),
            })
            .collect();
        let (mut slot, open) = self.taken(&self.reads, bridge).await?;
        let rows = tokio::time::timeout(ANSWERS, open.query(&sql.text, &params))
            .await
            .unwrap_or_else(|_| Err(TooLong.into()))?;
        *slot = Some(open);
        Ok(rows)
    }

    /// The answer to `sql`, which reads the node after the other columns.
    pub async fn page(&self, bridge: &PgBridgeRef, sql: &Sql) -> Result<Vec<Kept>> {
        let rows = self.ask(bridge, sql).await?;
        let kept = |r: &tokio_postgres::Row| Kept {
            row: Row {
                time_ms: r.get(0),
                id: r.get(1),
                method: r.get(2),
                route: r.get(3),
                path: r.get(4),
                status: u16::try_from(r.get::<_, i64>(5)).unwrap_or_default(),
                duration_ms: r.get(6),
                ip: r.get(7),
                user_id: r.get(8),
                key_name: r.get(9),
            },
            node_id: r.get(10),
        };
        Ok(rows.iter().map(kept).collect())
    }

    pub async fn count(&self, bridge: &PgBridgeRef, sql: &Sql) -> Result<u64> {
        let rows = self.ask(bridge, sql).await?;
        Ok(rows[0].get::<_, i64>(0).max(0) as u64)
    }

    /// How many requests there are, and how many bytes they take.
    pub async fn size(&self, bridge: &PgBridgeRef) -> Result<(u64, u64)> {
        let ask = |text: &str| Sql {
            text: text.to_string(),
            args: Vec::new(),
        };
        let about = ask(
            "SELECT reltuples::bigint, pg_total_relation_size(oid) FROM pg_class \
             WHERE oid = to_regclass('api_requests')",
        );
        let about = self.ask(bridge, &about).await?;
        let (mut rows, bytes): (i64, i64) = (about[0].get(0), about[0].get(1));
        if rows < COUNTED {
            let count = self
                .ask(bridge, &ask("SELECT count(*) FROM api_requests"))
                .await?;
            rows = count[0].get(0);
        }
        Ok((rows.max(0) as u64, bytes.max(0) as u64))
    }
}
