// =============================================================================
// Plik: mesh/iroh_manager.rs
// Opis: Menedzer mesh zbudowany na iroh::Endpoint. Odpowiednik QuicMeshManager,
//       rozni sie transportem (iroh QUIC + relay + LAN mDNS + DHT pkarr) i
//       brakiem warstwy AEAD (TLS 1.3 iroh wystarcza). Trzyma mape aktywnych
//       polaczen po EndpointId, emituje zdarzenia do broadcast::Receiver.
//       Uni streamy mesh przenosza podpisane envelope UFP/2.
// =============================================================================

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use dashmap::DashMap;
use iroh::endpoint::{Connection, WeakConnectionHandle};
use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
use parking_lot::RwLock;
use tokio::sync::{broadcast, mpsc, RwLock as AsyncRwLock};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::mesh::security::MeshSecurity;
use crate::net::iroh::{
    handler::IrohStreamError,
    pairing::{
        endpoint_addr_from_hints, hints_with_relay_fallback, load_trusted_contact_hints,
        merge_contact_hints, PairingContactHints, PairingHandler,
    },
    IrohConfig, IrohEndpoint, IrohEndpointError, ALPN_ARTIFACT, ALPN_BASELINE, ALPN_BUS, ALPN_MESH,
    ALPN_PAIRING,
};

/// Typ callbacka do obslugi forward requestow (compat z QuicMeshManager).
pub type ForwardHandler = Arc<
    dyn Fn(Vec<u8>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<u8>> + Send>>
        + Send
        + Sync,
>;

pub type ForwardStreamHandler = Arc<
    dyn Fn(
            Vec<u8>,
            mpsc::UnboundedSender<Vec<u8>>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// Owner-side camera relay handler. Unlike `ForwardStreamHandler` it writes into
/// a BOUNDED channel (`send().await`) so a slow observer back-pressures the
/// StreamHub broadcast drain instead of growing memory without limit. The QUIC
/// writer reads the bounded receiver and applies flow-control on the wire.
pub type CameraStreamHandler = Arc<
    dyn Fn(
            Vec<u8>,
            mpsc::Sender<Vec<u8>>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// Owner-side LiDAR relay handler. Identical shape to `CameraStreamHandler`
/// (payload → frames via a BOUNDED channel so a slow observer back-pressures the
/// StreamHub broadcast drain instead of growing memory without limit) but a
/// different payload (LiDAR subscribe) - kept separate so the two never alias.
pub type LidarStreamHandler = Arc<
    dyn Fn(
            Vec<u8>,
            mpsc::Sender<Vec<u8>>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// Flattens an error and everything it wraps into one line.
///
/// `iroh`'s `ConnectError` variants carry the reason that actually matters in
/// `source` - the top level says only "Unable to connect to remote", which is
/// exactly as much as "it did not work". Neither `{e}` nor `{e:?}` walks the
/// chain, so a bus dial failure reached the replication logs with the cause
/// stripped off (measured while chasing why a restarted node stays
/// unreachable in `tests/process_three_node_bus_failover.rs`'s phase 5).
fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        source = cause.source();
    }
    out
}

/// M2 (PLAN-M2 §1d): owner-side handler for accepted `ALPN_BUS` connections.
/// Unlike `ForwardStreamHandler`/`CameraStreamHandler` this hands over the
/// whole `Connection`, not a parsed payload + reply channel - a replication
/// stream is long-lived (PLAN-M2 §1b: one bidi stream per (org, topic,
/// partition, follower), living as long as the leader/follower role does),
/// so all further stream lifecycle (accepting bi-streams, the Hello/HelloAck
/// handshake, per-batch framing) belongs to `bus::replication` (wave 1,
/// agent EL's `manager.rs`), not to this file. `remote_hex` is passed
/// alongside since the handler has no other way to learn the already
/// trust-checked peer id the connection came from.
pub type BusAcceptHandler = Arc<dyn Fn(String, iroh::endpoint::Connection) + Send + Sync>;

/// Bounded capacity for the owner-side camera relay channel between the
/// StreamHub broadcast drain and the QUIC writer. Matches the StreamHub
/// broadcast capacity so the relay never queues more than one broadcast window
/// before either the wire drains it or the slow observer is cut.
const CAMERA_RELAY_CHANNEL_CAPACITY: usize = 32;

/// Aborts the wrapped task when dropped. Used so an early return on the
/// owner-side camera bi-stream cancels the spawned relay handler immediately
/// instead of leaving it parked in `recv().await` holding a StreamHub handle.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Odpowiedz komendy mesh - typed payload zamiast string output.
#[derive(Debug, Clone)]
pub struct CommandWaitResponse {
    pub command_id: String,
    pub ok: bool,
    pub payload: tentaflow_protocol::mesh::MeshCommandResponsePayload,
    pub error: Option<String>,
    /// Machine-readable kind of the failure, when the peer gave one (see
    /// `command_tasks::BUSY_ERROR_CODE`).
    pub error_code: Option<String>,
    /// See `CommandResponse::restarted`.
    pub restarted: Option<bool>,
}

impl CommandWaitResponse {
    /// The peer had no slot for the command: it was not run, and may be sent
    /// again later.
    pub fn is_busy(&self) -> bool {
        self.error_code.as_deref() == Some(crate::mesh::command_tasks::BUSY_ERROR_CODE)
    }
}

const MAX_MSG_BYTES: usize = 16 * 1024 * 1024;
/// Pairing handshakes carry keys, contact hints and a trusted-key list -
/// kilobytes even for a large fleet.
const PRE_TRUST_MAX_MSG_BYTES: usize = 256 * 1024;

/// Konfiguracja startowa mesh menedzera iroh.
pub struct IrohMeshConfig {
    /// Identyfikator lokalny - informacja pomocnicza (iroh uzywa EndpointId z keypair).
    pub node_id: String,
    /// Adres bind dla QUIC.
    pub bind_addr: std::net::SocketAddr,
    /// URL publicznego lub self-hosted relay.
    pub relay_url: Option<RelayUrl>,
    /// Czy wlaczyc wbudowane LAN mDNS (swarm-discovery). Na iOS false -
    /// iOS blokuje raw multicast bez Apple entitlementa; LAN discovery
    /// idzie przez natywny Bonjour (NWBrowser) w warstwie Swift.
    pub enable_lan_discovery: bool,
    /// Czy wlaczyc DHT (pkarr-mainline) discovery. Mobile defaultowo false -
    /// DHT listening + bootstrap dodaje ~0.5-1s do starta i na mobile nie
    /// jest potrzebne (LAN Bonjour + iroh relay wystarcza).
    pub enable_dht_discovery: bool,
    /// Gotowy filtr adresow publikowanych przez iroh (relay + mDNS). Buduje go
    /// pipeline na bazie ustawien GUI (`mesh.bind_mode` + filtry advertise) i
    /// wstrzykuje tutaj - iroh_manager nie dotyka DbPool.
    pub addr_filter: Option<iroh::address_lookup::AddrFilter>,
    /// Wylacz portmapper iroh (UPnP/NAT-PMP/PCP) - przy pinowanym interfejsie.
    pub disable_portmapper: bool,
}

impl Default for IrohMeshConfig {
    fn default() -> Self {
        Self {
            node_id: String::new(),
            bind_addr: std::net::SocketAddr::from(([0, 0, 0, 0], 0)),
            relay_url: None,
            enable_lan_discovery: true,
            enable_dht_discovery: true,
            addr_filter: None,
            disable_portmapper: false,
        }
    }
}

/// Zdarzenia emitowane przez IrohMeshManager.
#[derive(Debug, Clone)]
pub enum IrohMeshEvent {
    PeerConnected {
        node_id: String,
    },
    PeerDisconnected {
        node_id: String,
    },
    HeartbeatReceived {
        node_id: String,
        heartbeat: Vec<u8>,
    },
    /// A trusted peer of the same environment opened a bus connection to this
    /// node: its process is up and reaches us now. Carries no data; the
    /// replication manager counts it as a sign of life, as a heartbeat.
    BusConnectionAccepted {
        node_id: String,
    },
    NodeInfoReceived {
        node_id: String,
        data: Vec<u8>,
    },
    HelloReceived {
        node_id: String,
        data: Vec<u8>,
    },
    TopologyAnnounceReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    KnownPeersReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    PairingRequestReceived {
        peer_id: String,
        data: Vec<u8>,
    },
    PairingConfirmReceived {
        peer_id: String,
        data: Vec<u8>,
    },
    PairingRejectReceived {
        peer_id: String,
        data: Vec<u8>,
    },
    PairingTrusted {
        hints: PairingContactHints,
    },
    /// Obsolete cluster snapshot from a peer on an older build. Clusters are
    /// Sync Ledger resources now (`core.cluster`), so the pipeline logs this
    /// and drops it - the snapshot replaced the whole local config, which made
    /// a peer holding none a cluster-wiping event.
    RoutingSyncReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    TrustRevokedReceived {
        node_id: String,
        revoked_node_id: String,
        /// Original revocation time from the wire; `None` from older nodes.
        revoked_at: Option<String>,
    },
    TrustedKeysSyncReceived {
        node_id: String,
        /// (node_id, public_key_hex, origin_approved_at). `approved_at` keeps the
        /// trust-expiry TTL anchored to the origin's first pairing across mirroring.
        keys: Vec<(String, String, String)>,
    },
    /// F1b P3.B - peer pushed its HMAC issuer keys (pickup_token, frame_url,
    /// recording_url). Payload carries raw 32-byte secrets + optional
    /// previous-window key per scope; receiver must already trust the sender
    /// (the dispatcher enforces this in `pipeline.rs`).
    HmacKeysSyncReceived {
        node_id: String,
        payload: tentaflow_protocol::mesh::HmacKeysSyncPayload,
    },
    /// A peer pushed the fleet secrets it holds, sealed for this node. The
    /// pipeline checks that the sender may change them before adopting any.
    SharedSecretsSyncReceived {
        node_id: String,
        payload: tentaflow_protocol::mesh::SharedSecretsSyncPayload,
    },
    /// A peer pushed the agent-account credentials it may hand to this node,
    /// each sealed for it. The pipeline checks the home-node rule and the
    /// account fleet flag before adopting any.
    ProviderCredentialsSyncReceived {
        node_id: String,
        payload: tentaflow_protocol::mesh::ProviderCredentialsSyncPayload,
    },
    /// F1b P3.C-1 - trust-paired peer asked us for a frame whose `frame_url`
    /// they hold. Server-side handling (lookup in local frame store, build
    /// `FrameProxyResponsePayload`) is wired in P3.C-2.
    FrameProxyRequestReceived {
        from_node_id: String,
        payload: tentaflow_protocol::mesh::FrameProxyRequestPayload,
    },
    /// F1b P3.C-1 - trust-paired peer replied to one of our outstanding
    /// proxy requests. Client-side completion (pending-map lookup, oneshot
    /// resolve) is wired in P3.C-2.
    FrameProxyResponseReceived {
        from_node_id: String,
        payload: tentaflow_protocol::mesh::FrameProxyResponsePayload,
    },
    StorageProxyRequestReceived {
        from_node_id: String,
        payload: tentaflow_protocol::mesh::StorageProxyRequestPayload,
    },
    StorageProxyResponseReceived {
        from_node_id: String,
        payload: tentaflow_protocol::mesh::StorageProxyResponsePayload,
    },
    NodeLeavingReceived {
        node_id: String,
    },
    ModelListUpdate {
        node_id: String,
        data: Vec<u8>,
    },
    MeshCommandReceived {
        from_node_id: String,
        command: Vec<u8>,
    },
    MeshCommandResponseReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    MeshDeployProgressReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    MeshLogChunkReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    ForwardRequestReceived {
        from_node_id: String,
        request_id: String,
        payload: Vec<u8>,
    },
    /// Alias dla compat z legacy QuicMeshEvent::ForwardRequest.
    ForwardRequest {
        node_id: String,
        request_id: String,
        payload: Vec<u8>,
    },
    /// Odkryty nowy peer przez mDNS/DHT - wypala zanim zaczniemy dial.
    /// Pipeline pisze do peer_store z source=discovered zeby UI widzial peera
    /// nawet gdy dial nie zdazyl wypalic.
    PeerDiscovered {
        node_id: String,
        addresses: Vec<std::net::SocketAddr>,
        /// Nazwa rozgłaszana przez peera w mDNS `user_data` (hostname). Pusta,
        /// gdy peer nie podał - UI spada wtedy na skrócony node_id.
        hostname: String,
    },
    /// Pull request: peer prosi nas o pelny snapshot lokalnych serwisow
    /// (`MESH_MSG_SERVICES_GET`).
    ServicesGetReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Odpowiedz peera na nasz pull (`MESH_MSG_SERVICES_GET_RESPONSE`).
    ServicesGetResponseReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Periodyczny anti-drift broadcast peera (`MESH_MSG_SERVICES_ANNOUNCE`).
    ServicesAnnounceReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Push delta peera (`MESH_MSG_SERVICES_UPDATE`).
    ServicesUpdateReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Periodyczny anti-drift broadcast robotow peera (`MESH_MSG_ROBOTS_ANNOUNCE`).
    RobotsAnnounceReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Pull request: peer prosi nas o pelny snapshot lokalnych robotow
    /// (`MESH_MSG_ROBOTS_GET`).
    RobotsGetReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Odpowiedz peera na nasz pull robotow (`MESH_MSG_ROBOTS_GET_RESPONSE`).
    RobotsGetResponseReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    /// Push delta robotow peera (`MESH_MSG_ROBOTS_UPDATE`).
    RobotsUpdateReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    SyncPushReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    SyncAckReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    SyncPullReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    SyncPullResponseReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    SyncSnapshotPullReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
    SyncSnapshotResponseReceived {
        from_node_id: String,
        data: Vec<u8>,
    },
}

/// Kierunek polaczenia QUIC z perspektywy lokalnego noda. Uzywany przez
/// deterministyczny tie-break, gdy A i B dialuja sie jednoczesnie i iroh
/// tworzy dwa oddzielne fizyczne connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionDirection {
    /// My wywolalismy `endpoint.connect()` do peera.
    Outgoing,
    /// Peer zrobil `accept` na naszym endpoincie.
    Incoming,
}

/// Aktywne polaczenie zalogowane przez manager.
struct ActiveConnection {
    id: u64,
    connection: Connection,
    direction: ConnectionDirection,
    established: Instant,
    /// When the peer last opened a stream on this connection. A live peer
    /// does so at least every heartbeat.
    last_rx: Arc<parking_lot::Mutex<Instant>>,
    /// A check of whether the peer still answers on this session is under way
    /// (`probe_silent_session`): one at a time, however many connections the
    /// peer opens meanwhile.
    probing: Arc<AtomicBool>,
    /// The incarnation the peer's `Hello` announced on this session (0 until
    /// it arrives, or for a peer that sends none).
    peer_incarnation: Arc<AtomicU64>,
    /// A re-check of this session against an incarnation announced while it
    /// was still too young to be silent is scheduled
    /// (`note_bus_incarnation`): one at a time.
    recheck_pending: Arc<AtomicBool>,
    /// A `Hello` or heartbeat of this session decoded and carried no
    /// incarnation: the peer is built before the field, and no later body
    /// is worth decoding for it.
    incarnation_absent: Arc<AtomicBool>,
}

impl ActiveConnection {
    fn new(id: u64, connection: Connection, direction: ConnectionDirection) -> Self {
        let now = Instant::now();
        Self {
            id,
            connection,
            direction,
            established: now,
            last_rx: Arc::new(parking_lot::Mutex::new(now)),
            probing: Arc::new(AtomicBool::new(false)),
            peer_incarnation: Arc::new(AtomicU64::new(0)),
            recheck_pending: Arc::new(AtomicBool::new(false)),
            incarnation_absent: Arc::new(AtomicBool::new(false)),
        }
    }

    /// How long until the session counts as silent if the peer opens nothing
    /// more on it; zero when it already does.
    fn until_silent(&self) -> Duration {
        let quiet = self
            .established
            .elapsed()
            .min(self.last_rx.lock().elapsed());
        ZOMBIE_SILENCE.saturating_sub(quiet)
    }

    /// The session is dead as far as the peer is concerned: it has opened
    /// nothing for `ZOMBIE_SILENCE` although it has had that long to (a peer
    /// that restarted holds no session, and QUIC notices only after
    /// `max_idle_timeout`).
    fn silent(&self) -> bool {
        self.established.elapsed() >= ZOMBIE_SILENCE
            && self.last_rx.lock().elapsed() >= ZOMBIE_SILENCE
    }
}

/// A peer that dials us while the connection we hold to it has been silent
/// this long, which is several heartbeats, no longer holds it. Tie-breaking
/// such a dial keeps the dead session and closes the live one, every time the
/// peer redials. A connection that still carries traffic is never replaced
/// this way, however old it is, so a slow dial over a healthy entry loses.
const ZOMBIE_SILENCE: Duration = Duration::from_secs(3);

/// How long a session that went silent is given to answer the first probe.
const SESSION_PROBE_WAIT: Duration = Duration::from_secs(1);

/// The second probe's window: past the longest retransmission timeout a
/// session that just lived through a link blip can have backed off to (about
/// 3.2 s), so a peer that is only slow to acknowledge answers it.
const SESSION_PROBE_RETRY_WAIT: Duration = Duration::from_secs(4);

/// What one probe of a session found out.
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    /// A datagram arrived on the connection while the probe waited.
    Answered,
    /// Nothing arrived, or the connection is closed.
    Silent,
    /// The probe could not be sent (no stream credit): it says nothing.
    Unknown,
}

/// Sends an ack-eliciting probe on `connection` and waits `wait` for any
/// datagram on it. An empty uni stream, finished, carries nothing the peer's
/// handler would act on; the acknowledgement (or the peer's own traffic) shows
/// the process is there. A restarted peer holds no such connection and answers
/// nothing.
async fn probe_once(connection: &Connection, wait: Duration) -> Probe {
    let before = connection.stats().udp_rx.datagrams;
    match tokio::time::timeout(wait, connection.open_uni()).await {
        Err(_) => return Probe::Unknown,
        Ok(Err(_)) => return Probe::Silent,
        Ok(Ok(mut stream)) => {
            let _ = stream.finish();
        }
    }
    tokio::time::sleep(wait).await;
    if connection.close_reason().is_none() && connection.stats().udp_rx.datagrams > before {
        Probe::Answered
    } else {
        Probe::Silent
    }
}

/// Whether the peer still answers on `connection`. Silence of one short window
/// is not death (a retransmission timeout backed off by a blip, a congested
/// path), so a peer is taken for gone only when two probes in a row found
/// nothing, the second with a window past the longest timeout; a probe that
/// could not be sent proves nothing and counts as an answer.
async fn probe_silent_session(connection: &Connection) -> bool {
    match probe_once(connection, SESSION_PROBE_WAIT).await {
        Probe::Silent => {}
        Probe::Answered | Probe::Unknown => return true,
    }
    probe_once(connection, SESSION_PROBE_RETRY_WAIT).await != Probe::Silent
}

/// Opens every bus connection this node dials: a uni stream carrying this
/// tag, then the dialer's incarnation. The replication protocol on top does
/// not know about it (a peer built before it never accepts a uni stream and
/// ignores this one), and it arrives whatever the first frame of the bi
/// streams turns out to be.
const BUS_INCARNATION_TAG: [u8; 4] = *b"TBI1";

/// How long an accepted bus connection is given to present its tag.
const BUS_INCARNATION_WAIT: Duration = Duration::from_secs(10);

/// How long a dialer waits for the peer to grant a uni stream for its tag: a
/// peer that grants none (it was built to ignore them) must not park the task.
const BUS_INCARNATION_SEND_WAIT: Duration = Duration::from_secs(5);

/// What `Hello` and heartbeat bodies have in common for the purpose of
/// learning a session's incarnation; the rest of either is not read.
#[derive(serde::Deserialize)]
struct AnnouncedIncarnation {
    #[serde(default)]
    incarnation: u64,
}

/// Sends the dialer's tag on `connection`. Best effort: a connection that
/// closes first, or a peer that grants no stream within `wait`, has nobody to
/// tell.
async fn send_bus_incarnation(connection: &Connection, incarnation: u64, wait: Duration) {
    let Ok(Ok(mut stream)) = tokio::time::timeout(wait, connection.open_uni()).await else {
        return;
    };
    let mut tag = [0u8; 12];
    tag[..4].copy_from_slice(&BUS_INCARNATION_TAG);
    tag[4..].copy_from_slice(&incarnation.to_be_bytes());
    if stream.write_all(&tag).await.is_ok() {
        let _ = stream.finish();
    }
}

/// The incarnation the dialer of `connection` announced, or `None` when it
/// sent no tag (a peer built before it), a malformed one, or none in time.
async fn read_bus_incarnation(connection: &Connection, wait: Duration) -> Option<u64> {
    let read = async {
        let mut recv = connection.accept_uni().await.ok()?;
        let mut tag = [0u8; 12];
        recv.read_exact(&mut tag).await.ok()?;
        (tag[..4] == BUS_INCARNATION_TAG)
            .then(|| u64::from_be_bytes(tag[4..].try_into().expect("8 bytes")))
    };
    tokio::time::timeout(wait, read).await.ok()?
}

#[derive(Debug, Clone)]
pub struct ConnectionPathSnapshot {
    pub transport: String,
    pub address: String,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct ConnectionSnapshot {
    pub transport: String,
    pub scope: Option<String>,
    pub address: Option<String>,
    pub relay_url: Option<String>,
    pub paths: Vec<ConnectionPathSnapshot>,
}

/// Glowny menedzer mesh uzywajacy iroh.
///
/// SCALABILITY: glowne mapy (connections, dial_locks, peer_log_state) uzywaja
/// `DashMap` zamiast `RwLock<HashMap>` zeby read/write byl lock-free per-shard.
/// Przy 1000+ peerach rozne operacje (dial, heartbeat broadcast, is_connected)
/// nie konkuruja o ten sam lock. Event bus ma rozszerzony buffer (16K)
/// - inaczej przy burst discovery subskrybenci dostaja Lagged i gubia eventy.
pub struct IrohMeshManager {
    endpoint: Arc<IrohEndpoint>,
    security: Arc<MeshSecurity>,
    replay_guard: Arc<crate::mesh::replay::MeshReplayGuard>,
    /// Chosen once per process start; sent to every peer (mesh `Hello`, bus
    /// connection tag) so it can tell this process from an earlier one.
    incarnation: u64,
    config: IrohMeshConfig,
    connections: Arc<DashMap<String, ActiveConnection>>,
    event_tx: broadcast::Sender<IrohMeshEvent>,
    shutdown: CancellationToken,
    local_node_id: RwLock<String>,
    next_connection_id: AtomicU64,
    forward_handler: Arc<AsyncRwLock<Option<ForwardHandler>>>,
    forward_stream_handler: Arc<AsyncRwLock<Option<ForwardStreamHandler>>>,
    /// Owner-side handler for live camera relay bi-streams. Same shape as
    /// `forward_stream_handler` (payload → frames via `tx`) but a different
    /// payload (camera subscribe) - kept separate so the two never alias.
    camera_stream_handler: Arc<AsyncRwLock<Option<CameraStreamHandler>>>,
    /// Owner-side handler for live LiDAR relay bi-streams. Same shape as
    /// `camera_stream_handler` (payload → frames via `tx`) but a different
    /// payload (LiDAR subscribe) - kept separate so the two never alias.
    lidar_stream_handler: Arc<AsyncRwLock<Option<LidarStreamHandler>>>,
    /// M2 (PLAN-M2 §1d): owner-side handler for accepted `ALPN_BUS`
    /// connections. `None` (the default, until `bus::replication::init`
    /// calls `set_bus_accept_handler` after mesh startup - PLAN-M2 §2)
    /// means every `ALPN_BUS` accept is closed with `b"bus-disabled"`
    /// rather than silently accepted with nothing to drive it.
    bus_accept_handler: Arc<AsyncRwLock<Option<BusAcceptHandler>>>,
    /// Weak handles to the `ALPN_BUS` connections this node dialed or accepted,
    /// per peer. `bus::replication` owns those connections, not this manager,
    /// but a peer that restarts leaves them pointing at an address nobody owns
    /// any more - and iroh keeps such a path active for as long as SOMETHING
    /// holds the connection, which makes every later dial to that peer hang.
    /// Weak so this map never keeps a connection alive on its own.
    bus_connections: Arc<DashMap<String, Vec<(Instant, WeakConnectionHandle)>>>,
    command_waiters: DashMap<String, tokio::sync::oneshot::Sender<CommandWaitResponse>>,
    /// Per-peer mutex zabezpieczajacy przed rownoleglymi `endpoint.connect` do
    /// tego samego peera z roznych tasków (discovery, pairing, manual dial).
    /// DashMap - upsert/read lock-free per-shard.
    dial_locks: DashMap<String, Arc<tokio::sync::Mutex<()>>>,
    /// Stan logowania per-peer: kiedy ostatnio zalogowalismy discovery oraz
    /// ile bylo kolejnych nieudanych dialow. Sluzy do tlumienia spamu.
    peer_log_state: DashMap<String, PeerLogState>,
    /// Executor komend mesh - wstrzykiwany przez pipeline po stworzeniu managera.
    /// `None` w testach ktore nie potrzebuja egzekucji komend; produkcyjnie
    /// pipeline ZAWSZE wpina realny executor zanim zacznie nasluchiwac eventow.
    command_executor: AsyncRwLock<Option<Arc<crate::mesh::command_executor::MeshCommandExecutor>>>,
}

#[derive(Default)]
struct PeerLogState {
    last_discovery_log: Option<Instant>,
    consecutive_dial_failures: u32,
    last_dial_attempt: Option<Instant>,
    /// Od kiedy ten (nie-preferowany, wyzszy node_id) wezel widzi peera bez
    /// polaczenia. Po `NONPREFERRED_DIAL_GRACE` wolno mu dialowac jako fallback,
    /// gdy preferowany (nizszy) nie zdolal nas dosiegnac. Resetowane gdy
    /// polaczenie istnieje.
    nonpreferred_defer_since: Option<Instant>,
}

/// M2 (PLAN-M2 §1d): the accept-side half of the two independent
/// environment gates PLAN-M2 §1b requires for a replication stream. Fails
/// closed on an unknown remote environment (never defaults to "same as
/// local"), the same discipline `IrohMeshManager::pull_baseline_from_donor`
/// already uses for baseline-adopt's donor check.
fn bus_accept_env_check(db: &crate::db::DbPool, remote_hex: &str) -> Result<(), String> {
    let local_environment = crate::services::environment::get_node_environment(db);
    let remote_environment = crate::db::repository::get_trusted_node_environment(db, remote_hex)
        .map_err(|e| format!("environment lookup failed: {e}"))?;
    if remote_environment != Some(local_environment) {
        return Err(format!(
            "local={local_environment} remote={}",
            remote_environment
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        ));
    }
    Ok(())
}

/// Ile czeka nie-preferowany (wyzszy node_id) wezel zanim zacznie dialowac
/// jako fallback. Normalnie proaktywnie dialuje tylko nizszy node_id; wyzszy
/// czeka na incoming. Grace pokrywa przypadek, gdy nizszy nie moze nas dosiegnac
/// (NAT/asymetryczna lacznosc) - wtedy wyzszy przejmuje inicjatywe.
const NONPREFERRED_DIAL_GRACE: Duration = Duration::from_secs(12);

impl IrohMeshManager {
    /// Tworzy manager bind'ujac iroh Endpoint z discovery (LAN + DHT + relay).
    pub async fn new(config: IrohMeshConfig, security: Arc<MeshSecurity>) -> Result<Arc<Self>> {
        let secret_key = build_secret_key_from_security(&security)?;
        let iroh_config = IrohConfig {
            secret_key,
            bind_addr: config.bind_addr,
            relay_url: config.relay_url.clone(),
            enable_lan_discovery: config.enable_lan_discovery,
            enable_dht_discovery: config.enable_dht_discovery,
            addr_filter: config.addr_filter.clone(),
            disable_portmapper: config.disable_portmapper,
        };

        let endpoint = IrohEndpoint::bind(iroh_config)
            .await
            .map_err(|e: IrohEndpointError| anyhow::anyhow!("iroh endpoint bind: {e:?}"))?;

        // Rozglaszamy nazwe urzadzenia w mDNS user_data (TXT), zeby inne nody
        // widzialy czytelna nazwe peera JESZCZE przed parowaniem zamiast hex
        // node_id. To samo zrodlo co `NodeInfo.hostname`, wiec nazwa w sekcji
        // "Wykryte" zgadza sie z ta po sparowaniu.
        let device_name = crate::mesh::node_info_collector::local_hostname();
        if !device_name.is_empty() {
            if let Ok(user_data) = device_name.parse::<iroh::address_lookup::UserData>() {
                endpoint
                    .inner()
                    .set_user_data_for_address_lookup(Some(user_data));
            }
        }

        let local_id_hex = hex::encode(endpoint.id().as_bytes());
        info!(
            target: "mesh::identity",
            iroh_node_id = %endpoint.id().to_string(),
            iroh_node_id_bytes_hex = %local_id_hex,
            ed25519_hex = %security.ed25519_public_key_hex(),
            "local iroh identity"
        );
        // Duzy buffer - przy discovery burst (nowa siec, wiele peerow na raz)
        // subscriber pipeline moze chwilowo byc wolniejszy niz producent
        // eventow. 1024 bylo za malo, przy 100+ peerach Lagged sie zdarzal.
        let (event_tx, _rx) = broadcast::channel(16_384);

        Ok(Arc::new(Self {
            endpoint: Arc::new(endpoint),
            security,
            replay_guard: Arc::new(crate::mesh::replay::MeshReplayGuard::new(
                crate::mesh::proto_conv::now_unix_ms(),
            )),
            incarnation: rand::random::<u64>().max(1),
            config,
            connections: Arc::new(DashMap::with_capacity(256)),
            event_tx,
            shutdown: CancellationToken::new(),
            local_node_id: RwLock::new(local_id_hex),
            next_connection_id: AtomicU64::new(1),
            forward_handler: Arc::new(AsyncRwLock::new(None)),
            forward_stream_handler: Arc::new(AsyncRwLock::new(None)),
            camera_stream_handler: Arc::new(AsyncRwLock::new(None)),
            lidar_stream_handler: Arc::new(AsyncRwLock::new(None)),
            bus_accept_handler: Arc::new(AsyncRwLock::new(None)),
            bus_connections: Arc::new(DashMap::with_capacity(256)),
            command_waiters: DashMap::new(),
            dial_locks: DashMap::with_capacity(256),
            peer_log_state: DashMap::with_capacity(256),
            command_executor: AsyncRwLock::new(None),
        }))
    }

    /// Wstrzykuje executor komend mesh. Pipeline wola to raz, zaraz po stworzeniu
    /// managera. Bez tego `handle_command_received` odpowie peerowi bledem
    /// "no command executor", co od razu unaocznia brakujace okablowanie zamiast
    /// po cichu ignorowac komendy.
    pub async fn set_command_executor(
        &self,
        executor: Arc<crate::mesh::command_executor::MeshCommandExecutor>,
    ) {
        *self.command_executor.write().await = Some(executor);
    }

    /// Aktualnie wpiety executor - uzywany przez wyzsze warstwy do wstrzykiwania
    /// `ServiceActionContext` (krok N3b) po pelnej inicjalizacji AppState.
    pub async fn command_executor(
        &self,
    ) -> Option<Arc<crate::mesh::command_executor::MeshCommandExecutor>> {
        self.command_executor.read().await.clone()
    }

    /// Discovery spamuje na kazdy mDNS tick - logujemy pierwsze odkrycie peera
    /// i potem co najmniej co `DISCOVERY_LOG_COOLDOWN`. Zwraca true gdy log
    /// ma sie wyemitowac, false - stlumic.
    fn should_log_discovery(&self, peer_hex: &str) -> bool {
        const COOLDOWN: Duration = Duration::from_secs(60);
        let mut entry = self.peer_log_state.entry(peer_hex.to_string()).or_default();
        let now = Instant::now();
        let emit = match entry.last_discovery_log {
            Some(prev) => now.duration_since(prev) >= COOLDOWN,
            None => true,
        };
        if emit {
            entry.last_discovery_log = Some(now);
        }
        emit
    }

    /// Liczy kolejne nieudane dial-y. Zwraca nowa wartosc licznika; 1 = pierwszy
    /// fail w serii, >1 = kolejny z rzedu bez sukcesu.
    fn note_dial_failure(&self, peer_hex: &str) -> u32 {
        let mut entry = self.peer_log_state.entry(peer_hex.to_string()).or_default();
        entry.consecutive_dial_failures = entry.consecutive_dial_failures.saturating_add(1);
        entry.consecutive_dial_failures
    }

    /// Reset licznika po udanym polaczeniu.
    fn note_dial_success(&self, peer_hex: &str) {
        if let Some(mut entry) = self.peer_log_state.get_mut(peer_hex) {
            entry.consecutive_dial_failures = 0;
            entry.nonpreferred_defer_since = None;
        }
    }

    /// Czy powinniśmy PROAKTYWNIE (z discovery/reconnect) dialować tego peera.
    ///
    /// Asymetria zapobiega kolizjom: stale dialuje tylko węzeł z niższym
    /// `node_id`; wyższy czeka na incoming i dialuje dopiero jako fallback po
    /// `NONPREFERRED_DIAL_GRACE` bez połączenia (gdy niższy nie może nas
    /// dosięgnąć). Jeśli połączenie już istnieje - nikt nie dialuje. Jawne diale
    /// (pairing, baseline, sync) NIE używają tej bramki - wołają `connect_*`
    /// bezpośrednio.
    pub fn should_proactively_dial(&self, peer_hex: &str) -> bool {
        if self.connections.contains_key(peer_hex) {
            if let Some(mut entry) = self.peer_log_state.get_mut(peer_hex) {
                entry.nonpreferred_defer_since = None;
            }
            return false;
        }
        let we_are_preferred = self.local_node_id.read().as_str() < peer_hex;
        if we_are_preferred {
            return true;
        }
        let mut entry = self.peer_log_state.entry(peer_hex.to_string()).or_default();
        let now = Instant::now();
        match entry.nonpreferred_defer_since {
            None => {
                entry.nonpreferred_defer_since = Some(now);
                false
            }
            Some(since) => now.duration_since(since) >= NONPREFERRED_DIAL_GRACE,
        }
    }

    /// Cooldown miedzy sekwencyjnymi probami dialu tego samego peera. Bez
    /// tego mDNS wyzwala dial co sekunde - obaj peerowie probuja jednoczesnie,
    /// tie-break pierwsza zamyka, zostaje druga, mDNS znowu wyzwala, loop.
    /// Trusted peery (sparowane) uzywaja krotszego cooldownu zeby szybko
    /// wrocic po realnym padzie, niesparowane dluzszego zeby nie spamowac
    /// dopoki user nie kliknie pairing.
    fn try_consume_dial_attempt(&self, peer_hex: &str, is_trusted: bool) -> bool {
        let cooldown = if is_trusted {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(30)
        };
        let mut entry = self.peer_log_state.entry(peer_hex.to_string()).or_default();
        let now = Instant::now();
        if let Some(prev) = entry.last_dial_attempt {
            if now.duration_since(prev) < cooldown {
                return false;
            }
        }
        entry.last_dial_attempt = Some(now);
        true
    }

    /// Startuje accept loop + heartbeat loop + discovery loop (LAN mDNS).
    /// Zwraca JoinHandles do monitorowania.
    pub fn start(self: &Arc<Self>) -> Vec<JoinHandle<()>> {
        let mut handles = Vec::new();

        let me = Arc::clone(self);
        handles.push(tokio::spawn(async move {
            Self::run_accept_loop(me).await;
        }));

        let me = Arc::clone(self);
        handles.push(tokio::spawn(async move {
            Self::run_discovery_loop(me).await;
        }));

        handles
    }

    /// Konsumuje strumien `DiscoveryEvent` z iroh mDNS. Dla kazdego swiezo
    /// odkrytego peera (nie-self, nie-juz-polaczonego) wola `connect_to_peer`
    /// po EndpointId - iroh sam rozwiazuje adres. To jest brakujacy most
    /// pomiedzy warstwa odkrywania a warstwa mesh: bez niego SWIM gossip ma
    /// puste seed peers.
    async fn run_discovery_loop(self_arc: Arc<Self>) {
        use futures::StreamExt;

        let mut events = match self_arc.endpoint.mdns_discovery_events().await {
            Some(s) => s,
            None => {
                info!("iroh_mesh: LAN discovery wylaczone - discovery loop pominietа");
                return;
            }
        };

        let self_hex = self_arc.local_node_id.read().clone();
        info!(self_id = %self_hex, "iroh_mesh: discovery loop wystartowal");

        loop {
            tokio::select! {
                _ = self_arc.shutdown.cancelled() => {
                    info!("iroh_mesh: discovery loop shutdown");
                    return;
                }
                ev = events.next() => {
                    let Some(ev) = ev else {
                        info!("iroh_mesh: discovery stream zamkniety");
                        return;
                    };
                    use iroh_mdns_address_lookup::DiscoveryEvent;
                    if let DiscoveryEvent::Discovered { endpoint_info, .. } = ev {
                        let peer_id = endpoint_info.endpoint_id;
                        let peer_hex = hex::encode(peer_id.as_bytes());
                        if peer_hex == self_hex {
                            continue;
                        }
                        let addresses: Vec<std::net::SocketAddr> =
                            endpoint_info.data.ip_addrs().copied().collect();
                        // Nazwa urzadzenia rozglaszana w mDNS user_data (TXT) -
                        // pozwala pokazac czytelna nazwe peera JESZCZE przed
                        // parowaniem (bez tego UI ma tylko hex node_id).
                        let advertised_name = endpoint_info
                            .data
                            .user_data()
                            .map(|u| u.to_string())
                            .unwrap_or_default();
                        let _ = self_arc.event_tx.send(IrohMeshEvent::PeerDiscovered {
                            node_id: peer_hex.clone(),
                            addresses: addresses.clone(),
                            hostname: advertised_name,
                        });
                        let is_trusted = self_arc.security.is_trusted(&peer_hex);
                        if !is_trusted {
                            continue;
                        }
                        if self_arc.is_connected(&peer_hex).await {
                            continue;
                        }
                        // Asymetria: tylko nizszy node_id dialuje proaktywnie;
                        // wyzszy czeka na incoming (fallback po grace). Bez tego
                        // oba dialuja naraz → kolizje i spam tie-break.
                        if !self_arc.should_proactively_dial(&peer_hex) {
                            continue;
                        }
                        // Tlumimy rapid re-dial tego samego trusted peera.
                        if !self_arc.try_consume_dial_attempt(&peer_hex, is_trusted) {
                            debug!(peer = %peer_hex, trusted = is_trusted, "iroh_mesh: dial pominiety (cooldown)");
                            continue;
                        }
                        let log_it = self_arc.should_log_discovery(&peer_hex);
                        if log_it {
                            info!(peer = %peer_hex, addrs = ?addresses, trusted = is_trusted, "iroh_mesh: peer odkryty - dial");
                        } else {
                            debug!(peer = %peer_hex, "iroh_mesh: peer re-odkryty (log stlumiony)");
                        }
                        let merged_hints = merge_contact_hints(
                            load_trusted_contact_hints(&self_arc.security.db, &peer_hex)
                                .ok()
                                .flatten(),
                            PairingContactHints {
                                node_id: peer_hex.clone(),
                                public_key_hex: String::new(),
                                hostname: String::new(),
                                addresses: addresses.iter().map(|addr| addr.to_string()).collect(),
                                relay_url: String::new(),
                            },
                        );
                        let me = Arc::clone(&self_arc);
                        tokio::spawn(async move {
                            match me.connect_to_peer_with_hints(&merged_hints).await {
                                Ok(_) => {
                                    me.note_dial_success(&peer_hex);
                                }
                                Err(e) => {
                                    let fails = me.note_dial_failure(&peer_hex);
                                    if fails == 1 {
                                        warn!(peer = %peer_hex, "iroh_mesh: dial nieudany: {}", e);
                                    } else {
                                        debug!(peer = %peer_hex, fails, "iroh_mesh: dial nieudany (powtorka): {}", e);
                                    }
                                }
                            }
                        });
                    }
                }
            }
        }
    }

    async fn run_accept_loop(self_arc: Arc<Self>) {
        let ep = self_arc.endpoint.inner().clone();
        loop {
            tokio::select! {
                _ = self_arc.shutdown.cancelled() => {
                    info!("iroh_mesh: accept loop shutdown");
                    return;
                }
                incoming = ep.accept() => {
                    let Some(incoming) = incoming else {
                        info!("iroh_mesh: endpoint closed - accept loop exiting");
                        return;
                    };
                    // Arrival is logged before the handshake so a dial that
                    // never completes can be told apart from one whose packets
                    // never reached this endpoint at all.
                    debug!(from = ?incoming.remote_addr(), "iroh_mesh: incoming connection");
                    let me = Arc::clone(&self_arc);
                    tokio::spawn(async move {
                        if let Err(e) = me.handle_incoming(incoming).await {
                            if is_transient_incoming_finalize_error(&e) {
                                debug!("iroh_mesh: incoming handshake zakonczony przed finalizacja: {}", e);
                            } else {
                                warn!("iroh_mesh: obsluga incoming nieudana: {}", e);
                            }
                        }
                    });
                }
            }
        }
    }

    fn clone_for_spawn(&self) -> IrohMeshManagerRef {
        IrohMeshManagerRef {
            connections: Arc::clone(&self.connections),
            event_tx: self.event_tx.clone(),
            security: Arc::clone(&self.security),
            replay_guard: Arc::clone(&self.replay_guard),
            forward_handler: Arc::clone(&self.forward_handler),
            forward_stream_handler: Arc::clone(&self.forward_stream_handler),
            camera_stream_handler: Arc::clone(&self.camera_stream_handler),
            lidar_stream_handler: Arc::clone(&self.lidar_stream_handler),
        }
    }

    async fn handle_incoming(self: &Arc<Self>, incoming: iroh::endpoint::Incoming) -> Result<()> {
        let connecting = incoming.accept().context("accept incoming")?;
        let connection = connecting.await.context("finalize connection")?;
        let alpn = connection.alpn();

        let remote_id = connection.remote_id();
        let remote_hex = hex::encode(remote_id.as_bytes());
        debug!(
            peer = %remote_hex,
            alpn = %String::from_utf8_lossy(alpn),
            "iroh_mesh: incoming handshake finished"
        );
        // Before the ALPN split, because the move must be caught on WHICHEVER
        // connection arrives first. A restarted peer dials the bus on its own
        // reconnect loop, so an ALPN_BUS connection from its new port routinely
        // lands before any mesh connection - and on its own it is enough to keep
        // iroh's connection set for this remote non-empty, which is exactly what
        // pins the dead address (see `register_connection`'s move branch). If we
        // only checked in the ALPN_MESH arm, that bus connection would re-arm the
        // block we are trying to clear.
        if self.drop_peer_if_moved(&remote_hex, &connection) {
            connection.close(0u32.into(), b"peer-moved");
            return Ok(());
        }
        match alpn {
            a if a == ALPN_MESH => {
                match self
                    .register_connection(
                        remote_hex.clone(),
                        connection.clone(),
                        ConnectionDirection::Incoming,
                    )
                    .await
                {
                    Some(connection_id) => {
                        let _ = self.event_tx.send(IrohMeshEvent::PeerConnected {
                            node_id: remote_hex.clone(),
                        });
                        info!(peer = %remote_hex, "iroh_mesh: polaczenie nawiazane (incoming)");
                        self.note_dial_success(&remote_hex);
                        let me = self.clone_for_spawn();
                        tokio::spawn(async move {
                            me.handle_mesh_connection(remote_hex, connection, connection_id)
                                .await;
                        });
                    }
                    None => {
                        debug!(
                            peer = %remote_hex,
                            "iroh_mesh: incoming connection odrzucone przez tie-break"
                        );
                    }
                }
            }
            a if a == ALPN_PAIRING => {
                // PairingHandler::accept uzywany przez iroh Router jest tutaj
                // zastepowany manualnym obslugiwaniem - w pelnej integracji
                // ProtocolHandler jest rejestrowany przy bind przez Router.
                let handler = PairingHandler::new(
                    Arc::clone(&self.security),
                    crate::mesh::node_info_collector::local_hostname(),
                );
                match handler_accept_connection(&handler, connection).await {
                    Ok(Some(hints)) => {
                        let _ = self.event_tx.send(IrohMeshEvent::PairingTrusted { hints });
                    }
                    Ok(None) => {}
                    Err(e) => warn!("iroh_mesh: pairing accept blad: {}", e),
                }
            }
            a if a == ALPN_BASELINE => {
                // Strona dawcy baseline-adopt: joiner dialuje, my akceptujemy
                // bidirectional stream i wykonujemy sekwencje dawcy. remote_id z
                // polaczenia jest autorytatywnym node_id peera (anti-spoof).
                let security = Arc::clone(&self.security);
                let local_node_id = self.node_id();
                let me = Arc::clone(self);
                tokio::spawn(async move {
                    let (send, recv) = match connection.accept_bi().await {
                        Ok(v) => v,
                        Err(e) => {
                            warn!(peer = %remote_hex, "baseline: accept_bi nieudane: {}", e);
                            return;
                        }
                    };
                    let mut stream =
                        crate::sync::baseline_transport::IrohFrameStream::new(send, recv);
                    let outcome = crate::sync::baseline_transport::run_donor_session(
                        &mut stream,
                        &security,
                        &local_node_id,
                        &remote_hex,
                    )
                    .await;
                    // A refusal writes its nack and returns at once; dropping the
                    // connection here would discard that frame, and the joiner would
                    // only ever see "connection lost" instead of why it was refused.
                    // A session that already finished its stream makes this a no-op.
                    let _ = crate::sync::baseline_transport::FrameStream::finish(&mut stream).await;
                    match outcome {
                        Ok(crate::sync::baseline_transport::DonorOutcome::Donated) => {
                            info!(peer = %remote_hex, "baseline: donor session OK")
                        }
                        Ok(crate::sync::baseline_transport::DonorOutcome::RequesterIsDonor) => {
                            let epoch_seen = crate::sync::runtime::core_epoch().counter;
                            match me.pull_baseline_from_donor(&remote_hex, epoch_seen).await {
                                Ok(()) => info!(
                                    donor = %remote_hex,
                                    "baseline: adopted the fuller requester's baseline"
                                ),
                                Err(e) => warn!(
                                    donor = %remote_hex,
                                    "baseline: adopt from the fuller requester failed: {}",
                                    e
                                ),
                            }
                        }
                        Err(e) => warn!(peer = %remote_hex, "baseline: donor session blad: {}", e),
                    }
                });
            }
            a if a == ALPN_ARTIFACT => {
                // Odbiorca bulk-transferu artefaktu modelu. Nadawca (zaufany peer)
                // otwiera bi-stream i pcha [name_len u32][name][zip_len u64][zip];
                // my składamy, rozpakowujemy do lokalnego katalogu i odsyłamy
                // [path_len u32][path]. remote_id z połączenia = autorytatywny peer.
                if !self.security.is_trusted(&remote_hex) {
                    warn!(peer = %remote_hex, "artifact: untrusted peer - rejecting");
                    connection.close(0u32.into(), b"untrusted");
                    return Ok(());
                }
                tokio::spawn(async move {
                    let (mut send, mut recv) = match connection.accept_bi().await {
                        Ok(v) => v,
                        Err(e) => {
                            warn!(peer = %remote_hex, "artifact: accept_bi nieudane: {}", e);
                            return;
                        }
                    };
                    match crate::ml_studio::mesh_artifact::recv_artifact_stream(&mut recv).await {
                        Ok((name, zip_path)) => {
                            // Unzip + walidacja to długie sync IO (snapshot HF =
                            // setki GB) - spawn_blocking, żeby nie dławić runtime.
                            let zip_for_store = zip_path.clone();
                            let stored = tokio::task::spawn_blocking(move || {
                                crate::ml_studio::mesh_artifact::store_artifact_zip(
                                    &name,
                                    &zip_for_store,
                                )
                            })
                            .await
                            .unwrap_or_else(|e| Err(anyhow::anyhow!("store join: {e}")));
                            crate::ml_studio::mesh_artifact::remove_transfer_tmp(&zip_path);
                            match stored {
                                Ok(path) => {
                                    let pb = path.as_bytes();
                                    let _ = send.write_all(&(pb.len() as u32).to_be_bytes()).await;
                                    let _ = send.write_all(pb).await;
                                    let _ = send.finish();
                                    info!(peer = %remote_hex, "artifact: odebrano i rozpakowano do {}", path);
                                }
                                Err(e) => {
                                    warn!(peer = %remote_hex, "artifact: rozpakowanie nieudane: {}", e);
                                    let _ = send.write_all(&0u32.to_be_bytes()).await;
                                    let _ = send.finish();
                                }
                            }
                        }
                        Err(e) => {
                            warn!(peer = %remote_hex, "artifact: odbiór streamu nieudany: {}", e)
                        }
                    }
                    // Daj czas na flush odpowiedzi zanim połączenie zniknie.
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                });
            }
            a if a == ALPN_BUS => {
                // M2 (PLAN-M2 §1d): trust check identical to ALPN_ARTIFACT
                // above, plus environment fencing (one of the two
                // independent gates PLAN-M2 §1b calls for - the other is
                // the `environment` field in Hello/HelloAck itself, which
                // `bus::replication` checks once the stream is handed
                // over). All further protocol logic (accepting bi-streams,
                // Hello/HelloAck, per-batch framing) lives in
                // `bus::replication` (wave 1), reached only through the
                // registered handler - this arm stays a thin gate.
                if !self.security.is_trusted(&remote_hex) {
                    warn!(peer = %remote_hex, "bus: untrusted peer - rejecting");
                    connection.close(0u32.into(), b"untrusted");
                    return Ok(());
                }
                if let Err(reason) = bus_accept_env_check(&self.security.db, &remote_hex) {
                    warn!(peer = %remote_hex, reason = %reason, "bus: env mismatch - rejecting");
                    connection.close(0u32.into(), b"env-mismatch");
                    return Ok(());
                }
                let handler = self.bus_accept_handler.read().await.clone();
                match handler {
                    Some(handler) => {
                        let _ = self.event_tx.send(IrohMeshEvent::BusConnectionAccepted {
                            node_id: remote_hex.clone(),
                        });
                        self.check_silent_session(&remote_hex);
                        self.track_bus_connection(&remote_hex, &connection);
                        let me = Arc::clone(self);
                        let (peer, tagged) = (remote_hex.clone(), connection.clone());
                        tokio::spawn(async move {
                            if let Some(incarnation) =
                                read_bus_incarnation(&tagged, BUS_INCARNATION_WAIT).await
                            {
                                me.note_bus_incarnation(&peer, incarnation);
                            }
                        });
                        handler(remote_hex, connection)
                    }
                    None => {
                        debug!(
                            peer = %remote_hex,
                            "bus: no replication handler registered - rejecting"
                        );
                        connection.close(0u32.into(), b"bus-disabled");
                    }
                }
            }
            other => {
                warn!(
                    "iroh_mesh: nieznany ALPN: {:?}",
                    String::from_utf8_lossy(other)
                );
            }
        }
        Ok(())
    }

    /// Remembers a bus connection so it can be closed if the peer moves, and
    /// forgets the handles that have already died.
    fn track_bus_connection(&self, remote_hex: &str, connection: &Connection) {
        let mut entry = self
            .bus_connections
            .entry(remote_hex.to_string())
            .or_default();
        entry.retain(|(_, handle)| handle.upgrade().is_some());
        entry.push((Instant::now(), connection.weak_handle()));
    }

    /// Closes every bus connection still open to `remote_hex`.
    ///
    /// Called when the peer is known to have moved: those connections lead to
    /// the address it used to have, and leaving them open keeps that dead path
    /// active in iroh, which stalls every new dial to the peer until the
    /// connections finally time out.
    fn close_bus_connections(&self, remote_hex: &str) {
        self.close_bus_connections_tracked_by(remote_hex, None, b"peer-moved");
    }

    /// `close_bus_connections` for the connections tracked no later than
    /// `until` (all of them for `None`); the later ones stay tracked. A peer
    /// that came back is dialed by this node's own feeders at once: those
    /// connections lead to the new process and are not the ones to close.
    fn close_bus_connections_tracked_by(
        &self,
        remote_hex: &str,
        until: Option<Instant>,
        reason: &'static [u8],
    ) {
        let Some((_, handles)) = self.bus_connections.remove(remote_hex) else {
            return;
        };
        let mut closed = 0usize;
        let mut kept = Vec::new();
        for (tracked_at, handle) in handles {
            if until.is_some_and(|until| tracked_at > until) {
                kept.push((tracked_at, handle));
            } else if let Some(connection) = handle.upgrade() {
                connection.close(0u32.into(), reason);
                closed += 1;
            }
        }
        if !kept.is_empty() {
            self.bus_connections
                .entry(remote_hex.to_string())
                .or_default()
                .extend(kept);
        }
        if closed > 0 {
            debug!(peer = %remote_hex, closed, "bus: closed connections to the peer's old address");
        }
    }

    /// Detects a peer that came back on a new address and, when it did, drops
    /// the connections this node holds to it - the mesh one and every tracked
    /// bus one.
    ///
    /// Returns true when the caller's own `connection` must be closed too. It
    /// is the caller's, not this method's, because a `Connection` here is only
    /// borrowed; closing it is the one thing left to do.
    ///
    /// Why more than the one that noticed: iroh clears its per-remote path
    /// selection only once `connections.is_empty()`, and until it does, every
    /// dial to that peer - the correct new address included - is sent to the
    /// address it selected before the restart. One surviving connection of any
    /// ALPN is enough to keep the peer unreachable.
    ///
    /// KNOWN GAP - untracked ALPNs. `ALPN_ARTIFACT` and `ALPN_BASELINE` run on
    /// the same endpoint but are held by their transfer tasks and recorded in no
    /// map (`push_artifact_stream`, `pull_baseline_from_donor` and the two
    /// incoming arms), so a transfer in flight when the peer restarts keeps
    /// iroh's path selection pinned despite this cleanup. That window is bounded
    /// by `ARTIFACT_STALL_SECS` on the sending side and otherwise by the
    /// endpoint's `max_idle_timeout` - i.e. the peer stays unreachable for the
    /// same 30-40 s this method exists to cut short, then recovers on the next
    /// reconnect. Closing it properly needs a per-peer registry covering all
    /// four ALPNs, not a bus-only map; not built here because a transfer
    /// overlapping a restart is rare and the failure is self-healing.
    ///
    /// Detection compares the incoming connection's addresses against the mesh
    /// connection we already hold; with no stored connection there is nothing to
    /// have moved away from, and the answer is false.
    fn drop_peer_if_moved(&self, remote_hex: &str, connection: &Connection) -> bool {
        let moved = match self.connections.get(remote_hex) {
            Some(active) => peer_moved_addresses(&active.connection, connection),
            None => false,
        };
        if !moved {
            return false;
        }
        // The same event `disconnect_peer` emits, and for the same reason: the
        // pipeline's `quic_connected` flag is what gates the peer's
        // application-layer resync. Left set, the peer's own re-dial is deduped
        // away as "already connected" and it never gets its Hello, KnownPeers,
        // NodeInfo or trusted-key sync again - a peer that is back on the wire
        // but never rejoins the mesh at the layer above. Sent while the entry
        // is held, so that no session registered afterwards can announce
        // itself ahead of it.
        if let Some((_, stale)) = self.connections.remove_if(remote_hex, |_, _| {
            let _ = self.event_tx.send(IrohMeshEvent::PeerDisconnected {
                node_id: remote_hex.to_string(),
            });
            true
        }) {
            stale.connection.close(0u32.into(), b"peer-moved");
        }
        self.close_bus_connections(remote_hex);
        info!(
            peer = %remote_hex,
            "iroh_mesh: peer wrocil pod nowym adresem - zrywam wszystkie polaczenia"
        );
        true
    }

    /// A bus connection arrives from a peer whose mesh session has gone silent:
    /// when the session no longer answers, the peer's process restarted (on
    /// the same address; a moved one is `drop_peer_if_moved`'s), and the
    /// session and the bus connections opened toward the process that died are
    /// dropped now instead of when the mesh redial comes.
    ///
    /// Why now: the restarted peer dials the bus at once, and its mesh dial
    /// follows only after the larger id's grace. Until the old connections are
    /// closed, iroh keeps the direct path it selected toward the dead process
    /// (it clears a remote's path state only when this node holds no
    /// connection to it, and replaces the selection only when a closed
    /// connection's paths are reconsidered), and the connections that arrive
    /// meanwhile are relay-only backups under it: every dial from this node to
    /// the peer then goes to a path nothing answers on, until this node
    /// restarts. Closed together with the arrival of the new process's first
    /// connection, the selection follows the new connections (measured).
    ///
    /// Silence is not proof. A live peer opens bus connections all the time
    /// (a stream per replication feeder, forward-pool refills), and its mesh
    /// session can be quiet for three seconds with the link blipping or its
    /// heartbeats held up; tearing that session down would report a self-made
    /// outage. So the old session is asked first (`probe_silent_session`),
    /// off the accept path, and dropped only if it does not answer. One probe
    /// per session at a time: the 21 connections of a restart's burst start
    /// one.
    ///
    /// A restarted peer's connection also carries its incarnation, which
    /// settles the case without the probes when it differs from the one the
    /// session announced (`note_bus_incarnation`); the probes remain for a peer
    /// that announces none.
    fn check_silent_session(self: &Arc<Self>, remote_hex: &str) {
        let (connection, last_heard, probing) = match self.connections.get(remote_hex) {
            Some(active) if active.silent() => (
                active.connection.clone(),
                *active.last_rx.lock(),
                Arc::clone(&active.probing),
            ),
            _ => return,
        };
        if probing.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = Arc::clone(self);
        let remote_hex = remote_hex.to_string();
        tokio::spawn(async move {
            let answers = probe_silent_session(&connection).await;
            probing.store(false, Ordering::SeqCst);
            if !answers {
                me.drop_dead_session(&remote_hex, connection.stable_id(), last_heard);
            }
        });
    }

    /// A bus connection from `remote_hex` announced `incarnation`. When the
    /// mesh session held for that peer announced another (both known), the
    /// process that session belonged to is gone. A silent session is dropped
    /// now, without the probes `check_silent_session` would run: the same
    /// drop, so the same events and the same bus connections go with it. One
    /// that is not silent yet (the peer restarted within `ZOMBIE_SILENCE` of
    /// the old process's last word) is looked at once more when it will be,
    /// and dropped then if it is still silent and still mismatched, so a fast
    /// restart is not left to the next connection, which may not come. Only
    /// that session is dropped, never one that replaced it (the re-check
    /// reads the session held then, and the drop re-checks silence under the
    /// entry's lock); a peer that restarted so fast that its new session is
    /// registered announced that session's own incarnation. An incarnation
    /// unknown on either side proves nothing and leaves the probes to
    /// decide. A probe already under way finds the session gone and does
    /// nothing. Whether the connection is accepted further (a refused
    /// `Hello`, say) is no matter: the incarnation says a new process dialed.
    fn note_bus_incarnation(self: &Arc<Self>, remote_hex: &str, incarnation: u64) -> bool {
        self.settle_incarnation(remote_hex, incarnation, true)
    }

    fn settle_incarnation(
        self: &Arc<Self>,
        remote_hex: &str,
        incarnation: u64,
        may_recheck: bool,
    ) -> bool {
        if incarnation == 0 {
            return false;
        }
        let (stable_id, last_heard) = match self.connections.get(remote_hex) {
            Some(active) => {
                let known = active.peer_incarnation.load(Ordering::SeqCst);
                if known == 0 || known == incarnation {
                    return false;
                }
                if !active.silent() {
                    if may_recheck && !active.recheck_pending.swap(true, Ordering::SeqCst) {
                        let wait = active.until_silent() + Duration::from_millis(50);
                        let (me, peer) = (Arc::clone(self), remote_hex.to_string());
                        let pending = Arc::clone(&active.recheck_pending);
                        tokio::spawn(async move {
                            tokio::time::sleep(wait).await;
                            pending.store(false, Ordering::SeqCst);
                            me.settle_incarnation(&peer, incarnation, false);
                        });
                    }
                    return false;
                }
                (active.connection.stable_id(), *active.last_rx.lock())
            }
            None => return false,
        };
        self.drop_dead_session(remote_hex, stable_id, last_heard)
    }

    /// Whether this node's iroh endpoint is connected to `relay` as a home
    /// relay: the state the endpoint itself holds, resolved through its own
    /// DNS, which is what matters for the mesh and which an outside probe of
    /// the same name can disagree with.
    pub fn home_relay_connected(&self, relay: &RelayUrl) -> bool {
        use iroh::Watcher as _;
        self.endpoint
            .inner()
            .home_relay_status()
            .get()
            .iter()
            .any(|status| status.url() == relay && status.is_connected())
    }

    /// This process's incarnation, as announced to peers.
    pub fn incarnation(&self) -> u64 {
        self.incarnation
    }

    /// Drops the mesh session `stable_id` of `remote_hex`, which did not answer
    /// (`check_silent_session`), and the bus connections tracked up to what the
    /// session last heard of the peer plus a second: the ones after were
    /// opened by this node toward the process that is back. False when the
    /// session was replaced or is gone meanwhile; whatever replaced it is not
    /// this one's to drop.
    fn drop_dead_session(&self, remote_hex: &str, stable_id: usize, last_heard: Instant) -> bool {
        // The event goes out while the entry is held: a session registered
        // after the removal cannot announce itself ahead of it, and the
        // pipeline's `quic_connected` flag (see `drop_peer_if_moved`) is
        // cleared before the peer's redial is looked at.
        let Some((_, stale)) = self.connections.remove_if(remote_hex, |_, active| {
            // Checked under the entry's lock: a session that opened a stream
            // since the decision to drop it was taken is alive.
            if active.connection.stable_id() != stable_id || !active.silent() {
                return false;
            }
            let _ = self.event_tx.send(IrohMeshEvent::PeerDisconnected {
                node_id: remote_hex.to_string(),
            });
            true
        }) else {
            return false;
        };
        stale.connection.close(0u32.into(), b"stale-superseded");
        self.close_bus_connections_tracked_by(
            remote_hex,
            Some(last_heard + Duration::from_secs(1)),
            b"stale-superseded",
        );
        info!(
            peer = %remote_hex,
            "iroh_mesh: polaczenie bus od peera z martwej sesji mesh - zrywam stare polaczenia"
        );
        true
    }

    /// Rejestruje fizyczna QUIC connection w mapie z deterministycznym tie-break'em.
    ///
    /// Gdy A i B dialuja sie jednoczesnie, iroh tworzy dwa oddzielne connections
    /// (A→B outgoing u A / incoming u B, i odwrotnie). Bez tie-break'u kazda strona
    /// zatrzymywala swoje ostatnie (outgoing) i zamykala przeciwne (incoming) -
    /// koncowo obie strony trzymaly _rozne_ fizyczne connections i nie mogly nic
    /// wymienic.
    ///
    /// Reguła: wygrywa connection, ktorej dialer ma leksykograficznie mniejszy
    /// hex endpoint_id. Obie strony patrza na te same ID → zbiegaja sie na tym
    /// samym fizycznym connectionie.
    ///
    /// Zwraca `Some(id)` gdy ta connection wygrala i zostala w mapie.
    /// Zwraca `None` gdy przegrala - connection jest zamknieta, caller NIE powinien
    /// emitowac `PeerConnected` ani uruchamiac `handle_mesh_connection`.
    async fn register_connection(
        &self,
        remote_hex: String,
        conn: Connection,
        direction: ConnectionDirection,
    ) -> Option<u64> {
        let self_hex = self.local_node_id.read().clone();
        // Preferowany dialer to ten z leksykograficznie mniejszym endpoint_id.
        let prefer_outgoing = self_hex.as_str() < remote_hex.as_str();
        let new_is_winner = matches!(
            (direction, prefer_outgoing),
            (ConnectionDirection::Outgoing, true) | (ConnectionDirection::Incoming, false)
        );

        let new_id = self.next_connection_id.fetch_add(1, Ordering::Relaxed);

        use dashmap::mapref::entry::Entry;
        match self.connections.entry(remote_hex.clone()) {
            Entry::Occupied(mut occ) => {
                let existing_dir = occ.get().direction;
                // Both rules below assume the stored connection still reaches the
                // peer. After a peer restarts it binds a fresh UDP port, and the
                // session held here is a zombie for as long as `max_idle_timeout`
                // (40s) - the peer is gone but QUIC does not know it yet. Applying
                // the rules then keeps re-electing a dead connection and closing
                // the peer's fresh one, so the peer can never reattach. When the
                // new connection's IP paths are disjoint from the stored one's,
                // the peer moved: supersede instead of tie-breaking.
                let moved = peer_moved_addresses(&occ.get().connection, &conn);
                if moved {
                    // Release the entry lock before `drop_peer_if_moved` reaches
                    // back into the same map for its own removal.
                    drop(occ);
                    // Closing the stale connection is NOT enough, and keeping
                    // the fresh one is what makes it not enough. iroh pins a
                    // `selected_path` per remote and sends EVERY new dial's QUIC
                    // Initial only there; that selection is cleared only once
                    // this node holds no connection at all to the peer. So the
                    // fresh connection goes too, and the reconnect loop rebuilds
                    // from a clean slate - see `drop_peer_if_moved`.
                    self.drop_peer_if_moved(&remote_hex, &conn);
                    conn.close(0u32.into(), b"peer-moved");
                    // None, so the caller announces no peer for a connection it
                    // no longer has.
                    return None;
                }
                if occ.get().silent() {
                    // What the session last heard of the peer: bus connections
                    // tracked after that (plus a second of slack) were opened
                    // by this node toward the process that is back.
                    let last_heard = *occ.get().last_rx.lock();
                    let prev = occ.insert(ActiveConnection::new(new_id, conn, direction));
                    drop(occ);
                    prev.connection.close(0u32.into(), b"stale-superseded");
                    // The peer redialed over a session that went silent: it
                    // restarted, on the same address (a moved one is handled
                    // above). Its bus connections are sessions with the
                    // process that died; left open they take forwarded writes
                    // and replication frames into the void until QUIC's idle
                    // timeout, and the pooled forward connection keeps
                    // opening streams on them.
                    self.close_bus_connections_tracked_by(
                        &remote_hex,
                        Some(last_heard + Duration::from_secs(1)),
                        b"stale-superseded",
                    );
                    Some(new_id)
                } else if existing_dir == direction {
                    // Duplikat tego samego kierunku - iroh retry/migration.
                    drop(occ);
                    conn.close(0u32.into(), b"duplicate");
                    None
                } else if !new_is_winner {
                    drop(occ);
                    conn.close(0u32.into(), b"tie-break-loser");
                    None
                } else {
                    let prev = occ.insert(ActiveConnection::new(new_id, conn, direction));
                    drop(occ);
                    prev.connection.close(0u32.into(), b"tie-break-loser");
                    Some(new_id)
                }
            }
            Entry::Vacant(vac) => {
                vac.insert(ActiveConnection::new(new_id, conn, direction));
                Some(new_id)
            }
        }
    }

    /// Relay dokladany do kazdego wychodzacego diala. endpoint.addr() zna
    /// relay dopiero po zestawieniu sesji home-relay - tuz po starcie lista
    /// jest pusta i dial tworzylby polaczenie p2p-only bez sciezki relay do
    /// failoveru. Skonfigurowany relay z configu/DB jest wtedy backstopem.
    fn dial_relay_url(&self) -> Option<RelayUrl> {
        self.endpoint
            .inner()
            .addr()
            .relay_urls()
            .next()
            .cloned()
            .or_else(|| self.config.relay_url.clone())
    }

    /// Zwraca (lub tworzy) per-peer mutex zabezpieczajacy przed rownoleglymi
    /// dialami do tego samego peera z roznych tasków.
    fn dial_lock_for(&self, peer_hex: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.dial_locks
            .entry(peer_hex.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    // =========================================================================
    // Public API (podzbior odpowiadajacy QuicMeshManager)
    // =========================================================================

    pub fn node_id(&self) -> String {
        self.local_node_id.read().clone()
    }

    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    pub fn endpoint(&self) -> &iroh::Endpoint {
        self.endpoint.inner()
    }

    pub fn relay_url(&self) -> Option<RelayUrl> {
        self.config.relay_url.clone()
    }

    pub fn connection_snapshot(&self, node_id: &str) -> Option<ConnectionSnapshot> {
        let active = self.connections.get(node_id)?;
        Some(connection_snapshot_from_connection(&active.connection))
    }

    pub fn connection_snapshots(&self) -> HashMap<String, ConnectionSnapshot> {
        self.connections
            .iter()
            .map(|entry| {
                (
                    entry.key().clone(),
                    connection_snapshot_from_connection(&entry.value().connection),
                )
            })
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<IrohMeshEvent> {
        self.event_tx.subscribe()
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        self.connections.clear();
        // Bez tego iroh przy dropie tokio runtime cancellowal wszystkie
        // ActiveRelayActor sequencyjnie generujac setki linii spamu
        // "JoinError::Cancelled" i "Home relay not set". `close()` dorzuca
        // CONNECTION_CLOSE peerom i czeka az relay actorzy zamkna kanaly
        // czysto. Awaitujemy z timeout 3s zeby shutdown nie wisial gdy
        // relay nie odpowiada.
        let close_fut = self.endpoint.inner().close();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), close_fut).await;
    }

    /// Laczy sie z peerem po hex-enkodowanym EndpointId. Gdy caller poda
    /// konkretny `SocketAddr`, dolaczamy go do EndpointAddr jako fallback dla
    /// recznego diala po adresie z peer_store. To pozwala na pairing po samym
    /// hash ID nawet wtedy, gdy iroh discovery jeszcze nie zna adresu peera.
    pub async fn connect_to_peer(
        &self,
        node_id_hex: &str,
        addr: std::net::SocketAddr,
    ) -> Result<()> {
        // iroh rzucilby blad przy dialu do siebie, ale taniej odrzucic tutaj.
        if node_id_hex == self.local_node_id.read().as_str() {
            return Ok(());
        }
        let peer_id_str = node_id_hex.to_string();
        let lock = self.dial_lock_for(&peer_id_str);
        let _guard = lock.lock().await;
        // Po wzieciu locka re-sprawdz is_connected - inny task mogl juz zadialowac.
        if self.is_connected(&peer_id_str).await {
            return Ok(());
        }
        // Relay-first nawet przy dialu z samej dyskowerki: direct IP idzie w
        // parze z naszym home relay, co otwiera sciezke jesli peer siedzi za
        // NATem albo w innej sieci.
        let mut endpoint_addr = endpoint_addr_from_target(node_id_hex, Some(addr))?;
        if let Some(relay) = self.dial_relay_url() {
            endpoint_addr = endpoint_addr.with_relay_url(relay);
        }
        let connection = self
            .endpoint
            .connect(endpoint_addr, ALPN_MESH)
            .await
            .map_err(|e| anyhow::anyhow!("iroh connect: {e:?}"))?;
        match self
            .register_connection(
                peer_id_str.clone(),
                connection.clone(),
                ConnectionDirection::Outgoing,
            )
            .await
        {
            Some(connection_id) => {
                let _ = self.event_tx.send(IrohMeshEvent::PeerConnected {
                    node_id: peer_id_str.clone(),
                });
                info!(peer = %peer_id_str, "iroh_mesh: polaczenie nawiazane (outgoing)");
                let me = self.clone_for_spawn();
                tokio::spawn(async move {
                    me.handle_mesh_connection(peer_id_str, connection, connection_id)
                        .await;
                });
                Ok(())
            }
            None => {
                debug!(
                    peer = %peer_id_str,
                    "iroh_mesh: outgoing odrzucone przez tie-break, peer polaczony przez incoming"
                );
                Ok(())
            }
        }
    }

    /// Upper bound on a single mesh dial to an explicitly given address.
    const MESH_DIAL_TIMEOUT: Duration = Duration::from_secs(5);

    /// Laczy sie z peerem podajac explicit direct address (IP+port). Uzywane
    /// na iOS gdzie swarm-discovery mDNS nie dziala - Swift NWBrowser znajduje
    /// peera przez systemowy Bonjour i przekazuje adres do Rust. iroh probuje
    /// hole-punch na direct addr; jak padnie → fallback na relay.
    pub async fn connect_to_peer_direct(
        &self,
        node_id_hex: &str,
        direct_addr: std::net::SocketAddr,
    ) -> Result<()> {
        if node_id_hex == self.local_node_id.read().as_str() {
            return Ok(());
        }
        let peer_id_str = node_id_hex.to_string();
        let lock = self.dial_lock_for(&peer_id_str);
        let _guard = lock.lock().await;
        // Deliberately not `is_connected`: an explicit address is the caller
        // saying where the peer is now, and after a restart the connection this
        // node still holds points at the peer's previous port. That zombie keeps
        // `is_connected` true for up to `max_idle_timeout`, which would turn this
        // re-dial into a silent no-op exactly when it is needed most.
        let stale_connection = {
            match self.connections.get(&peer_id_str) {
                Some(active) => {
                    let addrs = connection_ip_addrs(&active.connection);
                    // Only a connection pinned to a DIFFERENT address proves the
                    // peer moved. Anything else - this very address, or no IP
                    // path to compare against (a relay-only session, or paths
                    // this endpoint has not filled in yet) - leaves the existing
                    // connection alone, exactly as the plain `is_connected`
                    // check used to.
                    if addrs.is_empty() || addrs.contains(&direct_addr) {
                        return Ok(());
                    }
                    true
                }
                None => false,
            }
        };
        if stale_connection {
            // Same "peer moved" conclusion `register_connection` reaches when
            // the peer dials us first, reached here from the other direction.
            // Clearing it before dialing is what makes the dial work at all:
            // while anything still holds a connection to the address the peer
            // has left, iroh keeps that dead path active and the new dial
            // stalls on it.
            if let Some((_, stale)) = self.connections.remove(&peer_id_str) {
                stale.connection.close(0u32.into(), b"peer-moved");
            }
            self.close_bus_connections(&peer_id_str);
            info!(
                peer = %peer_id_str,
                %direct_addr,
                "iroh_mesh: peer pod nowym adresem - zamykam stare polaczenia przed dialem"
            );
        }
        let endpoint_id = parse_endpoint_id(node_id_hex)?;
        let mut addr = EndpointAddr::new(endpoint_id).with_ip_addr(direct_addr);
        if let Some(relay) = self.dial_relay_url() {
            addr = addr.with_relay_url(relay);
        }
        // Bounded for the same reason the bus dial is, and one more: this runs
        // under the per-peer dial lock, so a dial that never returns wedges
        // every later attempt to reach the peer, not just this one.
        let connection = tokio::time::timeout(
            Self::MESH_DIAL_TIMEOUT,
            self.endpoint.connect(addr, ALPN_MESH),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "iroh connect direct: dial to {direct_addr} timed out after {:?}",
                Self::MESH_DIAL_TIMEOUT
            )
        })?
        .map_err(|e| anyhow::anyhow!("iroh connect direct: {}", error_chain(&e)))?;
        match self
            .register_connection(
                peer_id_str.clone(),
                connection.clone(),
                ConnectionDirection::Outgoing,
            )
            .await
        {
            Some(connection_id) => {
                let _ = self.event_tx.send(IrohMeshEvent::PeerConnected {
                    node_id: peer_id_str.clone(),
                });
                let me = self.clone_for_spawn();
                tokio::spawn(async move {
                    me.handle_mesh_connection(peer_id_str, connection, connection_id)
                        .await;
                });
                Ok(())
            }
            None => {
                debug!(
                    peer = %peer_id_str,
                    "iroh_mesh: outgoing direct odrzucone przez tie-break, peer polaczony przez incoming"
                );
                Ok(())
            }
        }
    }

    pub async fn connect_to_peer_with_hints(&self, hints: &PairingContactHints) -> Result<()> {
        if hints.node_id == *self.local_node_id.read() {
            return Ok(());
        }
        let peer_id_str = hints.node_id.clone();
        let lock = self.dial_lock_for(&peer_id_str);
        let _guard = lock.lock().await;
        if self.is_connected(&peer_id_str).await {
            return Ok(());
        }
        // Relay-first: dokladamy nasz home relay jako fallback zawsze gdy
        // hints go nie maja (direct addrs leca rownolegle).
        let hints_resolved = hints_with_relay_fallback(
            self.endpoint.inner(),
            hints,
            self.config.relay_url.as_ref().map(|u| u.as_str()),
        );
        let addr = endpoint_addr_from_hints(&hints_resolved)?;
        let connection = self
            .endpoint
            .connect(addr, ALPN_MESH)
            .await
            .map_err(|e| anyhow::anyhow!("iroh connect hinted: {e:?}"))?;
        match self
            .register_connection(
                peer_id_str.clone(),
                connection.clone(),
                ConnectionDirection::Outgoing,
            )
            .await
        {
            Some(connection_id) => {
                let _ = self.event_tx.send(IrohMeshEvent::PeerConnected {
                    node_id: peer_id_str.clone(),
                });
                let me = self.clone_for_spawn();
                tokio::spawn(async move {
                    me.handle_mesh_connection(peer_id_str, connection, connection_id)
                        .await;
                });
                Ok(())
            }
            None => {
                debug!(
                    peer = %peer_id_str,
                    "iroh_mesh: outgoing hinted odrzucone przez tie-break, peer polaczony przez incoming"
                );
                Ok(())
            }
        }
    }

    /// Joiner baseline-adopt: dialuje dawce na ALPN_BASELINE i wykonuje pelna
    /// sekwencje pobrania snapshotu (Elect -> Ack -> Header -> chunki -> import).
    /// Dial uzywa zapisanych trusted contact hints dawcy (adres + relay), bo
    /// pairing juz potwierdzony. Po sukcesie joiner ma stan org dawcy.
    ///
    /// Wywolywane przez `begin_baseline_adopt_after_confirm` (po confirm) gdy
    /// lokalny nod jest joinerem, oraz przez crash-recovery przy starcie.
    pub async fn pull_baseline_from_donor(
        &self,
        donor_node_id: &str,
        epoch_seen: u64,
    ) -> Result<()> {
        let local_node_id = self.node_id();
        if donor_node_id == local_node_id {
            return Err(anyhow::anyhow!(
                "baseline pull: donor == local node - nothing to pull"
            ));
        }

        // Explicit environment check (ROADMAP Z12, P1-4) - a baseline adopt
        // wipes and reseeds the local node's ENTIRE core partition set from
        // the donor's SQLite snapshot, bypassing the per-operation admission
        // fence entirely (`import_baseline` writes straight to SQLite, the
        // same "bypasses the inbox" shape as the sync snapshot path P1-1
        // fences). Every call site (epoch-reconcile after an admitted
        // cross-env op with a higher epoch, pairing-triggered adopt, admin
        // ops) funnels through here, so this is the one place that can
        // refuse a cross-environment donor regardless of caller. Fails
        // closed on an unknown donor environment, same as everywhere else
        // (P1-2).
        let local_environment =
            crate::services::environment::get_node_environment(&self.security.db);
        let donor_environment =
            crate::db::repository::get_trusted_node_environment(&self.security.db, donor_node_id)
                .map_err(|e| anyhow::anyhow!("baseline pull: donor environment lookup: {e}"))?;
        if donor_environment != Some(local_environment) {
            return Err(anyhow::anyhow!(
                "baseline pull: refusing cross-environment baseline adopt from donor {donor_node_id} \
                 (local environment '{local_environment}', donor environment '{}')",
                donor_environment
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "unknown".to_string())
            ));
        }

        let hints = load_trusted_contact_hints(&self.security.db, donor_node_id)
            .map_err(|e| anyhow::anyhow!("baseline pull: load donor hints: {e}"))?
            .ok_or_else(|| {
                anyhow::anyhow!("baseline pull: no trusted contact hints for donor {donor_node_id}")
            })?;
        let hints_resolved = hints_with_relay_fallback(
            self.endpoint.inner(),
            &hints,
            self.config.relay_url.as_ref().map(|u| u.as_str()),
        );
        let addr = endpoint_addr_from_hints(&hints_resolved)
            .map_err(|e| anyhow::anyhow!("baseline pull: donor addr: {e}"))?;

        let connection = self
            .endpoint
            .connect(addr, ALPN_BASELINE)
            .await
            .map_err(|e| anyhow::anyhow!("baseline pull: connect ALPN_BASELINE: {e:?}"))?;
        let (send, recv) = connection
            .open_bi()
            .await
            .map_err(|e| anyhow::anyhow!("baseline pull: open_bi: {e}"))?;
        let mut stream = crate::sync::baseline_transport::IrohFrameStream::new(send, recv);
        crate::sync::baseline_transport::run_joiner_session(
            &mut stream,
            &self.security.db,
            &local_node_id,
            donor_node_id,
            epoch_seen,
        )
        .await
        .map_err(|e| anyhow::anyhow!("baseline pull: joiner session: {e}"))?;
        Ok(())
    }

    /// Upper bound on a single `ALPN_BUS` dial.
    ///
    /// Deliberately no larger than the replication reconnect loop's backoff
    /// ceiling (5s, `bus::replication::glue`): a bound above it would make a
    /// doomed dial - to a peer that has died and will come back on another
    /// port - cost more than the pacing the loop was designed around, and the
    /// retry that carries the peer's NEW address would arrive that much later.
    const BUS_DIAL_TIMEOUT: Duration = Duration::from_secs(5);

    /// M2 (PLAN-M2 §1d): dials `node_id` on `ALPN_BUS` and returns the raw
    /// `Connection` - the dial prologue (trusted contact hints -> relay
    /// fallback -> resolved addr -> `endpoint.connect`) is the same as
    /// `push_artifact_stream`'s, but unlike that method this does not open
    /// a bi-stream or drive any protocol itself: a replication stream's
    /// lifecycle (Hello/HelloAck, then batches for as long as the leader/
    /// follower role lasts) belongs to `bus::replication` (wave 1, agent
    /// EL), which calls this once per (org, topic, partition, follower)
    /// stream it needs to establish.
    pub async fn connect_bus(&self, node_id: &str) -> Result<iroh::endpoint::Connection> {
        let hints = load_trusted_contact_hints(&self.security.db, node_id)
            .map_err(|e| anyhow::anyhow!("bus connect: load hints: {e}"))?
            .ok_or_else(|| anyhow::anyhow!("bus connect: brak hintów dla {node_id}"))?;
        let hints_resolved = hints_with_relay_fallback(
            self.endpoint.inner(),
            &hints,
            self.config.relay_url.as_ref().map(|u| u.as_str()),
        );
        let addr = endpoint_addr_from_hints(&hints_resolved)
            .map_err(|e| anyhow::anyhow!("bus connect: addr: {e}"))?;
        // Bounded on purpose. A replication stream's reconnect loop backs off at
        // most 5s between attempts, so an unbounded dial does not merely delay
        // one attempt - it parks the whole loop, and a follower that came back
        // at an address this dial cannot reach is never retried at the address
        // it can.
        let dialed = addr.clone();
        let outcome = tokio::time::timeout(
            Self::BUS_DIAL_TIMEOUT,
            self.endpoint.connect(addr, ALPN_BUS),
        )
        .await;
        let err = match outcome {
            Ok(Ok(connection)) => {
                self.track_bus_connection(node_id, &connection);
                let tagged = connection.clone();
                let incarnation = self.incarnation;
                tokio::spawn(async move {
                    send_bus_incarnation(&tagged, incarnation, BUS_INCARNATION_SEND_WAIT).await
                });
                return Ok(connection);
            }
            Ok(Err(e)) => anyhow::anyhow!("bus connect: connect ALPN_BUS: {}", error_chain(&e)),
            Err(_) => anyhow::anyhow!(
                "bus connect: connect ALPN_BUS: dial timed out after {:?}",
                Self::BUS_DIAL_TIMEOUT
            ),
        };
        // A failed bus dial to a peer this node otherwise talks to is almost
        // always a disagreement about WHERE the peer is, so record both views:
        // the address this dial used and every address iroh still holds for the
        // remote (stale entries included - that is the point).
        let known = match self.endpoint.inner().remote_info(dialed.id).await {
            Some(info) => info
                .addrs()
                .map(|a| format!("{:?}", a))
                .collect::<Vec<_>>()
                .join(" | "),
            None => String::from("<no remote state>"),
        };
        debug!(
            peer = %node_id,
            dialed = ?dialed.ip_addrs().collect::<Vec<_>>(),
            known = %known,
            "bus: dial failed - iroh view of the remote"
        );
        Err(err)
    }

    /// Bulk-push artefaktu modelu (ZIP w PLIKU) do `target_node_id` jednym
    /// bi-streamem na ALPN_ARTIFACT - zamiast tysięcy round-tripów komend mesh.
    /// Wysyła `[name_len u32][name][zip_len u64][zip]` czytając plik porcjami
    /// (stały RAM - snapshot HF potrafi mieć setki GB), odbiera
    /// `[path_len u32][path]` (ścieżka katalogu artefaktu na węźle docelowym).
    /// Zwraca tę ścieżkę.
    pub async fn push_artifact_stream(
        &self,
        target_node_id: &str,
        name: &str,
        zip_path: &std::path::Path,
        progress_key: Option<&str>,
    ) -> Result<String> {
        use crate::ml_studio::mesh_artifact::{
            ArtifactTransferProgress, ARTIFACT_CHUNK_BYTES, ARTIFACT_STALL_SECS,
        };
        let hints = load_trusted_contact_hints(&self.security.db, target_node_id)
            .map_err(|e| anyhow::anyhow!("artifact push: load hints: {e}"))?
            .ok_or_else(|| anyhow::anyhow!("artifact push: brak hintów dla {target_node_id}"))?;
        let hints_resolved = hints_with_relay_fallback(
            self.endpoint.inner(),
            &hints,
            self.config.relay_url.as_ref().map(|u| u.as_str()),
        );
        let addr = endpoint_addr_from_hints(&hints_resolved)
            .map_err(|e| anyhow::anyhow!("artifact push: addr: {e}"))?;
        let connection = self
            .endpoint
            .connect(addr, ALPN_ARTIFACT)
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: connect ALPN_ARTIFACT: {e:?}"))?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: open_bi: {e}"))?;

        let total = tokio::fs::metadata(zip_path)
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: metadata zip: {e}"))?
            .len();
        send.write_all(&(name.len() as u32).to_be_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: write name_len: {e}"))?;
        send.write_all(name.as_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: write name: {e}"))?;
        send.write_all(&total.to_be_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: write zip_len: {e}"))?;

        // Strumieniujemy ZIP z PLIKU porcjami (`read` do bufora → zapisy CZĄSTKOWE
        // `write`, nie `write_all`) z watchdogiem STALL: każdy `write` przyjmuje
        // tyle bajtów, ile zmieści okno flow-control QUIC, i zwraca natychmiast po
        // przyjęciu JAKICHKOLWIEK bajtów. Świeży limit bezczynności
        // (ARTIFACT_STALL_SECS) na każdy `write` → dopóki choć bajt zostaje
        // przyjęty w oknie, licznik się resetuje. Timeout = ZERO przyjętych bajtów
        // przez okno = odbiorca nie czyta (STALL). Aktywny transfer (nawet bardzo
        // wolny) NIGDY nie pada na sztywny deadline. Postęp → mapa B/s.
        use tokio::io::AsyncReadExt;
        let mut file = tokio::fs::File::open(zip_path)
            .await
            .map_err(|e| anyhow::anyhow!("artifact push: open zip: {e}"))?;
        let stall = std::time::Duration::from_secs(ARTIFACT_STALL_SECS);
        let mut sent: u64 = 0;
        let mut window_start = tokio::time::Instant::now();
        let mut window_bytes: u64 = 0;
        let mut rate_bps: u64 = 0;
        let mut buf = vec![0u8; ARTIFACT_CHUNK_BYTES];
        while sent < total {
            let want = ((total - sent) as usize).min(buf.len());
            let filled = file
                .read(&mut buf[..want])
                .await
                .map_err(|e| anyhow::anyhow!("artifact push: read zip: {e}"))?;
            if filled == 0 {
                anyhow::bail!("artifact push: plik zip skrócony w trakcie ({sent}/{total} B)");
            }
            let mut off = 0usize;
            while off < filled {
                let n = match tokio::time::timeout(stall, send.write(&buf[off..filled])).await {
                    Ok(Ok(n)) if n > 0 => n,
                    Ok(Ok(_)) => continue,
                    Ok(Err(e)) => return Err(anyhow::anyhow!("artifact push: write zip: {e}")),
                    Err(_) => {
                        if let Some(k) = progress_key {
                            crate::ml_studio::mesh_artifact::clear_artifact_progress(k);
                        }
                        anyhow::bail!(
                            "artifact push: transfer utknął - brak przyjętych bajtów przez {}s ({}/{} B)",
                            ARTIFACT_STALL_SECS,
                            sent,
                            total
                        );
                    }
                };
                sent += n as u64;
                window_bytes += n as u64;
                off += n;
                let win = window_start.elapsed().as_secs_f64();
                if win >= 1.0 {
                    rate_bps = (window_bytes as f64 / win) as u64;
                    window_start = tokio::time::Instant::now();
                    window_bytes = 0;
                }
                if let Some(k) = progress_key {
                    crate::ml_studio::mesh_artifact::set_artifact_progress_pub(
                        k,
                        ArtifactTransferProgress {
                            bytes_sent: sent,
                            bytes_total: total,
                            rate_bps,
                        },
                    );
                }
            }
        }
        send.finish()
            .map_err(|e| anyhow::anyhow!("artifact push: finish: {e}"))?;

        // Odpowiedź `[path_len][path]` z odbiorcy. Odbiorca NAJPIERW rozpakowuje i
        // waliduje cały ZIP (dla snapshotu HF to setki GB = pojedyncze minuty
        // czystego IO), a dopiero potem pisze odpowiedź - w tym oknie nie płynie
        // ŻADEN bajt, więc pierwszy odczyt dostaje osobny, duży budżet zamiast
        // 30-sekundowego STALL (ktory mierzy transfer, nie unzip).
        let unzip_budget = std::time::Duration::from_secs(3600);
        let mut len_buf = [0u8; 4];
        read_reply_stall(&mut recv, &mut len_buf, unzip_budget).await?;
        let n = u32::from_be_bytes(len_buf) as usize;
        if n == 0 {
            anyhow::bail!("node docelowy nie zapisał artefaktu");
        }
        let mut pbuf = vec![0u8; n];
        read_reply_stall(&mut recv, &mut pbuf, stall).await?;
        Ok(String::from_utf8_lossy(&pbuf).to_string())
    }

    /// Wysyla ramke `[disc][data]` na uni streamie do peera.
    pub async fn connected_peers(&self) -> Vec<String> {
        self.connections.iter().map(|e| e.key().clone()).collect()
    }

    pub async fn is_connected(&self, node_id: &str) -> bool {
        self.connections.contains_key(node_id)
    }

    pub async fn disconnect_peer(&self, node_id: &str) {
        if let Some((_, active)) = self.connections.remove(node_id) {
            active.connection.close(0u32.into(), b"disconnect");
            let _ = self.event_tx.send(IrohMeshEvent::PeerDisconnected {
                node_id: node_id.to_string(),
            });
        }
        // Sprzataj per-peer dial lock - odpada gdy rozlaczany peer
        // nie bedzie juz dialowany w tym cyklu zycia managera.
        self.dial_locks.remove(node_id);
    }

    // =========================================================================
    // Convenience wrappers - odpowiedniki metod QuicMeshManager. Kazdy
    // wraca payload w podpisanej UFP/2 envelope przez `send_ufp2_to_peer`.
    // =========================================================================

    pub async fn send_heartbeat_data(&self, data: &[u8]) {
        use futures::future::join_all;
        let ids: Vec<String> = self.connections.iter().map(|e| e.key().clone()).collect();
        join_all(ids.iter().map(|id| self.send_heartbeat_to_peer(id, data))).await;
    }

    /// One peer's share of `send_heartbeat_data`: UFP/2 wire, the heartbeat
    /// body is CBOR wrapped in a signed envelope. A failure is logged, not
    /// returned: the next heartbeat is the retry. Public so that a caller
    /// can bound each peer's send on its own.
    pub async fn send_heartbeat_to_peer(&self, node_id: &str, data: &[u8]) {
        if let Err(e) = self
            .send_ufp2_to_peer(node_id, tentaflow_protocol::mesh::MESH_MSG_HEARTBEAT, data)
            .await
        {
            tracing::debug!(
                target: "mesh::ufp2",
                peer = %node_id,
                error = %e,
                "send_heartbeat_data: UFP/2 heartbeat send failed"
            );
        }
    }

    /// UFP/2 sender path: write the full envelope bytes to a fresh
    /// uni-stream without any leading discriminator byte. The first byte
    /// of `wire` is the CBOR map header - receivers detect UFP/2 vs
    /// legacy by inspecting it (`mesh::ufp2::looks_like_ufp2_envelope_first_byte`).
    async fn send_raw_envelope_to_peer(&self, target_node_id: &str, wire: &[u8]) -> Result<()> {
        let connection = self
            .connections
            .get(target_node_id)
            .ok_or_else(|| anyhow::anyhow!("brak połączenia z {}", target_node_id))?
            .connection
            .clone();
        let mut send = connection
            .open_uni()
            .await
            .map_err(|e| anyhow::anyhow!("open_uni: {e}"))?;
        send.write_all(wire)
            .await
            .map_err(|e| anyhow::anyhow!("write ufp2 envelope: {e}"))?;
        send.finish()
            .map_err(|e| anyhow::anyhow!("finish ufp2 uni: {e}"))?;
        Ok(())
    }

    /// Jak `send_raw_envelope_to_peer`, ale po `finish()` czeka na potwierdzenie
    /// odbioru strumienia przez peera (`SendStream::stopped` → `Ok(None)` gdy peer
    /// zack'owal odbior danych po naszym FIN), z ograniczeniem `ack_timeout`.
    /// Bez tej bariery `finish()` tylko lokalnie kolejkuje FIN, wiec nastepowy
    /// `Connection::close` moze kazac zdalnej stronie porzucic jeszcze
    /// niedostarczone dane (kontrakt quinn). Timeout, bo revokowany/wolny peer
    /// moze nie zack'owac na czas - wtedy i tak wracamy (best-effort delivery).
    async fn send_raw_envelope_to_peer_acked(
        &self,
        target_node_id: &str,
        wire: &[u8],
        ack_timeout: Duration,
    ) -> Result<()> {
        let connection = self
            .connections
            .get(target_node_id)
            .ok_or_else(|| anyhow::anyhow!("brak połączenia z {}", target_node_id))?
            .connection
            .clone();
        let mut send = connection
            .open_uni()
            .await
            .map_err(|e| anyhow::anyhow!("open_uni: {e}"))?;
        send.write_all(wire)
            .await
            .map_err(|e| anyhow::anyhow!("write ufp2 envelope: {e}"))?;
        send.finish()
            .map_err(|e| anyhow::anyhow!("finish ufp2 uni: {e}"))?;
        let _ = tokio::time::timeout(ack_timeout, send.stopped()).await;
        Ok(())
    }

    /// Buduje podpisana koperte UFP/2 wokol `data` dla jednego peera (walidacja
    /// dyskryminatora + wyprowadzenie pubkeya z iroh node id). Wspoldzielona
    /// przez `send_ufp2_to_peer` i wariant z ackiem.
    fn build_ufp2_wire(
        &self,
        target_node_id: &str,
        legacy_discriminator: u8,
        data: &[u8],
    ) -> Result<Vec<u8>> {
        if !crate::mesh::ufp2::is_migrated_to_ufp2_discriminator(legacy_discriminator) {
            return Err(anyhow::anyhow!(
                "send_ufp2_to_peer: discriminator 0x{:02X} is not on the UFP/2 unicast allowlist (bi-stream types FORWARD_REQ/FORWARD_STREAM_REQ use their own protocol)",
                legacy_discriminator
            ));
        }
        let dest_pubkey = parse_iroh_node_id_to_pubkey(target_node_id).ok_or_else(|| {
            anyhow::anyhow!(
                "send_ufp2_to_peer: cannot parse iroh node id {} as Ed25519 pubkey",
                target_node_id
            )
        })?;
        let source_pubkey = self.security.verifying_key_bytes();
        let epoch = self.current_policy_epoch();
        crate::mesh::ufp2::build_signed_envelope_wire(
            self.security.signing_key(),
            source_pubkey,
            dest_pubkey,
            legacy_discriminator,
            data.to_vec(),
            epoch,
        )
        .map_err(|e| anyhow::anyhow!("send_ufp2_to_peer: envelope build failed: {e}"))
    }

    /// Build a signed UFP/2 envelope around `data` for a single peer and
    /// dispatch it on a fresh uni-stream. Used by every send wrapper that
    /// has been migrated off the legacy raw discriminator wire. The
    /// destination peer's Ed25519 pubkey is derived from its iroh node id
    /// (which IS the pubkey in iroh's identity model).
    pub(crate) async fn send_ufp2_to_peer(
        &self,
        target_node_id: &str,
        legacy_discriminator: u8,
        data: &[u8],
    ) -> Result<()> {
        let wire = self.build_ufp2_wire(target_node_id, legacy_discriminator, data)?;
        self.send_raw_envelope_to_peer(target_node_id, &wire).await
    }

    /// Jak `send_ufp2_to_peer`, ale czeka na potwierdzenie odbioru przez peera
    /// (do `ack_timeout`) przed powrotem. Uzywane gdy nadawca zaraz zamknie
    /// polaczenie (revoke), zeby `Connection::close` nie porzucil notyfikacji.
    pub(crate) async fn send_ufp2_to_peer_acked(
        &self,
        target_node_id: &str,
        legacy_discriminator: u8,
        data: &[u8],
        ack_timeout: Duration,
    ) -> Result<()> {
        let wire = self.build_ufp2_wire(target_node_id, legacy_discriminator, data)?;
        self.send_raw_envelope_to_peer_acked(target_node_id, &wire, ack_timeout)
            .await
    }

    fn current_policy_epoch(&self) -> u32 {
        crate::db::repository::get_sync_permission_epoch(
            &self.security.db,
            crate::services::org::DEFAULT_ORG_ID,
        )
        .map(|epoch| epoch.min(u32::MAX as u64) as u32)
        .unwrap_or_else(|e| {
            tracing::warn!(
                target: "mesh::ufp2",
                error = %e,
                "current_policy_epoch: failed to read sync permission epoch"
            );
            0
        })
    }

    /// UFP/2 broadcast helper: build a per-peer signed envelope (each
    /// envelope's `destination.id` must match the receiver's pubkey, so
    /// broadcast cannot share one wire blob the way the legacy
    /// raw discriminator path could) and send to every trusted peer except
    /// `exclude`. Returns per-peer results so callers can log failures.
    pub async fn broadcast_ufp2_to_trusted(
        &self,
        legacy_discriminator: u8,
        data: &[u8],
        exclude: Option<&str>,
    ) -> Vec<(String, Result<()>)> {
        use futures::future::join_all;
        let trusted = self.security.trusted_node_ids_snapshot();
        let mut futs = Vec::with_capacity(self.connections.len());
        for entry in self.connections.iter() {
            let id = entry.key();
            if !trusted.contains(id) {
                continue;
            }
            if let Some(e) = exclude {
                if id.as_str() == e {
                    continue;
                }
            }
            let node_id = id.clone();
            futs.push(async move {
                let res = self
                    .send_ufp2_to_peer(&node_id, legacy_discriminator, data)
                    .await;
                (node_id, res)
            });
        }
        join_all(futs).await
    }

    /// Broadcast listy modeli do wszystkich polaczonych peerow. Wywolywane
    /// co `models_sync_interval` z pipeline.
    pub async fn send_models_sync_data(&self, data: &[u8]) {
        use futures::future::join_all;
        let mut futs = Vec::with_capacity(self.connections.len());
        for entry in self.connections.iter() {
            let id = entry.key().clone();
            futs.push(async move {
                let _ = self
                    .send_ufp2_to_peer(&id, tentaflow_protocol::mesh::MESH_MSG_MODEL_LIST, data)
                    .await;
            });
        }
        join_all(futs).await;
    }

    pub async fn send_node_info(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(node_id, tentaflow_protocol::mesh::MESH_MSG_NODE_INFO, data)
            .await
    }

    pub async fn send_hello(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(node_id, tentaflow_protocol::mesh::MESH_MSG_HELLO, data)
            .await
    }

    /// Wysyla TopologyAnnounce do jednego zaufanego peera (unicast).
    /// Broadcast realizuje pipeline przez iteracje listy peerow.
    pub async fn send_topology_announce(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_TOPOLOGY_ANNOUNCE,
            data,
        )
        .await
    }

    pub async fn send_known_peers(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_KNOWN_PEERS,
            data,
        )
        .await
    }

    pub async fn send_pairing_request(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_PAIRING_REQUEST,
            data,
        )
        .await
    }

    pub async fn send_pairing_confirm(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_PAIRING_CONFIRM,
            data,
        )
        .await
    }

    pub async fn send_pairing_reject(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_PAIRING_REJECT,
            data,
        )
        .await
    }

    pub async fn send_trust_revoked(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_TRUST_REVOKED,
            data,
        )
        .await
    }

    pub async fn send_trusted_keys_sync(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_TRUSTED_KEYS_SYNC,
            data,
        )
        .await
    }

    /// F1b P3.B - push this node's HMAC issuer keys to a trust-paired peer.
    /// Caller is responsible for trust + cooldown gating; this is a thin
    /// wrapper around `send_to_peer` with the right discriminant.
    pub async fn send_hmac_keys_sync(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_HMAC_KEYS_SYNC,
            data,
        )
        .await
    }

    /// Sends every fleet secret this node holds to one trusted peer, sealed for
    /// that peer. Does nothing for an untrusted peer or when there is no secret.
    pub async fn send_shared_secrets_sync(&self, node_id: &str) -> Result<()> {
        if !self.security.is_trusted(node_id) {
            return Ok(());
        }
        let Some(payload) = crate::mesh::shared_secrets::build_for_peer(&self.security, node_id)?
        else {
            return Ok(());
        };
        let data = crate::mesh::cbor::encode(&payload)
            .map_err(|e| anyhow::anyhow!("SharedSecretsSync encode failed: {e}"))?;
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_SHARED_SECRETS_SYNC,
            &data,
        )
        .await
    }

    /// Offers one trusted peer the bridge secrets it may hold (a node that
    /// gained a partition, or whose bridge row arrived after the first frame,
    /// gets them within one anti-entropy round). Nothing is sent when there is
    /// nothing to offer.
    pub async fn send_bridge_secrets_sync(&self, node_id: &str) -> Result<()> {
        if !self.security.is_trusted(node_id) {
            return Ok(());
        }
        let Some(payload) =
            crate::mesh::shared_secrets::build_bridge_secrets_for_peer(&self.security, node_id)?
        else {
            return Ok(());
        };
        let data = crate::mesh::cbor::encode(&payload)
            .map_err(|e| anyhow::anyhow!("SharedSecretsSync encode failed: {e}"))?;
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_SHARED_SECRETS_SYNC,
            &data,
        )
        .await
    }

    /// Sends the agent-account credentials this node may hand to one trusted
    /// peer, sealed for it. Does nothing for an untrusted peer, for a peer that
    /// is not in the account fleet, or when nothing here is that peer's to hold.
    pub async fn send_provider_credentials_sync(&self, node_id: &str) -> Result<()> {
        if !self.security.is_trusted(node_id) {
            return Ok(());
        }
        let Some(payload) =
            crate::mesh::provider_credentials::build_for_peer(&self.security, node_id)?
        else {
            return Ok(());
        };
        let data = crate::mesh::cbor::encode(&payload)
            .map_err(|e| anyhow::anyhow!("ProviderCredentialsSync encode failed: {e}"))?;
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_PROVIDER_CREDENTIALS_SYNC,
            &data,
        )
        .await
    }

    /// Pushes the agent-account credentials to every connected trusted peer
    /// except `exclude`. Each peer gets its own frame, built from what THAT peer
    /// is allowed to hold - a peer outside the account fleet gets none.
    pub async fn push_provider_credentials_to_trusted(&self, exclude: Option<&str>) {
        let trusted = self.security.trusted_node_ids_snapshot();
        let peers: Vec<String> = self
            .connections
            .iter()
            .map(|entry| entry.key().clone())
            .filter(|id| trusted.contains(id) && Some(id.as_str()) != exclude)
            .collect();
        futures::future::join_all(peers.iter().map(|node_id| async move {
            if let Err(e) = self.send_provider_credentials_sync(node_id).await {
                warn!(peer = %node_id, "iroh_mesh: ProviderCredentialsSync send failed: {e}");
            }
        }))
        .await;
    }

    /// Pushes the fleet secrets to every connected trusted peer except `exclude`.
    /// Each peer gets its own frame because the values are sealed per recipient.
    pub async fn push_shared_secrets_to_trusted(&self, exclude: Option<&str>) {
        let trusted = self.security.trusted_node_ids_snapshot();
        let peers: Vec<String> = self
            .connections
            .iter()
            .map(|entry| entry.key().clone())
            .filter(|id| trusted.contains(id) && Some(id.as_str()) != exclude)
            .collect();
        futures::future::join_all(peers.iter().map(|node_id| async move {
            if let Err(e) = self.send_shared_secrets_sync(node_id).await {
                warn!(peer = %node_id, "iroh_mesh: SharedSecretsSync send failed: {e}");
            }
        }))
        .await;
    }

    pub async fn send_sync_push(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(node_id, tentaflow_protocol::mesh::MESH_MSG_SYNC_PUSH, data)
            .await
    }

    pub async fn send_sync_ack(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(node_id, tentaflow_protocol::mesh::MESH_MSG_SYNC_ACK, data)
            .await
    }

    pub async fn send_sync_pull(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(node_id, tentaflow_protocol::mesh::MESH_MSG_SYNC_PULL, data)
            .await
    }

    pub async fn send_sync_pull_response(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_SYNC_PULL_RESPONSE,
            data,
        )
        .await
    }

    pub async fn send_sync_snapshot_pull(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_SYNC_SNAPSHOT_PULL,
            data,
        )
        .await
    }

    pub async fn send_sync_snapshot_response(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_SYNC_SNAPSHOT_RESPONSE,
            data,
        )
        .await
    }

    /// F1b P3.C-1 - send a frame proxy request to a trust-paired peer.
    /// Caller is responsible for trust gating + correlating the
    /// `request_id` with a pending response slot (P3.C-2 wires the slot
    /// map). `data` is the CBOR-encoded `FrameProxyRequestPayload`.
    pub async fn send_frame_proxy_request(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_FRAME_PROXY_REQUEST,
            data,
        )
        .await
    }

    /// F1b P3.C-1 - send a frame proxy response to a trust-paired peer.
    /// Caller (P3.C-2 server handler) builds the encoded
    /// `FrameProxyResponsePayload` (Found / NotFound / Unavailable) and
    /// pushes it back on the same trust link.
    pub async fn send_frame_proxy_response(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_FRAME_PROXY_RESPONSE,
            data,
        )
        .await
    }

    pub async fn send_storage_proxy_request(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_STORAGE_PROXY_REQUEST,
            data,
        )
        .await
    }

    pub async fn send_storage_proxy_response(&self, node_id: &str, data: &[u8]) -> Result<()> {
        self.send_ufp2_to_peer(
            node_id,
            tentaflow_protocol::mesh::MESH_MSG_STORAGE_PROXY_RESPONSE,
            data,
        )
        .await
    }

    pub async fn send_node_leaving(&self) {
        let data = vec![];
        let _ = self
            .broadcast_ufp2_to_trusted(tentaflow_protocol::mesh::MESH_MSG_NODE_LEAVING, &data, None)
            .await;
    }

    pub async fn broadcast_node_info(&self, data: &[u8]) {
        let _ = self
            .broadcast_ufp2_to_trusted(tentaflow_protocol::mesh::MESH_MSG_NODE_INFO, data, None)
            .await;
    }

    /// Forward request na peera i czeka na odpowiedz. `request_id` uzyty w
    /// payloadzie dla tracking (format: [u32 id_len][id_bytes][payload]).
    /// Public trust check used by R3b.7 executor mesh dispatch before
    /// any payload write. Bypassing this and relying solely on the
    /// `connections` map would let pre-trust dial registrations forward
    /// requests to untrusted peers.
    pub fn is_trusted(&self, node_id: &str) -> bool {
        self.security.is_trusted(node_id)
    }

    pub async fn forward_request(
        &self,
        target_node_id: &str,
        request_id: &str,
        payload: Vec<u8>,
    ) -> Result<Vec<u8>> {
        // Codex R3b.7 H1: explicit trust gate before any payload write.
        // `connections` map alone is not trust-equivalent - register_connection
        // does not check trust, so we re-verify here.
        if !self.security.is_trusted(target_node_id) {
            return Err(anyhow::anyhow!(
                "mesh forward refused: peer '{}' is not trusted",
                target_node_id
            ));
        }
        let connection = self
            .connections
            .get(target_node_id)
            .ok_or_else(|| anyhow::anyhow!("brak połączenia z {}", target_node_id))?
            .connection
            .clone();

        let request_id = request_id.to_string();
        let task = async move {
            let (mut send, mut recv) = connection
                .open_bi()
                .await
                .map_err(|e| anyhow::anyhow!("open_bi: {e}"))?;
            send.write_all(&[tentaflow_protocol::mesh::MESH_MSG_FORWARD_REQ])
                .await
                .map_err(|e| anyhow::anyhow!("write disc: {e}"))?;
            let id_bytes = request_id.as_bytes();
            send.write_all(&(id_bytes.len() as u32).to_be_bytes())
                .await
                .map_err(|e| anyhow::anyhow!("write id_len: {e}"))?;
            send.write_all(id_bytes)
                .await
                .map_err(|e| anyhow::anyhow!("write id: {e}"))?;
            send.write_all(&payload)
                .await
                .map_err(|e| anyhow::anyhow!("write payload: {e}"))?;
            send.finish().map_err(|e| anyhow::anyhow!("finish: {e}"))?;

            let response = recv
                .read_to_end(MAX_MSG_BYTES)
                .await
                .map_err(|e| anyhow::anyhow!("read response: {e}"))?;
            Ok::<_, anyhow::Error>(response)
        };

        tokio::time::timeout(Duration::from_secs(600), task)
            .await
            .map_err(|_| anyhow::anyhow!("forward_request timeout (600s)"))?
    }

    pub async fn forward_stream_request(
        &self,
        target_node_id: &str,
        request_id: &str,
        payload: Vec<u8>,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<Vec<u8>>> + Send>>> {
        // Codex R3b.7 H1: explicit trust gate (mirror of forward_request).
        if !self.security.is_trusted(target_node_id) {
            return Err(anyhow::anyhow!(
                "mesh stream forward refused: peer '{}' is not trusted",
                target_node_id
            ));
        }
        let connection = self
            .connections
            .get(target_node_id)
            .ok_or_else(|| anyhow::anyhow!("brak połączenia z {}", target_node_id))?
            .connection
            .clone();

        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| anyhow::anyhow!("open_bi: {e}"))?;
        send.write_all(&[tentaflow_protocol::mesh::MESH_MSG_FORWARD_STREAM_REQ])
            .await
            .map_err(|e| anyhow::anyhow!("write disc: {e}"))?;
        let id_bytes = request_id.as_bytes();
        send.write_all(&(id_bytes.len() as u32).to_be_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("write id_len: {e}"))?;
        send.write_all(id_bytes)
            .await
            .map_err(|e| anyhow::anyhow!("write id: {e}"))?;
        send.write_all(&payload)
            .await
            .map_err(|e| anyhow::anyhow!("write payload: {e}"))?;
        send.finish().map_err(|e| anyhow::anyhow!("finish: {e}"))?;

        let stream = async_stream::try_stream! {
            loop {
                let mut len_buf = [0u8; 4];
                if recv.read_exact(&mut len_buf).await.is_err() {
                    break;
                }
                let len = u32::from_be_bytes(len_buf) as usize;
                if len > MAX_MSG_BYTES {
                    Err(anyhow::anyhow!("forward stream frame too large: {}", len))?;
                }
                let mut frame = vec![0u8; len];
                recv.read_exact(&mut frame)
                    .await
                    .map_err(|e| anyhow::anyhow!("read stream frame: {e}"))?;
                yield frame;
            }
        };
        Ok(Box::pin(stream))
    }

    /// Observer side of the live camera relay. Opens a bi-stream to the owner
    /// node, sends a `CameraStreamSubscribePayload`, and returns a stream of raw
    /// frame bytes (each item is one CBOR `CameraStreamFrame` body - the caller
    /// decodes it). Mirrors `forward_stream_request` but with the camera relay
    /// discriminator. Trust-gated like every outbound bi-stream.
    pub async fn camera_stream_request(
        &self,
        owner_node_id: &str,
        camera_id: &str,
        org_id: &str,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<Vec<u8>>> + Send>>> {
        if !self.security.is_trusted(owner_node_id) {
            return Err(anyhow::anyhow!(
                "camera stream relay refused: peer '{}' is not trusted",
                owner_node_id
            ));
        }
        let payload = tentaflow_protocol::cbor::encode(
            &tentaflow_protocol::mesh::CameraStreamSubscribePayload {
                camera_id: camera_id.to_string(),
                org_id: org_id.to_string(),
            },
        )
        .map_err(|e| anyhow::anyhow!("encode camera subscribe: {e}"))?;

        let connection = self
            .connections
            .get(owner_node_id)
            .ok_or_else(|| anyhow::anyhow!("brak połączenia z {}", owner_node_id))?
            .connection
            .clone();

        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| anyhow::anyhow!("open_bi: {e}"))?;
        send.write_all(&[tentaflow_protocol::mesh::MESH_MSG_CAMERA_STREAM_SUBSCRIBE])
            .await
            .map_err(|e| anyhow::anyhow!("write disc: {e}"))?;
        // Request id is informational here (no per-request correlation on the
        // relay); use the camera id so owner-side logs are diagnosable.
        let id_bytes = camera_id.as_bytes();
        send.write_all(&(id_bytes.len() as u32).to_be_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("write id_len: {e}"))?;
        send.write_all(id_bytes)
            .await
            .map_err(|e| anyhow::anyhow!("write id: {e}"))?;
        send.write_all(&payload)
            .await
            .map_err(|e| anyhow::anyhow!("write payload: {e}"))?;
        send.finish().map_err(|e| anyhow::anyhow!("finish: {e}"))?;

        let stream = async_stream::try_stream! {
            loop {
                let mut len_buf = [0u8; 4];
                if recv.read_exact(&mut len_buf).await.is_err() {
                    break;
                }
                let len = u32::from_be_bytes(len_buf) as usize;
                if len > MAX_MSG_BYTES {
                    Err(anyhow::anyhow!("camera relay frame too large: {}", len))?;
                }
                let mut frame = vec![0u8; len];
                recv.read_exact(&mut frame)
                    .await
                    .map_err(|e| anyhow::anyhow!("read relay frame: {e}"))?;
                yield frame;
            }
        };
        Ok(Box::pin(stream))
    }

    /// Observer side of the live LiDAR relay. Opens a bi-stream to the owner node,
    /// sends a `LidarStreamSubscribePayload`, and returns a stream of raw frame
    /// bytes (each item is one CBOR `LidarStreamFrame` body - the caller decodes
    /// it). Mirrors `camera_stream_request` with the LiDAR relay discriminator.
    /// Trust-gated like every outbound bi-stream.
    pub async fn lidar_stream_request(
        &self,
        owner_node_id: &str,
        robot_id: &str,
        org_id: &str,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<Vec<u8>>> + Send>>> {
        if !self.security.is_trusted(owner_node_id) {
            return Err(anyhow::anyhow!(
                "lidar stream relay refused: peer '{}' is not trusted",
                owner_node_id
            ));
        }
        let payload = tentaflow_protocol::cbor::encode(
            &tentaflow_protocol::mesh::LidarStreamSubscribePayload {
                robot_id: robot_id.to_string(),
                org_id: org_id.to_string(),
            },
        )
        .map_err(|e| anyhow::anyhow!("encode lidar subscribe: {e}"))?;

        let connection = self
            .connections
            .get(owner_node_id)
            .ok_or_else(|| anyhow::anyhow!("brak połączenia z {}", owner_node_id))?
            .connection
            .clone();

        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| anyhow::anyhow!("open_bi: {e}"))?;
        send.write_all(&[tentaflow_protocol::mesh::MESH_MSG_LIDAR_STREAM_SUBSCRIBE])
            .await
            .map_err(|e| anyhow::anyhow!("write disc: {e}"))?;
        // Request id is informational here (no per-request correlation on the
        // relay); use the robot id so owner-side logs are diagnosable.
        let id_bytes = robot_id.as_bytes();
        send.write_all(&(id_bytes.len() as u32).to_be_bytes())
            .await
            .map_err(|e| anyhow::anyhow!("write id_len: {e}"))?;
        send.write_all(id_bytes)
            .await
            .map_err(|e| anyhow::anyhow!("write id: {e}"))?;
        send.write_all(&payload)
            .await
            .map_err(|e| anyhow::anyhow!("write payload: {e}"))?;
        send.finish().map_err(|e| anyhow::anyhow!("finish: {e}"))?;

        let stream = async_stream::try_stream! {
            loop {
                let mut len_buf = [0u8; 4];
                if recv.read_exact(&mut len_buf).await.is_err() {
                    break;
                }
                let len = u32::from_be_bytes(len_buf) as usize;
                if len > MAX_MSG_BYTES {
                    Err(anyhow::anyhow!("lidar relay frame too large: {}", len))?;
                }
                let mut frame = vec![0u8; len];
                recv.read_exact(&mut frame)
                    .await
                    .map_err(|e| anyhow::anyhow!("read relay frame: {e}"))?;
                yield frame;
            }
        };
        Ok(Box::pin(stream))
    }

    /// Zwraca snapshot EndpointId wszystkich znanych polaczonych peerow.
    pub async fn connected_peer_ids(&self) -> Vec<String> {
        self.connected_peers().await
    }

    /// Ustawia callback dla incoming forward requestow.
    pub async fn set_forward_handler(&self, handler: ForwardHandler) {
        *self.forward_handler.write().await = Some(handler);
    }

    pub async fn set_forward_stream_handler(&self, handler: ForwardStreamHandler) {
        *self.forward_stream_handler.write().await = Some(handler);
    }

    /// Installs the owner-side handler for live camera relay bi-streams. Carries
    /// a camera subscribe payload and writes frames into a BOUNDED channel so a
    /// slow observer back-pressures the StreamHub drain instead of buffering
    /// without limit (`CameraStreamHandler`).
    pub async fn set_camera_stream_handler(&self, handler: CameraStreamHandler) {
        *self.camera_stream_handler.write().await = Some(handler);
    }

    /// Installs the owner-side handler for live LiDAR relay bi-streams. Same
    /// bounded-channel back-pressure contract as `set_camera_stream_handler`
    /// (`LidarStreamHandler`).
    pub async fn set_lidar_stream_handler(&self, handler: LidarStreamHandler) {
        *self.lidar_stream_handler.write().await = Some(handler);
    }

    /// M2 (PLAN-M2 §1d): installs the owner-side handler for accepted
    /// `ALPN_BUS` connections (`bus::replication::init`, called after mesh
    /// startup). Until this is called, every `ALPN_BUS` accept is closed
    /// with `b"bus-disabled"` - see `handle_incoming`'s `ALPN_BUS` arm.
    pub async fn set_bus_accept_handler(&self, handler: BusAcceptHandler) {
        *self.bus_accept_handler.write().await = Some(handler);
    }

    /// Pobiera RTT do peera w mikrosekundach. iroh udostepnia `remote_info`
    /// z metrykami RTT; na razie zwracamy None bo API `RemoteInfo` jest
    /// internal i bedzie wpiete po stabilizacji iroh 0.99+.
    pub async fn get_peer_rtt_us(&self, _peer_id: &str) -> Option<u64> {
        None
    }

    /// Wysyla komende typu `MeshCommandType` do peera (sync fire-and-forget).
    /// Zwraca CommandResponse otrzymany od peera po zakonczeniu.
    pub async fn send_command(
        self: &Arc<Self>,
        target_node_id: &str,
        command: tentaflow_protocol::mesh::MeshCommandType,
    ) -> Result<crate::mesh::command_executor::CommandResponse> {
        let command_id = format!(
            "cmd-{}-{}",
            self.node_id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        #[derive(serde::Serialize)]
        struct RequestEnvelope {
            command_id: String,
            sender_node_id: String,
            command: tentaflow_protocol::mesh::MeshCommandType,
        }
        let envelope = RequestEnvelope {
            command_id: command_id.clone(),
            sender_node_id: self.node_id(),
            command,
        };
        let data = crate::mesh::cbor::encode(&envelope)
            .map_err(|e| anyhow::anyhow!("encode command: {e}"))?;
        self.send_command_and_wait_bytes(target_node_id, command_id, data, Duration::from_secs(600))
            .await
            .map(|r| crate::mesh::command_executor::CommandResponse {
                ok: r.ok,
                payload: r.payload,
                error: r.error,
                restarted: r.restarted,
            })
    }

    /// Wysyla komende `MeshCommandType` i czeka na odpowiedz przez `timeout_secs`.
    pub async fn send_command_and_wait(
        &self,
        target_node_id: &str,
        command: tentaflow_protocol::mesh::MeshCommandType,
        timeout_secs: u64,
    ) -> Result<CommandWaitResponse> {
        let command_id = format!(
            "cmd-{}-{}",
            self.node_id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        #[derive(serde::Serialize)]
        struct RequestEnvelope {
            command_id: String,
            sender_node_id: String,
            command: tentaflow_protocol::mesh::MeshCommandType,
        }
        let envelope = RequestEnvelope {
            command_id: command_id.clone(),
            sender_node_id: self.node_id(),
            command,
        };
        let data = crate::mesh::cbor::encode(&envelope)
            .map_err(|e| anyhow::anyhow!("encode command: {e}"))?;
        self.send_command_and_wait_bytes(
            target_node_id,
            command_id,
            data,
            Duration::from_secs(timeout_secs),
        )
        .await
    }

    async fn send_command_and_wait_bytes(
        &self,
        target_node_id: &str,
        command_id: String,
        data: Vec<u8>,
        timeout: Duration,
    ) -> Result<CommandWaitResponse> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.command_waiters.insert(command_id.clone(), tx);

        // If the send fails the waiter would otherwise leak until the
        // explicit removals below in the timeout/drop arms - but those
        // only run after the `?` returns. Clear the waiter on send error.
        if let Err(e) = self
            .send_ufp2_to_peer(
                target_node_id,
                tentaflow_protocol::mesh::MESH_MSG_COMMAND,
                &data,
            )
            .await
        {
            self.command_waiters.remove(&command_id);
            return Err(e);
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => {
                self.command_waiters.remove(&command_id);
                anyhow::bail!("command waiter dropped before response")
            }
            Err(_) => {
                self.command_waiters.remove(&command_id);
                anyhow::bail!("command {} timed out", command_id)
            }
        }
    }

    /// Rozwiazuje oczekujacego waiter gdy nadejdzie CommandResponse z typed payloadem.
    pub async fn resolve_command_waiter(
        &self,
        command_id: &str,
        ok: bool,
        payload: tentaflow_protocol::mesh::MeshCommandResponsePayload,
        error: Option<String>,
        error_code: Option<String>,
        restarted: Option<bool>,
    ) -> bool {
        if let Some((_, tx)) = self.command_waiters.remove(command_id) {
            let _ = tx.send(CommandWaitResponse {
                command_id: command_id.to_string(),
                ok,
                payload,
                error,
                error_code,
                restarted,
            });
            true
        } else {
            false
        }
    }

    /// Obsluzyc komende otrzymana od peera - dekoduje envelope CBOR, deleguje do
    /// `MeshCommandExecutor` (z weryfikacja trust), serializuje wynik i odsyla
    /// peerowi przez `MESH_MSG_COMMAND_RESPONSE`. Wire format jest symetryczny
    /// z `send_command`/`send_command_and_wait`.
    /// Answers a command at once with "busy", without running it: the node
    /// has no slot for it (`mesh::command_tasks`). The sender's wait ends with
    /// an error instead of its timeout.
    pub async fn respond_command_busy(&self, from_node_id: &str, data: &[u8]) {
        #[derive(serde::Deserialize)]
        struct CommandId {
            command_id: String,
        }
        #[derive(serde::Serialize)]
        struct Busy<'a> {
            command_id: &'a str,
            ok: bool,
            payload: tentaflow_protocol::mesh::MeshCommandResponsePayload,
            error: &'a str,
            error_code: &'a str,
        }
        // The event comes from a trusted peer, but trust may have been
        // withdrawn since: nothing is written to a peer that lost it.
        if !self.security.is_trusted(from_node_id) {
            return;
        }
        let Ok(CommandId { command_id }) = crate::mesh::cbor::decode(data) else {
            return;
        };
        let reply = Busy {
            command_id: &command_id,
            ok: false,
            payload: tentaflow_protocol::mesh::MeshCommandResponsePayload::Empty,
            error: "busy: too many commands in flight",
            error_code: crate::mesh::command_tasks::BUSY_ERROR_CODE,
        };
        if let Ok(bytes) = crate::mesh::cbor::encode(&reply) {
            let _ = self
                .send_ufp2_to_peer(
                    from_node_id,
                    tentaflow_protocol::mesh::MESH_MSG_COMMAND_RESPONSE,
                    &bytes,
                )
                .await;
        }
    }

    /// `cancel` fires when the sender loses trust: a command not yet started
    /// is dropped, and the reply of a running one is withheld. The execution
    /// itself is bounded by `command_tasks::COMMAND_TIMEOUT`; the reply write
    /// is never cut short, so no stream is left half written.
    pub async fn handle_command_received(
        &self,
        from_node_id: &str,
        data: &[u8],
        cancel: &tokio_util::sync::CancellationToken,
    ) {
        #[derive(serde::Deserialize)]
        struct RequestEnvelope {
            command_id: String,
            #[serde(default)]
            sender_node_id: String,
            command: tentaflow_protocol::mesh::MeshCommandType,
        }

        #[derive(serde::Serialize)]
        struct ResponseEnvelope<'a> {
            command_id: &'a str,
            ok: bool,
            payload: &'a tentaflow_protocol::mesh::MeshCommandResponsePayload,
            #[serde(skip_serializing_if = "Option::is_none")]
            error: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            restarted: Option<bool>,
        }

        let envelope: RequestEnvelope = match crate::mesh::cbor::decode(data) {
            Ok(e) => e,
            Err(e) => {
                warn!(from = %from_node_id, "Niepoprawny envelope MeshCommand: {}", e);
                return;
            }
        };

        // Bierzemy tozsamosc nadawcy z transportu (iroh EndpointId), nie z pola
        // w envelope - pole serwuje tylko jako audit hint, gdyby ktos podszywal
        // sie w envelope to i tak `is_trusted` sprawdzi prawdziwy `from_node_id`.
        let _ = envelope.sender_node_id;

        let executor = match self.command_executor.read().await.clone() {
            Some(e) => e,
            None => {
                warn!(
                    from = %from_node_id,
                    cmd = %envelope.command_id,
                    "MeshCommand odebrana zanim wstrzyknieto executor - odsylam blad"
                );
                let resp = ResponseEnvelope {
                    command_id: &envelope.command_id,
                    ok: false,
                    payload: &tentaflow_protocol::mesh::MeshCommandResponsePayload::Empty,
                    error: Some("command executor not configured"),
                    restarted: None,
                };
                if let Ok(bytes) = crate::mesh::cbor::encode(&resp) {
                    let _ = self
                        .send_ufp2_to_peer(
                            from_node_id,
                            tentaflow_protocol::mesh::MESH_MSG_COMMAND_RESPONSE,
                            &bytes,
                        )
                        .await;
                }
                return;
            }
        };

        if cancel.is_cancelled() {
            return;
        }
        let limit = crate::mesh::command_tasks::command_timeout(&envelope.command);
        // Stopped, not just unanswered, when the sender loses trust: the
        // command may be a model transfer that would otherwise run on for
        // hours for a peer that is no longer allowed.
        let Ok(bounded) = crate::mesh::command_tasks::run_bounded_unless_cancelled(
            limit,
            cancel,
            executor.execute(from_node_id, envelope.command),
        )
        .await
        else {
            return;
        };
        let Some(response) = bounded else {
            warn!(
                from = %from_node_id,
                cmd = %envelope.command_id,
                "MeshCommand przekroczyla limit czasu - odsylam blad"
            );
            let resp = ResponseEnvelope {
                command_id: &envelope.command_id,
                ok: false,
                payload: &tentaflow_protocol::mesh::MeshCommandResponsePayload::Empty,
                error: Some("command timed out"),
                restarted: None,
            };
            if let Ok(bytes) = crate::mesh::cbor::encode(&resp) {
                let _ = self
                    .send_ufp2_to_peer(
                        from_node_id,
                        tentaflow_protocol::mesh::MESH_MSG_COMMAND_RESPONSE,
                        &bytes,
                    )
                    .await;
            }
            return;
        };
        if cancel.is_cancelled() {
            return;
        }
        let resp_envelope = ResponseEnvelope {
            command_id: &envelope.command_id,
            ok: response.ok,
            payload: &response.payload,
            error: response.error.as_deref(),
            restarted: response.restarted,
        };
        match crate::mesh::cbor::encode(&resp_envelope) {
            Ok(bytes) => {
                if let Err(e) = self
                    .send_ufp2_to_peer(
                        from_node_id,
                        tentaflow_protocol::mesh::MESH_MSG_COMMAND_RESPONSE,
                        &bytes,
                    )
                    .await
                {
                    warn!(
                        to = %from_node_id,
                        cmd = %envelope.command_id,
                        "Nie udalo sie odeslac MeshCommandResponse: {}", e
                    );
                }
            }
            Err(e) => {
                warn!(
                    cmd = %envelope.command_id,
                    "Nie udalo sie zserializowac MeshCommandResponse: {}", e
                );
            }
        }
    }

    /// Obsluzyc odpowiedz na komende otrzymana od peera.
    pub async fn handle_command_response_received(&self, _from_node_id: &str, data: &[u8]) {
        // Wire format: CBOR envelope { command_id, ok, payload, error? } gdzie
        // `payload` to serde-zserializowany MeshCommandResponsePayload.
        #[derive(serde::Deserialize)]
        struct ResponseEnvelope {
            command_id: String,
            ok: bool,
            payload: tentaflow_protocol::mesh::MeshCommandResponsePayload,
            #[serde(default)]
            error: Option<String>,
            #[serde(default)]
            error_code: Option<String>,
            #[serde(default)]
            restarted: Option<bool>,
        }
        if let Ok(env) = crate::mesh::cbor::decode::<ResponseEnvelope>(data) {
            if !env.command_id.is_empty() {
                self.resolve_command_waiter(
                    &env.command_id,
                    env.ok,
                    env.payload,
                    env.error,
                    env.error_code,
                    env.restarted,
                )
                .await;
            }
        }
    }
}

/// Kopia referencji uzywana w spawned tasks - bez `Arc<Self>` aby unikac cyklu.
#[derive(Clone)]
struct IrohMeshManagerRef {
    connections: Arc<DashMap<String, ActiveConnection>>,
    event_tx: broadcast::Sender<IrohMeshEvent>,
    security: Arc<MeshSecurity>,
    replay_guard: Arc<crate::mesh::replay::MeshReplayGuard>,
    forward_handler: Arc<AsyncRwLock<Option<ForwardHandler>>>,
    forward_stream_handler: Arc<AsyncRwLock<Option<ForwardStreamHandler>>>,
    camera_stream_handler: Arc<AsyncRwLock<Option<CameraStreamHandler>>>,
    lidar_stream_handler: Arc<AsyncRwLock<Option<LidarStreamHandler>>>,
}

impl IrohMeshManagerRef {
    async fn handle_mesh_bi(
        &self,
        remote_hex: String,
        mut send: iroh::endpoint::SendStream,
        mut recv: iroh::endpoint::RecvStream,
    ) -> Result<(), IrohStreamError> {
        let mut disc = [0u8; 1];
        recv.read_exact(&mut disc)
            .await
            .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
        if !self.security.is_trusted(&remote_hex) {
            tracing::debug!(
                target: "mesh::gate",
                peer = %remote_hex,
                frame_type = format!("0x{:02X}", disc[0]),
                "iroh_mesh: rejected bidi frame from untrusted peer"
            );
            return Ok(());
        }

        let payload = read_forward_payload(&mut recv).await?;
        match disc[0] {
            x if x == tentaflow_protocol::mesh::MESH_MSG_FORWARD_REQ => {
                let handler = self.forward_handler.read().await.clone();
                let Some(handler) = handler else {
                    return Ok(());
                };
                let response = handler(payload).await;
                send.write_all(&response)
                    .await
                    .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                send.finish()
                    .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
            }
            x if x == tentaflow_protocol::mesh::MESH_MSG_FORWARD_STREAM_REQ => {
                let handler = self.forward_stream_handler.read().await.clone();
                let Some(handler) = handler else {
                    return Ok(());
                };
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                let task = tokio::spawn(handler(payload, tx));
                while let Some(frame) = rx.recv().await {
                    if frame.len() > MAX_MSG_BYTES {
                        return Err(IrohStreamError::FrameTooLarge(frame.len()));
                    }
                    send.write_all(&(frame.len() as u32).to_be_bytes())
                        .await
                        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                    send.write_all(&frame)
                        .await
                        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                }
                let _ = task.await;
                send.finish()
                    .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
            }
            x if x == tentaflow_protocol::mesh::MESH_MSG_CAMERA_STREAM_SUBSCRIBE => {
                let handler = self.camera_stream_handler.read().await.clone();
                let Some(handler) = handler else {
                    return Ok(());
                };
                // Owner side: the handler subscribes to the local StreamHub and
                // emits already-CBOR-encoded `CameraStreamFrame` blobs on a
                // BOUNDED channel. A slow observer back-pressures the handler's
                // broadcast drain (which then drops the subscription rather than
                // buffering forever) instead of growing this process's memory.
                // QUIC flow-control on `write_all` provides the on-wire bound.
                //
                // The handler task is wrapped in an abort-on-drop guard: any
                // early return below (write error, frame too large, observer
                // close) drops the guard, aborts the task, and drops `rx` - so
                // the handler can never sit in `recv().await` holding a dead
                // StreamHub subscription after the QUIC write half is gone.
                let (tx, mut rx) = mpsc::channel::<Vec<u8>>(CAMERA_RELAY_CHANNEL_CAPACITY);
                let task = AbortOnDrop(tokio::spawn(handler(payload, tx)));
                while let Some(frame) = rx.recv().await {
                    if frame.len() > MAX_MSG_BYTES {
                        return Err(IrohStreamError::FrameTooLarge(frame.len()));
                    }
                    send.write_all(&(frame.len() as u32).to_be_bytes())
                        .await
                        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                    send.write_all(&frame)
                        .await
                        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                }
                // Channel closed: the handler finished (source closed / observer
                // gone). The guard's Drop aborts the (already-finished) task.
                drop(task);
                send.finish()
                    .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
            }
            x if x == tentaflow_protocol::mesh::MESH_MSG_LIDAR_STREAM_SUBSCRIBE => {
                let handler = self.lidar_stream_handler.read().await.clone();
                let Some(handler) = handler else {
                    return Ok(());
                };
                // Owner side: same bounded-channel / abort-on-drop contract as the
                // camera relay arm above. The handler subscribes to the local
                // StreamHub and emits already-CBOR-encoded `LidarStreamFrame` blobs
                // on a BOUNDED channel; a slow observer back-pressures the handler's
                // broadcast drain (which drops the subscription rather than
                // buffering) and QUIC flow-control on `write_all` bounds the wire.
                let (tx, mut rx) = mpsc::channel::<Vec<u8>>(CAMERA_RELAY_CHANNEL_CAPACITY);
                let task = AbortOnDrop(tokio::spawn(handler(payload, tx)));
                while let Some(frame) = rx.recv().await {
                    if frame.len() > MAX_MSG_BYTES {
                        return Err(IrohStreamError::FrameTooLarge(frame.len()));
                    }
                    send.write_all(&(frame.len() as u32).to_be_bytes())
                        .await
                        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                    send.write_all(&frame)
                        .await
                        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
                }
                drop(task);
                send.finish()
                    .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
            }
            other => {
                warn!(
                    peer = %remote_hex,
                    "iroh_mesh: nieznany bidi discriminant 0x{:02X}",
                    other
                );
            }
        }
        Ok(())
    }

    /// Records the incarnation a `Hello` or heartbeat body announced on
    /// session `connection_id`. A body that does not decode, or carries none,
    /// leaves it unknown; one that arrives after the session was replaced is
    /// not the replacement's to claim.
    fn note_session_incarnation(&self, remote_hex: &str, connection_id: u64, body: &[u8]) {
        let Ok(announced) = crate::mesh::cbor::decode::<AnnouncedIncarnation>(body) else {
            return;
        };
        if let Some(active) = self.connections.get(remote_hex) {
            if active.id == connection_id {
                if announced.incarnation == 0 {
                    active.incarnation_absent.store(true, Ordering::SeqCst);
                } else {
                    active
                        .peer_incarnation
                        .store(announced.incarnation, Ordering::SeqCst);
                }
            }
        }
    }

    /// `note_session_incarnation` for the heartbeat that flows every 500 ms on
    /// every session: the body is decoded only while the session's incarnation
    /// is unknown, so a session that came to be without a `Hello` (it replaced
    /// another silently, or won a tie-break) learns it from the next
    /// heartbeat, and one that knows it pays nothing. A session whose peer
    /// announced none (an older build) is decoded once and not again.
    fn note_session_incarnation_if_unknown(
        &self,
        remote_hex: &str,
        connection_id: u64,
        body: &[u8],
    ) {
        let unknown = self.connections.get(remote_hex).is_some_and(|active| {
            active.id == connection_id
                && active.peer_incarnation.load(Ordering::SeqCst) == 0
                && !active.incarnation_absent.load(Ordering::SeqCst)
        });
        if unknown {
            self.note_session_incarnation(remote_hex, connection_id, body);
        }
    }

    /// Records that the peer opened a stream on connection `connection_id`.
    fn note_rx(&self, remote_hex: &str, connection_id: u64) {
        if let Some(active) = self.connections.get(remote_hex) {
            if active.id == connection_id {
                *active.last_rx.lock() = Instant::now();
            }
        }
    }

    async fn handle_mesh_connection(
        &self,
        remote_hex: String,
        connection: Connection,
        connection_id: u64,
    ) {
        let close_reason: Option<String>;
        loop {
            tokio::select! {
                uni = connection.accept_uni() => {
                    let recv = match uni {
                        Ok(r) => r,
                        Err(e) => {
                            close_reason = Some(format!("{e}"));
                            break;
                        }
                    };
                    self.note_rx(&remote_hex, connection_id);
                    let me = self.clone();
                    let rhex = remote_hex.clone();
                    tokio::spawn(async move {
                        if let Err(e) = me.handle_mesh_uni(rhex, connection_id, recv).await {
                            debug!("mesh uni handler blad: {}", e);
                        }
                    });
                }
                bi = connection.accept_bi() => {
                    let (send, recv) = match bi {
                        Ok(pair) => pair,
                        Err(e) => {
                            close_reason = Some(format!("{e}"));
                            break;
                        }
                    };
                    self.note_rx(&remote_hex, connection_id);
                    let me = self.clone();
                    let rhex = remote_hex.clone();
                    tokio::spawn(async move {
                        if let Err(e) = me.handle_mesh_bi(rhex, send, recv).await {
                            debug!("mesh bi handler blad: {}", e);
                        }
                    });
                }
            }
        }
        // Connection wymarl. Mapowanie usuwamy WYLACZNIE jesli nadal
        // wskazuje na nasz connection_id - gdy nowsze polaczenie
        // (tie-break / reconnect) juz przebilo nasz wpis, zostawiamy
        // jego stan w spokoju. Nie wysylamy wtedy PeerDisconnected, zeby
        // pipeline nie zerowal heartbeat livenessu zywego polaczenia.
        // One atomic step: a check and a removal apart would race with
        // `drop_dead_session` (a second `PeerDisconnected`) and could take out
        // the entry of a session registered in between.
        let was_current = self
            .connections
            .remove_if(&remote_hex, |_, active| active.id == connection_id)
            .is_some();
        let reason = close_reason.as_deref().unwrap_or("stream closed");
        if was_current {
            // DIAGNOSTYKA (mesh::pathdiag) - best-effort snapshot stanu sciezki
            // TUZ przed smiercia polaczenia. `connection` nadal w scope; po
            // bledzie accept_* paths() zwraca ostatni znany stan (akceptowalne).
            // Do usuniecia po debugu niestabilnosci QUIC.
            let close_snap = connection_snapshot_from_connection(&connection);
            let close_paths = close_snap
                .paths
                .iter()
                .map(|p| format!("{}@{} selected={}", p.transport, p.address, p.selected))
                .collect::<Vec<_>>()
                .join(" | ");
            info!(
                target: "mesh::pathdiag",
                peer = %remote_hex,
                reason,
                last_transport = %close_snap.transport,
                last_scope = ?close_snap.scope,
                paths = %close_paths,
                "iroh_mesh path diag: connection close snapshot"
            );
            info!(peer = %remote_hex, reason, "iroh_mesh: polaczenie zamkniete");
            if reason.contains("tie-break-loser") {
                let connections = Arc::clone(&self.connections);
                let event_tx = self.event_tx.clone();
                let peer_hex = remote_hex.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    if !connections.contains_key(&peer_hex) {
                        let _ =
                            event_tx.send(IrohMeshEvent::PeerDisconnected { node_id: peer_hex });
                    }
                });
            } else {
                let _ = self.event_tx.send(IrohMeshEvent::PeerDisconnected {
                    node_id: remote_hex,
                });
            }
        } else {
            debug!(
                peer = %remote_hex,
                reason,
                connection_id,
                "iroh_mesh: stary handler zakonczony - aktywne jest nowsze polaczenie, PeerDisconnected pominiety"
            );
        }
    }

    /// A peer whose clock drifts past the window has every guarded frame
    /// refused, which from the dashboard looks like a node ignoring commands.
    /// The audit row and the warning name the real cause; both are debounced
    /// per peer because the peer keeps sending.
    fn report_replay_rejection(
        &self,
        remote_hex: &str,
        frame_type: u8,
        envelope: &tentaflow_sdk_spec::protocol::frame::envelope::Envelope,
        rejection: crate::mesh::replay::ReplayRejection,
    ) {
        if !self.replay_guard.should_report(&envelope.source.id) {
            return;
        }
        let now_ms = crate::mesh::proto_conv::now_unix_ms();
        tracing::warn!(
            target: "mesh::replay",
            peer = %remote_hex,
            frame_type = format!("0x{:02X}", frame_type),
            reason = rejection.as_str(),
            frame_created_at_ms = envelope.created_at_ms,
            local_now_ms = now_ms,
            "iroh_mesh: refused a state-changing frame; if the reason is clock_skew, the clocks of the two nodes differ by more than 120 s"
        );
        let details = serde_json::json!({
            "peer": remote_hex,
            "frame_type": format!("0x{:02X}", frame_type),
            "reason": rejection.as_str(),
            "frame_created_at_ms": envelope.created_at_ms,
            "local_now_ms": now_ms,
        })
        .to_string();
        let _ = crate::db::repository::log_audit(
            &self.security.db,
            None,
            None,
            "mesh.frame_replay_rejected",
            None,
            Some(&details),
            None,
            Some(remote_hex),
        );
    }

    async fn handle_mesh_uni(
        &self,
        remote_hex: String,
        connection_id: u64,
        mut recv: iroh::endpoint::RecvStream,
    ) -> Result<(), IrohStreamError> {
        let mut first = [0u8; 1];
        recv.read_exact(&mut first)
            .await
            .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
        // The frame kind lives inside the signed envelope, so the read budget
        // is the only lever available before decoding: an untrusted peer may
        // only send pairing handshakes, which are tiny, and must not be able to
        // make us buffer and CBOR-decode a full-size message per stream.
        let read_limit = if self.security.is_trusted(&remote_hex) {
            MAX_MSG_BYTES
        } else {
            PRE_TRUST_MAX_MSG_BYTES
        };
        let tail = recv
            .read_to_end(read_limit)
            .await
            .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
        if tail.len() > MAX_MSG_BYTES {
            return Err(IrohStreamError::FrameTooLarge(tail.len()));
        }

        // UFP/2 receive: every unicast mesh frame is a signed UFP/2
        // envelope. `classify_inbound` reassembles the bytes, decodes
        // CBOR, runs the structural validator, verifies the Ed25519
        // signature, and binds envelope.source.id / destination.id to the
        // transport peer / local node so a trusted peer cannot relay or
        // replay another node's envelope. The legacy discriminator is
        // recovered from envelope.kind so the existing event dispatch
        // below routes by `frame_type` unchanged.
        let local_pubkey = self.security.verifying_key_bytes();
        let peer_pubkey_opt = parse_iroh_node_id_to_pubkey(&remote_hex);
        let (frame_type, payload, envelope) = if let Some(peer_pubkey) = peer_pubkey_opt {
            match crate::mesh::ufp2::classify_inbound(first[0], tail, peer_pubkey, local_pubkey) {
                Ok(crate::mesh::ufp2::InboundMeshFrame::Ufp2(decoded)) => {
                    (decoded.legacy_discriminator, decoded.body, decoded.envelope)
                }
                Err(e) => {
                    tracing::warn!(
                        target: "mesh::ufp2",
                        peer = %remote_hex,
                        error = %e,
                        "handle_mesh_uni: UFP/2 dispatch rejected incoming frame"
                    );
                    return Ok(());
                }
            }
        } else {
            tracing::warn!(
                target: "mesh::ufp2",
                peer = %remote_hex,
                "handle_mesh_uni: cannot parse iroh node id as Ed25519 pubkey, dropping frame"
            );
            return Ok(());
        };

        // Pre-trust whitelist: untrusted peers may only send pairing handshake
        // frames. Every other mesh frame is dropped before any application
        // state (peer_store, registry, command executor, ...) is touched.
        let trusted_now = self.security.is_trusted(&remote_hex);
        tracing::debug!(
            target: "mesh::gate",
            remote_hex = %remote_hex,
            frame_type = format!("0x{:02X}", frame_type),
            is_trusted = trusted_now,
            "frame received, gate check"
        );
        if !crate::mesh::frame_policy::is_pre_trust_frame(frame_type) && !trusted_now {
            tracing::debug!(
                target: "mesh::gate",
                peer = %remote_hex,
                frame_type = format!("0x{:02X}", frame_type),
                "iroh_mesh: rejected mesh frame from untrusted peer"
            );
            // Discovery noise (heartbeat, hello, node_info, known_peers, topology)
            // is dropped WITHOUT an audit row. An unpaired node keeps announcing
            // itself forever and we do not get to decide how often; auditing each
            // frame let one LAN neighbour write 1.1M rows - 98.5% of the whole
            // audit table - and grow the database to 6.3 GB. Anything else from
            // an untrusted peer is a real signal and is still recorded.
            if !crate::mesh::frame_policy::is_discovery_noise_frame(frame_type) {
                let details = format!(
                    "{{\"peer\":\"{}\",\"frame_type\":\"0x{:02X}\"}}",
                    remote_hex, frame_type
                );
                let _ = crate::db::repository::log_audit(
                    &self.security.db,
                    None,
                    None,
                    "mesh.frame_rejected",
                    None,
                    Some(&details),
                    None,
                    Some(&remote_hex),
                );
            }
            return Ok(());
        }

        // Runs after the trust gate so that only trusted peers can allocate a
        // per-source cache. Pairing frames are exempt: they arrive before
        // trust and are bound to a one-time PIN instead.
        if trusted_now && crate::mesh::frame_policy::is_replay_guarded_frame(frame_type) {
            let now_ms = crate::mesh::proto_conv::now_unix_ms();
            if let Err(rejection) = self.replay_guard.admit(&envelope, now_ms) {
                self.report_replay_rejection(&remote_hex, frame_type, &envelope, rejection);
                return Ok(());
            }
        }

        use tentaflow_protocol::mesh::*;
        let event = match frame_type {
            x if x == MESH_MSG_HEARTBEAT => {
                self.note_session_incarnation_if_unknown(&remote_hex, connection_id, &payload);
                IrohMeshEvent::HeartbeatReceived {
                    node_id: remote_hex,
                    heartbeat: payload,
                }
            }
            x if x == MESH_MSG_NODE_INFO => IrohMeshEvent::NodeInfoReceived {
                node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_HELLO => {
                self.note_session_incarnation(&remote_hex, connection_id, &payload);
                IrohMeshEvent::HelloReceived {
                    node_id: remote_hex,
                    data: payload,
                }
            }
            x if x == MESH_MSG_TOPOLOGY_ANNOUNCE => IrohMeshEvent::TopologyAnnounceReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_KNOWN_PEERS => IrohMeshEvent::KnownPeersReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_PAIRING_REQUEST => IrohMeshEvent::PairingRequestReceived {
                peer_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_PAIRING_CONFIRM => IrohMeshEvent::PairingConfirmReceived {
                peer_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_PAIRING_REJECT => IrohMeshEvent::PairingRejectReceived {
                peer_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_ROUTING_SYNC => IrohMeshEvent::RoutingSyncReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_MODEL_LIST => IrohMeshEvent::ModelListUpdate {
                node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_TRUSTED_KEYS_SYNC => {
                let parsed = crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::TrustedKeysSyncPayload,
                >(&payload);
                match parsed {
                    Ok(p) => IrohMeshEvent::TrustedKeysSyncReceived {
                        node_id: remote_hex,
                        keys: p
                            .keys
                            .into_iter()
                            .map(|e| (e.node_id, e.public_key_hex, e.approved_at))
                            .collect(),
                    },
                    Err(e) => {
                        warn!(peer = %remote_hex, "iroh_mesh: nie udalo sie zdekodowac TrustedKeysSync: {}", e);
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_HMAC_KEYS_SYNC => {
                let parsed = crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::HmacKeysSyncPayload,
                >(&payload);
                match parsed {
                    Ok(p) => IrohMeshEvent::HmacKeysSyncReceived {
                        node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(
                            peer = %remote_hex,
                            "iroh_mesh: failed to decode HmacKeysSync: {}",
                            e
                        );
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_SHARED_SECRETS_SYNC => {
                match crate::mesh::cbor::decode::<tentaflow_protocol::mesh::SharedSecretsSyncPayload>(
                    &payload,
                ) {
                    Ok(p) => IrohMeshEvent::SharedSecretsSyncReceived {
                        node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(peer = %remote_hex, "iroh_mesh: failed to decode SharedSecretsSync: {}", e);
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_PROVIDER_CREDENTIALS_SYNC => {
                match crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::ProviderCredentialsSyncPayload,
                >(&payload)
                {
                    Ok(p) => IrohMeshEvent::ProviderCredentialsSyncReceived {
                        node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(peer = %remote_hex, "iroh_mesh: failed to decode ProviderCredentialsSync: {}", e);
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_FRAME_PROXY_REQUEST => {
                let parsed = crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::FrameProxyRequestPayload,
                >(&payload);
                match parsed {
                    Ok(p) => IrohMeshEvent::FrameProxyRequestReceived {
                        from_node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(
                            peer = %remote_hex,
                            "iroh_mesh: failed to decode FrameProxyRequest: {}",
                            e
                        );
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_FRAME_PROXY_RESPONSE => {
                let parsed = crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::FrameProxyResponsePayload,
                >(&payload);
                match parsed {
                    Ok(p) => IrohMeshEvent::FrameProxyResponseReceived {
                        from_node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(
                            peer = %remote_hex,
                            "iroh_mesh: failed to decode FrameProxyResponse: {}",
                            e
                        );
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_STORAGE_PROXY_REQUEST => {
                let parsed = crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::StorageProxyRequestPayload,
                >(&payload);
                match parsed {
                    Ok(p) => IrohMeshEvent::StorageProxyRequestReceived {
                        from_node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(
                            peer = %remote_hex,
                            "iroh_mesh: failed to decode StorageProxyRequest: {}",
                            e
                        );
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_STORAGE_PROXY_RESPONSE => {
                let parsed = crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::StorageProxyResponsePayload,
                >(&payload);
                match parsed {
                    Ok(p) => IrohMeshEvent::StorageProxyResponseReceived {
                        from_node_id: remote_hex,
                        payload: p,
                    },
                    Err(e) => {
                        warn!(
                            peer = %remote_hex,
                            "iroh_mesh: failed to decode StorageProxyResponse: {}",
                            e
                        );
                        return Ok(());
                    }
                }
            }
            x if x == MESH_MSG_TRUST_REVOKED => {
                let revoked = match crate::mesh::cbor::decode::<
                    tentaflow_protocol::mesh::TrustRevokedPayload,
                >(&payload)
                {
                    Ok(p) => p,
                    Err(e) => {
                        warn!(peer = %remote_hex, "iroh_mesh: failed to decode TrustRevoked CBOR: {}", e);
                        return Ok(());
                    }
                };
                IrohMeshEvent::TrustRevokedReceived {
                    node_id: remote_hex,
                    revoked_node_id: revoked.revoked_node_id,
                    revoked_at: revoked.revoked_at,
                }
            }
            x if x == MESH_MSG_NODE_LEAVING => IrohMeshEvent::NodeLeavingReceived {
                node_id: remote_hex,
            },
            x if x == MESH_MSG_COMMAND => IrohMeshEvent::MeshCommandReceived {
                from_node_id: remote_hex,
                command: payload,
            },
            x if x == MESH_MSG_COMMAND_RESPONSE => IrohMeshEvent::MeshCommandResponseReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_DEPLOY_PROGRESS => IrohMeshEvent::MeshDeployProgressReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_LOG_CHUNK => IrohMeshEvent::MeshLogChunkReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SERVICES_GET => IrohMeshEvent::ServicesGetReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SERVICES_GET_RESPONSE => {
                IrohMeshEvent::ServicesGetResponseReceived {
                    from_node_id: remote_hex,
                    data: payload,
                }
            }
            x if x == MESH_MSG_SERVICES_ANNOUNCE => IrohMeshEvent::ServicesAnnounceReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SERVICES_UPDATE => IrohMeshEvent::ServicesUpdateReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_ROBOTS_ANNOUNCE => IrohMeshEvent::RobotsAnnounceReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_ROBOTS_GET => IrohMeshEvent::RobotsGetReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_ROBOTS_GET_RESPONSE => IrohMeshEvent::RobotsGetResponseReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_ROBOTS_UPDATE => IrohMeshEvent::RobotsUpdateReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SYNC_PUSH => IrohMeshEvent::SyncPushReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SYNC_ACK => IrohMeshEvent::SyncAckReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SYNC_PULL => IrohMeshEvent::SyncPullReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SYNC_PULL_RESPONSE => IrohMeshEvent::SyncPullResponseReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SYNC_SNAPSHOT_PULL => IrohMeshEvent::SyncSnapshotPullReceived {
                from_node_id: remote_hex,
                data: payload,
            },
            x if x == MESH_MSG_SYNC_SNAPSHOT_RESPONSE => {
                IrohMeshEvent::SyncSnapshotResponseReceived {
                    from_node_id: remote_hex,
                    data: payload,
                }
            }
            other => {
                warn!(
                    peer = %remote_hex,
                    "iroh_mesh: nieznany discriminant 0x{:02X}, payload {} bajtow",
                    other,
                    payload.len()
                );
                return Ok(());
            }
        };

        let _ = self.event_tx.send(event);
        Ok(())
    }
}

async fn read_forward_payload(
    recv: &mut iroh::endpoint::RecvStream,
) -> Result<Vec<u8>, IrohStreamError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
    let id_len = u32::from_be_bytes(len_buf) as usize;
    if id_len > 4096 {
        return Err(IrohStreamError::FrameTooLarge(id_len));
    }
    let mut id_buf = vec![0u8; id_len];
    recv.read_exact(&mut id_buf)
        .await
        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
    let payload = recv
        .read_to_end(MAX_MSG_BYTES)
        .await
        .map_err(|e| IrohStreamError::Io(format!("{e}")))?;
    if payload.len() > MAX_MSG_BYTES {
        return Err(IrohStreamError::FrameTooLarge(payload.len()));
    }
    Ok(payload)
}

/// Czyta dokładnie `buf.len()` bajtów odpowiedzi ze streamu z watchdogiem STALL:
/// każdy `read` ma świeży limit bezczynności i resetuje go po napłynięciu choć
/// jednego bajtu. Timeout = ZERO nowych bajtów przez okno (a nie „za wolno").
async fn read_reply_stall(
    recv: &mut iroh::endpoint::RecvStream,
    buf: &mut [u8],
    stall: std::time::Duration,
) -> Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        match tokio::time::timeout(stall, recv.read(&mut buf[got..])).await {
            Ok(Ok(Some(0))) | Ok(Ok(None)) => {
                anyhow::bail!(
                    "strumień odpowiedzi zamknięty przedwcześnie ({}/{} B)",
                    got,
                    buf.len()
                )
            }
            Ok(Ok(Some(k))) => got += k,
            Ok(Err(e)) => anyhow::bail!("read reply: {e}"),
            Err(_) => anyhow::bail!(
                "brak nowych bajtów odpowiedzi przez {}s - peer utknął",
                stall.as_secs()
            ),
        }
    }
    Ok(())
}

/// Funkcja pomocnicza wywolywana przez accept loop przy pairing ALPN. Separacja
/// od manager-a ulatwia testowanie.
async fn handler_accept_connection(
    handler: &PairingHandler,
    connection: Connection,
) -> Result<Option<PairingContactHints>> {
    let outcome = handler
        .accept_with_outcome(connection)
        .await
        .map_err(|e| anyhow::anyhow!("pairing accept: {e:?}"))?;
    Ok(outcome)
}

/// Parse an iroh node id (hex-encoded 32-byte Ed25519 public key) into the
/// raw byte form required by `NodeAddress::node` and UFP/2 signature scope.
/// Returns `None` on any decoding failure so callers can log + skip
/// without falling over.
fn parse_iroh_node_id_to_pubkey(node_id_hex: &str) -> Option<[u8; 32]> {
    let bytes = hex::decode(node_id_hex).ok()?;
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn build_secret_key_from_security(security: &MeshSecurity) -> Result<iroh::SecretKey> {
    // MeshSecurity trzyma signing_key Ed25519; iroh uzywa wlasnego
    // wrapera. Ed25519 secret key 32B wystarcza do obu.
    // Extract bytes via public API - aktualne MeshSecurity nie eksportuje
    // prywatnego klucza, wiec na razie wczytujemy z DB przez setting.
    let db = &security.db;
    let stored = crate::db::repository::get_setting(db, "node_private_key")
        .context("read node_private_key")?
        .ok_or_else(|| anyhow::anyhow!("brak node_private_key w settings"))?;
    let hex_str = security
        .settings_cipher_ref()
        .decrypt(&stored)
        .context("decrypt node_private_key")?;
    let bytes = hex::decode(&hex_str).context("hex decode node_private_key")?;
    let key_bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("klucz prywatny 32 bajty"))?;
    Ok(iroh::SecretKey::from_bytes(&key_bytes))
}

fn parse_endpoint_id(hex_str: &str) -> Result<EndpointId> {
    let bytes = hex::decode(hex_str).context("hex decode node_id")?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("node_id musi być 32 bajtami"))?;
    EndpointId::from_bytes(&arr).map_err(|e| anyhow::anyhow!("EndpointId: {e}"))
}

fn endpoint_addr_from_target(
    node_id_hex: &str,
    addr: Option<std::net::SocketAddr>,
) -> Result<EndpointAddr> {
    let endpoint_id = parse_endpoint_id(node_id_hex)?;
    let endpoint_addr = EndpointAddr::new(endpoint_id);
    Ok(match addr {
        Some(addr) if addr.port() != 0 && !addr.ip().is_unspecified() => {
            endpoint_addr.with_ip_addr(addr)
        }
        _ => endpoint_addr,
    })
}

/// IP endpoints a connection currently holds paths to. Relay paths are left
/// out on purpose: two connections to the same peer share the same relay URL
/// whether or not the peer restarted, so only the IP set says where the peer
/// actually is.
fn connection_ip_addrs(connection: &Connection) -> Vec<std::net::SocketAddr> {
    connection
        .paths()
        .into_iter()
        .filter_map(|path| match path.remote_addr() {
            TransportAddr::Ip(addr) => Some(*addr),
            _ => None,
        })
        .collect()
}

/// True when `new_conn` reaches the peer at addresses the stored `existing`
/// connection knows nothing about - the signature of a peer that restarted
/// onto a fresh port.
///
/// KNOWN GAP - relay-only sessions. The comparison needs IP paths on both
/// sides, and right after a relayed handshake `paths()` commonly holds only
/// the relay path, so this answers false and `register_connection` falls
/// through to the tie-break, which may close the peer's fresh connection as a
/// duplicate - the very outcome the move branch exists to prevent. The chaos
/// test does not surface it because it runs with `relay_url: None` and both
/// discovery mechanisms off, so only IP paths ever exist there.
///
/// Left as a gap on purpose rather than closed with a guess: the signal this
/// needs (the peer's addresses) genuinely is not in `paths()` for a relayed
/// session, and both ways of being wrong are expensive - a false negative
/// strands the peer, a false positive tears down healthy connections on every
/// simultaneous dial. Closing it wants a liveness probe of the stored
/// connection, or the remote's direct addresses from `Endpoint::remote_info`,
/// which is async and not reachable from here.
fn peer_moved_addresses(existing: &Connection, new_conn: &Connection) -> bool {
    let existing_addrs = connection_ip_addrs(existing);
    let new_addrs = connection_ip_addrs(new_conn);
    if existing_addrs.is_empty() || new_addrs.is_empty() {
        return false;
    }
    !new_addrs.iter().any(|addr| existing_addrs.contains(addr))
}

fn connection_snapshot_from_connection(connection: &Connection) -> ConnectionSnapshot {
    let mut relay_url = None;
    let mut selected_transport = String::from("unknown");
    let mut selected_scope = None;
    let mut selected_address = None;
    let paths: Vec<ConnectionPathSnapshot> = connection
        .paths()
        .into_iter()
        .map(|path| {
            let transport = transport_kind(path.remote_addr());
            let address = transport_addr_label(path.remote_addr());
            if path.is_selected() {
                selected_transport = transport.clone();
                selected_scope = transport_scope(path.remote_addr());
                selected_address = Some(address.clone());
                if let TransportAddr::Relay(url) = path.remote_addr() {
                    relay_url = Some(url.to_string());
                }
            } else if relay_url.is_none() {
                if let TransportAddr::Relay(url) = path.remote_addr() {
                    relay_url = Some(url.to_string());
                }
            }
            ConnectionPathSnapshot {
                transport,
                address,
                selected: path.is_selected(),
            }
        })
        .collect();

    ConnectionSnapshot {
        transport: selected_transport,
        scope: selected_scope,
        address: selected_address,
        relay_url,
        paths,
    }
}

fn transport_kind(addr: &TransportAddr) -> String {
    if addr.is_relay() {
        String::from("relay")
    } else if addr.is_ip() {
        String::from("p2p")
    } else if addr.is_custom() {
        String::from("custom")
    } else {
        String::from("unknown")
    }
}

fn transport_scope(addr: &TransportAddr) -> Option<String> {
    match addr {
        TransportAddr::Ip(addr) => Some(if is_private_socket_addr(addr) {
            String::from("lan")
        } else {
            String::from("wan")
        }),
        TransportAddr::Relay(_) => Some(String::from("wan")),
        TransportAddr::Custom(_) => None,
        _ => None,
    }
}

fn transport_addr_label(addr: &TransportAddr) -> String {
    match addr {
        TransportAddr::Ip(addr) => addr.to_string(),
        TransportAddr::Relay(url) => url.to_string(),
        TransportAddr::Custom(addr) => addr.to_string(),
        _ => addr.to_string(),
    }
}

fn is_transient_incoming_finalize_error(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.to_string().contains("finalize connection"))
}

fn is_private_socket_addr(addr: &std::net::SocketAddr) -> bool {
    match addr.ip() {
        std::net::IpAddr::V4(ip) => {
            ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_broadcast()
        }
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        endpoint_addr_from_target, is_private_socket_addr, transport_kind, transport_scope,
    };
    use iroh::TransportAddr;

    #[test]
    fn endpoint_addr_uses_manual_ip_when_provided() {
        let addr = endpoint_addr_from_target(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            Some("192.168.1.10:7777".parse().unwrap()),
        )
        .unwrap();
        let ips: Vec<_> = addr.ip_addrs().copied().collect();
        assert_eq!(
            ips,
            vec!["192.168.1.10:7777".parse::<std::net::SocketAddr>().unwrap()]
        );
    }

    #[test]
    fn endpoint_addr_ignores_unspecified_manual_addr() {
        let addr = endpoint_addr_from_target(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            Some("0.0.0.0:0".parse().unwrap()),
        )
        .unwrap();
        assert!(addr.ip_addrs().next().is_none());
    }

    #[test]
    fn transport_snapshot_helpers_classify_ip_scope() {
        let lan = TransportAddr::Ip("192.168.1.10:7777".parse().unwrap());
        let wan = TransportAddr::Ip("8.8.8.8:7777".parse().unwrap());
        let relay = TransportAddr::Relay("https://relay.example./".parse().unwrap());

        assert_eq!(transport_kind(&lan), "p2p");
        assert_eq!(transport_scope(&lan).as_deref(), Some("lan"));
        assert_eq!(transport_scope(&wan).as_deref(), Some("wan"));
        assert_eq!(transport_kind(&relay), "relay");
        assert_eq!(transport_scope(&relay).as_deref(), Some("wan"));
    }

    #[test]
    fn private_socket_addr_detects_ipv4_and_ipv6() {
        assert!(is_private_socket_addr(&"10.0.0.7:9000".parse().unwrap()));
        assert!(is_private_socket_addr(&"[fd00::1]:9000".parse().unwrap()));
        assert!(!is_private_socket_addr(&"1.1.1.1:9000".parse().unwrap()));
    }
}

// =============================================================================
// Testy tie-break dla `register_connection`.
//
// Testuja bezposrednio logike tie-break'u. Wymagaja prawdziwych obiektow
// `iroh::endpoint::Connection` - zero mockow. Setup:
//   1. Dwa prawdziwe `IrohEndpoint` bind'ed na loopback.
//   2. Dwa rownoczesne connect/accept daja cztery fizyczne `Connection`
//      (outgoing + incoming z perspektywy kazdej strony, ale na dwoch
//      oddzielnych fizycznych linkach QUIC).
//   3. `IrohMeshManager` z podmienionym `local_node_id` wymusza pozadana
//      relacje leksykograficzna i pozwala testowac kazdy branch tie-break'a.
// =============================================================================
#[cfg(test)]
mod tie_break_tests {
    use super::*;
    use crate::crypto::SettingsCipher;
    use crate::mesh::security::MeshSecurity;
    use iroh::endpoint::Connection;
    use std::time::Duration;

    /// In-memory DbPool z minimalnymi tabelami ktorych wymaga `MeshSecurity::new`.
    fn setup_test_db() -> crate::db::DbPool {
        let conn = rusqlite::Connection::open_in_memory().expect("open in-memory db");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE IF NOT EXISTS trusted_nodes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                node_id TEXT NOT NULL UNIQUE,
                public_key TEXT NOT NULL,
                hostname TEXT DEFAULT '',
                approved_by TEXT DEFAULT '',
                approved_at TEXT NOT NULL DEFAULT (datetime('now')),
                is_active INTEGER NOT NULL DEFAULT 1,
                last_addresses TEXT NOT NULL DEFAULT '',
                environment TEXT
            );
            CREATE TABLE IF NOT EXISTS pending_pairings (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                remote_node_id TEXT NOT NULL,
                pin_code TEXT NOT NULL,
                direction TEXT NOT NULL CHECK(direction IN ('outgoing','incoming')),
                expires_at TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE IF NOT EXISTS revoked_nodes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                node_id TEXT NOT NULL UNIQUE,
                revoked_by TEXT,
                revoked_at TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )
        .expect("create tables");
        Arc::new(crate::db::Db::from_connection(conn))
    }

    fn test_cipher() -> Arc<SettingsCipher> {
        Arc::new(SettingsCipher::new(&[0u8; 32]))
    }

    /// Buduje `IrohMeshManager` na loopback z wylaczonym discovery (mDNS/DHT),
    /// zeby test nie zalezal od srodowiska sieciowego.
    async fn make_manager() -> Arc<IrohMeshManager> {
        let db = setup_test_db();
        let security = Arc::new(MeshSecurity::new(db, test_cipher()).expect("security new"));
        let cfg = IrohMeshConfig {
            node_id: String::new(),
            bind_addr: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            relay_url: None,
            enable_lan_discovery: false,
            enable_dht_discovery: false,
            ..Default::default()
        };
        IrohMeshManager::new(cfg, security)
            .await
            .expect("manager new")
    }

    /// Asymetria dialowania: nizszy node_id dialuje od razu, wyzszy odracza
    /// (czeka na incoming). `node_id` to 64-hex; "0"*64 jest mniejszy od
    /// kazdego realnego self_hex, "f"*64 wiekszy - wiec test jest
    /// deterministyczny niezaleznie od losowego klucza endpointu.
    #[tokio::test]
    async fn should_proactively_dial_respects_asymmetry() {
        let mgr = make_manager().await;
        let peer_low = "0".repeat(64);
        assert!(
            !mgr.should_proactively_dial(&peer_low),
            "wyzszy node_id nie powinien dialowac od razu - czeka na incoming"
        );
        let peer_high = "f".repeat(64);
        assert!(
            mgr.should_proactively_dial(&peer_high),
            "nizszy node_id powinien dialowac proaktywnie"
        );
    }

    /// ROADMAP Z12, N6(c) delta-review regression: `pull_baseline_from_donor`
    /// (P1-4) must refuse a donor stamped with a DIFFERENT environment before
    /// it ever attempts to connect - the environment check runs before
    /// `load_trusted_contact_hints`/`endpoint.connect`, so this never touches
    /// the network.
    #[tokio::test]
    async fn pull_baseline_from_donor_rejects_cross_environment_donor() {
        let mgr = make_manager().await;
        let donor_node_id = "a".repeat(64);
        {
            let conn = mgr.security.db.write().expect("db write lock");
            conn.execute(
                "INSERT INTO trusted_nodes (node_id, public_key, environment) \
                 VALUES (?1, 'pub', 'test')",
                rusqlite::params![donor_node_id],
            )
            .expect("insert cross-environment donor");
        }

        let err = mgr
            .pull_baseline_from_donor(&donor_node_id, 0)
            .await
            .expect_err("cross-environment donor must be refused");
        assert!(
            format!("{err}").contains("cross-environment"),
            "expected cross-environment error, got: {err}"
        );
    }

    /// ROADMAP Z12, N6(c) delta-review regression: a donor with NO recorded
    /// environment (`NULL`, pre-Z12 trust row) must fail closed the same way
    /// - never treated as "same environment" by default.
    #[tokio::test]
    async fn pull_baseline_from_donor_rejects_unstamped_donor_environment() {
        let mgr = make_manager().await;
        let donor_node_id = "b".repeat(64);
        {
            let conn = mgr.security.db.write().expect("db write lock");
            conn.execute(
                "INSERT INTO trusted_nodes (node_id, public_key, environment) \
                 VALUES (?1, 'pub', NULL)",
                rusqlite::params![donor_node_id],
            )
            .expect("insert unstamped donor");
        }

        let err = mgr
            .pull_baseline_from_donor(&donor_node_id, 0)
            .await
            .expect_err("unstamped-environment donor must be refused");
        assert!(
            format!("{err}").contains("cross-environment"),
            "expected cross-environment error, got: {err}"
        );
    }

    /// Nawiazuje JEDNO fizyczne polaczenie QUIC: A dial do B (znany EndpointId).
    /// Zwraca `(conn_outgoing_na_A, conn_incoming_na_B)`. Obie wartosci to uchwyty
    /// do tego samego fizycznego linka z dwoch perspektyw.
    ///
    /// Z braku DNS/DHT w teście podajemy konkretny `SocketAddr` (loopback z
    /// `bound_sockets()`) zeby dial nie szedl przez discovery.
    async fn single_link(
        dialer: &IrohMeshManager,
        target: &IrohMeshManager,
    ) -> (Connection, Connection) {
        let target_id = target.endpoint.id();
        let sockets = target.endpoint.inner().bound_sockets();
        let direct_addr = sockets
            .into_iter()
            .find(|a| a.ip().is_loopback() || a.is_ipv4())
            .expect("target bound socket");
        let target_addr = EndpointAddr::new(target_id).with_ip_addr(direct_addr);
        let accept_ep = target.endpoint.inner().clone();

        // Accept task musi wystartowac przed connect, zeby handshake mial kto
        // zapiac po stronie target'a.
        let accept = tokio::spawn(async move {
            let incoming = accept_ep.accept().await.expect("incoming");
            let connecting = incoming.accept().expect("accept incoming");
            connecting.await.expect("finalize incoming")
        });

        let out = dialer
            .endpoint
            .connect(target_addr, ALPN_MESH)
            .await
            .expect("dial");
        let inc = accept.await.expect("accept task");
        (out, inc)
    }

    /// Ustawia `local_node_id` w managerze na wartosc ktora porownuje sie w
    /// zadany sposob z `peer_hex`. `self_smaller = true` → self < peer.
    fn force_relation(manager: &IrohMeshManager, peer_hex: &str, self_smaller: bool) {
        let forced = if self_smaller {
            // Klucz "0000..." jest zawsze mniejszy od peer_hex (peer_hex pochodzi
            // z losowego Ed25519 public key, statystycznie != same zera).
            assert!(peer_hex > "0", "peer_hex musi byc != pusty");
            "0".repeat(peer_hex.len())
        } else {
            // Klucz "ffff..." jest zawsze >= peer_hex.
            "f".repeat(peer_hex.len())
        };
        *manager.local_node_id.write() = forced;
    }

    /// Outgoing connection wygrywa gdy `self_id < peer_id`. W mapie
    /// powinien zostac wpis z direction=Outgoing, funkcja zwraca Some(id).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn register_outgoing_wins_when_self_id_smaller() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true);

        let (out, _inc) = single_link(&manager, &peer).await;
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.register_connection(peer_hex.clone(), out, ConnectionDirection::Outgoing),
        )
        .await
        .expect("register timeout");
        assert!(result.is_some(), "outgoing powinno wygrac");
        assert!(manager.is_connected(&peer_hex).await);
    }

    /// Outgoing connection przegrywa gdy `self_id > peer_id` (czyli to peer
    /// powinien byc dialerem) - mapa jest pusta, `None` zwracane.
    /// Uwaga: test sprawdza branch "pusta mapa + nowa jest losing direction" -
    /// w tej galezi kod i tak wpisuje connection (bo to pierwszy element),
    /// zwraca `Some(id)`. Walidacje przeprowadza nastepny test (podmien).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn register_first_outgoing_accepted_even_when_losing() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, false);

        let (out, _inc) = single_link(&manager, &peer).await;
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            manager.register_connection(peer_hex.clone(), out, ConnectionDirection::Outgoing),
        )
        .await
        .expect("register timeout");
        assert!(result.is_some(), "pierwszy wpis zawsze wchodzi do mapy");
    }

    /// Klucz sedna: gdy w mapie jest ZWYCIEZCA i przychodzi nowy connection
    /// przeciwnego kierunku ktory tez by wygral (bo `self` zmienil sie
    /// albo to powtorzony dial) - nowa i tak PRZEGRYWA zgodnie z reguala
    /// tie-break i dostaje `None`.
    ///
    /// Scenariusz: `self_id < peer_id` → outgoing to zwyciezca. Najpierw
    /// rejestrujemy incoming (pusta mapa - wchodzi), potem outgoing (powinno
    /// podmienic przegranego incoming; poprzednie connection zostaje
    /// zamkniete). Sprawdzamy ze mapa trzyma outgoing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn winning_direction_replaces_losing_in_map() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true); // self < peer → Outgoing wygrywa

        // Link 1: A → B (outgoing dla A)
        let (out_a, _inc_b) = single_link(&manager, &peer).await;
        // Link 2: B → A (incoming dla A)
        let (_out_b, inc_a) = single_link(&peer, &manager).await;

        // Najpierw probujemy zarejestrowac przegrywajacy incoming - wchodzi do
        // pustej mapy.
        let first = tokio::time::timeout(
            Duration::from_secs(10),
            manager.register_connection(
                peer_hex.clone(),
                inc_a.clone(),
                ConnectionDirection::Incoming,
            ),
        )
        .await
        .expect("register incoming timeout");
        assert!(first.is_some(), "pierwszy wpis wchodzi do mapy");

        // Potem rejestrujemy zwycieski outgoing - powinien podmienic.
        let second = tokio::time::timeout(
            Duration::from_secs(10),
            manager.register_connection(peer_hex.clone(), out_a, ConnectionDirection::Outgoing),
        )
        .await
        .expect("register outgoing timeout");
        assert!(second.is_some(), "zwycieski outgoing musi wejsc do mapy");

        // Poprzedni incoming powinien byc zamkniety z kodem tie-break.
        // `close_reason` nie jest natychmiastowe - iroh propaguje async. Damy
        // krotki bufor czasowy.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            inc_a.close_reason().is_some(),
            "przegrane incoming powinno byc zamkniete po podmianie"
        );
    }

    /// After a peer restart the stored session is a zombie and the peer redials
    /// from a clean slate. The redial must replace an old entry, whichever way
    /// the tie-break would have gone, or it is closed again every time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_redial_replaces_a_stale_entry_instead_of_losing_the_tie_break() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true); // self < peer: outgoing wins

        let (out_a, _inc_b) = single_link(&manager, &peer).await;
        let (_out_b, inc_a) = single_link(&peer, &manager).await;
        let (_out_b2, inc_a2) = single_link(&peer, &manager).await;
        let (_out_b3, bus_conn) = single_link(&peer, &manager).await;
        let (_out_b4, fresh_conn) = single_link(&peer, &manager).await;
        // Both instants below are taken back from one base.
        let base = Instant::now();
        // Opened toward the process that went silent, long before the redial.
        manager
            .bus_connections
            .entry(peer_hex.clone())
            .or_default()
            .push((
                base.checked_sub(Duration::from_secs(30))
                    .expect("host up >= 30 s"),
                bus_conn.weak_handle(),
            ));
        // Opened by this node's own feeder toward the process that is back.
        manager.track_bus_connection(&peer_hex, &fresh_conn);

        let first = manager
            .register_connection(
                peer_hex.clone(),
                out_a.clone(),
                ConnectionDirection::Outgoing,
            )
            .await;
        assert!(first.is_some());

        // Young entry: the losing incoming dial is the simultaneous-dial case.
        let young = manager
            .register_connection(
                peer_hex.clone(),
                inc_a.clone(),
                ConnectionDirection::Incoming,
            )
            .await;
        assert!(young.is_none(), "a young winner keeps the tie-break");

        let old = base
            .checked_sub(ZOMBIE_SILENCE + Duration::from_secs(1))
            .expect("host up >= 30 s");
        {
            let mut entry = manager.connections.get_mut(&peer_hex).expect("entry");
            entry.established = old;
            // Old but still carrying traffic: a slow dial must not replace it.
            *entry.last_rx.lock() = Instant::now();
        }
        let slow = manager
            .register_connection(
                peer_hex.clone(),
                inc_a.clone(),
                ConnectionDirection::Incoming,
            )
            .await;
        assert!(slow.is_none(), "a healthy entry is never replaced by age");
        *manager
            .connections
            .get(&peer_hex)
            .expect("entry")
            .last_rx
            .lock() = old;
        let stale = manager
            .register_connection(
                peer_hex.clone(),
                inc_a2.clone(),
                ConnectionDirection::Incoming,
            )
            .await;
        assert!(stale.is_some(), "an old entry is superseded by the redial");
        // The bus connections of the process that went silent go with it.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            bus_conn.close_reason().is_some(),
            "a bus connection to the restarted peer was left open"
        );
        assert!(
            fresh_conn.close_reason().is_none(),
            "a bus connection opened after the peer went silent was closed"
        );
        assert_eq!(
            manager.connections.get(&peer_hex).expect("entry").id,
            stale.unwrap()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            out_a.close_reason().is_some(),
            "the stale session is closed"
        );
        assert!(inc_a2.close_reason().is_none(), "the redial stays open");
    }

    /// The state both tests below start from: this node holds a mesh session
    /// to the peer that has been quiet past `ZOMBIE_SILENCE`, a bus connection
    /// opened toward the peer long ago, and one opened since.
    struct SilentPeer {
        manager: Arc<IrohMeshManager>,
        peer: Arc<IrohMeshManager>,
        peer_hex: String,
        mesh: Connection,
        _mesh_far: Connection,
        old_bus: Connection,
        _old_bus_far: Connection,
        own_bus: Connection,
        _own_bus_far: Connection,
        events: broadcast::Receiver<IrohMeshEvent>,
        /// The runtime the peer lives in, when it is its own: shutting it down
        /// is `kill -9` (no CONNECTION_CLOSE leaves it).
        far_runtime: Option<tokio::runtime::Runtime>,
    }

    async fn silent_peer() -> SilentPeer {
        silent_peer_with(make_manager().await, None).await
    }

    /// `silent_peer` whose far side runs in a runtime of its own.
    async fn silent_peer_killable() -> SilentPeer {
        let (peer, runtime) = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("far runtime");
            let peer = runtime.block_on(make_manager());
            (peer, runtime)
        })
        .join()
        .expect("far side");
        silent_peer_with(peer, Some(runtime)).await
    }

    async fn silent_peer_with(
        peer: Arc<IrohMeshManager>,
        far_runtime: Option<tokio::runtime::Runtime>,
    ) -> SilentPeer {
        let manager = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true);
        let events = manager.event_tx.subscribe();
        let (mesh, mesh_far) = single_link(&manager, &peer).await;
        let (old_bus_far, old_bus) = single_link(&peer, &manager).await;
        let (own_bus_far, own_bus) = single_link(&peer, &manager).await;
        let base = Instant::now();
        manager
            .bus_connections
            .entry(peer_hex.clone())
            .or_default()
            .push((
                base.checked_sub(Duration::from_secs(30))
                    .expect("host up >= 30 s"),
                old_bus.weak_handle(),
            ));
        assert!(manager
            .register_connection(
                peer_hex.clone(),
                mesh.clone(),
                ConnectionDirection::Outgoing
            )
            .await
            .is_some());
        // Opened by this node toward the process that is back.
        manager.track_bus_connection(&peer_hex, &own_bus);
        let old = base
            .checked_sub(ZOMBIE_SILENCE + Duration::from_secs(1))
            .expect("host up >= 30 s");
        {
            let mut entry = manager.connections.get_mut(&peer_hex).expect("entry");
            entry.established = old;
            *entry.last_rx.lock() = old;
        }
        SilentPeer {
            manager,
            peer,
            peer_hex,
            mesh,
            _mesh_far: mesh_far,
            old_bus,
            _old_bus_far: old_bus_far,
            own_bus,
            _own_bus_far: own_bus_far,
            events,
            far_runtime,
        }
    }

    fn peer_disconnected_events(events: &mut broadcast::Receiver<IrohMeshEvent>) -> usize {
        let mut count = 0;
        while let Ok(event) = events.try_recv() {
            if matches!(event, IrohMeshEvent::PeerDisconnected { .. }) {
                count += 1;
            }
        }
        count
    }

    /// A bus connection from a peer whose mesh session is quiet but still
    /// answers at the transport level (a link blip, heartbeats held up) closes
    /// nothing and announces nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bus_connection_from_a_quiet_but_live_peer_closes_nothing() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        assert!(manager.connections.get(&peer_hex).expect("entry").silent());

        manager.check_silent_session(&peer_hex);
        tokio::time::sleep(SESSION_PROBE_WAIT * 3).await;

        assert!(
            fixture.mesh.close_reason().is_none(),
            "a live session was closed"
        );
        assert!(fixture.old_bus.close_reason().is_none());
        assert!(fixture.own_bus.close_reason().is_none());
        assert!(manager.connections.get(&peer_hex).is_some());
        assert_eq!(peer_disconnected_events(&mut fixture.events), 0);
    }

    /// How many bus connections of `peer_hex` this node tracks.
    fn tracked_bus_connections(manager: &IrohMeshManager, peer_hex: &str) -> usize {
        manager
            .bus_connections
            .get(peer_hex)
            .map_or(0, |handles| handles.len())
    }

    /// A bus connection from a peer whose mesh session no longer answers (the
    /// far endpoint closed it) drops that session and the bus connections
    /// opened toward the process that died, once, however many connections
    /// arrive.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bus_connection_from_a_dead_peer_drops_its_old_connections_once() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        fixture.peer.endpoint.inner().close().await;

        // A burst: one probe for the session, not one per connection.
        for _ in 0..21 {
            manager.check_silent_session(&peer_hex);
        }
        tokio::time::sleep(SESSION_PROBE_WAIT * 3).await;

        assert!(manager.connections.get(&peer_hex).is_none());
        assert!(fixture.mesh.close_reason().is_some());
        assert!(
            fixture.old_bus.close_reason().is_some(),
            "a bus connection to the dead process stays"
        );
        assert_eq!(tracked_bus_connections(&manager, &peer_hex), 1);
        assert_eq!(
            peer_disconnected_events(&mut fixture.events),
            1,
            "one PeerDisconnected per dead session"
        );
        // Nothing left to drop: a late connection of the burst is a no-op.
        manager.check_silent_session(&peer_hex);
        assert!(!manager.drop_dead_session(&peer_hex, fixture.mesh.stable_id(), Instant::now()));
    }

    /// The same with the far side killed (`kill -9`): nothing is sent, the
    /// probe finds only silence, and it is two probes in a row that say dead.
    /// A bus connection opened since by this node is kept, still open and
    /// still tracked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_killed_peer_is_dropped_after_two_silent_probes_and_the_newer_bus_connection_stays() {
        let mut fixture = silent_peer_killable().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        fixture
            .far_runtime
            .take()
            .expect("far runtime")
            .shutdown_background();

        for _ in 0..21 {
            manager.check_silent_session(&peer_hex);
        }
        let started = Instant::now();
        let gone = tokio::time::timeout(Duration::from_secs(20), async {
            while manager.connections.get(&peer_hex).is_some() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the dead session was never dropped");
        assert!(
            started.elapsed() >= SESSION_PROBE_WAIT * 2,
            "dropped after {:?}: before two probes could have run",
            started.elapsed()
        );

        assert!(fixture.mesh.close_reason().is_some());
        assert!(
            fixture.old_bus.close_reason().is_some(),
            "a bus connection to the dead process stays"
        );
        assert!(
            fixture.own_bus.close_reason().is_none(),
            "a bus connection opened since was closed"
        );
        assert_eq!(tracked_bus_connections(&manager, &peer_hex), 1);
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);
    }

    /// Sets the incarnation the mesh session held for `peer_hex` announced.
    fn set_session_incarnation(manager: &IrohMeshManager, peer_hex: &str, incarnation: u64) {
        manager
            .connections
            .get(peer_hex)
            .expect("entry")
            .peer_incarnation
            .store(incarnation, Ordering::SeqCst);
    }

    /// A bus connection that announces another incarnation than the silent
    /// session's proves the process that held the session is gone: the
    /// session and the bus connections opened toward it are dropped at once,
    /// though the probes would have taken seconds (the far side is killed, so
    /// they would find only silence), and the one opened since stays.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_different_incarnation_drops_the_silent_session_without_probing() {
        let mut fixture = silent_peer_killable().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        fixture
            .far_runtime
            .take()
            .expect("far runtime")
            .shutdown_background();
        set_session_incarnation(&manager, &peer_hex, 5);

        let started = Instant::now();
        assert!(manager.note_bus_incarnation(&peer_hex, 7));

        assert!(started.elapsed() < SESSION_PROBE_WAIT);
        assert!(manager.connections.get(&peer_hex).is_none());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(fixture.mesh.close_reason().is_some());
        assert!(fixture.old_bus.close_reason().is_some());
        assert!(fixture.own_bus.close_reason().is_none());
        assert_eq!(tracked_bus_connections(&manager, &peer_hex), 1);
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);
        // A probe already under way finds nothing left to drop.
        assert!(!manager.note_bus_incarnation(&peer_hex, 7));
    }

    /// The same incarnation, or one unknown on either side, proves nothing:
    /// the session of a live peer stays, and nothing is announced.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_same_or_an_unknown_incarnation_leaves_the_session_to_the_probes() {
        for (session, announced) in [(5, 5), (0, 7), (5, 0), (0, 0)] {
            let mut fixture = silent_peer().await;
            let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
            set_session_incarnation(&manager, &peer_hex, session);

            assert!(
                !manager.note_bus_incarnation(&peer_hex, announced),
                "session {session}, announced {announced}"
            );
            assert!(manager.connections.get(&peer_hex).is_some());
            assert!(fixture.mesh.close_reason().is_none());
            assert_eq!(peer_disconnected_events(&mut fixture.events), 0);
        }
    }

    /// A session that is not silent is never dropped by an incarnation: a
    /// peer that restarted so fast that its new session is registered
    /// announced that session's own incarnation, and one that is merely
    /// mismatched while it still talks is not dead.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_different_incarnation_does_not_drop_a_session_that_still_talks() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        set_session_incarnation(&manager, &peer_hex, 5);
        *manager
            .connections
            .get(&peer_hex)
            .expect("entry")
            .last_rx
            .lock() = Instant::now();

        assert!(!manager.note_bus_incarnation(&peer_hex, 7));
        assert!(manager.connections.get(&peer_hex).is_some());
        assert_eq!(peer_disconnected_events(&mut fixture.events), 0);
    }

    /// A peer built before incarnations announces none on its `Hello` and
    /// tags no bus connection: its session stays unknown and a dead one is
    /// dropped by the probes as before.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_peer_without_incarnations_is_dropped_by_the_probes_only() {
        #[derive(serde::Serialize)]
        struct HelloBefore {
            hostname: String,
            platform: String,
            os_info: String,
        }
        let mut fixture = silent_peer_killable().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        let id = manager.connections.get(&peer_hex).expect("entry").id;
        let hello = crate::mesh::cbor::encode(&HelloBefore {
            hostname: "old".to_string(),
            platform: "linux".to_string(),
            os_info: String::new(),
        })
        .expect("encode");
        manager
            .clone_for_spawn()
            .note_session_incarnation(&peer_hex, id, &hello);
        assert_eq!(
            manager
                .connections
                .get(&peer_hex)
                .expect("entry")
                .peer_incarnation
                .load(Ordering::SeqCst),
            0
        );
        fixture
            .far_runtime
            .take()
            .expect("far runtime")
            .shutdown_background();

        assert!(!manager.note_bus_incarnation(&peer_hex, 7));
        manager.check_silent_session(&peer_hex);
        let started = Instant::now();
        let gone = tokio::time::timeout(Duration::from_secs(20), async {
            while manager.connections.get(&peer_hex).is_some() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the dead session was never dropped");
        assert!(started.elapsed() >= SESSION_PROBE_WAIT * 2);
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);
    }

    /// The `Hello` of a session records its incarnation for that session
    /// only: a `Hello` that names a session since replaced records nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_hello_records_its_incarnation_for_its_own_session_only() {
        let fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        let id = manager.connections.get(&peer_hex).expect("entry").id;
        let hello = |incarnation| {
            crate::mesh::cbor::encode(&tentaflow_protocol::mesh::MeshHelloPayload {
                hostname: "h".to_string(),
                platform: "linux".to_string(),
                os_info: String::new(),
                incarnation,
            })
            .expect("encode")
        };
        let recorded = || {
            manager
                .connections
                .get(&peer_hex)
                .expect("entry")
                .peer_incarnation
                .load(Ordering::SeqCst)
        };

        manager
            .clone_for_spawn()
            .note_session_incarnation(&peer_hex, id + 1, &hello(9));
        assert_eq!(recorded(), 0, "another session's Hello was recorded");
        manager
            .clone_for_spawn()
            .note_session_incarnation(&peer_hex, id, &hello(9));
        assert_eq!(recorded(), 9);
    }

    /// The tag a dialer sends on a bus connection reads back as its
    /// incarnation; a connection tagged with anything else yields none.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bus_connection_tag_carries_the_dialers_incarnation() {
        let a = make_manager().await;
        let b = make_manager().await;
        let (near, far) = single_link(&a, &b).await;
        send_bus_incarnation(&near, 0xDEAD_BEEF_0042, Duration::from_secs(2)).await;
        assert_eq!(
            read_bus_incarnation(&far, Duration::from_secs(2)).await,
            Some(0xDEAD_BEEF_0042)
        );

        let (near, far) = single_link(&a, &b).await;
        let mut stream = near.open_uni().await.expect("uni");
        stream
            .write_all(b"NOPE\0\0\0\0\0\0\0\x01")
            .await
            .expect("write");
        stream.finish().expect("finish");
        assert_eq!(
            read_bus_incarnation(&far, Duration::from_secs(2)).await,
            None
        );
    }

    /// End to end through the accept path: a trusted peer that dials the bus
    /// and tags the connection with another incarnation than its silent mesh
    /// session announced has that session dropped at once. The peer is alive,
    /// so only the tag can have done it: the probes would have found it
    /// answering.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tagged_bus_connection_drops_the_silent_session_of_the_old_process() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        manager
            .set_bus_accept_handler(Arc::new(|_, _| {}) as BusAcceptHandler)
            .await;
        let environment = crate::services::environment::get_node_environment(&manager.security.db);
        trust_with_environment(&manager, &fixture.peer, &environment.to_string());
        set_session_incarnation(&manager, &peer_hex, 5);

        let connection = bus_connection_from(&manager, &fixture.peer).await;
        send_bus_incarnation(&connection, 7, Duration::from_secs(2)).await;

        let gone = tokio::time::timeout(
            Duration::from_secs(SESSION_PROBE_WAIT.as_secs() + 1),
            async {
                while manager.connections.get(&peer_hex).is_some() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
        )
        .await;
        assert!(gone.is_ok(), "the tag did not drop the old session");
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);
    }

    /// A heartbeat body as a peer sends it: a map with the sender's metrics
    /// and, among them, its incarnation.
    fn heartbeat_body(incarnation: u64) -> Vec<u8> {
        #[derive(serde::Serialize)]
        struct Heartbeat {
            cpu_usage_percent: f32,
            connected_peers: Vec<String>,
            incarnation: u64,
        }
        crate::mesh::cbor::encode(&Heartbeat {
            cpu_usage_percent: 1.0,
            connected_peers: vec!["x".to_string()],
            incarnation,
        })
        .expect("encode")
    }

    /// Ages the session held for `peer_hex` so that it counts as silent.
    fn make_silent(manager: &IrohMeshManager, peer_hex: &str) {
        let old = Instant::now() - ZOMBIE_SILENCE - Duration::from_secs(1);
        let mut entry = manager.connections.get_mut(peer_hex).expect("entry");
        entry.established = old;
        *entry.last_rx.lock() = old;
    }

    /// A session that replaced another without a `Hello` ever being sent for
    /// it learns the incarnation from a heartbeat, and a second restart of
    /// the same node is then settled at once too. A heartbeat that names a
    /// session since replaced records nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_session_that_replaced_another_learns_the_incarnation_from_a_heartbeat() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        let first_id = manager.connections.get(&peer_hex).expect("entry").id;
        manager
            .clone_for_spawn()
            .note_session_incarnation_if_unknown(&peer_hex, first_id, &heartbeat_body(5));
        // The first restart: settled by the incarnation alone.
        assert!(manager.note_bus_incarnation(&peer_hex, 7));
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);

        // The restarted process's session registers with no Hello behind it.
        let (second, _second_far) = single_link(&manager, &fixture.peer).await;
        let second_id = manager
            .register_connection(
                peer_hex.clone(),
                second.clone(),
                ConnectionDirection::Outgoing,
            )
            .await
            .expect("registered");
        let known = || {
            manager
                .connections
                .get(&peer_hex)
                .expect("entry")
                .peer_incarnation
                .load(Ordering::SeqCst)
        };
        assert_eq!(known(), 0);
        manager
            .clone_for_spawn()
            .note_session_incarnation_if_unknown(&peer_hex, first_id, &heartbeat_body(7));
        assert_eq!(known(), 0, "a heartbeat of another session was recorded");
        manager
            .clone_for_spawn()
            .note_session_incarnation_if_unknown(&peer_hex, second_id, &heartbeat_body(7));
        assert_eq!(known(), 7);
        // Once known it is not decoded again.
        manager
            .clone_for_spawn()
            .note_session_incarnation_if_unknown(&peer_hex, second_id, &heartbeat_body(8));
        assert_eq!(known(), 7);

        // The second restart of the same node, the session gone quiet.
        make_silent(&manager, &peer_hex);
        let started = Instant::now();
        assert!(manager.note_bus_incarnation(&peer_hex, 9));
        assert!(started.elapsed() < SESSION_PROBE_WAIT);
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);
    }

    /// A peer built before incarnations sends heartbeats without one: the
    /// first is decoded, found absent, and no later heartbeat of that session
    /// is decoded again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_session_whose_peer_announces_no_incarnation_is_not_decoded_again() {
        #[derive(serde::Serialize)]
        struct HeartbeatBefore {
            cpu_usage_percent: f32,
        }
        let fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        let id = manager.connections.get(&peer_hex).expect("entry").id;
        let before = crate::mesh::cbor::encode(&HeartbeatBefore {
            cpu_usage_percent: 1.0,
        })
        .expect("encode");
        let (known, absent) = || -> (u64, bool) {
            let entry = manager.connections.get(&peer_hex).expect("entry");
            (
                entry.peer_incarnation.load(Ordering::SeqCst),
                entry.incarnation_absent.load(Ordering::SeqCst),
            )
        }();
        assert_eq!((known, absent), (0, false));

        manager
            .clone_for_spawn()
            .note_session_incarnation_if_unknown(&peer_hex, id, &before);
        let entry = manager.connections.get(&peer_hex).expect("entry");
        assert!(entry.incarnation_absent.load(Ordering::SeqCst));
        assert_eq!(entry.peer_incarnation.load(Ordering::SeqCst), 0);
        drop(entry);

        // Not decoded again: a body that does carry one is not read.
        manager
            .clone_for_spawn()
            .note_session_incarnation_if_unknown(&peer_hex, id, &heartbeat_body(9));
        let entry = manager.connections.get(&peer_hex).expect("entry");
        assert_eq!(entry.peer_incarnation.load(Ordering::SeqCst), 0);
    }

    /// A restart within `ZOMBIE_SILENCE` of the old process's last word: the
    /// session is not silent when the tag arrives, and is dropped once it is
    /// (still mismatched), without another connection having to come.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_restart_within_the_silence_window_is_settled_when_the_session_goes_silent() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        set_session_incarnation(&manager, &peer_hex, 5);
        // Silent in 300 ms.
        *manager
            .connections
            .get(&peer_hex)
            .expect("entry")
            .last_rx
            .lock() = Instant::now() - ZOMBIE_SILENCE + Duration::from_millis(300);

        assert!(!manager.note_bus_incarnation(&peer_hex, 7));
        assert!(manager.connections.get(&peer_hex).is_some());
        let gone = tokio::time::timeout(Duration::from_secs(2), async {
            while manager.connections.get(&peer_hex).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the session was never re-checked");
        assert_eq!(peer_disconnected_events(&mut fixture.events), 1);
    }

    /// The re-check drops nothing that spoke in the meantime: the session
    /// that still talks when it runs is left alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_recheck_leaves_a_session_that_spoke_meanwhile() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        set_session_incarnation(&manager, &peer_hex, 5);
        *manager
            .connections
            .get(&peer_hex)
            .expect("entry")
            .last_rx
            .lock() = Instant::now() - ZOMBIE_SILENCE + Duration::from_millis(300);
        assert!(!manager.note_bus_incarnation(&peer_hex, 7));

        tokio::time::sleep(Duration::from_millis(150)).await;
        *manager
            .connections
            .get(&peer_hex)
            .expect("entry")
            .last_rx
            .lock() = Instant::now();
        tokio::time::sleep(Duration::from_millis(600)).await;

        assert!(manager.connections.get(&peer_hex).is_some());
        assert_eq!(peer_disconnected_events(&mut fixture.events), 0);
    }

    /// The drop itself re-checks silence under the entry's lock: a session
    /// that opened a stream after the decision to drop it was taken stays.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_session_that_spoke_since_the_decision_is_not_dropped() {
        let fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        let stable_id = fixture.mesh.stable_id();
        *manager
            .connections
            .get(&peer_hex)
            .expect("entry")
            .last_rx
            .lock() = Instant::now();

        assert!(!manager.drop_dead_session(&peer_hex, stable_id, Instant::now()));
        assert!(manager.connections.get(&peer_hex).is_some());
    }

    /// A connection that carries no tag (a peer built before it) yields none
    /// once the wait is over, and does not hold the reader longer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bus_connection_without_a_tag_reads_as_none_after_the_wait() {
        let a = make_manager().await;
        let b = make_manager().await;
        let (_near, far) = single_link(&a, &b).await;
        let started = Instant::now();
        assert_eq!(
            read_bus_incarnation(&far, Duration::from_millis(200)).await,
            None
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// A peer that grants no uni stream does not park the dialer's tag task:
    /// it gives up after its wait.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_tag_is_given_up_when_the_peer_grants_no_stream() {
        let a = make_manager().await;
        let b = make_manager().await;
        let (near, _far) = single_link(&a, &b).await;
        let mut held = Vec::new();
        let mut blocked = false;
        for _ in 0..1000 {
            match tokio::time::timeout(Duration::from_millis(50), near.open_uni()).await {
                Ok(Ok(stream)) => held.push(stream),
                _ => {
                    blocked = true;
                    break;
                }
            }
        }
        assert!(blocked, "the peer never ran out of uni streams to grant");
        let started = Instant::now();
        send_bus_incarnation(&near, 1, Duration::from_millis(200)).await;
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// The tag is on a stream of its own: the first bi stream of a tagged
    /// connection still reaches the handler's `accept_bi` with its bytes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_tagged_connections_first_bi_stream_routes_normally() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let (tx, mut handed) = tokio::sync::mpsc::unbounded_channel();
        manager
            .set_bus_accept_handler(Arc::new(move |_, connection: Connection| {
                let _ = tx.send(connection);
            }) as BusAcceptHandler)
            .await;
        let environment = crate::services::environment::get_node_environment(&manager.security.db);
        trust_with_environment(&manager, &peer, &environment.to_string());

        let connection = bus_connection_from(&manager, &peer).await;
        send_bus_incarnation(&connection, 7, Duration::from_secs(2)).await;
        let (mut send, _recv) = connection.open_bi().await.expect("open_bi");
        send.write_all(b"first frame").await.expect("write");
        send.finish().expect("finish");

        let served = handed.recv().await.expect("the handler got the connection");
        let (_reply, mut recv) = served.accept_bi().await.expect("accept_bi");
        let bytes = tokio::time::timeout(Duration::from_secs(5), recv.read_to_end(64))
            .await
            .expect("the stream was served")
            .expect("read");
        assert_eq!(bytes, b"first frame");
    }

    /// An old decoder, which has no `incarnation`, reads a `Hello` that
    /// carries one.
    #[test]
    fn a_hello_with_an_incarnation_decodes_into_a_struct_without_it() {
        #[derive(serde::Deserialize)]
        struct HelloBefore {
            hostname: String,
            platform: String,
            os_info: String,
        }
        let bytes = crate::mesh::cbor::encode(&tentaflow_protocol::mesh::MeshHelloPayload {
            hostname: "h".to_string(),
            platform: "linux".to_string(),
            os_info: "os".to_string(),
            incarnation: 42,
        })
        .expect("encode");
        let old = crate::mesh::cbor::decode::<HelloBefore>(&bytes).expect("old decoder");
        assert_eq!(
            (
                old.hostname.as_str(),
                old.platform.as_str(),
                old.os_info.as_str()
            ),
            ("h", "linux", "os")
        );
    }

    /// The probe is ack-eliciting: an empty uni stream on an idle live
    /// connection makes datagrams arrive from the peer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_empty_uni_stream_probe_on_an_idle_live_connection_is_answered() {
        let a = make_manager().await;
        let b = make_manager().await;
        let (near, _far) = single_link(&a, &b).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let before = near.stats().udp_rx.datagrams;

        assert_eq!(probe_once(&near, SESSION_PROBE_WAIT).await, Probe::Answered);
        assert!(near.stats().udp_rx.datagrams > before);
    }

    /// `peer` opens a bus connection to `manager`, which accepts it.
    async fn bus_connection_from(
        manager: &Arc<IrohMeshManager>,
        peer: &IrohMeshManager,
    ) -> Connection {
        let target = EndpointAddr::new(manager.endpoint.id()).with_ip_addr(
            manager
                .endpoint
                .inner()
                .bound_sockets()
                .into_iter()
                .find(|a| a.ip().is_loopback() || a.is_ipv4())
                .expect("bound socket"),
        );
        let accept = {
            let (manager, endpoint) = (manager.clone(), manager.endpoint.inner().clone());
            tokio::spawn(async move {
                let incoming = endpoint.accept().await.expect("incoming");
                manager.handle_incoming(incoming).await
            })
        };
        let connection = peer.endpoint.connect(target, ALPN_BUS).await.expect("dial");
        accept.await.expect("accept task").expect("handled");
        connection
    }

    /// Whether `events` holds a `BusConnectionAccepted` for `peer_hex`.
    fn bus_connection_announced(
        events: &mut broadcast::Receiver<IrohMeshEvent>,
        peer_hex: &str,
    ) -> bool {
        let mut found = false;
        while let Ok(event) = events.try_recv() {
            found |= matches!(
                event,
                IrohMeshEvent::BusConnectionAccepted { ref node_id } if node_id == peer_hex
            );
        }
        found
    }

    /// Trusts `peer` on `manager` with the environment `environment`.
    fn trust_with_environment(
        manager: &IrohMeshManager,
        peer: &IrohMeshManager,
        environment: &str,
    ) {
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        manager
            .security
            .trust_in_memory_for_test(&peer_hex, &peer.security.public_key_hex());
        let conn = manager.security.db.write().expect("db write lock");
        conn.execute(
            "INSERT INTO trusted_nodes (node_id, public_key, environment) VALUES (?1, 'pub', ?2)",
            rusqlite::params![peer_hex, environment],
        )
        .expect("record the peer with its environment");
    }

    async fn manager_with_bus_handler() -> Arc<IrohMeshManager> {
        let manager = make_manager().await;
        manager
            .set_bus_accept_handler(Arc::new(|_, _| {}) as BusAcceptHandler)
            .await;
        manager
    }

    /// An accepted bus connection from a trusted peer is announced as a sign
    /// of life ("its process is up and dialing us", as a heartbeat says); one
    /// from an untrusted peer is not.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_accepted_bus_connection_is_announced_for_a_trusted_peer_only() {
        let manager = manager_with_bus_handler().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        let mut events = manager.event_tx.subscribe();

        let _untrusted = bus_connection_from(&manager, &peer).await;
        assert!(
            !bus_connection_announced(&mut events, &peer_hex),
            "an untrusted peer was announced"
        );

        let environment = crate::services::environment::get_node_environment(&manager.security.db);
        trust_with_environment(&manager, &peer, &environment.to_string());
        let _trusted = bus_connection_from(&manager, &peer).await;
        assert!(
            bus_connection_announced(&mut events, &peer_hex),
            "a trusted peer was not announced"
        );
    }

    /// A trusted peer of another environment is turned away before the
    /// handler, and announces nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bus_connection_from_another_environment_is_not_announced() {
        let manager = manager_with_bus_handler().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        let mut events = manager.event_tx.subscribe();
        let local = crate::services::environment::get_node_environment(&manager.security.db);
        let other = if local.to_string() == "test" {
            "prod"
        } else {
            "test"
        };
        trust_with_environment(&manager, &peer, other);

        let _connection = bus_connection_from(&manager, &peer).await;
        assert!(!bus_connection_announced(&mut events, &peer_hex));
    }

    /// Without a bus handler installed the connection is closed
    /// (`bus-disabled`): nothing serves it, and nothing is announced.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bus_connection_with_no_handler_installed_is_not_announced() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        let mut events = manager.event_tx.subscribe();
        let environment = crate::services::environment::get_node_environment(&manager.security.db);
        trust_with_environment(&manager, &peer, &environment.to_string());

        let _connection = bus_connection_from(&manager, &peer).await;
        assert!(!bus_connection_announced(&mut events, &peer_hex));
    }

    /// The session that answered the probe is not the one that is dropped when
    /// it was replaced meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_replaced_session_is_not_dropped_by_the_probe_of_the_one_before() {
        let mut fixture = silent_peer().await;
        let (manager, peer_hex) = (fixture.manager.clone(), fixture.peer_hex.clone());
        let (replacement, _replacement_far) = single_link(&manager, &fixture.peer).await;
        manager.connections.insert(
            peer_hex.clone(),
            ActiveConnection::new(77, replacement.clone(), ConnectionDirection::Outgoing),
        );

        assert!(!manager.drop_dead_session(&peer_hex, fixture.mesh.stable_id(), Instant::now()));

        assert!(replacement.close_reason().is_none());
        assert!(manager.connections.get(&peer_hex).is_some());
        assert_eq!(peer_disconnected_events(&mut fixture.events), 0);
    }

    /// Gdy w mapie jest zwyciezca (outgoing) i przychodzi przegrywajacy
    /// incoming (bo `self_id < peer_id`) - nowy musi zostac zamkniety a mapa
    /// niezmieniona. Funkcja zwraca `None`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn loser_is_closed_and_map_unchanged() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true); // self < peer → Outgoing wygrywa

        let (out_a, _inc_b) = single_link(&manager, &peer).await;
        let (_out_b, inc_a) = single_link(&peer, &manager).await;

        // Najpierw zwyciezca.
        let first = manager
            .register_connection(
                peer_hex.clone(),
                out_a.clone(),
                ConnectionDirection::Outgoing,
            )
            .await;
        let winner_id = first.expect("outgoing wygrywa");

        // Potem przychodzi przegrany.
        let second = manager
            .register_connection(
                peer_hex.clone(),
                inc_a.clone(),
                ConnectionDirection::Incoming,
            )
            .await;
        assert!(second.is_none(), "przegrany incoming nie dostaje id");

        // Mapa dalej trzyma ten sam connection_id.
        {
            let active = manager
                .connections
                .get(&peer_hex)
                .expect("entry still present");
            assert_eq!(active.id, winner_id, "zwyciezca w mapie niezmienny");
            assert_eq!(active.direction, ConnectionDirection::Outgoing);
        }

        // Przegrany incoming dostal close().
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            inc_a.close_reason().is_some(),
            "przegrany incoming powinien byc zamkniety"
        );
        // Zwyciezca dalej otwarty.
        assert!(
            out_a.close_reason().is_none(),
            "zwyciezca nie moze byc zamkniety"
        );
    }

    /// Duplikat tego samego kierunku to idempotent no-op - drugi register
    /// zwraca `None`, mapa dalej trzyma pierwszy connection_id, drugi
    /// connection zostaje zamkniety z reason "duplicate".
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn duplicate_direction_is_idempotent() {
        let manager = make_manager().await;
        let peer = make_manager().await;
        let peer_hex = hex::encode(peer.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true);

        let (out_first, _inc1) = single_link(&manager, &peer).await;
        let (out_second, _inc2) = single_link(&manager, &peer).await;

        let first = manager
            .register_connection(
                peer_hex.clone(),
                out_first.clone(),
                ConnectionDirection::Outgoing,
            )
            .await
            .expect("pierwszy outgoing");

        let second = manager
            .register_connection(
                peer_hex.clone(),
                out_second.clone(),
                ConnectionDirection::Outgoing,
            )
            .await;
        assert!(second.is_none(), "duplikat kierunku → no-op");

        {
            let active = manager
                .connections
                .get(&peer_hex)
                .expect("entry still present");
            assert_eq!(active.id, first);
        }

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            out_second.close_reason().is_some(),
            "duplikat musi byc zamkniety"
        );
        assert!(out_first.close_reason().is_none(), "pierwszy dalej otwarty");
    }

    /// A peer that restarts binds a fresh port, so its new connection shares no
    /// IP path with the one still registered here. Superseding the stale entry
    /// in place is NOT enough, and this test pins why: iroh keeps its per-remote
    /// path selection until this endpoint holds NO connection to that peer, so
    /// one survivor of any kind keeps every later dial - the one carrying the
    /// correct new address included - routed to the dead address. So the move
    /// drops both: the stale connection AND the fresh one that revealed it, with
    /// no entry left behind. The peer's own reconnect loop then dials into a
    /// clean slate, which is the path `close-all-then-peer-redials` measured as
    /// the only one that recovers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_peer_back_on_a_new_address_drops_every_connection_to_it() {
        let manager = make_manager().await;
        let before_restart = make_manager().await;
        let after_restart = make_manager().await;
        // One logical peer, two endpoints: the second stands in for the same
        // node after a restart, bound to a different port.
        let peer_hex = hex::encode(before_restart.endpoint.id().as_bytes());
        force_relation(&manager, &peer_hex, true); // self < peer → Outgoing wins

        // Both far ends stay bound: dropping one closes its connection, which
        // would make the assertions below pass without the move rule.
        let (stale_out, _stale_far_end) = single_link(&manager, &before_restart).await;
        let (_fresh_far_end, fresh_inc) = single_link(&after_restart, &manager).await;

        let mut events = manager.event_tx.subscribe();

        manager
            .register_connection(
                peer_hex.clone(),
                stale_out.clone(),
                ConnectionDirection::Outgoing,
            )
            .await
            .expect("stale outgoing enters the map");

        let second = manager
            .register_connection(
                peer_hex.clone(),
                fresh_inc.clone(),
                ConnectionDirection::Incoming,
            )
            .await;
        assert!(
            second.is_none(),
            "a moved peer's connection must not be registered in place"
        );
        assert!(
            manager.connections.get(&peer_hex).is_none(),
            "no connection to the moved peer may survive - one is enough to keep \
             iroh's stale path selected"
        );

        // The layer above has to learn the peer went away, or its re-dial is
        // deduped as "already connected" and it never resyncs.
        let disconnected = std::iter::from_fn(|| events.try_recv().ok()).any(
            |e| matches!(e, IrohMeshEvent::PeerDisconnected { node_id } if node_id == peer_hex),
        );
        assert!(
            disconnected,
            "dropping a moved peer must emit PeerDisconnected"
        );

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            stale_out.close_reason().is_some(),
            "the stale connection must be closed"
        );
        assert!(
            fresh_inc.close_reason().is_some(),
            "the connection that revealed the move must be closed too - the peer \
             redials once this endpoint holds nothing for it"
        );
    }

    /// Characterizes the transport rule `close_bus_connections` is built on: a
    /// peer that restarts binds a FRESH port, and for as long as this endpoint
    /// still holds a connection to the address the peer used to have, iroh keeps
    /// that dead path active and a dial carrying only the NEW address does not
    /// get through. Releasing the stale connection unblocks the very same dial.
    /// Ignored because it probes iroh's own behaviour rather than this crate's
    /// and spends 5s proving the negative half; run it explicitly when the
    /// restart path misbehaves again. Last re-verified green on iroh 1.1
    /// (07.09.2026), both halves - the rule it characterizes has not moved.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "iroh transport probe - run explicitly"]
    async fn a_peer_that_restarts_on_a_new_port_stays_dialable() {
        use iroh::endpoint::presets;
        use iroh::{Endpoint, SecretKey};

        async fn bind(key: SecretKey) -> Endpoint {
            Endpoint::builder(presets::Minimal)
                .secret_key(key)
                .alpns(vec![ALPN_BUS.to_vec()])
                .bind_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
                .expect("bind addr")
                .bind()
                .await
                .expect("bind endpoint")
        }

        fn serve(ep: Endpoint) -> tokio::task::JoinHandle<()> {
            tokio::spawn(async move {
                while let Some(incoming) = ep.accept().await {
                    tokio::spawn(async move {
                        if let Ok(conn) = incoming.await {
                            let _ = conn.accept_bi().await;
                        }
                    });
                }
            })
        }

        fn ipv4_addr(ep: &Endpoint) -> std::net::SocketAddr {
            ep.bound_sockets()
                .into_iter()
                .find(|a| a.is_ipv4())
                .expect("ipv4 bound socket")
        }

        let peer_key = SecretKey::from_bytes(&[7u8; 32]);
        let peer_id = peer_key.public();
        let survivor = bind(SecretKey::from_bytes(&[9u8; 32])).await;

        let before = bind(peer_key.clone()).await;
        let old_addr = ipv4_addr(&before);
        let before_task = serve(before.clone());
        // Kept alive on purpose: the survivor's replication stream holds its
        // Connection across the peer's death, so the zombie session is still
        // registered on this endpoint when the peer comes back elsewhere.
        let zombie = survivor
            .connect(EndpointAddr::new(peer_id).with_ip_addr(old_addr), ALPN_BUS)
            .await
            .expect("dial before restart");

        // A SIGKILL sends no CONNECTION_CLOSE - the kernel just closes the
        // socket. Aborting the accept task and dropping every endpoint handle
        // is the closest equivalent: the survivor is never told, and its next
        // packets to `old_addr` land on a port nobody owns.
        before_task.abort();
        drop(before);
        tokio::time::sleep(Duration::from_millis(200)).await;

        let after = bind(peer_key).await;
        let new_addr = ipv4_addr(&after);
        assert_ne!(old_addr, new_addr, "the restart must land on a fresh port");
        let _after_task = serve(after.clone());

        // The restarted peer dials the survivor first - that is what a node
        // coming back does with its persisted hints, and it is what leaves the
        // survivor's endpoint holding BOTH the dead and the live address for
        // this remote before it ever dials back.
        let _survivor_task = serve(survivor.clone());
        after
            .connect(
                EndpointAddr::new(survivor.id()).with_ip_addr(ipv4_addr(&survivor)),
                ALPN_BUS,
            )
            .await
            .expect("restarted peer dials the survivor");

        // Half one: while the survivor still holds the connection to the address
        // the peer used to have, iroh keeps that dead path active and the dial
        // does not get through - this is the failure `close_bus_connections`
        // exists to prevent.
        let blocked = tokio::time::timeout(
            Duration::from_secs(5),
            survivor.connect(EndpointAddr::new(peer_id).with_ip_addr(new_addr), ALPN_BUS),
        )
        .await;
        assert!(
            blocked.is_err(),
            "expected the stale connection to block the dial; iroh's behaviour changed \
             and `close_bus_connections` may no longer be needed"
        );

        // Half two: release it and the very same dial succeeds.
        drop(zombie);
        let dial = tokio::time::timeout(
            Duration::from_secs(10),
            survivor.connect(EndpointAddr::new(peer_id).with_ip_addr(new_addr), ALPN_BUS),
        )
        .await;
        match dial {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => panic!("dial to the restarted peer failed: {e:?}"),
            Err(_) => panic!("dial to the restarted peer at {new_addr} never completed"),
        }
    }

    /// `dial_locks` musi zwracac ten sam `Arc<Mutex>` dla tego samego peera.
    /// To chroni przed rownoleglymi outgoing dial do tego samego peera.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dial_lock_is_shared_per_peer() {
        let manager = make_manager().await;
        let peer_hex = "a".repeat(64);
        let other_hex = "b".repeat(64);

        let lock1 = manager.dial_lock_for(&peer_hex);
        let lock2 = manager.dial_lock_for(&peer_hex);
        let lock_other = manager.dial_lock_for(&other_hex);

        assert!(
            Arc::ptr_eq(&lock1, &lock2),
            "ten sam peer = ten sam Arc<Mutex>"
        );
        assert!(
            !Arc::ptr_eq(&lock1, &lock_other),
            "rozni peerzy = rozne Arc<Mutex>"
        );
    }
}
