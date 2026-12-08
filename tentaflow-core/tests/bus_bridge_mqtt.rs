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
use tentaflow_core::bus::bridge::status::BridgeState;
use tentaflow_core::bus::bridge::supervisor::BridgeSupervisor;

const IGNORE: &str = "needs docker brokers; scripts/bus-bridge-gates.sh";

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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn roundtrip_of_1000_messages_in_both_directions_on_mqtt_3_1_1() {
    roundtrip("v3").await;
}

/// The same roundtrip against EMQX 5 when the gate script started it
/// (`--profile emqx`); a plain skip otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn out_and_in_work_against_emqx_5() {
    let Some(url) = std::env::var("TENTAFLOW_BRIDGE_TEST_EMQX_URL")
        .ok()
        .filter(|u| !u.is_empty())
    else {
        eprintln!(
            "skipped: TENTAFLOW_BRIDGE_TEST_EMQX_URL is not set (the emqx profile is not up)"
        );
        return;
    };
    let addr = Addr::parse(&url);
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let (out_topic, in_topic) = (format!("emqx.{run}.out"), format!("emqx.{run}.in"));
    rig.topic(&out_topic, 1);
    rig.topic(&in_topic, 1);
    let mqtt_out = format!("emqx/{run}/o");
    let tap = Tap::start(
        &b,
        &addr,
        &mqtt_out,
        TapOptions {
            credentials: false,
            ..Default::default()
        },
    )
    .await;
    let bridge = rig.create_bridge(
        BridgeDef::mqtt_anonymous(&format!("emqx-{run}"), &addr, "v5")
            .route(RouteDef::out(&out_topic, &mqtt_out, 1))
            .route(RouteDef::inbound(&in_topic, &format!("emqx/{run}/i/#"), 1)),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&out_topic, 0, 0..1000, 256, &[], false);
    let sup = rig.supervisor();
    assert!(wait_running(&sup, &bridge, 1, WAIT).await.is_some());
    assert!(tap.wait_for(1000, WAIT).await, "{} of 1000", tap.len());
    // EMQX takes the credentials the feed helper sends and ignores them.
    let t = format!("emqx/{run}/i/a");
    feed(&b, &addr, true, 500, 100, move |i| Feed {
        topic: t.clone(),
        payload: payload(0, i, 256),
        props: Vec::new(),
        content_type: None,
        retain: false,
        qos: 1,
    })
    .await
    .expect("feed");
    assert!(wait_until(WAIT, || rig.count(&in_topic) >= 500).await);
    let version = snapshot_of(&sup, &bridge).unwrap().protocol;
    assert_eq!(version.as_deref(), Some("mqtt 5"));
    sup.close(Duration::from_secs(3)).await;
}

// ---------------------------------------------------------------------------
// TLS and mTLS
// ---------------------------------------------------------------------------

/// 100 messages out through `bridge`, to a plain tap on the same broker.
async fn out_reaches_the_broker(rig: &Rig, b: &Brokers, mk: impl FnOnce(&str) -> BridgeDef) {
    let run = run_id();
    let (topic, mqtt) = (format!("tls.{run}.out"), format!("tls/{run}/o"));
    rig.topic(&topic, 1);
    let tap = Tap::start(b, &b.plain, &mqtt, TapOptions::default()).await;
    let bridge =
        rig.create_bridge(mk(&format!("tls-{run}")).route(RouteDef::out(&topic, &mqtt, 1)));
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..100, 128, &[], false);
    let sup = rig.supervisor();
    assert!(
        tap.wait_for(100, WAIT).await,
        "{} of 100 reached the broker; {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn tls_with_a_server_certificate_and_a_password_works() {
    let b = brokers();
    let rig = Rig::new();
    let addr = Brokers::need("tls", &b.tls).clone();
    let ca = b.cert("ca.crt");
    out_reaches_the_broker(&rig, &b, |name| {
        BridgeDef::mqtt(name, &b, &addr, "v5").tls(json!({"mode": "server", "ca_pem": ca}))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn mtls_with_a_client_certificate_and_no_password_works() {
    let b = brokers();
    let rig = Rig::new();
    let addr = Brokers::need("mtls", &b.mtls).clone();
    let (ca, cert, key) = (b.cert("ca.crt"), b.cert("client.crt"), b.cert("client.key"));
    out_reaches_the_broker(&rig, &b, |name| {
        BridgeDef::mqtt(name, &b, &addr, "v5")
            .tls(json!({"mode": "mutual", "ca_pem": ca, "client_cert_pem": cert}))
            .auth(json!({"mechanism": "external"}))
            .no_secrets()
            .secret("client_key_pem", &key)
    })
    .await;
}

/// The state a bridge settles in when it cannot connect, as the runtime shows
/// it: `(code of the last error, state of the route)`.
async fn failure_of(
    rig: &Rig,
    sup: &BridgeSupervisor,
    bridge: &Bridge,
    code: Option<&str>,
    within: Duration,
) -> (Option<String>, Option<BridgeState>) {
    let _ = rig;
    let got = wait_until(within, || match code {
        Some(c) => route_error_code(sup, bridge, 0).as_deref() == Some(c),
        None => route_error_code(sup, bridge, 0).is_some(),
    })
    .await;
    assert!(
        got,
        "no error with code {code:?} in {within:?}: {:?}",
        snapshot_of(sup, bridge)
    );
    (
        route_error_code(sup, bridge, 0),
        route_state(sup, bridge, 0),
    )
}

async fn tls_failure(
    mk: impl FnOnce(&Brokers) -> BridgeDef,
) -> (Option<String>, Option<BridgeState>) {
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("badtls.{run}");
    rig.topic(&topic, 1);
    let bridge =
        rig.create_bridge(mk(&b).route(RouteDef::out(&topic, &format!("badtls/{run}"), 1)));
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..10, 64, &[], false);
    let sup = rig.supervisor();
    let result = failure_of(
        &rig,
        &sup,
        &bridge,
        Some("tls_certificate"),
        Duration::from_secs(40),
    )
    .await;
    // Nothing was committed: the backlog stays in TentaBus.
    assert_eq!(route_msgs(&sup, &bridge, 0), 0);
    sup.close(Duration::from_secs(3)).await;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_certificate_from_an_untrusted_ca_is_tls_certificate() {
    let (code, state) = tls_failure(|b| {
        let addr = Brokers::need("tls", &b.tls).clone();
        BridgeDef::mqtt("untrusted", b, &addr, "v5")
            .tls(json!({"mode": "server", "ca_pem": b.cert("other-ca.crt")}))
    })
    .await;
    assert_eq!(code.as_deref(), Some("tls_certificate"));
    assert_eq!(
        state,
        Some(BridgeState::ConfigInvalid),
        "a bad certificate is a configuration failure, not a retry"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn an_expired_server_certificate_is_tls_certificate() {
    let (code, state) = tls_failure(|b| {
        let addr = Brokers::need("expired", &b.expired).clone();
        BridgeDef::mqtt("expired", b, &addr, "v5")
            .tls(json!({"mode": "server", "ca_pem": b.cert("ca.crt")}))
    })
    .await;
    assert_eq!(code.as_deref(), Some("tls_certificate"));
    assert_eq!(state, Some(BridgeState::ConfigInvalid));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_certificate_for_another_host_name_is_tls_certificate() {
    let (code, state) = tls_failure(|b| {
        let addr = Brokers::need("othername", &b.othername).clone();
        BridgeDef::mqtt("othername", b, &addr, "v5")
            .tls(json!({"mode": "server", "ca_pem": b.cert("ca.crt")}))
    })
    .await;
    assert_eq!(code.as_deref(), Some("tls_certificate"));
    assert_eq!(state, Some(BridgeState::ConfigInvalid));
}

/// A client certificate the broker's CA did not sign is refused by the broker
/// during the handshake. The bridge must not mistake it for a transient fault.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_client_certificate_the_broker_does_not_trust_never_connects() {
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let topic = format!("badclient.{run}");
    rig.topic(&topic, 1);
    let addr = Brokers::need("mtls", &b.mtls).clone();
    let bridge = rig.create_bridge(
        BridgeDef::mqtt("intruder", &b, &addr, "v5")
            .tls(json!({
                "mode": "mutual",
                "ca_pem": b.cert("ca.crt"),
                "client_cert_pem": b.cert("other-client.crt"),
            }))
            .auth(json!({"mechanism": "external"}))
            .no_secrets()
            .secret("client_key_pem", &b.cert("other-client.key"))
            .route(RouteDef::out(&topic, &format!("badclient/{run}"), 1)),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..10, 64, &[], false);
    let sup = rig.supervisor();
    let (code, state) = failure_of(&rig, &sup, &bridge, None, Duration::from_secs(40)).await;
    assert!(
        matches!(code.as_deref(), Some("tls_handshake" | "tls_certificate")),
        "{code:?}"
    );
    assert_ne!(state, Some(BridgeState::Running));
    assert_eq!(route_msgs(&sup, &bridge, 0), 0);
    sup.close(Duration::from_secs(3)).await;
}

// ---------------------------------------------------------------------------
// Login
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_refused_login_ends_in_access_refused_with_the_retries_held_back() {
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, mqtt) = (format!("auth.{run}"), format!("auth/{run}"));
    rig.topic(&topic, 1);
    let tap = Tap::start(&b, &b.plain, &mqtt, TapOptions::default()).await;
    let bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("auth-{run}"), &b, &b.plain, "v5")
            .secret("password", "not-the-password")
            .route(RouteDef::out(&topic, &mqtt, 1)),
    );
    rig.set_enabled(&bridge, true);
    rig.publish_seq(&topic, 0, 0..50, 64, &[], false);
    let started_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let sup = rig.supervisor();

    // Three refusals, then the route says so and stops trying.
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
    let attempts_then = b.refused_logins_since(started_unix);
    assert_eq!(attempts_then, 3, "three logins, then the access is paused");
    tokio::time::sleep(Duration::from_secs(15)).await;
    // The route's error counter keeps counting the pump's retries against the
    // paused access; what must stop is the traffic to the broker.
    assert_eq!(
        b.refused_logins_since(started_unix),
        attempts_then,
        "no further login while the access is held back (one per ten minutes)"
    );
    let snap = snapshot_of(&sup, &bridge).unwrap();
    assert_eq!(snap.routes[0].state, BridgeState::AccessRefused);
    assert_eq!(tap.len(), 0, "nothing went out");

    // The right password reaches the running bridge: it connects at once.
    rig.set_secret(&bridge, "password", &b.pass);
    assert!(
        tap.wait_for(50, WAIT).await,
        "after the fix {} of 50: {:?}",
        tap.len(),
        snapshot_of(&sup, &bridge)
    );
    assert_eq!(
        route_state(&sup, &bridge, 0),
        Some(BridgeState::Running),
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    sup.close(Duration::from_secs(3)).await;
}

// ---------------------------------------------------------------------------
// In routes: retained messages and the persistent session
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_retained_message_is_delivered_with_its_header_or_ignored_by_choice() {
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let (deliver, ignore) = (format!("ret.{run}.deliver"), format!("ret.{run}.ignore"));
    rig.topic(&deliver, 1);
    rig.topic(&ignore, 1);
    let (f_del, f_ign) = (format!("ret/{run}/d/#"), format!("ret/{run}/i/#"));
    // The broker already holds a retained message for each filter.
    publish_retained(
        &b,
        &b.plain,
        &format!("ret/{run}/d/state"),
        b"retained-for-deliver",
    )
    .await;
    publish_retained(
        &b,
        &b.plain,
        &format!("ret/{run}/i/state"),
        b"retained-for-ignore",
    )
    .await;

    let bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("ret-{run}"), &b, &b.plain, "v5")
            .route(RouteDef::inbound(&deliver, &f_del, 1))
            .route(RouteDef::inbound(&ignore, &f_ign, 1).external("retained", json!("ignore"))),
    );
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(
        wait_until(WAIT, || rig.count(&deliver) >= 1).await,
        "{:?}",
        snapshot_of(&sup, &bridge)
    );
    let rec = &rig.read_topic(&deliver)[0];
    assert_eq!(rec.payload, b"retained-for-deliver");
    assert_eq!(rec.header("mqtt.retained"), Some("1"), "{:?}", rec.headers);

    // A live message on the ignoring route shows the route works; the retained one never came.
    let t = format!("ret/{run}/i/live");
    feed(&b, &b.plain, true, 1, 4, move |_| Feed {
        topic: t.clone(),
        payload: Bytes::from_static(b"live"),
        props: Vec::new(),
        content_type: None,
        retain: false,
        qos: 1,
    })
    .await
    .unwrap();
    assert!(wait_until(WAIT, || rig.count(&ignore) >= 1).await);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let got = rig.read_topic(&ignore);
    assert_eq!(
        got.len(),
        1,
        "{:?}",
        got.iter()
            .map(|r| String::from_utf8_lossy(&r.payload).into_owned())
            .collect::<Vec<_>>()
    );
    assert_eq!(got[0].payload, b"live");
    sup.close(Duration::from_secs(3)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn the_persistent_session_redelivers_what_arrived_while_the_route_was_released() {
    for version in ["v5", "v3"] {
        let b = brokers();
        let rig = Rig::new();
        let run = run_id();
        let (topic, filter) = (format!("sess.{run}"), format!("sess/{run}/#"));
        rig.topic(&topic, 1);
        let bridge = rig.create_bridge(
            BridgeDef::mqtt(&format!("sess-{run}"), &b, &b.plain, version)
                .route(RouteDef::inbound(&topic, &filter, 1)),
        );
        rig.set_enabled(&bridge, true);
        let sup = rig.supervisor();
        assert!(wait_running(&sup, &bridge, 0, WAIT).await.is_some());
        tokio::time::sleep(Duration::from_millis(500)).await;
        let v5 = version == "v5";
        let publish = |from: u64, to: u64| {
            let t = format!("sess/{run}/a");
            let b = b.clone();
            async move {
                feed(&b, &b.plain, v5, to - from, 100, move |i| Feed {
                    topic: t.clone(),
                    payload: payload(0, from + i, 128),
                    props: Vec::new(),
                    content_type: None,
                    retain: false,
                    qos: 1,
                })
                .await
                .expect("feed")
            }
        };
        publish(0, 200).await;
        assert!(
            wait_until(WAIT, || rig.count(&topic) >= 200).await,
            "{version}: {}",
            rig.count(&topic)
        );

        // The bridge is switched off: the route's client leaves, its session stays.
        rig.set_enabled(&bridge, false);
        assert!(
            wait_until(WAIT, || route_state(&sup, &bridge, 0)
                != Some(BridgeState::Running))
            .await,
            "{version}: {:?}",
            snapshot_of(&sup, &bridge)
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        publish(200, 700).await;
        assert_eq!(
            rig.count(&topic),
            200,
            "{version}: nothing arrives while it is off"
        );

        // Back on: the session hands over the 500 it kept.
        rig.set_enabled(&bridge, true);
        assert!(
            wait_until(WAIT, || rig.count(&topic) >= 700).await,
            "{version}: {} of 700: {:?}",
            rig.count(&topic),
            snapshot_of(&sup, &bridge)
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        let ids: Vec<_> = rig.ids_of(&topic);
        let q = quality(&ids, 1, 700);
        assert!(
            q.lost.is_empty(),
            "{version}: lost {:?}",
            &q.lost[..q.lost.len().min(5)]
        );
        assert_eq!(
            q.duplicates, 0,
            "{version}: a clean release redelivers nothing twice"
        );
        assert_eq!(q.order_violations, 0);
        sup.close(Duration::from_secs(3)).await;
    }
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

// ---------------------------------------------------------------------------
// Schema validation `dlq` on an in route
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs docker brokers; scripts/bus-bridge-gates.sh"]
async fn a_message_that_breaks_the_schema_of_the_topic_goes_to_the_dead_letters() {
    use tentaflow_core::bus::schema_registry::{registry, SchemaType};
    use tentaflow_core::bus::topics::ValidationMode;
    let b = brokers();
    let rig = Rig::new();
    let run = run_id();
    let (topic, filter) = (format!("schema.{run}"), format!("schema/{run}/#"));
    rig.topic(&topic, 1);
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
                validation: Some(ValidationMode::Dlq),
                ..Default::default()
            },
        )
    })
    .expect("topic schema");
    let bridge = rig.create_bridge(
        BridgeDef::mqtt(&format!("schema-{run}"), &b, &b.plain, "v5")
            .route(RouteDef::inbound(&topic, &filter, 1)),
    );
    rig.set_enabled(&bridge, true);
    let sup = rig.supervisor();
    assert!(wait_running(&sup, &bridge, 0, WAIT).await.is_some());
    tokio::time::sleep(Duration::from_millis(500)).await;

    let t = format!("schema/{run}/x");
    feed(&b, &b.plain, true, 100, 50, move |i| Feed {
        topic: t.clone(),
        payload: Bytes::from(if i % 4 == 3 {
            // Every fourth message breaks the schema (a text id, an extra field).
            json!({"id": "text", "extra": i}).to_string()
        } else {
            json!({"id": i}).to_string()
        }),
        props: Vec::new(),
        content_type: None,
        retain: false,
        qos: 1,
    })
    .await
    .expect("feed");
    let dlq = tentaflow_core::bus::dlq::dlq_topic_name(&topic);
    assert!(
        wait_until(WAIT, || rig.count(&topic) >= 75 && rig.count(&dlq) >= 25).await,
        "topic {} dlq {}: {:?}",
        rig.count(&topic),
        rig.count(&dlq),
        snapshot_of(&sup, &bridge)
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.count(&topic), 75, "only valid messages reach the topic");
    let dead = rig.read_topic(&dlq);
    assert_eq!(dead.len(), 25);
    for d in &dead {
        assert_eq!(
            d.header("dlq.reason"),
            Some("bridge_rejected"),
            "{:?}",
            d.headers
        );
        assert_eq!(
            d.header("dlq.bridge_reason"),
            Some("schema_violation"),
            "{:?}",
            d.headers
        );
        assert!(d.header("dlq.bridge_direction").is_some());
    }
    let snap = snapshot_of(&sup, &bridge).unwrap();
    assert_eq!(snap.routes[0].rejected, 25, "{:?}", snap.routes[0]);
    // Every message was acknowledged to the broker: none comes back.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(rig.count(&topic) + rig.count(&dlq), 100);
    sup.close(Duration::from_secs(3)).await;
}
