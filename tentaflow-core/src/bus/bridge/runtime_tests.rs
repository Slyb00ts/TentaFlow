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
use crate::bus::{PublishRecord, RecordFate, RejectMode};

use super::driver::mock::SendScript;
use super::driver::{AckToken, DriverError, InMessage};
use super::mapping::{HOPS_HEADER, ORIGIN_HEADER};
use super::status::BridgeState;
use super::supervisor::{BridgeSupervisor, SupervisorConfig};
use super::test_support::{admin_ctx, eventually, Fixture, Roles, RouteSpec, INSTANCE, ORG};
use super::{pump_in, pump_out};

const WAIT: Duration = Duration::from_secs(10);

fn origin() -> crate::bus::dlq::BridgeDlqOrigin {
    crate::bus::dlq::BridgeDlqOrigin {
        bridge_id: "b-1".to_string(),
        bridge: "mqtt-szpital".to_string(),
        route_id: "r-1".to_string(),
        direction: "in",
        external: "lab/odczyty/#".to_string(),
    }
}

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
        stream: None,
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

/// The traffic of a route is counted under its topic too: who may see it is
/// decided by the topic it went through, and a route moved to another topic
/// (which restarts its pump) starts a new key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_traffic_of_a_route_is_counted_under_its_topic() {
    let fx = Fixture::new(&[("t.counted", 1)], vec![RouteSpec::out("t.counted")], true);
    let env = fx.pump_env(0, fx.connection());
    let cell = env.traffic_cell(crate::metrics::traffic::TrafficKind::BridgeOut);
    let keyed = crate::metrics::traffic::recorder().cell(
        crate::metrics::traffic::TrafficKind::BridgeOut,
        INSTANCE,
        ORG,
        &crate::metrics::traffic::subject(&[
            &fx.row.bridge_id,
            &fx.routes[0].route_id,
            "t.counted",
        ]),
    );
    assert!(std::sync::Arc::ptr_eq(&cell, &keyed));
}

/// The live status of the other nodes' bridges is incomplete when the
/// membership of the instance cannot be read: not an empty cluster, and not
/// kept for the next read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bridge_status_of_the_peers_is_incomplete_without_the_membership() {
    let fx = Fixture::new(&[("t.members", 1)], vec![RouteSpec::out("t.members")], true);
    let roles = fx.roles.clone().expect("a coordinator");
    roles.fail_assignments(true);
    let (svc, db) = (fx.svc.clone(), fx.db.clone());
    let unknown = tokio::task::spawn_blocking(move || svc.peer_bridge_snapshots(&db, ORG))
        .await
        .unwrap();
    assert_eq!(unknown.missing.len(), 1);
    assert_eq!(unknown.missing[0].reason, "membership_unknown");
    roles.fail_assignments(false);
    let (svc, db) = (fx.svc.clone(), fx.db.clone());
    let known = tokio::task::spawn_blocking(move || svc.peer_bridge_snapshots(&db, ORG))
        .await
        .unwrap();
    assert!(known.missing.is_empty(), "{:?}", known.missing);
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

/// Nothing is read while the external system cannot be reached, yet the
/// backlog of the route must follow the topic: the status and the exporter
/// showed 0 through a whole database outage (TB-05 O-1).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_backlog_of_a_route_follows_the_topic_while_the_external_system_is_down() {
    let fx = Fixture::new(&[("t.down", 1)], vec![RouteSpec::out("t.down")], true);
    fx.factory
        .fail_connects(DriverError::transient("connection_refused", "down"), 10_000);
    fx.publish("t.down", Some(0), &["m0", "m1", "m2"]);
    let env = fx.pump_env(0, fx.connection());
    let (cancel, stats) = (env.cancel.clone(), env.stats.clone());
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || stats.lag.load(Ordering::Relaxed) == 3).await);
    fx.publish("t.down", Some(0), &["m3", "m4"]);
    assert!(eventually(WAIT, || stats.lag.load(Ordering::Relaxed) == 5).await);
    assert_eq!(stats.state().0, BridgeState::Reconnecting);
    assert!(fx.driver.sent().is_empty());

    cancel.cancel();
    task.await.expect("pump ends");
}

/// The next batch is fetched and mapped while this one is sent, but never sent
/// before it is settled: a record that stops its partition in the first batch
/// is retried before anything of the prepared second batch goes out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_record_of_the_first_batch_is_retried_before_the_prepared_batch_is_sent() {
    use super::driver::SendOutcome;

    let fx = Fixture::new(&[("t.order", 1)], vec![RouteSpec::out("t.order")], true);
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Delivered,
        SendOutcome::Transient("broker_restarting".to_string()),
    ]));
    fx.publish("t.order", Some(0), &["m0", "m1", "m2", "m3", "m4", "m5"]);
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_batch_msgs = 2;
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 6).await);
    assert_eq!(
        payloads(&fx.driver.sent()),
        ["m0", "m1", "m2", "m3", "m4", "m5"]
    );
    assert!(eventually(WAIT, || fx.committed(0, "t.order", 0) == 6).await);

    cancel.cancel();
    task.await.expect("pump ends");
}

/// A permanent refusal that the dead-letter policy answers with "try again"
/// stops the walk like a transient one: the batch prepared behind it is
/// dropped with the consumer, and the refused record is sent before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_record_that_is_retried_goes_out_before_the_prepared_batch() {
    use super::driver::SendOutcome;

    let fx = Fixture::new(&[("t.refuse", 1)], vec![RouteSpec::out("t.refuse")], true);
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Delivered,
        SendOutcome::Permanent("rejected by the peer".to_string()),
    ]));
    fx.publish("t.refuse", Some(0), &["m0", "m1", "m2", "m3"]);
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_batch_msgs = 2;
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.refuse", 0) == 4).await);
    assert_eq!(payloads(&fx.driver.sent()), ["m0", "m1", "m2", "m3"]);

    cancel.cancel();
    task.await.expect("pump ends");
}

/// The batch prepared while the first one is sent was fetched under the
/// authorization of that moment. When the connection is lost and the group is
/// paused before the pump gets it back, that batch must not be sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_prepared_before_the_connection_dropped_is_not_sent_after_a_pause() {
    let fx = Fixture::new(&[("t.stale", 1)], vec![RouteSpec::out("t.stale")], true);
    let gate = std::sync::Arc::new(tokio::sync::Notify::new());
    fx.driver.script_send(SendScript::Hold(gate.clone()));
    fx.publish("t.stale", Some(0), &["m0", "m1", "m2", "m3"]);
    let conn = fx.connection();
    let mut env = fx.pump_env(0, conn.clone());
    env.limits.max_batch_msgs = 2;
    let (cancel, stats, group) = (env.cancel.clone(), env.stats.clone(), env.group());
    let task = tokio::spawn(pump_out::run(env));

    // The first batch waits in the driver; the second is fetched and mapped,
    // and the status counts the bytes of both (4 + 4).
    assert!(eventually(WAIT, || stats.inflight_bytes.load(Ordering::Relaxed) == 8).await);
    fx.factory
        .fail_connects(DriverError::transient("connection_refused", "down"), 3);
    conn.close().await;
    fx.svc
        .pause_group(&admin_ctx(), &group, "t.stale")
        .expect("pause");
    gate.notify_one();

    assert!(eventually(WAIT, || stats.state().0 == BridgeState::PausedByAdmin).await);
    assert!(fx.factory.connects() >= 4, "the pump reconnected");
    assert_eq!(payloads(&fx.driver.sent()), ["m0", "m1"]);
    assert_eq!(stats.inflight_bytes.load(Ordering::Relaxed), 0);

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
            seq: None,
        },
        PublishRecord {
            key: None,
            headers: Vec::new(),
            payload: Bytes::from_static(b"fresh"),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
            seq: None,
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

fn streamed(n: u64, producer: &str, epoch: u32, seq: u64) -> InMessage {
    InMessage {
        stream: Some(super::driver::StreamSeq {
            producer_id: producer.into(),
            epoch,
            seq,
        }),
        ..inbound(n, &format!("{producer}#{seq}"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_writes_each_message_of_a_replayed_stream_once_and_drops_a_fenced_epoch() {
    let fx = Fixture::new(&[("t.in7", 1)], vec![RouteSpec::inbound("t.in7")], true);
    let mut token = 0;
    let mut run = |producer: &str, epoch: u32, seqs: std::ops::Range<u64>| -> Vec<InMessage> {
        seqs.map(|seq| {
            token += 1;
            streamed(token, producer, epoch, seq)
        })
        .collect()
    };
    // Two partitions of the source arrive interleaved in runs, then the pump
    // restarts from a position behind what it wrote: it gets the tail again.
    let mut first = run("p0", 1, 0..3);
    first.extend(run("p1", 1, 0..3));
    first.extend(run("p0", 1, 3..6));
    let mut replay = run("p0", 1, 2..8);
    replay.extend(run("p1", 1, 1..4));
    // A position that was moved: epoch 2 starts over, and what is still in
    // flight of epoch 1 is stale.
    let mut moved = run("p0", 2, 0..2);
    moved.extend(run("p0", 1, 8..10));
    let total = (first.len() + replay.len() + moved.len()) as u64;
    fx.driver.push_inbound(first);
    fx.driver.push_inbound(replay);
    fx.driver.push_inbound(moved);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.acked().len() as u64 == total).await);
    let mut stored: Vec<String> = fx.read_all("t.in7").into_iter().map(|r| r.2).collect();
    stored.sort();
    let mut expected: Vec<String> = (0..8)
        .map(|n| format!("p0#{n}"))
        .chain((0..4).map(|n| format!("p1#{n}")))
        .chain((0..2).map(|n| format!("p0#{n}")))
        .collect();
    expected.sort();
    assert_eq!(
        stored, expected,
        "each message once, the rewind written again"
    );
    assert_eq!(stats.fenced.load(Ordering::Relaxed), 2);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 0);
    assert!(fx.driver.rejected().is_empty());

    cancel.cancel();
    task.await.expect("pump ends");
}

/// The pump receives the next batch while it writes this one, but never writes
/// or acknowledges it before the one ahead of it: a batch whose write failed
/// is tried again first, and the source hears of the messages in the order it
/// sent them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_prepares_the_next_batch_yet_acknowledges_in_order_after_a_failed_write() {
    let fx = Fixture::new(&[("t.in9", 1)], vec![RouteSpec::inbound("t.in9")], true);
    let roles = fx.roles.clone().expect("roles");
    fx.driver.set_receive_ahead(true);
    roles.fail_writes(true);
    // Two streams interleaved, in batches of two.
    fx.driver.push_inbound(vec![
        streamed(1, "p0", 1, 0),
        streamed(2, "p1", 1, 0),
        streamed(3, "p0", 1, 1),
        streamed(4, "p1", 1, 1),
        streamed(5, "p0", 1, 2),
        streamed(6, "p1", 1, 2),
    ]);
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_batch_msgs = 2;
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    // The second batch is in hand while the first cannot be written.
    assert!(eventually(WAIT, || fx.driver.receive_calls() >= 2).await);
    assert!(
        fx.driver.acked().is_empty(),
        "nothing is acknowledged unwritten"
    );
    assert!(fx.read_all("t.in9").is_empty());

    roles.fail_writes(false);
    assert!(eventually(WAIT, || fx.driver.acked().len() == 6).await);
    assert_eq!(
        fx.driver.acked(),
        (1..=6).map(AckToken).collect::<Vec<_>>(),
        "acknowledged in the order received"
    );
    let stored: Vec<String> = fx.read_all("t.in9").into_iter().map(|r| r.2).collect();
    let of = |producer: &str| -> Vec<String> {
        stored
            .iter()
            .filter(|p| p.starts_with(producer))
            .cloned()
            .collect()
    };
    assert_eq!(
        of("p0"),
        ["p0#0", "p0#1", "p0#2"],
        "a stream keeps its order"
    );
    assert_eq!(of("p1"), ["p1#0", "p1#1", "p1#2"]);
    assert_eq!(stored.len(), 6, "each message written once");

    cancel.cancel();
    task.await.expect("pump ends");
}

/// A key that the topic routes to `partition` of `partitions`.
fn key_for(partition: u32, partitions: u32) -> Bytes {
    (0..)
        .map(|n| Bytes::from(format!("k{n}")))
        .find(|key| crate::bus::partition_for_key(key, partitions) == partition)
        .expect("a key exists")
}

fn keyed(n: u64, producer: &str, seq: u64, key: &Bytes, payload: &str) -> InMessage {
    InMessage {
        key: Some(key.clone()),
        payload: Bytes::from(payload.to_string()),
        ..streamed(n, producer, 1, seq)
    }
}

/// One producer's write fails while another's is written and a third holds a
/// message the topic refuses: the refused one is quarantined once, when the
/// batch is repeated, not once per attempt, and the producer that was written
/// is skipped by its marks, not counted twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_quarantines_a_refused_message_once_when_another_producer_fails_in_the_batch() {
    let fx = Fixture::new(&[("t.in10", 2)], vec![RouteSpec::inbound("t.in10")], true);
    let roles = fx.roles.clone().expect("roles");
    write_rule(&fx, "t.in10");
    roles.fail_partition(Some(("t.in10", 0)));
    let (to_failing, to_working) = (key_for(0, 2), key_for(1, 2));
    let good = r#"{"id":2}"#;
    fx.driver.push_inbound(vec![
        keyed(1, "p0", 0, &to_failing, r#"{"id":1}"#),
        keyed(2, "p1", 0, &to_working, good),
        keyed(3, "p2", 0, &to_working, r#"{"id":3,"secret":"x"}"#),
    ]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    // The producer that can be written is, and the batch keeps repeating
    // without a dead letter behind the failure.
    assert!(eventually(WAIT, || fx.read_all("t.in10").len() == 1).await);
    assert!(eventually(WAIT, || stats.errors.load(Ordering::Relaxed) >= 2).await);
    assert!(fx.driver.acked().is_empty() && fx.driver.rejected().is_empty());
    // The producer that was written does not wipe the fault of the one that was
    // not.
    assert_eq!(stats.last_error().expect("a fault").code, "publish");
    assert!(fx.read_all(&dlq_topic_name("t.in10")).is_empty());

    roles.fail_partition(None);
    assert!(
        eventually(WAIT, || {
            fx.driver.acked().len() + fx.driver.rejected().len() == 3
        })
        .await
    );
    assert_eq!(fx.driver.acked(), vec![AckToken(1), AckToken(2)]);
    assert_eq!(fx.driver.rejected(), vec![AckToken(3)]);
    assert_eq!(fx.read_all("t.in10").len(), 2, "each message once");
    assert_eq!(fx.read_all(&dlq_topic_name("t.in10")).len(), 1);
    assert_eq!(stats.rejected.load(Ordering::Relaxed), 1);
    assert_eq!(stats.msgs.load(Ordering::Relaxed), 2);
    assert_eq!(
        stats.bytes.load(Ordering::Relaxed),
        (r#"{"id":1}"#.len() + good.len()) as u64
    );
    // What the first pass wrote is not published again by the repeats: no
    // quota charged twice and no repeat of our own write counted.
    assert_eq!(stats.deduplicated.load(Ordering::Relaxed), 0);
    assert_eq!(stats.fenced.load(Ordering::Relaxed), 0);

    cancel.cancel();
    task.await.expect("pump ends");
}

/// Two producers write a record with the same idempotency key in one batch:
/// the topic keeps one of them, whichever lane would have been first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_keeps_one_record_per_idempotency_key_across_the_producers_of_a_batch() {
    let fx = Fixture::new(&[], vec![RouteSpec::inbound("t.in11")], true);
    let admin = admin_ctx();
    fx.svc
        .create_topic(
            &admin,
            "t.in11",
            crate::bus::topics::TopicOptions {
                partitions: Some(1),
                idempotency_key: Some("key".to_string()),
                ..Default::default()
            },
        )
        .expect("topic");
    fx.svc
        .local_partition(&admin, "t.in11", 0)
        .expect("partition")
        .open_leader_writes();
    let (same, other) = (Bytes::from("same"), Bytes::from("other"));
    fx.driver.push_inbound(vec![
        keyed(1, "p0", 0, &same, "from p0"),
        keyed(2, "p1", 0, &same, "from p1"),
        keyed(3, "p0", 1, &other, "second of p0"),
        keyed(4, "p1", 1, &same, "again from p1"),
    ]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.acked().len() == 4).await);
    let stored: Vec<String> = fx.read_all("t.in11").into_iter().map(|r| r.2).collect();
    assert_eq!(stored, ["from p0", "second of p0"]);
    assert_eq!(stats.deduplicated.load(Ordering::Relaxed), 2);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 0);

    cancel.cancel();
    task.await.expect("pump ends");
}

/// The lead is lost while a batch is written, with the next one already
/// received: nothing is acknowledged, the route is given back and no receive of
/// the prepared batch opens its session again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_leaves_no_session_open_when_the_lead_is_lost_during_a_write_with_a_batch_prepared()
{
    let fx = Fixture::new(&[("t.in12", 1)], vec![RouteSpec::inbound("t.in12")], true);
    let roles = fx.roles.clone().expect("roles");
    fx.driver.set_receive_ahead(true);
    fx.driver.push_inbound(
        (1..=6)
            .map(|n| streamed(n, "p0", 1, n - 1))
            .collect::<Vec<_>>(),
    );
    let flipped = roles.clone();
    roles.once_during_write(move || flipped.set("t.in12", 0, Roles::follower(2)));
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_batch_msgs = 2;
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || fx.driver.receive_calls() >= 2
            && fx.driver.released() >= 1)
        .await
    );
    assert!(eventually(WAIT, || !fx.driver.session_open()).await);
    let calls = fx.driver.receive_calls();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!fx.driver.session_open(), "the session stays given back");
    assert_eq!(fx.driver.receive_calls(), calls, "nothing is received");
    assert!(
        fx.driver.acked().is_empty(),
        "the lost lead acknowledges nothing"
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

/// The topic says a stream is at a newer epoch, the cursor of the route says
/// it is not: nothing is acknowledged for the stale messages and the route
/// shows `epoch_regressed` instead of dropping them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_keeps_the_messages_of_an_epoch_the_cursor_does_not_know_and_reports_it() {
    let fx = Fixture::new(&[("t.in8", 1)], vec![RouteSpec::inbound("t.in8")], true);
    fx.driver.set_epoch_moved(false);
    fx.driver.push_inbound(vec![streamed(1, "p0", 2, 0)]);
    fx.driver.push_inbound(vec![streamed(2, "p0", 1, 5)]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || {
            stats
                .last_error()
                .is_some_and(|e| e.code == "epoch_regressed")
        })
        .await
    );
    assert_eq!(fx.driver.acked(), vec![AckToken(1)]);
    assert_eq!(
        fx.read_all("t.in8").len(),
        1,
        "the stale message was not written"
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

/// The bridge row replicates to the other nodes before its secrets do: a node
/// that has the bridge and not yet its password waits for it, and says a
/// login refusal only once the wait is over or the password was cleared.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_that_has_not_reached_this_node_yet_is_awaited_not_refused() {
    let fx = Fixture::new(&[("t.login", 1)], vec![RouteSpec::out("t.login")], true);
    let set_row = |sql: &str| {
        let conn = fx.db.write().expect("db");
        conn.execute(sql, []).expect("update bridge");
    };
    set_row(r#"UPDATE bus_bridges SET auth_json = '{"username":"u"}'"#);
    let detail_of = |sup: &BridgeSupervisor| {
        let (_, snapshot) = sup.snapshots().remove(0);
        (snapshot.state, snapshot.detail.unwrap_or_default())
    };

    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let (state, detail) = detail_of(&sup);
    assert_eq!(state, BridgeState::Idle);
    assert_eq!(detail, "~secret_awaited secret=password");
    assert!(sup.running_pumps().is_empty());
    sup.close(Duration::from_secs(1)).await;

    let no_wait = SupervisorConfig {
        secret_wait: Duration::ZERO,
        ..super::test_support::fast_supervisor_config()
    };
    let sup = fx.supervisor_with(no_wait);
    sup.reconcile_once().await;
    let (state, detail) = detail_of(&sup);
    assert_eq!(state, BridgeState::AccessRefused);
    assert_eq!(detail, "~secret_missing secret=password");
    sup.close(Duration::from_secs(1)).await;

    // A bridge left unchanged for longer than the wait (a node restarted
    // long after the bridge was saved) has nothing to wait for.
    set_row("UPDATE bus_bridges SET updated_at_ms = 0");
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert_eq!(detail_of(&sup).0, BridgeState::AccessRefused);
    sup.close(Duration::from_secs(1)).await;

    // A cleared password is known here: it is missing at once, however
    // recent the change of the bridge.
    set_row("UPDATE bus_bridges SET updated_at_ms = CAST(strftime('%s','now') AS INTEGER) * 1000");
    super::store::secret_clear(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        "password",
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("clear");
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let (state, detail) = detail_of(&sup);
    assert_eq!(state, BridgeState::AccessRefused);
    assert_eq!(detail, "~secret_missing secret=password");
    sup.close(Duration::from_secs(1)).await;
}

/// A bridge row stamped by a writer whose clock runs ahead of this node's
/// waits no longer than `secret_wait` from when this supervisor first saw it
/// wait, and a password that arrives during the wait starts the bridge on the
/// same supervisor (TB-05 O-10).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_password_wait_ends_by_the_local_clock_or_when_the_password_arrives() {
    let fx = Fixture::new(&[("t.login", 1)], vec![RouteSpec::out("t.login")], true);
    let set_row = |sql: &str| {
        let conn = fx.db.write().expect("db");
        conn.execute(sql, []).expect("update bridge");
    };
    set_row(r#"UPDATE bus_bridges SET auth_json = '{"username":"u"}'"#);
    let detail_of = |sup: &BridgeSupervisor| {
        let (_, snapshot) = sup.snapshots().remove(0);
        (snapshot.state, snapshot.detail.unwrap_or_default())
    };

    // Changed "ten minutes from now" by this node's clock.
    set_row(
        "UPDATE bus_bridges SET updated_at_ms = CAST(strftime('%s','now') AS INTEGER) * 1000 + 600000",
    );
    let short = SupervisorConfig {
        secret_wait: Duration::from_millis(300),
        ..super::test_support::fast_supervisor_config()
    };
    let sup = fx.supervisor_with(short);
    sup.reconcile_once().await;
    assert_eq!(detail_of(&sup).0, BridgeState::Idle);
    tokio::time::sleep(Duration::from_millis(400)).await;
    sup.reconcile_once().await;
    let (state, detail) = detail_of(&sup);
    assert_eq!(state, BridgeState::AccessRefused);
    assert_eq!(detail, "~secret_missing secret=password");
    sup.close(Duration::from_secs(1)).await;

    // The password reaches this node while the bridge waits for it.
    set_row("UPDATE bus_bridges SET updated_at_ms = CAST(strftime('%s','now') AS INTEGER) * 1000");
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert_eq!(detail_of(&sup).0, BridgeState::Idle);
    set_secret(&fx, "S3CRET-PASSWORD-0a17");
    sup.reconcile_once().await;
    assert!(eventually(WAIT, || !sup.running_pumps().is_empty()).await);
    assert_ne!(detail_of(&sup).0, BridgeState::AccessRefused);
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

fn plain(payload: &str) -> PublishRecord {
    PublishRecord {
        key: None,
        headers: Vec::new(),
        payload: Bytes::from(payload.to_string()),
        timestamp_ms: crate::bus::now_ms(),
        schema_id: 0,
        seq: None,
    }
}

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

fn numbered(payload: &str, seq: u64) -> PublishRecord {
    PublishRecord {
        seq: Some(seq),
        ..plain(payload)
    }
}

async fn run_stream(
    fx: &Fixture,
    topic: &str,
    records: Vec<PublishRecord>,
) -> crate::bus::BridgeWrite {
    fx.svc
        .publish_each_quarantining(
            &fx.bridge_ctx(),
            topic,
            records,
            Some(stream_identity()),
            RejectMode::Quarantine,
            &origin(),
        )
        .await
}

fn stream_identity() -> crate::bus::producer::ProducerIdentity {
    crate::bus::producer::ProducerIdentity {
        producer_id: "br:r-1:00ff:0".to_string(),
        epoch: 1,
        base_seq: 10,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replay_through_the_per_record_walk_writes_only_the_records_after_the_mark() {
    let fx = Fixture::new(&[("t.q5", 1)], vec![RouteSpec::inbound("t.q5")], true);
    write_rule(&fx, "t.q5");
    // A violation mid-run sends the walk to one publish per record.
    let first = run_stream(
        &fx,
        "t.q5",
        vec![
            numbered(r#"{"id":10}"#, 10),
            numbered(r#"{"id":11,"extra":true}"#, 11),
            numbered(r#"{"id":12}"#, 12),
        ],
    )
    .await;
    assert!(
        matches!(first.fates[1], RecordFate::Quarantined),
        "{:?}",
        first.fates
    );

    // After a restart the run starts again from the saved position, which is
    // behind the write, and one more record has arrived.
    let replay = run_stream(
        &fx,
        "t.q5",
        vec![
            numbered(r#"{"id":10}"#, 10),
            numbered(r#"{"id":11,"extra":true}"#, 11),
            numbered(r#"{"id":12}"#, 12),
            numbered(r#"{"id":13}"#, 13),
        ],
    )
    .await;
    assert!(
        replay.fates.iter().all(RecordFate::is_resolved),
        "{:?}",
        replay.fates
    );
    assert_eq!(replay.fenced, 0);
    let stored: Vec<String> = fx.read_all("t.q5").into_iter().map(|r| r.2).collect();
    assert_eq!(stored, [r#"{"id":10}"#, r#"{"id":12}"#, r#"{"id":13}"#]);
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
        env: tentaflow_protocol::environment::NodeEnvironment::Dev,
        cursor: None,
        server_tls: None,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fault_the_driver_reports_beside_the_session_keeps_the_session_to_give_back() {
    let fx = Fixture::new(&[("t.fault", 1)], vec![RouteSpec::inbound("t.fault")], true);
    let roles = fx.roles.clone().expect("roles");
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));
    assert!(eventually(WAIT, || fx.driver.receive_calls() >= 2).await);

    // The cursor cannot be written: shown, once, and the pump goes on asking.
    fx.driver.set_route_fault(Some(
        DriverError::transient("cursor_write", "the read position could not be saved").for_route(),
    ));
    assert!(
        eventually(WAIT, || {
            stats.last_error().is_some_and(|e| e.code == "cursor_write")
        })
        .await
    );
    let calls = fx.driver.receive_calls();
    assert!(eventually(WAIT, || fx.driver.receive_calls() > calls + 2).await);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 1, "counted once");
    assert_eq!(fx.driver.released(), 0);

    // The lead goes while the fault stands: the session is still given back.
    roles.set("t.fault", 0, Roles::follower(2));
    assert!(eventually(WAIT, || fx.driver.released() >= 1).await);
    cancel.cancel();
    task.await.expect("pump ends");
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
