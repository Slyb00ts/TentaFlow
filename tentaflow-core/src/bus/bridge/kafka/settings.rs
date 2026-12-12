// =============================================================================
// File: bus/bridge/kafka/settings.rs - the settings of a Kafka bridge
// =============================================================================
// PLAN-M5-MOSTKI section 18.8. `validate_config` is what a save and the
// connection test check; the parsed structs are what the driver reads. A
// refusal names the path of the setting, a stable code and a sentence, and
// never quotes a value that could be a secret.
// =============================================================================

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Map, Value};

use super::super::model::{BridgeConfig, RouteDirection, MAX_HOSTS};
use super::super::net;
use super::super::supervisor::parse_hosts;

const DEFAULT_COMPRESSION: Compression = Compression::Lz4;
const DEFAULT_BATCH_BYTES: u64 = 1_000_000;
const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_METADATA_REFRESH_S: u64 = 60;
const DEFAULT_FETCH_MAX_WAIT_MS: u64 = 500;
const DEFAULT_FETCH_MAX_BYTES: u64 = 1_048_576;
const DEFAULT_MAX_PARTITIONS: u64 = 64;
const MAX_CLIENT_ID: usize = 255;
const MAX_USERNAME: usize = 255;
const MAX_TOPIC_NAME: usize = 249;
const MAX_TOPICS: usize = 16;
const MAX_FIXED_PARTITION: u64 = 9_999;
const DAY_MS: u64 = 86_400_000;

const ENDPOINT_KEYS: &[&str] = &[
    "hosts",
    "port",
    "client_id",
    "compression",
    "batch_bytes",
    "connect_timeout_ms",
    "request_timeout_ms",
    "metadata_refresh_s",
    "fetch_max_wait_ms",
    "fetch_max_bytes",
];

/// What `validate_config` refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct KafkaConfigError {
    pub field: String,
    /// `invalid` unless a caller needs to tell the refusal apart.
    pub code: &'static str,
    pub message: String,
}

fn bad<T>(field: impl Into<String>, message: impl Into<String>) -> Result<T, KafkaConfigError> {
    bad_code(field, "invalid", message)
}

fn bad_code<T>(
    field: impl Into<String>,
    code: &'static str,
    message: impl Into<String>,
) -> Result<T, KafkaConfigError> {
    Err(KafkaConfigError {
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
) -> Result<u64, KafkaConfigError> {
    net::number(map, section, key, range, default).or_else(|e| bad(e.field, e.message))
}

/// An optional text setting of `map`: `None` when absent or null.
fn text_of<'a>(
    map: &'a Map<String, Value>,
    section: &str,
    key: &str,
) -> Result<Option<&'a str>, KafkaConfigError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => bad(format!("{section}.{key}"), "must be text"),
    }
}

fn ident_chars(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Why `name` cannot be a topic of ours, or `Ok`: 1..249 characters of
/// `[A-Za-z0-9._-]`, not `.` or `..`, not starting with `__` (Kafka's own
/// topics). Shared with the out route, which checks the names a destination
/// expression produces.
pub fn validate_topic_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.len() > MAX_TOPIC_NAME {
        return Err("a topic name has 1 to 249 characters");
    }
    if !ident_chars(name) {
        return Err("a topic name holds only letters, digits, '.', '_' and '-'");
    }
    if name == "." || name == ".." {
        return Err("a topic name cannot be '.' or '..'");
    }
    if name.starts_with("__") {
        return Err("a topic name cannot start with '__' (reserved for Kafka itself)");
    }
    Ok(())
}

fn topic_name(field: String, name: &str) -> Result<(), KafkaConfigError> {
    validate_topic_name(name).or_else(|message| bad_code(field, "kafka_topic_invalid", message))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Snappy,
    Lz4,
    Zstd,
}

impl Compression {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "none" => Self::None,
            "gzip" => Self::Gzip,
            "snappy" => Self::Snappy,
            "lz4" => Self::Lz4,
            "zstd" => Self::Zstd,
            _ => return None,
        })
    }
}

/// The login of the bridge. The password is a secret, never a setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sasl {
    None,
    Plain { username: String },
    ScramSha256 { username: String },
    ScramSha512 { username: String },
}

impl Sasl {
    pub fn username(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Plain { username }
            | Self::ScramSha256 { username }
            | Self::ScramSha512 { username } => Some(username),
        }
    }
}

/// The connection-wide settings (`endpoint` and `auth` of the bridge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaSettings {
    /// The bootstrap brokers as `(host, port)`.
    pub hosts: Vec<(String, u16)>,
    /// `None` when unset: `default_client_id` gives the default.
    pub client_id: Option<String>,
    pub compression: Compression,
    pub batch_bytes: usize,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub metadata_refresh: Duration,
    pub fetch_max_wait: Duration,
    pub fetch_max_bytes: usize,
    pub auth: Sasl,
}

/// `tf-<instance8>-<bridge8>`: the last eight letters and digits of the
/// instance id and the first eight of the bridge id.
pub fn default_client_id(instance_id: &str, bridge_id: &str) -> String {
    let alnum =
        |text: &str| -> Vec<char> { text.chars().filter(|c| c.is_ascii_alphanumeric()).collect() };
    let instance = alnum(instance_id);
    let tail: String = instance[instance.len().saturating_sub(8)..]
        .iter()
        .collect();
    let head: String = alnum(bridge_id).into_iter().take(8).collect();
    format!("tf-{tail}-{head}")
}

impl KafkaSettings {
    pub fn client_id_or_default(&self, instance_id: &str, bridge_id: &str) -> String {
        self.client_id
            .clone()
            .unwrap_or_else(|| default_client_id(instance_id, bridge_id))
    }

    pub fn parse(
        endpoint: &Map<String, Value>,
        auth: &Map<String, Value>,
    ) -> Result<Self, KafkaConfigError> {
        for key in endpoint.keys() {
            if !ENDPOINT_KEYS.contains(&key.as_str()) {
                return bad(format!("endpoint.{key}"), "is not a Kafka setting");
            }
        }
        let hosts = parse_bootstrap(endpoint)?;
        let client_id = match text_of(endpoint, "endpoint", "client_id")? {
            None => None,
            Some(id) if (1..=MAX_CLIENT_ID).contains(&id.len()) && ident_chars(id) => {
                Some(id.to_string())
            }
            Some(_) => {
                return bad(
                    "endpoint.client_id",
                    "must be 1 to 255 characters of letters, digits, '.', '_' and '-'",
                )
            }
        };
        let compression = match text_of(endpoint, "endpoint", "compression")? {
            None => DEFAULT_COMPRESSION,
            Some(text) => match Compression::parse(text) {
                Some(c) => c,
                None => {
                    return bad(
                        "endpoint.compression",
                        "must be none, gzip, snappy, lz4 or zstd",
                    )
                }
            },
        };
        let batch_bytes = number(
            endpoint,
            "endpoint",
            "batch_bytes",
            1_024..=16_777_216,
            DEFAULT_BATCH_BYTES,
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
        let refresh = number(
            endpoint,
            "endpoint",
            "metadata_refresh_s",
            10..=3_600,
            DEFAULT_METADATA_REFRESH_S,
        )?;
        let wait = number(
            endpoint,
            "endpoint",
            "fetch_max_wait_ms",
            10..=10_000,
            DEFAULT_FETCH_MAX_WAIT_MS,
        )?;
        let fetch_bytes = number(
            endpoint,
            "endpoint",
            "fetch_max_bytes",
            65_536..=16_777_216,
            DEFAULT_FETCH_MAX_BYTES,
        )?;
        Ok(Self {
            hosts,
            client_id,
            compression,
            batch_bytes: batch_bytes as usize,
            connect_timeout: Duration::from_millis(connect),
            request_timeout: Duration::from_millis(request),
            metadata_refresh: Duration::from_secs(refresh),
            fetch_max_wait: Duration::from_millis(wait),
            fetch_max_bytes: fetch_bytes as usize,
            auth: parse_auth(auth)?,
        })
    }
}

fn parse_bootstrap(endpoint: &Map<String, Value>) -> Result<Vec<(String, u16)>, KafkaConfigError> {
    // `parse_hosts` reads the port too, but silently drops a value it cannot
    // take; here an out-of-range one is named.
    number(endpoint, "endpoint", "port", 1..=65_535, 0)?;
    let entries = match endpoint.get("hosts") {
        Some(Value::Array(list)) => list,
        Some(_) => return bad("endpoint.hosts", "must be a list"),
        None => return bad("endpoint.hosts", "the connection names no host"),
    };
    if entries.len() > MAX_HOSTS {
        return bad("endpoint.hosts", format!("at most {MAX_HOSTS} hosts"));
    }
    for entry in entries.iter().filter_map(Value::as_str) {
        // A scheme, a login or a path typed into the host is a mistake worth
        // naming; the text itself is never quoted (it may hold a password).
        if entry.contains(['@', '/']) {
            return bad(
                "endpoint.hosts",
                "enter only the address, without a scheme, a login or a path",
            );
        }
        if !entry.trim_start().starts_with('[') && entry.matches(':').count() > 1 {
            return bad(
                "endpoint.hosts",
                "an IPv6 address needs brackets: [address]:port",
            );
        }
    }
    let hosts = parse_hosts(endpoint).or_else(|e| bad("endpoint.hosts", e))?;
    if let Some(at) = hosts.iter().position(|(_, port)| *port == 0) {
        return bad(
            "endpoint.hosts",
            format!("host {} has an invalid port (1 to 65535)", at + 1),
        );
    }
    if hosts.iter().any(|(host, _)| host.is_empty()) {
        return bad(
            "endpoint.hosts",
            "every entry needs a host name or an address",
        );
    }
    Ok(hosts)
}

fn parse_auth(auth: &Map<String, Value>) -> Result<Sasl, KafkaConfigError> {
    for key in auth.keys() {
        if !matches!(key.as_str(), "mechanism" | "username") {
            return bad(format!("auth.{key}"), "is not a Kafka setting");
        }
    }
    let mechanism = text_of(auth, "auth", "mechanism")?.unwrap_or("none");
    if !matches!(
        mechanism,
        "none" | "plain" | "scram_sha_256" | "scram_sha_512"
    ) {
        return bad(
            "auth.mechanism",
            "must be none, plain, scram_sha_256 or scram_sha_512",
        );
    }
    let username = text_of(auth, "auth", "username")?;
    if mechanism == "none" {
        return match username {
            None => Ok(Sasl::None),
            Some(_) => bad("auth.username", "is not used without a login mechanism"),
        };
    }
    let username = match username {
        Some(u) if u.trim() != u => {
            return bad("auth.username", "must not start or end with a space")
        }
        Some(u) if u.chars().any(char::is_control) => {
            return bad("auth.username", "must not contain control characters")
        }
        Some(u) if (1..=MAX_USERNAME).contains(&u.len()) => u.to_string(),
        Some(_) => return bad("auth.username", "must be 1 to 255 characters"),
        None => return bad("auth.username", "is required for this login mechanism"),
    };
    Ok(match mechanism {
        "plain" => Sasl::Plain { username },
        "scram_sha_256" => Sasl::ScramSha256 { username },
        _ => Sasl::ScramSha512 { username },
    })
}

fn external_object<'a>(
    external: &'a Value,
    field: &str,
) -> Result<&'a Map<String, Value>, KafkaConfigError> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    match external {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(EMPTY.get_or_init(Map::new)),
        _ => bad(field, "must be an object"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Partitioner {
    /// The hash of the key, as the Java client does it.
    Key,
    /// Rotating partitions, one per batch.
    Round,
    /// `external.partition`.
    Fixed,
}

/// `external` of an out route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutSettings {
    /// `None` when a destination expression decides per message.
    pub topic: Option<String>,
    pub partitioner: Partitioner,
    /// Set exactly when `partitioner` is `Fixed`.
    pub partition: Option<u32>,
}

impl OutSettings {
    pub fn parse(external: &Value, has_destination: bool) -> Result<Self, KafkaConfigError> {
        let map = external_object(external, "external")?;
        for key in map.keys() {
            if !matches!(key.as_str(), "topic" | "partitioner" | "partition") {
                return bad(format!("external.{key}"), "is not a Kafka out setting");
            }
        }
        // An empty field is a topic left to the destination expression.
        let topic = match text_of(map, "external", "topic")?.filter(|t| !t.is_empty()) {
            Some(name) => {
                topic_name("external.topic".to_string(), name)?;
                Some(name.to_string())
            }
            None if has_destination => None,
            None => {
                return bad_code(
                    "external.topic",
                    "topic_required",
                    "an out route needs a topic or a destination expression",
                )
            }
        };
        let partitioner = match text_of(map, "external", "partitioner")? {
            None | Some("key") => Partitioner::Key,
            Some("round") => Partitioner::Round,
            Some("fixed") => Partitioner::Fixed,
            Some(_) => return bad("external.partitioner", "must be key, round or fixed"),
        };
        let out_of_range = || {
            bad_code(
                "external.partition",
                "partition_range",
                "must be a whole number from 0 to 9999",
            )
        };
        let partition = match (
            partitioner,
            map.get("partition").filter(|value| !value.is_null()),
        ) {
            (Partitioner::Fixed, None) => {
                return bad_code(
                    "external.partition",
                    "partition_range",
                    "a fixed partitioner needs a partition",
                )
            }
            (Partitioner::Fixed, Some(value)) => {
                match value.as_u64().filter(|p| *p <= MAX_FIXED_PARTITION) {
                    Some(p) => Some(p as u32),
                    None => return out_of_range(),
                }
            }
            (_, None) => None,
            (_, Some(_)) => {
                return bad_code(
                    "external.partition",
                    "partition_range",
                    "only applies to the fixed partitioner",
                )
            }
        };
        Ok(Self {
            topic,
            partitioner,
            partition,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAt {
    Latest,
    Earliest,
    /// The first record at or after this time (Unix ms).
    Timestamp(u64),
}

/// `external` of an in route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InSettings {
    pub topics: Vec<String>,
    pub start: StartAt,
    pub max_partitions: u32,
}

impl InSettings {
    /// `now_ms` bounds `start_timestamp_ms`: a day ahead is the furthest.
    pub fn parse(external: &Value, now_ms: u64) -> Result<Self, KafkaConfigError> {
        let map = external_object(external, "external")?;
        for key in map.keys() {
            if !matches!(
                key.as_str(),
                "topics" | "start" | "start_timestamp_ms" | "max_partitions"
            ) {
                return bad(format!("external.{key}"), "is not a Kafka in setting");
            }
        }
        let list = match map.get("topics") {
            Some(Value::Array(list)) => list,
            None | Some(Value::Null) => {
                return bad_code(
                    "external.topics",
                    "kafka_topics_count",
                    "an in route needs 1 to 16 topics",
                )
            }
            Some(_) => return bad("external.topics", "must be a list"),
        };
        if list.is_empty() || list.len() > MAX_TOPICS {
            return bad_code(
                "external.topics",
                "kafka_topics_count",
                "an in route needs 1 to 16 topics",
            );
        }
        let mut seen = HashSet::new();
        let mut topics = Vec::with_capacity(list.len());
        for (n, entry) in list.iter().enumerate() {
            let field = format!("external.topics[{n}]");
            let Some(name) = entry.as_str() else {
                return bad_code(field, "kafka_topic_invalid", "must be text");
            };
            topic_name(field, name)?;
            if !seen.insert(name) {
                return bad_code(
                    "external.topics",
                    "kafka_topics_duplicate",
                    "the topics must all be different",
                );
            }
            topics.push(name.to_string());
        }
        let start_name = text_of(map, "external", "start")?.unwrap_or("latest");
        let given = map
            .get("start_timestamp_ms")
            .filter(|value| !value.is_null());
        let start = match (start_name, given) {
            ("latest", None) => StartAt::Latest,
            ("earliest", None) => StartAt::Earliest,
            ("latest" | "earliest", Some(_)) => {
                return bad_code(
                    "external.start_timestamp_ms",
                    "start_timestamp",
                    "only applies when start is timestamp",
                )
            }
            ("timestamp", None) => {
                return bad_code(
                    "external.start_timestamp_ms",
                    "start_timestamp",
                    "is required when start is timestamp",
                )
            }
            ("timestamp", Some(value)) => {
                let limit = now_ms.saturating_add(DAY_MS);
                match value.as_u64().filter(|t| *t <= limit) {
                    Some(t) => StartAt::Timestamp(t),
                    None => {
                        return bad_code(
                            "external.start_timestamp_ms",
                            "start_timestamp",
                            "must be a time in Unix milliseconds, at most a day ahead",
                        )
                    }
                }
            }
            _ => return bad("external.start", "must be latest, earliest or timestamp"),
        };
        let max_partitions = number(
            map,
            "external",
            "max_partitions",
            1..=256,
            DEFAULT_MAX_PARTITIONS,
        )?;
        Ok(Self {
            topics,
            start,
            max_partitions: max_partitions as u32,
        })
    }
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The checks of the saved configuration of a Kafka bridge: the settings of
/// the connection and of every route, and the rule that an out route does not
/// write a topic an in route of the same bridge reads (a loop) unless one of
/// the two allows the echo.
///
/// Consent to an unencrypted login is not decided here: it is the
/// `confirm_unencrypted` flag of the save request, for every kind alike.
pub fn validate_config(config: &BridgeConfig) -> Result<(), KafkaConfigError> {
    KafkaSettings::parse(&config.endpoint, &config.auth)?;
    if let Some(limits) = &config.limits {
        for key in ["max_inflight_bytes", "max_inflight_msgs", "max_msg_bytes"] {
            if limits.get(key).is_some_and(|v| v.as_u64().is_none()) {
                return bad(format!("limits.{key}"), "must be a whole number");
            }
        }
    }

    struct Planned {
        direction: RouteDirection,
        out_topic: Option<String>,
        in_topics: Vec<String>,
        allow_echo: bool,
        enabled: bool,
    }
    let now = now_ms();
    let mut planned = Vec::new();
    for (index, route) in config.routes.iter().enumerate() {
        let at = |e: KafkaConfigError| KafkaConfigError {
            field: format!("routes[{index}].{}", e.field),
            code: e.code,
            message: e.message,
        };
        let (out_topic, in_topics) = match route.direction {
            RouteDirection::Out => {
                let has_destination = route
                    .mapping
                    .get("destination")
                    .is_some_and(|d| !d.is_null());
                let parsed = OutSettings::parse(&route.external, has_destination).map_err(at)?;
                (parsed.topic, Vec::new())
            }
            RouteDirection::In => (
                None,
                InSettings::parse(&route.external, now).map_err(at)?.topics,
            ),
        };
        planned.push(Planned {
            direction: route.direction,
            out_topic,
            in_topics,
            allow_echo: route
                .loop_guard
                .get("allow_echo")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            enabled: route.enabled,
        });
    }

    // Kafka carries headers, so a loop through an expression is caught at run
    // time by `tf-bridge-origin`; a fixed topic that is both written and read
    // is a loop by construction.
    for (out_index, out) in planned
        .iter()
        .enumerate()
        .filter(|(_, p)| p.direction == RouteDirection::Out && p.enabled)
    {
        let Some(topic) = &out.out_topic else {
            continue;
        };
        for (in_index, input) in planned
            .iter()
            .enumerate()
            .filter(|(_, p)| p.direction == RouteDirection::In && p.enabled)
        {
            if out.allow_echo || input.allow_echo || !input.in_topics.contains(topic) {
                continue;
            }
            return bad_code(
                format!("routes[{out_index}].external.topic"),
                "topic_echo",
                format!(
                    "route {} reads the topic route {} writes, which loops messages back; pick \
                     another topic or allow the echo",
                    in_index + 1,
                    out_index + 1
                ),
            );
        }
    }
    Ok(())
}
