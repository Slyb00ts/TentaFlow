// =============================================================================
// File: tests/bus_bridge_mqtt.rs - the MQTT bridge against real brokers
// =============================================================================
// SUM/tentabus/PLAN-M5-MOSTKI.md section 7, "Integracyjne z prawdziwymi
// brokerami". Every test here runs the REAL runtime: a `BusService` over the
// real migrations, bridges created through `bus::bridge::store`, the real
// `BridgeSupervisor` and the real MQTT driver. What reaches the broker is read
// by a raw client (`Tap`) and what goes in is written by a raw client (`feed`),
// so an assertion on "the wire" is an assertion on what a foreign client sees.
//
//   scripts/bus-bridge-gates.sh          (starts tests/bridges/docker-compose.yml)
//
// or by hand:
//   TENTAFLOW_BRIDGE_TEST_MQTT_URL=mqtt://127.0.0.1:19883 ... \
//     cargo test -p tentaflow-core --test bus_bridge_mqtt -- --ignored --test-threads=4
//
// Environment: see `tests/bridges/common.rs` (`brokers`). Each test makes its
// own topics, MQTT topics and instance id from a random run id, so the tests
// can share one broker and run side by side.
// =============================================================================

#[path = "bridges/common.rs"]
mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{json, Value};

use common::*;

fn run_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

const WAIT: Duration = Duration::from_secs(60);

/// The wire seen from outside, checked for the 1000 messages of the roundtrip.
fn check_out_wire(wires: &[Wire], rig: &Rig, topic: &str, v5: bool, mqtt_topic: &str) {
    let instance8 = rig.instance.rsplit('-').next().unwrap()[..8].to_string();
    let mut msg_ids = BTreeSet::new();
    for w in wires {
        assert_eq!(w.topic, mqtt_topic);
        assert_eq!(w.qos, 1);
        if v5 {
            assert_eq!(
                w.content_type.as_deref(),
                Some("application/octet-stream"),
                "content type on the wire"
            );
            assert_eq!(
                w.prop("app-trace"),
                Some("gate"),
                "a user header is carried"
            );
            let (p, seq) = parse_id(&w.payload).expect("payload id");
            assert_eq!(
                w.prop("app-key"),
                Some(format!("key-{p}-{seq}").as_str()),
                "the record key travels in the header the mapping names"
            );
            assert_eq!(w.prop("tf-hops"), Some("1"));
            assert!(w.prop("tf-bridge-origin").is_some());
            let id = w.prop("tf-msg-id").expect("tf-msg-id");
            assert!(id.starts_with(&format!("{instance8}/{topic}/{p}/")), "{id}");
            msg_ids.insert(id.to_string());
        } else {
            assert!(w.props.is_empty(), "3.1.1 has no headers");
        }
    }
    if v5 {
        assert_eq!(
            msg_ids.len(),
            wires.len(),
            "tf-msg-id is unique per message"
        );
    }
}

async fn roundtrip(version: &str) {
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let (out_topic, in_topic) = (format!("gate.{run}.out"), format!("gate.{run}.in"));
    let (mqtt_out, mqtt_in) = (format!("gate/{run}/o"), format!("gate/{run}/i"));
    rig.topic(&out_topic, 2);
    rig.topic(&in_topic, 1);
    let v5 = version == "v5";

    let tap = Tap::start(
        &b,
        &b.plain,
        &mqtt_out,
        TapOptions {
            v5,
            ..Default::default()
        },
    )
    .await;

    let bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("rt-{run}"), &b, &b.plain, version)
            .route(RouteDef::out(&out_topic, &mqtt_out, 1).mapping(json!({
                "content_type": {"fixed": "application/octet-stream"},
                "headers": {"extra": {"app-key": {"cel": "key"}}},
            })))
            .route(
                // MQTT 3.1.1 has no user properties: no key travels with it.
                RouteDef::inbound(&in_topic, &format!("{mqtt_in}/#"), 1).mapping(if v5 {
                    json!({"key": {"cel": "headers[\"app-key\"]"}})
                } else {
                    json!({})
                }),
            ),
    );
    rig.set_enabled(&bridge, true);

    // Out: 2 partitions x 500 messages with keys and a header.
    for p in 0..2 {
        rig.publish_seq(&out_topic, p, 0..500, 1024, &[("app-trace", "gate")], true);
    }
    let sup = rig.supervisor();
    assert!(
        wait_running(&sup, &bridge, 1, WAIT).await.is_some(),
        "the in route never ran: {:?}",
        snapshot_of(&sup, &bridge)
    );
    assert!(
        tap.wait_for(1000, WAIT).await,
        "out: {} of 1000 messages reached the broker; {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let wires = tap.wires();
    assert_eq!(wires.len(), 1000, "no duplicates without a fault");
    check_out_wire(&wires, &rig, &out_topic, v5, &mqtt_out);
    let q = quality(&tap.ids(), 2, 500);
    assert!(
        q.lost.is_empty(),
        "lost: {:?}",
        &q.lost[..q.lost.len().min(5)]
    );
    assert_eq!(q.duplicates, 0);
    assert_eq!(q.order_violations, 0, "order per partition");
    assert_eq!(
        snapshot_of(&sup, &bridge).unwrap().protocol.as_deref(),
        Some(if v5 { "mqtt 5" } else { "mqtt 3.1.1" })
    );

    // In: 1000 messages, with a key header, a user header and a content type.
    let topic = mqtt_in.clone();
    feed(&b, &b.plain, v5, 1000, 200, move |i| Feed {
        topic: format!("{topic}/x{}", i % 7),
        payload: payload(0, i, 1024),
        props: vec![
            ("app-key".into(), format!("key-0-{i}")),
            ("app-trace".into(), "gate".into()),
        ],
        content_type: Some("application/json".into()),
        retain: false,
        qos: 1,
    })
    .await
    .expect("feed");
    assert!(
        wait_until(WAIT, || rig.count(&in_topic) >= 1000).await,
        "in: {} of 1000 messages reached the topic; {:?}",
        rig.count(&in_topic),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let records = rig.read_topic(&in_topic);
    assert_eq!(records.len(), 1000);
    let ids: Vec<_> = records
        .iter()
        .filter_map(|r| parse_id(&r.payload))
        .collect();
    let q = quality(&ids, 1, 1000);
    assert!(q.lost.is_empty() && q.duplicates == 0, "{q:?}");
    assert_eq!(q.order_violations, 0, "arrival order is kept");
    for r in &records {
        let (_, seq) = parse_id(&r.payload).unwrap();
        if v5 {
            assert_eq!(r.key.as_deref(), Some(format!("key-0-{seq}").as_str()));
        }
        assert!(r.header("ext.src_id").is_some());
        assert!(r.header("ext.source").is_some());
        if v5 {
            assert_eq!(
                r.header("app-trace"),
                Some("gate"),
                "a user property becomes a header"
            );
            assert_eq!(r.header("content-type"), Some("application/json"));
        }
    }
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn roundtrip_of_1000_messages_in_both_directions_on_mqtt_5() {
    roundtrip("v5").await;
}

// ---------------------------------------------------------------------------
// Field policy: what goes out on the wire
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_mask_and_a_hash_for_the_bridge_key_are_what_the_wire_carries() {
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, mqtt) = (format!("pol.{run}"), format!("pol/{run}"));
    rig.topic(&topic, 1);
    let tap = Tap::start(&b, &b.plain, &mqtt, TapOptions::default()).await;
    let bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("pol-{run}"), &b, &b.plain, "v5")
            .route(RouteDef::out(&topic, &mqtt, 1)),
    );
    let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
    tentaflow_core::bus::field_policies::set_policy(
        &rig.db,
        &rig.instance,
        ORG,
        &topic,
        "api_key",
        &bridge.key_uid,
        tentaflow_core::bus::field_policies::Direction::Read,
        &set(&["id", "ssn", "name"]),
        &Default::default(),
        &set(&["ssn"]),
        &set(&["name"]),
        tentaflow_core::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("read rule of the bridge key");
    rig.svc
        .field_hash_keys()
        .get_or_create(ORG)
        .expect("the organization hash key");
    rig.set_enabled(&bridge, true);
    let records = (0..20)
        .map(|i| tentaflow_core::bus::PublishRecord {
            key: None,
            headers: Vec::new(),
            payload: Bytes::from(
                json!({"id": i, "name": "Jan Kowalski", "ssn": "123-45-6789", "diagnosis": "confidential"})
                    .to_string(),
            ),
            timestamp_ms: now_ms(),
            schema_id: 0,
            seq: None,
        })
        .collect();
    rig.publish_raw(&topic, Some(0), records);
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(20, WAIT).await,
        "{} of 20: {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    for w in tap.wires() {
        let text = String::from_utf8_lossy(&w.payload).into_owned();
        for secret in ["Jan Kowalski", "123-45-6789", "confidential", "diagnosis"] {
            assert!(
                !text.contains(secret),
                "'{secret}' left on the wire: {text}"
            );
        }
        let v: Value = serde_json::from_slice(&w.payload).expect("json on the wire");
        assert!(v["id"].is_number(), "{text}");
        assert_eq!(
            v["ssn"],
            json!("********789"),
            "mask keeps the last three: {text}"
        );
        let name = v["name"].as_str().expect("hashed name");
        assert_eq!(name.len(), 64, "a SHA-256 sized hex hash: {text}");
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()), "{text}");
    }
    sup.close(Duration::from_secs(3)).await;
}
