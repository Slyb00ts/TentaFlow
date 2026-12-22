// =============================================================================
// File: services/storage_proxy/client.rs - requester side for central storage.
// =============================================================================

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use dashmap::DashMap;
use serde_json::Value as JsonValue;
use thiserror::Error;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use tentaflow_protocol::mesh::{
    StorageProxyRequestKind, StorageProxyRequestPayload, StorageProxyResponseKind,
    StorageProxyResponsePayload, StorageValueWire,
};

use tentaflow_sdk_spec::protocol::sql::{SqlQueryOneOutput, SqlQueryOutput, SqlValue};

use crate::addon::storage_sql_exec::{sql_value_to_json, StorageSqlError};
use crate::mesh::iroh_manager::IrohMeshManager;

pub const DEFAULT_STORAGE_PROXY_TIMEOUT: Duration = Duration::from_secs(10);

static STORAGE_PROXY_CLIENT: OnceLock<Arc<StorageProxyClient>> = OnceLock::new();

pub fn storage_proxy_client() -> &'static Arc<StorageProxyClient> {
    STORAGE_PROXY_CLIENT.get_or_init(|| Arc::new(StorageProxyClient::new()))
}

#[derive(Debug, Error)]
pub enum StorageProxyError {
    #[error("the authority did not advertise transaction support")]
    Unsupported,
    #[error("storage proxy request timed out after {0:?}")]
    Timeout(Duration),
    #[error("failed to encode StorageProxyRequest: {0}")]
    Encode(String),
    #[error("failed to send StorageProxyRequest to {peer}: {source}")]
    Send {
        peer: String,
        #[source]
        source: anyhow::Error,
    },
    #[error("storage proxy stopped with the mesh")]
    Shutdown,
    #[error("pending storage proxy waiter dropped before response arrived")]
    OneshotDropped,
    #[error("authority returned {code}: {message}")]
    Remote { code: String, message: String },
    #[error("authority returned unexpected storage proxy response")]
    UnexpectedResponse,
}

pub struct StorageProxyClient {
    pending: Arc<DashMap<String, oneshot::Sender<StorageProxyResponsePayload>>>,
}

struct ReplyWaiter<'a> {
    client: &'a StorageProxyClient,
    id: &'a str,
    reply: oneshot::Receiver<StorageProxyResponsePayload>,
}

impl Drop for ReplyWaiter<'_> {
    fn drop(&mut self) {
        // A cancelled caller has no timeout left to remove its entry.
        if !self.reply.is_terminated() {
            self.client.pending.remove(self.id);
        }
    }
}

impl StorageProxyClient {
    fn new() -> Self {
        Self {
            pending: Arc::new(DashMap::new()),
        }
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    async fn exchange(
        &self,
        id: &str,
        peer: &str,
        shutdown: CancellationToken,
        timeout: Duration,
        send: impl std::future::Future<Output = anyhow::Result<()>>,
    ) -> Result<StorageProxyResponsePayload, StorageProxyError> {
        // A WASM host call may be driving this future on a blocking worker
        // while the runtime stops. Stop polling timers as soon as mesh closes.
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => Err(StorageProxyError::Shutdown),
            result = async {
                let (tx, reply) = oneshot::channel();
                self.pending.insert(id.to_owned(), tx);
                let mut waiter = ReplyWaiter { client: self, id, reply };
                send.await.map_err(|source| StorageProxyError::Send {
                    peer: peer.to_owned(),
                    source,
                })?;
                let response = tokio::time::timeout(timeout, &mut waiter.reply)
                    .await
                    .map_err(|_| StorageProxyError::Timeout(timeout))?
                    .map_err(|_| StorageProxyError::OneshotDropped)?;
                if response.from_node_id != peer {
                    return Err(StorageProxyError::UnexpectedResponse);
                }
                Ok(response)
            } => result,
        }
    }

    pub fn handle_response(&self, payload: StorageProxyResponsePayload) {
        if let Some((_, tx)) = self.pending.remove(&payload.request_id) {
            let _ = tx.send(payload);
        }
    }
}

pub async fn remote_sql_transaction(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<u64, StorageProxyError> {
    if !iroh.supports_document_feature(
        authority_node_id,
        tentaflow_protocol::mesh::MESH_FEATURE_SQL_TRANSACTION,
    ) {
        return Err(StorageProxyError::Unsupported);
    }
    if !matches!(request.kind, StorageProxyRequestKind::SqlTransaction { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::SqlTransaction {
            rows_affected_total,
        } => Ok(rows_affected_total),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

pub async fn remote_sql_exec(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<(u64, i64), StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::SqlExec { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::SqlExec {
            rows_affected,
            last_insert_id,
        } => Ok((rows_affected, last_insert_id)),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

/// Reply of a proxied SQL read, in the shape the host writes to the guest.
pub enum RemoteSqlReply {
    Rows(SqlQueryOutput),
    One(SqlQueryOneOutput),
}

pub async fn remote_sql_query(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<RemoteSqlReply, StorageProxyError> {
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::SqlRows { columns, rows } => {
            Ok(RemoteSqlReply::Rows(SqlQueryOutput {
                columns,
                rows: rows
                    .into_iter()
                    .map(|row| row.into_iter().map(wire_to_sql).collect())
                    .collect(),
            }))
        }
        StorageProxyResponseKind::SqlOne { row } => Ok(RemoteSqlReply::One(SqlQueryOneOutput {
            row: row.map(|row| row.into_iter().map(wire_to_sql).collect()),
        })),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

pub async fn remote_kv_get(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<Option<Vec<u8>>, StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::KvGet { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::KvValue { value } => Ok(value),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

pub async fn remote_kv_set(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<u64, StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::KvSet { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    remote_kv_write(iroh, authority_node_id, request, timeout).await
}

pub async fn remote_kv_delete(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<u64, StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::KvDelete { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    remote_kv_write(iroh, authority_node_id, request, timeout).await
}

pub async fn remote_kv_list(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<Vec<String>, StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::KvList { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::KvKeys { keys } => Ok(keys),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

pub async fn remote_blob_get_chunk(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<(String, String, u64, u64, Vec<u8>), StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::BlobGetChunk { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::BlobChunk {
            sha256,
            mime,
            size_bytes,
            offset,
            bytes,
        } => Ok((sha256, mime, size_bytes, offset, bytes)),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

pub async fn remote_blob_put_chunk(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<(String, String, bool, u32), StorageProxyError> {
    if !matches!(request.kind, StorageProxyRequestKind::BlobPutChunk { .. }) {
        return Err(StorageProxyError::UnexpectedResponse);
    }
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::BlobWrite {
            blob_id,
            sha256,
            complete,
            received_chunks,
        } => Ok((blob_id, sha256, complete, received_chunks)),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

async fn remote_kv_write(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<u64, StorageProxyError> {
    let response = send_and_wait(iroh, authority_node_id, request, timeout).await?;
    match response.kind {
        StorageProxyResponseKind::KvWrite { rows_affected } => Ok(rows_affected),
        StorageProxyResponseKind::Error { code, message } => {
            Err(StorageProxyError::Remote { code, message })
        }
        _ => Err(StorageProxyError::UnexpectedResponse),
    }
}

async fn send_and_wait(
    iroh: &IrohMeshManager,
    authority_node_id: &str,
    mut request: StorageProxyRequestPayload,
    timeout: Duration,
) -> Result<StorageProxyResponsePayload, StorageProxyError> {
    request.request_id = format!("sp-{}", Uuid::new_v4());
    let bytes = crate::mesh::cbor::encode(&request)
        .map_err(|e| StorageProxyError::Encode(e.to_string()))?;
    storage_proxy_client()
        .exchange(
            &request.request_id,
            authority_node_id,
            iroh.shutdown_token(),
            timeout,
            iroh.send_storage_proxy_request(authority_node_id, &bytes),
        )
        .await
}

pub fn sql_to_wire(value: SqlValue) -> StorageValueWire {
    match value {
        SqlValue::Null => StorageValueWire::Null,
        SqlValue::Bool(v) => StorageValueWire::Bool(v),
        SqlValue::I64(v) => StorageValueWire::I64(v),
        SqlValue::F64(v) => StorageValueWire::F64(v),
        SqlValue::String(v) => StorageValueWire::Text(v),
        SqlValue::Bytes(v) => StorageValueWire::Bytes(v),
    }
}

fn wire_to_sql(value: StorageValueWire) -> SqlValue {
    match value {
        StorageValueWire::Null => SqlValue::Null,
        StorageValueWire::Bool(v) => SqlValue::Bool(v),
        StorageValueWire::I64(v) => SqlValue::I64(v),
        StorageValueWire::F64(v) => SqlValue::F64(v),
        StorageValueWire::Text(v) => SqlValue::String(v),
        StorageValueWire::Bytes(v) => SqlValue::Bytes(v),
    }
}

/// A proxied parameter in the JSON form `exec_for_addon` / `query_for_addon`
/// bind and the write capture stores: BLOB as `{"$bytes": <base64>}`. A
/// non-finite real is refused, exactly as on the local path - JSON has no
/// NaN/infinity, and silently binding NULL instead would store a different
/// value than the addon wrote.
pub fn wire_to_json(value: StorageValueWire) -> Result<JsonValue, StorageSqlError> {
    sql_value_to_json(wire_to_sql(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mesh_shutdown_releases_a_blocking_storage_query_before_the_runtime_stops() {
        let client = StorageProxyClient::new();
        let shutdown = CancellationToken::new();
        let request = client.exchange(
            "read",
            "store",
            shutdown.clone(),
            DEFAULT_STORAGE_PROXY_TIMEOUT,
            async { Ok(()) },
        );
        tokio::pin!(request);
        assert!(futures::poll!(&mut request).is_pending());
        assert_eq!(client.pending_len(), 1);
        shutdown.cancel();
        assert!(matches!(
            futures::poll!(&mut request),
            std::task::Poll::Ready(Err(StorageProxyError::Shutdown))
        ));
        assert_eq!(client.pending_len(), 0);
    }
}
