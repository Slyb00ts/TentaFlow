// =============================================================================
// File: services/storage_proxy/mod.rs - binary mesh proxy for central-only storage.
// =============================================================================

mod client;
mod server;

pub use client::{
    remote_blob_get_chunk, remote_blob_put_chunk, remote_kv_delete, remote_kv_get, remote_kv_list,
    remote_kv_set, remote_sql_exec, remote_sql_query, remote_sql_transaction, sql_to_wire,
    storage_proxy_client, wire_to_json, RemoteSqlReply, StorageProxyClient, StorageProxyError,
    DEFAULT_STORAGE_PROXY_TIMEOUT,
};
pub use server::handle_request;
