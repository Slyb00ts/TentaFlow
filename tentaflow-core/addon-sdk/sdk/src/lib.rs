// =============================================================================
// Plik: addon-sdk/sdk/src/lib.rs
// Opis: TentaFlow Addon SDK - bindingi do host functions, helpery pamieciowe,
//       wysokopoziomowe wrappery do komunikacji z Core (LLM, storage, HTTP,
//       eventy, UI, sekrety, logi, rejestracja narzedzi).
// =============================================================================

use base64::Engine as _;
use serde::Deserialize;

/// Typed UI catalog v1 (`ui_render_cbor` wire): generated re-exports of the
/// `tentaflow-sdk-spec` component/enum/inline/union catalog plus the panel /
/// slot / state message client and handler builders.
pub mod ui_v1;

/// `#[client]` handlers: `ClientHandlerRef` in both builds, the browser
/// runtime of `client.wasm` with feature `client`.
pub mod client;
/// `#[server]` functions: the result wire form, and the export wrappers and
/// `ServerCx` of the server build.
pub mod server_fn;

pub use client::ClientHandlerRef;
#[cfg(feature = "client")]
pub use client::prelude;
pub use tentaflow_addon_macros::{client, server};

// One SDK, two modules: `addon.wasm` (wasm32-wasip1, default features) and
// `client.wasm` (wasm32-unknown-unknown, feature `client`). A mixed pair links
// imports the other side does not provide.
#[cfg(all(feature = "client", not(all(target_arch = "wasm32", target_os = "unknown"))))]
compile_error!("feature `client` builds client.wasm for wasm32-unknown-unknown only");
#[cfg(all(not(feature = "client"), target_arch = "wasm32", target_os = "unknown"))]
compile_error!("wasm32-unknown-unknown is the client.wasm target: enable feature `client`");

// =============================================================================
// AbiError - kanoniczne kody bledow ABI dla F1a host functions
// =============================================================================
//
// MUST stay in sync with `tentaflow-core/src/addon/errors.rs`. The SDK is
// compiled for `wasm32-wasip1` and cannot depend on `tentaflow-core` (the
// core crate pulls in rusqlite, wasmtime, axum, tokio - none of which
// build for that target). Duplicating the enum is the only viable path.
//
// Numeric values are part of the ABI: if you change one, both the host
// and every shipped addon WASM must be rebuilt. The test
// `abi_error_codes_match_plan_spec` in core/errors.rs anchors the
// canonical values (0, 1, 6, 21, 24); the rest are sequential.

/// Kanoniczne kody bledow ABI zwracane przez host functions F1a (SQL,
/// Alias, Camera, Streaming, Recording). Wartosci 0..=24, gdzie 0 = sukces.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiError {
    Ok = 0,
    Permission = 1,
    NotFound = 2,
    NoAvailableTarget = 3,
    Timeout = 4,
    Operation = 5,
    OutputBufferTooSmall = 6,
    Conflict = 7,
    SqlSyntax = 8,
    SqlConstraint = 9,
    SqlNoResult = 10,
    QuotaExceeded = 11,
    CameraUnreachable = 12,
    CameraAuthFailed = 13,
    CameraVendorUnsupported = 14,
    StreamNotFound = 15,
    StreamClosed = 16,
    Backpressure = 17,
    RecordingNotFound = 18,
    RecordingPurged = 19,
    RecordingTimeOutOfRing = 20,
    PayloadTooLarge = 21,
    GateNotSatisfied = 22,
    FrameTokenInvalid = 23,
    FramePurged = 24,
}

impl AbiError {
    /// Wartosc i32 do return z host functions.
    #[inline]
    pub const fn as_i32(self) -> i32 {
        self as i32
    }

    /// Decodes a raw i32 returned by a host function. The older host
    /// functions (storage, secrets, config, log, network) still return the
    /// negative codes -1..-6, which map to their positive meaning here.
    /// Unknown codes fall back to `Operation` so callers never see a phantom
    /// variant after a host/SDK version skew.
    pub fn from_i32(rc: i32) -> Self {
        match rc {
            -1 => Self::Permission,
            -2 => Self::Operation,
            -3 => Self::Timeout,
            -4 => Self::QuotaExceeded,
            -5 => Self::NotFound,
            -6 => Self::OutputBufferTooSmall,
            0 => Self::Ok,
            1 => Self::Permission,
            2 => Self::NotFound,
            3 => Self::NoAvailableTarget,
            4 => Self::Timeout,
            5 => Self::Operation,
            6 => Self::OutputBufferTooSmall,
            7 => Self::Conflict,
            8 => Self::SqlSyntax,
            9 => Self::SqlConstraint,
            10 => Self::SqlNoResult,
            11 => Self::QuotaExceeded,
            12 => Self::CameraUnreachable,
            13 => Self::CameraAuthFailed,
            14 => Self::CameraVendorUnsupported,
            15 => Self::StreamNotFound,
            16 => Self::StreamClosed,
            17 => Self::Backpressure,
            18 => Self::RecordingNotFound,
            19 => Self::RecordingPurged,
            20 => Self::RecordingTimeOutOfRing,
            21 => Self::PayloadTooLarge,
            22 => Self::GateNotSatisfied,
            23 => Self::FrameTokenInvalid,
            24 => Self::FramePurged,
            _ => Self::Operation,
        }
    }
}

impl From<AbiError> for i32 {
    #[inline]
    fn from(e: AbiError) -> Self {
        e as i32
    }
}

impl core::fmt::Display for AbiError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "AbiError({})", *self as i32)
    }
}

/// Guest `on_request` ABI return code: the response did not fit into the
/// caller-provided output buffer. On this code the guest MUST have written
/// the required byte length (u32 LE) to `out_len_ptr`; the host deallocates
/// the buffer, allocates the required size (up to 8 MB) and re-invokes
/// `on_request` with a bounded retry. Distinct from
/// `AbiError::OutputBufferTooSmall` (6), which is the host-function-level
/// code for the 5-param host fns, and from code 2, which stays a generic
/// guest error (no retry).
pub const ABI_OUTPUT_BUFFER_TOO_SMALL: i32 = 3;

// =============================================================================
// Bindingi do host functions (importowane z Core przez WASM)
// =============================================================================

// client.wasm may import only `tentaflow_client` (SPEC §3.3): this block and
// every wrapper over it exist in the server build only; the shared types and
// guest-memory helpers stay in both.
#[cfg(not(feature = "client"))]
#[link(wasm_import_module = "tentaflow")]
extern "C" {
    /// LLM generation: CBOR `LlmGenerateInput` -> `LlmGenerateOutput`.
    fn llm_generate(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Odczyt z klucz-wartosc storage
    /// ABI: (key_ptr, key_len, out_ptr, out_cap, out_len_ptr) -> i32
    /// Zgodne z host function w host_functions/storage.rs
    fn storage_get(key_ptr: i32, key_len: i32, out_ptr: i32, out_cap: i32, out_len_ptr: i32)
        -> i32;

    /// Zapis do klucz-wartosc storage
    fn storage_set(key_ptr: i32, key_len: i32, val_ptr: i32, val_len: i32) -> i32;

    /// Shared in-memory state API (A3) - host-side AddonStateStore exposed to
    /// every instance of the SAME addon. Scoped to the calling addon_id only.
    /// Requires `state.read` (get/list) / `state.write` (set/delete).
    /// state_get: (key_ptr, key_len, out_ptr, out_cap, out_len_ptr) -> i32
    fn state_get_v1(
        key_ptr: i32,
        key_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    /// state_set: CBOR `StateSetInput { key, value, tier }` -> i32
    fn state_set_v1(in_ptr: i32, in_len: i32) -> i32;
    /// state_delete: (key_ptr, key_len) -> 1 (deleted) / 0 (absent) / err
    fn state_delete_v1(key_ptr: i32, key_len: i32) -> i32;
    /// state_list: (prefix_ptr, prefix_len, out_ptr, out_cap, out_len_ptr) -> i32
    /// Output is CBOR `StateListOutput`.
    fn state_list_v1(
        prefix_ptr: i32,
        prefix_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Sync ACL - CBOR `SyncAclUpsertInput` / `SyncAclDeleteInput` /
    /// `SyncShareInput` -> AbiError. Matches host_functions/sync_acl.rs.
    fn sync_acl_upsert_v1(payload_ptr: i32, payload_len: i32) -> i32;

    fn sync_acl_delete_v1(payload_ptr: i32, payload_len: i32) -> i32;

    fn sync_share_grant_v1(payload_ptr: i32, payload_len: i32) -> i32;

    fn sync_share_revoke_v1(payload_ptr: i32, payload_len: i32) -> i32;

    /// HTTP request: CBOR `HttpRequestInput` -> `HttpResponseOutput`.
    fn http_request(
        req_ptr: i32,
        req_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Event bus publish: CBOR `EventPublishInput` -> 0 or an `AbiError` code.
    /// Matches host_functions/events.rs::event_publish.
    fn event_publish(input_ptr: i32, input_len: i32) -> i32;

    /// Runs one of this addon's own tools on a host worker, off the calling thread.
    /// CBOR `ToolRunInBackgroundInput` -> 0, `Conflict` (still running) or another
    /// `AbiError` code.
    /// Matches host_functions/background.rs::tool_run_in_background_v1
    fn tool_run_in_background_v1(in_ptr: i32, in_len: i32) -> i32;

    /// User-scoped background jobs - CBOR `JobStartInput` -> `JobStartOutput`,
    /// CBOR `JobCancelInput` -> AbiError, and the calling job's state.
    /// Matches host_functions/jobs.rs.
    fn job_start_v1(in_ptr: i32, in_len: i32, out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn job_cancel_v1(in_ptr: i32, in_len: i32) -> i32;
    fn job_state_v1() -> i32;
    fn knowledge_view_v1(ptr: i32, len: i32, out: i32, cap: i32, out_len: i32) -> i32;
    fn knowledge_set_graph_v1(in_ptr: i32, in_len: i32) -> i32;
    fn knowledge_status_v1(ptr: i32, len: i32, out: i32, cap: i32, out_len: i32) -> i32;
    fn projects_for_user_v1(out: i32, cap: i32, out_len: i32) -> i32;
    fn knowledge_search_ids_v1(ptr: i32, len: i32, out: i32, cap: i32, out_len: i32) -> i32;
    fn knowledge_project_readers_v1(ptr: i32, len: i32, out: i32, cap: i32, out_len: i32) -> i32;
    fn knowledge_share_grant_v1(ptr: i32, len: i32, out: i32, cap: i32, out_len: i32) -> i32;
    fn knowledge_audit_v1(in_ptr: i32, in_len: i32) -> i32;
    fn knowledge_share_apply_v1(in_ptr: i32, in_len: i32) -> i32;
    fn knowledge_changed_v1(in_ptr: i32, in_len: i32) -> i32;

    /// Event subscription: CBOR `EventSubscribeInput` -> subscription id (> 0)
    /// or a negated `AbiError` code. Core later calls the guest export `on_event(ptr, len)`.
    fn event_subscribe(input_ptr: i32, input_len: i32) -> i32;

    /// User notification: UTF-8 title and body, `level` the `NotifyLevel`
    /// number -> 0 or an `AbiError` code. Matches host_functions/ui.rs::ui_notify.
    fn ui_notify(title_ptr: i32, title_len: i32, body_ptr: i32, body_len: i32, level: i32) -> i32;

    /// Odczyt sekretu (szyfrowany w Core)
    /// ABI: (key_ptr, key_len, out_ptr, out_cap, out_len_ptr) -> i32
    fn secret_get(key_ptr: i32, key_len: i32, out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;

    /// Zapis sekretu
    fn secret_set(key_ptr: i32, key_len: i32, val_ptr: i32, val_len: i32) -> i32;

    /// Logowanie - poziom info
    fn log_info(msg_ptr: i32, msg_len: i32) -> i32;

    /// Logowanie - poziom warn
    fn log_warn(msg_ptr: i32, msg_len: i32) -> i32;

    /// Logowanie - poziom error
    fn log_error(msg_ptr: i32, msg_len: i32) -> i32;

    /// Who the call acts for: CBOR `UserInfoOutput`.
    /// ABI: (out_ptr, out_cap, out_len_ptr) -> i32
    fn user_get_current(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;

    /// Registers an LLM tool: CBOR `ToolRegisterInput` -> 0 or an `AbiError` code.
    fn tool_register(in_ptr: i32, in_len: i32) -> i32;

    /// Nawiazanie polaczenia sieciowego TCP/UDP wedlug reguly z manifestu
    fn net_connect(rule_id_ptr: i32, rule_id_len: i32) -> i32;

    /// Wyslanie danych przez aktywne polaczenie sieciowe
    fn net_send(conn_id: i32, data_ptr: i32, data_len: i32) -> i32;

    /// Odebranie danych z aktywnego polaczenia sieciowego
    /// Zwraca packed i64: (status << 32) | bytes_read
    fn net_recv(conn_id: i32, out_ptr: i32, out_capacity: i32) -> i64;

    /// Zamkniecie aktywnego polaczenia sieciowego
    fn net_close(conn_id: i32) -> i32;

    /// One request to a registered service or alias: UTF-8 service name, CBOR
    /// `ServiceRequestInput` -> CBOR `Value` reply.
    /// ABI: (service_ptr, service_len, request_ptr, request_len, out_ptr, out_cap, out_len_ptr) -> i32
    fn service_request(
        service_ptr: i32,
        service_len: i32,
        request_ptr: i32,
        request_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// SQL API - per-addon SQLite with bound params.
    /// Params and replies are CBOR (`tentaflow_sdk_spec::protocol::sql`); see
    /// `docs/ADDON_HOST_FUNCTIONS.md` section 11.
    fn sql_exec_v1(
        query_ptr: i32,
        query_len: i32,
        params_ptr: i32,
        params_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn sql_query_v1(
        query_ptr: i32,
        query_len: i32,
        params_ptr: i32,
        params_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn sql_query_one_v1(
        query_ptr: i32,
        query_len: i32,
        params_ptr: i32,
        params_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn sql_transaction_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Vector API (F1c P3) - embedded HNSW per-addon per-namespace vector
    /// indexes (usearch + mmap on disk). Requires `vector.read` (search) /
    /// `vector.write` (upsert/delete) permissions. Wire format is TOML;
    /// vector payloads are base64-encoded little-endian f32 bytes.
    fn vector_upsert_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn vector_search_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn vector_hybrid_search_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn vector_delete_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Document parse API (RAG E1.2) - parsuje OBRAZ strony dokumentu na
    /// markdown + bloki layoutu przez serwis vision-parse (alias `rag-parse`).
    /// Wymaga `document.parse`. Wire format: CBOR; obraz jako base64.
    fn doc_parse_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Ingest-as-flow API (RAG Partia 3) - uruchamia flow `<model>:ingest` z
    /// BINARNYM dokumentem. Addon podaje `doc_id_blob` (referencja do document
    /// store), a host pobiera bajty po swojej stronie i seeduje binarny envelope.
    /// Wymaga `document.read`. Wire format: CBOR (`IngestInvokeInput`/`Output`).
    fn ingest_invoke_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Document/blob store API (RAG E1.3) - per-instance store for user-uploaded
    /// files (PDF/image > the 1 MB KV ceiling). Requires `document.read`
    /// (get/list) / `document.write` (put/delete). CBOR carries only chunk
    /// metadata; raw chunk bytes cross a SEPARATE ptr/len, so a multi-MB file is
    /// not bounded by the CBOR payload ceiling. `document_put_v1` takes the
    /// metadata input plus a chunk ptr/len; `document_get_v1` writes chunk bytes
    /// to `blob_out_ptr` and metadata CBOR to `meta_out_ptr`.
    fn document_put_v1(
        input_ptr: i32,
        input_len: i32,
        chunk_ptr: i32,
        chunk_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn document_get_v1(
        input_ptr: i32,
        input_len: i32,
        blob_out_ptr: i32,
        blob_out_cap: i32,
        meta_out_ptr: i32,
        meta_out_cap: i32,
        meta_out_len_ptr: i32,
    ) -> i32;

    fn document_delete_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn document_list_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Web research API: CBOR `WebResearchInput` -> `WebResearchOutput`.
    fn web_research_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Policy / Gate API (F1c P4) - verify a DPIA / FRIA claim against a
    /// `[[gate]]` declaration before running a gated operation. Requires
    /// `policy.read` permission.
    fn gate_check_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Flow API (F1c P5) - invoke addon-declared flow templates, poll status,
    /// request cooperative cancellation. Requires `flow.invoke` permission.
    fn flow_invoke_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn flow_status_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn flow_cancel_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Services catalog API (F2 P2.a) - read-only view of the mesh-wide
    /// service registry. Requires `service.read` permission.
    fn service_list_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn node_resources_get_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Alias API (F1a M1.W5) - readonly inspection of aliases.
    /// Requires `alias.read` permission. Lifecycle (create/deactivate) is
    /// driven implicitly by addon install/uninstall from the manifest.
    fn alias_get_v1(
        alias_id_ptr: i32,
        alias_id_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    fn alias_list_owned_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;

    fn alias_list_available_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;

    /// Camera API (F1a M1.W6) - camera ingest layer (fake_file vendor only
    /// in F1a). Payload format is CBOR for all inputs/outputs. Requires
    /// `cameras.read` / `cameras.write` / `cameras.snapshot` permissions.
    fn camera_add_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_list_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn camera_analysis_flows_list_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn camera_cv_pipelines_list_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn camera_cv_pipeline_get_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_cv_pipeline_save_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_cv_pipeline_delete_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_get_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_zones_get_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_zones_set_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_update_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_remove_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_snapshot_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_health_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_discover_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn camera_test_connection_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_credentials_rotate_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// LLM streaming API - start takes CBOR `LlmGenerateInput` and returns the
    /// callback_id (>0) or a negated error code; next is CBOR
    /// `LlmStreamNextInput` -> `LlmStreamNextOutput` (a batch of deltas);
    /// cancel frees the slot and stops the generation.
    fn llm_generate_stream_start(input_ptr: i32, input_len: i32) -> i32;
    fn llm_generate_stream_next(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn llm_generate_stream_cancel(callback_id: i32) -> i32;

    /// Panel stream binding: CBOR `UiStreamBindLlmInput` / `UiStreamCancelInput`
    /// -> AbiError (0 = ok).
    fn ui_stream_bind_llm_v1(in_ptr: i32, in_len: i32) -> i32;
    fn ui_stream_cancel_v1(in_ptr: i32, in_len: i32) -> i32;

    /// STT API - CBOR `SttTranscribeInput` (audio inline, max 25 MiB) →
    /// `SttTranscribeOutput`. Wymaga uprawnienia "stt".
    fn stt_transcribe_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Collab API (permission "collab") - CBOR `CollabOpenInput` ->
    /// `CollabOpenOutput`, `CollabApplyInput` -> `CollabApplyOutput`,
    /// `CollabRevokeInput` -> `CollabRevokeOutput`.
    /// Matches host_functions/collab.rs.
    fn collab_open_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn collab_apply_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn collab_revoke_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// File store API (`[[file_store]]`, permissions "file.read" /
    /// "file.write"). Matches host_functions/files.rs: `file_put_v1` takes
    /// the chunk by a separate ptr/len, `file_read_v1` writes the bytes to
    /// the first buffer and `FileReadOutput` to the second.
    fn file_archive_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn file_put_v1(
        in_ptr: i32,
        in_len: i32,
        chunk_ptr: i32,
        chunk_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn file_commit_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn file_read_v1(
        in_ptr: i32,
        in_len: i32,
        bytes_ptr: i32,
        bytes_cap: i32,
        bytes_len_ptr: i32,
        meta_ptr: i32,
        meta_cap: i32,
        meta_len_ptr: i32,
    ) -> i32;
    fn file_stat_v1(in_ptr: i32, in_len: i32, out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn file_grant_v1(in_ptr: i32, in_len: i32, out_ptr: i32, out_cap: i32, out_len_ptr: i32)
        -> i32;
    fn file_delete_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Directory API - read-only CBOR views of the caller org's users,
    /// groups, RBAC roles and the org itself (`tentaflow-sdk-spec::directory`
    /// shapes). Output-only ABI; requires the "directory.read" permission.
    fn directory_users_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    /// One active member of the caller org by user id (UTF-8 input).
    fn directory_user_v1(
        user_id_ptr: i32,
        user_id_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn directory_groups_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn directory_roles_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;
    fn directory_org_v1(out_ptr: i32, out_cap: i32, out_len_ptr: i32) -> i32;

    /// Records of the addon's own `[[process_form]]` forms.
    fn process_record_put_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn process_record_get_v1(
        in_ptr: i32,
        in_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Streaming API (F1a M1.W7) - frame bus + PickupToken. Frame bytes are
    /// NOT inlined in `stream_next` output; the addon receives `frame_ref`
    /// + metadata and uses `service_call` to hand the frame to a service.
    fn stream_subscribe_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn stream_next_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn stream_close_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Bus API (M3b, PLAN §6.4) - batch publish + handle-based consume over
    /// TentaBus. "nigdy per komunikat": `bus_publish` always takes a batch;
    /// consuming is open-once / drain-repeated-`next`-batches / commit /
    /// close, mirroring the streaming API's subscribe/next/close shape.
    fn bus_publish_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn bus_consume_open_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn bus_consume_next_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn bus_consume_commit_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn bus_consume_close_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Generic WebRTC channel API (host feature "webrtc"). CBOR I/O. The addon
    /// drives signaling + the data channel; the host owns the native peer.
    fn webrtc_connect_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn webrtc_set_answer_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn webrtc_state_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn webrtc_send_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn webrtc_drain_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn webrtc_close_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn webrtc_register_camera_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Recording API (F1a M1.W8) - snapshot PNG, segment MP4, signed URLs.
    /// All inputs / outputs are TOML. Requires `recording.read` / `recording.write`.
    fn recording_save_snapshot_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn recording_save_segment_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn recording_get_url_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn recording_get_stream_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn recording_purge_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn recording_stats_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn frame_url_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// ONVIF analytics metadata (F2 P6.b) - subscribe/poll/unsubscribe to
    /// per-camera object detection events pulled from the camera's
    /// PullPoint events service. All payloads are TOML.
    fn camera_metadata_subscribe_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_metadata_unsubscribe_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
    fn camera_metadata_poll_v1(
        input_ptr: i32,
        input_len: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;

    /// Resize obrazu RGB24 (SIMD downscale). Surowe bajty src plyna bez CBOR;
    /// wymiary jako parametry. Wynik RGB24 dst_w*dst_h*3 do bufora wyjsciowego.
    /// ABI: (src_ptr, src_len, src_w, src_h, dst_w, dst_h, out_ptr, out_cap, out_len_ptr) -> i32
    fn image_resize_rgb_v1(
        src_ptr: i32,
        src_len: i32,
        src_w: i32,
        src_h: i32,
        dst_w: i32,
        dst_h: i32,
        out_ptr: i32,
        out_cap: i32,
        out_len_ptr: i32,
    ) -> i32;
}

// =============================================================================
// Helpery pamieciowe - odczyt/zapis stringow z pamieci WASM
// =============================================================================

/// Odczytuje string z pamieci guest WASM pod podanym adresem i dlugosci.
/// Uzywane do dekodowania danych przekazanych z hosta.
#[cfg(not(feature = "client"))]
pub fn read_string(ptr: i32, len: i32) -> String {
    if len <= 0 {
        return String::new();
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    String::from_utf8_lossy(slice).to_string()
}

use tentaflow_sdk_spec::protocol::value_json::entries_to_json;
/// Why a CBOR value has no JSON form.
pub use tentaflow_sdk_spec::protocol::value_json::JsonError;
/// Inputs of the guest exports `on_request` / `on_event`, and the free-form
/// map their params travel in.
pub use tentaflow_sdk_spec::{CborMap, EventDelivery, ToolRequest};

/// The bytes Core wrote into guest memory for an export call.
fn guest_input<'a>(ptr: i32, len: i32) -> &'a [u8] {
    if len <= 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) }
}

/// The `ToolRequest` Core passed to `on_request` (a tool call, a panel action
/// `ui.<panel>.<action>` or a flow block `block.<type>`).
#[cfg(not(feature = "client"))]
pub fn read_tool_request(ptr: i32, len: i32) -> Result<ToolRequest, String> {
    decode_export_input(guest_input(ptr, len))
}

/// A [`ToolRequest`] whose params an addon reads as JSON.
#[cfg(not(feature = "client"))]
#[derive(Debug, Clone, PartialEq)]
pub struct JsonToolRequest {
    pub tool: String,
    /// A JSON object (see [`cbor_to_json`]).
    pub params: serde_json::Value,
    pub user_id: String,
    pub idempotency_key: Option<String>,
}

/// [`read_tool_request`] for an addon that works with `serde_json`: params
/// that have no JSON form are refused.
#[cfg(not(feature = "client"))]
pub fn read_json_tool_request(ptr: i32, len: i32) -> Result<JsonToolRequest, String> {
    let request = read_tool_request(ptr, len)?;
    let params = cbor_to_json(&request.params).map_err(|e| format!("tool params: {e}"))?;
    Ok(JsonToolRequest {
        tool: request.tool,
        params,
        user_id: request.user_id,
        idempotency_key: request.idempotency_key,
    })
}

/// The `EventDelivery` Core passed to `on_event`.
#[cfg(not(feature = "client"))]
pub fn read_event_delivery(ptr: i32, len: i32) -> Result<EventDelivery, String> {
    decode_export_input(guest_input(ptr, len))
}

#[cfg(not(feature = "client"))]
fn decode_export_input<T: for<'b> minicbor::Decode<'b, ()>>(bytes: &[u8]) -> Result<T, String> {
    let mut decoder = minicbor::Decoder::new(bytes);
    let value = decoder.decode::<T>().map_err(|e| e.to_string())?;
    if decoder.position() != bytes.len() {
        return Err("trailing bytes after the export input".into());
    }
    Ok(value)
}

/// Converts tool params (or any text-keyed CBOR map) into a JSON object, for
/// an addon that works with `serde_json` internally. Refuses byte strings,
/// non-finite floats and repeated keys, which JSON cannot carry.
pub fn cbor_to_json(map: &CborMap) -> Result<serde_json::Value, JsonError> {
    entries_to_json(map.0.iter().map(|(key, value)| (key.as_str(), value)))
        .map(serde_json::Value::Object)
}

/// Writes the `on_request` reply and returns the export's result code: 0, or
/// [`ABI_OUTPUT_BUFFER_TOO_SMALL`] with the required length (u32 LE) at
/// `out_len_ptr`, after which Core retries with a buffer of that size.
#[cfg(not(feature = "client"))]
pub fn write_response(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    response: &tentaflow_sdk_spec::Value,
) -> i32 {
    let Ok(bytes) = minicbor::to_vec(response) else {
        return 2;
    };
    write_response_raw(
        out_ptr as *mut u8,
        out_cap.max(0) as usize,
        out_len_ptr as *mut u8,
        &bytes,
    )
}

/// [`write_response`] for a reply an addon built as JSON.
#[cfg(not(feature = "client"))]
pub fn write_json_response(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    response: &serde_json::Value,
) -> i32 {
    match json_to_value(response) {
        Ok(value) => write_response(out_ptr, out_cap, out_len_ptr, &value),
        Err(_) => 2,
    }
}

/// Runs a flow block that works on JSON and returns the reply for the server.
/// A block is called with the whole envelope of the message and answers with
/// one: `work` gets the message (a text arrives as `{"text": ...}`) and what it
/// returns becomes the message for the next block. A result with an `error`
/// text stops the flow with that text.
#[cfg(not(feature = "client"))]
pub fn answer_flow_block(
    mut envelope: serde_json::Value,
    work: impl FnOnce(&serde_json::Value) -> serde_json::Value,
) -> serde_json::Value {
    let data = envelope.pointer("/payload/data").cloned();
    let message = match envelope.pointer("/payload/kind").and_then(|k| k.as_str()) {
        Some("json") => data.unwrap_or_default(),
        Some("text") => serde_json::json!({ "text": data }),
        _ => serde_json::json!({}),
    };
    let result = work(&message);
    if result.get("error").is_some_and(|e| e.is_string()) {
        return result;
    }
    envelope["payload"] = serde_json::json!({ "kind": "json", "data": result });
    envelope
}

/// Core of [`write_response`] on raw pointers: a 64-bit host pointer does not
/// survive the round trip through the `i32` ABI, so tests call this one.
/// The buffers come from `alloc` and may be uninitialized, so no reference
/// is formed over them: only raw writes of the bytes that exist.
#[cfg(not(feature = "client"))]
fn write_response_raw(buf: *mut u8, cap: usize, out_len_ptr: *mut u8, bytes: &[u8]) -> i32 {
    let len = (bytes.len() as u32).to_le_bytes();
    unsafe { std::ptr::copy_nonoverlapping(len.as_ptr(), out_len_ptr, len.len()) };
    if bytes.len() > cap {
        return ABI_OUTPUT_BUFFER_TOO_SMALL;
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len()) };
    0
}

// =============================================================================
// Wewnetrzne helpery do wywolywania host functions
// =============================================================================

/// Bufor roboczy na odpowiedzi z hosta (64KB)
#[cfg(not(feature = "client"))]
const RESPONSE_BUFFER_SIZE: usize = 65536;

/// Wywoluje host function ktora przyjmuje dwa pary (ptr, len) (klucz + wartosc).
#[cfg(not(feature = "client"))]
fn call_host_kv_set(
    host_fn: unsafe extern "C" fn(i32, i32, i32, i32) -> i32,
    key: &str,
    value: &str,
) -> Result<(), String> {
    let key_bytes = key.as_bytes();
    let val_bytes = value.as_bytes();

    let result = unsafe {
        host_fn(
            key_bytes.as_ptr() as i32,
            key_bytes.len() as i32,
            val_bytes.as_ptr() as i32,
            val_bytes.len() as i32,
        )
    };

    if result != 0 {
        return Err(format!("Host function zwróciła błąd: {}", result));
    }

    Ok(())
}

#[cfg(not(feature = "client"))]
fn call_host_binary_status(
    host_fn: unsafe extern "C" fn(i32, i32) -> i32,
    payload: &[u8],
) -> Result<(), AbiError> {
    let rc = unsafe { host_fn(payload.as_ptr() as i32, payload.len() as i32) };
    if rc == 0 {
        Ok(())
    } else {
        Err(AbiError::from_i32(rc))
    }
}

/// Wywoluje host function ktora przyjmuje klucz i zwraca wartosc do bufora.
/// ABI 5-param: (key_ptr, key_len, out_ptr, out_cap, out_len_ptr) -> i32
/// Host zapisuje dane do out_ptr i dlugosc do out_len_ptr (4 bajty LE).
/// Zwraca ABI_OK (0), ABI_ERR_NOT_FOUND (-5) lub inny kod bledu.
#[cfg(not(feature = "client"))]
fn call_host_kv_get_5(
    host_fn: unsafe extern "C" fn(i32, i32, i32, i32, i32) -> i32,
    key: &str,
) -> Result<Option<String>, String> {
    let key_bytes = key.as_bytes();
    let mut buffer = vec![0u8; RESPONSE_BUFFER_SIZE];
    let mut out_len: i32 = 0;

    let result_code = unsafe {
        host_fn(
            key_bytes.as_ptr() as i32,
            key_bytes.len() as i32,
            buffer.as_mut_ptr() as i32,
            RESPONSE_BUFFER_SIZE as i32,
            &mut out_len as *mut i32 as i32,
        )
    };

    // ABI_ERR_NOT_FOUND = -5
    if result_code == -5 {
        return Ok(None);
    }

    if result_code < 0 {
        return Err(format!("Host function zwróciła błąd: {}", result_code));
    }

    // ABI_OK = 0, dlugosc w out_len
    if out_len <= 0 {
        return Ok(None);
    }

    let output = String::from_utf8_lossy(&buffer[..out_len as usize]).to_string();
    Ok(Some(output))
}

/// Wywoluje host function do logowania (ptr, len).
#[cfg(not(feature = "client"))]
fn call_host_log(host_fn: unsafe extern "C" fn(i32, i32) -> i32, message: &str) {
    let bytes = message.as_bytes();
    unsafe {
        host_fn(bytes.as_ptr() as i32, bytes.len() as i32);
    }
}

// =============================================================================
// Wysokopoziomowe wrappery - LLM
// =============================================================================

pub use tentaflow_sdk_spec::{LlmFinishReason, LlmGenerateInput, LlmOptions, LlmTask};

/// Generates text with Core's default model and no options. Needs the "llm"
/// permission.
#[cfg(not(feature = "client"))]
pub fn generate(prompt: &str) -> Result<String, AbiError> {
    generate_with_options(prompt, None, LlmOptions::default())
}

/// Generates text with an explicit model (an alias, or a raw model name with
/// the "llm_model" permission) and options. A non-empty `options.system`
/// makes the request `[system, user]`. Needs the "llm" permission.
#[cfg(not(feature = "client"))]
pub fn generate_with_options(
    prompt: &str,
    model: Option<&str>,
    options: LlmOptions,
) -> Result<String, AbiError> {
    let out = llm_call(&LlmGenerateInput {
        prompt: prompt.to_string(),
        model: model.map(str::to_string),
        options: LlmOptions {
            task: None,
            ..options
        },
    })?;
    Ok(out.text.unwrap_or_default())
}

/// Embeds `text` with `model` (or the default embedding route). Needs the
/// "llm" permission.
#[cfg(not(feature = "client"))]
pub fn embed(
    text: &str,
    model: Option<&str>,
    dimensions: Option<u32>,
) -> Result<Vec<f32>, AbiError> {
    let out = llm_call(&LlmGenerateInput {
        prompt: text.to_string(),
        model: model.map(str::to_string),
        options: LlmOptions {
            task: Some(LlmTask::Embedding),
            dimensions,
            ..Default::default()
        },
    })?;
    out.embedding.ok_or(AbiError::Operation)
}

/// One `llm_generate` call. Called once with the full cap: a retry would run
/// the generation again and answer differently.
#[cfg(not(feature = "client"))]
fn llm_call(input: &LlmGenerateInput) -> Result<tentaflow_sdk_spec::LlmGenerateOutput, AbiError> {
    let payload = encode_cbor_input(input)?;
    let bytes = call_once_with_cap(llm_generate, &payload, MAX_OUT_CAP_LLM)?;
    decode_reply(&bytes)
}

// =============================================================================
// Wysokopoziomowe wrappery - LLM streaming
// =============================================================================

/// Uchwyt aktywnego strumienia LLM. Drop bez `cancel()` zostawia strumien
/// hostowi - zostanie zreapowany po 60 s bezczynnosci, ale jawny `cancel()`
/// zwalnia zasoby natychmiast.
#[cfg(not(feature = "client"))]
#[derive(Debug)]
pub struct LlmStream {
    callback_id: i32,
    finished: bool,
}

/// Partia fragmentow strumienia zwrocona przez [`LlmStream::next_batch`].
#[derive(Debug, Clone)]
pub struct LlmStreamBatch {
    /// Kolejne delty tekstu w kolejnosci generacji. Pusta lista przy
    /// `finished == false` oznacza timeout oczekiwania - polluj dalej.
    pub chunks: Vec<String>,
    /// Strumien zakonczony - uchwyt jest po tym niewazny.
    pub finished: bool,
    /// Why the stream ended, on the last batch.
    pub finish_reason: Option<LlmFinishReason>,
    /// Generation error (when `finish_reason == Some(LlmFinishReason::Error)`).
    pub error: Option<String>,
}

/// Starts a streamed generation. Needs the "llm" permission (and
/// "llm_model" for a raw model override). At most 4 concurrent streams per
/// addon.
#[cfg(not(feature = "client"))]
pub fn generate_stream_start(
    prompt: &str,
    model: Option<&str>,
    options: LlmOptions,
) -> Result<LlmStream, AbiError> {
    let payload = encode_cbor_input(&LlmGenerateInput {
        prompt: prompt.to_string(),
        model: model.map(str::to_string),
        options: LlmOptions {
            task: None,
            ..options
        },
    })?;
    let rc = unsafe { llm_generate_stream_start(payload.as_ptr() as i32, payload.len() as i32) };
    if rc <= 0 {
        // A positive return is the stream id, so errors come negated.
        return Err(AbiError::from_i32(rc.saturating_neg()));
    }
    Ok(LlmStream {
        callback_id: rc,
        finished: false,
    })
}

#[cfg(not(feature = "client"))]
impl LlmStream {
    /// Pobiera kolejna partie fragmentow. `timeout_ms` dotyczy PIERWSZEGO
    /// fragmentu partii (host clampuje do 30 s); wszystko co juz czeka w
    /// kolejce hosta wraca w jednej partii. Po `finished == true` kolejne
    /// wywolania zwracaja `StreamNotFound`.
    pub fn next_batch(&mut self, timeout_ms: u64) -> Result<LlmStreamBatch, AbiError> {
        if self.finished {
            return Err(AbiError::StreamClosed);
        }
        let input = tentaflow_sdk_spec::LlmStreamNextInput {
            callback_id: self.callback_id,
            timeout_ms,
        };
        let payload = encode_cbor_input(&input)?;
        let bytes =
            call_sql_with_one_input_capped(llm_generate_stream_next, &payload, MAX_OUT_CAP)?;
        let out: tentaflow_sdk_spec::LlmStreamNextOutput = decode_cbor(&bytes)?;
        if out.finished {
            self.finished = true;
        }
        Ok(LlmStreamBatch {
            chunks: out.chunks,
            finished: out.finished,
            finish_reason: out.finish_reason,
            error: out.error,
        })
    }

    /// Hands the stream to Core, which writes it into the calling panel's
    /// state until it ends: `text_path` holds the whole text so far,
    /// `flag_path` is `true` while streaming and `false` at the end. The action
    /// returns at once instead of pulling batches; the stream no longer counts
    /// against the 4-stream quota. Callable from any action of the panel, on
    /// any lane. `citation_sources = Some(n)` removes `[k]` markers with `k`
    /// outside `1..=n`. The stream ends early when a newer call of the same
    /// `latest` / `stream` action starts (a `serial` one keeps it), another
    /// binding takes one of the paths, [`ui_stream_cancel`] is called, or the
    /// panel closes / reloads.
    ///
    /// `on_complete = Some(action_id)` names a host-only action: the panel
    /// must NOT declare it (the browser could call it otherwise), and the id
    /// takes 1-128 ASCII letters, digits, `_`, `-`, `.` without a `__` prefix;
    /// either refusal fails the bind with `Operation`. Core runs it serially on
    /// the panel's lane with params `text` (the text the panel shows),
    /// `finish_reason`, `__panel_epoch` and `__host_completion = true` (see
    /// [`is_host_completion`]): on its own end (`stop` | `length` |
    /// `error` | `cap` | `stall` | `deadline`), and with the partial text and
    /// `replaced` when another binding takes over the text path. The other
    /// early ends above run nothing. When a search flow (`core:rag-agentic`)
    /// answered and the stream reached `stop` / `length`, `text` is settled
    /// (`[F2]` labels become `[2]`, references to nothing dropped) and
    /// `citations` lists the cited fragments, each with its number `n`.
    pub fn bind_to_panel(
        mut self,
        text_path: ui_v1::StatePath,
        flag_path: ui_v1::StatePath,
        citation_sources: Option<u32>,
        on_complete: Option<&str>,
    ) -> Result<(), AbiError> {
        if self.finished {
            return Err(AbiError::StreamClosed);
        }
        let input = tentaflow_sdk_spec::UiStreamBindLlmInput {
            callback_id: self.callback_id,
            text_path,
            flag_path,
            citation_sources,
            on_complete: on_complete.map(str::to_owned),
        };
        let payload = encode_cbor_input(&input)?;
        call_host_binary_status(ui_stream_bind_llm_v1, &payload)?;
        // The host owns the stream now: Drop must not cancel it.
        self.finished = true;
        Ok(())
    }

    /// Anuluje strumien i natychmiast zwalnia zasoby hosta.
    pub fn cancel(mut self) -> Result<(), AbiError> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let rc = unsafe { llm_generate_stream_cancel(self.callback_id) };
        match AbiError::from_i32(rc) {
            AbiError::Ok => Ok(()),
            e => Err(e),
        }
    }
}

#[cfg(not(feature = "client"))]
impl Drop for LlmStream {
    fn drop(&mut self) {
        // Best-effort: porzucony `LlmStream` (bez `cancel()`) zwalnia slot hosta
        // od razu. Guest Drop NIE jest gwarantowany przy wycieku pamieci, dlatego
        // host ma dodatkowo background-sweeper reapujacy bezczynne strumienie -
        // ten Drop jest szybka sciezka, sweeper twardym backstopem.
        if !self.finished {
            unsafe { llm_generate_stream_cancel(self.callback_id) };
        }
    }
}

/// Ends the stream Core writes into `text_path` of the calling panel (see
/// [`LlmStream::bind_to_panel`]). Core sends nothing more for it; the caller
/// sets the panel state it wants. `StreamNotFound` when no binding writes there.
#[cfg(not(feature = "client"))]
pub fn ui_stream_cancel(text_path: ui_v1::StatePath) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::UiStreamCancelInput { text_path })?;
    call_host_binary_status(ui_stream_cancel_v1, &payload)
}

// =============================================================================
// Wysokopoziomowe wrappery - STT
// =============================================================================

/// Parametry transkrypcji dla [`stt_transcribe`].
#[derive(Debug, Clone, Default)]
pub struct SttTranscribeOptions {
    /// Czestotliwosc probkowania (informacyjnie, np. 16000).
    pub sample_rate: Option<u32>,
    /// Nazwa modelu STT; brak = domyslny lokalny silnik (whisper).
    pub model: Option<String>,
    /// Kod jezyka ISO-639-1 (np. "pl") - pomija auto-detekcje.
    pub language: Option<String>,
    /// Prompt kontekstowy dla modelu.
    pub prompt: Option<String>,
}

/// Wynik transkrypcji.
#[derive(Debug, Clone)]
pub struct SttTranscription {
    pub text: String,
    pub detected_language: Option<String>,
    pub duration_ms: Option<u64>,
}

/// Transkrybuje audio (WAV/Opus/MP3, max 25 MiB) przez skonfigurowana
/// sciezke STT Core (ta sama co node stt flow engine).
/// Wymaga uprawnienia "stt" w manifescie addonu.
/// Twardy limit rozmiaru audio (25 MiB) - lustro `PayloadKind::AudioInline` w
/// hoscie. Sprawdzany PRZED alokacja/serializacja, zeby wielki bufor nie byl
/// kopiowany tylko po to, by host go odrzucil.
#[cfg(not(feature = "client"))]
const MAX_STT_AUDIO_BYTES: usize = 25 * 1024 * 1024;

#[cfg(not(feature = "client"))]
pub fn stt_transcribe(
    audio: &[u8],
    mime: &str,
    options: &SttTranscribeOptions,
) -> Result<SttTranscription, AbiError> {
    // Wczesne odrzucenie: nie kopiuj + nie koduj CBOR bufora, ktory i tak
    // przekracza limit hosta.
    if audio.len() > MAX_STT_AUDIO_BYTES {
        return Err(AbiError::PayloadTooLarge);
    }
    let input = tentaflow_sdk_spec::SttTranscribeInput {
        audio: audio.to_vec(),
        mime: mime.to_string(),
        sample_rate: options.sample_rate,
        model: options.model.clone(),
        language: options.language.clone(),
        prompt: options.prompt.clone(),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes = call_once_with_cap(stt_transcribe_v1, &payload, MAX_OUT_CAP)?;
    let out: tentaflow_sdk_spec::SttTranscribeOutput = decode_cbor(&bytes)?;
    Ok(SttTranscription {
        text: out.text,
        detected_language: out.detected_language,
        duration_ms: out.duration_ms,
    })
}

// =============================================================================
// High-level wrappers - Collab (collaborative documents, `[[collab_store]]`)
// =============================================================================

pub use tentaflow_sdk_spec::{
    CollabAccess, CollabAccessAnswer, CollabAccessInput, CollabAccessOutput, CollabAccessQuery,
    CollabApplyMode, CollabApplyOutput, CollabApplyStatus, CollabContent, CollabCreatedEvent,
    CollabDictatedEvent, CollabMaterializeInput, CollabMaterialized, CollabOpenOutput,
    COLLAB_CREATED_EVENT, COLLAB_DICTATED_EVENT, COLLAB_NOTICE_REVISION, COLLAB_STORE_REVISION,
};

/// The document a `collab.created` delivery to `on_event` names: Core sends
/// it to the owning addon only, when the first edit of a draft created its
/// parent row (`source_user` = the author). `None` for any other event.
pub fn collab_created(delivery: &EventDelivery) -> Option<CollabCreatedEvent> {
    collab_event(delivery, COLLAB_CREATED_EVENT)
}

/// The document a `collab.dictated` delivery names: a dictation transcript
/// was written into it (`source_user` = the speaker). `None` for any other
/// event.
pub fn collab_dictated(delivery: &EventDelivery) -> Option<CollabDictatedEvent> {
    collab_event(delivery, COLLAB_DICTATED_EVENT)
}

fn collab_event<T: for<'b> minicbor::Decode<'b, ()>>(
    delivery: &EventDelivery,
    event_type: &str,
) -> Option<T> {
    if delivery.event_type != event_type {
        return None;
    }
    let bytes = minicbor::to_vec(&delivery.payload).ok()?;
    minicbor::decode(&bytes).ok()
}
pub use tentaflow_sdk_spec::protocol::ids::Hash32;
pub use tentaflow_sdk_spec::protocol::sql::SqlStatement;

/// Replies of the collab host functions are a few numbers and one digest.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_COLLAB: usize = 256;

/// Opens a handle on a document of the addon's `[[collab_store]]` for the
/// user and browser connection of the calling UI action; put
/// `{note_id, handle}` at the `RichEditor`'s `doc_path`. Only a UI action may
/// call it (a tick, job or background call gets `Permission`). `create_row`
/// is the `INSERT` of the parent row of a draft, run with its first update.
#[cfg(not(feature = "client"))]
pub fn collab_open(
    doc_id: &str,
    access: CollabAccess,
    create_row: Option<SqlStatement>,
) -> Result<CollabOpenOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CollabOpenInput {
        doc_id: doc_id.to_owned(),
        access,
        create_row,
    })?;
    // Not retried: a second call would open a second handle.
    let bytes = call_once_with_cap(collab_open_v1, &payload, MAX_OUT_CAP_COLLAB)?;
    decode_cbor(&bytes)
}

/// Writes content into a document without a client (flow blocks, tools,
/// jobs, import). `Replace` needs `base_sha256`, the digest of the
/// materialized markdown the new text was derived from; a different current
/// digest answers `Stale` and nothing is written. `title` sets the
/// document's title in the same update (a `Create` without it is untitled).
#[cfg(not(feature = "client"))]
pub fn collab_apply(
    doc_id: &str,
    content: CollabContent,
    mode: CollabApplyMode,
    base_sha256: Option<Hash32>,
    create_row: Option<SqlStatement>,
    title: Option<&str>,
) -> Result<CollabApplyOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CollabApplyInput {
        doc_id: doc_id.to_owned(),
        content,
        mode,
        base_sha256,
        create_row,
        title: title.map(str::to_owned),
    })?;
    // Not retried: an append would be written twice.
    let bytes = call_once_with_cap(collab_apply_v1, &payload, MAX_OUT_CAP_COLLAB)?;
    decode_cbor(&bytes)
}

/// Closes the open handles of a document at once, of one user or (`None`)
/// of everyone; each gets `Closed { reason: revoked }`. Returns how many.
#[cfg(not(feature = "client"))]
pub fn collab_revoke(doc_id: &str, user_id: Option<&str>) -> Result<u32, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CollabRevokeInput {
        doc_id: doc_id.to_owned(),
        user_id: user_id.map(str::to_owned),
    })?;
    let bytes = call_once_with_cap(collab_revoke_v1, &payload, MAX_OUT_CAP_COLLAB)?;
    let out: tentaflow_sdk_spec::CollabRevokeOutput = decode_cbor(&bytes)?;
    Ok(out.closed)
}

/// The input Core passed to the export `on_collab_materialize(ptr, len)`.
#[cfg(not(feature = "client"))]
pub fn read_collab_materialize(ptr: i32, len: i32) -> Result<CollabMaterializeInput, String> {
    decode_export_input(guest_input(ptr, len))
}

#[cfg(not(feature = "client"))]
fn write_export_reply<T: minicbor::Encode<()>>(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    reply: &T,
) -> i32 {
    let Ok(bytes) = minicbor::to_vec(reply) else {
        return 2;
    };
    write_response_raw(
        out_ptr as *mut u8,
        out_cap.max(0) as usize,
        out_len_ptr as *mut u8,
        &bytes,
    )
}

pub use tentaflow_sdk_spec::protocol::knowledge::{
    PROJECT_ACCESS_REVISION, KnowledgeAuditKind, KnowledgeCheck, KnowledgeDocument,
    KnowledgeEvidence, KnowledgeProjectProof, KnowledgeFetchInput, KnowledgeFetchOutput,
    KnowledgeMetadata, KnowledgeManifestInput, KnowledgeManifestOutput, KnowledgeRevision,
    KnowledgeWithdrawal, KnowledgeProject, KnowledgeSearchResult, KnowledgeStatus,
    KnowledgeViewInput, KnowledgeViewKind, KnowledgeFilter,
};

/// The returned reference is bound to this panel. The view channel sends
/// the result directly to its first-party component, outside guest memory.
#[cfg(not(feature = "client"))]
pub fn knowledge_view(input: &KnowledgeViewInput) -> Result<String, AbiError> {
    let payload = encode_cbor_input(input)?;
    decode_cbor(&call_once_with_cap(knowledge_view_v1, &payload, 64)?)
}

/// The host derives membership and model availability from the active session.
#[cfg(not(feature = "client"))]
pub fn knowledge_status(source: &str, doc_ids: Vec<String>) -> Result<KnowledgeStatus, AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeStatusInput {
            source: source.into(),
            doc_ids,
        },
    )?;
    decode_cbor(&call_once_with_cap(
        knowledge_status_v1,
        &payload,
        96 * 1024,
    )?)
}

#[cfg(not(feature = "client"))]
pub fn projects_for_user() -> Result<Vec<KnowledgeProject>, AbiError> {
    decode_cbor(&call_host_no_input(projects_for_user_v1)?)
}

/// Current user IDs allowed by each signed project share. Names and
/// contents of projects are never returned by this call.
#[cfg(not(feature = "client"))]
pub fn knowledge_project_readers(
    source: &str,
    proofs: Vec<KnowledgeProjectProof>,
) -> Result<Vec<Vec<String>>, AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeProjectReadersInput {
            source: source.into(),
            proofs,
        },
    )?;
    decode_cbor(&call_once_with_cap(
        knowledge_project_readers_v1,
        &payload,
        512 * 1024,
    )?)
}

/// Phrase matches for navigation within this panel's own source.
/// Core interleaves independently ranked IDs. If `pending` is set, the
/// caller can show the checked matches and retry after the text refresh.
#[cfg(not(feature = "client"))]
pub fn knowledge_search_ids(
    source: &str,
    phrase: &str,
    limit: u32,
) -> Result<KnowledgeSearchResult, AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeSearchInput {
            source: source.into(),
            phrase: phrase.into(),
            limit,
        },
    )?;
    // At most 50 IDs of 256 bytes plus CBOR framing.
    let bytes = call_once_with_cap(knowledge_search_ids_v1, &payload, 16 * 1024)?;
    decode_cbor(&bytes)
}

/// Opaque evidence bound to the calling owner and this share revision.
#[cfg(not(feature = "client"))]
pub fn knowledge_share_grant(
    source: &str,
    doc_id: &str,
    subject_type: &str,
    subject_id: &str,
    stamp_ms: i64,
    collection: bool,
) -> Result<Vec<u8>, AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeGrantInput {
            collection,
            source: source.into(),
            doc_id: doc_id.into(),
            subject_kind: match subject_type {
                "user" => 1,
                "group" => 2,
                "org" => 3,
                "project" => 4,
                "link" => 5,
                _ => return Err(AbiError::Permission),
            },
            subject_id: subject_id.into(),
            stamp_ms,
        },
    )?;
    call_once_with_cap(knowledge_share_grant_v1, &payload, 512)
}

/// Report committed reader changes and purges without sending document text.
#[cfg(not(feature = "client"))]
pub fn knowledge_audit(
    source: &str,
    kind: KnowledgeAuditKind,
    ids: &[String],
) -> Result<(), AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeAuditInput {
            source: source.into(),
            kind,
            ids: ids.to_vec(),
        },
    )?;
    call_host_binary_status(knowledge_audit_v1, &payload)
}

/// Synchronize a committed share before acknowledging the panel action.
#[cfg(not(feature = "client"))]
pub fn knowledge_share_apply(source: &str, doc_ids: &[String]) -> Result<(), AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeShareApplyInput {
            source: source.into(),
            doc_ids: doc_ids.to_vec(),
        },
    )?;
    call_host_binary_status(knowledge_share_apply_v1, &payload)
}

/// Control extraction from the current user's own source documents.
#[cfg(not(feature = "client"))]
pub fn knowledge_set_graph(source: &str, enabled: bool) -> Result<(), AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeGraphSetting {
            source: source.into(),
            enabled,
        },
    )?;
    call_host_binary_status(knowledge_set_graph_v1, &payload)
}

/// Notify active indexes after a change commits. Core fetches its own copy.
#[cfg(not(feature = "client"))]
pub fn knowledge_changed(source: &str, owner: &str, doc_ids: Vec<String>) -> Result<(), AbiError> {
    let payload = encode_cbor_input(
        &tentaflow_sdk_spec::protocol::knowledge::KnowledgeChangedInput {
            source: source.into(),
            owner: owner.into(),
            doc_ids,
        },
    )?;
    call_host_binary_status(knowledge_changed_v1, &payload)
}

#[cfg(not(feature = "client"))]
pub fn read_knowledge_manifest(ptr: i32, len: i32) -> Result<KnowledgeManifestInput, String> {
    decode_export_input(guest_input(ptr, len))
}

#[cfg(not(feature = "client"))]
pub fn write_knowledge_manifest(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    reply: &KnowledgeManifestOutput,
) -> i32 {
    write_export_reply(out_ptr, out_cap, out_len_ptr, reply)
}

#[cfg(not(feature = "client"))]
pub fn read_knowledge_fetch(ptr: i32, len: i32) -> Result<KnowledgeFetchInput, String> {
    decode_export_input(guest_input(ptr, len))
}

#[cfg(not(feature = "client"))]
pub fn write_knowledge_check(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    reply: &[KnowledgeCheck],
) -> i32 {
    write_export_reply(out_ptr, out_cap, out_len_ptr, &reply)
}

#[cfg(not(feature = "client"))]
pub fn write_knowledge_fetch(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    reply: &KnowledgeFetchOutput,
) -> i32 {
    write_export_reply(out_ptr, out_cap, out_len_ptr, reply)
}

pub use tentaflow_sdk_spec::{ProcessRecord, ProcessRecordState};

/// The record Core passed to the export `on_process_record(ptr, len) -> i32`.
/// Return 0 once its state is stored; any other code brings it again later.
#[cfg(not(feature = "client"))]
pub fn read_process_record(ptr: i32, len: i32) -> Result<ProcessRecord, String> {
    decode_export_input(guest_input(ptr, len))
}

/// Opens a record of the addon's own form for one of its objects, in the name
/// of the calling user, and returns the record id. While the record of
/// `external_key` is open, that record is the answer and nothing changes.
#[cfg(not(feature = "client"))]
pub fn process_record_put(form_id: &str, external_key: &str, values: CborMap) -> Result<String, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::ProcessRecordPutInput {
        form_id: form_id.to_owned(),
        external_key: external_key.to_owned(),
        values,
    })?;
    let bytes = call_sql_with_one_input(process_record_put_v1, &payload)?;
    let out: tentaflow_sdk_spec::ProcessRecordPutOutput = decode_cbor(&bytes)?;
    Ok(out.record_id)
}

/// The newest record of one of the addon's objects, or `None`.
#[cfg(not(feature = "client"))]
pub fn process_record_get(form_id: &str, external_key: &str) -> Result<Option<ProcessRecord>, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::ProcessRecordGetInput {
        form_id: form_id.to_owned(),
        external_key: external_key.to_owned(),
    })?;
    match call_sql_with_one_input(process_record_get_v1, &payload) {
        Ok(bytes) => decode_cbor(&bytes).map(Some),
        Err(AbiError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The input Core passed to the export
/// `on_collab_access(ptr, len, out_ptr, out_cap, out_len_ptr)`.
#[cfg(not(feature = "client"))]
pub fn read_collab_access(ptr: i32, len: i32) -> Result<CollabAccessInput, String> {
    decode_export_input(guest_input(ptr, len))
}

/// Writes the `on_collab_access` reply and returns the export's result code
/// (as [`write_response`]). A queried pair left out counts as no access.
#[cfg(not(feature = "client"))]
pub fn write_collab_access(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    reply: &CollabAccessOutput,
) -> i32 {
    write_export_reply(out_ptr, out_cap, out_len_ptr, reply)
}

// =============================================================================
// High-level wrappers - Files (`[[file_store]]`)
// =============================================================================

pub use tentaflow_sdk_spec::{
    FileAccess, FileAccessAnswer, FileAccessInput, FileAccessOutput, FileAccessQuery,
    FileArchiveAction, FileArchiveArgs, FileArchiveAsset, FileArchiveOutput, FileAvailability,
    FileCommitOutput, FileDeleteTarget, FileGrantOutput, FileMode, FileReadOutput, FileStatEntry,
};

/// Chunk size of [`file_put`].
pub const FILE_PUT_CHUNK_BYTES: usize = 1024 * 1024;
/// Replies of the file host functions other than stat are a few fields.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_FILE: usize = 512;

/// Access a private ZIP or single-file upload, or build a bounded export.
/// The handle belongs to the user, connection, panel and store of the call.
#[cfg(not(feature = "client"))]
pub fn file_archive(
    store: &str,
    action: FileArchiveAction,
    args: FileArchiveArgs,
) -> Result<FileArchiveOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FileArchiveInput {
        store: store.to_owned(),
        action,
        args,
    })?;
    let bytes = match action {
        FileArchiveAction::Read => {
            call_sql_with_one_input_capped(file_archive_v1, &payload, 24 * 1024 * 1024)?
        }
        FileArchiveAction::Open => call_once_with_cap(file_archive_v1, &payload, 2 * 1024 * 1024)?,
        FileArchiveAction::Copy => call_once_with_cap(file_archive_v1, &payload, 16 * 1024)?,
        FileArchiveAction::Resolve => call_once_with_cap(file_archive_v1, &payload, 2048)?,
        _ => call_once_with_cap(file_archive_v1, &payload, MAX_OUT_CAP_FILE)?,
    };
    decode_cbor(&bytes)
}

/// Stages bytes the addon produced (an export, a thumbnail) in `store` and
/// returns the staged reference [`file_commit`] turns into a file.
/// `upload_id` names this upload among the instance's unfinished ones.
#[cfg(not(feature = "client"))]
pub fn file_put(store: &str, upload_id: &str, mime: &str, data: &[u8]) -> Result<String, AbiError> {
    let total = data.len().div_ceil(FILE_PUT_CHUNK_BYTES).max(1) as u32;
    for seq in 0..total {
        let start = seq as usize * FILE_PUT_CHUNK_BYTES;
        let chunk = &data[start..(start + FILE_PUT_CHUNK_BYTES).min(data.len())];
        let payload = encode_cbor_input(&tentaflow_sdk_spec::FilePutInput {
            store: store.to_owned(),
            upload_id: upload_id.to_owned(),
            seq,
            total,
            mime: mime.to_owned(),
        })?;
        let mut buffer = vec![0u8; MAX_OUT_CAP_FILE];
        let mut out_len: u32 = 0;
        // Not retried: a chunk taken twice is out of order.
        let rc = unsafe {
            file_put_v1(
                payload.as_ptr() as i32,
                payload.len() as i32,
                chunk.as_ptr() as i32,
                chunk.len() as i32,
                buffer.as_mut_ptr() as i32,
                buffer.len() as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc != 0 {
            return Err(AbiError::from_i32(rc));
        }
        buffer.truncate(out_len as usize);
        let out: tentaflow_sdk_spec::FilePutOutput = decode_cbor(&buffer)?;
        if let Some(staged_ref) = out.staged_ref {
            return Ok(staged_ref);
        }
    }
    Err(AbiError::Operation)
}

/// Turns a staged upload (from [`file_put`], or the `doc_ref` of a browser
/// upload into `store`) into a file of `scope_id`, after the addon's own
/// access check of that scope. `mode = None` lets the store decide.
#[cfg(not(feature = "client"))]
pub fn file_commit(
    store: &str,
    staged_ref: &str,
    scope_id: &str,
    name: &str,
    mode: Option<FileMode>,
) -> Result<FileCommitOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FileCommitInput {
        store: store.to_owned(),
        staged_ref: staged_ref.to_owned(),
        scope_id: scope_id.to_owned(),
        name: name.to_owned(),
        mode,
    })?;
    let bytes = call_once_with_cap(file_commit_v1, &payload, MAX_OUT_CAP_FILE)?;
    decode_cbor(&bytes)
}

/// Reads up to `max_len` bytes of a file from `offset`. Never waits: a file
/// whose bytes are not on this node answers its availability and no bytes.
#[cfg(not(feature = "client"))]
pub fn file_read(
    store: &str,
    file_id: &str,
    offset: u64,
    max_len: u32,
) -> Result<(FileReadOutput, Vec<u8>), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FileReadInput {
        store: store.to_owned(),
        file_id: file_id.to_owned(),
        offset,
        max_len,
    })?;
    let mut bytes = vec![0u8; max_len as usize];
    let mut meta = vec![0u8; MAX_OUT_CAP_FILE];
    let mut bytes_len: u32 = 0;
    let mut meta_len: u32 = 0;
    let rc = unsafe {
        file_read_v1(
            payload.as_ptr() as i32,
            payload.len() as i32,
            bytes.as_mut_ptr() as i32,
            bytes.len() as i32,
            &mut bytes_len as *mut u32 as i32,
            meta.as_mut_ptr() as i32,
            meta.len() as i32,
            &mut meta_len as *mut u32 as i32,
        )
    };
    if rc != 0 {
        return Err(AbiError::from_i32(rc));
    }
    bytes.truncate(bytes_len as usize);
    meta.truncate(meta_len as usize);
    Ok((decode_cbor(&meta)?, bytes))
}

/// Availability of up to 256 files of `store`, one entry per id in order.
#[cfg(not(feature = "client"))]
pub fn file_stat(store: &str, file_ids: &[String]) -> Result<Vec<FileStatEntry>, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FileStatInput {
        store: store.to_owned(),
        file_ids: file_ids.to_vec(),
    })?;
    let bytes = call_sql_with_one_input(file_stat_v1, &payload)?;
    let out: tentaflow_sdk_spec::FileStatOutput = decode_cbor(&bytes)?;
    Ok(out.entries)
}

/// A 10-minute read grant of a file for the user and connection of the
/// calling UI action or panel open, for a file the addon's access check lets
/// that user see. Any other call gets `Permission`.
#[cfg(not(feature = "client"))]
pub fn file_grant(store: &str, file_id: &str) -> Result<FileGrantOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FileGrantInput {
        store: store.to_owned(),
        file_id: file_id.to_owned(),
    })?;
    let bytes = call_once_with_cap(file_grant_v1, &payload, MAX_OUT_CAP_FILE)?;
    decode_cbor(&bytes)
}

/// Tombstones a file or every file of a scope; returns how many were live.
#[cfg(not(feature = "client"))]
pub fn file_delete(store: &str, target: FileDeleteTarget) -> Result<u32, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FileDeleteInput {
        store: store.to_owned(),
        target,
    })?;
    let bytes = call_once_with_cap(file_delete_v1, &payload, MAX_OUT_CAP_FILE)?;
    let out: tentaflow_sdk_spec::FileDeleteOutput = decode_cbor(&bytes)?;
    Ok(out.deleted)
}

/// The input Core passed to the export
/// `on_file_access(ptr, len, out_ptr, out_cap, out_len_ptr)`.
#[cfg(not(feature = "client"))]
pub fn read_file_access(ptr: i32, len: i32) -> Result<FileAccessInput, String> {
    decode_export_input(guest_input(ptr, len))
}

/// Writes the `on_file_access` reply and returns the export's result code
/// (as [`write_response`]). A queried pair left out counts as no access.
#[cfg(not(feature = "client"))]
pub fn write_file_access(
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    reply: &FileAccessOutput,
) -> i32 {
    write_export_reply(out_ptr, out_cap, out_len_ptr, reply)
}

// =============================================================================
// High-level wrappers - Directory (org users / groups / roles)
// =============================================================================

/// One active user of the caller's organization. `groups` carries group IDs.
#[derive(Debug, Clone)]
pub struct DirectoryUser {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub groups: Vec<String>,
    pub is_active: bool,
    /// Organization RBAC role (`user` | `power_user` | `admin`).
    pub role: String,
}

/// One user group; `member_count` counts only active users of the caller's org.
#[derive(Debug, Clone)]
pub struct DirectoryGroup {
    pub id: String,
    pub name: String,
    pub description: String,
    pub member_count: u64,
}

/// One RBAC role (preseed + custom). Permission lists are host-side only.
#[derive(Debug, Clone)]
pub struct DirectoryRole {
    pub role_id: String,
    pub name: String,
}

/// The caller's organization.
#[derive(Debug, Clone)]
pub struct DirectoryOrg {
    pub org_id: String,
    pub name: String,
    pub slug: String,
}

/// Lists the active users of the caller's organization (id, username,
/// display name, e-mail, group IDs). Requires the "directory.read" permission.
#[cfg(not(feature = "client"))]
pub fn directory_users() -> Result<Vec<DirectoryUser>, AbiError> {
    let bytes = call_host_no_input(directory_users_v1)?;
    let out: tentaflow_sdk_spec::DirectoryUsersOutput = decode_cbor(&bytes)?;
    Ok(out
        .users
        .into_iter()
        .map(|u| DirectoryUser {
            id: u.id,
            username: u.username,
            display_name: u.display_name,
            email: u.email,
            groups: u.groups,
            is_active: u.is_active,
            role: u.role,
        })
        .collect())
}

/// One active user of the caller's organization by id - two keyed lookups on
/// the host instead of the whole catalog, for per-action identity (display
/// name, group ids for ACL) and author names. `Ok(None)` when the id is not an
/// active member of the caller's org. Requires the "directory.read" permission.
#[cfg(not(feature = "client"))]
pub fn directory_user(user_id: &str) -> Result<Option<DirectoryUser>, AbiError> {
    let bytes = match call_sql_with_one_input(directory_user_v1, user_id.as_bytes()) {
        Ok(bytes) => bytes,
        Err(AbiError::NotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let u: tentaflow_sdk_spec::DirectoryUserOut = decode_cbor(&bytes)?;
    Ok(Some(DirectoryUser {
        id: u.id,
        username: u.username,
        display_name: u.display_name,
        email: u.email,
        groups: u.groups,
        is_active: u.is_active,
        role: u.role,
    }))
}

/// Lists user groups with member counts scoped to the caller's organization.
/// Requires the "directory.read" permission.
#[cfg(not(feature = "client"))]
pub fn directory_groups() -> Result<Vec<DirectoryGroup>, AbiError> {
    let bytes = call_host_no_input(directory_groups_v1)?;
    let out: tentaflow_sdk_spec::DirectoryGroupsOutput = decode_cbor(&bytes)?;
    Ok(out
        .groups
        .into_iter()
        .map(|g| DirectoryGroup {
            id: g.id,
            name: g.name,
            description: g.description,
            member_count: g.member_count,
        })
        .collect())
}

/// Lists RBAC roles (role_id + name). Requires the "directory.read" permission.
#[cfg(not(feature = "client"))]
pub fn directory_roles() -> Result<Vec<DirectoryRole>, AbiError> {
    let bytes = call_host_no_input(directory_roles_v1)?;
    let out: tentaflow_sdk_spec::DirectoryRolesOutput = decode_cbor(&bytes)?;
    Ok(out
        .roles
        .into_iter()
        .map(|r| DirectoryRole {
            role_id: r.role_id,
            name: r.name,
        })
        .collect())
}

/// Returns the caller's organization (org_id, name, slug). Requires the
/// "directory.read" permission. `NotFound` when the org row does not exist.
#[cfg(not(feature = "client"))]
pub fn directory_org() -> Result<DirectoryOrg, AbiError> {
    let bytes = call_host_no_input(directory_org_v1)?;
    let out: tentaflow_sdk_spec::DirectoryOrgOutput = decode_cbor(&bytes)?;
    Ok(DirectoryOrg {
        org_id: out.org_id,
        name: out.name,
        slug: out.slug,
    })
}

// =============================================================================
// Wysokopoziomowe wrappery - Storage (klucz-wartosc)
// =============================================================================

/// Odczytuje wartosc z storage addonu.
/// Zwraca None jesli klucz nie istnieje.
/// Wymaga uprawnienia "storage" w manifescie addonu.
#[cfg(not(feature = "client"))]
pub fn store_get(key: &str) -> Result<Option<String>, String> {
    call_host_kv_get_5(storage_get, key)
}

/// Zapisuje wartosc do storage addonu.
/// Wymaga uprawnienia "storage" z access_level "rw".
#[cfg(not(feature = "client"))]
pub fn store_set(key: &str, value: &str) -> Result<(), String> {
    call_host_kv_set(storage_set, key, value)
}

// =============================================================================
// Wysokopoziomowe wrappery - Shared state (host-side AddonStateStore, A3)
// =============================================================================

/// Persistence intent of a shared-state entry.
///
/// * `Ephemeral` - RAM-only, never persisted; evicted under the per-addon cap.
/// * `Durable` - RAM-served and flushed to the backing store by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateTier {
    Ephemeral,
    Durable,
}

impl StateTier {
    #[cfg(not(feature = "client"))]
    fn to_wire(self) -> u8 {
        match self {
            StateTier::Ephemeral => tentaflow_sdk_spec::STATE_TIER_EPHEMERAL,
            StateTier::Durable => tentaflow_sdk_spec::STATE_TIER_DURABLE,
        }
    }

    #[cfg(not(feature = "client"))]
    fn from_wire(raw: u8) -> StateTier {
        // Unknown wire values fall back to Ephemeral (the safe, RAM-only intent);
        // a host that returns an unknown tier is a version skew, not a hard error
        // for a read-only metadata view.
        if raw == tentaflow_sdk_spec::STATE_TIER_DURABLE {
            StateTier::Durable
        } else {
            StateTier::Ephemeral
        }
    }
}

/// Errors surfaced by the shared-state wrappers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError {
    /// Missing `state.read` / `state.write` permission.
    Permission,
    /// Value exceeded the per-value host cap.
    ValueTooLarge,
    /// The write would exceed the calling addon's state quota.
    QuotaExceeded,
    /// Any other host-side failure (malformed call, memory error, ...).
    Other(AbiError),
}

impl From<AbiError> for StateError {
    fn from(e: AbiError) -> Self {
        match e {
            AbiError::Permission => StateError::Permission,
            AbiError::PayloadTooLarge => StateError::ValueTooLarge,
            AbiError::QuotaExceeded => StateError::QuotaExceeded,
            other => StateError::Other(other),
        }
    }
}

/// One entry's metadata returned by `state_list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateEntryMeta {
    pub key: String,
    /// Value byte length.
    pub size: u64,
    pub tier: StateTier,
}

/// Result of `state_list` - the matching entries plus a `truncated` flag the host
/// sets when the shard had more entries than one call may return (DoS guard).
/// When `truncated` is true the addon should narrow its prefix to page further.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateListResult {
    pub entries: Vec<StateEntryMeta>,
    pub truncated: bool,
}

/// Reads a value from the calling addon's shared state. Returns `Ok(None)` when
/// the key is absent (a normal outcome); a permission or host error is returned
/// as `Err` so the addon never confuses "denied" with "missing". Requires
/// `state.read`.
#[cfg(not(feature = "client"))]
pub fn state_get(key: &str) -> Result<Option<Vec<u8>>, StateError> {
    match call_sql_with_one_input(state_get_v1, key.as_bytes()) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(AbiError::NotFound) => Ok(None),
        Err(e) => Err(StateError::from(e)),
    }
}

/// Writes a value into the calling addon's shared state under `tier`. Requires
/// `state.write`.
#[cfg(not(feature = "client"))]
pub fn state_set(key: &str, value: &[u8], tier: StateTier) -> Result<(), StateError> {
    let input = tentaflow_sdk_spec::StateSetInput {
        key: key.to_string(),
        value: value.to_vec(),
        tier: tier.to_wire(),
    };
    let payload = encode_cbor_input(&input)?;
    call_host_binary_status(state_set_v1, &payload).map_err(StateError::from)
}

/// Removes a key from the calling addon's shared state. Returns `Ok(true)` if the
/// key existed, `Ok(false)` if it was absent, and `Err` on a permission/host
/// failure (never silently swallowed). Requires `state.write`.
#[cfg(not(feature = "client"))]
pub fn state_delete(key: &str) -> Result<bool, StateError> {
    let key_bytes = key.as_bytes();
    let rc = unsafe { state_delete_v1(key_bytes.as_ptr() as i32, key_bytes.len() as i32) };
    match rc {
        1 => Ok(true),
        0 => Ok(false),
        other => Err(StateError::from(AbiError::from_i32(other))),
    }
}

/// Lists `{key, size, tier}` for every key under `prefix` (or all keys when
/// `prefix` is `None`), scoped to the calling addon. Requires `state.read`. A
/// permission or host error is returned as `Err`; the `truncated` flag tells the
/// addon the host clipped the result.
///
/// Uses the 8 MiB output cap so a host-legal response (the host budgets the list
/// well under that) is never silently dropped as an over-cap empty.
#[cfg(not(feature = "client"))]
pub fn state_list(prefix: Option<&str>) -> Result<StateListResult, StateError> {
    let prefix_bytes = prefix.unwrap_or("").as_bytes();
    let bytes = call_sql_with_one_input_capped(state_list_v1, prefix_bytes, MAX_OUT_CAP_STATE_LIST)
        .map_err(StateError::from)?;
    let out: tentaflow_sdk_spec::StateListOutput = decode_cbor(&bytes).map_err(StateError::from)?;
    let entries = out
        .entries
        .into_iter()
        .map(|e| StateEntryMeta {
            key: e.key,
            size: e.size,
            tier: StateTier::from_wire(e.tier),
        })
        .collect();
    Ok(StateListResult {
        entries,
        truncated: out.truncated,
    })
}

// =============================================================================
// Wysokopoziomowe wrappery - Sync ACL
// =============================================================================

pub use tentaflow_sdk_spec::{
    SyncAclDeleteInput, SyncAclUpsertInput, SyncShareAction, SyncShareInput, SyncShareSubject,
    SyncVisibilityScope,
};

/// Sets who may receive one of the addon's synced resources. Needs `sync.acl`.
#[cfg(not(feature = "client"))]
pub fn sync_acl_upsert(request: &SyncAclUpsertInput) -> Result<(), AbiError> {
    let payload = encode_cbor_input(request)?;
    call_host_binary_status(sync_acl_upsert_v1, &payload)
}

#[cfg(not(feature = "client"))]
pub fn sync_acl_delete(request: &SyncAclDeleteInput) -> Result<(), AbiError> {
    let payload = encode_cbor_input(request)?;
    call_host_binary_status(sync_acl_delete_v1, &payload)
}

#[cfg(not(feature = "client"))]
pub fn sync_share_grant(request: &SyncShareInput) -> Result<(), AbiError> {
    let payload = encode_cbor_input(request)?;
    call_host_binary_status(sync_share_grant_v1, &payload)
}

#[cfg(not(feature = "client"))]
pub fn sync_share_revoke(request: &SyncShareInput) -> Result<(), AbiError> {
    let payload = encode_cbor_input(request)?;
    call_host_binary_status(sync_share_revoke_v1, &payload)
}

// =============================================================================
// Wysokopoziomowe wrappery - HTTP
// =============================================================================

pub use tentaflow_sdk_spec::{HttpHeader, HttpMethod, HttpRequestInput, HttpResponseOutput};

/// HTTP GET; the body of any HTTP status. Needs the "http.request"
/// permission and an approved network rule for the destination.
#[cfg(not(feature = "client"))]
pub fn http_get(url: &str) -> Result<HttpResponseOutput, AbiError> {
    http_send(&HttpRequestInput {
        method: HttpMethod::Get,
        url: url.to_string(),
        headers: Vec::new(),
        body: None,
        timeout_ms: None,
    })
}

/// HTTP POST of `body` as `content_type`.
#[cfg(not(feature = "client"))]
pub fn http_post(
    url: &str,
    body: &[u8],
    content_type: &str,
) -> Result<HttpResponseOutput, AbiError> {
    http_send(&HttpRequestInput {
        method: HttpMethod::Post,
        url: url.to_string(),
        headers: vec![HttpHeader {
            name: "Content-Type".to_string(),
            value: content_type.to_string(),
        }],
        body: Some(body.to_vec()),
        timeout_ms: None,
    })
}

/// Any HTTP request. A transport failure is `Ok` with `status == 0` and
/// `error` set; a refused destination or permission is `Err`. Called once:
/// a retry would send the request again.
#[cfg(not(feature = "client"))]
pub fn http_send(request: &HttpRequestInput) -> Result<HttpResponseOutput, AbiError> {
    let payload = encode_cbor_input(request)?;
    let bytes = call_once_with_cap(http_request, &payload, MAX_OUT_CAP_HTTP)?;
    decode_reply(&bytes)
}

// =============================================================================
// Wysokopoziomowe wrappery - Eventy
// =============================================================================

/// Converts JSON an addon built with `serde_json::json!` into the CBOR `Value`
/// that free-form ABI fields (an event payload or filter) carry.
pub use tentaflow_sdk_spec::protocol::value_json::json_to_value;

/// Converts a free-form CBOR `Value` the host returned (a flow result, a
/// camera zone set, a recording summary) into JSON for an addon that works
/// with `serde_json`. Refuses byte strings and non-text map keys.
pub use tentaflow_sdk_spec::protocol::value_json::value_to_json;

/// Publishes an event on Core's event bus. The payload is free-form; it must
/// have a JSON form (no byte strings, text map keys only), because Core hands
/// events to subscribers and its history as JSON. Needs the "events"
/// permission with resource = event_type.
#[cfg(not(feature = "client"))]
pub fn publish_event(event_type: &str, payload: tentaflow_sdk_spec::Value) -> Result<(), String> {
    let input = encode_cbor_input(&tentaflow_sdk_spec::EventPublishInput {
        event_type: event_type.to_string(),
        payload,
    })
    .map_err(|e| format!("event payload encode failed: {e}"))?;
    let rc = unsafe { event_publish(input.as_ptr() as i32, input.len() as i32) };
    if rc != 0 {
        return Err(format!("event publish failed: {}", AbiError::from_i32(rc)));
    }
    Ok(())
}

/// Starts one of this addon's own tools on a host worker and returns at once -
/// for work too slow for a service tick (a network handshake that may time out).
/// `Ok(true)`: started; `Ok(false)`: that tool is still running from an earlier call.
#[cfg(not(feature = "client"))]
pub fn run_own_tool_in_background(tool: &str, params: &serde_json::Value) -> Result<bool, String> {
    let input = tentaflow_sdk_spec::ToolRunInBackgroundInput {
        tool: tool.to_owned(),
        params: json_to_value(params).map_err(|e| format!("encode params of {tool}: {e}"))?,
    };
    let payload =
        encode_cbor_input(&input).map_err(|e| format!("encode params of {tool}: {e:?}"))?;
    let result =
        unsafe { tool_run_in_background_v1(payload.as_ptr() as i32, payload.len() as i32) };
    match result {
        0 => Ok(true),
        code if code == AbiError::Conflict.as_i32() => Ok(false),
        code => Err(format!(
            "run {tool} in background: {}",
            AbiError::from_i32(code)
        )),
    }
}

// =============================================================================
// User-scoped background jobs
// =============================================================================

/// Param Core sets to `true` on every completion action it runs (a bound
/// stream's or a job's `on_complete`).
pub const HOST_COMPLETION_PARAM: &str = "__host_completion";

/// Whether a UI action call is a completion Core ran, not a browser call.
///
/// Core drops every `__` key (except `__ui` view state) from the params a
/// browser sends, so only Core can set [`HOST_COMPLETION_PARAM`], and it
/// refuses a browser call of an `on_complete` id while its job or stream is
/// live. A handler that trusts `text`, `status` or `result` checks this
/// first, in case the panel ever declared the same id as an action:
///
/// ```ignore
/// if !tentaflow_addon_sdk::is_host_completion(&params) {
///     return Err("not a completion".into());
/// }
/// ```
pub fn is_host_completion(params: &serde_json::Value) -> bool {
    params.get(HOST_COMPLETION_PARAM) == Some(&serde_json::Value::Bool(true))
}

/// Most bytes a `job_start_v1` answer takes (one job id).
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_JOB: usize = 1024;

/// Id of a background job, as [`job_start`] returns it. Keep it in panel state
/// to offer a cancel button; a job handler finds its own id in its params.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct JobId(String);

impl JobId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The id the host put under `__job_id` into a job handler's params.
    pub fn from_params(params: &serde_json::Value) -> Option<Self> {
        params
            .get("__job_id")
            .and_then(serde_json::Value::as_str)
            .map(|id| Self(id.to_owned()))
    }
}

impl From<String> for JobId {
    fn from(id: String) -> Self {
        Self(id)
    }
}

impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// State of the running job, as its own handler sees it ([`job_state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// [`job_cancel`] was called: stop at the next step.
    Cancelled,
    /// The job ran past its 10 min deadline: stop at the next step.
    TimedOut,
}

/// Starts a background job from a UI action (or panel open / completion
/// action) and returns its id at once. Core calls the addon's tool
/// `job.<name>` with `params` plus `__job_id`, as the user whose action
/// started it (same permissions), on a pooled worker outside the panel's
/// lane: the action returns within its 2 s, the job may run up to 10 min.
///
/// - `name`: 1-128 ASCII letters, digits, `_`, `-`, `.`, no `__` prefix.
/// - `params`: a JSON object without `__` keys, at most 1 MiB encoded.
/// - `on_complete`: a host-only action of the calling panel (the panel must
///   NOT declare it). Core runs it serially on the panel's lane when the job
///   ends on its own, with `job_id`, `status` (`ok` | `error` | `timed_out`),
///   `result` (the handler's JSON on `ok`, else `null`), `error` (on `error`),
///   `__panel_epoch` and `__host_completion = true` (see
///   [`is_host_completion`]). A cancelled job runs nothing.
///
/// The job's UI messages go to the panel instance that started it only.
/// Closing the panel does not cancel the job: it runs on, but its UI calls
/// fail with `Operation` (not a reason to stop) and its completion is not run.
/// A node restart loses queued and running jobs. Caps: 1 running job per
/// user and 2 per addon, 8 queued per user and 32 per addon - beyond them
/// `QuotaExceeded`.
#[cfg(not(feature = "client"))]
pub fn job_start(
    name: &str,
    params: &serde_json::Value,
    on_complete: Option<&str>,
) -> Result<JobId, AbiError> {
    let input = tentaflow_sdk_spec::JobStartInput {
        name: name.to_owned(),
        params: json_to_value(params).map_err(|_| AbiError::Operation)?,
        on_complete: on_complete.map(str::to_owned),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes = call_sql_with_one_input_capped(job_start_v1, &payload, MAX_OUT_CAP_JOB)?;
    let out: tentaflow_sdk_spec::JobStartOutput = decode_cbor(&bytes)?;
    Ok(JobId(out.job_id))
}

/// Cancels a job this user started in this addon. A queued job never runs; a
/// running one sees [`JobState::Cancelled`] from [`job_state`], its UI
/// messages are refused and its completion is not run. `NotFound` for an
/// unknown or ended job and for a job of another user or addon.
#[cfg(not(feature = "client"))]
pub fn job_cancel(id: &JobId) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::JobCancelInput {
        job_id: id.0.clone(),
    })?;
    call_host_binary_status(job_cancel_v1, &payload)
}

/// State of the job the calling handler runs. A long handler checks it
/// between steps and stops on `Cancelled` / `TimedOut`. `Operation` outside
/// a job handler.
#[cfg(not(feature = "client"))]
pub fn job_state() -> Result<JobState, AbiError> {
    match AbiError::from_i32(unsafe { job_state_v1() }) {
        AbiError::Ok => Ok(JobState::Running),
        AbiError::NotFound => Ok(JobState::Cancelled),
        AbiError::Timeout => Ok(JobState::TimedOut),
        e => Err(e),
    }
}

/// Subscribes to an event type; Core then calls the guest export
/// `on_event(ptr, len)` on delivery. `filter` is stored with the subscription.
/// Needs the "events" permission with resource = event_type. Returns the
/// subscription id Core assigned.
#[cfg(not(feature = "client"))]
pub fn subscribe_event(
    event_type: &str,
    filter: Option<tentaflow_sdk_spec::Value>,
) -> Result<i64, String> {
    let input = encode_cbor_input(&tentaflow_sdk_spec::EventSubscribeInput {
        event_type: event_type.to_string(),
        filter,
    })
    .map_err(|e| format!("event filter encode failed: {e}"))?;
    let rc = unsafe { event_subscribe(input.as_ptr() as i32, input.len() as i32) };
    if rc < 0 {
        // A positive return is the subscription id, so errors come negated.
        return Err(format!(
            "event subscribe failed: {}",
            AbiError::from_i32(rc.saturating_neg())
        ));
    }
    Ok(rc as i64)
}

// =============================================================================
// Wysokopoziomowe wrappery - UI
// =============================================================================

/// Level of a notification sent by [`notify_with_level`].
pub use tentaflow_sdk_spec::NotifyLevel;

/// Shows the user an "info" notification. Needs the "notifications" permission.
#[cfg(not(feature = "client"))]
pub fn notify(title: &str, body: &str) -> Result<(), AbiError> {
    notify_with_level(title, body, NotifyLevel::Info)
}

/// Shows the user a notification of the given level. Needs the
/// "notifications" permission.
#[cfg(not(feature = "client"))]
pub fn notify_with_level(title: &str, body: &str, level: NotifyLevel) -> Result<(), AbiError> {
    let rc = unsafe {
        ui_notify(
            title.as_ptr() as i32,
            title.len() as i32,
            body.as_ptr() as i32,
            body.len() as i32,
            i32::from(level.number()),
        )
    };
    match rc {
        0 => Ok(()),
        code => Err(AbiError::from_i32(code)),
    }
}

// =============================================================================
// Wysokopoziomowe wrappery - Sekrety
// =============================================================================

/// Odczytuje sekret z zaszyfrowanego storage Core.
/// Wymaga uprawnienia "secrets" w manifescie addonu.
#[cfg(not(feature = "client"))]
pub fn secret_get_value(key: &str) -> Result<Option<String>, String> {
    call_host_kv_get_5(secret_get, key)
}

/// Zapisuje sekret do zaszyfrowanego storage Core.
/// Wymaga uprawnienia "secrets" z access_level "rw".
#[cfg(not(feature = "client"))]
pub fn secret_set_value(key: &str, value: &str) -> Result<(), String> {
    call_host_kv_set(secret_set, key, value)
}

// =============================================================================
// Wysokopoziomowe wrappery - Logowanie
// =============================================================================

/// Modul logowania - wygodne wrappery do host functions log_*
#[cfg(not(feature = "client"))]
pub mod log {
    /// Loguje wiadomosc na poziomie INFO
    pub fn info(message: &str) {
        super::call_host_log(super::log_info, message);
    }

    /// Loguje wiadomosc na poziomie WARN
    pub fn warn(message: &str) {
        super::call_host_log(super::log_warn, message);
    }

    /// Loguje wiadomosc na poziomie ERROR
    pub fn error(message: &str) {
        super::call_host_log(super::log_error, message);
    }
}

// =============================================================================
// Wysokopoziomowe wrappery - Uzytkownik
// =============================================================================

/// Who the call acts for, as `get_current_user` returns it.
pub use tentaflow_sdk_spec::UserInfoOutput;

/// Returns who the call acts for. A system call (no user) has `id = None`.
/// Needs the "user_info" permission.
#[cfg(not(feature = "client"))]
pub fn get_current_user() -> Result<UserInfoOutput, AbiError> {
    let bytes = call_host_no_input(user_get_current)?;
    decode_cbor(&bytes)
}

// =============================================================================
// Wysokopoziomowe wrappery - Rejestracja narzedzi (tool calling)
// =============================================================================

/// Registers one of this addon's tools for LLM tool calling. `params_schema`
/// is the JSON Schema of its params. A refusal (empty name, a failed write) is
/// logged: registration runs at start-up, where nothing could act on it.
#[cfg(not(feature = "client"))]
pub fn register_tool(name: &str, description: &str, params_schema: serde_json::Value) {
    let rc = json_to_value(&params_schema)
        .map_err(|_| AbiError::Operation)
        .and_then(|parameters| {
            encode_cbor_input(&tentaflow_sdk_spec::ToolRegisterInput {
                name: name.to_owned(),
                description: description.to_owned(),
                parameters,
                return_schema: None,
                keywords: Vec::new(),
            })
        })
        .map(|payload| unsafe { tool_register(payload.as_ptr() as i32, payload.len() as i32) });
    match rc {
        Ok(0) => {}
        Ok(code) => log::warn(&format!(
            "register_tool {name}: {}",
            AbiError::from_i32(code)
        )),
        Err(e) => log::warn(&format!("register_tool {name}: {e:?}")),
    }
}

// =============================================================================
// Wysokopoziomowe wrappery - Siec (TCP/UDP proxy)
// =============================================================================

/// Nawiazuje polaczenie sieciowe TCP/UDP wedlug reguly z manifestu.
/// Wymaga uprawnienia "network" w manifescie i zatwierdzenia reguly przez admina.
/// Zwraca conn_id (u32) do uzytku z network_send/network_recv/network_close.
#[cfg(not(feature = "client"))]
pub fn network_connect(rule_id: &str) -> Result<u32, i32> {
    let bytes = rule_id.as_bytes();
    let result = unsafe { net_connect(bytes.as_ptr() as i32, bytes.len() as i32) };
    if result < 0 {
        Err(result)
    } else {
        Ok(result as u32)
    }
}

/// Wysyla dane przez aktywne polaczenie sieciowe.
/// Zwraca liczbe wyslanych bajtow.
#[cfg(not(feature = "client"))]
pub fn network_send(conn_id: u32, data: &[u8]) -> Result<usize, i32> {
    let result = unsafe { net_send(conn_id as i32, data.as_ptr() as i32, data.len() as i32) };
    if result < 0 {
        Err(result)
    } else {
        Ok(result as usize)
    }
}

/// Odbiera dane z aktywnego polaczenia sieciowego.
/// Dane sa zapisywane do podanego bufora. Zwraca liczbe odebranych bajtow.
#[cfg(not(feature = "client"))]
pub fn network_recv(conn_id: u32, buf: &mut [u8]) -> Result<usize, i32> {
    let packed = unsafe { net_recv(conn_id as i32, buf.as_mut_ptr() as i32, buf.len() as i32) };
    // Rozpakuj: status = gorne 32 bity, bytes_read = dolne 32 bity
    let status = (packed >> 32) as i32;
    let bytes_read = (packed & 0xFFFFFFFF) as usize;
    if status < 0 {
        Err(status)
    } else {
        Ok(bytes_read)
    }
}

/// Zamyka aktywne polaczenie sieciowe.
#[cfg(not(feature = "client"))]
pub fn network_close(conn_id: u32) -> Result<(), i32> {
    let result = unsafe { net_close(conn_id as i32) };
    if result != 0 {
        Err(result)
    } else {
        Ok(())
    }
}

// =============================================================================
// Wysokopoziomowe wrappery - Service Request (QUIC przez router)
// =============================================================================

/// Input of [`service_request_call`]: a prompt or a structured body.
pub use tentaflow_sdk_spec::ServiceRequestInput;

/// Most bytes a `service_request` reply takes.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_SERVICE: usize = 4 * 1024 * 1024;

/// Sends one request to a registered service or alias (e.g. "teams-bot") and
/// returns its reply map (`status`, `text` or `embeddings`, `model`, ...).
/// `ServiceRequestInput::Prompt` reaches the backend as the user message;
/// `ServiceRequestInput::Body` is a structured request with a JSON form.
/// Needs the "service" permission. Called once with room for the largest
/// reply: a retry would send the request again.
#[cfg(not(feature = "client"))]
pub fn service_request_call(
    service_name: &str,
    request: &ServiceRequestInput,
) -> Result<tentaflow_sdk_spec::Value, AbiError> {
    let svc_bytes = service_name.as_bytes();
    let payload = encode_cbor_input(request)?;
    let mut out_buf = vec![0u8; MAX_OUT_CAP_SERVICE];
    let mut out_len: u32 = 0;

    let result = unsafe {
        service_request(
            svc_bytes.as_ptr() as i32,
            svc_bytes.len() as i32,
            payload.as_ptr() as i32,
            payload.len() as i32,
            out_buf.as_mut_ptr() as i32,
            out_buf.len() as i32,
            &mut out_len as *mut u32 as i32,
        )
    };

    if result != 0 {
        return Err(AbiError::from_i32(result));
    }
    out_buf.truncate(out_len as usize);
    decode_cbor(&out_buf)
}

// =============================================================================
// Wysokopoziomowe wrappery - SQL API (F1a M1.W4)
// =============================================================================

/// One SQL value, a bound parameter or a result cell. The wire type of the
/// SQL host functions (`tentaflow_sdk_spec::protocol::sql`): String -> TEXT,
/// I64 -> INTEGER, F64 -> REAL, Bool -> INTEGER 0/1, Null -> NULL,
/// Bytes -> BLOB (a CBOR byte string).
pub use tentaflow_sdk_spec::protocol::sql::SqlValue;

/// Wiersz wynikowy SQL - wartosci w kolejnosci kolumn.
pub type SqlRow = Vec<SqlValue>;

/// Wynik DML (sql_exec).
#[derive(Debug, Clone)]
pub struct SqlExecResult {
    pub rows_affected: u64,
    pub last_insert_id: i64,
}

/// Initial buffer for SQL/Alias response (1 KiB - kept small because most
/// responses fit and a retry pulls the actual required size from out_len).
#[cfg(not(feature = "client"))]
const INITIAL_CAP: usize = 1024;

/// Hard cap on the output buffer for SQL/Alias responses. Matches
/// `PayloadKind::SqlCombined` on the host side. If the response would not
/// fit in this size, the host has misbehaved and we surface PayloadTooLarge
/// rather than allocating unboundedly inside the guest.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP: usize = 4 * 1024 * 1024;

/// Hard cap for camera_snapshot responses (RGB24 + base64 expansion). Matches
/// `PayloadKind::ServiceCall` (8 MiB) on the host side. A 1280x720 RGB24 frame
/// is ~3.7 MiB raw → ~4.9 MiB base64-encoded, which would overshoot
/// `MAX_OUT_CAP`; the per-API cap allows the snapshot wrapper to land legit
/// payloads without raising the cap for every other call.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_SNAPSHOT: usize = 8 * 1024 * 1024;

/// Hard cap for `state_list` responses. Matches the host's
/// `PayloadKind::ServiceCall` (8 MiB) ceiling so a host-legal list (which the
/// host budgets well under that) is never silently dropped as over-cap. The
/// generic `MAX_OUT_CAP` (4 MiB) would hide 4-8 MiB legal responses.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_STATE_LIST: usize = 8 * 1024 * 1024;

/// Hard cap for webrtc_drain. The host caps the drained batch at MAX_DRAIN_BYTES
/// (3 MiB raw), which base64-encodes to ~4 MiB plus CBOR overhead - above the
/// generic `MAX_OUT_CAP`. Match the host's `PayloadKind::ServiceCall` (8 MiB) so
/// a legal large drain is never rejected (which would strand the staged batch).
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_WEBRTC_DRAIN: usize = 8 * 1024 * 1024;

/// Hard cap dla wyniku resize obrazu (RGB24). Host jest zrodlem prawdy:
/// `image_resize_rgb_v1` odrzuca > `MAX_PIXELS` (64 MP), wiec maks. wynik to
/// 64 MP * 3 bajty/px = 192 MiB. Snapshot kamery (`MAX_OUT_CAP_SNAPSHOT`) to
/// odrebny limit i nie ma zastosowania do resize.
#[cfg(not(feature = "client"))]
const MAX_IMAGE_OUT_CAP: usize = 64 * 1024 * 1024 * 3;

/// Stream subscribe/next/close responses carry only small metadata payloads
/// (stream_id, frame_ref + a few numeric fields, never frame bytes). 4 KiB is
/// well above the realistic ceiling and keeps the guest from following a
/// misbehaving host into a multi-megabyte allocation.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_STREAM: usize = 4 * 1024;

/// `bus_publish`/`bus_consume_open`/`commit`/`close` responses carry only
/// small control payloads (a count, a consumer_id, a bool) - same reasoning
/// as `MAX_OUT_CAP_STREAM`.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_BUS_CONTROL: usize = 4 * 1024;

/// `bus_consume_next` responses carry the actual record batch (payload
/// bytes inlined, unlike streaming's `frame_ref`-only frames) - capped at
/// the host's `PayloadKind::BusBatch` ceiling (PLAN §6.4: up to 1000
/// records / 8 MiB per call).
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_BUS_BATCH: usize = 8 * 1024 * 1024;

/// `web_research` responses carry the text of every page read (up to
/// `read_limit` pages of `max_chars_per_page` each).
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_WEB_RESEARCH: usize = 8 * 1024 * 1024;

/// `http_request` responses carry the whole body; the host caps them at
/// `PayloadKind::ServiceCall` (8 MiB).
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_HTTP: usize = 8 * 1024 * 1024;

/// `llm_generate` responses: one answer or one embedding vector.
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_LLM: usize = 1024 * 1024;

/// `sql_*` responses: rows holding a note at its 20 MB limit, with their
/// framing. Matches the host's `PayloadKind::SqlCombined` (24 MiB).
#[cfg(not(feature = "client"))]
const MAX_OUT_CAP_SQL: usize = 24 * 1024 * 1024;

/// Maksymalna liczba prob retry (bez bedu) na pojedynczym callu.
/// W praktyce 1 attempt = sukces, 2 attempt = sukces po znalezieniu rozmiaru.
/// Trzecia proba sugeruje host bug - zwracamy OutputBufferTooSmall.
#[cfg(not(feature = "client"))]
const MAX_RETRY_ATTEMPTS: u32 = 2;

/// Wykonuje host function SQL/Alias z retry semantics (out_cap → re-alloc).
/// Retry jest ograniczony przez `MAX_RETRY_ATTEMPTS` i hard-cap `MAX_OUT_CAP_SQL`,
/// chroniac guest przed nieograniczonymi alokacjami w przypadku bledu host.
#[cfg(not(feature = "client"))]
fn call_sql_with_two_inputs(
    host_fn: unsafe extern "C" fn(i32, i32, i32, i32, i32, i32, i32) -> i32,
    a: &[u8],
    b: &[u8],
) -> Result<Vec<u8>, AbiError> {
    let mut cap = INITIAL_CAP;
    let mut attempts: u32 = 0;
    loop {
        attempts += 1;
        let mut buffer = vec![0u8; cap];
        let mut out_len: u32 = 0;
        let rc = unsafe {
            host_fn(
                a.as_ptr() as i32,
                a.len() as i32,
                b.as_ptr() as i32,
                b.len() as i32,
                buffer.as_mut_ptr() as i32,
                cap as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc == 0 {
            buffer.truncate(out_len as usize);
            return Ok(buffer);
        }
        if rc == AbiError::OutputBufferTooSmall.as_i32() {
            // Stop retrying after the second attempt: a correct host gives
            // us the required size on the first try, so any further loop
            // is a host bug - fail rather than spin.
            if attempts > MAX_RETRY_ATTEMPTS {
                return Err(AbiError::OutputBufferTooSmall);
            }
            let required = out_len as usize;
            if required <= cap {
                // Host claims too-small but we already meet the size -
                // protocol violation.
                return Err(AbiError::OutputBufferTooSmall);
            }
            if required > MAX_OUT_CAP_SQL {
                // Response would exceed the per-API payload limit. Surface
                // PayloadTooLarge so callers can distinguish from a real
                // out_cap negotiation failure.
                return Err(AbiError::PayloadTooLarge);
            }
            cap = required;
            continue;
        }
        return Err(AbiError::from_i32(rc));
    }
}

#[cfg(not(feature = "client"))]
fn call_sql_with_one_input(
    host_fn: unsafe extern "C" fn(i32, i32, i32, i32, i32) -> i32,
    a: &[u8],
) -> Result<Vec<u8>, AbiError> {
    call_sql_with_one_input_capped(host_fn, a, MAX_OUT_CAP)
}

/// Single-attempt call, buffer pre-sized to `cap` - no start-small-then-retry,
/// for a host call that must not run twice:
///
/// - `bus_consume_next_v1` wraps `ConsumerHandle::fetch`, which advances the
///   consumer's read cursor as a side effect of the engine read itself, before
///   the host even attempts to encode a response. An undersized first attempt
///   would fetch the batch (moving the cursor past it) but fail to deliver it
///   (`OutputBufferTooSmall`); a retry would then fetch on a cursor already past
///   that batch, silently losing it. `PayloadKind::BusBatch`'s own ceiling up
///   front makes a too-small first attempt impossible.
/// - `web_research_v1` searches and reads live pages on every call: a retry
///   repeats all of that work, and the pages it reads a second time differ
///   from the first ones (a rendered page shows "published 4 hours ago"), so
///   the size the first attempt reported no longer fits and the call fails.
/// - `stt_transcribe_v1` runs a whole transcription per call; a retry would
///   run the model again for the same audio.
#[cfg(not(feature = "client"))]
fn call_once_with_cap(
    host_fn: unsafe extern "C" fn(i32, i32, i32, i32, i32) -> i32,
    a: &[u8],
    cap: usize,
) -> Result<Vec<u8>, AbiError> {
    let mut buffer = vec![0u8; cap];
    let mut out_len: u32 = 0;
    let rc = unsafe {
        host_fn(
            a.as_ptr() as i32,
            a.len() as i32,
            buffer.as_mut_ptr() as i32,
            cap as i32,
            &mut out_len as *mut u32 as i32,
        )
    };
    if rc == 0 {
        buffer.truncate(out_len as usize);
        return Ok(buffer);
    }
    Err(AbiError::from_i32(rc))
}

#[cfg(not(feature = "client"))]
fn call_sql_with_one_input_capped(
    host_fn: unsafe extern "C" fn(i32, i32, i32, i32, i32) -> i32,
    a: &[u8],
    max_out_cap: usize,
) -> Result<Vec<u8>, AbiError> {
    let mut cap = INITIAL_CAP;
    let mut attempts: u32 = 0;
    loop {
        attempts += 1;
        let mut buffer = vec![0u8; cap];
        let mut out_len: u32 = 0;
        let rc = unsafe {
            host_fn(
                a.as_ptr() as i32,
                a.len() as i32,
                buffer.as_mut_ptr() as i32,
                cap as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc == 0 {
            buffer.truncate(out_len as usize);
            return Ok(buffer);
        }
        if rc == AbiError::OutputBufferTooSmall.as_i32() {
            if attempts > MAX_RETRY_ATTEMPTS {
                return Err(AbiError::OutputBufferTooSmall);
            }
            let required = out_len as usize;
            if required <= cap {
                return Err(AbiError::OutputBufferTooSmall);
            }
            if required > max_out_cap {
                return Err(AbiError::PayloadTooLarge);
            }
            cap = required;
            continue;
        }
        return Err(AbiError::from_i32(rc));
    }
}

#[cfg(not(feature = "client"))]
fn encode_params(params: &[SqlValue]) -> Vec<u8> {
    if params.is_empty() {
        return Vec::new();
    }
    // Writing into a Vec cannot fail.
    minicbor::to_vec(params).unwrap_or_default()
}

#[cfg(not(feature = "client"))]
fn decode_reply<T: for<'b> minicbor::Decode<'b, ()>>(bytes: &[u8]) -> Result<T, AbiError> {
    minicbor::decode(bytes).map_err(|_| AbiError::Operation)
}

/// Runs one DML statement (INSERT/UPDATE/DELETE) with bound params.
///
/// Needs the `sql.write` permission and `[storage] sql = true`. Errors are
/// `AbiError`s (Permission, SqlSyntax, SqlConstraint, Timeout,
/// PayloadTooLarge, ...).
#[cfg(not(feature = "client"))]
pub fn sql_exec(query: &str, params: &[SqlValue]) -> Result<SqlExecResult, AbiError> {
    let params = encode_params(params);
    let bytes = call_sql_with_two_inputs(sql_exec_v1, query.as_bytes(), &params)?;
    let out: tentaflow_sdk_spec::protocol::sql::SqlExecOutput = decode_reply(&bytes)?;
    Ok(SqlExecResult {
        rows_affected: out.rows_affected,
        last_insert_id: out.last_insert_id,
    })
}

/// Runs a SELECT (or WITH/EXPLAIN) and returns every row.
///
/// Needs the `sql.read` permission and `[storage] sql = true`.
#[cfg(not(feature = "client"))]
pub fn sql_query(query: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>, AbiError> {
    let params = encode_params(params);
    let bytes = call_sql_with_two_inputs(sql_query_v1, query.as_bytes(), &params)?;
    let out: tentaflow_sdk_spec::protocol::sql::SqlQueryOutput = decode_reply(&bytes)?;
    Ok(out.rows)
}

/// Runs a SELECT and returns its first row, or `None`.
#[cfg(not(feature = "client"))]
pub fn sql_query_one(query: &str, params: &[SqlValue]) -> Result<Option<SqlRow>, AbiError> {
    let params = encode_params(params);
    let bytes = call_sql_with_two_inputs(sql_query_one_v1, query.as_bytes(), &params)?;
    let out: tentaflow_sdk_spec::protocol::sql::SqlQueryOneOutput = decode_reply(&bytes)?;
    Ok(out.row)
}

/// Runs the statements atomically: all commit or all roll back. Returns the
/// sum of their `rows_affected`.
#[cfg(not(feature = "client"))]
pub fn sql_transaction(statements: &[(&str, &[SqlValue])]) -> Result<u64, AbiError> {
    use tentaflow_sdk_spec::protocol::sql::{
        SqlStatement, SqlTransactionInput, SqlTransactionOutput,
    };
    let input = SqlTransactionInput {
        statements: statements
            .iter()
            .map(|(query, params)| SqlStatement {
                query: (*query).to_string(),
                params: params.to_vec(),
            })
            .collect(),
    };
    let payload = minicbor::to_vec(&input).map_err(|_| AbiError::Operation)?;
    let bytes = call_sql_with_one_input_capped(sql_transaction_v1, &payload, MAX_OUT_CAP_SQL)?;
    let out: SqlTransactionOutput = decode_reply(&bytes)?;
    Ok(out.rows_affected_total)
}

// =============================================================================
// Wysokopoziomowe wrappery - Web Research API
// =============================================================================

pub use tentaflow_sdk_spec::{
    TavilySearchDepth, WebPage, WebReadMode, WebResearchInput, WebResearchOutput, WebSearchHit,
    WebSearchProvider, WebSearchProviderKind, WebSearchResults, WebSkippedResult, WebTimeRange,
};

/// Runs one web research operation. A failed search or read is `Ok` with
/// `error` set (text for a person); a refused permission is `Err`. Needs the
/// "web.research" permission.
#[cfg(not(feature = "client"))]
pub fn web_research(request: &WebResearchInput) -> Result<WebResearchOutput, AbiError> {
    let payload = encode_cbor_input(request)?;
    let bytes = call_once_with_cap(web_research_v1, &payload, MAX_OUT_CAP_WEB_RESEARCH)?;
    decode_reply(&bytes)
}

// =============================================================================
// Prelude - wygodny re-eksport dla autorow addonow
// =============================================================================

/// Prelude - importuj wszystkie najczesciej uzywane typy i funkcje
// =============================================================================
// Generic WebRTC channel wrappers (robot/device transport; host feature "webrtc")
// =============================================================================

/// Config for opening a generic WebRTC channel.
pub struct WebRtcChannelConfig {
    pub data_channel_label: String,
    /// Request an inbound video track (so it can be bound to a camera via
    /// `webrtc_register_camera`).
    pub want_video: bool,
    pub disable_mdns: bool,
    pub gather_timeout_ms: u64,
    pub inbound_capacity: u32,
    /// App-level keepalive for precise RTT: ping text + interval + a substring
    /// identifying the reply. `keepalive_interval_ms = 0` disables it.
    pub keepalive_text: Option<String>,
    pub keepalive_interval_ms: u64,
    pub keepalive_marker: Option<String>,
    /// Target peer IPv4. The host narrows ICE candidate gathering to the local
    /// interface on the peer's subnet (matching the mesh transport selection),
    /// avoiding ICE failures on multi-homed hosts.
    pub peer_ipv4: Option<String>,
}

impl Default for WebRtcChannelConfig {
    fn default() -> Self {
        WebRtcChannelConfig {
            data_channel_label: "data".to_string(),
            want_video: false,
            disable_mdns: true,
            gather_timeout_ms: 8000,
            inbound_capacity: 2048,
            keepalive_text: None,
            keepalive_interval_ms: 0,
            keepalive_marker: None,
            peer_ipv4: None,
        }
    }
}

/// One inbound data-channel message.
pub enum WebRtcInbound {
    Text(String),
    Binary(Vec<u8>),
}

/// Channel/peer readiness snapshot.
pub struct WebRtcChannelState {
    pub peer_state: tentaflow_sdk_spec::WebRtcPeerState,
    pub dc_open: bool,
    pub dropped_count: u64,
    pub queue_len: u32,
    /// Transport round-trip latency in ms; None until first measured.
    pub rtt_ms: Option<f64>,
}

/// Result of a drain poll.
pub struct WebRtcDrained {
    pub messages: Vec<WebRtcInbound>,
    pub dropped_count: u64,
    pub queue_len: u32,
    pub closed: bool,
}

#[cfg(not(feature = "client"))]
fn b64_encode(d: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(d)
}

#[cfg(not(feature = "client"))]
fn b64_decode(s: &str) -> Result<Vec<u8>, AbiError> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|_| AbiError::Operation)
}

/// Open a channel. Returns `(channel_id, offer_sdp)`. The addon ferries
/// `offer_sdp` to the peer via its own signaling and feeds the answer back to
/// `webrtc_set_answer`.
#[cfg(not(feature = "client"))]
pub fn webrtc_connect(cfg: &WebRtcChannelConfig) -> Result<(String, String), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcConnectInput {
        data_channel_label: cfg.data_channel_label.clone(),
        want_video: cfg.want_video,
        disable_mdns: cfg.disable_mdns,
        gather_timeout_ms: cfg.gather_timeout_ms,
        inbound_capacity: cfg.inbound_capacity,
        keepalive_text: cfg.keepalive_text.clone(),
        keepalive_interval_ms: cfg.keepalive_interval_ms,
        keepalive_marker: cfg.keepalive_marker.clone(),
        peer_ipv4: cfg.peer_ipv4.clone(),
    })?;
    let bytes = call_sql_with_one_input(webrtc_connect_v1, &payload)?;
    let out: tentaflow_sdk_spec::WebRtcConnectOutput = decode_cbor(&bytes)?;
    Ok((out.channel_id, out.offer_sdp))
}

#[cfg(not(feature = "client"))]
pub fn webrtc_set_answer(channel_id: &str, answer_sdp: &str) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcSetAnswerInput {
        channel_id: channel_id.to_string(),
        answer_sdp: answer_sdp.to_string(),
    })?;
    let bytes = call_sql_with_one_input(webrtc_set_answer_v1, &payload)?;
    let _: tentaflow_sdk_spec::WebRtcStatusOutput = decode_cbor(&bytes)?;
    Ok(())
}

#[cfg(not(feature = "client"))]
pub fn webrtc_state(channel_id: &str) -> Result<WebRtcChannelState, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcStateInput {
        channel_id: channel_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(webrtc_state_v1, &payload)?;
    let o: tentaflow_sdk_spec::WebRtcStateOutput = decode_cbor(&bytes)?;
    Ok(WebRtcChannelState {
        peer_state: o.peer_state,
        dc_open: o.dc_open,
        dropped_count: o.dropped_count,
        queue_len: o.queue_len,
        rtt_ms: o.rtt_ms,
    })
}

#[cfg(not(feature = "client"))]
pub fn webrtc_send_text(channel_id: &str, text: &str) -> Result<(), AbiError> {
    webrtc_send_inner(channel_id, true, text.as_bytes())
}

#[cfg(not(feature = "client"))]
pub fn webrtc_send_binary(channel_id: &str, data: &[u8]) -> Result<(), AbiError> {
    webrtc_send_inner(channel_id, false, data)
}

#[cfg(not(feature = "client"))]
fn webrtc_send_inner(channel_id: &str, is_text: bool, data: &[u8]) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcSendInput {
        channel_id: channel_id.to_string(),
        is_text,
        data_b64: b64_encode(data),
    })?;
    let bytes = call_sql_with_one_input(webrtc_send_v1, &payload)?;
    let _: tentaflow_sdk_spec::WebRtcStatusOutput = decode_cbor(&bytes)?;
    Ok(())
}

/// Poll up to `max_messages` inbound data-channel messages.
#[cfg(not(feature = "client"))]
pub fn webrtc_drain(channel_id: &str, max_messages: u32) -> Result<WebRtcDrained, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcDrainInput {
        channel_id: channel_id.to_string(),
        max_messages,
    })?;
    let bytes =
        call_sql_with_one_input_capped(webrtc_drain_v1, &payload, MAX_OUT_CAP_WEBRTC_DRAIN)?;
    let o: tentaflow_sdk_spec::WebRtcDrainOutput = decode_cbor(&bytes)?;
    let messages = o
        .messages
        .into_iter()
        .map(|m| {
            let raw = b64_decode(&m.data_b64).unwrap_or_default();
            if m.is_text {
                WebRtcInbound::Text(String::from_utf8_lossy(&raw).into_owned())
            } else {
                WebRtcInbound::Binary(raw)
            }
        })
        .collect();
    Ok(WebRtcDrained {
        messages,
        dropped_count: o.dropped_count,
        queue_len: o.queue_len,
        closed: o.closed,
    })
}

#[cfg(not(feature = "client"))]
pub fn webrtc_close(channel_id: &str) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcCloseInput {
        channel_id: channel_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(webrtc_close_v1, &payload)?;
    let _: tentaflow_sdk_spec::WebRtcStatusOutput = decode_cbor(&bytes)?;
    Ok(())
}

/// Bind a channel's inbound video track to a camera (consumable by the camera /
/// streaming host functions). Returns the new camera_id.
#[cfg(not(feature = "client"))]
pub fn webrtc_register_camera(
    channel_id: &str,
    display_name: &str,
    target_fps: u32,
    analysis_fps: u32,
) -> Result<String, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::WebRtcRegisterCameraInput {
        channel_id: channel_id.to_string(),
        display_name: display_name.to_string(),
        target_fps,
        analysis_fps,
        // Generic webrtc cameras don't report their lens; an addon that knows its
        // intrinsics (e.g. go2) constructs the input directly with the FOV set.
        camera_fov_deg: None,
        camera_fov_v_deg: None,
        camera_depth_scale: None,
        camera_mount_offset_m: None,
    })?;
    let bytes = call_sql_with_one_input(webrtc_register_camera_v1, &payload)?;
    let out: tentaflow_sdk_spec::WebRtcRegisterCameraOutput = decode_cbor(&bytes)?;
    Ok(out.camera_id)
}

/// The server-build prelude; the client build has `client::prelude`.
#[cfg(not(feature = "client"))]
pub mod prelude {
    pub use crate::server_fn::ServerCx;
    pub use crate::{client, server, ClientHandlerRef};
    pub use crate::json_to_value;
    pub use crate::value_to_json;
    pub use crate::{
        alias_get, alias_list_available, alias_list_owned, bus_consume_close, bus_consume_commit,
        bus_consume_next, bus_consume_open, bus_publish, camera_add, camera_credentials_rotate,
        camera_discover, camera_get, camera_health, camera_list, camera_metadata_poll,
        camera_metadata_subscribe, camera_metadata_unsubscribe, camera_remove, camera_snapshot,
        camera_test_connection, camera_update, embed, encode_vector_b64, flow_cancel, flow_invoke,
        flow_status, frame_url, gate_check, gate_check_scoped, generate, generate_with_options,
        get_current_user, http_get, http_post, http_send, log, network_close, network_connect,
        network_recv, network_send, node_resources_get, notify, notify_with_level, publish_event,
        read_string, recording_get_stream, recording_get_url, recording_purge,
        recording_save_segment, recording_save_snapshot, recording_stats, register_tool,
        secret_get_value, secret_set_value, service_list, service_request_call, sql_exec,
        sql_query, sql_query_one, sql_transaction, state_delete, state_get, state_list, state_set,
        store_get, store_set, stream_close, stream_next, stream_subscribe, subscribe_event,
        vector_delete, vector_hybrid_search, vector_search, vector_upsert, vector_upsert_sparse,
        web_research, webrtc_close, webrtc_connect, webrtc_drain, webrtc_register_camera,
        webrtc_send_binary, webrtc_send_text, webrtc_set_answer, webrtc_state, AbiError,
        AliasGrantStatus, AliasInfo, AliasOwnerKind, AliasStrategy, AliasVisibility,
        AvailableAlias, BusConsumedRecord, BusRecord, CameraAddResult, CameraAddSpec,
        CameraHealthInfo, CameraInfo, CameraTestResult, CameraUpdateSpec, FlowInvocation, FrameUrl,
        GateCheckResult, GateSigner, HttpHeader, HttpMethod, HttpRequestInput, HttpResponseOutput,
        LlmFinishReason, LlmOptions, LlmTask, MetadataFrame, MetadataItem, MetadataPollResult,
        NodeGpu, NodeResources, NotifyLevel, RecordingStats, RecordingStream, RecordingUrl,
        SavedRecordingInfo, ServiceInfo, ServiceRequestInput, SnapshotInfo, SparseVector,
        SqlExecResult, SqlRow, SqlValue, StateEntryMeta, StateError, StateListResult, StateTier,
        StreamFrameMeta, StreamNextMessage, TavilySearchDepth, UserInfoOutput, VectorField,
        VectorFieldType, VectorFieldValue, VectorFilter, VectorFusion, VectorHit, WebPage,
        WebReadMode, WebResearchInput, WebResearchOutput, WebRtcChannelConfig, WebRtcChannelState,
        WebRtcDrained, WebRtcInbound, WebSearchHit, WebSearchProvider, WebSearchProviderKind,
        WebSearchResults, WebTimeRange, ABI_OUTPUT_BUFFER_TOO_SMALL,
    };
    pub use crate::{
        answer_flow_block, cbor_to_json, read_event_delivery, read_json_tool_request,
        read_tool_request, write_json_response, write_response, CborMap, EventDelivery,
        JsonToolRequest, ToolRequest,
    };
    pub use serde::{Deserialize, Serialize};
    pub use serde_json::{self, json, Value};
}

// =============================================================================
// Wysokopoziomowe wrappery - Aliases API (F1a M1.W5, readonly)
// =============================================================================

/// An alias as `alias_get` and `alias_list_owned` report it, and one
/// `[[uses_alias]]` declaration as `alias_list_available` reports it.
pub use tentaflow_sdk_spec::{
    AliasGrantStatus, AliasInfo, AliasOwnerKind, AliasStrategy, AliasVisibility, AvailableAlias,
};

/// Returns an alias with its usage stats (`last_used_*`, `calls_24h`,
/// `fallback_calls_24h`). Any addon with `alias.read` may read any alias;
/// the stats are visible only to the owning addon and for manual aliases,
/// other callers get zeros and no `last_used_*`.
#[cfg(not(feature = "client"))]
pub fn alias_get(alias_id: &str) -> Result<AliasInfo, AbiError> {
    let bytes = call_sql_with_one_input(alias_get_v1, alias_id.as_bytes())?;
    decode_cbor(&bytes)
}

/// The aliases this addon owns. Manual aliases and those of other addons are
/// left out.
#[cfg(not(feature = "client"))]
pub fn alias_list_owned() -> Result<Vec<AliasInfo>, AbiError> {
    let bytes = call_host_no_input(alias_list_owned_v1)?;
    let out: tentaflow_sdk_spec::AliasListOutput = decode_cbor(&bytes)?;
    Ok(out.aliases)
}

/// The aliases this addon may consume: its `[[uses_alias]]` declarations with
/// the resolved target, methods, strategy, visibility and grant status. Every
/// status is listed so a UI can show the honest state; the grant is still
/// enforced when the alias is called, so a `Pending` / `Denied` entry grants
/// nothing.
#[cfg(not(feature = "client"))]
pub fn alias_list_available() -> Result<Vec<AvailableAlias>, AbiError> {
    let bytes = call_host_no_input(alias_list_available_v1)?;
    let out: tentaflow_sdk_spec::AvailableAliasListOutput = decode_cbor(&bytes)?;
    Ok(out.aliases)
}

// =============================================================================
// Camera API (F1a M1.W6) - TentaVision camera ingest
// =============================================================================
//
// Wrapper-y woke host functions camera_*_v1. Payload to CBOR; bledy mapowane na
// `AbiError`. Pelna specyfikacja: `docs/ADDON_HOST_FUNCTIONS.md` sekcja 13.
//
// **All `camera_*` wrappers require TentaFlow core built with
// `--features camera`.** Without that feature the host does not register the
// imports and addon instantiation fails at module-link time with a
// "missing import" error from wasmtime - there is no silent-fail path.

/// Specification of a new camera for `camera_add`; a vendor the host cannot
/// add yields `CameraVendorUnsupported`.
#[derive(Debug, Clone)]
pub struct CameraAddSpec {
    pub display_name: String,
    pub vendor: tentaflow_sdk_spec::CameraVendor,
    pub url: String,
    pub target_fps: u32,
    /// Per-camera AI analysis frame rate (`0` = unlimited / native cadence).
    pub analysis_fps: u32,
    pub resolution: Option<(u32, u32)>,
    pub retention_class: tentaflow_sdk_spec::RetentionClass,
    pub profile: String,
    /// Base64-encoded `user:pass` for vendors requiring auth (RTSP/ONVIF).
    /// Required for `vendor = "onvif"`; the host also uses it for the SOAP
    /// UsernameToken digest. `None` for credential-less vendors (`fake_file`).
    pub credentials_b64: Option<String>,
    /// `vendor = "onvif"` only: pins a specific media profile. `None` selects
    /// the first profile returned by `GetProfiles`.
    pub onvif_profile_token: Option<String>,
}

impl Default for CameraAddSpec {
    fn default() -> Self {
        Self {
            display_name: String::new(),
            vendor: tentaflow_sdk_spec::CameraVendor::FakeFile,
            url: String::new(),
            target_fps: 30,
            analysis_fps: 10,
            resolution: None,
            retention_class: tentaflow_sdk_spec::RetentionClass::C,
            profile: "default".to_string(),
            credentials_b64: None,
            onvif_profile_token: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CameraAddResult {
    pub camera_id: String,
    pub status: tentaflow_sdk_spec::CameraRunStatus,
}

#[derive(Debug, Clone)]
pub struct CameraInfo {
    pub camera_id: String,
    pub display_name: String,
    pub vendor: tentaflow_sdk_spec::CameraVendor,
    pub url: String,
    pub target_fps: i64,
    pub resolution_width: Option<i64>,
    pub resolution_height: Option<i64>,
    pub status: tentaflow_sdk_spec::CameraRunStatus,
    pub status_message: Option<String>,
    pub fps_actual: Option<f64>,
    pub last_frame_at: Option<i64>,
    pub retention_class: tentaflow_sdk_spec::RetentionClass,
    pub profile: String,
    /// Per-camera analysis Flow id (None/empty = none assigned).
    pub analysis_flow_id: Option<String>,
    /// Per-camera CV pipeline id (None/empty = the default pipeline).
    pub cv_pipeline_id: Option<String>,
}

impl From<tentaflow_sdk_spec::CameraInfoOut> for CameraInfo {
    fn from(o: tentaflow_sdk_spec::CameraInfoOut) -> Self {
        Self {
            camera_id: o.camera_id,
            display_name: o.display_name,
            vendor: o.vendor,
            url: o.url,
            target_fps: o.target_fps,
            resolution_width: o.resolution_width,
            resolution_height: o.resolution_height,
            status: o.status,
            status_message: o.status_message,
            fps_actual: o.fps_actual,
            last_frame_at: o.last_frame_at,
            retention_class: o.retention_class,
            profile: o.profile,
            analysis_flow_id: o.analysis_flow_id,
            cv_pipeline_id: o.cv_pipeline_id,
        }
    }
}

/// Partial update for `camera_update`. URL i vendor sa nie do zmiany w F1a -
/// rebind wymaga remove + add.
#[derive(Debug, Default, Clone)]
pub struct CameraUpdateSpec {
    pub camera_id: String,
    pub display_name: Option<String>,
    pub target_fps: Option<u32>,
    /// Per-camera AI analysis frame rate (`0` = unlimited); `None` keeps current.
    pub analysis_fps: Option<u32>,
    pub resolution_width: Option<u32>,
    pub resolution_height: Option<u32>,
    pub retention_class: Option<tentaflow_sdk_spec::RetentionClass>,
    pub profile: Option<String>,
    /// Per-camera analysis Flow id. `None` keeps current; `Some("")` clears it;
    /// `Some(id)` assigns (host validates the flow exists and is active).
    pub analysis_flow_id: Option<String>,
    /// Per-camera CV pipeline id. Same tri-state as `analysis_flow_id`:
    /// `None` keeps current, `Some("")` clears (back to the default pipeline),
    /// `Some(id)` assigns (host validates the pipeline exists).
    pub cv_pipeline_id: Option<String>,
}

/// One assignable camera-analysis flow (id + display name) from
/// [`camera_analysis_flows`], for populating the per-camera flow selector.
#[derive(Debug, Clone)]
pub struct CameraAnalysisFlow {
    pub id: String,
    pub name: String,
}

/// One camera CV pipeline summary from [`camera_cv_pipelines_list`], for the
/// per-camera pipeline picker and the pipeline manager list.
#[derive(Debug, Clone)]
pub struct CameraCvPipelineSummary {
    pub id: String,
    pub name: String,
    /// Seed-owned default pipeline - cannot be deleted; cameras without an
    /// explicit assignment resolve to it.
    pub is_default: bool,
    pub updated_at: i64,
}

/// One full pipeline (body included) from [`camera_cv_pipeline_get`].
#[derive(Debug, Clone)]
pub struct CameraCvPipeline {
    pub id: String,
    pub name: String,
    /// `{"stages": [...]}` per the core `cv_pipeline::CvPipeline` schema.
    pub pipeline: tentaflow_sdk_spec::Value,
}

/// Outcome of [`camera_cv_pipeline_save`]. A host-side validation failure
/// (structure or unknown model alias) is NOT an ABI error - it comes back as
/// `id = None` + a human-readable `error` for the UI to display verbatim.
#[derive(Debug, Clone)]
pub struct CameraCvPipelineSaveResult {
    pub id: Option<String>,
    pub error: Option<String>,
}

/// Outcome of [`camera_cv_pipeline_delete`]. A refused delete (default
/// pipeline, still referenced by a camera) comes back as `deleted = false`
/// + a human-readable `error`.
#[derive(Debug, Clone)]
pub struct CameraCvPipelineDeleteResult {
    pub deleted: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CameraHealthInfo {
    pub camera_id: String,
    pub status: tentaflow_sdk_spec::CameraRunStatus,
    pub status_message: String,
    pub fps_actual: f64,
    pub last_frame_at: i64,
    pub frames_total: u64,
    pub frames_dropped: u64,
}

/// Wynik `camera_snapshot` - RGB24 frame zdekodowany z base64.
#[derive(Debug, Clone)]
pub struct SnapshotInfo {
    pub camera_id: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: tentaflow_sdk_spec::PixelFormat,
    pub timestamp_unix_ms: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct CameraTestResult {
    pub ok: bool,
    pub message: String,
}

/// Decodes a CBOR host response into a shared `tentaflow-sdk-spec` ABI struct.
/// `minicbor::decode` stops at the first complete value, so a valid prefix
/// followed by trailing bytes would otherwise be accepted; this requires the
/// whole response to be consumed.
#[cfg(not(feature = "client"))]
fn decode_cbor<T>(bytes: &[u8]) -> Result<T, AbiError>
where
    T: for<'b> minicbor::Decode<'b, ()>,
{
    let mut decoder = minicbor::Decoder::new(bytes);
    let value = decoder.decode::<T>().map_err(|_| AbiError::Operation)?;
    if decoder.position() != bytes.len() {
        return Err(AbiError::Operation);
    }
    Ok(value)
}

#[cfg(not(feature = "client"))]
fn call_host_no_input(
    host_fn: unsafe extern "C" fn(i32, i32, i32) -> i32,
) -> Result<Vec<u8>, AbiError> {
    let mut cap = INITIAL_CAP;
    let mut attempts: u32 = 0;
    loop {
        attempts += 1;
        let mut buffer = vec![0u8; cap];
        let mut out_len: u32 = 0;
        let rc = unsafe {
            host_fn(
                buffer.as_mut_ptr() as i32,
                cap as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc == 0 {
            buffer.truncate(out_len as usize);
            return Ok(buffer);
        }
        if rc == AbiError::OutputBufferTooSmall.as_i32() {
            if attempts > MAX_RETRY_ATTEMPTS {
                return Err(AbiError::OutputBufferTooSmall);
            }
            let required = out_len as usize;
            if required <= cap {
                return Err(AbiError::OutputBufferTooSmall);
            }
            if required > MAX_OUT_CAP {
                return Err(AbiError::PayloadTooLarge);
            }
            cap = required;
            continue;
        }
        return Err(AbiError::from_i32(rc));
    }
}

/// Encodes a shared `tentaflow-sdk-spec` ABI input struct to CBOR for the
/// host call.
#[cfg(not(feature = "client"))]
fn encode_cbor_input<T: minicbor::Encode<()>>(value: &T) -> Result<Vec<u8>, AbiError> {
    let mut buf = Vec::new();
    minicbor::encode(value, &mut buf).map_err(|_| AbiError::Operation)?;
    Ok(buf)
}

#[cfg(not(feature = "client"))]
fn camera_add_payload(spec: &CameraAddSpec) -> tentaflow_sdk_spec::CameraAddInput {
    let (resolution_width, resolution_height) = match spec.resolution {
        Some((w, h)) => (Some(w), Some(h)),
        None => (None, None),
    };
    tentaflow_sdk_spec::CameraAddInput {
        display_name: spec.display_name.clone(),
        vendor: spec.vendor,
        url: spec.url.clone(),
        target_fps: Some(spec.target_fps),
        analysis_fps: Some(spec.analysis_fps),
        resolution_width,
        resolution_height,
        retention_class: Some(spec.retention_class),
        profile: Some(spec.profile.clone()),
        credentials_b64: spec.credentials_b64.clone(),
        onvif_profile_token: spec.onvif_profile_token.clone(),
    }
}

/// Rejestruje nowa kamere w supervisor + DB. F1a vendor whitelist: `fake_file`.
#[cfg(not(feature = "client"))]
pub fn camera_add(spec: &CameraAddSpec) -> Result<CameraAddResult, AbiError> {
    let payload = encode_cbor_input(&camera_add_payload(spec))?;
    let bytes = call_sql_with_one_input(camera_add_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraAddOutput = decode_cbor(&bytes)?;
    Ok(CameraAddResult {
        camera_id: out.camera_id,
        status: out.status,
    })
}

/// Zwraca wszystkie kamery nalezace do wywolujacego addona. Kazdy wpis zawiera
/// runtime metryki (`fps_actual`, `status`) z supervisora gdy session jest
/// aktywna; w przeciwnym razie wartosci z DB (po restarcie hosta).
#[cfg(not(feature = "client"))]
pub fn camera_list() -> Result<Vec<CameraInfo>, AbiError> {
    let bytes = call_host_no_input(camera_list_v1)?;
    let resp: tentaflow_sdk_spec::CameraListOut = decode_cbor(&bytes)?;
    Ok(resp.camera.into_iter().map(CameraInfo::from).collect())
}

/// Lists the flows assignable as a camera's analysis flow (`(id, name)`), for
/// the per-camera flow selector. Read-only; needs `cameras.read`.
#[cfg(not(feature = "client"))]
pub fn camera_analysis_flows() -> Result<Vec<CameraAnalysisFlow>, AbiError> {
    let bytes = call_host_no_input(camera_analysis_flows_list_v1)?;
    let resp: tentaflow_sdk_spec::CameraAnalysisFlowsOut = decode_cbor(&bytes)?;
    Ok(resp
        .flows
        .into_iter()
        .map(|f| CameraAnalysisFlow {
            id: f.id,
            name: f.name,
        })
        .collect())
}

/// Lists every camera CV pipeline (summaries only - the JSON body is fetched
/// per-pipeline via [`camera_cv_pipeline_get`]). Read-only; needs `cameras.read`.
#[cfg(not(feature = "client"))]
pub fn camera_cv_pipelines_list() -> Result<Vec<CameraCvPipelineSummary>, AbiError> {
    let bytes = call_host_no_input(camera_cv_pipelines_list_v1)?;
    let resp: tentaflow_sdk_spec::CameraCvPipelinesOut = decode_cbor(&bytes)?;
    Ok(resp
        .pipelines
        .into_iter()
        .map(|p| CameraCvPipelineSummary {
            id: p.id,
            name: p.name,
            is_default: p.is_default,
            updated_at: p.updated_at,
        })
        .collect())
}

/// Fetches one pipeline with its full JSON body. Needs `cameras.read`.
#[cfg(not(feature = "client"))]
pub fn camera_cv_pipeline_get(id: &str) -> Result<CameraCvPipeline, AbiError> {
    let payload =
        encode_cbor_input(&tentaflow_sdk_spec::CameraCvPipelineIdInput { id: id.to_string() })?;
    let bytes = call_sql_with_one_input(camera_cv_pipeline_get_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraCvPipelineOut = decode_cbor(&bytes)?;
    Ok(CameraCvPipeline {
        id: out.id,
        name: out.name,
        pipeline: out.pipeline,
    })
}

/// Creates (`id = None` → host mints a fresh uuid) or updates a pipeline.
/// The host validates structure + model-alias existence; a rejected pipeline
/// returns `Ok` with the readable error in the result. Needs `cameras.write`.
#[cfg(not(feature = "client"))]
pub fn camera_cv_pipeline_save(
    id: Option<&str>,
    name: &str,
    pipeline: &tentaflow_sdk_spec::Value,
) -> Result<CameraCvPipelineSaveResult, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraCvPipelineSaveInput {
        id: id.map(|s| s.to_string()),
        name: name.to_string(),
        pipeline: pipeline.clone(),
    })?;
    let bytes = call_sql_with_one_input(camera_cv_pipeline_save_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraCvPipelineSaveOut = decode_cbor(&bytes)?;
    Ok(CameraCvPipelineSaveResult {
        id: out.id,
        error: out.error,
    })
}

/// Deletes a pipeline. Refusals (default pipeline, still assigned to a
/// camera) return `Ok` with `deleted = false` + the readable reason.
/// Needs `cameras.write`.
#[cfg(not(feature = "client"))]
pub fn camera_cv_pipeline_delete(id: &str) -> Result<CameraCvPipelineDeleteResult, AbiError> {
    let payload =
        encode_cbor_input(&tentaflow_sdk_spec::CameraCvPipelineIdInput { id: id.to_string() })?;
    let bytes = call_sql_with_one_input(camera_cv_pipeline_delete_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraCvPipelineDeleteOut = decode_cbor(&bytes)?;
    Ok(CameraCvPipelineDeleteResult {
        deleted: out.deleted,
        error: out.error,
    })
}

/// Pobiera pojedynczy `CameraInfo`. Zwraca `NotFound` gdy kamera nie istnieje
/// lub nalezy do innego addona (kanalu bocznego nie ma - nie da sie wnioskowac
/// o istnieniu cudzych camera_id).
#[cfg(not(feature = "client"))]
pub fn camera_get(camera_id: &str) -> Result<CameraInfo, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraIdInput {
        camera_id: camera_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(camera_get_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraInfoOut = decode_cbor(&bytes)?;
    Ok(CameraInfo::from(out))
}

/// Detection zones: an array of polygons, each an array of `[x, y]` points
/// normalized to 0..1. An empty array means the whole frame is analysed.
/// Needs `cameras.read`.
#[cfg(not(feature = "client"))]
pub fn camera_zones_get(camera_id: &str) -> Result<tentaflow_sdk_spec::Value, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraIdInput {
        camera_id: camera_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(camera_zones_get_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraZonesOut = decode_cbor(&bytes)?;
    Ok(out.zones)
}

/// Replaces the whole polygon set. The host rejects a polygon with fewer than
/// 3 points and out-of-range coordinates. Needs `cameras.write` and camera
/// ownership.
#[cfg(not(feature = "client"))]
pub fn camera_zones_set(
    camera_id: &str,
    zones: &tentaflow_sdk_spec::Value,
) -> Result<tentaflow_sdk_spec::Value, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraZonesSetInput {
        camera_id: camera_id.to_string(),
        zones: zones.clone(),
    })?;
    let bytes = call_sql_with_one_input(camera_zones_set_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraZonesOut = decode_cbor(&bytes)?;
    Ok(out.zones)
}

/// Patch on-the-fly. Vendor + URL sa niezmienne - change them by remove + add.
#[cfg(not(feature = "client"))]
pub fn camera_update(spec: &CameraUpdateSpec) -> Result<CameraInfo, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraUpdateInput {
        camera_id: spec.camera_id.clone(),
        display_name: spec.display_name.clone(),
        target_fps: spec.target_fps,
        analysis_fps: spec.analysis_fps,
        resolution_width: spec.resolution_width,
        resolution_height: spec.resolution_height,
        retention_class: spec.retention_class,
        profile: spec.profile.clone(),
        analysis_flow_id: spec.analysis_flow_id.clone(),
        cv_pipeline_id: spec.cv_pipeline_id.clone(),
    })?;
    let bytes = call_sql_with_one_input(camera_update_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraInfoOut = decode_cbor(&bytes)?;
    Ok(CameraInfo::from(out))
}

/// Soft-delete (stamps `removed_at`). Idempotent w sensie ABI: druga proba na
/// tym samym camera_id zwraca `NotFound`.
#[cfg(not(feature = "client"))]
pub fn camera_remove(camera_id: &str) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraIdInput {
        camera_id: camera_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(camera_remove_v1, &payload)?;
    let _: tentaflow_sdk_spec::CameraRemoveOut = decode_cbor(&bytes)?;
    Ok(())
}

/// Snapshot ostatniej ramki - RGB24 zdekodowany z base64. Maks ~5.5MB raw
/// (1280x720 mieci sie w PayloadKind::ServiceCall; 1920x1080 przekroczy limit
/// i zwroci `PayloadTooLarge`).
///
/// Requires TentaFlow core built with `--features camera`. Without it
/// addon instantiation fails at module-link time with "missing import".
#[cfg(not(feature = "client"))]
pub fn camera_snapshot(camera_id: &str) -> Result<SnapshotInfo, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraIdInput {
        camera_id: camera_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input_capped(camera_snapshot_v1, &payload, MAX_OUT_CAP_SNAPSHOT)?;
    let raw: tentaflow_sdk_spec::CameraSnapshotOut = decode_cbor(&bytes)?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(raw.data_b64.as_bytes())
        .map_err(|_| AbiError::Operation)?;
    Ok(SnapshotInfo {
        camera_id: raw.camera_id,
        width: raw.width,
        height: raw.height,
        pixel_format: raw.pixel_format,
        timestamp_unix_ms: raw.timestamp_unix_ms,
        data,
    })
}

/// Resize obrazu RGB24 (row-major, 3 bajty/piksel) z `src_w x src_h` do
/// `dst_w x dst_h`. Zwraca nowy bufor RGB24 `dst_w * dst_h * 3`. Host uzywa
/// najszybszego separowalnego resizera SIMD (AVX2 / NEON).
///
/// Rozmiar wyniku jest znany z gory (`dst_w*dst_h*3`), wiec bufor alokujemy
/// dokladnie - kod 6 (OutputBufferTooSmall) obslugujemy mimo to jednym retry
/// z rozmiarem zwroconym przez host (defensywnie).
///
/// Wymaga uprawnienia "image.resize" w manifescie addonu.
#[cfg(not(feature = "client"))]
pub fn image_resize_rgb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, AbiError> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err(AbiError::Operation);
    }
    let expected_src = src_w as usize * src_h as usize * 3;
    if src.len() != expected_src {
        return Err(AbiError::Operation);
    }

    let mut cap = dst_w as usize * dst_h as usize * 3;
    if cap > MAX_IMAGE_OUT_CAP {
        return Err(AbiError::PayloadTooLarge);
    }

    let mut attempts: u32 = 0;
    loop {
        attempts += 1;
        let mut buffer = vec![0u8; cap];
        let mut out_len: u32 = 0;
        let rc = unsafe {
            image_resize_rgb_v1(
                src.as_ptr() as i32,
                src.len() as i32,
                src_w as i32,
                src_h as i32,
                dst_w as i32,
                dst_h as i32,
                buffer.as_mut_ptr() as i32,
                cap as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc == 0 {
            buffer.truncate(out_len as usize);
            return Ok(buffer);
        }
        if rc == AbiError::OutputBufferTooSmall.as_i32() {
            if attempts > MAX_RETRY_ATTEMPTS {
                return Err(AbiError::OutputBufferTooSmall);
            }
            let required = out_len as usize;
            if required <= cap {
                return Err(AbiError::OutputBufferTooSmall);
            }
            if required > MAX_IMAGE_OUT_CAP {
                return Err(AbiError::PayloadTooLarge);
            }
            cap = required;
            continue;
        }
        return Err(AbiError::from_i32(rc));
    }
}

/// Health + runtime metryki z supervisora. Gdy session zniknal (np. restart
/// hosta przed Issue #8 fix), zwraca `status_message = "session missing"` +
/// metryki = 0.
#[cfg(not(feature = "client"))]
pub fn camera_health(camera_id: &str) -> Result<CameraHealthInfo, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraIdInput {
        camera_id: camera_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(camera_health_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraHealthOut = decode_cbor(&bytes)?;
    Ok(CameraHealthInfo {
        camera_id: out.camera_id,
        status: out.status,
        status_message: out.status_message,
        fps_actual: out.fps_actual,
        last_frame_at: out.last_frame_at,
        frames_total: out.frames_total,
        frames_dropped: out.frames_dropped,
    })
}

/// WS-Discovery on the local network: the ONVIF devices found, not yet
/// registered (no `camera_id`). Register one with [`camera_add`].
#[cfg(not(feature = "client"))]
pub fn camera_discover() -> Result<Vec<tentaflow_sdk_spec::DiscoveredCameraOut>, AbiError> {
    let bytes = call_host_no_input(camera_discover_v1)?;
    let resp: tentaflow_sdk_spec::CameraDiscoverOut = decode_cbor(&bytes)?;
    Ok(resp.discovered)
}

/// Lightweight probe - sprawdza czy URL kamery jest osiagalny dla danego
/// vendora. Dla `fake_file` sprawdza ze plik istnieje, jest plikiem regularnym
/// i nie zawiera symlinkow w sciezce.
#[cfg(not(feature = "client"))]
pub fn camera_test_connection(
    vendor: tentaflow_sdk_spec::CameraVendor,
    url: &str,
) -> Result<CameraTestResult, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraTestConnectionInput {
        vendor,
        url: url.to_string(),
    })?;
    let bytes = call_sql_with_one_input(camera_test_connection_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraTestConnectionOut = decode_cbor(&bytes)?;
    Ok(CameraTestResult {
        ok: out.ok,
        message: out.message,
    })
}

/// Rotacja credentiali dla vendorow wymagajacych auth (RTSP/ONVIF).
/// `new_credentials_b64 = None` czysci credential. Zwraca `(rotated, reason)`.
#[cfg(not(feature = "client"))]
pub fn camera_credentials_rotate(
    camera_id: &str,
    new_credentials_b64: Option<&str>,
) -> Result<(bool, String), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::CameraCredentialsRotateInput {
        camera_id: camera_id.to_string(),
        new_credentials_b64: new_credentials_b64.map(|s| s.to_string()),
    })?;
    let bytes = call_sql_with_one_input(camera_credentials_rotate_v1, &payload)?;
    let out: tentaflow_sdk_spec::CameraCredentialsRotateOut = decode_cbor(&bytes)?;
    Ok((out.rotated, out.reason))
}

// =============================================================================
// Streaming API wrappers (F1a M1.W7) - `stream_subscribe / next / close`.
//
// **All `stream_*` wrappers require TentaFlow core built with
// `--features camera`.** Without it the host functions are not registered and
// module instantiation fails at link time with "missing import".
// =============================================================================

/// Payload metadata for a Frame message returned by `stream_next`. Bytes live
/// in the core LRU and travel to a service via `service_call` + PickupToken -
/// the addon never receives them inline.
#[derive(Debug, Clone)]
pub struct StreamFrameMeta {
    pub frame_ref: String,
    pub camera_id: String,
    pub width: u32,
    pub height: u32,
    pub pixel_format: tentaflow_sdk_spec::PixelFormat,
    pub timestamp_unix_ms: u64,
}

/// Message variants the addon can observe on a subscribed stream.
#[derive(Debug, Clone)]
pub enum StreamNextMessage {
    Frame(StreamFrameMeta),
    Drop { count: u64 },
    CameraOffline { reason: String },
    StreamClosed,
    Timeout,
}

/// Subscribe to a camera's frame bus. F1a target format: `camera:<camera_id>`.
/// Ownership is enforced - addons cannot subscribe to cameras owned by other
/// addons (returns `NotFound`).
#[cfg(not(feature = "client"))]
pub fn stream_subscribe(target: &str, max_fps: Option<u32>) -> Result<String, AbiError> {
    let input = tentaflow_sdk_spec::StreamSubscribeInput {
        target: target.to_string(),
        filter: max_fps.map(|fps| tentaflow_sdk_spec::StreamSubscribeFilter {
            max_fps: Some(fps),
            skip_frames: Some(0),
        }),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes = call_sql_with_one_input_capped(stream_subscribe_v1, &payload, MAX_OUT_CAP_STREAM)?;
    let out: tentaflow_sdk_spec::StreamSubscribeOutput = decode_cbor(&bytes)?;
    Ok(out.stream_id)
}

/// Bounded-await poll for the next stream message. `timeout_ms` is clamped to
/// 5000 ms by the host.
#[cfg(not(feature = "client"))]
pub fn stream_next(stream_id: &str, timeout_ms: u64) -> Result<StreamNextMessage, AbiError> {
    let input = tentaflow_sdk_spec::StreamNextInput {
        stream_id: stream_id.to_string(),
        timeout_ms,
    };
    let payload = encode_cbor_input(&input)?;
    let bytes = call_sql_with_one_input_capped(stream_next_v1, &payload, MAX_OUT_CAP_STREAM)?;
    let out: tentaflow_sdk_spec::StreamNextOutput = decode_cbor(&bytes)?;
    // Map the host's tagged output onto the SDK enum. A missing field for the
    // declared `kind` means the host produced a malformed frame, which we
    // surface as `Operation` rather than silently dropping it.
    use tentaflow_sdk_spec::StreamNextKind;
    match out.kind {
        StreamNextKind::Frame => Ok(StreamNextMessage::Frame(StreamFrameMeta {
            frame_ref: out.frame_ref.ok_or(AbiError::Operation)?,
            camera_id: out.camera_id.ok_or(AbiError::Operation)?,
            width: out.width.ok_or(AbiError::Operation)?,
            height: out.height.ok_or(AbiError::Operation)?,
            pixel_format: out.pixel_format.ok_or(AbiError::Operation)?,
            timestamp_unix_ms: out.timestamp_unix_ms.ok_or(AbiError::Operation)?,
        })),
        StreamNextKind::Drop => Ok(StreamNextMessage::Drop {
            count: out.count.ok_or(AbiError::Operation)?,
        }),
        StreamNextKind::CameraOffline => Ok(StreamNextMessage::CameraOffline {
            reason: out.reason.ok_or(AbiError::Operation)?,
        }),
        StreamNextKind::StreamClosed => Ok(StreamNextMessage::StreamClosed),
        StreamNextKind::Timeout => Ok(StreamNextMessage::Timeout),
    }
}

/// Drop the subscription. Subsequent `stream_next` calls for the same id
/// return `StreamNotFound`.
#[cfg(not(feature = "client"))]
pub fn stream_close(stream_id: &str) -> Result<(), AbiError> {
    let input = tentaflow_sdk_spec::StreamCloseInput {
        stream_id: stream_id.to_string(),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes = call_sql_with_one_input_capped(stream_close_v1, &payload, MAX_OUT_CAP_STREAM)?;
    let _: tentaflow_sdk_spec::StreamCloseOutput = decode_cbor(&bytes)?;
    Ok(())
}

// =============================================================================
// Bus API wrappers (M3b, PLAN §6.4) - `bus_publish` +
// `bus_consume_open / next / commit / close`.
//
// Requires the addon manifest to declare "bus.publish" (for `bus_publish`)
// and/or "bus.subscribe" (for the consume quartet) - both are fail-closed,
// per-topic checks on the host side, re-checked on every `bus_consume_next`
// call, not just at `open`.
// =============================================================================

/// One record to publish via [`bus_publish`]. `headers` values are raw
/// bytes - a caller that wants a text header value encodes it itself
/// (mirrors the flow engine's `bus_publish` node: a `String` payload
/// publishes as its raw UTF-8, never JSON-quoted).
#[derive(Debug, Clone, Default)]
pub struct BusRecord {
    pub key: Option<Vec<u8>>,
    pub headers: Vec<(String, Vec<u8>)>,
    pub payload: Vec<u8>,
}

/// Outcome of [`bus_publish_ex`] - the fields of `BusPublishOutput` (PLAN-F3
/// §4.5), surfaced as a struct instead of a bare `u32` now that a batch can
/// partially divert to `__dlq.<topic>` (`validation = dlq`) rather than
/// simply accepting or failing whole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusPublishOutcome {
    /// Records actually appended (summed across every partition touched).
    pub published: u32,
    /// Records diverted to `__dlq.<topic>` for failing schema validation
    /// under `validation = dlq` - `0` for a topic with no bound schema, or
    /// `validation` other than `dlq` (SUM/tentabus/PLAN-F3.md §4).
    pub schema_rejected: u32,
    /// Records that failed schema validation under `validation = dlq` and
    /// whose quarantine copy could not be written: neither published nor in
    /// the DLQ - lost.
    pub schema_dropped: u32,
}

#[cfg(not(feature = "client"))]
fn bus_publish_input(
    topic: &str,
    records: &[BusRecord],
    create_if_missing: bool,
    instance_id: Option<&str>,
) -> tentaflow_sdk_spec::BusPublishInput {
    tentaflow_sdk_spec::BusPublishInput {
        topic: topic.to_string(),
        records: records
            .iter()
            .map(|r| tentaflow_sdk_spec::BusRecordIn {
                key: r.key.clone(),
                headers: r
                    .headers
                    .iter()
                    .map(|(name, value)| tentaflow_sdk_spec::BusHeader {
                        name: name.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                payload: r.payload.clone(),
            })
            .collect(),
        create_if_missing: Some(create_if_missing),
        instance_id: instance_id.map(|s| s.to_string()),
    }
}

/// Publishes a batch of records to `topic` in one call (PLAN §6.4: "nigdy
/// per komunikat" - up to 1000 records / 8 MiB total per call, enforced by
/// the host). `create_if_missing` mirrors the `bus_publish` flow node's own
/// config field: it opts INTO auto-creating a missing topic, and the host
/// still weighs that against the org's `bus.autocreate` setting (PLAN §7.2,
/// off by default outside Dev) - a refusal comes back as
/// `AbiError::GateNotSatisfied`, not `AbiError::NotFound`. Returns the number
/// of records actually appended.
///
/// Does not surface `schema_rejected` (PLAN-F3 §4.5) - kept as a stable,
/// narrow `u32` return for existing callers; use [`bus_publish_ex`] for the
/// full outcome including how many records a `dlq`-mode schema violation
/// diverted.
#[cfg(not(feature = "client"))]
pub fn bus_publish(
    topic: &str,
    records: &[BusRecord],
    create_if_missing: bool,
) -> Result<u32, AbiError> {
    Ok(bus_publish_ex(topic, records, create_if_missing)?.published)
}

/// Same as [`bus_publish`], but returns the full [`BusPublishOutcome`]
/// (published, schema-rejected and schema-dropped counts) instead of just
/// the published count.
#[cfg(not(feature = "client"))]
pub fn bus_publish_ex(
    topic: &str,
    records: &[BusRecord],
    create_if_missing: bool,
) -> Result<BusPublishOutcome, AbiError> {
    bus_publish_on_inner(None, topic, records, create_if_missing)
}

/// Same as [`bus_publish_ex`], but names the TentaBus instance to publish
/// into (plan-app-platform §3.4). Required whenever an organization has more
/// than one enabled TentaBus instance - the host answers `AbiError::Operation`
/// if `instance_id` is ambiguous or if none is enabled and `instance_id` is
/// left unnamed elsewhere.
#[cfg(not(feature = "client"))]
pub fn bus_publish_on(
    instance_id: &str,
    topic: &str,
    records: &[BusRecord],
    create_if_missing: bool,
) -> Result<BusPublishOutcome, AbiError> {
    bus_publish_on_inner(Some(instance_id), topic, records, create_if_missing)
}

#[cfg(not(feature = "client"))]
fn bus_publish_on_inner(
    instance_id: Option<&str>,
    topic: &str,
    records: &[BusRecord],
    create_if_missing: bool,
) -> Result<BusPublishOutcome, AbiError> {
    let input = bus_publish_input(topic, records, create_if_missing, instance_id);
    let payload = encode_cbor_input(&input)?;
    let bytes = call_sql_with_one_input_capped(bus_publish_v1, &payload, MAX_OUT_CAP_BUS_CONTROL)?;
    let out: tentaflow_sdk_spec::BusPublishOutput = decode_cbor(&bytes)?;
    Ok(BusPublishOutcome {
        published: out.published,
        schema_rejected: out.schema_rejected,
        schema_dropped: out.schema_dropped,
    })
}

/// Opens a consume handle for `group` across `topics`. `commit_mode`:
/// `"auto_after_success"` (the default when `None`) | `"explicit"` |
/// `"at_most_once"` - same values the `bus_consume` flow node accepts.
/// Returns a `consumer_id` to pass to [`bus_consume_next`]/[`bus_consume_commit`]/
/// [`bus_consume_close`].
#[cfg(not(feature = "client"))]
pub fn bus_consume_open(
    topics: &[&str],
    group: &str,
    commit_mode: Option<&str>,
) -> Result<String, AbiError> {
    bus_consume_open_on_inner(None, topics, group, commit_mode)
}

/// Same as [`bus_consume_open`], but names the TentaBus instance to open the
/// consumer against (plan-app-platform §3.4). Required whenever an
/// organization has more than one enabled TentaBus instance.
#[cfg(not(feature = "client"))]
pub fn bus_consume_open_on(
    instance_id: &str,
    topics: &[&str],
    group: &str,
    commit_mode: Option<&str>,
) -> Result<String, AbiError> {
    bus_consume_open_on_inner(Some(instance_id), topics, group, commit_mode)
}

#[cfg(not(feature = "client"))]
fn bus_consume_open_on_inner(
    instance_id: Option<&str>,
    topics: &[&str],
    group: &str,
    commit_mode: Option<&str>,
) -> Result<String, AbiError> {
    let input = tentaflow_sdk_spec::BusConsumeOpenInput {
        topics: topics.iter().map(|s| s.to_string()).collect(),
        group: group.to_string(),
        commit_mode: commit_mode.map(|s| s.to_string()),
        instance_id: instance_id.map(|s| s.to_string()),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes =
        call_sql_with_one_input_capped(bus_consume_open_v1, &payload, MAX_OUT_CAP_BUS_CONTROL)?;
    let out: tentaflow_sdk_spec::BusConsumeOpenOutput = decode_cbor(&bytes)?;
    Ok(out.consumer_id)
}

/// One record returned by [`bus_consume_next`] - carries the delivery
/// metadata (`topic`/`partition`/`offset`) needed to build the offsets
/// later passed to [`bus_consume_commit`].
#[derive(Debug, Clone)]
pub struct BusConsumedRecord {
    pub topic: String,
    pub partition: u32,
    pub offset: u64,
    pub timestamp_ms: i64,
    pub key: Option<Vec<u8>>,
    pub headers: Vec<(String, Vec<u8>)>,
    pub payload: Vec<u8>,
}

/// Bounded-await poll for the next batch. `max_records` and `timeout_ms` are
/// clamped by the host (1000 records, 5000 ms). `fetch` is byte-bounded
/// internally, so the returned count can run over or under `max_records` -
/// never assume an exact match. An empty result means the long-poll window
/// elapsed with nothing new, not an error; call again.
#[cfg(not(feature = "client"))]
pub fn bus_consume_next(
    consumer_id: &str,
    max_records: u32,
    timeout_ms: u32,
) -> Result<Vec<BusConsumedRecord>, AbiError> {
    let input = tentaflow_sdk_spec::BusConsumeNextInput {
        consumer_id: consumer_id.to_string(),
        max_records,
        max_wait_ms: timeout_ms,
    };
    let payload = encode_cbor_input(&input)?;
    let bytes = call_once_with_cap(bus_consume_next_v1, &payload, MAX_OUT_CAP_BUS_BATCH)?;
    let out: tentaflow_sdk_spec::BusConsumeNextOutput = decode_cbor(&bytes)?;
    Ok(out
        .records
        .into_iter()
        .map(|r| BusConsumedRecord {
            topic: r.topic,
            partition: r.partition,
            offset: r.offset,
            timestamp_ms: r.timestamp_ms,
            key: r.key,
            headers: r.headers.into_iter().map(|h| (h.name, h.value)).collect(),
            payload: r.payload,
        })
        .collect())
}

/// Durably advances the committed offset for each `(topic, partition, offset)`
/// triple. Required before `close` under `commit_mode = "explicit"` - an
/// unfetched-past offset is silently ignored, never rewound (only
/// `bus.admin`'s `reset_offset` can move a committed offset backward).
#[cfg(not(feature = "client"))]
pub fn bus_consume_commit(
    consumer_id: &str,
    offsets: &[(String, u32, u64)],
) -> Result<(), AbiError> {
    let input = tentaflow_sdk_spec::BusConsumeCommitInput {
        consumer_id: consumer_id.to_string(),
        offsets: offsets
            .iter()
            .map(
                |(topic, partition, offset)| tentaflow_sdk_spec::BusOffsetEntry {
                    topic: topic.clone(),
                    partition: *partition,
                    offset: *offset,
                },
            )
            .collect(),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes =
        call_sql_with_one_input_capped(bus_consume_commit_v1, &payload, MAX_OUT_CAP_BUS_CONTROL)?;
    let _: tentaflow_sdk_spec::BusConsumeCommitOutput = decode_cbor(&bytes)?;
    Ok(())
}

/// Drops the consumer handle. Subsequent `bus_consume_next`/`commit` calls
/// for the same id return `NotFound`. The host also force-closes an idle
/// handle after 300s of inactivity - call this explicitly when done rather
/// than relying on the reaper, which exists only to catch a crashed addon.
#[cfg(not(feature = "client"))]
pub fn bus_consume_close(consumer_id: &str) -> Result<(), AbiError> {
    let input = tentaflow_sdk_spec::BusConsumeCloseInput {
        consumer_id: consumer_id.to_string(),
    };
    let payload = encode_cbor_input(&input)?;
    let bytes =
        call_sql_with_one_input_capped(bus_consume_close_v1, &payload, MAX_OUT_CAP_BUS_CONTROL)?;
    let _: tentaflow_sdk_spec::BusConsumeCloseOutput = decode_cbor(&bytes)?;
    Ok(())
}

// =============================================================================
// Camera metadata API wrappers (F2 P6.b) - ONVIF analytics events.
//
// Subscribe to a camera that already has `metadata_supported = true` (set
// when ONVIF discovery found a non-empty Media2 metadata configuration).
// Each `camera_metadata_poll` returns up to `max_items` analytics frames
// pulled from the camera's PullPoint stream, plus backpressure / offline
// signals. The host fn enforces `camera.metadata` permission, org isolation
// and the metadata_supported gate.
//
// Requires TentaFlow core built with `--features camera`.
// =============================================================================

/// One detected object inside a `MetadataFrame`. Fields mirror the ONVIF
/// analytics schema: `class` (e.g. "Vehicle"), confidence in 0..1,
/// optional `bbox` as `[left, top, right, bottom]` in normalised 0..1
/// device coordinates, and an optional `track_id` for cross-frame
/// correlation.
#[derive(Debug, Clone, Deserialize)]
pub struct MetadataItem {
    pub class: String,
    pub confidence: f64,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub track_id: Option<String>,
}

/// One analytics frame - a single device tick that produced one or more
/// detections.
#[derive(Debug, Clone, Deserialize)]
pub struct MetadataFrame {
    pub camera_id: String,
    /// Event timestamp in unix milliseconds (as supplied by the device,
    /// times 1000). May be 0 if the camera omitted the `UtcTime` attribute.
    pub ts_unix_ms: i64,
    pub items: Vec<MetadataItem>,
}

/// Aggregate poll outcome - frames plus optional backpressure / offline
/// signals.
#[derive(Debug, Clone)]
pub struct MetadataPollResult {
    pub frames: Vec<MetadataFrame>,
    /// True iff the camera went offline mid-poll (the supervisor task
    /// exited or `CameraOffline` was raised on the bus). The addon should
    /// stop polling this subscription.
    pub camera_offline: bool,
    /// Number of frames the host dropped due to bus backpressure since the
    /// last successful poll.
    pub dropped: u64,
}

/// Subscribe to a camera's ONVIF analytics-metadata stream. The host spawns
/// (or refcounts) a per-camera PullPoint task; the first subscriber pays
/// the cost of `CreatePullPointSubscription` against the camera. Errors:
///
///   * `Permission` - addon lacks `camera.metadata` or the camera lives in
///                    another org.
///   * `NotFound`   - camera does not exist (or is not owned by this addon).
///   * `Operation`  - camera does not advertise metadata
///                    (`metadata_supported = false`), or ONVIF credentials
///                    are missing.
///   * `CameraUnreachable` - transport error talking to the events service.
#[cfg(not(feature = "client"))]
pub fn camera_metadata_subscribe(camera_id: &str) -> Result<String, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::MetadataSubscribeInput {
        camera_id: camera_id.to_string(),
    })?;
    let bytes =
        call_sql_with_one_input_capped(camera_metadata_subscribe_v1, &payload, MAX_OUT_CAP_STREAM)?;
    let out: tentaflow_sdk_spec::MetadataSubscribeOutput = decode_cbor(&bytes)?;
    Ok(out.subscription_id)
}

/// Bounded-await poll for the next batch of analytics frames. `timeout_ms`
/// is clamped to 30 000 ms host-side; `max_items` is clamped to 100.
#[cfg(not(feature = "client"))]
pub fn camera_metadata_poll(
    subscription_id: &str,
    max_items: u32,
    timeout_ms: u32,
) -> Result<MetadataPollResult, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::MetadataPollInput {
        subscription_id: subscription_id.to_string(),
        max_items: Some(max_items),
        timeout_ms: Some(timeout_ms),
    })?;
    let bytes =
        call_sql_with_one_input_capped(camera_metadata_poll_v1, &payload, MAX_OUT_CAP_STREAM)?;
    let raw: tentaflow_sdk_spec::MetadataPollOutput = decode_cbor(&bytes)?;
    Ok(MetadataPollResult {
        frames: raw
            .frames
            .into_iter()
            .map(|f| MetadataFrame {
                camera_id: f.camera_id,
                ts_unix_ms: f.ts_unix_ms,
                items: f
                    .items
                    .into_iter()
                    .map(|i| MetadataItem {
                        class: i.class,
                        confidence: i.confidence,
                        bbox: i.bbox,
                        track_id: i.track_id,
                    })
                    .collect(),
            })
            .collect(),
        camera_offline: raw.camera_offline,
        dropped: raw.dropped,
    })
}

/// Drop the subscription. Idempotent: a second call for the same id
/// (or one for an unknown id) returns `Ok(false)`. The supervisor pull
/// task is cancelled when the last addon unsubscribes from the camera.
#[cfg(not(feature = "client"))]
pub fn camera_metadata_unsubscribe(subscription_id: &str) -> Result<bool, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::MetadataUnsubscribeInput {
        subscription_id: subscription_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input_capped(
        camera_metadata_unsubscribe_v1,
        &payload,
        MAX_OUT_CAP_STREAM,
    )?;
    let out: tentaflow_sdk_spec::MetadataUnsubscribeOutput = decode_cbor(&bytes)?;
    Ok(out.unsubscribed)
}

// =============================================================================
// Recording API wrappers (F1a M1.W8) - snapshots, segments, signed URLs.
//
// All wrappers require TentaFlow core built with `--features camera`.
// =============================================================================

/// Metadata for a recording artifact persisted on the host (PNG snapshot or
/// MP4 segment). `recording_ref` is the public handle (`snap_<uuid>` /
/// `clip_<uuid>`) used by the other recording APIs.
#[derive(Debug, Clone)]
pub struct SavedRecordingInfo {
    pub recording_ref: String,
    pub file_path: String,
    pub file_size_bytes: u64,
    pub duration_ms: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub hash_sha256: String,
    pub created_at: u64,
}

/// Signed URL for a stored recording or a raw frame. Multi-use until expiry.
#[derive(Debug, Clone)]
pub struct RecordingUrl {
    pub url: String,
    pub expires_unix_ms: u64,
}

/// Signed URL for a raw frame in the LRU. Shape mirrors `RecordingUrl` so the
/// SDK surface stays symmetric; lives as its own type for self-documenting
/// call sites.
#[derive(Debug, Clone)]
pub struct FrameUrl {
    pub url: String,
    pub expires_unix_ms: u64,
}

#[derive(Debug, Clone)]
pub struct RecordingStatsPerCamera {
    pub camera_id: String,
    pub snapshots: u64,
    pub segments: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct RecordingStats {
    pub total_snapshots: u64,
    pub total_segments: u64,
    pub total_size_bytes: u64,
    pub per_camera: Vec<RecordingStatsPerCamera>,
}

/// Inline raw bytes of a stored recording plus integrity metadata so the addon
/// can verify the payload against the host's SHA-256 hash before consuming it.
#[derive(Debug, Clone)]
pub struct RecordingStream {
    pub bytes: Vec<u8>,
    pub file_size_bytes: u64,
    pub hash_sha256: String,
}

#[cfg(not(feature = "client"))]
fn save_recording_info_from(out: tentaflow_sdk_spec::SaveRecordingOut) -> SavedRecordingInfo {
    SavedRecordingInfo {
        recording_ref: out.recording_ref,
        file_path: out.file_path,
        file_size_bytes: out.file_size_bytes,
        duration_ms: out.duration_ms,
        width: out.width,
        height: out.height,
        hash_sha256: out.hash_sha256,
        created_at: out.created_at,
    }
}

/// Persist a PNG snapshot for a frame already living in the host's LRU.
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn recording_save_snapshot(
    camera_id: &str,
    frame_ref: &str,
    retention_class: Option<tentaflow_sdk_spec::RetentionClass>,
) -> Result<SavedRecordingInfo, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::RecordingSaveSnapshotInput {
        camera_id: camera_id.to_string(),
        frame_ref: frame_ref.to_string(),
        retention_class,
    })?;
    let bytes = call_sql_with_one_input(recording_save_snapshot_v1, &payload)?;
    let out: tentaflow_sdk_spec::SaveRecordingOut = decode_cbor(&bytes)?;
    Ok(save_recording_info_from(out))
}

/// Capture `duration_secs` of the camera's bound source into an MP4 segment.
/// The source is always derived host-side from the owning camera row - addons
/// cannot supply an arbitrary `source_url`. F1a accepts only cameras with
/// `vendor='fake_file'`.
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn recording_save_segment(
    camera_id: &str,
    duration_secs: u32,
    retention_class: Option<tentaflow_sdk_spec::RetentionClass>,
) -> Result<SavedRecordingInfo, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::RecordingSaveSegmentInput {
        camera_id: camera_id.to_string(),
        duration_secs,
        retention_class,
    })?;
    let bytes = call_sql_with_one_input(recording_save_segment_v1, &payload)?;
    let out: tentaflow_sdk_spec::SaveRecordingOut = decode_cbor(&bytes)?;
    Ok(save_recording_info_from(out))
}

/// Issue a multi-use signed URL for a stored recording. TTL must be in
/// `60..=3600` seconds.
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn recording_get_url(recording_ref: &str, ttl_secs: u64) -> Result<RecordingUrl, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::RecordingGetUrlInput {
        recording_ref: recording_ref.to_string(),
        ttl_secs,
    })?;
    let bytes = call_sql_with_one_input(recording_get_url_v1, &payload)?;
    let out: tentaflow_sdk_spec::UrlOut = decode_cbor(&bytes)?;
    Ok(RecordingUrl {
        url: out.url,
        expires_unix_ms: out.expires_unix_ms,
    })
}

/// Fetch the raw bytes (PNG or MP4) of a stored recording inline together with
/// the host's reported size and SHA-256 hash. The CBOR envelope is hard-capped
/// at 8 MiB; after base64 expansion this admits files up to ~6 MiB raw. Larger
/// artifacts must be fetched via the signed URL + HTTP handler.
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn recording_get_stream(recording_ref: &str) -> Result<RecordingStream, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::RecordingRefInput {
        recording_ref: recording_ref.to_string(),
    })?;
    let bytes =
        call_sql_with_one_input_capped(recording_get_stream_v1, &payload, MAX_OUT_CAP_SNAPSHOT)?;
    let raw: tentaflow_sdk_spec::GetStreamOut = decode_cbor(&bytes)?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(raw.data_b64.as_bytes())
        .map_err(|_| AbiError::Operation)?;
    Ok(RecordingStream {
        bytes: decoded,
        file_size_bytes: raw.file_size_bytes,
        hash_sha256: raw.hash_sha256,
    })
}

/// Soft-delete + filesystem purge. Idempotent: a second call on the same ref
/// returns `NotFound`.
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn recording_purge(recording_ref: &str) -> Result<(), AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::RecordingRefInput {
        recording_ref: recording_ref.to_string(),
    })?;
    let bytes = call_sql_with_one_input(recording_purge_v1, &payload)?;
    let _: tentaflow_sdk_spec::PurgeOut = decode_cbor(&bytes)?;
    Ok(())
}

/// Aggregate recording counts + size per addon (optionally narrowed to a
/// single camera).
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn recording_stats(camera_id: Option<&str>) -> Result<RecordingStats, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::RecordingStatsInput {
        camera_id: camera_id.map(|s| s.to_string()),
    })?;
    let bytes = call_sql_with_one_input(recording_stats_v1, &payload)?;
    let raw: tentaflow_sdk_spec::StatsOut = decode_cbor(&bytes)?;
    Ok(RecordingStats {
        total_snapshots: raw.stats.total_snapshots,
        total_segments: raw.stats.total_segments,
        total_size_bytes: raw.stats.total_size_bytes,
        per_camera: raw
            .per_camera
            .into_iter()
            .map(|c| RecordingStatsPerCamera {
                camera_id: c.camera_id,
                snapshots: c.snapshots,
                segments: c.segments,
                size_bytes: c.size_bytes,
            })
            .collect(),
    })
}

/// Issue a multi-use signed URL for a raw frame in the host LRU. TTL must be
/// in `60..=600` seconds. Frame must belong to a camera owned by the calling
/// addon.
/// Requires TentaFlow core built with `--features camera`.
#[cfg(not(feature = "client"))]
pub fn frame_url(frame_ref: &str, ttl_secs: u64) -> Result<FrameUrl, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FrameUrlInput {
        frame_ref: frame_ref.to_string(),
        ttl_secs,
    })?;
    let bytes = call_sql_with_one_input(frame_url_v1, &payload)?;
    let out: tentaflow_sdk_spec::UrlOut = decode_cbor(&bytes)?;
    Ok(FrameUrl {
        url: out.url,
        expires_unix_ms: out.expires_unix_ms,
    })
}

// =============================================================================
// Vector API wrappers (F1c P3) - embedded HNSW per-namespace storage
// =============================================================================

/// Backend-agnostic vector metadata + filter types, re-exported under `Vector*`
/// names so addons build typed fields and filters "our way" without depending
/// on `tentaflow-sdk-spec` directly. The core translates a [`VectorFilter`] to
/// the selected backend (zvec / Milvus).
pub use tentaflow_sdk_spec::{
    Field as VectorField, FieldType as VectorFieldType, FieldValue as VectorFieldValue,
    Filter as VectorFilter, Fusion as VectorFusion, SparseVector,
};

/// One hit returned by `vector_search`. `ref_id` is the key the addon supplied
/// during `vector_upsert`; `score` is the raw metric distance (lower = closer
/// for cosine/euclidean; `1 - dot` for dot). `fields` carries the metadata
/// values requested via `output_fields` (empty when none requested).
#[derive(Debug, Clone)]
pub struct VectorHit {
    pub ref_id: u64,
    pub score: f32,
    pub fields: Vec<tentaflow_sdk_spec::Field>,
}

/// Encode a `&[f32]` slice as base64(little-endian f32 bytes) for the vector
/// host functions. Exposed publicly so addons can pre-encode embeddings once
/// and reuse the string across upsert/search calls.
pub fn encode_vector_b64(vector: &[f32]) -> String {
    let mut raw = Vec::with_capacity(vector.len() * 4);
    for f in vector {
        raw.extend_from_slice(&f.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(&raw)
}

/// Insert or replace a vector under `ref_id` in `namespace`, with optional
/// typed metadata `fields`. Returns the total vector count after the upsert.
/// Requires `vector.write` permission and the namespace must be declared in the
/// addon manifest under `[[vector_namespace]]`; every field's name + type must
/// match that namespace's declared `fields` schema. Pass `&[]` for no metadata.
#[cfg(not(feature = "client"))]
pub fn vector_upsert(
    namespace: &str,
    ref_id: u64,
    vector: &[f32],
    fields: &[tentaflow_sdk_spec::Field],
) -> Result<u64, AbiError> {
    vector_upsert_sparse(namespace, ref_id, vector, fields, None)
}

/// Like [`vector_upsert`] but also stores a sparse vector for hybrid search.
/// Only valid when the namespace declares `sparse = true` in the manifest.
#[cfg(not(feature = "client"))]
pub fn vector_upsert_sparse(
    namespace: &str,
    ref_id: u64,
    vector: &[f32],
    fields: &[tentaflow_sdk_spec::Field],
    sparse: Option<&SparseVector>,
) -> Result<u64, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::VectorUpsertInput {
        namespace: namespace.to_string(),
        ref_id,
        vector_b64: encode_vector_b64(vector),
        fields: (!fields.is_empty()).then(|| fields.to_vec()),
        sparse: sparse.cloned(),
    })?;
    let bytes = call_sql_with_one_input(vector_upsert_v1, &payload)?;
    let resp: tentaflow_sdk_spec::VectorUpsertOutput = decode_cbor(&bytes)?;
    Ok(resp.count)
}

/// Hybrid dense + sparse k-NN over a namespace declared with `sparse = true`.
/// `fusion = None` uses RRF (rank constant 60), the robust default for RAG.
/// `filter` and `output_fields` behave as in [`vector_search`].
#[allow(clippy::too_many_arguments)]
#[cfg(not(feature = "client"))]
pub fn vector_hybrid_search(
    namespace: &str,
    dense: &[f32],
    sparse: &SparseVector,
    k: u32,
    gate_claim_id: Option<&str>,
    filter: Option<&tentaflow_sdk_spec::Filter>,
    output_fields: &[&str],
    fusion: Option<VectorFusion>,
) -> Result<Vec<VectorHit>, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::VectorHybridSearchInput {
        namespace: namespace.to_string(),
        dense_b64: encode_vector_b64(dense),
        sparse: sparse.clone(),
        k,
        gate_claim_id: gate_claim_id.map(str::to_string),
        filter: filter.cloned(),
        output_fields: (!output_fields.is_empty())
            .then(|| output_fields.iter().map(|s| s.to_string()).collect()),
        fusion,
    })?;
    let bytes = call_sql_with_one_input(vector_hybrid_search_v1, &payload)?;
    let resp: tentaflow_sdk_spec::VectorSearchOutput = decode_cbor(&bytes)?;
    Ok(resp
        .hits
        .into_iter()
        .map(|h| VectorHit {
            ref_id: h.ref_id,
            score: h.score,
            fields: h.fields.unwrap_or_default(),
        })
        .collect())
}

/// Top-k k-NN search. Pass `gate_claim_id = Some(...)` when the namespace
/// declares a `gate` in the manifest (P4 policy/claims engine validates the
/// claim; P3 only enforces the structural presence). `filter` restricts results
/// by metadata using the backend-agnostic [`tentaflow_sdk_spec::Filter`] AST
/// (the core translates it to the selected backend); `output_fields` lists the
/// declared metadata fields to return on each hit (empty = ref_id + score only).
#[cfg(not(feature = "client"))]
pub fn vector_search(
    namespace: &str,
    query: &[f32],
    k: u32,
    gate_claim_id: Option<&str>,
    filter: Option<&tentaflow_sdk_spec::Filter>,
    output_fields: &[&str],
) -> Result<Vec<VectorHit>, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::VectorSearchInput {
        namespace: namespace.to_string(),
        query_b64: encode_vector_b64(query),
        k,
        gate_claim_id: gate_claim_id.map(str::to_string),
        filter: filter.cloned(),
        output_fields: (!output_fields.is_empty())
            .then(|| output_fields.iter().map(|s| s.to_string()).collect()),
    })?;
    let bytes = call_sql_with_one_input(vector_search_v1, &payload)?;
    let resp: tentaflow_sdk_spec::VectorSearchOutput = decode_cbor(&bytes)?;
    Ok(resp
        .hits
        .into_iter()
        .map(|h| VectorHit {
            ref_id: h.ref_id,
            score: h.score,
            fields: h.fields.unwrap_or_default(),
        })
        .collect())
}

/// Remove the vector under `ref_id`. Returns `true` if the key existed.
#[cfg(not(feature = "client"))]
pub fn vector_delete(namespace: &str, ref_id: u64) -> Result<bool, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::VectorDeleteInput {
        namespace: namespace.to_string(),
        ref_id,
    })?;
    let bytes = call_sql_with_one_input(vector_delete_v1, &payload)?;
    let resp: tentaflow_sdk_spec::VectorDeleteOutput = decode_cbor(&bytes)?;
    Ok(resp.removed)
}

// =============================================================================
// Document parse API wrapper (RAG E1.2)
// =============================================================================

pub use tentaflow_sdk_spec::{DocBlock, DocParseOutput};

/// Parsuje OBRAZ strony dokumentu (`image` - surowe bajty PNG/JPEG, `mime` -
/// ich typ) na markdown + bloki layoutu przez serwis vision-parse. `model_alias`
/// = `None` → domyślny alias `rag-parse` (alias-aware failover jak reranker).
/// Wymaga `document.parse`. Zwraca pełny markdown strony, bloki ([`DocBlock`])
/// i `page_count` (zawsze 1 dla pojedynczego obrazu).
#[cfg(not(feature = "client"))]
pub fn doc_parse(
    image: &[u8],
    mime: &str,
    model_alias: Option<&str>,
) -> Result<DocParseOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::DocParseInput {
        image_b64: base64::engine::general_purpose::STANDARD.encode(image),
        mime: mime.to_string(),
        model_alias: model_alias.map(str::to_string),
    })?;
    let bytes = call_sql_with_one_input(doc_parse_v1, &payload)?;
    decode_cbor(&bytes)
}

// =============================================================================
// Ingest-as-flow API wrapper (RAG Partia 3)
// =============================================================================

pub use tentaflow_sdk_spec::IngestInvokeOutput;

/// Uruchamia flow-ingest JEDNEGO dokumentu z BINARNYM payloadem. `doc_id_blob`
/// to id pliku w per-instance document store (zwrócone przez upload /
/// [`document_put`]); host pobiera bajty po swojej stronie (zero podwójnego
/// transferu przez ABI), seeduje binarny envelope (`FlowValue::Image` dla obrazu,
/// `Other` dla PDF/xlsx/docx) i dispatchuje flow `<model>:ingest:document`.
/// `options` to mapa z kluczami tekstowymi (collection_id, graph toggle,
/// parametry chunkingu) wstrzyknięta do flow.meta; musi mieć postać JSON. Wymaga `document.read`. Zwraca markdown
/// rekonstrukcji + liczbę zapisanych chunków ([`IngestInvokeOutput`]).
///
/// To JEDYNA ścieżka wywołania flow-ingestu z surowym dokumentem - `llm_generate`
/// buduje wyłącznie tekstową wiadomość.
#[cfg(not(feature = "client"))]
pub fn ingest_invoke(
    doc_id_blob: &str,
    mime: &str,
    model: &str,
    options: Option<&tentaflow_sdk_spec::Value>,
) -> Result<IngestInvokeOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::IngestInvokeInput {
        doc_id_blob: doc_id_blob.to_string(),
        mime: mime.to_string(),
        model: model.to_string(),
        options: options.cloned(),
    })?;
    let bytes = call_sql_with_one_input(ingest_invoke_v1, &payload)?;
    decode_cbor(&bytes)
}

// =============================================================================
// Document/blob store API wrappers (RAG E1.3) - per-instance file upload store
// =============================================================================

pub use tentaflow_sdk_spec::{
    DocumentDeleteOutput, DocumentGetMeta, DocumentMeta, DocumentPutOutput,
};

/// Rozmiar kawałka uploadu używany przez [`document_put`]. Dobrany pod sufit
/// metadanych CBOR (bajty i tak jadą osobnym ptr/len) i deterministyczną
/// iterację po stronie hosta. Większy plik = więcej wywołań `document_put_v1`.
pub const DOCUMENT_PUT_CHUNK_BYTES: usize = 256 * 1024;

/// Wgrywa kompletny plik do per-instance document store, dzieląc go na kawałki
/// i wołając `document_put_v1` sekwencyjnie. `doc_id = None` → host generuje
/// nowy identyfikator (zwrócony w wyniku); `Some(id)` nadpisuje istniejący.
/// Zwraca finalny [`DocumentPutOutput`] (`finalized = true`, `sha256`, rozmiar).
/// Wymaga `document.write`. Plik > limitu KV 1 MB jest tu legalny - to właśnie
/// powód istnienia tego store'u.
#[cfg(not(feature = "client"))]
pub fn document_put(
    doc_id: Option<&str>,
    mime: &str,
    data: &[u8],
) -> Result<DocumentPutOutput, AbiError> {
    // Pusty plik = jeden pusty kawałek (total_chunks = 1), żeby finalizacja i
    // tak nastąpiła i powstał wpis rejestru.
    let total_chunks = data.len().div_ceil(DOCUMENT_PUT_CHUNK_BYTES).max(1) as u32;
    // doc_id pierwszego kawałka: podany albo pusty (host wygeneruje); kolejne
    // kawałki MUSZĄ użyć już ustalonego id, więc trzymamy go między iteracjami.
    let mut current_id = doc_id.unwrap_or("").to_string();
    let mut last: Option<DocumentPutOutput> = None;
    for chunk_index in 0..total_chunks {
        let start = chunk_index as usize * DOCUMENT_PUT_CHUNK_BYTES;
        let end = (start + DOCUMENT_PUT_CHUNK_BYTES).min(data.len());
        let chunk = &data[start..end];
        let payload = encode_cbor_input(&tentaflow_sdk_spec::DocumentPutInput {
            doc_id: current_id.clone(),
            mime: mime.to_string(),
            chunk_index,
            total_chunks,
        })?;
        let bytes = call_document_put(&payload, chunk)?;
        let out: DocumentPutOutput = decode_cbor(&bytes)?;
        // Po pierwszym kawałku znamy ostateczny doc_id (host mógł go wygenerować).
        current_id = out.doc_id.clone();
        last = Some(out);
    }
    last.ok_or(AbiError::Operation)
}

/// Pobiera kompletny plik z document store, czytając kolejne kawałki przez
/// `document_get_v1` aż do `total_chunks`. Zwraca `(bajty, mime)`. Wymaga
/// `document.read`. Obcy/nieistniejący `doc_id` → `AbiError::NotFound`.
#[cfg(not(feature = "client"))]
pub fn document_get(doc_id: &str) -> Result<(Vec<u8>, String), AbiError> {
    let mut assembled = Vec::new();
    let mut chunk_index: u32 = 0;
    let mime = loop {
        let payload = encode_cbor_input(&tentaflow_sdk_spec::DocumentGetInput {
            doc_id: doc_id.to_string(),
            chunk_index,
        })?;
        let (chunk, meta) = call_document_get(&payload)?;
        assembled.extend_from_slice(&chunk);
        chunk_index += 1;
        if chunk_index >= meta.total_chunks {
            break meta.mime;
        }
    };
    Ok((assembled, mime))
}

/// Kasuje dokument (plik + wpis rejestru) po `doc_id`. Idempotentny -
/// nieistniejący `doc_id` zwraca `removed = false`. Wymaga `document.write`.
#[cfg(not(feature = "client"))]
pub fn document_delete(doc_id: &str) -> Result<DocumentDeleteOutput, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::DocumentDeleteInput {
        doc_id: doc_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(document_delete_v1, &payload)?;
    decode_cbor(&bytes)
}

/// Listuje metadane wszystkich dokumentów tej instancji. Wymaga `document.read`.
#[cfg(not(feature = "client"))]
pub fn document_list() -> Result<Vec<DocumentMeta>, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::DocumentListInput {})?;
    let bytes = call_sql_with_one_input(document_list_v1, &payload)?;
    let out: tentaflow_sdk_spec::DocumentListOutput = decode_cbor(&bytes)?;
    Ok(out.documents)
}

/// Woła `document_put_v1` (metadane CBOR + osobny bufor bajtów kawałka) z retry
/// na za mały bufor wyjścia metadanych.
#[cfg(not(feature = "client"))]
fn call_document_put(meta: &[u8], chunk: &[u8]) -> Result<Vec<u8>, AbiError> {
    let mut cap = INITIAL_CAP;
    let mut attempts: u32 = 0;
    loop {
        attempts += 1;
        let mut buffer = vec![0u8; cap];
        let mut out_len: u32 = 0;
        let rc = unsafe {
            document_put_v1(
                meta.as_ptr() as i32,
                meta.len() as i32,
                chunk.as_ptr() as i32,
                chunk.len() as i32,
                buffer.as_mut_ptr() as i32,
                cap as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc == 0 {
            buffer.truncate(out_len as usize);
            return Ok(buffer);
        }
        if rc == AbiError::OutputBufferTooSmall.as_i32() {
            let required = out_len as usize;
            if attempts > MAX_RETRY_ATTEMPTS || required <= cap {
                return Err(AbiError::OutputBufferTooSmall);
            }
            if required > MAX_OUT_CAP {
                return Err(AbiError::PayloadTooLarge);
            }
            cap = required;
            continue;
        }
        return Err(AbiError::from_i32(rc));
    }
}

/// Woła `document_get_v1`: bajty kawałka lądują w osobnym buforze, metadane w
/// drugim. Gdy bufor bajtów za mały, host zwraca wymagany rozmiar w
/// `meta_out_len_ptr` (retry semantics) i NIE pisze metadanych - realokujemy
/// bufor bajtów i ponawiamy. Zwraca `(bajty_kawałka, metadane)`.
#[cfg(not(feature = "client"))]
fn call_document_get(meta_in: &[u8]) -> Result<(Vec<u8>, DocumentGetMeta), AbiError> {
    let mut blob_cap = DOCUMENT_PUT_CHUNK_BYTES;
    let mut attempts: u32 = 0;
    loop {
        attempts += 1;
        let mut blob_buf = vec![0u8; blob_cap];
        let mut meta_buf = vec![0u8; INITIAL_CAP];
        let mut out_len: u32 = 0;
        let rc = unsafe {
            document_get_v1(
                meta_in.as_ptr() as i32,
                meta_in.len() as i32,
                blob_buf.as_mut_ptr() as i32,
                blob_cap as i32,
                meta_buf.as_mut_ptr() as i32,
                meta_buf.len() as i32,
                &mut out_len as *mut u32 as i32,
            )
        };
        if rc == 0 {
            // Sukces: out_len niesie długość metadanych CBOR. Długość bajtów
            // kawałka czytamy z `chunk_len` w metadanych.
            meta_buf.truncate(out_len as usize);
            let meta: DocumentGetMeta = decode_cbor(&meta_buf)?;
            blob_buf.truncate(meta.chunk_len as usize);
            return Ok((blob_buf, meta));
        }
        if rc == AbiError::OutputBufferTooSmall.as_i32() {
            let required = out_len as usize;
            if attempts > MAX_RETRY_ATTEMPTS || required <= blob_cap {
                return Err(AbiError::OutputBufferTooSmall);
            }
            if required > MAX_OUT_CAP {
                return Err(AbiError::PayloadTooLarge);
            }
            blob_cap = required;
            continue;
        }
        return Err(AbiError::from_i32(rc));
    }
}

// =============================================================================
// Policy / Gate API wrappers (F1c P4) - DPIA / FRIA claim verification
// =============================================================================

/// One signer entry on a verified claim. `role` matches the manifest gate
/// requirement (`dpo`, `supervisor`, ...) and `user` is the admin identity
/// recorded when the claim was issued.
#[derive(Debug, Clone, Deserialize)]
pub struct GateSigner {
    pub role: String,
    pub user: String,
}

/// Result of `gate_check`. `valid=true` means the claim satisfied every
/// requirement of the named gate (validity window, type, scope, signer
/// roles). When `valid=false`, `reason` carries a human-readable denial
/// message from the policy engine.
#[derive(Debug, Clone, Deserialize)]
pub struct GateCheckResult {
    pub valid: bool,
    pub claim_id: String,
    #[serde(default)]
    pub claim_type: String,
    #[serde(default)]
    pub valid_until: String,
    #[serde(default)]
    pub signers: Vec<GateSigner>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Verify a policy claim against the gate id declared in the addon manifest.
/// Requires `policy.read` permission. A `valid=false` result is NOT an
/// AbiError - it is a soft decision the addon can react to. Hard errors
/// (no permission, gate id unknown, malformed payload) return AbiError.
#[cfg(not(feature = "client"))]
pub fn gate_check(gate_id: &str, claim_id: &str) -> Result<GateCheckResult, AbiError> {
    gate_check_scoped(gate_id, claim_id, None)
}

/// Like `gate_check` but with an optional resource scope hint - required
/// when the claim was issued for a specific resource (vector namespace,
/// alias id) and the gate enforces namespace-level narrowing.
#[cfg(not(feature = "client"))]
pub fn gate_check_scoped(
    gate_id: &str,
    claim_id: &str,
    resource_scope: Option<&str>,
) -> Result<GateCheckResult, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::GateCheckInput {
        gate_id: gate_id.to_string(),
        claim_id: claim_id.to_string(),
        resource_scope: resource_scope.map(str::to_string),
    })?;
    let bytes = call_sql_with_one_input(gate_check_v1, &payload)?;
    let out: tentaflow_sdk_spec::GateCheckOutput = decode_cbor(&bytes)?;
    Ok(GateCheckResult {
        valid: out.valid,
        claim_id: out.claim_id,
        claim_type: out.claim_type,
        valid_until: out.valid_until,
        signers: out
            .signers
            .into_iter()
            .map(|s| GateSigner {
                role: s.role,
                user: s.user,
            })
            .collect(),
        reason: out.reason,
    })
}

// =============================================================================
// Wysokopoziomowe wrappery - Flow API (F1c P5)
// =============================================================================

/// Status row returned by `flow_invoke` / `flow_status`. Mirrors the
/// `InvocationStatus` shape produced by the core scheduler; `result` is the
/// completed invocation's `{records: [...]}`.
pub use tentaflow_sdk_spec::{FlowInvocationOutput as FlowInvocation, FlowInvocationStatus};

/// Invoke a manifest-declared flow. `wait_ms == 0` returns immediately with
/// `status = Running`; `wait_ms > 0` awaits the DAG up to 30 s (silently
/// clamped by the host). `input` reaches every operator; `None` is an empty
/// table. TOML has no null, byte string or integer above `i64::MAX`, so the
/// host refuses an input holding one.
#[cfg(not(feature = "client"))]
pub fn flow_invoke(
    flow_id: &str,
    input: Option<tentaflow_sdk_spec::Value>,
    wait_ms: u32,
) -> Result<FlowInvocation, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FlowInvokeInput {
        flow_id: flow_id.to_string(),
        input,
        wait_ms,
    })?;
    let bytes = call_sql_with_one_input(flow_invoke_v1, &payload)?;
    decode_cbor(&bytes)
}

/// Read the authoritative DB row for an invocation. The host filters by
/// the calling addon id, so an invocation owned by a different addon is
/// reported as `AbiError::NotFound`.
#[cfg(not(feature = "client"))]
pub fn flow_status(invocation_id: &str) -> Result<FlowInvocation, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FlowInvocationIdInput {
        invocation_id: invocation_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(flow_status_v1, &payload)?;
    decode_cbor(&bytes)
}

/// Request cooperative cancellation of a running invocation. Idempotent:
/// cancelling a finished invocation returns `cancelled = true` as long as
/// the invocation belongs to the calling addon.
#[cfg(not(feature = "client"))]
pub fn flow_cancel(invocation_id: &str) -> Result<bool, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::FlowInvocationIdInput {
        invocation_id: invocation_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(flow_cancel_v1, &payload)?;
    let out: tentaflow_sdk_spec::FlowCancelOutput = decode_cbor(&bytes)?;
    Ok(out.cancelled)
}

// =============================================================================
// Services catalog wrappers (F2 P2.a) - read-only mesh service inspection
// =============================================================================

/// One row from `service_list`. `service_id` is the cross-node stable id
/// `<node>:<local_id>`; `service_local_id` carries the numeric id that the
/// router APIs expect when addressing the service directly.
#[derive(Debug, Clone)]
pub struct ServiceInfo {
    pub service_id: String,
    pub service_local_id: i64,
    pub display_name: String,
    pub kind: tentaflow_sdk_spec::ServiceKind,
    pub status: tentaflow_sdk_spec::ServiceStatus,
    pub node_id: String,
    pub endpoint: Option<String>,
    pub capabilities: Vec<String>,
}

/// Filtered view of every service visible in the mesh (local node + every
/// reachable peer). Pass `None` for any filter to include everything.
/// Requires the `service.read` permission.
#[cfg(not(feature = "client"))]
pub fn service_list(
    kind: Option<tentaflow_sdk_spec::ServiceKind>,
    status: Option<tentaflow_sdk_spec::ServiceStatus>,
    node_id: Option<&str>,
) -> Result<Vec<ServiceInfo>, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::ServiceListInput {
        kind,
        status,
        node_id: node_id.map(str::to_string),
    })?;
    let bytes = call_sql_with_one_input(service_list_v1, &payload)?;
    let resp: tentaflow_sdk_spec::ServiceListOutput = decode_cbor(&bytes)?;
    Ok(resp
        .services
        .into_iter()
        .map(|s| ServiceInfo {
            service_id: s.service_id,
            service_local_id: s.service_local_id,
            display_name: s.display_name,
            kind: s.kind,
            status: s.status,
            node_id: s.node_id,
            endpoint: s.endpoint,
            capabilities: s.capabilities,
        })
        .collect())
}

/// Live hardware snapshot for one node. Local node only today - passing an
/// unknown / remote `node_id` returns `AbiError::NotFound`. Requires the
/// `service.read` permission.
#[derive(Debug, Clone, Deserialize)]
pub struct NodeResources {
    pub node_id: String,
    pub cpu_cores: u32,
    pub cpu_load_pct: f64,
    pub ram_total_mb: u64,
    pub ram_used_mb: u64,
    #[serde(default)]
    pub gpu: Option<NodeGpu>,
    pub gpu_count: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NodeGpu {
    pub name: String,
    pub vram_total_mb: u64,
    pub vram_used_mb: u64,
    pub utilization_pct: f64,
}

#[cfg(not(feature = "client"))]
pub fn node_resources_get(node_id: &str) -> Result<NodeResources, AbiError> {
    let payload = encode_cbor_input(&tentaflow_sdk_spec::NodeResourcesInput {
        node_id: node_id.to_string(),
    })?;
    let bytes = call_sql_with_one_input(node_resources_get_v1, &payload)?;
    let out: tentaflow_sdk_spec::NodeResourcesOut = decode_cbor(&bytes)?;
    Ok(NodeResources {
        node_id: out.node_id,
        cpu_cores: out.cpu_cores,
        cpu_load_pct: out.cpu_load_pct,
        ram_total_mb: out.ram_total_mb,
        ram_used_mb: out.ram_used_mb,
        gpu: out.gpu.map(|g| NodeGpu {
            name: g.name,
            vram_total_mb: g.vram_total_mb,
            vram_used_mb: g.vram_used_mb,
            utilization_pct: g.utilization_pct,
        }),
        gpu_count: out.gpu_count,
    })
}

// =============================================================================
// Alokator pamieci WASM - eksportowany dla hosta
// =============================================================================

/// The wire revision this SDK speaks, as the custom section the server reads
/// before it admits a module. It sits next to `alloc` on purpose: the linker
/// takes from a library only the object files something needs, and the exported
/// `alloc` makes it take this one.
#[cfg(all(target_arch = "wasm32", not(feature = "client")))]
#[used]
#[link_section = "tentaflow.wire_rev"]
static WIRE_REV: [u8; 4] = (tentaflow_sdk_spec::ADDON_WIRE_REV as u32).to_le_bytes();

/// Alokuje bufor w pamieci guest WASM.
/// Eksportowane jako funkcja WASM "alloc" dla hosta. The client build has
/// `tentaflow_client_alloc` / `tentaflow_client_free` instead.
#[cfg(not(feature = "client"))]
#[no_mangle]
pub extern "C" fn alloc(size: i32) -> i32 {
    let layout =
        std::alloc::Layout::from_size_align(size as usize, 1).expect("Niepoprawny layout alokacji");
    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        return 0;
    }
    ptr as i32
}

/// Zwalnia bufor w pamieci guest WASM.
/// Eksportowane jako funkcja WASM "dealloc" dla hosta.
#[cfg(not(feature = "client"))]
#[no_mangle]
pub extern "C" fn dealloc(ptr: i32, size: i32) {
    if ptr == 0 || size <= 0 {
        return;
    }
    let layout = std::alloc::Layout::from_size_align(size as usize, 1)
        .expect("Niepoprawny layout dealokacji");
    unsafe {
        std::alloc::dealloc(ptr as *mut u8, layout);
    }
}

#[cfg(test)]
mod state_wrapper_tests {
    use super::*;

    // The state wrappers must never erase a host error into None/false/empty.
    // The error path is the pure `From<AbiError> for StateError` mapping the
    // wrappers apply, so we assert that mapping precisely here.
    #[test]
    fn abi_error_maps_to_state_error() {
        assert_eq!(
            StateError::from(AbiError::Permission),
            StateError::Permission
        );
        assert_eq!(
            StateError::from(AbiError::PayloadTooLarge),
            StateError::ValueTooLarge
        );
        assert_eq!(
            StateError::from(AbiError::QuotaExceeded),
            StateError::QuotaExceeded
        );
        // Any other code is carried through as Other(..) - never swallowed.
        assert_eq!(
            StateError::from(AbiError::Operation),
            StateError::Other(AbiError::Operation)
        );
    }

    // state_get returns Ok(None) for NotFound but Err for a real failure: the
    // NotFound code is the only one mapped to a successful "absent" result.
    #[test]
    fn not_found_is_absent_not_error() {
        // NotFound must not become an Err (it is a normal absent outcome).
        assert_eq!(AbiError::from_i32(2), AbiError::NotFound);
        // Permission must map to an Err variant, never to absent.
        assert_eq!(
            StateError::from(AbiError::NotFound),
            StateError::Other(AbiError::NotFound)
        );
        assert_ne!(
            StateError::from(AbiError::Permission),
            StateError::Other(AbiError::NotFound)
        );
    }

    #[test]
    fn state_list_output_cap_matches_host_ceiling() {
        // The list output cap must be >= the host's 8 MiB ServiceCall ceiling so
        // a host-legal response is never silently dropped as over-cap.
        assert!(MAX_OUT_CAP_STATE_LIST >= 8 * 1024 * 1024);
        assert!(MAX_OUT_CAP_STATE_LIST > MAX_OUT_CAP);
    }

    #[test]
    fn tier_from_wire_roundtrip() {
        assert_eq!(
            StateTier::from_wire(StateTier::Durable.to_wire()),
            StateTier::Durable
        );
        assert_eq!(
            StateTier::from_wire(StateTier::Ephemeral.to_wire()),
            StateTier::Ephemeral
        );
    }
}

#[cfg(test)]
mod host_completion_tests {
    use super::*;

    #[test]
    fn only_the_host_marker_makes_a_completion() {
        let host = serde_json::json!({"text": "a", "__host_completion": true});
        assert!(is_host_completion(&host));
        for not_host in [
            serde_json::json!({"text": "a"}),
            serde_json::json!({"__host_completion": "true"}),
            serde_json::json!({"__host_completion": false}),
            serde_json::json!([true]),
        ] {
            assert!(!is_host_completion(&not_host), "{not_host}");
        }
    }
}

#[cfg(test)]
mod flow_block_tests {
    use super::answer_flow_block;
    use serde_json::{json, Value};

    #[test]
    fn a_flow_block_answers_with_the_envelope_it_was_given() {
        let envelope =
            |payload: Value| json!({ "schema_version": 1, "payload": payload, "meta": {} });
        for (payload, message) in [
            (
                json!({ "kind": "json", "data": { "nip": "1" } }),
                json!({ "nip": "1" }),
            ),
            (
                json!({ "kind": "text", "data": "1" }),
                json!({ "text": "1" }),
            ),
            (json!({ "kind": "empty" }), json!({})),
        ] {
            assert_eq!(
                answer_flow_block(envelope(payload), |message| json!({ "got": message })),
                envelope(json!({ "kind": "json", "data": { "got": message } }))
            );
        }
        let refusal = json!({ "ok": false, "error": "no NIP" });
        assert_eq!(
            answer_flow_block(envelope(json!({ "kind": "empty" })), |_| refusal.clone()),
            refusal
        );
    }
}

#[cfg(test)]
mod memory_helper_tests {
    use super::{write_response_raw, ABI_OUTPUT_BUFFER_TOO_SMALL};

    /// A reply that does not fit must answer code 3 AND report the required
    /// length (u32 LE) at out_len_ptr - the contract the host retry depends on.
    #[test]
    fn an_oversized_reply_reports_its_required_length() {
        let mut buf = [0u8; 64];
        let mut len_slot = [0u8; 4];
        let long = vec![b'x'; 200];
        let rc = write_response_raw(buf.as_mut_ptr(), buf.len(), len_slot.as_mut_ptr(), &long);
        assert_eq!(rc, ABI_OUTPUT_BUFFER_TOO_SMALL);
        assert_eq!(u32::from_le_bytes(len_slot), 200);
    }
}
