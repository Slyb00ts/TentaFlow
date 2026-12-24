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
use crate::bus::{BusServiceError, PublishRecord};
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
            unconcealed: false,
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
    start_with(fx, dir, content, false)
}

/// `full_content`: the route is confirmed to store content that its read rule
/// hides nothing of (decision 12).
fn start_with(fx: &Fixture, dir: &Path, content: ContentMode, full_content: bool) -> Running {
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
        server_tls: None,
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
        full_content,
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
    // A header of the user: a rule of the key covers the payload only, so the
    // journal never keeps it, in the content mode either.
    fx.publish_records(
        "orders",
        Some(0),
        vec![PublishRecord {
            key: None,
            headers: vec![("patient-id".to_string(), Bytes::from_static(b"77010112345"))],
            payload: Bytes::from_static(br#"{"id":"1234567890","name":"Jan","ssn":"99999999999"}"#),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
            seq: None,
        }],
    );
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::ContentMasked);

    assert!(eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 1).await);
    pump.stop().await;
    let (payload, state, headers): (Vec<u8>, String, Option<String>) =
        Connection::open(file_path(dir.path(), &fx.row.bridge_id))
            .unwrap()
            .query_row(
                "SELECT payload, payload_state, headers FROM message_log",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
    let headers = headers.unwrap_or_default();
    assert!(
        !headers.contains("patient-id") && !headers.contains("77010112345"),
        "a header of the user was journaled: {headers}"
    );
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

    // "Store the full content" does not get the key past the refusal either.
    let full_dir = tempfile::tempdir().unwrap();
    let full = start_with(&fx, full_dir.path(), ContentMode::ContentMasked, true);
    assert!(
        eventually(WAIT, || full.stats.state().0 == BridgeState::ConfigInvalid).await,
        "a confirmed route is refused too"
    );
    full.stop().await;
    assert_eq!(rows(full_dir.path(), &fx.row.bridge_id), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_metadata_mode_keeps_no_user_header_and_the_key_only_as_its_hash() {
    let fx = journal_fixture();
    let hash_key = fx
        .svc
        .field_hash_keys()
        .get_or_create(ORG)
        .expect("the key of the organization");
    fx.publish_records(
        "orders",
        Some(0),
        vec![PublishRecord {
            key: Some(Bytes::from_static(b"patient-42")),
            headers: vec![
                ("patient-id".to_string(), Bytes::from_static(b"77010112345")),
                ("pesel".to_string(), Bytes::from_static(b"77010112345")),
            ],
            payload: Bytes::from_static(br#"{"id":"1"}"#),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
            seq: None,
        }],
    );
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::Metadata);

    assert!(eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 1).await);
    pump.stop().await;
    let (key_hash, headers): (Option<Vec<u8>>, Option<String>) =
        Connection::open(file_path(dir.path(), &fx.row.bridge_id))
            .unwrap()
            .query_row("SELECT key_hash, headers FROM message_log", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
    let headers = headers.unwrap_or_default();
    assert!(
        !headers.contains("patient-id") && !headers.contains("pesel"),
        "a header of the user was journaled: {headers}"
    );
    assert_eq!(
        key_hash,
        Some(hash_key.hash_bytes(b"patient-42").to_vec()),
        "the key is journaled as its keyed hash and never as itself"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn content_is_refused_when_only_another_key_has_a_rule_on_the_topic() {
    let fx = journal_fixture();
    let other_key = crate::db::repository::create_api_key(
        &fx.db,
        &format!("{:0>64}", "other"),
        "sk-...x",
        "other",
        "general",
        None,
        60,
    )
    .expect("another general key")
    .1;
    // The rule of another key does not count for the bridge key: the topic is
    // "unrestricted" for it (`resolve` answers `Ok(None)`), and that must not
    // let the content through.
    field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "orders",
        "api_key",
        &other_key,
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
        Ok(None)
    ));
    fx.publish("orders", Some(0), &[r#"{"id":"1","secret":"s3"}"#]);
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::ContentMasked);

    assert!(
        eventually(WAIT, || pump.stats.state().0 == BridgeState::ConfigInvalid).await,
        "the content mode must be refused"
    );
    pump.stop().await;
    assert_eq!(rows(dir.path(), &fx.row.bridge_id), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rule_removed_while_the_route_runs_stops_the_content() {
    let fx = journal_fixture();
    field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "orders",
        "api_key",
        fx.key_uid(),
        Direction::Read,
        &set(&["id"]),
        &BTreeSet::new(),
        &BTreeSet::new(),
        &BTreeSet::new(),
        BusFieldPolicyExpect::Any,
    )
    .expect("rule");
    fx.publish("orders", Some(0), &[r#"{"id":"1","secret":"s1"}"#]);
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::ContentMasked);
    assert!(eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 1).await);

    field_policies::delete_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "orders",
        "api_key",
        fx.key_uid(),
        Direction::Read,
        None,
    )
    .expect("the rule goes");
    fx.publish("orders", Some(0), &[r#"{"id":"2","secret":"s2"}"#]);

    assert!(
        eventually(WAIT, || pump.stats.state().0 == BridgeState::ConfigInvalid).await,
        "the next batch must be refused"
    );
    pump.stop().await;
    assert_eq!(
        rows(dir.path(), &fx.row.bridge_id),
        1,
        "the record read without a rule is not journaled"
    );
}

/// Makes `orders` a topic checked with a JSON Schema that declares `id` and
/// `name` and nothing else.
fn closed_schema_on_orders(fx: &Fixture) {
    crate::bus::schema_registry::registry::register(
        &fx.db,
        INSTANCE,
        ORG,
        "orders-v",
        crate::bus::schema_registry::SchemaType::JsonSchema,
        r#"{"type":"object","properties":{"id":{"type":"string"},"name":{"type":"string"}},"additionalProperties":false}"#,
        None,
        None,
    )
    .expect("schema");
    fx.db
        .write()
        .unwrap()
        .execute(
            "UPDATE bus_topics SET schema_id = 'orders-v' WHERE org_id = ?1 AND name = 'orders'",
            [ORG],
        )
        .unwrap();
    fx.svc.invalidate_topic_config_cache(ORG, "orders");
}

/// Decision 12: a rule that shows every field as it is lets the whole content
/// into the journal. A rule changed that way while the route runs stops it,
/// the restored rule lets it go on with the record it refused, and only a route
/// confirmed to store the full content writes it, as `full`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rule_changed_to_conceal_nothing_stops_the_route_unless_it_is_confirmed() {
    let fx = journal_fixture();
    closed_schema_on_orders(&fx);
    let rule = |masked: &[&str]| {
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
            &set(masked),
            &BTreeSet::new(),
            BusFieldPolicyExpect::Any,
        )
        .expect("rule");
    };
    let stored = |dir: &Path| -> Vec<(i64, String, String)> {
        let conn = Connection::open(file_path(dir, &fx.row.bridge_id)).unwrap();
        let mut statement = conn
            .prepare(
                "SELECT msg_offset, payload_state, CAST(payload AS TEXT) FROM message_log \
                 ORDER BY msg_offset",
            )
            .unwrap();
        let rows = statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    rule(&["name"]);
    fx.publish("orders", Some(0), &[r#"{"id":"1","name":"Jan"}"#]);
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::ContentMasked);
    assert!(eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 1).await);

    rule(&[]);
    fx.publish("orders", Some(0), &[r#"{"id":"2","name":"Ewa"}"#]);
    assert!(
        eventually(WAIT, || pump.stats.state().0 == BridgeState::ConfigInvalid).await,
        "a rule that now hides nothing must stop the route"
    );
    assert!(
        pump.stats
            .detail()
            .unwrap_or_default()
            .contains("journal_rule_conceals_nothing"),
        "the detail names the cause: {:?}",
        pump.stats.detail()
    );
    assert_eq!(rows(dir.path(), &fx.row.bridge_id), 1);
    assert_eq!(
        pump.stats.last_error().map(|last| last.code),
        Some("rule_conceals_nothing".to_string())
    );

    rule(&["name"]);
    assert!(
        eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 2).await,
        "the refused record is read again, not skipped"
    );
    assert!(
        eventually(WAIT, || pump.stats.last_error().is_none()).await,
        "a route that stores again stops naming the refusal: {:?}",
        pump.stats.last_error()
    );
    pump.stop().await;
    let written = stored(dir.path());
    assert_eq!(
        written
            .iter()
            .map(|(offset, state, _)| (*offset, state.as_str()))
            .collect::<Vec<_>>(),
        vec![(0, "masked"), (1, "masked")]
    );
    assert!(!written[1].2.contains("Ewa"), "{}", written[1].2);

    rule(&[]);
    fx.publish("orders", Some(0), &[r#"{"id":"3","name":"Ola"}"#]);
    let confirmed_dir = tempfile::tempdir().unwrap();
    let confirmed = start_with(&fx, confirmed_dir.path(), ContentMode::ContentMasked, true);
    assert!(eventually(WAIT, || rows(confirmed_dir.path(), &fx.row.bridge_id) == 1).await);
    confirmed.stop().await;
    assert_eq!(
        stored(confirmed_dir.path()),
        vec![(
            2,
            "full".to_string(),
            r#"{"id":"3","name":"Ola"}"#.to_string()
        )]
    );
}

/// Decision 13: a topic of binary messages keeps no content in the journal
/// whatever the rule says (masking has no text to work on): the row carries the
/// metadata and the size, and says why the payload is missing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_binary_topic_in_the_content_mode_is_journaled_as_metadata_and_size_only() {
    let fx = journal_fixture();
    fx.db
        .write()
        .unwrap()
        .execute(
            "UPDATE bus_topics SET content_type = 'application/avro' WHERE org_id = ?1 AND name = 'orders'",
            [ORG],
        )
        .unwrap();
    fx.svc.invalidate_topic_config_cache(ORG, "orders");
    fx.publish_records(
        "orders",
        Some(0),
        vec![PublishRecord {
            key: None,
            headers: Vec::new(),
            payload: Bytes::from_static(&[0, 1, 2, 255, 254, 3]),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
            seq: None,
        }],
    );
    let dir = tempfile::tempdir().unwrap();
    let pump = start(&fx, dir.path(), ContentMode::ContentMasked);

    assert!(eventually(WAIT, || rows(dir.path(), &fx.row.bridge_id) == 1).await);
    pump.stop().await;
    let (payload, state, size): (Option<Vec<u8>>, String, i64) =
        Connection::open(file_path(dir.path(), &fx.row.bridge_id))
            .unwrap()
            .query_row(
                "SELECT payload, payload_state, size_bytes FROM message_log",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
    assert_eq!(payload, None, "no binary content after the projection");
    assert_eq!(state, "omitted_binary");
    assert_eq!(size, 6);
}

#[cfg(unix)]
#[tokio::test]
async fn the_journal_file_and_its_directory_are_private_to_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    // Open to the others before the journal looks at it.
    let logs = dir.path().join("bus-log");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o755)).unwrap();
    let driver = SqliteDriver::open(dir.path(), "b1", 30, u64::MAX, true).unwrap();
    driver
        .send(&route(), vec![message(1, 1_000)])
        .await
        .unwrap();

    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&logs), 0o700);
    let file = file_path(dir.path(), "b1");
    assert_eq!(mode(&file), 0o600);
    for suffix in ["-wal", "-shm"] {
        let mut name = file.as_os_str().to_os_string();
        name.push(suffix);
        let name = std::path::PathBuf::from(name);
        if name.exists() {
            assert_eq!(mode(&name), 0o600, "{suffix}");
        }
    }
    driver.close().await;
}

#[test]
fn the_script_of_an_external_journal_takes_plain_identifiers_only() {
    use super::postgres::external_script;
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    let script = external_script("tentabus", "message_log", "tf_writer", today).unwrap();
    assert!(
        script.contains("GRANT INSERT, SELECT ON \"tentabus\".\"message_log\" TO \"tf_writer\"")
    );

    let refused = external_script(
        "tentabus",
        "message_log",
        "x\"; ALTER ROLE x SUPERUSER; --",
        today,
    )
    .unwrap_err();
    assert_eq!(refused.field, "role");
    assert_eq!(refused.code, "identifier_invalid");
}
