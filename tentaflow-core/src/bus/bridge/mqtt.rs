// =============================================================================
// File: bus/bridge/mqtt.rs - the MQTT driver of TentaBus bridges (v5, v3.1.1)
// =============================================================================
// PLAN-M5-MOSTKI sections 3.3, 3.4, 14 and 16. One `MqttDriver` is one
// external connection of a bridge on this node and owns:
//
//   * one OUT client (clean session, a client id made of a hash and a random
//     part of the run): every out route publishes through it. The driver keeps
//     its own copy of every publish that is not acknowledged yet (`Tracker`),
//     chooses the packet identifier of each QoS 1/2 publish itself (rumqttc
//     keeps a non-zero `Publish::pkid` as given) and matches PUBACK / PUBREC /
//     PUBCOMP by it, so nothing depends on the order of rumqttc's events. After
//     every reconnect the copy is sent again, because the session is clean.
//   * one IN client per in route (persistent session, manual acknowledgements,
//     QoS 0 or 1, a client id that is a hash of instance, bridge and route):
//     `release(route)` closes that client and the broker keeps what was not
//     acknowledged for the next `receive`; `discard(route)` drops the session
//     for good.
//
// The runtime owns retry and backoff of the whole connection. What a driver
// does by itself is only what rumqttc forces on it: its event loop reconnects,
// so the driver rides through a broker restart for up to `request_timeout`
// (re-sending its copy), and gives up with a classified error after that; an
// authentication or configuration refusal is never retried here.
//
// Connections go to the addresses the runtime resolved and approved
// (`addr_guard`), never to a name. rumqttc takes the TCP target and the TLS
// server name from one string, so the address is passed and the certificate is
// verified against the host name by `TlsBuilt::config_for_name`; the price is
// that no SNI is sent (rumqttc 0.25 has no hook to give the handshake another
// name than the address it connects to; PLAN section 16.8).
//
// Secrets (the password, the client key) come from `DriverSpec::secrets` only;
// no error text or log line carries them or a broker-supplied string.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use serde_json::{Map, Value};
use tokio::sync::{oneshot, Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use super::backoff::jitter_unit;
use super::driver::{
    AckToken, BridgeDriver, DriverError, DriverFactory, DriverRoute, DriverSpec, InMessage,
    OutMessage, ReceiveLimits, SendOutcome,
};
use super::model::{BridgeConfig, BridgeKind, RouteDirection};
use super::pump::PumpLimits;
use super::supervisor::parse_hosts;

/// Header of a record that asks for the retain flag (`retain = from_header`).
pub const RETAIN_HEADER: &str = "mqtt.retain";
/// Header the driver puts on a message the broker delivered as retained.
pub const RETAINED_HEADER: &str = "mqtt.retained";

const DEFAULT_KEEPALIVE_S: u64 = 30;
const DEFAULT_SESSION_EXPIRY_S: u64 = 3600;
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// A broker that keeps Nagle on (Mosquitto's default) holds its acks until our
/// delayed ACK, about 40 ms per full window, so the window bounds QoS 1/2
/// throughput at roughly `window / 40 ms` (100: 2.5k msg/s, 1000: 18-26k on
/// the M5-T gate host). MQTT 5 brokers lower it with Receive Maximum.
const DEFAULT_MAX_INFLIGHT: u64 = 1000;
/// Publishes the driver holds unacknowledged at once; `send` waits for room.
const TRACKER_LIMIT: usize = 4096;
/// Capacity of the request channel of a client (never the limiting factor:
/// the tracker bounds what is queued).
const CHANNEL_CAP: usize = TRACKER_LIMIT + 256;
/// Room left for the topic and the properties on top of the payload.
const PACKET_OVERHEAD: usize = 64 * 1024;
const MAX_TOPIC_BYTES: usize = 65_535;
const MAX_FILTERS: usize = 32;
/// Pause between two attempts of the event loop to reconnect.
const RECONNECT_BASE: Duration = Duration::from_millis(250);
const RECONNECT_CAP: Duration = Duration::from_secs(5);
/// How long a closing client gets to flush its last packets.
const CLOSE_GRACE: Duration = Duration::from_secs(2);
/// The start of the filter of the request that wakes a parked event loop (never
/// subscribed, so unsubscribing it changes nothing at the broker; it has no
/// `$`, which some brokers reserve for their own topics).
const WAKE_FILTER_PREFIX: &str = "tf-wake/";
/// rumqttc's own packet counter is a `u16` that is meant to wrap at the
/// inflight limit; one that has escaped (see `Tracker::wake_taken`) is
/// replaced by a new client long before it could overflow.
const WAKE_COUNTER_LIMIT: u16 = 60_000;
/// The most an in route's packet limit can be. The limit is a small multiple of
/// the route's `max_msg_bytes` (`in_packet_limit`): a message above the route's
/// limit but below the packet limit reaches the pump and is dead-lettered
/// there, instead of breaking the connection, which a broker would then
/// redeliver for ever; the packet limit itself stays low enough that a burst
/// of the largest packets cannot exhaust the memory.
const IN_HARD_PACKET: usize = 64 * 1024 * 1024;
/// What an in packet may carry above the message limit: topic, properties.
const IN_PACKET_SLACK: usize = 64 * 1024;
/// The out client reads acknowledgements only.
const OUT_MAX_IN: usize = 64 * 1024;
/// A QoS 0 message is dropped only when the inbox holds this many times its
/// budget (the socket is left unread long before).
const IN_FUSE_FACTOR: usize = 8;

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// What `validate_config` refuses: the path of the setting, a stable code and
/// a sentence. Never carries a value that could be a secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct MqttConfigError {
    pub field: String,
    /// `invalid` unless a caller needs to tell the refusal apart.
    pub code: &'static str,
    pub message: String,
}

fn bad<T>(field: impl Into<String>, message: impl Into<String>) -> Result<T, MqttConfigError> {
    bad_code(field, "invalid", message)
}

fn bad_code<T>(
    field: impl Into<String>,
    code: &'static str,
    message: impl Into<String>,
) -> Result<T, MqttConfigError> {
    Err(MqttConfigError {
        field: field.into(),
        code,
        message: message.into(),
    })
}

/// The protocol version the bridge asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionChoice {
    V5,
    V3,
    /// MQTT 5 first, 3.1.1 when the broker refuses the protocol version.
    Auto,
}

/// The protocol a connection resolved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    V5,
    V3,
}

impl Wire {
    pub fn label(self) -> &'static str {
        match self {
            Wire::V5 => "mqtt 5",
            Wire::V3 => "mqtt 3.1.1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMode {
    None,
    Plain {
        username: String,
    },
    /// The broker takes the identity from the client certificate.
    External,
}

/// The connection-wide settings (`endpoint` and `auth` of the bridge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MqttSettings {
    pub version: VersionChoice,
    pub keepalive: Duration,
    pub session_expiry_s: u32,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub max_inflight: u16,
    pub auth: AuthMode,
}

const ENDPOINT_KEYS: &[&str] = &[
    "hosts",
    "port",
    "version",
    "keepalive_s",
    "session_expiry_s",
    "connect_timeout_ms",
    "request_timeout_ms",
    "max_inflight",
];

fn number(
    map: &Map<String, Value>,
    section: &str,
    key: &str,
    range: std::ops::RangeInclusive<u64>,
    default: u64,
) -> Result<u64, MqttConfigError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => match value.as_u64().filter(|n| range.contains(n)) {
            Some(n) => Ok(n),
            None => bad(
                format!("{section}.{key}"),
                format!(
                    "must be a whole number from {} to {}",
                    range.start(),
                    range.end()
                ),
            ),
        },
    }
}

impl MqttSettings {
    pub fn parse(
        endpoint: &Map<String, Value>,
        auth: &Map<String, Value>,
    ) -> Result<Self, MqttConfigError> {
        for key in endpoint.keys() {
            if !ENDPOINT_KEYS.contains(&key.as_str()) {
                return bad(format!("endpoint.{key}"), "is not an MQTT setting");
            }
        }
        let version = match endpoint.get("version") {
            None | Some(Value::Null) => VersionChoice::Auto,
            Some(Value::String(s)) => match s.as_str() {
                "auto" => VersionChoice::Auto,
                "v5" | "5" | "5.0" => VersionChoice::V5,
                "v3" | "3" | "3.1.1" | "v3.1.1" => VersionChoice::V3,
                _ => return bad("endpoint.version", "must be auto, v5 or v3"),
            },
            Some(Value::Number(n)) => match n.as_u64() {
                Some(5) => VersionChoice::V5,
                Some(3) => VersionChoice::V3,
                _ => return bad("endpoint.version", "must be auto, v5 or v3"),
            },
            Some(_) => return bad("endpoint.version", "must be auto, v5 or v3"),
        };
        let keepalive = number(
            endpoint,
            "endpoint",
            "keepalive_s",
            5..=1200,
            DEFAULT_KEEPALIVE_S,
        )?;
        let session = number(
            endpoint,
            "endpoint",
            "session_expiry_s",
            60..=604_800,
            DEFAULT_SESSION_EXPIRY_S,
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
        let inflight = number(
            endpoint,
            "endpoint",
            "max_inflight",
            1..=10_000,
            DEFAULT_MAX_INFLIGHT,
        )?;

        for key in auth.keys() {
            if !matches!(key.as_str(), "mechanism" | "username") {
                return bad(format!("auth.{key}"), "is not an MQTT setting");
            }
        }
        let username = auth
            .get("username")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|u| !u.is_empty());
        if auth
            .get("username")
            .is_some_and(|u| !u.is_string() && !u.is_null())
        {
            return bad("auth.username", "must be text");
        }
        let mechanism = match auth.get("mechanism") {
            None | Some(Value::Null) => {
                if username.is_some() {
                    "plain"
                } else {
                    "none"
                }
            }
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return bad("auth.mechanism", "must be none, plain or external"),
        };
        let auth = match (mechanism, username) {
            ("none", None) => AuthMode::None,
            ("none", Some(_)) => return bad("auth.username", "is set but the mechanism is none"),
            ("plain", Some(u)) => {
                if u.len() > MAX_TOPIC_BYTES || u.contains('\0') {
                    return bad("auth.username", "is not a valid MQTT user name");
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
            _ => return bad("auth.mechanism", "must be none, plain or external"),
        };
        Ok(Self {
            version,
            keepalive: Duration::from_secs(keepalive),
            session_expiry_s: session as u32,
            connect_timeout: Duration::from_millis(connect),
            request_timeout: Duration::from_millis(request),
            max_inflight: inflight as u16,
            auth,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetainMode {
    Never,
    Always,
    /// The record's `mqtt.retain` header decides (`1`, `true`, `yes`).
    FromHeader,
}

/// `external` of an out route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutSettings {
    /// The MQTT topic; a mapping `destination` expression overrides it.
    pub topic: Option<String>,
    pub qos: u8,
    pub retain: RetainMode,
}

/// `external` of an in route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InSettings {
    pub filters: Vec<String>,
    pub qos: u8,
    /// Deliver what the broker retained (with `mqtt.retained`) or skip it.
    pub deliver_retained: bool,
}

fn qos_of(map: &Map<String, Value>, field: &str) -> Result<u8, MqttConfigError> {
    match map.get("qos") {
        None | Some(Value::Null) => Ok(1),
        Some(v) => match v.as_u64().filter(|q| *q <= 2) {
            Some(q) => Ok(q as u8),
            None => bad(format!("{field}.qos"), "must be 0, 1 or 2"),
        },
    }
}

fn external_object<'a>(
    external: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, MqttConfigError> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    match external {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(EMPTY.get_or_init(Map::new)),
        _ => bad(field, "must be an object"),
    }
}

/// A topic name a message can be published to.
pub fn valid_topic_name(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= MAX_TOPIC_BYTES
        && !topic.starts_with('$')
        && !topic.contains(['+', '#', '\0'])
}

/// A topic filter a client can subscribe to (shared subscriptions excluded).
pub fn valid_filter(filter: &str) -> bool {
    if filter.is_empty() || filter.len() > MAX_TOPIC_BYTES || filter.contains('\0') {
        return false;
    }
    if filter.starts_with("$share/") {
        return false;
    }
    let levels: Vec<&str> = filter.split('/').collect();
    levels.iter().enumerate().all(|(i, level)| match *level {
        "#" => i == levels.len() - 1,
        "+" => true,
        other => !other.contains(['+', '#']),
    })
}

/// Whether `filter` matches the topic name `topic` (MQTT 4.7). A topic that
/// starts with `$` is not matched by a filter that starts with a wildcard.
pub fn filter_matches(filter: &str, topic: &str) -> bool {
    if topic.starts_with('$') && (filter.starts_with('#') || filter.starts_with('+')) {
        return false;
    }
    let mut filter_levels = filter.split('/');
    let mut topic_levels = topic.split('/');
    loop {
        match (filter_levels.next(), topic_levels.next()) {
            (Some("#"), _) => return true,
            (Some("+"), Some(_)) => {}
            (Some(f), Some(t)) if f == t => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

impl OutSettings {
    pub fn parse(external: &Value, has_destination: bool) -> Result<Self, MqttConfigError> {
        let map = external_object(external, "external")?;
        for key in map.keys() {
            if !matches!(key.as_str(), "topic" | "topic_template" | "qos" | "retain") {
                return bad(format!("external.{key}"), "is not an MQTT out setting");
            }
        }
        let topic = match (map.get("topic"), map.get("topic_template")) {
            (Some(Value::String(t)), None) | (None, Some(Value::String(t))) => Some(t.trim()),
            (None, None) | (Some(Value::Null), None) | (None, Some(Value::Null)) => None,
            (Some(_), Some(_)) => {
                return bad(
                    "external.topic",
                    "topic and topic_template are the same setting",
                )
            }
            _ => return bad("external.topic", "must be text"),
        };
        let topic = match topic.filter(|t| !t.is_empty()) {
            Some(t) if valid_topic_name(t) => Some(t.to_string()),
            Some(_) => {
                return bad(
                    "external.topic",
                    "must be a topic name without wildcards, not starting with '$'",
                )
            }
            None if has_destination => None,
            None => {
                return bad(
                    "external.topic",
                    "an out route needs a topic or a destination expression",
                )
            }
        };
        let retain = match map.get("retain") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => RetainMode::Never,
            Some(Value::Bool(true)) => RetainMode::Always,
            Some(Value::String(s)) => match s.as_str() {
                "never" | "false" => RetainMode::Never,
                "always" | "true" => RetainMode::Always,
                "from_header" => RetainMode::FromHeader,
                _ => return bad("external.retain", "must be false, true or from_header"),
            },
            Some(_) => return bad("external.retain", "must be false, true or from_header"),
        };
        Ok(Self {
            topic,
            qos: qos_of(map, "external")?,
            retain,
        })
    }
}

impl InSettings {
    pub fn parse(external: &Value) -> Result<Self, MqttConfigError> {
        let map = external_object(external, "external")?;
        for key in map.keys() {
            if !matches!(key.as_str(), "filters" | "filter" | "qos" | "retained") {
                return bad(format!("external.{key}"), "is not an MQTT in setting");
            }
        }
        let mut filters: Vec<String> = Vec::new();
        match (map.get("filters"), map.get("filter")) {
            (Some(Value::Array(list)), None) => {
                for entry in list {
                    match entry.as_str() {
                        Some(f) => filters.push(f.trim().to_string()),
                        None => return bad("external.filters", "must be a list of text"),
                    }
                }
            }
            (None, Some(Value::String(f))) => filters.push(f.trim().to_string()),
            (None, None) => {}
            _ => return bad("external.filters", "must be a list of text"),
        }
        if filters.is_empty() {
            return bad(
                "external.filters",
                "an in route needs at least one topic filter",
            );
        }
        if filters.len() > MAX_FILTERS {
            return bad("external.filters", format!("at most {MAX_FILTERS} filters"));
        }
        if filters.iter().any(|f| f.starts_with("$share/")) {
            return bad(
                "external.filters",
                "shared subscriptions are not supported by this driver",
            );
        }
        if !filters.iter().all(|f| valid_filter(f)) {
            return bad("external.filters", "holds a topic filter that is not valid");
        }
        let deliver_retained = match map.get("retained") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) if s == "deliver" => true,
            Some(Value::String(s)) if s == "ignore" => false,
            Some(_) => return bad("external.retained", "must be deliver or ignore"),
        };
        let qos = qos_of(map, "external")?;
        if qos > 1 {
            // A QoS 2 exchange spans two packets (PUBLISH, then PUBREL after
            // our PUBREC). A route client that is released or reconnects
            // between the two meets a PUBREL it has no state for and rumqttc
            // stops with `Unsolicited`, so the route would stall.
            return bad_code(
                "external.qos",
                "in_qos2_unsupported",
                "an in route reads with QoS 0 or 1; QoS 2 is not supported for reading",
            );
        }
        Ok(Self {
            filters,
            qos,
            deliver_retained,
        })
    }
}

/// The checks of the saved configuration of an MQTT bridge: the settings of
/// the connection, of every route, and the rule that keeps a bridge on
/// MQTT 3.1.1 (no headers, so no loop guard) from feeding itself.
pub fn validate_config(config: &BridgeConfig) -> Result<(), MqttConfigError> {
    let settings = MqttSettings::parse(&config.endpoint, &config.auth)?;
    parse_hosts(&config.endpoint).or_else(|e| bad("endpoint.hosts", e))?;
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

    struct Planned {
        index: usize,
        direction: RouteDirection,
        topic: Option<String>,
        /// The mapping has a destination expression: where it writes is
        /// decided per message.
        has_destination: bool,
        filters: Vec<String>,
        allow_echo: bool,
        enabled: bool,
    }
    let mut planned = Vec::new();
    for (index, route) in config.routes.iter().enumerate() {
        let at = |e: MqttConfigError| MqttConfigError {
            field: format!("routes[{index}].{}", e.field),
            code: e.code,
            message: e.message,
        };
        let has_destination = route
            .mapping
            .get("destination")
            .is_some_and(|d| !d.is_null());
        let (topic, filters) = match route.direction {
            RouteDirection::Out => (
                OutSettings::parse(&route.external, has_destination)
                    .map_err(at)?
                    .topic,
                Vec::new(),
            ),
            RouteDirection::In => (
                None,
                InSettings::parse(&route.external).map_err(at)?.filters,
            ),
        };
        planned.push(Planned {
            index,
            direction: route.direction,
            topic,
            has_destination: route.direction == RouteDirection::Out && has_destination,
            filters,
            allow_echo: route
                .loop_guard
                .get("allow_echo")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            enabled: route.enabled,
        });
    }

    // MQTT 3.1.1 carries no headers, so `tf-bridge-origin` and `tf-hops`
    // cannot travel: the only protection is to refuse a place that one route
    // writes and another reads. `auto` may end up on 3.1.1, so it is held to
    // the same rule; only an explicit v5 relies on the headers.
    if settings.version != VersionChoice::V5 {
        for out in planned
            .iter()
            .filter(|p| p.direction == RouteDirection::Out && p.enabled)
        {
            for input in planned
                .iter()
                .filter(|p| p.direction == RouteDirection::In && p.enabled)
            {
                // A destination expression can name any topic, so it may land
                // on anything an in route reads.
                let meets = out.has_destination
                    || out
                        .topic
                        .as_ref()
                        .is_some_and(|t| input.filters.iter().any(|f| filter_matches(f, t)));
                if out.allow_echo || input.allow_echo || !meets {
                    continue;
                }
                return bad(
                    format!("routes[{}]", out.index),
                    format!(
                        "route {} reads the topic route {} writes, and MQTT 3.1.1 has no headers \
                         to stop the loop; use MQTT 5 or pick another topic",
                        input.index + 1,
                        out.index + 1
                    ),
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Error classification
// ---------------------------------------------------------------------------

/// What went wrong with a connection, in the terms the runtime understands.
/// The texts are fixed words: nothing a broker or the system said is passed
/// on, because it may quote what was sent to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// CONNACK: bad user name or password, not authorized, banned.
    AuthRefused,
    /// CONNACK: the client identifier was refused.
    ClientIdRefused,
    /// CONNACK: the protocol version is not accepted.
    ProtocolVersion,
    /// CONNACK or DISCONNECT: the server is busy, shutting down, moved.
    ServerUnavailable,
    /// The server certificate (or the one of the client) was refused.
    TlsCertificate,
    /// The TLS handshake failed for another reason.
    TlsHandshake,
    /// Connection refused, reset, no route.
    Network,
    /// The broker closed the connection (or the stream ended in the middle of
    /// a packet) without a refusal it could be read from. Like `Network` for
    /// the runtime; apart from it, because it is what an MQTT 3.1.1 server
    /// does to an MQTT 5 CONNECT.
    Closed,
    Timeout,
    /// The broker sent something this client could not follow.
    Protocol,
    /// SUBACK: the broker refused the subscription for lack of rights.
    TopicNotAuthorized,
    /// SUBACK: the broker refused the subscription for another reason.
    SubscribeRefused,
    /// SUBACK: the broker granted a lower QoS than the route asks for.
    SubscribeDowngraded,
    /// A message larger than the hard packet limit of an in route (MQTT 3.1.1
    /// cannot refuse it, the connection cannot read it).
    OversizeIncoming,
}

impl FaultKind {
    /// The stable token of the status and of the logs.
    pub fn code(self) -> &'static str {
        match self {
            Self::AuthRefused => "auth_refused",
            Self::ClientIdRefused => "client_id_refused",
            Self::ProtocolVersion => "protocol_version",
            Self::ServerUnavailable => "server_unavailable",
            Self::TlsCertificate => "tls_certificate",
            Self::TlsHandshake => "tls_handshake",
            Self::Network | Self::Closed => "network",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::TopicNotAuthorized => "topic_not_authorized",
            Self::SubscribeRefused => "subscribe_refused",
            Self::SubscribeDowngraded => "subscribe_downgraded",
            Self::OversizeIncoming => "message_too_large",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::AuthRefused => "the broker refused the login (credentials or rights)",
            Self::ClientIdRefused => "the broker refused the client identifier",
            Self::ProtocolVersion => "the broker does not accept this MQTT protocol version",
            Self::ServerUnavailable => "the broker is busy, shutting down or has moved",
            Self::TlsCertificate => {
                "a certificate was refused (untrusted, expired, wrong name or pin mismatch)"
            }
            Self::TlsHandshake => {
                "the TLS handshake with the broker failed (the connection goes to an address, \
                 so no server name is sent: a broker that picks its certificate by name may \
                 need a default certificate)"
            }
            Self::Network | Self::Closed => "the connection to the broker failed",
            Self::Timeout => "the broker did not answer in time",
            Self::Protocol => "the broker sent something this client could not follow",
            Self::TopicNotAuthorized => "the broker refused the subscription: not authorized",
            Self::SubscribeRefused => "the broker refused the subscription",
            Self::SubscribeDowngraded => "the broker granted a lower QoS than the route asks for",
            Self::OversizeIncoming => {
                "a message is larger than the packet limit of this connection (a small multiple \
                 of the route's message limit); lower it at the broker or discard it by \
                 clearing the route's session"
            }
        }
    }

    /// Retrying the same connection cannot help; the runtime is told at once.
    pub fn is_fatal(self) -> bool {
        matches!(
            self,
            Self::AuthRefused
                | Self::ClientIdRefused
                | Self::ProtocolVersion
                | Self::TlsCertificate
                | Self::TlsHandshake
                | Self::TopicNotAuthorized
                | Self::SubscribeRefused
                | Self::SubscribeDowngraded
                | Self::OversizeIncoming
        )
    }

    /// Whether `auto` should try MQTT 3.1.1 after this answer to a v5 CONNECT:
    /// a refused protocol version, or a broker that closed the connection or
    /// sent something that is not a CONNACK (what an MQTT 3.1.1 server does:
    /// a two byte CONNACK, which a v5 client reads as a truncated packet, then
    /// the end of the stream). A broker that answers in v5 (busy, quota
    /// exceeded, refused login), a refused TCP connection and a silence are
    /// not signs of an older protocol.
    pub fn suggests_older_protocol(self) -> bool {
        matches!(self, Self::ProtocolVersion | Self::Protocol | Self::Closed)
    }

    /// Retrying the same connection cannot help, now that it has worked
    /// once. A handshake that fails after it did work is a broker that is
    /// restarting or a certificate rolled over: it is ridden out like a lost
    /// connection instead of being reported as a configuration error.
    pub fn is_fatal_after_connect(self) -> bool {
        self.is_fatal() && self != Self::TlsHandshake
    }

    /// `into_error` for a failure of a connection that has worked before.
    pub fn into_error_after_connect(self) -> DriverError {
        if self == Self::TlsHandshake {
            DriverError::transient(self.code(), self.message())
        } else {
            self.into_error()
        }
    }

    pub fn into_error(self) -> DriverError {
        match self {
            Self::AuthRefused => DriverError::auth(self.message()),
            Self::ClientIdRefused
            | Self::ProtocolVersion
            | Self::TlsCertificate
            | Self::TlsHandshake
            | Self::TopicNotAuthorized
            | Self::SubscribeRefused
            | Self::SubscribeDowngraded
            | Self::OversizeIncoming => DriverError::config(self.code(), self.message()),
            _ => DriverError::transient(self.code(), self.message()),
        }
    }

    /// The failure of one in route's own client. Only what concerns the
    /// route's own subscription stays with the route (the connection and the
    /// other routes run on); a fault of the transport or of the login
    /// concerns the whole connection, which the runtime then closes and
    /// resolves anew (the broker's address may have changed).
    pub fn into_route_error(self) -> DriverError {
        let error = self.into_error();
        match self {
            Self::TopicNotAuthorized
            | Self::SubscribeRefused
            | Self::SubscribeDowngraded
            | Self::OversizeIncoming
            | Self::ClientIdRefused => error.for_route(),
            _ => error,
        }
    }

    /// `into_route_error` for a route that has been running.
    pub fn into_route_error_after_connect(self) -> DriverError {
        if self == Self::TlsHandshake {
            self.into_error_after_connect()
        } else {
            self.into_route_error()
        }
    }
}

/// The rustls error somewhere in the source chain of an I/O error.
fn rustls_error(error: &std::io::Error) -> Option<&rustls::Error> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
}

fn classify_rustls(error: &rustls::Error) -> FaultKind {
    use rustls::AlertDescription as A;
    match error {
        rustls::Error::InvalidCertificate(_)
        | rustls::Error::NoCertificatesPresented
        | rustls::Error::InvalidCertRevocationList(_) => FaultKind::TlsCertificate,
        // The pin verifier of `tls.rs` says so in these words.
        rustls::Error::General(text) if text.contains("pinned") || text.contains("certificate") => {
            FaultKind::TlsCertificate
        }
        rustls::Error::AlertReceived(
            A::BadCertificate
            | A::UnsupportedCertificate
            | A::CertificateRevoked
            | A::CertificateExpired
            | A::CertificateUnknown
            | A::UnknownCA
            | A::AccessDenied
            | A::CertificateRequired,
        ) => FaultKind::TlsCertificate,
        // The peer cannot agree with us on versions or ciphers: a setting,
        // which retrying does not change.
        rustls::Error::PeerIncompatible(_)
        | rustls::Error::AlertReceived(
            A::HandshakeFailure
            | A::ProtocolVersion
            | A::InsufficientSecurity
            | A::NoApplicationProtocol
            | A::UnrecognisedName,
        ) => FaultKind::TlsHandshake,
        // Any other alert or failure may pass: a broker that is starting up, a
        // load balancer that resets a connection.
        _ => FaultKind::Network,
    }
}

fn classify_io(error: &std::io::Error) -> FaultKind {
    if let Some(tls) = rustls_error(error) {
        return classify_rustls(tls);
    }
    match error.kind() {
        std::io::ErrorKind::TimedOut => FaultKind::Timeout,
        _ => FaultKind::Network,
    }
}

fn classify_tls_error(error: &rumqttc::TlsError) -> FaultKind {
    match error {
        rumqttc::TlsError::Io(io) => classify_io(io),
        rumqttc::TlsError::TLS(tls) => classify_rustls(tls),
        rumqttc::TlsError::Addr(_) => FaultKind::Network,
        _ => FaultKind::TlsCertificate,
    }
}

fn classify_code_v4(code: rumqttc::ConnectReturnCode) -> FaultKind {
    use rumqttc::ConnectReturnCode as C;
    match code {
        C::RefusedProtocolVersion => FaultKind::ProtocolVersion,
        C::BadClientId => FaultKind::ClientIdRefused,
        C::ServiceUnavailable => FaultKind::ServerUnavailable,
        C::BadUserNamePassword | C::NotAuthorized => FaultKind::AuthRefused,
        C::Success => FaultKind::Protocol,
    }
}

fn classify_code_v5(code: rumqttc::v5::mqttbytes::v5::ConnectReturnCode) -> FaultKind {
    use rumqttc::v5::mqttbytes::v5::ConnectReturnCode as C;
    match code {
        C::Success => FaultKind::Protocol,
        C::RefusedProtocolVersion | C::UnsupportedProtocolVersion => FaultKind::ProtocolVersion,
        C::BadClientId | C::ClientIdentifierNotValid => FaultKind::ClientIdRefused,
        C::BadUserNamePassword | C::NotAuthorized | C::Banned | C::BadAuthenticationMethod => {
            FaultKind::AuthRefused
        }
        C::ServiceUnavailable
        | C::ServerUnavailable
        | C::ServerBusy
        | C::QuotaExceeded
        | C::UseAnotherServer
        | C::ServerMoved
        | C::ConnectionRateExceeded
        | C::UnspecifiedError
        | C::ImplementationSpecificError => FaultKind::ServerUnavailable,
        C::MalformedPacket
        | C::ProtocolError
        | C::TopicNameInvalid
        | C::PacketTooLarge
        | C::PayloadFormatInvalid
        | C::RetainNotSupported
        | C::QoSNotSupported => FaultKind::Protocol,
    }
}

pub(crate) fn classify_v4(error: &rumqttc::ConnectionError) -> FaultKind {
    use rumqttc::ConnectionError as E;
    match error {
        E::ConnectionRefused(code) => classify_code_v4(*code),
        E::NetworkTimeout | E::FlushTimeout => FaultKind::Timeout,
        E::Io(io) => classify_io(io),
        E::Tls(tls) => classify_tls_error(tls),
        E::MqttState(rumqttc::StateError::Io(io)) => classify_io(io),
        // TLS 1.3: the client finishes its handshake before the server has
        // judged the client certificate, so that alert arrives with the first
        // read of the session, inside the packet decoder. Only a TLS error is
        // taken here: any other read failure of the decoder stays a protocol
        // error, which is what lets `auto` fall back to MQTT 3.1.1.
        E::MqttState(rumqttc::StateError::Deserialization(rumqttc::Error::Io(io)))
            if rustls_error(io).is_some() =>
        {
            classify_io(io)
        }
        E::MqttState(rumqttc::StateError::ConnectionAborted) => FaultKind::Closed,
        E::RequestsDone => FaultKind::Network,
        E::MqttState(rumqttc::StateError::Deserialization(
            rumqttc::Error::PayloadSizeLimitExceeded(_),
        )) => FaultKind::OversizeIncoming,
        E::MqttState(_) | E::NotConnAck(_) => FaultKind::Protocol,
    }
}

pub(crate) fn classify_v5(error: &rumqttc::v5::ConnectionError) -> FaultKind {
    use rumqttc::v5::mqttbytes::v5::DisconnectReasonCode as D;
    use rumqttc::v5::ConnectionError as E;
    use rumqttc::v5::StateError as S;
    match error {
        E::ConnectionRefused(code) => classify_code_v5(*code),
        E::Timeout(_) => FaultKind::Timeout,
        E::Io(io) => classify_io(io),
        E::Tls(tls) => classify_tls_error(tls),
        E::MqttState(S::Io(io)) => classify_io(io),
        E::MqttState(S::Deserialization(rumqttc::v5::mqttbytes::Error::Io(io)))
            if rustls_error(io).is_some() =>
        {
            classify_io(io)
        }
        E::MqttState(S::ConnectionAborted) => FaultKind::Closed,
        E::RequestsDone => FaultKind::Network,
        E::MqttState(S::Deserialization(
            rumqttc::v5::mqttbytes::Error::PayloadSizeLimitExceeded { .. },
        )) => FaultKind::OversizeIncoming,
        E::MqttState(S::ConnFail { reason }) => classify_code_v5(*reason),
        E::MqttState(S::ServerDisconnect { reason_code, .. }) => match reason_code {
            D::NotAuthorized => FaultKind::AuthRefused,
            D::ServerBusy | D::ServerShuttingDown | D::SessionTakenOver => {
                FaultKind::ServerUnavailable
            }
            _ => FaultKind::Network,
        },
        E::MqttState(_) | E::NotConnAck(_) => FaultKind::Protocol,
    }
}

/// What the broker said about one publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Accepted,
    /// Not taken for now (quota, a transient broker error): try again.
    Transient(&'static str),
    /// Never going to be taken as it is (rights, topic, size, format).
    Permanent(&'static str),
}

pub(crate) fn verdict_puback(reason: rumqttc::v5::mqttbytes::v5::PubAckReason) -> Verdict {
    use rumqttc::v5::mqttbytes::v5::PubAckReason as R;
    match reason {
        R::Success | R::NoMatchingSubscribers => Verdict::Accepted,
        R::NotAuthorized => Verdict::Permanent("the broker refused the publish: not authorized"),
        R::TopicNameInvalid => Verdict::Permanent("the broker refused the topic name"),
        R::PayloadFormatInvalid => Verdict::Permanent("the broker refused the payload format"),
        R::QuotaExceeded => Verdict::Transient("the broker's quota is exceeded"),
        R::UnspecifiedError | R::ImplementationSpecificError | R::PacketIdentifierInUse => {
            Verdict::Transient("the broker could not take the message now")
        }
    }
}

pub(crate) fn verdict_pubrec(reason: rumqttc::v5::mqttbytes::v5::PubRecReason) -> Verdict {
    use rumqttc::v5::mqttbytes::v5::PubRecReason as R;
    match reason {
        R::Success | R::NoMatchingSubscribers => Verdict::Accepted,
        R::NotAuthorized => Verdict::Permanent("the broker refused the publish: not authorized"),
        R::TopicNameInvalid => Verdict::Permanent("the broker refused the topic name"),
        R::PayloadFormatInvalid => Verdict::Permanent("the broker refused the payload format"),
        R::QuotaExceeded => Verdict::Transient("the broker's quota is exceeded"),
        R::UnspecifiedError | R::ImplementationSpecificError | R::PacketIdentifierInUse => {
            Verdict::Transient("the broker could not take the message now")
        }
    }
}

// ---------------------------------------------------------------------------
// The record of publishes that are not acknowledged yet
// ---------------------------------------------------------------------------

/// Where one publish is on its way to the broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Not handed to the client yet (or to be handed again after a reconnect).
    Queued,
    /// Handed to the client under its packet identifier (QoS 0: waiting for
    /// the write notice); waiting for PUBACK or PUBREC.
    Sent,
    /// QoS 2: PUBREC arrived and PUBREL went out; waiting for PUBCOMP.
    Received,
}

#[derive(Debug)]
pub(crate) struct Slot<T> {
    pub qos: u8,
    pub pkid: Option<u16>,
    pub stage: Stage,
    pub data: T,
}

/// What an acknowledgement means for a publish that left the tracker.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Resolved<T> {
    pub data: T,
    pub verdict: Verdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ack {
    PubAck,
    PubRec,
    PubComp,
}

/// The driver's own copy of every publish the broker has not acknowledged, in
/// the order the publishes were made, and the owner of the packet identifiers.
///
/// rumqttc would assign the identifiers itself and tell them only through
/// `Outgoing::Publish` events, which cannot be tied to a publish reliably: an
/// event of the last connection survives a reconnect, and rumqttc frees an
/// identifier at PUBREC and wraps around, so a new publish may reuse the
/// identifier of a QoS 2 message still waiting for PUBCOMP. So the driver
/// hands rumqttc publishes that already carry a non-zero identifier
/// (`Publish::pkid` is kept as given, rumqttc 0.25 `state.rs`
/// `outgoing_publish`), picks the identifier here and releases it only when the
/// exchange is over (PUBACK, rejected PUBREC, PUBCOMP). An acknowledgement is
/// then matched by (identifier, kind, stage) and nothing depends on event
/// order. Pure data: the tests drive it without a broker.
#[derive(Debug)]
pub(crate) struct Tracker<T> {
    /// By sequence number, which is the order the publishes were made in.
    slots: BTreeMap<u64, Slot<T>>,
    next_seq: u64,
    /// Sequence numbers of the slots in each state that a hot path looks for,
    /// so no event walks the whole record: the publishes not handed over yet,
    /// and the QoS 0 ones handed over and waiting for the write notice.
    queued: BTreeSet<u64>,
    sent0: BTreeSet<u64>,
    /// The sequence number of the exchange open under an identifier.
    by_pkid: HashMap<u16, u64>,
    max_pkid: u16,
    cursor: u16,
    /// The identifier rumqttc's own counter gives the next request it numbers
    /// (the wake-up UNSUBSCRIBE), kept out of reach of the publishes so the
    /// two never share an identifier; 0: not reserved.
    wake_id: u16,
    /// Where rumqttc's counter wraps to 1.
    counter_max: u16,
    /// A caller gave up since the last sweep, so a queued publish may have lost
    /// its waiter. Looking for those only then keeps an event of the loop from
    /// walking the whole queue: with a batch larger than the window that was
    /// quadratic in the batch.
    abandoned: bool,
}

impl<T> Tracker<T> {
    pub fn new(max_pkid: u16) -> Self {
        let max_pkid = max_pkid.max(1);
        Self {
            slots: BTreeMap::new(),
            next_seq: 0,
            queued: BTreeSet::new(),
            sent0: BTreeSet::new(),
            by_pkid: HashMap::new(),
            max_pkid,
            cursor: 0,
            wake_id: 0,
            counter_max: max_pkid,
            abandoned: false,
        }
    }

    /// A tracker that also keeps the identifier of the next wake-up request
    /// free. rumqttc numbers its own requests 1, 2, ... up to `counter_max`
    /// and then 1 again (`state.rs` `next_pkid`), and the only request of that
    /// kind the driver makes is the wake-up, so which identifier it takes next
    /// follows from the ones seen (`wake_taken`). Needs two identifiers at
    /// least: with one, the publishes and the wake-up would have none to share.
    pub fn with_wake(max_pkid: u16) -> Self {
        let mut tracker = Self::new(max_pkid);
        if tracker.max_pkid >= 2 {
            tracker.wake_id = 1;
        }
        tracker
    }

    /// Where rumqttc's counter wraps (MQTT 5: the broker's Receive Maximum
    /// when it is lower than the limit).
    pub fn set_counter_max(&mut self, max: u16) {
        self.counter_max = max.max(1);
    }

    /// The wake-up request just went out under `pkid`. Returns `true` when
    /// the counter has run past the identifiers rumqttc itself would use
    /// (the broker's Receive Maximum shrank under it, and rumqttc then never
    /// wraps: `next_pkid` compares for equality) and is close to overflowing.
    pub fn wake_taken(&mut self, pkid: u16) -> bool {
        if self.wake_id == 0 {
            return false;
        }
        self.wake_id = if pkid == self.counter_max {
            1
        } else {
            pkid.saturating_add(1)
        };
        pkid >= WAKE_COUNTER_LIMIT
    }

    /// Whether the identifier the next wake-up takes is held by an open
    /// exchange; the wake-up then waits for it (the loop is busy with that
    /// exchange anyway).
    pub fn wake_blocked(&self) -> bool {
        self.wake_id != 0 && self.by_pkid.contains_key(&self.wake_id)
    }

    pub fn push(&mut self, qos: u8, data: T) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.slots.insert(
            seq,
            Slot {
                qos,
                pkid: None,
                stage: Stage::Queued,
                data,
            },
        );
        self.queued.insert(seq);
    }

    /// The next identifier not in use, `None` when all are.
    fn allocate(&mut self) -> Option<u16> {
        for _ in 0..self.max_pkid {
            self.cursor = if self.cursor >= self.max_pkid {
                1
            } else {
                self.cursor + 1
            };
            if self.cursor != self.wake_id && !self.by_pkid.contains_key(&self.cursor) {
                return Some(self.cursor);
            }
        }
        None
    }

    /// Hands the queued publishes to `hand(data, qos, pkid)` in order and
    /// marks them sent. At most `window` QoS>0 exchanges are open at a time
    /// and the walk stops at the first publish that cannot go yet, so nothing
    /// is ever sent past one that waits.
    pub fn dispatch(&mut self, window: usize, mut hand: impl FnMut(&T, u8, u16)) -> usize {
        let mut handed = 0;
        while let Some(&seq) = self.queued.first() {
            let qos = self.slots[&seq].qos;
            let pkid = if qos == 0 {
                0
            } else {
                if self.by_pkid.len() >= window {
                    break;
                }
                let Some(pkid) = self.allocate() else { break };
                self.by_pkid.insert(pkid, seq);
                pkid
            };
            self.queued.remove(&seq);
            let slot = self.slots.get_mut(&seq).expect("a queued slot exists");
            slot.stage = Stage::Sent;
            if pkid != 0 {
                slot.pkid = Some(pkid);
            } else {
                self.sent0.insert(seq);
            }
            hand(&slot.data, qos, pkid);
            handed += 1;
        }
        handed
    }

    /// The client wrote a QoS 0 publish to the socket: the oldest one sent and
    /// not yet written is done. (QoS>0 is not tied to write notices at all.)
    pub fn written_qos0(&mut self) -> Option<Resolved<T>> {
        let seq = self.sent0.pop_first()?;
        let slot = self.slots.remove(&seq)?;
        Some(Resolved {
            data: slot.data,
            verdict: Verdict::Accepted,
        })
    }

    /// An acknowledgement arrived for `pkid`. An accepted PUBREC moves a
    /// QoS 2 publish on and resolves nothing yet; one that is not accepted
    /// ends the exchange (the broker keeps no state for it).
    pub fn acked(&mut self, kind: Ack, pkid: u16, verdict: Verdict) -> Option<Resolved<T>> {
        let seq = *self.by_pkid.get(&pkid)?;
        let slot = self.slots.get_mut(&seq)?;
        let fits = match kind {
            Ack::PubAck => slot.qos == 1 && slot.stage == Stage::Sent,
            Ack::PubRec => slot.qos == 2 && slot.stage == Stage::Sent,
            Ack::PubComp => slot.qos == 2 && slot.stage == Stage::Received,
        };
        if !fits {
            return None;
        }
        if kind == Ack::PubRec && verdict == Verdict::Accepted {
            slot.stage = Stage::Received;
            return None;
        }
        self.by_pkid.remove(&pkid);
        let slot = self.slots.remove(&seq)?;
        Some(Resolved {
            data: slot.data,
            verdict,
        })
    }

    /// The connection came back on a clean session: nothing is on the wire any
    /// more. Every publish is queued again, in its order, and every
    /// identifier is free.
    pub fn reset(&mut self) {
        self.queued.clear();
        self.sent0.clear();
        self.by_pkid.clear();
        for (seq, slot) in &mut self.slots {
            slot.pkid = None;
            slot.stage = Stage::Queued;
            self.queued.insert(*seq);
        }
    }

    /// A caller of a queued publish may have gone away: the next
    /// `drop_abandoned` looks.
    pub fn note_abandoned(&mut self) {
        self.abandoned = true;
    }

    /// `drop_queued`, but only when `note_abandoned` was called since the last
    /// sweep (`dead` is not even asked otherwise). Returns how many dropped.
    pub fn drop_abandoned(&mut self, dead: impl FnMut(&T) -> bool) -> usize {
        if !std::mem::take(&mut self.abandoned) {
            return 0;
        }
        self.drop_queued(dead)
    }

    /// Drops the publishes that were never handed to the client and that
    /// `dead` says nobody waits for (their caller gave up). A publish the
    /// client may write is never dropped here: the broker would answer for it
    /// and the answer must find its slot. Returns how many were dropped.
    pub fn drop_queued(&mut self, mut dead: impl FnMut(&T) -> bool) -> usize {
        let doomed: Vec<u64> = self
            .queued
            .iter()
            .copied()
            .filter(|seq| dead(&self.slots[seq].data))
            .collect();
        for seq in &doomed {
            self.queued.remove(seq);
            self.slots.remove(seq);
        }
        doomed.len()
    }

    /// After a reset: forgets the publishes `dead` says nobody waits for
    /// (nothing of them is on the wire any more). Returns how many.
    pub fn drop_dead(&mut self, mut dead: impl FnMut(&T) -> bool) -> usize {
        let doomed: Vec<u64> = self
            .slots
            .iter()
            .filter(|(_, slot)| dead(&slot.data))
            .map(|(seq, _)| *seq)
            .collect();
        for seq in &doomed {
            self.queued.remove(seq);
            self.slots.remove(seq);
        }
        doomed.len()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.queued.clear();
        self.sent0.clear();
        self.by_pkid.clear();
    }

    /// Exchanges open under an identifier.
    #[cfg(test)]
    pub fn open(&self) -> usize {
        self.by_pkid.len()
    }

    /// The identifier the next wake-up request is expected to take.
    #[cfg(test)]
    pub fn wake_id(&self) -> u16 {
        self.wake_id
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<(u8, Option<u16>, Stage)> {
        self.slots
            .values()
            .map(|s| (s.qos, s.pkid, s.stage))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// rumqttc, v5 and v3.1.1 behind one face
// ---------------------------------------------------------------------------

/// A publish after mapping, ready for the wire.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Prepared {
    pub topic: String,
    pub qos: u8,
    pub retain: bool,
    pub payload: Bytes,
    /// MQTT 5 only: the headers as user properties.
    pub user_props: Vec<(String, String)>,
    pub content_type: Option<String>,
    pub correlation: Option<Bytes>,
}

/// A header value as an MQTT 5 user property (which is text). Text goes as it
/// is; bytes that are not UTF-8 go as `base64:` and the standard base64 of
/// them, so nothing is silently corrupted (a text value that itself starts
/// with `base64:` is indistinguishable from such an encoding; the receiving
/// side decides what it means).
pub(crate) fn header_text(value: &[u8]) -> String {
    match std::str::from_utf8(value) {
        Ok(text) => text.to_string(),
        Err(_) => {
            use base64::Engine;
            format!(
                "base64:{}",
                base64::engine::general_purpose::STANDARD.encode(value)
            )
        }
    }
}

fn is_truthy(value: &[u8]) -> bool {
    let text = String::from_utf8_lossy(value);
    matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Turns a mapped message into a publish, or says why it can never be one.
/// `broker_max` is the largest packet the broker said it accepts (MQTT 5).
pub(crate) fn prepare(
    message: OutMessage,
    route: &OutSettings,
    wire: Wire,
    broker_max: Option<u32>,
) -> Result<Prepared, String> {
    let topic = message
        .destination
        .or_else(|| route.topic.clone())
        .ok_or_else(|| "the message has no MQTT topic".to_string())?;
    if !valid_topic_name(&topic) {
        return Err("the MQTT topic of the message is not valid".to_string());
    }
    let retain = match route.retain {
        RetainMode::Never => false,
        RetainMode::Always => true,
        RetainMode::FromHeader => message
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(RETAIN_HEADER))
            .is_some_and(|(_, value)| is_truthy(value)),
    };
    let mut prepared = Prepared {
        topic,
        qos: route.qos,
        retain,
        payload: message.payload,
        user_props: Vec::new(),
        content_type: None,
        correlation: None,
    };
    if wire == Wire::V5 {
        prepared.user_props = message
            .headers
            .iter()
            .filter(|(name, _)| !name.eq_ignore_ascii_case(RETAIN_HEADER))
            .map(|(name, value)| (name.clone(), header_text(value)))
            .collect();
        prepared.content_type = message.content_type;
        prepared.correlation = message.correlation_id.map(Bytes::from);
    }
    if let Some(max) = broker_max {
        let size = prepared.payload.len()
            + prepared.topic.len()
            + prepared
                .user_props
                .iter()
                .map(|(k, v)| k.len() + v.len() + 5)
                .sum::<usize>()
            + prepared.content_type.as_ref().map_or(0, |c| c.len() + 3)
            + prepared.correlation.as_ref().map_or(0, |c| c.len() + 3)
            + 16;
        if size > max as usize {
            return Err("the message is larger than the broker accepts".to_string());
        }
    }
    Ok(prepared)
}

fn qos4(qos: u8) -> rumqttc::QoS {
    match qos {
        0 => rumqttc::QoS::AtMostOnce,
        1 => rumqttc::QoS::AtLeastOnce,
        _ => rumqttc::QoS::ExactlyOnce,
    }
}

fn qos5(qos: u8) -> rumqttc::v5::mqttbytes::QoS {
    match qos {
        0 => rumqttc::v5::mqttbytes::QoS::AtMostOnce,
        1 => rumqttc::v5::mqttbytes::QoS::AtLeastOnce,
        _ => rumqttc::v5::mqttbytes::QoS::ExactlyOnce,
    }
}

/// A received publish as the client handed it over; kept until it is
/// acknowledged (the acknowledgement needs the packet).
#[derive(Debug, Clone)]
pub(crate) enum RawPublish {
    V4(rumqttc::Publish),
    V5(rumqttc::v5::mqttbytes::v5::Publish),
}

/// A message from the broker, decoded.
#[derive(Debug, Clone)]
pub(crate) struct InPublish {
    pub topic: String,
    pub payload: Bytes,
    pub qos: u8,
    pub retain: bool,
    pub headers: Vec<(String, Bytes)>,
    pub content_type: Option<String>,
    pub correlation: Option<String>,
    pub raw: RawPublish,
}

/// What the event loop reported, in the terms the driver uses.
#[derive(Debug, Clone)]
pub(crate) enum LinkEvent {
    ConnAck {
        max_packet: Option<u32>,
        /// MQTT 5: how many QoS 1/2 publishes the broker takes at once.
        receive_max: Option<u16>,
    },
    /// A publish went to the socket (`pkid` 0: QoS 0). Only QoS 0 is tied to
    /// this notice; the others are matched by the identifier the driver chose.
    Written {
        pkid: u16,
    },
    PubAck {
        pkid: u16,
        verdict: Verdict,
    },
    PubRec {
        pkid: u16,
        verdict: Verdict,
    },
    PubComp {
        pkid: u16,
        /// MQTT 5: the reason code was Success.
        success: bool,
    },
    /// An UNSUBSCRIBE went to the socket (the driver's wake-up request).
    Unsubscribed {
        pkid: u16,
    },
    SubAck {
        refused: Option<FaultKind>,
        /// The lowest QoS the broker granted to any filter of the request.
        min_granted: Option<u8>,
    },
    Publish(Box<InPublish>),
    /// Our DISCONNECT went out.
    Disconnected,
    Other,
}

fn map_v4(event: rumqttc::Event) -> LinkEvent {
    use rumqttc::{Event, Outgoing, Packet};
    match event {
        Event::Incoming(Packet::ConnAck(_)) => LinkEvent::ConnAck {
            max_packet: None,
            receive_max: None,
        },
        Event::Incoming(Packet::PubAck(ack)) => LinkEvent::PubAck {
            pkid: ack.pkid,
            verdict: Verdict::Accepted,
        },
        Event::Incoming(Packet::PubRec(rec)) => LinkEvent::PubRec {
            pkid: rec.pkid,
            verdict: Verdict::Accepted,
        },
        Event::Incoming(Packet::PubComp(comp)) => LinkEvent::PubComp {
            pkid: comp.pkid,
            success: true,
        },
        Event::Incoming(Packet::SubAck(ack)) => LinkEvent::SubAck {
            refused: ack
                .return_codes
                .iter()
                .any(|c| matches!(c, rumqttc::SubscribeReasonCode::Failure))
                .then_some(FaultKind::SubscribeRefused),
            min_granted: ack
                .return_codes
                .iter()
                .filter_map(|c| match c {
                    rumqttc::SubscribeReasonCode::Success(q) => Some(*q as u8),
                    _ => None,
                })
                .min(),
        },
        Event::Incoming(Packet::Publish(p)) => LinkEvent::Publish(Box::new(InPublish {
            topic: p.topic.clone(),
            payload: p.payload.clone(),
            qos: p.qos as u8,
            retain: p.retain,
            headers: Vec::new(),
            content_type: None,
            correlation: None,
            raw: RawPublish::V4(p),
        })),
        Event::Outgoing(Outgoing::Publish(pkid)) => LinkEvent::Written { pkid },
        Event::Outgoing(Outgoing::Unsubscribe(pkid)) => LinkEvent::Unsubscribed { pkid },
        Event::Outgoing(Outgoing::Disconnect) => LinkEvent::Disconnected,
        _ => LinkEvent::Other,
    }
}

fn map_v5(event: rumqttc::v5::Event) -> LinkEvent {
    use rumqttc::v5::mqttbytes::v5::{Packet, SubscribeReasonCode};
    use rumqttc::v5::Event;
    use rumqttc::Outgoing;
    match event {
        Event::Incoming(Packet::ConnAck(ack)) => LinkEvent::ConnAck {
            max_packet: ack.properties.as_ref().and_then(|p| p.max_packet_size),
            receive_max: ack.properties.as_ref().and_then(|p| p.receive_max),
        },
        Event::Incoming(Packet::PubAck(ack)) => LinkEvent::PubAck {
            pkid: ack.pkid,
            verdict: verdict_puback(ack.reason),
        },
        Event::Incoming(Packet::PubRec(rec)) => LinkEvent::PubRec {
            pkid: rec.pkid,
            verdict: verdict_pubrec(rec.reason),
        },
        Event::Incoming(Packet::PubComp(comp)) => LinkEvent::PubComp {
            pkid: comp.pkid,
            success: comp.reason == rumqttc::v5::mqttbytes::v5::PubCompReason::Success,
        },
        Event::Incoming(Packet::SubAck(ack)) => LinkEvent::SubAck {
            refused: ack.return_codes.iter().find_map(|code| match code {
                SubscribeReasonCode::Success(_) => None,
                SubscribeReasonCode::NotAuthorized => Some(FaultKind::TopicNotAuthorized),
                _ => Some(FaultKind::SubscribeRefused),
            }),
            min_granted: ack
                .return_codes
                .iter()
                .filter_map(|c| match c {
                    SubscribeReasonCode::Success(q) => Some(*q as u8),
                    _ => None,
                })
                .min(),
        },
        Event::Incoming(Packet::Publish(p)) => {
            let props = p.properties.clone().unwrap_or_default();
            LinkEvent::Publish(Box::new(InPublish {
                topic: String::from_utf8_lossy(&p.topic).into_owned(),
                payload: p.payload.clone(),
                qos: p.qos as u8,
                retain: p.retain,
                headers: props
                    .user_properties
                    .into_iter()
                    .map(|(k, v)| (k, Bytes::from(v)))
                    .collect(),
                content_type: props.content_type,
                correlation: props
                    .correlation_data
                    .and_then(|d| String::from_utf8(d.to_vec()).ok()),
                raw: RawPublish::V5(p),
            }))
        }
        Event::Outgoing(Outgoing::Publish(pkid)) => LinkEvent::Written { pkid },
        Event::Outgoing(Outgoing::Unsubscribe(pkid)) => LinkEvent::Unsubscribed { pkid },
        Event::Outgoing(Outgoing::Disconnect) => LinkEvent::Disconnected,
        _ => LinkEvent::Other,
    }
}

/// The event loop of one client.
pub(crate) enum Link {
    V4(Box<rumqttc::EventLoop>),
    V5(Box<rumqttc::v5::EventLoop>),
}

impl Link {
    async fn poll(&mut self) -> Result<LinkEvent, FaultKind> {
        match self {
            Link::V4(el) => el.poll().await.map(map_v4).map_err(|e| classify_v4(&e)),
            Link::V5(el) => el.poll().await.map(map_v5).map_err(|e| classify_v5(&e)),
        }
    }

    /// Drops the network connection and forgets the notices of it. rumqttc
    /// moves what was in flight to its pending list (and drops that list when
    /// the broker has no session); its buffered events are not cleared by
    /// `clean`, and an event of the old connection must not reach the new one.
    fn clean(&mut self) {
        match self {
            Link::V4(el) => {
                el.clean();
                el.state.events.clear();
            }
            Link::V5(el) => {
                el.clean();
                el.state.events.clear();
            }
        }
    }

    /// Forgets what rumqttc would send again on its own: the driver sends its
    /// own copy of every unacknowledged publish after a reconnect.
    fn forget_pending(&mut self) {
        match self {
            Link::V4(el) => el.pending.clear(),
            Link::V5(el) => el.pending.clear(),
        }
    }

    /// Queues a publish under the identifier the driver chose. `pending` is
    /// served before the request channel and is not held back by the inflight
    /// count, so the driver's own window is the only one that counts; the next
    /// `poll` writes it.
    fn inject(&mut self, m: &Prepared, pkid: u16) {
        match self {
            Link::V4(el) => {
                let mut publish =
                    rumqttc::Publish::new(m.topic.clone(), qos4(m.qos), m.payload.to_vec());
                publish.retain = m.retain;
                publish.pkid = pkid;
                el.pending.push_back(rumqttc::Request::Publish(publish));
            }
            Link::V5(el) => {
                let props = rumqttc::v5::mqttbytes::v5::PublishProperties {
                    user_properties: m.user_props.clone(),
                    content_type: m.content_type.clone(),
                    correlation_data: m.correlation.clone(),
                    ..Default::default()
                };
                let mut publish = rumqttc::v5::mqttbytes::v5::Publish::new(
                    m.topic.clone(),
                    qos5(m.qos),
                    m.payload.clone(),
                    Some(props),
                );
                publish.retain = m.retain;
                publish.pkid = pkid;
                el.pending.push_back(rumqttc::v5::Request::Publish(publish));
            }
        }
    }
}

/// The handle that sends requests to an event loop.
#[derive(Clone)]
pub(crate) enum Client {
    V4(rumqttc::AsyncClient),
    V5(rumqttc::v5::AsyncClient),
}

impl Client {
    /// Makes a parked `poll` return: a request that is answered locally and
    /// costs the broker next to nothing (an UNSUBSCRIBE of a filter that was
    /// never subscribed). The driver then hands its queued publishes to the
    /// event loop (see `Link::inject`). `false` when the loop is gone.
    fn wake(&self, filter: &str) -> bool {
        match self {
            Client::V4(c) => c.try_unsubscribe(filter).is_ok(),
            Client::V5(c) => c.try_unsubscribe(filter).is_ok(),
        }
    }

    fn unsubscribe(&self, filters: &[String]) {
        for filter in filters {
            match self {
                Client::V4(c) => {
                    let _ = c.try_unsubscribe(filter.clone());
                }
                Client::V5(c) => {
                    let _ = c.try_unsubscribe(filter.clone());
                }
            }
        }
    }

    fn subscribe(&self, filters: &[String], qos: u8, deliver_retained: bool) -> bool {
        match self {
            Client::V4(c) => c
                .try_subscribe_many(
                    filters
                        .iter()
                        .map(|f| rumqttc::SubscribeFilter::new(f.clone(), qos4(qos))),
                )
                .is_ok(),
            Client::V5(c) => {
                use rumqttc::v5::mqttbytes::v5::{Filter, RetainForwardRule};
                c.try_subscribe_many(filters.iter().map(|f| Filter {
                    path: f.clone(),
                    qos: qos5(qos),
                    nolocal: false,
                    preserve_retain: false,
                    retain_forward_rule: if deliver_retained {
                        RetainForwardRule::OnEverySubscribe
                    } else {
                        RetainForwardRule::Never
                    },
                }))
                .is_ok()
            }
        }
    }

    fn ack(&self, raw: &RawPublish) -> bool {
        match (self, raw) {
            (Client::V4(c), RawPublish::V4(p)) => c.try_ack(p).is_ok(),
            (Client::V5(c), RawPublish::V5(p)) => c.try_ack(p).is_ok(),
            _ => false,
        }
    }

    fn disconnect(&self) {
        match self {
            Client::V4(c) => {
                let _ = c.try_disconnect();
            }
            Client::V5(c) => {
                let _ = c.try_disconnect();
            }
        }
    }
}

/// Everything needed to open one client.
struct LinkParams<'a> {
    settings: &'a MqttSettings,
    wire: Wire,
    client_id: String,
    /// A persistent session: the broker keeps what is unacknowledged.
    persistent: bool,
    manual_acks: bool,
    addr: SocketAddr,
    tls: Option<Arc<rustls::ClientConfig>>,
    credentials: Option<(&'a str, &'a str)>,
    /// The largest packet this side takes (announced to the broker on MQTT 5).
    max_in: usize,
    /// The largest packet this side sends.
    max_out: usize,
    /// How many unacknowledged QoS 1/2 messages the broker may send at once.
    receive_max: Option<u16>,
}

fn open(params: &LinkParams<'_>) -> (Client, Link) {
    let host = match params.addr.ip() {
        std::net::IpAddr::V4(ip) => ip.to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
    };
    let port = params.addr.port();
    // rumqttc counts whole seconds; the exact limit is kept by `establish`.
    let connect_secs = params
        .settings
        .connect_timeout
        .as_millis()
        .div_ceil(1000)
        .max(1) as u64;
    let mut network = rumqttc::NetworkOptions::new();
    network.set_connection_timeout(connect_secs);
    network.set_tcp_nodelay(true);
    match params.wire {
        Wire::V3 => {
            let mut options = rumqttc::MqttOptions::new(params.client_id.clone(), host, port);
            options
                .set_keep_alive(params.settings.keepalive)
                .set_clean_session(!params.persistent)
                .set_manual_acks(params.manual_acks)
                .set_inflight(params.settings.max_inflight + 1)
                .set_max_packet_size(params.max_in, params.max_out);
            if let Some((user, password)) = params.credentials {
                options.set_credentials(user, password);
            }
            if let Some(tls) = &params.tls {
                options.set_transport(rumqttc::Transport::tls_with_config(
                    rumqttc::TlsConfiguration::Rustls(tls.clone()),
                ));
            }
            let (client, mut eventloop) = rumqttc::AsyncClient::new(options, CHANNEL_CAP);
            eventloop.set_network_options(network);
            (Client::V4(client), Link::V4(Box::new(eventloop)))
        }
        Wire::V5 => {
            let mut options = rumqttc::v5::MqttOptions::new(params.client_id.clone(), host, port);
            options
                .set_keep_alive(params.settings.keepalive)
                .set_clean_start(!params.persistent)
                .set_manual_acks(params.manual_acks)
                .set_outgoing_inflight_upper_limit(params.settings.max_inflight + 1)
                .set_max_packet_size(Some(params.max_in.min(u32::MAX as usize) as u32))
                .set_connection_timeout(connect_secs)
                .set_network_options(network);
            if params.persistent {
                options.set_session_expiry_interval(Some(params.settings.session_expiry_s));
            }
            if let Some(max) = params.receive_max {
                options.set_receive_maximum(Some(max));
            }
            if let Some((user, password)) = params.credentials {
                options.set_credentials(user, password);
            }
            if let Some(tls) = &params.tls {
                options.set_transport(rumqttc::Transport::tls_with_config(
                    rumqttc::TlsConfiguration::Rustls(tls.clone()),
                ));
            }
            let (client, eventloop) = rumqttc::v5::AsyncClient::new(options, CHANNEL_CAP);
            (Client::V5(client), Link::V5(Box::new(eventloop)))
        }
    }
}

/// What the first CONNACK told.
struct ConnInfo {
    max_packet: Option<u32>,
    receive_max: Option<u16>,
}

/// Opens a client with the given protocol and waits for the CONNACK.
async fn establish(params: &LinkParams<'_>) -> Result<(Client, Link, ConnInfo), FaultKind> {
    let (client, mut link) = open(params);
    let connected = tokio::time::timeout(params.settings.connect_timeout, async {
        loop {
            match link.poll().await {
                Ok(LinkEvent::ConnAck {
                    max_packet,
                    receive_max,
                }) => {
                    return Ok(ConnInfo {
                        max_packet,
                        receive_max,
                    })
                }
                Ok(_) => continue,
                Err(kind) => return Err(kind),
            }
        }
    })
    .await;
    match connected {
        Ok(Ok(info)) => Ok((client, link, info)),
        Ok(Err(kind)) => Err(kind),
        Err(_) => Err(FaultKind::Timeout),
    }
}

/// Opens the OUT client by the version the bridge asks for; `auto` tries
/// MQTT 5 and falls back to 3.1.1 when that is what the broker answers with
/// (`may_fall_back` is false once the broker has been seen to speak MQTT 5).
async fn establish_by_choice(
    params: &mut LinkParams<'_>,
    may_fall_back: bool,
) -> Result<(Wire, Client, Link, ConnInfo), FaultKind> {
    let choice = params.settings.version;
    let first = if choice == VersionChoice::V3 {
        Wire::V3
    } else {
        Wire::V5
    };
    params.wire = first;
    match establish(params).await {
        Ok((client, link, info)) => Ok((first, client, link, info)),
        Err(kind)
            if choice == VersionChoice::Auto && may_fall_back && kind.suggests_older_protocol() =>
        {
            params.wire = Wire::V3;
            let (client, link, info) = establish(params).await?;
            Ok((Wire::V3, client, link, info))
        }
        Err(kind) => Err(kind),
    }
}

/// The brokers (bridge and addresses) that have answered an MQTT 5 CONNECT
/// with a CONNACK. One that did is never taken for an MQTT 3.1.1 server when
/// it later fails to answer (a restart, a busy moment): `auto` would
/// otherwise downgrade a healthy bridge for good.
fn v5_seen_set() -> &'static parking_lot::Mutex<std::collections::HashSet<String>> {
    static SEEN: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

fn v5_seen(key: &str) -> bool {
    v5_seen_set().lock().contains(key)
}

fn v5_seen_note(key: &str) {
    v5_seen_set().lock().insert(key.to_string());
}

/// The packet limit of an in route: twice the message limit and some room for
/// the topic and properties, never above `IN_HARD_PACKET`.
pub(crate) fn in_packet_limit(max_msg_bytes: usize) -> usize {
    max_msg_bytes
        .saturating_mul(2)
        .saturating_add(IN_PACKET_SLACK)
        .min(IN_HARD_PACKET)
}

fn reconnect_delay(attempt: u32) -> Duration {
    let base = RECONNECT_BASE
        .saturating_mul(1u32 << attempt.min(6))
        .min(RECONNECT_CAP);
    base.mul_f64(0.8 + 0.4 * jitter_unit())
}

// ---------------------------------------------------------------------------
// OUT: publishing through one client, with the driver's own copy
// ---------------------------------------------------------------------------

struct OutData {
    message: Prepared,
    done: oneshot::Sender<SendOutcome>,
    /// Released when the publish leaves the tracker.
    _permit: OwnedSemaphorePermit,
}

pub(crate) fn outcome_of(verdict: Verdict) -> SendOutcome {
    match verdict {
        Verdict::Accepted => SendOutcome::Delivered,
        // The broker's answer to this message: the connection is fine.
        Verdict::Transient(why) => SendOutcome::Retry(why.to_string()),
        Verdict::Permanent(why) => SendOutcome::Permanent(why.to_string()),
    }
}

struct OutShared {
    tracker: parking_lot::Mutex<Tracker<OutData>>,
    client: Client,
    /// A wake-up request is on its way: set when it is sent, cleared when the
    /// event loop reports it written (or on a new connection, which drops
    /// requests in flight). So there is at most one per connection, plus one
    /// that a reconnect may have left in the request channel.
    wake_flag: AtomicBool,
    /// The filter the wake-up request unsubscribes (never subscribed).
    wake_filter: String,
    permits: Arc<Semaphore>,
    fault: parking_lot::Mutex<Option<DriverError>>,
    stopped: AtomicBool,
    /// QoS 1/2 exchanges open at once: the configured limit, lowered to what
    /// the broker accepts (MQTT 5 Receive Maximum).
    window: AtomicUsize,
}

/// Marks the queue for a sweep when a `send` ends without every message
/// answered: it gave up on a message (timeout), failed early, or was dropped.
/// A `send` that completed normally leaves nothing nobody waits for, so it
/// does not ask for a sweep (`finished`).
struct SweepOnDrop<'a> {
    out: &'a OutShared,
    finished: bool,
}

impl<'a> SweepOnDrop<'a> {
    fn new(out: &'a OutShared) -> Self {
        Self {
            out,
            finished: false,
        }
    }
}

impl Drop for SweepOnDrop<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.out.tracker.lock().note_abandoned();
        }
    }
}

enum OutFlow {
    Continue,
    Stop,
    /// Drop the connection and reconnect.
    Reconnect,
    /// The client cannot go on (its packet counter is about to overflow):
    /// the driver fails and the runtime opens a new one.
    Fail(DriverError),
}

impl OutShared {
    fn new(
        client: Client,
        max_inflight: u16,
        receive_max: Option<u16>,
        wire: Wire,
        wake_filter: String,
    ) -> Arc<Self> {
        // One identifier more than the exchanges that may be open: rumqttc's
        // own counter (the wake-up) always has one that no publish holds.
        let ids = max_inflight + 1;
        let mut tracker = Tracker::with_wake(ids);
        if wire == Wire::V5 {
            if let Some(max) = receive_max {
                tracker.set_counter_max(max.min(ids));
            }
        }
        Arc::new(Self {
            tracker: parking_lot::Mutex::new(tracker),
            client,
            wake_flag: AtomicBool::new(false),
            wake_filter,
            permits: Arc::new(Semaphore::new(TRACKER_LIMIT)),
            fault: parking_lot::Mutex::new(None),
            stopped: AtomicBool::new(false),
            window: AtomicUsize::new(window_of(max_inflight, receive_max)),
        })
    }

    fn fault(&self) -> Option<DriverError> {
        self.fault.lock().clone()
    }

    fn closed_error(&self) -> DriverError {
        self.fault()
            .unwrap_or_else(|| DriverError::transient("closed", "the connection is closed"))
    }

    fn fail(&self, error: DriverError) {
        *self.fault.lock() = Some(error);
        self.stop();
    }

    /// The event loop ended: whoever waits for an answer gets none.
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.tracker.lock().clear();
        self.permits.close();
    }

    fn wake(&self) {
        // The identifier the request would take is held by an open exchange:
        // the loop is waiting for that one, and hands over what is queued as
        // soon as it is answered.
        if self.tracker.lock().wake_blocked() {
            return;
        }
        if !self.wake_flag.swap(true, Ordering::SeqCst) && !self.client.wake(&self.wake_filter) {
            self.wake_flag.store(false, Ordering::SeqCst);
        }
    }

    /// Adds a publish to the copy; the event loop's task hands it to rumqttc.
    fn submit(
        &self,
        message: Prepared,
        permit: OwnedSemaphorePermit,
    ) -> Result<oneshot::Receiver<SendOutcome>, DriverError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(self.closed_error());
        }
        let (done, receiver) = oneshot::channel();
        let qos = message.qos;
        self.tracker.lock().push(
            qos,
            OutData {
                message,
                done,
                _permit: permit,
            },
        );
        self.wake();
        Ok(receiver)
    }

    /// Hands what is queued to the event loop, under identifiers of the
    /// driver's choosing. Called by the loop's task between two polls.
    fn pump(&self, link: &mut Link) {
        let window = self.window.load(Ordering::Relaxed);
        let mut tracker = self.tracker.lock();
        // Nobody waits for a publish that was never handed over (its caller
        // gave up): it is not sent, so a retry by the pump cannot be reordered
        // behind it. One that is on the wire stays until it is answered.
        tracker.drop_abandoned(|data| data.done.is_closed());
        tracker.dispatch(window, |data, _qos, pkid| link.inject(&data.message, pkid));
    }

    fn resolve(&self, found: impl FnOnce(&mut Tracker<OutData>) -> Option<Resolved<OutData>>) {
        let resolved = found(&mut self.tracker.lock());
        if let Some(resolved) = resolved {
            let _ = resolved.data.done.send(outcome_of(resolved.verdict));
        }
    }

    /// The connection is new (a clean session): what is in the copy goes out
    /// again, in order, under fresh identifiers.
    fn reconnected(
        &self,
        link: &mut Link,
        wire: Wire,
        receive_max: Option<u16>,
        max_inflight: u16,
    ) {
        link.forget_pending();
        // A request in flight died with the connection.
        self.wake_flag.store(false, Ordering::SeqCst);
        let mut tracker = self.tracker.lock();
        if wire == Wire::V5 {
            // rumqttc takes the new limit only when the broker names one.
            if let Some(max) = receive_max {
                tracker.set_counter_max(max.min(max_inflight + 1));
            }
        }
        tracker.reset();
        // The caller of a publish that was on the wire gave up: it will be
        // retried by the pump, so sending it again would only duplicate it.
        tracker.drop_dead(|data| data.done.is_closed());
        self.window
            .store(window_of(max_inflight, receive_max), Ordering::Relaxed);
    }

    /// rumqttc 0.25 does not give back the inflight slot of a QoS 2 publish
    /// the broker answered with an error in PUBREC (`v5/state.rs`
    /// `handle_incoming_pubrec` returns early) or in PUBCOMP
    /// (`handle_incoming_pubcomp` likewise). The driver does not depend on that
    /// count (it keeps its own window and feeds `pending`, which the count does
    /// not hold back), but the count also gates the request channel the
    /// wake-up travels on, so once half the window is lost that way the
    /// connection is renewed: a clean reconnect zeroes it. `true` when it is
    /// time.
    fn leak(&self, leaked: &mut usize) -> bool {
        *leaked += 1;
        *leaked >= (self.window.load(Ordering::Relaxed) / 2).max(1)
    }

    fn on_event(
        &self,
        event: LinkEvent,
        link: &mut Link,
        wire: Wire,
        max_inflight: u16,
        leaked: &mut usize,
    ) -> OutFlow {
        match event {
            LinkEvent::ConnAck { receive_max, .. } => {
                *leaked = 0;
                self.reconnected(link, wire, receive_max, max_inflight);
            }
            LinkEvent::Unsubscribed { pkid } => {
                self.wake_flag.store(false, Ordering::SeqCst);
                if self.tracker.lock().wake_taken(pkid) {
                    return OutFlow::Fail(DriverError::transient(
                        "client_renewed",
                        "the connection's packet counter is exhausted; it is opened again",
                    ));
                }
            }
            LinkEvent::Written { pkid: 0 } => self.resolve(|t| t.written_qos0()),
            LinkEvent::PubAck { pkid, verdict } => {
                self.resolve(|t| t.acked(Ack::PubAck, pkid, verdict))
            }
            LinkEvent::PubRec { pkid, verdict } => {
                let rejected = verdict != Verdict::Accepted;
                self.resolve(|t| t.acked(Ack::PubRec, pkid, verdict));
                if rejected && wire == Wire::V5 && self.leak(leaked) {
                    return OutFlow::Reconnect;
                }
            }
            LinkEvent::PubComp { pkid, success } => {
                self.resolve(|t| t.acked(Ack::PubComp, pkid, Verdict::Accepted));
                if !success && wire == Wire::V5 && self.leak(leaked) {
                    return OutFlow::Reconnect;
                }
            }
            LinkEvent::Disconnected => return OutFlow::Stop,
            _ => {}
        }
        OutFlow::Continue
    }
}

fn window_of(max_inflight: u16, receive_max: Option<u16>) -> usize {
    receive_max
        .filter(|m| *m > 0)
        .map_or(max_inflight, |m| m.min(max_inflight)) as usize
}

async fn run_out(
    mut link: Link,
    shared: Arc<OutShared>,
    cancel: CancellationToken,
    give_up_after: Duration,
    wire: Wire,
    max_inflight: u16,
) {
    let mut connected = true;
    let mut leaked = 0usize;
    let mut down_since: Option<Instant> = None;
    let mut attempt = 0u32;
    loop {
        if connected {
            shared.pump(&mut link);
        }
        let polled = tokio::select! {
            _ = cancel.cancelled() => break,
            polled = link.poll() => polled,
        };
        match polled {
            Ok(event) => {
                if matches!(event, LinkEvent::ConnAck { .. }) {
                    down_since = None;
                    attempt = 0;
                    connected = true;
                }
                match shared.on_event(event, &mut link, wire, max_inflight, &mut leaked) {
                    OutFlow::Continue => {}
                    OutFlow::Stop => break,
                    OutFlow::Reconnect => {
                        link.clean();
                        connected = false;
                    }
                    OutFlow::Fail(error) => {
                        shared.fail(error);
                        break;
                    }
                }
            }
            Err(kind) => {
                connected = false;
                link.clean();
                if kind.is_fatal_after_connect() {
                    shared.fail(kind.into_error());
                    break;
                }
                let since = *down_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= give_up_after {
                    shared.fail(kind.into_error_after_connect());
                    break;
                }
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(reconnect_delay(attempt)) => {}
                }
                attempt = attempt.saturating_add(1);
            }
        }
    }
    shared.stop();
}

// ---------------------------------------------------------------------------
// IN: one client and one persistent session per route
// ---------------------------------------------------------------------------

struct InboxItem {
    message: InMessage,
    bytes: usize,
    qos: u8,
}

#[derive(Default)]
struct InState {
    /// The subscription is confirmed on the live connection.
    ready: bool,
    /// The first subscription was confirmed at some time: from then on a lost
    /// connection is ridden out instead of being reported at once.
    ever_ready: bool,
    fault: Option<DriverError>,
    inbox: VecDeque<InboxItem>,
    inbox_bytes: usize,
    /// QoS 1 messages handed out and not acknowledged, by token.
    unacked: HashMap<u64, RawPublish>,
    closing: bool,
}

struct InShared {
    state: parking_lot::Mutex<InState>,
    notify: Notify,
    settings: InSettings,
    host: String,
    client_id: String,
    /// Names the messages of this run of the driver (see `src_id`).
    boot: String,
    /// The memory budget of the inbox: past it the socket is not read.
    soft_cap: usize,
    tokens: Arc<AtomicU64>,
    created: Instant,
    /// QoS 0 messages dropped because the topic did not keep up even with the
    /// socket left unread (see `deliver`).
    dropped: AtomicU64,
}

/// The filters each route client subscribed to last, by client id: a filter
/// that left the configuration is unsubscribed on the next connect, or the
/// persistent session would keep collecting its messages. In memory only: a
/// restart of the node forgets it (the session then ends with its expiry).
fn last_filters() -> &'static parking_lot::Mutex<HashMap<String, Vec<String>>> {
    static LAST: std::sync::OnceLock<parking_lot::Mutex<HashMap<String, Vec<String>>>> =
        std::sync::OnceLock::new();
    LAST.get_or_init(Default::default)
}

/// What a restart of the node does to `last_filters`.
#[cfg(test)]
pub(crate) fn forget_last_filters() {
    last_filters().lock().clear();
}

impl InShared {
    fn fail(&self, error: DriverError) {
        let mut state = self.state.lock();
        state.fault = Some(error);
        state.ready = false;
        drop(state);
        self.notify.notify_one();
    }

    fn closing(&self) -> bool {
        self.state.lock().closing
    }

    fn over_soft_cap(&self) -> bool {
        self.state.lock().inbox_bytes >= self.soft_cap
    }

    /// Reads nothing while the inbox is full (the socket then backs up to the
    /// broker, which is the intended back pressure) but never so long that the
    /// keep-alive runs out, and not while the route is closing.
    async fn wait_for_room(&self, at_most: Duration, cancel: &CancellationToken) {
        let started = Instant::now();
        while self.over_soft_cap()
            && started.elapsed() < at_most
            && !cancel.is_cancelled()
            && !self.closing()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn deliver(&self, publish: InPublish, client: &Client) {
        // The session may still hold messages for a filter the route no longer
        // has (it was removed while another node ran the route, or before a
        // restart that forgot it): not this route's any more. Acknowledged so
        // the broker lets go of them, and counted.
        if !self
            .settings
            .filters
            .iter()
            .any(|filter| filter_matches(filter, &publish.topic))
        {
            if publish.qos > 0 {
                client.ack(&publish.raw);
            }
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if publish.retain && !self.settings.deliver_retained {
            // Skipped for good: acknowledged so the broker does not resend it.
            if publish.qos > 0 {
                client.ack(&publish.raw);
            }
            return;
        }
        let token = self.tokens.fetch_add(1, Ordering::Relaxed) + 1;
        let mut headers = publish.headers;
        if let Some(content_type) = publish.content_type {
            headers.push(("content-type".to_string(), Bytes::from(content_type)));
        }
        if publish.retain {
            headers.push((RETAINED_HEADER.to_string(), Bytes::from_static(b"1")));
        }
        let bytes = publish.payload.len()
            + headers
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>()
            + publish.topic.len();
        // Unique per delivery (a redelivery is a new one: MQTT has no message
        // identity to keep), and never reused after a restart of the driver.
        let src_id = format!("{}#{}-{}", publish.topic, self.boot, token);
        let message = InMessage {
            source: format!("mqtt://{}/{}", self.host, publish.topic),
            src_id,
            key: None,
            headers,
            payload: publish.payload,
            correlation_id: publish.correlation,
            token: AckToken(token),
        };
        let mut state = self.state.lock();
        if publish.qos == 0 && state.inbox_bytes >= self.soft_cap.saturating_mul(IN_FUSE_FACTOR) {
            // The socket is left unread while the inbox is over its budget,
            // so this is reached only by what one read already brought in, or
            // when the topic stops taking messages for a long time. Only QoS 0
            // can be dropped (the broker redelivers the rest); it is counted
            // and reported to the pump.
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if publish.qos > 0 {
            state.unacked.insert(token, publish.raw);
        }
        state.inbox_bytes += bytes;
        state.inbox.push_back(InboxItem {
            message,
            bytes,
            qos: publish.qos,
        });
        drop(state);
        self.notify.notify_one();
    }

    /// Handles one event of the event loop; `true` ends the loop.
    fn on_event(&self, event: LinkEvent, client: &Client) -> bool {
        match event {
            LinkEvent::ConnAck { .. } => {
                {
                    // What was delivered on the old connection comes again from
                    // the broker with new packet identifiers: the tokens and
                    // the queued QoS 1 messages of it are void.
                    let mut state = self.state.lock();
                    state.ready = false;
                    state.unacked.clear();
                    let mut kept = 0usize;
                    state.inbox.retain(|item| {
                        let keep = item.qos == 0;
                        if keep {
                            kept += item.bytes;
                        }
                        keep
                    });
                    state.inbox_bytes = kept;
                }
                let previous = last_filters()
                    .lock()
                    .insert(self.client_id.clone(), self.settings.filters.clone());
                if let Some(previous) = previous {
                    let removed: Vec<String> = previous
                        .into_iter()
                        .filter(|f| !self.settings.filters.contains(f))
                        .collect();
                    client.unsubscribe(&removed);
                }
                if !client.subscribe(
                    &self.settings.filters,
                    self.settings.qos,
                    self.settings.deliver_retained,
                ) {
                    self.fail(
                        DriverError::transient("closed", "the connection is closed").for_route(),
                    );
                    return true;
                }
            }
            LinkEvent::SubAck {
                refused: Some(kind),
                ..
            } => {
                self.fail(kind.into_route_error());
                return true;
            }
            LinkEvent::SubAck {
                refused: None,
                min_granted,
            } => {
                // Granting less than asked would silently make the route
                // weaker than its setting says (QoS 0 loses messages that QoS 1
                // would not): refused.
                if min_granted.is_some_and(|granted| granted < self.settings.qos) {
                    self.fail(FaultKind::SubscribeDowngraded.into_route_error());
                    return true;
                }
                let mut state = self.state.lock();
                state.ready = true;
                state.ever_ready = true;
                drop(state);
                self.notify.notify_one();
            }
            LinkEvent::Publish(publish) => self.deliver(*publish, client),
            LinkEvent::Disconnected => return true,
            _ => {}
        }
        false
    }
}

struct InRoute {
    shared: Arc<InShared>,
    client: Client,
    cancel: CancellationToken,
    task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl InRoute {
    /// Closes the route's client: what it has not acknowledged stays with the
    /// broker's session for the next time. The acknowledgements queued before
    /// are sent first (the request queue is in order).
    async fn stop(&self) {
        self.shared.state.lock().closing = true;
        self.client.disconnect();
        let handle = self.task.lock().take();
        if let Some(mut handle) = handle {
            if tokio::time::timeout(CLOSE_GRACE, &mut handle)
                .await
                .is_err()
            {
                self.cancel.cancel();
                handle.abort();
            }
        }
        self.cancel.cancel();
    }
}

impl Drop for InRoute {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(handle) = self.task.lock().take() {
            handle.abort();
        }
    }
}

async fn run_in(
    mut link: Link,
    client: Client,
    shared: Arc<InShared>,
    cancel: CancellationToken,
    keepalive: Duration,
    give_up_after: Duration,
) {
    let mut down_since: Option<Instant> = None;
    let mut attempt = 0u32;
    loop {
        shared.wait_for_room(keepalive / 2, &cancel).await;
        let polled = tokio::select! {
            _ = cancel.cancelled() => break,
            polled = link.poll() => polled,
        };
        match polled {
            Ok(event) => {
                if matches!(event, LinkEvent::ConnAck { .. }) {
                    down_since = None;
                    attempt = 0;
                }
                if shared.on_event(event, &client) {
                    break;
                }
            }
            Err(kind) => {
                link.clean();
                if shared.closing() {
                    break;
                }
                let ever_ready = shared.state.lock().ever_ready;
                // A route that never got going reports the failure at once;
                // one that was running rides out a broker restart.
                if !ever_ready {
                    shared.fail(kind.into_route_error());
                    break;
                }
                if kind.is_fatal_after_connect() {
                    shared.fail(kind.into_route_error_after_connect());
                    break;
                }
                shared.state.lock().ready = false;
                let since = *down_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= give_up_after {
                    shared.fail(kind.into_route_error_after_connect());
                    break;
                }
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(reconnect_delay(attempt)) => {}
                }
                attempt = attempt.saturating_add(1);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

enum Step {
    Fail(DriverError),
    Taken(Vec<InMessage>),
}

/// A name for a client that is the same wherever the route runs and unique
/// across instances, bridges and routes: `tf-` and 20 characters of base32 of
/// a SHA-256 of the parts (23 characters, the limit MQTT 3.1.1 guarantees).
pub(crate) fn client_id(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u32).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::from("tf-");
    let (mut buffer, mut bits) = (0u32, 0u32);
    for byte in digest.iter() {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 && out.len() < 23 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
        if out.len() >= 23 {
            break;
        }
    }
    out
}

pub struct MqttDriver {
    wire: Wire,
    settings: MqttSettings,
    /// The host as configured: for the source label and the certificate name.
    host: String,
    addr: SocketAddr,
    tls: Option<Arc<rustls::ClientConfig>>,
    login: Option<(String, Zeroizing<String>)>,
    /// `instance|bridge`: what the client ids are made of.
    ident: String,
    boot: String,
    max_in: usize,
    max_out: usize,
    broker_max: Option<u32>,
    inbox_cap: usize,
    out: Arc<OutShared>,
    out_task: parking_lot::Mutex<Option<tokio::task::JoinHandle<()>>>,
    out_cancel: CancellationToken,
    routes: parking_lot::Mutex<HashMap<String, Arc<InRoute>>>,
    tokens: Arc<AtomicU64>,
    closed: AtomicBool,
}

impl MqttDriver {
    fn route_client_id(&self, route_id: &str) -> String {
        client_id(&[&self.ident, "in", route_id])
    }

    fn params<'a>(&'a self, client_id: String, persistent: bool) -> LinkParams<'a> {
        LinkParams {
            settings: &self.settings,
            wire: self.wire,
            client_id,
            persistent,
            manual_acks: persistent,
            addr: self.addr,
            tls: self.tls.clone(),
            credentials: self
                .login
                .as_ref()
                .map(|(user, password)| (user.as_str(), password.as_str())),
            max_in: self.max_in,
            max_out: self.max_out,
            receive_max: persistent.then(|| self.settings.max_inflight.min(100)),
        }
    }

    fn in_route(&self, route: &DriverRoute) -> Result<Arc<InRoute>, DriverError> {
        let settings = InSettings::parse(&route.external)
            .map_err(|e| DriverError::config("route_invalid", e.to_string()).for_route())?;
        // `closed` is read under the lock `close` takes to empty the map, so a
        // route cannot be started behind its back.
        let mut routes = self.routes.lock();
        if self.closed.load(Ordering::SeqCst) {
            return Err(DriverError::transient("closed", "the connection is closed"));
        }
        if let Some(existing) = routes.get(&route.route_id) {
            return Ok(existing.clone());
        }
        let id = self.route_client_id(&route.route_id);
        let (client, link) = open(&self.params(id.clone(), true));
        let shared = Arc::new(InShared {
            state: parking_lot::Mutex::new(InState::default()),
            notify: Notify::new(),
            settings,
            host: self.host.clone(),
            client_id: id,
            boot: self.boot.clone(),
            soft_cap: self.inbox_cap,
            tokens: self.tokens.clone(),
            created: Instant::now(),
            dropped: AtomicU64::new(0),
        });
        let cancel = CancellationToken::new();
        let handle = tokio::spawn(run_in(
            link,
            client.clone(),
            shared.clone(),
            cancel.clone(),
            self.settings.keepalive,
            self.settings.request_timeout,
        ));
        let in_route = Arc::new(InRoute {
            shared,
            client,
            cancel,
            task: parking_lot::Mutex::new(Some(handle)),
        });
        routes.insert(route.route_id.clone(), in_route.clone());
        Ok(in_route)
    }

    fn forget(&self, route_id: &str) -> Option<Arc<InRoute>> {
        self.routes.lock().remove(route_id)
    }

    async fn acknowledge(
        &self,
        route: &DriverRoute,
        tokens: &[AckToken],
    ) -> Result<(), DriverError> {
        let Some(in_route) = self.routes.lock().get(&route.route_id).cloned() else {
            // Released in the meantime: the broker redelivers.
            return Ok(());
        };
        let raws: Vec<RawPublish> = {
            let mut state = in_route.shared.state.lock();
            tokens
                .iter()
                .filter_map(|token| state.unacked.remove(&token.0))
                .collect()
        };
        for raw in &raws {
            if !in_route.client.ack(raw) {
                return Err(
                    DriverError::transient("closed", "the connection is closed").for_route()
                );
            }
        }
        Ok(())
    }
}

impl Drop for MqttDriver {
    /// A driver that is dropped without `close` (a panic, a lost handle) must
    /// not leave its clients connected: they would keep their ids and kick the
    /// next driver's clients out.
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        self.out_cancel.cancel();
        if let Some(handle) = self.out_task.lock().take() {
            handle.abort();
        }
        self.out.stop();
        for (_, route) in self.routes.lock().drain() {
            route.cancel.cancel();
        }
    }
}

#[async_trait]
impl BridgeDriver for MqttDriver {
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        let settings = OutSettings::parse(&route.external, true)
            .map_err(|e| DriverError::config("route_invalid", e.to_string()).for_route())?;
        if settings.topic.is_none() && batch.iter().any(|m| m.destination.is_none()) {
            // A route saved before the mapping had a destination, or by hand:
            // every record would be refused one by one into the dead letters.
            return Err(DriverError::config(
                "route_invalid",
                "the route has neither a topic nor a destination in its mapping",
            )
            .for_route());
        }
        if let Some(error) = self.out.fault() {
            return Err(error);
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.out.closed_error());
        }
        // One deadline for the whole batch. After the first message that is
        // not delivered the rest are not even submitted: the pump retries from
        // that message on, in order, and a later message that got through
        // ahead of it would be reordered (and sent twice).
        let mut sweep = SweepOnDrop::new(&self.out);
        let mut gave_up = false;
        let deadline = tokio::time::Instant::now() + self.settings.request_timeout;
        let mut outcomes: Vec<Option<SendOutcome>> = vec![None; batch.len()];
        let mut waiting: Vec<(usize, oneshot::Receiver<SendOutcome>)> = Vec::new();
        let mut stopped_at: Option<usize> = None;
        for (index, message) in batch.into_iter().enumerate() {
            if stopped_at.is_some() {
                break;
            }
            let prepared = match prepare(message, &settings, self.wire, self.broker_max) {
                Ok(prepared) => prepared,
                Err(reason) => {
                    outcomes[index] = Some(SendOutcome::Permanent(reason));
                    continue;
                }
            };
            let permit =
                match tokio::time::timeout_at(deadline, self.out.permits.clone().acquire_owned())
                    .await
                {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(_)) => return Err(self.out.closed_error()),
                    Err(_) => {
                        gave_up = true;
                        stopped_at = Some(index);
                        outcomes[index] = Some(SendOutcome::Transient(
                            "the broker did not take the earlier messages in time".to_string(),
                        ));
                        continue;
                    }
                };
            waiting.push((index, self.out.submit(prepared, permit)?));
        }
        for (index, mut receiver) in waiting {
            let outcome = match tokio::time::timeout_at(deadline, &mut receiver).await {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(_)) => SendOutcome::Transient("the connection was closed".to_string()),
                // Dropping the receiver tells the driver nobody waits for it;
                // a publish already on the wire is answered all the same and
                // its slot is kept until then.
                Err(_) => receiver.try_recv().unwrap_or_else(|_| {
                    gave_up = true;
                    SendOutcome::Transient("the broker did not acknowledge in time".to_string())
                }),
            };
            outcomes[index] = Some(outcome);
        }
        sweep.finished = !gave_up;
        Ok(outcomes
            .into_iter()
            .map(|o| {
                o.unwrap_or_else(|| {
                    SendOutcome::Transient(
                        "an earlier message of the batch was not delivered".to_string(),
                    )
                })
            })
            .collect())
    }

    async fn receive(
        &self,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        let in_route = self.in_route(route)?;
        let shared = in_route.shared.clone();
        let deadline = Instant::now() + limits.wait;
        loop {
            let step = {
                let mut state = shared.state.lock();
                if let Some(error) = state.fault.clone() {
                    Step::Fail(error)
                } else if !state.ready
                    && !state.ever_ready
                    && shared.created.elapsed()
                        > self.settings.connect_timeout + Duration::from_secs(2)
                {
                    Step::Fail(FaultKind::Timeout.into_route_error())
                } else {
                    let mut taken = Vec::new();
                    let mut bytes = 0usize;
                    while taken.len() < limits.max_messages {
                        let Some(front) = state.inbox.front() else {
                            break;
                        };
                        if !taken.is_empty()
                            && bytes + front.message.payload.len() > limits.max_bytes
                        {
                            break;
                        }
                        bytes += front.message.payload.len();
                        let item = state.inbox.pop_front().expect("front was Some");
                        state.inbox_bytes = state.inbox_bytes.saturating_sub(item.bytes);
                        taken.push(item.message);
                    }
                    Step::Taken(taken)
                }
            };
            match step {
                Step::Fail(error) => {
                    // The route is gone with its client; the next receive
                    // starts it again.
                    if let Some(gone) = self.forget(&route.route_id) {
                        gone.stop().await;
                    }
                    return Err(error);
                }
                Step::Taken(taken) if !taken.is_empty() => return Ok(taken),
                Step::Taken(_) => {}
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(Vec::new());
            }
            let _ = tokio::time::timeout(remaining, shared.notify.notified()).await;
        }
    }

    async fn ack(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.acknowledge(route, tokens).await
    }

    /// MQTT has no negative acknowledgement: a message refused for good is in
    /// the dead letters already, so the broker is told it is done.
    async fn reject(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.acknowledge(route, tokens).await
    }

    async fn release(&self, route: &DriverRoute) {
        if let Some(in_route) = self.forget(&route.route_id) {
            in_route.stop().await;
        }
    }

    /// The route is gone for good: the session the broker keeps for it is
    /// dropped by one connect with a clean start under its client id (and
    /// disconnected at once), so it stops collecting messages.
    async fn discard(&self, route: &DriverRoute) {
        self.release(route).await;
        let id = self.route_client_id(&route.route_id);
        last_filters().lock().remove(&id);
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let params = self.params(id, false);
        if let Ok((client, mut link, _)) = establish(&params).await {
            client.disconnect();
            let _ = tokio::time::timeout(CLOSE_GRACE, async {
                loop {
                    match link.poll().await {
                        Ok(LinkEvent::Disconnected) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            })
            .await;
        }
    }

    fn take_dropped(&self, route: &DriverRoute) -> u64 {
        self.routes
            .lock()
            .get(&route.route_id)
            .map_or(0, |r| r.shared.dropped.swap(0, Ordering::Relaxed))
    }

    async fn close(&self) {
        let routes: Vec<Arc<InRoute>> = {
            let mut routes = self.routes.lock();
            self.closed.store(true, Ordering::SeqCst);
            routes.drain().map(|(_, r)| r).collect()
        };
        // Everything at once, so the whole stop takes about one grace period
        // however many routes there are.
        let out = async {
            self.out.client.disconnect();
            let handle = self.out_task.lock().take();
            if let Some(mut handle) = handle {
                if tokio::time::timeout(CLOSE_GRACE, &mut handle)
                    .await
                    .is_err()
                {
                    handle.abort();
                }
            }
            self.out_cancel.cancel();
            self.out.stop();
        };
        futures::future::join(
            out,
            futures::future::join_all(routes.iter().map(|route| route.stop())),
        )
        .await;
    }

    fn protocol(&self) -> Option<String> {
        Some(self.wire.label().to_string())
    }
}

// ---------------------------------------------------------------------------
// The factory
// ---------------------------------------------------------------------------

/// Opens MQTT connections for bridges of kind `mqtt`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MqttDriverFactory;

impl MqttDriverFactory {
    pub fn new() -> Self {
        Self
    }
}

/// The more telling of two failures: one that retrying cannot fix wins.
fn worse(current: Option<FaultKind>, next: FaultKind) -> FaultKind {
    match current {
        Some(kind) if kind.is_fatal() && !next.is_fatal() => kind,
        _ => next,
    }
}

async fn connect_driver(spec: &DriverSpec) -> Result<MqttDriver, DriverError> {
    let settings = MqttSettings::parse(&spec.endpoint, &spec.auth)
        .map_err(|e| DriverError::config("config_invalid", e.to_string()))?;
    let limits = PumpLimits::from_json(Some(&spec.limits));
    let login = match &settings.auth {
        AuthMode::Plain { username } => Some((
            username.clone(),
            Zeroizing::new(
                spec.secrets
                    .get("password")
                    .map(|p| p.expose().to_string())
                    .unwrap_or_default(),
            ),
        )),
        AuthMode::External if spec.tls.is_none() => {
            return Err(DriverError::config(
                "config_invalid",
                "a client certificate login needs TLS with a client certificate",
            ))
        }
        _ => None,
    };

    // The addresses the runtime approved, in the order the hosts are listed.
    // rumqttc takes the TCP target and the TLS name from one string, so an
    // IPv6 address (which cannot be both) is left to plain connections.
    let mut candidates: Vec<(String, SocketAddr)> = Vec::new();
    for resolved in &spec.addresses {
        for addr in &resolved.addrs {
            if spec.tls.is_some() && addr.is_ipv6() {
                continue;
            }
            candidates.push((resolved.host.clone(), *addr));
        }
    }
    if candidates.is_empty() {
        return Err(DriverError::config(
            "address_not_allowed",
            if spec.addresses.is_empty() {
                "the connection has no approved address"
            } else {
                "only IPv6 addresses were found; TLS connections need IPv4"
            },
        ));
    }

    let ident = format!("{}|{}", spec.instance_id, spec.bridge_id);
    let seen_key = format!(
        "{ident}|{}",
        spec.addresses
            .iter()
            .map(|a| format!("{a:?}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let boot = format!("{:08x}", rand::random::<u32>());
    let max_out = limits.max_msg_bytes + PACKET_OVERHEAD;
    let mut worst: Option<FaultKind> = None;
    for (host, addr) in candidates {
        let tls = match &spec.tls {
            Some(built) => {
                let name = built.server_name.clone().unwrap_or_else(|| host.clone());
                Some(built.config_for_name(&name).map_err(|_| {
                    DriverError::config("tls_invalid", "the server name is not usable for TLS")
                })?)
            }
            None => None,
        };
        let out_id = client_id(&[&ident, "out", &boot]);
        let mut params = LinkParams {
            settings: &settings,
            wire: Wire::V5,
            // The out client's id differs per run, so two nodes that overlap
            // for a moment do not kick each other out.
            client_id: out_id.clone(),
            persistent: false,
            manual_acks: false,
            addr,
            tls: tls.clone(),
            credentials: login
                .as_ref()
                .map(|(user, password)| (user.as_str(), password.as_str())),
            // The out client reads acknowledgements only.
            max_in: OUT_MAX_IN,
            max_out,
            receive_max: None,
        };
        match establish_by_choice(&mut params, !v5_seen(&seen_key)).await {
            Ok((wire, client, link, info)) => {
                if wire == Wire::V5 {
                    v5_seen_note(&seen_key);
                }
                let out = OutShared::new(
                    client,
                    settings.max_inflight,
                    info.receive_max,
                    wire,
                    format!("{WAKE_FILTER_PREFIX}{out_id}"),
                );
                let out_cancel = CancellationToken::new();
                let handle = tokio::spawn(run_out(
                    link,
                    out.clone(),
                    out_cancel.clone(),
                    settings.request_timeout,
                    wire,
                    settings.max_inflight,
                ));
                return Ok(MqttDriver {
                    wire,
                    settings,
                    host,
                    addr,
                    tls,
                    login,
                    ident,
                    boot,
                    // Routes read what the pump's own limit (and the topic's)
                    // refuses as a dead letter, not as a broken connection:
                    // the packet limit announced is far above them.
                    max_in: in_packet_limit(limits.max_msg_bytes),
                    max_out,
                    broker_max: info.max_packet,
                    inbox_cap: limits.max_inflight_bytes,
                    out,
                    out_task: parking_lot::Mutex::new(Some(handle)),
                    out_cancel,
                    routes: parking_lot::Mutex::new(HashMap::new()),
                    tokens: Arc::new(AtomicU64::new(0)),
                    closed: AtomicBool::new(false),
                });
            }
            Err(kind) => {
                worst = Some(worse(worst, kind));
                // The same credentials and the same protocol fail at every
                // address: asking the others would only repeat a refused login.
                // A handshake that failed on this address may pass on another.
                if kind.is_fatal() && kind != FaultKind::TlsHandshake {
                    break;
                }
            }
        }
    }
    Err(worst.unwrap_or(FaultKind::Network).into_error())
}

#[async_trait]
impl DriverFactory for MqttDriverFactory {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        let driver = connect_driver(spec).await?;
        Ok(Arc::new(driver))
    }

    fn kinds(&self) -> Vec<BridgeKind> {
        vec![BridgeKind::Mqtt]
    }
}
