// =============================================================================
// File: bus.rs - TentaBus M1 wire protocol (SUM/tentabus/PLAN.md §6.2)
// =============================================================================
//
// One `MessageBody::BusBody(BusPayload)` variant carries the whole family
// (topics, groups, DLQ, ACL, quotas, message preview, stats) - same pack
// pattern as `BenchmarkPayload`/`EventsPayload`: `MessageBody` is tagged by
// variant NAME, not index, so this crate is free to add/append `BusPayload`
// variants without touching `SCHEMA_VERSION` again as long as they land at
// the END of this enum (ciborium re-derives the tag from the Rust variant
// name at both ends, so an insertion in the middle is still wire-safe, but
// append-only keeps every payload family in this crate consistent and easy
// to diff against PLAN.md).
//
// Every enum-ish topic/group/ACL field crosses the wire as a plain `String`
// (never a shared Rust enum) - `tentaflow-protocol` has no dependency on
// `tentaflow-core::bus`, and the strings already match the `as_str()`/
// `parse()` convention `tentaflow-core/src/bus/topics.rs` uses to persist
// the same fields to SQLite, so the dispatch layer's translation is a
// direct `parse()` call, not a bespoke mapping table.
//
// `Vec<u8>` fields use `#[serde(with = "serde_bytes")]` (CBOR byte string,
// one bulk copy) per this crate's existing convention (`project_studio.rs`,
// `mesh.rs`). An OPTIONAL byte field (record key) is modeled as a plain,
// possibly-empty `Vec<u8>` rather than `Option<Vec<u8>>` - matching every
// other byte field in this file rather than introducing a second pattern
// (`serde_bytes` has no direct `Option<Vec<u8>>` support without a custom
// shim) - an empty key is otherwise meaningless for `PublishRecord` anyway
// (PLAN §3.1 dedup/partitioning both need a real key to do anything).
//
// New struct fields MUST carry `#[serde(default)]` (PLAN §6.2) so a peer
// built before a field existed still decodes a message that omits it.

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// Record header a producer sets to propagate a correlation id. The broker
/// validates it and stamps it as [`TF_CORRELATION_ID_HEADER`]; the original
/// header is kept on the record. Only this exact key is read as input.
pub const CORRELATION_ID_HEADER: &str = "correlation-id";

/// Broker-stamped header carrying the validated, caller-asserted correlation
/// id. A caller-supplied `tf.*` header is always stripped on publish.
pub const TF_CORRELATION_ID_HEADER: &str = "tf.correlation_id";

/// Longest accepted correlation id, in bytes.
pub const CORRELATION_ID_MAX_LEN: usize = 128;

// =============================================================================
// Topic config (mirrors `bus::topics::{TopicConfig, TopicOptions}` 1:1,
// field-for-field, as plain strings/numbers)
// =============================================================================

/// Partial topic settings for `TopicCreateRequest`/`TopicUpdateRequest`.
/// Every field absent (`None`) means "use the server default" on create, or
/// "leave unchanged" on update - same semantics as `bus::topics::
/// TopicOptions`, which this maps to 1:1 in the dispatch handler.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusTopicOptionsWire {
    #[serde(default)]
    pub partitions: Option<u32>,
    #[serde(default)]
    pub retention_ms: Option<i64>,
    #[serde(default)]
    pub retention_bytes_per_partition: Option<i64>,
    /// 'delete' | 'compact'.
    #[serde(default)]
    pub cleanup_policy: Option<String>,
    /// 'at_least_once'. `'fire_and_forget'` still parses (topics persisted
    /// before the server started refusing it carry the string), but a
    /// create/update that SENDS it is rejected - the mode is not
    /// implemented and every topic is served at-least-once. See
    /// `bus::topics::reject_fire_and_forget` in tentaflow-core.
    #[serde(default)]
    pub delivery: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub dedup_window_ms: Option<i64>,
    #[serde(default)]
    pub max_delivery_attempts: Option<u32>,
    #[serde(default)]
    pub retry_backoff_ms: Option<u32>,
    #[serde(default)]
    pub schema_id: Option<String>,
    /// 'off' | 'warn' | 'dlq'.
    #[serde(default)]
    pub validation: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub replication_factor: Option<u32>,
    /// 'leader' | 'quorum' | 'all'.
    #[serde(default)]
    pub acks: Option<String>,
    /// Advanced override, wins over `durability_class` below when both are
    /// set. 'os' | 'fsync_batch' | 'fsync_batch_full' | 'fsync_interval:<ms>'
    /// (`<ms>` is 1-1000, e.g. 'fsync_interval:50' - owner decision B), OR
    /// the sentinel `'auto'`. `'auto'` is never a stored/valid
    /// `DurabilityPolicy` and never round-trips back out on a
    /// `BusTopicConfigWire`/`BusTopicSummaryWire` - on `TopicUpdateRequest`
    /// it means "stop overriding, clear any explicit policy and go back to
    /// whatever `durability_class` says" (resolved from `durability_class`
    /// below IF also given in the SAME request, otherwise from this
    /// topic's current effective class). Distinct from omitting this field
    /// entirely, which means "leave unchanged" like every other field
    /// here. A no-op on `TopicCreateRequest` (nothing to clear yet).
    #[serde(default)]
    pub durability: Option<String>,
    /// Friendly durability tier (owner decision B), resolved to a concrete
    /// `durability` policy server-side per node environment when
    /// `durability` itself is unset: 'standard' | 'critical'. Absent means
    /// "use the server default" on create ('standard'), or "leave
    /// unchanged" on update - same `Option` semantics as every other field
    /// here.
    #[serde(default)]
    pub durability_class: Option<String>,
    #[serde(default)]
    pub max_inline_bytes: Option<u64>,
    /// 'lz4' | 'none'.
    #[serde(default)]
    pub compression: Option<String>,
    /// Free text shown under the topic's name, at most 500 characters.
    /// `Some("")` clears it on update.
    #[serde(default)]
    pub description: Option<String>,
}

/// Full topic config as read back after create/update/detail - mirrors
/// `bus::topics::TopicConfig` field-for-field. `org_id` is deliberately
/// absent: it is always the caller's own org (single-tenant per session),
/// never a cross-org value a client could spoof into a create/update.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusTopicConfigWire {
    pub name: String,
    pub partitions: u32,
    pub retention_ms: i64,
    pub retention_bytes_per_partition: i64,
    pub cleanup_policy: String,
    pub delivery: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    pub dedup_window_ms: i64,
    pub max_delivery_attempts: u32,
    pub retry_backoff_ms: u32,
    #[serde(default)]
    pub schema_id: Option<String>,
    pub validation: String,
    pub content_type: String,
    pub replication_factor: u32,
    pub acks: String,
    /// Resolved policy string, e.g. 'os' | 'fsync_batch' | 'fsync_batch_full'
    /// | 'fsync_interval:50' (owner decision B).
    pub durability: String,
    /// Coarse class the resolved `durability` policy above corresponds to
    /// (owner decision B, `topics::TopicConfig::durability_class()`) -
    /// 'standard' | 'critical'. v143: the STORED class when one is
    /// persisted, else derived from `durability`'s policy family - see
    /// `durability_explicit` below to tell which case this is.
    #[serde(default)]
    pub durability_class: String,
    /// v143 (`SUM/tentabus/KRYTYK-M1-R5.md` R5-1/R5-7): `true` iff
    /// `durability` is an explicit override, i.e. no class is currently
    /// stored for this topic (`topics::TopicConfig::durability_explicit()`)
    /// - the honest signal an "(explicit policy)" UI label needs, which
    /// `durability_class` alone cannot provide (it always has SOME value,
    /// stored or derived, and cannot tell the two apart on its own).
    #[serde(default)]
    pub durability_explicit: bool,
    pub max_inline_bytes: u64,
    pub compression: String,
    /// 'dev' | 'test' | 'prod' (`NodeEnvironment::as_str()` convention).
    pub environment: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Empty when the topic has no description, and on a peer built before
    /// this field existed.
    #[serde(default)]
    pub description: String,
    /// Who created the topic: a user id, or `api_key:<uid>`. `None` for a
    /// topic created before its author was recorded.
    #[serde(default)]
    pub created_by: Option<String>,
    /// `created_by` resolved to a display name (a user's name, or an API
    /// key's name). `None` when the author is unknown to this node.
    #[serde(default)]
    pub created_by_label: Option<String>,
}

/// One row of `TopicListResponse`. Deliberately narrower than
/// `BusTopicConfigWire` - a list view needs enough to render PLAN's M01
/// table (name, partitions, retention, replication, environment) without
/// forcing every row through the full config struct; `TopicDetailRequest`
/// returns the full config for one topic.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusTopicSummaryWire {
    pub name: String,
    pub partitions: u32,
    pub retention_ms: i64,
    pub replication_factor: u32,
    pub acks: String,
    pub environment: String,
    pub cleanup_policy: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// `true` for a `__dlq.*` topic - the UI filters/badges these instead
    /// of hiding them, per PLAN §3.3 ("DLQ jest topikiem, nie osobnym
    /// ekranem").
    pub is_dlq: bool,
    /// Resolved policy string (`BusTopicConfigWire::durability`'s doc) -
    /// v143 follow-up to `SUM/tentabus/KRYTYK-M1-R5.md` R5-1: the M01
    /// topic list previously had no durability information at all, so
    /// every row silently fell back to a UI-side "standard" guess
    /// regardless of the real policy. `#[serde(default)]` so a peer built
    /// before this field existed deserializes an empty string rather than
    /// failing.
    #[serde(default)]
    pub durability: String,
    /// `BusTopicConfigWire::durability_class`'s doc - 'standard' |
    /// 'critical'.
    #[serde(default)]
    pub durability_class: String,
    /// `BusTopicConfigWire::durability_explicit`'s doc.
    #[serde(default)]
    pub durability_explicit: bool,
    /// The topic's declared payload content type (`BusTopicConfigWire::
    /// content_type`) - lets the topic list show "HL7 v2 · JSON · XML"
    /// without a `TopicDetail` round trip per row. Empty on a peer built
    /// before this field existed.
    #[serde(default)]
    pub content_type: String,
    /// The schema-registry subject this topic is bound to, if any
    /// (`BusTopicConfigWire::schema_id`).
    #[serde(default)]
    pub schema_id: Option<String>,
}

/// Per-partition size proxy for `TopicDetailResponse` (PLAN §6.2 "per-
/// partition offsets/sizes"). `log_end_offset` (the partition's next-write
/// offset / total records ever appended and still retained) is read from
/// `BusService::partition_stats` (follow-up toru P, task 3), the same
/// no-consumer-session read-only introspection call `earliest_offset`/
/// `size_bytes`/`segments` below now come from too - `TopicDetail` no
/// longer needs to open a throwaway probe consumer per partition to report
/// this.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusPartitionInfoWire {
    pub partition: u32,
    pub log_end_offset: u64,
    /// Oldest offset still retained on this partition (PLAN §6.2 "wykryj
    /// lukę retencji"). `0` on a peer built before this field existed
    /// (`#[serde(default)]`) - indistinguishable from a genuinely empty
    /// partition, which is the same ambiguity `PeekResult`'s callers already
    /// accept.
    #[serde(default)]
    pub earliest_offset: u64,
    /// Sum of this partition's SEALED segments only (`PartitionStats`'
    /// doc - the still-growing active segment has no byte-length getter on
    /// the engine's public surface yet) - a lower bound on real disk usage,
    /// not an exact figure.
    #[serde(default)]
    pub size_bytes: u64,
    /// Number of sealed (rolled, immutable) segments backing this
    /// partition - lets the UI distinguish "one small active segment" from
    /// "many rolled segments retention has not caught up with yet".
    #[serde(default)]
    pub segments: u32,
    /// M2 (PLAN-M2 §1f), additive: this partition's current leader, `None`
    /// only when the coordinator itself does not know it yet (mid
    /// election) - never `None` on a peer built before this field existed
    /// (`#[serde(default)]` decodes that as `None` too, indistinguishable
    /// from "unknown"; the M03 UI must treat both the same way).
    #[serde(default)]
    pub leader_node_id: Option<String>,
    /// `0` on a peer built before this field existed OR on an RF=1 topic
    /// that has never had a leader election.
    #[serde(default)]
    pub leader_epoch: u32,
    /// `len(isr)` - `1` for an RF=1 topic (this node only).
    #[serde(default)]
    pub isr_count: u32,
    /// `len(replicas)` - `1` for an RF=1 topic.
    #[serde(default)]
    pub replica_count: u32,
    /// M2 (PLAN-M2 §1f), additive: the REAL high watermark, now that
    /// `hw` and `leo` can diverge under RF>=3 (K-M2-1) - `log_end_offset`
    /// above keeps its M1 meaning (this node's own log tail) so no
    /// existing caller's semantics silently change; this field is the new,
    /// separately-tracked one the M06/M03 UI reads instead.
    #[serde(default)]
    pub high_watermark: u64,
    /// Timestamp of the record at `earliest_offset` - "najstarsza
    /// wiadomość z …". `None` for an empty partition, for a caller without
    /// read access to the topic, and on a peer built before this field
    /// existed.
    #[serde(default)]
    pub earliest_timestamp_ms: Option<i64>,
}

/// One row of `TopicDetailResponse.groups` - a consumer group's summed lag
/// across every partition of the ONE topic being detailed (PLAN M03's
/// "Partycje i repliki"/overview KPI), not the group's lag on every topic
/// it subscribes to (see `GroupDetailResponse` for the per-partition,
/// single-group breakdown).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusGroupLagSummaryWire {
    pub group: String,
    pub lag_total: u64,
    /// This node holds a replica of at least one partition of the topic, so
    /// the figures are its own and can trail the leader. `false` on a peer
    /// built before this field existed.
    #[serde(default)]
    pub from_replica: bool,
}

// =============================================================================
// Consumer groups (mirrors `bus::groups` + `db::repository::DbBusGroup`)
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusGroupSummaryWire {
    pub group: String,
    pub topic: String,
    /// 'auto_after_success' | 'explicit' | 'at_most_once'.
    pub commit_mode: String,
    pub paused: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Messages waiting for this group on `topic`, summed over every
    /// partition (`high_watermark - committed_offset`). `None` when this
    /// node cannot measure it (the caller may not read the topic, or it holds
    /// no replica of a partition; a replica measures it from its own high
    /// watermark and the offsets that reached it, so it can trail the leader)
    /// and on a peer built before this field existed - never a guessed `0`.
    #[serde(default)]
    pub lag_total: Option<u64>,
    /// Whether the caller may pause/resume this group and move its reading
    /// place - the same rule as `TopicDetailResponse.access.can_admin`
    /// (Admin on the group's topic AND the caller's org Admin role), so the
    /// consumer list never offers an action the server would refuse. `false`
    /// from a peer built before this field existed.
    #[serde(default)]
    pub can_admin: bool,
    /// For a general API key's consumer group (`k:<key uid>` or
    /// `k:<key uid>.<name>`): the key's name while the key exists. `None`
    /// for every other group and on a peer built before this field existed.
    #[serde(default)]
    pub key_name: Option<String>,
    /// A key's consumer group whose key no longer exists: shown as such and
    /// left out of every waiting total. `false` on an older peer.
    #[serde(default)]
    pub key_gone: bool,
    /// This node holds a replica of at least one partition of the topic, so
    /// the figures are its own and can trail the leader. `false` on a peer
    /// built before this field existed.
    #[serde(default)]
    pub from_replica: bool,
}

/// One partition's state for `GroupDetailResponse` - `committed_offset` is
/// DERIVED (`high_watermark - lag`, both read live off the engine), not
/// stored directly, because `bus::mod`'s public surface exposes lag but not
/// a raw committed-offset getter outside a `ConsumerHandle`'s own owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusGroupPartitionDetailWire {
    pub partition: u32,
    pub committed_offset: u64,
    pub lag: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusGroupDetailWire {
    pub group: String,
    pub topic: String,
    pub commit_mode: String,
    pub paused: bool,
    pub partitions: Vec<BusGroupPartitionDetailWire>,
    /// For a general API key's consumer group (`k:<key uid>` or
    /// `k:<key uid>.<name>`): the key's name while the key exists. `None`
    /// for every other group and on a peer built before this field existed.
    #[serde(default)]
    pub key_name: Option<String>,
    /// A key's consumer group whose key no longer exists: shown as such and
    /// left out of every waiting total. `false` on an older peer.
    #[serde(default)]
    pub key_gone: bool,
    /// This node holds a replica of at least one partition of the topic, so
    /// the figures are its own and can trail the leader. `false` on a peer
    /// built before this field existed.
    #[serde(default)]
    pub from_replica: bool,
}

/// `OffsetResetRequest.mode` (PLAN M04's "4 tryby" reset-offset modal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum BusOffsetResetMode {
    Earliest,
    Latest,
    Explicit {
        offset: u64,
    },
    /// Resets to the first offset whose record timestamp is `>= ts_ms`
    /// (PLAN M04's 4th mode, follow-up toru P task 4) - resolved via
    /// `BusService::resolve_offset_for_timestamp`, which wraps the engine's
    /// `PartitionReader::fetch_from_timestamp`. Appended as this enum's last
    /// variant (this crate's append-only convention) rather than inserted
    /// alongside `Explicit`, so a peer built before it existed still decodes
    /// every OTHER mode unchanged.
    Timestamp {
        ts_ms: i64,
    },
}

// =============================================================================
// Message preview (PLAN §6.2 `MessagesBrowse`: <=100 records, <=1 MiB,
// audited `bus.messages.browse`) and DLQ records (PLAN §3.3)
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusHeaderWire {
    pub key: String,
    #[serde(with = "serde_bytes")]
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusMessagePreviewWire {
    pub partition: u32,
    pub offset: u64,
    pub timestamp_ms: i64,
    /// Empty = keyless record (see this file's module doc for why this is
    /// not `Option<Vec<u8>>`).
    #[serde(with = "serde_bytes", default)]
    pub key: Vec<u8>,
    pub headers: Vec<BusHeaderWire>,
    /// Truncated to the per-record preview budget the dispatch handler
    /// enforces (PLAN §6.2) - never the full payload for a `BlobRef`-backed
    /// record (see `is_blob_ref`).
    #[serde(with = "serde_bytes")]
    pub payload_preview: Vec<u8>,
    /// `true` when `payload_preview` is a JSON-encoded `BlobRef` (PLAN
    /// §2.4/§6.2 D11: a record whose real payload lives in the blob store,
    /// never re-inlined into a preview) rather than a raw payload prefix.
    pub is_blob_ref: bool,
    /// `true` when `payload_preview` was cut short of the record's real
    /// payload length (never true when `is_blob_ref`).
    pub truncated: bool,
    /// Id of the schema the record's bytes are written under (the record's
    /// `schema_id`; `0` = none). For a binary topic a reader whose rule hides
    /// fields gets the id of ITS sub-schema, which `SchemaForRecordGetRequest`
    /// resolves to the text; `0` with an empty payload there means the record
    /// was withheld. `0` on a peer built before this field existed.
    #[serde(default)]
    pub schema_ref_id: u32,
}

/// Per-partition `MessagesBrowse`/`DlqList` metadata (follow-up toru P,
/// task 1) - one entry per partition the request actually read, sourced
/// from `BusService::peek`'s `PeekResult.high_watermark`/`earliest_offset`
/// (the SAME partition snapshot `records` came from, no second round trip).
/// `has_more`/`next_offset` here are the PER-PARTITION equivalents of this
/// result's own top-level `has_more`/`next_offset` (kept for the existing
/// UI, see that field's doc) - a client that wants to keep paging one
/// partition at a time (rather than restarting the whole multi-partition
/// browse) uses these instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBrowsePartitionInfoWire {
    pub partition: u32,
    pub earliest_offset: u64,
    pub high_watermark: u64,
    pub next_offset: u64,
    pub has_more: bool,
    /// The answering node holds a replica of this partition and does not lead
    /// it: the records and `high_watermark` are that replica's, bounded by its
    /// own high watermark, and can trail the leader. Appended.
    #[serde(default)]
    pub from_replica: bool,
}

/// One `(partition, offset)` starting point for a `MessagesBrowseRequest`/
/// `DlqListRequest.from_offsets` (follow-up toru P task 1) - lets a client
/// resume EACH partition from wherever it last left off, instead of the
/// single scalar `from_offset` applied identically to every partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusPartitionOffsetWire {
    pub partition: u32,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusMessagesBrowseResultWire {
    pub records: Vec<BusMessagePreviewWire>,
    /// `true` when more records exist past `records.last()` (the request's
    /// `limit`/1 MiB budget was hit before the partition ran out) - the UI's
    /// cue to offer "load more" starting at `next_offset`. Aggregate across
    /// every partition the request read (`true` iff ANY partition has more)
    /// - kept exactly as before for the existing UI; see `partitions` for
    /// the per-partition breakdown.
    pub has_more: bool,
    /// Aggregate "resume here" scalar - kept exactly as before (the highest
    /// `next_offset` across every partition read) for the existing UI's
    /// scalar `from_offset` follow-up request; see `partitions` for the
    /// per-partition equivalents a client should prefer once it understands
    /// them.
    pub next_offset: u64,
    /// Per-partition breakdown (follow-up toru P task 1) - empty on a peer
    /// built before this field existed (`#[serde(default)]`).
    #[serde(default)]
    pub partitions: Vec<BusBrowsePartitionInfoWire>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusDlqRecordWire {
    pub partition: u32,
    pub offset: u64,
    pub timestamp_ms: i64,
    #[serde(with = "serde_bytes", default)]
    pub key: Vec<u8>,
    /// `dlq.*` headers only (`dlq.source_topic`, `dlq.source_partition`,
    /// `dlq.source_offset`, `dlq.group_id`, `dlq.attempts`,
    /// `dlq.first_failed_at_ms`, `dlq.last_failed_at_ms`, `dlq.reason`,
    /// `dlq.error_message`) plus whatever non-`tf.*` headers the original
    /// record carried (`bus::dlq::build_dlq_record`'s doc) - never `tf.*`.
    pub headers: Vec<BusHeaderWire>,
    #[serde(with = "serde_bytes")]
    pub payload_preview: Vec<u8>,
    pub is_blob_ref: bool,
    pub truncated: bool,
    /// See `BusMessagePreviewWire::schema_ref_id`.
    #[serde(default)]
    pub schema_ref_id: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusDlqListResultWire {
    pub records: Vec<BusDlqRecordWire>,
    pub has_more: bool,
    pub next_offset: u64,
    /// See `BusMessagesBrowseResultWire::partitions`'s doc - same shape,
    /// same follow-up.
    #[serde(default)]
    pub partitions: Vec<BusBrowsePartitionInfoWire>,
}

// =============================================================================
// ACL (SUM/tentabus/DECYZJE-2026-09-22.md, `topic-acl-actions`:
// `resource_permissions` with `resource_type = "topic"`, migration 168 adds
// an `action` column so a subject can hold independent read/write/admin
// grants instead of one row applying to every action - see the
// authorizer's doc for the full priority chain)
// =============================================================================

/// A peer that predates migration 168 never sends `action` - defaulting to
/// `'*'` reproduces the only meaning a row could have back then (applies to
/// every action), so an old `AclSetRequest` still behaves exactly as before.
fn default_acl_action() -> String {
    "*".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusAclEntryWire {
    /// 'user' | 'group' | 'api_key' | 'addon' (migration 177 - an addon is
    /// its own kind of subject, never a user with the same id).
    pub subject_type: String,
    pub subject_id: String,
    /// 'allow' | 'deny'.
    pub access_level: String,
    /// 'read' | 'write' | 'admin' | '*' (matches every action). Absent on
    /// a pre-168 wire payload - decodes to `'*'` via `default_acl_action`.
    #[serde(default = "default_acl_action")]
    pub action: String,
    /// Display name of the subject (user name, group name, API key name).
    /// `None` when the id is unknown to this node.
    #[serde(default)]
    pub subject_label: Option<String>,
    /// Member count for a `group` subject; `None` for every other type.
    #[serde(default)]
    pub member_count: Option<u32>,
}

// =============================================================================
// Field policies (SUM/tentabus/POLITYKI-POL.md - per-field access control,
// distinct from the coarse per-topic ACL above: a subject can be ALLOWED on
// a topic's ACL yet still be restricted to a subset of its fields by a
// field policy). One `BusFieldPolicyWire` mirrors one `bus_field_policies`
// row, keyed `(topic, subject_type, subject_id, direction)`.
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusFieldPolicyWire {
    /// 'user' | 'group' | 'addon' | 'api_key' | 'any'.
    pub subject_type: String,
    /// The wildcard sentinel is `"*"` when `subject_type == "any"`.
    pub subject_id: String,
    /// 'write' | 'read'.
    pub direction: String,
    /// Every field the rule shows: as it is, masked or hashed.
    pub fields: Vec<String>,
    pub required_fields: Vec<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// The members of `fields` a read rule shows MASKED (last 3 characters
    /// visible, the rest asterisks, a value shorter than 5 characters masked
    /// whole). Disjoint from `hashed_fields`. Empty on a write rule and on a
    /// peer built before this field existed.
    #[serde(default)]
    pub masked_fields: Vec<String>,
    /// The members of `fields` a read rule shows HASHED (`blake3` keyed with
    /// the organization's key, 64 hex characters).
    #[serde(default)]
    pub hashed_fields: Vec<String>,
    /// See `BusAclEntryWire::subject_label`'s doc. `None` for `any`.
    #[serde(default)]
    pub subject_label: Option<String>,
    /// See `BusAclEntryWire::member_count`'s doc.
    #[serde(default)]
    pub member_count: Option<u32>,
}

/// A schema a reader asked for to decode a record (`SchemaForRecordGetResponse`).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusRecordSchemaWire {
    pub subject: String,
    /// 'avro' | 'protobuf' | 'thrift'.
    pub schema_type: String,
    /// The version the record was written under; for a sub-schema, the
    /// version it was derived from.
    pub version: u32,
    /// The id the record carries and this schema answers to.
    pub schema_ref_id: u32,
    /// `true` for the sub-schema of a reader whose rule hides fields (the
    /// pattern restricted to the fields the reader sees); `false` for a
    /// registered version served to a reader no rule restricts.
    pub derived: bool,
    pub schema_text: String,
}

/// One pickable subject of the topic access / data-hiding windows
/// (`SubjectDirectoryResponse`). `label` is a display name, never an e-mail
/// address: the same rule as `BusAclEntryWire::subject_label`.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusSubjectWire {
    /// 'user' | 'group' | 'addon' | 'api_key' (a general key: a bridge's or a
    /// system's).
    pub subject_type: String,
    pub subject_id: String,
    pub label: String,
    /// Members of a `group` inside the caller's organization; `None` for
    /// every other type.
    #[serde(default)]
    pub member_count: Option<u32>,
    /// For an `api_key` subject that is the key of a bridge (found by its
    /// no-token verifier, never by its name): the name of that bridge.
    #[serde(default)]
    pub bridge_name: Option<String>,
}

/// What one subject's read rule does to one field of a previewed record
/// (`FieldPolicyPreviewResponse::applied`).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusFieldActionWire {
    pub field: String,
    /// 'show' | 'hide' | 'mask' | 'hash'.
    pub action: String,
}

/// The organization's key of hashed fields as the rotation window needs it
/// (`FieldHashKeyInfoResponse`, `FieldHashKeyRotateResponse`): which key it
/// is and what changing it affects. The key itself never crosses the wire.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusFieldHashKeyWire {
    /// `false` while no read rule of the organization has hashed a field yet:
    /// there is no key to rotate, and the three counters of the usage are 0.
    pub exists: bool,
    /// Starts at 1 and grows by one with every rotation; 0 without a key.
    pub key_version: u32,
    pub created_at_ms: i64,
    /// When the current key was made: creation, or the last rotation.
    pub rotated_at_ms: i64,
    /// Read rules hashing a field, the topics and the TentaBus instances they
    /// sit on, as THIS node knows them. A rotation changes the hash of EVERY
    /// instance of the organization; instances hosted on other nodes of the
    /// mesh are not counted here.
    pub hashing_rules: u32,
    pub hashing_topics: u32,
    pub hashing_instances: u32,
    /// Whether THIS node may rotate the key: only an operator node of the
    /// organization can hand a new key to the others, so on any other node the
    /// rotation is refused (`bus.operator_node_required`) and the window should
    /// say so before it is opened. Absent from an older server (the dashboard
    /// then assumes it may, as it always did).
    #[serde(default)]
    pub can_rotate_here: bool,
}

// =============================================================================
// Schema registry (SUM/tentabus/PLAN-F3.md §2 - a versioned, org-scoped
// schema subject/version pair. `BusSchemaSubjectWire` mirrors one
// `bus_schema_subjects` row (`schema_registry::registry::SubjectInfo`),
// `BusSchemaVersionWire` mirrors one immutable `bus_schema_versions` row
// (`registry::VersionInfo`) minus its `schema_text`, which the two
// `*GetResponse` variants below carry separately since most callers
// (subject/version listing) never need the schema body itself.
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusSchemaSubjectWire {
    pub subject: String,
    /// 'json_schema' | 'avro' | 'protobuf' | 'thrift' | 'xsd' | 'hl7v2_profile'.
    pub schema_type: String,
    /// 'none' | 'backward' | 'forward' | 'full'.
    pub compatibility: String,
    #[serde(default)]
    pub deprecated_at_ms: Option<i64>,
    #[serde(default)]
    pub latest_version: Option<u32>,
    #[serde(default)]
    pub created_by: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    /// Topics of this org whose `schema_id` names this subject - the same
    /// set the hard-delete guard refuses on. Empty on a peer built before
    /// this field existed.
    #[serde(default)]
    pub used_by_topics: Vec<String>,
    /// `created_by` resolved to a display name (a user's name, or an API
    /// key's name for a REST registration). `None` when the author is
    /// unknown to this node.
    #[serde(default)]
    pub created_by_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusSchemaVersionWire {
    pub subject: String,
    pub version: u32,
    pub schema_ref_id: u32,
    pub content_hash: String,
    #[serde(default)]
    pub created_by: Option<String>,
    pub created_at_ms: i64,
    /// See `BusSchemaSubjectWire::created_by_label`'s doc.
    #[serde(default)]
    pub created_by_label: Option<String>,
    /// When this version was deprecated (`SchemaDeleteRequest` with a
    /// `version` and `deprecate_only`); `None` while it is active.
    #[serde(default)]
    pub deprecated_at_ms: Option<i64>,
}

// =============================================================================
// Quotas (PLAN §7.1 per-org quotas)
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusQuotaWire {
    pub max_topics: u32,
    pub max_partitions: u32,
    pub max_bytes_total: u64,
    /// Follow-up toru P task 7: `QuotaManager::produce_msgs_per_sec`/
    /// `produce_bytes_per_sec` getters now exist, so `QuotaGet` reports the
    /// REAL configured rate instead of an unconditional `None`. Kept as
    /// `Option` (rather than promoted to a plain `u32`/`u64`) so a client
    /// that round-trips a value read from an OLDER server (which really did
    /// always send `None` here) does not have to invent a fake number -
    /// `None` still means "unknown", `Some(0)` still means "unlimited" per
    /// `bus::quota`'s token-bucket convention.
    #[serde(default)]
    pub produce_msgs_per_sec: Option<u32>,
    #[serde(default)]
    pub produce_bytes_per_sec: Option<u64>,
    /// `QuotaManager::max_groups` (follow-up toru P task 6 - promoted into
    /// `bus::quota::QuotaConfig` itself). `0` on a peer built before this
    /// field existed; a real `max_groups` of `0` is not otherwise a valid
    /// configured value in practice (it would refuse every `open_consumer`
    /// for a brand-new group), so this is an acceptable "unknown" default
    /// for the same reason `BusPartitionInfoWire::earliest_offset` accepts
    /// one.
    #[serde(default)]
    pub max_groups: u32,
}

// =============================================================================
// Stats (PLAN §6.2 `StatsSubscribe`/`StatsEvent` - delivered here as a
// polling snapshot instead; see the dispatch handler's doc for why the
// `SubscriptionRegistry` push path was not wired for M1)
// =============================================================================

/// Per-topic breakdown for `BusStatsSnapshotWire.topics` (follow-up toru P
/// task 3 - M01's KPI cards/per-topic charts, previously impossible with
/// only the org-wide counts above). Rates come from `BusService::
/// topic_rates` (an in-memory 1s window, PLAN §6.2's polling cadence is 3s
/// so this is always at least one full window old); `total_bytes_on_disk`
/// sums `BusService::partition_stats` across every partition (SEALED
/// segments only, see that struct's doc); `total_lag` sums every group
/// subscribed to this topic; `dlq_depth` is the records still waiting in
/// the derived `__dlq.<topic>` topic - `high_watermark - earliest` summed
/// across its partitions MINUS the records discarded there (`DlqDiscard`),
/// `0` when that topic does not exist yet (it has never needed its DLQ) or
/// for a `__dlq.*` row itself.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusTopicStatsWire {
    pub topic: String,
    pub msgs_in_per_sec: u32,
    pub bytes_in_per_sec: u64,
    pub total_bytes_on_disk: u64,
    pub total_lag: u64,
    pub dlq_depth: u64,
    /// Records that entered `__dlq.<topic>` during the last hour and are
    /// still waiting there (discarded ones excluded). Arrival time is the
    /// record's `dlq.last_failed_at_ms`/`dlq.rejected_at_ms` header, not its
    /// original publish timestamp. `0` on a peer built before this field
    /// existed.
    #[serde(default)]
    pub dlq_last_hour: u64,
    /// Arrival time of the newest record still waiting in `__dlq.<topic>`.
    /// `None` when the DLQ is empty or does not exist yet.
    #[serde(default)]
    pub dlq_last_at_ms: Option<i64>,
}

/// One consumer group's state in `BusStatsSnapshotWire.groups` - the lag the
/// snapshot already measures per group, instead of only its per-topic sum.
/// `lag_rising_since_ms`/`consume_rate_per_min` come from the persisted
/// per-minute history (`LagHistoryRequest`), so they need at least two
/// samples and are `None` before that.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusGroupStatsWire {
    pub group: String,
    pub topic: String,
    /// See `BusGroupSummaryWire::lag_total`'s doc - `None` means not
    /// measurable on this node, never `0`.
    #[serde(default)]
    pub lag_total: Option<u64>,
    pub paused: bool,
    /// Start of the current uninterrupted growth of this group's lag (the
    /// sample the growth started from). `None` when the lag is not growing
    /// right now, is zero, or fewer than two samples exist.
    #[serde(default)]
    pub lag_rising_since_ms: Option<i64>,
    /// Messages the group acknowledged per minute over the last sampled
    /// interval (normalized to 60 s). An integer per MINUTE rather than a
    /// float per second: the wire structs derive `Eq`, and a per-minute
    /// integer keeps sub-1/s consumers visible.
    #[serde(default)]
    pub consume_rate_per_min: Option<u64>,
    /// For a general API key's consumer group (`k:<key uid>` or
    /// `k:<key uid>.<name>`): the key's name while the key exists. `None`
    /// for every other group and on a peer built before this field existed.
    #[serde(default)]
    pub key_name: Option<String>,
    /// A key's consumer group whose key no longer exists: shown as such and
    /// left out of every waiting total. `false` on an older peer.
    #[serde(default)]
    pub key_gone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsSnapshotWire {
    pub topic_count: u32,
    pub dlq_topic_count: u32,
    pub partition_count_total: u32,
    pub group_count: u32,
    pub paused_group_count: u32,
    /// Org-wide sum of every row's `msgs_in_per_sec` in `topics` (follow-up
    /// toru P task 3). `0` on a peer built before this field existed.
    #[serde(default)]
    pub total_msgs_in_per_sec: u32,
    #[serde(default)]
    pub total_bytes_in_per_sec: u64,
    /// Org-wide sum of `BusTopicStatsWire::total_bytes_on_disk` across
    /// every topic (DLQ topics included, since they occupy real disk too).
    #[serde(default)]
    pub total_bytes_on_disk: u64,
    /// Org-wide sum of `BusTopicStatsWire::total_lag`.
    #[serde(default)]
    pub total_lag: u64,
    /// Org-wide sum of `BusTopicStatsWire::dlq_depth` (discarded records
    /// excluded) - the exact figure
    /// the M01 DLQ badge previously had to approximate as "number of topics
    /// with a non-empty DLQ" (POSTEP.md's "Tor U" gap).
    #[serde(default)]
    pub total_dlq_depth: u64,
    /// Per-topic breakdown, `__dlq.*` topics INCLUDED as their own rows:
    /// their bytes are real disk usage, so the per-topic column adds up to
    /// `total_bytes_on_disk`. A DLQ row has `dlq_depth = 0`; its waiting
    /// records are reported on the SOURCE topic's row (`dlq_depth`,
    /// `dlq_last_hour`). Empty on a peer built before this field existed.
    #[serde(default)]
    pub topics: Vec<BusTopicStatsWire>,
    /// Per consumer group (hidden `tf-*` groups excluded, same as
    /// `GroupList`) - empty on a peer built before this field existed.
    #[serde(default)]
    pub groups: Vec<BusGroupStatsWire>,
}

// =============================================================================
// Capabilities (PLAN §8.1 introspection - follow-up toru P task 5)
// =============================================================================

/// The calling session's own effective bus permissions for its current org
/// - `can_read`/`can_write`/`can_admin` mirror `bus.read`/`bus.write`/
/// `bus.admin` exactly as `dispatch/bus.rs`'s `require_read`/`require_admin`
/// check them; `is_site_admin` mirrors the SEPARATE, coarser `#[policy
/// (Admin)]` tier `OffsetReset`/`AclSet`/`Quota*` require (a site admin, not
/// just an org admin with `bus.admin`). A UI gates a control on whichever of
/// these actually matches the request it is about to send, rather than
/// collapsing everything onto `is_site_admin` the way M1's first cut did.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusCapabilitiesWire {
    pub can_read: bool,
    pub can_write: bool,
    pub can_admin: bool,
    pub is_site_admin: bool,
    /// Replication factor a topic created now without an explicit
    /// `replication_factor` gets - the SAME resolution `create_topic`
    /// applies (min(3, healthy same-environment nodes) once replication is
    /// wired, otherwise 1). `0` on a peer built before this field existed.
    #[serde(default)]
    pub default_replication_factor: u32,
    /// Healthy same-environment nodes that resolution counted, this node
    /// included. `0` on a peer built before this field existed.
    #[serde(default)]
    pub node_count: u32,
    /// The `content_type` values the topic creator offers: the text formats
    /// a field policy can read (JSON, XML, HL7 v2) and
    /// `application/octet-stream`, the kind of a topic that carries Avro,
    /// Protobuf or Thrift bytes (a rule on such a topic is refused).
    #[serde(default)]
    pub content_types: Vec<String>,
    /// `schema_type` values this server can validate payloads against
    /// (every `SchemaType`) - "Dodaj wzór" offers exactly these.
    #[serde(default)]
    pub schema_types: Vec<String>,
    /// Read-side field policy actions this server applies beyond showing a
    /// field as it is: 'hide', 'mask' and 'hash'.
    #[serde(default)]
    pub field_actions: Vec<String>,
    /// The subset of `field_actions` a rule on a topic of Avro, Protobuf or
    /// Thrift messages may use: 'hide' only (a binary record shows a field
    /// whole or not at all). Empty on a peer built before this field existed.
    #[serde(default)]
    pub binary_field_actions: Vec<String>,
    /// The caller's organisation every call of this session runs in - the
    /// middle part of a topic right's id and the `?org_id=` of the REST
    /// address a system is given with its key. Empty on a peer built before
    /// this field existed.
    #[serde(default)]
    pub org_id: String,
    /// That organisation's display name; `None` when unknown to this node.
    #[serde(default)]
    pub org_name: Option<String>,
    /// The bridge kinds ('kafka' | 'mqtt' | 'amqp') this build has a driver
    /// for: a bridge of another kind can be configured but not run. Empty
    /// until the first driver is registered, and on a peer built before this
    /// field existed.
    #[serde(default)]
    pub bridge_kinds: Vec<String>,
}

/// The calling session's effective rights on ONE topic
/// (`TopicDetailResponse.access`) - the topic-level ACL resolved by the same
/// authorizer `publish`/`fetch`/admin calls use, with `can_admin` also
/// requiring the instance double lock (`bus.admin` + org Admin role).
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusTopicAccessWire {
    pub can_read: bool,
    pub can_write: bool,
    pub can_admin: bool,
}

// =============================================================================
// M2 replication wire types (SUM/tentabus/PLAN-M2.md §1f) - node cards, the
// per-partition role matrix, and failover history for the M06 "Partycje i
// repliki"/replication view. Adding to `BusPayload` alone never forces a
// `SCHEMA_VERSION` bump: `MessageBody` tags by variant name, not by index
// (§1f). Check `envelope::SCHEMA_VERSION` for the value in force.
// =============================================================================

/// One node's replication-relevant state (mirrors `bus::ReplicaNodeInfo`
/// 1:1) - the M06 node cards (role counts, reachability, last heartbeat).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusReplicaNodeWire {
    pub node_id: String,
    pub label: String,
    /// 'dev' | 'test' | 'prod' (`NodeEnvironment::as_str()`, this crate has
    /// no dependency on `tentaflow-core::bus` so the enum never crosses the
    /// wire directly - same convention as `BusTopicConfigWire.environment`).
    pub environment: String,
    pub is_local: bool,
    pub reachable: bool,
    #[serde(default)]
    pub last_heartbeat_ms_ago: Option<u64>,
    pub leader_count: u32,
    pub follower_count: u32,
    pub isr_count: u32,
    /// The node understands the forwarded requests moving leaders needs (a
    /// build of the TB-04 line); `false` also from a peer that does not
    /// report it. Appended.
    #[serde(default)]
    pub forward_capable: bool,
    /// What `forward_capable` cannot say: "capable", "lacking" (answered, and
    /// is an older build) or "unknown" (not answered yet, or no member of the
    /// instance). Absent from an older server. Appended.
    #[serde(default)]
    pub forwarding: Option<String>,
}

/// One replica's lag behind the leader (mirrors `bus::ReplicaLagInfo`) -
/// e.g. "lag 87 MiB > 64 MiB" in the M06 role matrix.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusReplicaLagWire {
    pub node_id: String,
    pub lag_bytes: u64,
    pub lag_ms: u64,
    pub reason: String,
}

/// One partition's replica/role snapshot (mirrors `bus::PartitionReplicaInfo`
/// 1:1, except `unavailable_reason` crosses as a plain string tag -
/// 'no_assignment' | 'epoch_fenced' | 'no_isr' - same string-not-enum
/// convention as every other enum-ish field in this file).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusPartitionReplicaWire {
    pub partition: u32,
    pub leader_node_id: Option<String>,
    pub leader_epoch: u32,
    pub replicas: Vec<String>,
    pub isr: Vec<String>,
    pub lagging: Vec<BusReplicaLagWire>,
    pub high_watermark: u64,
    pub log_end_offset: u64,
    pub unavailable_reason: Option<String>,
    /// The preferred leader of the partition (position 0 of `replicas`): the
    /// node it returns to after a failover. `None` for an empty replica set
    /// and from a peer that does not report it. Appended.
    #[serde(default)]
    pub preferred_leader_node_id: Option<String>,
}

/// One failover event (M06 timeline) - sourced from `audit_log`'s
/// `bus.leader.failover` entries (PLAN-M2 §1f: no dedicated table).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusFailoverEventWire {
    pub at_ms: i64,
    pub topic: String,
    pub partition: u32,
    pub from_node: Option<String>,
    pub to_node: String,
    pub from_epoch: u32,
    pub to_epoch: u32,
    pub duration_ms: u64,
    pub reason: String,
    /// Display name of whoever triggered the change - set for a manual
    /// leader transfer, `None` for an automatic failover and on a peer
    /// built before this field existed.
    #[serde(default)]
    pub actor_label: Option<String>,
}

// =============================================================================
// Lag history (B1b) - persisted per-minute samples, 24 h, node-local
// =============================================================================

/// One per-minute sample of a consumer group's position on one topic.
/// `committed_total` is the sum of the group's committed offsets over every
/// partition: the difference between two samples is what the group
/// acknowledged in between (an offset reset can make it go backwards).
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLagSampleWire {
    pub at_ms: i64,
    pub lag_total: u64,
    pub committed_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusGroupLagSeriesWire {
    pub group: String,
    pub topic: String,
    /// Oldest first.
    pub samples: Vec<BusLagSampleWire>,
    /// This node holds a replica of at least one partition of the topic, so
    /// the figures are its own and can trail the leader. `false` on a peer
    /// built before this field existed.
    #[serde(default)]
    pub from_replica: bool,
}

/// One per-minute sample of how many records wait in `__dlq.<topic>`
/// (discarded ones excluded).
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusDlqSampleWire {
    pub at_ms: i64,
    pub dlq_depth: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusTopicDlqSeriesWire {
    /// The SOURCE topic, not `__dlq.<topic>`.
    pub topic: String,
    /// Oldest first.
    pub samples: Vec<BusDlqSampleWire>,
}

// =============================================================================
// BusEnvelope - the instance-selection wrapper (plan-app-platform §3.1)
// =============================================================================

/// Every TentaBus request/response names its instance. Not `Option`: an
/// unaddressed bus request has no meaning once instances exist, and a silent
/// default is exactly the cross-instance leak plan-app-platform forbids.
/// `MessageBody::BusBody` carries this struct - not a bare `BusPayload` -
/// for BOTH directions: a response echoes the SAME `instance_id` its request
/// named (`dispatch::bus::bus_dispatch` does the echoing), so a client with
/// two open instance screens can attribute a late reply to the right one.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusEnvelope {
    /// Addon instance id (`tentabus-<8hex>`). Validated shape-only on this
    /// side of the wire (`tentaflow_core::bus::instance::BusInstanceId::
    /// parse`) - existence/enabled/permission are the dispatch gate's job.
    pub instance_id: String,
    pub payload: BusPayload,
}

// =============================================================================
// BusPayload - one MessageBody variant for the whole family
// =============================================================================

// =============================================================================
// TB-04 K5 - spreading topic leaders between nodes: the plan ("Rozłóż
// prowadzenie") and its application.
// =============================================================================

/// One move of a leader plan: every partition of the topic and of its
/// dead-letter topic that the target does not lead goes to it.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLeaderMoveWire {
    pub topic: String,
    /// The partitions of `topic`; those of `__dlq.<topic>` go with them.
    pub partitions: Vec<u32>,
    /// The node that leads most of the topic now.
    pub from_node_id: String,
    pub to_node_id: String,
    /// The target is the topic's preferred node: a return, which leaves the
    /// preferred node as it is. Any other move makes the target preferred.
    #[serde(default)]
    pub returns_to_preferred: bool,
}

/// Led partitions of one node before and after a plan.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLeaderLoadWire {
    pub node_id: String,
    pub partitions_before: u32,
    pub partitions_after: u32,
}

/// A topic the plan wanted to move and could not.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLeaderBlockerWire {
    pub topic: String,
    /// 'node_unreachable' | 'node_without_forwarding' | 'target_outside_isr'
    /// | 'target_behind' | 'consumer_group_paused' | 'no_admin_right' |
    /// 'leader_unavailable' | 'would_not_improve'.
    pub reason: String,
    #[serde(default)]
    pub node_id: Option<String>,
}

/// How one move of an applied plan ended.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLeaderMoveResultWire {
    pub topic: String,
    pub partitions: Vec<u32>,
    pub from_node_id: String,
    pub to_node_id: String,
    /// 'moved' | 'failed' | 'failed_rolled_back' | 'failed_partial' |
    /// 'not_attempted'. Only 'moved' leaves the topic on the target; after
    /// 'failed' and 'failed_rolled_back' no partition changed node.
    pub status: String,
    /// The stable `bus.*` code of what failed.
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum BusPayload {
    TopicListRequest,
    TopicListResponse {
        topics: Vec<BusTopicSummaryWire>,
    },
    TopicCreateRequest {
        name: String,
        options: BusTopicOptionsWire,
    },
    TopicCreateResponse {
        topic: BusTopicConfigWire,
    },
    TopicUpdateRequest {
        name: String,
        options: BusTopicOptionsWire,
    },
    TopicUpdateResponse {
        topic: BusTopicConfigWire,
    },
    TopicDeleteRequest {
        name: String,
    },
    TopicDeleteResponse,
    TopicDetailRequest {
        name: String,
    },
    TopicDetailResponse {
        topic: BusTopicConfigWire,
        partitions: Vec<BusPartitionInfoWire>,
        groups: Vec<BusGroupLagSummaryWire>,
        /// The caller's own rights on this topic. Without read access
        /// `partitions` and `groups` are empty (the config is still
        /// returned, like in `TopicList`). `None` on a peer built before
        /// this field existed.
        #[serde(default)]
        access: Option<BusTopicAccessWire>,
        /// Display names of the subjects allowed to administer this topic
        /// (`admin`/`*` allow rows of its ACL), so a caller WITHOUT admin
        /// rights can be told who has them. Empty = nobody below the
        /// instance administrators.
        #[serde(default)]
        admin_labels: Vec<String>,
    },

    GroupListRequest,
    GroupListResponse {
        groups: Vec<BusGroupSummaryWire>,
    },
    GroupDetailRequest {
        group: String,
        topic: String,
    },
    GroupDetailResponse {
        detail: BusGroupDetailWire,
    },
    GroupPauseRequest {
        group: String,
        topic: String,
    },
    GroupPauseResponse,
    GroupResumeRequest {
        group: String,
        topic: String,
    },
    GroupResumeResponse,
    OffsetResetRequest {
        group: String,
        topic: String,
        partition: u32,
        mode: BusOffsetResetMode,
    },
    OffsetResetResponse {
        new_offset: u64,
    },

    MessagesBrowseRequest {
        topic: String,
        /// `None` = start at the earliest retained offset on every
        /// partition. Superseded by `from_offsets` (follow-up toru P task 1)
        /// when that is non-empty; kept as the fallback so a client not yet
        /// aware of `from_offsets` still gets correct (if coarser) behavior.
        #[serde(default)]
        from_offset: Option<u64>,
        /// Per-partition starting offsets (follow-up toru P task 1) - a
        /// partition not listed here starts at its own earliest retained
        /// offset (NOT at `from_offset`, which only applies when this whole
        /// list is empty). Empty by default (`#[serde(default)]`) so a peer
        /// built before this field existed still decodes.
        #[serde(default)]
        from_offsets: Vec<BusPartitionOffsetWire>,
        /// Clamped server-side to 100 (PLAN §6.2) - applies to the TOTAL
        /// record count across every partition read, same as before.
        limit: u32,
        /// Server-side partition filter (R3-2 follow-up, `KRYTYK-M1-R3.md`):
        /// `Some(p)` restricts the peek to partition `p` alone (validated
        /// against the topic's partition count, `bus.partition_out_of_range`
        /// on a miss) instead of walking every partition. `None` keeps the
        /// unchanged multi-partition behavior. `#[serde(default)]` so a peer
        /// built before this field existed still decodes.
        #[serde(default)]
        partition: Option<u32>,
        /// Keep only the records stamped with this correlation id
        /// (`tf.correlation_id`; TB-02). A bounded scan, not an index: a page
        /// can be short or empty before the partition is exhausted, and each
        /// partition's `next_offset` says how far the scan got. `None` keeps
        /// the unfiltered read. `#[serde(default)]` so a peer built before
        /// this field existed still decodes.
        #[serde(default)]
        correlation_id: Option<String>,
    },
    MessagesBrowseResponse {
        result: BusMessagesBrowseResultWire,
    },

    DlqListRequest {
        /// The SOURCE topic (e.g. `orders.created`) - the handler derives
        /// `__dlq.orders.created` itself, matching every other DLQ request
        /// below, so the UI never has to know/construct the `__dlq.`
        /// prefix.
        source_topic: String,
        #[serde(default)]
        from_offset: Option<u64>,
        /// See `MessagesBrowseRequest::from_offsets`'s doc - same
        /// semantics, applied to the derived `__dlq.<source_topic>` topic.
        #[serde(default)]
        from_offsets: Vec<BusPartitionOffsetWire>,
        limit: u32,
        /// See `MessagesBrowseRequest::partition`'s doc - same semantics,
        /// applied to the derived `__dlq.<source_topic>` topic.
        #[serde(default)]
        partition: Option<u32>,
        /// `true` pages BACKWARDS from the newest record: each
        /// `from_offsets` entry is an EXCLUSIVE upper bound (absent = the
        /// partition's high watermark), records come back newest arrival
        /// first, and each partition's `next_offset` is the bound for the
        /// next (older) page. `false` (default, and every peer built before
        /// this field existed) keeps the oldest-first paging. Combined with
        /// the scalar `from_offset` the request is rejected
        /// (`bus.invalid_argument`) - one shared bound would skip records.
        #[serde(default)]
        newest_first: bool,
    },
    DlqListResponse {
        result: BusDlqListResultWire,
    },
    DlqRetryRequest {
        source_topic: String,
        partition: u32,
        offset: u64,
    },
    DlqRetryResponse {
        accepted: u32,
    },
    DlqDiscardRequest {
        source_topic: String,
        partition: u32,
        offset: u64,
    },
    DlqDiscardResponse,
    DlqRetryAllRequest {
        source_topic: String,
        /// Bounded batch (PLAN §6.2) - clamped server-side to 500.
        max_records: u32,
    },
    DlqRetryAllResponse {
        retried: u32,
        failed: u32,
        /// Messages rejected at write this call read and left listed:
        /// retrying them would only reject them again, so the operator is
        /// told to discard them instead.
        #[serde(default)]
        skipped_rejected: u32,
    },

    AclListRequest {
        topic: String,
    },
    AclListResponse {
        entries: Vec<BusAclEntryWire>,
    },
    AclSetRequest {
        topic: String,
        subject_type: String,
        subject_id: String,
        /// 'allow' | 'deny' | 'clear' ('clear' removes the row entirely,
        /// reverting the subject to default-allow).
        access_level: String,
        /// 'read' | 'write' | 'admin' | '*' (matches every action).
        /// Defaults to `'*'` for a pre-168 caller - see
        /// `BusAclEntryWire::action`'s doc.
        #[serde(default = "default_acl_action")]
        action: String,
    },
    AclSetResponse,

    StatsSnapshotRequest,
    StatsSnapshotResponse {
        snapshot: BusStatsSnapshotWire,
    },

    QuotaGetRequest,
    QuotaGetResponse {
        quota: BusQuotaWire,
    },
    QuotaSetRequest {
        max_topics: u32,
        max_partitions: u32,
        max_bytes_total: u64,
        produce_msgs_per_sec: u32,
        produce_bytes_per_sec: u64,
        /// `None` = leave `max_groups` unchanged (follow-up toru P task
        /// 6/7) - `#[serde(default)]` so a peer built before this field
        /// existed decodes as `None`, i.e. "unchanged", never a silent
        /// reset to some arbitrary default.
        #[serde(default)]
        max_groups: Option<u32>,
    },
    QuotaSetResponse {
        quota: BusQuotaWire,
    },

    /// Permission introspection for the UI (follow-up toru P task 5, PLAN's
    /// "brak introspekcji uprawnień w UI" gap) - one round trip on module
    /// mount so the dashboard can show/hide admin-only controls for an org
    /// admin (not just a site admin) instead of gating everything on
    /// `is_site_admin` alone. Computed with the SAME `PermissionMatrix`/
    /// `BusAuthorizer` the mutating handlers already enforce, so this is a
    /// read of the real answer, never a client-trusted guess.
    CapabilitiesRequest,
    CapabilitiesResponse {
        capabilities: BusCapabilitiesWire,
    },

    // ===== M2 replication (PLAN-M2 §1f) - `#[policy(UserSession)]`,
    // `bus.read` (`bus_dispatch`) =====
    /// Node cards + partition role matrix + failover history for the M06
    /// "Partycje i repliki" view. `topic: None` means every topic in the
    /// caller's org; `Some(name)` narrows `partitions` (and, for the
    /// RF=1-no-coordinator fallback, `nodes`' role counts too) to that one
    /// topic - see `dispatch::bus::replica_list_v1`'s doc for exactly what
    /// an absent `ReplicationCoordinator` returns.
    ReplicaListRequest {
        #[serde(default)]
        topic: Option<String>,
    },
    ReplicaListResponse {
        nodes: Vec<BusReplicaNodeWire>,
        partitions: Vec<BusPartitionReplicaWire>,
        failovers: Vec<BusFailoverEventWire>,
    },

    // ===== M2 replication (PLAN-M2 §1f) - `#[policy(Admin)]` (site admin
    // tier, `bus_dispatch_admin`) =====
    /// Admin-triggered replica-set change: one partition (`partition:
    /// Some(n)`) or the whole topic (`partition: None`).
    ReassignRequest {
        topic: String,
        #[serde(default)]
        partition: Option<u32>,
        replicas: Vec<String>,
    },
    ReassignResponse {
        /// Number of partitions whose replica set was actually changed.
        applied: u32,
    },
    /// Admin-triggered leader transfer for one partition.
    LeaderTransferRequest {
        topic: String,
        partition: u32,
        target_node_id: String,
    },
    LeaderTransferResponse {
        /// The new leader epoch after the transfer.
        leader_epoch: u32,
    },

    // ===== SUM/tentabus/POLITYKI-POL.md / POLITYKI-POL-FORMATY.md (F0) -
    // field-level access policies. List follows the ACL precedent above
    // (`bus_dispatch`, UserSession transport tier, org-admin checked inside
    // the handler); Set/Delete follow AclSetRequest's precedent (routed
    // through `bus_dispatch_admin`, site-Admin transport tier) since a
    // field policy gates exactly what PII a subject can see or write. =====
    FieldPolicyListRequest {
        topic: String,
    },
    FieldPolicyListResponse {
        policies: Vec<BusFieldPolicyWire>,
    },
    FieldPolicySetRequest {
        topic: String,
        subject_type: String,
        subject_id: String,
        /// 'write' | 'read'.
        direction: String,
        /// Every field the rule shows - as it is, masked or hashed.
        fields: Vec<String>,
        #[serde(default)]
        required_fields: Vec<String>,
        /// Fields of `fields` a READ rule shows masked / hashed (JSON, XML and
        /// HL7 v2 topics only; refused on a write rule, on a binary topic and
        /// for a field in both lists or outside `fields`). `None` - a client
        /// from before masking, which sends only `fields` - keeps the masks
        /// and hashes the stored rule already has (narrowed to `fields`);
        /// `Some(vec![])` removes them. A client that knows the fields sends
        /// `Some` always.
        #[serde(default)]
        masked_fields: Option<Vec<String>>,
        #[serde(default)]
        hashed_fields: Option<Vec<String>>,
        /// Compare-and-set against the stored row, checked in the same
        /// transaction as the write. `Some(ts)`: the rule must exist and
        /// carry exactly this `updated_at_ms` (what the list returned),
        /// otherwise `bus.field_policy_changed`. `None` together with
        /// `expect_absent == false` writes unconditionally (older clients).
        #[serde(default)]
        expected_updated_at_ms: Option<i64>,
        /// The rule must not exist yet (an "add"); a rule that appeared
        /// meanwhile is refused with `bus.field_policy_changed`. Sent
        /// together with `expected_updated_at_ms` it is `InvalidArgument`.
        #[serde(default)]
        expect_absent: bool,
    },
    FieldPolicySetResponse,
    FieldPolicyDeleteRequest {
        topic: String,
        subject_type: String,
        subject_id: String,
        direction: String,
        /// The rule must still carry exactly this `updated_at_ms` (what the
        /// list returned), checked in the delete's own transaction; a rule
        /// that changed or vanished is refused with `bus.field_policy_changed`
        /// and nothing is removed. `None` deletes unconditionally.
        #[serde(default)]
        expected_updated_at_ms: Option<i64>,
    },
    FieldPolicyDeleteResponse,

    // ===== SUM/tentabus/PLAN-F3.md §6 - schema registry. Reads (List
    // subjects/versions, Get, DerivedGet) follow the field-policy list
    // precedent above (`bus_dispatch`, UserSession transport tier,
    // `bus.admin` checked inside the handler); writes (Register,
    // CompatibilitySet, Delete) follow FieldPolicySetRequest's precedent
    // (routed through `bus_dispatch_admin`, site-Admin transport tier). =====
    SchemaSubjectListRequest {},
    SchemaSubjectListResponse {
        subjects: Vec<BusSchemaSubjectWire>,
    },
    SchemaVersionListRequest {
        subject: String,
    },
    SchemaVersionListResponse {
        versions: Vec<BusSchemaVersionWire>,
    },
    SchemaGetRequest {
        subject: String,
        #[serde(default)]
        version: Option<u32>,
    },
    SchemaGetResponse {
        schema: BusSchemaVersionWire,
        schema_text: String,
    },
    /// Derives a read-projected sub-schema from a stored field policy -
    /// does NOT accept a raw `allowed_fields` list from the wire (PLAN-F3
    /// §5.4: a caller enumerating fields via this endpoint's response shape
    /// would let anyone with read access binary-search the full schema
    /// structure).
    SchemaDerivedGetRequest {
        subject: String,
        #[serde(default)]
        version: Option<u32>,
        topic: String,
        /// 'user' | 'any'.
        subject_type: String,
        subject_id: String,
        /// 'write' | 'read'.
        direction: String,
    },
    SchemaDerivedGetResponse {
        schema_text: String,
    },
    SchemaRegisterRequest {
        subject: String,
        /// 'json_schema' | 'avro' | 'protobuf' | 'thrift' | 'xsd' | 'hl7v2_profile'.
        schema_type: String,
        schema_text: String,
        /// 'none' | 'backward' | 'forward' | 'full'; `None` = leave/default
        /// to the subject's existing (or 'none' on first registration)
        /// compatibility mode.
        #[serde(default)]
        compatibility: Option<String>,
    },
    SchemaRegisterResponse {
        version: u32,
        schema_ref_id: u32,
        deduplicated: bool,
        /// Names and values (`⟦U+XXXX⟧` for each invisible character) that the
        /// previous version spelled with one: records already written keep
        /// that spelling whatever the compatibility check said. At most 20,
        /// in order of appearance; empty for every other registration.
        #[serde(default)]
        old_spelling_kept: Vec<String>,
        /// How many such names and values there are in all, which can exceed
        /// the list.
        #[serde(default)]
        old_spelling_kept_total: u32,
    },
    SchemaCompatibilitySetRequest {
        subject: String,
        /// 'none' | 'backward' | 'forward' | 'full'.
        compatibility: String,
    },
    SchemaCompatibilitySetResponse,
    SchemaDeleteRequest {
        subject: String,
        /// With `deprecate_only`, deprecates this one version instead of the
        /// whole subject; without it, hard-deletes this one version.
        #[serde(default)]
        version: Option<u32>,
        /// `#[serde(default)]` (review finding #10) so a legacy encoder
        /// that predates this field - or any encoder that only ever sends
        /// a hard delete - decodes it as `false`, not a decode error.
        #[serde(default)]
        deprecate_only: bool,
    },
    SchemaDeleteResponse {
        /// Versions actually deleted - empty for a deprecation, which
        /// removes nothing (every version stays and keeps validating).
        removed_versions: Vec<u32>,
        /// `true` when the request was `deprecate_only`: the subject is now
        /// marked deprecated. `false` on a peer built before this field.
        #[serde(default)]
        deprecated: bool,
    },

    // ===== B1b (PLAN-UI-20260923) - persisted lag / DLQ history. `bus.read`,
    // series the caller may not consume are left out. =====
    /// At least one of `topic`/`group` is REQUIRED (`bus.invalid_argument`
    /// otherwise): a whole-instance answer would carry up to 1 440 samples
    /// for every group. `since_ms` absent = everything retained (24 h).
    /// Size bound: at most 64 group series (by group, then topic - see
    /// `LagHistoryResponse::truncated`) plus the topic's one DLQ series,
    /// each ≤ 1 440 samples of three integers - a few MB at worst, well
    /// inside the 16 MiB frame limit.
    LagHistoryRequest {
        #[serde(default)]
        topic: Option<String>,
        #[serde(default)]
        group: Option<String>,
        #[serde(default)]
        since_ms: Option<i64>,
    },
    LagHistoryResponse {
        groups: Vec<BusGroupLagSeriesWire>,
        topics: Vec<BusTopicDlqSeriesWire>,
        /// Nominal spacing of the samples, for gap detection in a chart.
        sample_interval_ms: u64,
        /// `true` when more group series matched than the 64 returned.
        #[serde(default)]
        truncated: bool,
    },

    // ===== U3 (PLAN-UI-20260923) - consumer reading place. =====
    /// READ-ONLY lookup (`bus.read` + Consume on `topic`) of the first offset
    /// of `partition` whose record timestamp is `>= ts_ms`, or the high
    /// watermark when no record is that recent. It lets the dashboard state
    /// exactly how many messages a "from a chosen time" reset would re-read
    /// or skip BEFORE the admin confirms it; it moves nothing.
    OffsetForTimestampRequest {
        topic: String,
        partition: u32,
        ts_ms: i64,
    },
    OffsetForTimestampResponse {
        offset: u64,
    },

    // ===== B3 (PLAN-UI-20260923) - subject picker and "how does … see it".
    // Both are admin tier (`bus.admin` + org Admin). =====
    /// Users, groups, addons or general API keys an administrator can name in
    /// a topic's access list or data-hiding rules, from the caller's
    /// organization only. `kind` is 'user' | 'group' | 'addon' | 'api_key';
    /// `query` narrows by a
    /// case-insensitive substring of the label (empty = everything). At most
    /// 50 entries, ordered by label; `truncated` says more matched.
    SubjectDirectoryRequest {
        kind: String,
        #[serde(default)]
        query: String,
    },
    SubjectDirectoryResponse {
        entries: Vec<BusSubjectWire>,
        #[serde(default)]
        truncated: bool,
    },
    /// The record at `(topic, partition, offset)` as the subject would read
    /// it: that subject's effective read rule (a user's own rule, else one of
    /// its groups', else the topic-wide one; a group's rule, else the
    /// topic-wide one; an addon's rule, else the topic-wide one) applied ON
    /// TOP of the caller's own, so the answer never shows a field the caller
    /// could not read. Needs admin rights on the topic as well.
    FieldPolicyPreviewRequest {
        topic: String,
        partition: u32,
        offset: u64,
        /// 'user' | 'group' | 'addon' | 'api_key' | 'any' (`subject_id` = "*").
        subject_type: String,
        subject_id: String,
    },
    FieldPolicyPreviewResponse {
        record: BusMessagePreviewWire,
        /// One entry per field of the record the caller can read, ordered
        /// by field name.
        applied: Vec<BusFieldActionWire>,
        /// `true` when the caller's own read rule hides fields the subject's
        /// rule would show, so the preview is narrower than the subject's
        /// real view.
        #[serde(default)]
        limited_by_caller: bool,
        /// `true` when a rule in play hashes a field and this node holds no key
        /// of the organization yet (it comes from an operator node), so that
        /// field is hidden in the preview instead of hashed - a different cause
        /// than `limited_by_caller`, and a different way out.
        #[serde(default)]
        hash_key_missing: bool,
    },
    /// The organization's key of hashed fields, without the key: version,
    /// age and how many rules, topics and instances hash with it (admin tier,
    /// `bus.admin` + organization Admin). For the rotation window.
    FieldHashKeyInfoRequest {},
    FieldHashKeyInfoResponse {
        key: BusFieldHashKeyWire,
    },
    /// Replaces the organization's hash key with a new one (admin tier,
    /// `bus.admin` + organization Admin; audit
    /// `bus.field_policy.hash_key.rotate`). Every hash made with the old key
    /// stops matching, in EVERY instance of the organization. Explicit:
    /// `expected_key_version` must be the version the confirmation named
    /// (`FieldHashKeyInfoResponse::key.key_version`), else
    /// `bus.field_hash_key_changed`; the default 0 never matches a key, so a
    /// request that omits it rotates nothing. Without a key:
    /// `bus.field_hash_key_not_found`.
    FieldHashKeyRotateRequest {
        #[serde(default)]
        expected_key_version: u32,
    },
    FieldHashKeyRotateResponse {
        /// The new key, with the counters as they were when it replaced the old.
        key: BusFieldHashKeyWire,
    },
    /// F4 B6: the schema to decode a record of a binary topic with, as the
    /// CALLER reads it (read tier, same right as reading the topic). `topic` is
    /// the topic read, or its `__dlq.` topic; `schema_ref_id` is the `schema_id`
    /// the record carried. A caller whose read rule hides fields is served the
    /// sub-schema of what it sees, never the full pattern; the id of a rule
    /// that changed since answers `bus.schema_not_found`.
    SchemaForRecordGetRequest {
        topic: String,
        schema_ref_id: u32,
    },
    SchemaForRecordGetResponse {
        schema: BusRecordSchemaWire,
    },
    /// F4 B6: the top-level field names of a binary pattern (read tier) - what
    /// a data-hiding rule on a topic checked with it may name. `version`
    /// `None` = the version the topic validates with.
    SchemaFieldsGetRequest {
        subject: String,
        #[serde(default)]
        version: Option<u32>,
    },
    SchemaFieldsGetResponse {
        subject: String,
        /// 'avro' | 'protobuf' | 'thrift'.
        schema_type: String,
        version: u32,
        /// In the order the pattern declares them.
        fields: Vec<String>,
    },

    // ===== TB-04 K5 - spreading topic leaders (`bus_dispatch`, org-admin
    // checked inside the handler like `LeaderTransferRequest`) =====
    /// The plan that would even out the leaders of the caller's organisation:
    /// which topics move where, what each node leads before and after, and
    /// what stops a topic from moving. `topic: Some(name)` plans only that
    /// topic. Changes nothing.
    LeaderBalancePlanRequest {
        #[serde(default)]
        topic: Option<String>,
    },
    LeaderBalancePlanResponse {
        moves: Vec<BusLeaderMoveWire>,
        per_node: Vec<BusLeaderLoadWire>,
        blockers: Vec<BusLeaderBlockerWire>,
    },
    /// Runs `moves`, one topic after the other, if they are still the plan;
    /// otherwise refused with `bus.plan_changed` and nothing moves. The first
    /// topic that fails stops the rest.
    LeaderBalanceApplyRequest {
        moves: Vec<BusLeaderMoveWire>,
    },
    LeaderBalanceApplyResponse {
        results: Vec<BusLeaderMoveResultWire>,
    },

    // ===== M5-0e - bridges to external systems (`bus_dispatch`, each one
    // gated by `bus.bridge` AND the organisation Admin role). Appended at the
    // end, every field `serde(default)`; `SCHEMA_VERSION` is not bumped. The
    // opaque configuration sections travel as JSON text (`*_json`, "" = none)
    // so the type stays `Eq` and the drivers own the shape. No variant ever
    // carries a secret back: a secret is written by `BridgeSecretSetRequest`
    // and from then on only its name, time and author are readable. =====
    /// Every bridge of the caller's organisation in this instance, with the
    /// state its nodes reported last. `blockers` names the nodes that stop a
    /// bridge from being created (see `BridgeCreateRequest`).
    BridgeListRequest {},
    BridgeListResponse {
        bridges: Vec<BusBridgeSummaryWire>,
        #[serde(default)]
        blockers: Vec<BusBridgeBlockerWire>,
        /// `false` when the status of the other nodes could not be read now:
        /// the list then shows what this node knows.
        #[serde(default)]
        status_complete: bool,
    },
    BridgeGetRequest {
        bridge_id: String,
    },
    BridgeGetResponse {
        bridge: BusBridgeDetailWire,
    },
    /// Creates a PAUSED bridge, its key (no token) and the key's rights on
    /// the topics of its routes (`out` reads, `in` writes). Refused until every
    /// node of the instance advertises bridge support
    /// (`bus.bridge_nodes_not_ready`). `confirm_unencrypted` must be `true`
    /// for a connection without TLS (`bus.bridge_unencrypted_unconfirmed`);
    /// the confirmation is audited.
    BridgeCreateRequest {
        config: BusBridgeConfigWire,
        #[serde(default)]
        confirm_unencrypted: bool,
    },
    BridgeCreateResponse {
        bridge: BusBridgeDetailWire,
    },
    /// Replaces the configuration (name and kind stay) while the stored copy
    /// still has `expected_updated_at_ms` (`bus.bridge_changed` otherwise).
    BridgeUpdateRequest {
        bridge_id: String,
        config: BusBridgeConfigWire,
        expected_updated_at_ms: i64,
        #[serde(default)]
        confirm_unencrypted: bool,
    },
    BridgeUpdateResponse {
        bridge: BusBridgeDetailWire,
        /// The connection hosts changed, so the stored secrets were cleared
        /// (they must never follow a redirected endpoint): the UI asks for them again.
        #[serde(default)]
        secrets_cleared: bool,
    },
    /// Deletes the bridge, its key, the key's rights and rules and its
    /// secrets. `confirm_name` must be the bridge's own name.
    BridgeDeleteRequest {
        bridge_id: String,
        confirm_name: String,
    },
    BridgeDeleteResponse {
        removal: BusBridgeRemovalWire,
    },
    /// Pauses or starts a bridge; touches nothing else.
    BridgeSetEnabledRequest {
        bridge_id: String,
        enabled: bool,
    },
    BridgeSetEnabledResponse {
        bridge: BusBridgeDetailWire,
    },
    /// Write-only. The answer lists which secrets are set, never a value.
    BridgeSecretSetRequest {
        bridge_id: String,
        name: String,
        value: BusBridgeSecretValue,
    },
    BridgeSecretSetResponse {
        secrets: Vec<BusBridgeSecretWire>,
    },
    BridgeSecretClearRequest {
        bridge_id: String,
        name: String,
    },
    BridgeSecretClearResponse {
        secrets: Vec<BusBridgeSecretWire>,
    },
    /// Adds a route (`route.route_id` empty) or replaces one (its id), with
    /// the same compare-and-set and rights handling as an update.
    BridgeRouteSetRequest {
        bridge_id: String,
        route: BusBridgeRouteWire,
        expected_updated_at_ms: i64,
    },
    BridgeRouteSetResponse {
        bridge: BusBridgeDetailWire,
        route_id: String,
    },
    BridgeRouteRemoveRequest {
        bridge_id: String,
        route_id: String,
        expected_updated_at_ms: i64,
    },
    BridgeRouteRemoveResponse {
        bridge: BusBridgeDetailWire,
        /// Consumer groups of the route (its out pump's offsets) that go
        /// with it; they are gone from the Consumers tab within seconds.
        #[serde(default)]
        consumers_removed: u32,
    },
    /// The latest snapshot of every node for one bridge, plus what this node
    /// kept locally (`include_history`: the last 24 hours in 15-minute
    /// points; `include_journal`: the last 50 audit entries of the bridge).
    BridgeStatusRequest {
        bridge_id: String,
        #[serde(default)]
        include_history: bool,
        #[serde(default)]
        include_journal: bool,
    },
    BridgeStatusResponse {
        bridge_id: String,
        status: Vec<BusBridgeNodeStatusWire>,
        #[serde(default)]
        status_complete: bool,
        #[serde(default)]
        history: Vec<BusBridgeHistoryPointWire>,
        #[serde(default)]
        journal: Vec<BusBridgeJournalEntryWire>,
    },
    /// Tries the connection from THIS node, step by step; changes nothing.
    /// Name a stored bridge (`bridge_id`) or a `draft` (the wizard), with
    /// the secrets typed so far in `secrets` (used for this call only).
    BridgeTestRequest {
        #[serde(default)]
        bridge_id: Option<String>,
        #[serde(default)]
        draft: Option<BusBridgeConfigWire>,
        #[serde(default)]
        secrets: Vec<BusBridgeSecretInputWire>,
    },
    BridgeTestResponse {
        ok: bool,
        node_id: String,
        node_label: String,
        steps: Vec<BusBridgeTestStepWire>,
    },
    /// Switches the key of a bridge on or off (`active`) without touching
    /// its rights or its bridge. Off: the bridge reports `key_disabled` and
    /// stops; on: it starts again by itself. Audited as
    /// `bus.bridge.key_disable` / `bus.bridge.key_enable`.
    BridgeKeySetActiveRequest {
        bridge_id: String,
        active: bool,
    },
    BridgeKeySetActiveResponse {
        bridge: BusBridgeDetailWire,
    },
    /// Moves the read position of an `in` route of a Kafka bridge (all of
    /// its partitions at once). `to` is `earliest`, `latest` or `timestamp`
    /// (then `at_ms` names the time). Answers with the new positions.
    BridgeCursorResetRequest {
        bridge_id: String,
        route_id: String,
        to: String,
        #[serde(default)]
        at_ms: Option<i64>,
    },
    BridgeCursorResetResponse {
        route_id: String,
        /// The epoch the new positions were written under.
        epoch: u32,
        positions: Vec<BusBridgeSourcePositionWire>,
    },
}

// =============================================================================
// Bridges (PLAN-M5-MOSTKI.md section 15). JSON sections are text so the types
// stay `Eq` and the drivers own their shape.
// =============================================================================

fn bridge_default_true() -> bool {
    true
}

/// A secret on its way in. `Debug` never shows it, so a logged request or a
/// failed assertion cannot leak it; there is no way to read one back.
#[derive(Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeSecretValue {
    pub value: String,
}

impl BusBridgeSecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
        }
    }

    /// The text, for the code that is about to store or use it.
    pub fn expose(&self) -> &str {
        &self.value
    }
}

impl std::fmt::Debug for BusBridgeSecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BusBridgeSecretValue(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeSecretInputWire {
    pub name: String,
    pub value: BusBridgeSecretValue,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeRouteWire {
    /// Empty on a new route: the server mints it.
    #[serde(default)]
    pub route_id: String,
    /// 'out' (TentaBus to the external system) | 'in'.
    pub direction: String,
    pub topic: String,
    #[serde(default = "bridge_default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub external_json: String,
    #[serde(default)]
    pub mapping_json: String,
    #[serde(default)]
    pub loop_guard_json: String,
    #[serde(default)]
    pub on_reject_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeConfigWire {
    pub name: String,
    /// 'kafka' | 'mqtt' | 'amqp'.
    pub kind: String,
    /// 'dev' | 'test' | 'prod'; empty = the environment of this node.
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub endpoint_json: String,
    #[serde(default)]
    pub tls_json: String,
    #[serde(default)]
    pub auth_json: String,
    #[serde(default)]
    pub limits_json: String,
    #[serde(default)]
    pub routes: Vec<BusBridgeRouteWire>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeErrorWire {
    /// A short stable token (`auth_refused`, `connect_failed`, ...).
    pub code: String,
    /// One clipped line written by the runtime; never a secret.
    pub text: String,
    pub ms: i64,
    #[serde(default)]
    pub route_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeRouteStatusWire {
    pub route_id: String,
    pub direction: String,
    pub topic: String,
    /// The `BridgeState` token (`running`, `idle`, `reconnecting`,
    /// `access_refused`, `key_disabled`, `key_missing`, `paused_by_admin`,
    /// `bridge_disabled`, `environment_mismatch`, `config_invalid`,
    /// `driver_unavailable`, `waiting_for_replication`).
    pub state: String,
    pub since_ms: i64,
    #[serde(default)]
    pub detail: Option<String>,
    /// Records waiting to be sent (`out`); 0 for `in`.
    pub lag: u64,
    /// Counters since the pump started on that node.
    pub msgs: u64,
    pub bytes: u64,
    pub errors: u64,
    pub rejected: u64,
    pub dropped: u64,
    pub loop_dropped: u64,
    pub gap_msgs: u64,
    pub inflight_bytes: u64,
    pub last_ok_ms: i64,
    #[serde(default)]
    pub last_error: Option<BusBridgeErrorWire>,
    /// Stable token of `detail`, like `BusBridgeNodeStatusWire::detail_code`.
    #[serde(default)]
    pub detail_code: Option<String>,
    /// How far an `in` route has read each partition of its source (Kafka);
    /// `lag` is the sum of what is left (`high_watermark - next_offset`).
    #[serde(default)]
    pub source_positions: Vec<BusBridgeSourcePositionWire>,
    /// The last time an administrator moved the read position.
    #[serde(default)]
    pub cursor_reset: Option<BusBridgeCursorResetWire>,
    /// `in` messages acknowledged without a write because the topic already
    /// held them (a replay after a restart).
    #[serde(default)]
    pub deduplicated: u64,
    /// `in` messages acknowledged without a write because their source stream
    /// had moved to a newer epoch after they were read (a stale position).
    #[serde(default)]
    pub fenced: u64,
}

/// The read position of one partition of the source of an `in` route.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeSourcePositionWire {
    pub topic: String,
    pub partition: i32,
    /// The offset of the next record to read; everything before it is in
    /// TentaBus.
    pub next_offset: i64,
    /// The end of the partition at the source, as last seen (never below
    /// `next_offset`).
    pub high_watermark: i64,
    /// The source's timestamp (ms) of the last record behind `next_offset`.
    pub last_ts_ms: i64,
}

/// Who moved the read position of a route by hand, and when.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeCursorResetWire {
    pub at_ms: i64,
    /// The display name of the user, empty when it cannot be resolved.
    pub user_label: String,
    /// `earliest`, `latest` or `timestamp`.
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeNodeStatusWire {
    pub node_id: String,
    #[serde(default)]
    pub node_label: String,
    pub is_local: bool,
    /// When the node made the snapshot.
    pub ts_ms: i64,
    /// The snapshot is older than a minute: the node stopped reporting.
    pub stale: bool,
    /// The `generation` of the configuration the snapshot ran; differs from
    /// the stored one while the node has not picked up a change yet.
    pub generation: i64,
    pub state: String,
    pub since_ms: i64,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub cert_expires_ms: Option<i64>,
    pub routes: Vec<BusBridgeRouteStatusWire>,
    /// The protocol and version the node's connection runs ("mqtt 5").
    /// Last in the struct: a later field with a default never shifts the
    /// ones before it.
    #[serde(default)]
    pub protocol: Option<String>,
    /// Stable token of `detail` when the runtime knows the reason
    /// (`topic_environment_mismatch`, `bridge_environment_mismatch`,
    /// `secret_missing`, ...); `detail` then holds `key=value` facts. `None`
    /// for a free-text detail.
    #[serde(default)]
    pub detail_code: Option<String>,
}

/// A secret that is set. Never its value.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeSecretWire {
    pub name: String,
    pub set_at_ms: i64,
    #[serde(default)]
    pub set_by: Option<String>,
    #[serde(default)]
    pub set_by_label: Option<String>,
}

/// A node that stops a bridge from being created.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeBlockerWire {
    pub node_id: String,
    #[serde(default)]
    pub node_label: String,
    /// 'lacks_bridge_support' (an older build) | 'not_answering' (asked, no answer) |
    /// 'unchecked' (not asked: a list never probes) | 'membership_unknown'.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeSummaryWire {
    pub bridge_id: String,
    pub name: String,
    pub kind: String,
    pub environment: String,
    pub enabled: bool,
    pub key_uid: String,
    /// The first configured host and port, "" when none.
    #[serde(default)]
    pub address: String,
    /// Hosts beyond the first.
    #[serde(default)]
    pub extra_hosts: u32,
    /// `tls.mode` of the configuration ('off' | 'server' | 'mutual').
    #[serde(default)]
    pub tls_mode: String,
    #[serde(default)]
    pub routes_out: u32,
    #[serde(default)]
    pub routes_in: u32,
    /// The most telling state across the nodes (a `BridgeState` token),
    /// `bridge_disabled` for a paused bridge nobody reported on, `no_report`
    /// when it should run and no node has said anything yet.
    pub state: String,
    pub state_since_ms: i64,
    #[serde(default)]
    pub state_detail: Option<String>,
    /// Nodes whose latest snapshot is fresh and not `idle`.
    #[serde(default)]
    pub hosting_nodes: u32,
    /// Sum of the route lags of the fresh snapshots.
    #[serde(default)]
    pub lag_total: u64,
    /// Sum of the message counters of the fresh snapshots; a client derives a
    /// rate from two reads.
    #[serde(default)]
    pub msgs_total: u64,
    /// When the newest snapshot counted above was made.
    #[serde(default)]
    pub reported_at_ms: i64,
    #[serde(default)]
    pub last_error: Option<BusBridgeErrorWire>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub created_by_label: Option<String>,
    /// Stable token of `state_detail`, like `BusBridgeNodeStatusWire::detail_code`.
    #[serde(default)]
    pub state_detail_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeDetailWire {
    pub bridge_id: String,
    pub enabled: bool,
    pub config: BusBridgeConfigWire,
    pub key_uid: String,
    /// `false` when the key of the bridge is deactivated or gone.
    pub key_active: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub generation: i64,
    #[serde(default)]
    pub created_by_label: Option<String>,
    /// Every name a secret can have; `secrets` holds the ones that are set.
    #[serde(default)]
    pub secret_names: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<BusBridgeSecretWire>,
    #[serde(default)]
    pub status: Vec<BusBridgeNodeStatusWire>,
    #[serde(default)]
    pub status_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeRemovalWire {
    pub key_uid: String,
    pub rights_removed: u32,
    pub policies_removed: u32,
    /// The key was not a bridge key any more and was left alone.
    pub key_kept: bool,
    /// Consumer groups of the bridge's routes that go with it.
    #[serde(default)]
    pub consumers_removed: u32,
    /// The bridge had a cursor topic (the saved read positions of its Kafka
    /// `in` routes) when it was deleted, and its deletion is scheduled: every
    /// node's supervisor removes the topic once its pumps have ended, and
    /// logs a failure (it is not retried after a restart).
    #[serde(default)]
    pub cursor_removed: bool,
}

/// One point of the 24-hour chart, from this node's own samples, summed over
/// the routes of the bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeHistoryPointWire {
    pub ts_ms: i64,
    pub lag: u64,
    pub out_msgs: u64,
    pub in_msgs: u64,
    pub errors: u64,
}

/// One audit entry of a bridge, newest first. Never a payload or a secret.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeJournalEntryWire {
    /// `YYYY-MM-DD HH:MM:SS` in UTC, as the audit log stores it. Prefer `ts_ms`.
    pub ts: String,
    /// `bus.bridge.*` action.
    pub action: String,
    #[serde(default)]
    pub actor_label: Option<String>,
    /// The raw audit text; for display use `code` and `facts`.
    #[serde(default)]
    pub details: String,
    /// When it happened, in Unix milliseconds (0 when `ts` does not parse).
    #[serde(default)]
    pub ts_ms: i64,
    /// The action without its `bus.bridge.` prefix: `create`, `update`,
    /// `route_add`, `route_change`, `route_remove`, `connection_change`,
    /// `enable`, `disable`, `key_disable`, `key_enable`, `secret_set`,
    /// `secret_clear`, `delete`, `state`, `delivery_failed`, `loop_dropped`, ...
    #[serde(default)]
    pub code: String,
    /// The safe details, as facts a client translates (see the plan, 15.9).
    #[serde(default)]
    pub facts: Vec<BusBridgeFactWire>,
}

/// One `key=value` fact of a journal entry. Only whitelisted keys appear and
/// values are short plain tokens; never a secret, a route id or a mapping.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeFactWire {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusBridgeTestStepWire {
    /// 'config' | 'driver' | 'address' | 'tls' | 'connect'.
    pub step: String,
    pub ok: bool,
    pub ms: u32,
    /// Stable token of the outcome (`ok`, `config_invalid`,
    /// `driver_unavailable`, `address_not_allowed`, `tls_invalid`,
    /// `auth_refused`, `connect_failed`, `skipped`).
    pub message_code: String,
    /// Stable token of what to do about a failure ("" when none).
    #[serde(default)]
    pub hint_code: String,
    /// `key=value` facts that are safe to show (a count, a date); never a
    /// secret, never text a server sent.
    #[serde(default)]
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MessageBody;

    /// Round-trips one `BusPayload` variant through `MessageBody::BusBody` +
    /// CBOR encode/decode, asserting the decoded value matches the original -
    /// same shape as every other payload family's
    /// `message_body_*_round_trip` test in this crate. Wraps in a
    /// `BusEnvelope` with a fixed test instance id (plan-app-platform §3.1)
    /// so every existing payload-shape test stays unchanged and this is the
    /// ONE place that needs to know about the envelope at all.
    fn round_trip(payload: BusPayload) {
        let envelope = BusEnvelope {
            instance_id: "tentabus-00000001".to_string(),
            payload,
        };
        let body = MessageBody::BusBody(envelope.clone());
        let bytes = crate::cbor::encode(&body).expect("encode");
        let decoded = crate::cbor::decode::<MessageBody>(&bytes).expect("decode");
        match decoded {
            MessageBody::BusBody(e) => assert_eq!(e, envelope),
            other => panic!("expected BusBody, got {other:?}"),
        }
    }

    #[test]
    fn bus_envelope_round_trip_carries_the_instance_id() {
        let envelope = BusEnvelope {
            instance_id: "tentabus-deadbeef".to_string(),
            payload: BusPayload::TopicListRequest,
        };
        let body = MessageBody::BusBody(envelope.clone());
        let bytes = crate::cbor::encode(&body).expect("encode");
        let decoded = crate::cbor::decode::<MessageBody>(&bytes).expect("decode");
        match decoded {
            MessageBody::BusBody(e) => {
                assert_eq!(e.instance_id, "tentabus-deadbeef");
                assert_eq!(e, envelope);
            }
            other => panic!("expected BusBody, got {other:?}"),
        }
    }

    fn sample_topic_options() -> BusTopicOptionsWire {
        BusTopicOptionsWire {
            partitions: Some(8),
            retention_ms: Some(604_800_000),
            retention_bytes_per_partition: Some(10 * 1024 * 1024 * 1024),
            cleanup_policy: Some("delete".to_string()),
            delivery: Some("at_least_once".to_string()),
            idempotency_key: None,
            dedup_window_ms: Some(86_400_000),
            max_delivery_attempts: Some(5),
            retry_backoff_ms: Some(1000),
            schema_id: None,
            validation: Some("off".to_string()),
            content_type: Some("application/octet-stream".to_string()),
            replication_factor: Some(3),
            acks: Some("quorum".to_string()),
            durability: Some("fsync_batch_full".to_string()),
            durability_class: Some("critical".to_string()),
            max_inline_bytes: Some(1024 * 1024),
            compression: Some("lz4".to_string()),
            description: Some("Nowe badania z PACS".to_string()),
        }
    }

    fn sample_topic_config() -> BusTopicConfigWire {
        BusTopicConfigWire {
            name: "pacs.badania.nowe".to_string(),
            partitions: 8,
            retention_ms: 604_800_000,
            retention_bytes_per_partition: 10 * 1024 * 1024 * 1024,
            cleanup_policy: "delete".to_string(),
            delivery: "at_least_once".to_string(),
            idempotency_key: None,
            dedup_window_ms: 86_400_000,
            max_delivery_attempts: 5,
            retry_backoff_ms: 1000,
            schema_id: None,
            validation: "off".to_string(),
            content_type: "application/octet-stream".to_string(),
            replication_factor: 3,
            acks: "quorum".to_string(),
            durability: "fsync_batch_full".to_string(),
            durability_class: "critical".to_string(),
            durability_explicit: false,
            max_inline_bytes: 1024 * 1024,
            compression: "lz4".to_string(),
            environment: "prod".to_string(),
            created_at_ms: 1,
            updated_at_ms: 2,
            description: "Nowe badania z PACS".to_string(),
            created_by: Some("api_key:k-1".to_string()),
            created_by_label: Some("Integracja PACS".to_string()),
        }
    }

    #[test]
    fn topic_list_round_trip() {
        round_trip(BusPayload::TopicListRequest);
        round_trip(BusPayload::TopicListResponse {
            topics: vec![BusTopicSummaryWire {
                name: "pacs.badania.nowe".to_string(),
                partitions: 8,
                retention_ms: 604_800_000,
                replication_factor: 3,
                acks: "quorum".to_string(),
                environment: "prod".to_string(),
                cleanup_policy: "delete".to_string(),
                created_at_ms: 1,
                updated_at_ms: 2,
                is_dlq: false,
                durability: "fsync_interval:50".to_string(),
                durability_class: "standard".to_string(),
                durability_explicit: false,
                content_type: "application/hl7-v2".to_string(),
                schema_id: Some("wynik-badania".to_string()),
            }],
        });
    }

    #[test]
    fn topic_create_round_trip() {
        round_trip(BusPayload::TopicCreateRequest {
            name: "pacs.badania.nowe".to_string(),
            options: sample_topic_options(),
        });
        round_trip(BusPayload::TopicCreateResponse {
            topic: sample_topic_config(),
        });
    }

    #[test]
    fn topic_update_round_trip() {
        round_trip(BusPayload::TopicUpdateRequest {
            name: "pacs.badania.nowe".to_string(),
            options: sample_topic_options(),
        });
        round_trip(BusPayload::TopicUpdateResponse {
            topic: sample_topic_config(),
        });
    }

    /// Owner decision B: `fsync_interval:<ms>` (`DurabilityClass::Standard`'s
    /// Prod/Test policy) round-trips through CBOR like every other wire
    /// string, and `durability_class` travels alongside it.
    #[test]
    fn topic_create_round_trip_with_fsync_interval_durability() {
        let mut options = sample_topic_options();
        options.durability = Some("fsync_interval:50".to_string());
        options.durability_class = Some("standard".to_string());
        round_trip(BusPayload::TopicCreateRequest {
            name: "pacs.badania.nowe".to_string(),
            options,
        });

        let mut topic = sample_topic_config();
        topic.durability = "fsync_interval:50".to_string();
        topic.durability_class = "standard".to_string();
        round_trip(BusPayload::TopicCreateResponse { topic });
    }

    /// v143: `durability_explicit` on `BusTopicConfigWire` and the three
    /// durability fields on `BusTopicSummaryWire` all round-trip, and the
    /// `durability: "auto"` update sentinel is just a plain string on the
    /// wire (`TopicUpdateRequest` never itself validates it - that is
    /// `dispatch/bus.rs`'s job).
    #[test]
    fn topic_config_durability_explicit_round_trips() {
        let mut topic = sample_topic_config();
        topic.durability = "os".to_string();
        topic.durability_class = "standard".to_string();
        topic.durability_explicit = true;
        round_trip(BusPayload::TopicUpdateResponse { topic });
    }

    #[test]
    fn topic_summary_durability_fields_round_trip() {
        round_trip(BusPayload::TopicListResponse {
            topics: vec![BusTopicSummaryWire {
                name: "krytyk.crit".to_string(),
                partitions: 8,
                retention_ms: 604_800_000,
                replication_factor: 1,
                acks: "leader".to_string(),
                environment: "prod".to_string(),
                cleanup_policy: "delete".to_string(),
                created_at_ms: 1,
                updated_at_ms: 2,
                is_dlq: false,
                durability: "fsync_batch_full".to_string(),
                durability_class: "critical".to_string(),
                durability_explicit: false,
                content_type: "application/json".to_string(),
                schema_id: None,
            }],
        });
    }

    #[test]
    fn topic_update_request_with_auto_durability_sentinel_round_trips() {
        let mut options = sample_topic_options();
        options.durability = Some("auto".to_string());
        options.durability_class = None;
        round_trip(BusPayload::TopicUpdateRequest {
            name: "pacs.badania.nowe".to_string(),
            options,
        });
    }

    #[test]
    fn topic_delete_round_trip() {
        round_trip(BusPayload::TopicDeleteRequest {
            name: "pacs.badania.nowe".to_string(),
        });
        round_trip(BusPayload::TopicDeleteResponse);
    }

    #[test]
    fn topic_detail_round_trip() {
        round_trip(BusPayload::TopicDetailRequest {
            name: "pacs.badania.nowe".to_string(),
        });
        round_trip(BusPayload::TopicDetailResponse {
            topic: sample_topic_config(),
            partitions: vec![BusPartitionInfoWire {
                partition: 0,
                log_end_offset: 1234,
                earliest_offset: 0,
                size_bytes: 4096,
                segments: 2,
                leader_node_id: Some("gcm-core-01".to_string()),
                leader_epoch: 3,
                isr_count: 2,
                replica_count: 3,
                high_watermark: 1234,
                earliest_timestamp_ms: Some(1_756_000_000_000),
            }],
            groups: vec![BusGroupLagSummaryWire {
                group: "radiologia-worker".to_string(),
                lag_total: 87,
                from_replica: true,
            }],
            access: Some(BusTopicAccessWire {
                can_read: true,
                can_write: false,
                can_admin: false,
            }),
            admin_labels: vec!["Anna Kowalska".to_string()],
        });
    }

    #[test]
    fn group_list_round_trip() {
        round_trip(BusPayload::GroupListRequest);
        round_trip(BusPayload::GroupListResponse {
            groups: vec![BusGroupSummaryWire {
                group: "radiologia-worker".to_string(),
                topic: "pacs.badania.nowe".to_string(),
                commit_mode: "auto_after_success".to_string(),
                paused: false,
                created_at_ms: 1,
                updated_at_ms: 2,
                lag_total: Some(18_420),
                can_admin: true,
                key_name: Some("Portal wyników".to_string()),
                key_gone: false,
                from_replica: true,
            }],
        });
    }

    #[test]
    fn group_detail_round_trip() {
        round_trip(BusPayload::GroupDetailRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
        });
        round_trip(BusPayload::GroupDetailResponse {
            detail: BusGroupDetailWire {
                group: "radiologia-worker".to_string(),
                topic: "pacs.badania.nowe".to_string(),
                commit_mode: "auto_after_success".to_string(),
                paused: false,
                partitions: vec![BusGroupPartitionDetailWire {
                    partition: 0,
                    committed_offset: 100,
                    lag: 5,
                }],
                key_name: None,
                key_gone: true,
                from_replica: true,
            },
        });
    }

    #[test]
    fn group_pause_resume_round_trip() {
        round_trip(BusPayload::GroupPauseRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
        });
        round_trip(BusPayload::GroupPauseResponse);
        round_trip(BusPayload::GroupResumeRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
        });
        round_trip(BusPayload::GroupResumeResponse);
    }

    #[test]
    fn offset_reset_round_trip() {
        round_trip(BusPayload::OffsetResetRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
            partition: 0,
            mode: BusOffsetResetMode::Earliest,
        });
        round_trip(BusPayload::OffsetResetRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
            partition: 0,
            mode: BusOffsetResetMode::Latest,
        });
        round_trip(BusPayload::OffsetResetRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
            partition: 0,
            mode: BusOffsetResetMode::Explicit { offset: 42 },
        });
        round_trip(BusPayload::OffsetResetRequest {
            group: "radiologia-worker".to_string(),
            topic: "pacs.badania.nowe".to_string(),
            partition: 0,
            mode: BusOffsetResetMode::Timestamp {
                ts_ms: 1_700_000_000_000,
            },
        });
        round_trip(BusPayload::OffsetResetResponse { new_offset: 42 });
    }

    #[test]
    fn messages_browse_round_trip() {
        round_trip(BusPayload::MessagesBrowseRequest {
            topic: "pacs.badania.nowe".to_string(),
            from_offset: Some(10),
            from_offsets: vec![
                BusPartitionOffsetWire {
                    partition: 0,
                    offset: 10,
                },
                BusPartitionOffsetWire {
                    partition: 1,
                    offset: 0,
                },
            ],
            limit: 50,
            partition: Some(1),
            correlation_id: Some("chain-1".to_string()),
        });
        round_trip(BusPayload::MessagesBrowseResponse {
            result: BusMessagesBrowseResultWire {
                records: vec![BusMessagePreviewWire {
                    partition: 0,
                    offset: 10,
                    timestamp_ms: 1000,
                    key: vec![1, 2, 3],
                    headers: vec![BusHeaderWire {
                        key: "tf.org".to_string(),
                        value: b"org-1".to_vec(),
                    }],
                    payload_preview: vec![0xde, 0xad, 0xbe, 0xef],
                    is_blob_ref: false,
                    truncated: false,
                    schema_ref_id: 77,
                }],
                has_more: true,
                next_offset: 11,
                partitions: vec![BusBrowsePartitionInfoWire {
                    partition: 0,
                    earliest_offset: 0,
                    high_watermark: 100,
                    next_offset: 11,
                    has_more: true,
                    from_replica: true,
                }],
            },
        });
    }

    #[test]
    fn dlq_list_round_trip() {
        round_trip(BusPayload::DlqListRequest {
            source_topic: "lab.wyniki.scchs".to_string(),
            from_offset: None,
            from_offsets: vec![],
            limit: 46,
            partition: None,
            newest_first: true,
        });
        round_trip(BusPayload::DlqListResponse {
            result: BusDlqListResultWire {
                records: vec![BusDlqRecordWire {
                    partition: 0,
                    offset: 5,
                    timestamp_ms: 2000,
                    key: vec![],
                    headers: vec![BusHeaderWire {
                        key: "dlq.reason".to_string(),
                        value: b"consumer_error".to_vec(),
                    }],
                    payload_preview: vec![1, 2, 3],
                    is_blob_ref: false,
                    truncated: true,
                    schema_ref_id: 0,
                }],
                has_more: false,
                next_offset: 6,
                partitions: vec![BusBrowsePartitionInfoWire {
                    partition: 0,
                    earliest_offset: 0,
                    high_watermark: 6,
                    next_offset: 6,
                    has_more: false,
                    from_replica: false,
                }],
            },
        });
    }

    #[test]
    fn dlq_retry_and_discard_round_trip() {
        round_trip(BusPayload::DlqRetryRequest {
            source_topic: "lab.wyniki.scchs".to_string(),
            partition: 0,
            offset: 5,
        });
        round_trip(BusPayload::DlqRetryResponse { accepted: 1 });
        round_trip(BusPayload::DlqDiscardRequest {
            source_topic: "lab.wyniki.scchs".to_string(),
            partition: 0,
            offset: 5,
        });
        round_trip(BusPayload::DlqDiscardResponse);
        round_trip(BusPayload::DlqRetryAllRequest {
            source_topic: "lab.wyniki.scchs".to_string(),
            max_records: 46,
        });
        round_trip(BusPayload::DlqRetryAllResponse {
            retried: 40,
            failed: 6,
            skipped_rejected: 3,
        });
    }

    #[test]
    fn acl_round_trip() {
        round_trip(BusPayload::AclListRequest {
            topic: "pacs.badania.nowe".to_string(),
        });
        round_trip(BusPayload::AclListResponse {
            entries: vec![BusAclEntryWire {
                subject_type: "group".to_string(),
                subject_id: "g-1".to_string(),
                access_level: "allow".to_string(),
                action: "read".to_string(),
                subject_label: Some("Lekarze".to_string()),
                member_count: Some(12),
            }],
        });
        round_trip(BusPayload::AclSetRequest {
            topic: "pacs.badania.nowe".to_string(),
            subject_type: "user".to_string(),
            subject_id: "u-1".to_string(),
            access_level: "deny".to_string(),
            action: "write".to_string(),
        });
        round_trip(BusPayload::AclSetResponse);
    }

    /// A pre-168 peer's `AclSetRequest`/`BusAclEntryWire` (no `action` field
    /// on the wire) must decode to `'*'` - the only meaning either shape
    /// ever had before this rung.
    #[test]
    fn acl_wire_shapes_without_action_field_default_to_wildcard() {
        #[derive(SerdeSerialize)]
        struct LegacyAclEntry {
            subject_type: String,
            subject_id: String,
            access_level: String,
        }
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            AclListResponse {
                entries: Vec<LegacyAclEntry>,
            },
            AclSetRequest {
                topic: String,
                subject_type: String,
                subject_id: String,
                access_level: String,
            },
        }

        let legacy_list = LegacyBusPayload::AclListResponse {
            entries: vec![LegacyAclEntry {
                subject_type: "user".to_string(),
                subject_id: "u-1".to_string(),
                access_level: "allow".to_string(),
            }],
        };
        let bytes = crate::cbor::encode(&legacy_list).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::AclListResponse {
                entries: vec![BusAclEntryWire {
                    subject_type: "user".to_string(),
                    subject_id: "u-1".to_string(),
                    access_level: "allow".to_string(),
                    action: "*".to_string(),
                    subject_label: None,
                    member_count: None,
                }],
            }
        );

        let legacy_set = LegacyBusPayload::AclSetRequest {
            topic: "pacs.badania.nowe".to_string(),
            subject_type: "user".to_string(),
            subject_id: "u-1".to_string(),
            access_level: "deny".to_string(),
        };
        let bytes = crate::cbor::encode(&legacy_set).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::AclSetRequest {
                topic: "pacs.badania.nowe".to_string(),
                subject_type: "user".to_string(),
                subject_id: "u-1".to_string(),
                access_level: "deny".to_string(),
                action: "*".to_string(),
            }
        );
    }

    #[test]
    fn stats_snapshot_round_trip() {
        round_trip(BusPayload::StatsSnapshotRequest);
        round_trip(BusPayload::StatsSnapshotResponse {
            snapshot: BusStatsSnapshotWire {
                topic_count: 6,
                dlq_topic_count: 3,
                partition_count_total: 48,
                group_count: 9,
                paused_group_count: 1,
                total_msgs_in_per_sec: 120,
                total_bytes_in_per_sec: 4096,
                total_bytes_on_disk: 1024 * 1024,
                total_lag: 42,
                total_dlq_depth: 3,
                topics: vec![BusTopicStatsWire {
                    topic: "pacs.badania.nowe".to_string(),
                    msgs_in_per_sec: 120,
                    bytes_in_per_sec: 4096,
                    total_bytes_on_disk: 1024 * 1024,
                    total_lag: 42,
                    dlq_depth: 3,
                    dlq_last_hour: 2,
                    dlq_last_at_ms: Some(1_756_000_000_000),
                }],
                groups: vec![BusGroupStatsWire {
                    group: "radiologia-worker".to_string(),
                    topic: "pacs.badania.nowe".to_string(),
                    lag_total: Some(42),
                    paused: false,
                    lag_rising_since_ms: Some(1_755_999_000_000),
                    consume_rate_per_min: Some(24_000),
                    key_name: None,
                    key_gone: false,
                }],
            },
        });
    }

    /// `#[serde(default)]` on every new `BusStatsSnapshotWire` field means a
    /// peer built before they existed still decodes - regression guard for
    /// follow-up toru P task 3.
    #[test]
    fn stats_snapshot_new_fields_default_when_absent() {
        #[derive(SerdeSerialize)]
        struct LegacySnapshot {
            topic_count: u32,
            dlq_topic_count: u32,
            partition_count_total: u32,
            group_count: u32,
            paused_group_count: u32,
        }
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            StatsSnapshotResponse { snapshot: LegacySnapshot },
        }

        let legacy = LegacyBusPayload::StatsSnapshotResponse {
            snapshot: LegacySnapshot {
                topic_count: 6,
                dlq_topic_count: 3,
                partition_count_total: 48,
                group_count: 9,
                paused_group_count: 1,
            },
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::StatsSnapshotResponse {
                snapshot: BusStatsSnapshotWire {
                    topic_count: 6,
                    dlq_topic_count: 3,
                    partition_count_total: 48,
                    group_count: 9,
                    paused_group_count: 1,
                    total_msgs_in_per_sec: 0,
                    total_bytes_in_per_sec: 0,
                    total_bytes_on_disk: 0,
                    total_lag: 0,
                    total_dlq_depth: 0,
                    topics: vec![],
                    groups: vec![],
                }
            }
        );
    }

    #[test]
    fn quota_round_trip() {
        round_trip(BusPayload::QuotaGetRequest);
        round_trip(BusPayload::QuotaGetResponse {
            quota: BusQuotaWire {
                max_topics: 100,
                max_partitions: 1024,
                max_bytes_total: 1024 * 1024 * 1024 * 1024,
                produce_msgs_per_sec: None,
                produce_bytes_per_sec: None,
                max_groups: 1000,
            },
        });
        round_trip(BusPayload::QuotaSetRequest {
            max_topics: 200,
            max_partitions: 2048,
            max_bytes_total: 2 * 1024 * 1024 * 1024 * 1024,
            produce_msgs_per_sec: 200_000,
            produce_bytes_per_sec: 2 * 1024 * 1024 * 1024,
            max_groups: Some(500),
        });
        round_trip(BusPayload::QuotaSetRequest {
            max_topics: 200,
            max_partitions: 2048,
            max_bytes_total: 2 * 1024 * 1024 * 1024 * 1024,
            produce_msgs_per_sec: 200_000,
            produce_bytes_per_sec: 2 * 1024 * 1024 * 1024,
            max_groups: None,
        });
        round_trip(BusPayload::QuotaSetResponse {
            quota: BusQuotaWire {
                max_topics: 200,
                max_partitions: 2048,
                max_bytes_total: 2 * 1024 * 1024 * 1024 * 1024,
                produce_msgs_per_sec: Some(200_000),
                produce_bytes_per_sec: Some(2 * 1024 * 1024 * 1024),
                max_groups: 500,
            },
        });
    }

    /// `#[serde(default)]` on `QuotaSetRequest.max_groups` means a peer
    /// built before that field existed still decodes as `None` ("leave
    /// unchanged") - regression guard for follow-up toru P task 6/7.
    #[test]
    fn quota_set_request_max_groups_defaults_to_none_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            QuotaSetRequest {
                max_topics: u32,
                max_partitions: u32,
                max_bytes_total: u64,
                produce_msgs_per_sec: u32,
                produce_bytes_per_sec: u64,
            },
        }

        let legacy = LegacyBusPayload::QuotaSetRequest {
            max_topics: 10,
            max_partitions: 20,
            max_bytes_total: 30,
            produce_msgs_per_sec: 40,
            produce_bytes_per_sec: 50,
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::QuotaSetRequest {
                max_topics: 10,
                max_partitions: 20,
                max_bytes_total: 30,
                produce_msgs_per_sec: 40,
                produce_bytes_per_sec: 50,
                max_groups: None,
            }
        );
    }

    /// `#[serde(default)]` on `from_offset` means a peer built before that
    /// field existed still decodes - regression guard for the M08 "podgląd
    /// komunikatów" preview's optional starting offset. Mirrors
    /// `message_body.rs`'s `robot_entry_legacy_decode_without_actions_meta_
    /// defaults_empty` pattern: a hand-rolled enum with the OLD field set
    /// reproduces exactly the CBOR shape a pre-`from_offset` sender would
    /// have emitted.
    #[test]
    fn messages_browse_from_offset_defaults_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            MessagesBrowseRequest { topic: String, limit: u32 },
        }

        let legacy = LegacyBusPayload::MessagesBrowseRequest {
            topic: "pacs.badania.nowe".to_string(),
            limit: 10,
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::MessagesBrowseRequest {
                topic: "pacs.badania.nowe".to_string(),
                from_offset: None,
                from_offsets: vec![],
                limit: 10,
                partition: None,
                correlation_id: None,
            }
        );
    }

    /// `#[serde(default)]` on `partition` means a peer built before the
    /// R3-2 server-side partition filter existed still decodes - regression
    /// guard for `KRYTYK-M1-R3.md` R3-2 (`SUM/tentabus/POSTEP.md` "Decyzje
    /// po R3"). Mirrors `messages_browse_from_offset_defaults_when_absent`.
    #[test]
    fn messages_browse_partition_defaults_to_none_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            MessagesBrowseRequest {
                topic: String,
                from_offset: Option<u64>,
                from_offsets: Vec<BusPartitionOffsetWire>,
                limit: u32,
            },
        }

        let legacy = LegacyBusPayload::MessagesBrowseRequest {
            topic: "pacs.badania.nowe".to_string(),
            from_offset: None,
            from_offsets: vec![],
            limit: 10,
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::MessagesBrowseRequest {
                topic: "pacs.badania.nowe".to_string(),
                from_offset: None,
                from_offsets: vec![],
                limit: 10,
                partition: None,
                correlation_id: None,
            }
        );
    }

    /// Same guard as `messages_browse_partition_defaults_to_none_when_absent`,
    /// for `DlqListRequest`.
    #[test]
    fn dlq_list_partition_defaults_to_none_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            DlqListRequest {
                source_topic: String,
                from_offset: Option<u64>,
                from_offsets: Vec<BusPartitionOffsetWire>,
                limit: u32,
            },
        }

        let legacy = LegacyBusPayload::DlqListRequest {
            source_topic: "lab.wyniki.scchs".to_string(),
            from_offset: None,
            from_offsets: vec![],
            limit: 46,
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::DlqListRequest {
                source_topic: "lab.wyniki.scchs".to_string(),
                from_offset: None,
                from_offsets: vec![],
                limit: 46,
                partition: None,
                newest_first: false,
            }
        );
    }

    #[test]
    fn capabilities_round_trip() {
        round_trip(BusPayload::CapabilitiesRequest);
        round_trip(BusPayload::CapabilitiesResponse {
            capabilities: BusCapabilitiesWire {
                can_read: true,
                can_write: true,
                can_admin: false,
                is_site_admin: false,
                default_replication_factor: 3,
                node_count: 3,
                content_types: vec![
                    "application/json".to_string(),
                    "application/xml".to_string(),
                    "application/hl7-v2".to_string(),
                ],
                schema_types: vec!["json_schema".to_string()],
                field_actions: vec!["hide".to_string(), "mask".to_string(), "hash".to_string()],
                binary_field_actions: vec!["hide".to_string()],
                org_id: "org-default".to_string(),
                org_name: Some("Przychodnia Zdrowie".to_string()),
                bridge_kinds: vec!["mqtt".to_string()],
            },
        });
    }

    // =========================================================================
    // M2 replication (PLAN-M2 §1f)
    // =========================================================================

    fn sample_replica_node() -> BusReplicaNodeWire {
        BusReplicaNodeWire {
            node_id: "gcm-core-01".to_string(),
            label: "gcm-core-01".to_string(),
            environment: "prod".to_string(),
            is_local: true,
            reachable: true,
            last_heartbeat_ms_ago: Some(120),
            leader_count: 5,
            follower_count: 3,
            isr_count: 8,
            forward_capable: true,
            forwarding: Some("capable".to_string()),
        }
    }

    fn sample_partition_replica() -> BusPartitionReplicaWire {
        BusPartitionReplicaWire {
            partition: 5,
            leader_node_id: Some("gcm-core-01".to_string()),
            leader_epoch: 3,
            replicas: vec![
                "gcm-core-01".to_string(),
                "gczd-edge-02".to_string(),
                "scchs-edge-03".to_string(),
            ],
            isr: vec!["gcm-core-01".to_string(), "gczd-edge-02".to_string()],
            lagging: vec![BusReplicaLagWire {
                node_id: "scchs-edge-03".to_string(),
                lag_bytes: 91_226_112,
                lag_ms: 4_200,
                reason: "lag 87 MiB > 64 MiB".to_string(),
            }],
            high_watermark: 100_000,
            log_end_offset: 100_120,
            unavailable_reason: None,
            preferred_leader_node_id: Some("gczd-edge-02".to_string()),
        }
    }

    fn sample_failover_event() -> BusFailoverEventWire {
        BusFailoverEventWire {
            at_ms: 1_756_000_000_000,
            topic: "pacs.badania.nowe".to_string(),
            partition: 5,
            from_node: Some("gczd-edge-02".to_string()),
            to_node: "gcm-core-01".to_string(),
            from_epoch: 2,
            to_epoch: 3,
            duration_ms: 840,
            reason: "lease_expired".to_string(),
            actor_label: None,
        }
    }

    #[test]
    fn replica_list_round_trip() {
        round_trip(BusPayload::ReplicaListRequest { topic: None });
        round_trip(BusPayload::ReplicaListRequest {
            topic: Some("pacs.badania.nowe".to_string()),
        });
        round_trip(BusPayload::ReplicaListResponse {
            nodes: vec![sample_replica_node()],
            partitions: vec![sample_partition_replica()],
            failovers: vec![sample_failover_event()],
        });
        // Empty response (RF=1, no coordinator, no failovers yet) must also
        // round-trip cleanly - the single-node fallback shape.
        round_trip(BusPayload::ReplicaListResponse {
            nodes: vec![],
            partitions: vec![],
            failovers: vec![],
        });
    }

    #[test]
    fn replica_list_request_topic_defaults_to_none_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            ReplicaListRequest {},
        }

        let legacy = LegacyBusPayload::ReplicaListRequest {};
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(decoded, BusPayload::ReplicaListRequest { topic: None });
    }

    #[test]
    fn partition_replica_wire_unavailable_reason_round_trips() {
        let mut p = sample_partition_replica();
        p.unavailable_reason = Some("no_isr".to_string());
        round_trip(BusPayload::ReplicaListResponse {
            nodes: vec![],
            partitions: vec![p],
            failovers: vec![],
        });
    }

    #[test]
    fn reassign_round_trip() {
        round_trip(BusPayload::ReassignRequest {
            topic: "pacs.badania.nowe".to_string(),
            partition: Some(5),
            replicas: vec!["gcm-core-01".to_string(), "gczd-edge-02".to_string()],
        });
        round_trip(BusPayload::ReassignRequest {
            topic: "pacs.badania.nowe".to_string(),
            partition: None,
            replicas: vec!["gcm-core-01".to_string()],
        });
        round_trip(BusPayload::ReassignResponse { applied: 8 });
    }

    #[test]
    fn reassign_request_partition_defaults_to_none_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            ReassignRequest {
                topic: String,
                replicas: Vec<String>,
            },
        }

        let legacy = LegacyBusPayload::ReassignRequest {
            topic: "pacs.badania.nowe".to_string(),
            replicas: vec!["gcm-core-01".to_string()],
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded = crate::cbor::decode::<BusPayload>(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::ReassignRequest {
                topic: "pacs.badania.nowe".to_string(),
                partition: None,
                replicas: vec!["gcm-core-01".to_string()],
            }
        );
    }

    #[test]
    fn leader_transfer_round_trip() {
        round_trip(BusPayload::LeaderTransferRequest {
            topic: "pacs.badania.nowe".to_string(),
            partition: 5,
            target_node_id: "gczd-edge-02".to_string(),
        });
        round_trip(BusPayload::LeaderTransferResponse { leader_epoch: 4 });
    }

    fn sample_leader_move() -> BusLeaderMoveWire {
        BusLeaderMoveWire {
            topic: "pacs.badania.nowe".to_string(),
            partitions: vec![0, 1, 2, 3],
            from_node_id: "gcm-core-01".to_string(),
            to_node_id: "gczd-edge-02".to_string(),
            returns_to_preferred: true,
        }
    }

    #[test]
    fn leader_balance_round_trip() {
        round_trip(BusPayload::LeaderBalancePlanRequest { topic: None });
        round_trip(BusPayload::LeaderBalancePlanRequest {
            topic: Some("pacs.badania.nowe".to_string()),
        });
        round_trip(BusPayload::LeaderBalancePlanResponse {
            moves: vec![sample_leader_move()],
            per_node: vec![
                BusLeaderLoadWire {
                    node_id: "gcm-core-01".to_string(),
                    partitions_before: 16,
                    partitions_after: 8,
                },
                BusLeaderLoadWire {
                    node_id: "gczd-edge-02".to_string(),
                    partitions_before: 0,
                    partitions_after: 8,
                },
            ],
            blockers: vec![
                BusLeaderBlockerWire {
                    topic: "orders".to_string(),
                    reason: "consumer_group_paused".to_string(),
                    node_id: None,
                },
                BusLeaderBlockerWire {
                    topic: "invoices".to_string(),
                    reason: "target_outside_isr".to_string(),
                    node_id: Some("gczd-edge-02".to_string()),
                },
            ],
        });
        round_trip(BusPayload::LeaderBalanceApplyRequest {
            moves: vec![sample_leader_move()],
        });
        round_trip(BusPayload::LeaderBalanceApplyResponse {
            results: vec![
                BusLeaderMoveResultWire {
                    topic: "pacs.badania.nowe".to_string(),
                    partitions: vec![0, 1, 2, 3],
                    from_node_id: "gcm-core-01".to_string(),
                    to_node_id: "gczd-edge-02".to_string(),
                    status: "moved".to_string(),
                    error_code: None,
                    detail: None,
                },
                BusLeaderMoveResultWire {
                    topic: "orders".to_string(),
                    partitions: vec![0],
                    from_node_id: "gcm-core-01".to_string(),
                    to_node_id: "gczd-edge-02".to_string(),
                    status: "failed_rolled_back".to_string(),
                    error_code: Some("bus.transfer_target_behind".to_string()),
                    detail: Some("no partition changed node".to_string()),
                },
            ],
        });
    }

    /// A client from before a field existed omits it; the new payloads and
    /// fields decode with its default, and a plan request from the
    /// oldest client of this family (no `topic`) still decodes.
    #[test]
    fn leader_balance_fields_default_when_absent() {
        #[derive(SerdeSerialize)]
        enum Legacy {
            LeaderBalancePlanRequest {},
            LeaderBalancePlanResponse {
                moves: Vec<LegacyMove>,
                per_node: Vec<BusLeaderLoadWire>,
                blockers: Vec<LegacyBlocker>,
            },
        }
        #[derive(SerdeSerialize)]
        struct LegacyMove {
            topic: String,
            partitions: Vec<u32>,
            from_node_id: String,
            to_node_id: String,
        }
        #[derive(SerdeSerialize)]
        struct LegacyBlocker {
            topic: String,
            reason: String,
        }
        let bytes = crate::cbor::encode(&Legacy::LeaderBalancePlanRequest {}).expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::LeaderBalancePlanRequest { topic: None }
        );
        let bytes = crate::cbor::encode(&Legacy::LeaderBalancePlanResponse {
            moves: vec![LegacyMove {
                topic: "t".into(),
                partitions: vec![0],
                from_node_id: "a".into(),
                to_node_id: "b".into(),
            }],
            per_node: Vec::new(),
            blockers: vec![LegacyBlocker {
                topic: "u".into(),
                reason: "node_unreachable".into(),
            }],
        })
        .expect("encode");
        match crate::cbor::decode::<BusPayload>(&bytes).expect("decode") {
            BusPayload::LeaderBalancePlanResponse {
                moves, blockers, ..
            } => {
                assert!(!moves[0].returns_to_preferred);
                assert_eq!(blockers[0].node_id, None);
            }
            other => panic!("expected the plan response, got {other:?}"),
        }
    }

    /// A node card and a partition row from a build before TB-04's wire
    /// fields decode with them empty; the fields reach an older peer as
    /// unknown keys it ignores.
    /// TB-04 K7: a partition read on a replica says so; a peer that predates
    /// the field decodes to `false`, and an old reader skips the new key.
    #[test]
    fn browse_partition_info_marks_a_replica_read_and_decodes_without_it() {
        #[derive(SerdeSerialize)]
        struct OldInfo {
            partition: u32,
            earliest_offset: u64,
            high_watermark: u64,
            next_offset: u64,
            has_more: bool,
        }
        let old = OldInfo {
            partition: 1,
            earliest_offset: 2,
            high_watermark: 9,
            next_offset: 5,
            has_more: true,
        };
        let decoded: BusBrowsePartitionInfoWire =
            crate::cbor::decode(&crate::cbor::encode(&old).expect("encode")).expect("decode");
        assert!(!decoded.from_replica);
        assert_eq!((decoded.partition, decoded.high_watermark), (1, 9));

        #[derive(SerdeDeserialize)]
        struct OldInfoIn {
            partition: u32,
            high_watermark: u64,
        }
        let new = BusBrowsePartitionInfoWire {
            from_replica: true,
            ..decoded
        };
        let seen: OldInfoIn =
            crate::cbor::decode(&crate::cbor::encode(&new).expect("encode")).expect("decode");
        assert_eq!((seen.partition, seen.high_watermark), (1, 9));
        let back: BusBrowsePartitionInfoWire =
            crate::cbor::decode(&crate::cbor::encode(&new).expect("encode")).expect("decode");
        assert!(back.from_replica);
    }

    #[test]
    fn a_node_forwarding_state_round_trips_in_each_of_its_forms() {
        for forwarding in [Some("capable"), Some("lacking"), Some("unknown"), None] {
            let node = BusReplicaNodeWire {
                forwarding: forwarding.map(str::to_string),
                forward_capable: forwarding == Some("capable"),
                ..sample_replica_node()
            };
            let decoded: BusReplicaNodeWire =
                crate::cbor::decode(&crate::cbor::encode(&node).expect("encode")).expect("decode");
            assert_eq!(decoded, node);
        }
    }

    #[test]
    fn replica_wire_fields_of_tb04_default_for_an_old_peer() {
        #[derive(SerdeSerialize)]
        struct OldNode {
            node_id: String,
            label: String,
            environment: String,
            is_local: bool,
            reachable: bool,
            last_heartbeat_ms_ago: Option<u64>,
            leader_count: u32,
            follower_count: u32,
            isr_count: u32,
        }
        #[derive(SerdeSerialize)]
        struct OldPartition {
            partition: u32,
            leader_node_id: Option<String>,
            leader_epoch: u32,
            replicas: Vec<String>,
            isr: Vec<String>,
            lagging: Vec<BusReplicaLagWire>,
            high_watermark: u64,
            log_end_offset: u64,
            unavailable_reason: Option<String>,
        }
        let node = OldNode {
            node_id: "n".into(),
            label: "n".into(),
            environment: "prod".into(),
            is_local: true,
            reachable: true,
            last_heartbeat_ms_ago: None,
            leader_count: 1,
            follower_count: 0,
            isr_count: 1,
        };
        let decoded: BusReplicaNodeWire =
            crate::cbor::decode(&crate::cbor::encode(&node).expect("encode")).expect("decode");
        assert!(!decoded.forward_capable);
        assert_eq!(
            decoded.forwarding, None,
            "an old peer names no forwarding state"
        );
        let partition = OldPartition {
            partition: 0,
            leader_node_id: Some("n".into()),
            leader_epoch: 1,
            replicas: vec!["n".into()],
            isr: vec!["n".into()],
            lagging: Vec::new(),
            high_watermark: 0,
            log_end_offset: 0,
            unavailable_reason: None,
        };
        let decoded: BusPartitionReplicaWire =
            crate::cbor::decode(&crate::cbor::encode(&partition).expect("encode")).expect("decode");
        assert_eq!(decoded.preferred_leader_node_id, None);
        // And the other way: the old struct reads the new one, ignoring the
        // keys it does not know.
        #[derive(SerdeDeserialize)]
        #[allow(dead_code)]
        struct OldNodeIn {
            node_id: String,
            isr_count: u32,
        }
        let decoded: OldNodeIn =
            crate::cbor::decode(&crate::cbor::encode(&sample_replica_node()).expect("encode"))
                .expect("decode");
        assert_eq!(decoded.isr_count, 8);
    }

    #[test]
    fn field_policy_round_trip() {
        round_trip(BusPayload::FieldPolicyListRequest {
            topic: "patients.updated".to_string(),
        });
        round_trip(BusPayload::FieldPolicyListResponse {
            policies: vec![BusFieldPolicyWire {
                subject_type: "any".to_string(),
                subject_id: "*".to_string(),
                direction: "write".to_string(),
                fields: vec!["patient_id".to_string(), "status".to_string()],
                required_fields: vec!["patient_id".to_string()],
                created_at_ms: 1000,
                updated_at_ms: 2000,
                masked_fields: vec![],
                hashed_fields: vec![],
                subject_label: None,
                member_count: None,
            }],
        });
        round_trip(BusPayload::FieldPolicyListResponse {
            policies: vec![BusFieldPolicyWire {
                subject_type: "group".to_string(),
                subject_id: "g-1".to_string(),
                direction: "read".to_string(),
                fields: vec!["name".to_string(), "pesel".to_string(), "ward".to_string()],
                required_fields: vec![],
                created_at_ms: 1000,
                updated_at_ms: 2000,
                masked_fields: vec!["pesel".to_string()],
                hashed_fields: vec!["name".to_string()],
                subject_label: Some("Nurses".to_string()),
                member_count: Some(4),
            }],
        });
        round_trip(BusPayload::FieldPolicySetRequest {
            topic: "patients.updated".to_string(),
            subject_type: "user".to_string(),
            subject_id: "u-1".to_string(),
            direction: "read".to_string(),
            fields: vec!["patient_id".to_string()],
            required_fields: vec![],
            masked_fields: Some(vec![]),
            hashed_fields: Some(vec![]),
            expected_updated_at_ms: Some(2000),
            expect_absent: false,
        });
        round_trip(BusPayload::FieldPolicySetRequest {
            topic: "patients.updated".to_string(),
            subject_type: "group".to_string(),
            subject_id: "g-1".to_string(),
            direction: "read".to_string(),
            fields: vec!["name".to_string(), "pesel".to_string()],
            required_fields: vec![],
            masked_fields: Some(vec!["pesel".to_string()]),
            hashed_fields: Some(vec!["name".to_string()]),
            expected_updated_at_ms: None,
            expect_absent: true,
        });
        round_trip(BusPayload::FieldPolicySetRequest {
            topic: "patients.updated".to_string(),
            subject_type: "any".to_string(),
            subject_id: "*".to_string(),
            direction: "write".to_string(),
            fields: vec![],
            required_fields: vec![],
            masked_fields: Some(vec![]),
            hashed_fields: Some(vec![]),
            expected_updated_at_ms: None,
            expect_absent: true,
        });
        // "Not named" survives the wire as such, apart from an empty list.
        round_trip(BusPayload::FieldPolicySetRequest {
            topic: "patients.updated".to_string(),
            subject_type: "group".to_string(),
            subject_id: "g-1".to_string(),
            direction: "read".to_string(),
            fields: vec!["name".to_string()],
            required_fields: vec![],
            masked_fields: None,
            hashed_fields: None,
            expected_updated_at_ms: None,
            expect_absent: false,
        });
        round_trip(BusPayload::FieldPolicySetResponse);
        round_trip(BusPayload::FieldPolicyDeleteRequest {
            topic: "patients.updated".to_string(),
            subject_type: "user".to_string(),
            subject_id: "u-1".to_string(),
            direction: "read".to_string(),
            expected_updated_at_ms: None,
        });
        round_trip(BusPayload::FieldPolicyDeleteRequest {
            topic: "patients.updated".to_string(),
            subject_type: "user".to_string(),
            subject_id: "u-1".to_string(),
            direction: "read".to_string(),
            expected_updated_at_ms: Some(1_790_000_000_123),
        });
        round_trip(BusPayload::FieldPolicyDeleteResponse);
    }

    #[test]
    fn schema_registry_round_trip() {
        let subject_wire = BusSchemaSubjectWire {
            subject: "patients.updated".to_string(),
            schema_type: "json_schema".to_string(),
            compatibility: "backward".to_string(),
            deprecated_at_ms: None,
            latest_version: Some(2),
            created_by: Some("u-admin".to_string()),
            created_at_ms: 1000,
            updated_at_ms: 2000,
            used_by_topics: vec!["patients.updated".to_string()],
            created_by_label: Some("Anna Kowalska".to_string()),
        };
        let version_wire = BusSchemaVersionWire {
            subject: "patients.updated".to_string(),
            version: 2,
            schema_ref_id: 12345,
            content_hash: "blake3:deadbeef".to_string(),
            created_by: Some("u-admin".to_string()),
            created_at_ms: 1500,
            created_by_label: Some("Anna Kowalska".to_string()),
            deprecated_at_ms: Some(1700),
        };

        round_trip(BusPayload::SchemaSubjectListRequest {});
        round_trip(BusPayload::SchemaSubjectListResponse {
            subjects: vec![subject_wire],
        });
        round_trip(BusPayload::SchemaVersionListRequest {
            subject: "patients.updated".to_string(),
        });
        round_trip(BusPayload::SchemaVersionListResponse {
            versions: vec![version_wire.clone()],
        });
        round_trip(BusPayload::SchemaGetRequest {
            subject: "patients.updated".to_string(),
            version: Some(2),
        });
        round_trip(BusPayload::SchemaGetRequest {
            subject: "patients.updated".to_string(),
            version: None,
        });
        round_trip(BusPayload::SchemaGetResponse {
            schema: version_wire.clone(),
            schema_text: "{\"type\":\"object\"}".to_string(),
        });
        round_trip(BusPayload::SchemaDerivedGetRequest {
            subject: "patients.updated".to_string(),
            version: Some(2),
            topic: "patients.updated".to_string(),
            subject_type: "user".to_string(),
            subject_id: "u-1".to_string(),
            direction: "read".to_string(),
        });
        round_trip(BusPayload::SchemaDerivedGetResponse {
            schema_text: "{\"type\":\"object\",\"additionalProperties\":false}".to_string(),
        });
        round_trip(BusPayload::SchemaRegisterRequest {
            subject: "patients.updated".to_string(),
            schema_type: "json_schema".to_string(),
            schema_text: "{\"type\":\"object\"}".to_string(),
            compatibility: Some("backward".to_string()),
        });
        round_trip(BusPayload::SchemaRegisterRequest {
            subject: "patients.updated".to_string(),
            schema_type: "avro".to_string(),
            schema_text: "{\"type\":\"record\"}".to_string(),
            compatibility: None,
        });
        round_trip(BusPayload::SchemaRegisterResponse {
            version: 2,
            schema_ref_id: 12345,
            deduplicated: false,
            old_spelling_kept: vec!["pac⟦U+202E⟧jent".to_string()],
            old_spelling_kept_total: 31,
        });
        round_trip(BusPayload::SchemaCompatibilitySetRequest {
            subject: "patients.updated".to_string(),
            compatibility: "full".to_string(),
        });
        round_trip(BusPayload::SchemaCompatibilitySetResponse);
        round_trip(BusPayload::SchemaDeleteRequest {
            subject: "patients.updated".to_string(),
            version: Some(1),
            deprecate_only: false,
        });
        round_trip(BusPayload::SchemaDeleteRequest {
            subject: "patients.updated".to_string(),
            version: None,
            deprecate_only: true,
        });
        round_trip(BusPayload::SchemaDeleteResponse {
            removed_versions: vec![1, 2],
            deprecated: false,
        });
        round_trip(BusPayload::SchemaDeleteResponse {
            removed_versions: vec![],
            deprecated: true,
        });
    }

    /// F4 B7: the hash key window's requests and answers, and an older
    /// `FieldHashKeyRotateRequest` without a version (it rotates nothing).
    #[test]
    fn field_hash_key_round_trip() {
        round_trip(BusPayload::FieldHashKeyInfoRequest {});
        let key = BusFieldHashKeyWire {
            exists: true,
            key_version: 3,
            created_at_ms: 1_000,
            rotated_at_ms: 5_000,
            hashing_rules: 4,
            hashing_topics: 3,
            hashing_instances: 2,
            can_rotate_here: true,
        };
        round_trip(BusPayload::FieldHashKeyInfoResponse { key: key.clone() });
        round_trip(BusPayload::FieldHashKeyRotateRequest {
            expected_key_version: 3,
        });
        round_trip(BusPayload::FieldHashKeyRotateResponse { key });

        #[derive(SerdeSerialize)]
        enum Bare {
            FieldHashKeyRotateRequest {},
        }
        let bytes = crate::cbor::encode(&Bare::FieldHashKeyRotateRequest {}).expect("encode");
        match crate::cbor::decode::<BusPayload>(&bytes).expect("decode") {
            BusPayload::FieldHashKeyRotateRequest {
                expected_key_version,
            } => assert_eq!(expected_key_version, 0),
            other => panic!("expected FieldHashKeyRotateRequest, got {other:?}"),
        }
    }

    /// A peer built before `FieldPolicySetRequest.required_fields` existed
    /// must still decode a message that omits it, as `"leave/omit ==
    /// empty"` rather than a hard decode failure - same additive-field
    /// contract as every other `#[serde(default)]` field in this crate.
    #[test]
    fn field_policy_set_required_fields_defaults_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            FieldPolicySetRequest {
                topic: String,
                subject_type: String,
                subject_id: String,
                direction: String,
                fields: Vec<String>,
            },
        }
        let legacy = LegacyBusPayload::FieldPolicySetRequest {
            topic: "patients.updated".to_string(),
            subject_type: "any".to_string(),
            subject_id: "*".to_string(),
            direction: "write".to_string(),
            fields: vec!["patient_id".to_string()],
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded: BusPayload = crate::cbor::decode(&bytes).expect("decode");
        match decoded {
            BusPayload::FieldPolicySetRequest {
                required_fields,
                masked_fields,
                hashed_fields,
                expected_updated_at_ms,
                expect_absent,
                ..
            } => {
                assert!(required_fields.is_empty());
                // Older clients do not name masks and hashes: the server keeps
                // the stored rule's (never "none", which would unmask a field).
                assert_eq!((masked_fields, hashed_fields), (None, None));
                // Older clients write unconditionally.
                assert_eq!(expected_updated_at_ms, None);
                assert!(!expect_absent);
            }
            other => panic!("expected FieldPolicySetRequest, got {other:?}"),
        }
    }

    /// A client built before `FieldPolicyDeleteRequest.expected_updated_at_ms`
    /// existed still deletes, unconditionally.
    #[test]
    fn field_policy_delete_expected_updated_at_defaults_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            FieldPolicyDeleteRequest {
                topic: String,
                subject_type: String,
                subject_id: String,
                direction: String,
            },
        }
        let legacy = LegacyBusPayload::FieldPolicyDeleteRequest {
            topic: "patients.updated".to_string(),
            subject_type: "any".to_string(),
            subject_id: "*".to_string(),
            direction: "read".to_string(),
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        match crate::cbor::decode::<BusPayload>(&bytes).expect("decode") {
            BusPayload::FieldPolicyDeleteRequest {
                expected_updated_at_ms,
                ..
            } => assert_eq!(expected_updated_at_ms, None),
            other => panic!("expected FieldPolicyDeleteRequest, got {other:?}"),
        }
    }

    /// Review finding #10: `SchemaDeleteRequest.deprecate_only` must decode
    /// as `false` (a hard delete, the pre-existing behavior) when a legacy
    /// encoder omits it entirely - same additive-field contract as
    /// `field_policy_set_required_fields_defaults_when_absent` above.
    #[test]
    fn schema_delete_request_deprecate_only_defaults_when_absent() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            SchemaDeleteRequest {
                subject: String,
                version: Option<u32>,
            },
        }
        let legacy = LegacyBusPayload::SchemaDeleteRequest {
            subject: "patients.updated".to_string(),
            version: Some(3),
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded: BusPayload = crate::cbor::decode(&bytes).expect("decode");
        match decoded {
            BusPayload::SchemaDeleteRequest {
                subject,
                version,
                deprecate_only,
            } => {
                assert_eq!(subject, "patients.updated");
                assert_eq!(version, Some(3));
                assert!(!deprecate_only);
            }
            other => panic!("expected SchemaDeleteRequest, got {other:?}"),
        }
    }

    /// `BusPartitionInfoWire`'s M2 additive fields (PLAN-M2 §1f) must default
    /// to the same "unknown"/RF=1-neutral values a pre-M2 peer's encoding
    /// implies - same guard shape as `messages_browse_partition_defaults_
    /// to_none_when_absent` above, applied to `TopicDetailResponse`'s
    /// per-partition wire instead of a request field.
    #[test]
    fn partition_info_wire_m2_fields_default_when_absent() {
        #[derive(SerdeSerialize)]
        struct LegacyBusPartitionInfoWire {
            partition: u32,
            log_end_offset: u64,
            earliest_offset: u64,
            size_bytes: u64,
            segments: u32,
        }
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            TopicDetailResponsePartitionsOnly {
                partitions: Vec<LegacyBusPartitionInfoWire>,
            },
        }
        #[derive(Debug, Clone, PartialEq, Eq, SerdeDeserialize)]
        enum CurrentPartitionsOnly {
            TopicDetailResponsePartitionsOnly {
                partitions: Vec<BusPartitionInfoWire>,
            },
        }

        let legacy = LegacyBusPayload::TopicDetailResponsePartitionsOnly {
            partitions: vec![LegacyBusPartitionInfoWire {
                partition: 0,
                log_end_offset: 42,
                earliest_offset: 0,
                size_bytes: 4096,
                segments: 1,
            }],
        };
        let bytes = crate::cbor::encode(&legacy).expect("encode");
        let decoded: CurrentPartitionsOnly = crate::cbor::decode(&bytes).expect("decode");
        let CurrentPartitionsOnly::TopicDetailResponsePartitionsOnly { partitions } = decoded;
        assert_eq!(
            partitions,
            vec![BusPartitionInfoWire {
                partition: 0,
                log_end_offset: 42,
                earliest_offset: 0,
                size_bytes: 4096,
                segments: 1,
                leader_node_id: None,
                leader_epoch: 0,
                isr_count: 0,
                replica_count: 0,
                high_watermark: 0,
                earliest_timestamp_ms: None,
            }]
        );
    }

    // =========================================================================
    // B1 / B1b (SUM/tentabus/PLAN-UI-20260923.md) - every field added there
    // is `#[serde(default)]`; each test below encodes the shape a peer built
    // BEFORE the field existed sends and decodes it with today's types.
    // =========================================================================

    /// Encodes `value`, drops `fields` from the top-level map - the shape a
    /// peer built before those fields existed sends - and decodes it back.
    fn decode_without<T>(value: &T, fields: &[&str]) -> T
    where
        T: SerdeSerialize + serde::de::DeserializeOwned,
    {
        let bytes = crate::cbor::encode(value).expect("encode");
        let decoded: ciborium::Value = crate::cbor::decode(&bytes).expect("decode as value");
        let ciborium::Value::Map(entries) = decoded else {
            panic!("a struct encodes as a map");
        };
        let before = entries.len();
        let kept: Vec<_> = entries
            .into_iter()
            .filter(|(k, _)| !fields.iter().any(|f| k.as_text() == Some(*f)))
            .collect();
        assert_eq!(
            before - kept.len(),
            fields.len(),
            "every field must be present to drop"
        );
        let bytes = crate::cbor::encode(&ciborium::Value::Map(kept)).expect("re-encode");
        crate::cbor::decode(&bytes).expect("decode the older shape")
    }

    #[test]
    fn topic_config_without_description_and_author_decodes() {
        let decoded = decode_without(
            &sample_topic_config(),
            &["description", "created_by", "created_by_label"],
        );
        assert_eq!(decoded.description, "");
        assert_eq!(decoded.created_by, None);
        assert_eq!(decoded.created_by_label, None);
        assert_eq!(decoded.name, "pacs.badania.nowe");
    }

    #[test]
    fn topic_options_without_description_leave_it_unchanged() {
        let decoded = decode_without(&sample_topic_options(), &["description"]);
        assert_eq!(decoded.description, None);
        assert_eq!(decoded.partitions, Some(8));
    }

    #[test]
    fn binary_record_schema_variants_round_trip() {
        round_trip(BusPayload::SchemaForRecordGetRequest {
            topic: "wyniki".to_string(),
            schema_ref_id: 4242,
        });
        round_trip(BusPayload::SchemaForRecordGetResponse {
            schema: BusRecordSchemaWire {
                subject: "wynik.proto".to_string(),
                schema_type: "protobuf".to_string(),
                version: 2,
                schema_ref_id: 4242,
                derived: true,
                schema_text: "syntax = \"proto3\";".to_string(),
            },
        });
        round_trip(BusPayload::SchemaFieldsGetRequest {
            subject: "wynik.proto".to_string(),
            version: Some(2),
        });
        round_trip(BusPayload::SchemaFieldsGetRequest {
            subject: "wynik.proto".to_string(),
            version: None,
        });
        round_trip(BusPayload::SchemaFieldsGetResponse {
            subject: "wynik.proto".to_string(),
            schema_type: "protobuf".to_string(),
            version: 2,
            fields: vec!["id".to_string(), "pesel".to_string()],
        });
    }

    #[test]
    fn a_preview_from_a_peer_without_schema_ref_id_decodes_with_none() {
        let preview = BusMessagePreviewWire {
            partition: 1,
            offset: 2,
            timestamp_ms: 3,
            key: vec![],
            headers: vec![],
            payload_preview: vec![8, 5],
            is_blob_ref: false,
            truncated: false,
            schema_ref_id: 99,
        };
        assert_eq!(
            decode_without(&preview, &["schema_ref_id"]).schema_ref_id,
            0
        );
        let dlq = BusDlqRecordWire {
            partition: 1,
            offset: 2,
            timestamp_ms: 3,
            key: vec![],
            headers: vec![],
            payload_preview: vec![],
            is_blob_ref: false,
            truncated: false,
            schema_ref_id: 99,
        };
        assert_eq!(decode_without(&dlq, &["schema_ref_id"]).schema_ref_id, 0);
    }

    #[test]
    fn schema_version_without_deprecated_at_decodes_as_active() {
        let version = BusSchemaVersionWire {
            subject: "orders".to_string(),
            version: 3,
            schema_ref_id: 7,
            content_hash: "h".to_string(),
            created_by: None,
            created_at_ms: 1,
            created_by_label: None,
            deprecated_at_ms: Some(9),
        };
        let decoded = decode_without(&version, &["deprecated_at_ms"]);
        assert_eq!(decoded.deprecated_at_ms, None);
        assert_eq!(decoded.version, 3);
    }

    #[test]
    fn topic_summary_without_content_type_and_schema_id_decodes() {
        #[derive(SerdeSerialize)]
        struct LegacySummary {
            name: String,
            partitions: u32,
            retention_ms: i64,
            replication_factor: u32,
            acks: String,
            environment: String,
            cleanup_policy: String,
            created_at_ms: i64,
            updated_at_ms: i64,
            is_dlq: bool,
            durability: String,
            durability_class: String,
            durability_explicit: bool,
        }
        let bytes = crate::cbor::encode(&LegacySummary {
            name: "wizyty".to_string(),
            partitions: 3,
            retention_ms: 1,
            replication_factor: 1,
            acks: "leader".to_string(),
            environment: "prod".to_string(),
            cleanup_policy: "delete".to_string(),
            created_at_ms: 1,
            updated_at_ms: 2,
            is_dlq: false,
            durability: "os".to_string(),
            durability_class: "standard".to_string(),
            durability_explicit: true,
        })
        .expect("encode");
        let decoded: BusTopicSummaryWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(decoded.content_type, "");
        assert_eq!(decoded.schema_id, None);
        assert_eq!(decoded.partitions, 3);
    }

    #[test]
    fn group_summary_without_lag_total_decodes_as_unknown() {
        #[derive(SerdeSerialize)]
        struct LegacyGroup {
            group: String,
            topic: String,
            commit_mode: String,
            paused: bool,
            created_at_ms: i64,
            updated_at_ms: i64,
        }
        let bytes = crate::cbor::encode(&LegacyGroup {
            group: "lekarze".to_string(),
            topic: "wyniki-badan".to_string(),
            commit_mode: "auto_after_success".to_string(),
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 2,
        })
        .expect("encode");
        let decoded: BusGroupSummaryWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(decoded.lag_total, None, "absent means unknown, never 0");
        assert!(!decoded.can_admin, "absent grants no admin action");
    }

    #[test]
    fn group_summary_without_can_admin_decodes_as_not_admin() {
        #[derive(SerdeSerialize)]
        struct LegacyGroup {
            group: String,
            topic: String,
            commit_mode: String,
            paused: bool,
            created_at_ms: i64,
            updated_at_ms: i64,
            lag_total: Option<u64>,
        }
        let bytes = crate::cbor::encode(&LegacyGroup {
            group: "lekarze".to_string(),
            topic: "wyniki-badan".to_string(),
            commit_mode: "explicit".to_string(),
            paused: true,
            created_at_ms: 1,
            updated_at_ms: 2,
            lag_total: Some(14),
        })
        .expect("encode");
        let decoded: BusGroupSummaryWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(decoded.lag_total, Some(14));
        assert!(decoded.paused);
        assert!(!decoded.can_admin, "absent grants no admin action");
    }

    #[test]
    fn offset_for_timestamp_round_trip() {
        round_trip(BusPayload::OffsetForTimestampRequest {
            topic: "wyniki-badan".to_string(),
            partition: 2,
            ts_ms: 1_756_000_000_000,
        });
        round_trip(BusPayload::OffsetForTimestampRequest {
            topic: "wyniki-badan".to_string(),
            partition: 0,
            ts_ms: -1,
        });
        round_trip(BusPayload::OffsetForTimestampResponse { offset: 0 });
        round_trip(BusPayload::OffsetForTimestampResponse { offset: u64::MAX });
    }

    #[test]
    fn subject_directory_and_field_policy_preview_round_trip() {
        round_trip(BusPayload::SubjectDirectoryRequest {
            kind: "group".to_string(),
            query: "Łekarze".to_string(),
        });
        round_trip(BusPayload::SubjectDirectoryResponse {
            entries: vec![
                BusSubjectWire {
                    subject_type: "group".to_string(),
                    subject_id: "g-1".to_string(),
                    label: "Lekarze".to_string(),
                    member_count: Some(12),
                    bridge_name: None,
                },
                BusSubjectWire {
                    subject_type: "addon".to_string(),
                    subject_id: "asystent-lekarza".to_string(),
                    label: "Asystent lekarza".to_string(),
                    member_count: None,
                    bridge_name: None,
                },
                BusSubjectWire {
                    subject_type: "api_key".to_string(),
                    subject_id: "915d69e7-0000-4000-8000-000000000001".to_string(),
                    label: "Mostek: mqtt-szpital".to_string(),
                    member_count: None,
                    bridge_name: Some("mqtt-szpital".to_string()),
                },
            ],
            truncated: true,
        });
        round_trip(BusPayload::FieldPolicyPreviewRequest {
            topic: "wyniki-badan".to_string(),
            partition: 1,
            offset: 42,
            subject_type: "any".to_string(),
            subject_id: "*".to_string(),
        });
        round_trip(BusPayload::FieldPolicyPreviewResponse {
            record: BusMessagePreviewWire {
                partition: 1,
                offset: 42,
                timestamp_ms: 1_756_000_000_000,
                key: b"k".to_vec(),
                headers: vec![],
                payload_preview: br#"{"id":1}"#.to_vec(),
                is_blob_ref: false,
                truncated: false,
                schema_ref_id: 0,
            },
            applied: vec![
                BusFieldActionWire {
                    field: "id".to_string(),
                    action: "show".to_string(),
                },
                BusFieldActionWire {
                    field: "pesel".to_string(),
                    action: "hide".to_string(),
                },
            ],
            limited_by_caller: true,
            hash_key_missing: true,
        });
    }

    #[test]
    fn subject_directory_optional_fields_default_when_absent() {
        #[derive(SerdeSerialize)]
        struct MinimalSubject {
            subject_type: String,
            subject_id: String,
            label: String,
        }
        #[derive(SerdeSerialize)]
        enum MinimalBusPayload {
            SubjectDirectoryRequest { kind: String },
            SubjectDirectoryResponse { entries: Vec<MinimalSubject> },
        }
        let bytes = crate::cbor::encode(&MinimalBusPayload::SubjectDirectoryRequest {
            kind: "user".to_string(),
        })
        .expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::SubjectDirectoryRequest {
                kind: "user".to_string(),
                query: String::new(),
            }
        );
        let bytes = crate::cbor::encode(&MinimalBusPayload::SubjectDirectoryResponse {
            entries: vec![MinimalSubject {
                subject_type: "user".to_string(),
                subject_id: "u-1".to_string(),
                label: "Anna Kowalska".to_string(),
            }],
        })
        .expect("encode");
        match crate::cbor::decode::<BusPayload>(&bytes).expect("decode") {
            BusPayload::SubjectDirectoryResponse { entries, truncated } => {
                assert!(!truncated);
                assert_eq!(entries[0].member_count, None);
                assert_eq!(entries[0].label, "Anna Kowalska");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn topic_stats_without_dlq_recency_fields_decodes() {
        #[derive(SerdeSerialize)]
        struct LegacyTopicStats {
            topic: String,
            msgs_in_per_sec: u32,
            bytes_in_per_sec: u64,
            total_bytes_on_disk: u64,
            total_lag: u64,
            dlq_depth: u64,
        }
        let bytes = crate::cbor::encode(&LegacyTopicStats {
            topic: "wyniki-badan".to_string(),
            msgs_in_per_sec: 1,
            bytes_in_per_sec: 2,
            total_bytes_on_disk: 3,
            total_lag: 4,
            dlq_depth: 5,
        })
        .expect("encode");
        let decoded: BusTopicStatsWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(decoded.dlq_last_hour, 0);
        assert_eq!(decoded.dlq_last_at_ms, None);
        assert_eq!(decoded.dlq_depth, 5);
    }

    #[test]
    fn capabilities_without_b1_fields_decode() {
        #[derive(SerdeSerialize)]
        struct LegacyCapabilities {
            can_read: bool,
            can_write: bool,
            can_admin: bool,
            is_site_admin: bool,
        }
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            CapabilitiesResponse { capabilities: LegacyCapabilities },
        }
        let bytes = crate::cbor::encode(&LegacyBusPayload::CapabilitiesResponse {
            capabilities: LegacyCapabilities {
                can_read: true,
                can_write: false,
                can_admin: false,
                is_site_admin: false,
            },
        })
        .expect("encode");
        let decoded: BusPayload = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::CapabilitiesResponse {
                capabilities: BusCapabilitiesWire {
                    can_read: true,
                    can_write: false,
                    can_admin: false,
                    is_site_admin: false,
                    default_replication_factor: 0,
                    node_count: 0,
                    content_types: vec![],
                    schema_types: vec![],
                    field_actions: vec![],
                    binary_field_actions: vec![],
                    org_id: String::new(),
                    org_name: None,
                    bridge_kinds: vec![],
                },
            }
        );
    }

    #[test]
    fn topic_detail_response_without_access_fields_decodes() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            TopicDetailResponse {
                topic: BusTopicConfigWire,
                partitions: Vec<BusPartitionInfoWire>,
                groups: Vec<BusGroupLagSummaryWire>,
            },
        }
        let bytes = crate::cbor::encode(&LegacyBusPayload::TopicDetailResponse {
            topic: sample_topic_config(),
            partitions: vec![],
            groups: vec![],
        })
        .expect("encode");
        let decoded: BusPayload = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::TopicDetailResponse {
                topic: sample_topic_config(),
                partitions: vec![],
                groups: vec![],
                access: None,
                admin_labels: vec![],
            }
        );
    }

    #[test]
    fn failover_event_without_actor_label_decodes() {
        #[derive(SerdeSerialize)]
        struct LegacyFailover {
            at_ms: i64,
            topic: String,
            partition: u32,
            from_node: Option<String>,
            to_node: String,
            from_epoch: u32,
            to_epoch: u32,
            duration_ms: u64,
            reason: String,
        }
        let bytes = crate::cbor::encode(&LegacyFailover {
            at_ms: 1,
            topic: "t".to_string(),
            partition: 0,
            from_node: None,
            to_node: "n".to_string(),
            from_epoch: 0,
            to_epoch: 1,
            duration_ms: 5,
            reason: "lease_expired".to_string(),
        })
        .expect("encode");
        let decoded: BusFailoverEventWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(decoded.actor_label, None);
    }

    #[test]
    fn schema_and_policy_rows_without_labels_decode() {
        #[derive(SerdeSerialize)]
        struct LegacySubject {
            subject: String,
            schema_type: String,
            compatibility: String,
            deprecated_at_ms: Option<i64>,
            latest_version: Option<u32>,
            created_by: Option<String>,
            created_at_ms: i64,
            updated_at_ms: i64,
        }
        let bytes = crate::cbor::encode(&LegacySubject {
            subject: "wizyta".to_string(),
            schema_type: "json_schema".to_string(),
            compatibility: "backward".to_string(),
            deprecated_at_ms: None,
            latest_version: Some(1),
            created_by: Some("u-1".to_string()),
            created_at_ms: 1,
            updated_at_ms: 2,
        })
        .expect("encode");
        let subject: BusSchemaSubjectWire = crate::cbor::decode(&bytes).expect("decode");
        assert!(subject.used_by_topics.is_empty());
        assert_eq!(subject.created_by_label, None);

        #[derive(SerdeSerialize)]
        struct LegacyVersion {
            subject: String,
            version: u32,
            schema_ref_id: u32,
            content_hash: String,
            created_by: Option<String>,
            created_at_ms: i64,
        }
        let bytes = crate::cbor::encode(&LegacyVersion {
            subject: "wizyta".to_string(),
            version: 1,
            schema_ref_id: 7,
            content_hash: "h".to_string(),
            created_by: None,
            created_at_ms: 1,
        })
        .expect("encode");
        let version: BusSchemaVersionWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(version.created_by_label, None);

        #[derive(SerdeSerialize)]
        struct LegacyPolicy {
            subject_type: String,
            subject_id: String,
            direction: String,
            fields: Vec<String>,
            required_fields: Vec<String>,
            created_at_ms: i64,
            updated_at_ms: i64,
        }
        let bytes = crate::cbor::encode(&LegacyPolicy {
            subject_type: "group".to_string(),
            subject_id: "g-1".to_string(),
            direction: "read".to_string(),
            fields: vec!["id".to_string()],
            required_fields: vec![],
            created_at_ms: 1,
            updated_at_ms: 2,
        })
        .expect("encode");
        let policy: BusFieldPolicyWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(policy.subject_label, None);
        assert_eq!(policy.member_count, None);
    }

    /// Group and lag wires from a peer that predates `from_replica` decode
    /// with it `false`.
    #[test]
    fn group_and_lag_wires_without_from_replica_decode_as_leader_reads() {
        #[derive(SerdeSerialize)]
        struct LagSummaryBefore {
            group: String,
            lag_total: u64,
        }
        #[derive(SerdeSerialize)]
        struct SeriesBefore {
            group: String,
            topic: String,
            samples: Vec<BusLagSampleWire>,
        }
        #[derive(SerdeSerialize)]
        struct DetailBefore {
            group: String,
            topic: String,
            commit_mode: String,
            paused: bool,
            partitions: Vec<BusGroupPartitionDetailWire>,
        }
        #[derive(SerdeSerialize)]
        struct SummaryBefore {
            group: String,
            topic: String,
            commit_mode: String,
            paused: bool,
            created_at_ms: i64,
            updated_at_ms: i64,
        }
        let bytes = crate::cbor::encode(&LagSummaryBefore {
            group: "g".into(),
            lag_total: 3,
        })
        .unwrap();
        let wire: BusGroupLagSummaryWire = crate::cbor::decode(&bytes).unwrap();
        assert!(!wire.from_replica);
        let bytes = crate::cbor::encode(&SeriesBefore {
            group: "g".into(),
            topic: "t".into(),
            samples: vec![],
        })
        .unwrap();
        let wire: BusGroupLagSeriesWire = crate::cbor::decode(&bytes).unwrap();
        assert!(!wire.from_replica);
        let bytes = crate::cbor::encode(&DetailBefore {
            group: "g".into(),
            topic: "t".into(),
            commit_mode: "explicit".into(),
            paused: true,
            partitions: vec![],
        })
        .unwrap();
        let wire: BusGroupDetailWire = crate::cbor::decode(&bytes).unwrap();
        assert!(!wire.from_replica);
        let bytes = crate::cbor::encode(&SummaryBefore {
            group: "g".into(),
            topic: "t".into(),
            commit_mode: "explicit".into(),
            paused: false,
            created_at_ms: 1,
            updated_at_ms: 2,
        })
        .unwrap();
        let wire: BusGroupSummaryWire = crate::cbor::decode(&bytes).unwrap();
        assert!(!wire.from_replica);
    }

    #[test]
    fn lag_history_round_trip() {
        round_trip(BusPayload::LagHistoryRequest {
            topic: Some("faktury".to_string()),
            group: None,
            since_ms: Some(1_756_000_000_000),
        });
        round_trip(BusPayload::LagHistoryResponse {
            groups: vec![BusGroupLagSeriesWire {
                group: "ksiegowosc".to_string(),
                topic: "faktury".to_string(),
                from_replica: true,
                samples: vec![
                    BusLagSampleWire {
                        at_ms: 1_756_000_000_000,
                        lag_total: 10_000,
                        committed_total: 500,
                    },
                    BusLagSampleWire {
                        at_ms: 1_756_000_060_000,
                        lag_total: 10_800,
                        committed_total: 500,
                    },
                ],
            }],
            topics: vec![BusTopicDlqSeriesWire {
                topic: "faktury".to_string(),
                samples: vec![BusDlqSampleWire {
                    at_ms: 1_756_000_000_000,
                    dlq_depth: 3,
                }],
            }],
            sample_interval_ms: 60_000,
            truncated: false,
        });
    }

    #[test]
    fn schema_delete_and_lag_history_responses_without_new_flags_decode() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            SchemaDeleteResponse {
                removed_versions: Vec<u32>,
            },
            LagHistoryResponse {
                groups: Vec<BusGroupLagSeriesWire>,
                topics: Vec<BusTopicDlqSeriesWire>,
                sample_interval_ms: u64,
            },
        }
        let bytes = crate::cbor::encode(&LegacyBusPayload::SchemaDeleteResponse {
            removed_versions: vec![2],
        })
        .expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::SchemaDeleteResponse {
                removed_versions: vec![2],
                deprecated: false,
            }
        );
        let bytes = crate::cbor::encode(&LegacyBusPayload::LagHistoryResponse {
            groups: vec![],
            topics: vec![],
            sample_interval_ms: 60_000,
        })
        .expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::LagHistoryResponse {
                groups: vec![],
                topics: vec![],
                sample_interval_ms: 60_000,
                truncated: false,
            }
        );
    }

    #[test]
    fn lag_history_request_filters_default_to_none() {
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            LagHistoryRequest {},
        }
        let bytes = crate::cbor::encode(&LegacyBusPayload::LagHistoryRequest {}).expect("encode");
        let decoded: BusPayload = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::LagHistoryRequest {
                topic: None,
                group: None,
                since_ms: None,
            }
        );
    }

    // =========================================================================
    // M5-0e bridges
    // =========================================================================

    fn sample_bridge_config() -> BusBridgeConfigWire {
        BusBridgeConfigWire {
            name: "mqtt-szpital".to_string(),
            kind: "mqtt".to_string(),
            environment: "prod".to_string(),
            endpoint_json: r#"{"hosts":["mqtt.szpital.local"],"port":8883}"#.to_string(),
            tls_json: r#"{"mode":"server"}"#.to_string(),
            auth_json: r#"{"mechanism":"plain","username":"tentaflow"}"#.to_string(),
            limits_json: String::new(),
            routes: vec![BusBridgeRouteWire {
                route_id: String::new(),
                direction: "out".to_string(),
                topic: "wyniki-badan".to_string(),
                enabled: true,
                external_json: r#"{"topic":"szpital/wyniki"}"#.to_string(),
                mapping_json: String::new(),
                loop_guard_json: String::new(),
                on_reject_json: String::new(),
            }],
        }
    }

    fn sample_route_status() -> BusBridgeRouteStatusWire {
        BusBridgeRouteStatusWire {
            route_id: "a41e90b2-0000-4000-8000-000000000001".to_string(),
            direction: "out".to_string(),
            topic: "wyniki-badan".to_string(),
            state: "running".to_string(),
            since_ms: 1_700_000_000_000,
            detail: None,
            lag: 12,
            msgs: 4_120,
            bytes: 1_000_000,
            errors: 1,
            rejected: 0,
            dropped: 0,
            loop_dropped: 0,
            gap_msgs: 0,
            inflight_bytes: 0,
            last_ok_ms: 1_700_000_100_000,
            last_error: Some(BusBridgeErrorWire {
                code: "auth_refused".to_string(),
                text: "access was refused".to_string(),
                ms: 1_700_000_050_000,
                route_id: String::new(),
            }),
            detail_code: Some("secret_missing".to_string()),
            source_positions: Vec::new(),
            cursor_reset: None,
            deduplicated: 7,
            fenced: 2,
        }
    }

    fn sample_source_position() -> BusBridgeSourcePositionWire {
        BusBridgeSourcePositionWire {
            topic: "orders".to_string(),
            partition: 3,
            next_offset: 41,
            high_watermark: 90,
            last_ts_ms: 1_700_000_000_123,
        }
    }

    fn sample_bridge_detail() -> BusBridgeDetailWire {
        BusBridgeDetailWire {
            bridge_id: "b0b0b0b0-0000-4000-8000-000000000001".to_string(),
            enabled: false,
            config: sample_bridge_config(),
            key_uid: "915d69e7-0000-4000-8000-000000000001".to_string(),
            key_active: true,
            created_at_ms: 1,
            updated_at_ms: 2,
            generation: 3,
            created_by_label: Some("Anna Kowalska".to_string()),
            secret_names: vec!["password".to_string()],
            secrets: vec![BusBridgeSecretWire {
                name: "password".to_string(),
                set_at_ms: 1_700_000_000_000,
                set_by: Some("u-1".to_string()),
                set_by_label: Some("Anna Kowalska".to_string()),
            }],
            status: vec![BusBridgeNodeStatusWire {
                node_id: "node-a".to_string(),
                node_label: "Serwer A".to_string(),
                is_local: true,
                ts_ms: 1_700_000_100_000,
                stale: false,
                generation: 3,
                state: "running".to_string(),
                since_ms: 1_700_000_000_000,
                detail: None,
                cert_expires_ms: Some(1_800_000_000_000),
                routes: vec![sample_route_status()],
                protocol: Some("mqtt 5".to_string()),
                detail_code: None,
            }],
            status_complete: true,
        }
    }

    #[test]
    fn bridge_requests_and_responses_round_trip() {
        round_trip(BusPayload::BridgeListRequest {});
        round_trip(BusPayload::BridgeListResponse {
            bridges: vec![BusBridgeSummaryWire {
                bridge_id: "b0b0b0b0-0000-4000-8000-000000000001".to_string(),
                name: "mqtt-szpital".to_string(),
                kind: "mqtt".to_string(),
                environment: "prod".to_string(),
                enabled: true,
                key_uid: "915d69e7-0000-4000-8000-000000000001".to_string(),
                address: "mqtt.szpital.local:8883".to_string(),
                extra_hosts: 2,
                tls_mode: "server".to_string(),
                routes_out: 2,
                routes_in: 1,
                state: "running".to_string(),
                state_since_ms: 5,
                state_detail: None,
                hosting_nodes: 1,
                lag_total: 31_880,
                msgs_total: 99,
                reported_at_ms: 7,
                last_error: None,
                created_at_ms: 1,
                updated_at_ms: 2,
                created_by_label: None,
                state_detail_code: Some("topic_environment_mismatch".to_string()),
            }],
            blockers: vec![BusBridgeBlockerWire {
                node_id: "node-b".to_string(),
                node_label: "Serwer B".to_string(),
                reason: "lacks_bridge_support".to_string(),
            }],
            status_complete: true,
        });
        round_trip(BusPayload::BridgeGetRequest {
            bridge_id: "b".to_string(),
        });
        round_trip(BusPayload::BridgeGetResponse {
            bridge: sample_bridge_detail(),
        });
        round_trip(BusPayload::BridgeCreateRequest {
            config: sample_bridge_config(),
            confirm_unencrypted: true,
        });
        round_trip(BusPayload::BridgeCreateResponse {
            bridge: sample_bridge_detail(),
        });
        round_trip(BusPayload::BridgeUpdateRequest {
            bridge_id: "b".to_string(),
            config: sample_bridge_config(),
            expected_updated_at_ms: 2,
            confirm_unencrypted: false,
        });
        round_trip(BusPayload::BridgeUpdateResponse {
            bridge: sample_bridge_detail(),
            secrets_cleared: true,
        });
        round_trip(BusPayload::BridgeDeleteRequest {
            bridge_id: "b".to_string(),
            confirm_name: "mqtt-szpital".to_string(),
        });
        round_trip(BusPayload::BridgeDeleteResponse {
            removal: BusBridgeRemovalWire {
                key_uid: "k".to_string(),
                rights_removed: 3,
                policies_removed: 1,
                key_kept: false,
                consumers_removed: 2,
                cursor_removed: true,
            },
        });
        round_trip(BusPayload::BridgeSetEnabledRequest {
            bridge_id: "b".to_string(),
            enabled: true,
        });
        round_trip(BusPayload::BridgeSetEnabledResponse {
            bridge: sample_bridge_detail(),
        });
        round_trip(BusPayload::BridgeSecretSetRequest {
            bridge_id: "b".to_string(),
            name: "password".to_string(),
            value: BusBridgeSecretValue::new("hunter2"),
        });
        round_trip(BusPayload::BridgeSecretSetResponse {
            secrets: sample_bridge_detail().secrets,
        });
        round_trip(BusPayload::BridgeSecretClearRequest {
            bridge_id: "b".to_string(),
            name: "password".to_string(),
        });
        round_trip(BusPayload::BridgeSecretClearResponse { secrets: vec![] });
        round_trip(BusPayload::BridgeRouteSetRequest {
            bridge_id: "b".to_string(),
            route: sample_bridge_config().routes.remove(0),
            expected_updated_at_ms: 2,
        });
        round_trip(BusPayload::BridgeRouteSetResponse {
            bridge: sample_bridge_detail(),
            route_id: "r".to_string(),
        });
        round_trip(BusPayload::BridgeRouteRemoveRequest {
            bridge_id: "b".to_string(),
            route_id: "r".to_string(),
            expected_updated_at_ms: 2,
        });
        round_trip(BusPayload::BridgeRouteRemoveResponse {
            bridge: sample_bridge_detail(),
            consumers_removed: 1,
        });
        round_trip(BusPayload::BridgeKeySetActiveRequest {
            bridge_id: "b".to_string(),
            active: false,
        });
        round_trip(BusPayload::BridgeKeySetActiveResponse {
            bridge: sample_bridge_detail(),
        });
        round_trip(BusPayload::BridgeStatusRequest {
            bridge_id: "b".to_string(),
            include_history: true,
            include_journal: true,
        });
        round_trip(BusPayload::BridgeStatusResponse {
            bridge_id: "b".to_string(),
            status: sample_bridge_detail().status,
            status_complete: true,
            history: vec![BusBridgeHistoryPointWire {
                ts_ms: 1,
                lag: 2,
                out_msgs: 3,
                in_msgs: 4,
                errors: 5,
            }],
            journal: vec![BusBridgeJournalEntryWire {
                ts: "2026-12-02 10:00:00".to_string(),
                action: "bus.bridge.enable".to_string(),
                actor_label: Some("Tomasz Nowak".to_string()),
                details: "name=mqtt-szpital".to_string(),
                ts_ms: 1_764_669_600_000,
                code: "enable".to_string(),
                facts: vec![BusBridgeFactWire {
                    key: "name".to_string(),
                    value: "mqtt-szpital".to_string(),
                }],
            }],
        });
        round_trip(BusPayload::BridgeTestRequest {
            bridge_id: None,
            draft: Some(sample_bridge_config()),
            secrets: vec![BusBridgeSecretInputWire {
                name: "password".to_string(),
                value: BusBridgeSecretValue::new("hunter2"),
            }],
        });
        round_trip(BusPayload::BridgeTestResponse {
            ok: false,
            node_id: "node-a".to_string(),
            node_label: "Serwer A".to_string(),
            steps: vec![BusBridgeTestStepWire {
                step: "driver".to_string(),
                ok: false,
                ms: 0,
                message_code: "driver_unavailable".to_string(),
                hint_code: "driver_unavailable".to_string(),
                detail: "kind=mqtt".to_string(),
            }],
        });
    }

    /// Optional fields of a request from a client that predates them decode
    /// to their defaults, and a route that says nothing about `enabled` is on.
    #[test]
    fn bridge_fields_default_when_absent() {
        #[derive(SerdeSerialize)]
        struct LegacyRoute {
            direction: String,
            topic: String,
        }
        #[derive(SerdeSerialize)]
        struct LegacyConfig {
            name: String,
            kind: String,
            routes: Vec<LegacyRoute>,
        }
        #[derive(SerdeSerialize)]
        enum LegacyBusPayload {
            BridgeCreateRequest { config: LegacyConfig },
            BridgeStatusRequest { bridge_id: String },
            BridgeTestRequest {},
        }
        let encode = |payload: LegacyBusPayload| crate::cbor::encode(&payload).expect("encode");
        let decoded: BusPayload =
            crate::cbor::decode(&encode(LegacyBusPayload::BridgeCreateRequest {
                config: LegacyConfig {
                    name: "b".to_string(),
                    kind: "mqtt".to_string(),
                    routes: vec![LegacyRoute {
                        direction: "in".to_string(),
                        topic: "t".to_string(),
                    }],
                },
            }))
            .expect("decode");
        let BusPayload::BridgeCreateRequest {
            config,
            confirm_unencrypted,
        } = decoded
        else {
            panic!("expected a create request");
        };
        assert!(!confirm_unencrypted);
        assert_eq!(config.environment, "");
        assert_eq!(config.endpoint_json, "");
        assert!(config.routes[0].enabled && config.routes[0].route_id.is_empty());

        let decoded: BusPayload =
            crate::cbor::decode(&encode(LegacyBusPayload::BridgeStatusRequest {
                bridge_id: "b".to_string(),
            }))
            .expect("decode");
        assert_eq!(
            decoded,
            BusPayload::BridgeStatusRequest {
                bridge_id: "b".to_string(),
                include_history: false,
                include_journal: false,
            }
        );
        let decoded: BusPayload =
            crate::cbor::decode(&encode(LegacyBusPayload::BridgeTestRequest {})).expect("decode");
        assert_eq!(
            decoded,
            BusPayload::BridgeTestRequest {
                bridge_id: None,
                draft: None,
                secrets: vec![],
            }
        );
    }

    /// The read-position move and what the status says about it round-trip,
    /// and a peer that predates the fields decodes to their defaults.
    #[test]
    fn route_status_counters_round_trip() {
        let status = sample_route_status();
        let bytes = crate::cbor::encode(&status).expect("encode");
        let decoded: BusBridgeRouteStatusWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!((decoded.deduplicated, decoded.fenced), (7, 2));
        assert_eq!(decoded, status);
    }

    #[test]
    fn bridge_cursor_reset_wire_round_trips_and_defaults() {
        round_trip(BusPayload::BridgeCursorResetRequest {
            bridge_id: "b".to_string(),
            route_id: "r".to_string(),
            to: "timestamp".to_string(),
            at_ms: Some(1_700_000_000_000),
        });
        round_trip(BusPayload::BridgeCursorResetRequest {
            bridge_id: "b".to_string(),
            route_id: "r".to_string(),
            to: "latest".to_string(),
            at_ms: None,
        });
        round_trip(BusPayload::BridgeCursorResetResponse {
            route_id: "r".to_string(),
            epoch: 4,
            positions: vec![sample_source_position()],
        });
        let mut status = sample_route_status();
        status.direction = "in".to_string();
        status.lag = 49;
        status.source_positions = vec![sample_source_position()];
        status.cursor_reset = Some(BusBridgeCursorResetWire {
            at_ms: 1_700_000_000_500,
            user_label: "Anna Kowalska".to_string(),
            to: "earliest".to_string(),
        });
        round_trip(BusPayload::BridgeStatusResponse {
            bridge_id: "b".to_string(),
            status: vec![BusBridgeNodeStatusWire {
                node_id: "n1".to_string(),
                node_label: "node".to_string(),
                is_local: true,
                ts_ms: 1,
                stale: false,
                generation: 1,
                state: "running".to_string(),
                since_ms: 1,
                detail: None,
                cert_expires_ms: None,
                routes: vec![status],
                protocol: Some("kafka".to_string()),
                detail_code: None,
            }],
            status_complete: true,
            history: vec![],
            journal: vec![],
        });

        #[derive(SerdeSerialize)]
        struct LegacyRouteStatus {
            route_id: String,
            direction: String,
            topic: String,
            state: String,
            since_ms: i64,
            lag: u64,
            msgs: u64,
            bytes: u64,
            errors: u64,
            rejected: u64,
            dropped: u64,
            loop_dropped: u64,
            gap_msgs: u64,
            inflight_bytes: u64,
            last_ok_ms: i64,
        }
        let bytes = crate::cbor::encode(&LegacyRouteStatus {
            route_id: "r".to_string(),
            direction: "in".to_string(),
            topic: "t".to_string(),
            state: "running".to_string(),
            since_ms: 1,
            lag: 2,
            msgs: 3,
            bytes: 4,
            errors: 0,
            rejected: 0,
            dropped: 0,
            loop_dropped: 0,
            gap_msgs: 0,
            inflight_bytes: 0,
            last_ok_ms: 5,
        })
        .expect("encode");
        let decoded: BusBridgeRouteStatusWire = crate::cbor::decode(&bytes).expect("decode");
        assert!(decoded.source_positions.is_empty() && decoded.cursor_reset.is_none());
        assert_eq!(
            (decoded.deduplicated, decoded.fenced),
            (0, 0),
            "a node that predates the counters sends none"
        );

        #[derive(SerdeSerialize)]
        struct LegacyRemoval {
            key_uid: String,
            rights_removed: u32,
            policies_removed: u32,
            key_kept: bool,
            consumers_removed: u32,
        }
        let bytes = crate::cbor::encode(&LegacyRemoval {
            key_uid: "k".to_string(),
            rights_removed: 1,
            policies_removed: 0,
            key_kept: false,
            consumers_removed: 2,
        })
        .expect("encode");
        let decoded: BusBridgeRemovalWire = crate::cbor::decode(&bytes).expect("decode");
        assert!(!decoded.cursor_removed);

        #[derive(SerdeSerialize)]
        enum LegacyReset {
            BridgeCursorResetRequest {
                bridge_id: String,
                route_id: String,
                to: String,
            },
        }
        let bytes = crate::cbor::encode(&LegacyReset::BridgeCursorResetRequest {
            bridge_id: "b".to_string(),
            route_id: "r".to_string(),
            to: "earliest".to_string(),
        })
        .expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::BridgeCursorResetRequest {
                bridge_id: "b".to_string(),
                route_id: "r".to_string(),
                to: "earliest".to_string(),
                at_ms: None,
            }
        );
    }

    /// A secret never shows in `Debug`, which is what a log line or a failed
    /// assertion prints, and no response type has a field that could hold one.
    #[test]
    fn a_bridge_secret_is_redacted_in_debug_output() {
        let request = BusPayload::BridgeSecretSetRequest {
            bridge_id: "b".to_string(),
            name: "password".to_string(),
            value: BusBridgeSecretValue::new("hunter2-very-secret"),
        };
        assert!(!format!("{request:?}").contains("hunter2"));
        let test = BusPayload::BridgeTestRequest {
            bridge_id: None,
            draft: None,
            secrets: vec![BusBridgeSecretInputWire {
                name: "password".to_string(),
                value: BusBridgeSecretValue::new("hunter2-very-secret"),
            }],
        };
        assert!(!format!("{test:?}").contains("hunter2"));
    }

    /// A subject entry from a peer built before `bridge_name` decodes to "no
    /// bridge".
    #[test]
    fn subject_wire_without_bridge_name_decodes() {
        #[derive(SerdeSerialize)]
        struct LegacySubject {
            subject_type: String,
            subject_id: String,
            label: String,
        }
        let bytes = crate::cbor::encode(&LegacySubject {
            subject_type: "user".to_string(),
            subject_id: "u".to_string(),
            label: "L".to_string(),
        })
        .expect("encode");
        let decoded: BusSubjectWire = crate::cbor::decode(&bytes).expect("decode");
        assert_eq!(decoded.bridge_name, None);
        assert_eq!(decoded.member_count, None);
    }

    /// ciborium tags `BusPayload` by variant NAME, so a rename breaks every
    /// deployed dashboard while each round trip above stays green (it
    /// re-encodes with the new name). The full list, in declaration order,
    /// pins both: a rename or an insertion fails here; a new variant is
    /// appended to the END of the enum and to the end of this list.
    #[test]
    fn bus_payload_variant_names_are_pinned_in_order() {
        const SOURCE: &str = include_str!("bus.rs");
        crate::wire_pin::assert_parseable(SOURCE);
        let payload = crate::wire_pin::wire_enums(SOURCE)
            .into_iter()
            .find(|item| item.name == "BusPayload")
            .expect("BusPayload is declared in bus.rs");
        let live: Vec<String> = payload
            .members
            .iter()
            .map(|m| {
                // `Name | field…`, or `Name {}`-style for an empty struct
                // variant; attributes (if any) come first.
                let head = m.split(" | ").next().unwrap_or(m);
                head.split_whitespace()
                    .filter(|token| *token != "{}")
                    .last()
                    .unwrap_or(head)
                    .to_string()
            })
            .collect();
        let pinned = [
            "TopicListRequest",
            "TopicListResponse",
            "TopicCreateRequest",
            "TopicCreateResponse",
            "TopicUpdateRequest",
            "TopicUpdateResponse",
            "TopicDeleteRequest",
            "TopicDeleteResponse",
            "TopicDetailRequest",
            "TopicDetailResponse",
            "GroupListRequest",
            "GroupListResponse",
            "GroupDetailRequest",
            "GroupDetailResponse",
            "GroupPauseRequest",
            "GroupPauseResponse",
            "GroupResumeRequest",
            "GroupResumeResponse",
            "OffsetResetRequest",
            "OffsetResetResponse",
            "MessagesBrowseRequest",
            "MessagesBrowseResponse",
            "DlqListRequest",
            "DlqListResponse",
            "DlqRetryRequest",
            "DlqRetryResponse",
            "DlqDiscardRequest",
            "DlqDiscardResponse",
            "DlqRetryAllRequest",
            "DlqRetryAllResponse",
            "AclListRequest",
            "AclListResponse",
            "AclSetRequest",
            "AclSetResponse",
            "StatsSnapshotRequest",
            "StatsSnapshotResponse",
            "QuotaGetRequest",
            "QuotaGetResponse",
            "QuotaSetRequest",
            "QuotaSetResponse",
            "CapabilitiesRequest",
            "CapabilitiesResponse",
            "ReplicaListRequest",
            "ReplicaListResponse",
            "ReassignRequest",
            "ReassignResponse",
            "LeaderTransferRequest",
            "LeaderTransferResponse",
            "FieldPolicyListRequest",
            "FieldPolicyListResponse",
            "FieldPolicySetRequest",
            "FieldPolicySetResponse",
            "FieldPolicyDeleteRequest",
            "FieldPolicyDeleteResponse",
            "SchemaSubjectListRequest",
            "SchemaSubjectListResponse",
            "SchemaVersionListRequest",
            "SchemaVersionListResponse",
            "SchemaGetRequest",
            "SchemaGetResponse",
            "SchemaDerivedGetRequest",
            "SchemaDerivedGetResponse",
            "SchemaRegisterRequest",
            "SchemaRegisterResponse",
            "SchemaCompatibilitySetRequest",
            "SchemaCompatibilitySetResponse",
            "SchemaDeleteRequest",
            "SchemaDeleteResponse",
            "LagHistoryRequest",
            "LagHistoryResponse",
            "OffsetForTimestampRequest",
            "OffsetForTimestampResponse",
            "SubjectDirectoryRequest",
            "SubjectDirectoryResponse",
            "FieldPolicyPreviewRequest",
            "FieldPolicyPreviewResponse",
            "FieldHashKeyInfoRequest",
            "FieldHashKeyInfoResponse",
            "FieldHashKeyRotateRequest",
            "FieldHashKeyRotateResponse",
            "SchemaForRecordGetRequest",
            "SchemaForRecordGetResponse",
            "SchemaFieldsGetRequest",
            "SchemaFieldsGetResponse",
            "LeaderBalancePlanRequest",
            "LeaderBalancePlanResponse",
            "LeaderBalanceApplyRequest",
            "LeaderBalanceApplyResponse",
            "BridgeListRequest",
            "BridgeListResponse",
            "BridgeGetRequest",
            "BridgeGetResponse",
            "BridgeCreateRequest",
            "BridgeCreateResponse",
            "BridgeUpdateRequest",
            "BridgeUpdateResponse",
            "BridgeDeleteRequest",
            "BridgeDeleteResponse",
            "BridgeSetEnabledRequest",
            "BridgeSetEnabledResponse",
            "BridgeSecretSetRequest",
            "BridgeSecretSetResponse",
            "BridgeSecretClearRequest",
            "BridgeSecretClearResponse",
            "BridgeRouteSetRequest",
            "BridgeRouteSetResponse",
            "BridgeRouteRemoveRequest",
            "BridgeRouteRemoveResponse",
            "BridgeStatusRequest",
            "BridgeStatusResponse",
            "BridgeTestRequest",
            "BridgeTestResponse",
            "BridgeKeySetActiveRequest",
            "BridgeKeySetActiveResponse",
            "BridgeCursorResetRequest",
            "BridgeCursorResetResponse",
        ];
        assert_eq!(
            live, pinned,
            "BusPayload variants were renamed, reordered or inserted mid-enum - append only"
        );
    }
}
