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
    /// What a publish needs beyond `acks`: 'majority' (a majority of every
    /// configured replica, the default) | 'available' (the earlier rule, a
    /// lone leader may acknowledge at two replicas). Absent: the default on
    /// create, unchanged on update. Appended; a server before it ignores it.
    #[serde(default)]
    pub ack_guarantee: Option<String>,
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
    /// 'majority' | 'available' (`BusTopicOptionsWire::ack_guarantee`).
    /// Empty from a server before it, whose leaders apply the earlier rule.
    #[serde(default)]
    pub ack_guarantee: String,
    /// `BusTopicSummaryWire::generation`.
    #[serde(default)]
    pub generation: String,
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
    /// Which topic of this name it is: one deleted and made again has another
    /// value. A number in text, past what a browser counts exactly; empty from a
    /// server before it. `TopicDeleteRequest` takes it back.
    #[serde(default)]
    pub generation: String,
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
    /// Topics of this org whose `schema_id` names this subject, of those the
    /// caller may know about (the same ones `TopicList` shows). The hard-delete
    /// guard refuses on every such topic, so a delete can be refused although
    /// this list is empty. Empty on a peer built before this field existed.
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
// Traffic statistics (TB-05 S4)
// =============================================================================

/// Which statistics a query or a live subscription is about. Kinds are
/// `publish`, `consume`, `fetch`, `flow`, `step`, `bridge_out` and
/// `bridge_in`. A subject is a list of parts: `[topic]` for `publish`,
/// `[topic, group]` for `consume`/`fetch`, `[flow_id, trigger]` for `flow`,
/// `[flow_id, node_id]` for `step`, `[bridge_id, route_id, topic]` for the
/// bridges (the topic the route had when the traffic was counted; rows
/// counted before TB-05 S4-fix have no topic part).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsScopeWire {
    /// Empty: every kind.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// The leading parts of a subject (`[topic]` selects the topic's publish
    /// row and every subscription and pull row of it); empty: every subject.
    #[serde(default)]
    pub subject_prefix: Vec<String>,
    /// Cluster node ids; empty: every node.
    #[serde(default)]
    pub nodes: Vec<String>,
    /// One row (and one series) per node instead of the nodes added up.
    #[serde(default)]
    pub group_by_node: bool,
    /// Draw chart series.
    #[serde(default)]
    pub series: bool,
    /// The subjects to draw a series of; empty with `series` set: the ones
    /// with the most calls among the rows of the answer.
    #[serde(default)]
    pub series_of: Vec<StatsSeriesKeyWire>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, SerdeSerialize, SerdeDeserialize)]
pub struct StatsSeriesKeyWire {
    pub kind: String,
    #[serde(default)]
    pub subject: Vec<String>,
}

/// The statistics the live subscription repeats: the same scope as a query,
/// over the last `window_ms` (0: 15 minutes; at most 24 hours).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsLiveWire {
    #[serde(default)]
    pub scope: BusStatsScopeWire,
    #[serde(default)]
    pub window_ms: i64,
}

/// One row of the statistics table. Every duration and size figure is `None`
/// when no call of the row carried one (a long-poll read has no time; a
/// refused call has no size).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct StatsRowWire {
    pub kind: String,
    #[serde(default)]
    pub subject: Vec<String>,
    /// The name of `subject[0]` when the server knows one (flow, bridge).
    #[serde(default)]
    pub label: Option<String>,
    /// The name of the step of a flow step row (`subject[1]`), the topic the
    /// traffic of a bridge route went through (`subject[2]`).
    #[serde(default)]
    pub detail: Option<String>,
    /// `None` unless the query asked for rows per node.
    #[serde(default)]
    pub node_id: Option<String>,
    pub calls: u64,
    pub records: u64,
    pub errors: u64,
    pub bytes: u64,
    #[serde(default)]
    pub size_avg: Option<u64>,
    #[serde(default)]
    pub size_max: Option<u64>,
    #[serde(default)]
    pub size_p50: Option<u64>,
    #[serde(default)]
    pub size_p95: Option<u64>,
    #[serde(default)]
    pub dur_avg_us: Option<u64>,
    #[serde(default)]
    pub dur_p50_us: Option<u64>,
    #[serde(default)]
    pub dur_p95_us: Option<u64>,
    #[serde(default)]
    pub dur_p99_us: Option<u64>,
    #[serde(default)]
    pub dur_max_us: Option<u64>,
}

/// One point of one series: a bucket of `resolution_ms` starting at `at_ms`.
/// The last bucket of a live range is still being counted.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct StatsPointWire {
    pub at_ms: i64,
    pub kind: String,
    #[serde(default)]
    pub subject: Vec<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    pub calls: u64,
    pub records: u64,
    pub errors: u64,
    pub bytes: u64,
    #[serde(default)]
    pub dur_p95_us: Option<u64>,
}

/// A cluster node in an answer; `reason` says why it gave no data
/// (`unsupported`, `unreachable`, `no_answer`, `refused`, `bad_reply`,
/// `membership_unknown`).
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct StatsNodeWire {
    pub node_id: String,
    #[serde(default)]
    pub node_label: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// With `reason` `refused`: the version of the statistics question the
    /// node speaks, other than `required_version`, the one the node that
    /// answers the GUI asks in. A build from before TB-08 does not say it.
    #[serde(default)]
    pub peer_version: Option<u32>,
    #[serde(default)]
    pub required_version: Option<u32>,
}

/// Something wrong with a node's sending of its statistics to the shared
/// PostgreSQL database.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct StatsAlarmWire {
    pub node_id: String,
    #[serde(default)]
    pub node_label: String,
    /// `ship`, `maintenance` or `buffer`.
    pub source: String,
    /// The stable code (`auth_refused`, `partition_missing`, ...).
    pub code: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub since_ms: i64,
    #[serde(default)]
    pub failures: u64,
}

/// The answer to one statistics question, already restricted to what the
/// caller may see.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsAnswerWire {
    pub from_ms: i64,
    pub to_ms: i64,
    /// Width of a series bucket (also what the data could resolve).
    pub resolution_ms: i64,
    #[serde(default)]
    pub rows: Vec<StatsRowWire>,
    #[serde(default)]
    pub series: Vec<StatsPointWire>,
    /// `nodes` (files of the nodes), `shared` (the PostgreSQL history),
    /// `shared_unavailable` (it did not answer; the files were used) or
    /// `shared_slow` (it answers but not this question in time; likewise).
    #[serde(default)]
    pub history: String,
    #[serde(default)]
    pub nodes_answered: Vec<StatsNodeWire>,
    #[serde(default)]
    pub nodes_missing: Vec<StatsNodeWire>,
    #[serde(default)]
    pub alarms: Vec<StatsAlarmWire>,
    /// Topics of the instance the caller may read, of all of them: when the
    /// first is smaller, rows of other topics (and of flows and bridges that
    /// use them) are left out.
    #[serde(default)]
    pub topics_visible: u32,
    #[serde(default)]
    pub topics_total: u32,
    /// Why numbers are missing (`stats_not_running`, `query_failed`,
    /// `membership_unknown`).
    #[serde(default)]
    pub error: Option<String>,
    /// The range starts before the oldest data the answering table keeps:
    /// nothing before this moment is in the figures (the retention removed
    /// it). `None` when the whole range is covered. With series, the later
    /// start of the rows' and the series' tables.
    #[serde(default)]
    pub covered_from_ms: Option<i64>,
    /// Why the series asked for are missing although the rows are there:
    /// `series_unavailable` when the series could not be read from the rows
    /// the ranking was read from (the shared history went away or came back
    /// between the two questions, twice).
    #[serde(default)]
    pub series_error: Option<String>,
}

/// A message journal bridge the shared statistics history can take its
/// PostgreSQL connection from.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsPgBridgeWire {
    pub bridge_id: String,
    #[serde(default)]
    pub name: String,
    /// `host:port` of the first address.
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub schema: String,
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub enabled: bool,
    /// Why it cannot carry the history (`pg_bridge_missing`,
    /// `pg_bridge_unusable`, `pg_bridge_environment_mismatch`); absent when it
    /// can. A bridge that is switched off can be chosen: nothing is sent
    /// while it is off.
    #[serde(default)]
    pub problem: Option<String>,
    /// The bridge belongs to another instance or organization; nothing else
    /// about it is told.
    #[serde(default)]
    pub elsewhere: bool,
}

/// How far one node got with sending its statistics to PostgreSQL.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsShipNodeWire {
    pub node_id: String,
    #[serde(default)]
    pub node_label: String,
    /// `false` while the node keeps the history in its file only.
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub shipped_through_ms: Option<i64>,
    /// Rows that ended and wait in the file.
    #[serde(default)]
    pub backlog_rows: u64,
    /// Rows the buffer dropped before they were sent.
    #[serde(default)]
    pub rows_lost: u64,
    #[serde(default)]
    pub alarms: Vec<StatsAlarmWire>,
}

/// The settings of the traffic statistics (they hold for every node) and what
/// they amount to at the moment.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusStatsSettingsWire {
    pub enabled: bool,
    /// `sqlite` or `postgres`.
    pub storage: String,
    pub minute_retention_hours: u32,
    pub hour_retention_days: u32,
    /// The chosen connection.
    #[serde(default)]
    pub pg_bridge: Option<BusStatsPgBridgeWire>,
    /// The journal bridges of this instance with a PostgreSQL backend.
    #[serde(default)]
    pub candidates: Vec<BusStatsPgBridgeWire>,
    /// Empty unless the history goes to PostgreSQL.
    #[serde(default)]
    pub nodes: Vec<BusStatsShipNodeWire>,
    #[serde(default)]
    pub nodes_missing: Vec<StatsNodeWire>,
    /// Rows and bytes of the statistics file of the node that answered.
    #[serde(default)]
    pub minute_rows: u64,
    #[serde(default)]
    pub hour_rows: u64,
    #[serde(default)]
    pub file_bytes: u64,
    /// The caller may save: these settings hold for every organization, so
    /// only a platform administrator changes them.
    #[serde(default)]
    pub can_edit: bool,
    /// The environment of the node that answered; a PostgreSQL connection must
    /// be of the same one.
    #[serde(default)]
    pub environment: String,
}

fn stats_default_true() -> bool {
    true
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
    /// The replication factor the topic is configured with: a partition with
    /// fewer `replicas` has fewer copies than wanted (it was placed while
    /// nodes were out of reach). `0` from a peer that does not report it.
    /// Appended.
    #[serde(default)]
    pub configured_replicas: u32,
}

/// Whether bus replication runs on the answering node (`ReplicaListResponse::
/// replication`). A node whose mesh is configured keeps its replicated
/// partitions unavailable until it does.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusReplicationStatusWire {
    /// `"standalone"` (no mesh configured: the node serves alone),
    /// `"starting"` (the mesh is coming up), `"up"` (replication runs),
    /// `"mesh_failed"` (the configured mesh did not start; retried) or
    /// `"init_failed"` (the mesh runs, the replication of this instance did
    /// not start; retried).
    pub state: String,
    /// Failed attempts so far, `0` unless a `*_failed` state.
    pub failed_attempts: u32,
    /// The last failure, empty unless a `*_failed` state.
    pub last_error: String,
    /// When the failures began (ms since the epoch), `0` unless a
    /// `*_failed` state.
    pub failed_since_ms: i64,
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
        /// The topic the caller saw (`BusTopicSummaryWire::generation`): when
        /// another one has the name by now, nothing is deleted. `None`: whatever
        /// has the name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<String>,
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
        /// The entries for every topic at once: they open this one too, unless
        /// an entry of the topic says otherwise. They are not changed here.
        #[serde(default)]
        every_topic: Vec<BusAclEntryWire>,
    },
    AclSetRequest {
        topic: String,
        subject_type: String,
        subject_id: String,
        /// 'allow' | 'deny' | 'clear' ('clear' removes the row entirely:
        /// without one the topic is closed to the subject).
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
        /// Whether replication runs on the answering node; `None` from a
        /// node that does not report it. Appended.
        #[serde(default)]
        replication: Option<BusReplicationStatusWire>,
    },

    // ===== M2 replication (PLAN-M2 §1f) - `#[policy(Admin)]` (site admin
    // tier, `bus_dispatch_admin`) =====
    /// Admin-triggered replica-set change: one partition (`partition:
    /// Some(n)`) or the whole topic (`partition: None`). The node only
    /// adds copies: the handler refuses a list that drops a current copy,
    /// a request without a partition, and one without
    /// `expected_leader_epoch`.
    ReassignRequest {
        topic: String,
        #[serde(default)]
        partition: Option<u32>,
        replicas: Vec<String>,
        /// The leader epoch the plan was made against; the node refuses the
        /// plan when the partition's copies changed since then. Appended.
        #[serde(default)]
        expected_leader_epoch: Option<u32>,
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
        /// A dry run: asks the source where the position would go and writes
        /// nothing (the answer has epoch 0).
        #[serde(default)]
        preview: bool,
    },
    BridgeCursorResetResponse {
        route_id: String,
        /// The epoch the new positions were written under (0 for a preview).
        epoch: u32,
        /// Where the route reads from now on, with the end of each partition.
        positions: Vec<BusBridgeSourcePositionWire>,
        /// Where the route read from before the move (the saved cursor; the
        /// ends are the ones of `positions`). Empty when none was saved.
        #[serde(default)]
        previous: Vec<BusBridgeSourcePositionWire>,
    },
    /// TB-05 D3: one page of the message journal of a bridge (`bus.log`; the
    /// content of a row only for a topic the caller may read). `key` is the
    /// key of the message as the caller knows it: the server hashes it with
    /// the organization's key and only the hash is looked up. A journal in
    /// SQLite files is spread over the nodes: the answer merges them and says
    /// which did not answer (`nodes_missing`).
    LogQueryRequest {
        bridge_id: String,
        #[serde(default)]
        topic: Option<String>,
        /// The time range (Unix ms, `to` exclusive); both absent: the last hour.
        #[serde(default)]
        from_ms: Option<i64>,
        #[serde(default)]
        to_ms: Option<i64>,
        #[serde(default)]
        partition: Option<u32>,
        #[serde(default)]
        offset: Option<u64>,
        #[serde(default)]
        correlation_id: Option<String>,
        /// The key in clear; never printed, never in SQL, never audited.
        #[serde(default)]
        key: Option<BusBridgeSecretValue>,
        /// `none`, `masked`, `full` (content the route stores with nothing
        /// hidden, masked or hashed), `truncated`, `omitted_binary` or
        /// `omitted_error`. A key is searched among the rows written since the
        /// last rotation of the organisation's hash key.
        #[serde(default)]
        payload_state: Option<String>,
        /// Rows per page: 1 to 100 (25 when 0).
        #[serde(default)]
        limit: u32,
        /// `older` (default, from the newest) or `newer` from `cursor`.
        #[serde(default)]
        direction: String,
        #[serde(default)]
        cursor: Option<BusLogCursorWire>,
        /// Send the content of the rows (masked as the journal holds it).
        #[serde(default)]
        include_content: bool,
    },
    LogQueryResponse {
        rows: Vec<BusLogRowWire>,
        /// The cursor of the next older page (`None`: this is the last).
        #[serde(default)]
        older: Option<BusLogCursorWire>,
        /// The cursor of the next newer page (`None`: this is the first).
        #[serde(default)]
        newer: Option<BusLogCursorWire>,
        /// `postgres` or `sqlite`.
        #[serde(default)]
        backend: String,
        #[serde(default)]
        nodes_answered: Vec<BusLogNodeWire>,
        #[serde(default)]
        nodes_missing: Vec<BusLogNodeWire>,
        /// Rows seen twice (the same record in the files of two nodes).
        #[serde(default)]
        duplicates_removed: u32,
        /// The time range that was applied.
        #[serde(default)]
        from_ms: i64,
        #[serde(default)]
        to_ms: i64,
    },
    /// TB-05 D3: the SQL script a database administrator runs for a journal
    /// in `external` schema mode ("Pokaz skrypt SQL"). `bus.bridge` + org
    /// Admin; changes nothing, works for a draft that is not saved yet.
    LogExternalScriptRequest {
        /// Default `tentabus`.
        #[serde(default)]
        schema: String,
        /// Default `message_log`.
        #[serde(default)]
        table: String,
        /// The role the bridge logs in as.
        role: String,
    },
    LogExternalScriptResponse {
        script: String,
    },
    /// TB-05 S4: statistics of the whole cluster over `[from_ms, to_ms)`
    /// (`bus.read` on the instance; rows of topics the caller may not read
    /// are left out).
    StatsQueryRequest {
        #[serde(default)]
        scope: BusStatsScopeWire,
        from_ms: i64,
        to_ms: i64,
    },
    StatsQueryResponse {
        answer: BusStatsAnswerWire,
    },
    /// TB-05 S4: opens the statistics stream; the answer is a series of
    /// `StatsEvent` chunks until the stream is closed.
    StatsSubscribeRequest {
        /// 1000 to 10000; 0: 2000.
        #[serde(default)]
        interval_ms: u32,
        /// Send the overview snapshot with every event.
        #[serde(default = "stats_default_true")]
        overview: bool,
        /// Also repeat this statistics question.
        #[serde(default)]
        live: Option<BusStatsLiveWire>,
    },
    StatsEvent {
        seq: u64,
        at_ms: i64,
        /// The overview, restricted to what the subscriber may read; its
        /// publish rates are the sum over the cluster.
        #[serde(default)]
        snapshot: Option<BusStatsSnapshotWire>,
        #[serde(default)]
        live: Option<BusStatsAnswerWire>,
        /// Nodes left out of this event's figures.
        #[serde(default)]
        nodes_missing: Vec<StatsNodeWire>,
        /// When `snapshot` was made. Every event carries the newest overview,
        /// so one whose live answer alone is new repeats it: a subscriber
        /// takes an overview as a new measurement only when this changes.
        #[serde(default)]
        snapshot_at_ms: Option<i64>,
    },
    /// TB-05 S4: the SQL a database administrator runs for a shared statistics
    /// history the node does not manage (`bus.bridge` + `org.admin`).
    StatsExternalScriptRequest {
        /// Empty: `tentabus`.
        #[serde(default)]
        schema: String,
        /// The role the journal bridge logs in as.
        role: String,
    },
    StatsExternalScriptResponse {
        script: String,
    },
    /// TB-05 G1: the statistics settings (`bus.admin` + `org.admin`).
    StatsSettingsGetRequest,
    StatsSettingsGetResponse {
        settings: BusStatsSettingsWire,
    },
    /// TB-05 G1: saves the statistics settings for every node. Platform
    /// administrator, on top of `bus.admin` + `org.admin`.
    StatsSettingsSetRequest {
        enabled: bool,
        /// `sqlite` or `postgres`.
        storage: String,
        /// A journal bridge of this instance; absent keeps the stored choice.
        #[serde(default)]
        pg_bridge_id: Option<String>,
        minute_retention_hours: u32,
        hour_retention_days: u32,
    },
    StatsSettingsSetResponse {
        settings: BusStatsSettingsWire,
    },
    /// TB-05 G2: the journal bridges of this instance. Without a topic it
    /// serves the journal browser (`bus.log`, as a reader of the journal cannot
    /// list bridges); with one it serves the topic's journal settings
    /// (`bus.bridge` + `org.admin`) and says whether each bridge may keep that
    /// topic's content.
    LogSourcesRequest {
        #[serde(default)]
        topic: Option<String>,
    },
    LogSourcesResponse {
        sources: Vec<BusLogSourceWire>,
        /// Only for a request without a topic: the topics whose journal rows
        /// the caller may see, so a screen offers no topic it would refuse.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        readable_topics: Option<Vec<String>>,
        /// Since when rows carry a key hash, so a search by key can find them:
        /// the age of the organization's hashing key. `None` while there is
        /// no key and no row can be found that way.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key_search_since_ms: Option<i64>,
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
    /// `next_offset`); -1 when it is not known (a route with no live session
    /// shows the saved cursor, which does not keep the end).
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

/// A place in the listing of the journal: the sort key of a row (newest
/// first: time, topic, generation, partition, offset, source). A page is
/// asked for with the cursor the previous answer gave.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLogCursorWire {
    pub published_at_ms: i64,
    pub topic: String,
    pub generation: i64,
    pub partition: i32,
    pub offset: i64,
    pub source_id: String,
}

/// A message journal bridge as the journal screens choose it.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLogSourceWire {
    pub bridge_id: String,
    pub name: String,
    /// `postgres` or `sqlite`.
    pub backend: String,
    pub enabled: bool,
    /// Only for a topic's settings: `ok`, `needs_rule`, `conceals_nothing`,
    /// `key_refused` or `binary` - whether the content of the topic may be kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_rule: Option<String>,
}

/// A node of the cluster that took part in a journal query.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLogNodeWire {
    pub node_id: String,
    #[serde(default)]
    pub node_label: String,
    /// Why a missing node gave no rows: `unsupported`, `unreachable`,
    /// `no_answer`, `refused`, `query_failed`, `key_unavailable` or
    /// `membership_unknown`; absent for a node that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One row of the journal as the console shows it.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct BusLogRowWire {
    pub published_at_ms: i64,
    pub topic: String,
    pub generation: i64,
    pub partition: i32,
    pub offset: i64,
    pub source_id: String,
    /// The node that wrote the row.
    #[serde(default)]
    pub logged_by: String,
    #[serde(default)]
    pub node_label: String,
    /// The keyed hash of the key of the message, in hex ("" when it has none).
    #[serde(default)]
    pub key_hash: String,
    pub size_bytes: i32,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub schema_id: Option<i32>,
    #[serde(default)]
    pub correlation_id: Option<String>,
    #[serde(default)]
    pub trace_id: Option<String>,
    /// The uid of the API key or flow that published it.
    #[serde(default)]
    pub producer: Option<String>,
    /// The `tf.*` headers as JSON text.
    #[serde(default)]
    pub headers: Option<String>,
    pub payload_state: String,
    /// The content as the journal holds it (masked); only when it was asked
    /// for and the caller may read the topic.
    #[serde(default)]
    pub content: Option<String>,
    /// The row has content the caller may not see (no right to read the topic).
    #[serde(default)]
    pub content_hidden: bool,
    /// `content` is cut to what a page may carry (64 KiB per row).
    #[serde(default)]
    pub content_cut: bool,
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

    // =========================================================================
    // M2 replication (PLAN-M2 §1f)
    // =========================================================================

    // =========================================================================
    // B1 / B1b (SUM/tentabus/PLAN-UI-20260923.md) - every field added there
    // is `#[serde(default)]`; each test below encodes the shape a peer built
    // BEFORE the field existed sends and decodes it with today's types.
    // =========================================================================

    // =========================================================================
    // M5-0e bridges
    // =========================================================================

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
            preview: true,
        });
        round_trip(BusPayload::BridgeCursorResetRequest {
            bridge_id: "b".to_string(),
            route_id: "r".to_string(),
            to: "latest".to_string(),
            at_ms: None,
            preview: false,
        });
        round_trip(BusPayload::BridgeCursorResetResponse {
            route_id: "r".to_string(),
            epoch: 4,
            positions: vec![sample_source_position()],
            previous: vec![sample_source_position()],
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
                preview: false,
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

    /// TB-05 D3: the journal query round-trips, a request that names only
    /// the bridge decodes with every filter off (the shape a first client
    /// sends), and the key in clear never shows in `Debug`.
    #[test]
    fn journal_query_wire_round_trips_and_defaults() {
        let cursor = BusLogCursorWire {
            published_at_ms: 1_700_000_000_123,
            topic: "e-recepty".to_string(),
            generation: 2,
            partition: 1,
            offset: 2_418_288,
            source_id: "tentabus-00000001".to_string(),
        };
        let request = BusPayload::LogQueryRequest {
            bridge_id: "b".to_string(),
            topic: Some("e-recepty".to_string()),
            from_ms: Some(1_700_000_000_000),
            to_ms: Some(1_700_003_600_000),
            partition: Some(1),
            offset: Some(7),
            correlation_id: Some("c-7f31a0".to_string()),
            key: Some(BusBridgeSecretValue::new("RCP-48100")),
            payload_state: Some("masked".to_string()),
            limit: 50,
            direction: "newer".to_string(),
            cursor: Some(cursor.clone()),
            include_content: true,
        };
        assert!(!format!("{request:?}").contains("RCP-48100"));
        round_trip(request);
        round_trip(BusPayload::LogQueryResponse {
            rows: vec![BusLogRowWire {
                published_at_ms: 1_700_000_000_123,
                topic: "e-recepty".to_string(),
                generation: 2,
                partition: 1,
                offset: 2_418_288,
                source_id: "tentabus-00000001".to_string(),
                logged_by: "node-a".to_string(),
                node_label: "Serwer A".to_string(),
                key_hash: "ab12".to_string(),
                size_bytes: 3_100,
                content_type: Some("application/json".to_string()),
                schema_id: None,
                correlation_id: Some("c-7f40e4".to_string()),
                trace_id: None,
                producer: Some("a14c9e07".to_string()),
                headers: Some("{\"tf.actor\":\"a14c9e07\"}".to_string()),
                payload_state: "masked".to_string(),
                content: Some("{\"pesel\":\"********123\"}".to_string()),
                content_hidden: false,
                content_cut: false,
            }],
            older: Some(cursor),
            newer: None,
            backend: "sqlite".to_string(),
            nodes_answered: vec![BusLogNodeWire {
                node_id: "node-a".to_string(),
                node_label: "Serwer A".to_string(),
                reason: None,
            }],
            nodes_missing: vec![BusLogNodeWire {
                node_id: "node-b".to_string(),
                node_label: "Serwer B".to_string(),
                reason: Some("unsupported".to_string()),
            }],
            duplicates_removed: 2,
            from_ms: 1_700_000_000_000,
            to_ms: 1_700_003_600_000,
        });
        round_trip(BusPayload::LogExternalScriptRequest {
            schema: "tentabus".to_string(),
            table: "message_log".to_string(),
            role: "tentabus_log".to_string(),
        });
        round_trip(BusPayload::LogExternalScriptResponse {
            script: "CREATE SCHEMA".to_string(),
        });

        // The shape a first client sends: only the bridge is named.
        #[derive(SerdeSerialize)]
        enum Minimal {
            LogQueryRequest { bridge_id: String },
        }
        let bytes = crate::cbor::encode(&Minimal::LogQueryRequest {
            bridge_id: "b".to_string(),
        })
        .expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::LogQueryRequest {
                bridge_id: "b".to_string(),
                topic: None,
                from_ms: None,
                to_ms: None,
                partition: None,
                offset: None,
                correlation_id: None,
                key: None,
                payload_state: None,
                limit: 0,
                direction: String::new(),
                cursor: None,
                include_content: false,
            }
        );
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
            "LogQueryRequest",
            "LogQueryResponse",
            "LogExternalScriptRequest",
            "LogExternalScriptResponse",
            "StatsQueryRequest",
            "StatsQueryResponse",
            "StatsSubscribeRequest",
            "StatsEvent",
            "StatsExternalScriptRequest",
            "StatsExternalScriptResponse",
            "StatsSettingsGetRequest",
            "StatsSettingsGetResponse",
            "StatsSettingsSetRequest",
            "StatsSettingsSetResponse",
            "LogSourcesRequest",
            "LogSourcesResponse",
        ];
        assert_eq!(
            live, pinned,
            "BusPayload variants were renamed, reordered or inserted mid-enum - append only"
        );
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// TB-05 S4: the requests as the browser codec builds them, byte for byte
    /// (`www/js/protocol/tentabus-tb05-stats-wire.test.js` pins the same hex),
    /// and what a request with nothing but its name decodes to.
    #[test]
    fn bus_stats_wire_golden() {
        let query = BusPayload::StatsQueryRequest {
            scope: BusStatsScopeWire {
                kinds: vec!["publish".to_string()],
                series: true,
                ..Default::default()
            },
            from_ms: 1000,
            to_ms: 61_000,
        };
        assert_eq!(
            hex(&crate::cbor::encode(&query).expect("encode")),
            "a1715374617473517565727952657175657374a36573636f7065a6656b696e647381677075626c6973686e\
             7375626a6563745f70726566697880656e6f646573806d67726f75705f62795f6e6f6465f466736572696573f5\
             697365726965735f6f66806766726f6d5f6d731903e865746f5f6d7319ee48"
        );
        let subscribe = BusPayload::StatsSubscribeRequest {
            interval_ms: 2000,
            overview: true,
            live: None,
        };
        assert_eq!(
            hex(&crate::cbor::encode(&subscribe).expect("encode")),
            "a175537461747353756273637269626552657175657374a36b696e74657276616c5f6d731907d0686f76657276\
             696577f5646c697665f6"
        );
        round_trip(query);
        round_trip(subscribe);
        round_trip(BusPayload::StatsEvent {
            seq: 3,
            at_ms: 1,
            snapshot: None,
            snapshot_at_ms: Some(-5),
            live: Some(BusStatsAnswerWire {
                rows: vec![StatsRowWire {
                    kind: "publish".to_string(),
                    subject: vec!["orders".to_string()],
                    label: None,
                    detail: None,
                    node_id: None,
                    calls: 2,
                    records: 20,
                    errors: 0,
                    bytes: 200,
                    size_avg: Some(10),
                    size_max: Some(12),
                    size_p50: Some(10),
                    size_p95: Some(12),
                    dur_avg_us: Some(5),
                    dur_p50_us: Some(5),
                    dur_p95_us: Some(9),
                    dur_p99_us: Some(9),
                    dur_max_us: Some(9),
                }],
                history: "nodes".to_string(),
                series_error: Some("series_unavailable".to_string()),
                ..Default::default()
            }),
            nodes_missing: vec![StatsNodeWire {
                node_id: "b".to_string(),
                node_label: "Server B".to_string(),
                reason: Some("refused".to_string()),
                peer_version: Some(4),
                required_version: Some(5),
            }],
        });

        #[derive(SerdeSerialize)]
        enum Minimal {
            StatsSubscribeRequest {},
        }
        let bytes = crate::cbor::encode(&Minimal::StatsSubscribeRequest {}).expect("encode");
        assert_eq!(
            crate::cbor::decode::<BusPayload>(&bytes).expect("decode"),
            BusPayload::StatsSubscribeRequest {
                interval_ms: 0,
                overview: true,
                live: None,
            }
        );
    }
}
