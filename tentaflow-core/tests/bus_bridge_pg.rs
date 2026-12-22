// =============================================================================
// File: tests/bus_bridge_pg.rs - the PostgreSQL client against a real server
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md sections 3.13, 3.15 and 4.2 (D1):
// the `pg` module over TLS with the CA of the bridge settings (verify-full:
// the certificate is checked against the NAME while the connection goes to an
// address), the refusal of foreign authorities, of plain text on every node
// unless the administrator allowed it (TB-08 #22), and the class of a
// refused login.
//
//   scripts/bus-bridge-gates.sh          (BRIDGE_PROTOCOLS=postgres starts the
//                                         `postgres` profile of tests/bridges/docker-compose.yml)
//
// or by hand:
//   TENTAFLOW_BRIDGE_TEST_PG_ADDR=127.0.0.1:19432 TENTAFLOW_BRIDGE_TEST_CERT_DIR=<gen-certs dir> \
//     cargo test -p tentaflow-core --test bus_bridge_pg -- --ignored
//
// Environment: TENTAFLOW_BRIDGE_TEST_PG_ADDR (host:port the server listens on),
// TENTAFLOW_BRIDGE_TEST_PG_HOST (name on the server certificate, default
// "localhost"), TENTAFLOW_BRIDGE_TEST_PG_USER / _PASS / _DB (tf / tfpass /
// tfjournal), TENTAFLOW_BRIDGE_TEST_CERT_DIR.
// =============================================================================

use std::net::SocketAddr;
use std::path::PathBuf;

use serde_json::json;
use tentaflow_core::bus::bridge::driver::{DriverError, ErrorClass, ResolvedHost};
use tentaflow_core::bus::bridge::model::BridgeSecret;
use tentaflow_core::bus::bridge::tls::{build_client_config, TlsSettings};
use tentaflow_core::pg::{connect, PgConnectOptions, PgConnection};
use tentaflow_protocol::environment::NodeEnvironment;

fn var(name: &str, default: Option<&str>) -> String {
    std::env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| default.map(str::to_string))
        .unwrap_or_else(|| {
            panic!("{name} is not set; run these tests through scripts/bus-bridge-gates.sh")
        })
}

fn cert(file: &str) -> String {
    let dir = PathBuf::from(var("TENTAFLOW_BRIDGE_TEST_CERT_DIR", None));
    std::fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("certificate {file}: {e}"))
}

/// Options for the server of the compose profile; `ca` is the CA file the
/// bridge trusts (`None`: no TLS at all).
fn options(ca: Option<&str>, env: NodeEnvironment, password: &str) -> PgConnectOptions {
    let addr: SocketAddr = var("TENTAFLOW_BRIDGE_TEST_PG_ADDR", None)
        .parse()
        .expect("TENTAFLOW_BRIDGE_TEST_PG_ADDR is host:port");
    let host = ResolvedHost {
        host: var("TENTAFLOW_BRIDGE_TEST_PG_HOST", Some("localhost")),
        addrs: vec![addr],
    };
    let mut options = PgConnectOptions::new(
        vec![host],
        var("TENTAFLOW_BRIDGE_TEST_PG_DB", Some("tfjournal")),
        var("TENTAFLOW_BRIDGE_TEST_PG_USER", Some("tf")),
        env,
    );
    options.password = Some(BridgeSecret::new(password.to_string()));
    options.tls = ca.map(|ca_pem| {
        let settings = TlsSettings::from_json(
            json!({"mode": "server", "ca_pem": cert(ca_pem)})
                .as_object()
                .unwrap(),
        )
        .expect("tls settings");
        build_client_config(&settings, None)
            .expect("tls config")
            .expect("tls on")
    });
    options
}

fn good_password() -> String {
    var("TENTAFLOW_BRIDGE_TEST_PG_PASS", Some("tfpass"))
}

async fn refused(options: PgConnectOptions) -> DriverError {
    match connect(&options).await {
        Ok(_) => panic!("the connection was expected to be refused"),
        Err(e) => e,
    }
}

async fn connected(options: PgConnectOptions) -> PgConnection {
    connect(&options)
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"))
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn verify_full_tls_reaches_the_server_by_name() {
    // The connection goes to 127.0.0.1 (the address), the certificate is
    // verified against "localhost" (the name).
    let conn = connected(options(
        Some("ca.crt"),
        NodeEnvironment::Prod,
        &good_password(),
    ))
    .await;
    assert!(conn.is_encrypted());
    let row = conn
        .timed(conn.client().query_one(
            "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
            &[],
        ))
        .await
        .expect("pg_stat_ssl");
    assert!(row.get::<_, bool>(0), "the server sees an SSL session");
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_foreign_ca_is_refused() {
    let e = refused(options(
        Some("other-ca.crt"),
        NodeEnvironment::Prod,
        &good_password(),
    ))
    .await;
    assert_eq!(e.class, ErrorClass::Config);
    assert_eq!(e.code, "tls_certificate");
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn plain_text_is_refused_unless_allowed_and_then_by_the_server() {
    // Without the administrator's leave no node opens the socket, whatever its
    // environment (TB-08 #22: a `dev` node used to go without TLS).
    for env in [NodeEnvironment::Prod, NodeEnvironment::Dev] {
        let e = refused(options(None, env, &good_password())).await;
        assert_eq!(e.class, ErrorClass::Config, "{env:?}");
        assert_eq!(e.code, "tls_required", "{env:?}");
    }
    // Allowed, the connection goes out and meets `hostssl` only in the pg_hba
    // file of the server: no rule for the plain connection (SQLSTATE 28000).
    let mut allowed = options(None, NodeEnvironment::Prod, &good_password());
    allowed.allow_unencrypted = true;
    let e = refused(allowed).await;
    assert_eq!(e.class, ErrorClass::Auth);
}

#[tokio::test]
#[ignore = "needs the PostgreSQL of tests/bridges (scripts/bus-bridge-gates.sh)"]
async fn a_wrong_password_is_an_auth_error() {
    let e = refused(options(
        Some("ca.crt"),
        NodeEnvironment::Prod,
        "not-the-password",
    ))
    .await;
    assert_eq!(e.class, ErrorClass::Auth);
}
