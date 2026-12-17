// =============================================================================
// File: tests/bridges/traffic_stats.rs - what the statistics PostgreSQL tests share
// =============================================================================
// Included with `#[path = "bridges/traffic_stats.rs"] mod stats;` by
// `tests/traffic_stats_pg.rs` and `tests/traffic_stats_pg_chaos.rs`: nodes with a
// statistics file each, a shipper per node on the server of the `postgres`
// profile of tests/bridges/docker-compose.yml, and a way to write a minute into
// a file as the dump loop would.
// =============================================================================
#![allow(dead_code)]

use super::pg;

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use tentaflow_core::bus::bridge::driver::ResolvedHost;
use tentaflow_core::bus::bridge::model::BridgeSecret;
use tentaflow_core::bus::bridge::tls::{build_client_config, TlsSettings};
use tentaflow_core::metrics::traffic::pg::PgTarget;
use tentaflow_core::metrics::traffic::query::{TrafficFilter, TrafficQuery};
use tentaflow_core::metrics::traffic::recorder::{recorder, TrafficKind};
use tentaflow_core::metrics::traffic::settings::{PgBridgeRef, StatsStorage, TrafficSettings};
use tentaflow_core::metrics::traffic::ship::{ShipError, Shipper, TargetSource};
use tentaflow_core::metrics::traffic::status::ShipStatus;
use tentaflow_core::metrics::traffic::store::{StatsStore, FILE_NAME};
use tentaflow_core::metrics::traffic::subject;
use tentaflow_protocol::environment::NodeEnvironment;

pub const ORG: &str = "org-stats";
pub const TOPICS: [&str; 3] = ["stats.a", "stats.b", "stats.c"];

/// A connection that is always the same one.
pub struct Fixed {
    pub addr: SocketAddr,
    pub schema: String,
}

#[async_trait]
impl TargetSource for Fixed {
    fn signature(&self, _: &TrafficSettings) -> Result<String, ShipError> {
        Ok(format!("{}:{}", self.addr, self.schema))
    }

    async fn resolve(&self, _: &TrafficSettings) -> Result<Arc<PgTarget>, ShipError> {
        Ok(Arc::new(target(self.addr, &self.schema)))
    }
}

/// The connection of a role of its own: the one the script of `external`
/// mode grants to, or its owner.
pub struct Login {
    pub addr: SocketAddr,
    pub schema: String,
    pub user: String,
    pub password: String,
    pub managed: bool,
}

#[async_trait]
impl TargetSource for Login {
    fn signature(&self, _: &TrafficSettings) -> Result<String, ShipError> {
        Ok(format!("{}:{}:{}", self.addr, self.schema, self.user))
    }

    async fn resolve(&self, _: &TrafficSettings) -> Result<Arc<PgTarget>, ShipError> {
        Ok(Arc::new(target_as(
            self.addr,
            &self.schema,
            &self.user,
            &self.password,
            self.managed,
        )))
    }
}

/// `target` for another role and schema mode.
pub fn target_as(
    addr: SocketAddr,
    schema: &str,
    user: &str,
    password: &str,
    managed: bool,
) -> PgTarget {
    PgTarget {
        user: user.to_string(),
        password: Some(BridgeSecret::new(password.to_string())),
        managed,
        ..target(addr, schema)
    }
}

pub fn target(addr: SocketAddr, schema: &str) -> PgTarget {
    let tls = TlsSettings::from_json(
        serde_json::json!({"mode": "server", "ca_pem": pg::ca_pem()})
            .as_object()
            .unwrap(),
    )
    .expect("tls settings");
    PgTarget {
        hosts: vec![ResolvedHost {
            host: pg::host_name(),
            addrs: vec![addr],
        }],
        database: pg::database(),
        user: pg::user(),
        password: Some(BridgeSecret::new(pg::password())),
        tls: build_client_config(&tls, None).expect("tls config"),
        env: NodeEnvironment::Prod,
        allow_unencrypted: false,
        schema: schema.to_string(),
        managed: true,
    }
}

pub fn pg_settings() -> TrafficSettings {
    TrafficSettings {
        storage: StatsStorage::Postgres,
        pg_bridge: Some(PgBridgeRef {
            instance_id: "inst".to_string(),
            org_id: ORG.to_string(),
            bridge_id: "journal".to_string(),
        }),
        ..TrafficSettings::default()
    }
}

pub fn node(dir: &tempfile::TempDir, name: &str) -> Arc<StatsStore> {
    let store = Arc::new(StatsStore::new(
        dir.path().join(name).join(FILE_NAME),
        name.to_string(),
    ));
    store.set_settings(pg_settings());
    store
}

/// The recorder is one for the whole test binary: tests that record and drain
/// it at once take each other's calls. Whoever records and drains holds this.
pub fn recording() -> std::sync::MutexGuard<'static, ()> {
    static RECORDER: std::sync::Mutex<()> = std::sync::Mutex::new(());
    RECORDER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Writes one minute of `calls` calls on each of the topics into the file of
/// `store`, as the dump loop would.
pub fn dump_minute(store: &StatsStore, bucket_ms: i64, calls: u64) {
    let _recording = recording();
    for topic in TOPICS {
        let cell = recorder().cell(TrafficKind::Publish, "inst", ORG, &subject(&[topic]));
        for _ in 0..calls {
            cell.record_size(100);
            cell.record_call(1, 100, Some(2_000), false);
        }
    }
    let drained: Vec<_> = recorder()
        .drain()
        .into_iter()
        .filter(|(key, _)| key.org_id == ORG)
        .collect();
    store.dump(&drained, bucket_ms).expect("dump");
    store.seal(bucket_ms).expect("seal");
}

pub fn shipper(store: &Arc<StatsStore>, addr: SocketAddr, schema: &str) -> Shipper {
    Shipper::new(
        store.clone(),
        Arc::new(Fixed {
            addr,
            schema: schema.to_string(),
        }),
        ShipStatus::new(),
    )
}

pub async fn rows_in(conn: &tentaflow_core::pg::PgConnection, schema: &str, table: &str) -> i64 {
    pg::scalar(
        conn,
        &format!("SELECT count(*) FROM \"{schema}\".\"{table}\" WHERE org_id = '{ORG}'"),
    )
    .await
}

pub fn query(from_ms: i64, to_ms: i64, per_node: bool) -> TrafficQuery {
    TrafficQuery {
        org_id: ORG.to_string(),
        filter: TrafficFilter::default(),
        from_ms,
        to_ms,
        resolution_ms: None,
        per_node,
        series_keys: Vec::new(),
        cut: None,
    }
}
