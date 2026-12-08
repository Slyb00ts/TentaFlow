// =============================================================================
// File: bus/bridge/amqp.rs - the AMQP 0-9-1 (RabbitMQ) driver of TentaBus bridges
// =============================================================================
// PLAN-M5-MOSTKI section 17. One `AmqpDriver` is the external connection of a
// bridge on this node and owns two AMQP connections:
//
//   * the CONTROL connection, opened by the factory: every in route's channel
//     (one consumer each), the passive declares and the queue creation. It
//     never publishes, so RabbitMQ never blocks it.
//   * the PUBLISH connection, opened by the first `send`: one confirm-mode
//     channel per out route. RabbitMQ blocks a connection that publishes
//     during a memory or disk alarm; keeping that apart from the control
//     connection keeps the acknowledgements of the in routes flowing.
//
// The transport is our own (`Connection::connector`): TCP to the address the
// runtime approved (`addr_guard`), TLS from `tls.rs` (ring, `BridgeVerifier`,
// the SPKI pin) with the SNI name. No `amqps://` URI is ever built, and
// lapin's automatic recovery is off: reconnecting belongs to the runtime, which
// resolves the hosts anew (`SharedConnection::get`).
//
// A driver never retries on its own. Secrets come from `DriverSpec::secrets`
// only; no error text or log line carries them or a string the broker sent.
// =============================================================================

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::FuturesUnordered;
use futures::{FutureExt, StreamExt};
use lapin::options::{
    BasicAckOptions, BasicCancelOptions, BasicConsumeOptions, BasicNackOptions,
    BasicPublishOptions, BasicQosOptions, ConfirmSelectOptions, ExchangeDeclareOptions,
    QueueDeclareOptions,
};
use lapin::tcp::{AsyncTcpStream, RustlsConnector};
use lapin::types::{AMQPValue, FieldTable, LongString, ShortString};
use lapin::uri::{
    AMQPAuthority, AMQPQueryString, AMQPScheme, AMQPUri, AMQPUserInfo, SASLMechanism,
};
use lapin::{BasicProperties, Confirmation};
use lapin::{Connection, ConnectionProperties};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::driver::{
    AckToken, BridgeDriver, DriverError, DriverFactory, DriverRoute, DriverSpec, InMessage,
    OutMessage, PlaceState, ReceiveLimits, SendOutcome,
};
use super::model::{BridgeConfig, BridgeKind, RouteDirection};
use super::net::{self, NetFault};
use super::supervisor::parse_hosts;

const DEFAULT_HEARTBEAT_S: u64 = 30;
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_PREFETCH: u64 = 500;
const MAX_PREFETCH: u64 = 2000;
/// The longest a short string (a name, a routing key, a header name) can be
/// on the wire.
const SHORTSTR_MAX: usize = 255;
/// How long a closing connection gets to say goodbye.
const CLOSE_GRACE: Duration = Duration::from_secs(2);
/// How often a wait for the broker looks at whether the connection is still up.
const LIVENESS_TICK: Duration = Duration::from_millis(250);
/// What a wait gives lapin, once the connection is down and its socket shut, to
/// fail the calls it still holds with their own error before the wait ends on
/// its own.
const SEVER_GRACE: Duration = Duration::from_secs(1);
/// How long `send` waits for a channel it gives up on to close.
const RETIRE_CLOSE_BOUND: Duration = Duration::from_millis(500);
/// The header that carries the bridge message id (the receiver's dedup key).
const MSG_ID_HEADER: &str = "tf-msg-id";
/// Where a correlation id too long for the property travels.
const CORRELATION_HEADER: &str = "correlation-id";

/// A short string on the wire is at most 255 bytes, and a NUL has no place in
/// a name.
fn check_sendable_short_string(text: &str) -> Result<(), ()> {
    if text.len() <= SHORTSTR_MAX && !text.contains('\0') {
        Ok(())
    } else {
        Err(())
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// What `validate_config` refuses: the path of the setting, a stable code and
/// a sentence. Never carries a value that could be a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct AmqpConfigError {
    pub field: String,
    /// `invalid` unless a caller needs to tell the refusal apart.
    pub code: &'static str,
    pub message: String,
}

fn bad<T>(field: impl Into<String>, message: impl Into<String>) -> Result<T, AmqpConfigError> {
    bad_code(field, "invalid", message)
}

fn bad_code<T>(
    field: impl Into<String>,
    code: &'static str,
    message: impl Into<String>,
) -> Result<T, AmqpConfigError> {
    Err(AmqpConfigError {
        field: field.into(),
        code,
        message: message.into(),
    })
}

fn number(
    map: &Map<String, Value>,
    section: &str,
    key: &str,
    range: std::ops::RangeInclusive<u64>,
    default: u64,
) -> Result<u64, AmqpConfigError> {
    net::number(map, section, key, range, default).or_else(|e| bad(e.field, e.message))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMode {
    Plain {
        username: String,
    },
    /// The broker takes the identity from the client certificate.
    External,
}

/// The connection-wide settings (`endpoint` and `auth` of the bridge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmqpSettings {
    pub vhost: String,
    pub heartbeat_s: u16,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub auth: AuthMode,
}

const ENDPOINT_KEYS: &[&str] = &[
    "hosts",
    "port",
    "vhost",
    "heartbeat_s",
    "connect_timeout_ms",
    "request_timeout_ms",
];

/// A name the broker takes: at most 255 bytes, no control character.
fn plain_name(value: &str) -> bool {
    value.len() <= SHORTSTR_MAX && !value.chars().any(char::is_control)
}

/// An optional text setting of `map`: `None` when absent or null.
fn text_of<'a>(
    map: &'a Map<String, Value>,
    field: &str,
    key: &str,
) -> Result<Option<&'a str>, AmqpConfigError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => bad(format!("{field}.{key}"), "must be text"),
    }
}

fn flag_of(
    map: &Map<String, Value>,
    field: &str,
    key: &str,
    default: bool,
) -> Result<bool, AmqpConfigError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => bad(format!("{field}.{key}"), "must be true or false"),
    }
}

impl AmqpSettings {
    pub fn parse(
        endpoint: &Map<String, Value>,
        auth: &Map<String, Value>,
    ) -> Result<Self, AmqpConfigError> {
        for key in endpoint.keys() {
            if !ENDPOINT_KEYS.contains(&key.as_str()) {
                return bad(format!("endpoint.{key}"), "is not an AMQP setting");
            }
        }
        let vhost = text_of(endpoint, "endpoint", "vhost")?.unwrap_or("/");
        if vhost.is_empty() || !plain_name(vhost) {
            return bad(
                "endpoint.vhost",
                "must be 1 to 255 bytes without control characters",
            );
        }
        // `parse_hosts` reads the port too, but silently drops a value it cannot
        // take; here an out-of-range one is named.
        number(endpoint, "endpoint", "port", 1..=65_535, 0)?;
        let heartbeat = number(
            endpoint,
            "endpoint",
            "heartbeat_s",
            5..=1200,
            DEFAULT_HEARTBEAT_S,
        )?;
        let connect = number(
            endpoint,
            "endpoint",
            "connect_timeout_ms",
            1_000..=120_000,
            DEFAULT_CONNECT_TIMEOUT_MS,
        )?;
        let request = number(
            endpoint,
            "endpoint",
            "request_timeout_ms",
            1_000..=300_000,
            DEFAULT_REQUEST_TIMEOUT_MS,
        )?;

        for key in auth.keys() {
            if !matches!(key.as_str(), "mechanism" | "username") {
                return bad(format!("auth.{key}"), "is not an AMQP setting");
            }
        }
        let username = text_of(auth, "auth", "username")?.filter(|u| !u.is_empty());
        if username.is_some_and(|u| u.trim() != u) {
            // A silent trim would log in as another user than the one typed.
            return bad(
                "auth.username",
                "must not start or end with a space or another whitespace character",
            );
        }
        let mechanism = match auth.get("mechanism") {
            None | Some(Value::Null) => "plain",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return bad("auth.mechanism", "must be plain or external"),
        };
        let auth = match (mechanism, username) {
            ("plain", Some(u)) => {
                if u.len() > SHORTSTR_MAX || u.contains('\0') {
                    return bad("auth.username", "is not a valid AMQP user name");
                }
                AuthMode::Plain {
                    username: u.to_string(),
                }
            }
            ("plain", None) => return bad("auth.username", "is required for plain login"),
            ("external", None) => AuthMode::External,
            ("external", Some(_)) => {
                return bad(
                    "auth.username",
                    "is not used with a client certificate login",
                )
            }
            _ => return bad("auth.mechanism", "must be plain or external"),
        };
        Ok(Self {
            vhost: vhost.to_string(),
            heartbeat_s: heartbeat as u16,
            connect_timeout: Duration::from_millis(connect),
            request_timeout: Duration::from_millis(request),
            auth,
        })
    }
}

fn external_object<'a>(
    external: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, AmqpConfigError> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    match external {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(EMPTY.get_or_init(Map::new)),
        _ => bad(field, "must be an object"),
    }
}

/// `external` of an out route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutSettings {
    /// The exchange to publish to; empty is the default exchange.
    pub exchange: String,
    /// The routing key; a mapping `destination` expression overrides it.
    pub routing_key: String,
    /// Have the broker return a message no queue takes (otherwise it drops it
    /// without a word).
    pub mandatory: bool,
}

impl OutSettings {
    pub fn parse(external: &Value, has_destination: bool) -> Result<Self, AmqpConfigError> {
        let map = external_object(external, "external")?;
        for key in map.keys() {
            if !matches!(key.as_str(), "exchange" | "routing_key" | "mandatory") {
                return bad(format!("external.{key}"), "is not an AMQP out setting");
            }
        }
        let exchange = text_of(map, "external", "exchange")?.unwrap_or_default();
        let routing_key = text_of(map, "external", "routing_key")?.unwrap_or_default();
        if !plain_name(exchange) {
            return bad(
                "external.exchange",
                "at most 255 bytes, no control characters",
            );
        }
        if !plain_name(routing_key) {
            return bad(
                "external.routing_key",
                "at most 255 bytes, no control characters",
            );
        }
        if exchange.is_empty() && routing_key.is_empty() && !has_destination {
            // The default exchange routes by the name of the queue: no key, no
            // place to go.
            return bad_code(
                "external.routing_key",
                "routing_key_empty",
                "with the default exchange an out route needs a routing key or a destination \
                 expression",
            );
        }
        Ok(Self {
            exchange: exchange.to_string(),
            routing_key: routing_key.to_string(),
            mandatory: flag_of(map, "external", "mandatory", true)?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueType {
    Quorum,
    Classic,
}

impl QueueType {
    pub fn as_str(self) -> &'static str {
        match self {
            QueueType::Quorum => "quorum",
            QueueType::Classic => "classic",
        }
    }
}

/// `external` of an in route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InSettings {
    pub queue: String,
    pub prefetch: u16,
    /// Create the queue (durable) when it does not exist.
    pub create_queue: bool,
    pub queue_type: QueueType,
}

impl InSettings {
    pub fn parse(external: &Value) -> Result<Self, AmqpConfigError> {
        let map = external_object(external, "external")?;
        for key in map.keys() {
            if !matches!(
                key.as_str(),
                "queue" | "prefetch" | "create_queue" | "queue_type"
            ) {
                return bad(format!("external.{key}"), "is not an AMQP in setting");
            }
        }
        let queue = match text_of(map, "external", "queue")? {
            Some(q) if !q.is_empty() => q,
            _ => return bad("external.queue", "an in route needs a queue"),
        };
        if !plain_name(queue) {
            return bad("external.queue", "at most 255 bytes, no control characters");
        }
        let prefetch = number(
            map,
            "external",
            "prefetch",
            1..=MAX_PREFETCH,
            DEFAULT_PREFETCH,
        )?;
        let create_queue = flag_of(map, "external", "create_queue", false)?;
        if create_queue && queue.starts_with("amq.") {
            return bad_code(
                "external.queue",
                "queue_reserved",
                "names starting with amq. cannot be created",
            );
        }
        let queue_type = match text_of(map, "external", "queue_type")? {
            None => QueueType::Quorum,
            Some(_) if !create_queue => {
                return bad(
                    "external.queue_type",
                    "only applies to a queue the bridge creates",
                )
            }
            Some("quorum") => QueueType::Quorum,
            Some("classic") => QueueType::Classic,
            Some(_) => return bad("external.queue_type", "must be quorum or classic"),
        };
        Ok(Self {
            queue: queue.to_string(),
            prefetch: prefetch as u16,
            create_queue,
            queue_type,
        })
    }
}

/// The checks of the saved configuration of an AMQP bridge: the settings of
/// the connection and of every route, and the rule that two in routes of one
/// bridge do not read the same queue.
pub fn validate_config(config: &BridgeConfig) -> Result<(), AmqpConfigError> {
    let settings = AmqpSettings::parse(&config.endpoint, &config.auth)?;
    parse_hosts(&config.endpoint).or_else(|e| bad("endpoint.hosts", e))?;
    // A scheme, a login or a path typed into the host is a mistake worth
    // naming; the text itself is never quoted (it may hold a password).
    let hosts = config
        .endpoint
        .get("hosts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    for host in hosts {
        if host.contains(['@', '/']) {
            return bad(
                "endpoint.hosts",
                "enter only the address, without amqp://, a login or a path",
            );
        }
    }
    if settings.auth == AuthMode::External
        && config.tls.get("mode").and_then(Value::as_str) != Some("mutual")
    {
        return bad(
            "auth.mechanism",
            "a client certificate login needs the TLS mode mutual",
        );
    }
    if let Some(limits) = &config.limits {
        for key in ["max_inflight_bytes", "max_inflight_msgs", "max_msg_bytes"] {
            if limits.get(key).is_some_and(|v| v.as_u64().is_none()) {
                return bad(format!("limits.{key}"), "must be a whole number");
            }
        }
    }

    let mut queues: HashSet<String> = HashSet::new();
    for (index, route) in config.routes.iter().enumerate() {
        let at = |e: AmqpConfigError| AmqpConfigError {
            field: format!("routes[{index}].{}", e.field),
            code: e.code,
            message: e.message,
        };
        match route.direction {
            RouteDirection::Out => {
                let has_destination = route
                    .mapping
                    .get("destination")
                    .is_some_and(|d| !d.is_null());
                OutSettings::parse(&route.external, has_destination).map_err(at)?;
            }
            RouteDirection::In => {
                let parsed = InSettings::parse(&route.external).map_err(at)?;
                // A switched-off route counts too: switching it on later must
                // not make the saved configuration invalid.
                if !queues.insert(parsed.queue) {
                    return Err(at(AmqpConfigError {
                        field: "external.queue".to_string(),
                        code: "queue_duplicate",
                        message: "another route of this bridge already receives from this queue"
                            .to_string(),
                    }));
                }
            }
        }
    }
    Ok(())
}

/// What the connection test looks at for one route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProbeTarget {
    Queue { name: String, create: bool },
    Exchange(String),
}

/// The place a route's `external` settings name: an in route's queue, an out
/// route's exchange, or with the default exchange the queue its key names.
/// `None` when the route names none (its destination expression decides).
pub(super) fn probe_target(external: &Value) -> Result<Option<ProbeTarget>, DriverError> {
    let invalid =
        |e: AmqpConfigError| DriverError::config("route_invalid", e.to_string()).for_route();
    if external.get("queue").is_some() {
        let settings = InSettings::parse(external).map_err(invalid)?;
        return Ok(Some(ProbeTarget::Queue {
            name: settings.queue,
            create: settings.create_queue,
        }));
    }
    let out = OutSettings::parse(external, true).map_err(invalid)?;
    Ok(if !out.exchange.is_empty() {
        Some(ProbeTarget::Exchange(out.exchange))
    } else if !out.routing_key.is_empty() {
        Some(ProbeTarget::Queue {
            name: out.routing_key,
            create: false,
        })
    } else {
        None
    })
}

// ---------------------------------------------------------------------------
// Error classification
// ---------------------------------------------------------------------------

/// Where in the life of a connection a failure happened: the same AMQP reply
/// code means a refused login while connecting and a missing exchange while
/// publishing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Dialling, TLS, SASL, `connection.open`.
    Connect,
    /// Publishing to an exchange.
    Publish,
    /// Declaring, consuming from or setting up a queue.
    Queue,
}

/// What went wrong, in the terms the runtime understands. The texts are fixed
/// words: nothing a broker or the system said is passed on, because it may
/// quote what was sent to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// 403 while connecting: bad user name or password, EXTERNAL refused.
    AuthRefused,
    /// 530 NOT_ALLOWED while opening the connection: the virtual host does not
    /// exist or the login has no right to it. The credentials were accepted,
    /// so retrying or pausing does not help.
    VhostNotAllowed,
    /// The broker sent something this client could not follow (a plain AMQP
    /// client on a TLS port, a frame error).
    Protocol,
    TlsCertificate,
    TlsHandshake,
    Network,
    /// The connection or channel was closed (reset, end of stream, closed by
    /// the broker).
    Closed,
    /// A hard error of the broker (shutting down, resource error).
    ServerUnavailable,
    Timeout,
    ExchangeNotFound,
    QueueNotFound,
    /// 403 on a channel operation: a permission on a resource, not a login.
    TopicNotAuthorized,
    /// 406 on a queue declare: the queue exists with other arguments.
    DeclareMismatch,
    /// 406 on a publish: the broker's message size limit.
    MessageTooLarge,
    /// Any other refusal of a publish.
    RouteInvalid,
    /// 405: an exclusive queue held by another connection.
    QueueLocked,
    /// The publishing connection is blocked by a memory or disk alarm.
    BrokerBlocked,
}

impl FaultKind {
    /// The stable token of the status and of the logs.
    pub fn code(self) -> &'static str {
        match self {
            Self::AuthRefused => "auth_refused",
            Self::VhostNotAllowed => "vhost_not_allowed",
            Self::Protocol => "protocol",
            Self::TlsCertificate => "tls_certificate",
            Self::TlsHandshake => "tls_handshake",
            Self::Network => "network",
            Self::Closed => "closed",
            Self::ServerUnavailable => "server_unavailable",
            Self::Timeout => "timeout",
            Self::ExchangeNotFound => "exchange_not_found",
            Self::QueueNotFound => "queue_not_found",
            Self::TopicNotAuthorized => "topic_not_authorized",
            Self::DeclareMismatch => "declare_mismatch",
            Self::MessageTooLarge => "message_too_large",
            Self::RouteInvalid => "route_invalid",
            Self::QueueLocked => "queue_locked",
            Self::BrokerBlocked => "broker_blocked",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::AuthRefused => "the broker refused the login (credentials or rights)",
            Self::VhostNotAllowed => {
                "the login has no access to the virtual host (or it does not exist)"
            }
            Self::Protocol => {
                "the broker sent something this client could not follow (is this a TLS port?)"
            }
            Self::TlsCertificate => {
                "a certificate was refused (untrusted, expired, wrong name or pin mismatch)"
            }
            Self::TlsHandshake => "the TLS handshake with the broker failed",
            Self::Network => "the connection to the broker failed",
            Self::Closed => "the connection to the broker was closed",
            Self::ServerUnavailable => "the broker is busy or shutting down",
            Self::Timeout => "the broker did not answer in time",
            Self::ExchangeNotFound => "the broker has no such exchange",
            Self::QueueNotFound => "the broker has no such queue",
            Self::TopicNotAuthorized => "the broker refused the operation: not authorized",
            Self::DeclareMismatch => "the queue exists with other settings",
            Self::MessageTooLarge => {
                "a message is larger than the broker accepts; set the bridge's largest message \
                 at or below the broker's limit"
            }
            Self::RouteInvalid => "the broker refused the route's exchange or routing key",
            Self::QueueLocked => "another connection holds the queue exclusively",
            Self::BrokerBlocked => "the broker stopped accepting messages (low memory or disk)",
        }
    }

    /// A failure of one route's own resource: the connection and the other
    /// routes are left alone.
    pub fn is_route_scope(self) -> bool {
        matches!(
            self,
            Self::ExchangeNotFound
                | Self::QueueNotFound
                | Self::TopicNotAuthorized
                | Self::DeclareMismatch
                | Self::MessageTooLarge
                | Self::RouteInvalid
                | Self::QueueLocked
                | Self::BrokerBlocked
        )
    }

    /// Retrying the same connection cannot help; the runtime is told at once.
    pub fn is_fatal(self) -> bool {
        matches!(
            self,
            Self::AuthRefused
                | Self::VhostNotAllowed
                | Self::Protocol
                | Self::TlsCertificate
                | Self::TlsHandshake
        )
    }

    /// Retrying the same connection cannot help, now that it has worked once.
    /// A handshake or a protocol error after a working connection is a broker
    /// that is restarting or a certificate rolled over: it is ridden out like
    /// a lost connection instead of being reported as a configuration error.
    pub fn is_fatal_after_connect(self) -> bool {
        self.is_fatal() && !matches!(self, Self::TlsHandshake | Self::Protocol)
    }

    pub fn into_error(self) -> DriverError {
        let error = match self {
            Self::AuthRefused => DriverError::auth(self.message()),
            Self::VhostNotAllowed
            | Self::Protocol
            | Self::TlsCertificate
            | Self::TlsHandshake
            | Self::ExchangeNotFound
            | Self::QueueNotFound
            | Self::TopicNotAuthorized
            | Self::DeclareMismatch
            | Self::MessageTooLarge
            | Self::RouteInvalid => DriverError::config(self.code(), self.message()),
            Self::Network
            | Self::Closed
            | Self::ServerUnavailable
            | Self::Timeout
            | Self::QueueLocked
            | Self::BrokerBlocked => DriverError::transient(self.code(), self.message()),
        };
        if self.is_route_scope() {
            error.for_route()
        } else {
            error
        }
    }

    /// `into_error` for a failure of a connection that has worked before.
    pub fn into_error_after_connect(self) -> DriverError {
        if matches!(self, Self::TlsHandshake | Self::Protocol) {
            DriverError::transient(self.code(), self.message())
        } else {
            self.into_error()
        }
    }

    /// Maps a failure of lapin. `phase` tells what was being done.
    pub fn from_lapin(error: &lapin::Error, phase: Phase) -> Self {
        Self::from_kind(error.kind(), phase)
    }

    pub fn from_kind(kind: &lapin::ErrorKind, phase: Phase) -> Self {
        use lapin::protocol::{AMQPErrorKind, AMQPHardError as Hard, AMQPSoftError as Soft};
        use lapin::ErrorKind as K;
        match kind {
            K::ProtocolError(amqp) => match amqp.kind() {
                AMQPErrorKind::Soft(soft) => match (soft, phase) {
                    (Soft::ACCESSREFUSED, Phase::Connect) => Self::AuthRefused,
                    (Soft::ACCESSREFUSED, _) => Self::TopicNotAuthorized,
                    (Soft::NOTFOUND, Phase::Publish) => Self::ExchangeNotFound,
                    (Soft::NOTFOUND, Phase::Queue) => Self::QueueNotFound,
                    (Soft::NOTFOUND, Phase::Connect) => Self::VhostNotAllowed,
                    (Soft::RESOURCELOCKED, _) => Self::QueueLocked,
                    (Soft::PRECONDITIONFAILED, Phase::Queue) => Self::DeclareMismatch,
                    (Soft::PRECONDITIONFAILED | Soft::CONTENTTOOLARGE, Phase::Publish)
                        if is_size_refusal(amqp.get_message().as_str())
                            || *soft == Soft::CONTENTTOOLARGE =>
                    {
                        Self::MessageTooLarge
                    }
                    (_, Phase::Publish) => Self::RouteInvalid,
                    (_, Phase::Queue) => Self::RouteInvalid,
                    (_, Phase::Connect) => Self::Protocol,
                },
                AMQPErrorKind::Hard(hard) => match (hard, phase) {
                    (Hard::NOTALLOWED | Hard::INVALIDPATH, Phase::Connect) => Self::VhostNotAllowed,
                    (Hard::CONNECTIONFORCED | Hard::RESOURCEERROR | Hard::INTERNALERROR, _) => {
                        Self::ServerUnavailable
                    }
                    _ => Self::Protocol,
                },
            },
            K::IOError(io) | K::RuntimeShutdownError(io) => match net::classify_io(io) {
                NetFault::Certificate => Self::TlsCertificate,
                NetFault::Handshake => Self::TlsHandshake,
                NetFault::Timeout => Self::Timeout,
                NetFault::Network => match io.kind() {
                    std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe => Self::Closed,
                    _ => Self::Network,
                },
            },
            K::MissingHeartbeatError => Self::Timeout,
            K::ParsingError(_) | K::InvalidProtocolVersion(_) | K::SerialisationError(_) => {
                Self::Protocol
            }
            K::AuthProviderError(_) => Self::AuthRefused,
            K::ChannelsLimitReached => Self::ServerUnavailable,
            K::InvalidChannel(_) | K::InvalidChannelState(..) | K::InvalidConnectionState(_) => {
                Self::Closed
            }
            _ => Self::Protocol,
        }
    }
}

/// RabbitMQ closes the channel with PRECONDITION_FAILED and a text about the
/// message size when a publish passes `max_message_size`. The text is only
/// looked at to classify, never shown.
fn is_size_refusal(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("message size") || text.contains("larger than configured max size")
}

/// The more telling of two failures: one that retrying cannot fix wins.
fn worse(current: Option<FaultKind>, next: FaultKind) -> FaultKind {
    net::worse(current, next, FaultKind::is_fatal)
}

// ---------------------------------------------------------------------------
// The connection
// ---------------------------------------------------------------------------

/// Everything one dial needs: where to go, how to speak TLS, who to be.
#[derive(Clone)]
struct Dial {
    addr: SocketAddr,
    /// The TLS configuration and the name sent as SNI and checked against the
    /// certificate (the bridge's `server_name`, else the configured host).
    tls: Option<(Arc<rustls::ClientConfig>, String)>,
    vhost: String,
    heartbeat_s: u16,
    host: String,
    /// The password is wiped from OUR copies when they drop. `uri()` hands lapin
    /// a plain copy inside the `AMQPUri`, which lapin keeps for the life of the
    /// connection and which this code cannot wipe.
    login: Option<(String, Zeroizing<String>)>,
    external: bool,
}

impl Dial {
    /// The URI is only a carrier for the vhost, the login, the heartbeat and
    /// the mechanism: it is built as a struct (never parsed from text, so no
    /// escaping rules apply) and never formatted into a log or an error,
    /// because its `Debug` would show a password.
    fn uri(&self) -> AMQPUri {
        let (username, password) = match &self.login {
            Some((user, password)) => (user.clone(), password.as_str().to_string()),
            None => (String::new(), String::new()),
        };
        AMQPUri {
            scheme: if self.tls.is_some() {
                AMQPScheme::AMQPS
            } else {
                AMQPScheme::AMQP
            },
            authority: AMQPAuthority {
                userinfo: AMQPUserInfo { username, password },
                host: self.host.clone(),
                port: self.addr.port(),
            },
            vhost: self.vhost.clone(),
            query: AMQPQueryString {
                heartbeat: Some(self.heartbeat_s),
                auth_mechanism: Some(if self.external {
                    SASLMechanism::External
                } else {
                    SASLMechanism::Plain
                }),
                ..AMQPQueryString::default()
            },
        }
    }
}

/// One AMQP connection.
struct Live {
    connection: Connection,
    /// A duplicate of the connection's socket (see `ConnectAbort`), kept so
    /// that a connection lapin has given up on can be shut down from here.
    socket: parking_lot::Mutex<Option<std::net::TcpStream>>,
    /// `sever` ran: this connection was ended from here, not by the broker.
    severed: AtomicBool,
}

impl Live {
    /// `Event::Error` is no sign of a dead connection: lapin also sends it when
    /// a CHANNEL closes with an error (a 404 on a passive declare, a 406), so
    /// the state of the connection itself is the only reliable answer.
    fn alive(&self) -> bool {
        self.connection.status().connected()
    }

    /// The broker sent `connection.blocked` (a memory or disk alarm) and has
    /// not lifted it: lapin sets and clears this flag itself when the frames
    /// arrive.
    fn blocked(&self) -> bool {
        self.connection.status().blocked()
    }

    /// Shuts the socket down for both directions.
    ///
    /// lapin ends a connection that went quiet (a missed heartbeat) by raising
    /// its kill switch, but its IO thread only acts on that when the socket
    /// next does something. Against a frozen broker it never does, the thread
    /// stays parked, and the calls waiting on that connection (the confirms of
    /// a batch, an acknowledgement) are not failed until the peer comes back.
    /// Shutting the socket from here is local and takes effect at once: the
    /// thread reads the end of the stream, fails everything it holds and exits.
    fn sever(&self) {
        self.severed.store(true, Ordering::SeqCst);
        if let Some(socket) = self.socket.lock().as_ref() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }

    fn severed(&self) -> bool {
        self.severed.load(Ordering::SeqCst)
    }

    /// `Connection.Close` and wait for the answer, for a moment.
    async fn close(&self) {
        if self.connection.status().connected() {
            let _ = tokio::time::timeout(CLOSE_GRACE, self.connection.close(200, "closing".into()))
                .await;
        }
    }
}

/// What ends a connection attempt that has been given up on.
///
/// lapin runs the connect closure and then the whole AMQP handshake on its own
/// IO thread. `tokio::time::timeout` only drops the caller's future: the
/// thread and its socket would stay for as long as the peer does (a TLS server
/// that never answers the ClientHello, a plain one that never speaks). So the
/// attempt keeps a duplicate handle of the socket, and giving up shuts the
/// socket down for both directions: the IO loop reads the end of the stream
/// and exits. `cancel` covers the time before there is a socket.
#[derive(Clone, Default)]
struct ConnectAbort {
    cancel: CancellationToken,
    socket: Arc<parking_lot::Mutex<Option<std::net::TcpStream>>>,
}

impl ConnectAbort {
    /// Keeps `socket` (a duplicate of the connection's own). When the attempt
    /// was already given up on, it is shut down at once.
    fn hold(&self, socket: std::net::TcpStream) -> std::io::Result<()> {
        let mut slot = self.socket.lock();
        if self.cancel.is_cancelled() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        *slot = Some(socket);
        Ok(())
    }

    /// The attempt is over, one way or the other. The duplicate is handed
    /// back: a connection that was opened keeps it (`Live::sever`), a failed
    /// attempt drops it (the connection's own handle lives on in lapin).
    fn release(&self) -> Option<std::net::TcpStream> {
        self.socket.lock().take()
    }

    /// Gives up: whatever the attempt is waiting for ends with an error.
    fn abort(&self) {
        self.cancel.cancel();
        if let Some(socket) = self.socket.lock().take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Another handle to the same kernel socket, for `ConnectAbort`.
fn duplicate_socket(socket: &tokio::net::TcpStream) -> std::io::Result<std::net::TcpStream> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        Ok(socket.as_fd().try_clone_to_owned()?.into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsSocket;
        Ok(socket.as_socket().try_clone_to_owned()?.into())
    }
}

/// The TLS upgrade of a connected socket, with the name that is both sent as
/// SNI and verified (an IP address verifies against the IP SAN and sends no
/// SNI, which is the rustls rule).
async fn upgrade_tls<S>(
    stream: AsyncTcpStream<S>,
    config: &Arc<rustls::ClientConfig>,
    domain: &str,
) -> std::io::Result<AsyncTcpStream<S>>
where
    S: futures::io::AsyncRead + futures::io::AsyncWrite + Send + Unpin + 'static,
{
    stream
        .into_rustls(&RustlsConnector::from(config.clone()), domain)
        .await
}

/// Opens one connection to the dial's address: TCP, TLS, SASL and
/// `connection.open`, bounded by `connect_timeout` as a whole. When the bound
/// is reached the attempt is torn down (see `ConnectAbort`), not just
/// forgotten.
async fn open_connection(
    dial: &Dial,
    name: &str,
    connect_timeout: Duration,
) -> Result<Live, FaultKind> {
    let runtime =
        lapin::runtime::default_runtime().map_err(|e| FaultKind::from_lapin(&e, Phase::Connect))?;
    // Our own transport: the TLS configuration, the SNI name and the pin stay
    // ours (lapin's TLS config would install a process-wide crypto provider).
    // No automatic recovery either (`ConnectionProperties` default): a lost
    // connection is the runtime's to reopen, with the hosts resolved anew.
    let (addr, tls) = (dial.addr, dial.tls.clone());
    let abort = ConnectAbort::default();
    let connecting = Connection::connector(
        dial.uri(),
        runtime,
        {
            let abort = abort.clone();
            async move |_uri, runtime| {
                let given_up = || std::io::Error::from(std::io::ErrorKind::TimedOut);
                let stream = tokio::select! {
                    biased;
                    () = abort.cancel.cancelled() => return Err(given_up().into()),
                    stream = AsyncTcpStream::connect(&runtime, addr) => stream?,
                };
                if let AsyncTcpStream::Plain(plain) = &stream {
                    abort.hold(duplicate_socket(plain.get_ref())?)?;
                }
                match &tls {
                    None => Ok(stream),
                    Some((config, domain)) => tokio::select! {
                        biased;
                        () = abort.cancel.cancelled() => Err(given_up().into()),
                        upgraded = upgrade_tls(stream, config, domain) => Ok(upgraded?),
                    },
                }
            }
        },
        ConnectionProperties::default()
            .with_connection_name(LongString::from(name.as_bytes().to_vec())),
    );
    let result = tokio::time::timeout(connect_timeout, connecting).await;
    match result {
        Ok(Ok(connection)) => Ok(Live {
            connection,
            socket: parking_lot::Mutex::new(abort.release()),
            severed: AtomicBool::new(false),
        }),
        Ok(Err(e)) => {
            abort.release();
            Err(FaultKind::from_lapin(&e, Phase::Connect))
        }
        Err(_) => {
            abort.abort();
            Err(FaultKind::Timeout)
        }
    }
}

/// `tf-<instance8>-<bridge8>-<role>`: what the RabbitMQ UI shows, and what the
/// chaos tests use to kill one connection.
fn connection_name(instance_id: &str, bridge_id: &str, role: &str) -> String {
    let tail = |text: &str| -> String {
        let chars: Vec<char> = text.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        chars[chars.len().saturating_sub(8)..].iter().collect()
    };
    let head: String = bridge_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    format!("tf-{}-{head}-{role}", tail(instance_id))
}

// ---------------------------------------------------------------------------
// Headers
// ---------------------------------------------------------------------------

/// The headers of an out message as an AMQP field table: every value a long
/// string holding the bytes as they are (binary-safe, no base64). A name or a
/// value the wire cannot carry is a refusal of this message alone.
fn out_headers(headers: &[(String, Bytes)], msg_id: &str) -> Result<FieldTable, String> {
    let mut table = FieldTable::default();
    for (name, value) in headers {
        check_sendable_short_string(name)
            .map_err(|_| "a header name is longer than 255 bytes or holds a NUL".to_string())?;
        table.insert(
            ShortString::from(name.as_str()),
            AMQPValue::LongString(LongString::from(value.to_vec())),
        );
    }
    if !table.contains_key(MSG_ID_HEADER) {
        table.insert(
            ShortString::from(MSG_ID_HEADER),
            AMQPValue::LongString(LongString::from(msg_id.as_bytes().to_vec())),
        );
    }
    Ok(table)
}

/// A short string for a property (`message_id`, `content_type`, the exchange,
/// the routing key): over 255 bytes (or with a NUL) it cannot be sent.
fn short(what: &str, text: &str) -> Result<ShortString, String> {
    check_sendable_short_string(text)
        .map(|()| ShortString::from(text))
        .map_err(|_| format!("{what} is longer than 255 bytes or holds a NUL"))
}

/// One message ready for `basic_publish`.
pub(crate) struct Prepared<'a> {
    pub exchange: ShortString,
    pub routing_key: ShortString,
    pub properties: BasicProperties,
    pub payload: &'a [u8],
}

/// Builds what is published for `message`, or why it cannot be. The routing
/// key is the destination of the mapping when there is one, else the route's
/// own.
pub(crate) fn prepare<'a>(
    settings: &OutSettings,
    message: &'a OutMessage,
) -> Result<Prepared<'a>, String> {
    let routing_key = message
        .destination
        .as_deref()
        .unwrap_or(settings.routing_key.as_str());
    let mut properties = BasicProperties::default()
        .with_delivery_mode(2)
        .with_message_id(short("the message id", &message.msg_id)?)
        .with_headers(out_headers(&message.headers, &message.msg_id)?);
    if let Some(content_type) = &message.content_type {
        properties = properties.with_content_type(short("the content type", content_type)?);
    }
    if let Some(correlation) = &message.correlation_id {
        if check_sendable_short_string(correlation).is_ok() {
            properties = properties.with_correlation_id(ShortString::from(correlation.as_str()));
        } else {
            // Too long for the property: it travels as a header only.
            let mut headers = properties.headers().clone().unwrap_or_default();
            headers.insert(
                ShortString::from(CORRELATION_HEADER),
                AMQPValue::LongString(LongString::from(correlation.as_bytes().to_vec())),
            );
            properties = properties.with_headers(headers);
        }
    }
    Ok(Prepared {
        exchange: short("the exchange", &settings.exchange)?,
        routing_key: short("the routing key", routing_key)?,
        properties,
        payload: &message.payload,
    })
}

// ---------------------------------------------------------------------------
// Publishing a batch
// ---------------------------------------------------------------------------

/// What the broker said about one publish, as far as the connection can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Settled {
    Ack,
    Nack,
    /// The channel closed or the deadline passed: unknown.
    Lost,
    /// The broker answered `NotRequested`: the channel is in confirm mode, so
    /// this is not an answer to rely on.
    NotRequested,
}

/// One confirm of a batch with the message the broker returned on it, if any.
/// lapin attaches the oldest waiting `basic.return` to whichever confirm
/// completes next, and a multiple ack completes the pending tags in hash-map
/// order, so the returned message can sit on another message's confirm: its
/// `message_id` is the only reliable link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmView {
    pub settled: Settled,
    pub returned_id: Option<String>,
    /// The broker returned a message that carries no `message_id`: it cannot
    /// be tied to any message of the batch.
    pub returned_anonymous: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Delivered,
    /// Returned by the broker: no queue took it (`mandatory`).
    Unroutable,
    Nack,
    Lost,
    /// Acknowledged, but a return of this batch could not be tied to any of
    /// its messages (or the answer was no answer): the message may be the
    /// returned one, so it is sent again rather than called delivered.
    Unverified,
}

/// The fate of each message of a batch. A message is unroutable when ITS id is
/// among the returned ones, whichever confirm carried the return; every
/// confirm itself counts as an ack or a nack.
///
/// Fails closed: when a return has no `message_id`, or names a message that is
/// not in the batch, or a confirm is `NotRequested`, the returned message might
/// be any acknowledged one, so none of them is called `Delivered`.
pub(crate) fn attribute(ids: &[String], views: &[ConfirmView]) -> Vec<Fate> {
    let known: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let returned: HashSet<&str> = views
        .iter()
        .filter_map(|v| v.returned_id.as_deref())
        .collect();
    let unmatched = views
        .iter()
        .any(|v| v.returned_anonymous || v.settled == Settled::NotRequested)
        || returned.iter().any(|id| !known.contains(id));
    ids.iter()
        .zip(views)
        .map(|(id, view)| {
            if returned.contains(id.as_str()) {
                Fate::Unroutable
            } else {
                match view.settled {
                    Settled::Ack if unmatched => Fate::Unverified,
                    Settled::Ack => Fate::Delivered,
                    Settled::Nack => Fate::Nack,
                    Settled::Lost => Fate::Lost,
                    Settled::NotRequested => Fate::Unverified,
                }
            }
        })
        .collect()
}

/// How a batch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchEnd {
    /// Every confirm resolved.
    Complete,
    /// The deadline passed with confirms outstanding.
    Deadline { blocked: bool },
    /// The route's channel closed with this fault.
    ChannelClosed(FaultKind),
}

pub(crate) const UNROUTABLE: &str = "unroutable: no queue took the message (312)";
/// The retry code of a message whose confirm could not be trusted.
pub(crate) const UNVERIFIED: &str = "unverified_return";

/// The answer of `send` for a batch: one outcome per message, or an error when
/// nothing is known.
pub(crate) fn outcomes_of(fates: &[Fate], end: BatchEnd) -> Result<Vec<SendOutcome>, DriverError> {
    if let BatchEnd::ChannelClosed(fault) = end {
        let known = fates.iter().any(|f| *f != Fate::Lost);
        if !fault.is_route_scope() || !known {
            // A connection-scope close, or nothing was confirmed: the `Err`
            // contract ("nothing known") holds.
            return Err(if fault.is_route_scope() {
                fault.into_error()
            } else {
                fault.into_error_after_connect()
            });
        }
    }
    Ok(fates
        .iter()
        .map(|fate| match fate {
            Fate::Delivered => SendOutcome::Delivered,
            Fate::Unroutable => SendOutcome::Permanent(UNROUTABLE.to_string()),
            Fate::Nack => SendOutcome::Retry("broker_nack".to_string()),
            Fate::Unverified => SendOutcome::Retry(UNVERIFIED.to_string()),
            Fate::Lost => match end {
                BatchEnd::Complete => {
                    SendOutcome::Transient("the broker did not confirm the message".to_string())
                }
                BatchEnd::Deadline { blocked: true } => {
                    SendOutcome::Retry(FaultKind::BrokerBlocked.code().to_string())
                }
                BatchEnd::Deadline { blocked: false } => {
                    SendOutcome::Transient("the broker did not confirm in time".to_string())
                }
                BatchEnd::ChannelClosed(fault) => SendOutcome::Retry(fault.code().to_string()),
            },
        })
        .collect())
}

/// Polls every future once, in order, and returns the ones that are already
/// done. `basic_publish` registers its confirm tag and queues its frames in
/// that first poll, so this is what puts a whole batch on the wire in batch
/// order without a wake-up and a thread hand-over per message; only then does
/// anything wait.
pub(crate) async fn poll_each_once<T>(
    futures: &mut [Pin<Box<dyn Future<Output = T> + Send + '_>>],
) -> Vec<Option<T>> {
    let mut done: Vec<Option<T>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (slot, future) in done.iter_mut().zip(futures.iter_mut()) {
            if let Poll::Ready(value) = future.as_mut().poll(cx) {
                *slot = Some(value);
            }
        }
        Poll::Ready(())
    })
    .await;
    done
}

/// How `wait_unless_lost` ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Waited<T> {
    Done(T),
    /// The deadline passed with the connection still up.
    Deadline,
    /// The connection went down while waiting and its calls were not failed
    /// within `grace` of the socket being shut.
    Lost,
}

/// Waits for `future` up to `deadline`, and watches the connection meanwhile.
///
/// When `alive` says the connection is down (lapin's own verdict, a missed
/// heartbeat or a read error), `sever` is called once and the wait is given
/// `grace` more: lapin then fails the calls it holds, which ends `future` with
/// their error. Only when it does not is the wait ended as `Lost`.
pub(crate) async fn wait_unless_lost<T>(
    future: impl Future<Output = T>,
    deadline: tokio::time::Instant,
    alive: impl Fn() -> bool,
    sever: impl Fn(),
    tick: Duration,
    grace: Duration,
) -> Waited<T> {
    let mut future = std::pin::pin!(future);
    let mut limit = std::pin::pin!(tokio::time::sleep_until(deadline));
    let mut lost = false;
    loop {
        tokio::select! {
            biased;
            out = &mut future => return Waited::Done(out),
            () = &mut limit => return if lost { Waited::Lost } else { Waited::Deadline },
            () = tokio::time::sleep(tick), if !lost => {
                if !alive() {
                    sever();
                    lost = true;
                    limit
                        .as_mut()
                        .reset(deadline.min(tokio::time::Instant::now() + grace));
                }
            }
        }
    }
}

/// What `publish_batch` found out.
struct BatchResult {
    views: Vec<ConfirmView>,
    /// The error that closed the channel, if one did.
    error: Option<lapin::Error>,
    deadline_hit: bool,
    /// The connection went down while the confirms were awaited.
    connection_lost: bool,
}

/// Publishes `messages` on `channel` (in confirm mode), all in one pass, and
/// waits for every confirm up to `deadline`.
async fn publish_batch(
    live: &Live,
    channel: &lapin::Channel,
    messages: &[Prepared<'_>],
    mandatory: bool,
    deadline: tokio::time::Instant,
) -> BatchResult {
    let mut futures: Vec<Pin<Box<dyn Future<Output = lapin::Result<Confirmation>> + Send + '_>>> =
        messages
            .iter()
            .map(|m| {
                Box::pin(async move {
                    channel
                        .basic_publish(
                            m.exchange.clone(),
                            m.routing_key.clone(),
                            BasicPublishOptions {
                                mandatory,
                                immediate: false,
                            },
                            m.payload,
                            m.properties.clone(),
                        )
                        .await?
                        .await
                })
                    as Pin<Box<dyn Future<Output = lapin::Result<Confirmation>> + Send + '_>>
            })
            .collect();
    let mut results: Vec<Option<lapin::Result<Confirmation>>> = poll_each_once(&mut futures).await;

    let mut pending = FuturesUnordered::new();
    for (index, future) in futures.into_iter().enumerate() {
        if results[index].is_none() {
            pending.push(async move { (index, future.await) });
        }
    }
    let collect = async {
        while let Some((index, result)) = pending.next().await {
            results[index] = Some(result);
        }
    };
    let waited = wait_unless_lost(
        collect,
        deadline,
        || live.alive(),
        || live.sever(),
        LIVENESS_TICK,
        SEVER_GRACE,
    )
    .await;
    let deadline_hit = waited == Waited::Deadline;
    let connection_lost = waited == Waited::Lost;
    drop(pending);

    let mut error: Option<lapin::Error> = None;
    let mut views = Vec::with_capacity(results.len());
    for result in results {
        views.push(match result {
            Some(Ok(confirmation)) => {
                let (settled, returned) = match confirmation {
                    Confirmation::Nack(returned) => (Settled::Nack, returned),
                    Confirmation::Ack(returned) => (Settled::Ack, returned),
                    Confirmation::NotRequested => (Settled::NotRequested, None),
                };
                let returned_id = returned.as_ref().and_then(|r| {
                    r.delivery
                        .properties
                        .message_id()
                        .as_ref()
                        .map(|id| id.as_str().to_string())
                });
                ConfirmView {
                    settled,
                    returned_anonymous: returned.is_some() && returned_id.is_none(),
                    returned_id,
                }
            }
            Some(Err(e)) => {
                // The error that explains the close (a protocol error) wins
                // over the ones that only say the channel is gone.
                let protocol = e.is_amqp_error();
                if error.is_none()
                    || (protocol && !error.as_ref().is_some_and(|x| x.is_amqp_error()))
                {
                    error = Some(e);
                }
                ConfirmView {
                    settled: Settled::Lost,
                    returned_id: None,
                    returned_anonymous: false,
                }
            }
            None => ConfirmView {
                settled: Settled::Lost,
                returned_id: None,
                returned_anonymous: false,
            },
        });
    }
    BatchResult {
        views,
        error,
        deadline_hit,
        connection_lost,
    }
}

// ---------------------------------------------------------------------------
// In routes: tokens and acknowledgement planning
// ---------------------------------------------------------------------------

const TAG_BITS: u32 = 40;
const TAG_MASK: u64 = (1 << TAG_BITS) - 1;
const GENERATION_MASK: u64 = (1 << (64 - TAG_BITS)) - 1;

/// `generation << 40 | delivery_tag`. The generation is per route channel and
/// goes up by one each time the channel is opened again, so a token of a
/// channel that is gone can never be taken for one of the new channel (the
/// delivery tags of two channels overlap).
pub(crate) fn pack_token(generation: u64, delivery_tag: u64) -> AckToken {
    AckToken(((generation & GENERATION_MASK) << TAG_BITS) | (delivery_tag & TAG_MASK))
}

pub(crate) fn unpack_token(token: AckToken) -> (u64, u64) {
    (token.0 >> TAG_BITS, token.0 & TAG_MASK)
}

/// One acknowledgement to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AckOp {
    pub tag: u64,
    pub multiple: bool,
}

/// The delivered, not yet resolved tags of one channel, in delivery order, and
/// the plan that turns a run of tokens into as few acknowledgements as is safe.
///
/// A run that is exactly the front of the queue is one `multiple` ack of its
/// largest tag: nothing lower is outstanding, so nothing else is settled by
/// it. Any other run is one ack per tag, and only tags the planner knows are
/// sent (the broker closes a channel that acknowledges an unknown tag).
#[derive(Debug, Default)]
pub(crate) struct AckPlanner {
    unresolved: VecDeque<u64>,
}

impl AckPlanner {
    pub fn delivered(&mut self, tag: u64) {
        self.unresolved.push_back(tag);
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.unresolved.is_empty()
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.unresolved.clear();
    }

    /// Resolves `tags` (in the order the pump hands them over).
    pub fn plan(&mut self, tags: &[u64]) -> Vec<AckOp> {
        if tags.is_empty() {
            return Vec::new();
        }
        let front = tags.len() <= self.unresolved.len()
            && tags.iter().zip(self.unresolved.iter()).all(|(a, b)| a == b);
        if front {
            self.unresolved.drain(..tags.len());
            let last = tags[tags.len() - 1];
            return vec![AckOp {
                tag: last,
                multiple: tags.len() > 1,
            }];
        }
        let wanted: HashSet<u64> = tags.iter().copied().collect();
        let held: HashSet<u64> = self.unresolved.iter().copied().collect();
        self.unresolved.retain(|t| !wanted.contains(t));
        let mut seen = HashSet::new();
        tags.iter()
            .filter(|t| held.contains(t) && seen.insert(**t))
            .map(|&tag| AckOp {
                tag,
                multiple: false,
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Headers: AMQP to text
// ---------------------------------------------------------------------------

/// An AMQP value as JSON, for what sits inside a table or an array (and for
/// `x-death`, a list of tables). A long string is read as text, bytes that are
/// not UTF-8 are replaced; a byte array is the list of its bytes.
fn value_json(value: &AMQPValue) -> Value {
    match value {
        AMQPValue::Boolean(b) => Value::Bool(*b),
        AMQPValue::ShortShortInt(n) => Value::from(*n),
        AMQPValue::ShortShortUInt(n) => Value::from(*n),
        AMQPValue::ShortInt(n) => Value::from(*n),
        AMQPValue::ShortUInt(n) => Value::from(*n),
        AMQPValue::LongInt(n) => Value::from(*n),
        AMQPValue::LongUInt(n) => Value::from(*n),
        AMQPValue::LongLongInt(n) => Value::from(*n),
        AMQPValue::Timestamp(n) => Value::from(*n),
        AMQPValue::Float(f) => {
            serde_json::Number::from_f64(f64::from(*f)).map_or(Value::Null, Value::Number)
        }
        AMQPValue::Double(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
        AMQPValue::DecimalValue(d) => Value::String(decimal_text(d.value as i32, d.scale)),
        AMQPValue::ShortString(s) => Value::String(s.as_str().to_string()),
        AMQPValue::LongString(s) => {
            Value::String(String::from_utf8_lossy(s.as_bytes()).into_owned())
        }
        AMQPValue::FieldArray(list) => {
            Value::Array(list.as_slice().iter().map(value_json).collect())
        }
        AMQPValue::FieldTable(table) => Value::Object(
            table
                .inner()
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), value_json(v)))
                .collect(),
        ),
        AMQPValue::ByteArray(bytes) => {
            Value::Array(bytes.as_slice().iter().map(|b| Value::from(*b)).collect())
        }
        AMQPValue::Void => Value::Null,
    }
}

/// `mantissa / 10^scale` as text.
fn decimal_text(mantissa: i32, scale: u8) -> String {
    if scale == 0 {
        return mantissa.to_string();
    }
    let sign = if mantissa < 0 { "-" } else { "" };
    let digits = mantissa.unsigned_abs().to_string();
    let scale = usize::from(scale);
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (whole, fraction) = padded.split_at(padded.len() - scale);
    format!("{sign}{whole}.{fraction}")
}

/// A header value as the bytes the bridge carries: strings as they are,
/// booleans, numbers, timestamps and decimals as text, tables and arrays as
/// JSON, a byte array raw, void as empty.
pub(crate) fn header_bytes(value: &AMQPValue) -> Bytes {
    match value {
        AMQPValue::LongString(s) => Bytes::from(s.as_bytes().to_vec()),
        AMQPValue::ShortString(s) => Bytes::from(s.as_str().as_bytes().to_vec()),
        AMQPValue::ByteArray(bytes) => Bytes::from(bytes.as_slice().to_vec()),
        AMQPValue::Void => Bytes::new(),
        AMQPValue::Boolean(b) => Bytes::from(b.to_string()),
        AMQPValue::ShortShortInt(n) => Bytes::from(n.to_string()),
        AMQPValue::ShortShortUInt(n) => Bytes::from(n.to_string()),
        AMQPValue::ShortInt(n) => Bytes::from(n.to_string()),
        AMQPValue::ShortUInt(n) => Bytes::from(n.to_string()),
        AMQPValue::LongInt(n) => Bytes::from(n.to_string()),
        AMQPValue::LongUInt(n) => Bytes::from(n.to_string()),
        AMQPValue::LongLongInt(n) => Bytes::from(n.to_string()),
        AMQPValue::Timestamp(n) => Bytes::from(n.to_string()),
        AMQPValue::Float(f) => Bytes::from(f.to_string()),
        AMQPValue::Double(f) => Bytes::from(f.to_string()),
        AMQPValue::DecimalValue(d) => Bytes::from(decimal_text(d.value as i32, d.scale)),
        AMQPValue::FieldArray(_) | AMQPValue::FieldTable(_) => {
            Bytes::from(value_json(value).to_string())
        }
    }
}

/// What a delivery becomes on its way in. `src_id` is the message id of the
/// publisher when it set one, else `<queue>#<boot>-<counter>`.
pub(crate) fn delivery_to_message(
    delivery: lapin::message::Delivery,
    token: AckToken,
    host: &str,
    vhost: &str,
    queue: &str,
    fallback_id: impl FnOnce() -> String,
) -> InMessage {
    let properties = &delivery.properties;
    let message_id = properties.message_id().as_ref().map(|id| id.as_str());
    let mut headers: Vec<(String, Bytes)> = Vec::new();
    if let Some(table) = properties.headers() {
        for (name, value) in table.inner() {
            headers.push((name.as_str().to_string(), header_bytes(value)));
        }
    }
    if let Some(content_type) = properties.content_type() {
        headers.push((
            "content-type".to_string(),
            Bytes::from(content_type.as_str().as_bytes().to_vec()),
        ));
    }
    headers.push((
        "amqp.exchange".to_string(),
        Bytes::from(delivery.exchange.as_str().as_bytes().to_vec()),
    ));
    headers.push((
        "amqp.routing_key".to_string(),
        Bytes::from(delivery.routing_key.as_str().as_bytes().to_vec()),
    ));
    if delivery.redelivered {
        headers.push(("amqp.redelivered".to_string(), Bytes::from_static(b"1")));
    }
    InMessage {
        source: format!("amqp://{host}{}/{queue}", vhost_path(vhost)),
        src_id: message_id.map_or_else(fallback_id, str::to_string),
        key: message_id.map(|id| Bytes::from(id.as_bytes().to_vec())),
        headers,
        correlation_id: properties
            .correlation_id()
            .as_ref()
            .map(|c| c.as_str().to_string()),
        stream: None,
        token,
        // The body moves into the message; the borrows above end before.
        payload: Bytes::from(delivery.data),
    }
}

/// The vhost as the path of the source label: `amqp://host/tf/queue` for the
/// vhost `/tf` (and `amqp://host//queue` for the root vhost `/`).
fn vhost_path(vhost: &str) -> String {
    if vhost.starts_with('/') {
        vhost.to_string()
    } else {
        format!("/{vhost}")
    }
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

/// The state of one in route's channel on the control connection.
struct OpenRoute {
    channel: lapin::Channel,
    consumer: lapin::Consumer,
    consumer_tag: ShortString,
    /// A delivery taken from the consumer that did not fit the batch.
    carry: Option<lapin::message::Delivery>,
    planner: AckPlanner,
    /// The consumer ended (cancelled by the broker, channel closed) while a
    /// batch was being read. The channel is kept so that batch can still be
    /// acknowledged; the next `receive` closes it and opens a new one.
    ended: bool,
}

#[derive(Default)]
struct RouteState {
    /// Goes up by one every time the channel is opened (tokens carry it).
    generation: u64,
    open: Option<OpenRoute>,
}

#[derive(Default)]
struct InRoute {
    state: tokio::sync::Mutex<RouteState>,
}

pub struct AmqpDriver {
    settings: AmqpSettings,
    dial: Dial,
    instance_id: String,
    bridge_id: String,
    control: Live,
    /// The publish connection, opened by the first `send`.
    publish: parking_lot::Mutex<Option<Arc<Live>>>,
    /// Held while the publish connection is being opened, so two sends do not
    /// open two. `close` never takes it.
    publish_opening: tokio::sync::Mutex<()>,
    /// One confirm-mode channel per out route.
    out_channels: parking_lot::Mutex<HashMap<String, lapin::Channel>>,
    in_routes: parking_lot::Mutex<HashMap<String, Arc<InRoute>>>,
    /// Names the deliveries that carry no message id.
    boot: String,
    counter: AtomicU64,
    closed: AtomicBool,
}

impl AmqpDriver {
    fn closed_error(&self) -> DriverError {
        FaultKind::Closed.into_error()
    }

    /// The failure of a route's own channel or consumer: it stays with the
    /// route while the control connection lives, and is the connection's when
    /// it does not (so the runtime reconnects).
    fn route_closed(&self) -> DriverError {
        if self.control.alive() {
            FaultKind::Closed.into_error().for_route()
        } else {
            FaultKind::Closed.into_error()
        }
    }

    /// The publish connection, opened on first use.
    async fn publish_connection(&self) -> Result<Arc<Live>, DriverError> {
        let _opening = self.publish_opening.lock().await;
        let existing = self.publish.lock().clone();
        if let Some(live) = existing {
            if live.alive() {
                return Ok(live);
            }
            // Dead: the runtime drops this driver and opens a new one.
            return Err(FaultKind::Closed.into_error());
        }
        let name = connection_name(&self.instance_id, &self.bridge_id, "pub");
        let live = open_connection(&self.dial, &name, self.settings.connect_timeout)
            .await
            .map_err(FaultKind::into_error_after_connect)?;
        let live = Arc::new(live);
        *self.publish.lock() = Some(live.clone());
        if self.closed.load(Ordering::SeqCst) {
            // `close` ran while this connection was being opened and did not
            // see it: it is closed here instead of being left behind.
            self.publish.lock().take();
            live.close().await;
            return Err(self.closed_error());
        }
        Ok(live)
    }

    /// The confirm-mode channel of an out route.
    async fn out_channel(
        &self,
        route_id: &str,
        live: &Live,
    ) -> Result<lapin::Channel, DriverError> {
        if let Some(channel) = self.out_channels.lock().get(route_id) {
            if channel.status().connected() {
                return Ok(channel.clone());
            }
        }
        let opened = tokio::time::timeout(self.settings.request_timeout, async {
            let channel = live.connection.create_channel().await?;
            channel
                .confirm_select(ConfirmSelectOptions::default())
                .await?;
            Ok::<_, lapin::Error>(channel)
        })
        .await;
        match opened {
            Ok(Ok(channel)) => {
                self.out_channels
                    .lock()
                    .insert(route_id.to_string(), channel.clone());
                Ok(channel)
            }
            Ok(Err(e)) => Err(FaultKind::from_lapin(&e, Phase::Publish).into_error_after_connect()),
            Err(_) => Err(FaultKind::Timeout.into_error()),
        }
    }

    /// Takes the route's channel out of use and closes it, for a short while
    /// at most: confirms that were given up on pile up in a channel that stays
    /// open. A channel that does not answer is left to the connection.
    async fn retire_out_channel(&self, route_id: &str) {
        let channel = self.out_channels.lock().remove(route_id);
        if let Some(channel) = channel {
            if channel.status().connected() {
                let _ =
                    tokio::time::timeout(RETIRE_CLOSE_BOUND, channel.close(200, "closing".into()))
                        .await;
            }
        }
    }

    fn in_route(&self, route_id: &str) -> Arc<InRoute> {
        self.in_routes
            .lock()
            .entry(route_id.to_string())
            .or_default()
            .clone()
    }

    /// A short-lived channel of the control connection for a declare: a failed
    /// passive declare closes its channel.
    async fn scratch_channel(&self) -> Result<lapin::Channel, DriverError> {
        tokio::time::timeout(
            self.settings.request_timeout,
            self.control.connection.create_channel(),
        )
        .await
        .map_err(|_| FaultKind::Timeout.into_error())?
        .map_err(|e| FaultKind::from_lapin(&e, Phase::Queue).into_error_after_connect())
    }

    /// Makes sure the queue of an in route exists: a passive declare first, and
    /// only when the broker says 404, a durable declare. An existing queue is
    /// never declared again, so different arguments can never fail it (406).
    async fn ensure_queue(&self, settings: &InSettings) -> Result<(), DriverError> {
        let timeout = self.settings.request_timeout;
        let passive = {
            let channel = self.scratch_channel().await?;
            let result = tokio::time::timeout(
                timeout,
                channel.queue_declare(
                    ShortString::from(settings.queue.as_str()),
                    QueueDeclareOptions {
                        passive: true,
                        ..QueueDeclareOptions::default()
                    },
                    FieldTable::default(),
                ),
            )
            .await;
            if channel.status().connected() {
                let _ = tokio::time::timeout(CLOSE_GRACE, channel.close(200, "done".into())).await;
            }
            result
        };
        match passive {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(e)) => {
                let fault = FaultKind::from_lapin(&e, Phase::Queue);
                if fault != FaultKind::QueueNotFound {
                    return Err(fault.into_error_after_connect());
                }
            }
            Err(_) => return Err(FaultKind::Timeout.into_error()),
        }
        // 404: create it, durable, with the arguments of the route's type.
        let mut arguments = FieldTable::default();
        arguments.insert(
            ShortString::from("x-queue-type"),
            AMQPValue::LongString(LongString::from(settings.queue_type.as_str())),
        );
        arguments.insert(
            ShortString::from("x-single-active-consumer"),
            AMQPValue::Boolean(true),
        );
        let channel = self.scratch_channel().await?;
        let declared = tokio::time::timeout(
            timeout,
            channel.queue_declare(
                ShortString::from(settings.queue.as_str()),
                QueueDeclareOptions {
                    durable: true,
                    auto_delete: false,
                    exclusive: false,
                    ..QueueDeclareOptions::default()
                },
                arguments,
            ),
        )
        .await;
        if channel.status().connected() {
            let _ = tokio::time::timeout(CLOSE_GRACE, channel.close(200, "done".into())).await;
        }
        match declared {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(FaultKind::from_lapin(&e, Phase::Queue).into_error_after_connect()),
            Err(_) => Err(FaultKind::Timeout.into_error()),
        }
    }

    /// A passive declare of what a route uses: the queue of an in route, the
    /// exchange of an out route, or, for an out route on the default exchange,
    /// the queue its routing key names (that exchange itself always exists,
    /// and a message for a missing queue would be unroutable). A route with
    /// neither an exchange nor a key (its destination expression decides)
    /// has no place to check.
    async fn probe_place(&self, external: &Value) -> Result<PlaceState, DriverError> {
        let timeout = self.settings.request_timeout;
        let Some(target) = probe_target(external)? else {
            return Ok(PlaceState::Exists);
        };
        let channel = self.scratch_channel().await?;
        let (phase, create_queue, result) = match &target {
            ProbeTarget::Queue { name, create } => (
                Phase::Queue,
                *create,
                tokio::time::timeout(
                    timeout,
                    channel.queue_declare(
                        ShortString::from(name.as_str()),
                        QueueDeclareOptions {
                            passive: true,
                            ..QueueDeclareOptions::default()
                        },
                        FieldTable::default(),
                    ),
                )
                .await
                .map(|r| r.map(|_| ())),
            ),
            ProbeTarget::Exchange(name) => (
                Phase::Publish,
                false,
                tokio::time::timeout(
                    timeout,
                    channel.exchange_declare(
                        ShortString::from(name.as_str()),
                        lapin::ExchangeKind::Direct,
                        ExchangeDeclareOptions {
                            passive: true,
                            ..ExchangeDeclareOptions::default()
                        },
                        FieldTable::default(),
                    ),
                )
                .await,
            ),
        };
        if channel.status().connected() {
            let _ = tokio::time::timeout(CLOSE_GRACE, channel.close(200, "done".into())).await;
        }
        match result {
            Ok(Ok(())) => Ok(PlaceState::Exists),
            Ok(Err(e)) => {
                let fault = FaultKind::from_lapin(&e, phase);
                if fault == FaultKind::QueueNotFound && create_queue {
                    Ok(PlaceState::WillCreate)
                } else {
                    Err(fault.into_error_after_connect())
                }
            }
            Err(_) => Err(FaultKind::Timeout.into_error()),
        }
    }

    /// Opens the channel of an in route: channel, prefetch, the queue when the
    /// route creates it, the consumer.
    async fn open_route(
        &self,
        route: &DriverRoute,
        settings: &InSettings,
        generation: u64,
    ) -> Result<OpenRoute, DriverError> {
        let timeout = self.settings.request_timeout;
        let fail =
            |e: lapin::Error| FaultKind::from_lapin(&e, Phase::Queue).into_error_after_connect();
        let channel = tokio::time::timeout(timeout, self.control.connection.create_channel())
            .await
            .map_err(|_| FaultKind::Timeout.into_error())?
            .map_err(fail)?;
        tokio::time::timeout(
            timeout,
            channel.basic_qos(settings.prefetch, BasicQosOptions { global: false }),
        )
        .await
        .map_err(|_| FaultKind::Timeout.into_error())?
        .map_err(fail)?;
        if settings.create_queue {
            self.ensure_queue(settings).await?;
        }
        let consumer_tag =
            ShortString::from(format!("tf-{}-{generation}", route_short(&route.route_id)).as_str());
        let consumer = tokio::time::timeout(
            timeout,
            channel.basic_consume(
                ShortString::from(settings.queue.as_str()),
                consumer_tag.clone(),
                BasicConsumeOptions::default(),
                FieldTable::default(),
            ),
        )
        .await
        .map_err(|_| FaultKind::Timeout.into_error())?
        .map_err(fail)?;
        Ok(OpenRoute {
            channel,
            consumer,
            consumer_tag,
            carry: None,
            planner: AckPlanner::default(),
            ended: false,
        })
    }

    /// Leaves the consumer and the channel of a route.
    async fn leave(open: OpenRoute) {
        if open.channel.status().connected() {
            let _ = tokio::time::timeout(
                CLOSE_GRACE,
                open.channel
                    .basic_cancel(open.consumer_tag.clone(), BasicCancelOptions::default()),
            )
            .await;
            let _ =
                tokio::time::timeout(CLOSE_GRACE, open.channel.close(200, "closing".into())).await;
        }
    }

    /// Acknowledges or rejects the tokens of a route.
    async fn settle(
        &self,
        route: &DriverRoute,
        tokens: &[AckToken],
        reject: bool,
    ) -> Result<(), DriverError> {
        let Some(in_route) = self.in_routes.lock().get(&route.route_id).cloned() else {
            // Never opened or released: the broker has the messages back.
            return Ok(());
        };
        let mut state = in_route.state.lock().await;
        let current = state.generation & GENERATION_MASK;
        let tags: Vec<u64> = tokens
            .iter()
            .map(|t| unpack_token(*t))
            .filter(|(generation, _)| *generation == current)
            .map(|(_, tag)| tag)
            .collect();
        if tags.is_empty() {
            // Tokens of an older channel: the broker requeued them when it
            // closed.
            return Ok(());
        }
        let alive = state
            .open
            .as_ref()
            .is_some_and(|open| open.channel.status().connected());
        if !alive {
            state.open = None;
            return Err(self.route_closed());
        }
        let Some(open) = state.open.as_mut() else {
            return Err(self.route_closed());
        };
        let ops = open.planner.plan(&tags);
        let channel = open.channel.clone();
        // All the acknowledgements are queued before the first wait.
        let sent = wait_unless_lost(
            futures::future::join_all(ops.iter().map(|op| {
                let channel = &channel;
                async move {
                    if reject {
                        channel
                            .basic_nack(
                                op.tag,
                                BasicNackOptions {
                                    multiple: op.multiple,
                                    requeue: false,
                                },
                            )
                            .await
                    } else {
                        channel
                            .basic_ack(
                                op.tag,
                                BasicAckOptions {
                                    multiple: op.multiple,
                                },
                            )
                            .await
                    }
                }
            })),
            tokio::time::Instant::now() + self.settings.request_timeout,
            || self.control.alive(),
            || self.control.sever(),
            LIVENESS_TICK,
            SEVER_GRACE,
        )
        .await;
        match sent {
            Waited::Done(results) if results.iter().all(Result::is_ok) => Ok(()),
            _ => {
                state.open = None;
                Err(self.route_closed())
            }
        }
    }
}

/// The first characters of a route id, for the consumer tag.
fn route_short(route_id: &str) -> String {
    route_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect()
}

impl Drop for AmqpDriver {
    fn drop(&mut self) {
        // The connections close when their last handle goes (`Live` aborts its
        // event task); nothing else runs on its own.
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl BridgeDriver for AmqpDriver {
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        let settings = OutSettings::parse(&route.external, true)
            .map_err(|e| DriverError::config("route_invalid", e.to_string()).for_route())?;
        if settings.exchange.is_empty()
            && settings.routing_key.is_empty()
            && batch.iter().any(|m| m.destination.is_none())
        {
            // A route saved before the mapping had a destination, or by hand:
            // every record would be refused one by one into the dead letters.
            return Err(FaultKind::RouteInvalid.into_error());
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.closed_error());
        }
        let live = self.publish_connection().await?;
        if live.blocked() {
            // Nothing is published: RabbitMQ would stop reading from this
            // connection. A route-scope error leaves the connection alone.
            return Err(FaultKind::BrokerBlocked.into_error());
        }
        let channel = self.out_channel(&route.route_id, &live).await?;
        // The clock starts HERE: the lazy connect and the channel setup above
        // have their own bounds. Started before them, a slow link would use
        // the deadline up before the first publish and every batch would come
        // back unconfirmed, for ever.
        let deadline = tokio::time::Instant::now() + self.settings.request_timeout;

        // Messages the wire cannot carry are refused one by one; the rest go
        // out in one pass.
        let mut outcomes: Vec<Option<SendOutcome>> = vec![None; batch.len()];
        let mut prepared: Vec<Prepared<'_>> = Vec::with_capacity(batch.len());
        let mut indices: Vec<usize> = Vec::with_capacity(batch.len());
        let mut ids: Vec<String> = Vec::with_capacity(batch.len());
        for (index, message) in batch.iter().enumerate() {
            match prepare(&settings, message) {
                Ok(p) => {
                    prepared.push(p);
                    indices.push(index);
                    ids.push(message.msg_id.clone());
                }
                Err(reason) => outcomes[index] = Some(SendOutcome::Permanent(reason)),
            }
        }
        if !prepared.is_empty() {
            let result =
                publish_batch(&live, &channel, &prepared, settings.mandatory, deadline).await;
            let fates = attribute(&ids, &result.views);
            let channel_fault = result
                .error
                .as_ref()
                .map(|e| FaultKind::from_lapin(e, Phase::Publish));
            let end = match (channel_fault, result.deadline_hit) {
                // The connection was ended from here because the broker went
                // quiet: whatever lapin then said is a consequence.
                _ if live.severed() => BatchEnd::ChannelClosed(FaultKind::Timeout),
                (Some(fault), _) => BatchEnd::ChannelClosed(fault),
                // Down, and lapin never said why.
                (None, false) if result.connection_lost => {
                    BatchEnd::ChannelClosed(FaultKind::Timeout)
                }
                (None, true) => BatchEnd::Deadline {
                    blocked: live.blocked(),
                },
                (None, false) => BatchEnd::Complete,
            };
            if channel_fault.is_some() || result.deadline_hit || result.connection_lost {
                self.retire_out_channel(&route.route_id).await;
            }
            for (index, outcome) in indices.into_iter().zip(outcomes_of(&fates, end)?) {
                outcomes[index] = Some(outcome);
            }
        }
        Ok(outcomes
            .into_iter()
            .map(|o| o.unwrap_or_else(|| SendOutcome::Transient("not sent".to_string())))
            .collect())
    }

    async fn receive(
        &self,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        let settings = InSettings::parse(&route.external)
            .map_err(|e| DriverError::config("route_invalid", e.to_string()).for_route())?;
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.closed_error());
        }
        if !self.control.alive() {
            return Err(self.closed_error());
        }
        let in_route = self.in_route(&route.route_id);
        let mut state = in_route.state.lock().await;
        if state.open.as_ref().is_some_and(|open| open.ended) {
            // The consumer ended while the last batch was read, and that batch
            // is resolved by now: the channel goes, a fresh one is opened below
            // (which says why when the queue is gone).
            if let Some(ended) = state.open.take() {
                Self::leave(ended).await;
            }
        }
        if state.open.is_none() {
            state.generation += 1;
            let generation = state.generation;
            state.open = Some(self.open_route(route, &settings, generation).await?);
        }
        let generation = state.generation;
        let Some(open) = state.open.as_mut() else {
            return Err(self.route_closed());
        };

        let mut out: Vec<InMessage> = Vec::new();
        let mut bytes = 0usize;
        let mut broken = false;
        let max_messages = limits.max_messages.max(1);
        let mut waited = false;
        loop {
            // The delivery that did not fit the last batch, then whatever the
            // consumer holds, then (once, and only when nothing was ready) a
            // wait for the first message.
            let next = match open.carry.take() {
                Some(delivery) => Some(Ok(delivery)),
                None => match open.consumer.next().now_or_never() {
                    Some(item) => item,
                    None if out.is_empty() && !waited => {
                        waited = true;
                        match tokio::time::timeout(limits.wait, open.consumer.next()).await {
                            Ok(item) => item,
                            Err(_) => break,
                        }
                    }
                    None => break,
                },
            };
            match next {
                Some(Ok(delivery)) => {
                    if delivery.delivery_tag > TAG_MASK {
                        broken = true;
                        break;
                    }
                    if !out.is_empty() && bytes + delivery.data.len() > limits.max_bytes {
                        open.carry = Some(delivery);
                        break;
                    }
                    bytes += delivery.data.len();
                    open.planner.delivered(delivery.delivery_tag);
                    let token = pack_token(generation, delivery.delivery_tag);
                    let (host, vhost, queue) =
                        (&self.dial.host, &self.settings.vhost, &settings.queue);
                    out.push(delivery_to_message(
                        delivery,
                        token,
                        host,
                        vhost,
                        queue,
                        || {
                            format!(
                                "{queue}#{}-{}",
                                self.boot,
                                self.counter.fetch_add(1, Ordering::Relaxed)
                            )
                        },
                    ));
                    if out.len() >= max_messages {
                        break;
                    }
                }
                // The consumer is over: cancelled by the broker (the queue was
                // deleted, a node went down) or its channel closed.
                None => {
                    broken = true;
                    break;
                }
                Some(Err(e)) => {
                    broken = true;
                    if out.is_empty() {
                        let fault = FaultKind::from_lapin(&e, Phase::Queue);
                        state.open = None;
                        return Err(if self.control.alive() {
                            fault.into_error_after_connect().for_route()
                        } else {
                            fault.into_error_after_connect()
                        });
                    }
                    break;
                }
            }
        }
        if broken {
            // What was read is handed over, and the channel is kept until it
            // is acknowledged; the next call opens a new one (the broker
            // redelivers whatever was not acknowledged).
            if out.is_empty() {
                state.open = None;
                return Err(self.route_closed());
            }
            if let Some(open) = state.open.as_mut() {
                open.carry = None;
                open.ended = true;
            }
        }
        Ok(out)
    }

    async fn ack(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.settle(route, tokens, false).await
    }

    async fn reject(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.settle(route, tokens, true).await
    }

    async fn release(&self, route: &DriverRoute) {
        let in_route = self.in_routes.lock().get(&route.route_id).cloned();
        if let Some(in_route) = in_route {
            let mut state = in_route.state.lock().await;
            if let Some(open) = state.open.take() {
                // The tokens of this channel are void from now on: the broker
                // puts what was not acknowledged back, marked redelivered.
                state.generation += 1;
                Self::leave(open).await;
            }
        }
    }

    async fn probe(
        &self,
        routes: &[DriverRoute],
    ) -> Vec<(String, Result<PlaceState, DriverError>)> {
        // Every check has its own channel: a 404 closes the one it ran on.
        futures::future::join_all(routes.iter().map(|route| async move {
            (
                route.route_id.clone(),
                self.probe_place(&route.external).await,
            )
        }))
        .await
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // The connections come first, both at once, about one grace period in
        // total. Closing them fails every call that is still waiting on the
        // broker, which is what frees the route locks and the publish
        // connection a `receive` or a `send` may be holding across an RPC;
        // taking those locks first would make `close` wait behind them.
        let publish = self.publish.lock().take();
        let close_publish = async {
            if let Some(live) = publish {
                live.close().await;
            }
        };
        futures::join!(close_publish, self.control.close());
        // The channels went with their connections: what is left is state.
        self.out_channels.lock().clear();
        let routes: Vec<Arc<InRoute>> = self.in_routes.lock().drain().map(|(_, r)| r).collect();
        let _ = tokio::time::timeout(
            CLOSE_GRACE,
            futures::future::join_all(routes.into_iter().map(|route| async move {
                route.state.lock().await.open.take();
            })),
        )
        .await;
    }

    fn protocol(&self) -> Option<String> {
        Some("amqp 0-9-1".to_string())
    }
}

// ---------------------------------------------------------------------------
// The factory
// ---------------------------------------------------------------------------

/// Opens AMQP connections for bridges of kind `amqp`.
#[derive(Debug, Default, Clone, Copy)]
pub struct AmqpDriverFactory;

impl AmqpDriverFactory {
    pub fn new() -> Self {
        Self
    }
}

async fn connect_driver(spec: &DriverSpec) -> Result<AmqpDriver, DriverError> {
    let settings = AmqpSettings::parse(&spec.endpoint, &spec.auth)
        .map_err(|e| DriverError::config("config_invalid", e.to_string()))?;
    let (login, external) = match &settings.auth {
        AuthMode::Plain { username } => (
            Some((
                username.clone(),
                Zeroizing::new(
                    spec.secrets
                        .get("password")
                        .map(|p| p.expose().to_string())
                        .unwrap_or_default(),
                ),
            )),
            false,
        ),
        AuthMode::External if spec.tls.is_none() => {
            return Err(DriverError::config(
                "config_invalid",
                "a client certificate login needs TLS with a client certificate",
            ))
        }
        AuthMode::External => (None, true),
    };
    // IPv6 works with TLS here: the name is given to the TLS stream apart from
    // the address.
    let candidates = net::candidates(&spec.addresses, false)
        .map_err(|e| DriverError::config("address_not_allowed", e))?;

    let mut worst: Option<FaultKind> = None;
    for (host, addr) in candidates {
        let dial = Dial {
            addr,
            tls: spec.tls.as_ref().map(|built| {
                (
                    built.config.clone(),
                    built.server_name.clone().unwrap_or_else(|| host.clone()),
                )
            }),
            vhost: settings.vhost.clone(),
            heartbeat_s: settings.heartbeat_s,
            host,
            login: login.clone(),
            external,
        };
        let name = connection_name(&spec.instance_id, &spec.bridge_id, "ctl");
        match open_connection(&dial, &name, settings.connect_timeout).await {
            Ok(control) => {
                return Ok(AmqpDriver {
                    settings,
                    dial,
                    instance_id: spec.instance_id.clone(),
                    bridge_id: spec.bridge_id.clone(),
                    control,
                    publish: parking_lot::Mutex::new(None),
                    publish_opening: tokio::sync::Mutex::new(()),
                    out_channels: parking_lot::Mutex::new(HashMap::new()),
                    in_routes: parking_lot::Mutex::new(HashMap::new()),
                    boot: format!(
                        "{:x}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs())
                    ),
                    counter: AtomicU64::new(0),
                    closed: AtomicBool::new(false),
                })
            }
            Err(kind) => {
                worst = Some(worse(worst, kind));
                // The same credentials fail at every address: asking the
                // others would only repeat a refused login. A handshake that
                // failed on this address may pass on another.
                if kind.is_fatal() && kind != FaultKind::TlsHandshake {
                    break;
                }
            }
        }
    }
    Err(worst.unwrap_or(FaultKind::Network).into_error())
}

#[async_trait]
impl DriverFactory for AmqpDriverFactory {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        let driver = connect_driver(spec).await?;
        Ok(Arc::new(driver))
    }

    fn kinds(&self) -> Vec<BridgeKind> {
        vec![BridgeKind::Amqp]
    }
}
