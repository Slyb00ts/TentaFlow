// =============================================================================
// Plik: addon/host_functions/mod.rs
// Opis: Rejestracja host functions w Wasmtime Linker - definiuje API dostepne
//       dla addonow WASM. Kazda host function sprawdza uprawnienia, loguje
//       do audit trail i operuje na liniowej pamieci WASM.
// =============================================================================

pub mod abi_helpers;
pub mod aliases;
pub mod background;
pub mod bus;
#[cfg(feature = "camera")]
pub mod camera;
#[cfg(feature = "camera")]
pub mod camera_metadata;
pub mod cbor_io;
pub mod collab;
pub mod config;
pub mod directory;
pub mod doc_parse;
pub mod document;
pub mod events;
pub mod files;
pub mod flow;
pub mod gate;
pub mod http;
pub mod image;
pub mod ingest_invoke;
pub mod jobs;
pub mod lidar;
pub mod llm;
pub mod log;
pub mod network;
pub mod oauth;
#[cfg(feature = "camera")]
pub mod process_records;
pub mod recording;
pub mod robot;
pub mod secrets;
pub mod sensors;
pub mod service;
pub mod services;
pub mod sql;
pub mod state;
pub mod storage;
#[cfg(feature = "camera")]
pub mod streaming;
pub mod stt;
pub mod sync_acl;
pub mod ui;
pub mod user;
pub mod vector;
pub mod web_research;
pub mod webrtc;

use anyhow::Result;

use super::errors::AbiError;
use super::runtime::{AsContext, AsContextMut, WasmCaller, WasmLinker, WasmMemory};
use super::AddonState;

// =============================================================================
// Kody bledow ABI (zwracane przez host functions)
// =============================================================================

/// Sukces
pub const ABI_OK: i32 = 0;
/// Brak uprawnien
pub const ABI_ERR_PERMISSION: i32 = -1;
/// Blad operacji
pub const ABI_ERR_OPERATION: i32 = -2;
/// Timeout
pub const ABI_ERR_TIMEOUT: i32 = -3;
/// Rate limit exceeded
pub const ABI_ERR_RATE_LIMIT: i32 = -4;
/// Zasob nie znaleziony
pub const ABI_ERR_NOT_FOUND: i32 = -5;
/// Bufor za maly - wartosc zwrotna to wymagany rozmiar
pub const ABI_ERR_BUFFER_TOO_SMALL: i32 = -6;

// =============================================================================
// Rejestracja host functions
// =============================================================================

/// Rejestruje wszystkie host functions w Wasmtime Linker.
/// Kazda funkcja jest dostepna dla addonu pod namespace "tentaflow".
pub fn register_host_functions(linker: &mut WasmLinker<AddonState>) -> Result<()> {
    // --- LLM API ---
    linker
        .func_wrap("tentaflow", "llm_generate", llm::llm_generate)
        .map_err(|e| anyhow::anyhow!("Rejestracja llm_generate: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "llm_generate_stream_start",
            llm::llm_generate_stream_start,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja llm_generate_stream_start: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "llm_generate_stream_next",
            llm::llm_generate_stream_next,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja llm_generate_stream_next: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "llm_generate_stream_cancel",
            llm::llm_generate_stream_cancel,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja llm_generate_stream_cancel: {e}"))?;

    // --- STT API ---
    linker
        .func_wrap("tentaflow", "stt_transcribe_v1", stt::stt_transcribe_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja stt_transcribe_v1: {e}"))?;

    // --- Storage API ---
    linker
        .func_wrap("tentaflow", "storage_get", storage::storage_get)
        .map_err(|e| anyhow::anyhow!("Rejestracja storage_get: {e}"))?;

    linker
        .func_wrap("tentaflow", "storage_set", storage::storage_set)
        .map_err(|e| anyhow::anyhow!("Rejestracja storage_set: {e}"))?;

    linker
        .func_wrap("tentaflow", "storage_delete", storage::storage_delete)
        .map_err(|e| anyhow::anyhow!("Rejestracja storage_delete: {e}"))?;

    linker
        .func_wrap("tentaflow", "storage_list", storage::storage_list)
        .map_err(|e| anyhow::anyhow!("Rejestracja storage_list: {e}"))?;

    // --- Config API (read own install-time connection params) ---
    linker
        .func_wrap("tentaflow", "config_get_v1", config::config_get_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja config_get_v1: {e}"))?;

    // --- Shared state API (A3 - host-side AddonStateStore, per-addon scope) ---
    linker
        .func_wrap("tentaflow", "state_get_v1", state::state_get_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja state_get_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "state_set_v1", state::state_set_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja state_set_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "state_delete_v1", state::state_delete_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja state_delete_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "state_list_v1", state::state_list_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja state_list_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "sync_acl_upsert_v1",
            sync_acl::sync_acl_upsert_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja sync_acl_upsert_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "sync_acl_delete_v1",
            sync_acl::sync_acl_delete_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja sync_acl_delete_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "sync_share_grant_v1",
            sync_acl::sync_share_grant_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja sync_share_grant_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "sync_share_revoke_v1",
            sync_acl::sync_share_revoke_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja sync_share_revoke_v1: {e}"))?;

    // --- HTTP API ---
    linker
        .func_wrap("tentaflow", "http_request", http::http_request)
        .map_err(|e| anyhow::anyhow!("Rejestracja http_request: {e}"))?;
    linker
        .func_wrap("tentaflow", "http_raw_v1", http::http_raw_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja http_raw_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "web_research_v1",
            web_research::web_research_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja web_research_v1: {e}"))?;

    // --- Event API ---
    linker
        .func_wrap("tentaflow", "event_subscribe", events::event_subscribe)
        .map_err(|e| anyhow::anyhow!("Rejestracja event_subscribe: {e}"))?;

    linker
        .func_wrap("tentaflow", "event_publish", events::event_publish)
        .map_err(|e| anyhow::anyhow!("Rejestracja event_publish: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "tool_run_in_background_v1",
            background::tool_run_in_background_v1,
        )
        .map_err(|e| anyhow::anyhow!("register tool_run_in_background_v1: {e}"))?;

    // --- User-scoped background jobs ---
    linker
        .func_wrap("tentaflow", "job_start_v1", jobs::job_start_v1)
        .map_err(|e| anyhow::anyhow!("register job_start_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "job_cancel_v1", jobs::job_cancel_v1)
        .map_err(|e| anyhow::anyhow!("register job_cancel_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "job_state_v1", jobs::job_state_v1)
        .map_err(|e| anyhow::anyhow!("register job_state_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "knowledge_view_v1",
            super::knowledge::view::knowledge_view_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_view_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_set_graph_v1",
            super::knowledge::knowledge_set_graph_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_set_graph_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_status_v1",
            super::knowledge::knowledge_status_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_status_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "projects_for_user_v1",
            super::knowledge::projects_for_user_v1,
        )
        .map_err(|e| anyhow::anyhow!("register projects_for_user_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_search_ids_v1",
            super::knowledge::knowledge_search_ids_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_search_ids_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_project_readers_v1",
            super::knowledge::knowledge_project_readers_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_project_readers_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_share_grant_v1",
            super::knowledge::knowledge_share_grant_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_share_grant_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_audit_v1",
            super::knowledge::knowledge_audit_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_audit_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_share_apply_v1",
            super::knowledge::knowledge_share_apply_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_share_apply_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "knowledge_changed_v1",
            super::knowledge::knowledge_changed_v1,
        )
        .map_err(|e| anyhow::anyhow!("register knowledge_changed_v1: {e}"))?;

    // --- Collaborative documents ([[collab_store]]) ---
    linker
        .func_wrap("tentaflow", "collab_open_v1", collab::collab_open_v1)
        .map_err(|e| anyhow::anyhow!("register collab_open_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "collab_apply_v1", collab::collab_apply_v1)
        .map_err(|e| anyhow::anyhow!("register collab_apply_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "collab_revoke_v1", collab::collab_revoke_v1)
        .map_err(|e| anyhow::anyhow!("register collab_revoke_v1: {e}"))?;

    // --- Addon files ([[file_store]]) ---
    linker
        .func_wrap("tentaflow", "file_archive_v1", files::file_archive_v1)
        .map_err(|e| anyhow::anyhow!("register file_archive_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "file_put_v1", files::file_put_v1)
        .map_err(|e| anyhow::anyhow!("register file_put_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "file_commit_v1", files::file_commit_v1)
        .map_err(|e| anyhow::anyhow!("register file_commit_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "file_read_v1", files::file_read_v1)
        .map_err(|e| anyhow::anyhow!("register file_read_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "file_stat_v1", files::file_stat_v1)
        .map_err(|e| anyhow::anyhow!("register file_stat_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "file_grant_v1", files::file_grant_v1)
        .map_err(|e| anyhow::anyhow!("register file_grant_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "file_delete_v1", files::file_delete_v1)
        .map_err(|e| anyhow::anyhow!("register file_delete_v1: {e}"))?;

    // --- UI API ---
    linker
        .func_wrap(
            "tentaflow",
            "ui_collection_cursor",
            ui::ui_collection_cursor,
        )
        .map_err(|e| anyhow::anyhow!("register ui_collection_cursor: {e}"))?;
    linker
        .func_wrap("tentaflow", "call_context_v1", ui::call_context_v1)
        .map_err(|e| anyhow::anyhow!("register call_context_v1: {e}"))?;

    linker
        .func_wrap("tentaflow", "ui_render_cbor", ui::ui_render_cbor)
        .map_err(|e| anyhow::anyhow!("Rejestracja ui_render_cbor: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "ui_render_cbor_to_v1",
            ui::ui_render_cbor_to_v1,
        )
        .map_err(|e| anyhow::anyhow!("register ui_render_cbor_to_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "ui_stream_bind_llm_v1",
            ui::ui_stream_bind_llm_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja ui_stream_bind_llm_v1: {e}"))?;

    linker
        .func_wrap("tentaflow", "ui_stream_cancel_v1", ui::ui_stream_cancel_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja ui_stream_cancel_v1: {e}"))?;

    linker
        .func_wrap("tentaflow", "ui_notify", ui::ui_notify)
        .map_err(|e| anyhow::anyhow!("Rejestracja ui_notify: {e}"))?;

    // --- User API ---
    linker
        .func_wrap("tentaflow", "user_get_current", user::user_get_current)
        .map_err(|e| anyhow::anyhow!("Rejestracja user_get_current: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "user_check_permission",
            user::user_check_permission,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja user_check_permission: {e}"))?;

    // --- Directory API (read-only org users/groups/roles for sharing UIs) ---
    linker
        .func_wrap(
            "tentaflow",
            "directory_users_v1",
            directory::directory_users_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja directory_users_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "directory_user_v1",
            directory::directory_user_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja directory_user_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "directory_groups_v1",
            directory::directory_groups_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja directory_groups_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "directory_roles_v1",
            directory::directory_roles_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja directory_roles_v1: {e}"))?;

    linker
        .func_wrap("tentaflow", "directory_org_v1", directory::directory_org_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja directory_org_v1: {e}"))?;

    // --- Records of the addon's own process forms ---
    linker
        .func_wrap(
            "tentaflow",
            "process_record_put_v1",
            process_records::process_record_put_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja process_record_put_v1: {e}"))?;

    linker
        .func_wrap(
            "tentaflow",
            "process_record_get_v1",
            process_records::process_record_get_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja process_record_get_v1: {e}"))?;

    // --- Secrets API ---
    linker
        .func_wrap("tentaflow", "secret_get", secrets::secret_get)
        .map_err(|e| anyhow::anyhow!("Rejestracja secret_get: {e}"))?;

    linker
        .func_wrap("tentaflow", "secret_set", secrets::secret_set)
        .map_err(|e| anyhow::anyhow!("Rejestracja secret_set: {e}"))?;

    // --- Log API ---
    linker
        .func_wrap("tentaflow", "log_info", log::log_info)
        .map_err(|e| anyhow::anyhow!("Rejestracja log_info: {e}"))?;

    linker
        .func_wrap("tentaflow", "log_warn", log::log_warn)
        .map_err(|e| anyhow::anyhow!("Rejestracja log_warn: {e}"))?;

    linker
        .func_wrap("tentaflow", "log_error", log::log_error)
        .map_err(|e| anyhow::anyhow!("Rejestracja log_error: {e}"))?;

    // --- Tool API ---
    linker
        .func_wrap("tentaflow", "tool_register", tool_register)
        .map_err(|e| anyhow::anyhow!("Rejestracja tool_register: {e}"))?;

    // --- Image API (resize RGB24 - SIMD downscale dla addonow vision) ---
    linker
        .func_wrap(
            "tentaflow",
            "image_resize_rgb_v1",
            image::image_resize_rgb_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja image_resize_rgb_v1: {e}"))?;

    // --- Network API (proxy TCP/UDP) ---
    linker
        .func_wrap("tentaflow", "net_connect", network::host_net_connect)
        .map_err(|e| anyhow::anyhow!("Rejestracja net_connect: {e}"))?;

    linker
        .func_wrap("tentaflow", "net_send", network::host_net_send)
        .map_err(|e| anyhow::anyhow!("Rejestracja net_send: {e}"))?;

    linker
        .func_wrap("tentaflow", "net_recv", network::host_net_recv)
        .map_err(|e| anyhow::anyhow!("Rejestracja net_recv: {e}"))?;

    linker
        .func_wrap("tentaflow", "net_close", network::host_net_close)
        .map_err(|e| anyhow::anyhow!("Rejestracja net_close: {e}"))?;

    // --- Service API (QUIC proxy do zarejestrowanych serwisow) ---
    linker
        .func_wrap("tentaflow", "service_request", service::service_request)
        .map_err(|e| anyhow::anyhow!("Rejestracja service_request: {e}"))?;

    // --- Services catalog read-only (F2 P2.a - M16 v2 dropdown + node res) ---
    linker
        .func_wrap("tentaflow", "service_list_v1", services::service_list_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja service_list_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "node_resources_get_v1",
            services::node_resources_get_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja node_resources_get_v1: {e}"))?;

    // --- OAuth API ---
    linker
        .func_wrap("tentaflow", "oauth_get_token", oauth::oauth_get_token)
        .map_err(|e| anyhow::anyhow!("Rejestracja oauth_get_token: {e}"))?;

    // --- SQL API (F1a M1.W4 - per-addon SQLite z migracjami) ---
    linker
        .func_wrap("tentaflow", "sql_exec_v1", sql::sql_exec_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja sql_exec_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "sql_query_v1", sql::sql_query_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja sql_query_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "sql_query_one_v1", sql::sql_query_one_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja sql_query_one_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "sql_transaction_v1", sql::sql_transaction_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja sql_transaction_v1: {e}"))?;

    // --- Policy/Gate API (F1c P4 - DPIA/FRIA claim engine) ---
    linker
        .func_wrap("tentaflow", "gate_check_v1", gate::gate_check_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja gate_check_v1: {e}"))?;

    // --- Flow API (F1c P5 - DAG flow runtime: invoke/status/cancel) ---
    linker
        .func_wrap("tentaflow", "flow_invoke_v1", flow::flow_invoke_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja flow_invoke_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "flow_status_v1", flow::flow_status_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja flow_status_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "flow_cancel_v1", flow::flow_cancel_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja flow_cancel_v1: {e}"))?;

    // --- Vector API (F1c P3 - embedded usearch HNSW + mmap) ---
    {
        linker
            .func_wrap("tentaflow", "vector_upsert_v1", vector::vector_upsert_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja vector_upsert_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "vector_search_v1", vector::vector_search_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja vector_search_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "vector_hybrid_search_v1",
                vector::vector_hybrid_search_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja vector_hybrid_search_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "vector_delete_v1", vector::vector_delete_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja vector_delete_v1: {e}"))?;
    }

    // --- Document parse API (RAG E1.2 - vision OBRAZ → markdown + bloki) ---
    linker
        .func_wrap("tentaflow", "doc_parse_v1", doc_parse::doc_parse_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja doc_parse_v1: {e}"))?;

    // --- Ingest-as-flow API (RAG Partia 3 - binarny dokument → flow rag:ingest) ---
    linker
        .func_wrap(
            "tentaflow",
            "ingest_invoke_v1",
            ingest_invoke::ingest_invoke_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja ingest_invoke_v1: {e}"))?;

    // --- Document/blob store API (RAG E1.3 - per-instancja upload pliku) ---
    linker
        .func_wrap("tentaflow", "document_put_v1", document::document_put_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja document_put_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "document_get_v1", document::document_get_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja document_get_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "document_delete_v1",
            document::document_delete_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja document_delete_v1: {e}"))?;
    linker
        .func_wrap("tentaflow", "document_list_v1", document::document_list_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja document_list_v1: {e}"))?;

    // --- Alias API (F1a M1.W5 - readonly: alias_get / alias_list_owned) ---
    linker
        .func_wrap("tentaflow", "alias_get_v1", aliases::alias_get_v1)
        .map_err(|e| anyhow::anyhow!("Rejestracja alias_get_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "alias_list_owned_v1",
            aliases::alias_list_owned_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja alias_list_owned_v1: {e}"))?;
    linker
        .func_wrap(
            "tentaflow",
            "alias_list_available_v1",
            aliases::alias_list_available_v1,
        )
        .map_err(|e| anyhow::anyhow!("Rejestracja alias_list_available_v1: {e}"))?;

    // --- Camera API (F1a M1.W6 - TentaVision camera ingest) ---
    #[cfg(feature = "camera")]
    {
        linker
            .func_wrap("tentaflow", "camera_add_v1", camera::camera_add_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_add_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_register_pushed_v1",
                camera::camera_register_pushed_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_register_pushed_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_list_v1", camera::camera_list_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_list_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_local_devices_v1",
                camera::camera_local_devices_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_local_devices_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_get_v1", camera::camera_get_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_get_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_zones_get_v1",
                camera::camera_zones_get_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_zones_get_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_zones_set_v1",
                camera::camera_zones_set_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_zones_set_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_update_v1", camera::camera_update_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_update_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_analysis_flows_list_v1",
                camera::camera_analysis_flows_list_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_analysis_flows_list_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_cv_pipelines_list_v1",
                camera::camera_cv_pipelines_list_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_cv_pipelines_list_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_cv_pipeline_get_v1",
                camera::camera_cv_pipeline_get_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_cv_pipeline_get_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_cv_pipeline_save_v1",
                camera::camera_cv_pipeline_save_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_cv_pipeline_save_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_cv_pipeline_delete_v1",
                camera::camera_cv_pipeline_delete_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_cv_pipeline_delete_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_list_accessible_v1",
                camera::camera_list_accessible_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_list_accessible_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_grant_v1", camera::camera_grant_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_grant_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_revoke_v1", camera::camera_revoke_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_revoke_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_grants_list_v1",
                camera::camera_grants_list_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_grants_list_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_remove_v1", camera::camera_remove_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_remove_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_snapshot_v1",
                camera::camera_snapshot_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_snapshot_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "camera_health_v1", camera::camera_health_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_health_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_discover_v1",
                camera::camera_discover_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_discover_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_test_connection_v1",
                camera::camera_test_connection_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_test_connection_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_credentials_rotate_v1",
                camera::camera_credentials_rotate_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_credentials_rotate_v1: {e}"))?;

        // --- Streaming API (F1a M1.W7 - TentaVision frame bus + PickupToken) ---
        linker
            .func_wrap(
                "tentaflow",
                "stream_subscribe_v1",
                streaming::stream_subscribe_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja stream_subscribe_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "stream_next_v1", streaming::stream_next_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja stream_next_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "stream_close_v1", streaming::stream_close_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja stream_close_v1: {e}"))?;

        // --- Bus API (M3b - TentaBus addon host functions, PLAN §6.4) ---
        linker
            .func_wrap("tentaflow", "bus_publish_v1", bus::bus_publish_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja bus_publish_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "bus_consume_open_v1", bus::bus_consume_open_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja bus_consume_open_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "bus_consume_next_v1", bus::bus_consume_next_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja bus_consume_next_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "bus_consume_commit_v1",
                bus::bus_consume_commit_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja bus_consume_commit_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "bus_consume_close_v1",
                bus::bus_consume_close_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja bus_consume_close_v1: {e}"))?;

        // --- Recording API (F1a M1.W8 - TentaVision recording manager + frame_url) ---
        linker
            .func_wrap(
                "tentaflow",
                "recording_save_snapshot_v1",
                recording::recording_save_snapshot_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_save_snapshot_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "recording_save_segment_v1",
                recording::recording_save_segment_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_save_segment_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "recording_get_url_v1",
                recording::recording_get_url_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_get_url_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "recording_get_stream_v1",
                recording::recording_get_stream_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_get_stream_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "recording_purge_v1",
                recording::recording_purge_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_purge_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "recording_stats_v1",
                recording::recording_stats_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_stats_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "recording_list_v1",
                recording::recording_list_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja recording_list_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "frame_url_v1", recording::frame_url_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja frame_url_v1: {e}"))?;

        // --- ONVIF analytics metadata (F2 P6.b) ---
        linker
            .func_wrap(
                "tentaflow",
                "camera_metadata_subscribe_v1",
                camera_metadata::camera_metadata_subscribe_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_metadata_subscribe_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_metadata_unsubscribe_v1",
                camera_metadata::camera_metadata_unsubscribe_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_metadata_unsubscribe_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "camera_metadata_poll_v1",
                camera_metadata::camera_metadata_poll_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja camera_metadata_poll_v1: {e}"))?;
    }

    // --- Generic WebRTC channel API (robot/device transport; dumb pipe) ---
    {
        linker
            .func_wrap("tentaflow", "webrtc_connect_v1", webrtc::webrtc_connect_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_connect_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "webrtc_set_answer_v1",
                webrtc::webrtc_set_answer_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_set_answer_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "webrtc_state_v1", webrtc::webrtc_state_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_state_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "webrtc_send_v1", webrtc::webrtc_send_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_send_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "webrtc_drain_v1", webrtc::webrtc_drain_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_drain_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "webrtc_close_v1", webrtc::webrtc_close_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_close_v1: {e}"))?;
        // Backed-camera registration bridges webrtc + camera; needs both.
        #[cfg(feature = "camera")]
        linker
            .func_wrap(
                "tentaflow",
                "webrtc_register_camera_v1",
                camera::camera_register_backed_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja webrtc_register_camera_v1: {e}"))?;
    }

    // --- Cross-node robot control (route an action to the owning node) ---
    {
        linker
            .func_wrap("tentaflow", "robot_dispatch_v1", robot::robot_dispatch_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja robot_dispatch_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "lidar_publish_v1", lidar::lidar_publish_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja lidar_publish_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "robot_pose_publish_v1",
                sensors::robot_pose_publish_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja robot_pose_publish_v1: {e}"))?;
    }

    // --- Positioning sensors (device addon → per-device fusion engine) ---
    {
        linker
            .func_wrap("tentaflow", "imu_publish_v1", sensors::imu_publish_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja imu_publish_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "gnss_publish_v1", sensors::gnss_publish_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja gnss_publish_v1: {e}"))?;
        linker
            .func_wrap("tentaflow", "baro_publish_v1", sensors::baro_publish_v1)
            .map_err(|e| anyhow::anyhow!("Rejestracja baro_publish_v1: {e}"))?;
        linker
            .func_wrap(
                "tentaflow",
                "mobile_sensor_drain_v1",
                sensors::mobile_sensor_drain_v1,
            )
            .map_err(|e| anyhow::anyhow!("Rejestracja mobile_sensor_drain_v1: {e}"))?;
    }

    Ok(())
}

// =============================================================================
// Pomocnicze funkcje do operacji na pamieci WASM
// =============================================================================

/// Odczytuje slice bajtow z pamieci guest WASM
pub fn read_guest_bytes<'a>(
    memory: &'a WasmMemory,
    store: &'a impl AsContext,
    ptr: i32,
    len: i32,
) -> Option<&'a [u8]> {
    if ptr < 0 || len < 0 {
        return None;
    }
    let start = ptr as usize;
    // checked_add chroni przed wrap-around na 32-bit hostach (ARMv7 mobile).
    let end = match start.checked_add(len as usize) {
        Some(e) => e,
        None => return None,
    };
    let data = memory.data(store);
    if end > data.len() {
        return None;
    }
    Some(&data[start..end])
}

/// Odczytuje string UTF-8 z pamieci guest WASM
pub fn read_guest_string<'a>(
    memory: &'a WasmMemory,
    store: &'a impl AsContext,
    ptr: i32,
    len: i32,
) -> Option<&'a str> {
    let bytes = read_guest_bytes(memory, store, ptr, len)?;
    std::str::from_utf8(bytes).ok()
}

/// Zapisuje bajty do pamieci guest WASM, zwraca ilosc zapisanych bajtow
pub fn write_guest_bytes(
    memory: &WasmMemory,
    store: &mut impl AsContextMut,
    ptr: i32,
    max_len: i32,
    data: &[u8],
) -> i32 {
    if ptr < 0 || max_len < 0 {
        return ABI_ERR_OPERATION;
    }
    let start = ptr as usize;
    let write_len = data.len().min(max_len as usize);
    let end = start + write_len;
    let mem = memory.data_mut(store);
    if end > mem.len() {
        return ABI_ERR_OPERATION;
    }
    mem[start..end].copy_from_slice(&data[..write_len]);
    write_len as i32
}

/// Zapisuje bajty do bufora guest i dlugosc do out_len_ptr.
/// Zwraca ABI_OK jesli sukces, ABI_ERR_BUFFER_TOO_SMALL jesli bufor za maly.
pub fn write_guest_output(
    memory: &WasmMemory,
    store: &mut impl AsContextMut,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
    data: &[u8],
) -> i32 {
    if data.len() > out_cap as usize {
        // Zapisz wymagany rozmiar w out_len_ptr
        let required = (data.len() as i32).to_le_bytes();
        let mem = memory.data_mut(store);
        if (out_len_ptr as usize + 4) <= mem.len() {
            mem[out_len_ptr as usize..out_len_ptr as usize + 4].copy_from_slice(&required);
        }
        return data.len() as i32; // Zwroc wymagany rozmiar (addon realokuje)
    }

    let written = write_guest_bytes(memory, store, out_ptr, out_cap, data);
    if written < 0 {
        return written;
    }

    // Zapisz faktyczna dlugosc
    let len_bytes = written.to_le_bytes();
    let mem = memory.data_mut(store);
    if (out_len_ptr as usize + 4) <= mem.len() {
        mem[out_len_ptr as usize..out_len_ptr as usize + 4].copy_from_slice(&len_bytes);
    }

    ABI_OK
}

/// Pobiera obiekt memory z instancji WASM przez Caller
pub fn get_memory(caller: &mut WasmCaller<'_, AddonState>) -> Option<WasmMemory> {
    caller.get_export("memory")?.into_memory()
}

/// Loguje operacje do audit log w DB (backward-compat - deleguje do
/// `audit_log_with_risk` z RiskClass::Unclassified). Uzywane przez host
/// functions sprzed F1a (storage, http, llm, ui, events, secrets, ...).
pub fn audit_log(
    state: &AddonState,
    action: &str,
    resource_type: Option<&str>,
    resource_id: Option<&str>,
    result: &str,
    error_message: Option<&str>,
) {
    audit_log_with_risk(
        state,
        action,
        resource_type,
        resource_id,
        crate::audit::RiskClass::Unclassified,
        None,
        None,
        result,
        error_message,
    );
}

/// Loguje operacje do audit log z pelnym kontekstem F1a:
/// - `risk_class` - klasyfikacja RODO wpisu (A/B/C/unclassified).
/// - `related_claim_id` - powiazany claim (gate evaluation, F2).
/// - `request_id` - korelacja wielu wpisow w obrebie jednego wywolania.
///
/// Wpisy klasy B/C maja indeks partial w DB - szybkie kwerendy zgodnosciowe.
#[allow(clippy::too_many_arguments)]
pub fn audit_log_with_risk(
    state: &AddonState,
    action: &str,
    resource_type: Option<&str>,
    resource_id: Option<&str>,
    risk_class: crate::audit::RiskClass,
    related_claim_id: Option<&str>,
    request_id: Option<&str>,
    result: &str,
    error_message: Option<&str>,
) {
    let action_hash = fnv1a_hash(action);
    let lock_wait = crate::services::pipeline_rate::timer("host.audit_lock_wait", &state.addon_id);
    let writer = state.db.write();
    drop(lock_wait);
    let _audit_timer = crate::services::pipeline_rate::timer("host.audit_write", &state.addon_id);
    if let Ok(conn) = writer {
        // F1b P4 (DoD-15) - extend each row with a Merkle hash linked to the
        // previous row's hash. The single writer connection serializes us against
        // every other writer, so the SELECT(latest hash) + INSERT pair is
        // atomic without an explicit transaction. Pre-bind the timestamp the
        // same way SQLite's `datetime('now')` default would render it
        // ("YYYY-MM-DD HH:MM:SS" UTC) so the hash input matches the value
        // the verifier reads back from the row.
        let timestamp = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let risk_class_db = risk_class.as_db_str();
        let hash_input = crate::audit::chain::AuditRowHashInput {
            user_id: state.user_id.as_deref(),
            addon_id: Some(state.addon_id.as_str()),
            instance_id: Some(state.instance_id.as_str()),
            action,
            resource: None,
            resource_type,
            resource_id,
            result: Some(result),
            error_message,
            details: None,
            ip_address: None,
            node_id: None,
            severity: Some("info"),
            risk_class: risk_class_db,
            related_claim_id,
            request_id,
            timestamp: &timestamp,
        };
        let (prev_hash_blob, hash_blob) =
            match crate::audit::chain::compute_chain_for_insert(&conn, &hash_input) {
                Ok(pair) => pair,
                Err(e) => {
                    tracing::warn!("audit chain: compute_chain_for_insert failed: {e}");
                    return;
                }
            };

        // F2 P1.b - `org_id` is written to the row but NOT folded into the
        // chain hash. Extending `AuditRowHashInput` would invalidate every
        // pre-F2 chained row on disk; a column-only addition keeps the
        // verifier compatible with historical rows. Fallback to
        // `org-default` for system / boot starts that have no org context.
        let org_for_row = state
            .org_id
            .as_deref()
            .unwrap_or(crate::services::org::DEFAULT_ORG_ID);
        let _ = conn.execute(
            "INSERT INTO audit_log (user_id, addon_id, instance_id, action, resource_type, resource_id, result, error_message, action_hash, risk_class, related_claim_id, request_id, timestamp, prev_hash, hash, org_id) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            rusqlite::params![
                state.user_id, &state.addon_id, &state.instance_id,
                action, resource_type, resource_id,
                result, error_message, action_hash,
                risk_class_db, related_claim_id, request_id,
                timestamp, prev_hash_blob, hash_blob,
                org_for_row
            ],
        );
    }
}

/// Records an audit row of an addon host call through the durable outbox in
/// `events.db` (`events::addon_audit_outbox`): the hash-chain link and the
/// main-database writer lock are paid by the delivery loop, not by the call.
/// Used by the per-click host functions (SQL, directory); the row reaches
/// `audit_log` with the call's own timestamp. Never fails the call - a row
/// that cannot be recorded is counted and logged at error level.
#[allow(clippy::too_many_arguments)]
pub(crate) fn audit_via_outbox(
    state: &AddonState,
    action: &str,
    resource_type: Option<&str>,
    resource_id: Option<&str>,
    risk_class: crate::audit::RiskClass,
    result: &str,
    error_message: Option<&str>,
) {
    crate::events::addon_audit_outbox::record(
        &crate::events::addon_audit_outbox::AddonAuditRecord {
            user_id: state.user_id.as_deref(),
            addon_id: &state.addon_id,
            instance_id: &state.instance_id,
            org_id: state
                .org_id
                .as_deref()
                .unwrap_or(crate::services::org::DEFAULT_ORG_ID),
            action,
            resource_type,
            resource_id,
            result,
            error_message,
            risk_class,
        },
    );
}

/// D5: Reuzywany hash FNV-1a z utils
fn fnv1a_hash(s: &str) -> i64 {
    super::utils::fnv1a_hash(s)
}

/// Sprawdza uprawnienie addonu - zwraca true jesli przyznane.
/// Uprawnienia sa boolean (przyznane/nieprzyznane) - bez poziomow dostepu.
/// CR-006: Brak user_id nie powoduje automatycznego przyznania uprawnien -
/// wymaga jawnego ustawienia flagi is_system_call.
pub fn check_permission(state: &AddonState, permission_type: &str, resource: Option<&str>) -> bool {
    // Najpierw sprawdz czy addon deklaruje to uprawnienie
    if !state.permissions.iter().any(|p| p == permission_type) {
        return false;
    }

    // Jesli brak user_id - sprawdz czy to jawne wywolanie systemowe
    let user_id = match state.user_id.as_deref() {
        Some(id) => id,
        None => {
            // CR-006: Tylko jawne wywolania systemowe (is_system_call=true) omijaja
            // sprawdzanie user_id. Zapobiega permission bypass przy braku user_id.
            return state.is_system_call;
        }
    };

    state
        .permission_checker
        .check(&state.addon_id, user_id, permission_type, resource)
        .is_granted()
}

// =============================================================================
// Tool register - host function
// =============================================================================

/// One `addon_tools` row built from a `ToolRegisterInput`: the schemas in
/// their JSON column form.
#[derive(Debug, PartialEq)]
struct ToolRow {
    name: String,
    description: String,
    parameters_schema_json: String,
    return_schema_json: Option<String>,
    keywords_json: String,
}

/// Decodes the CBOR `ToolRegisterInput` and converts its schemas for the JSON
/// columns. An empty name or a schema without a JSON form is refused rather
/// than stored altered.
fn tool_row(bytes: &[u8]) -> Result<ToolRow, AbiError> {
    use tentaflow_sdk_spec::protocol::value_json::value_to_json;
    let input: tentaflow_sdk_spec::ToolRegisterInput = cbor_io::decode_cbor_exact(bytes)?;
    if input.name.is_empty() {
        return Err(AbiError::Operation);
    }
    let to_json = |v: &tentaflow_sdk_spec::Value| {
        value_to_json(v)
            .map(|j| j.to_string())
            .map_err(|_| AbiError::Operation)
    };
    Ok(ToolRow {
        parameters_schema_json: to_json(&input.parameters)?,
        return_schema_json: input.return_schema.as_ref().map(to_json).transpose()?,
        keywords_json: serde_json::Value::from(input.keywords).to_string(),
        name: input.name,
        description: input.description,
    })
}

/// Host function: registers one of the addon's tools for LLM tool calling.
/// ABI: (in_ptr, in_len) -> i32, input CBOR `ToolRegisterInput`. Returns 0,
/// `PayloadTooLarge` for an oversized input, or `Operation` for malformed
/// input, a schema without a JSON form or a failed write.
fn tool_register(mut caller: WasmCaller<'_, AddonState>, in_ptr: i32, in_len: i32) -> i32 {
    let memory = match get_memory(&mut caller) {
        Some(m) => m,
        None => return AbiError::Operation.as_i32(),
    };
    if in_len < 0 {
        return AbiError::Operation.as_i32();
    }
    if abi_helpers::enforce_payload_size(in_len as usize, abi_helpers::PayloadKind::ServiceCall)
        .is_err()
    {
        return AbiError::PayloadTooLarge.as_i32();
    }
    let row = match read_guest_bytes(&memory, &caller, in_ptr, in_len).map(tool_row) {
        Some(Ok(row)) => row,
        _ => return AbiError::Operation.as_i32(),
    };

    let state = caller.data();
    let written = state.db.write().ok().and_then(|conn| {
        conn.execute(
            "INSERT OR REPLACE INTO addon_tools (addon_id, tool_name, description, parameters_schema_json, return_schema_json, is_active, keywords_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)",
            rusqlite::params![
                &state.addon_id,
                &row.name,
                &row.description,
                &row.parameters_schema_json,
                &row.return_schema_json,
                &row.keywords_json
            ],
        )
        .ok()
    });
    let (result, reason) = match written {
        Some(_) => ("ok", None),
        None => ("error", Some("db_write")),
    };
    audit_log(
        state,
        "tool.register",
        Some("tool"),
        Some(&row.name),
        result,
        reason,
    );
    if written.is_some() {
        AbiError::Ok.as_i32()
    } else {
        AbiError::Operation.as_i32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::{ToolRegisterInput, Value};

    /// The old JSON body and a schema JSON cannot hold are both refused; a
    /// valid input lands in the JSON columns unchanged.
    #[test]
    fn tool_register_input_is_typed_cbor_with_a_json_form() {
        let json_body = br#"{"name":"ask","description":"d","parameters":{}}"#;
        assert_eq!(tool_row(json_body), Err(AbiError::Operation));

        let mut input = ToolRegisterInput {
            name: "ask".into(),
            description: "d".into(),
            parameters: Value::Map(vec![(
                Value::Text("type".into()),
                Value::Text("object".into()),
            )]),
            return_schema: None,
            keywords: vec!["rag".into()],
        };
        let row = tool_row(&minicbor::to_vec(&input).unwrap()).unwrap();
        assert_eq!(row.parameters_schema_json, r#"{"type":"object"}"#);
        assert_eq!(row.keywords_json, r#"["rag"]"#);

        input.return_schema = Some(Value::Bytes(vec![1]));
        assert_eq!(
            tool_row(&minicbor::to_vec(&input).unwrap()),
            Err(AbiError::Operation)
        );
    }
}
