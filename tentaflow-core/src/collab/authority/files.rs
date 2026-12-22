// ============ File: collab/authority/files.rs - Forward attachment chunks only while their room binding is live ============

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use tentaflow_protocol::{
    AddonDocumentPayload as File, AddonDocumentUploadAbortRequest,
    AddonDocumentUploadAbortResponse, AddonDocumentUploadChunkRequest, AddonFileReadRequest,
    MessageBody, ProtocolError, ProtocolErrorCode,
};

use super::{server::Current, Operation, Remote, Reply, Request};
use crate::addon::files::{access, store};
use crate::collab::{global, handles::Handle, hooks, RoomKey};
use crate::dispatch::{addon_document_upload, addon_files};
use crate::mesh::cbor;

type Response = Result<MessageBody, ProtocolError>;

// File chunks use independent streams, so loading a large image cannot
// block an edit or its Saved. Only the original stream owns the binding.
struct Binding {
    connection: u64,
    peer: String,
    current: Current,
}

fn bindings() -> &'static Mutex<HashMap<u64, Binding>> {
    static BINDINGS: OnceLock<Mutex<HashMap<u64, Binding>>> = OnceLock::new();
    BINDINGS.get_or_init(Default::default)
}

pub(super) fn bind(handle: u64, connection: u64, peer: String, current: Current) {
    bindings().lock().insert(
        handle,
        Binding {
            connection,
            peer,
            current,
        },
    );
}

pub(super) fn unbind(handle: u64, connection: u64) {
    let mut bindings = bindings().lock();
    if bindings
        .get(&handle)
        .is_some_and(|b| b.connection == connection)
    {
        bindings.remove(&handle);
    }
}

pub(super) fn serve(
    peer: &str,
    room: &RoomKey,
    user: &str,
    handle: u64,
    request: File,
) -> Result<Reply> {
    let connection = {
        let map = bindings().lock();
        let binding = map.get(&handle).context("unknown attachment session")?;
        ensure!(
            binding.peer == peer && (binding.current)(),
            "stale attachment session"
        );
        binding.connection
    };
    let h = global()
        .handle_of(connection, handle)
        .context("closed attachment handle")?;
    ensure!(
        &h.room == room && h.user_id == user,
        "wrong attachment scope"
    );
    let exports = hooks::exports().context("missing attachment manager")?;
    let result = match request {
        File::UploadChunkRequest(payload) => {
            ensure!(
                addon_document_upload::validate_chunk(&payload).is_ok()
                    && payload.addon_id == room.addon_id
                    && payload.collab_handle == Some(h.id)
                    && payload.source != tentaflow_protocol::UPLOAD_SOURCE_AUDIO_CAPTURE
                    && payload.filename.len() <= 4096,
                "invalid attachment request"
            );
            addon_document_upload::stage_attachment_chunk(&payload, &h, &room.org_id)
        }
        File::FileReadRequest(payload) => {
            ensure!(
                exports.permitted(&room.addon_id, &room.org_id, user, &["file.read"])?,
                "attachment read denied"
            );
            let grant = access::resolve(&payload.grant, connection, user)
                .filter(|binding| {
                    binding.collab_handle == Some(h.id)
                        && binding.org_id == room.org_id
                        && binding.addon_id == room.addon_id
                        && binding.scope_id == room.doc_id
                })
                .context("invalid attachment grant")?;
            addon_files::read_chunk(&grant, &payload)
        }
        File::UploadAbortRequest(payload) => {
            ensure!(
                addon_document_upload::validate_upload_id(&payload.upload_id).is_ok()
                    && payload.addon_id == room.addon_id,
                "invalid upload"
            );
            let stager = store::Stager::Browser {
                user_id: user.to_owned(),
                connection_id: connection,
            };
            let released =
                store::abort_upload(&room.org_id, &room.addon_id, &stager, &payload.upload_id);
            Ok(MessageBody::AddonDocumentBody(File::UploadAbortResponse(
                AddonDocumentUploadAbortResponse {
                    upload_id: payload.upload_id,
                    released,
                },
            )))
        }
        _ => anyhow::bail!("unexpected attachment request"),
    };
    let Ok(MessageBody::AddonDocumentBody(answer)) = result else {
        anyhow::bail!("attachment refused")
    };
    ensure!(!h.is_closed(), "attachment handle closed");
    Ok(Reply::Attachment(cbor::encode(&answer)?))
}

pub(super) struct Gateway {
    route: Remote,
    grants: Mutex<HashMap<String, Instant>>,
    uploads: Mutex<HashMap<String, Instant>>,
}

impl Gateway {
    pub(super) fn new(route: Remote) -> Self {
        Self {
            route,
            grants: Mutex::default(),
            uploads: Mutex::default(),
        }
    }

    pub(super) fn remember(&self, token: &str) -> Result<()> {
        let now = Instant::now();
        let mut grants = self.grants.lock();
        grants.retain(|_, expires| *expires > now);
        ensure!(
            !token.is_empty() && token.len() <= 128,
            "invalid attachment grant"
        );
        if grants.len() >= access::MAX_GRANTS_PER_CONNECTION && !grants.contains_key(token) {
            if let Some(oldest) = grants
                .iter()
                .min_by_key(|(_, expires)| **expires)
                .map(|(key, _)| key.clone())
            {
                grants.remove(&oldest);
            }
        }
        grants.insert(token.to_owned(), now + access::GRANT_TTL);
        Ok(())
    }
}

pub(super) fn denied() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "attachment not available")
}

fn request(h: &Handle, request: File) -> Response {
    let relay = h.relay.as_ref().ok_or_else(denied)?;
    let handle = relay.authority.load(Ordering::Acquire);
    let permission = match &request {
        File::FileReadRequest(_) => "file.read",
        _ if h.can_write() => "file.write",
        _ => return Err(denied()),
    };
    if !h.is_active()
        || h.is_closed()
        || !hooks::exports().is_some_and(|exports| {
            exports
                .permitted(&h.room.addon_id, &h.room.org_id, &h.user_id, &[permission])
                .unwrap_or(false)
        })
    {
        return Err(denied());
    }
    let payload = cbor::encode(&request).map_err(|_| denied())?;
    let query = Request {
        org: h.room.org_id.clone(),
        addon: h.room.addon_id.clone(),
        user: h.user_id.clone(),
        operation: Operation::Attachment {
            doc: h.room.doc_id.clone(),
            handle,
            payload,
        },
    };
    let Ok(Reply::Attachment(bytes)) =
        crate::addon::host_functions::sql::run_async(relay.files.route.call(&query))
    else {
        return Err(denied());
    };
    if h.is_closed() {
        return Err(denied());
    }
    response(&request, &bytes)
}

pub(super) fn response(request: &File, bytes: &[u8]) -> Response {
    let response: File = cbor::decode(bytes).map_err(|_| denied())?;
    let expected = match (request, &response) {
        (File::FileReadRequest(req), File::FileReadResponse(res)) => {
            res.bytes.len() <= req.len as usize
        }
        (File::UploadChunkRequest(req), File::UploadChunkResponse(res)) => {
            req.upload_id == res.upload_id && res.received_chunks == req.seq + 1
        }
        (File::UploadAbortRequest(req), File::UploadAbortResponse(res)) => {
            req.upload_id == res.upload_id
        }
        _ => false,
    };
    if !expected {
        return Err(denied());
    }
    Ok(MessageBody::AddonDocumentBody(response))
}

pub(crate) fn upload_attachment(
    h: &Handle,
    chunk: &AddonDocumentUploadChunkRequest,
) -> Option<Response> {
    let relay = h.relay.as_ref()?;
    let mut chunk = chunk.clone();
    chunk.collab_handle = Some(relay.authority.load(Ordering::Acquire));
    let id = chunk.upload_id.clone();
    let last = chunk.seq + 1 == chunk.total_chunks;
    let result = request(h, File::UploadChunkRequest(chunk));
    if result.is_ok() {
        let mut pending = relay.files.uploads.lock();
        if last {
            pending.remove(&id);
        } else {
            // The authority expires abandoned uploads and caps active slots.
            if pending.len() >= store::MAX_PENDING_PER_INSTANCE && !pending.contains_key(&id) {
                if let Some(oldest) = pending
                    .iter()
                    .min_by_key(|(_, started)| **started)
                    .map(|(key, _)| key.clone())
                {
                    pending.remove(&oldest);
                }
            }
            pending.insert(id, Instant::now());
        }
    }
    Some(result)
}

fn find_handle(
    connection: u64,
    user: &str,
    org: &str,
    owns: impl Fn(&Handle, &Gateway) -> bool,
) -> Option<Arc<Handle>> {
    global()
        .handles
        .of_connection(connection)
        .into_iter()
        .find_map(|id| {
            let h = global().handle_of(connection, id)?;
            let route = &h.relay.as_ref()?.files;
            (h.user_id == user && h.room.org_id == org && owns(&h, route)).then_some(h)
        })
}

pub(crate) fn abort_attachment(
    connection: u64,
    user: &str,
    org: &str,
    abort: &AddonDocumentUploadAbortRequest,
) -> Option<Response> {
    let h = find_handle(connection, user, org, |h, route| {
        h.room.addon_id == abort.addon_id && route.uploads.lock().remove(&abort.upload_id).is_some()
    })?;
    Some(request(&h, File::UploadAbortRequest(abort.clone())))
}

pub(crate) fn read_attachment(
    connection: u64,
    user: &str,
    org: &str,
    read: &AddonFileReadRequest,
) -> Option<Response> {
    let h = find_handle(connection, user, org, |_, route| {
        route
            .grants
            .lock()
            .get(&read.grant)
            .is_some_and(|expires| *expires > Instant::now())
    })?;
    Some(request(&h, File::FileReadRequest(read.clone())))
}
