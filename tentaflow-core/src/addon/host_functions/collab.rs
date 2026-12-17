// ===== File: addon/host_functions/collab.rs - collab_open_v1, collab_apply_v1, collab_revoke_v1 =====
//
// ABI (all `(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`, CBOR in
// and out, types in `tentaflow_sdk_spec::protocol::collab`, permission
// "collab", the addon must declare `[[collab_store]]`):
//   collab_open_v1    CollabOpenInput   -> CollabOpenOutput   (UI calls only)
//   collab_apply_v1   CollabApplyInput  -> CollabApplyOutput
//   collab_revoke_v1  CollabRevokeInput -> CollabRevokeOutput
//
// The user of a handle and the author of a write are the user of the call
// (`AddonState::user_id`, set by the host), the connection is the one of the
// call's UI stamp; neither comes from the input. Audit rows and logs carry
// ids, sizes and refusal kinds, never document text.

use std::sync::Arc;

use tentaflow_sdk_spec::protocol::sql::SqlStatement;
use tentaflow_sdk_spec::{
    CollabApplyInput, CollabApplyOutput, CollabOpenInput, CollabOpenOutput, CollabRevokeInput,
    CollabRevokeOutput,
};

use super::abi_helpers::PayloadKind;
use super::cbor_io::{read_input_cbor, write_cbor_capped};
use super::{audit_via_outbox, check_permission, get_memory, AddonState, WasmCaller};
use crate::addon::errors::AbiError;
use crate::addon::ui_session::UiCallKind;
use crate::collab::store::{CreateRow, UpdateKind};
use crate::collab::handles::PanelRef;
use crate::collab::{self, CollabError, CollabStoreDecl, OpenRequest, RoomKey, WriteRequest};

const PERM_COLLAB: &str = "collab";

/// Opens a handle on a document of the addon's collab store for the user and
/// connection of the calling browser action or panel open, and queues its
/// `Hello` on that connection.
///
/// Returns 0 with `CollabOpenOutput` written; `Permission` without "collab"
/// or without a `[[collab_store]]`; `Operation` outside a live UI call (tick,
/// event, job, background work, superseded call), for a malformed input or a
/// `create_row` that is not SQL parameters; `NoAvailableTarget` when the
/// instance keeps its SQL on another node; `QuotaExceeded` at the room or
/// handle limits; `OutputBufferTooSmall` per the retry contract.
pub fn collab_open_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: CollabOpenInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match collab_decl(state, "collab.open", &input.doc_id) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    // Only a browser action or panel open of a live call names the screen a
    // handle belongs to: never a tick, an event, a job or a stream.
    let stamp = state
        .call_provenance
        .ui
        .clone()
        .filter(|s| matches!(s.kind, UiCallKind::Action | UiCallKind::PanelOpen))
        .filter(|s| !s.ticket.is_superseded());
    // The panel epoch is checked again where the handle registers, against
    // the mirror of the connection's committed panels (`collab::open`).
    let (Some(user_id), false, Some(stamp)) = (state.user_id.clone(), state.is_system_call, stamp)
    else {
        return refuse(state, "collab.open", &input.doc_id, &CollabError::NotUiCall);
    };
    let create_row = match input.create_row.map(create_row_of).transpose() {
        Ok(v) => v,
        Err(e) => return refuse(state, "collab.open", &input.doc_id, &e),
    };
    let request = OpenRequest {
        key: room_key(state, &input.doc_id),
        decl,
        name: display_name(state, &user_id),
        user_id,
        connection_id: stamp.connection_id,
        panel: PanelRef {
            addon_id: state.addon_id.clone(),
            panel_id: stamp.panel_id.clone(),
            epoch: stamp.panel_epoch,
        },
        // `on_panel_open` may open a handle before its shell is committed;
        // an action needs the shell.
        accept_opening: stamp.kind == UiCallKind::PanelOpen,
        access: input.access,
        create_row,
    };
    let (handle, client_id) = match collab::global().open(request) {
        Ok(v) => v,
        Err(e) => return refuse(state, "collab.open", &input.doc_id, &e),
    };
    audit_via_outbox(
        state,
        "collab.open",
        Some("collab_doc"),
        Some(&input.doc_id),
        crate::audit::RiskClass::Unclassified,
        "ok",
        None,
    );
    write_cbor_capped(
        &memory,
        &mut caller,
        &CollabOpenOutput { handle, client_id },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// Writes content into a document without a client (tools, flow blocks,
/// jobs, imports): `Create` into an empty document, `Append` after the last
/// block, `Replace` by a diff against the materialization `base_sha256`
/// names (`Stale` when the document moved on). The author is the calling
/// user, `system` for a call without one.
///
/// Returns 0 with `CollabApplyOutput`; `Permission` as for open;
/// `PayloadTooLarge` for markdown over 1 MiB or an update over 4 MiB;
/// `Operation` for `Replace` without a base, an update inserting under a
/// client id the document knows, or content the store refuses;
/// `NoAvailableTarget` for remote SQL storage.
pub fn collab_apply_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: CollabApplyInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match collab_decl(state, "collab.apply", &input.doc_id) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let create_row = match input.create_row.map(create_row_of).transpose() {
        Ok(v) => v,
        Err(e) => return refuse(state, "collab.apply", &input.doc_id, &e),
    };
    let request = WriteRequest {
        key: room_key(state, &input.doc_id),
        decl,
        author: state
            .user_id
            .clone()
            .unwrap_or_else(|| "system".to_string()),
        kind: UpdateKind::Write,
        content: input.content.into(),
        mode: input.mode,
        base_sha256: input.base_sha256,
        create_row,
        title: input.title,
        insert_at: None,
        selection: None,
        via: None,
        dictated: false,
        version: None,
    };
    let (status, content_sha256) = match collab::global().write(request) {
        Ok(v) => v,
        Err(e) => return refuse(state, "collab.apply", &input.doc_id, &e),
    };
    audit_via_outbox(
        state,
        "collab.apply",
        Some("collab_doc"),
        Some(&input.doc_id),
        crate::audit::RiskClass::Unclassified,
        "ok",
        None,
    );
    write_cbor_capped(
        &memory,
        &mut caller,
        &CollabApplyOutput {
            status,
            content_sha256,
        },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// Closes the handles of a document at once (of one user, or all), each
/// with `Closed{revoked}`: the addon calls it when it withdraws access.
///
/// Returns 0 with `CollabRevokeOutput`; `Permission` as for open.
pub fn collab_revoke_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: CollabRevokeInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::ServiceCall) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match collab_decl(state, "collab.revoke", &input.doc_id) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let closed = collab::global().revoke(&room_key(state, &input.doc_id), input.user_id.as_deref());
    // The document is the scope of its attachments: what the user may no
    // longer edit, the browser may no longer read either.
    if let Some(store) = &decl.file_store {
        crate::addon::files::access::revoke_scope(
            &org_of(state),
            &state.addon_id,
            store,
            &input.doc_id,
            input.user_id.as_deref(),
        );
    }
    audit_via_outbox(
        state,
        "collab.revoke",
        Some("collab_doc"),
        Some(&input.doc_id),
        crate::audit::RiskClass::Unclassified,
        "ok",
        None,
    );
    write_cbor_capped(
        &memory,
        &mut caller,
        &CollabRevokeOutput { closed },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::ServiceCall,
    )
}

/// The permission, the declaration and local SQL storage every collab call
/// needs. `Err` carries the ABI code, after the audit row.
fn collab_decl(
    state: &AddonState,
    action: &str,
    doc_id: &str,
) -> Result<Arc<CollabStoreDecl>, i32> {
    if !check_permission(state, PERM_COLLAB, None) {
        return Err(refuse(state, action, doc_id, &CollabError::NotDeclared));
    }
    let Some(decl) = state.manifest.collab_store.clone() else {
        return Err(refuse(state, action, doc_id, &CollabError::NotDeclared));
    };
    let org_id = org_of(state);
    if super::sql::central_storage_target(state, &org_id, &state.addon_id, &decl.updates_table, "")
        .is_some()
    {
        return Err(refuse(state, action, doc_id, &CollabError::RemoteStorage));
    }
    Ok(Arc::new(decl))
}

/// The gate of a browser `Open` on `addon_id` (§2.2 step 2): the addon is
/// enabled and visible to the session, its user holds the declared
/// permission "collab", the addon declares a `[[collab_store]]` and keeps
/// its SQL on this node, in the session's org (`org_id`). Gives the store
/// and that org. Every refusal is the same `None`.
pub(crate) fn browser_open_gate(
    db: &crate::db::DbPool,
    router: Option<&Arc<crate::routing::router::Router>>,
    user_id: &str,
    is_admin: bool,
    org_id: &str,
    addon_id: &str,
) -> Option<(Arc<CollabStoreDecl>, String)> {
    let enabled = crate::db::repository::get_addon(db, addon_id)
        .ok()
        .flatten()
        .is_some_and(|a| a.is_enabled);
    if !enabled || !crate::addon::ui_session::session_sees_addon(db, addon_id, user_id, is_admin) {
        return None;
    }
    let exports = collab::hooks::exports()?;
    if !exports.permitted(addon_id, user_id, PERM_COLLAB) {
        return None;
    }
    let decl = exports.collab_store(addon_id)?;
    // Only SQL known to be on this node: a policy that cannot be read is no
    // proof of that.
    match super::sql::storage_authority(db, router, org_id, addon_id, &decl.updates_table, "") {
        super::sql::StorageAuthority::Local => Some((Arc::new(decl), org_id.to_owned())),
        super::sql::StorageAuthority::Remote(..) | super::sql::StorageAuthority::Unknown => None,
    }
}

fn refuse(state: &AddonState, action: &str, doc_id: &str, error: &CollabError) -> i32 {
    audit_via_outbox(
        state,
        action,
        Some("collab_doc"),
        Some(doc_id),
        crate::audit::RiskClass::Unclassified,
        "denied",
        Some(error.kind()),
    );
    error.as_abi().as_i32()
}

fn org_of(state: &AddonState) -> String {
    state
        .org_id
        .clone()
        .unwrap_or_else(|| crate::services::org::DEFAULT_ORG_ID.to_string())
}

fn room_key(state: &AddonState, doc_id: &str) -> RoomKey {
    RoomKey {
        org_id: org_of(state),
        addon_id: state.addon_id.clone(),
        doc_id: doc_id.to_owned(),
    }
}

fn create_row_of(statement: SqlStatement) -> Result<CreateRow, CollabError> {
    let params = statement
        .params
        .into_iter()
        .map(crate::addon::storage_sql_exec::sql_value_to_json)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| CollabError::Invalid)?;
    Ok(CreateRow {
        query: statement.query,
        params,
    })
}

/// Name shown beside a participant's cursor: the display name, the login
/// when there is none.
fn display_name(state: &AddonState, user_id: &str) -> String {
    let Ok(conn) = state.db.read() else {
        return String::new();
    };
    conn.query_row(
        "SELECT CASE WHEN display_name <> '' THEN display_name ELSE username END \
         FROM user_accounts WHERE id = ?1",
        [user_id],
        |row| row.get::<_, String>(0),
    )
    .unwrap_or_default()
}
