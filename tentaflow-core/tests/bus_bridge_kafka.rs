// =============================================================================
// File: tests/bus_bridge_kafka.rs - the Kafka bridge against a real Kafka
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 18.13. Like `bus_bridge_amqp.rs`,
// every test runs the REAL runtime (`BusService`, `store`, `BridgeSupervisor`)
// with the real Kafka driver; what reaches the broker is read back by a raw
// client of the vendored rskafka (`KafkaBrokers::read_all`), and the topics
// with their own limits are made with the Kafka tools. This file holds the out
// routes (wave K3); the in routes come with wave K4.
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
use tentaflow_core::bus::bridge::kafka::murmur2::partition_for_key;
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
    }
}

/// A bridge to the PLAINTEXT listener (no login) with one out route.
fn bridge_of(b: &KafkaBrokers, name: &str, route: RouteDef) -> BridgeDef {
    BridgeDef::kafka(name, b, &b.plain, "none").route(route)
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
