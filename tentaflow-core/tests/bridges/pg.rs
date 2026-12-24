// =============================================================================
// File: tests/bridges/pg.rs - what the PostgreSQL journal tests share
// =============================================================================
// Included with `#[path = "bridges/pg.rs"] mod pg;` by
// `tests/bus_bridge_pg_journal.rs` and `tests/bus_bridge_pg_chaos.rs`: the
// server of the `postgres` profile of tests/bridges/docker-compose.yml (its
// address, its certificate authority and the login of the journal) and a
// `DriverSpec` that opens the journal driver on it.
// =============================================================================
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use serde_json::{json, Map, Value};
use tentaflow_core::bus::bridge::driver::{DriverRoute, DriverSpec, OutMessage, ResolvedHost};
use tentaflow_core::bus::bridge::journal::{
    ContentMode, JournalOrigin, JournalSettings, RecordMeta,
};
use tentaflow_core::bus::bridge::model::{BridgeKind, BridgeSecret};
use tentaflow_core::bus::bridge::tls::{build_client_config, TlsSettings};
use tentaflow_core::pg::{connect, PgConnectOptions, PgConnection};
use tentaflow_protocol::environment::NodeEnvironment;

pub fn var(name: &str, default: Option<&str>) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| default.map(str::to_string))
        .unwrap_or_else(|| {
            panic!("{name} is not set; run these tests through scripts/bus-bridge-gates.sh")
        })
}

pub fn cert(file: &str) -> String {
    let dir = PathBuf::from(var("TENTAFLOW_BRIDGE_TEST_CERT_DIR", None));
    std::fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("certificate {file}: {e}"))
}

pub fn server_addr() -> SocketAddr {
    var("TENTAFLOW_BRIDGE_TEST_PG_ADDR", None)
        .parse()
        .expect("TENTAFLOW_BRIDGE_TEST_PG_ADDR is host:port")
}

/// The address of the toxiproxy listener in front of the server.
pub fn proxy_addr() -> SocketAddr {
    var("TENTAFLOW_BRIDGE_TEST_PG_PROXY_ADDR", None)
        .parse()
        .expect("TENTAFLOW_BRIDGE_TEST_PG_PROXY_ADDR is host:port")
}

pub fn host_name() -> String {
    var("TENTAFLOW_BRIDGE_TEST_PG_HOST", Some("localhost"))
}

pub fn database() -> String {
    var("TENTAFLOW_BRIDGE_TEST_PG_DB", Some("tfjournal"))
}

pub fn user() -> String {
    var("TENTAFLOW_BRIDGE_TEST_PG_USER", Some("tf"))
}

pub fn password() -> String {
    var("TENTAFLOW_BRIDGE_TEST_PG_PASS", Some("tfpass"))
}

pub fn ca_pem() -> String {
    cert("ca.crt")
}

fn tls_settings() -> TlsSettings {
    TlsSettings::from_json(
        json!({"mode": "server", "ca_pem": ca_pem()})
            .as_object()
            .unwrap(),
    )
    .expect("tls settings")
}

/// A connection to the server itself (never through the proxy), for what a
/// test looks at from outside the journal.
pub async fn admin() -> PgConnection {
    let mut options = PgConnectOptions::new(
        vec![ResolvedHost {
            host: host_name(),
            addrs: vec![server_addr()],
        }],
        database(),
        user(),
        NodeEnvironment::Prod,
    );
    options.password = Some(BridgeSecret::new(password()));
    options.tls = build_client_config(&tls_settings(), None).expect("tls config");
    connect(&options)
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"))
}

pub async fn scalar(conn: &PgConnection, sql: &str) -> i64 {
    conn.timed(conn.client().query_one(sql, &[]))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .get(0)
}

pub async fn exec(conn: &PgConnection, sql: &str) {
    conn.timed(conn.client().batch_execute(sql))
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A schema name no other test uses.
pub fn unique_schema() -> String {
    format!("tb_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// The settings of a journal bridge on the server (through `addr`).
pub fn endpoint(
    schema: &str,
    table: &str,
    retention_days: u32,
    schema_mode: &str,
) -> Map<String, Value> {
    json!({
        "backend": "postgres",
        "hosts": [format!("{}:{}", host_name(), 5432)],
        "database": database(),
        "schema": schema,
        "table": table,
        "schema_mode": schema_mode,
        "retention_days": retention_days,
    })
    .as_object()
    .cloned()
    .unwrap()
}

pub fn auth(user: &str) -> Map<String, Value> {
    json!({"mechanism": "scram_sha_256", "username": user})
        .as_object()
        .cloned()
        .unwrap()
}

/// What the runtime hands the journal driver for a production session (an
/// instance id: the maintenance runs).
pub fn spec(addr: SocketAddr, schema: &str, table: &str, retention_days: u32) -> DriverSpec {
    spec_as(
        addr,
        schema,
        table,
        retention_days,
        "managed",
        &user(),
        &password(),
    )
}

/// `spec` for another schema mode (`managed` or `external`) and another role.
pub fn spec_as(
    addr: SocketAddr,
    schema: &str,
    table: &str,
    retention_days: u32,
    schema_mode: &str,
    user: &str,
    password: &str,
) -> DriverSpec {
    let mut secrets = std::collections::BTreeMap::new();
    secrets.insert(
        "password".to_string(),
        BridgeSecret::new(password.to_string()),
    );
    DriverSpec {
        kind: BridgeKind::MessageLog,
        instance_id: "inst-pg-test".to_string(),
        bridge_id: format!("bridge-{schema}"),
        endpoint: endpoint(schema, table, retention_days, schema_mode),
        auth: auth(user),
        limits: Map::new(),
        tls: build_client_config(&tls_settings(), None).expect("tls config"),
        secrets,
        addresses: vec![ResolvedHost {
            host: host_name(),
            addrs: vec![addr],
        }],
        env: NodeEnvironment::Prod,
        cursor: None,
        server_tls: None,
    }
}

pub fn settings_of(spec: &DriverSpec) -> JournalSettings {
    JournalSettings::parse(&spec.endpoint, &spec.auth).expect("journal settings")
}

pub fn route() -> DriverRoute {
    DriverRoute {
        route_id: "r1".to_string(),
        external: json!({}),
    }
}

/// One record of `orders` as the pump hands it over.
pub fn message(offset: u64, timestamp_ms: i64, payload: &[u8]) -> OutMessage {
    OutMessage {
        destination: None,
        key: None,
        partition: 0,
        headers: Vec::new(),
        payload: Bytes::from(payload.to_vec()),
        content_type: Some("application/json".to_string()),
        correlation_id: None,
        msg_id: format!("i/orders/0/{offset}"),
        prebuilt: None,
        record: Some(RecordMeta {
            origin: Arc::new(JournalOrigin {
                source_id: "inst-pg-test".to_string(),
                org_id: "org-default".to_string(),
                node_id: "node-a".to_string(),
            }),
            topic: "orders".to_string(),
            generation: 1,
            partition: 0,
            offset,
            timestamp_ms,
            size_bytes: payload.len() as u32,
            schema_id: 0,
            headers: Vec::new(),
            content: ContentMode::ContentMasked,
            unconcealed: false,
            max_payload_bytes: 1 << 20,
        }),
    }
}

/// `message` of a JSON record (`tf.content_type`), whose payload is cut at
/// `max_payload_bytes` when it is longer.
pub fn json_message(
    offset: u64,
    timestamp_ms: i64,
    payload: &[u8],
    max_payload_bytes: usize,
) -> OutMessage {
    let mut message = message(offset, timestamp_ms, payload);
    let record = message.record.as_mut().expect("a journal record");
    record.headers.push((
        Bytes::from_static(b"tf.content_type"),
        Bytes::from_static(b"application/json"),
    ));
    record.max_payload_bytes = max_payload_bytes;
    message
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
