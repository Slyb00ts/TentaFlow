// =============================================================================
// File: bus/bridge/mllp/mod.rs - HL7 messages straight from and to a hospital system
// =============================================================================
// MLLP is how hospital systems talk: a connection, a message, an answer, the next
// message. Who opens the connection decides who sends, so a bridge does one of two:
//
//   listen   a hospital system connects to us and sends (one `in` route: a port is open
//            on the node that leads the topic, and there is one such node);
//   connect  we connect to a hospital system and send (`out` routes).
//
// The answer is the whole promise of the protocol: "taken" is said only once the
// message is in the topic, and a sender that never heard the answer sends the message
// again. `listen` recognizes the repeat, `connect` sends until it hears an answer.
//
// MLLP has no login and no headers. Who may send is said by the address and, with TLS on
// both sides, by the certificate. No status, log or error text holds a word of a
// message: only places and rules.
// =============================================================================

mod connect;
mod listen;
#[cfg(test)]
mod tests;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ipnet::IpNet;
use serde_json::{Map, Value};
use tentaflow_health::hl7v2::Letters;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use super::driver::{BridgeDriver, DriverError, DriverFactory, DriverSpec};
use super::mapping::{RejectChoice, RouteMapping};
use super::model::{BridgeConfig, BridgeKind, RouteDirection};
use super::net;
use super::pump::PumpLimits;
use super::supervisor::parse_hosts;
use super::tls::{TlsMode, TlsSettings};

const DEFAULT_CONNECTIONS: u64 = 16;
const MOST_CONNECTIONS: u64 = 256;
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_ANSWER_TIMEOUT_MS: u64 = 30_000;
const MOST_ALLOWED: usize = 64;
const WRITE_WITHIN: Duration = Duration::from_secs(30);
/// The length MSH-10 had until version 2.6.
const ID_CHARS: usize = 20;
const PIECE: usize = 16 * 1024;

/// What `validate_config` refuses: the path of the setting, a stable code and a sentence.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct MllpConfigError {
    pub field: String,
    pub code: &'static str,
    pub message: String,
}

fn bad<T>(field: impl Into<String>, message: impl Into<String>) -> Result<T, MllpConfigError> {
    Err(MllpConfigError {
        field: field.into(),
        code: "invalid",
        message: message.into(),
    })
}

fn number(
    endpoint: &Map<String, Value>,
    key: &str,
    range: std::ops::RangeInclusive<u64>,
    default: u64,
) -> Result<u64, MllpConfigError> {
    net::number(endpoint, "endpoint", key, range, default).or_else(|e| bad(e.field, e.message))
}

fn only_known(
    map: &Map<String, Value>,
    section: &str,
    known: &[&str],
) -> Result<(), MllpConfigError> {
    match map.keys().find(|key| !known.contains(&key.as_str())) {
        Some(key) => bad(format!("{section}.{key}"), "is not a setting of this kind"),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Role {
    Listen {
        address: SocketAddr,
        /// Whose connections are let in; empty: everybody whose certificate is known.
        allowed: Vec<IpNet>,
        connections: usize,
    },
    Connect {
        within: Duration,
    },
}

/// The `endpoint` of a bridge, parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Settings {
    role: Role,
    /// How long the other side waits for an answer, or we do.
    answer_within: Duration,
}

impl Settings {
    fn parse(endpoint: &Map<String, Value>) -> Result<Self, MllpConfigError> {
        number(endpoint, "port", 1..=65_535, 1)?;
        let hosts = parse_hosts(endpoint).or_else(|e| bad("endpoint.hosts", e))?;
        let wait = number(
            endpoint,
            "answer_timeout_ms",
            1_000..=300_000,
            DEFAULT_ANSWER_TIMEOUT_MS,
        )?;
        let role = match endpoint.get("role").and_then(Value::as_str) {
            Some("listen") => {
                let known = [
                    "role",
                    "hosts",
                    "port",
                    "allow",
                    "max_connections",
                    "answer_timeout_ms",
                ];
                only_known(endpoint, "endpoint", &known)?;
                let [(host, port)] = hosts.as_slice() else {
                    return bad("endpoint.hosts", "must be one address of this computer");
                };
                let Ok(ip) = host.parse::<IpAddr>() else {
                    return bad("endpoint.hosts", "must be an IP address of this computer");
                };
                Role::Listen {
                    address: SocketAddr::new(ip, *port),
                    allowed: allowed(endpoint)?,
                    connections: number(
                        endpoint,
                        "max_connections",
                        1..=MOST_CONNECTIONS,
                        DEFAULT_CONNECTIONS,
                    )? as usize,
                }
            }
            Some("connect") => {
                let known = [
                    "role",
                    "hosts",
                    "port",
                    "connect_timeout_ms",
                    "answer_timeout_ms",
                ];
                only_known(endpoint, "endpoint", &known)?;
                let within = number(
                    endpoint,
                    "connect_timeout_ms",
                    1_000..=120_000,
                    DEFAULT_CONNECT_TIMEOUT_MS,
                )?;
                Role::Connect {
                    within: Duration::from_millis(within),
                }
            }
            _ => return bad("endpoint.role", "must be listen or connect"),
        };
        Ok(Self {
            role,
            answer_within: Duration::from_millis(wait),
        })
    }
}

/// `endpoint.allow`: addresses (`10.1.2.3`) and networks (`10.1.0.0/16`).
fn allowed(endpoint: &Map<String, Value>) -> Result<Vec<IpNet>, MllpConfigError> {
    let field = "endpoint.allow";
    let list = match endpoint.get("allow") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) if list.len() <= MOST_ALLOWED => list,
        _ => return bad(field, format!("must be a list of at most {MOST_ALLOWED}")),
    };
    let network = |entry: &Value| {
        let text = entry.as_str()?.trim();
        let alone = text.parse::<IpAddr>().ok().map(IpNet::from);
        alone.or_else(|| text.parse().ok())
    };
    let networks: Option<Vec<IpNet>> = list.iter().map(network).collect();
    networks.map_or_else(
        || {
            bad(
                field,
                "must hold IP addresses or networks such as 10.1.0.0/16",
            )
        },
        Ok,
    )
}

/// The `external` of a route that takes messages in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Taking {
    /// Whether a message that breaks the standard is refused.
    is_checked: bool,
    /// The character set of a message that names none, by its name in HL7.
    letters: Option<String>,
}

impl Taking {
    fn parse(external: &Value) -> Result<Self, MllpConfigError> {
        let map = match external {
            Value::Null => return Ok(Self::default()),
            Value::Object(map) => map,
            _ => return bad("external", "must be an object"),
        };
        only_known(map, "external", &["check", "letters"])?;
        let is_checked = match map.get("check").and_then(Value::as_str) {
            Some("standard") => true,
            Some("readable") | None => false,
            Some(_) => return bad("external.check", "must be readable or standard"),
        };
        let letters = map.get("letters").and_then(Value::as_str);
        let letters = letters.filter(|name| !name.is_empty()).map(str::to_string);
        if letters
            .as_deref()
            .is_some_and(|name| Letters::named(name).is_none())
        {
            return bad(
                "external.letters",
                "is not a character set this program reads",
            );
        }
        Ok(Self {
            is_checked,
            letters,
        })
    }
}

pub fn validate_config(config: &BridgeConfig) -> Result<(), MllpConfigError> {
    let settings = Settings::parse(&config.endpoint)?;
    if config.auth.get("mechanism").is_some_and(|m| m != "none") || config.auth.len() > 1 {
        return bad("auth", "MLLP has no login; use certificates");
    }
    if let Some(limits) = &config.limits {
        for key in ["max_inflight_bytes", "max_inflight_msgs", "max_msg_bytes"] {
            if limits.get(key).is_some_and(|v| v.as_u64().is_none()) {
                return bad(format!("limits.{key}"), "must be a whole number");
            }
        }
    }
    let tls = TlsSettings::from_json(&config.tls).or_else(|e| bad("tls", e.to_string()))?;
    let direction = match &settings.role {
        Role::Listen { allowed, .. } => {
            check_listening(&tls, allowed)?;
            if config.routes.len() > 1 {
                return bad("routes", "a port takes messages into one topic");
            }
            RouteDirection::In
        }
        Role::Connect { .. } => RouteDirection::Out,
    };
    for (index, route) in config.routes.iter().enumerate() {
        let field = |name: &str| format!("routes[{index}].{name}");
        if route.direction != direction {
            return bad(
                field("direction"),
                "does not go with the role of the bridge",
            );
        }
        // Parsed before by `check_semantics`; here only for what this kind cannot do.
        let mapping = RouteMapping::parse(&route.mapping, &route.loop_guard, &route.on_reject)
            .or_else(|e| bad(field("mapping"), e.to_string()))?;
        if mapping.destination.is_some() {
            return bad(field("mapping"), "MLLP has one place to send to");
        }
        if direction == RouteDirection::In {
            Taking::parse(&route.external).map_err(|e| MllpConfigError {
                field: field(&e.field),
                ..e
            })?;
            if mapping.on_reject == RejectChoice::Drop {
                return bad(
                    field("on_reject"),
                    "a dropped message would be answered as taken",
                );
            }
        }
    }
    Ok(())
}

/// A listener says who it is with its own certificate, and must know who may connect.
fn check_listening(tls: &TlsSettings, allowed: &[IpNet]) -> Result<(), MllpConfigError> {
    if tls.mode != TlsMode::Off && tls.client_cert_pem.is_none() {
        return bad(
            "tls.client_cert_pem",
            "a listener needs its own certificate",
        );
    }
    if tls.mode == TlsMode::Mutual && tls.ca_pem.is_none() {
        return bad(
            "tls.ca_pem",
            "is what the certificates of the senders are checked with",
        );
    }
    if tls.pin_sha256.is_some() || tls.server_name.is_some() {
        return bad(
            "tls",
            "a pin and a server name belong to a connection we open",
        );
    }
    if tls.mode != TlsMode::Mutual && allowed.is_empty() {
        return bad(
            "endpoint.allow",
            "name the addresses that may connect, or let in only known certificates",
        );
    }
    Ok(())
}

pub struct MllpDriverFactory;

#[async_trait]
impl DriverFactory for MllpDriverFactory {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        let settings = Settings::parse(&spec.endpoint)
            .map_err(|e| DriverError::config("config_invalid", e.to_string()))?;
        let limits = PumpLimits::from_json(Some(&spec.limits));
        let longest = limits.max_msg_bytes.min(tentaflow_health::LARGEST);
        match settings.role {
            Role::Listen {
                address,
                allowed,
                connections,
            } => Ok(Arc::new(listen::Listener::new(listen::Port {
                bridge_id: spec.bridge_id.clone(),
                address,
                allowed,
                connections,
                answer_within: settings.answer_within,
                longest,
                tls: spec
                    .server_tls
                    .as_ref()
                    .map(|tls| tls.config.clone().into()),
            }))),
            Role::Connect { within } => {
                let sender = connect::Sender::open(spec, within, settings.answer_within).await?;
                Ok(Arc::new(sender))
            }
        }
    }

    fn kinds(&self) -> Vec<BridgeKind> {
        vec![BridgeKind::Mllp]
    }
}

/// The time of now as HL7 writes it, with the zone.
fn now() -> String {
    chrono::Local::now().format("%Y%m%d%H%M%S%z").to_string()
}

fn new_id() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    id[..ID_CHARS].to_string()
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<S: AsyncRead + AsyncWrite + Send + Unpin> Stream for S {}

async fn write(stream: &mut (impl Stream + ?Sized), message: &[u8]) -> std::io::Result<()> {
    let writing = async {
        stream
            .write_all(&tentaflow_health::mllp::frame(message))
            .await?;
        stream.flush().await
    };
    tokio::time::timeout(WRITE_WITHIN, writing)
        .await
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
}
