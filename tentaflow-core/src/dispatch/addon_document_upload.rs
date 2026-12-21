// =============================================================================
// File: dispatch/addon_document_upload.rs - generic FileInput → addon document store
//
// Most uploadu plików z paneli UI addonów. Renderer FileInput w panelu addona
// emituje TYLKO metadane wybranych plików; bajty wgrywa HOST (frontend) dzieląc
// plik na fragmenty `seq` (0..total_chunks) o wspólnym `upload_id`. Ten handler
// akumuluje fragmenty w document store instancji `addon_id` i po ostatnim
// fragmencie zwraca `doc_ref` (id bloba) - addon czyta bajty przez
// `document_get` / `ingest_document`. Zapis idzie przez TĘ SAMĄ warstwę co
// host-fn `document_put_v1` (`accept_upload_chunk_host`), więc upload z panelu i
// odczyt addona współdzielą jeden content-addressed store i jedną serializację.
//
// Multi-tenant isolation (hard): `org_id` comes from the authenticated session,
// never from the request, and `addon_id` is checked twice - (1) the connection
// must have a panel of this addon open (the ownership model of the `Action`
// path), and (2) the addon row must be enabled; every store is keyed by the
// session's org (with a collab handle: the handle's room org).
//
// With `file_store` set the upload goes to that `[[file_store]]` of the addon
// instead (P4d): it needs "file.write" for the user and a MIME type the store
// accepts, and its last chunk answers a staged reference bound to this user,
// which the addon commits with `file_commit_v1`.
//
// With `collab_handle` set, an open collab handle of this connection
// authorizes the upload instead of an open panel (Notes N4, P4c). A
// dictation recording (`audio_capture`) is held in memory, bound to the
// handle, for one `Transcribe` (`collab::tasks`): never stored, capped at the
// STT inline-audio limit, dropped with the handle or after a short TTL. Any
// other file needs a Write handle and "file.write" and its last chunk is
// committed as an attachment of the handle's document in the collab store's
// `file_store`; `doc_ref` is then the attachment's file id.
// =============================================================================

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    AddonDocumentPayload, AddonDocumentUploadAbortResponse, AddonDocumentUploadChunkResponse,
    MessageBody, ProtocolError, ProtocolErrorCode, SessionAuth,
};

use super::ui_channel::run_blocking;
use super::HandlerContext;
use crate::addon::errors::AbiError;
use crate::addon::host_functions::document::{
    accept_upload_chunk_host, document_storage_limit_mb, HostUploadOutcome,
};

/// Górny limit liczby fragmentów (zgodny z document store `MAX_TOTAL_CHUNKS`).
const MAX_TOTAL_CHUNKS: u32 = 100_000;
/// Maksymalna długość `upload_id` (sanity - trafia do nazwy partiala).
const MAX_UPLOAD_ID_LEN: usize = 128;
/// Maksymalna długość `mime` (sanity).
const MAX_MIME_LEN: usize = 255;

fn org_from_session(
    ctx: &HandlerContext,
) -> Result<&crate::services::rbac::OrgContext, ProtocolError> {
    ctx.org_context
        .as_ref()
        .ok_or_else(|| ProtocolError::new(ProtocolErrorCode::AuthRequired, "org context required"))
}

/// Mapuje błąd warstwy document store na `ProtocolError`. QuotaExceeded →
/// TooManyRequests (klient powinien przerwać), reszta → BadRequest/Internal.
fn map_store_err(reason: &'static str, err: AbiError) -> ProtocolError {
    match err {
        AbiError::QuotaExceeded => ProtocolError::new(
            ProtocolErrorCode::RateLimited,
            format!("upload rejected: {reason}"),
        ),
        AbiError::PayloadTooLarge => {
            ProtocolError::bad_request(format!("chunk too large: {reason}"))
        }
        AbiError::Operation => ProtocolError::bad_request(format!("upload error: {reason}")),
        AbiError::Permission => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            format!("upload refused: {reason}"),
        ),
        _ => ProtocolError::internal(format!("upload failed: {reason}")),
    }
}

pub(crate) fn validate_upload_id(id: &str) -> Result<(), ProtocolError> {
    if id.trim().is_empty() || id.len() > MAX_UPLOAD_ID_LEN {
        return Err(ProtocolError::bad_request("invalid upload_id"));
    }
    Ok(())
}

pub(crate) fn validate_chunk(
    payload: &tentaflow_protocol::AddonDocumentUploadChunkRequest,
) -> Result<(), ProtocolError> {
    if payload.addon_id.trim().is_empty() {
        return Err(ProtocolError::bad_request("addon_id required"));
    }
    validate_upload_id(&payload.upload_id)?;
    if payload.total_chunks == 0 || payload.total_chunks > MAX_TOTAL_CHUNKS {
        return Err(ProtocolError::bad_request("invalid total_chunks"));
    }
    if payload.seq >= payload.total_chunks {
        return Err(ProtocolError::bad_request("seq out of range"));
    }
    if payload.mime.len() > MAX_MIME_LEN {
        return Err(ProtocolError::bad_request("mime too long"));
    }
    Ok(())
}

#[handler(variant = "AddonDocumentUploadChunkRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn addon_document_upload_chunk(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let payload = match req {
        MessageBody::AddonDocumentBody(AddonDocumentPayload::UploadChunkRequest(p)) => p,
        _ => {
            return Err(ProtocolError::bad_request(
                "expected AddonDocumentUploadChunkRequest",
            ))
        }
    };

    // org z UWIERZYTELNIONEJ sesji - NIGDY z requestu.
    let org = org_from_session(ctx)?;
    let org_id = org.org_id.clone();

    validate_chunk(payload)?;

    // Only a user session (not an API key or a mesh peer): panels exist for
    // users only.
    let user_id = match &ctx.session {
        SessionAuth::UserSession { user_id, .. } => uuid::Uuid::from_bytes(*user_id).to_string(),
        _ => {
            return Err(ProtocolError::new(
                ProtocolErrorCode::AuthRequired,
                "user session required",
            ))
        }
    };

    // A collab handle names the document the upload belongs to; it must be
    // open on this socket, for this user, in this addon and org.
    let collab_handle = match payload.collab_handle {
        Some(id) => Some(
            crate::collab::global()
                .handle_of(ctx.connection_id, id)
                .filter(|h| {
                    h.user_id == user_id
                        && h.room.addon_id == payload.addon_id
                        && h.room.org_id == org_id
                })
                .ok_or_else(|| {
                    ProtocolError::new(ProtocolErrorCode::PolicyDenied, "collab handle not open")
                })?,
        ),
        None => None,
    };

    // Isolation (1): the connection must have a panel of this addon open on
    // this socket (the ownership model of the Action path), unless an open
    // collab handle authorizes the upload instead.
    if collab_handle.is_none() {
        let has_panel = ctx
            .state
            .ui_sessions
            .get(ctx.connection_id)
            .is_some_and(|c| c.lock().has_open_panel_for_addon(&payload.addon_id));
        if !has_panel {
            return Err(ProtocolError::bad_request(format!(
                "no open panel for addon '{}'",
                payload.addon_id
            )));
        }
    }

    // Isolation (2): the upload goes to the session's org and nowhere else
    // (every store below is keyed by it), and the addon's pool serves that
    // org with workers of its own, built on demand. So only the installed
    // row must still be enabled: the pool may well be empty while every
    // worker is busy, after an idle reap or before the org's first call.
    let addon_mgr = ctx
        .state
        .addon_manager
        .as_ref()
        .ok_or_else(|| ProtocolError::internal("addon manager not configured"))?;
    let enabled = crate::db::repository::get_addon_enabled(&ctx.state.db, &payload.addon_id)
        .map_err(|e| ProtocolError::internal(format!("addon row: {e}")))?;
    if enabled != Some(true) {
        return Err(ProtocolError::bad_request(format!(
            "addon '{}' is not enabled",
            payload.addon_id
        )));
    }

    // Przechwyt mikrofonu (komponent AudioCapture) wymaga uprawnienia
    // `audio.capture`. Bramkujemy na ZAUFANYM markerze źródła `source ==
    // "audio_capture"` ustawianym WYŁĄCZNIE przez renderer AudioCapture, a NIE na
    // stringu MIME dostarczanym przez klienta. Gdyby gate ufał MIME, ten sam
    // kanał document-upload przenoszący nagranie mikrofonu z `mime =
    // "application/octet-stream"` ominąłby bramkę. Marker jest niepodrabialny
    // przez guest addon: addon nie kontroluje wywołania kanału upload (robi to
    // zaufany renderer per typ komponentu). Zwykły upload plików (FileInput) ma
    // `source` puste i NIE wymaga tego uprawnienia - wybór pliku audio to nie
    // przechwycenie mikrofonu. Gate PRZED dotknięciem store (fail-closed).
    if payload.source == tentaflow_protocol::UPLOAD_SOURCE_AUDIO_CAPTURE
        && !addon_mgr
            .permission_checker()
            .check(&payload.addon_id, &user_id, "audio.capture", None)
            .is_granted()
    {
        return Err(ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "addon lacks 'audio.capture' permission for microphone capture",
        ));
    }

    if let Some(handle) = collab_handle {
        return if payload.source == tentaflow_protocol::UPLOAD_SOURCE_AUDIO_CAPTURE {
            recording_chunk(payload, &handle, &org_id)
        } else if let Some(result) = crate::collab::authority::upload_attachment(&handle, payload) {
            result
        } else {
            stage_attachment_chunk(payload, &handle, &org_id)
        };
    }

    if let Some(store) = &payload.file_store {
        if !addon_mgr
            .permission_checker()
            .check(&payload.addon_id, &user_id, "file.write", None)
            .is_granted()
        {
            return Err(ProtocolError::new(
                ProtocolErrorCode::PolicyDenied,
                "addon lacks 'file.write' permission",
            ));
        }
        return stage_file_chunk(payload, store, &org_id, user_id, ctx);
    }

    // Limit `document_storage_mb` z globalnej DB (jeden punkt prawdy z host-fn).
    let limit_mb = document_storage_limit_mb(&ctx.state.db, &payload.addon_id);

    // Akceptacja fragmentu + ewentualna finalizacja - disk IO + (na ostatnim
    // fragmencie) strumieniowe hashowanie, więc poza async workerem.
    let addon_id = payload.addon_id.clone();
    let upload_id = payload.upload_id.clone();
    let mime = payload.mime.clone();
    let seq = payload.seq;
    let total_chunks = payload.total_chunks;
    let bytes = payload.bytes.clone();
    // Provenance trafia do rejestru dokumentów: `source` (zaufany marker
    // kanału, patrz gate wyżej) + user sesji jako uploader. Dla nagrań
    // mikrofonu store egzekwuje potem uploader==caller w get/delete/list.
    let source = payload.source.clone();
    let uploader = user_id.clone();
    let outcome = run_blocking(move || {
        accept_upload_chunk_host(
            &org_id,
            &addon_id,
            &upload_id,
            &mime,
            seq,
            total_chunks,
            &bytes,
            limit_mb,
            &source,
            &uploader,
        )
    })
    .map_err(|(reason, err)| map_store_err(reason, err))?;

    let received_bytes = match &outcome {
        HostUploadOutcome::Buffered { .. } => 0,
        HostUploadOutcome::Finalized { size_bytes, .. } => *size_bytes,
    };
    let doc_ref = match outcome {
        HostUploadOutcome::Buffered { .. } => None,
        HostUploadOutcome::Finalized { doc_ref, .. } => Some(doc_ref),
    };

    Ok(MessageBody::AddonDocumentBody(
        AddonDocumentPayload::UploadChunkResponse(AddonDocumentUploadChunkResponse {
            upload_id: payload.upload_id.clone(),
            received_chunks: payload.seq + 1,
            received_bytes,
            doc_ref,
        }),
    ))
}

/// Cancels an unfinished file-store upload of this connection: the browser
/// sends it when the user aborts, so the instance's pending slot is free at
/// once. The upload is looked up under the session's org, user and
/// connection only - the same key its chunks were staged under (a panel
/// upload and a collab attachment alike) - so it needs no other check.
#[handler(variant = "AddonDocumentUploadAbortRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn addon_document_upload_abort(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::AddonDocumentBody(AddonDocumentPayload::UploadAbortRequest(payload)) = req
    else {
        return Err(ProtocolError::bad_request(
            "expected AddonDocumentUploadAbortRequest",
        ));
    };
    validate_upload_id(&payload.upload_id)?;
    let org_id = org_from_session(ctx)?.org_id.clone();
    let SessionAuth::UserSession { user_id, .. } = &ctx.session else {
        return Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "user session required",
        ));
    };
    let user_id = uuid::Uuid::from_bytes(*user_id).to_string();
    if let Some(result) =
        crate::collab::authority::abort_attachment(ctx.connection_id, &user_id, &org_id, payload)
    {
        return result;
    }
    if let Some(result) =
        crate::collab::authority::archive::abort(ctx.connection_id, &user_id, &org_id, payload)
    {
        return result;
    }
    let stager = crate::addon::files::store::Stager::Browser {
        user_id,
        connection_id: ctx.connection_id,
    };
    let released = crate::addon::files::store::abort_upload(
        &org_id,
        &payload.addon_id,
        &stager,
        &payload.upload_id,
    );
    Ok(MessageBody::AddonDocumentBody(
        AddonDocumentPayload::UploadAbortResponse(AddonDocumentUploadAbortResponse {
            upload_id: payload.upload_id.clone(),
            released,
        }),
    ))
}

/// One chunk of a dictation recording of a collab handle, held in memory;
/// the last chunk answers the reference `Transcribe` names.
fn recording_chunk(
    payload: &tentaflow_protocol::AddonDocumentUploadChunkRequest,
    handle: &crate::collab::handles::Handle,
    org_id: &str,
) -> Result<MessageBody, ProtocolError> {
    use crate::collab::tasks::{accept_recording_chunk, RecordingRefusal};
    let denied = || {
        ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "dictation upload not allowed",
        )
    };
    let exports = crate::collab::hooks::exports().ok_or_else(denied)?;
    let collab = crate::collab::hooks::decl_of(org_id, &payload.addon_id).ok_or_else(denied)?;
    let reference = accept_recording_chunk(
        &*exports,
        handle,
        &collab,
        &payload.upload_id,
        payload.seq,
        payload.total_chunks,
        &payload.mime,
        &payload.bytes,
        std::time::Instant::now(),
    )
    .map_err(|refusal| match refusal {
        RecordingRefusal::Denied => denied(),
        RecordingRefusal::TooLarge => ProtocolError::bad_request("recording too large"),
        RecordingRefusal::Sequence => ProtocolError::bad_request("upload chunk out of order"),
        RecordingRefusal::Busy => {
            ProtocolError::new(ProtocolErrorCode::RateLimited, "too many recordings held")
        }
    })?;
    Ok(MessageBody::AddonDocumentBody(
        AddonDocumentPayload::UploadChunkResponse(AddonDocumentUploadChunkResponse {
            upload_id: payload.upload_id.clone(),
            received_chunks: payload.seq + 1,
            received_bytes: 0,
            doc_ref: reference,
        }),
    ))
}

/// One chunk of an attachment of a collab document: staged like any file
/// store upload, the last chunk committed into the document's scope at once.
pub(crate) fn stage_attachment_chunk(
    payload: &tentaflow_protocol::AddonDocumentUploadChunkRequest,
    handle: &crate::collab::handles::Handle,
    org_id: &str,
) -> Result<MessageBody, ProtocolError> {
    let denied = || {
        ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "attachment upload not allowed",
        )
    };
    let exports = crate::collab::hooks::exports().ok_or_else(denied)?;
    let collab = crate::collab::hooks::decl_of(org_id, &payload.addon_id).ok_or_else(denied)?;
    let store =
        crate::collab::tasks::attachment_target(&*exports, handle, &collab).ok_or_else(denied)?;
    let stager = crate::addon::files::store::Stager::Browser {
        user_id: handle.user_id.clone(),
        connection_id: handle.connection_id,
    };
    let mut chunk = stage_into(payload, &store, org_id, stager).map_err(file_error)?;
    if let Some(staged_ref) = chunk.doc_ref.take() {
        let file_id = run_blocking(|| {
            crate::collab::tasks::commit_attachment(
                &*exports,
                handle,
                &store,
                &staged_ref,
                &payload.filename,
            )
        })
        .map_err(file_error)?;
        chunk.doc_ref = Some(file_id);
    }
    Ok(MessageBody::AddonDocumentBody(
        AddonDocumentPayload::UploadChunkResponse(chunk),
    ))
}

/// One chunk of a browser upload into a `[[file_store]]` of the addon.
fn stage_file_chunk(
    payload: &tentaflow_protocol::AddonDocumentUploadChunkRequest,
    store: &str,
    org_id: &str,
    user_id: String,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    use crate::addon::files::store::Stager;
    use crate::addon::host_functions::sql::{storage_authority, StorageAuthority};
    let connection_id = ctx.connection_id;
    let decl = crate::addon::storage_sql::open_addon_db(org_id, &payload.addon_id)
        .ok()
        .and_then(|pool| pool.file_store(store))
        .ok_or_else(|| ProtocolError::bad_request(format!("unknown file store '{store}'")))?;
    let db = &ctx.state.db;
    let unavailable =
        || ProtocolError::new(ProtocolErrorCode::NotFound, "file storage unavailable");
    match storage_authority(
        db,
        Some(&ctx.state.router),
        org_id,
        &payload.addon_id,
        &decl.table,
        "",
    ) {
        StorageAuthority::Unknown => return Err(unavailable()),
        StorageAuthority::Remote(node, mesh) => {
            let route = crate::collab::authority::Remote::new(db.clone(), node, mesh)
                .map_err(|_| unavailable())?;
            return crate::collab::authority::archive::upload(
                connection_id,
                &user_id,
                org_id,
                store,
                route,
                payload,
            );
        }
        StorageAuthority::Local => {}
    }
    let stager = Stager::Browser {
        user_id,
        connection_id,
    };
    let chunk = stage_into(payload, &decl, org_id, stager).map_err(file_error)?;
    Ok(MessageBody::AddonDocumentBody(
        AddonDocumentPayload::UploadChunkResponse(chunk),
    ))
}

pub(crate) fn file_error(e: crate::addon::files::FileError) -> ProtocolError {
    use crate::addon::files::FileError;
    match e {
        FileError::TooLargeOnPhone => {
            ProtocolError::bad_request("file too large to send from a phone")
        }
        FileError::TooLarge => ProtocolError::bad_request("file too large for this store"),
        FileError::MimeRefused => ProtocolError::new(
            ProtocolErrorCode::PolicyDenied,
            "file type not accepted by this store",
        ),
        FileError::QuotaExceeded | FileError::RateLimited => ProtocolError::new(
            ProtocolErrorCode::RateLimited,
            format!("upload rejected: {}", e.kind()),
        ),
        FileError::Invalid => ProtocolError::bad_request("upload chunk out of order"),
        other => ProtocolError::internal(format!("upload failed: {}", other.kind())),
    }
}

/// Stages one chunk into a file store; the last answers the staged reference.
pub(crate) fn stage_into(
    payload: &tentaflow_protocol::AddonDocumentUploadChunkRequest,
    decl: &crate::addon::files::FileStoreDecl,
    org_id: &str,
    stager: crate::addon::files::store::Stager,
) -> Result<AddonDocumentUploadChunkResponse, crate::addon::files::FileError> {
    use crate::addon::files::on_phone;
    use crate::addon::files::store::{stage_chunk, StageOutcome};
    let outcome = run_blocking(|| {
        stage_chunk(
            org_id,
            &payload.addon_id,
            decl,
            &stager,
            &payload.upload_id,
            payload.seq,
            payload.total_chunks,
            &payload.mime,
            &payload.bytes,
            on_phone(),
        )
    })?;
    let (received_bytes, doc_ref) = match outcome {
        StageOutcome::Buffered => (0, None),
        StageOutcome::Staged {
            staged_ref, size, ..
        } => (size, Some(staged_ref)),
    };
    Ok(AddonDocumentUploadChunkResponse {
        upload_id: payload.upload_id.clone(),
        received_chunks: payload.seq + 1,
        received_bytes,
        doc_ref,
    })
}
