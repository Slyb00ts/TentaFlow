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
    BridgeDriver, DriverFactory, DriverRoute, DriverSpec, ErrorClass, OutMessage, ResolvedHost,
    SendOutcome,
};
use super::model::{BridgeConfig, BridgeKind, BridgeRoute};
use super::mqtt::*;
use super::tls::{build_client_config, TlsSettings};

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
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
fn plain_login_needs_a_username_and_external_needs_mutual_tls() {
    let mut cfg = config(json!({"hosts": ["h:1883"]}), vec![]);
    cfg.auth = map(json!({"mechanism": "plain"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.username");
    cfg.auth = map(json!({"mechanism": "external"}));
    assert_eq!(validate_config(&cfg).unwrap_err().field, "auth.mechanism");
    cfg.tls = map(json!({"mode": "mutual"}));
    validate_config(&cfg).unwrap();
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
        server_tls: None,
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
        prebuilt: None,
        record: None,
    }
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
