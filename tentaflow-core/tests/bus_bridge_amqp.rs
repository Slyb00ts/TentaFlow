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
use tentaflow_core::bus::PublishRecord;

fn run_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

const WAIT: Duration = Duration::from_secs(60);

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

// ---------------------------------------------------------------------------
// The driver on its own: redelivery, stale tokens, create_queue
// ---------------------------------------------------------------------------

mod driver_level {}
