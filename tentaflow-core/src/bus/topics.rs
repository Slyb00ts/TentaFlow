// =============================================================================
// File: bus/topics.rs - TentaBus M1: topic lifecycle, config, on-disk layout
// =============================================================================
//
// Config surface and defaults follow PLAN.md §7.1 verbatim. Persistence is
// SQLite (`bus_topics`, migration v141 - owned by the parallel DB/RBAC
// agent, tor D per PLAN.md §9.1). COORDINATION: this file assumes that
// table exists with the shape `DbBusTopic`/the SQL in
// `db/repository.rs`'s `bus_topic_*` functions describe; it does not create
// it (`db/migrations.rs` is off-limits per this task's file ownership).
// v141 has since landed, so the DB-backed tests here open a `:memory:`
// pool through `crate::db::init` (which runs the migration ladder) rather
// than hand-rolling a fixture table.

use tentaflow_protocol::environment::NodeEnvironment;

use crate::db::repository::{self, DbBusTopic};
use crate::db::DbPool;

use super::payload_format::PayloadFormat;
use super::replication::election;
use super::schema_registry::SchemaType;
use super::BusServiceError;

/// Moves whenever a topic row changes under this node without passing
/// through its own `BusService` - a create, update or delete another node
/// made, applied by `sync::core_materializer`. `BusService::topic_config`
/// keeps a cached config only while this is still the value it read before
/// loading that config, so a setting changed on one node reaches every node
/// that hosts a copy instead of waiting for a restart there.
static CONFIG_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Current value of [`CONFIG_GENERATION`].
pub fn config_generation() -> u64 {
    CONFIG_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

/// Invalidates every cached topic config of every instance on this node.
/// Called after the row change is committed: a reader that loaded the old row
/// before the commit cached it under the previous value and reloads.
pub fn bump_config_generation() {
    CONFIG_GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// PLAN §7.1 `name`: `^[a-z0-9]([a-z0-9.\-]{1,126})$`. Internal topics
/// (`__dlq.<topic>`, `__bus.bridge-status`) deliberately fall outside this and use
/// `validate_internal_topic_name` instead - the leading `__` is a reserved
/// namespace normal `create_topic` callers can never reach.
pub const RESERVED_PREFIX: &str = "__";

/// Broker-owned internal topic carrying the status snapshots of the bridges
/// to external systems (one record per bridge and node every few seconds;
/// `bus::bridge::status`). Only `[a-z0-9.-]` may follow the reserved prefix,
/// hence the hyphen.
pub const BRIDGE_STATUS_TOPIC_NAME: &str = "__bus.bridge-status";

/// How long a bridge status snapshot is kept: a reader wants the latest one,
/// so this is the shortest retention the engine allows.
pub const BRIDGE_STATUS_RETENTION_MS: i64 = MIN_RETENTION_MS;

/// The prefix of the internal topics of the bridges. Only the broker itself
/// (the system actor) may touch them: no user, addon or key.
pub const BRIDGE_TOPIC_PREFIX: &str = "__bridge.";

/// The internal topic that keeps the read positions of the in routes of one
/// bridge (`bus::bridge::cursor_store`): `__bridge.<bridge_id>.cursor`. A
/// bridge id is a UUID, so the name is 52 characters of `[a-z0-9.-]`.
pub fn bridge_cursor_topic_name(bridge_id: &str) -> String {
    format!("{BRIDGE_TOPIC_PREFIX}{bridge_id}.cursor")
}

/// The options of the cursor topic of a bridge: one partition, no limit of
/// time, and `BRIDGE_CURSOR_RETENTION_BYTES`.
pub fn bridge_cursor_options() -> TopicOptions {
    TopicOptions {
        partitions: Some(1),
        retention_ms: Some(MAX_RETENTION_MS),
        retention_bytes_per_partition: Some(BRIDGE_CURSOR_RETENTION_BYTES),
        durability_class: Some(DurabilityClass::Standard),
        ..Default::default()
    }
}

/// How much of the cursor topic of a bridge is kept: no limit of time, so a
/// bridge that stays stopped does not lose its read positions, and a limit of
/// bytes. The writers stay far below it: a record is at most about 10 KB (256
/// partitions, topic names listed once), a route writes at most one per 25 ms
/// per partition, and a route that does not change is still rewritten every 10
/// minutes. At the worst (64 routes of 256 partitions, all changing) that is
/// 64 x 9.7 KB every 6.4 s, about 97 KB/s: 58 MB in the 10 minutes after which
/// the record of a quiet route is written again, and 44 minutes to fill the
/// limit.
pub const BRIDGE_CURSOR_RETENTION_BYTES: i64 = 256 * 1024 * 1024;

/// Longest a topic name (user or internal, `__` prefix included) may be.
/// PLAN §7.1's regex caps a user name at 127 bytes total (1 mandatory
/// leading char + up to 126 more); internal names share that same ceiling
/// so `<bus_dir>/<org_id>/<topic>/pNNNN` component lengths stay uniform
/// regardless of which validator accepted the name.
pub const MAX_TOPIC_NAME_LEN: usize = 127;

fn is_name_char(b: u8) -> bool {
    matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-')
}

/// Length of the `__dlq.` prefix `dlq_topic_name` (`dlq.rs`) prepends
/// unconditionally to build a source topic's DLQ topic name. Kept as its
/// own constant (rather than importing `dlq::DLQ_TOPIC_PREFIX` and taking
/// its `.len()`) so this file's length budget below does not depend on
/// `dlq.rs` staying internally consistent with itself - if that prefix
/// ever changes, `dlq_topic_name`'s own invariant doc comment is the place
/// that must change together with this literal.
const DLQ_PREFIX_LEN: usize = 6; // "__dlq.".len()

/// Validates a user-supplied topic name against PLAN §7.1's regex and
/// refuses the `__` namespace reserved for broker-internal topics (DLQ,
/// `__bus.bridge-status`).
///
/// Also rejects a name that would leave no room for the
/// `__dlq.` prefix its own DLQ topic needs - without this, a 122+ byte
/// name passes here but `dlq_topic_name(name)` produces a >127-byte
/// internal name that `validate_internal_topic_name` then rejects, so
/// `note_delivery_failure` would fail with `InvalidTopicName` at the exact
/// moment delivery attempts are exhausted, instead of at topic creation.
pub fn validate_user_topic_name(name: &str) -> Result<(), BusServiceError> {
    if name.starts_with(RESERVED_PREFIX) {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "the '__' prefix is reserved for internal topics",
        });
    }
    validate_name_shape(name)?;
    if name.len() + DLQ_PREFIX_LEN > MAX_TOPIC_NAME_LEN {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "name is too long to leave room for the '__dlq.' prefix its DLQ topic needs",
        });
    }
    Ok(())
}

/// Validates an internal (`__`-prefixed) topic name, used only by
/// `dlq.rs`'s `__dlq.<topic>` construction and any future `__bus.*` topic.
/// Same character class as the user regex, minus the "no leading
/// underscore" restriction.
pub fn validate_internal_topic_name(name: &str) -> Result<(), BusServiceError> {
    let Some(rest) = name.strip_prefix(RESERVED_PREFIX) else {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "internal topic names must start with '__'",
        });
    };
    if rest.is_empty() || name.len() > MAX_TOPIC_NAME_LEN {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "length must be 3-127 bytes",
        });
    }
    if rest.as_bytes().iter().any(|&b| !is_name_char(b)) {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "only [a-z0-9.-] allowed after the '__' prefix",
        });
    }
    Ok(())
}

fn validate_name_shape(name: &str) -> Result<(), BusServiceError> {
    let bytes = name.as_bytes();
    // Regex `^[a-z0-9]([a-z0-9.\-]{1,126})$`: 1 mandatory leading char + 1-126
    // more, so total length 2..=127.
    if bytes.len() < 2 || bytes.len() > MAX_TOPIC_NAME_LEN {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "length must be 2-127 bytes",
        });
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "must start with a lowercase letter or digit",
        });
    }
    if bytes[1..].iter().any(|&b| !is_name_char(b)) {
        return Err(BusServiceError::InvalidTopicName {
            name: name.to_string(),
            reason: "only [a-z0-9.-] allowed after the first character",
        });
    }
    Ok(())
}

/// Longest an `org_id` may be. Not from PLAN §7.1's topic table (`org_id`
/// is not a topic setting) - chosen to match the topic-name ceiling since
/// `org_id` is just another path-segment identifier flowing through the
/// same on-disk layout (`topic_dir`, `partition_dir`).
pub const MAX_ORG_ID_LEN: usize = 64;

/// `org_id` is the one identifier in this module that flows straight into
/// filesystem paths (`topic_dir`/`partition_dir`, joined with no further
/// checks) and into a
/// destructive `std::fs::remove_dir_all` (`BusService::purge_org`). Without
/// this, an `org_id` containing `..` or an absolute path could make
/// `purge_org` delete a directory outside `bus_dir` entirely, and
/// `org_id == "_meta"` collides with the reserved directory name fjall's
/// own keyspace (offsets, producer sequences) lives under, letting
/// `purge_org("_meta")` erase every organization's state at once.
///
/// Same character class and length bound as a topic name
/// (`is_name_char`/`MAX_TOPIC_NAME_LEN`, tightened to `MAX_ORG_ID_LEN`
/// here), plus an explicit ban on a leading `_` - not just `_meta` itself,
/// so any future `_`-prefixed reserved directory is covered too - even
/// though that charset already excludes `_` outright (this is the
/// specific-reason check a caller sees instead of the generic charset one).
/// The charset itself already rules out `/` (path separators) entirely;
/// `..` is additionally checked explicitly because it is expressible using
/// only allowed characters (two literal dots) and, as a whole path
/// segment, is exactly what would let `bus_dir.join(org_id)` escape
/// `bus_dir`. A single `.` is `bus_dir` itself: purging it would remove the data
/// of every organization.
pub fn validate_org_id(org_id: &str) -> Result<(), BusServiceError> {
    let bytes = org_id.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_ORG_ID_LEN {
        return Err(BusServiceError::InvalidArgument(format!(
            "invalid org_id '{org_id}': length must be 1-{MAX_ORG_ID_LEN} bytes"
        )));
    }
    if org_id.starts_with('_') {
        return Err(BusServiceError::InvalidArgument(format!(
            "invalid org_id '{org_id}': must not start with '_' (reserved for internal \
             directories such as '_meta')"
        )));
    }
    if org_id == "." || org_id.contains("..") {
        return Err(BusServiceError::InvalidArgument(format!(
            "invalid org_id '{org_id}': must not be '.' or contain '..'"
        )));
    }
    if bytes.iter().any(|&b| !is_name_char(b)) {
        return Err(BusServiceError::InvalidArgument(format!(
            "invalid org_id '{org_id}': only [a-z0-9.-] allowed"
        )));
    }
    Ok(())
}

// ---- PLAN §7.1 defaults -----------------------------------------------

pub const DEFAULT_PARTITIONS: u32 = 8;
pub const MIN_PARTITIONS: u32 = 1;
pub const MAX_PARTITIONS: u32 = 256;
/// The most copies a topic may ask for; a larger `replication_factor` is
/// taken as this many.
pub const MAX_REPLICATION_FACTOR: u32 = 7;
pub const DEFAULT_RETENTION_MS: i64 = 7 * 24 * 3_600_000;
pub const DEFAULT_RETENTION_BYTES_PER_PARTITION: i64 = 10 * 1024 * 1024 * 1024;
pub const DEFAULT_DEDUP_WINDOW_MS: i64 = 24 * 3_600_000;
pub const DEFAULT_MAX_DELIVERY_ATTEMPTS: u32 = 5;
pub const DEFAULT_RETRY_BACKOFF_MS: u32 = 1_000;
pub const DEFAULT_RETRY_BACKOFF_CAP_MS: u32 = 60_000;
pub const DEFAULT_MAX_INLINE_BYTES: usize = 1024 * 1024;
pub const DEFAULT_CONTENT_TYPE: &str = "application/octet-stream";

// ---- PLAN §7.1 range table --------------------------------------
//
// `partitions` is validated separately (at construction, its rule differs
// on update - grow-only) and `replication_factor` is silently clamped
// rather than rejected; every other numeric setting below is rejected
// outright when out of range. This matters beyond input hygiene:
// `max_delivery_attempts = 0` would send every failure straight to the
// DLQ on the very first attempt, `retention_ms = 0` would delete every
// sealed segment on the very next retention sweep, and a negative
// `dedup_window_ms` would make every record look `Fresh` forever (dedup
// silently disabled). All six ranges below are PLAN §7.1's table verbatim.

pub const MIN_RETENTION_MS: i64 = 3_600_000; // 1 hour
pub const MAX_RETENTION_MS: i64 = 10 * 365 * 24 * 3_600_000; // 10 years (365-day)
pub const MIN_RETENTION_BYTES_PER_PARTITION: i64 = 64 * 1024 * 1024; // 64 MiB
pub const MAX_RETENTION_BYTES_PER_PARTITION: i64 = 10 * 1024 * 1024 * 1024 * 1024; // 10 TiB
pub const MIN_DEDUP_WINDOW_MS: i64 = 3_600_000; // 1 hour
pub const MAX_DEDUP_WINDOW_MS: i64 = 30 * 24 * 3_600_000; // 30 days
pub const MIN_MAX_DELIVERY_ATTEMPTS: u32 = 1;
pub const MAX_MAX_DELIVERY_ATTEMPTS: u32 = 100;
pub const MIN_RETRY_BACKOFF_MS: u32 = 100;
pub const MAX_RETRY_BACKOFF_MS: u32 = 3_600_000; // 1 hour
pub const MIN_MAX_INLINE_BYTES: usize = 4 * 1024; // 4 KiB
pub const MAX_MAX_INLINE_BYTES: usize = 8 * 1024 * 1024; // 8 MiB

/// Longest topic description, in characters: one or two sentences shown under
/// the topic's name, not a document.
pub const MAX_DESCRIPTION_CHARS: usize = 500;

fn description_char_allowed(c: char) -> bool {
    !c.is_control() || matches!(c, '\n' | '\t')
}

/// A description is plain text shown under the topic name: line breaks and
/// tabs are the only control characters it may carry.
fn validate_description(description: &str) -> Result<(), BusServiceError> {
    let chars = description.chars().count();
    if chars > MAX_DESCRIPTION_CHARS {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: format!(
                "description must be at most {MAX_DESCRIPTION_CHARS} characters, got {chars}"
            ),
        });
    }
    if !description.chars().all(description_char_allowed) {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: "description must not contain control characters".to_string(),
        });
    }
    Ok(())
}

/// A description `validate_description` accepts, made from one it may not:
/// disallowed control characters dropped, then cut to
/// `MAX_DESCRIPTION_CHARS`. For a description another node's build wrote
/// (`core_materializer::apply_bus_topic`), which this build must store in a
/// shape its own next update of the topic accepts.
pub fn sanitize_description(description: &str) -> String {
    description
        .chars()
        .filter(|c| description_char_allowed(*c))
        .take(MAX_DESCRIPTION_CHARS)
        .collect()
}

/// Validates every numeric setting in PLAN §7.1's range table except
/// `partitions` (checked separately, at construction, because its rule
/// differs on update - grow-only) and `replication_factor` (silently
/// clamped rather than rejected - decision predates this task, left
/// unchanged). Called after defaulting/merging in both `from_options` and
/// `apply_options`, so an out-of-range value is rejected identically
/// whether it arrived at creation or via a later update.
fn validate_ranges(cfg: &TopicConfig) -> Result<(), BusServiceError> {
    fn out_of_range(
        field: &str,
        min: impl std::fmt::Display,
        max: impl std::fmt::Display,
        got: impl std::fmt::Display,
    ) -> BusServiceError {
        BusServiceError::InvalidTopicConfig {
            reason: format!("{field} must be {min}-{max}, got {got}"),
        }
    }
    if !(MIN_RETENTION_MS..=MAX_RETENTION_MS).contains(&cfg.retention_ms) {
        return Err(out_of_range(
            "retention_ms",
            MIN_RETENTION_MS,
            MAX_RETENTION_MS,
            cfg.retention_ms,
        ));
    }
    if !(MIN_RETENTION_BYTES_PER_PARTITION..=MAX_RETENTION_BYTES_PER_PARTITION)
        .contains(&cfg.retention_bytes_per_partition)
    {
        return Err(out_of_range(
            "retention_bytes",
            MIN_RETENTION_BYTES_PER_PARTITION,
            MAX_RETENTION_BYTES_PER_PARTITION,
            cfg.retention_bytes_per_partition,
        ));
    }
    if !(MIN_DEDUP_WINDOW_MS..=MAX_DEDUP_WINDOW_MS).contains(&cfg.dedup_window_ms) {
        return Err(out_of_range(
            "dedup_window_ms",
            MIN_DEDUP_WINDOW_MS,
            MAX_DEDUP_WINDOW_MS,
            cfg.dedup_window_ms,
        ));
    }
    if !(MIN_MAX_DELIVERY_ATTEMPTS..=MAX_MAX_DELIVERY_ATTEMPTS).contains(&cfg.max_delivery_attempts)
    {
        return Err(out_of_range(
            "max_delivery_attempts",
            MIN_MAX_DELIVERY_ATTEMPTS,
            MAX_MAX_DELIVERY_ATTEMPTS,
            cfg.max_delivery_attempts,
        ));
    }
    if !(MIN_RETRY_BACKOFF_MS..=MAX_RETRY_BACKOFF_MS).contains(&cfg.retry_backoff_ms) {
        return Err(out_of_range(
            "retry_backoff_ms",
            MIN_RETRY_BACKOFF_MS,
            MAX_RETRY_BACKOFF_MS,
            cfg.retry_backoff_ms,
        ));
    }
    if !(MIN_MAX_INLINE_BYTES..=MAX_MAX_INLINE_BYTES).contains(&cfg.max_inline_bytes) {
        return Err(out_of_range(
            "max_inline_bytes",
            MIN_MAX_INLINE_BYTES,
            MAX_MAX_INLINE_BYTES,
            cfg.max_inline_bytes,
        ));
    }
    if let DurabilityPolicy::FsyncInterval { ms } = cfg.durability {
        if !(MIN_FSYNC_INTERVAL_MS..=MAX_FSYNC_INTERVAL_MS).contains(&ms) {
            return Err(out_of_range(
                "durability (fsync_interval ms)",
                MIN_FSYNC_INTERVAL_MS,
                MAX_FSYNC_INTERVAL_MS,
                ms,
            ));
        }
    }
    Ok(())
}

/// Validates `idempotency_key`: the field is a CEL expression per PLAN
/// §3.1, evaluated against each record's body on the publish path
/// (`BusService::publish`'s layer-2 dedup block -
/// `idempotency-key-cel`/`C9`, SUM/tentabus/DECYZJE-2026-09-22.md). Only
/// SYNTAX is checked here, via `flow_engine::expr::validate_syntax` (parse
/// only, no scope) - the same guard `evaluate`/`evaluate_bool` run before
/// executing an expression, so a malformed CEL string is rejected at BIND
/// time instead of failing every publish later. A syntactically valid
/// expression that references a field absent from a given record, or
/// evaluates to something that cannot be used as a key (null, an object, an
/// array), is a per-record RUNTIME failure the publish path reports as
/// `BusServiceError::DedupKeyRequired` - CEL is dynamically typed, so that
/// class of error is unavoidably runtime-only and cannot be caught here.
fn reject_idempotency_key(opts: &TopicOptions) -> Result<(), BusServiceError> {
    // An empty text takes the key away, as it does with `schema_id`.
    if let Some(expr) = opts.idempotency_key.as_deref().filter(|e| !e.is_empty()) {
        crate::flow_engine::expr::validate_syntax(expr, None).map_err(|e| {
            BusServiceError::InvalidTopicConfig {
                reason: format!("idempotency_key is not a valid CEL expression: {}", e.cause),
            }
        })?;
    }
    Ok(())
}

/// Fail-closed rejection of `delivery = fire_and_forget`. PLAN §3.1 defines
/// the mode as skipping offset tracking, ACKs and DLQ; nothing in this build
/// does any of that - `publish`/`open_consumer`/`fetch`/`commit`/
/// `note_delivery_failure` never read `TopicConfig::delivery`, so the topic
/// pays for and receives full at-least-once machinery whatever the field
/// says. Honoring it is not a local branch either: every consumer path opens
/// a SHORT-LIVED `ConsumerHandle` and re-seeds its cursor from the durable
/// `committed_offset` (`bus::reactor` opens a fresh one per poll cycle,
/// `dispatch::bus` one per request), so a consumer that tracks no offsets
/// has nothing to resume from between calls - the mode needs consumer
/// session state that does not exist. Until it does, accepting the value
/// only lets an operator configure a guarantee the broker does not give,
/// the same trap `reject_idempotency_key` above exists to close.
/// Deserialization is deliberately untouched: a row persisted before this
/// rejection still loads and is served at-least-once.
fn reject_fire_and_forget(opts: &TopicOptions) -> Result<(), BusServiceError> {
    if matches!(opts.delivery, Some(DeliveryMode::FireAndForget)) {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: "delivery=fire_and_forget is not implemented in this build; every topic is \
                     served at_least_once (offset tracking, ACK and DLQ always run)"
                .to_string(),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryMode {
    AtLeastOnce,
    /// PLAN §3.1's at-most-once tier. Two boundaries refuse it: the admin
    /// API (`create_topic`/`update_topic` return `InvalidTopicConfig` via
    /// `reject_fire_and_forget`) and replication
    /// (`sync::core_materializer::apply_bus_topic` rewrites a replicated
    /// row's `delivery` to `at_least_once` before persisting it, so an op
    /// from a peer on an older build no longer lands the mode here). The
    /// variant and its `parse`/`as_str` stay because a row written before
    /// those checks existed must keep loading; it is served at-least-once
    /// like every other topic.
    FireAndForget,
}

impl DeliveryMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryMode::AtLeastOnce => "at_least_once",
            DeliveryMode::FireAndForget => "fire_and_forget",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "at_least_once" => Some(DeliveryMode::AtLeastOnce),
            "fire_and_forget" => Some(DeliveryMode::FireAndForget),
            _ => None,
        }
    }
}

/// Fail-closed rejection of `cleanup_policy = compact`
/// (`C9-cleanup-policy-compact`, SUM/tentabus/DECYZJE-2026-09-22.md): real
/// per-key compaction is a distinct M5 engine (`CleanupPolicy::Compact`'s own
/// doc) that `retention.rs::sweep_partition` does not implement - it deletes
/// whole sealed segments regardless of the stored policy, so a topic
/// configured with `compact` silently behaves like `delete`. Until the M5
/// engine exists, accepting the value only lets an operator configure a
/// guarantee (no-loss compaction by key) the broker never gives - the same
/// class of trap `reject_idempotency_key`/`reject_fire_and_forget` close
/// above. Deserialization is deliberately untouched: a row persisted before
/// this rejection (or migrated by v167's rewrite-to-`delete`, for any row a
/// peer on an older build still replicates in) still loads.
fn reject_cleanup_compact(opts: &TopicOptions) -> Result<(), BusServiceError> {
    if matches!(opts.cleanup_policy, Some(CleanupPolicy::Compact)) {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: "cleanup_policy=compact is not implemented in this build (per-key \
                     compaction is planned for M5); every topic is swept by deleting whole \
                     sealed segments (cleanup_policy=delete)"
                .to_string(),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupPolicy {
    Delete,
    /// M5 per PLAN §2.5 - the variant and its `parse`/`as_str` stay so a row
    /// written before `reject_cleanup_compact` existed still deserializes,
    /// but `create_topic`/`update_topic` refuse to accept it from a caller
    /// (`C9-cleanup-policy-compact`): it is not implemented by
    /// `retention.rs`, which only ever deletes whole segments.
    Compact,
}

impl CleanupPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            CleanupPolicy::Delete => "delete",
            CleanupPolicy::Compact => "compact",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "delete" => Some(CleanupPolicy::Delete),
            "compact" => Some(CleanupPolicy::Compact),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidationMode {
    Off,
    Warn,
    Dlq,
}

impl ValidationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ValidationMode::Off => "off",
            ValidationMode::Warn => "warn",
            ValidationMode::Dlq => "dlq",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "off" => Some(ValidationMode::Off),
            "warn" => Some(ValidationMode::Warn),
            "dlq" => Some(ValidationMode::Dlq),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acks {
    Leader,
    Quorum,
    All,
}

/// How much of a partition's copies an `acks` level waits for, weakest
/// first: what an update of a dead-letter topic may not lower.
fn acks_strength(acks: Acks) -> u8 {
    match acks {
        Acks::Leader => 0,
        Acks::Quorum => 1,
        Acks::All => 2,
    }
}

impl Acks {
    pub fn as_str(self) -> &'static str {
        match self {
            Acks::Leader => "leader",
            Acks::Quorum => "quorum",
            Acks::All => "all",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "leader" => Some(Acks::Leader),
            "quorum" => Some(Acks::Quorum),
            "all" => Some(Acks::All),
            _ => None,
        }
    }
    /// PLAN §7.1: `quorum` when `replication_factor >= 3`, else `leader`
    /// (the only sensible value for RF<3 - replication itself is M2 scope,
    /// but the default is decided here so a topic created in M1 already
    /// carries the right value for when M2 wires ack-gating).
    pub fn default_for_rf(replication_factor: u32) -> Self {
        if replication_factor >= 3 {
            Acks::Quorum
        } else {
            Acks::Leader
        }
    }
}

/// What a publish needs beyond its `acks` level before it is reported as a
/// success (owner decision R3, 17.12.2026, after review finding B4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AckGuarantee {
    /// Success only once a majority of EVERY replica the topic is configured
    /// with holds the record (the larger of its replication factor and its
    /// partition's replica set), never fewer because the in-sync set shrank.
    /// With one of two nodes down a write is refused as retryable ("not
    /// enough replicas"); three nodes keep writing with one down. Nothing
    /// acknowledged is lost when the nodes reconnect after a network split.
    /// The default of every topic, dead-letter topics included.
    #[default]
    Majority,
    /// The earlier availability rule: the in-sync set as it stands decides,
    /// and at two replicas a lone leader may acknowledge. A write
    /// acknowledged that way is lost if the other node took the partition
    /// over meanwhile and the two reconnect. Chosen per topic, deliberately.
    Available,
}

impl AckGuarantee {
    pub fn as_str(self) -> &'static str {
        match self {
            AckGuarantee::Majority => "majority",
            AckGuarantee::Available => "available",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "majority" => Some(AckGuarantee::Majority),
            "available" => Some(AckGuarantee::Available),
            _ => None,
        }
    }
}

/// Everything a publish's success depends on for one topic: its `acks`
/// level, its `AckGuarantee` and the replication factor it is configured
/// with (`TopicConfig::write_rule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteRule {
    pub acks: Acks,
    pub guarantee: AckGuarantee,
    pub configured_rf: u32,
}

impl WriteRule {
    /// `acks` alone, under the earlier availability rule: what a caller that
    /// knows nothing of the guarantee asks for.
    pub fn available(acks: Acks) -> Self {
        Self {
            acks,
            guarantee: AckGuarantee::Available,
            configured_rf: 0,
        }
    }

    /// The copies a publish needs whatever its `acks` level, for a partition
    /// whose replica set has `replicas` members: under `Majority` a majority
    /// of the larger of that set and the configured replication factor (a
    /// set placed short of it counts at its configured size), `0` under
    /// `Available`.
    pub fn copies_floor(&self, replicas: usize) -> u32 {
        match self.guarantee {
            AckGuarantee::Available => 0,
            AckGuarantee::Majority => {
                let configured = replicas.max(self.configured_rf as usize).max(1);
                (configured / 2 + 1) as u32
            }
        }
    }

    /// The in-sync copies a leader of a partition holding all
    /// `configured_rf` copies needs before it admits a write: what its `acks`
    /// level asks (`acks=quorum` a majority at every RF, the other levels
    /// the copies a leader may act with, `availability_quorum`), never fewer
    /// than `copies_floor`. The admission of a write makes the same count
    /// (`ReplicationManager::preflight_rule`). A node with no mesh holds one
    /// copy, so it refuses a write that needs two or more.
    pub fn copies_required(&self) -> u32 {
        let rf = self.configured_rf.max(1) as usize;
        let acks = match self.acks {
            Acks::Quorum => election::min_isr_required(rf),
            Acks::Leader | Acks::All => election::availability_quorum(rf),
        };
        (acks as u32).max(self.copies_floor(rf))
    }
}

/// Shortest/longest `ms` accepted by `DurabilityPolicy::FsyncInterval`
/// (owner decision B): the writer thread
/// fsyncs at most once per interval and an ACK returns after the write
/// lands, not after that fsync, so an interval longer than ~1s would widen
/// the crash-loss window past what "durable-ish" should mean, while `0`
/// would just be `FsyncBatch` under a different name.
pub const MIN_FSYNC_INTERVAL_MS: u32 = 1;
pub const MAX_FSYNC_INTERVAL_MS: u32 = 1_000;

/// Interval `DurabilityClass::Standard` resolves to in Prod/Test (owner
/// decision B) - also what every DLQ topic resolves to in Test/Prod, since
/// `dlq.rs::dlq_topic_options` pins every DLQ to this same `Standard` class
/// regardless of its source topic's own class (see that function's doc for
/// why).
pub const STANDARD_FSYNC_INTERVAL_MS: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurabilityPolicy {
    Os,
    FsyncBatch,
    /// macOS `F_FULLFSYNC`: measured cost is approximately equal to
    /// `FsyncBatch`'s `sync_data` on Apple Silicon, so this is the
    /// `DurabilityClass::Critical` policy in every environment.
    FsyncBatchFull,
    /// Writer thread fsyncs at most once per `ms` (`tentaflow_bus::
    /// Durability::FsyncInterval`, see `to_engine`) instead of after every
    /// group - an ACK still returns as soon as the write itself lands, not
    /// after that fsync. Owner decision B's `DurabilityClass::Standard`
    /// policy in Prod/Test (`STANDARD_FSYNC_INTERVAL_MS` = 50) and the
    /// fixed policy every DLQ topic gets (`dlq.rs`). Wire form
    /// `fsync_interval:<ms>`; `ms` is range-checked against
    /// `MIN_FSYNC_INTERVAL_MS..=MAX_FSYNC_INTERVAL_MS` by `validate_ranges`.
    FsyncInterval {
        ms: u32,
    },
}

impl DurabilityPolicy {
    /// Wire/DB string form. Owned `String` (not `&'static str`) because
    /// `FsyncInterval`'s `ms` is dynamic - every other variant still
    /// allocates nothing but a fixed literal.
    pub fn to_wire_string(self) -> String {
        match self {
            DurabilityPolicy::Os => "os".to_string(),
            DurabilityPolicy::FsyncBatch => "fsync_batch".to_string(),
            DurabilityPolicy::FsyncBatchFull => "fsync_batch_full".to_string(),
            DurabilityPolicy::FsyncInterval { ms } => format!("fsync_interval:{ms}"),
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "os" => Some(DurabilityPolicy::Os),
            "fsync_batch" => Some(DurabilityPolicy::FsyncBatch),
            "fsync_batch_full" => Some(DurabilityPolicy::FsyncBatchFull),
            _ => s
                .strip_prefix("fsync_interval:")
                .and_then(|ms| ms.parse::<u32>().ok())
                .map(|ms| DurabilityPolicy::FsyncInterval { ms }),
        }
    }
    pub fn to_engine(self) -> tentaflow_bus::Durability {
        match self {
            DurabilityPolicy::Os => tentaflow_bus::Durability::Os,
            DurabilityPolicy::FsyncBatch => tentaflow_bus::Durability::FsyncBatch,
            DurabilityPolicy::FsyncBatchFull => tentaflow_bus::Durability::FsyncBatchFull,
            DurabilityPolicy::FsyncInterval { ms } => tentaflow_bus::Durability::FsyncInterval(
                std::time::Duration::from_millis(ms as u64),
            ),
        }
    }
}

/// Coarse, environment-independent durability tier a topic asks for
/// (owner decision B). `TopicOptions::durability_class` is the friendly
/// knob most callers should set; `TopicOptions::durability` remains the
/// advanced escape hatch and, when both are given, wins outright (see
/// `TopicConfig::from_options`/`apply_options`) - a caller who names an
/// exact policy presumably means it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurabilityClass {
    /// Interval fsync (Prod/Test) or OS-flush (Dev) - the default.
    Standard,
    /// The strongest policy this node can offer in every environment
    /// (`FsyncBatchFull`), for topics whose data cannot tolerate the
    /// `FsyncInterval` crash-loss window at all.
    Critical,
}

impl DurabilityClass {
    pub fn as_str(self) -> &'static str {
        match self {
            DurabilityClass::Standard => "standard",
            DurabilityClass::Critical => "critical",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "standard" => Some(DurabilityClass::Standard),
            "critical" => Some(DurabilityClass::Critical),
            _ => None,
        }
    }
    /// Owner decision B's resolution table:
    ///
    /// | environment  | Standard                          | Critical         |
    /// |--------------|------------------------------------|-------------------|
    /// | Dev          | `Os`                                | `FsyncBatchFull`  |
    /// | Test / Prod  | `FsyncInterval{ms:50}`              | `FsyncBatchFull`  |
    pub fn resolve(self, env: NodeEnvironment) -> DurabilityPolicy {
        match (env, self) {
            (NodeEnvironment::Dev, DurabilityClass::Standard) => DurabilityPolicy::Os,
            (NodeEnvironment::Dev, DurabilityClass::Critical) => DurabilityPolicy::FsyncBatchFull,
            (NodeEnvironment::Test | NodeEnvironment::Prod, DurabilityClass::Standard) => {
                DurabilityPolicy::FsyncInterval {
                    ms: STANDARD_FSYNC_INTERVAL_MS,
                }
            }
            (NodeEnvironment::Test | NodeEnvironment::Prod, DurabilityClass::Critical) => {
                DurabilityPolicy::FsyncBatchFull
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionPolicy {
    Lz4,
    None,
}

impl CompressionPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            CompressionPolicy::Lz4 => "lz4",
            CompressionPolicy::None => "none",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "lz4" => Some(CompressionPolicy::Lz4),
            "none" => Some(CompressionPolicy::None),
            _ => None,
        }
    }
}

/// Full per-topic configuration (PLAN §7.1's table, one field each). `name`
/// and `org_id` are immutable after creation; everything else can be
/// changed via `update_topic` (partitions may only increase - enforced by
/// `TopicConfig::apply_options`).
#[derive(Debug, Clone)]
pub struct TopicConfig {
    /// plan-app-platform §1.4/W3: the TentaBus instance this topic belongs
    /// to. See `db::repository::DbBusTopic::instance_id`'s doc for the
    /// type-choice rationale (`String` here too, matching every other id on
    /// this struct - `BusInstanceId::parse` is the trust boundary at the
    /// dispatch layer, not this config type).
    pub instance_id: String,
    pub name: String,
    pub org_id: String,
    pub partitions: u32,
    pub retention_ms: i64,
    pub retention_bytes_per_partition: i64,
    /// Always `Delete` for a topic created or changed through this module:
    /// `create_topic`/`update_topic` refuse `compact`
    /// (`reject_cleanup_compact`, decision C9) and migration v167 rewrote
    /// stored `compact` rows to `delete`. `retention.rs` deletes whole sealed
    /// segments whatever this value says; per-key compaction is left to M5.
    pub cleanup_policy: CleanupPolicy,
    /// No `create_topic`/`update_topic` call can SET this to
    /// `FireAndForget`: both reject the value outright (see
    /// `reject_fire_and_forget` for why the mode is refused rather than
    /// silently ignored). It can still READ back as `FireAndForget` on a
    /// row persisted before that rejection existed - `delivery: None` means
    /// "leave unchanged", so an update touching any other field keeps the
    /// stored value, and only an update that re-sends `fire_and_forget` is
    /// rejected. Nothing on the publish or consume path reads this field:
    /// it is persisted config for a tier the broker does not serve yet, and
    /// such a topic is served at-least-once like every other one.
    pub delivery: DeliveryMode,
    /// CEL expression selecting the per-record idempotency key (PLAN §3.1
    /// layer 2). `create_topic`/`update_topic` accept it once its syntax
    /// parses (`reject_idempotency_key` checks the syntax only), and
    /// `publish` evaluates it against every record
    /// (`bus::compute_idempotency_dedup_key`): a string or number result is
    /// the record's dedup key for `dedup_window_ms`; anything else refuses
    /// the record with `BusServiceError::DedupKeyRequired`.
    pub idempotency_key: Option<String>,
    pub dedup_window_ms: i64,
    pub max_delivery_attempts: u32,
    pub retry_backoff_ms: u32,
    /// F3 (SUM/tentabus/PLAN-F3.md §3): the SUBJECT NAME of a registered
    /// `bus::schema_registry` entry. `Some(non-empty)` after `create_topic`/
    /// `update_topic` only when `apply_schema_binding_guard` accepted it -
    /// subject must exist, not be deprecated when newly bound, and its type must match this
    /// topic's resolved `PayloadFormat`. `Some("")`/`None` means "no schema
    /// bound"; a call that clears it also forces `validation` to `Off` (see
    /// `apply_schema_binding_guard`'s doc). Pre-F3 rows may carry arbitrary
    /// free text here (validation was never wired, so nothing ever checked
    /// it) - the guard only fires on a call that EXPLICITLY touches
    /// `schema_id`/`validation`, so such a row is left alone by an unrelated
    /// update (legacy tolerance, PLAN-F3 §3 rule 5).
    pub schema_id: Option<String>,
    /// F3: `warn`/`dlq` gate `BusService::publish` on the bound
    /// `schema_id` subject's compiled validator (`bus::schema_registry`,
    /// `publish`'s schema-validation block). `Off` (the default, and every
    /// pre-F3 row's value) is not evaluated at all - zero cost beyond the
    /// enum comparison (`apply_schema_binding_guard` checks that a bound
    /// subject exists before a non-`Off` mode is accepted).
    pub validation: ValidationMode,
    pub content_type: String,
    /// PLAN §7.1 default is `min(3, healthy nodes in the same environment)`
    /// - meaningless in M1, which has no mesh/replication at all (M2
    /// scope). `from_options` defaults this to a hard `1` instead: M2 must
    /// treat that as the correct floor for a single-node deployment and
    /// wire the real `min(3, healthy nodes)` logic in ADDITION to it, not
    /// "fix" this back down to 1 thinking it was a placeholder bug.
    pub replication_factor: u32,
    /// Read starting M2's replication (`acks` gates when `high_watermark`
    /// advances past a leader-only append, PLAN §4.2) - M1 has no
    /// replication at all, so every batch's `high_watermark` already equals
    /// `log_end_offset` regardless of this value.
    pub acks: Acks,
    /// R3: what a publish needs beyond `acks` (`AckGuarantee`).
    pub ack_guarantee: AckGuarantee,
    pub durability: DurabilityPolicy,
    /// `Some(class)` when `durability` was last set by resolving that class
    /// (`DurabilityClass::resolve`) IN THIS PROCESS; `None` when
    /// `durability` is an explicit override that bypassed class resolution
    /// entirely. Read via `durability_class()`/`durability_explicit()`
    /// below - those two accessors are what every caller outside this
    /// struct's own `from_options`/`apply_options` should use, not this
    /// field directly.
    ///
    /// PERSISTED, as the nullable `bus_topics.durability_class` column
    /// (folded into the `BUS_TOPICS` DDL by plan-app-platform §1.4/W3 -
    /// the separate v143 ALTER step is gone, the column is not). It has to
    /// be: `durability_explicit()` below is exactly `is_none()`, and the
    /// derivation table only maps a class TO a policy, never back. Drop the
    /// column and every row read after a restart - or materialized from
    /// another node's write - claims to be an explicit admin override.
    pub durability_class: Option<DurabilityClass>,
    pub max_inline_bytes: usize,
    pub compression: CompressionPolicy,
    /// Z12 fencing (PLAN §4.4 item 1, task item 3): stamped at creation from
    /// `services::environment::get_node_environment`. M1 only carries the
    /// stamp; replication fencing that actually enforces it is M2.
    pub environment: NodeEnvironment,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Which incarnation of this name the config belongs to
    /// (`DbBusTopic::generation`): stamped by `from_options` at creation,
    /// never changed by an update. Every placement of the topic carries it
    /// (`PartitionAssignment::topic_generation`), and so does the local log
    /// directory (`BusService::ensure_topic_incarnation`).
    pub generation: u64,
    /// Free text shown under the topic's name; empty when none was given.
    pub description: String,
    /// Who created this incarnation (`DbBusTopic::created_by`); `None` for a
    /// topic created before its author was recorded.
    pub created_by: Option<String>,
}

/// Partial overrides for `create_topic`/`update_topic`; unset fields fall
/// back to PLAN §7.1 defaults on create, or are left unchanged on update.
#[derive(Debug, Clone, Default)]
pub struct TopicOptions {
    pub partitions: Option<u32>,
    pub retention_ms: Option<i64>,
    pub retention_bytes_per_partition: Option<i64>,
    pub cleanup_policy: Option<CleanupPolicy>,
    pub delivery: Option<DeliveryMode>,
    pub idempotency_key: Option<String>,
    pub dedup_window_ms: Option<i64>,
    pub max_delivery_attempts: Option<u32>,
    pub retry_backoff_ms: Option<u32>,
    pub schema_id: Option<String>,
    pub validation: Option<ValidationMode>,
    pub content_type: Option<String>,
    pub replication_factor: Option<u32>,
    pub acks: Option<Acks>,
    /// R3: `None` keeps the stored value on update, `Majority` on create.
    pub ack_guarantee: Option<AckGuarantee>,
    /// Advanced override: an explicit policy always wins over
    /// `durability_class` below when both are set (owner decision B).
    pub durability: Option<DurabilityPolicy>,
    /// Friendly durability tier; resolved to a concrete `DurabilityPolicy`
    /// per `DurabilityClass::resolve` when `durability` itself is unset.
    /// Defaults to `Standard` (owner decision B).
    pub durability_class: Option<DurabilityClass>,
    /// Wire sentinel `durability: "auto"` (`dispatch/bus.rs`'s
    /// `topic_options_from_wire` - never itself a valid `DurabilityPolicy`
    /// string, so it is stripped out of `durability` above and turned into
    /// this flag instead). On `update_topic`, clears whatever explicit
    /// override is currently stored and resolves the policy from
    /// `durability_class` above (if also given in the SAME call) or
    /// otherwise from this topic's current EFFECTIVE class
    /// (`TopicConfig::durability_class()` - stored if present, else
    /// derived). A no-op on `create_topic`: a brand-new topic has no prior
    /// explicit override to clear, so it behaves exactly like leaving both
    /// `durability`/`durability_class` unset (falls through to the
    /// `Standard` default). Distinct from leaving every durability field
    /// unset, which is a true no-op update - this is the caller
    /// explicitly asking "stop overriding, go back to whatever my class
    /// says", which needs its own signal since `Option::None` already
    /// means "leave unchanged" everywhere else in this struct.
    pub durability_reset_to_class: bool,
    pub max_inline_bytes: Option<usize>,
    pub compression: Option<CompressionPolicy>,
    /// `Some("")` clears the description on update.
    pub description: Option<String>,
    /// The creating caller, stamped by `BusService` from its call context -
    /// never taken from a client. Read only on create: an update never
    /// changes who created the topic.
    pub created_by: Option<String>,
}

impl TopicConfig {
    fn from_options(
        instance_id: &str,
        org_id: &str,
        name: &str,
        opts: TopicOptions,
        environment: NodeEnvironment,
        now_ms: i64,
    ) -> Result<Self, BusServiceError> {
        let partitions = opts.partitions.unwrap_or(DEFAULT_PARTITIONS);
        if !(MIN_PARTITIONS..=MAX_PARTITIONS).contains(&partitions) {
            return Err(BusServiceError::InvalidTopicConfig {
                reason: format!(
                    "partitions must be {MIN_PARTITIONS}-{MAX_PARTITIONS}, got {partitions}"
                ),
            });
        }
        let replication_factor = opts
            .replication_factor
            .unwrap_or(1)
            .clamp(1, MAX_REPLICATION_FACTOR);
        // Owner decision B: an explicit `durability` always wins (and, v143,
        // leaves `durability_class` unset - no class was resolved to reach
        // it); otherwise resolve `durability_class` (defaulting to
        // `Standard`) against `environment` via `DurabilityClass::resolve`'s
        // table and persist which class produced it.
        let (durability, durability_class) = match opts.durability {
            Some(policy) => (policy, None),
            None => {
                let class = opts.durability_class.unwrap_or(DurabilityClass::Standard);
                (class.resolve(environment), Some(class))
            }
        };
        let cfg = Self {
            instance_id: instance_id.to_string(),
            name: name.to_string(),
            org_id: org_id.to_string(),
            partitions,
            retention_ms: opts.retention_ms.unwrap_or(DEFAULT_RETENTION_MS),
            retention_bytes_per_partition: opts
                .retention_bytes_per_partition
                .unwrap_or(DEFAULT_RETENTION_BYTES_PER_PARTITION),
            cleanup_policy: opts.cleanup_policy.unwrap_or(CleanupPolicy::Delete),
            delivery: opts.delivery.unwrap_or(DeliveryMode::AtLeastOnce),
            idempotency_key: opts.idempotency_key.filter(|e| !e.is_empty()),
            dedup_window_ms: opts.dedup_window_ms.unwrap_or(DEFAULT_DEDUP_WINDOW_MS),
            max_delivery_attempts: opts
                .max_delivery_attempts
                .unwrap_or(DEFAULT_MAX_DELIVERY_ATTEMPTS),
            retry_backoff_ms: opts.retry_backoff_ms.unwrap_or(DEFAULT_RETRY_BACKOFF_MS),
            schema_id: opts.schema_id,
            validation: opts.validation.unwrap_or(ValidationMode::Off),
            content_type: opts
                .content_type
                .unwrap_or_else(|| DEFAULT_CONTENT_TYPE.to_string()),
            replication_factor,
            acks: opts
                .acks
                .unwrap_or(Acks::default_for_rf(replication_factor)),
            ack_guarantee: opts.ack_guarantee.unwrap_or_default(),
            durability,
            durability_class,
            max_inline_bytes: opts.max_inline_bytes.unwrap_or(DEFAULT_MAX_INLINE_BYTES),
            compression: opts.compression.unwrap_or(CompressionPolicy::Lz4),
            environment,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            // The creator's HLC is past every delete it has observed, so an
            // incarnation created after a delete always sorts after it.
            generation: repository::bus_topic_generation_at(&crate::sync::runtime::core_hlc_now()),
            description: opts.description.unwrap_or_default(),
            created_by: opts.created_by,
        };
        validate_ranges(&cfg)?;
        validate_description(&cfg.description)?;
        Ok(cfg)
    }

    /// Applies an update, enforcing PLAN §7.1's "partitions may grow, never
    /// shrink" rule (increasing partition count changes the topic's
    /// distribution but not its identity; shrinking would strand keys
    /// already routed to the removed partitions).
    fn apply_options(&mut self, opts: TopicOptions) -> Result<(), BusServiceError> {
        if let Some(p) = opts.partitions {
            if p < self.partitions {
                return Err(BusServiceError::InvalidTopicConfig {
                    reason: format!(
                        "partitions can only increase (current {}, requested {p})",
                        self.partitions
                    ),
                });
            }
            if p > MAX_PARTITIONS {
                return Err(BusServiceError::InvalidTopicConfig {
                    reason: format!("partitions must be <= {MAX_PARTITIONS}, got {p}"),
                });
            }
            self.partitions = p;
        }
        if let Some(v) = opts.retention_ms {
            self.retention_ms = v;
        }
        if let Some(v) = opts.retention_bytes_per_partition {
            self.retention_bytes_per_partition = v;
        }
        if let Some(v) = opts.cleanup_policy {
            self.cleanup_policy = v;
        }
        if let Some(v) = opts.delivery {
            self.delivery = v;
        }
        if opts.idempotency_key.is_some() {
            self.idempotency_key = opts.idempotency_key.filter(|e| !e.is_empty());
        }
        if let Some(v) = opts.dedup_window_ms {
            self.dedup_window_ms = v;
        }
        if let Some(v) = opts.max_delivery_attempts {
            self.max_delivery_attempts = v;
        }
        if let Some(v) = opts.retry_backoff_ms {
            self.retry_backoff_ms = v;
        }
        if opts.schema_id.is_some() {
            self.schema_id = opts.schema_id;
        }
        if let Some(v) = opts.validation {
            self.validation = v;
        }
        if let Some(v) = opts.content_type {
            self.content_type = v;
        }
        if let Some(v) = opts.replication_factor {
            self.replication_factor = v.clamp(1, MAX_REPLICATION_FACTOR);
        }
        if let Some(v) = opts.ack_guarantee {
            self.ack_guarantee = v;
        }
        if let Some(v) = opts.acks {
            self.acks = v;
        }
        // Owner decision B (v143): an explicit `durability` wins outright
        // and clears the stored class - this update is no longer
        // class-derived. Otherwise, EITHER a `durability_class` given in
        // the SAME call OR the `durability_reset_to_class` wire sentinel
        // (`durability: "auto"`) resolves against this topic's own
        // `environment` and replaces the current policy: an update that
        // only names a class (or explicitly asks to go back to one) is
        // meant to move the topic to whatever that class currently
        // resolves to, not leave a stale explicit policy from an earlier
        // update in place. When only the reset sentinel is given (no class
        // in this same call), the EFFECTIVE class already in force
        // (`durability_class()` - stored if present, else derived from the
        // current policy family) is what gets re-resolved and persisted.
        if let Some(v) = opts.durability {
            self.durability = v;
            self.durability_class = None;
        } else if opts.durability_class.is_some() || opts.durability_reset_to_class {
            let class = opts
                .durability_class
                .unwrap_or_else(|| self.durability_class());
            self.durability = class.resolve(self.environment);
            self.durability_class = Some(class);
        }
        if let Some(v) = opts.max_inline_bytes {
            self.max_inline_bytes = v;
        }
        if let Some(v) = opts.compression {
            self.compression = v;
        }
        // Checked only when this update changes it: a description stored by
        // another build is this build's to show, not a reason to refuse an
        // unrelated change of the topic.
        if let Some(v) = opts.description {
            if v != self.description {
                validate_description(&v)?;
                self.description = v;
            }
        }
        validate_ranges(self)?;
        Ok(())
    }

    /// Coarse durability class this topic's `durability` currently reflects
    /// (owner decision B). Returns the in-process `durability_class` field
    /// when this `TopicConfig` still carries it (freshly built by
    /// `from_options`/`apply_options` in this same process - see that
    /// field's doc for why it is never persisted); for any row reloaded
    /// from storage, or a genuine explicit override, it falls back to
    /// policy-family derivation: `Os`/`FsyncInterval` map to `Standard`,
    /// `FsyncBatch`/`FsyncBatchFull` map to `Critical`. `FsyncBatch` itself
    /// is never produced by `DurabilityClass::resolve` (only the advanced
    /// `TopicOptions::durability` override can select it), but it shares
    /// `FsyncBatchFull`'s "stronger than the Standard default" intent, so it
    /// is grouped with `Critical` in that fallback too. Use
    /// `durability_explicit()` to tell whether THIS particular value came
    /// from an in-process class resolution at all (i.e. whether an
    /// "(explicit policy)" UI label would be honest) rather than
    /// re-deriving that from this method's return value, which cannot
    /// distinguish "stored Standard" from "derived Standard".
    pub fn durability_class(&self) -> DurabilityClass {
        let derived = match self.durability {
            DurabilityPolicy::Os | DurabilityPolicy::FsyncInterval { .. } => {
                DurabilityClass::Standard
            }
            DurabilityPolicy::FsyncBatch | DurabilityPolicy::FsyncBatchFull => {
                DurabilityClass::Critical
            }
        };
        self.durability_class.unwrap_or(derived)
    }

    /// `true` iff `durability` is an explicit override - i.e. this
    /// in-process `TopicConfig` carries no class (`durability_class` field
    /// is `None`). Always `true` for a `TopicConfig` reloaded from storage
    /// (that field's doc explains why it is never persisted), whether or
    /// not the row was originally class-derived.
    pub fn durability_explicit(&self) -> bool {
        self.durability_class.is_none()
    }

    /// What a publish to this topic needs (`WriteRule`).
    pub fn write_rule(&self) -> WriteRule {
        WriteRule {
            acks: self.acks,
            guarantee: self.ack_guarantee,
            configured_rf: self.replication_factor,
        }
    }
}

impl From<&TopicConfig> for DbBusTopic {
    fn from(c: &TopicConfig) -> Self {
        DbBusTopic {
            instance_id: c.instance_id.clone(),
            org_id: c.org_id.clone(),
            name: c.name.clone(),
            partitions: c.partitions,
            retention_ms: c.retention_ms,
            retention_bytes: c.retention_bytes_per_partition,
            cleanup_policy: c.cleanup_policy.as_str().to_string(),
            delivery: c.delivery.as_str().to_string(),
            idempotency_key: c.idempotency_key.clone(),
            dedup_window_ms: c.dedup_window_ms,
            max_delivery_attempts: c.max_delivery_attempts,
            retry_backoff_ms: c.retry_backoff_ms,
            schema_id: c.schema_id.clone(),
            validation: c.validation.as_str().to_string(),
            content_type: c.content_type.clone(),
            replication_factor: c.replication_factor,
            acks: c.acks.as_str().to_string(),
            ack_guarantee: Some(c.ack_guarantee.as_str().to_string()),
            durability: c.durability.to_wire_string(),
            max_inline_bytes: c.max_inline_bytes as i64,
            compression: c.compression.as_str().to_string(),
            environment: c.environment.as_str().to_string(),
            created_at_ms: c.created_at_ms,
            updated_at_ms: c.updated_at_ms,
            durability_class: c.durability_class.map(|k| k.as_str().to_string()),
            generation: c.generation,
            description: Some(c.description.clone()),
            created_by: c.created_by.clone(),
        }
    }
}

impl TryFrom<DbBusTopic> for TopicConfig {
    type Error = BusServiceError;

    fn try_from(row: DbBusTopic) -> Result<Self, Self::Error> {
        let bad = |field: &'static str, value: &str| BusServiceError::CorruptTopicRow {
            name: row.name.clone(),
            field,
            value: value.to_string(),
        };
        let ack_guarantee = row
            .ack_guarantee
            .as_deref()
            .map(|s| AckGuarantee::parse(s).ok_or_else(|| bad("ack_guarantee", s)))
            .transpose()?
            .unwrap_or_default();
        // R3: a dead-letter topic acknowledges a write only on a majority of
        // its copies, whatever its row says: a row weakened before
        // `update_topic` refused that is not followed.
        let ack_guarantee = if row.name.starts_with(crate::bus::dlq::DLQ_TOPIC_PREFIX) {
            AckGuarantee::Majority
        } else {
            ack_guarantee
        };
        Ok(TopicConfig {
            instance_id: row.instance_id,
            name: row.name.clone(),
            org_id: row.org_id,
            partitions: row.partitions,
            retention_ms: row.retention_ms,
            retention_bytes_per_partition: row.retention_bytes,
            cleanup_policy: CleanupPolicy::parse(&row.cleanup_policy)
                .ok_or_else(|| bad("cleanup_policy", &row.cleanup_policy))?,
            delivery: DeliveryMode::parse(&row.delivery)
                .ok_or_else(|| bad("delivery", &row.delivery))?,
            idempotency_key: row.idempotency_key,
            dedup_window_ms: row.dedup_window_ms,
            max_delivery_attempts: row.max_delivery_attempts,
            retry_backoff_ms: row.retry_backoff_ms,
            schema_id: row.schema_id,
            validation: ValidationMode::parse(&row.validation)
                .ok_or_else(|| bad("validation", &row.validation))?,
            content_type: row.content_type,
            replication_factor: row.replication_factor,
            acks: Acks::parse(&row.acks).ok_or_else(|| bad("acks", &row.acks))?,
            ack_guarantee,
            durability: DurabilityPolicy::parse(&row.durability)
                .ok_or_else(|| bad("durability", &row.durability))?,
            // NULL in the row means `durability` was an explicit override;
            // a value means it was derived from that class. An unparseable
            // string is a corrupt row like any other column's, not a silent
            // fall back to "explicit".
            durability_class: row
                .durability_class
                .as_deref()
                .map(|s| DurabilityClass::parse(s).ok_or_else(|| bad("durability_class", s)))
                .transpose()?,
            max_inline_bytes: row.max_inline_bytes.max(0) as usize,
            compression: CompressionPolicy::parse(&row.compression)
                .ok_or_else(|| bad("compression", &row.compression))?,
            environment: NodeEnvironment::parse(&row.environment)
                .ok_or_else(|| bad("environment", &row.environment))?,
            created_at_ms: row.created_at_ms,
            updated_at_ms: row.updated_at_ms,
            generation: row.generation,
            description: row.description.unwrap_or_default(),
            created_by: row.created_by,
        })
    }
}

// ---- On-disk layout (PLAN §2.2) ----------------------------------------

/// `<bus_dir>/<org_id>/<topic>/`
pub fn topic_dir(bus_dir: &std::path::Path, org_id: &str, topic: &str) -> std::path::PathBuf {
    bus_dir.join(org_id).join(topic)
}

/// `<bus_dir>/<org_id>/<topic>/pNNNN/`
pub fn partition_dir(
    bus_dir: &std::path::Path,
    org_id: &str,
    topic: &str,
    partition: u32,
) -> std::path::PathBuf {
    topic_dir(bus_dir, org_id, topic).join(format!("p{partition:04}"))
}

/// `true` for a topic the broker keeps for itself: `__bus.bridge-status` and the
/// dead letter queues (`__dlq.*`). The console neither counts nor shows one as a
/// topic of the organization. Leader balancing asks it of the topic a dead letter
/// queue belongs to, so there only `__bus.bridge-status` stays where it was made.
pub fn is_internal(topic: &str) -> bool {
    topic.starts_with("__")
}

/// What the log directory of an organization holds on this node.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgLogOnDisk {
    pub topics: std::collections::BTreeSet<String>,
    /// Partitions of the topics of the organization: those of a topic the
    /// broker keeps for itself (`is_internal`) are not counted, their bytes are.
    pub partitions: u32,
    /// Length of the segment files.
    pub bytes: u64,
    /// Something there could not be read: it holds at least what is counted.
    pub at_least: bool,
}

/// Read from the files, without opening a partition: the rows say how many
/// partitions a topic has, not how many have a copy on this node, and a
/// partition opened only to be measured would lock out a producer for a moment.
pub fn org_log_on_disk(bus_dir: &std::path::Path, org_id: &str) -> OrgLogOnDisk {
    let unread = std::cell::Cell::new(false);
    // What is not there (any more) holds nothing; what cannot be read is unknown.
    let known = |found: std::io::Result<std::fs::Metadata>| match found {
        Ok(found) => Some(found),
        Err(e) => {
            unread.set(unread.get() || e.kind() != std::io::ErrorKind::NotFound);
            None
        }
    };
    let entries = |path: &std::path::Path| {
        let mut found = Vec::new();
        let listed = std::fs::read_dir(path).and_then(|entries| {
            for entry in entries {
                found.push(entry?);
            }
            Ok(())
        });
        if listed.is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound) {
            unread.set(true);
        }
        found
    };
    let directories = |path: &std::path::Path| {
        entries(path)
            .into_iter()
            .filter(|entry| known(entry.metadata()).is_some_and(|found| found.is_dir()))
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
            .collect::<Vec<_>>()
    };
    let mut held = OrgLogOnDisk::default();
    for (topic, topic_path) in directories(&bus_dir.join(org_id)) {
        for (name, path) in directories(&topic_path) {
            let is_partition = name
                .strip_prefix('p')
                .is_some_and(|n| n.parse::<u32>().is_ok());
            if !is_partition {
                continue;
            }
            if !is_internal(&topic) {
                held.partitions += 1;
            }
            held.bytes += entries(&path)
                .into_iter()
                .filter(|file| file.path().extension().is_some_and(|ext| ext == "log"))
                .filter_map(|file| known(file.metadata()))
                .map(|found| found.len())
                .sum::<u64>();
        }
        held.topics.insert(topic);
    }
    held.at_least = unread.get();
    held
}

// ---- SUM/tentabus/PLAN-F3.md §3: schema binding guards -----------------

/// Fires ONLY when this call explicitly sets `schema_id` or `validation`
/// (`schema_id_touched`/`validation_touched` - i.e. `TopicOptions.schema_id`/
/// `.validation` was `Some(_)`), matching PLAN-F3 §3 rule 5's legacy
/// tolerance: an update that leaves both untouched - including every pre-F3
/// row carrying free-text `schema_id` with `validation=off` - is completely
/// unaffected, no lookup, no cost.
///
/// `old_schema_id` is the topic's `schema_id` BEFORE this call's options
/// were merged into `cfg` - `None` for `create_topic` (no prior row).
///
/// Rules enforced once triggered (PLAN-F3 §3 rules 1-3; rule 4, the
/// content_type-while-bound guard, is unconditional and lives directly in
/// `update_topic` next to the pre-existing field-policy content_type guard
/// it mirrors - it is not gated by "touched" at all, same as that one):
///   1. An explicit non-empty `schema_id` must name a subject that exists
///      for this org (and, when the binding CHANGES, is not deprecated -
///      owner decision 23.09: a deprecated subject cannot be chosen anew,
///      while a topic already bound to it keeps it, validation mode edits
///      included) - but ONLY when the binding is
///      actually CHANGING (`cfg.schema_id` after merge differs from
///      `old_schema_id`) or enforcement is actually being requested
///      (`cfg.validation != Off`). A UI that always echoes back the
///      currently-selected `validation` value on every unrelated edit
///      (e.g. a retention change) must not turn "schema_id unchanged,
///      validation staying Off" into a hard failure just because a pre-F3
///      topic's free-text `schema_id` was never a registered subject -
///      that combination is exactly the legacy tolerance this guard exists
///      to preserve, and it can only be told apart from a real re-binding
///      by comparing against the OLD value, not by "was the field present
///      on the wire".
///   2. The subject's `schema_type` must match this topic's resolved
///      `PayloadFormat` (`SchemaType::required_payload_format`):
///      `json_schema` only on `Json`, `xsd` only on `Xml`,
///      `hl7v2_profile` only on `Hl7V2`. `avro`/`protobuf`/`thrift` bind on
///      ANY format (they carry their own encoding).
///   3. `validation != Off` requires a bound, non-empty `schema_id` -
///      rejected otherwise. An explicit
///      clear (`schema_id: Some("")`) instead SILENTLY forces `validation`
///      back to `Off` rather than erroring, even if this same call did not
///      touch `validation` at all: leaving a stale non-`Off` value with no
///      bound subject would be a dangling, unenforceable config.
fn apply_schema_binding_guard(
    db: &DbPool,
    org_id: &str,
    cfg: &mut TopicConfig,
    schema_id_touched: bool,
    validation_touched: bool,
    old_schema_id: Option<&str>,
) -> Result<(), BusServiceError> {
    if !schema_id_touched && !validation_touched {
        return Ok(());
    }
    let effective_subject = cfg.schema_id.as_deref().filter(|s| !s.is_empty());
    let Some(subject_name) = effective_subject else {
        if schema_id_touched {
            // Explicit clear: no bound subject left, so no validation can
            // ever run against it - force, don't reject.
            cfg.validation = ValidationMode::Off;
            return Ok(());
        }
        if cfg.validation != ValidationMode::Off {
            return Err(BusServiceError::InvalidTopicConfig {
                reason: "validation cannot be enabled without a bound schema subject \
                         (set schema_id first)"
                    .to_string(),
            });
        }
        return Ok(());
    };

    // Review finding #6: a broker-internal `__`-reserved topic (in
    // practice, always `__dlq.<topic>` - nothing else auto-creates one)
    // must never carry a schema binding. `validate_user_topic_name`
    // already keeps `create_topic` from ever reaching a `__`-prefixed name,
    // but `update_topic` operates on topics that already exist, including
    // internal ones `ensure_dlq_topic` created - without this check an
    // admin could bind a schema straight onto a DLQ topic, and a
    // subsequent `dlq`-mode violation on that DLQ's OWN source topic would
    // recurse into `__dlq.__dlq.<topic>` the moment this same guard's
    // enforcement kicked in for the DLQ topic itself.
    if cfg.name.starts_with(RESERVED_PREFIX) {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: format!(
                "topic '{}' is a broker-internal reserved topic and cannot have a schema bound \
                 to it",
                cfg.name
            ),
        });
    }

    let old_subject = old_schema_id.filter(|s| !s.is_empty());
    let binding_changed = Some(subject_name) != old_subject;
    let enforcement_requested = cfg.validation != ValidationMode::Off;
    if !binding_changed && !enforcement_requested {
        // Same binding as before (or none at all pre-existed on create,
        // which is impossible here since `subject_name` is `Some`), and
        // validation stays Off - a legacy free-text `schema_id` this build
        // cannot resolve is tolerated rather than rejected.
        return Ok(());
    }

    let row = repository::bus_schema_subject_get(db, &cfg.instance_id, org_id, subject_name)?
        .ok_or_else(|| BusServiceError::InvalidTopicConfig {
            reason: format!("schema subject '{subject_name}' is not registered for this org"),
        })?;
    if binding_changed && row.deprecated_at_ms.is_some() {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: format!("schema subject '{subject_name}' is deprecated"),
        });
    }
    let schema_type =
        SchemaType::parse(&row.schema_type).ok_or_else(|| BusServiceError::InvalidTopicConfig {
            reason: format!(
                "schema subject '{subject_name}' has an unrecognized schema_type '{}'",
                row.schema_type
            ),
        })?;
    // The same reason as `field_policies::set_policy`, from the other side: a
    // rule reads fields of JSON, XML or HL7 v2, so a binary pattern bound
    // under existing rules would make every write fail and every read empty.
    if binding_changed
        && schema_type.is_binary()
        && !repository::bus_field_policy_list_for_topic(db, &cfg.instance_id, org_id, &cfg.name)?
            .is_empty()
    {
        return Err(binary_under_rules(
            schema_type.as_str(),
            subject_name,
            &cfg.name,
        ));
    }
    let format = PayloadFormat::from_content_type(&cfg.content_type);
    if let Some(required) = schema_type.required_payload_format() {
        if format != required {
            return Err(BusServiceError::InvalidTopicConfig {
                reason: format!(
                    "schema subject '{subject_name}' is {} but this topic's content_type \
                     resolves to {}",
                    schema_type.as_str(),
                    format.as_str()
                ),
            });
        }
    }
    Ok(())
}

// ---- Lifecycle (SQLite via db/repository.rs bus_topic_* functions) -----

pub fn create_topic(
    db: &DbPool,
    instance_id: &str,
    org_id: &str,
    name: &str,
    opts: TopicOptions,
    environment: NodeEnvironment,
    now_ms: i64,
) -> Result<(TopicConfig, repository::RemovedTopicRules), BusServiceError> {
    validate_user_topic_name(name)?;
    reject_idempotency_key(&opts)?;
    reject_fire_and_forget(&opts)?;
    reject_cleanup_compact(&opts)?;
    if repository::bus_topic_get(db, instance_id, org_id, name)?.is_some() {
        return Err(BusServiceError::TopicAlreadyExists {
            name: name.to_string(),
        });
    }
    let schema_id_touched = opts.schema_id.is_some();
    let validation_touched = opts.validation.is_some();
    let mut cfg = TopicConfig::from_options(instance_id, org_id, name, opts, environment, now_ms)?;
    apply_schema_binding_guard(
        db,
        org_id,
        &mut cfg,
        schema_id_touched,
        validation_touched,
        None,
    )?;
    let removed = repository::bus_topic_create(db, &DbBusTopic::from(&cfg))?;
    Ok((cfg, removed))
}

/// Internal variant for broker-owned topics (`__dlq.<topic>`), bypassing the
/// user regex but still going through the same defaulting/persistence path.
pub fn create_internal_topic(
    db: &DbPool,
    instance_id: &str,
    org_id: &str,
    name: &str,
    opts: TopicOptions,
    environment: NodeEnvironment,
    now_ms: i64,
) -> Result<TopicConfig, BusServiceError> {
    validate_internal_topic_name(name)?;
    if let Some(existing) = repository::bus_topic_get(db, instance_id, org_id, name)? {
        return TopicConfig::try_from(existing);
    }
    let cfg = TopicConfig::from_options(instance_id, org_id, name, opts, environment, now_ms)?;
    match name.strip_prefix(crate::bus::dlq::DLQ_TOPIC_PREFIX) {
        // A dead-letter topic exists only beside its source: a delivery that
        // read the source before it was deleted must not bring the DLQ back.
        Some(source) => {
            if !repository::bus_dlq_topic_create(db, &DbBusTopic::from(&cfg), source)? {
                return Err(BusServiceError::TopicNotFound {
                    name: source.to_string(),
                });
            }
        }
        None => {
            repository::bus_topic_create(db, &DbBusTopic::from(&cfg))?;
        }
    }
    Ok(cfg)
}

pub fn get_topic(
    db: &DbPool,
    instance_id: &str,
    org_id: &str,
    name: &str,
) -> Result<Option<TopicConfig>, BusServiceError> {
    match repository::bus_topic_get(db, instance_id, org_id, name)? {
        Some(row) => Ok(Some(TopicConfig::try_from(row)?)),
        None => Ok(None),
    }
}

/// The refusal to bind a binary pattern to a topic that has field policies.
fn binary_under_rules(kind: &str, subject: &str, topic: &str) -> BusServiceError {
    // `kind` is read after the statement refused, so a subject deleted in
    // between leaves it empty: the sentence then says "binary" instead.
    let kind = if kind.is_empty() { "binary" } else { kind };
    BusServiceError::InvalidTopicConfig {
        reason: format!(
            "{}: cannot bind the {kind} pattern '{subject}' to topic '{topic}' while field \
             policies exist for it; delete its field policies first",
            super::field_policies::BINARY_TOPIC_NO_POLICY,
        ),
    }
}

#[cfg(test)]
mod binary_under_rules_tests {}

pub fn update_topic(
    db: &DbPool,
    instance_id: &str,
    org_id: &str,
    name: &str,
    opts: TopicOptions,
    now_ms: i64,
) -> Result<TopicConfig, BusServiceError> {
    reject_idempotency_key(&opts)?;
    reject_fire_and_forget(&opts)?;
    reject_cleanup_compact(&opts)?;
    let row = repository::bus_topic_get(db, instance_id, org_id, name)?.ok_or_else(|| {
        BusServiceError::TopicNotFound {
            name: name.to_string(),
        }
    })?;
    let mut cfg = TopicConfig::try_from(row)?;
    let old_content_type = cfg.content_type.clone();
    let old_schema_id = cfg.schema_id.clone();
    let old_acks = cfg.acks;
    let schema_id_touched = opts.schema_id.is_some();
    let validation_touched = opts.validation.is_some();
    cfg.apply_options(opts)?;
    // R3: a dead-letter topic is made to acknowledge only on a majority of
    // its copies (`dlq::dlq_topic_options`): a dead letter is the only copy
    // left of a message its consumer gave up on. Nothing may weaken that.
    if name.starts_with(crate::bus::dlq::DLQ_TOPIC_PREFIX)
        && (cfg.ack_guarantee != AckGuarantee::Majority
            || acks_strength(cfg.acks) < acks_strength(old_acks))
    {
        return Err(BusServiceError::DlqGuaranteeFixed {
            topic: name.to_string(),
        });
    }
    // SUM/tentabus/POLITYKI-POL-FORMATY.md (F0): a field policy is
    // validated/projected against the payload format `content_type`
    // resolves to (`bus::field_policies`/`bus::payload_format`) - changing
    // it out from under an existing policy would silently start
    // interpreting the SAME policy against a different wire format
    // without anyone re-reviewing it. Reject rather than reinterpret;
    // deleting the topic's policies first is the explicit, auditable path.
    if cfg.content_type != old_content_type
        && !repository::bus_field_policy_list_for_topic(db, instance_id, org_id, name)?.is_empty()
    {
        return Err(BusServiceError::InvalidTopicConfig {
            reason: format!(
                "cannot change content_type on topic '{name}' while field policies exist \
                 for it (would silently reinterpret them against a different payload \
                 format); delete its field policies first"
            ),
        });
    }
    // SUM/tentabus/PLAN-F3.md §3 rule 4: same "reinterpret without review"
    // hazard as the field-policy guard just above, for a bound schema
    // subject instead of a field policy - a `json_schema` validator (and,
    // once F4 lands, a binary codec) is compiled/interpreted against a
    // SPECIFIC wire format. Unconditional (not gated by
    // `schema_id_touched`/`validation_touched`): unbinding the schema first
    // is the explicit, auditable path, exactly like field policies.
    // Review finding #3: this guard used to fire on ANY non-empty
    // `schema_id`, including a pre-F3 topic's free-text value that was
    // never a registered subject (nothing ever checked it - validation was
    // never wired). That made `content_type` permanently unchangeable on
    // every legacy row carrying such a string, with no way to "unbind" a
    // binding that was never real. Gate on the subject actually
    // RESOLVING - only a genuinely registered subject can be
    // "reinterpreted against a different payload format" by a content_type
    // change; an unresolved free-text string has nothing to reinterpret.
    if cfg.content_type != old_content_type {
        if let Some(subject) = cfg.schema_id.as_deref().filter(|s| !s.is_empty()) {
            if repository::bus_schema_subject_get(db, instance_id, org_id, subject)?.is_some() {
                return Err(BusServiceError::InvalidTopicConfig {
                    reason: format!(
                        "cannot change content_type on topic '{name}' while schema subject \
                         '{subject}' is bound to it; unbind the schema first"
                    ),
                });
            }
        }
    }
    // F4 B6: a field policy on a topic of Avro, Protobuf or Thrift messages is
    // written against the fields of THE pattern the topic is bound to. Moving
    // the topic to another pattern, or unbinding it, would leave the rules
    // naming fields of a pattern that no longer applies (or, unbound, reading
    // binary records as text), so it is refused until the rules are removed.
    // (A new VERSION of the same subject is not a change of binding.)
    let old_subject = old_schema_id.as_deref().filter(|s| !s.is_empty());
    let new_subject = cfg.schema_id.as_deref().filter(|s| !s.is_empty());
    if let Some(old_subject) = old_subject.filter(|old| Some(*old) != new_subject) {
        let was_binary = repository::bus_schema_subject_get(db, instance_id, org_id, old_subject)?
            .and_then(|row| SchemaType::parse(&row.schema_type))
            .is_some_and(|kind| kind.is_binary());
        if was_binary
            && !repository::bus_field_policy_list_for_topic(db, instance_id, org_id, name)?
                .is_empty()
        {
            return Err(BusServiceError::InvalidTopicConfig {
                reason: format!(
                    "cannot change the message pattern of topic '{name}' while field policies \
                     exist for it (they name fields of the pattern '{old_subject}'); delete its \
                     field policies first"
                ),
            });
        }
    }
    apply_schema_binding_guard(
        db,
        org_id,
        &mut cfg,
        schema_id_touched,
        validation_touched,
        old_schema_id.as_deref(),
    )?;
    // A read rule on a topic of binary messages is enforced on the records that
    // carry the id of the pattern version they were validated under; a topic
    // that stops validating would publish records nothing can read through
    // the rule (`field_policies::BINARY_TOPIC_READ_NEEDS_VALIDATION`).
    if validation_touched && cfg.validation == ValidationMode::Off {
        if let Some(subject) = cfg.schema_id.as_deref().filter(|s| !s.is_empty()) {
            let is_binary = repository::bus_schema_subject_get(db, instance_id, org_id, subject)?
                .and_then(|row| SchemaType::parse(&row.schema_type))
                .is_some_and(|kind| kind.is_binary());
            if is_binary
                && repository::bus_field_policy_list_for_topic(db, instance_id, org_id, name)?
                    .iter()
                    .any(|rule| rule.direction == super::field_policies::Direction::Read.as_str())
            {
                return Err(BusServiceError::InvalidTopicConfig {
                    reason: format!(
                        "{}: cannot turn validation off on topic '{name}' while a read rule \
                         exists for it; delete its read rules first",
                        super::field_policies::BINARY_TOPIC_READ_NEEDS_VALIDATION,
                    ),
                });
            }
        }
    }
    cfg.updated_at_ms = now_ms;
    // The binary-pattern-under-rules refusal is made again inside the UPDATE
    // when the pattern changes, so a rule written since the check above
    // cannot be missed.
    let rebound = cfg.schema_id.as_deref().filter(|s| !s.is_empty()).is_some()
        && cfg.schema_id != old_schema_id;
    if repository::bus_topic_update_checked(db, &DbBusTopic::from(&cfg), rebound)?
        == repository::BusTopicWrite::BinaryPatternUnderRules
    {
        let subject = cfg.schema_id.clone().unwrap_or_default();
        let kind = repository::bus_schema_subject_get(db, instance_id, org_id, &subject)?
            .map(|row| row.schema_type)
            .unwrap_or_default();
        return Err(binary_under_rules(&kind, &subject, name));
    }
    Ok(cfg)
}

/// Deletes the topic row, and that of its dead-letter topic, with their access
/// entries, data-hiding rules and placements; returns the incarnations that went
/// (`repository::bus_topic_delete`).
pub fn delete_topic(
    db: &DbPool,
    instance_id: &str,
    org_id: &str,
    name: &str,
    expected: Option<u64>,
) -> Result<Vec<repository::DeletedTopic>, BusServiceError> {
    let deleted =
        repository::bus_topic_delete(db, instance_id, org_id, name, expected).map_err(|e| {
            match e.downcast::<repository::TopicCreatedAgain>() {
                Ok(again) => BusServiceError::TopicCreatedAgain { name: again.0 },
                Err(e) => e.into(),
            }
        })?;
    if deleted.is_empty() {
        return Err(BusServiceError::TopicNotFound {
            name: name.to_string(),
        });
    }
    Ok(deleted)
}

pub fn list_topics(
    db: &DbPool,
    instance_id: &str,
    org_id: &str,
) -> Result<Vec<TopicConfig>, BusServiceError> {
    repository::bus_topic_list(db, instance_id, org_id)?
        .into_iter()
        .map(TopicConfig::try_from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_topic_name_validation_matches_plan_regex() {
        assert!(validate_user_topic_name("orders.created").is_ok());
        assert!(validate_user_topic_name("a1").is_ok());
        assert!(validate_user_topic_name("cmc-wynik.v2").is_ok());

        assert!(
            validate_user_topic_name("a").is_err(),
            "too short (needs 2+)"
        );
        assert!(validate_user_topic_name("Orders").is_err(), "uppercase");
        assert!(
            validate_user_topic_name("_orders").is_err(),
            "leading underscore"
        );
        assert!(
            validate_user_topic_name("__dlq.orders").is_err(),
            "reserved prefix"
        );
        assert!(
            validate_user_topic_name("orders_created").is_err(),
            "underscore not in charset"
        );
        assert!(validate_user_topic_name("orders created").is_err(), "space");
    }

    // ---- Owner decision B: DurabilityPolicy / DurabilityClass ---------

    #[test]
    fn durability_class_resolves_per_environment_table() {
        assert_eq!(
            DurabilityClass::Standard.resolve(NodeEnvironment::Dev),
            DurabilityPolicy::Os
        );
        assert_eq!(
            DurabilityClass::Critical.resolve(NodeEnvironment::Dev),
            DurabilityPolicy::FsyncBatchFull
        );
        for env in [NodeEnvironment::Test, NodeEnvironment::Prod] {
            assert_eq!(
                DurabilityClass::Standard.resolve(env),
                DurabilityPolicy::FsyncInterval {
                    ms: STANDARD_FSYNC_INTERVAL_MS
                },
                "env={env:?}"
            );
            assert_eq!(
                DurabilityClass::Critical.resolve(env),
                DurabilityPolicy::FsyncBatchFull,
                "env={env:?}"
            );
        }
    }

    // ---- v143: persisted `durability_class` / `durability_explicit` ----

    #[test]
    fn partition_dir_layout_matches_plan_2_2() {
        let bus_dir = std::path::Path::new("/var/tentaflow/bus");
        assert_eq!(
            partition_dir(bus_dir, "org-1", "orders.created", 3),
            std::path::PathBuf::from("/var/tentaflow/bus/org-1/orders.created/p0003")
        );
    }

    // ---- delivery=fire_and_forget fail-closed ---------

    fn delivery_test_db() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).expect("test db")
    }

    /// The rejection is a write-boundary check only. A row persisted before
    /// it must still LOAD, or every read of that topic's config would start
    /// failing (`TopicConfig::try_from`'s `bad(...)`) instead of the topic
    /// simply being served at-least-once - and an edit that does not touch
    /// `delivery` must still go through, or an operator would be locked out
    /// of a legacy topic they could edit before this change.
    #[test]
    fn a_persisted_fire_and_forget_row_still_loads_and_stays_editable() {
        let db = delivery_test_db();
        let cfg = TopicConfig::from_options(
            "tentabus-00000001",
            "org-1",
            "orders.legacy",
            TopicOptions::default(),
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("build config");
        let mut row = DbBusTopic::from(&cfg);
        row.delivery = DeliveryMode::FireAndForget.as_str().to_string();
        repository::bus_topic_create(&db, &row).expect("persist a pre-rejection row");

        let loaded = get_topic(&db, "tentabus-00000001", "org-1", "orders.legacy")
            .expect("get_topic")
            .expect("legacy row present");
        assert_eq!(loaded.delivery, DeliveryMode::FireAndForget);

        let updated = update_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders.legacy",
            TopicOptions {
                partitions: Some(cfg.partitions + 1),
                ..Default::default()
            },
            2_000,
        )
        .expect("an unrelated edit of a legacy row must still be accepted");
        assert_eq!(updated.partitions, cfg.partitions + 1);
        assert_eq!(
            updated.delivery,
            DeliveryMode::FireAndForget,
            "delivery left unset keeps whatever the row already stored"
        );
    }

    // ---- R3: the write guarantee ---------

    #[test]
    fn the_copies_floor_is_a_majority_of_the_configured_copies_under_majority_only() {
        let majority = |configured_rf| WriteRule {
            acks: Acks::Leader,
            guarantee: AckGuarantee::Majority,
            configured_rf,
        };
        assert_eq!(majority(1).copies_floor(1), 1);
        assert_eq!(majority(2).copies_floor(2), 2);
        assert_eq!(majority(3).copies_floor(3), 2);
        assert_eq!(majority(5).copies_floor(5), 3);
        // A partition placed on fewer nodes counts at its configured size; a
        // larger set (copies being added) at its own.
        assert_eq!(majority(2).copies_floor(1), 2);
        assert_eq!(majority(3).copies_floor(1), 2);
        assert_eq!(majority(2).copies_floor(3), 2);
        assert_eq!(majority(3).copies_floor(4), 3);
        for replicas in 0..6 {
            assert_eq!(WriteRule::available(Acks::All).copies_floor(replicas), 0);
        }
    }

    /// Round 3, blocker 4: a dead-letter topic acknowledges only on a
    /// majority of its copies. An update that would switch it to
    /// `available` or lower its `acks` is refused and changes nothing; one
    /// that raises `acks` goes through. A row weakened before this build
    /// refused it is read with the majority all the same.
    #[test]
    fn the_guarantee_of_a_dead_letter_topic_cannot_be_weakened() {
        let db = delivery_test_db();
        let (source, _) = create_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "orders",
            TopicOptions {
                replication_factor: Some(2),
                ..Default::default()
            },
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("create the source");
        let dlq = create_internal_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "__dlq.orders",
            crate::bus::dlq::dlq_topic_options(&source),
            NodeEnvironment::Prod,
            1_500,
        )
        .expect("create the dead-letter topic");
        assert_eq!(dlq.ack_guarantee, AckGuarantee::Majority);
        let update = |opts: TopicOptions| {
            update_topic(
                &db,
                "tentabus-00000001",
                "org-1",
                "__dlq.orders",
                opts,
                2_000,
            )
        };
        let raised = update(TopicOptions {
            acks: Some(Acks::All),
            ..Default::default()
        })
        .expect("a stronger acks level is no weakening");
        assert_eq!(raised.acks, Acks::All);
        for weaker in [
            TopicOptions {
                ack_guarantee: Some(AckGuarantee::Available),
                acks: Some(Acks::All),
                ..Default::default()
            },
            TopicOptions {
                acks: Some(Acks::Leader),
                ..Default::default()
            },
        ] {
            let refused = update(weaker).expect_err("weakens the dead-letter topic");
            assert!(
                matches!(&refused, BusServiceError::DlqGuaranteeFixed { topic } if topic == "__dlq.orders"),
                "{refused:?}"
            );
        }
        let kept = get_topic(&db, "tentabus-00000001", "org-1", "__dlq.orders")
            .expect("get_topic")
            .expect("row");
        assert_eq!(
            (kept.ack_guarantee, kept.acks),
            (AckGuarantee::Majority, Acks::All)
        );

        // A row an older build let weaken.
        let mut row = DbBusTopic::from(&kept);
        row.ack_guarantee = Some("available".to_string());
        repository::bus_topic_update(&db, &row).expect("weaken the stored row");
        let read = get_topic(&db, "tentabus-00000001", "org-1", "__dlq.orders")
            .expect("get_topic")
            .expect("row");
        assert_eq!(read.ack_guarantee, AckGuarantee::Majority);
        assert_eq!(read.write_rule().copies_floor(2), 2);
        // A source topic's own choice is still its own.
        let mut row = DbBusTopic::from(&source);
        row.ack_guarantee = Some("available".to_string());
        assert_eq!(
            TopicConfig::try_from(row).expect("parse").ack_guarantee,
            AckGuarantee::Available
        );
    }

    /// An empty text takes the key of repeats away; leaving it out keeps it.
    #[test]
    fn an_empty_idempotency_key_takes_it_away() {
        let db = delivery_test_db();
        let (bus, org, name) = ("tentabus-00000001", "org-1", "orders");
        let with = |key: Option<&str>| TopicOptions {
            idempotency_key: key.map(str::to_string),
            ..Default::default()
        };
        let (created, _) = create_topic(
            &db,
            bus,
            org,
            name,
            with(Some("")),
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("create");
        assert_eq!(created.idempotency_key, None);
        for (given, kept) in [
            (Some("payload.id"), Some("payload.id")),
            (None, Some("payload.id")),
            (Some(""), None),
        ] {
            let topic = update_topic(&db, bus, org, name, with(given), 2_000).expect("update");
            assert_eq!(topic.idempotency_key.as_deref(), kept);
        }
        assert!(update_topic(&db, bus, org, name, with(Some("a +")), 3_000).is_err());
    }

    /// A topic is created with `majority` unless told otherwise, keeps its
    /// guarantee when an update leaves it out, and its write rule carries it
    /// with the configured replication factor.
    #[test]
    fn the_write_guarantee_defaults_to_majority_and_survives_an_unrelated_update() {
        let db = delivery_test_db();
        let (created, _) = create_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "hl7.adt",
            TopicOptions {
                replication_factor: Some(3),
                ..Default::default()
            },
            NodeEnvironment::Prod,
            1_000,
        )
        .expect("create");
        assert_eq!(created.ack_guarantee, AckGuarantee::Majority);
        let available = update_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "hl7.adt",
            TopicOptions {
                ack_guarantee: Some(AckGuarantee::Available),
                ..Default::default()
            },
            2_000,
        )
        .expect("switch to available");
        assert_eq!(available.ack_guarantee, AckGuarantee::Available);
        let kept = update_topic(
            &db,
            "tentabus-00000001",
            "org-1",
            "hl7.adt",
            TopicOptions {
                partitions: Some(created.partitions + 1),
                ..Default::default()
            },
            3_000,
        )
        .expect("unrelated edit");
        assert_eq!(kept.ack_guarantee, AckGuarantee::Available);
        let loaded = get_topic(&db, "tentabus-00000001", "org-1", "hl7.adt")
            .expect("get_topic")
            .expect("row");
        assert_eq!(
            loaded.write_rule(),
            WriteRule {
                acks: loaded.acks,
                guarantee: AckGuarantee::Available,
                configured_rf: 3,
            }
        );
        let mut row = DbBusTopic::from(&loaded);
        row.ack_guarantee = Some("sometimes".to_string());
        assert!(
            TopicConfig::try_from(row).is_err(),
            "an unknown guarantee is a corrupt row, never a silent default"
        );
    }

    // ---- validate_org_id --------------------

    #[test]
    fn validate_org_id_rejects_meta_and_any_leading_underscore() {
        let err = validate_org_id("_meta").unwrap_err();
        assert!(matches!(err, BusServiceError::InvalidArgument(_)));
        assert!(validate_org_id("_anything").is_err());
    }

    /// `bus_dir.join(org_id)` must never be able to escape `bus_dir` -
    /// neither via a path separator nor via a bare `..` component, which
    /// is expressible using only characters `is_name_char` otherwise
    /// allows (two literal dots).
    #[test]
    fn validate_org_id_rejects_path_traversal_and_absolute_paths() {
        assert!(validate_org_id("../x").is_err(), "traversal via '/'");
        assert!(validate_org_id("/abs").is_err(), "absolute path");
        assert!(validate_org_id("..").is_err(), "bare parent-dir component");
        assert!(
            validate_org_id(".").is_err(),
            "the bus directory itself: the data of every organization"
        );
        assert!(
            validate_org_id("org/../other").is_err(),
            "traversal embedded past the first segment"
        );
    }
}
