// =============================================================================
// File: dispatch/addon_files.rs - the browser reads an addon file with a grant
// Purpose: `AddonFileReadRequest` names only a grant the addon minted
//          (`file_grant_v1`) during this user's action on this connection;
//          the handler resolves it, re-checks that the file row is still the
//          live one the grant was minted for (same digest) and returns up to
//          512 KiB of it. Bytes not on this node start a fetch for the
//          grant's user, and the reply says how far it got or which holder
//          is offline. A grant of another connection or user, an expired or
//          revoked one and a deleted file all read nothing.
// Example: AddonFileReadRequest { grant, offset: 0, len: 512 * 1024 }
// =============================================================================

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::{
    AddonDocumentPayload, AddonFileAvailability, AddonFileReadResponse, MessageBody, ProtocolError,
    ProtocolErrorCode, SessionAuth, ADDON_FILE_READ_MAX_BYTES,
};
use tentaflow_sdk_spec::FileAvailability;

use super::ui_channel::run_blocking;
use super::HandlerContext;
use crate::addon::files::{access, fetch, store};

fn wire_availability(availability: FileAvailability) -> AddonFileAvailability {
    match availability {
        FileAvailability::Local => AddonFileAvailability::Local,
        FileAvailability::Fetching => AddonFileAvailability::Fetching,
        FileAvailability::Remote => AddonFileAvailability::Remote,
        FileAvailability::Offline => AddonFileAvailability::Offline,
        FileAvailability::Deleted => AddonFileAvailability::Deleted,
        FileAvailability::NotFound => AddonFileAvailability::NotFound,
    }
}

fn not_found() -> ProtocolError {
    ProtocolError::new(ProtocolErrorCode::NotFound, "file not found")
}

#[handler(variant = "AddonDocumentFileReadRequest", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub fn addon_file_read(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::AddonDocumentBody(AddonDocumentPayload::FileReadRequest(request)) = req else {
        return Err(ProtocolError::bad_request("expected AddonFileReadRequest"));
    };
    if request.len == 0 || request.len > ADDON_FILE_READ_MAX_BYTES {
        return Err(ProtocolError::bad_request("len must be 1..=524288"));
    }
    let SessionAuth::UserSession { user_id, .. } = &ctx.session else {
        return Err(ProtocolError::new(
            ProtocolErrorCode::AuthRequired,
            "user session required",
        ));
    };
    let user_id = uuid::Uuid::from_bytes(*user_id).to_string();
    let binding =
        access::resolve(&request.grant, ctx.connection_id, &user_id).ok_or_else(not_found)?;
    // The grant names its org; a session of another org never reads it.
    if ctx
        .org_context
        .as_ref()
        .is_none_or(|org| org.org_id != binding.org_id)
    {
        return Err(not_found());
    }
    // A disabled addon serves no file, whatever grant is still held.
    if crate::db::repository::get_addon_enabled(&ctx.state.db, &binding.addon_id)
        .ok()
        .flatten()
        != Some(true)
    {
        return Err(not_found());
    }
    let (offset, len) = (request.offset, request.len);
    let grant = request.grant.clone();
    let connection_id = ctx.connection_id;
    run_blocking(move || {
        let pool = crate::addon::storage_sql::open_addon_db(&binding.org_id, &binding.addon_id)
            .map_err(|_| not_found())?;
        let decl = pool.file_store(&binding.store).ok_or_else(not_found)?;
        let row = store::load_row(&binding.org_id, &binding.addon_id, &decl, &binding.file_id)
            .map_err(|_| not_found())?
            .filter(|row| row.sha256 == binding.sha256)
            .ok_or_else(not_found)?;
        let dir = store::files_dir(&binding.org_id, &binding.addon_id).map_err(|_| not_found())?;
        let seen = fetch::observe(
            &fetch::FileRef {
                org_id: &binding.org_id,
                addon_id: &binding.addon_id,
                decl: &decl,
                dir: &dir,
                row: &row,
            },
            Some(&binding.user_id),
        );
        let bytes = if seen.availability == FileAvailability::Local {
            let bytes =
                store::read_range(&dir, &row.sha256, offset, len).map_err(|_| not_found())?;
            store::touch(&dir, &row.sha256);
            bytes
        } else {
            Vec::new()
        };
        // A grant revoked while the bytes were read (its collab handle
        // closed) answers like one that never existed.
        if access::resolve(&grant, connection_id, &binding.user_id).is_none() {
            return Err(not_found());
        }
        Ok(MessageBody::AddonDocumentBody(
            AddonDocumentPayload::FileReadResponse(AddonFileReadResponse {
                availability: wire_availability(seen.availability),
                size: row.size,
                mime: row.mime,
                bytes,
                holder_node_id: seen.holder_node_id,
                holder_last_seen_ms: seen.holder_last_seen_ms,
                bytes_done: seen.bytes_done,
            }),
        ))
    })
}
