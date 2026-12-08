// =============================================================================
// File: bus/bridge/mqtt_tests.rs - tests of the MQTT driver
// =============================================================================
// Unit tests need nothing. The integration tests start a real mosquitto on a
// random loopback port (the binary is looked up on PATH and in the Homebrew
// directories) and are skipped with a message when there is none.
// =============================================================================

use std::collections::BTreeMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use serde_json::{json, Map, Value};

use super::driver::{
    AckToken, BridgeDriver, DriverFactory, DriverRoute, DriverSpec, ErrorClass, ErrorScope,
    OutMessage, ReceiveLimits, ResolvedHost, SendOutcome,
};
use super::model::{BridgeConfig, BridgeKind, BridgeRoute, BridgeSecret, RouteDirection};
use super::mqtt::*;
use super::tls::{build_client_config, TlsSettings};

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn route(direction: RouteDirection, topic: &str, external: Value) -> BridgeRoute {
    BridgeRoute {
        route_id: format!("r-{topic}"),
        direction,
        topic: topic.to_string(),
        enabled: true,
        external,
        mapping: Value::Null,
        loop_guard: Value::Null,
        on_reject: Value::Null,
        created_at_ms: None,
    }
}

fn config(endpoint: Value, routes: Vec<BridgeRoute>) -> BridgeConfig {
    BridgeConfig {
        name: "mq".into(),
        kind: BridgeKind::Mqtt,
        environment: "dev".into(),
        endpoint: map(endpoint),
        tls: Map::new(),
        auth: Map::new(),
        limits: None,
        routes,
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

#[test]
fn a_minimal_config_is_accepted_and_defaults_apply() {
    let cfg = config(
        json!({"hosts": ["broker.example.com:1883"]}),
        vec![route(RouteDirection::Out, "t", json!({"topic": "a/b"}))],
    );
    validate_config(&cfg).unwrap();
    let settings = MqttSettings::parse(&cfg.endpoint, &cfg.auth).unwrap();
    assert_eq!(settings.version, VersionChoice::Auto);
    assert_eq!(settings.keepalive, Duration::from_secs(30));
    assert_eq!(settings.max_inflight, 1000);
}

#[test]
fn unknown_and_out_of_range_settings_are_refused_with_their_path() {
    let bad_key = config(json!({"hosts": ["h:1883"], "turbo": 1}), vec![]);
    assert_eq!(
        validate_config(&bad_key).unwrap_err().field,
        "endpoint.turbo"
    );
    let bad_version = config(json!({"hosts": ["h:1883"], "version": "v4"}), vec![]);
    assert_eq!(
        validate_config(&bad_version).unwrap_err().field,
        "endpoint.version"
    );
    let bad_keepalive = config(json!({"hosts": ["h:1883"], "keepalive_s": 0}), vec![]);
    assert_eq!(
        validate_config(&bad_keepalive).unwrap_err().field,
        "endpoint.keepalive_s"
    );
    let bad_qos = config(
        json!({"hosts": ["h:1883"]}),
        vec![route(
            RouteDirection::Out,
            "t",
            json!({"topic": "a", "qos": 3}),
        )],
    );
    assert_eq!(
        validate_config(&bad_qos).unwrap_err().field,
        "routes[0].external.qos"
    );
    let wildcard_out = config(
        json!({"hosts": ["h:1883"]}),
        vec![route(RouteDirection::Out, "t", json!({"topic": "a/#"}))],
    );
    assert!(validate_config(&wildcard_out).is_err());
}

#[test]
fn plain_login_needs_a_username_and_external_needs_mutual_tls() {
    let mut cfg = config(json!({"hosts": ["h:1883"]}), vec![]);
    cfg.auth = map(json!({"mechanism": "plain"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.username");
    cfg.auth = map(json!({"mechanism": "external"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.mechanism");
    cfg.tls = map(json!({"mode": "mutual"}));
    validate_config(&cfg).unwrap();
}

#[test]
fn v3_and_auto_refuse_a_topic_one_route_writes_and_another_reads() {
    let routes = vec![
        route(RouteDirection::Out, "o", json!({"topic": "plant/x"})),
        route(RouteDirection::In, "i", json!({"filters": ["plant/#"]})),
    ];
    for version in ["v3", "auto"] {
        let cfg = config(
            json!({"hosts": ["h:1883"], "version": version}),
            routes.clone(),
        );
        assert!(validate_config(&cfg).is_err(), "{version}");
    }
    let v5 = config(
        json!({"hosts": ["h:1883"], "version": "v5"}),
        routes.clone(),
    );
    validate_config(&v5).unwrap();
    let mut waived = routes;
    waived[0].loop_guard = json!({"allow_echo": true});
    validate_config(&config(
        json!({"hosts": ["h:1883"], "version": "v3"}),
        waived,
    ))
    .unwrap();
}

#[test]
fn topic_filters_follow_the_mqtt_wildcard_rules() {
    assert!(filter_matches("a/+/c", "a/b/c"));
    assert!(filter_matches("a/#", "a/b/c"));
    assert!(filter_matches("a/#", "a"));
    assert!(!filter_matches("a/+", "a/b/c"));
    assert!(valid_filter("a/+/c") && valid_filter("#") && !valid_filter("a/b#"));
    assert!(valid_topic_name("a/b") && !valid_topic_name("a/+") && !valid_topic_name(""));
}

// ---------------------------------------------------------------------------
// Classifier
// ---------------------------------------------------------------------------

#[test]
fn connack_codes_map_to_the_runtime_classes() {
    use rumqttc::ConnectReturnCode as C;
    let v4 = |c| classify_v4(&rumqttc::ConnectionError::ConnectionRefused(c));
    assert_eq!(v4(C::BadUserNamePassword), FaultKind::AuthRefused);
    assert_eq!(v4(C::NotAuthorized), FaultKind::AuthRefused);
    assert_eq!(v4(C::RefusedProtocolVersion), FaultKind::ProtocolVersion);
    assert_eq!(v4(C::ServiceUnavailable), FaultKind::ServerUnavailable);
    use rumqttc::v5::mqttbytes::v5::ConnectReturnCode as V;
    let v5 = |c| classify_v5(&rumqttc::v5::ConnectionError::ConnectionRefused(c));
    assert_eq!(v5(V::NotAuthorized), FaultKind::AuthRefused);
    assert_eq!(
        v5(V::UnsupportedProtocolVersion),
        FaultKind::ProtocolVersion
    );
    assert_eq!(v5(V::ServerBusy), FaultKind::ServerUnavailable);

    assert_eq!(FaultKind::AuthRefused.into_error().class, ErrorClass::Auth);
    assert_eq!(
        FaultKind::TlsCertificate.into_error().class,
        ErrorClass::Config
    );
    assert_eq!(FaultKind::Network.into_error().class, ErrorClass::Transient);
    assert!(FaultKind::ProtocolVersion.suggests_older_protocol());
    assert!(!FaultKind::AuthRefused.suggests_older_protocol());
}

#[test]
fn io_errors_are_network_and_timeouts_are_timeouts() {
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    assert_eq!(
        classify_v4(&rumqttc::ConnectionError::Io(refused)),
        FaultKind::Network
    );
    assert_eq!(
        classify_v4(&rumqttc::ConnectionError::NetworkTimeout),
        FaultKind::Timeout
    );
}

/// TLS 1.3: a server that refuses the client certificate says so after the
/// client's handshake is done, so the alert surfaces from the packet decoder.
#[test]
fn a_tls_alert_read_by_the_packet_decoder_keeps_its_class() {
    let alert = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::AlertReceived(rustls::AlertDescription::UnknownCA),
        )
    };
    assert_eq!(
        classify_v4(&rumqttc::ConnectionError::MqttState(
            rumqttc::StateError::Deserialization(rumqttc::Error::Io(alert()))
        )),
        FaultKind::TlsCertificate
    );
    assert_eq!(
        classify_v5(&rumqttc::v5::ConnectionError::MqttState(
            rumqttc::v5::StateError::Deserialization(rumqttc::v5::mqttbytes::Error::Io(alert()))
        )),
        FaultKind::TlsCertificate
    );
    // A decoder read that failed for any other reason is still a protocol
    // error (what makes `auto` fall back to MQTT 3.1.1).
    let plain = || std::io::Error::new(std::io::ErrorKind::ConnectionReset, "reset");
    assert_eq!(
        classify_v4(&rumqttc::ConnectionError::MqttState(
            rumqttc::StateError::Deserialization(rumqttc::Error::Io(plain()))
        )),
        FaultKind::Protocol
    );
    assert_eq!(
        classify_v5(&rumqttc::v5::ConnectionError::MqttState(
            rumqttc::v5::StateError::Deserialization(rumqttc::v5::mqttbytes::Error::Io(plain()))
        )),
        FaultKind::Protocol
    );
}

#[test]
fn v5_acknowledgement_reasons_split_into_transient_and_permanent() {
    use rumqttc::v5::mqttbytes::v5::PubAckReason as R;
    assert_eq!(verdict_puback(R::Success), Verdict::Accepted);
    assert_eq!(verdict_puback(R::NoMatchingSubscribers), Verdict::Accepted);
    assert!(matches!(
        verdict_puback(R::NotAuthorized),
        Verdict::Permanent(_)
    ));
    assert!(matches!(
        verdict_puback(R::QuotaExceeded),
        Verdict::Transient(_)
    ));
}

// ---------------------------------------------------------------------------
// Tracker
// ---------------------------------------------------------------------------

/// Hands everything queued out and returns (data, pkid) in the order handed.
fn hand_out(t: &mut Tracker<&'static str>, window: usize) -> Vec<(&'static str, u16)> {
    let mut handed = Vec::new();
    t.dispatch(window, |data, _qos, pkid| handed.push((*data, pkid)));
    handed
}

#[test]
fn packet_ids_are_chosen_by_the_driver_and_acks_match_by_id() {
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(1, "a");
    t.push(1, "b");
    t.push(1, "c");
    assert_eq!(hand_out(&mut t, 10), vec![("a", 1), ("b", 2), ("c", 3)]);
    // Acknowledged out of order: matched by id, not by position.
    assert_eq!(
        t.acked(Ack::PubAck, 2, Verdict::Accepted).unwrap().data,
        "b"
    );
    assert_eq!(
        t.acked(Ack::PubAck, 1, Verdict::Accepted).unwrap().data,
        "a"
    );
    assert!(t.acked(Ack::PubAck, 1, Verdict::Accepted).is_none());
    assert_eq!(t.snapshot(), vec![(1, Some(3), Stage::Sent)]);
}

#[test]
fn a_publish_nobody_waits_for_any_more_keeps_its_slot_so_later_acks_do_not_shift() {
    // (a) The caller of "a" gave up. rumqttc writes it all the same, so its
    // slot must stay: if it were removed, the ack of "b" would find nothing
    // and every later ack would be attributed one publish too early.
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(1, "a");
    t.push(1, "b");
    hand_out(&mut t, 10);
    assert_eq!(t.drop_queued(|_| true), 0);
    assert_eq!(
        t.acked(Ack::PubAck, 2, Verdict::Accepted).unwrap().data,
        "b"
    );
    assert_eq!(
        t.acked(Ack::PubAck, 1, Verdict::Accepted).unwrap().data,
        "a"
    );
    // One that was never handed over is dropped.
    t.push(1, "c");
    assert_eq!(t.drop_queued(|d| *d == "c"), 1);
    assert!(hand_out(&mut t, 10).is_empty());
}

#[test]
fn the_queue_is_swept_for_abandoned_publishes_only_after_a_caller_went_away() {
    let mut t: Tracker<u32> = Tracker::new(2000);
    for n in 0..1000 {
        t.push(1, n);
    }
    // Nothing was abandoned: the sweep does not even ask, however often the
    // loop calls it (it used to walk the whole queue every time).
    let mut asked = 0usize;
    for _ in 0..100 {
        assert_eq!(
            t.drop_abandoned(|_| {
                asked += 1;
                true
            }),
            0
        );
    }
    assert_eq!(asked, 0);
    // One caller left: the next sweep drops the queued publishes nobody waits
    // for, keeps the others in order, and the one after it is free again.
    t.note_abandoned();
    assert_eq!(t.drop_abandoned(|n| n % 100 == 0), 10);
    assert_eq!(
        t.drop_abandoned(|_| {
            asked += 1;
            true
        }),
        0
    );
    assert_eq!(asked, 0);
    let mut handed = Vec::new();
    t.dispatch(2000, |n, _qos, _pkid| handed.push(*n));
    assert_eq!(handed.len(), 990);
    assert!(handed.windows(2).all(|w| w[0] < w[1]));
    assert!(handed.iter().all(|n| n % 100 != 0));
}

#[test]
fn a_publish_on_the_wire_survives_a_sweep_and_a_dropped_one_is_not_resent() {
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(1, "wire");
    assert_eq!(hand_out(&mut t, 1), vec![("wire", 1)]);
    t.push(1, "gone");
    t.push(1, "kept");
    t.note_abandoned();
    assert_eq!(t.drop_abandoned(|_| true), 2);
    // Everything not on the wire went; what is on the wire is answered later.
    assert!(hand_out(&mut t, 10).is_empty());
    assert_eq!(
        t.acked(Ack::PubAck, 1, Verdict::Accepted).unwrap().data,
        "wire"
    );
}

#[test]
fn notices_of_an_old_connection_cannot_bind_or_resolve_anything() {
    // (b) A write notice that survived a reconnect is of no use for QoS>0:
    // the identifier comes from the driver, not from the notice.
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(1, "a");
    assert!(t.written_qos0().is_none());
    assert_eq!(t.snapshot(), vec![(1, None, Stage::Queued)]);
    hand_out(&mut t, 10);
    // The connection is renewed: "a" is queued again and gets a NEW
    // identifier, so the late PUBACK of the old one finds nothing.
    t.reset();
    assert_eq!(hand_out(&mut t, 10), vec![("a", 2)]);
    assert!(t.acked(Ack::PubAck, 1, Verdict::Accepted).is_none());
    assert_eq!(
        t.acked(Ack::PubAck, 2, Verdict::Accepted).unwrap().data,
        "a"
    );
}

#[test]
fn an_identifier_waiting_for_pubcomp_is_not_handed_out_again_when_the_numbers_wrap() {
    // (c) rumqttc frees an identifier at PUBREC and wraps at max_inflight; here
    // the identifier stays taken until PUBCOMP.
    let mut t: Tracker<&str> = Tracker::new(3);
    t.push(2, "slow");
    assert_eq!(hand_out(&mut t, 10), vec![("slow", 1)]);
    assert!(t.acked(Ack::PubRec, 1, Verdict::Accepted).is_none());
    for name in ["b", "c", "d"] {
        t.push(1, name);
    }
    // Only 2 and 3 are free: "d" waits.
    assert_eq!(hand_out(&mut t, 10), vec![("b", 2), ("c", 3)]);
    assert_eq!(
        t.acked(Ack::PubAck, 2, Verdict::Accepted).unwrap().data,
        "b"
    );
    // The number 1 is still taken: "d" gets the freed 2, never 1.
    assert_eq!(hand_out(&mut t, 10), vec![("d", 2)]);
    // The kinds are told apart: PUBACK does not end a QoS 2 exchange.
    assert!(t.acked(Ack::PubAck, 1, Verdict::Accepted).is_none());
    assert_eq!(
        t.acked(Ack::PubComp, 1, Verdict::Accepted).unwrap().data,
        "slow"
    );
    assert_eq!(t.open(), 2);
}

#[test]
fn the_window_limits_open_exchanges_and_nothing_goes_past_a_waiting_publish() {
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(1, "a");
    t.push(1, "b");
    t.push(0, "zero");
    t.push(1, "c");
    // "zero" is ahead of "c" and needs no window; "c" has to wait.
    assert_eq!(hand_out(&mut t, 2), vec![("a", 1), ("b", 2), ("zero", 0)]);
    // A QoS 0 publish queued behind the waiting "c" does not overtake it.
    t.push(0, "late-zero");
    assert!(hand_out(&mut t, 2).is_empty());
    assert_eq!(
        t.acked(Ack::PubAck, 1, Verdict::Accepted).unwrap().data,
        "a"
    );
    assert_eq!(hand_out(&mut t, 2), vec![("c", 3), ("late-zero", 0)]);
}

#[test]
fn qos0_resolves_when_written_and_qos2_needs_pubcomp() {
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(0, "zero");
    t.push(2, "two");
    assert_eq!(hand_out(&mut t, 10), vec![("zero", 0), ("two", 1)]);
    assert_eq!(t.written_qos0().unwrap().data, "zero");
    assert!(t.acked(Ack::PubRec, 1, Verdict::Accepted).is_none());
    assert_eq!(t.snapshot(), vec![(2, Some(1), Stage::Received)]);
    assert_eq!(
        t.acked(Ack::PubComp, 1, Verdict::Accepted).unwrap().data,
        "two"
    );
}

#[test]
fn a_rejected_pubrec_ends_the_exchange_and_frees_the_identifier() {
    let mut t: Tracker<&str> = Tracker::new(100);
    t.push(2, "two");
    hand_out(&mut t, 10);
    let r = t.acked(Ack::PubRec, 1, Verdict::Permanent("no")).unwrap();
    assert_eq!(r.verdict, Verdict::Permanent("no"));
    assert_eq!(t.open(), 0);
}

#[test]
fn a_reset_sends_every_unacknowledged_publish_again_in_order_under_new_identifiers() {
    let mut t: Tracker<&str> = Tracker::new(100);
    for name in ["a", "b", "c"] {
        t.push(1, name);
    }
    hand_out(&mut t, 10);
    t.acked(Ack::PubAck, 1, Verdict::Accepted);
    t.reset();
    assert_eq!(hand_out(&mut t, 10), vec![("b", 4), ("c", 5)]);
    // What nobody waits for any more is forgotten at the reset.
    t.reset();
    assert_eq!(t.drop_dead(|d| *d == "b"), 1);
    assert_eq!(hand_out(&mut t, 10), vec![("c", 6)]);
}

#[test]
fn client_ids_are_short_stable_and_unique_per_instance_bridge_and_route() {
    let a = client_id(&["inst1|bridge1", "in", "route1"]);
    assert_eq!(a.len(), 23);
    assert!(a.starts_with("tf-") && a[3..].chars().all(|c| c.is_ascii_alphanumeric()));
    assert_eq!(a, client_id(&["inst1|bridge1", "in", "route1"]));
    for other in [
        client_id(&["inst2|bridge1", "in", "route1"]),
        client_id(&["inst1|bridge2", "in", "route1"]),
        client_id(&["inst1|bridge1", "in", "route2"]),
        client_id(&["inst1|bridge1", "out", "route1"]),
    ] {
        assert_ne!(a, other);
    }
}

#[test]
fn a_broker_verdict_on_one_message_does_not_condemn_the_connection() {
    // The quota of the broker is an answer about this message: the pump keeps
    // the connection and retries in order.
    assert!(matches!(
        outcome_of(Verdict::Transient("q")),
        SendOutcome::Retry(_)
    ));
    assert!(matches!(
        outcome_of(Verdict::Permanent("p")),
        SendOutcome::Permanent(_)
    ));
}

// ---------------------------------------------------------------------------
// Preparing a publish
// ---------------------------------------------------------------------------

fn out_message(destination: Option<&str>, headers: Vec<(&str, &str)>) -> OutMessage {
    OutMessage {
        destination: destination.map(str::to_string),
        key: None,
        partition: 0,
        headers: headers
            .into_iter()
            .map(|(k, v)| (k.to_string(), Bytes::from(v.to_string())))
            .collect(),
        payload: Bytes::from_static(b"hello"),
        content_type: Some("text/plain".into()),
        correlation_id: Some("c1".into()),
        msg_id: "n/t/0/1".into(),
    }
}

#[test]
fn the_destination_overrides_the_route_topic_and_v5_carries_headers() {
    let settings =
        OutSettings::parse(&json!({"topic": "fixed", "retain": "from_header"}), true).unwrap();
    let msg = out_message(
        Some("dyn/topic"),
        vec![("tf-hops", "1"), ("mqtt.retain", "true")],
    );
    let v5 = prepare(msg.clone(), &settings, Wire::V5, None).unwrap();
    assert_eq!(v5.topic, "dyn/topic");
    assert!(v5.retain);
    assert_eq!(
        v5.user_props,
        vec![("tf-hops".to_string(), "1".to_string())]
    );
    assert_eq!(v5.content_type.as_deref(), Some("text/plain"));
    let v3 = prepare(msg, &settings, Wire::V3, None).unwrap();
    assert!(v3.user_props.is_empty() && v3.content_type.is_none());
}

#[test]
fn an_invalid_topic_or_an_oversize_message_is_refused_for_good() {
    let settings = OutSettings::parse(&json!({"topic": "fixed"}), false).unwrap();
    assert!(prepare(out_message(Some("a/+"), vec![]), &settings, Wire::V5, None).is_err());
    assert!(prepare(out_message(None, vec![]), &settings, Wire::V5, Some(10)).is_err());
    assert!(prepare(out_message(None, vec![]), &settings, Wire::V5, Some(10_000)).is_ok());
}

// ---------------------------------------------------------------------------
// Integration: a real mosquitto
// ---------------------------------------------------------------------------

/// A tool of the mosquitto package: on `PATH` first, then where the common
/// package managers put it (the broker is in an `sbin` that is often not on it).
fn find_tool(name: &str) -> Option<PathBuf> {
    let from_path = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default();
    let usual = [
        "/opt/homebrew/sbin",
        "/opt/homebrew/bin",
        "/usr/local/sbin",
        "/usr/local/bin",
        "/usr/sbin",
        "/usr/bin",
    ]
    .map(PathBuf::from);
    from_path
        .into_iter()
        .chain(usual)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

fn mosquitto_binary() -> Option<PathBuf> {
    find_tool("mosquitto")
}

/// `TF_REQUIRE_MOSQUITTO=1` turns a missing broker from a skip into a failure
/// (for a machine where the tests are expected to run).
fn skip_or_fail(what: &str) {
    if std::env::var_os("TF_REQUIRE_MOSQUITTO").is_some_and(|v| !v.is_empty() && v != "0") {
        panic!("{what}, and TF_REQUIRE_MOSQUITTO is set");
    }
    eprintln!("skipped: {what}");
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Held while a port is picked and a broker is started on it.
static PORTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Broker {
    child: Option<Child>,
    conf: PathBuf,
    pub port: u16,
    _dir: tempfile::TempDir,
}

impl Broker {
    fn start(extra: &str) -> Option<Self> {
        Self::start_in(tempfile::tempdir().unwrap(), extra)
    }

    /// The port is picked and taken under one lock, and the start is repeated
    /// on another port when the broker did not keep the one it was given (a
    /// parallel test may have been handed it as a client port in between).
    fn start_in(dir: tempfile::TempDir, extra: &str) -> Option<Self> {
        let _guard = PORTS.lock().unwrap_or_else(|e| e.into_inner());
        let binary = mosquitto_binary()?;
        let conf = dir.path().join("mosquitto.conf");
        let mut last = None;
        for _ in 0..5 {
            let port = free_port();
            let broker = Self::start_on(&dir, &conf, &binary, port, extra);
            match broker {
                Some(child) => {
                    return Some(Broker {
                        child: Some(child),
                        conf,
                        port,
                        _dir: dir,
                    })
                }
                None => last = Some(port),
            }
        }
        panic!("mosquitto did not stay up (last port {last:?})");
    }

    fn start_on(
        dir: &tempfile::TempDir,
        conf: &std::path::Path,
        binary: &std::path::Path,
        port: u16,
        extra: &str,
    ) -> Option<Child> {
        let body = format!(
            "listener {port} 127.0.0.1\npersistence true\npersistence_location {}/\n\
             log_dest none\n{extra}\n",
            dir.path().display()
        );
        std::fs::write(conf, body).unwrap();
        let mut child = Command::new(binary)
            .arg("-c")
            .arg(conf)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("mosquitto starts");
        for _ in 0..100 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return None;
            }
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return Some(child);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        None
    }

    /// Starts the broker again on the same port (and the same persistence
    /// directory), under the lock that hands out ports.
    fn respawn(&mut self) {
        let _guard = PORTS.lock().unwrap_or_else(|e| e.into_inner());
        let child = Command::new(mosquitto_binary().unwrap())
            .arg("-c")
            .arg(&self.conf)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("mosquitto starts");
        self.child = Some(child);
        for _ in 0..100 {
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("mosquitto did not listen");
    }

    /// SIGTERM, so mosquitto writes its persistence file before it exits.
    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = Command::new("kill").arg(child.id().to_string()).status();
            for _ in 0..60 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn restart(&mut self) {
        self.stop();
        self.respawn();
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stop();
    }
}

macro_rules! broker_or_skip {
    ($extra:expr) => {
        match Broker::start($extra) {
            Some(b) => b,
            None => {
                skip_or_fail("mosquitto is not installed");
                return;
            }
        }
    };
}

fn spec(port: u16, endpoint: Value) -> DriverSpec {
    let mut endpoint = map(endpoint);
    endpoint.insert("hosts".into(), json!([format!("127.0.0.1:{port}")]));
    DriverSpec {
        kind: BridgeKind::Mqtt,
        instance_id: "inst-0000".into(),
        bridge_id: format!("br-{port}"),
        endpoint,
        auth: Map::new(),
        limits: Map::new(),
        tls: None,
        secrets: BTreeMap::new(),
        addresses: vec![ResolvedHost {
            host: "127.0.0.1".into(),
            addrs: vec![SocketAddr::from(([127, 0, 0, 1], port))],
        }],
        env: tentaflow_protocol::environment::NodeEnvironment::Dev,
        cursor: None,
    }
}

fn drv_route(id: &str, external: Value) -> DriverRoute {
    DriverRoute {
        route_id: id.into(),
        external,
    }
}

async fn connect(spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, super::driver::DriverError> {
    MqttDriverFactory::new().connect(spec).await
}

/// A plain subscriber that records what arrives on `filter`.
struct Listener {
    client: rumqttc::AsyncClient,
    seen: Arc<parking_lot::Mutex<Vec<(String, Vec<u8>)>>>,
}

fn listen(port: u16, filter: &str) -> Listener {
    listen_as("test-listener", port, filter)
}

/// A subscriber with a persistent session: what is published while it
/// reconnects after a broker restart is queued for it.
fn listen_as(id: &str, port: u16, filter: &str) -> Listener {
    let mut options = rumqttc::MqttOptions::new(id, "127.0.0.1", port);
    options.set_keep_alive(Duration::from_secs(5));
    options.set_clean_session(false);
    let (client, mut eventloop) = rumqttc::AsyncClient::new(options, 64);
    let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let c2 = client.clone();
    let filter = filter.to_string();
    tokio::spawn(async move {
        loop {
            match eventloop.poll().await {
                Ok(rumqttc::Event::Incoming(rumqttc::Packet::ConnAck(_))) => {
                    let _ = c2.subscribe(&filter, rumqttc::QoS::AtLeastOnce).await;
                }
                Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p))) => {
                    sink.lock().push((p.topic.clone(), p.payload.to_vec()));
                }
                Ok(_) => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    Listener { client, seen }
}

impl Listener {
    async fn wait_for(&self, count: usize) -> Vec<(String, Vec<u8>)> {
        for _ in 0..100 {
            if self.seen.lock().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.seen.lock().clone()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.client.try_disconnect();
    }
}

async fn publish_plain(port: u16, topic: &str, payloads: &[&str]) {
    let mut options = rumqttc::MqttOptions::new("test-publisher", "127.0.0.1", port);
    options.set_keep_alive(Duration::from_secs(5));
    options.set_max_packet_size(8 << 20, 8 << 20);
    let (client, mut eventloop) = rumqttc::AsyncClient::new(options, 64);
    for payload in payloads {
        client
            .publish(
                topic,
                rumqttc::QoS::AtLeastOnce,
                false,
                payload.as_bytes().to_vec(),
            )
            .await
            .unwrap();
    }
    let mut acked = 0;
    while acked < payloads.len() {
        if let Ok(rumqttc::Event::Incoming(rumqttc::Packet::PubAck(_))) = eventloop.poll().await {
            acked += 1;
        }
    }
}

fn out(payload: &str) -> OutMessage {
    OutMessage {
        destination: None,
        key: None,
        partition: 0,
        headers: vec![("tf-hops".into(), Bytes::from_static(b"1"))],
        payload: Bytes::from(payload.to_string()),
        content_type: None,
        correlation_id: None,
        msg_id: format!("n/t/0/{payload}"),
    }
}

fn limits(wait_ms: u64) -> ReceiveLimits {
    ReceiveLimits {
        max_messages: 100,
        max_bytes: 1 << 20,
        wait: Duration::from_millis(wait_ms),
    }
}

async fn receive_n(
    driver: &Arc<dyn BridgeDriver>,
    route: &DriverRoute,
    count: usize,
) -> Vec<super::driver::InMessage> {
    let mut got = Vec::new();
    for _ in 0..40 {
        got.extend(driver.receive(route, limits(250)).await.unwrap());
        if got.len() >= count {
            break;
        }
    }
    got
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_qos1_delivers_in_order_for_v5_and_v3() {
    let broker = broker_or_skip!("allow_anonymous true");
    let listener = listen(broker.port, "plant/#");
    for version in ["v5", "v3", "auto"] {
        listener.seen.lock().clear();
        let driver = connect(&spec(broker.port, json!({"version": version})))
            .await
            .unwrap();
        let expected = if version == "v3" {
            "mqtt 3.1.1"
        } else {
            "mqtt 5"
        };
        assert_eq!(driver.protocol().as_deref(), Some(expected), "{version}");
        let r = drv_route("o1", json!({"topic": "plant/line1", "qos": 1}));
        let outcomes = driver
            .send(&r, vec![out("one"), out("two"), out("three")])
            .await
            .unwrap();
        assert_eq!(outcomes, vec![SendOutcome::Delivered; 3], "{version}");
        let seen = listener.wait_for(3).await;
        let payloads: Vec<_> = seen
            .iter()
            .map(|(_, p)| String::from_utf8_lossy(p).into_owned())
            .collect();
        assert_eq!(payloads, vec!["one", "two", "three"], "{version}");
        driver.close().await;
    }
}

/// The driver hands publishes to rumqttc through its `pending` queue. rumqttc
/// 0.25.1 slept for `pending_throttle` (zero) before each of them, which in
/// tokio costs about a millisecond: 4000 messages took about five seconds. The
/// vendored rumqttc (vendor/crates/rumqttc, PATCHES.md) does not sleep for a
/// zero throttle. The bound is far above what a slow machine needs (about a
/// second) and far below the old time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn four_thousand_qos1_publishes_do_not_pay_a_timer_each() {
    let broker = broker_or_skip!("allow_anonymous true");
    let listener = listen(broker.port, "burst/#");
    let driver = connect(&spec(
        broker.port,
        json!({"version": "v5", "max_inflight": 1000}),
    ))
    .await
    .unwrap();
    let r = drv_route("o1", json!({"topic": "burst/a", "qos": 1}));
    let batch: Vec<_> = (0..4000).map(|n| out(&n.to_string())).collect();
    let started = std::time::Instant::now();
    let outcomes = driver.send(&r, batch).await.unwrap();
    let took = started.elapsed();
    assert_eq!(outcomes.len(), 4000);
    assert!(outcomes.iter().all(|o| *o == SendOutcome::Delivered));
    assert!(
        took < Duration::from_secs(3),
        "4000 QoS 1 publishes took {took:?}"
    );
    assert_eq!(listener.wait_for(4000).await.len(), 4000);
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_qos0_qos2_and_retain_are_honoured() {
    let broker = broker_or_skip!("allow_anonymous true");
    let listener = listen(broker.port, "q/#");
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    for qos in [0, 2] {
        let r = drv_route("o", json!({"topic": format!("q/{qos}"), "qos": qos}));
        let outcomes = driver.send(&r, vec![out("m")]).await.unwrap();
        assert_eq!(outcomes, vec![SendOutcome::Delivered], "qos {qos}");
    }
    let retained = drv_route(
        "o2",
        json!({"topic": "q/kept", "qos": 1, "retain": "always"}),
    );
    driver.send(&retained, vec![out("keep")]).await.unwrap();
    assert_eq!(listener.wait_for(3).await.len(), 3);
    driver.close().await;
    // A new subscriber gets the retained message.
    let late = listen_as("late-listener", broker.port, "q/kept");
    assert_eq!(late.wait_for(1).await[0].1, b"keep");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_messages_carry_user_properties_and_unacked_ones_come_back_after_release() {
    let broker = broker_or_skip!("allow_anonymous true");
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let r = drv_route("in1", json!({"filters": ["sensors/+"], "qos": 1}));
    // The first receive starts the route and its subscription.
    assert!(driver.receive(&r, limits(500)).await.unwrap().is_empty());
    publish_plain(broker.port, "sensors/a", &["m1", "m2", "m3"]).await;
    let got = receive_n(&driver, &r, 3).await;
    assert_eq!(got.len(), 3);
    assert_eq!(got[0].payload, Bytes::from_static(b"m1"));
    assert!(got[0].source.ends_with("/sensors/a"));
    // Only the first is acknowledged; releasing the route ends its session.
    driver.ack(&r, &[got[0].token]).await.unwrap();
    driver.release(&r).await;
    let again = receive_n(&driver, &r, 2).await;
    let payloads: Vec<_> = again.iter().map(|m| m.payload.clone()).collect();
    assert_eq!(
        payloads,
        vec![Bytes::from_static(b"m2"), Bytes::from_static(b"m3")]
    );
    let tokens: Vec<AckToken> = again.iter().map(|m| m.token).collect();
    driver.ack(&r, &tokens).await.unwrap();
    driver.release(&r).await;
    assert!(driver.receive(&r, limits(500)).await.unwrap().is_empty());
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_in_route_has_its_own_session() {
    let broker = broker_or_skip!("allow_anonymous true");
    let driver = connect(&spec(broker.port, json!({"version": "v3"})))
        .await
        .unwrap();
    let a = drv_route("ra", json!({"filters": ["s/a"], "qos": 1}));
    let b = drv_route("rb", json!({"filters": ["s/b"], "qos": 1}));
    assert!(driver.receive(&a, limits(300)).await.unwrap().is_empty());
    assert!(driver.receive(&b, limits(300)).await.unwrap().is_empty());
    publish_plain(broker.port, "s/a", &["for-a"]).await;
    publish_plain(broker.port, "s/b", &["for-b"]).await;
    let got_a = receive_n(&driver, &a, 1).await;
    let got_b = receive_n(&driver, &b, 1).await;
    assert_eq!(got_a[0].payload, Bytes::from_static(b"for-a"));
    assert_eq!(got_b[0].payload, Bytes::from_static(b"for-b"));
    // Releasing one route leaves the other's unacknowledged message alone.
    driver.release(&a).await;
    driver.ack(&b, &[got_b[0].token]).await.unwrap();
    let redelivered = receive_n(&driver, &a, 1).await;
    assert_eq!(redelivered[0].payload, Bytes::from_static(b"for-a"));
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn out_survives_a_broker_restart_without_losing_a_message() {
    let mut broker = broker_or_skip!("allow_anonymous true");
    let listener = listen(broker.port, "r/#");
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let r = drv_route("o", json!({"topic": "r/x", "qos": 1}));
    assert_eq!(
        driver.send(&r, vec![out("before")]).await.unwrap(),
        vec![SendOutcome::Delivered]
    );
    broker.stop();
    let sender = {
        let driver = driver.clone();
        let r = r.clone();
        tokio::spawn(async move {
            driver
                .send(&r, vec![out("during-1"), out("during-2")])
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(600)).await;
    broker.restart();
    let outcomes = sender.await.unwrap().unwrap();
    assert_eq!(outcomes, vec![SendOutcome::Delivered; 2]);
    let seen = listener.wait_for(3).await;
    let payloads: Vec<_> = seen
        .iter()
        .map(|(_, p)| String::from_utf8_lossy(p).into_owned())
        .collect();
    assert_eq!(payloads[0], "before");
    assert!(payloads.contains(&"during-1".to_string()));
    assert!(payloads.contains(&"during-2".to_string()));
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_is_an_auth_refusal_and_the_right_one_connects() {
    let dir = tempfile::tempdir().unwrap();
    let passwd = dir.path().join("passwd");
    let Some(passwd_tool) = find_tool("mosquitto_passwd") else {
        skip_or_fail("mosquitto_passwd is not installed");
        return;
    };
    let status = Command::new(passwd_tool)
        .args(["-c", "-b"])
        .arg(&passwd)
        .args(["alice", "s3cret"])
        .stderr(Stdio::null())
        .status();
    if !matches!(status, Ok(s) if s.success()) {
        skip_or_fail("mosquitto_passwd did not run");
        return;
    }
    let extra = format!("allow_anonymous false\npassword_file {}", passwd.display());
    let Some(broker) = Broker::start_in(dir, &extra) else {
        skip_or_fail("mosquitto is not installed");
        return;
    };
    for version in ["v5", "v3", "auto"] {
        let mut wrong = spec(broker.port, json!({"version": version}));
        wrong.auth = map(json!({"mechanism": "plain", "username": "alice"}));
        wrong
            .secrets
            .insert("password".into(), BridgeSecret::new("nope".into()));
        let error = match connect(&wrong).await {
            Ok(_) => panic!("{version}: must be refused"),
            Err(e) => e,
        };
        assert_eq!(error.class, ErrorClass::Auth, "{version}");
        assert!(!error.message.contains("nope"));
    }
    let mut right = spec(broker.port, json!({"version": "v5"}));
    right.auth = map(json!({"mechanism": "plain", "username": "alice"}));
    right
        .secrets
        .insert("password".into(), BridgeSecret::new("s3cret".into()));
    let driver = connect(&right).await.unwrap();
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_broker_is_a_transient_failure() {
    let port = free_port();
    let error = match connect(&spec(
        port,
        json!({"version": "v5", "connect_timeout_ms": 1000}),
    ))
    .await
    {
        Ok(_) => panic!("nothing listens"),
        Err(e) => e,
    };
    assert_eq!(error.class, ErrorClass::Transient);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_with_a_self_signed_ca_connects_and_a_wrong_ca_is_refused() {
    let server = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let other = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cert = dir.path().join("server.pem");
    let key = dir.path().join("server.key");
    std::fs::write(&cert, server.cert.pem()).unwrap();
    std::fs::write(&key, server.signing_key.serialize_pem()).unwrap();
    let extra = format!(
        "allow_anonymous true\ncertfile {}\nkeyfile {}\ntls_version tlsv1.2",
        cert.display(),
        key.display()
    );
    // The test listener is the TLS one: mosquitto takes the cert options as
    // part of the single listener of the generated config.
    let Some(broker) = Broker::start_in(dir, &extra) else {
        skip_or_fail("mosquitto is not installed");
        return;
    };
    let build = |ca: &str| {
        let settings =
            TlsSettings::from_json(&map(json!({"mode": "server", "ca_pem": ca}))).unwrap();
        build_client_config(&settings, None).unwrap().unwrap()
    };
    let mut good = spec(broker.port, json!({"version": "v5"}));
    good.addresses[0].host = "localhost".into();
    good.tls = Some(build(&server.cert.pem()));
    let driver = connect(&good).await.unwrap();
    let r = drv_route("o", json!({"topic": "tls/x", "qos": 1}));
    assert_eq!(
        driver.send(&r, vec![out("secure")]).await.unwrap(),
        vec![SendOutcome::Delivered]
    );
    driver.close().await;

    let mut wrong = spec(broker.port, json!({"version": "v5"}));
    wrong.addresses[0].host = "localhost".into();
    wrong.tls = Some(build(&other.cert.pem()));
    let error = match connect(&wrong).await {
        Ok(_) => panic!("an untrusted certificate must be refused"),
        Err(e) => e,
    };
    assert_eq!(error.code, "tls_certificate");
    assert_eq!(error.class, ErrorClass::Config);
}

// ---------------------------------------------------------------------------
// More configuration rules
// ---------------------------------------------------------------------------

#[test]
fn an_in_route_cannot_ask_for_qos2_and_says_why_with_a_stable_code() {
    let cfg = config(
        json!({"hosts": ["h:1883"]}),
        vec![route(
            RouteDirection::In,
            "i",
            json!({"filters": ["a/#"], "qos": 2}),
        )],
    );
    let error = validate_config(&cfg).unwrap_err();
    assert_eq!(error.code, "in_qos2_unsupported");
    assert_eq!(error.field, "routes[0].external.qos");
    // An out route may.
    let out = config(
        json!({"hosts": ["h:1883"]}),
        vec![route(
            RouteDirection::Out,
            "o",
            json!({"topic": "a/b", "qos": 2}),
        )],
    );
    validate_config(&out).unwrap();
}

#[test]
fn a_destination_expression_next_to_an_in_route_is_a_loop_risk_on_v3_and_auto() {
    let mut out = route(RouteDirection::Out, "o", json!({}));
    out.mapping = json!({"destination": {"cel": "'x/' + msg.key"}});
    let routes = vec![
        out.clone(),
        route(RouteDirection::In, "i", json!({"filters": ["x/#"]})),
    ];
    for version in ["v3", "auto"] {
        let cfg = config(
            json!({"hosts": ["h:1883"], "version": version}),
            routes.clone(),
        );
        assert!(validate_config(&cfg).is_err(), "{version}");
    }
    validate_config(&config(
        json!({"hosts": ["h:1883"], "version": "v5"}),
        routes.clone(),
    ))
    .unwrap();
    let mut waived = routes;
    waived[0].loop_guard = json!({"allow_echo": true});
    validate_config(&config(
        json!({"hosts": ["h:1883"], "version": "v3"}),
        waived,
    ))
    .unwrap();
}

#[test]
fn binary_header_values_are_not_corrupted() {
    assert_eq!(header_text(b"plain"), "plain");
    assert_eq!(header_text(&[0xff, 0x00, 0x01]), "base64:/wAB");
}

// ---------------------------------------------------------------------------
// More integration
// ---------------------------------------------------------------------------

fn payloads_of(seen: &[(String, Vec<u8>)]) -> Vec<String> {
    seen.iter()
        .map(|(_, p)| String::from_utf8_lossy(p).into_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_in_flight_when_the_broker_dies_arrive_in_order_after_it_returns() {
    for version in ["v5", "v3"] {
        let mut broker = broker_or_skip!("allow_anonymous true");
        let listener = listen(broker.port, "k/#");
        let driver = connect(&spec(broker.port, json!({"version": version})))
            .await
            .unwrap();
        let r = drv_route("o", json!({"topic": "k/x", "qos": 1}));
        let names: Vec<String> = (0..30).map(|i| format!("m{i:02}")).collect();
        let batch: Vec<OutMessage> = names.iter().map(|n| out(n)).collect();
        let sender = {
            let driver = driver.clone();
            let r = r.clone();
            tokio::spawn(async move { driver.send(&r, batch).await })
        };
        // The batch is on its way when the broker goes away.
        tokio::time::sleep(Duration::from_millis(5)).await;
        broker.stop();
        tokio::time::sleep(Duration::from_millis(700)).await;
        broker.restart();
        let outcomes = sender.await.unwrap().unwrap();
        assert_eq!(outcomes, vec![SendOutcome::Delivered; 30], "{version}");
        let got = payloads_of(&listener.wait_for(30).await);
        // At least once, and the first arrival of each is in the order sent.
        let mut firsts: Vec<&String> = Vec::new();
        for p in &got {
            if !firsts.contains(&p) {
                firsts.push(p);
            }
        }
        assert_eq!(firsts, names.iter().collect::<Vec<_>>(), "{version}");
        driver.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qos2_through_a_small_window_wraps_the_identifiers_without_mixing_the_acks() {
    let broker = broker_or_skip!("allow_anonymous true");
    let listener = listen(broker.port, "w/#");
    for version in ["v5", "v3"] {
        listener.seen.lock().clear();
        let driver = connect(&spec(
            broker.port,
            json!({"version": version, "max_inflight": 3}),
        ))
        .await
        .unwrap();
        let r = drv_route("o", json!({"topic": "w/x", "qos": 2}));
        let batch: Vec<OutMessage> = (0..25).map(|i| out(&format!("q{i:02}"))).collect();
        let outcomes = driver.send(&r, batch).await.unwrap();
        assert_eq!(outcomes, vec![SendOutcome::Delivered; 25], "{version}");
        assert_eq!(listener.wait_for(25).await.len(), 25, "{version}");
        driver.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_after_an_idle_spell_goes_out_at_once() {
    let broker = broker_or_skip!("allow_anonymous true");
    let driver = connect(&spec(
        broker.port,
        json!({"version": "v5", "keepalive_s": 60}),
    ))
    .await
    .unwrap();
    let r = drv_route("o", json!({"topic": "idle/x", "qos": 1}));
    tokio::time::sleep(Duration::from_millis(800)).await;
    let started = std::time::Instant::now();
    assert_eq!(
        driver.send(&r, vec![out("late")]).await.unwrap(),
        vec![SendOutcome::Delivered]
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broker_that_refuses_a_publish_gives_a_permanent_outcome_for_that_message_only() {
    let dir = tempfile::tempdir().unwrap();
    let acl = dir.path().join("acl");
    std::fs::write(&acl, "topic readwrite open/#\n").unwrap();
    let extra = format!("allow_anonymous true\nacl_file {}", acl.display());
    let Some(broker) = Broker::start_in(dir, &extra) else {
        skip_or_fail("mosquitto is not installed");
        return;
    };
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let r = drv_route("o", json!({"qos": 1}));
    let mut denied = out("no");
    denied.destination = Some("secret/x".into());
    let mut allowed = out("yes");
    allowed.destination = Some("open/x".into());
    let outcomes = driver.send(&r, vec![denied, allowed]).await.unwrap();
    assert!(
        matches!(outcomes[0], SendOutcome::Permanent(_)),
        "{outcomes:?}"
    );
    assert_eq!(outcomes[1], SendOutcome::Delivered);
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_session_moves_between_two_drivers_like_two_nodes() {
    let broker = broker_or_skip!("allow_anonymous true");
    let r = drv_route("in1", json!({"filters": ["n/+"], "qos": 1}));
    let node_a = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    assert!(node_a.receive(&r, limits(300)).await.unwrap().is_empty());
    publish_plain(broker.port, "n/x", &["m1", "m2", "m3"]).await;
    let got = receive_n(&node_a, &r, 3).await;
    node_a.ack(&r, &[got[0].token]).await.unwrap();
    // Node A loses the lead: the route is released, the driver stays.
    node_a.release(&r).await;
    // Node B (another driver of the same bridge) takes over.
    let node_b = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let again = receive_n(&node_b, &r, 2).await;
    let payloads: Vec<_> = again.iter().map(|m| m.payload.clone()).collect();
    assert_eq!(
        payloads,
        vec![Bytes::from_static(b"m2"), Bytes::from_static(b"m3")]
    );
    let tokens: Vec<AckToken> = again.iter().map(|m| m.token).collect();
    node_b.ack(&r, &tokens).await.unwrap();
    node_a.close().await;
    node_b.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_or_dropped_driver_leaves_nothing_behind() {
    let broker = broker_or_skip!("allow_anonymous true");
    let r = drv_route("in1", json!({"filters": ["c/+"], "qos": 1}));
    let first = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    assert!(first.receive(&r, limits(300)).await.unwrap().is_empty());
    first.close().await;
    // After `close` the same client id is free: the next driver is not
    // kicked out by a client that lingers.
    let second = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    assert!(second.receive(&r, limits(300)).await.unwrap().is_empty());
    publish_plain(broker.port, "c/x", &["after-close"]).await;
    let got = receive_n(&second, &r, 1).await;
    assert_eq!(got.len(), 1);
    second.ack(&r, &[got[0].token]).await.unwrap();
    // The PUBACK is written by the route's task; let it go out before the drop.
    tokio::time::sleep(Duration::from_millis(500)).await;
    // A driver that is dropped without `close` is closed by its `Drop`.
    drop(second);
    let third = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    assert!(third.receive(&r, limits(300)).await.unwrap().is_empty());
    publish_plain(broker.port, "c/x", &["after-drop"]).await;
    let got = receive_n(&third, &r, 1).await;
    assert!(got
        .iter()
        .any(|m| m.payload == Bytes::from_static(b"after-drop")));
    // And sends on a closed driver say so instead of hanging.
    third.close().await;
    let o = drv_route("o", json!({"topic": "c/o", "qos": 1}));
    assert!(third.send(&o, vec![out("x")]).await.is_err());
    assert!(third.receive(&r, limits(100)).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discarded_route_drops_its_broker_session() {
    let broker = broker_or_skip!("allow_anonymous true");
    let r = drv_route("in1", json!({"filters": ["d/+"], "qos": 1}));
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    assert!(driver.receive(&r, limits(300)).await.unwrap().is_empty());
    publish_plain(broker.port, "d/x", &["m1", "m2"]).await;
    let got = receive_n(&driver, &r, 2).await;
    assert_eq!(got.len(), 2);
    // Never acknowledged: a release would give both back.
    driver.discard(&r).await;
    publish_plain(broker.port, "d/x", &["fresh"]).await;
    assert!(driver.receive(&r, limits(300)).await.unwrap().is_empty());
    publish_plain(broker.port, "d/x", &["after"]).await;
    let again = receive_n(&driver, &r, 1).await;
    let payloads: Vec<_> = again.iter().map(|m| m.payload.clone()).collect();
    assert_eq!(payloads, vec![Bytes::from_static(b"after")]);
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_that_left_the_route_is_unsubscribed_on_the_next_connect() {
    let broker = broker_or_skip!("allow_anonymous true");
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let both = drv_route("in1", json!({"filters": ["f/a", "f/b"], "qos": 1}));
    assert!(driver.receive(&both, limits(300)).await.unwrap().is_empty());
    driver.release(&both).await;
    let only_a = drv_route("in1", json!({"filters": ["f/a"], "qos": 1}));
    assert!(driver
        .receive(&only_a, limits(500))
        .await
        .unwrap()
        .is_empty());
    publish_plain(broker.port, "f/b", &["from-b"]).await;
    publish_plain(broker.port, "f/a", &["from-a"]).await;
    let got = receive_n(&driver, &only_a, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rest = driver.receive(&only_a, limits(200)).await.unwrap();
    let all: Vec<_> = got
        .iter()
        .chain(rest.iter())
        .map(|m| m.payload.clone())
        .collect();
    assert_eq!(all, vec![Bytes::from_static(b"from-a")]);
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_message_reaches_an_in_route_on_v5_and_v3() {
    let broker = broker_or_skip!("allow_anonymous true");
    let big = "x".repeat(1024 * 1024);
    for version in ["v5", "v3"] {
        let driver = connect(&spec(broker.port, json!({"version": version})))
            .await
            .unwrap();
        let r = drv_route(
            &format!("big-{version}"),
            json!({"filters": ["big/#"], "qos": 1}),
        );
        assert!(driver.receive(&r, limits(300)).await.unwrap().is_empty());
        publish_plain(broker.port, "big/x", &[&big]).await;
        let got = receive_n(&driver, &r, 1).await;
        assert_eq!(got[0].payload.len(), big.len(), "{version}");
        // Every delivery has an identity of its own.
        driver.ack(&r, &[got[0].token]).await.unwrap();
        publish_plain(broker.port, "big/x", &["small"]).await;
        let next = receive_n(&driver, &r, 1).await;
        assert_ne!(got[0].src_id, next[0].src_id);
        driver.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_out_route_without_a_topic_or_destination_fails_as_a_route_setting() {
    let broker = broker_or_skip!("allow_anonymous true");
    let driver = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let r = drv_route("legacy", json!({}));
    let error = driver.send(&r, vec![out("x")]).await.unwrap_err();
    assert_eq!(error.code, "route_invalid");
    assert_eq!(error.scope, ErrorScope::Route);
    assert_eq!(error.class, ErrorClass::Config);
    driver.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_after_a_failed_message_is_not_submitted_behind_its_back() {
    // The broker is gone for longer than the request timeout: the first
    // message fails, the rest of the batch is not sent at all, so a retry by
    // the pump from the first message on cannot be overtaken by one of them.
    let mut broker = broker_or_skip!("allow_anonymous true");
    let listener = listen(broker.port, "o/#");
    let driver = connect(&spec(
        broker.port,
        json!({"version": "v5", "request_timeout_ms": 1500}),
    ))
    .await
    .unwrap();
    let r = drv_route("o", json!({"topic": "o/x", "qos": 1}));
    broker.stop();
    let started = std::time::Instant::now();
    let outcomes = driver
        .send(&r, vec![out("a"), out("b"), out("c")])
        .await
        .unwrap_or_else(|_| vec![SendOutcome::Transient("lost".into()); 3]);
    assert!(started.elapsed() < Duration::from_secs(8));
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, SendOutcome::Transient(_))),
        "{outcomes:?}"
    );
    broker.restart();
    // Nothing the pump was told failed arrives behind its back later: the
    // publishes nobody waits for any more are not sent after the reconnect.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let seen = payloads_of(&listener.seen.lock().clone());
    assert!(seen.is_empty(), "{seen:?}");
    driver.close().await;
}

// ---------------------------------------------------------------------------
// A scripted broker: answers a client the way a real one never would (a
// refused or downgraded subscription, a 3.1.1-only server), which mosquitto
// cannot be made to do.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Script {
    /// The reason code of the SUBACK on MQTT 5 and on 3.1.1.
    suback_v5: u8,
    suback_v3: u8,
    /// Answers an MQTT 5 CONNECT the way a 3.1.1 server does (a two byte
    /// CONNACK refusing the protocol level) and closes.
    v3_only: bool,
    /// The reason code of the CONNACK to an MQTT 5 CONNECT (0: accepted).
    connack_v5: u8,
    /// How the broker answers a QoS 2 publish (MQTT 5): `Qos2::Ok`, a PUBREC
    /// with an error, or a good PUBREC and a PUBCOMP with an error.
    qos2: Qos2,
}

#[derive(Clone, Copy, PartialEq)]
enum Qos2 {
    Ok,
    PubRecError,
    PubCompError,
}

/// What a scripted broker was asked, and the switch that makes it a 3.1.1
/// server from now on.
struct ScriptState {
    v3_only: std::sync::atomic::AtomicBool,
    v3_connects: std::sync::atomic::AtomicUsize,
    v5_connects: std::sync::atomic::AtomicUsize,
}

async fn read_packet(stream: &mut tokio::net::TcpStream) -> Option<(u8, Vec<u8>)> {
    use tokio::io::AsyncReadExt;
    let first = stream.read_u8().await.ok()?;
    let (mut length, mut shift) = (0usize, 0);
    loop {
        let byte = stream.read_u8().await.ok()?;
        length |= ((byte & 0x7f) as usize) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).await.ok()?;
    Some((first, body))
}

async fn serve_script(mut stream: tokio::net::TcpStream, script: Script, state: Arc<ScriptState>) {
    use std::sync::atomic::Ordering::SeqCst;
    use tokio::io::AsyncWriteExt;
    let mut level = 4u8;
    while let Some((first, body)) = read_packet(&mut stream).await {
        match first >> 4 {
            1 => {
                level = body.get(6).copied().unwrap_or(4);
                if level == 5 {
                    state.v5_connects.fetch_add(1, SeqCst);
                } else {
                    state.v3_connects.fetch_add(1, SeqCst);
                }
                if level == 5 && state.v3_only.load(SeqCst) {
                    let _ = stream.write_all(&[0x20, 0x02, 0x00, 0x01]).await;
                    return;
                }
                if level == 5 && script.connack_v5 != 0 {
                    let _ = stream
                        .write_all(&[0x20, 0x03, 0x00, script.connack_v5, 0x00])
                        .await;
                    return;
                }
                let reply: &[u8] = if level == 5 {
                    &[0x20, 0x03, 0x00, 0x00, 0x00]
                } else {
                    &[0x20, 0x02, 0x00, 0x00]
                };
                let _ = stream.write_all(reply).await;
            }
            3 => {
                let qos = (first >> 1) & 3;
                if qos > 0 {
                    let topic_len = u16::from_be_bytes([body[0], body[1]]) as usize;
                    let at = 2 + topic_len;
                    let (hi, lo) = (body[at], body[at + 1]);
                    let reply: Vec<u8> = match (qos, level == 5, script.qos2) {
                        (1, _, _) => vec![0x40, 0x02, hi, lo],
                        (_, false, _) | (_, true, Qos2::Ok | Qos2::PubCompError) => {
                            vec![0x50, 0x02, hi, lo]
                        }
                        (_, true, Qos2::PubRecError) => vec![0x50, 0x04, hi, lo, 0x80, 0x00],
                    };
                    let _ = stream.write_all(&reply).await;
                }
            }
            6 => {
                let reply: Vec<u8> = if level == 5 && script.qos2 == Qos2::PubCompError {
                    vec![0x70, 0x04, body[0], body[1], 0x92, 0x00]
                } else {
                    vec![0x70, 0x02, body[0], body[1]]
                };
                let _ = stream.write_all(&reply).await;
            }
            8 => {
                let id = [body[0], body[1]];
                let mut at = 2;
                if level == 5 {
                    at += 1 + body[at] as usize;
                }
                let mut codes = Vec::new();
                while at < body.len() {
                    let len = u16::from_be_bytes([body[at], body[at + 1]]) as usize;
                    at += 2 + len + 1;
                    codes.push(if level == 5 {
                        script.suback_v5
                    } else {
                        script.suback_v3
                    });
                }
                let mut reply = vec![0x90];
                let mut payload = id.to_vec();
                if level == 5 {
                    payload.push(0);
                }
                payload.extend(&codes);
                reply.push(payload.len() as u8);
                reply.extend(payload);
                let _ = stream.write_all(&reply).await;
            }
            12 => {
                let _ = stream.write_all(&[0xd0, 0x00]).await;
            }
            10 => {
                // UNSUBSCRIBE: UNSUBACK (MQTT 5 adds an empty property set and
                // a reason code per filter, which a client of ours never asks for).
                let reply: Vec<u8> = if level == 5 {
                    vec![0xb0, 0x04, body[0], body[1], 0x00, 0x11]
                } else {
                    vec![0xb0, 0x02, body[0], body[1]]
                };
                let _ = stream.write_all(&reply).await;
            }
            14 => return,
            _ => {}
        }
    }
}

async fn scripted(script: Script) -> u16 {
    scripted_with_state(script).await.0
}

async fn scripted_with_state(script: Script) -> (u16, Arc<ScriptState>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(ScriptState {
        v3_only: std::sync::atomic::AtomicBool::new(script.v3_only),
        v3_connects: Default::default(),
        v5_connects: Default::default(),
    });
    let shared = state.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_script(stream, script, shared.clone()));
        }
    });
    (port, state)
}

async fn first_receive_error(
    driver: &Arc<dyn BridgeDriver>,
    route: &DriverRoute,
) -> super::driver::DriverError {
    for _ in 0..20 {
        if let Err(e) = driver.receive(route, limits(200)).await {
            return e;
        }
    }
    panic!("the route did not fail");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_subscription_fails_that_route_only() {
    for (version, code) in [("v5", "topic_not_authorized"), ("v3", "subscribe_refused")] {
        let port = scripted(Script {
            suback_v5: 0x87,
            suback_v3: 0x80,
            v3_only: false,
            connack_v5: 0,
            qos2: Qos2::Ok,
        })
        .await;
        let driver = connect(&spec(port, json!({"version": version})))
            .await
            .unwrap();
        let bad = drv_route("bad", json!({"filters": ["secret/#"], "qos": 1}));
        let error = first_receive_error(&driver, &bad).await;
        assert_eq!(error.code, code, "{version}");
        assert_eq!(error.class, ErrorClass::Config);
        assert_eq!(error.scope, ErrorScope::Route, "{version}");
        // The connection (the out client) is unharmed, and so is the route:
        // it is started again by the next receive and fails the same way.
        let r = drv_route("o", json!({"topic": "any/x", "qos": 1}));
        assert_eq!(
            driver.send(&r, vec![out("still-works")]).await.unwrap(),
            vec![SendOutcome::Delivered],
            "{version}"
        );
        assert_eq!(first_receive_error(&driver, &bad).await.code, code);
        driver.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscription_granted_at_a_lower_qos_is_an_error_not_a_silent_downgrade() {
    for version in ["v5", "v3"] {
        let port = scripted(Script {
            suback_v5: 0x00,
            suback_v3: 0x00,
            v3_only: false,
            connack_v5: 0,
            qos2: Qos2::Ok,
        })
        .await;
        let driver = connect(&spec(port, json!({"version": version})))
            .await
            .unwrap();
        let r = drv_route("lower", json!({"filters": ["a/#"], "qos": 1}));
        let error = first_receive_error(&driver, &r).await;
        assert_eq!(error.code, "subscribe_downgraded", "{version}");
        assert_eq!(error.scope, ErrorScope::Route);
        // QoS 0 asked, QoS 0 granted: fine.
        let ok = drv_route("same", json!({"filters": ["a/#"], "qos": 0}));
        assert!(driver.receive(&ok, limits(300)).await.unwrap().is_empty());
        driver.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_falls_back_to_3_1_1_when_the_server_does_not_speak_mqtt_5() {
    let port = scripted(Script {
        suback_v5: 0,
        suback_v3: 1,
        v3_only: true,
        connack_v5: 0,
        qos2: Qos2::Ok,
    })
    .await;
    let driver = connect(&spec(port, json!({"version": "auto"})))
        .await
        .unwrap();
    assert_eq!(driver.protocol().as_deref(), Some("mqtt 3.1.1"));
    let r = drv_route("o", json!({"topic": "a/b", "qos": 1}));
    assert_eq!(
        driver.send(&r, vec![out("x")]).await.unwrap(),
        vec![SendOutcome::Delivered]
    );
    driver.close().await;
    // An explicit v5 does not fall back.
    let error = match connect(&spec(port, json!({"version": "v5"}))).await {
        Ok(_) => panic!("v5 must not fall back"),
        Err(e) => e,
    };
    // The server closes after a two byte CONNACK: a lost connection, which an
    // explicit v5 reports (it is retried by the runtime) instead of guessing.
    assert_eq!(error.class, ErrorClass::Transient);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_does_not_downgrade_for_an_answer_in_mqtt_5_a_refused_tcp_connection_or_a_silence() {
    // A broker that answers in v5 that it is busy (0x89) is a v5 broker.
    let (port, state) = scripted_with_state(Script {
        suback_v5: 0,
        suback_v3: 0,
        v3_only: false,
        connack_v5: 0x89,
        qos2: Qos2::Ok,
    })
    .await;
    let error = match connect(&spec(port, json!({"version": "auto"}))).await {
        Ok(_) => panic!("a busy broker does not connect"),
        Err(e) => e,
    };
    assert_eq!(error.code, "server_unavailable");
    assert_eq!(error.class, ErrorClass::Transient);
    assert_eq!(
        state.v3_connects.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no MQTT 3.1.1 attempt was made"
    );
    assert!(state.v5_connects.load(std::sync::atomic::Ordering::SeqCst) >= 1);

    // Quota exceeded, the same.
    let (port, state) = scripted_with_state(Script {
        suback_v5: 0,
        suback_v3: 0,
        v3_only: false,
        connack_v5: 0x97,
        qos2: Qos2::Ok,
    })
    .await;
    assert!(connect(&spec(port, json!({"version": "auto"})))
        .await
        .is_err());
    assert_eq!(
        state.v3_connects.load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // Nothing listens: a refused TCP connection says nothing about versions.
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let error = match connect(&spec(closed_port, json!({"version": "auto"}))).await {
        Ok(_) => panic!("nothing listens"),
        Err(e) => e,
    };
    assert_eq!(error.class, ErrorClass::Transient);
    assert!(!FaultKind::Network.suggests_older_protocol());
    assert!(!FaultKind::Timeout.suggests_older_protocol());
    assert!(!FaultKind::ServerUnavailable.suggests_older_protocol());
    assert!(!FaultKind::AuthRefused.suggests_older_protocol());
    assert!(FaultKind::ProtocolVersion.suggests_older_protocol());
    assert!(FaultKind::Closed.suggests_older_protocol());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broker_that_has_spoken_mqtt_5_is_never_downgraded_afterwards() {
    let (port, state) = scripted_with_state(Script {
        suback_v5: 0,
        suback_v3: 0,
        v3_only: false,
        connack_v5: 0,
        qos2: Qos2::Ok,
    })
    .await;
    let first = connect(&spec(port, json!({"version": "auto"})))
        .await
        .unwrap();
    assert_eq!(first.protocol().as_deref(), Some("mqtt 5"));
    first.close().await;
    // The same broker now closes on an MQTT 5 CONNECT, as a restarting v5
    // broker would: `auto` reports a lost connection and does not settle for
    // 3.1.1.
    state
        .v3_only
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let error = match connect(&spec(port, json!({"version": "auto"}))).await {
        Ok(_) => panic!("must not connect"),
        Err(e) => e,
    };
    assert_eq!(error.class, ErrorClass::Transient);
    assert_eq!(
        state.v3_connects.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

/// rumqttc 0.25 never gives back the inflight slot of a QoS 2 publish that the
/// broker answered with an error in PUBREC (or in PUBCOMP). The out client is
/// renewed once half of its window is lost that way, not later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_out_client_is_renewed_after_half_a_window_of_failed_qos2_exchanges() {
    for qos2 in [Qos2::PubRecError, Qos2::PubCompError] {
        let (port, state) = scripted_with_state(Script {
            suback_v5: 0,
            suback_v3: 0,
            v3_only: false,
            connack_v5: 0,
            qos2,
        })
        .await;
        let driver = connect(&spec(port, json!({"version": "v5", "max_inflight": 4})))
            .await
            .unwrap();
        let r = drv_route("q", json!({"topic": "q/x", "qos": 2}));
        let connects = || state.v5_connects.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(connects(), 1);
        driver.send(&r, vec![out("one")]).await.unwrap();
        // One failure is half of... a window of four: not yet.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects(), 1, "one lost slot is not enough");
        driver.send(&r, vec![out("two")]).await.unwrap();
        let renewed = async {
            for _ in 0..100 {
                if connects() >= 2 {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }
        .await;
        assert!(renewed, "the client was not renewed");
        // And it works afterwards.
        assert!(driver.send(&r, vec![out("three")]).await.is_ok());
        driver.close().await;
    }
}

#[test]
fn the_tracker_keeps_the_identifier_of_the_next_wake_request_free() {
    let mut t: Tracker<&str> = Tracker::with_wake(4);
    assert_eq!(t.wake_id(), 1);
    for name in ["a", "b", "c", "d", "e"] {
        t.push(1, name);
    }
    let handed = hand_out(&mut t, 10);
    // Four identifiers, one of them reserved: three publishes go, never id 1.
    assert_eq!(handed, vec![("a", 2), ("b", 3), ("c", 4)]);
    // The request went out under 1; the next one takes 2, which "a" holds.
    assert!(!t.wake_taken(1));
    assert_eq!(t.wake_id(), 2);
    assert!(t.wake_blocked());
    t.acked(Ack::PubAck, 2, Verdict::Accepted).unwrap();
    assert!(!t.wake_blocked());
    // Id 1 is free again for publishes, 2 is the reserved one now.
    let handed = hand_out(&mut t, 10);
    assert_eq!(handed, vec![("d", 1)]);
    // The counter wraps at its own limit.
    t.set_counter_max(3);
    assert!(!t.wake_taken(3));
    assert_eq!(t.wake_id(), 1);
    // A counter that ran past its limit (the broker's Receive Maximum shrank)
    // is followed, and flagged when it nears the overflow.
    assert!(!t.wake_taken(5));
    assert_eq!(t.wake_id(), 6);
    assert!(t.wake_taken(60_000));
}

#[test]
fn a_tracker_of_one_identifier_does_not_reserve_it() {
    let mut t: Tracker<&str> = Tracker::with_wake(1);
    assert_eq!(t.wake_id(), 0);
    t.push(1, "a");
    assert_eq!(hand_out(&mut t, 1), vec![("a", 1)]);
    assert!(!t.wake_blocked());
}

#[test]
fn a_long_queue_is_dispatched_and_acknowledged_in_order_within_a_time_bound() {
    let mut t: Tracker<u32> = Tracker::with_wake(101);
    for n in 0..20_000u32 {
        t.push(1, n);
    }
    let started = std::time::Instant::now();
    let mut order = Vec::new();
    let mut open: Vec<u16> = Vec::new();
    while order.len() < 20_000 {
        t.dispatch(100, |_, _, pkid| open.push(pkid));
        for pkid in open.drain(..) {
            let done = t.acked(Ack::PubAck, pkid, Verdict::Accepted).unwrap();
            order.push(done.data);
        }
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(order, (0..20_000).collect::<Vec<u32>>(), "order kept");
}

#[test]
fn the_in_packet_limit_is_a_small_multiple_of_the_message_limit() {
    assert_eq!(in_packet_limit(1_000_000), 2_000_000 + 64 * 1024);
    assert_eq!(
        in_packet_limit(8 * 1024 * 1024),
        16 * 1024 * 1024 + 64 * 1024
    );
    assert_eq!(in_packet_limit(usize::MAX), 64 * 1024 * 1024, "capped");
    assert_eq!(in_packet_limit(1), 2 + 64 * 1024);
}

#[test]
fn only_subscription_faults_stay_with_the_route_and_transport_faults_reach_the_connection() {
    for kind in [
        FaultKind::TopicNotAuthorized,
        FaultKind::SubscribeRefused,
        FaultKind::SubscribeDowngraded,
        FaultKind::OversizeIncoming,
        FaultKind::ClientIdRefused,
    ] {
        assert_eq!(kind.into_route_error().scope, ErrorScope::Route, "{kind:?}");
    }
    for kind in [
        FaultKind::Network,
        FaultKind::Closed,
        FaultKind::Timeout,
        FaultKind::ServerUnavailable,
        FaultKind::TlsCertificate,
        FaultKind::TlsHandshake,
        FaultKind::Protocol,
        FaultKind::ProtocolVersion,
        FaultKind::AuthRefused,
    ] {
        assert_eq!(
            kind.into_route_error().scope,
            ErrorScope::Connection,
            "{kind:?}"
        );
    }
}

#[test]
fn a_handshake_failure_that_follows_a_working_connection_is_ridden_out() {
    assert!(FaultKind::TlsHandshake.is_fatal());
    assert!(!FaultKind::TlsHandshake.is_fatal_after_connect());
    assert_eq!(
        FaultKind::TlsHandshake.into_error_after_connect().class,
        ErrorClass::Transient
    );
    assert!(FaultKind::TlsCertificate.is_fatal_after_connect());
    assert_eq!(
        FaultKind::TlsHandshake.into_error().class,
        ErrorClass::Config
    );
}

/// A session may hold messages for a filter the route no longer has (removed
/// while another node ran the route, or before a restart forgot it): they are
/// not the route's, so they are acknowledged and dropped, and counted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_for_a_filter_the_route_no_longer_has_is_dropped_and_counted() {
    let broker = broker_or_skip!("allow_anonymous true");
    let old = drv_route("stale", json!({"filters": ["old/+", "keep/+"], "qos": 1}));
    let node_a = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    assert!(node_a.receive(&old, limits(300)).await.unwrap().is_empty());
    node_a.release(&old).await;
    node_a.close().await;
    // The route lost "old/+" while nobody ran it; the session still has it,
    // and so does a node that never knew about it.
    forget_last_filters();
    let now = drv_route("stale", json!({"filters": ["keep/+"], "qos": 1}));
    publish_plain(broker.port, "old/queued", &["queued-old"]).await;
    publish_plain(broker.port, "keep/queued", &["queued-keep"]).await;
    let node_b = connect(&spec(broker.port, json!({"version": "v5"})))
        .await
        .unwrap();
    let got = receive_n(&node_b, &now, 1).await;
    assert_eq!(got[0].payload, Bytes::from_static(b"queued-keep"));
    // The session still delivers "old/+" live: dropped as well.
    publish_plain(broker.port, "old/live", &["live-old"]).await;
    publish_plain(broker.port, "keep/live", &["live-keep"]).await;
    let got2 = receive_n(&node_b, &now, 1).await;
    assert_eq!(got2[0].payload, Bytes::from_static(b"live-keep"));
    assert_eq!(node_b.take_dropped(&now), 2);
    node_b
        .ack(&now, &[got[0].token, got2[0].token])
        .await
        .unwrap();
    node_b.close().await;
}

/// A broker that completes the MQTT handshake and then never reads again, the
/// way a frozen process with open sockets behaves. The number of connections
/// it has accepted is how a test sees the client give up and reconnect.
async fn deaf_after_connack() -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::Ordering::SeqCst;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            count.fetch_add(1, SeqCst);
            tokio::spawn(async move {
                if let Some((_, body)) = read_packet(&mut stream).await {
                    let reply: &[u8] = if body.get(6) == Some(&5) {
                        &[0x20, 0x03, 0x00, 0x00, 0x00]
                    } else {
                        &[0x20, 0x02, 0x00, 0x00]
                    };
                    let _ = stream.write_all(reply).await;
                }
                // Hold the socket open and unread until the test ends.
                std::future::pending::<()>().await;
            });
        }
    });
    (port, accepted)
}

/// vendored rumqttc, patch 3 (PATCHES.md): a write that cannot finish because
/// the peer reads nothing ends with the network timeout and the client
/// reconnects. Without it the event loop sits in the write for good (keep-alive
/// cannot run inside it) and only the route's own request timeout, set far
/// higher here, would end the wait. The connect timeout is also the network
/// timeout of the event loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_peer_that_stops_reading_ends_a_stuck_write_with_the_network_timeout() {
    for version in ["v5", "v3"] {
        let (port, accepted) = deaf_after_connack().await;
        let driver = connect(&spec(
            port,
            json!({
                "version": version,
                "connect_timeout_ms": 1000,
                "request_timeout_ms": 60_000,
            }),
        ))
        .await
        .unwrap();
        assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
        let route = drv_route("o0", json!({"topic": "deaf/a", "qos": 0}));
        // 100 messages of 256 KiB: far more than the socket buffers of both
        // ends hold, so a write blocks.
        let batch: Vec<_> = (0..100)
            .map(|n| {
                let mut m = out(&n.to_string());
                m.payload = Bytes::from(vec![7u8; 256 * 1024]);
                m
            })
            .collect();
        let sender = {
            let driver = driver.clone();
            tokio::spawn(async move { driver.send(&route, batch).await })
        };
        let started = std::time::Instant::now();
        while accepted.load(std::sync::atomic::Ordering::SeqCst) < 2
            && started.elapsed() < Duration::from_secs(15)
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            accepted.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "{version}: the client never reconnected after {:?}",
            started.elapsed()
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{version}: reconnected only after {:?}",
            started.elapsed()
        );
        sender.abort();
        driver.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_in_route_is_ready_only_once_it_is_connected_and_subscribed() {
    let broker = broker_or_skip!("allow_anonymous true");
    let driver = connect(&spec(broker.port, json!({"version": "v3"})))
        .await
        .unwrap();
    let route = drv_route("rdy", json!({"filters": ["s/rdy"], "qos": 1}));
    assert!(!driver.route_ready(&route), "no client yet");
    // A first receive starts the client; once the broker granted the
    // subscription the route says so, with nothing received.
    let mut ready = false;
    for _ in 0..40 {
        assert!(driver
            .receive(&route, limits(100))
            .await
            .unwrap()
            .is_empty());
        if driver.route_ready(&route) {
            ready = true;
            break;
        }
    }
    assert!(ready, "the subscription was never granted");
    driver.release(&route).await;
    assert!(
        !driver.route_ready(&route),
        "a released route has no client"
    );
    driver.close().await;
}
