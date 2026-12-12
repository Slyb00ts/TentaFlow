// =============================================================================
// File: protocol/recording.rs - recording + frame_url host-function ABI payloads
// Purpose: single source of truth for the CBOR request/response structs of the
// seven recording host functions (`recording_save_snapshot`,
// `recording_save_segment`, `recording_get_url`, `recording_get_stream`,
// `recording_purge`, `recording_stats`, `frame_url`). Shared verbatim by the
// core host (decode input / encode output) and the addon SDK (encode input /
// decode output) so the wire format cannot drift between the two. Maps use
// integer keys (compact canonical form) via `#[cbor(map)]` + `#[n(N)]`.
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

// -----------------------------------------------------------------------------
// Input payloads
// -----------------------------------------------------------------------------

/// Input for `recording_save_snapshot_v1`. `retention_class` is optional on the
/// wire - when absent the host falls back to the owning camera row's class.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingSaveSnapshotInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub frame_ref: String,
    #[n(2)]
    pub retention_class: Option<crate::protocol::camera::RetentionClass>,
}

/// Input for `recording_save_segment_v1`. `retention_class` is optional on the
/// wire - when absent the host falls back to the owning camera row's class.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingSaveSegmentInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub duration_secs: u32,
    #[n(2)]
    pub retention_class: Option<crate::protocol::camera::RetentionClass>,
}

/// Input carrying a single `recording_ref` - shared by `get_stream` / `purge`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingRefInput {
    #[n(0)]
    pub recording_ref: String,
}

/// Input for `recording_get_url_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingGetUrlInput {
    #[n(0)]
    pub recording_ref: String,
    #[n(1)]
    pub ttl_secs: u64,
}

/// Input for `recording_stats_v1`. `camera_id` is optional - absent means "no
/// filter" (aggregate across all of the addon's cameras).
#[derive(Debug, Clone, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingStatsInput {
    #[n(0)]
    pub camera_id: Option<String>,
}

/// Input for `recording_list_v1`. `camera_id` is optional (absent = all of the
/// addon's cameras); `limit` caps the returned rows (host clamps to a sane max).
/// Only `kind = "segment"` per-vehicle event clips are returned - snapshots are
/// intentionally excluded from the browsable recordings list. The optional
/// server-side search filters compose with AND: `date_from`/`date_to` are unix
/// MILLISECONDS bounding `created_at`; `plate`/`adr` are case-insensitive
/// substring matches over the event's gated OCR winners. All new fields carry
/// high CBOR keys so an older client that omits them still decodes.
#[derive(Debug, Clone, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingListInput {
    #[n(0)]
    pub camera_id: Option<String>,
    #[n(1)]
    pub limit: u32,
    #[n(2)]
    pub date_from: Option<i64>,
    #[n(3)]
    pub date_to: Option<i64>,
    #[n(4)]
    pub plate: Option<String>,
    #[n(5)]
    pub adr: Option<String>,
}

/// Input for `frame_url_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FrameUrlInput {
    #[n(0)]
    pub frame_ref: String,
    #[n(1)]
    pub ttl_secs: u64,
}

// -----------------------------------------------------------------------------
// Output payloads
// -----------------------------------------------------------------------------

/// Output of `recording_save_snapshot_v1` / `recording_save_segment_v1`. For
/// snapshots `duration_ms` is `None`; for segments `width`/`height` are `None`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SaveRecordingOut {
    #[n(0)]
    pub recording_ref: String,
    #[n(1)]
    pub file_path: String,
    #[n(2)]
    pub file_size_bytes: u64,
    #[n(3)]
    pub duration_ms: Option<u32>,
    #[n(4)]
    pub width: Option<u32>,
    #[n(5)]
    pub height: Option<u32>,
    #[n(6)]
    pub hash_sha256: String,
    #[n(7)]
    pub created_at: u64,
}

/// Output of `recording_get_url_v1` / `frame_url_v1`. Multi-use signed URL until
/// `expires_unix_ms`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct UrlOut {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub expires_unix_ms: u64,
}

/// Output of `recording_get_stream_v1`. `data_b64` is the base64-encoded raw
/// recording payload (PNG or MP4 bytes).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct GetStreamOut {
    #[n(0)]
    pub data_b64: String,
    #[n(1)]
    pub file_size_bytes: u64,
    #[n(2)]
    pub hash_sha256: String,
}

/// Output of `recording_purge_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PurgeOut {
    #[n(0)]
    pub purged: bool,
}

/// Per-camera breakdown element of `recording_stats_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StatsPerCamera {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub snapshots: u64,
    #[n(2)]
    pub segments: u64,
    #[n(3)]
    pub size_bytes: u64,
}

/// Aggregate totals nested inside `StatsOut`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StatsTotals {
    #[n(0)]
    pub total_snapshots: u64,
    #[n(1)]
    pub total_segments: u64,
    #[n(2)]
    pub total_size_bytes: u64,
}

/// Output of `recording_stats_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StatsOut {
    #[n(0)]
    pub stats: StatsTotals,
    #[n(1)]
    pub per_camera: Vec<StatsPerCamera>,
}

/// One row of `recording_list_v1`: the catalog fields a recordings browser
/// needs to render a list and open a signed playback URL. `event_meta` is the
/// summary the per-vehicle event recorder wrote (plate/ADR OCR votes); it is
/// `None` for artifacts with no summary.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingListItem {
    #[n(0)]
    pub recording_ref: String,
    #[n(1)]
    pub camera_id: String,
    #[n(2)]
    pub created_at: i64,
    #[n(3)]
    pub duration_ms: Option<i64>,
    #[n(4)]
    pub file_size_bytes: i64,
    #[n(5)]
    pub event_meta: Option<Value>,
    /// Gated plate OCR winner for the event (NULL when unreadable). Also the
    /// server-side `plate` search target.
    #[n(6)]
    pub plate_text: Option<String>,
    /// Gated ADR OCR winner for the event (NULL when unreadable).
    #[n(7)]
    pub adr_text: Option<String>,
    /// Snapshot ref of the full downscaled frame at the event's best plate read
    /// (whole scene, not a crop). Resolve to an image URL via `frame_url_v1`.
    #[n(8)]
    pub plate_thumb_ref: Option<String>,
    /// Snapshot ref of the full downscaled frame at the event's best ADR read.
    #[n(9)]
    pub adr_thumb_ref: Option<String>,
}

/// Output of `recording_list_v1`.
#[derive(Debug, Clone, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RecordingListOut {
    #[n(0)]
    pub items: Vec<RecordingListItem>,
}
