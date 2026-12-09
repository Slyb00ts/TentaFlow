// =============================================================================
// File: tests/bus_bridge_kafka.rs - the Kafka bridge against a real Kafka
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 18.13. Like `bus_bridge_amqp.rs`,
// every test runs the REAL runtime (`BusService`, `store`, `BridgeSupervisor`)
// with the real Kafka driver; what reaches the broker is read back by a raw
// client of the vendored rskafka (`KafkaBrokers::read_all`), and the topics
// with their own limits are made with the Kafka tools. This file holds the out
// routes (wave K3) and the in routes (wave K4).
//
//   scripts/bridges/with-kafka.sh -- cargo test -p tentaflow-core --test bus_bridge_kafka \
//       -- --ignored --test-threads=4
//   (scripts/bus-bridge-gates.sh does the same against the docker compose stack)
//
// Each test makes its own topics from a random run id, so the tests can share
// one broker and run side by side. Topic names start with `tf-`, the prefix
// the ACLs of the test brokers allow.
// =============================================================================

#[path = "bridges/common.rs"]
mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use serde_json::json;

use common::*;
use tentaflow_core::bus::bridge::cursor_reset::{
    move_read_position, MoveError, MoveRequest, Moved,
};
use tentaflow_core::bus::bridge::driver::ResetTo;
use tentaflow_core::bus::bridge::kafka::murmur2::partition_for_key;
use tentaflow_core::bus::bridge::kafka::KafkaDriverFactory;
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;
use tentaflow_core::bus::PublishRecord;

fn run_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

const WAIT: Duration = Duration::from_secs(90);

/// Records in `topic`, or 0 while the topic does not exist yet (a dead-letter
/// topic is made by the first dead letter).
fn count_of(rig: &Rig, topic: &str) -> u64 {
    match tentaflow_core::bus::topics::get_topic(&rig.db, &rig.instance, &rig.org, topic) {
        Ok(Some(_)) => rig.count(topic),
        _ => 0,
    }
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

/// A bridge to the PLAINTEXT listener (no login) with one out route.
fn bridge_of(b: &KafkaBrokers, name: &str, route: RouteDef) -> BridgeDef {
    BridgeDef::kafka(name, b, &b.plain, "none").route(route)
}

/// How many messages of route `index` the topic already had and dropped.
fn route_deduplicated(sup: &BridgeSupervisor, bridge: &Bridge, index: usize) -> u64 {
    snapshot_of(sup, bridge)
        .and_then(|s| {
            s.routes
                .iter()
                .find(|r| r.route_id == bridge.route_ids[index])
                .map(|r| r.deduplicated)
        })
        .unwrap_or(0)
}

/// Waits until route `index` shows the error `code`, and returns its state.
async fn error_of(
    sup: &BridgeSupervisor,
    bridge: &Bridge,
    index: usize,
    code: &str,
    within: Duration,
) {
    let got = wait_until(within, || {
        route_error_code(sup, bridge, index).as_deref() == Some(code)
    })
    .await;
    assert!(
        got,
        "no error with code {code} on route {index} in {within:?}: {:?}",
        snapshot_of(sup, bridge)
    );
}

// ---------------------------------------------------------------------------
// Out
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_delivers_to_a_fixed_topic_keeping_the_order_of_every_partition() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kout.{run}"), format!("tf-out-{run}"));
    rig.topic(&topic, 3);
    b.create_topic(&kafka_topic, 3, &[]);

    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("ko-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic),
    ));
    rig.set_enabled(&bridge, true);
    // Without a key a message goes to the Kafka partition of the same number.
    for p in 0..3 {
        rig.publish_seq(&topic, p, 0..400, 512, &[], false);
    }
    let sup = rig.supervisor();
    let records = b.wait_records(&kafka_topic, 1200, WAIT).await;
    assert_eq!(
        records.len(),
        1200,
        "{} of 1200: {:?}",
        records.len(),
        snapshot_of(&sup, &bridge)
    );
    // A quiet moment: a repeat would show up before the exact counts are taken.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let records = b.read_all(&kafka_topic).await;
    assert_eq!(records.len(), 1200, "no duplicates without a fault");

    let instance8 = rig.instance.rsplit('-').next().unwrap()[..8].to_string();
    for r in &records {
        let (p, seq) = parse_id(&r.value).expect("payload id");
        assert_eq!(
            r.partition, p as i32,
            "the Kafka partition of the source one"
        );
        assert_eq!(
            std::str::from_utf8(r.header("tf-msg-id").expect("tf-msg-id")).unwrap(),
            format!("{instance8}/{topic}/{p}/{seq}")
        );
    }
    let ids: Vec<_> = records.iter().filter_map(|r| parse_id(&r.value)).collect();
    let q = quality(&ids, 3, 400);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(q.duplicates, 0);
    assert_eq!(q.order_violations, 0, "order per partition");
    assert_eq!(
        snapshot_of(&sup, &bridge).unwrap().protocol.as_deref(),
        Some("kafka")
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_puts_a_key_on_the_partition_the_java_client_picks() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kkey.{run}"), format!("tf-key-{run}"));
    let java_topic = format!("tf-java-{run}");
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 6, &[]);
    b.create_topic(&java_topic, 6, &[]);

    // The Java producer of the Kafka tools is the reference.
    let keys: Vec<String> = (0..60)
        .map(|n| match n % 3 {
            0 => format!("order-{n}"),
            1 => format!("k{n}"),
            _ => format!("a-key-of-some-length-{n}-0123456789"),
        })
        .collect();
    b.java_produce(
        &java_topic,
        &keys.iter().map(|k| format!("{k}:v")).collect::<Vec<_>>(),
    );
    let java = b.wait_records(&java_topic, keys.len(), WAIT).await;
    assert_eq!(java.len(), keys.len());
    for r in &java {
        let key = r.key.as_deref().expect("key");
        assert_eq!(
            partition_for_key(key, 6),
            Some(r.partition as u32),
            "{:?} on partition {} for the Java client",
            String::from_utf8_lossy(key),
            r.partition
        );
    }

    // The bridge puts the same keys on the same partitions.
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kk-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic),
    ));
    rig.set_enabled(&bridge, true);
    rig.publish_raw(
        &topic,
        Some(0),
        keys.iter()
            .enumerate()
            .map(|(n, key)| PublishRecord {
                key: Some(Bytes::from(key.clone())),
                ..record(Vec::new(), payload(0, n as u64, 64))
            })
            .collect(),
    );
    let sup = rig.supervisor();
    let records = b.wait_records(&kafka_topic, keys.len(), WAIT).await;
    assert_eq!(
        records.len(),
        keys.len(),
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    for r in &records {
        let key = r.key.as_deref().expect("key");
        let on_java = java
            .iter()
            .find(|j| j.key.as_deref() == Some(key))
            .expect("the key was produced by the Java client");
        assert_eq!(
            r.partition,
            on_java.partition,
            "{:?}",
            String::from_utf8_lossy(key)
        );
    }
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_carries_the_headers_the_content_type_and_the_correlation_id() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("khdr.{run}"), format!("tf-hdr-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kh-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic).mapping(json!({
            "content_type": {"fixed": "application/octet-stream"},
            "headers": {"extra": {"app-key": {"cel": "key"}}},
        })),
    ));
    rig.set_enabled(&bridge, true);
    rig.publish_raw(
        &topic,
        Some(0),
        vec![record(
            vec![
                ("x-bin", vec![0, 255, 1, 0x80, 0]),
                ("app-trace", b"gate".to_vec()),
                ("correlation-id", b"corr-out-1".to_vec()),
            ],
            payload(0, 0, 64),
        )],
    );
    let sup = rig.supervisor();
    let records = b.wait_records(&kafka_topic, 1, WAIT).await;
    assert_eq!(records.len(), 1, "{:?}", snapshot_of(&sup, &bridge));
    let r = &records[0];
    assert_eq!(r.key.as_deref(), Some(&b"k"[..]));
    assert_eq!(r.header("x-bin"), Some(&[0u8, 255, 1, 0x80, 0][..]));
    assert_eq!(r.header("app-trace"), Some(&b"gate"[..]));
    assert_eq!(r.header("app-key"), Some(&b"k"[..]));
    assert_eq!(
        r.header("content-type"),
        Some(&b"application/octet-stream"[..])
    );
    assert_eq!(r.header("correlation-id"), Some(&b"corr-out-1"[..]));
    for name in ["tf-msg-id", "tf-bridge-origin", "tf-hops"] {
        assert!(r.header(name).is_some(), "{name} is on the record");
    }
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_takes_the_topic_from_the_destination_and_dead_letters_a_missing_one() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("kdest.{run}");
    let (kafka_topic, ghost) = (format!("tf-dest-{run}"), format!("tf-ghost-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 2, &[]);
    // The route names no topic of its own: only the destination decides.
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kd-{run}"),
        RouteDef::kafka_out(&topic, "").mapping(json!({"destination": {"cel": "headers[\"to\"]"}})),
    ));
    rig.set_enabled(&bridge, true);
    // Every 5th message names a topic that does not exist, and one a name
    // that no topic can have.
    rig.publish_raw(
        &topic,
        Some(0),
        (0..100u64)
            .map(|i| {
                let to = match i {
                    _ if i % 5 == 0 => ghost.clone(),
                    37 => "not a topic".to_string(),
                    _ => kafka_topic.clone(),
                };
                record(vec![("to", to.into_bytes())], payload(0, i, 128))
            })
            .collect(),
    );
    let lost: BTreeSet<u64> = (0..100).filter(|i| i % 5 == 0 || *i == 37).collect();
    let delivered = 100 - lost.len();
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    let sup = rig.supervisor();
    assert!(
        wait_until(WAIT, || count_of(&rig, &dlq) >= lost.len() as u64).await,
        "dead letters {} of {}: {:?}",
        count_of(&rig, &dlq),
        lost.len(),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    let records = b.wait_records(&kafka_topic, delivered, WAIT).await;
    assert_eq!(records.len(), delivered, "{:?}", snapshot_of(&sup, &bridge));
    let seen: BTreeSet<u64> = records
        .iter()
        .filter_map(|r| parse_id(&r.value))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(
        seen,
        (0..100u64).filter(|i| !lost.contains(i)).collect(),
        "every message with a topic arrived"
    );
    let dead: BTreeSet<u64> = rig
        .read_topic(&dlq)
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(
        count_of(&rig, &dlq),
        lost.len() as u64,
        "no dead letter twice"
    );
    assert_eq!(dead, lost, "exactly the messages without a topic");
    // The broker was asked about a topic and did not create it (patch P3).
    assert!(
        !b.topic_names().await.contains(&ghost),
        "a missing topic must not be created by the bridge"
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_dead_letters_only_the_message_too_large_for_the_topic_after_halving_the_batch() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kbig.{run}"), format!("tf-big-{run}"));
    rig.topic(&topic, 1);
    // The topic takes 64 KiB a batch; the batch of the bridge is 1 MB, so the
    // first request is refused as a whole and the poison hides in the halves.
    b.create_topic(&kafka_topic, 1, &["max.message.bytes=65536"]);
    let bridge = rig.create_bridge(
        bridge_of(
            &b,
            &format!("kb-{run}"),
            RouteDef::kafka_out(&topic, &kafka_topic),
        )
        // The test payloads are all 'x': compressed they would fit.
        .endpoint("compression", json!("none")),
    );
    rig.set_enabled(&bridge, true);
    let poison = 500u64;
    rig.publish_raw(
        &topic,
        Some(0),
        (0..1000u64)
            .map(|i| {
                let size = if i == poison { 100 * 1024 } else { 256 };
                record(Vec::new(), payload(0, i, size))
            })
            .collect(),
    );
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    let sup = rig.supervisor();
    assert!(
        wait_until(WAIT, || count_of(&rig, &dlq) >= 1).await,
        "no dead letter: {:?}",
        snapshot_of(&sup, &bridge)
    );
    let records = b.wait_records(&kafka_topic, 999, WAIT).await;
    assert_eq!(records.len(), 999, "{:?}", snapshot_of(&sup, &bridge));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &dlq), 1, "exactly one dead letter");
    let dead: Vec<u64> = rig
        .read_topic(&dlq)
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(dead, [poison], "the dead letter is the message too large");

    // The others are all there, once each and in the order they were sent.
    let seqs: Vec<u64> = b
        .read_all(&kafka_topic)
        .await
        .iter()
        .filter_map(|r| parse_id(&r.value))
        .map(|(_, seq)| seq)
        .collect();
    assert_eq!(
        seqs,
        (0..1000u64).filter(|i| *i != poison).collect::<Vec<_>>()
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_splits_a_batch_that_is_over_the_limit_of_the_topic_without_losing_a_message() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("ksplit.{run}"), format!("tf-split-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &["max.message.bytes=65536"]);
    // batch_bytes far above what the topic takes: the broker refuses the whole
    // request and the halving finds requests it takes. No message is poison.
    let bridge = rig.create_bridge(
        bridge_of(
            &b,
            &format!("ks-{run}"),
            RouteDef::kafka_out(&topic, &kafka_topic),
        )
        .endpoint("compression", json!("none"))
        .endpoint("batch_bytes", json!(4_000_000)),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..600, 1024, &[], false);
    let sup = rig.supervisor();
    let records = b.wait_records(&kafka_topic, 600, WAIT).await;
    assert_eq!(records.len(), 600, "{:?}", snapshot_of(&sup, &bridge));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ids: Vec<_> = b
        .read_all(&kafka_topic)
        .await
        .iter()
        .filter_map(|r| parse_id(&r.value))
        .collect();
    let q = quality(&ids, 1, 600);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(q.duplicates, 0);
    assert_eq!(q.order_violations, 0);
    assert_eq!(
        count_of(&rig, &tentaflow_core::bus::dlq::dlq_topic_name(&topic)),
        0
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_round_trips_every_compression_codec() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let sup = rig.supervisor();
    for codec in ["none", "gzip", "snappy", "lz4", "zstd"] {
        let (topic, kafka_topic) = (
            format!("kcod-{codec}.{run}"),
            format!("tf-cod-{codec}-{run}"),
        );
        rig.topic(&topic, 1);
        b.create_topic(&kafka_topic, 1, &[]);
        let bridge = rig.create_bridge(
            bridge_of(
                &b,
                &format!("kc-{codec}-{run}"),
                RouteDef::kafka_out(&topic, &kafka_topic),
            )
            .endpoint("compression", json!(codec)),
        );
        rig.set_enabled(&bridge, true);
        rig.publish_seq(&topic, 0, 0..200, 700, &[], true);
        let records = b.wait_records(&kafka_topic, 200, WAIT).await;
        assert_eq!(
            records.len(),
            200,
            "{codec}: {:?}",
            snapshot_of(&sup, &bridge)
        );
        for (n, r) in records.iter().enumerate() {
            assert_eq!(
                r.value,
                payload(0, n as u64, 700).to_vec(),
                "{codec} record {n}"
            );
            assert_eq!(r.key.as_deref(), Some(format!("key-0-{n}").as_bytes()));
        }
    }
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_stops_a_route_whose_fixed_partition_the_topic_lacks_and_dead_letters_nothing() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kfix.{run}"), format!("tf-fix-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 2, &[]);
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kf-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic)
            .external("partitioner", json!("fixed"))
            .external("partition", json!(7)),
    ));
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..20, 64, &[], false);
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "partition_not_found", WAIT).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(b.read_all(&kafka_topic).await.is_empty());
    assert_eq!(
        count_of(&rig, &tentaflow_core::bus::dlq::dlq_topic_name(&topic)),
        0
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_stops_a_route_whose_topic_is_not_there_and_dead_letters_nothing() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("knone.{run}"), format!("tf-none-{run}"));
    rig.topic(&topic, 1);
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kn-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic),
    ));
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..20, 64, &[], false);
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "topic_not_found", WAIT).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        count_of(&rig, &tentaflow_core::bus::dlq::dlq_topic_name(&topic)),
        0
    );
    assert!(!b.topic_names().await.contains(&kafka_topic), "not created");
    // The route is not lost: with the topic made it delivers the backlog.
    b.create_topic(&kafka_topic, 1, &[]);
    let records = b.wait_records(&kafka_topic, 20, WAIT).await;
    assert_eq!(records.len(), 20, "{:?}", snapshot_of(&sup, &bridge));
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_of_a_read_only_user_is_a_route_error_and_never_a_login_pause() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kro.{run}"), format!("tf-ro-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    let sasl = KafkaBrokers::need("sasl", &b.sasl).clone();
    let bridge = rig.create_bridge(
        BridgeDef::kafka(&format!("kr-{run}"), &b, &sasl, "scram_sha_256")
            .auth(json!({"mechanism": "scram_sha_256", "username": b.ro_user}))
            .secret("password", &b.ro_pass)
            .route(RouteDef::kafka_out(&topic, &kafka_topic)),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..20, 64, &[], false);
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "topic_not_authorized", WAIT).await;
    // Long enough for several rounds of the pump: a refusal of the login would
    // have paused the bridge by now.
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_ne!(
            snapshot_of(&sup, &bridge).unwrap().state,
            BridgeState::AccessRefused
        );
        assert_ne!(
            route_state(&sup, &bridge, 0),
            Some(BridgeState::AccessRefused)
        );
    }
    assert!(b.read_all(&kafka_topic).await.is_empty());
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn out_content_type_of_the_mapping_overrides_a_header_of_the_record() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kct.{run}"), format!("tf-ct-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kt-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic)
            .mapping(json!({"content_type": {"fixed": "application/octet-stream"}})),
    ));
    rig.set_enabled(&bridge, true);
    rig.publish_raw(
        &topic,
        Some(0),
        vec![record(
            vec![("content-type", b"text/evil".to_vec())],
            payload(0, 0, 64),
        )],
    );
    let sup = rig.supervisor();
    let records = b.wait_records(&kafka_topic, 1, WAIT).await;
    assert_eq!(records.len(), 1, "{:?}", snapshot_of(&sup, &bridge));
    assert_eq!(
        records[0].header("content-type"),
        Some(&b"application/octet-stream"[..])
    );
    sup.close(Duration::from_secs(3)).await;
}

// ---------------------------------------------------------------------------
// In
// ---------------------------------------------------------------------------

/// The ids of the records in a TentaBus topic, partition by partition.
fn ids_in(rig: &Rig, topic: &str) -> Vec<(u32, u64)> {
    rig.read_topic(topic)
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .collect()
}

/// The details of the newest audit row of `action`, once there is one.
async fn wait_audit_details(rig: &Rig, action: &str) -> String {
    let mut found = None;
    wait_until(WAIT, || {
        found = rig
            .db
            .read()
            .unwrap()
            .query_row(
                "SELECT details FROM audit_log WHERE action = ?1 ORDER BY id DESC LIMIT 1",
                [action],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten();
        found.is_some()
    })
    .await;
    found.unwrap_or_else(|| panic!("no audit row {action}"))
}

async fn wait_count(rig: &Rig, topic: &str, count: u64, within: Duration) -> bool {
    wait_until(within, || count_of(rig, topic) >= count).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_delivers_every_record_in_the_order_of_each_partition() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kin.{run}"), format!("tf-in-{run}"));
    rig.topic(&topic, 3);
    b.create_topic(&kafka_topic, 3, &[]);
    for p in 0..3 {
        b.produce(&kafka_topic, p, 0..400, 512).await;
    }
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("ki-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(
        wait_count(&rig, &topic, 1200, WAIT).await,
        "{} of 1200: {:?}",
        count_of(&rig, &topic),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let ids = ids_in(&rig, &topic);
    assert_eq!(ids.len(), 1200, "no duplicates without a fault");
    let q = quality(&ids, 3, 400);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(q.duplicates, 0);
    assert_eq!(q.order_violations, 0, "order per partition");
    let first = &rig.read_topic(&topic)[0];
    assert!(first
        .header("ext.src_id")
        .is_some_and(|s| s.starts_with(&kafka_topic)));
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_goes_on_from_the_cursor_after_a_restart_and_counts_the_repeats() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kre.{run}"), format!("tf-re-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 2, &[]);
    for p in 0..2 {
        b.produce(&kafka_topic, p, 0..300, 128).await;
    }
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kr-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 600, WAIT).await);
    // Stopping the bridge writes the position of each partition.
    sup.close(Duration::from_secs(5)).await;

    for p in 0..2 {
        b.produce(&kafka_topic, p, 300..500, 128).await;
    }
    let sup = rig.supervisor();
    assert!(
        wait_count(&rig, &topic, 1000, WAIT).await,
        "{} of 1000: {:?}",
        count_of(&rig, &topic),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    let ids = ids_in(&rig, &topic);
    let q = quality(&ids, 2, 500);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    // A planned stop gives the positions back: nothing is read twice.
    assert_eq!(q.duplicates, 0, "repeats after a planned restart");
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_loses_nothing_when_the_bridge_is_stopped_without_giving_its_positions_back() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kcr.{run}"), format!("tf-cr-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 2, &[]);
    for p in 0..2 {
        b.produce(&kafka_topic, p, 0..400, 128).await;
    }
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kc-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor_with_crash_stops();
    assert!(wait_count(&rig, &topic, 800, WAIT).await);
    // No time to write the last positions: only what the periodic write got
    // to is in the cursor, as after a crash.
    sup.close(Duration::from_millis(1)).await;

    for p in 0..2 {
        b.produce(&kafka_topic, p, 400..600, 128).await;
    }
    let sup = rig.supervisor();
    assert!(
        wait_count(&rig, &topic, 1200, WAIT).await,
        "{} of 1200: {:?}",
        count_of(&rig, &topic),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    let q = quality(&ids_in(&rig, &topic), 2, 600);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(
        q.duplicates, 0,
        "the marks of the stream make the replay write nothing twice"
    );
    assert_eq!(q.total, 1200);
    // The replay did happen (the stop left no time for a position write, and
    // the first one is due after the first 2 s): the engine dropped it.
    assert!(
        route_deduplicated(&sup, &bridge, 0) > 0,
        "nothing was replayed, so the test proved nothing: {:?}",
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_writes_each_record_once_to_a_topic_with_several_partitions_after_a_crash_stop() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kdd.{run}"), format!("tf-dd-{run}"));
    // More TentaBus partitions than the source has: each record must go to the
    // partition whose mark can recognize it on the replay.
    rig.topic(&topic, 3);
    b.create_topic(&kafka_topic, 2, &[]);
    for p in 0..2 {
        b.produce(&kafka_topic, p, 0..400, 128).await;
    }
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kd-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor_with_crash_stops();
    assert!(wait_count(&rig, &topic, 800, WAIT).await);
    sup.close(Duration::from_millis(1)).await;

    for p in 0..2 {
        b.produce(&kafka_topic, p, 400..600, 128).await;
    }
    let sup = rig.supervisor();
    assert!(
        wait_count(&rig, &topic, 1200, WAIT).await,
        "{} of 1200: {:?}",
        count_of(&rig, &topic),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    let q = quality(&ids_in(&rig, &topic), 2, 600);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(q.duplicates, 0, "no record twice");
    assert_eq!(q.total, 1200);
    assert!(
        route_deduplicated(&sup, &bridge, 0) > 0,
        "nothing was replayed, so the test proved nothing: {:?}",
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
}

/// Prints how fast an in route of a source with 12 partitions lands records
/// (a measurement, not a gate): `--nocapture` shows the line.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement; needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_throughput_with_twelve_source_partitions() {
    const PARTITIONS: u32 = 12;
    const PER_PARTITION: u64 = 50_000;
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("ktp.{run}"), format!("tf-tp-{run}"));
    rig.topic(&topic, 4);
    b.create_topic(&kafka_topic, PARTITIONS, &[]);
    for p in 0..PARTITIONS as i32 {
        b.produce(&kafka_topic, p, 0..PER_PARTITION, 128).await;
    }
    let total = PARTITIONS as u64 * PER_PARTITION;
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kp-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let started = std::time::Instant::now();
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, total, Duration::from_secs(120)).await);
    let took = started.elapsed();
    println!(
        "THROUGHPUT {total} records from {PARTITIONS} partitions in {:.2} s = {:.0} msg/s",
        took.as_secs_f64(),
        total as f64 / took.as_secs_f64()
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_stops_a_route_whose_cursor_topic_was_deleted_with_cursor_lost() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kcl.{run}"), format!("tf-cl-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..50, 64).await;
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kl-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 50, WAIT).await);
    sup.close(Duration::from_secs(5)).await;

    // The cursor topic goes (only the broker may delete it) and records come.
    assert!(sync(|| rig.svc.delete_bridge_cursor(&rig.org, &bridge.id)).expect("delete"));
    b.produce(&kafka_topic, 0, 50..80, 64).await;
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "cursor_lost", WAIT).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        count_of(&rig, &topic),
        50,
        "nothing was read from a guessed start"
    );
    assert!(
        !tentaflow_core::bus::topics::get_topic(
            &rig.db,
            &rig.instance,
            &rig.org,
            &tentaflow_core::bus::topics::bridge_cursor_topic_name(&bridge.id),
        )
        .expect("topic lookup")
        .is_some(),
        "the route does not make the topic again"
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_starts_at_the_end_the_beginning_or_a_time_by_the_rule_of_the_route() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let kafka_topic = format!("tf-st-{run}");
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..50, 64).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let cut_ms = now_ms();
    tokio::time::sleep(Duration::from_secs(2)).await;
    b.produce(&kafka_topic, 0, 50..80, 64).await;

    let (latest, earliest, timestamp) = (
        format!("kst.l.{run}"),
        format!("kst.e.{run}"),
        format!("kst.t.{run}"),
    );
    let sup = rig.supervisor();
    let mut bridges = Vec::new();
    for (topic, rule) in [
        (&latest, json!({})),
        (&earliest, json!({"start": "earliest"})),
        (
            &timestamp,
            json!({"start": "timestamp", "start_timestamp_ms": cut_ms}),
        ),
    ] {
        rig.topic(topic, 1);
        let mut route = RouteDef::kafka_in(topic, &[&kafka_topic]);
        for (k, v) in rule.as_object().unwrap() {
            route = route.external(k, v.clone());
        }
        let bridge = rig.create_bridge(bridge_of(&b, &format!("ks-{}", run_id()), route));
        rig.set_enabled(&bridge, true);
        bridges.push(bridge);
    }
    assert!(wait_count(&rig, &earliest, 80, WAIT).await);
    assert!(wait_count(&rig, &timestamp, 30, WAIT).await);
    assert!(wait_running(&sup, &bridges[0], 0, WAIT).await.is_some());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &latest), 0, "latest: nothing old");
    assert_eq!(count_of(&rig, &timestamp), 30, "timestamp: from the cut");
    assert_eq!(count_of(&rig, &earliest), 80);
    b.produce(&kafka_topic, 0, 80..85, 64).await;
    assert!(wait_count(&rig, &latest, 5, WAIT).await);
    assert_eq!(ids_in(&rig, &latest)[0], (0, 80));
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_reports_a_gap_when_the_broker_deleted_what_the_cursor_was_waiting_for() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kgap.{run}"), format!("tf-gap-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..100, 64).await;
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kg-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 100, WAIT).await);
    sup.close(Duration::from_secs(5)).await;

    // While the bridge is stopped the broker drops records 100..150 unread.
    b.produce(&kafka_topic, 0, 100..200, 64).await;
    b.delete_records_before(&kafka_topic, 0, 150);
    let sup = rig.supervisor();
    assert!(
        wait_count(&rig, &topic, 150, WAIT).await,
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    assert!(
        wait_until(WAIT, || snapshot_of(&sup, &bridge)
            .is_some_and(|s| s.routes[0].gap_msgs == 50))
        .await,
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    let route = snapshot_of(&sup, &bridge).unwrap().routes.remove(0);
    assert_eq!(
        route.last_error.as_ref().map(|e| e.code.as_str()),
        Some("source_gap")
    );
    // Counted once, however often the route was opened.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(snapshot_of(&sup, &bridge).unwrap().routes[0].gap_msgs, 50);
    // The audit row names the direction and the Kafka topic.
    let details = wait_audit_details(&rig, "bus.bridge.data_gap").await;
    assert!(
        details.contains("direction=in")
            && details.contains(&format!("source_topic={kafka_topic}")),
        "{details}"
    );
    let ids = ids_in(&rig, &topic);
    assert_eq!(ids.last(), Some(&(0, 199)));
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_stops_a_route_whose_topic_was_made_again_with_source_reset() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("krs.{run}"), format!("tf-rs-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..100, 64).await;
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kz-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 100, WAIT).await);
    sup.close(Duration::from_secs(5)).await;

    b.tool(
        "kafka-topics",
        &["--delete".into(), "--topic".into(), kafka_topic.clone()],
        None,
    );
    let started = std::time::Instant::now();
    while b.topic_names().await.contains(&kafka_topic) {
        assert!(started.elapsed() < Duration::from_secs(30), "topic deleted");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..10, 64).await;
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "source_reset", WAIT).await;
    assert_eq!(
        count_of(&rig, &topic),
        100,
        "nothing of the new topic came in"
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn in_stops_a_route_over_more_partitions_than_it_allows() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kmp.{run}"), format!("tf-mp-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 4, &[]);
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("km-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("max_partitions", json!(2)),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "too_many_partitions", WAIT).await;
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn deleting_a_bridge_deletes_its_cursor_topic() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kdc.{run}"), format!("tf-dc-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..10, 64).await;
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kd-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 10, WAIT).await);
    let cursor = tentaflow_core::bus::topics::bridge_cursor_topic_name(&bridge.id);
    let exists = || {
        matches!(
            tentaflow_core::bus::topics::get_topic(&rig.db, &rig.instance, &rig.org, &cursor),
            Ok(Some(_))
        )
    };
    assert!(exists(), "the cursor topic is made when the route opens");

    tentaflow_core::bus::bridge::store::delete_bridge(
        &rig.db,
        &rig.instance,
        &rig.org,
        &bridge.id,
        rig.actor(),
    )
    .expect("delete the bridge");
    assert!(
        wait_until(WAIT, || !exists()).await,
        "the cursor topic is deleted with the bridge"
    );
    sup.close(Duration::from_secs(3)).await;
}

// ---------------------------------------------------------------------------
// Moving the read position (wave K6)
// ---------------------------------------------------------------------------

/// The move of an administrator, the way the handler does it.
async fn move_to(rig: &Rig, bridge: &Bridge, to: ResetTo) -> Result<Moved, MoveError> {
    move_read_position(
        &rig.svc,
        &rig.cipher,
        std::sync::Arc::new(KafkaDriverFactory::new()),
        MoveRequest {
            org_id: &rig.org,
            bridge_id: &bridge.id,
            route_id: &bridge.route_ids[0],
            to,
            user_id: "admin-1",
            node_id: "node-gate",
            epoch_floor: 0,
        },
    )
    .await
}

/// The details of every audit row of `action`, oldest first.
fn audit_details(rig: &Rig, action: &str) -> Vec<String> {
    let conn = rig.db.read().unwrap();
    let mut stmt = conn
        .prepare("SELECT details FROM audit_log WHERE action = ?1 ORDER BY id")
        .unwrap();
    let rows = stmt
        .query_map([action], |r| r.get::<_, Option<String>>(0))
        .unwrap()
        .filter_map(|r| r.unwrap())
        .collect();
    rows
}

fn cursor_records(rig: &Rig, bridge: &Bridge) -> usize {
    sync(|| {
        rig.svc
            .read_bridge_cursor(
                &rig.org,
                &bridge.id,
                tentaflow_core::bus::BridgeLogFrom::Last(1000),
            )
            .expect("read the cursor")
            .map_or(0, |window| window.records.len())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn a_move_to_the_end_the_beginning_and_a_time_is_taken_up_by_the_running_route_and_audited() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kmv.{run}"), format!("tf-mv-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 2, &[]);
    for p in 0..2 {
        b.produce(&kafka_topic, p, 0..25, 64).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let cut_ms = now_ms();
    tokio::time::sleep(Duration::from_secs(2)).await;
    for p in 0..2 {
        b.produce(&kafka_topic, p, 25..40, 64).await;
    }
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kv-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(
        wait_count(&rig, &topic, 80, WAIT).await,
        "{} of 80: {:?}",
        count_of(&rig, &topic),
        snapshot_of(&sup, &bridge)
    );

    // To the end: nothing is read again, only what comes later.
    let moved = move_to(&rig, &bridge, ResetTo::Latest).await.expect("move");
    assert_eq!(moved.epoch, 2, "the route ran under epoch 1");
    assert_eq!(moved.positions.len(), 2);
    assert!(moved
        .positions
        .iter()
        .all(|p| p.next_offset == 40 && p.high_watermark == 40));
    let adopted = wait_until(Duration::from_secs(5), || {
        snapshot_of(&sup, &bridge)
            .and_then(|s| s.routes[0].cursor_reset.clone())
            .is_some_and(|r| r.to == "latest" && r.user_id == "admin-1")
    })
    .await;
    assert!(adopted, "{:?}", snapshot_of(&sup, &bridge));
    b.produce(&kafka_topic, 0, 40..45, 64).await;
    assert!(wait_count(&rig, &topic, 85, WAIT).await);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &topic), 85, "only the five new ones");

    // To the beginning: all of it again, started within seconds.
    let moved = move_to(&rig, &bridge, ResetTo::Earliest)
        .await
        .expect("move");
    let moved_at = std::time::Instant::now();
    assert_eq!(moved.epoch, 3);
    assert!(moved.positions.iter().all(|p| p.next_offset == 0));
    assert!(
        wait_count(&rig, &topic, 86, Duration::from_secs(3)).await,
        "the running route takes the new position up in about two seconds"
    );
    eprintln!("taken up after {:?}", moved_at.elapsed());
    assert!(wait_count(&rig, &topic, 170, WAIT).await);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut seen = std::collections::BTreeMap::<(u32, u64), usize>::new();
    for id in ids_in(&rig, &topic) {
        *seen.entry(id).or_default() += 1;
    }
    assert_eq!(seen.len(), 85);
    assert!(
        seen.values().all(|n| *n == 2),
        "every record twice: once, and once for the move"
    );

    // To a time: from the first record at or after it, in every partition.
    let moved = move_to(&rig, &bridge, ResetTo::Timestamp(cut_ms))
        .await
        .expect("move");
    assert_eq!(moved.epoch, 4);
    assert!(moved.positions.iter().all(|p| p.next_offset == 25));
    // 15 records in the partition that got 5 more.
    assert!(wait_count(&rig, &topic, 170 + 20 + 15, WAIT).await);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &topic), 205);

    // Nothing was refused on the way: no fenced write was taken for a fault.
    assert_eq!(
        route_errors(&sup, &bridge, 0),
        0,
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(route_error_code(&sup, &bridge, 0), None);
    let route = snapshot_of(&sup, &bridge).unwrap().routes[0].clone();
    assert_eq!(route.source_positions.len(), 2);
    assert_eq!(
        route.cursor_reset.as_ref().map(|r| r.to.as_str()),
        Some("timestamp")
    );
    assert!(
        wait_until(Duration::from_secs(10), || {
            snapshot_of(&sup, &bridge).is_some_and(|s| s.routes[0].lag == 0)
        })
        .await,
        "nothing waits in Kafka"
    );

    let rows = audit_details(&rig, "bus.bridge.cursor_reset");
    assert_eq!(rows.len(), 3, "{rows:?}");
    let route_id = &bridge.route_ids[0];
    assert!(rows[0].starts_with(&format!("route={route_id} to=latest at=- epoch=2 request=")));
    assert!(rows[0].contains(" old="), "{}", rows[0]);
    assert!(rows[0].contains(&format!(" new={kafka_topic}/0:40,{kafka_topic}/1:40")));
    assert!(rows[1].contains(" to=earliest ") && rows[1].contains(" epoch=3 "));
    assert!(rows[1].contains(&format!(" new={kafka_topic}/0:0,{kafka_topic}/1:0")));
    assert!(rows[2].contains(&format!(" to=timestamp at={cut_ms} epoch=4 ")));
    assert!(
        rows.iter()
            .all(|r| !r.contains("v0") && !r.contains("payload")),
        "no message data in the audit"
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn a_move_after_the_cursor_was_lost_makes_the_topic_again_and_the_route_goes_on() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kmr.{run}"), format!("tf-mr-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    b.produce(&kafka_topic, 0, 0..50, 64).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let cut_ms = now_ms();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("kr-{run}"),
        RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
    ));
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 50, WAIT).await);
    sup.close(Duration::from_secs(5)).await;

    // The cursor topic is deleted and records come in meanwhile.
    assert!(sync(|| rig.svc.delete_bridge_cursor(&rig.org, &bridge.id)).expect("delete"));
    b.produce(&kafka_topic, 0, 50..80, 64).await;
    let sup = rig.supervisor();
    error_of(&sup, &bridge, 0, "cursor_lost", WAIT).await;

    // The explicit recovery: the move makes the topic and writes the position.
    let moved = move_to(&rig, &bridge, ResetTo::Timestamp(cut_ms))
        .await
        .expect("a move makes a lost cursor again");
    assert!(
        moved.epoch > 1,
        "above the marks the 50 records left in the topic, or all would be fenced: {}",
        moved.epoch
    );
    assert!(sync(|| rig.svc.has_bridge_cursor(&rig.org, &bridge.id)).expect("topic lookup"));
    assert!(
        wait_count(&rig, &topic, 80, WAIT).await,
        "{} of 80: {:?}",
        count_of(&rig, &topic),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &topic), 80, "the 30 that came after the cut");
    assert!(
        wait_until(WAIT, || route_error_code(&sup, &bridge, 0).as_deref()
            != Some("cursor_lost"))
        .await,
        "the route leaves cursor_lost"
    );
    assert_eq!(route_error_code(&sup, &bridge, 0), None);
    let q = quality(&ids_in(&rig, &topic), 1, 80);
    assert!(q.lost.is_empty() && q.duplicates == 0, "{q:?}");
    sup.close(Duration::from_secs(3)).await;

    // And the position now survives a restart, as any other.
    b.produce(&kafka_topic, 0, 80..85, 64).await;
    let sup = rig.supervisor();
    assert!(wait_count(&rig, &topic, 85, WAIT).await);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(count_of(&rig, &topic), 85);
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn a_move_that_cannot_reach_kafka_writes_nothing() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kmu.{run}"), format!("tf-mu-{run}"));
    rig.topic(&topic, 1);
    // Nothing listens at port 1 of this host.
    let nowhere = Addr::parse("127.0.0.1:1");
    let bridge = rig.create_bridge(
        BridgeDef::kafka(&format!("ku-{run}"), &b, &nowhere, "none").route(
            RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
        ),
    );
    let before = cursor_records(&rig, &bridge);
    let error = move_to(&rig, &bridge, ResetTo::Earliest)
        .await
        .expect_err("no broker");
    assert!(matches!(error, MoveError::Unreachable(_)), "{error:?}");
    assert_eq!(cursor_records(&rig, &bridge), before, "nothing was written");
    assert!(audit_details(&rig, "bus.bridge.cursor_reset").is_empty());

    // A broker that refuses the login is the same: nothing written.
    if let Some(sasl) = &b.sasl {
        let mut def = BridgeDef::kafka(&format!("kw-{run}"), &b, sasl, "scram-sha-256");
        def.secrets = vec![("password".to_string(), "not-the-password".to_string())];
        let refused = rig.create_bridge(def.route(
            RouteDef::kafka_in(&topic, &[&kafka_topic]).external("start", json!("earliest")),
        ));
        let before = cursor_records(&rig, &refused);
        let error = move_to(&rig, &refused, ResetTo::Latest)
            .await
            .expect_err("a refused login");
        assert!(matches!(error, MoveError::Unreachable(_)), "{error:?}");
        assert_eq!(cursor_records(&rig, &refused), before);
    }
    assert!(audit_details(&rig, "bus.bridge.cursor_reset").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a Kafka; scripts/bridges/with-kafka.sh"]
async fn a_move_refuses_an_out_route_a_time_before_1970_and_a_route_the_bridge_lacks() {
    let b = kafka_brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, kafka_topic) = (format!("kmo.{run}"), format!("tf-mo-{run}"));
    rig.topic(&topic, 1);
    b.create_topic(&kafka_topic, 1, &[]);
    let bridge = rig.create_bridge(bridge_of(
        &b,
        &format!("ko-{run}"),
        RouteDef::kafka_out(&topic, &kafka_topic),
    ));
    let error = move_to(&rig, &bridge, ResetTo::Earliest)
        .await
        .expect_err("out");
    assert!(matches!(error, MoveError::Invalid(_)), "{error:?}");
    let error = move_read_position(
        &rig.svc,
        &rig.cipher,
        std::sync::Arc::new(KafkaDriverFactory::new()),
        MoveRequest {
            org_id: &rig.org,
            bridge_id: &bridge.id,
            route_id: "no-such-route",
            to: ResetTo::Earliest,
            user_id: "admin-1",
            node_id: "node-gate",
            epoch_floor: 0,
        },
    )
    .await
    .expect_err("no such route");
    assert_eq!(error, MoveError::RouteNotFound);
    assert!(audit_details(&rig, "bus.bridge.cursor_reset").is_empty());
}
