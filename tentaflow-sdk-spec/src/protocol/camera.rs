// =============================================================================
// File: protocol/camera.rs - camera host-function ABI payloads
// Purpose: single source of truth for the CBOR request/response structs of the
// ten `camera_*_v1` host functions. Shared verbatim by the core host (decode
// input / encode output) and the addon SDK (encode input / decode output) so
// the wire format cannot drift between the two. Maps use integer keys (compact
// canonical form) via `#[cbor(map)]` + `#[n(N)]`. Zones and CV pipelines are
// free-form `Value`s; Core keeps them as JSON columns and converts at the host
// boundary.
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

wire_enum! {
    /// Run state of a camera's ingest session (the `cameras.status` column).
    pub enum CameraRunStatus {
        Offline = 0 => "offline",
        Starting = 1 => "starting",
        Online = 2 => "online",
        Error = 3 => "error",
        Stopping = 4 => "stopping",
    }
}

wire_enum! {
    /// How the calling addon reaches a camera: it owns it, or a cross-addon
    /// grant lets it read it.
    pub enum CameraAccessLevel {
        Owner = 0 => "owner",
        Granted = 1 => "granted",
    }
}

wire_enum! {
    /// Kind of camera source (the `cameras.vendor` column, closed by its CHECK).
    pub enum CameraVendor {
        FakeFile = 0 => "fake_file",
        Rtsp = 1 => "rtsp",
        Onvif = 2 => "onvif",
        LocalCamera = 3 => "local_camera",
        V4l2 = 4 => "v4l2",
        Webrtc = 5 => "webrtc",
        Mjpeg = 6 => "mjpeg",
    }
}

wire_enum! {
    /// Retention class of a camera and of what it records (the
    /// `retention_class` columns, closed by their CHECKs).
    pub enum RetentionClass {
        A = 0 => "A",
        B = 1 => "B",
        C = 2 => "C",
        Unclassified = 3 => "Unclassified",
    }
}

wire_enum! {
    /// Level of a cross-addon camera grant (the `camera_grants.level` column).
    pub enum CameraGrantLevel {
        Read = 0 => "read",
    }
}

wire_enum! {
    /// Layout of a frame buffer handed to an addon.
    pub enum PixelFormat {
        Rgb24 = 0 => "rgb24",
        Nv12 = 1 => "nv12",
    }
}

// -----------------------------------------------------------------------------
// Input payloads
// -----------------------------------------------------------------------------

/// Input for `camera_add_v1`. `credentials_b64` carries an optional
/// base64-encoded `user:pass`; for `vendor='onvif'` it is required and also
/// feeds the SOAP UsernameToken. `onvif_profile_token` pins a media profile.
///
/// `target_fps`, `retention_class` and `profile` are `Option` on the wire so a
/// minimal payload can omit them; the host resolves the legacy TOML defaults
/// (`30` / `"C"` / `"default"`) right after decode via
/// [`CameraAddInput::target_fps_or_default`] and friends.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraAddInput {
    #[n(0)]
    pub display_name: String,
    #[n(1)]
    pub vendor: CameraVendor,
    #[n(2)]
    pub url: String,
    #[n(3)]
    pub target_fps: Option<u32>,
    #[n(4)]
    pub resolution_width: Option<u32>,
    #[n(5)]
    pub resolution_height: Option<u32>,
    #[n(6)]
    pub retention_class: Option<RetentionClass>,
    #[n(7)]
    pub profile: Option<String>,
    #[n(8)]
    pub credentials_b64: Option<String>,
    #[n(9)]
    pub onvif_profile_token: Option<String>,
    /// Per-camera AI analysis frame rate honored by the always-on analysis
    /// loop. `0` means unlimited (run at the native frame cadence). `None`
    /// resolves to [`CAMERA_DEFAULT_ANALYSIS_FPS`].
    #[n(10)]
    pub analysis_fps: Option<u32>,
}

/// Legacy TOML default for `target_fps` when the payload omits it.
pub const CAMERA_ADD_DEFAULT_TARGET_FPS: u32 = 30;

/// Default AI analysis frame rate when `analysis_fps` is absent on the wire.
pub const CAMERA_DEFAULT_ANALYSIS_FPS: u32 = 10;
/// Legacy TOML default for `retention_class` when the payload omits it.
pub const CAMERA_ADD_DEFAULT_RETENTION_CLASS: RetentionClass = RetentionClass::C;
/// Legacy TOML default for `profile` when the payload omits it.
pub const CAMERA_ADD_DEFAULT_PROFILE: &str = "default";

impl CameraAddInput {
    /// `target_fps` with the legacy default applied when absent.
    pub fn target_fps_or_default(&self) -> u32 {
        self.target_fps.unwrap_or(CAMERA_ADD_DEFAULT_TARGET_FPS)
    }

    /// `retention_class` with the legacy default applied when absent.
    pub fn retention_class_or_default(&self) -> RetentionClass {
        self.retention_class
            .unwrap_or(CAMERA_ADD_DEFAULT_RETENTION_CLASS)
    }

    /// `profile` with the legacy default applied when absent.
    pub fn profile_or_default(&self) -> String {
        self.profile
            .clone()
            .unwrap_or_else(|| CAMERA_ADD_DEFAULT_PROFILE.to_string())
    }

    /// `analysis_fps` with the default applied when absent (`0` = unlimited).
    pub fn analysis_fps_or_default(&self) -> u32 {
        self.analysis_fps.unwrap_or(CAMERA_DEFAULT_ANALYSIS_FPS)
    }
}

/// Input carrying a single `camera_id` - shared by `get` / `remove` /
/// `snapshot` / `health`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraIdInput {
    #[n(0)]
    pub camera_id: String,
}

/// Detection zones of a camera: an array of polygons, each an array of
/// `[x, y]` points normalized to 0..1 (the `cameras.zones_json` column). An
/// empty array means "analyse the whole frame".
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraZonesOut {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub zones: Value,
}

/// Input for `camera_zones_set_v1` - replaces the whole polygon set. Core
/// refuses a polygon with fewer than 3 points or a coordinate outside 0..1.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraZonesSetInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub zones: Value,
}

/// Input for `camera_update_v1`. Every field except `camera_id` is optional -
/// only present fields are patched.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraUpdateInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub display_name: Option<String>,
    #[n(2)]
    pub target_fps: Option<u32>,
    #[n(3)]
    pub resolution_width: Option<u32>,
    #[n(4)]
    pub resolution_height: Option<u32>,
    #[n(5)]
    pub retention_class: Option<RetentionClass>,
    #[n(6)]
    pub profile: Option<String>,
    /// Patch the per-camera AI analysis frame rate. `Some(0)` = unlimited,
    /// `None` leaves the stored value untouched.
    #[n(7)]
    pub analysis_fps: Option<u32>,
    /// Patch the per-camera analysis Flow id (the cold path runs it on a
    /// detection event). `None` leaves the assignment untouched; `Some("")`
    /// clears it (back to the built-in enrichment); `Some(id)` assigns that
    /// flow. The host validates the flow exists and is active before persisting.
    #[n(8)]
    pub analysis_flow_id: Option<String>,
    /// Patch the per-camera CV pipeline id (`camera_cv_pipelines.id`). Same
    /// tri-state encoding as `analysis_flow_id`: `None` leaves the assignment
    /// untouched, `Some("")` clears it (camera falls back to the default
    /// pipeline), `Some(id)` assigns after the host verifies the pipeline
    /// exists.
    #[n(9)]
    pub cv_pipeline_id: Option<String>,
}

impl CameraUpdateInput {
    /// `analysis_fps` with the default applied when absent (`0` = unlimited).
    pub fn analysis_fps_or_default(&self) -> u32 {
        self.analysis_fps.unwrap_or(CAMERA_DEFAULT_ANALYSIS_FPS)
    }
}

/// Input for `camera_test_connection_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraTestConnectionInput {
    #[n(0)]
    pub vendor: CameraVendor,
    #[n(1)]
    pub url: String,
}

/// Input for `camera_credentials_rotate_v1`. `new_credentials_b64 = None`
/// clears the stored credential.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCredentialsRotateInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub new_credentials_b64: Option<String>,
}

// -----------------------------------------------------------------------------
// Output payloads
// -----------------------------------------------------------------------------

/// Output of `camera_add_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraAddOutput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub status: CameraRunStatus,
}

/// One camera as returned by `camera_get_v1` / `camera_update_v1` and as an
/// element of `camera_list_v1`. Runtime metrics fall back to DB values when no
/// live supervisor session exists.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraInfoOut {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub display_name: String,
    #[n(2)]
    pub vendor: CameraVendor,
    #[n(3)]
    pub url: String,
    #[n(4)]
    pub target_fps: i64,
    #[n(5)]
    pub resolution_width: Option<i64>,
    #[n(6)]
    pub resolution_height: Option<i64>,
    #[n(7)]
    pub status: CameraRunStatus,
    #[n(8)]
    pub status_message: Option<String>,
    #[n(9)]
    pub fps_actual: Option<f64>,
    #[n(10)]
    pub last_frame_at: Option<i64>,
    #[n(11)]
    pub retention_class: RetentionClass,
    #[n(12)]
    pub profile: String,
    /// Per-camera analysis Flow id (empty/absent = none assigned). Lets the UI
    /// show + preselect the camera's current analysis flow.
    #[n(13)]
    pub analysis_flow_id: Option<String>,
    /// Owning addon id of the camera. Populated by `camera_list_accessible_v1`
    /// so a consumer addon can tell which cameras it owns vs. has via a grant.
    /// `None` on legacy owner-only surfaces that never set it.
    #[n(14)]
    pub owner_addon_id: Option<String>,
    /// Access level of the calling addon to this camera. `None` on surfaces
    /// that do not compute it.
    #[n(15)]
    pub access_level: Option<CameraAccessLevel>,
    /// Per-camera CV pipeline id (empty/absent = the default pipeline). Lets
    /// the UI preselect the camera's current pipeline assignment.
    #[n(16)]
    pub cv_pipeline_id: Option<String>,
}

/// Output of `camera_list_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraListOut {
    #[n(0)]
    pub camera: Vec<CameraInfoOut>,
}

/// Input for `camera_grant_v1` - creates a cross-addon read grant.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraGrantInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub grantee_addon_id: String,
    #[n(2)]
    pub level: CameraGrantLevel,
}

/// Input for `camera_revoke_v1` - removes a previously issued grant.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraRevokeInput {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub grantee_addon_id: String,
    #[n(2)]
    pub level: CameraGrantLevel,
}

/// Output of `camera_grant_v1` / `camera_revoke_v1`. `ok` is `true` when the
/// grant was created (grant) or an existing grant was removed (revoke).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraGrantOut {
    #[n(0)]
    pub ok: bool,
}

/// One grant on a camera, as listed by `camera_grants_list_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraGrantInfo {
    #[n(0)]
    pub grantee_addon_id: String,
    #[n(1)]
    pub level: CameraGrantLevel,
    #[n(2)]
    pub created_by: String,
}

/// Input for `camera_grants_list_v1` - the camera whose grants to list.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraGrantListInput {
    #[n(0)]
    pub camera_id: String,
}

/// Output of `camera_grants_list_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraGrantListOut {
    #[n(0)]
    pub grants: Vec<CameraGrantInfo>,
}

/// One assignable camera-analysis flow (id + display name), for the per-camera
/// analysis-flow selector.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraAnalysisFlowOut {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub name: String,
}

/// Output of `camera_analysis_flows_list_v1` - the active flows assignable as a
/// camera's analysis flow (scoped to `service_type='camera_analysis'`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraAnalysisFlowsOut {
    #[n(0)]
    pub flows: Vec<CameraAnalysisFlowOut>,
}

/// One camera CV pipeline as listed by `camera_cv_pipelines_list_v1` (the
/// per-camera pipeline picker + the pipeline manager list). The JSON body is
/// fetched per-pipeline via `camera_cv_pipeline_get_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelineSummary {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub name: String,
    /// Seed-owned default pipeline (cannot be deleted; cameras without an
    /// explicit assignment resolve to it).
    #[n(2)]
    pub is_default: bool,
    #[n(3)]
    pub updated_at: i64,
}

/// Output of `camera_cv_pipelines_list_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelinesOut {
    #[n(0)]
    pub pipelines: Vec<CameraCvPipelineSummary>,
}

/// Input carrying a single pipeline id - shared by `camera_cv_pipeline_get_v1`
/// and `camera_cv_pipeline_delete_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelineIdInput {
    #[n(0)]
    pub id: String,
}

/// Output of `camera_cv_pipeline_get_v1` - one pipeline with its full body
/// (`{"stages": [...]}` per `cv_pipeline::CvPipeline`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelineOut {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub pipeline: Value,
}

/// Input for `camera_cv_pipeline_save_v1`. `id = None` creates a new pipeline
/// under a fresh uuid; `Some(id)` upserts that row (the seed-owned default
/// flag is never writable through this surface).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelineSaveInput {
    #[n(0)]
    pub id: Option<String>,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub pipeline: Value,
}

/// Output of `camera_cv_pipeline_save_v1`. Validation failures (structural
/// `cv_pipeline::validate` + alias existence) come back as `id = None` +
/// a human-readable `error` the addon can display verbatim.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelineSaveOut {
    #[n(0)]
    pub id: Option<String>,
    #[n(1)]
    pub error: Option<String>,
}

/// Output of `camera_cv_pipeline_delete_v1`. A refused delete (default
/// pipeline, still referenced by cameras, missing row) comes back as
/// `deleted = false` + a human-readable `error`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCvPipelineDeleteOut {
    #[n(0)]
    pub deleted: bool,
    #[n(1)]
    pub error: Option<String>,
}

/// Output of `camera_snapshot_v1`. `data_b64` is the base64-encoded frame
/// buffer in `pixel_format`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraSnapshotOut {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub width: u32,
    #[n(2)]
    pub height: u32,
    #[n(3)]
    pub pixel_format: PixelFormat,
    #[n(4)]
    pub timestamp_unix_ms: u64,
    #[n(5)]
    pub data_b64: String,
}

/// Output of `camera_health_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraHealthOut {
    #[n(0)]
    pub camera_id: String,
    #[n(1)]
    pub status: CameraRunStatus,
    #[n(2)]
    pub status_message: String,
    #[n(3)]
    pub fps_actual: f64,
    #[n(4)]
    pub last_frame_at: i64,
    #[n(5)]
    pub frames_total: u64,
    #[n(6)]
    pub frames_dropped: u64,
}

/// Output of `camera_remove_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraRemoveOut {
    #[n(0)]
    pub removed: bool,
}

/// A single discovered ONVIF device in `camera_discover_v1`. Not yet persisted,
/// so it carries no `camera_id`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct DiscoveredCameraOut {
    #[n(0)]
    pub address: String,
    #[n(1)]
    pub xaddrs: Vec<String>,
    #[n(2)]
    pub types: Vec<String>,
    #[n(3)]
    pub manufacturer: String,
    #[n(4)]
    pub model: String,
}

/// Output of `camera_discover_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraDiscoverOut {
    #[n(0)]
    pub discovered: Vec<DiscoveredCameraOut>,
}

/// Output of `camera_test_connection_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraTestConnectionOut {
    #[n(0)]
    pub ok: bool,
    #[n(1)]
    pub message: String,
}

/// Output of `camera_credentials_rotate_v1`.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CameraCredentialsRotateOut {
    #[n(0)]
    pub rotated: bool,
    #[n(1)]
    pub reason: String,
}

/// A single locally attached camera device enumerated by
/// `camera_local_devices_v1`. `device_path` is the value to pass back as the
/// camera `url` (e.g. `/dev/video0` on Linux), `vendor` is the matching stable
/// TentaFlow vendor (`v4l2` on Linux, `local_camera` elsewhere).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LocalCameraDeviceOut {
    #[n(0)]
    pub device_path: String,
    #[n(1)]
    pub label: String,
    #[n(2)]
    pub vendor: CameraVendor,
}

/// Output of `camera_local_devices_v1`. An empty list is a valid result on
/// platforms without enumeration support - it is not an error.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct LocalCameraDevicesOut {
    #[n(0)]
    pub devices: Vec<LocalCameraDeviceOut>,
}
