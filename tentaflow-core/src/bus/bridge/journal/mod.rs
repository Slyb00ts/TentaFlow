// =============================================================================
// File: bus/bridge/journal/mod.rs - the message journal bridge ("Dziennik
//       komunikatow"): what is shared by its two backends
// =============================================================================
// SUM/tentabus/PLAN-TB05-STATYSTYKI-DZIENNIK.md sections 3.9 to 3.13 and 3.18.
// One bridge kind (`message_log`), one setting that picks the backend
// (`endpoint.backend`: `postgres` or `sqlite`), `out` routes only: the pump of
// a route (`pump_out`, at least once, the contiguous prefix committed) hands
// the driver the records of the partitions this node leads, and the driver
// writes one row per record. The row is the same in both backends:
//
//   key        (source_id, org_id, topic, topic_generation, topic_partition,
//               msg_offset, published_at)
//              `published_at` is the timestamp of the record in the log, so a
//              record that comes again (a new leader, a retry after a lost
//              answer) is the very same row and the insert ignores it.
//   content    `payload_state`: none (metadata only) | masked (the payload as
//              the read rule of the bridge key shows it) | full (a route
//              confirmed to store the full content, and nothing was hidden,
//              masked or hashed) | truncated |
//              omitted_binary (the rule could not read the payload) |
//              omitted_error (the database refused the row with its content).
//              The headers of the row are `tf.*` only, in both modes: a rule of
//              the key covers the payload, not the headers of the user.
//
// What a record may carry is decided at the bus, not here: in the metadata
// mode the payload never leaves it (`JournalRead::Metadata`), in the content
// mode it is already projected by the read rule of the key
// (`JournalRead::Content`), and the key of the record comes as its keyed hash.
//
//   postgres.rs   `PostgresDriver`: UNNEST batches, daily partitions,
//                 retention by DROP, maintenance under an advisory lock
//   sqlite.rs     `SqliteDriver`: `<data dir>/bus-log/<bridge_id>.db`
//   browse.rs     reading it back (D3): keyset pages from either backend, and
//                 the merge of the pages of several nodes
// =============================================================================

pub mod browse;
#[cfg(test)]
pub(crate) mod browse_tests;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod postgres;
pub mod sqlite;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use bytes::Bytes;
use serde_json::{Map, Value};

use super::driver::OutMessage;
use super::mapping::WireIdentity;
use super::model::{BridgeConfig, BridgeKind, RouteDirection};
use crate::bus::{correlation, FetchedRecordMeta, CONTENT_TYPE_HEADER};

pub const BACKEND_POSTGRES: &str = "postgres";
pub const BACKEND_SQLITE: &str = "sqlite";

/// The journal keeps its rows this many days unless the bridge says otherwise.
pub const DEFAULT_RETENTION_DAYS: u32 = 30;
pub const MAX_RETENTION_DAYS: u32 = 3650;
/// A payload longer than this is cut (`payload_state = 'truncated'`).
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 256 * 1024;
pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
/// The batch of a journal write (rows), unless `limits.max_inflight_msgs` says
/// otherwise (PLAN 3.11).
pub const DEFAULT_BATCH_ROWS: usize = 500;
/// The version of the table layout this build writes (`schema_version`).
/// 2: the `_json` view shows rows of the state `full` too.
pub const SCHEMA_VERSION: i32 = 2;
/// SQLite file limit when the bridge sets none (MiB).
pub const DEFAULT_MAX_FILE_MB: u64 = 1024;

/// Where the journal writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Postgres,
    Sqlite,
}

impl Backend {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            BACKEND_POSTGRES => Some(Self::Postgres),
            BACKEND_SQLITE => Some(Self::Sqlite),
            _ => None,
        }
    }
}

/// What a route puts into the journal (`route.external.content_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentMode {
    /// Metadata only (the default).
    Metadata,
    /// The payload after the read rule of the bridge key.
    ContentMasked,
}

impl ContentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Metadata => "metadata",
            Self::ContentMasked => "content_masked",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "metadata" => Some(Self::Metadata),
            "content_masked" => Some(Self::ContentMasked),
            _ => None,
        }
    }

    /// The mode a route of `external` settings has: `metadata` when it says
    /// nothing (or something that does not parse; `validate_config` refuses
    /// that before it is stored).
    pub fn of_route(external: &Value) -> Self {
        external
            .get("content_mode")
            .and_then(Value::as_str)
            .and_then(Self::parse)
            .unwrap_or(Self::Metadata)
    }
}

/// Whether a route on `topic` says it stores the full content
/// (`store_full_content_topic`). The confirmation names the topic it was given
/// for: a route moved to another topic is not confirmed until the
/// administrator names the new one.
pub fn store_full_content(external: &Value, topic: &str) -> bool {
    external
        .get("store_full_content_topic")
        .and_then(Value::as_str)
        == Some(topic)
}

/// The settings of a route the pump needs (the rest is the driver's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalRoute {
    pub content: ContentMode,
    /// `external.store_full_content_topic` names the topic of the route: the
    /// administrator confirmed that it writes content whose read rule hides
    /// nothing (decision 12), or that has no rule at all.
    pub full_content: bool,
    pub max_payload_bytes: usize,
}

impl JournalRoute {
    pub fn of_route(external: &Value, topic: &str) -> Self {
        Self {
            content: ContentMode::of_route(external),
            full_content: store_full_content(external, topic),
            max_payload_bytes: external
                .get("max_payload_bytes")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .map_or(DEFAULT_MAX_PAYLOAD_BYTES, |n| n.clamp(1, MAX_PAYLOAD_BYTES)),
        }
    }
}

/// Who writes, the same for every row of a pump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalOrigin {
    /// The TentaBus instance (`source_id` of the row).
    pub source_id: String,
    pub org_id: String,
    /// The node that writes (`logged_by`).
    pub node_id: String,
}

/// What a journal driver needs to know of the record behind an `OutMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordMeta {
    pub origin: Arc<JournalOrigin>,
    pub topic: String,
    pub generation: u64,
    pub partition: u32,
    pub offset: u64,
    /// The timestamp of the record in the log (ms).
    pub timestamp_ms: i64,
    /// The size of the payload as it was written.
    pub size_bytes: u32,
    pub schema_id: u32,
    /// The record's headers as the bus handed them out (`tf.*` only, in both
    /// modes; `Row::of_message` keeps only those whatever it is handed).
    pub headers: Vec<(Bytes, Bytes)>,
    pub content: ContentMode,
    /// Nothing of the payload was hidden, masked or hashed on its way out of
    /// the bus (a confirmed route only).
    pub unconcealed: bool,
    pub max_payload_bytes: usize,
}

/// What became of the payload (`payload_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadState {
    None,
    Masked,
    Full,
    Truncated,
    OmittedBinary,
    OmittedError,
}

impl PayloadState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Masked => "masked",
            Self::Full => "full",
            Self::Truncated => "truncated",
            Self::OmittedBinary => "omitted_binary",
            Self::OmittedError => "omitted_error",
        }
    }
}

/// One row of the journal, in the form both backends write.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub source_id: String,
    pub org_id: String,
    pub topic: String,
    pub topic_generation: i64,
    pub topic_partition: i32,
    pub msg_offset: i64,
    pub published_at_ms: i64,
    pub logged_by: String,
    pub key_hash: Option<Vec<u8>>,
    pub size_bytes: i32,
    pub content_type: Option<String>,
    pub schema_id: Option<i32>,
    pub correlation_id: Option<String>,
    pub trace_id: Option<String>,
    pub producer: Option<String>,
    /// `tf.*` only: a rule of the key covers the payload, not the headers of
    /// the user, so those are never journaled.
    pub headers: Vec<(String, String)>,
    pub payload: Option<Vec<u8>>,
    pub payload_state: PayloadState,
}

/// A text for a `text` column or a JSON string: PostgreSQL has no NUL there.
pub fn clean(text: &str) -> String {
    if text.contains('\0') {
        text.replace('\0', "\u{FFFD}")
    } else {
        text.to_string()
    }
}

fn header<'a>(headers: &'a [(Bytes, Bytes)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.as_ref() == name.as_bytes())
        .and_then(|(_, v)| std::str::from_utf8(v).ok())
        .filter(|v| !v.is_empty())
}

impl Row {
    /// The row for a message a journal pump prepared; `None` for one that
    /// carries no record (a driver is never handed such a message).
    pub fn of_message(message: &OutMessage) -> Option<Row> {
        let record = message.record.as_ref()?;
        let origin = &record.origin;
        let mut headers: Vec<(String, String)> = Vec::with_capacity(record.headers.len());
        for (name, value) in &record.headers {
            let Ok(name) = std::str::from_utf8(name) else {
                continue;
            };
            // The bus already cut the others off; this is the second line.
            if !name.starts_with("tf.") {
                continue;
            }
            headers.push((clean(name), clean(&String::from_utf8_lossy(value))));
        }
        let (payload, payload_state) = match record.content {
            ContentMode::Metadata => (None, PayloadState::None),
            ContentMode::ContentMasked => {
                if record.size_bytes == 0 {
                    (None, PayloadState::None)
                } else if message.payload.is_empty() {
                    // The rule of the key could not read the payload, so it
                    // showed nothing of it.
                    (None, PayloadState::OmittedBinary)
                } else if message.payload.len() > record.max_payload_bytes {
                    (
                        Some(message.payload[..record.max_payload_bytes].to_vec()),
                        PayloadState::Truncated,
                    )
                } else {
                    let state = if record.unconcealed {
                        PayloadState::Full
                    } else {
                        PayloadState::Masked
                    };
                    (Some(message.payload.to_vec()), state)
                }
            }
        };
        Some(Row {
            source_id: clean(&origin.source_id),
            org_id: clean(&origin.org_id),
            topic: clean(&record.topic),
            topic_generation: i64::try_from(record.generation).unwrap_or(i64::MAX),
            topic_partition: i32::try_from(record.partition).unwrap_or(i32::MAX),
            msg_offset: i64::try_from(record.offset).unwrap_or(i64::MAX),
            published_at_ms: record.timestamp_ms,
            logged_by: clean(&origin.node_id),
            key_hash: message.key.as_ref().map(|k| k.to_vec()),
            size_bytes: i32::try_from(record.size_bytes).unwrap_or(i32::MAX),
            content_type: header(&record.headers, CONTENT_TYPE_HEADER).map(clean),
            schema_id: (record.schema_id > 0)
                .then(|| i32::try_from(record.schema_id).ok())
                .flatten(),
            correlation_id: message.correlation_id.as_deref().map(clean),
            trace_id: header(&record.headers, "tf.trace_id").map(clean),
            producer: header(&record.headers, "tf.actor").map(clean),
            headers,
            payload,
            payload_state,
        })
    }

    /// The same row without its content: what is written when the database
    /// refuses the row as it is (`omitted_error`).
    pub fn without_content(&self) -> Row {
        let mut row = self.clone();
        row.payload = None;
        row.payload_state = PayloadState::OmittedError;
        row.headers.retain(|(name, _)| name.starts_with("tf."));
        row
    }

    /// The headers as one JSON object (`None` when there are none).
    pub fn headers_json(&self) -> Option<String> {
        if self.headers.is_empty() {
            return None;
        }
        let mut object = Map::new();
        for (name, value) in &self.headers {
            object.insert(name.clone(), Value::String(value.clone()));
        }
        Some(Value::Object(object).to_string())
    }
}

/// The message a journal pump hands the driver for `record`: no mapping, no
/// loop guard (a journal logs what crossed the bus, whoever brought it) and no
/// size limit (a payload that is too long is cut when the row is made). `size`
/// is the payload size as written (`FetchedBatch::payload_sizes`); the key of
/// the record is already its hash. `unconcealed`: nothing of the payload was
/// hidden, masked or hashed (`FetchedBatch::unconcealed_topics`).
pub fn out_message(
    record: &FetchedRecordMeta,
    size: u32,
    unconcealed: bool,
    route: &JournalRoute,
    origin: &Arc<JournalOrigin>,
    generation: u64,
    identity: &WireIdentity,
) -> OutMessage {
    OutMessage {
        destination: None,
        key: record.key.clone(),
        partition: i32::try_from(record.partition).unwrap_or(i32::MAX),
        headers: Vec::new(),
        payload: record.payload.clone(),
        content_type: None,
        correlation_id: correlation::from_fetched_headers(&record.headers),
        msg_id: format!(
            "{}/{}/{}/{}",
            identity.instance8, record.topic, record.partition, record.offset
        ),
        prebuilt: None,
        record: Some(RecordMeta {
            origin: origin.clone(),
            topic: record.topic.clone(),
            generation,
            partition: record.partition,
            offset: record.offset,
            timestamp_ms: record.timestamp_ms,
            size_bytes: size,
            schema_id: record.schema_id,
            headers: record.headers.clone(),
            content: route.content,
            unconcealed,
            max_payload_bytes: route.max_payload_bytes,
        }),
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// A setting the journal refuses: where, a stable code, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalConfigError {
    pub field: String,
    pub code: &'static str,
    pub message: String,
}

fn fault(field: &str, code: &'static str, message: impl Into<String>) -> JournalConfigError {
    JournalConfigError {
        field: field.to_string(),
        code,
        message: message.into(),
    }
}

/// How the login of a PostgreSQL journal works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgLogin {
    /// User name and a password (`password` secret), SCRAM.
    Scram,
    /// The client certificate of the TLS settings is the login.
    Certificate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgSettings {
    pub database: String,
    pub schema: String,
    pub table: String,
    /// The bridge makes and maintains the schema and the partitions
    /// (`schema_mode = managed`); otherwise the administrator runs the script
    /// and the bridge only checks.
    pub managed: bool,
    pub user: String,
    pub login: PgLogin,
    /// The administrator allowed a connection without TLS
    /// (`endpoint.allow_unencrypted`, off unless set). Without it a bridge
    /// whose TLS is off is refused when saved and does not connect, on every
    /// node and in every environment: the journal carries data about the
    /// traffic of the hospital, and so does the password of its role.
    pub allow_unencrypted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalSettings {
    pub backend: Backend,
    pub retention_days: u32,
    pub postgres: Option<PgSettings>,
    /// SQLite only: the size of the file above which the status raises an alarm.
    pub max_file_bytes: u64,
}

/// A name of a schema or a table: it ends up quoted in statements, so only
/// plain lower-case words pass (the longest leaves room for `_pYYYYMMDD`).
pub(crate) fn identifier(
    field: &str,
    value: &str,
    longest: usize,
) -> Result<String, JournalConfigError> {
    let ok = !value.is_empty()
        && value.len() <= longest
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if ok {
        Ok(value.to_string())
    } else {
        Err(fault(
            field,
            "identifier_invalid",
            format!(
                "must be 1-{longest} characters of a-z, 0-9 and '_', not starting with a digit"
            ),
        ))
    }
}

/// The tables of the traffic statistics (`metrics::traffic::pg`, both layouts),
/// which share the schema of the journal bridge chosen for them.
const STATISTICS_TABLES: [&str; 4] = [
    "traffic_minute",
    "traffic_hour",
    "traffic_stats_minute",
    "traffic_stats_hour",
];

/// A journal table under one of these names (or `<name>_...`: their
/// partitions, DEFAULT partitions and indexes) takes a name the statistics
/// need, and so does `schema_version`, where both keep their versions.
fn statistics_name(table: &str) -> bool {
    table == "schema_version"
        || STATISTICS_TABLES.iter().any(|name| {
            table
                .strip_prefix(name)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
        })
}

/// What a save refuses on top of `validate_config`: a PostgreSQL journal that
/// would write to a table under a name of the traffic statistics. The
/// statistics refuse a schema where another table holds one
/// (`stats_name_taken`), so a new bridge, or a change of the schema or the
/// table, may not take one. A journal that already writes to such a table
/// keeps it (`previous`, the stored configuration): it works as before, and
/// only the statistics stay out of its schema.
pub fn check_table_name(
    config: &BridgeConfig,
    previous: Option<&BridgeConfig>,
) -> Result<(), JournalConfigError> {
    let place = |config: &BridgeConfig| {
        (config.kind == BridgeKind::MessageLog)
            .then(|| JournalSettings::parse(&config.endpoint, &config.auth).ok())
            .flatten()
            .and_then(|settings| settings.postgres)
            .map(|pg| (pg.schema, pg.table))
    };
    let Some((schema, table)) = place(config) else {
        return Ok(());
    };
    if !statistics_name(&table) || previous.and_then(place) == Some((schema, table.clone())) {
        return Ok(());
    }
    Err(fault(
        "table",
        "table_reserved",
        format!(
            "'{table}' is a name of the traffic statistics ({}, schema_version and names that \
             start with them and '_'): choose another name for the table of the journal",
            STATISTICS_TABLES.join(", ")
        ),
    ))
}

/// Whether `config` is a PostgreSQL journal the administrator allowed to
/// connect without TLS (`PgSettings::allow_unencrypted`). A journal in a file
/// of the node has no connection to allow.
pub fn allows_unencrypted(config: &BridgeConfig) -> bool {
    config.kind == BridgeKind::MessageLog
        && JournalSettings::parse(&config.endpoint, &config.auth)
            .ok()
            .and_then(|settings| settings.postgres)
            .is_some_and(|pg| pg.allow_unencrypted)
}

fn text_setting(
    map: &Map<String, Value>,
    field: &str,
    default: Option<&str>,
) -> Result<Option<String>, JournalConfigError> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(default.map(str::to_string)),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_string())),
        Some(_) => Err(fault(field, "setting_invalid", "must be a non-empty text")),
    }
}

fn number_setting(
    map: &Map<String, Value>,
    field: &str,
    range: std::ops::RangeInclusive<u64>,
) -> Result<Option<u64>, JournalConfigError> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64().filter(|n| range.contains(n)) {
            Some(n) => Ok(Some(n)),
            None => Err(fault(
                field,
                "setting_invalid",
                format!(
                    "must be a whole number from {} to {}",
                    range.start(),
                    range.end()
                ),
            )),
        },
    }
}

impl JournalSettings {
    pub fn parse(
        endpoint: &Map<String, Value>,
        auth: &Map<String, Value>,
    ) -> Result<Self, JournalConfigError> {
        let backend = text_setting(endpoint, "backend", None)?
            .ok_or_else(|| fault("backend", "backend_missing", "'postgres' or 'sqlite'"))
            .and_then(|b| {
                Backend::parse(&b)
                    .ok_or_else(|| fault("backend", "backend_unknown", "'postgres' or 'sqlite'"))
            })?;
        let retention_days = number_setting(
            endpoint,
            "retention_days",
            1..=u64::from(MAX_RETENTION_DAYS),
        )?
        .map_or(DEFAULT_RETENTION_DAYS, |n| n as u32);
        let max_file_bytes = number_setting(endpoint, "max_file_mb", 1..=100 * 1024 * 1024)?
            .unwrap_or(DEFAULT_MAX_FILE_MB)
            .saturating_mul(1024 * 1024);
        let postgres = match backend {
            Backend::Sqlite => None,
            Backend::Postgres => {
                let managed =
                    match text_setting(endpoint, "schema_mode", Some("managed"))?.as_deref() {
                        Some("managed") => true,
                        Some("external") => false,
                        _ => {
                            return Err(fault(
                                "schema_mode",
                                "setting_invalid",
                                "'managed' or 'external'",
                            ))
                        }
                    };
                let login = match text_setting(auth, "mechanism", Some("scram_sha_256"))?.as_deref()
                {
                    Some("scram_sha_256") => PgLogin::Scram,
                    Some("certificate") => PgLogin::Certificate,
                    _ => {
                        return Err(fault(
                            "auth.mechanism",
                            "setting_invalid",
                            "'scram_sha_256' or 'certificate'",
                        ))
                    }
                };
                Some(PgSettings {
                    database: text_setting(endpoint, "database", None)?
                        .ok_or_else(|| fault("database", "setting_missing", "the database name"))?,
                    schema: identifier(
                        "schema",
                        &text_setting(endpoint, "schema", Some("tentabus"))?.unwrap_or_default(),
                        40,
                    )?,
                    table: identifier(
                        "table",
                        &text_setting(endpoint, "table", Some("message_log"))?.unwrap_or_default(),
                        40,
                    )?,
                    managed,
                    user: text_setting(auth, "username", None)?
                        .ok_or_else(|| fault("auth.username", "setting_missing", "the role"))?,
                    login,
                    allow_unencrypted: match endpoint.get("allow_unencrypted") {
                        None | Some(Value::Null) => false,
                        Some(Value::Bool(allowed)) => *allowed,
                        Some(_) => {
                            return Err(fault(
                                "allow_unencrypted",
                                "setting_invalid",
                                "must be true or false",
                            ))
                        }
                    },
                })
            }
        };
        Ok(Self {
            backend,
            retention_days,
            postgres,
            max_file_bytes,
        })
    }
}

/// What a save of a journal bridge checks (the driver's part of
/// `test_connection::check_driver`).
pub fn validate_config(config: &BridgeConfig) -> Result<(), JournalConfigError> {
    let settings = JournalSettings::parse(&config.endpoint, &config.auth)?;
    if settings.backend == Backend::Postgres {
        super::supervisor::parse_hosts(&config.endpoint)
            .map_err(|e| fault("hosts", "hosts_invalid", e))?;
    }
    let allowed = settings
        .postgres
        .as_ref()
        .is_some_and(|pg| pg.allow_unencrypted);
    if settings.backend == Backend::Postgres && config.tls_off() && !allowed {
        return Err(fault(
            "tls",
            "unencrypted_not_allowed",
            "a connection without TLS is off: allow it (allow_unencrypted) or set up TLS",
        ));
    }
    let mut topics = std::collections::BTreeSet::new();
    for route in &config.routes {
        if route.direction != RouteDirection::Out {
            return Err(fault("routes", "route_invalid", "'out' routes only"));
        }
        // One route per topic: two routes would write every record twice.
        if !topics.insert(route.topic.as_str()) {
            return Err(fault(
                "routes",
                "route_invalid",
                "a topic has one route in a journal",
            ));
        }
        let external = match &route.external {
            Value::Null => continue,
            Value::Object(map) => map,
            _ => {
                return Err(fault(
                    "routes.external",
                    "route_invalid",
                    "must be an object",
                ))
            }
        };
        if let Some(mode) = external.get("content_mode") {
            if mode.as_str().and_then(ContentMode::parse).is_none() {
                return Err(fault(
                    "routes.external.content_mode",
                    "setting_invalid",
                    "'metadata' or 'content_masked'",
                ));
            }
        }
        if external
            .get("store_full_content_topic")
            .is_some_and(|v| !v.is_null() && v.as_str() != Some(route.topic.as_str()))
        {
            return Err(fault(
                "routes.external.store_full_content_topic",
                "full_content_topic_mismatch",
                "the confirmation to store the full content names the topic of the route",
            ));
        }
        number_setting(external, "max_payload_bytes", 1..=MAX_PAYLOAD_BYTES as u64)
            .map_err(|e| fault("routes.external.max_payload_bytes", e.code, e.message))?;
    }
    Ok(())
}

/// The `limits` of a journal bridge: the batch is 500 rows by default
/// (`PumpLimits` says 1000 for the others).
pub fn pump_limits(limits: Option<&Map<String, Value>>) -> super::pump::PumpLimits {
    let mut out = super::pump::PumpLimits::from_json(limits);
    if limits.is_none_or(|l| !l.contains_key("max_inflight_msgs")) {
        out.max_batch_msgs = DEFAULT_BATCH_ROWS;
    }
    out
}

/// The day of `ms` (Unix ms) in UTC as days since 1970-01-01.
pub fn utc_day(ms: i64) -> i64 {
    ms.div_euclid(86_400_000)
}

// ---------------------------------------------------------------------------
// The factory
// ---------------------------------------------------------------------------

/// Opens the driver of the backend a journal bridge chose.
pub struct JournalDriverFactory {
    data_dir: std::path::PathBuf,
}

impl JournalDriverFactory {
    /// The files of the SQLite backend go to `<data dir of the node>/bus-log/`.
    pub fn new() -> Self {
        Self {
            data_dir: crate::paths::data_dir(),
        }
    }

    pub fn with_data_dir(data_dir: std::path::PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Default for JournalDriverFactory {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl super::driver::DriverFactory for JournalDriverFactory {
    async fn connect(
        &self,
        spec: &super::driver::DriverSpec,
    ) -> Result<Arc<dyn super::driver::BridgeDriver>, super::driver::DriverError> {
        use super::driver::DriverError;
        if spec.kind != super::model::BridgeKind::MessageLog {
            return Err(DriverError::unsupported("not a message journal"));
        }
        let settings = JournalSettings::parse(&spec.endpoint, &spec.auth)
            .map_err(|e| DriverError::config(e.code, format!("{}: {}", e.field, e.message)))?;
        // The connection test makes no bridge id's file and keeps no
        // maintenance: it passes no instance.
        let running = !spec.instance_id.is_empty();
        match settings.backend {
            Backend::Sqlite => {
                let (dir, id) = (self.data_dir.clone(), spec.bridge_id.clone());
                let (days, limit) = (settings.retention_days, settings.max_file_bytes);
                let driver = tokio::task::spawn_blocking(move || {
                    sqlite::SqliteDriver::open(&dir, &id, days, limit, running)
                })
                .await
                .map_err(|_| DriverError::transient("file_error", "the file did not open"))??;
                Ok(Arc::new(driver))
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            Backend::Postgres => {
                let pg = settings.postgres.clone().ok_or_else(|| {
                    DriverError::config("backend_missing", "the PostgreSQL settings are missing")
                })?;
                let driver =
                    postgres::PostgresDriver::open(spec, pg, settings.retention_days, running)
                        .await?;
                Ok(Arc::new(driver))
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            Backend::Postgres => Err(DriverError::unsupported(
                "this build has no PostgreSQL client",
            )),
        }
    }

    fn kinds(&self) -> Vec<super::model::BridgeKind> {
        vec![super::model::BridgeKind::MessageLog]
    }
}
