// =============================================================================
// File: bus/bridge/runtime_tests.rs - pumps, supervisor and the engine pieces
// =============================================================================
// Everything here runs against a real `BusService` and the `MockDriver`; no
// network. Waits poll with `eventually` (no fixed sleeps stand in for events).
// =============================================================================

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;

use crate::bus::dlq::dlq_topic_name;
use crate::bus::PublishRecord;

use super::driver::mock::SendScript;
use super::driver::{AckToken, DriverError, InMessage};
use super::mapping::{HOPS_HEADER, ORIGIN_HEADER};
use super::status::BridgeState;
use super::test_support::{admin_ctx, eventually, Fixture, Roles, RouteSpec, INSTANCE, ORG};
use super::{pump_in, pump_out};

const WAIT: Duration = Duration::from_secs(10);

fn header(record: &(u32, u64, String, Vec<(String, String)>), name: &str) -> Option<String> {
    record
        .3
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

fn payloads(sent: &[super::driver::OutMessage]) -> Vec<String> {
    sent.iter()
        .map(|m| String::from_utf8_lossy(&m.payload).into_owned())
        .collect()
}

fn inbound(n: u64, payload: &str) -> InMessage {
    InMessage {
        source: "ext/topic".to_string(),
        src_id: format!("src-{n}"),
        key: None,
        headers: Vec::new(),
        payload: Bytes::from(payload.to_string()),
        correlation_id: None,
        token: AckToken(n),
    }
}

// ---------------------------------------------------------------------------
// out pump
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn out_pump_sends_in_order_and_commits_what_was_delivered() {
    let fx = Fixture::new(&[("t.out", 1)], vec![RouteSpec::out("t.out")], true);
    fx.publish("t.out", Some(0), &["m0", "m1", "m2", "m3", "m4"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 5).await);
    assert_eq!(payloads(&fx.driver.sent()), ["m0", "m1", "m2", "m3", "m4"]);
    assert!(eventually(WAIT, || fx.committed(0, "t.out", 0) == 5).await);
    let sent = fx.driver.sent();
    assert!(sent.iter().all(|m| !m.msg_id.is_empty()));
    assert!(sent
        .iter()
        .any(|m| m.headers.iter().any(|(k, _)| k == ORIGIN_HEADER)));

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_send_never_moves_the_offset_and_the_batch_is_retried() {
    let fx = Fixture::new(&[("t.retry", 1)], vec![RouteSpec::out("t.retry")], true);
    fx.driver
        .script_send(SendScript::Fail(DriverError::transient(
            "connection_lost",
            "peer reset",
        )));
    fx.publish("t.retry", Some(0), &["a", "b", "c"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 3).await);
    assert_eq!(payloads(&fx.driver.sent()), ["a", "b", "c"]);
    assert!(fx.driver.send_calls() >= 2, "the failed call was repeated");
    assert!(eventually(WAIT, || fx.committed(0, "t.retry", 0) == 3).await);
    assert!(stats.errors.load(Ordering::Relaxed) >= 1);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_that_came_from_this_bridge_is_not_sent_back() {
    let fx = Fixture::new(&[("t.loop", 1)], vec![RouteSpec::out("t.loop")], true);
    let env = fx.pump_env(0, fx.connection());
    let origin = env.identity.origin();
    let records = vec![
        PublishRecord {
            key: None,
            headers: vec![
                (ORIGIN_HEADER.to_string(), Bytes::from(origin)),
                (HOPS_HEADER.to_string(), Bytes::from_static(b"1")),
            ],
            payload: Bytes::from_static(b"echo"),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
        },
        PublishRecord {
            key: None,
            headers: Vec::new(),
            payload: Bytes::from_static(b"fresh"),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
        },
    ];
    super::test_support::sync(|| {
        fx.svc
            .publish(
                &admin_ctx(),
                "t.loop",
                crate::bus::PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records,
                },
            )
            .expect("publish")
    });
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.loop", 0) == 2).await);
    assert_eq!(payloads(&fx.driver.sent()), ["fresh"]);
    assert_eq!(stats.loop_dropped.load(Ordering::Relaxed), 1);

    cancel.cancel();
    task.await.expect("pump ends");
}

// ---------------------------------------------------------------------------
// in pump
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_does_not_acknowledge_when_the_lead_is_lost_during_the_batch() {
    let fx = Fixture::new(&[("t.in3", 1)], vec![RouteSpec::inbound("t.in3")], true);
    let roles = fx.roles.clone().expect("roles");
    // The node leads when the batch is taken and when it starts to be written;
    // the lead goes while the write is waiting for its acknowledgement, so the
    // check right before the ack is the one that has to catch it.
    let hook_roles = roles.clone();
    roles.once_during_write(move || hook_roles.set("t.in3", 0, Roles::follower(2)));
    fx.driver.push_inbound(vec![inbound(1, "e1")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.released() >= 1).await);
    assert!(fx.driver.acked().is_empty(), "no ack from a lost lead");
    assert!(fx.driver.rejected().is_empty());
    // Written, not acknowledged: the source redelivers it to the new leader.
    assert_eq!(fx.read_all("t.in3").len(), 1);
    assert!(
        !fx.driver.closed(),
        "only the route is released, not the connection"
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_quarantines_a_message_the_field_policy_refuses_and_keeps_the_rest() {
    let fx = Fixture::new(&[("t.in6", 1)], vec![RouteSpec::inbound("t.in6")], true);
    crate::bus::field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "t.in6",
        "api_key",
        fx.key_uid(),
        crate::bus::field_policies::Direction::Write,
        &BTreeSet::from(["id".to_string()]),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        crate::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("write rule");
    fx.driver.push_inbound(vec![
        inbound(1, r#"{"id":1}"#),
        inbound(2, r#"{"id":2,"secret":"x"}"#),
        inbound(3, r#"{"id":3}"#),
    ]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || {
            fx.driver.acked().len() + fx.driver.rejected().len() == 3
        })
        .await
    );
    assert_eq!(fx.driver.rejected(), vec![AckToken(2)]);
    assert_eq!(fx.driver.acked(), vec![AckToken(1), AckToken(3)]);
    // The route says it refused one: counted, and the last error names it.
    assert_eq!(stats.rejected.load(Ordering::Relaxed), 1);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 0);
    let last = stats.last_error().expect("a rejection is the last error");
    assert_eq!(last.code, "bridge_rejected");
    let stored = fx.read_all("t.in6");
    assert_eq!(
        stored.iter().map(|r| r.2.as_str()).collect::<Vec<_>>(),
        [r#"{"id":1}"#, r#"{"id":3}"#]
    );
    let dlq = fx.read_all(&dlq_topic_name("t.in6"));
    assert_eq!(dlq.len(), 1);
    assert!(dlq[0]
        .3
        .iter()
        .any(|(k, v)| k.contains("reason") && v == "bridge_rejected"));
    // From outside, from this bridge and route, and why.
    assert_eq!(
        header(&dlq[0], "dlq.bridge_reason").as_deref(),
        Some("field_policy")
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge").as_deref(),
        Some(fx.row.name.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_id").as_deref(),
        Some(fx.row.bridge_id.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_route").as_deref(),
        Some(fx.routes[0].route_id.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_direction").as_deref(),
        Some("in")
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

// ---------------------------------------------------------------------------
// supervisor
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bridge_of_another_environment_never_pumps() {
    let fx = Fixture::new(&[("t.env", 1)], vec![RouteSpec::out("t.env")], true);
    let other =
        if fx.svc.node_environment() == tentaflow_protocol::environment::NodeEnvironment::Prod {
            "dev"
        } else {
            "prod"
        };
    {
        let conn = fx.db.write().expect("db");
        conn.execute("UPDATE bus_bridges SET environment = ?1", [other])
            .expect("set environment");
    }
    fx.publish("t.env", Some(0), &["x"]);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    assert_eq!(sup.snapshots()[0].1.state, BridgeState::EnvironmentMismatch);
    assert!(fx.driver.sent().is_empty());
    sup.close(Duration::from_secs(1)).await;
}

// ---------------------------------------------------------------------------
// engine pieces
// ---------------------------------------------------------------------------

fn set_secret(fx: &Fixture, value: &str) {
    let cipher = crate::crypto::SettingsCipher::new(&[7u8; 32]);
    super::store::secret_set(
        &fx.db,
        &cipher,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        SECRET_NAME,
        super::model::BridgeSecret::new(value.to_string()),
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("secret");
}

fn count(fx: &Fixture, sql: &str) -> i64 {
    fx.db
        .read()
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn local_count(fx: &Fixture, sql: &str) -> i64 {
    fx.svc
        .local_db()
        .read()
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

#[test]
fn purging_an_org_removes_the_bridge_its_key_rules_secrets_groups_and_history() {
    let _registry = super::test_support::registry_guard();
    let fx = Fixture::new(&[("t.purge", 1)], vec![RouteSpec::out("t.purge")], false);
    set_secret(&fx, "s3cret-value");
    write_rule(&fx, "t.purge");
    // The route's consumer group exists (its first open creates it) ...
    fx.committed(0, "t.purge", 0);
    let group = super::pump::out_group(fx.key_uid(), &fx.routes[0].route_id);
    assert_eq!(
        local_count(
            &fx,
            &format!("SELECT COUNT(*) FROM bus_groups WHERE group_id = '{group}'")
        ),
        1
    );
    // ... and this node has history of the bridge.
    super::status::write_state(
        fx.svc.local_db(),
        &fx.row.bridge_id,
        &fx.routes[0].route_id,
        Some(1),
        None,
    )
    .expect("history");
    let rules = format!(
        "SELECT COUNT(*) FROM bus_field_policies WHERE subject_id = '{}'",
        fx.key_uid()
    );
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridges"), 1);
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridge_secrets"), 1);
    assert_eq!(count(&fx, &rules), 1);

    let report = fx.svc.purge_org(ORG).expect("purge");
    assert_eq!(report.bridges_deleted, 1);
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridges"), 0);
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridge_secrets"), 0);
    assert_eq!(count(&fx, &rules), 0, "the key's own rules go with it");
    assert_eq!(
        count(
            &fx,
            &format!(
                "SELECT COUNT(*) FROM api_keys WHERE uid = '{}'",
                fx.key_uid()
            )
        ),
        0,
        "the bridge's key goes with it"
    );
    assert_eq!(
        local_count(
            &fx,
            &format!("SELECT COUNT(*) FROM bus_groups WHERE group_id = '{group}'")
        ),
        0,
        "the route's group goes with the org's groups"
    );
    assert_eq!(
        local_count(&fx, "SELECT COUNT(*) FROM bus_bridge_state"),
        0,
        "this node's history of the bridge goes too"
    );
}

const SECRET_NAME: &str = "password";

fn write_rule(fx: &Fixture, topic: &str) {
    crate::bus::field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        topic,
        "api_key",
        fx.key_uid(),
        crate::bus::field_policies::Direction::Write,
        &BTreeSet::from(["id".to_string()]),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        crate::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("write rule");
}

// ---------------------------------------------------------------------------
// shared connection, draining, replication gate, restarts (review round)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_secret_reaches_a_snapshot_the_status_topic_or_a_driver_spec_debug() {
    let fx = Fixture::new(
        &[("t.nosecret", 1)],
        vec![RouteSpec::out("t.nosecret")],
        true,
    );
    const SECRET: &str = "S3CRET-PASSWORD-9d41";
    set_secret(&fx, SECRET);
    fx.factory.fail_connects(
        DriverError::transient("connect", "the broker refused the connection"),
        3,
    );
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let route = fx.routes[0].route_id.clone();
    assert!(
        eventually(WAIT, || {
            sup.stats_of(&route)
                .is_some_and(|s| s.errors.load(Ordering::Relaxed) >= 1)
        })
        .await
    );
    sup.publish_status_once().await;
    fx.svc
        .local_partition(
            &super::test_support::system_ctx(),
            crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME,
            0,
        )
        .expect("status partition")
        .open_leader_writes();
    sup.publish_status_once().await;

    let snapshots = serde_json::to_string(&sup.snapshots()).expect("json");
    assert!(!snapshots.contains(SECRET));
    let topic: String = fx
        .read_all(crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME)
        .into_iter()
        .map(|r| r.2)
        .collect();
    assert!(!topic.is_empty() && !topic.contains(SECRET));
    let spec = super::driver::DriverSpec {
        kind: super::model::BridgeKind::Mqtt,
        instance_id: fx.row.instance_id.clone(),
        bridge_id: fx.row.bridge_id.clone(),
        endpoint: Default::default(),
        auth: Default::default(),
        limits: Default::default(),
        tls: None,
        secrets: std::collections::BTreeMap::from([(
            "password".to_string(),
            super::model::BridgeSecret::new(SECRET.to_string()),
        )]),
        addresses: Vec::new(),
    };
    assert!(!format!("{spec:?}").contains(SECRET));
    sup.close(Duration::from_secs(1)).await;
}

#[test]
fn a_host_is_never_quoted_in_an_error() {
    let endpoint = |hosts: serde_json::Value| {
        serde_json::json!({ "hosts": hosts })
            .as_object()
            .unwrap()
            .clone()
    };
    for hosts in [
        serde_json::json!(["secret-host-name:notaport"]),
        serde_json::json!(["secret-host-name"]),
        serde_json::json!(["[secret-host-name"]),
        serde_json::json!([42]),
    ] {
        let err = super::supervisor::parse_hosts(&endpoint(hosts)).unwrap_err();
        assert!(!err.contains("secret-host-name"), "{err}");
    }
    assert_eq!(
        super::supervisor::parse_hosts(&endpoint(serde_json::json!(["broker.example:9093"])))
            .unwrap(),
        vec![("broker.example".to_string(), 9093)]
    );
}

// ---------------------------------------------------------------------------
// out pump: budget, led set, read projection
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_read_rule_of_the_bridge_key_hides_fields_from_what_the_driver_gets() {
    let fx = Fixture::new(&[("t.proj", 1)], vec![RouteSpec::out("t.proj")], true);
    crate::bus::field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "t.proj",
        "api_key",
        fx.key_uid(),
        crate::bus::field_policies::Direction::Read,
        &BTreeSet::from(["id".to_string()]),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        crate::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("read rule");
    fx.publish(
        "t.proj",
        Some(0),
        &[r#"{"id":7,"diagnosis":"confidential"}"#],
    );
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    let sent = payloads(&fx.driver.sent());
    assert!(sent[0].contains("\"id\""), "{}", sent[0]);
    assert!(!sent[0].contains("confidential"), "{}", sent[0]);
    assert!(!sent[0].contains("diagnosis"), "{}", sent[0]);

    cancel.cancel();
    task.await.expect("pump ends");
}
