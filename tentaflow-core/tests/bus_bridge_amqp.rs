// =============================================================================
// File: tests/bus_bridge_amqp.rs - the AMQP bridge against a real RabbitMQ
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 17.10. Like `bus_bridge_mqtt.rs`, every
// test runs the REAL runtime (`BusService`, `store`, `BridgeSupervisor`) with
// the real AMQP driver; what reaches the broker is read by a raw lapin client
// (`AmqpTap`) and what goes in is written by one (`amqp_feed`), and the broker's
// own state (queues, consumers, connections) comes from its management API.
//
//   scripts/bus-bridge-gates.sh          (starts tests/bridges/docker-compose.yml)
//
// or by hand against any RabbitMQ built from `tests/bridges/rabbitmq`:
//   TENTAFLOW_BRIDGE_TEST_AMQP_URL=amqp://127.0.0.1:19672 \
//   TENTAFLOW_BRIDGE_TEST_AMQP_TLS_URL=amqps://127.0.0.1:19671 \
//   TENTAFLOW_BRIDGE_TEST_AMQP_MGMT_URL=http://127.0.0.1:19675 \
//   TENTAFLOW_BRIDGE_TEST_CERT_DIR=<dir of gen-certs.sh> \
//     cargo test -p tentaflow-core --test bus_bridge_amqp -- --ignored --test-threads=4
//
// Each test makes its own queues, exchanges and topics from a random run id, so
// the tests can share one broker and run side by side.
// =============================================================================

#[path = "bridges/common.rs"]
mod common;

use std::time::Duration;

use bytes::Bytes;
use serde_json::json;

use common::*;
use tentaflow_core::bus::bridge::amqp::AmqpDriverFactory;
use tentaflow_core::bus::bridge::model::{BridgeConfig, BridgeKind, BridgeSecret};
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::test_connection;
use tentaflow_core::bus::PublishRecord;

fn run_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

const WAIT: Duration = Duration::from_secs(60);

/// Records in `topic`, or 0 while the topic does not exist yet (a dead-letter
/// topic is made by the first dead letter).
fn count_of(rig: &Rig, topic: &str) -> u64 {
    match tentaflow_core::bus::topics::get_topic(&rig.db, &rig.instance, &rig.org, topic) {
        Ok(Some(_)) => rig.count(topic),
        _ => 0,
    }
}

/// A direct exchange `ex` with the queue `queue` bound under the key `ok`:
/// a message published with any other key is unroutable.
async fn place(b: &AmqpBrokers, run: &str) -> (String, String) {
    let (exchange, queue) = (format!("tf.ex.{run}"), format!("tf.q.{run}"));
    b.declare_exchange_with_queue(&exchange, "direct", &queue, "ok")
        .await;
    (exchange, queue)
}

fn record(headers: Vec<(&str, Vec<u8>)>, payload: Bytes) -> PublishRecord {
    PublishRecord {
        key: Some(Bytes::from_static(b"k")),
        headers: headers
            .into_iter()
            .map(|(k, v)| (k.to_string(), Bytes::from(v)))
            .collect(),
        payload,
        timestamp_ms: now_ms(),
        schema_id: 0,
        seq: None,
    }
}

/// The state a route settles in when it cannot work, as the runtime shows it.
async fn error_of(
    sup: &tentaflow_core::bus::bridge::supervisor::BridgeSupervisor,
    bridge: &Bridge,
    index: usize,
    code: &str,
    within: Duration,
) -> Option<BridgeState> {
    let got = wait_until(within, || {
        route_error_code(sup, bridge, index).as_deref() == Some(code)
    })
    .await;
    assert!(
        got,
        "no error with code {code} on route {index} in {within:?}: {:?}",
        snapshot_of(sup, bridge)
    );
    route_state(sup, bridge, index)
}

// ---------------------------------------------------------------------------
// Out
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn out_keeps_order_ids_headers_and_persistence_on_the_wire() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("aout.{run}");
    rig.topic(&topic, 2);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;

    let bridge = rig.create_bridge(BridgeDef::amqp(&format!("ao-{run}"), &b, &b.plain).route(
        RouteDef::amqp_out(&topic, &exchange, "ok").mapping(json!({
            "content_type": {"fixed": "application/octet-stream"},
            "headers": {"extra": {"app-key": {"cel": "key"}}},
        })),
    ));
    rig.set_enabled(&bridge, true);
    for p in 0..2 {
        rig.publish_seq(&topic, p, 0..500, 1024, &[("app-trace", "gate")], true);
    }
    // One record with a header of bytes that are no text at all.
    rig.publish_raw(
        &topic,
        Some(0),
        vec![record(
            vec![
                ("x-bin", vec![0, 255, 1, 0x80, 0]),
                ("correlation-id", b"corr-out-1".to_vec()),
            ],
            payload(0, 500, 64),
        )],
    );
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(1001, WAIT).await,
        "out: {} of 1001 messages reached the broker; {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let wires = tap.wires();
    assert_eq!(wires.len(), 1001, "no duplicates without a fault");

    let instance8 = rig.instance.rsplit('-').next().unwrap()[..8].to_string();
    let mut message_ids = std::collections::BTreeSet::new();
    for w in &wires {
        assert_eq!(w.exchange, exchange);
        assert_eq!(w.routing_key, "ok");
        assert_eq!(w.delivery_mode, Some(2), "persistent");
        assert_eq!(w.content_type.as_deref(), Some("application/octet-stream"));
        let id = w.message_id.clone().expect("message_id");
        assert!(id.starts_with(&format!("{instance8}/{topic}/")), "{id}");
        assert_eq!(
            w.header_text("tf-msg-id").as_deref(),
            Some(id.as_str()),
            "the id travels as a header too"
        );
        message_ids.insert(id);
        if w.header("x-bin").is_none() {
            assert_eq!(w.header_text("app-trace").as_deref(), Some("gate"));
            let (p, seq) = parse_id(&w.payload).expect("payload id");
            assert_eq!(
                w.header_text("app-key").as_deref(),
                Some(format!("key-{p}-{seq}").as_str()),
                "the key travels in the header the mapping names"
            );
        }
    }
    assert_eq!(message_ids.len(), 1001, "one id per message");
    let binary: Vec<_> = wires
        .iter()
        .filter(|w| w.header("x-bin").is_some())
        .collect();
    assert_eq!(binary.len(), 1);
    assert_eq!(
        binary[0].header("x-bin"),
        Some(&[0u8, 255, 1, 0x80, 0][..]),
        "header bytes are carried as they are"
    );
    assert_eq!(
        binary[0].correlation_id.as_deref(),
        Some("corr-out-1"),
        "the correlation id of the record is the correlation_id property"
    );

    let ids: Vec<_> = wires
        .iter()
        .filter(|w| w.header("x-bin").is_none())
        .filter_map(|w| parse_id(&w.payload))
        .collect();
    let q = quality(&ids, 2, 500);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(q.duplicates, 0);
    assert_eq!(q.order_violations, 0, "order per partition");
    assert_eq!(
        snapshot_of(&sup, &bridge).unwrap().protocol.as_deref(),
        Some("amqp 0-9-1")
    );
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_routing_key_from_a_cel_destination_overrides_the_routes_own() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("adest.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    // The route's own key is unroutable: only the destination can deliver.
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("ad-{run}"), &b, &b.plain).route(
            RouteDef::amqp_out(&topic, &exchange, "nowhere")
                .mapping(json!({"destination": {"cel": "headers[\"rk\"]"}})),
        ),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_raw(
        &topic,
        Some(0),
        (0..20)
            .map(|i| record(vec![("rk", b"ok".to_vec())], payload(0, i, 64)))
            .collect(),
    );
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(20, WAIT).await,
        "{} of 20: {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    assert!(tap.wires().iter().all(|w| w.routing_key == "ok"));
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn in_a_batch_of_1000_exactly_the_unroutable_ones_are_dead_lettered() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("aret.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("ar-{run}"), &b, &b.plain).route(
            RouteDef::amqp_out(&topic, &exchange, "ok")
                .mapping(json!({"destination": {"cel": "headers[\"rk\"]"}})),
        ),
    );
    rig.set_enabled(&bridge, true);
    // Every 7th message has a routing key no queue is bound to: the broker
    // returns it (mandatory) and the confirm that carries the return is not
    // necessarily its own.
    rig.publish_raw(
        &topic,
        Some(0),
        (0..1000u64)
            .map(|i| {
                let key: &[u8] = if i % 7 == 0 { b"nobody" } else { b"ok" };
                record(vec![("rk", key.to_vec())], payload(0, i, 256))
            })
            .collect(),
    );
    let unroutable: Vec<u64> = (0..1000).filter(|i| i % 7 == 0).collect();
    assert_eq!(unroutable.len(), 143);
    let routable = 1000 - unroutable.len();
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    let sup = rig.supervisor();
    assert!(
        wait_until(WAIT, || {
            tap.len() >= routable && count_of(&rig, &dlq) >= unroutable.len() as u64
        })
        .await,
        "queue {} of {routable}, dead letters {} of {}: {:?}",
        tap.len(),
        count_of(&rig, &dlq),
        unroutable.len(),
        snapshot_of(&sup, &bridge)
    );
    // A quiet second: anything that would still arrive (a repeat, a late dead
    // letter) shows up before the exact counts are taken.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        count_of(&rig, &dlq),
        unroutable.len() as u64,
        "exactly one dead letter per unroutable message: {:?}",
        snapshot_of(&sup, &bridge)
    );
    let seen: Vec<u64> = tap.ids().into_iter().map(|(_, seq)| seq).collect();
    // The pump remembers what the broker already took behind a record that
    // stopped the walk, so a retry round offers only the stuck one: every
    // routable message reaches the queue exactly once, and in order.
    assert_eq!(
        seen.len(),
        routable,
        "{:?} dead letters {}",
        snapshot_of(&sup, &bridge),
        count_of(&rig, &dlq)
    );
    let mut first_seen = std::collections::BTreeSet::new();
    let first_occurrences: Vec<u64> = seen
        .iter()
        .copied()
        .filter(|s| first_seen.insert(*s))
        .collect();
    assert_eq!(first_occurrences.len(), routable, "no repeats");
    assert!(
        first_occurrences.windows(2).all(|w| w[0] < w[1]),
        "the first occurrences are in the order they were published"
    );
    assert!(
        seen.iter().all(|seq| seq % 7 != 0),
        "an unroutable message reached the queue"
    );
    assert_eq!(
        first_seen,
        (0..1000u64).filter(|i| i % 7 != 0).collect(),
        "every routable message arrived"
    );
    let dead: Vec<u64> = rig
        .read_topic(&dlq)
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(dead.len(), unroutable.len(), "no dead letter twice");
    assert_eq!(
        dead.iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        unroutable.iter().copied().collect(),
        "exactly the unroutable messages are dead-lettered"
    );
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_missing_exchange_stops_its_route_only() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (bad, good) = (format!("abad.{run}"), format!("agood.{run}"));
    rig.topic(&bad, 1);
    rig.topic(&good, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("am-{run}"), &b, &b.plain)
            .route(RouteDef::amqp_out(
                &bad,
                &format!("no.such.exchange.{run}"),
                "k",
            ))
            .route(RouteDef::amqp_out(&good, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&bad, 0, 0..10, 64, &[], false);
    rig.publish_seq(&good, 0, 0..50, 64, &[], false);
    let sup = rig.supervisor();
    error_of(
        &sup,
        &bridge,
        0,
        "exchange_not_found",
        Duration::from_secs(40),
    )
    .await;
    assert!(
        tap.wait_for(50, WAIT).await,
        "the other route stopped: {} of 50, {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(route_msgs(&sup, &bridge, 0), 0, "nothing was committed");
    // More traffic on the healthy route still flows after the failure.
    rig.publish_seq(&good, 0, 50..80, 64, &[], false);
    assert!(tap.wait_for(80, WAIT).await);
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_user_without_write_permission_is_topic_not_authorized_and_not_an_auth_pause() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("aro.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("ar-{run}"), &b, &b.plain)
            .auth(json!({"mechanism": "plain", "username": "ro"}))
            .secret("password", "ropass")
            .route(RouteDef::amqp_out(&topic, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..10, 64, &[], false);
    let sup = rig.supervisor();
    let state = error_of(
        &sup,
        &bridge,
        0,
        "topic_not_authorized",
        Duration::from_secs(40),
    )
    .await;
    assert_ne!(
        state,
        Some(BridgeState::AccessRefused),
        "a refused write is the route's, not the login's"
    );
    // Three refused logins would pause the access (`SharedConnection`). A
    // refused write must never count as one: watch the state through more
    // than three retry cycles, sampling it all the time.
    let mut refused_at = None;
    let mut seen_error = false;
    let mut lost_error = false;
    let reached = wait_until(Duration::from_secs(90), || {
        if route_state(&sup, &bridge, 0) == Some(BridgeState::AccessRefused) {
            refused_at = Some(route_errors(&sup, &bridge, 0));
        }
        // A route fault that persists stays named between the retry cycles.
        match route_error_code(&sup, &bridge, 0) {
            Some(_) => seen_error = true,
            None => lost_error |= seen_error,
        }
        refused_at.is_some() || route_errors(&sup, &bridge, 0) >= 6
    })
    .await;
    assert!(
        !lost_error,
        "the error flickered away: {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert!(
        reached,
        "six retry cycles did not pass: {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(
        refused_at,
        None,
        "the route went to access_refused after that many errors: {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(
        route_error_code(&sup, &bridge, 0).as_deref(),
        Some("topic_not_authorized")
    );
    assert_eq!(route_msgs(&sup, &bridge, 0), 0);
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

fn seqs_of(tap: &AmqpTap) -> std::collections::BTreeSet<u64> {
    tap.ids().into_iter().map(|(_, seq)| seq).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_message_over_the_brokers_limit_blocks_its_route_until_the_bridges_limit_is_lowered() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("abig.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    // The broker takes 512 KiB (`max_message_size` of rabbitmq.conf); the
    // bridge's own limit is higher on purpose, so the broker is what refuses.
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("ab-{run}"), &b, &b.plain)
            .limit("max_msg_bytes", json!(4 * 1024 * 1024))
            .route(RouteDef::amqp_out(&topic, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    // The record in the middle is seq 1, 700 KiB: over the broker's limit,
    // under the bus's own 1 MiB.
    rig.publish_raw(
        &topic,
        Some(0),
        vec![
            record(vec![], payload(0, 0, 64)),
            record(vec![], payload(0, 1, 700 * 1024)),
            record(vec![], payload(0, 2, 64)),
        ],
    );
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(1, WAIT).await,
        "the first message never arrived: {:?}",
        snapshot_of(&sup, &bridge)
    );
    let state = error_of(
        &sup,
        &bridge,
        0,
        "message_too_large",
        Duration::from_secs(60),
    )
    .await;
    assert_ne!(state, Some(BridgeState::AccessRefused));
    // The record before the big one was delivered; the big one blocks the
    // route (it is retried, never skipped) and nothing behind it moves, however
    // long one waits.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(
        seqs_of(&tap),
        [0].into(),
        "only seq 0 may be on the broker: {:?}",
        snapshot_of(&sup, &bridge)
    );
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    assert_eq!(
        count_of(&rig, &dlq),
        0,
        "nothing is dead-lettered while the bridge allows it"
    );

    // The operator lowers the bridge's own limit below the broker's, on the
    // same bridge, through the normal update path: the stuck message is now
    // dead-lettered once and the route moves on.
    rig.edit_bridge(&bridge, |config| {
        config.limits = Some(
            json!({"max_msg_bytes": 256 * 1024})
                .as_object()
                .cloned()
                .unwrap(),
        );
    });
    assert!(
        wait_until(WAIT, || count_of(&rig, &dlq) >= 1
            && seqs_of(&tap).contains(&2))
        .await,
        "dead letters {} queue {:?}: {:?}",
        count_of(&rig, &dlq),
        seqs_of(&tap),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &dlq), 1, "exactly one dead letter");
    let dead: Vec<u64> = rig
        .read_topic(&dlq)
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(dead, [1], "the dead letter is the stuck message");
    assert_eq!(
        seqs_of(&tap),
        [0, 2].into(),
        "seq 1 never reached the queue"
    );
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_message_over_the_bridges_own_limit_is_dead_lettered_and_the_route_moves_on() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("alim.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("al-{run}"), &b, &b.plain)
            .limit("max_msg_bytes", json!(256 * 1024))
            .route(RouteDef::amqp_out(&topic, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_raw(
        &topic,
        Some(0),
        vec![
            record(vec![], payload(0, 0, 64)),
            record(vec![], payload(0, 1, 900 * 1024)),
            record(vec![], payload(0, 2, 64)),
        ],
    );
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    let sup = rig.supervisor();
    assert!(
        wait_until(WAIT, || tap.len() >= 2 && count_of(&rig, &dlq) >= 1).await,
        "queue {} dead letters {}: {:?}",
        tap.len(),
        count_of(&rig, &dlq),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &dlq), 1);
    assert_eq!(
        tap.ids()
            .into_iter()
            .map(|(_, seq)| seq)
            .collect::<Vec<_>>(),
        [0, 2],
        "the two small messages, in order, exactly once; the big one never left"
    );
    let dead: Vec<u64> = rig
        .read_topic(&dlq)
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(dead, [1], "the dead letter is the big message");
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

// ---------------------------------------------------------------------------
// In
// ---------------------------------------------------------------------------

/// Waits until the broker says `queue` holds nothing ready or unacknowledged.
/// The management API refreshes its numbers every few seconds.
async fn drained(b: &AmqpBrokers, queue: &str, within: Duration) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < within {
        let info = b.queue_info(queue).await;
        if info["messages_ready"].as_u64() == Some(0)
            && info["messages_unacknowledged"].as_u64() == Some(0)
            && info["messages"].as_u64() == Some(0)
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn in_acknowledges_after_the_durable_publish_and_carries_the_origin() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, queue) = (format!("ain.{run}"), format!("tf.in.{run}"));
    rig.topic(&topic, 1);
    b.declare_queue(&queue, json!({})).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("ai-{run}"), &b, &b.plain)
            .route(RouteDef::amqp_in(&topic, &queue).external("prefetch", json!(100))),
    );
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_running(&sup, &bridge, 0, WAIT).await.is_some());

    // 600 messages: half carry their own message id, half do not.
    let messages = (0..600u64)
        .map(|i| {
            let mut props = lapin::BasicProperties::default()
                .with_delivery_mode(2)
                .with_content_type("application/json".into())
                .with_correlation_id(format!("corr-{i}").as_str().into());
            if i % 2 == 0 {
                props = props.with_message_id(format!("pub-{run}-{i}").as_str().into());
            }
            (payload(0, i, 300).to_vec(), props)
        })
        .collect();
    // While the 600 messages flow, the management API is asked again and
    // again how many the broker holds unacknowledged: never more than the
    // route's prefetch.
    let polling = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let worst = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let poller = {
        let (b, queue, polling, worst) = (b.clone(), queue.clone(), polling.clone(), worst.clone());
        tokio::spawn(async move {
            while polling.load(std::sync::atomic::Ordering::SeqCst) {
                let info = b.queue_info(&queue).await;
                let unacked = info["messages_unacknowledged"].as_u64().unwrap_or(0);
                worst.fetch_max(unacked, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    amqp_publish(&b, &queue, messages).await;
    let all_in = wait_until(WAIT, || rig.count(&topic) >= 600).await;
    polling.store(false, std::sync::atomic::Ordering::SeqCst);
    let _ = poller.await;
    assert!(
        all_in,
        "{} of 600: {:?}",
        rig.count(&topic),
        snapshot_of(&sup, &bridge)
    );
    assert!(
        worst.load(std::sync::atomic::Ordering::SeqCst) <= 100,
        "the broker held {} unacknowledged messages for a prefetch of 100",
        worst.load(std::sync::atomic::Ordering::SeqCst)
    );
    let records = rig.read_topic(&topic);
    let ids: Vec<_> = records
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .collect();
    let q = quality(&ids, 1, 600);
    assert!(q.lost.is_empty() && q.duplicates == 0, "{q:?}");
    assert_eq!(q.order_violations, 0, "the queue's order is kept");
    for r in &records {
        let (_, seq) = parse_id(&r.payload).unwrap();
        let src_id = r.header("ext.src_id").expect("src_id");
        if seq % 2 == 0 {
            assert_eq!(src_id, format!("pub-{run}-{seq}"));
            assert_eq!(r.key.as_deref(), Some(src_id));
        } else {
            assert!(src_id.starts_with(&format!("{queue}#")), "{src_id}");
        }
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert_eq!(
            r.header("correlation-id"),
            Some(format!("corr-{seq}").as_str()),
            "the correlation_id property becomes the correlation header"
        );
        assert_eq!(r.header("amqp.routing_key"), Some(queue.as_str()));
        assert_eq!(r.header("amqp.exchange"), Some(""));
        assert!(r.header("amqp.redelivered").is_none());
        assert!(r
            .header("ext.source")
            .unwrap()
            .ends_with(&format!("/tf/{queue}")));
    }
    assert!(
        drained(&b, &queue, Duration::from_secs(30)).await,
        "the broker still holds messages: {}",
        b.queue_info(&queue).await
    );
    // The prefetch of the route is what the broker was told.
    // The management API refreshes its consumer list every few seconds, so a
    // fast run can read it before the consumer shows up.
    let mut info = b.queue_info(&queue).await;
    for _ in 0..30 {
        if !info["consumer_details"]
            .as_array()
            .is_none_or(Vec::is_empty)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        info = b.queue_info(&queue).await;
    }
    assert_eq!(info["consumer_details"][0]["prefetch_count"], 100, "{info}");
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_quarantined_message_is_dead_lettered_in_tentabus_and_by_the_broker() {
    use tentaflow_core::bus::schema_registry::{registry, SchemaType};
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, queue) = (format!("aq.{run}"), format!("tf.q.dlx.{run}"));
    rig.topic(&topic, 1);
    // `tf.dlx` (fanout) is bound to `tf.dead` by the broker definitions.
    b.declare_queue(&queue, json!({"x-dead-letter-exchange": "tf.dlx"}))
        .await;
    let subject = format!("subject-{run}");
    registry::register(
        &rig.db,
        rig.svc.instance_id(),
        ORG,
        &subject,
        SchemaType::JsonSchema,
        r#"{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"],"additionalProperties":false}"#,
        None,
        None,
    )
    .expect("schema");
    sync(|| {
        rig.svc.update_topic(
            &rig.admin(),
            &topic,
            tentaflow_core::bus::topics::TopicOptions {
                schema_id: Some(subject.clone()),
                validation: Some(tentaflow_core::bus::topics::ValidationMode::Dlq),
                ..Default::default()
            },
        )
    })
    .expect("topic schema");
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("aq-{run}"), &b, &b.plain)
            .route(RouteDef::amqp_in(&topic, &queue)),
    );
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_running(&sup, &bridge, 0, WAIT).await.is_some());

    let messages = (0..100u64)
        .map(|i| {
            let body = if i % 4 == 3 {
                json!({"id": "text", "extra": i, "run": run}).to_string()
            } else {
                json!({"id": i}).to_string()
            };
            (
                body.into_bytes(),
                lapin::BasicProperties::default().with_delivery_mode(2),
            )
        })
        .collect();
    amqp_publish(&b, &queue, messages).await;
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    assert!(
        wait_until(WAIT, || rig.count(&topic) >= 75
            && count_of(&rig, &dlq) >= 25)
        .await,
        "topic {} dlq {}: {:?}",
        rig.count(&topic),
        count_of(&rig, &dlq),
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(rig.count(&topic), 75);
    assert!(drained(&b, &queue, Duration::from_secs(30)).await);

    // The broker's copy: `basic_nack(requeue=false)` sent each rejected
    // message through the queue's dead-letter exchange into `tf.dead`.
    let conn = b.connect().await;
    let ch = conn.create_channel().await.unwrap();
    let mut mine = 0;
    for _ in 0..2000 {
        match ch
            .basic_get(
                "tf.dead".into(),
                lapin::options::BasicGetOptions { no_ack: true },
            )
            .await
            .unwrap()
        {
            Some(m) => {
                let body = String::from_utf8_lossy(&m.delivery.data).into_owned();
                if body.contains(&run) {
                    mine += 1;
                    let reason = m
                        .delivery
                        .properties
                        .headers()
                        .as_ref()
                        .and_then(|h| h.inner().get("x-first-death-reason").cloned());
                    assert!(
                        matches!(
                            &reason,
                            Some(lapin::types::AMQPValue::LongString(r)) if r.as_bytes() == b"rejected"
                        ),
                        "{reason:?}"
                    );
                }
            }
            None => break,
        }
    }
    assert_eq!(mine, 25, "the broker's dead-letter copies");
    let _ = conn.close(200, "done".into()).await;
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_missing_queue_is_queue_not_found_and_the_other_route_runs() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (gone, ok) = (format!("agone.{run}"), format!("aok.{run}"));
    rig.topic(&gone, 1);
    rig.topic(&ok, 1);
    let queue = format!("tf.ok.{run}");
    b.declare_queue(&queue, json!({})).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("an-{run}"), &b, &b.plain)
            .route(RouteDef::amqp_in(&gone, &format!("tf.nonexistent.{run}")))
            .route(RouteDef::amqp_in(&ok, &queue)),
    );
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "queue_not_found", Duration::from_secs(40)).await;
    assert!(wait_running(&sup, &bridge, 1, WAIT).await.is_some());
    amqp_feed(&b, &queue, 0, 0..20, 64, false).await;
    assert!(
        wait_until(WAIT, || rig.count(&ok) >= 20).await,
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

// ---------------------------------------------------------------------------
// The driver on its own: redelivery, stale tokens, create_queue
// ---------------------------------------------------------------------------

mod driver_level {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use tentaflow_core::bus::bridge::amqp::AmqpDriverFactory;
    use tentaflow_core::bus::bridge::driver::{
        BridgeDriver, DriverFactory, DriverRoute, DriverSpec, ReceiveLimits, ResolvedHost,
    };
    use tentaflow_core::bus::bridge::model::{BridgeKind, BridgeSecret};

    use super::*;

    pub async fn driver(b: &AmqpBrokers) -> Arc<dyn BridgeDriver> {
        driver_at(b, &b.plain, json!({})).await
    }

    /// A driver that dials `at` (the broker itself or something in front of
    /// it) with `endpoint` settings added to the host and the vhost.
    pub async fn driver_at(
        b: &AmqpBrokers,
        at: &Addr,
        endpoint: serde_json::Value,
    ) -> Arc<dyn BridgeDriver> {
        let addr: std::net::SocketAddr = at.hostport().parse().unwrap();
        let mut secrets = BTreeMap::new();
        secrets.insert("password".to_string(), BridgeSecret::new(b.pass.clone()));
        let mut endpoint_map = json!({"hosts": [at.hostport()], "vhost": b.vhost})
            .as_object()
            .cloned()
            .unwrap();
        endpoint_map.extend(endpoint.as_object().cloned().unwrap_or_default());
        let spec = DriverSpec {
            kind: BridgeKind::Amqp,
            instance_id: new_instance_id(),
            bridge_id: uuid::Uuid::new_v4().to_string(),
            endpoint: endpoint_map,
            auth: json!({"mechanism": "plain", "username": b.user})
                .as_object()
                .cloned()
                .unwrap(),
            limits: Default::default(),
            tls: None,
            secrets,
            addresses: vec![ResolvedHost {
                host: at.host.clone(),
                addrs: vec![addr],
            }],
            env: tentaflow_protocol::environment::NodeEnvironment::Dev,
            cursor: None,
        };
        AmqpDriverFactory::new()
            .connect(&spec)
            .await
            .unwrap_or_else(|e| panic!("connect: {e:?}"))
    }

    pub fn route(external: serde_json::Value) -> DriverRoute {
        DriverRoute {
            route_id: uuid::Uuid::new_v4().to_string(),
            external,
        }
    }

    /// Receives until `n` messages are in hand (a receive returns what the
    /// broker has pushed so far, which may be fewer than are queued).
    pub async fn receive_n(
        d: &Arc<dyn BridgeDriver>,
        route: &DriverRoute,
        n: usize,
    ) -> Vec<tentaflow_core::bus::bridge::driver::InMessage> {
        let mut out = Vec::new();
        let started = std::time::Instant::now();
        while out.len() < n && started.elapsed() < Duration::from_secs(30) {
            out.extend(d.receive(route, limits(n - out.len())).await.unwrap());
        }
        out
    }

    pub fn limits(n: usize) -> ReceiveLimits {
        ReceiveLimits {
            max_messages: n,
            max_bytes: 64 * 1024 * 1024,
            wait: Duration::from_secs(5),
        }
    }

    /// `limits(n)` that gives up waiting after `wait`.
    pub fn limits_waiting(n: usize, wait: Duration) -> ReceiveLimits {
        ReceiveLimits { wait, ..limits(n) }
    }

    /// A TCP proxy in front of `upstream` that holds every chunk back for
    /// `delay` in each direction, in order: a slow link with a constant
    /// latency. Returns where it listens.
    pub async fn slow_link(upstream: &Addr, delay: Duration) -> Addr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

        async fn pipe(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, delay: Duration) {
            let (tx, mut rx) =
                tokio::sync::mpsc::unbounded_channel::<(tokio::time::Instant, Vec<u8>)>();
            let writer = tokio::spawn(async move {
                while let Some((due, bytes)) = rx.recv().await {
                    tokio::time::sleep_until(due).await;
                    if to.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                let _ = to.shutdown().await;
            });
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(n) = from.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let _ = tx.send((tokio::time::Instant::now() + delay, buf[..n].to_vec()));
            }
            drop(tx);
            let _ = writer.await;
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let upstream = upstream.hostport();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = tokio::net::TcpStream::connect(&upstream).await else {
                    continue;
                };
                let (client_read, client_write) = client.into_split();
                let (server_read, server_write) = server.into_split();
                tokio::spawn(pipe(client_read, server_write, delay));
                tokio::spawn(pipe(server_read, client_write, delay));
            }
        });
        Addr {
            host: "127.0.0.1".to_string(),
            port,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn what_was_not_acknowledged_comes_back_redelivered_after_a_release() {
    let b = amqp_brokers();
    let run = run_id();
    let queue = format!("tf.rel.{run}");
    b.declare_queue(&queue, json!({})).await;
    amqp_feed(&b, &queue, 0, 0..10, 32, true).await;
    let d = driver_level::driver(&b).await;
    let route = driver_level::route(json!({"queue": queue, "prefetch": 50}));

    let first = driver_level::receive_n(&d, &route, 10).await;
    assert_eq!(first.len(), 10);
    assert!(first
        .iter()
        .all(|m| m.headers.iter().all(|(n, _)| n != "amqp.redelivered")));
    // The first four are acknowledged (the front of the queue: one multiple
    // ack), six are left in flight; then the route is released.
    let tokens: Vec<_> = first.iter().map(|m| m.token).collect();
    d.ack(&route, &tokens[..4]).await.unwrap();
    d.release(&route).await;
    // A token of the channel that is gone is a no-op, never an error and never
    // an acknowledgement of something in the new channel.
    d.ack(&route, &tokens[4..]).await.unwrap();
    d.reject(&route, &tokens[4..]).await.unwrap();

    let again = driver_level::receive_n(&d, &route, 6).await;
    let seqs: Vec<u64> = again
        .iter()
        .filter_map(|m| parse_id(&m.payload))
        .map(|(_, s)| s)
        .collect();
    assert_eq!(
        seqs,
        (4..10).collect::<Vec<_>>(),
        "exactly the six, in order"
    );
    assert!(
        again.iter().all(|m| m
            .headers
            .iter()
            .any(|(n, v)| n == "amqp.redelivered" && v.as_ref() == b"1")),
        "marked redelivered"
    );
    let tokens: Vec<_> = again.iter().map(|m| m.token).collect();
    assert!(
        tokens.iter().all(|t| !first.iter().any(|m| m.token == *t)),
        "the new channel's tokens never equal the old ones"
    );
    d.ack(&route, &tokens).await.unwrap();
    d.release(&route).await;
    assert!(drained(&b, &queue, Duration::from_secs(30)).await);
    d.close().await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn acknowledging_out_of_order_never_settles_what_was_not_resolved() {
    let b = amqp_brokers();
    let run = run_id();
    let queue = format!("tf.gap.{run}");
    b.declare_queue(&queue, json!({})).await;
    amqp_feed(&b, &queue, 0, 0..6, 32, false).await;
    let d = driver_level::driver(&b).await;
    let route = driver_level::route(json!({"queue": queue}));
    let got = driver_level::receive_n(&d, &route, 6).await;
    assert_eq!(got.len(), 6);
    let t: Vec<_> = got.iter().map(|m| m.token).collect();
    // 1, 2 and 4 first (a gap at 0 and 3), one rejection among them.
    d.ack(&route, &[t[1], t[2]]).await.unwrap();
    d.reject(&route, &[t[4]]).await.unwrap();
    // The broker still counts 0, 3 and 5 as unacknowledged (the management
    // API follows after a statistics tick: wait for the number, up to 30 s).
    let info = b
        .wait_queue(&queue, Duration::from_secs(30), |info| {
            info["messages_unacknowledged"] == 3
        })
        .await;
    assert_eq!(info["messages_unacknowledged"], 3, "{info}");
    d.ack(&route, &[t[0], t[3], t[5]]).await.unwrap();
    // A tag that was settled already is not sent again (the broker would close
    // the channel with 406).
    d.ack(&route, &[t[1]]).await.unwrap();
    assert!(drained(&b, &queue, Duration::from_secs(30)).await);
    let more = d.receive(&route, driver_level::limits(1)).await;
    assert!(more.is_ok(), "the channel survived: {more:?}");
    d.close().await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_broker_never_holds_more_unacknowledged_than_the_prefetch_even_under_load() {
    let b = amqp_brokers();
    let run = run_id();
    let queue = format!("tf.pre.{run}");
    const PREFETCH: usize = 20;
    b.declare_queue(&queue, json!({})).await;
    amqp_feed(&b, &queue, 0, 0..300, 64, false).await;
    let d = driver_level::driver(&b).await;
    let route = driver_level::route(json!({"queue": queue, "prefetch": PREFETCH}));

    // Take the prefetch and acknowledge nothing: the broker holds exactly that
    // many unacknowledged and sends no more, however long it is asked.
    let mut held = driver_level::receive_n(&d, &route, PREFETCH).await;
    assert_eq!(held.len(), PREFETCH);
    let info = b
        .wait_queue(&queue, Duration::from_secs(30), |i| {
            i["messages_unacknowledged"] == PREFETCH
        })
        .await;
    assert_eq!(info["messages_unacknowledged"], PREFETCH, "{info}");
    let more = d
        .receive(
            &route,
            driver_level::limits_waiting(50, Duration::from_secs(2)),
        )
        .await
        .unwrap();
    assert!(more.is_empty(), "the broker sent past the prefetch");

    // Now the load: acknowledge in batches and take the next, while the
    // management API is polled all the time.
    let polling = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let worst = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let poller = {
        let (b, queue, polling, worst) = (b.clone(), queue.clone(), polling.clone(), worst.clone());
        tokio::spawn(async move {
            while polling.load(std::sync::atomic::Ordering::SeqCst) {
                let info = b.queue_info(&queue).await;
                worst.fetch_max(
                    info["messages_unacknowledged"].as_u64().unwrap_or(0),
                    std::sync::atomic::Ordering::SeqCst,
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    let mut total = held.len();
    while total < 300 {
        let tokens: Vec<_> = held.iter().map(|m| m.token).collect();
        d.ack(&route, &tokens).await.unwrap();
        // A pause per round keeps the load going long enough for several
        // statistics ticks.
        tokio::time::sleep(Duration::from_millis(150)).await;
        held = d
            .receive(
                &route,
                driver_level::limits_waiting(PREFETCH, Duration::from_secs(5)),
            )
            .await
            .unwrap();
        assert!(held.len() <= PREFETCH);
        total += held.len();
    }
    let tokens: Vec<_> = held.iter().map(|m| m.token).collect();
    d.ack(&route, &tokens).await.unwrap();
    polling.store(false, std::sync::atomic::Ordering::SeqCst);
    let _ = poller.await;
    assert!(
        worst.load(std::sync::atomic::Ordering::SeqCst) <= PREFETCH as u64,
        "the broker held {} unacknowledged messages for a prefetch of {PREFETCH}",
        worst.load(std::sync::atomic::Ordering::SeqCst)
    );
    assert!(drained(&b, &queue, Duration::from_secs(30)).await);
    d.close().await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_lead_moves_between_two_drivers_like_two_nodes_and_the_order_holds() {
    let b = amqp_brokers();
    let run = run_id();
    let queue = format!("tf.lead.{run}");
    // A queue the bridge creates is single-active-consumer: while node A holds
    // the consumer, node B's is passive and gets nothing.
    let r = driver_level::route(json!({
        "queue": queue, "create_queue": true, "queue_type": "classic", "prefetch": 50
    }));
    let node_a = driver_level::driver(&b).await;
    assert!(node_a
        .receive(
            &r,
            driver_level::limits_waiting(10, Duration::from_millis(500))
        )
        .await
        .unwrap()
        .is_empty());
    amqp_feed(&b, &queue, 0, 0..3, 32, false).await;
    let got = driver_level::receive_n(&node_a, &r, 3).await;
    assert_eq!(got.len(), 3);
    node_a.ack(&r, &[got[0].token]).await.unwrap();

    // Node B starts reading the same route while A still has the lead.
    let node_b = driver_level::driver(&b).await;
    let early = node_b
        .receive(&r, driver_level::limits_waiting(10, Duration::from_secs(2)))
        .await
        .unwrap();
    assert!(early.is_empty(), "two consumers were active at once");

    // Node A loses the lead: the route is released, the driver stays.
    node_a.release(&r).await;
    let again = driver_level::receive_n(&node_b, &r, 2).await;
    let seqs: Vec<u64> = again
        .iter()
        .filter_map(|m| parse_id(&m.payload))
        .map(|(_, s)| s)
        .collect();
    assert_eq!(seqs, [1, 2], "what A had not acknowledged, in order");
    assert!(
        again.iter().all(|m| m
            .headers
            .iter()
            .any(|(n, v)| n == "amqp.redelivered" && v.as_ref() == b"1")),
        "marked redelivered"
    );
    // The old driver's tokens are void in B's channel and never settle B's.
    let stale: Vec<_> = got[1..].iter().map(|m| m.token).collect();
    node_a.ack(&r, &stale).await.unwrap();
    let tokens: Vec<_> = again.iter().map(|m| m.token).collect();
    node_b.ack(&r, &tokens).await.unwrap();
    assert!(drained(&b, &queue, Duration::from_secs(30)).await);
    node_a.close().await;
    node_b.close().await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_consumer_that_ends_in_the_middle_of_a_batch_is_acknowledged_then_reopened_cleanly() {
    let b = amqp_brokers();
    let run = run_id();
    let queue = format!("tf.end.{run}");
    let r = driver_level::route(json!({
        "queue": queue, "create_queue": true, "queue_type": "classic", "prefetch": 50
    }));
    let d = driver_level::driver(&b).await;
    assert!(d
        .receive(
            &r,
            driver_level::limits_waiting(10, Duration::from_millis(500))
        )
        .await
        .unwrap()
        .is_empty());
    amqp_feed(&b, &queue, 0, 0..3, 32, false).await;
    let first = driver_level::receive_n(&d, &r, 1).await;
    d.ack(&r, &[first[0].token]).await.unwrap();
    // The broker has pushed the other two into the consumer by now.
    b.wait_queue(&queue, Duration::from_secs(30), |i| {
        i["messages_unacknowledged"] == 2
    })
    .await;
    // The queue goes away under the consumer: the broker cancels it.
    b.delete_queue(&queue).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    // The two that were already in hand are handed over, not lost to an error.
    let batch = d.receive(&r, driver_level::limits(10)).await.unwrap();
    assert_eq!(batch.len(), 2, "the batch that was in hand");
    let tokens: Vec<_> = batch.iter().map(|m| m.token).collect();
    d.ack(&r, &tokens)
        .await
        .expect("the batch can still be acknowledged");
    // The next call opens a new channel (and, the route creating its queue,
    // the queue): a clean empty answer, not a route error about the old one.
    let next = d
        .receive(
            &r,
            driver_level::limits_waiting(10, Duration::from_millis(500)),
        )
        .await;
    assert!(next.as_ref().is_ok_and(Vec::is_empty), "{next:?}");
    amqp_feed(&b, &queue, 0, 10..12, 32, false).await;
    let after = driver_level::receive_n(&d, &r, 2).await;
    assert_eq!(after.len(), 2, "the reopened route reads again");
    d.close().await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_slow_link_does_not_use_up_the_send_deadline_before_the_first_publish() {
    use tentaflow_core::bus::bridge::driver::{OutMessage, SendOutcome};
    let b = amqp_brokers();
    let run = run_id();
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    // 200 ms each way: opening the publish connection takes about 1.2 s and
    // the channel with confirm mode about 0.8 s more, which is more than the
    // request timeout of 1.5 s. The publish itself needs one round trip.
    let slow = driver_level::slow_link(&b.plain, Duration::from_millis(200)).await;
    let d = driver_level::driver_at(
        &b,
        &slow,
        json!({"request_timeout_ms": 1500, "connect_timeout_ms": 20000}),
    )
    .await;
    let route = driver_level::route(json!({"exchange": exchange, "routing_key": "ok"}));
    let message = |seq: u64| OutMessage {
        destination: None,
        key: None,
        partition: 0,
        headers: Vec::new(),
        payload: payload(0, seq, 64),
        content_type: None,
        correlation_id: None,
        msg_id: format!("slow-{run}-{seq}"),
    };
    // The first send opens the publish connection and the channel lazily.
    let started = std::time::Instant::now();
    let outcomes = d.send(&route, vec![message(0), message(1)]).await.unwrap();
    assert!(
        started.elapsed() > Duration::from_millis(1500),
        "the setup was meant to be longer than the request timeout ({:?})",
        started.elapsed()
    );
    assert_eq!(
        outcomes,
        vec![SendOutcome::Delivered, SendOutcome::Delivered],
        "the publish phase has its own full deadline"
    );
    assert!(tap.wait_for(2, WAIT).await);
    d.close().await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn create_queue_makes_a_durable_queue_and_never_redeclares_an_existing_one() {
    let b = amqp_brokers();
    let run = run_id();
    let d = driver_level::driver(&b).await;

    let quorum = format!("tf.cq.q.{run}");
    let route =
        driver_level::route(json!({"queue": quorum, "create_queue": true, "queue_type": "quorum"}));
    assert!(d
        .receive(&route, driver_level::limits(1))
        .await
        .unwrap()
        .is_empty());
    let info = b.queue_info(&quorum).await;
    assert_eq!(info["type"], "quorum", "{info}");
    assert_eq!(info["durable"], true);
    assert_eq!(
        info["arguments"]["x-single-active-consumer"], true,
        "{info}"
    );

    let classic = format!("tf.cq.c.{run}");
    let route2 = driver_level::route(
        json!({"queue": classic, "create_queue": true, "queue_type": "classic"}),
    );
    assert!(d
        .receive(&route2, driver_level::limits(1))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(b.queue_info(&classic).await["type"], "classic");

    // An existing classic queue with other arguments than the route would
    // declare: a second declare would be a 406. The driver only looks.
    let existing = format!("tf.cq.e.{run}");
    b.declare_queue(&existing, json!({"x-max-length": 5})).await;
    let route3 = driver_level::route(
        json!({"queue": existing, "create_queue": true, "queue_type": "quorum"}),
    );
    assert!(d
        .receive(&route3, driver_level::limits(1))
        .await
        .unwrap()
        .is_empty());
    let info = b.queue_info(&existing).await;
    assert_eq!(info["type"], "classic", "left as it was: {info}");
    assert_eq!(info["arguments"]["x-max-length"], 5);

    // Without create_queue a missing queue is the route's error, not the
    // connection's: the next route still works.
    let missing = driver_level::route(json!({"queue": format!("tf.cq.none.{run}")}));
    let err = d
        .receive(&missing, driver_level::limits(1))
        .await
        .unwrap_err();
    assert_eq!(err.code, "queue_not_found");
    assert_eq!(
        err.scope,
        tentaflow_core::bus::bridge::driver::ErrorScope::Route
    );
    assert!(d.receive(&route2, driver_level::limits(1)).await.is_ok());

    d.close().await;
    for q in [quorum, classic, existing] {
        b.delete_queue(&q).await;
    }
}

// ---------------------------------------------------------------------------
// Login and TLS
// ---------------------------------------------------------------------------

/// A bridge with one out route (so the connection is used) that cannot
/// connect: the state it settles in and the code of its error.
async fn refused_with(
    mk: impl FnOnce(&AmqpBrokers) -> BridgeDef,
    codes: &[&str],
) -> (Option<String>, Option<BridgeState>) {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("abadc.{run}");
    rig.topic(&topic, 1);
    let bridge = rig.create_bridge(mk(&b).route(RouteDef::amqp_out(&topic, "", "any")));
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..10, 64, &[], false);
    let sup = rig.supervisor();
    let got = wait_until(Duration::from_secs(60), || {
        route_error_code(&sup, &bridge, 0)
            .as_deref()
            .is_some_and(|c| codes.contains(&c))
    })
    .await;
    assert!(
        got,
        "no error among {codes:?}: {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(route_msgs(&sup, &bridge, 0), 0, "nothing was committed");
    let result = (
        route_error_code(&sup, &bridge, 0),
        route_state(&sup, &bridge, 0),
    );
    sup.close(Duration::from_secs(3)).await;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_wrong_password_ends_in_access_refused_and_the_right_one_connects_at_once() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("aauth.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("aa-{run}"), &b, &b.plain)
            .secret("password", "not-the-password")
            .route(RouteDef::amqp_out(&topic, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..50, 64, &[], false);
    let sup = rig.supervisor();
    let reached = wait_until(Duration::from_secs(120), || {
        route_state(&sup, &bridge, 0) == Some(BridgeState::AccessRefused)
    })
    .await;
    assert!(
        reached,
        "never reached access_refused: {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(
        route_error_code(&sup, &bridge, 0).as_deref(),
        Some("auth_refused")
    );
    // The access stays held back, and no connection of this bridge ever got
    // to the broker (a refused login is never one; the management API does not
    // count the attempts themselves, so "no further login" is not asserted
    // here: the pause is what the state shows).
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(
        route_state(&sup, &bridge, 0),
        Some(BridgeState::AccessRefused)
    );
    assert_eq!(tap.len(), 0, "nothing went out");
    let bridge_prefix = format!(
        "-{}-",
        bridge
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect::<String>()
    );
    let mine: Vec<_> = b
        .connections()
        .await
        .into_iter()
        .filter(|c| {
            c["name"]
                .as_str()
                .is_some_and(|n| n.contains(&bridge_prefix))
        })
        .collect();
    assert!(
        mine.is_empty(),
        "a connection of the refused bridge is open: {mine:?}"
    );

    rig.set_secret(&bridge, "password", &b.pass);
    assert!(
        tap.wait_for(50, WAIT).await,
        "after the fix {} of 50: {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(route_state(&sup, &bridge, 0), Some(BridgeState::Running));
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_vhost_the_user_may_not_open_is_vhost_not_allowed() {
    let (code, state) = refused_with(
        |b| BridgeDef::amqp("deny", b, &b.plain).endpoint("vhost", json!("/deny")),
        &["vhost_not_allowed"],
    )
    .await;
    assert_eq!(code.as_deref(), Some("vhost_not_allowed"));
    assert_ne!(state, Some(BridgeState::Running));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn tls_with_a_server_certificate_and_a_password_works() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("atls.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    let addr = AmqpBrokers::need("tls", &b.tls).clone();
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("at-{run}"), &b, &addr)
            .tls(json!({"mode": "server", "ca_pem": b.cert("ca.crt")}))
            .route(RouteDef::amqp_out(&topic, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..30, 64, &[], false);
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(30, WAIT).await,
        "{} of 30: {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn external_login_with_a_client_certificate_works_and_an_unknown_one_never_connects() {
    let b = amqp_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("aext.{run}");
    rig.topic(&topic, 1);
    let (exchange, queue) = place(&b, &run).await;
    let tap = AmqpTap::start(&b, &queue).await;
    let addr = AmqpBrokers::need("tls", &b.tls).clone();
    // The user "tf-bridge-client" is the common name of client.crt (EXTERNAL).
    let bridge = rig.create_bridge(
        BridgeDef::amqp(&format!("ae-{run}"), &b, &addr)
            .tls(json!({
                "mode": "mutual",
                "ca_pem": b.cert("ca.crt"),
                "client_cert_pem": b.cert("client.crt"),
            }))
            .auth(json!({"mechanism": "external"}))
            .no_secrets()
            .secret("client_key_pem", &b.cert("client.key"))
            .route(RouteDef::amqp_out(&topic, &exchange, "ok")),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..30, 64, &[], false);
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(30, WAIT).await,
        "{} of 30: {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
    b.delete_queue(&queue).await;

    // A certificate of another CA is not one the broker trusts: the handshake
    // ends before any login.
    let (code, state) = refused_with(
        |b| {
            let addr = AmqpBrokers::need("tls", &b.tls).clone();
            BridgeDef::amqp("intruder", b, &addr)
                .tls(json!({
                    "mode": "mutual",
                    "ca_pem": b.cert("ca.crt"),
                    "client_cert_pem": b.cert("other-client.crt"),
                }))
                .auth(json!({"mechanism": "external"}))
                .no_secrets()
                .secret("client_key_pem", &b.cert("other-client.key"))
        },
        &["tls_handshake", "tls_certificate", "auth_refused"],
    )
    .await;
    assert!(code.is_some());
    assert_ne!(state, Some(BridgeState::Running));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn external_login_with_a_certificate_the_broker_has_no_user_for_is_auth_refused() {
    // A certificate the broker's CA signed, so TLS passes; its common name is
    // no RabbitMQ user, so the EXTERNAL login itself is refused.
    let (code, state) = refused_with(
        |b| {
            let addr = AmqpBrokers::need("tls", &b.tls).clone();
            BridgeDef::amqp("unregistered", b, &addr)
                .tls(json!({
                    "mode": "mutual",
                    "ca_pem": b.cert("ca.crt"),
                    "client_cert_pem": b.cert("unregistered-client.crt"),
                }))
                .auth(json!({"mechanism": "external"}))
                .no_secrets()
                .secret("client_key_pem", &b.cert("unregistered-client.key"))
        },
        &["auth_refused"],
    )
    .await;
    assert_eq!(code.as_deref(), Some("auth_refused"));
    assert_ne!(state, Some(BridgeState::Running));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_certificate_from_an_untrusted_ca_is_tls_certificate() {
    let (code, _) = refused_with(
        |b| {
            let addr = AmqpBrokers::need("tls", &b.tls).clone();
            BridgeDef::amqp("wrongca", b, &addr)
                .tls(json!({"mode": "server", "ca_pem": b.cert("other-ca.crt")}))
        },
        &["tls_certificate"],
    )
    .await;
    assert_eq!(code.as_deref(), Some("tls_certificate"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_certificate_for_another_host_name_is_tls_certificate() {
    let (code, _) = refused_with(
        |b| {
            let addr = AmqpBrokers::need("tls", &b.tls).clone();
            BridgeDef::amqp("othername", b, &addr).tls(json!({
                "mode": "server",
                "ca_pem": b.cert("ca.crt"),
                "server_name": "not-the-broker.example",
            }))
        },
        &["tls_certificate"],
    )
    .await;
    assert_eq!(code.as_deref(), Some("tls_certificate"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn a_pin_that_does_not_match_the_servers_key_is_tls_certificate() {
    let (code, _) = refused_with(
        |b| {
            let addr = AmqpBrokers::need("tls", &b.tls).clone();
            BridgeDef::amqp("badpin", b, &addr).tls(json!({
                "mode": "server",
                "ca_pem": b.cert("ca.crt"),
                "pin_sha256": "00".repeat(32),
            }))
        },
        &["tls_certificate"],
    )
    .await;
    assert_eq!(code.as_deref(), Some("tls_certificate"));
}

// ---------------------------------------------------------------------------
// Test connection
// ---------------------------------------------------------------------------

fn amqp_config(b: &AmqpBrokers, addr: &Addr, tls: serde_json::Value) -> BridgeConfig {
    BridgeConfig {
        name: "probe".into(),
        kind: BridgeKind::Amqp,
        environment: "dev".into(),
        endpoint: json!({"hosts": [addr.hostport()], "vhost": b.vhost})
            .as_object()
            .cloned()
            .unwrap(),
        tls: tls.as_object().cloned().unwrap_or_default(),
        auth: json!({"mechanism": "plain", "username": b.user})
            .as_object()
            .cloned()
            .unwrap(),
        limits: None,
        routes: Vec::new(),
    }
}

async fn probe(config: &BridgeConfig, password: &str) -> Vec<test_connection::TestStep> {
    let mut secrets = std::collections::BTreeMap::new();
    secrets.insert(
        "password".to_string(),
        BridgeSecret::new(password.to_string()),
    );
    test_connection::run(
        std::sync::Arc::new(AmqpDriverFactory::new()),
        tentaflow_protocol::environment::NodeEnvironment::Dev,
        &uuid::Uuid::new_v4().to_string(),
        config,
        secrets,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn test_connection_passes_every_step_and_names_a_refused_login() {
    let b = amqp_brokers();
    let steps = probe(&amqp_config(&b, &b.plain, json!({})), &b.pass).await;
    let names: Vec<_> = steps.iter().map(|s| (s.step, s.ok)).collect();
    assert_eq!(
        names,
        vec![
            ("config", true),
            ("driver", true),
            ("address", true),
            ("tls", true),
            ("connect", true),
            ("places", true)
        ],
        "{steps:?}"
    );

    let tls = AmqpBrokers::need("tls", &b.tls).clone();
    let config = amqp_config(
        &b,
        &tls,
        json!({"mode": "server", "ca_pem": b.cert("ca.crt")}),
    );
    let steps = probe(&config, &b.pass).await;
    assert!(steps.iter().all(|s| s.ok), "{steps:?}");

    let steps = probe(&amqp_config(&b, &b.plain, json!({})), "not-the-password").await;
    let connect = steps.iter().find(|s| s.step == "connect").unwrap();
    assert!(!connect.ok, "{steps:?}");
    assert_eq!(connect.message_code, "auth_refused", "{connect:?}");

    let config = amqp_config(
        &b,
        &tls,
        json!({"mode": "server", "ca_pem": b.cert("other-ca.crt")}),
    );
    let steps = probe(&config, &b.pass).await;
    let connect = steps.iter().find(|s| s.step == "connect").unwrap();
    assert!(!connect.ok, "{steps:?}");
    assert!(
        connect.message_code.starts_with("tls"),
        "a certificate failure is named as one: {connect:?}"
    );
}

// ---------------------------------------------------------------------------
// Test connection: the `places` step
// ---------------------------------------------------------------------------

fn place_route(
    direction: tentaflow_core::bus::bridge::model::RouteDirection,
    external: serde_json::Value,
) -> tentaflow_core::bus::bridge::model::BridgeRoute {
    tentaflow_core::bus::bridge::model::BridgeRoute {
        route_id: uuid::Uuid::new_v4().to_string(),
        direction,
        topic: "places.t".into(),
        enabled: true,
        external,
        mapping: serde_json::Value::Null,
        loop_guard: serde_json::Value::Null,
        on_reject: serde_json::Value::Null,
        created_at_ms: None,
    }
}

fn out_to(exchange: &str) -> tentaflow_core::bus::bridge::model::BridgeRoute {
    use tentaflow_core::bus::bridge::model::RouteDirection::Out;
    place_route(Out, json!({"exchange": exchange, "routing_key": "k"}))
}

fn in_from(queue: &str, create: bool) -> tentaflow_core::bus::bridge::model::BridgeRoute {
    use tentaflow_core::bus::bridge::model::RouteDirection::In;
    place_route(In, json!({"queue": queue, "create_queue": create}))
}

fn places_of(steps: &[test_connection::TestStep]) -> &test_connection::TestStep {
    assert_eq!(steps.len(), 6, "{steps:?}");
    let places = steps.last().unwrap();
    assert_eq!(places.step, "places", "{steps:?}");
    places
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_places_step_passes_when_every_exchange_and_queue_exists() {
    let b = amqp_brokers();
    let run = run_id();
    let (exchange, queue) = place(&b, &run).await;
    // Two in routes may not read one queue.
    let other = format!("tf.q2.{run}");
    b.declare_queue(&other, json!({})).await;
    let mut config = amqp_config(&b, &b.plain, json!({}));
    config.routes = vec![
        out_to(&exchange),
        // The default exchange always exists.
        place_route(
            tentaflow_core::bus::bridge::model::RouteDirection::Out,
            json!({"routing_key": queue}),
        ),
        in_from(&queue, false),
        in_from(&other, true),
    ];
    let steps = probe(&config, &b.pass).await;
    let places = places_of(&steps);
    assert!(places.ok, "{steps:?}");
    assert_eq!(places.detail, "places=4");
    assert!(steps.iter().all(|s| s.ok), "{steps:?}");
    b.delete_queue(&queue).await;
    b.delete_queue(&other).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_places_step_names_the_route_with_a_missing_exchange_or_queue() {
    let b = amqp_brokers();
    let run = run_id();
    let (exchange, queue) = place(&b, &run).await;

    let missing_exchange = out_to(&format!("no.such.exchange.{run}"));
    let mut config = amqp_config(&b, &b.plain, json!({}));
    config.routes = vec![out_to(&exchange), missing_exchange.clone()];
    let steps = probe(&config, &b.pass).await;
    let places = places_of(&steps);
    assert_eq!(
        (places.ok, places.message_code, places.hint_code),
        (false, "place_missing", "check_places"),
        "{steps:?}"
    );
    assert_eq!(
        places.detail,
        format!("route={}", missing_exchange.route_id)
    );

    let missing_queue = in_from(&format!("no.such.queue.{run}"), false);
    // Every route is checked, each on its own channel: the first 404 closed
    // only its own, so the route after it is still told apart.
    config.routes = vec![missing_queue.clone(), in_from(&queue, false)];
    let steps = probe(&config, &b.pass).await;
    let places = places_of(&steps);
    assert_eq!(places.message_code, "place_missing", "{steps:?}");
    assert_eq!(places.detail, format!("route={}", missing_queue.route_id));
    assert_eq!(steps[4].message_code, "ok", "the connection itself is fine");
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_places_step_says_a_missing_queue_will_be_created_and_does_not_create_it() {
    let b = amqp_brokers();
    let run = run_id();
    let queue = format!("tf.new.{run}");
    let mut config = amqp_config(&b, &b.plain, json!({}));
    config.routes = vec![in_from(&queue, true)];
    let steps = probe(&config, &b.pass).await;
    let places = places_of(&steps);
    assert!(places.ok, "{steps:?}");
    assert_eq!(places.detail, "create");
    let again = probe(&config, &b.pass).await;
    assert_eq!(
        places_of(&again).detail,
        "create",
        "the test creates nothing"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_places_step_says_refused_for_a_place_the_login_may_not_touch() {
    let b = amqp_brokers();
    let run = run_id();
    let (exchange, queue) = place(&b, &run).await;
    // `blind` may open the vhost and has no right on any resource in it.
    let mut config = amqp_config(&b, &b.plain, json!({}));
    config.auth = json!({"mechanism": "plain", "username": "blind"})
        .as_object()
        .cloned()
        .unwrap();
    let refused = in_from(&queue, false);
    config.routes = vec![refused.clone()];
    let steps = probe(&config, "blindpass").await;
    let places = places_of(&steps);
    assert_eq!(
        (places.ok, places.message_code, places.hint_code),
        (false, "place_refused", "check_rights"),
        "{steps:?}"
    );
    assert_eq!(places.detail, format!("route={}", refused.route_id));

    let refused = out_to(&exchange);
    config.routes = vec![refused.clone()];
    let steps = probe(&config, "blindpass").await;
    let places = places_of(&steps);
    assert_eq!(places.message_code, "place_refused", "{steps:?}");
    assert_eq!(places.detail, format!("route={}", refused.route_id));
    b.delete_queue(&queue).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a RabbitMQ; scripts/bus-bridge-gates.sh"]
async fn the_places_step_checks_the_queue_of_a_default_exchange_route_and_skips_disabled_routes() {
    use tentaflow_core::bus::bridge::model::RouteDirection::Out;
    let b = amqp_brokers();
    let run = run_id();
    let (_, queue) = place(&b, &run).await;
    let mut config = amqp_config(&b, &b.plain, json!({}));

    let lost = place_route(Out, json!({"routing_key": format!("no.such.queue.{run}")}));
    config.routes = vec![
        place_route(Out, json!({"routing_key": queue})),
        lost.clone(),
    ];
    let steps = probe(&config, &b.pass).await;
    let places = places_of(&steps);
    assert_eq!(
        (places.ok, places.message_code, places.hint_code),
        (false, "place_missing", "check_places"),
        "{steps:?}"
    );
    assert_eq!(places.detail, format!("route={}", lost.route_id));

    // A route that is switched off cannot fail the test.
    let mut off = lost;
    off.enabled = false;
    config.routes = vec![off, out_to(&format!("no.such.exchange.{run}"))];
    config.routes[1].enabled = false;
    let steps = probe(&config, &b.pass).await;
    let places = places_of(&steps);
    assert!(places.ok, "{steps:?}");
    assert_eq!(places.detail, "none");
    b.delete_queue(&queue).await;
}
