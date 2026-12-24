// =============================================================================
// File: bus/bridge/driver.rs - what a driver for an external broker is, and the
//       connection the pumps of one bridge share
// =============================================================================
// PLAN-M5-MOSTKI section 14.2. A driver speaks one protocol (Kafka, MQTT,
// AMQP) over one connection and knows nothing about TentaBus, offsets or the
// DLQ: it sends what it is given and says per record what became of it, it
// hands over what it received and waits to be told what to acknowledge. All
// of retry, backoff, ordering and commit lives in the pumps, so it is the same
// for every protocol and is tested once, against `MockDriver`.
//
// A driver never retries on its own and never moves anything behind the
// pump's back: a call either does what was asked or says it did not.
// =============================================================================

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use serde_json::{Map, Value};
use tentaflow_protocol::environment::NodeEnvironment;

use super::addr_guard;
use super::backoff::{Clock, AUTH_REFUSALS_BEFORE_PAUSE, AUTH_RETRY};
use super::cursor_store::{CursorReset, CursorStore};
use super::journal::RecordMeta;
use super::model::{BridgeKind, BridgeSecret};
use super::tls::{ServerTls, TlsBuilt};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// What kind of failure a driver reports; the pumps decide from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorClass {
    /// Network, timeout, broker restart, leader change: retry with backoff,
    /// nothing moves.
    Transient,
    /// The broker refused the credentials or the right to connect.
    Auth,
    /// The configuration cannot work (a forbidden address, a bad setting).
    Config,
    /// This build has no driver for the bridge's kind.
    Unsupported,
}

/// How far a failure reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ErrorScope {
    /// The connection is unusable: the pumps drop it and reconnect.
    #[default]
    Connection,
    /// Only the route it was reported for is affected (a refused
    /// subscription, a route setting the driver cannot use): the connection
    /// and the other routes are left alone.
    Route,
}

/// A driver (or connection) failure. `code` is a short stable token for the
/// status and the logs; `message` never contains a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct DriverError {
    pub class: ErrorClass,
    pub scope: ErrorScope,
    pub code: String,
    pub message: String,
}

impl DriverError {
    fn new(class: ErrorClass, code: &str, message: impl Into<String>) -> Self {
        Self {
            class,
            scope: ErrorScope::Connection,
            code: code.to_string(),
            message: message.into(),
        }
    }

    /// Marks the failure as reaching only the route it was reported for.
    pub fn for_route(mut self) -> Self {
        self.scope = ErrorScope::Route;
        self
    }

    pub fn transient(code: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Transient, code, message)
    }
    pub fn auth(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Auth, "auth_refused", message)
    }
    pub fn config(code: &str, message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Config, code, message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Unsupported, "driver_unavailable", message)
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// A message on its way out, after mapping. Headers are the external ones
/// (including the `tf-*` ones the bridge adds).
#[derive(Debug, Clone, PartialEq)]
pub struct OutMessage {
    /// Where the route's mapping sends this message (a CEL result), if it
    /// does; otherwise the driver uses the route's own `external` settings.
    pub destination: Option<String>,
    pub key: Option<Bytes>,
    /// The TentaBus partition of the record. Kafka sends a message without a
    /// key to the partition of the same number, which keeps the order of the
    /// source partition.
    pub partition: i32,
    pub headers: Vec<(String, Bytes)>,
    pub payload: Bytes,
    pub content_type: Option<String>,
    pub correlation_id: Option<String>,
    /// `<instance8>/<topic>/<partition>/<offset>`: the receiver's dedup key.
    pub msg_id: String,
    /// What the driver made of the message ahead of the send
    /// (`BridgeDriver::prepare_out`): the Kafka record, so that the send finds
    /// it built. `None` until then, and for a driver that has nothing to
    /// prepare.
    pub prebuilt: Option<rskafka::record::Record>,
    /// What a message journal needs of the record behind this message (the
    /// other drivers never look at it). Only a journal pump sets it.
    pub record: Option<RecordMeta>,
}

/// What became of one message of a `send` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    /// The external system took it (to the level the route's acknowledgement
    /// setting promises).
    Delivered,
    /// It was not delivered and trying again may work (connection lost
    /// before the acknowledgement, throttling).
    Transient(String),
    /// The broker did not take this message now (a quota, a busy moment) but
    /// the connection is fine: it is tried again later, in order, without
    /// the connection being dropped.
    Retry(String),
    /// It can never be delivered as it is (too large, invalid destination,
    /// refused by the broker): trying again is pointless.
    Permanent(String),
}

/// Identifies a received message for `ack`/`reject`; the driver mints them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AckToken(pub u64);

/// A message received from the external system, before mapping.
#[derive(Debug, Clone, PartialEq)]
pub struct InMessage {
    /// Where it came from (`mqtt://host/topic`, `kafka://...`).
    pub source: String,
    /// The source's own id (`topic/partition/offset`, a message id).
    pub src_id: String,
    pub key: Option<Bytes>,
    pub headers: Vec<(String, Bytes)>,
    pub payload: Bytes,
    /// The protocol's correlation field (MQTT v5 Correlation Data, AMQP
    /// `correlation_id`, a Kafka header), as text.
    pub correlation_id: Option<String>,
    /// Where it sits in an ordered stream of the source that the driver can
    /// replay exactly (a Kafka partition); `None` for a source that cannot.
    pub stream: Option<StreamSeq>,
    pub token: AckToken,
}

/// The place of a message in a replayable stream of its source: what the
/// topic needs to recognize the same message when it comes again after a
/// restart (PLAN-M5-MOSTKI 18.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSeq {
    /// The stream's identity, stable across restarts and the same for every
    /// message of the stream (`br:<route>:<hash of the topic>:<partition>`).
    pub producer_id: Arc<str>,
    /// Constant while the read position is only advanced; raised when it is
    /// moved, so that a deliberate rewind passes the filter and a writer of
    /// the old position is fenced.
    pub epoch: u32,
    /// The message's number in the stream (a Kafka offset); rises along it.
    pub seq: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct ReceiveLimits {
    pub max_messages: usize,
    pub max_bytes: usize,
    pub wait: Duration,
}

/// What a driver needs to know about a route.
#[derive(Debug, Clone)]
pub struct DriverRoute {
    pub route_id: String,
    pub external: Value,
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// How far an in route has read one partition of its source, for the status.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourcePosition {
    pub topic: String,
    pub partition: i32,
    /// The offset of the next record to read: everything before it is in
    /// TentaBus.
    pub next_offset: i64,
    /// The end of the partition at the source, as of the last fetch (never
    /// below `next_offset`).
    pub high_watermark: i64,
    /// The source's timestamp (ms) of the last record behind `next_offset`.
    pub last_ts_ms: i64,
}

impl SourcePosition {
    /// What the source holds that the route has not read yet.
    pub fn behind(&self) -> u64 {
        u64::try_from(self.high_watermark.saturating_sub(self.next_offset)).unwrap_or(0)
    }
}

/// What `BridgeDriver::epoch_moved` found out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpochCheck {
    /// A newer epoch of the cursor exists: the fenced messages were stale.
    Moved,
    /// None does: the fence is a fault of the route.
    Regressed,
    /// The cursor could not be read, so it cannot be told.
    Unknown,
}

/// Where an administrator moves the read position of an in route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetTo {
    /// The oldest record the source still has, in every partition.
    Earliest,
    /// The end of every partition: only what comes later is read.
    Latest,
    /// The first record at or after this time (ms), in every partition; a
    /// partition with no such record goes to its end.
    Timestamp(i64),
}

impl ResetTo {
    /// The token the wire and the audit log use.
    pub fn token(self) -> &'static str {
        match self {
            Self::Earliest => "earliest",
            Self::Latest => "latest",
            Self::Timestamp(_) => "timestamp",
        }
    }
}

/// A thing the driver did behind the pump's back that belongs in the audit log
/// (`BridgeDriver::take_audit`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditNote {
    /// The audit action, e.g. `bus.log.maintenance`.
    pub action: &'static str,
    pub details: String,
}

/// What a source that others connect to turned away by itself
/// (`BridgeDriver::take_refusals`): messages, callers or both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusals {
    /// How many messages; `0` when only callers were turned away.
    pub messages: u64,
    /// The last reason: a stable code and a sentence without any content.
    pub code: &'static str,
    pub text: String,
}

/// What `BridgeDriver::probe` found for one route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceState {
    /// The place exists and may be used.
    Exists,
    /// The place is missing and the route is set to create it.
    WillCreate,
    /// The place exists, but the server does not say what the login may do
    /// there: the right to use it is not verified.
    ExistsRightsUnverified,
}

/// An endpoint the server announced that cannot be reached: `endpoint` names
/// it (its `host:port` when that looks like one, else a label the driver
/// chose: the server's text is not echoed unchecked), `error` what went
/// wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointFault {
    pub endpoint: String,
    pub error: DriverError,
}

#[async_trait]
pub trait BridgeDriver: Send + Sync {
    /// Sends `batch` in order. The answer has one outcome per message, in
    /// order. `Err` means the connection is unusable and nothing is known
    /// about the batch: every message of it is treated as not delivered.
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError>;

    /// Waits up to `limits.wait` for messages and returns at most the limits
    /// allow; an empty answer is "nothing yet". Received messages stay with
    /// the driver, unacknowledged, until `ack` or `reject`.
    async fn receive(
        &self,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError>;

    /// Whether the pump may receive the next batch while it writes the one in
    /// hand: the source holds two batches unacknowledged at once, redelivers
    /// both when `release` is called, and settles acknowledgements by
    /// position (a source stream), so a batch acknowledged after the one
    /// before it loses nothing. A source with a window that the unacknowledged
    /// batch fills (MQTT QoS 1, AMQP prefetch) would only wait. Default: no.
    fn receive_ahead(&self) -> bool {
        false
    }

    /// Gets `batch` ready for `send` on a thread of the pump's choosing, while
    /// the batch before it is being sent (`OutMessage::prebuilt`). It must
    /// leave the messages meaning what they meant: `send` of a prepared batch
    /// does what `send` of the same batch unprepared does. Default: nothing.
    fn prepare_out(&self, _batch: &mut [OutMessage]) {}

    /// Tells the source the messages are safely in TentaBus.
    async fn ack(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError>;

    /// Tells the source the messages were refused for good (AMQP
    /// `basic_nack(requeue=false)`; a source without the notion treats it as
    /// an ack).
    async fn reject(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError>;

    /// The pump of `route` stops reading: it lost the lead, or is going away.
    /// What the source still holds unacknowledged for this route is returned
    /// to it (redelivered later, to whoever leads then), and the route's own
    /// consumer or session is closed. The connection and the other routes of
    /// the bridge are left alone: only `close` ends the connection.
    async fn release(&self, route: &DriverRoute);

    /// The route is gone from the configuration for good (not just stopped
    /// or switched off): whatever the source keeps for it (a durable session,
    /// a queue binding) may be dropped. Default: nothing to drop.
    async fn discard(&self, _route: &DriverRoute) {}

    /// Whether `route` is established at the source right now (connected and
    /// subscribed). An empty `receive` proves the route works only when this
    /// is true: a source that connects in the background answers an empty
    /// batch while it is still connecting. Default: a `receive` that returned
    /// at all has an established route (AMQP: the consumer exists).
    fn route_ready(&self, _route: &DriverRoute) -> bool {
        true
    }

    /// How many received messages of `route` the driver had to drop since the
    /// last call because the pump did not keep up (only sources that cannot
    /// hold them back, like MQTT QoS 0). Default: none.
    fn take_dropped(&self, _route: &DriverRoute) -> u64 {
        0
    }

    /// How many messages of `route` the source removed before the route read
    /// them (retention) since the last call: they are gone for good. Only
    /// sources that keep a log. Default: none.
    fn take_gap(&self, _route: &DriverRoute) -> u64 {
        0
    }

    /// What was refused at the door since the last call, before the pump could see it
    /// (an unreadable message, a caller that may not send). Only sources that others
    /// connect to. Default: nothing.
    fn take_refusals(&self, _route: &DriverRoute) -> Option<Refusals> {
        None
    }

    /// Whether the read position of `route` was moved on (a newer epoch of
    /// its cursor exists), asked when the topic reports that it dropped
    /// messages of a stale epoch (`BridgeWrite::fenced`).
    /// `EpochCheck::Regressed` says the messages were not stale: the epochs
    /// disagree for another reason and the pump must not acknowledge them.
    /// `EpochCheck::Unknown` says the cursor could not be read to tell: the
    /// pump holds the messages back and asks again, with no fault shown.
    /// Default `Moved`: only a driver that numbers its messages
    /// (`InMessage::stream`) can be fenced.
    ///
    /// `epoch` is the epoch of the messages that were fenced: the cursor has
    /// moved when it is above it (a newer session, or a newer record), not
    /// when it is merely different from the session's own.
    async fn epoch_moved(&self, _route: &DriverRoute, _epoch: u32) -> EpochCheck {
        EpochCheck::Moved
    }

    /// The epoch of the cursor session `route` reads under now, `0` when it
    /// has none. Reported in the status so that a move of the read position
    /// goes above it (a lower epoch would not be taken up). Default: none.
    fn cursor_epoch(&self, _route: &DriverRoute) -> u32 {
        0
    }

    /// What is wrong with `route` without ending its session: the pump keeps
    /// the session (and gives it back when the lead is lost) and the status
    /// shows the fault until the driver stops reporting it. The driver holds
    /// back new messages meanwhile. Default: nothing.
    fn route_fault(&self, _route: &DriverRoute) -> Option<DriverError> {
        None
    }

    /// How far `route` has read each partition of its source, for the status
    /// and the backlog. Default: the source has no positions.
    fn source_positions(&self, _route: &DriverRoute) -> Vec<SourcePosition> {
        Vec::new()
    }

    /// The last time an administrator moved the read position of `route`, as
    /// the cursor of the live session has it. Default: the source has none.
    fn cursor_reset(&self, _route: &DriverRoute) -> Option<CursorReset> {
        None
    }

    /// Where `to` puts the read position of `route` in every partition of its
    /// source, with the end of each partition: asks the source, changes
    /// nothing. The caller writes the answer to the cursor. Default: the
    /// source has no read position to move.
    async fn plan_reset(
        &self,
        _route: &DriverRoute,
        _to: ResetTo,
    ) -> Result<Vec<SourcePosition>, DriverError> {
        Err(DriverError::unsupported(
            "this source has no read position to move",
        ))
    }

    /// Checks where each route's messages go or come from, without sending
    /// or reading any: the answer has one entry per route that has such a
    /// place, in the order of `routes`. Default: nothing to check (the source
    /// has no places that can be missing, like MQTT topics).
    async fn probe(
        &self,
        _routes: &[DriverRoute],
    ) -> Vec<(String, Result<PlaceState, DriverError>)> {
        Vec::new()
    }

    /// How many messages of `route` the external system already held since the
    /// last call (a journal ignored the row: it was written before). Default:
    /// none.
    fn take_deduplicated(&self, _route: &DriverRoute) -> u64 {
        0
    }

    /// How many messages of `route` were stored without their content since
    /// the last call because the system refused them as they were (a journal
    /// row kept as metadata, `omitted_error`). Default: none.
    fn take_degraded(&self, _route: &DriverRoute) -> u64 {
        0
    }

    /// What the driver did on its own since the last call and the audit log
    /// should say (the maintenance of a journal). Default: nothing.
    fn take_audit(&self) -> Vec<AuditNote> {
        Vec::new()
    }

    /// Opens a connection to every endpoint the server announces besides the
    /// ones the bridge was configured with, and answers how many it reached
    /// (the brokers a Kafka cluster names: an advertised listener that points
    /// nowhere is the commonest mistake of its configuration, and nothing
    /// else shows it before the first message). Only the connection test
    /// asks. Default: the server announces none.
    async fn check_endpoints(&self) -> Result<usize, EndpointFault> {
        Ok(0)
    }

    /// The names of the traffic statistics that tables which are not theirs
    /// hold where this driver writes (a PostgreSQL journal: its schema), so the
    /// connection test says before anyone points the statistics there what
    /// would refuse them (`stats_name_taken`). Only the connection test asks.
    /// Default: `None`, a driver with no place the statistics could share.
    async fn names_taken(&self) -> Option<Result<Vec<String>, DriverError>> {
        None
    }

    /// Ends the connection (the bridge is retired or the node stops).
    async fn close(&self);

    /// The protocol and version the connection runs, for the status ("mqtt 5").
    fn protocol(&self) -> Option<String> {
        None
    }
}

/// Everything a factory needs to open a connection.
pub struct DriverSpec {
    pub kind: BridgeKind,
    /// The TentaBus instance the bridge belongs to (with `bridge_id`, what
    /// makes the names a driver gives its sessions unique).
    pub instance_id: String,
    pub bridge_id: String,
    pub endpoint: Map<String, Value>,
    pub auth: Map<String, Value>,
    pub limits: Map<String, Value>,
    pub tls: Option<TlsBuilt>,
    pub secrets: BTreeMap<String, BridgeSecret>,
    /// The hosts of `endpoint`, each resolved once and checked
    /// (`addr_guard`). A driver MUST connect to these addresses and to no
    /// other: the host text is only for SNI and certificate verification. A
    /// second lookup could answer differently (DNS rebinding) and walk past
    /// the checks. Kafka is the one exception: the brokers the cluster
    /// announces are not among these, and the driver resolves every one of
    /// them again through the same guard (`addr_guard::resolve_checked` under
    /// `env`), at the moment it connects.
    pub addresses: Vec<ResolvedHost>,
    /// The environment of the node. A driver that has to find addresses the
    /// runtime did not resolve (the brokers a Kafka cluster announces) checks
    /// them with `addr_guard` under this environment.
    pub env: NodeEnvironment,
    /// Where an in route keeps its read position, for a source that has none
    /// of its own for the bridge (Kafka). `None` where there is nothing to
    /// keep (and in the connection test, which reads nothing).
    pub cursor: Option<Arc<dyn CursorStore>>,
    /// The TLS of a bridge others connect to (`BridgeConfig::listens`); `tls` is then
    /// `None`.
    pub server_tls: Option<ServerTls>,
}

impl std::fmt::Debug for DriverSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DriverSpec")
            .field("kind", &self.kind)
            .field("bridge_id", &self.bridge_id)
            .field("addresses", &self.addresses)
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHost {
    pub host: String,
    pub addrs: Vec<SocketAddr>,
}

#[async_trait]
pub trait DriverFactory: Send + Sync {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError>;

    /// The kinds this factory can open a connection for (the connection test
    /// asks this). Empty for a factory that opens none.
    fn kinds(&self) -> Vec<BridgeKind> {
        Vec::new()
    }

    /// The kinds the screens may offer: `kinds` minus those registered ahead
    /// of their screens. What `BusCapabilitiesWire::bridge_kinds` reports.
    fn advertised_kinds(&self) -> Vec<BridgeKind> {
        self.kinds()
    }
}

/// The factory of a build that has no driver (until M5-M registers one): every
/// connect says so, and the bridge shows `driver_unavailable`.
pub struct UnavailableDriverFactory;

#[async_trait]
impl DriverFactory for UnavailableDriverFactory {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        Err(DriverError::unsupported(format!(
            "this build has no driver for {} bridges",
            spec.kind.as_str()
        )))
    }
}

// ---------------------------------------------------------------------------
// The connection the pumps of one bridge share
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct AuthState {
    refusals: u32,
    next_try: Option<Instant>,
}

/// What the status says about access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessState {
    Ok,
    /// Refused fewer than three times in a row: still retrying with backoff.
    Refused {
        count: u32,
    },
    /// Refused three times: one attempt per ten minutes, `next_try` is when.
    Paused {
        next_try: Instant,
    },
}

/// One external connection per (bridge, node), opened on first use and
/// reopened after a failure. The auth counter lives here so that all pumps
/// of the bridge share it: three refusals in a row stop everyone's attempts
/// for ten minutes (a broker account is not locked by a flood of logins).
pub struct SharedConnection {
    factory: Arc<dyn DriverFactory>,
    spec: tokio::sync::Mutex<DriverSpec>,
    hosts: Vec<(String, u16)>,
    env: NodeEnvironment,
    clock: Arc<dyn Clock>,
    slot: tokio::sync::Mutex<Option<Arc<dyn BridgeDriver>>>,
    auth: parking_lot::Mutex<AuthState>,
    /// Where a dropped connection is counted (the instance's exported
    /// `reconnects_total`); unset for a connection nobody counts.
    reconnects: std::sync::OnceLock<Arc<std::sync::atomic::AtomicU64>>,
}

impl SharedConnection {
    pub fn new(
        factory: Arc<dyn DriverFactory>,
        spec: DriverSpec,
        hosts: Vec<(String, u16)>,
        env: NodeEnvironment,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        Arc::new(Self {
            factory,
            spec: tokio::sync::Mutex::new(spec),
            hosts,
            env,
            clock,
            slot: tokio::sync::Mutex::new(None),
            auth: parking_lot::Mutex::new(AuthState::default()),
            reconnects: std::sync::OnceLock::new(),
        })
    }

    /// Counts every connection a pump drops (`invalidate`) in `counter`.
    pub fn count_reconnects_in(&self, counter: Arc<std::sync::atomic::AtomicU64>) {
        let _ = self.reconnects.set(counter);
    }

    /// Whether access is refused now, and how.
    pub fn access(&self) -> AccessState {
        let auth = self.auth.lock();
        match (auth.refusals, auth.next_try) {
            (0, _) => AccessState::Ok,
            (n, Some(next_try)) if n >= AUTH_REFUSALS_BEFORE_PAUSE => {
                AccessState::Paused { next_try }
            }
            (count, _) => AccessState::Refused { count },
        }
    }

    /// The driver, connecting first when there is none. A bridge in the
    /// access-refused pause answers without touching the network.
    pub async fn get(&self) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        let mut slot = self.slot.lock().await;
        if let Some(driver) = slot.as_ref() {
            return Ok(driver.clone());
        }
        let now = self.clock.now();
        if let AccessState::Paused { next_try } = self.access() {
            if now < next_try {
                return Err(DriverError::auth(
                    "access was refused; the next attempt is not due yet",
                ));
            }
        }
        // Resolved again at every connect: a name that moved is followed, a
        // name that now points somewhere forbidden is not.
        let mut resolved = Vec::with_capacity(self.hosts.len());
        for (host, port) in &self.hosts {
            let addrs = addr_guard::resolve_checked(host, *port, self.env)
                .await
                .map_err(|e| DriverError::config("address_not_allowed", e.to_string()))?;
            resolved.push(ResolvedHost {
                host: host.clone(),
                addrs,
            });
        }
        let driver = {
            let mut spec = self.spec.lock().await;
            spec.addresses = resolved;
            self.factory.connect(&spec).await
        };
        match driver {
            Ok(driver) => {
                *slot = Some(driver.clone());
                Ok(driver)
            }
            Err(e) => {
                if e.class == ErrorClass::Auth {
                    self.note_auth_refused_at(now);
                }
                Err(e)
            }
        }
    }

    /// An established connection answered with a refusal (credentials
    /// revoked, ACL changed): counts like a refused connect.
    pub fn note_auth_refused(&self) {
        self.note_auth_refused_at(self.clock.now());
    }

    fn note_auth_refused_at(&self, now: Instant) {
        let mut auth = self.auth.lock();
        auth.refusals = auth.refusals.saturating_add(1);
        if auth.refusals >= AUTH_REFUSALS_BEFORE_PAUSE {
            auth.next_try = Some(now + AUTH_RETRY);
        }
    }

    /// A driver call worked: the refusals are forgotten.
    pub fn note_ok(&self) {
        let mut auth = self.auth.lock();
        if auth.refusals != 0 {
            *auth = AuthState::default();
        }
    }

    /// Drops `failed` when it is still the current connection, so the next
    /// `get` opens a new one. A pump that failed on an older connection does
    /// not tear down a newer one another pump opened since.
    pub async fn invalidate(&self, failed: &Arc<dyn BridgeDriver>) {
        let mut slot = self.slot.lock().await;
        if slot.as_ref().is_some_and(|d| Arc::ptr_eq(d, failed)) {
            if let Some(driver) = slot.take() {
                if let Some(counter) = self.reconnects.get() {
                    counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                driver.close().await;
            }
        }
    }

    pub async fn close(&self) {
        if let Some(driver) = self.slot.lock().await.take() {
            driver.close().await;
        }
    }

    /// Tells the connection that `route` is gone for good, so the source can
    /// drop what it keeps for it. Connects when there is no live connection
    /// (an invalidated one would leave the session behind), within the
    /// caller's budget; a connection that cannot be had is not an error here.
    pub async fn discard(&self, route: &DriverRoute) {
        if let Ok(driver) = self.get().await {
            driver.discard(route).await;
        }
    }

    /// What the live connection says about its protocol; `None` without one
    /// (or while a connect is in progress).
    pub fn protocol(&self) -> Option<String> {
        self.slot.try_lock().ok()?.as_ref()?.protocol()
    }
}

// ---------------------------------------------------------------------------
// MockDriver
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod mock {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// What the next `send` does.
    pub enum SendScript {
        /// The connection fails: `Err` for the whole call.
        Fail(DriverError),
        /// The call answers with these outcomes, one per message; a count that
        /// differs from the batch is answered as it is and delivers nothing.
        Outcomes(Vec<SendOutcome>),
        /// The call waits for this notification, then delivers everything.
        Hold(Arc<tokio::sync::Notify>),
    }

    #[derive(Default)]
    struct State {
        sent: Vec<OutMessage>,
        send_script: VecDeque<SendScript>,
        send_calls: usize,
        batch_sizes: Vec<usize>,
        released: usize,
        inbound: VecDeque<InMessage>,
        acked: Vec<AckToken>,
        rejected: Vec<AckToken>,
        ack_fail: VecDeque<DriverError>,
        /// `Some`: that receive fails; `None`: it answers an empty batch.
        receive_fail: VecDeque<Option<DriverError>>,
        route_unready: bool,
        /// `epoch_moved` answers `false` (the cursor has no newer epoch).
        epoch_still: bool,
        route_fault: Option<DriverError>,
        receive_ahead: bool,
        received_calls: usize,
        /// Opened by a receive that ended, closed by `release`.
        session_open: bool,
        closed: bool,
        discarded: Vec<String>,
    }

    /// A scripted driver: records what it was asked and answers from a script.
    #[derive(Default)]
    pub struct MockDriver {
        state: parking_lot::Mutex<State>,
    }

    impl MockDriver {
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }
        pub fn script_send(&self, script: SendScript) {
            self.state.lock().send_script.push_back(script);
        }
        pub fn push_inbound(&self, messages: Vec<InMessage>) {
            self.state.lock().inbound.extend(messages);
        }
        /// Whether `epoch_moved` says the position was moved (default yes).
        pub fn set_epoch_moved(&self, moved: bool) {
            self.state.lock().epoch_still = !moved;
        }
        /// Whether the driver lets the pump receive ahead (default no).
        pub fn set_receive_ahead(&self, ahead: bool) {
            self.state.lock().receive_ahead = ahead;
        }
        /// What `route_fault` says (default: nothing).
        pub fn set_route_fault(&self, fault: Option<DriverError>) {
            self.state.lock().route_fault = fault;
        }
        /// Every message delivered so far, in order.
        pub fn sent(&self) -> Vec<OutMessage> {
            self.state.lock().sent.clone()
        }
        pub fn send_calls(&self) -> usize {
            self.state.lock().send_calls
        }
        pub fn released(&self) -> usize {
            self.state.lock().released
        }
        pub fn receive_calls(&self) -> usize {
            self.state.lock().received_calls
        }
        /// Whether a receive has ended since the last `release`: a route given
        /// back must not find its session open again.
        pub fn session_open(&self) -> bool {
            self.state.lock().session_open
        }
        pub fn acked(&self) -> Vec<AckToken> {
            self.state.lock().acked.clone()
        }
        pub fn rejected(&self) -> Vec<AckToken> {
            self.state.lock().rejected.clone()
        }
        pub fn closed(&self) -> bool {
            self.state.lock().closed
        }
    }

    #[async_trait]
    impl BridgeDriver for MockDriver {
        async fn send(
            &self,
            _route: &DriverRoute,
            batch: Vec<OutMessage>,
        ) -> Result<Vec<SendOutcome>, DriverError> {
            let script = {
                let mut state = self.state.lock();
                state.send_calls += 1;
                state.batch_sizes.push(batch.len());
                state.send_script.pop_front()
            };
            let outcomes = match script {
                Some(SendScript::Fail(e)) => return Err(e),
                Some(SendScript::Outcomes(outcomes)) if outcomes.len() != batch.len() => {
                    return Ok(outcomes)
                }
                Some(SendScript::Outcomes(outcomes)) => outcomes,
                Some(SendScript::Hold(gate)) => {
                    gate.notified().await;
                    vec![SendOutcome::Delivered; batch.len()]
                }
                None => vec![SendOutcome::Delivered; batch.len()],
            };
            let mut state = self.state.lock();
            for (message, outcome) in batch.into_iter().zip(&outcomes) {
                if *outcome == SendOutcome::Delivered {
                    state.sent.push(message);
                }
            }
            Ok(outcomes)
        }

        async fn receive(
            &self,
            _route: &DriverRoute,
            limits: ReceiveLimits,
        ) -> Result<Vec<InMessage>, DriverError> {
            let scripted = {
                let mut state = self.state.lock();
                state.received_calls += 1;
                state.receive_fail.pop_front()
            };
            match scripted {
                Some(Some(e)) => return Err(e),
                Some(None) => {
                    tokio::time::sleep(limits.wait.min(Duration::from_millis(5))).await;
                    self.state.lock().session_open = true;
                    return Ok(Vec::new());
                }
                None => {}
            }
            {
                let mut state = self.state.lock();
                let mut out = Vec::new();
                let mut bytes = 0usize;
                while out.len() < limits.max_messages {
                    let Some(next) = state.inbound.front() else {
                        break;
                    };
                    if !out.is_empty() && bytes + next.payload.len() > limits.max_bytes {
                        break;
                    }
                    bytes += next.payload.len();
                    out.push(state.inbound.pop_front().expect("front was Some"));
                }
                if !out.is_empty() {
                    state.session_open = true;
                    return Ok(out);
                }
            }
            tokio::time::sleep(limits.wait.min(Duration::from_millis(5))).await;
            self.state.lock().session_open = true;
            Ok(Vec::new())
        }

        async fn ack(&self, _route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
            let mut state = self.state.lock();
            if let Some(e) = state.ack_fail.pop_front() {
                return Err(e);
            }
            state.acked.extend_from_slice(tokens);
            Ok(())
        }

        async fn reject(
            &self,
            _route: &DriverRoute,
            tokens: &[AckToken],
        ) -> Result<(), DriverError> {
            self.state.lock().rejected.extend_from_slice(tokens);
            Ok(())
        }

        fn route_ready(&self, _route: &DriverRoute) -> bool {
            !self.state.lock().route_unready
        }

        fn receive_ahead(&self) -> bool {
            self.state.lock().receive_ahead
        }

        async fn epoch_moved(&self, _route: &DriverRoute, _epoch: u32) -> EpochCheck {
            if self.state.lock().epoch_still {
                EpochCheck::Regressed
            } else {
                EpochCheck::Moved
            }
        }

        fn route_fault(&self, _route: &DriverRoute) -> Option<DriverError> {
            self.state.lock().route_fault.clone()
        }

        async fn release(&self, _route: &DriverRoute) {
            let mut state = self.state.lock();
            state.released += 1;
            state.session_open = false;
        }

        async fn discard(&self, route: &DriverRoute) {
            self.state.lock().discarded.push(route.route_id.clone());
        }

        async fn close(&self) {
            self.state.lock().closed = true;
        }
    }

    /// Opens the same `MockDriver` every time, after the scripted failures.
    pub struct MockFactory {
        pub driver: Arc<MockDriver>,
        failures: parking_lot::Mutex<VecDeque<DriverError>>,
        connects: AtomicUsize,
    }

    impl MockFactory {
        pub fn new(driver: Arc<MockDriver>) -> Arc<Self> {
            Arc::new(Self {
                driver,
                failures: parking_lot::Mutex::new(VecDeque::new()),
                connects: AtomicUsize::new(0),
            })
        }
        /// Fails every connect from now on with `error`.
        pub fn fail_connects(&self, error: DriverError, times: usize) {
            let mut failures = self.failures.lock();
            for _ in 0..times {
                failures.push_back(error.clone());
            }
        }
        pub fn connects(&self) -> usize {
            self.connects.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl DriverFactory for MockFactory {
        async fn connect(&self, _spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = self.failures.lock().pop_front() {
                return Err(e);
            }
            Ok(Arc::new(Handle(self.driver.clone())) as Arc<dyn BridgeDriver>)
        }
    }

    /// One connection's handle on the shared `MockDriver`: every connect gets
    /// its own `Arc`, as a real driver would be a new object.
    struct Handle(Arc<MockDriver>);

    #[async_trait]
    impl BridgeDriver for Handle {
        async fn send(
            &self,
            route: &DriverRoute,
            batch: Vec<OutMessage>,
        ) -> Result<Vec<SendOutcome>, DriverError> {
            self.0.send(route, batch).await
        }
        async fn receive(
            &self,
            route: &DriverRoute,
            limits: ReceiveLimits,
        ) -> Result<Vec<InMessage>, DriverError> {
            self.0.receive(route, limits).await
        }
        async fn ack(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
            self.0.ack(route, tokens).await
        }
        async fn reject(
            &self,
            route: &DriverRoute,
            tokens: &[AckToken],
        ) -> Result<(), DriverError> {
            self.0.reject(route, tokens).await
        }
        fn route_ready(&self, route: &DriverRoute) -> bool {
            self.0.route_ready(route)
        }
        fn receive_ahead(&self) -> bool {
            self.0.receive_ahead()
        }
        async fn epoch_moved(&self, route: &DriverRoute, epoch: u32) -> EpochCheck {
            self.0.epoch_moved(route, epoch).await
        }
        fn cursor_epoch(&self, route: &DriverRoute) -> u32 {
            self.0.cursor_epoch(route)
        }
        fn route_fault(&self, route: &DriverRoute) -> Option<DriverError> {
            self.0.route_fault(route)
        }
        async fn release(&self, route: &DriverRoute) {
            self.0.release(route).await
        }
        async fn discard(&self, route: &DriverRoute) {
            self.0.discard(route).await
        }
        async fn close(&self) {
            self.0.close().await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::bus::bridge::backoff::ManualClock;

    fn spec() -> DriverSpec {
        DriverSpec {
            kind: BridgeKind::Mqtt,
            instance_id: "i".to_string(),
            bridge_id: "b".to_string(),
            endpoint: Map::new(),
            auth: Map::new(),
            limits: Map::new(),
            tls: None,
            secrets: BTreeMap::new(),
            addresses: Vec::new(),
            env: NodeEnvironment::Dev,
            cursor: None,
            server_tls: None,
        }
    }

    #[tokio::test]
    async fn a_forbidden_address_is_a_config_error_and_never_reaches_the_driver() {
        let factory = MockFactory::new(MockDriver::new());
        let conn = SharedConnection::new(
            factory.clone(),
            spec(),
            vec![("169.254.169.254".to_string(), 80)],
            NodeEnvironment::Dev,
            Arc::new(ManualClock::default()),
        );
        let err = conn.get().await.err().unwrap();
        assert_eq!(err.class, ErrorClass::Config);
        assert_eq!(factory.connects(), 0);
    }

    #[test]
    fn debug_of_a_spec_does_not_show_secret_values() {
        let mut s = spec();
        s.secrets.insert(
            "password".to_string(),
            BridgeSecret::new("hunter2".to_string()),
        );
        let shown = format!("{s:?}");
        assert!(!shown.contains("hunter2"));
        assert!(shown.contains("password"));
    }
}
