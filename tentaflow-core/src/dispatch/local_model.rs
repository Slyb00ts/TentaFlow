// ===== File: dispatch/local_model.rs - the deploy wizard's own-model tabs =====
//
// Only an administrator deploys, so only an administrator looks at folders of the
// server and puts models on it. The wizard sends these to the node the service will run
// on (`Routing::Forward`), because the model has to lie there.

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::local_model::Payload;
use tentaflow_protocol::{MessageBody, ProtocolError};

use super::handlers::{audit, require_user_id, user_id_to_uuid};
use super::HandlerContext;
use crate::services::local_model;
use crate::services::manifest::DiskModel;

fn reply(payload: Payload) -> Result<MessageBody, ProtocolError> {
    Ok(MessageBody::LocalModelBody(payload))
}

fn payload(req: &MessageBody) -> Result<&Payload, ProtocolError> {
    match req {
        MessageBody::LocalModelBody(payload) => Ok(payload),
        _ => Err(ProtocolError::bad_request("expected LocalModelBody")),
    }
}

fn person(ctx: &HandlerContext) -> Result<String, ProtocolError> {
    require_user_id(ctx).map(|id| user_id_to_uuid(&id))
}

/// What the engine loads from a disk; the wizard asks only for engines that do.
fn kind_of(engine_id: &str) -> Result<DiskModel, ProtocolError> {
    crate::services::manifest::registry()
        .by_id(engine_id)
        .and_then(|manifest| manifest.engine.model_from_disk)
        .ok_or_else(|| {
            ProtocolError::bad_request("this engine does not load a model from a folder")
        })
}

/// Folders and files of a disk that may be slow or far away.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ProtocolError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ProtocolError::internal(e.to_string()))
}

#[handler(variant = "LocalModelCheckRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn local_model_check(
    req: &MessageBody,
    _ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let Payload::CheckRequest { engine_id, path } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected CheckRequest"));
    };
    let (kind, path) = (kind_of(engine_id)?, path.clone());
    let found = on_disk(move || local_model::check(kind, &path)).await?;
    reply(Payload::CheckResponse(found))
}

#[handler(variant = "LocalModelUploadStartRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn local_model_upload_start(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let Payload::UploadStartRequest {
        engine_id,
        name,
        files,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected UploadStartRequest"));
    };
    let (kind, owner) = (kind_of(engine_id)?, person(ctx)?);
    let (name, files) = (name.clone(), files.clone());
    let started = on_disk(move || local_model::start(&owner, kind, &name, &files))
        .await?
        .map_err(ProtocolError::bad_request)?;
    let (upload_id, refusal) = match started {
        Ok(id) => (Some(id), None),
        Err(refusal) => (None, Some(refusal)),
    };
    reply(Payload::UploadStartResponse { upload_id, refusal })
}

#[handler(variant = "LocalModelUploadChunkRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn local_model_upload_chunk(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let Payload::UploadChunkRequest {
        upload_id,
        file,
        offset,
        bytes,
    } = payload(req)?
    else {
        return Err(ProtocolError::bad_request("expected UploadChunkRequest"));
    };
    let (owner, id, file, offset, bytes) = (
        person(ctx)?,
        upload_id.clone(),
        *file,
        *offset,
        bytes.clone(),
    );
    let added = on_disk(move || local_model::add(&owner, &id, file, offset, &bytes))
        .await?
        .map_err(ProtocolError::bad_request)?;
    let (received_bytes, refusal) = match added {
        Ok(received) => (received, None),
        Err(refusal) => (0, Some(refusal)),
    };
    reply(Payload::UploadChunkResponse {
        received_bytes,
        refusal,
    })
}

#[handler(variant = "LocalModelUploadFinishRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn local_model_upload_finish(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let Payload::UploadFinishRequest { upload_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected UploadFinishRequest"));
    };
    let (owner, id) = (person(ctx)?, upload_id.clone());
    let user = owner.clone();
    let found = on_disk(move || local_model::finish(&owner, &id))
        .await?
        .map_err(ProtocolError::bad_request)?;
    if let Some(model) = &found.model {
        let what = format!(
            "{} files, {} bytes, {}",
            model.files, model.size_bytes, model.path
        );
        audit(
            ctx,
            Some(&user),
            "model.upload",
            Some(&model.name),
            Some(&what),
        );
    }
    reply(Payload::UploadFinishResponse(found))
}

#[handler(variant = "LocalModelUploadCancelRequest", since = (1, 0))]
#[policy(Admin)]
#[observed]
pub async fn local_model_upload_cancel(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let Payload::UploadCancelRequest { upload_id } = payload(req)? else {
        return Err(ProtocolError::bad_request("expected UploadCancelRequest"));
    };
    let (owner, id) = (person(ctx)?, upload_id.clone());
    on_disk(move || local_model::cancel(&owner, &id)).await?;
    reply(Payload::UploadCancelResponse {})
}
