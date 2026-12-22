// =============================================================================
// Plik: net/iroh/mod.rs
// Opis: Transport iroh. Eksportuje `IrohEndpoint` oraz stale ALPN dla trzech
//       kanalow: mesh (node-to-node), pairing (handshake nowego peera), api
//       (browser i zewnetrzne klienty). Rdzen oparty o `iroh::Endpoint`
//       z discovery LAN (mDNS), DHT (pkarr-mainline) oraz relayami z presetu
//       N0 (`*.relay.n0.iroh-canary.iroh.link`) - custom relay mozna wstrzyknac
//       przez config.toml lub DB settings.
// =============================================================================

pub mod endpoint;
pub mod handler;
pub mod pairing;
pub mod relay;

use tentaflow_protocol::SCHEMA_VERSION;

pub use endpoint::{IrohConfig, IrohEndpoint, IrohEndpointError};
pub use handler::{IrohConnection, IrohStreamError};
pub use pairing::{initiate_pairing_over_iroh, PairingHandler};
pub use relay::{load_relay_url, RELAY_URL_SETTING_KEY};

/// `<name>/v<SCHEMA_VERSION>`. The version is in the name because the ALPN is
/// the one thing both ends must agree on before a single byte of ours is
/// exchanged: a node on another version fails the TLS handshake, whichever side
/// dials, so it can neither be sent an operation it would half understand nor
/// have an old command executed here.
macro_rules! node_alpn {
    ($name:literal) => {{
        const PREFIX: &[u8] = concat!($name, "/v").as_bytes();
        const ALPN: [u8; PREFIX.len() + VERSION_DIGITS] = with_schema_version(PREFIX);
        &ALPN
    }};
}

const VERSION_DIGITS: usize = SCHEMA_VERSION.ilog10() as usize + 1;

const fn with_schema_version<const N: usize>(prefix: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    let mut i = 0;
    while i < prefix.len() {
        out[i] = prefix[i];
        i += 1;
    }
    let mut rest = SCHEMA_VERSION;
    let mut end = N;
    while end > prefix.len() {
        end -= 1;
        out[end] = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    out
}

/// ALPN dla komunikacji mesh node-to-node. CBOR `MessageBody` z kind discrim
/// 0x10-0x18 (heartbeat, gossip, forwarding).
pub const ALPN_MESH: &[u8] = node_alpn!("tentaflow-mesh");

/// ALPN dla pairing handshake pierwszego kontaktu. Payload jest CBOR.
pub const ALPN_PAIRING: &[u8] = node_alpn!("tentaflow-pairing");

/// ALPN dla transferu baseline-adopt po juz-zaufanym pairingu. Joiner dialuje,
/// donor akceptuje; sekwencja `BaselineElect` -> `BaselineAck` ->
/// `BaselineHeader` -> `BaselineChunk`* (z `BaselineChunkAck` per chunk). Ramki
/// to len-prefixed CBOR. Osobny ALPN (nie pairing) bo to inna faza zycia peera
/// (po confirm), inna maszyna stanow, i moze biec rownolegle do mesh heartbeatow.
pub const ALPN_BASELINE: &[u8] = node_alpn!("tentaflow-baseline");

/// ALPN dla bulk-transferu artefaktów modeli (ZIP) między węzłami. Osobny ALPN
/// bo to jeden duży strumień bajtów (open_bi), nie request/response komend mesh -
/// unika tysięcy round-tripów przy przenoszeniu modelu (np. MLX z B na C).
pub const ALPN_ARTIFACT: &[u8] = node_alpn!("tentaflow-artifact");

/// ALPN dla replikacji TentaBus (M2, PLAN-M2 §1d). Osobny ALPN, nie
/// `ALPN_MESH`: jeden bidi stream per (org, topik, partycja, follower) niosący
/// ramki `bus::replication::frames::ReplFrame` (Hello/Batch/Ack/Heartbeat/…,
/// len-prefixed CBOR - PLAN-M2 §1b), żyjący tak długo jak sama replikacja, nie
/// jak pojedynczy request/response komend mesh. Ten sam wzorzec co
/// `ALPN_ARTIFACT` (bulk stream), inny cel: `ALPN_ARTIFACT` to jeden transfer
/// i koniec, tu strumień trwa cały czas trwania roli leader/follower danej
/// partycji i musi przetrwać wiele batchy bez ponownego handshake'u.
pub const ALPN_BUS: &[u8] = node_alpn!("tentaflow-bus");

/// ALPN of the S3 cluster mode (`s3::cluster`, stage S3-8): one bidi stream
/// per S3 request that a node passes to the bucket's home node, the HTTP
/// request and response heads as CBOR and both bodies raw. Its own ALPN, so
/// object data never shares a connection with the mesh's commands, and so
/// its connections carry their own windows, stream limit and idle timeout.
pub const ALPN_S3: &[u8] = node_alpn!("tentaflow-s3");

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn node() -> IrohEndpoint {
        IrohEndpoint::bind(IrohConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            enable_lan_discovery: false,
            enable_dht_discovery: false,
            disable_portmapper: true,
            ..IrohConfig::new_ephemeral()
        })
        .await
        .unwrap()
    }

    /// Whether `from` gets a connection to `to` under `alpn`. A refusal must be
    /// the peer's answer about the protocol, not a dial that went nowhere.
    async fn connects(from: &IrohEndpoint, to: &IrohEndpoint, alpn: &[u8]) -> bool {
        let addr = to
            .inner()
            .bound_sockets()
            .into_iter()
            .filter(|a| a.is_ipv4())
            .fold(iroh::EndpointAddr::new(to.id()), |a, s| a.with_ip_addr(s));
        let accept = async {
            let _ = to.inner().accept().await.unwrap().await;
        };
        let (dialled, ()) = tokio::time::timeout(Duration::from_secs(20), async {
            tokio::join!(from.connect(addr, alpn), accept)
        })
        .await
        .expect("the peer did not answer");
        match dialled {
            Ok(_) => true,
            Err(e) => {
                let why = format!("{e:?}");
                assert!(why.contains("known protocol"), "{why}");
                false
            }
        }
    }

    /// Every channel between nodes refuses a node on another schema version,
    /// and one released before the version was part of the name. A channel that
    /// did not would let such a node miss a withdrawn right.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_node_on_another_schema_version_is_refused_on_every_channel() {
        let (this, other) = (node().await, node().await);
        for alpn in [
            ALPN_MESH,
            ALPN_PAIRING,
            ALPN_BASELINE,
            ALPN_ARTIFACT,
            ALPN_BUS,
            ALPN_S3,
        ] {
            let name = std::str::from_utf8(alpn).unwrap();
            let channel = name
                .strip_suffix(&format!("/v{SCHEMA_VERSION}"))
                .unwrap_or_else(|| panic!("{name} does not carry the schema version"));
            assert!(connects(&other, &this, alpn).await, "{name}");
            for version in [1, 2, SCHEMA_VERSION - 1, SCHEMA_VERSION + 1] {
                let foreign = format!("{channel}/v{version}");
                assert!(
                    !connects(&other, &this, foreign.as_bytes()).await,
                    "{foreign}"
                );
            }
        }
    }
}
