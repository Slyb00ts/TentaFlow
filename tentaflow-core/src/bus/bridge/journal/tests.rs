// =============================================================================
// File: bus/bridge/journal/tests.rs - the message journal against a real
//       engine and a SQLite file (no network)
// =============================================================================
// The PostgreSQL backend is tested against a real server in
// `tests/bus_bridge_pg.rs`; what does not depend on the backend (what the
// content modes let through the bus, idempotency, retention of the file) is
// here, on SQLite.
// =============================================================================

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rusqlite::Connection;
use serde_json::json;
use tentaflow_protocol::environment::NodeEnvironment;

use super::sqlite::{file_path, SqliteDriver};
use super::{ContentMode, JournalDriverFactory, JournalOrigin, JournalRoute, RecordMeta};
use crate::bus::bridge::driver::{
    BridgeDriver, DriverRoute, DriverSpec, OutMessage, SendOutcome, SharedConnection,
};
use crate::bus::bridge::pump_out;
use crate::bus::bridge::status::BridgeState;
use crate::bus::bridge::test_support::{eventually, Fixture, RouteSpec, INSTANCE, ORG};
use crate::bus::field_policies::{self, Direction};
use crate::bus::BusServiceError;
use crate::db::repository::BusFieldPolicyExpect;

const WAIT: Duration = Duration::from_secs(10);
const DAY_MS: i64 = 86_400_000;

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn message(offset: u64, timestamp_ms: i64) -> OutMessage {
    OutMessage {
        destination: None,
        key: None,
        partition: 0,
        headers: Vec::new(),
        payload: Bytes::new(),
        content_type: None,
        correlation_id: None,
        msg_id: format!("i/t/0/{offset}"),
        prebuilt: None,
        record: Some(RecordMeta {
            origin: Arc::new(JournalOrigin {
                source_id: INSTANCE.to_string(),
                org_id: ORG.to_string(),
                node_id: "node-a".to_string(),
            }),
            topic: "orders".to_string(),
            generation: 1,
            partition: 0,
            offset,
            timestamp_ms,
            size_bytes: 10,
            schema_id: 0,
            headers: vec![(Bytes::from_static(b"tf.actor"), Bytes::from_static(b"k1"))],
            content: ContentMode::Metadata,
            max_payload_bytes: 1024,
        }),
    }
}

fn route() -> DriverRoute {
    DriverRoute {
        route_id: "r1".to_string(),
        external: json!({}),
    }
}

fn rows(dir: &Path, bridge_id: &str) -> i64 {
    Connection::open(file_path(dir, bridge_id))
        .and_then(|c| c.query_row("SELECT count(*) FROM message_log", [], |r| r.get(0)))
        .unwrap_or(0)
}

#[tokio::test]
async fn the_same_batch_twice_leaves_the_same_rows() {
    let dir = tempfile::tempdir().unwrap();
    let driver = SqliteDriver::open(dir.path(), "b1", 30, u64::MAX, false).unwrap();
    let batch = || {
        (0..5)
            .map(|n| message(n, 1_000 + n as i64))
            .collect::<Vec<_>>()
    };

    let first = driver.send(&route(), batch()).await.unwrap();
    let second = driver.send(&route(), batch()).await.unwrap();

    assert!(first
        .iter()
        .chain(&second)
        .all(|o| *o == SendOutcome::Delivered));
    assert_eq!(driver.row_count().unwrap(), 5);
    assert_eq!(driver.take_deduplicated(&route()), 5);
}

#[tokio::test]
async fn the_retention_deletes_only_the_days_older_than_the_setting() {
    let dir = tempfile::tempdir().unwrap();
    let driver = SqliteDriver::open(dir.path(), "b1", 30, u64::MAX, false).unwrap();
    let now = 1_800_000_000_000i64;
    let age = |days: f64| now - (days * DAY_MS as f64) as i64;
    // 45 and 31.5 days old are older than 30 days; 29 and 1 are not.
    let batch: Vec<OutMessage> = [45.0, 31.5, 29.0, 1.0]
        .iter()
        .enumerate()
        .map(|(n, days)| message(n as u64, age(*days)))
        .collect();
    driver.send(&route(), batch).await.unwrap();

    let deleted = driver.maintain_at(now).unwrap();

    assert_eq!(deleted, 2);
    assert_eq!(driver.row_count().unwrap(), 2);
}

// ---------------------------------------------------------------------------
// What the pump lets through the bus
// ---------------------------------------------------------------------------

struct Running {
    cancel: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<()>,
    stats: Arc<crate::bus::bridge::status::PumpStats>,
}

impl Running {
    async fn stop(self) {
        self.cancel.cancel();
        self.task.await.expect("pump ends");
    }
}

fn start(fx: &Fixture, dir: &Path, content: ContentMode) -> Running {
    let spec = DriverSpec {
        kind: crate::bus::bridge::model::BridgeKind::MessageLog,
        instance_id: INSTANCE.to_string(),
        bridge_id: fx.row.bridge_id.clone(),
        endpoint: json!({"backend": "sqlite"}).as_object().unwrap().clone(),
        auth: Default::default(),
        limits: Default::default(),
        tls: None,
        secrets: Default::default(),
        addresses: Vec::new(),
        env: NodeEnvironment::Dev,
        cursor: None,
    };
    let conn = SharedConnection::new(
        Arc::new(JournalDriverFactory::with_data_dir(dir.to_path_buf())),
        spec,
        Vec::new(),
        NodeEnvironment::Dev,
        fx.clock.clone(),
    );
    let mut env = fx.pump_env(0, conn);
    env.route.journal = Some(JournalRoute {
        content,
        max_payload_bytes: 4096,
    });
    env.limits = super::pump_limits(None);
    let (cancel, stats) = (env.cancel.clone(), env.stats.clone());
    Running {
        cancel,
        task: tokio::spawn(pump_out::run(env)),
        stats,
    }
}

fn journal_fixture() -> Fixture {
    Fixture::new(&[("orders", 1)], vec![RouteSpec::out("orders")], true)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_field_the_rule_masks_is_stored_masked() {
    let fx = journal_fixture();
    field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "orders",
        "api_key",
        fx.key_uid(),
        Direction::Read,
        &set(&["id", "name"]),
        &BTreeSet::new(),
        &set(&["id"]),
        &BTreeSet::new(),
        BusFieldPolicyExpect::Any,
    )
    .expect("rule");
    fx.publish(
        "orders",
        Some(0),
        &[r#"{"id":"1234567890","name":"Jan","ssn":"99999999999"}"#],
    );
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::ContentMasked);

    assert!(eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 1).await);
    pump.stop().await;
    let (payload, state): (Vec<u8>, String) =
        Connection::open(file_path(dir.path(), &fx.row.bridge_id))
            .unwrap()
            .query_row("SELECT payload, payload_state FROM message_log", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
    let text = String::from_utf8(payload).unwrap();
    assert_eq!(state, "masked");
    assert!(
        !text.contains("1234567890"),
        "the masked field leaked: {text}"
    );
    assert!(
        !text.contains("99999999999"),
        "a field the rule hides leaked: {text}"
    );
    assert!(text.contains("890"), "the mask keeps the tail: {text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn metadata_work_when_the_key_needs_a_topic_wide_rule_and_content_is_refused() {
    let fx = journal_fixture();
    // A rule for a person: the bridge key, with none of its own, is refused
    // any read of the content (`KeyNeedsTopicWideRule`).
    field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "orders",
        "user",
        "someone",
        Direction::Read,
        &set(&["id"]),
        &BTreeSet::new(),
        &BTreeSet::new(),
        &BTreeSet::new(),
        BusFieldPolicyExpect::Any,
    )
    .expect("rule");
    assert!(matches!(
        field_policies::resolve(
            &fx.db,
            INSTANCE,
            ORG,
            "orders",
            field_policies::PolicySubject::Actor(
                crate::auth::actor::ActorKind::ApiKey,
                fx.key_uid()
            ),
            Direction::Read,
        ),
        Err(BusServiceError::KeyNeedsTopicWideRule { .. })
    ));
    fx.publish(
        "orders",
        Some(0),
        &[r#"{"id":"1","secret":"s3"}"#, r#"{"id":"2"}"#],
    );

    let metadata_dir = tempfile::tempdir().unwrap();
    let metadata = start(&fx, metadata_dir.path(), ContentMode::Metadata);
    assert!(eventually(WAIT, || rows(metadata_dir.path(), &fx.row.bridge_id) == 2).await);
    metadata.stop().await;
    let (payload, state, size): (Option<Vec<u8>>, String, i64) = Connection::open(file_path(
        metadata_dir.path(),
        &fx.row.bridge_id,
    ))
    .unwrap()
    .query_row(
        "SELECT payload, payload_state, size_bytes FROM message_log ORDER BY msg_offset LIMIT 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap();
    assert_eq!(
        payload, None,
        "no content leaves the bus in the metadata mode"
    );
    assert_eq!(state, "none");
    assert_eq!(
        size,
        r#"{"id":"1","secret":"s3"}"#.len() as i64,
        "the size is kept"
    );

    // The metadata run committed what was there; a fresh record gives the
    // content run something to read.
    fx.publish("orders", Some(0), &[r#"{"id":"3"}"#]);
    let content_dir = tempfile::tempdir().unwrap();
    let content = start(&fx, content_dir.path(), ContentMode::ContentMasked);
    assert!(
        eventually(WAIT, || content.stats.state().0
            == BridgeState::ConfigInvalid)
        .await,
        "the content mode must be refused"
    );
    content.stop().await;
    assert_eq!(rows(content_dir.path(), &fx.row.bridge_id), 0);
}
