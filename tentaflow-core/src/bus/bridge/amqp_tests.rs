// =============================================================================
// File: bus/bridge/amqp_tests.rs - tests of the AMQP driver
// =============================================================================
// The unit tests here need nothing. What needs a RabbitMQ (connect, publish,
// consume) is in `tests/bus_bridge_amqp.rs`, which runs against the broker of
// `tests/bridges/docker-compose.yml` or any broker named by the
// `TENTAFLOW_BRIDGE_TEST_AMQP_*` variables.
// =============================================================================

use std::time::Duration;

use serde_json::{json, Map, Value};

use super::amqp::*;

use super::model::{BridgeConfig, BridgeKind, BridgeRoute};

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn config(endpoint: Value, routes: Vec<BridgeRoute>) -> BridgeConfig {
    BridgeConfig {
        name: "rabbit".into(),
        kind: BridgeKind::Amqp,
        environment: "dev".into(),
        endpoint: map(endpoint),
        tls: Map::new(),
        auth: map(json!({"username": "tf"})),
        limits: None,
        routes,
    }
}

// ---------------------------------------------------------------------------
// Settings and validation
// ---------------------------------------------------------------------------

#[test]
fn a_host_with_a_scheme_a_login_or_a_path_is_refused_without_quoting_it() {
    for host in [
        "amqp://h:5672",
        "user:s3cret@h:5672",
        "user@h:5672",
        "h:5672/vhost",
    ] {
        let cfg = config(json!({ "hosts": [host] }), vec![]);
        let error = validate_config(&cfg).unwrap_err();
        assert_eq!(error.field, "endpoint.hosts", "{host}");
        assert!(!format!("{error:?}").contains("s3cret"), "{host}");
    }
}

// ---------------------------------------------------------------------------
// FaultKind
// ---------------------------------------------------------------------------

fn amqp_error(kind: lapin::protocol::AMQPErrorKind, text: &str) -> lapin::Error {
    lapin::ErrorKind::ProtocolError(lapin::protocol::AMQPError::new(kind, text.into())).into()
}

fn soft(error: lapin::protocol::AMQPSoftError, text: &str) -> lapin::Error {
    amqp_error(lapin::protocol::AMQPErrorKind::Soft(error), text)
}

#[test]
fn fault_texts_never_carry_what_the_broker_said() {
    // The broker's own words only decide the class; they are not copied.
    let error = soft(
        lapin::protocol::AMQPSoftError::ACCESSREFUSED,
        "login refused for user hunter2",
    );
    let fault = FaultKind::from_lapin(&error, Phase::Connect);
    assert!(!fault.into_error().message.contains("hunter2"));
}

// ---------------------------------------------------------------------------
// Out: return attribution and the outcome of a batch
// ---------------------------------------------------------------------------

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("inst/topic/0/{i}")).collect()
}

fn view(settled: Settled, returned: Option<&str>) -> ConfirmView {
    ConfirmView {
        settled,
        returned_id: returned.map(str::to_string),
        returned_anonymous: false,
    }
}

#[test]
fn a_return_is_attributed_by_message_id_not_by_the_confirm_that_carried_it() {
    let ids = ids(10);
    // lapin hands the oldest waiting return to whichever confirm completes
    // next: here message 3's return sits on confirm 0 and message 7's on
    // confirm 9, and only message 5's is on its own confirm.
    let mut views: Vec<ConfirmView> = (0..10).map(|_| view(Settled::Ack, None)).collect();
    views[0].returned_id = Some(ids[3].clone());
    views[5].returned_id = Some(ids[5].clone());
    views[9].returned_id = Some(ids[7].clone());
    let fates = attribute(&ids, &views);
    for (i, fate) in fates.iter().enumerate() {
        let expected = if [3, 5, 7].contains(&i) {
            Fate::Unroutable
        } else {
            Fate::Delivered
        };
        assert_eq!(*fate, expected, "message {i}");
    }
}

#[test]
fn every_seventh_message_of_a_thousand_is_unroutable_wherever_its_return_sits() {
    let ids = ids(1000);
    let returned: Vec<usize> = (0..1000).filter(|i| i % 7 == 0).collect();
    let mut views: Vec<ConfirmView> = (0..1000).map(|_| view(Settled::Ack, None)).collect();
    // Hash-map order of a multiple ack: the returns land on shuffled confirms
    // (one per confirm, as lapin attaches at most one).
    for (n, message) in returned.iter().enumerate() {
        let carrier = (n * 389 + 11) % 1000;
        assert!(
            views[carrier].returned_id.is_none(),
            "a carrier is used once"
        );
        views[carrier].returned_id = Some(ids[*message].clone());
    }
    let fates = attribute(&ids, &views);
    let unroutable: Vec<usize> = fates
        .iter()
        .enumerate()
        .filter(|(_, f)| **f == Fate::Unroutable)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(unroutable, returned, "exactly the returned messages");
    assert!(fates
        .iter()
        .enumerate()
        .all(|(i, f)| i % 7 == 0 || *f == Fate::Delivered));
}

// ---------------------------------------------------------------------------
// A wait for the broker ends when the connection is down
// ---------------------------------------------------------------------------

mod lost_connection {}

// ---------------------------------------------------------------------------
// In: tokens, the acknowledgement planner, headers
// ---------------------------------------------------------------------------

fn planner_with(tags: std::ops::RangeInclusive<u64>) -> AckPlanner {
    let mut planner = AckPlanner::default();
    for tag in tags {
        planner.delivered(tag);
    }
    planner
}

fn op(tag: u64, multiple: bool) -> AckOp {
    AckOp { tag, multiple }
}

#[test]
fn a_run_with_a_gap_is_one_ack_per_tag_never_a_multiple() {
    let mut planner = planner_with(1..=10);
    // Tag 1 is still outstanding: a multiple ack of 4 would settle it too.
    assert_eq!(
        planner.plan(&[2, 3, 4]),
        vec![op(2, false), op(3, false), op(4, false)]
    );
    // Resolving the front afterwards is the front run again.
    assert_eq!(planner.plan(&[1]), vec![op(1, false)]);
    assert_eq!(planner.plan(&[5, 6]), vec![op(6, true)]);
}

// ---------------------------------------------------------------------------
// TLS: the name the driver sends and the pin it holds to
// ---------------------------------------------------------------------------

/// Every test that opens a lapin connection holds this lock while it does:
/// `io_threads` counts the `lapin-io-loop` threads of the whole process, and a
/// connection opened by a test that runs in parallel would disturb the count.
static LAPIN_CONNECTIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

mod tls_wire {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use rustls::pki_types::PrivateKeyDer;
    use tokio::net::TcpListener;

    use super::super::amqp::AmqpDriverFactory;
    use super::super::driver::{DriverFactory, DriverSpec, ResolvedHost};
    use super::super::model::{BridgeKind, BridgeSecret};
    use super::super::tls::{build_client_config, TlsSettings};
    use super::*;

    pub(super) struct Pki {
        pub(super) cert_pem: String,
        key_pem: String,
    }

    pub(super) fn pki(name: &str) -> Pki {
        let certified = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
        Pki {
            cert_pem: certified.cert.pem(),
            key_pem: certified.signing_key.serialize_pem(),
        }
    }

    /// A TLS server that completes one handshake and records the server name
    /// of the ClientHello, then says nothing (a silent AMQP broker).
    async fn serve_recording(
        server: &Pki,
    ) -> (u16, tokio::sync::oneshot::Receiver<Option<String>>) {
        let key = PrivateKeyDer::try_from(
            rustls_pemfile::private_key(&mut server.key_pem.as_bytes())
                .unwrap()
                .unwrap()
                .secret_der()
                .to_vec(),
        )
        .unwrap();
        let certs: Vec<_> = rustls_pemfile::certs(&mut server.cert_pem.as_bytes())
            .collect::<Result<_, _>>()
            .unwrap();
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let start =
                tokio_rustls::LazyConfigAcceptor::new(rustls::server::Acceptor::default(), sock)
                    .await
                    .unwrap();
            let name = start.client_hello().server_name().map(str::to_string);
            let _ = tx.send(name);
            // Finish the handshake and hold the stream: the client then waits
            // for an AMQP greeting that never comes.
            let _stream = start.into_stream(config).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        (port, rx)
    }

    pub(super) fn spec(port: u16, host: &str, tls: serde_json::Value) -> DriverSpec {
        let tls_settings = TlsSettings::from_json(tls.as_object().unwrap()).unwrap();
        let mut secrets = BTreeMap::new();
        secrets.insert("password".to_string(), BridgeSecret::new("x".to_string()));
        DriverSpec {
            kind: BridgeKind::Amqp,
            instance_id: "inst".into(),
            bridge_id: "bridge".into(),
            endpoint: json!({"hosts": [format!("{host}:{port}")], "connect_timeout_ms": 1500})
                .as_object()
                .cloned()
                .unwrap(),
            auth: json!({"mechanism": "plain", "username": "u"})
                .as_object()
                .cloned()
                .unwrap(),
            limits: Default::default(),
            tls: build_client_config(&tls_settings, None).unwrap(),
            secrets,
            addresses: vec![ResolvedHost {
                host: host.to_string(),
                addrs: vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))],
            }],
            env: tentaflow_protocol::environment::NodeEnvironment::Dev,
            cursor: None,
            server_tls: None,
        }
    }

    #[tokio::test]
    async fn a_certificate_for_another_name_is_refused() {
        let _serial = super::LAPIN_CONNECTIONS.lock().await;
        let server = pki("someone.else.test");
        let (port, _sni) = serve_recording(&server).await;
        let spec = spec(
            port,
            "mq.example.test",
            json!({"mode": "server", "ca_pem": server.cert_pem}),
        );
        let err = AmqpDriverFactory::new().connect(&spec).await.err().unwrap();
        assert_eq!(err.code, "tls_certificate", "{err:?}");
    }
}

// ---------------------------------------------------------------------------
// A connect that times out leaves no IO thread behind
// ---------------------------------------------------------------------------

/// The number of threads of this process named `lapin-io-loop`.
#[cfg(target_os = "linux")]
fn io_threads() -> usize {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path().join("comm")).ok())
        .filter(|name| name.trim() == "lapin-io-loop")
        .count()
}

/// A peer that accepts the connection and never says a word, TLS or not, must
/// not leave the connection's IO thread (and its socket) behind once the
/// connect timeout has passed. The peer holds its end open, so only the
/// driver's own shutdown of the socket can end the thread.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod io_threads_left_behind {}
