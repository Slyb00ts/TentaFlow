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
use crate::addon::storage_sql_exec::StorageSqlError;
use crate::addon::ui_session::UiCallKind;
use crate::collab::handles::PanelRef;
use crate::collab::store::{CreateRow, UpdateKind};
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
/// store cannot be reached; `QuotaExceeded` at the room or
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
    let (decl, remote) = match collab_decl(state, "collab.open", &input.doc_id) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let stamp = state.call_provenance.ui.as_ref().filter(|s| !s.ticket.is_superseded());
    let (Some(user_id), false, Some(stamp)) = (state.user_id.clone(), state.is_system_call, stamp)
    else {
        return refuse(state, "collab.open", &input.doc_id, &CollabError::NotUiCall);
    };
    // Only on_panel_open may open a handle before its shell commits.
    let accept_opening = match stamp.kind {
        UiCallKind::PanelOpen => true,
        UiCallKind::Action | UiCallKind::ServerCall => false,
        UiCallKind::AuthReplay | UiCallKind::StreamCompletion | UiCallKind::Background => {
            return refuse(state, "collab.open", &input.doc_id, &CollabError::NotUiCall);
        }
    };
    let create_row = match input.create_row.clone().map(create_row_of).transpose() {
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
        accept_opening,
        access: input.access,
        create_row,
    };
    let opened = match remote {
        Some(remote) => super::sql::run_async(remote.open_addon(request, input.clone())),
        None => collab::global().open(request),
    };
    let (handle, client_id) = match opened {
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
/// `NoAvailableTarget` when the store cannot be reached.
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
    let (decl, remote) = match collab_decl(state, "collab.apply", &input.doc_id) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let key = room_key(state, &input.doc_id);
    let doc_id = input.doc_id.clone();
    let written = match remote {
        Some(remote) => match state.user_id.clone().filter(|_| !state.is_system_call) {
            Some(user) => {
                // A process service task has its own persistent dispatch id.
                // Separate invocations of identical manual appends must not
                // collapse, so only a process can reuse a previously issued id.
                let process = (state.call_provenance.origin
                    == crate::flow_engine::dispatcher::FlowOrigin::Process)
                    .then(|| state.call_provenance.actor.as_ref()?.id())
                    .flatten();
                let renew = || {
                    store_location(
                        &state.db,
                        state.router.as_ref(),
                        &org_of(state),
                        &state.addon_id,
                        &doc_id,
                        &decl,
                        None,
                    )
                    .map(|(route, _)| route)
                };
                super::sql::run_async(remote.apply(key, user, input, process, renew))
            }
            None => Err(CollabError::Refused("unassigned_author")),
        },
        None => apply_input(
            key,
            decl,
            state
                .user_id
                .clone()
                .unwrap_or_else(|| "system".to_string()),
            input,
            None,
        ),
    };
    let (status, content_sha256) = match written {
        Ok(v) => v,
        Err(e) => return refuse(state, "collab.apply", &doc_id, &e),
    };
    audit_via_outbox(
        state,
        "collab.apply",
        Some("collab_doc"),
        Some(&doc_id),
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

pub(crate) fn apply_input(
    key: RoomKey,
    decl: Arc<CollabStoreDecl>,
    author: String,
    input: CollabApplyInput,
    receipt: Option<collab::store::Receipt>,
) -> Result<
    (
        tentaflow_sdk_spec::CollabApplyStatus,
        tentaflow_sdk_spec::Hash32,
    ),
    CollabError,
> {
    collab::global().write(WriteRequest {
        key,
        decl,
        author,
        receipt,
        kind: UpdateKind::Write,
        content: input.content.into(),
        mode: input.mode,
        base_sha256: input.base_sha256,
        create_row: input.create_row.map(create_row_of).transpose()?,
        title: input.title,
        insert_at: None,
        selection: None,
        via: None,
        dictated: false,
        version: None,
    })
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
    // Even after a policy change, local handles and file grants must die.
    let decl = match declared_store(state, "collab.revoke", &input.doc_id) {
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
    // Never let a peer name another user to disconnect. The authority
    // derives the affected handles from its own addon access decisions.
    let mut closed = closed;
    let key = room_key(state, &input.doc_id);
    match store_location(
        &state.db,
        state.router.as_ref(),
        &key.org_id,
        &key.addon_id,
        &key.doc_id,
        &decl,
        None,
    ) {
        Ok((Some(remote), _)) => {
            let Some(user) = state.user_id.clone().filter(|_| !state.is_system_call) else {
                return refuse(
                    state,
                    "collab.revoke",
                    &input.doc_id,
                    &CollabError::NotUiCall,
                );
            };
            match super::sql::run_async(remote.recheck(key, user)) {
                Ok(count) => closed = closed.saturating_add(count),
                Err(error) => return refuse(state, "collab.revoke", &input.doc_id, &error),
            }
        }
        Ok((None, _)) => {}
        Err(error) => {
            return refuse(
                state,
                "collab.revoke",
                &input.doc_id,
                &CollabError::Write(error),
            )
        }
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

fn declared_store(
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
    Ok(Arc::new(decl))
}

fn collab_decl(
    state: &AddonState,
    action: &str,
    doc_id: &str,
) -> Result<(Arc<CollabStoreDecl>, Option<collab::authority::Remote>), i32> {
    let decl = declared_store(state, action, doc_id)?;
    let (remote, _) = store_location(
        &state.db,
        state.router.as_ref(),
        &org_of(state),
        &state.addon_id,
        doc_id,
        &decl,
        None,
    )
    .map_err(|error| refuse(state, action, doc_id, &CollabError::Write(error)))?;
    Ok((decl, remote))
}

pub(crate) fn local_store(
    db: &crate::db::DbPool,
    router: Option<&Arc<crate::routing::router::Router>>,
    org_id: &str,
    addon_id: &str,
    doc_id: &str,
    decl: &CollabStoreDecl,
    transaction: Option<rusqlite::Transaction<'_>>,
    authorization_epoch: Option<u64>,
) -> Result<(), StorageSqlError> {
    let locate = || {
        store_location(
            db,
            router,
            org_id,
            addon_id,
            doc_id,
            decl,
            transaction.as_deref(),
        )
    };
    let (location, epoch) = match locate() {
        // Retry once on an epoch change. A persistent failure still denies access.
        Err(StorageSqlError::UnknownAuthority) => locate()?,
        result => result?,
    };
    if location.is_some() {
        return Err(StorageSqlError::RemoteStorage);
    }
    if authorization_epoch.is_some_and(|expected| expected != epoch) {
        return Err(StorageSqlError::UnknownAuthority);
    }
    if let Some(tx) = transaction {
        crate::addon::storage_sql_exec::commit_at_epoch(db, org_id, epoch, tx)?;
    }
    Ok(())
}

pub(crate) fn store_location(
    db: &crate::db::DbPool,
    router: Option<&Arc<crate::routing::router::Router>>,
    org_id: &str,
    addon_id: &str,
    doc_id: &str,
    decl: &CollabStoreDecl,
    transaction: Option<&rusqlite::Connection>,
) -> Result<(Option<collab::authority::Remote>, u64), StorageSqlError> {
    use super::sql::StorageAuthority;
    let _timer = crate::services::pipeline_rate::timer("collab.storage", addon_id);
    let (before, configured) =
        crate::db::repository::sql_policy_snapshot(db, org_id, addon_id, true)
            .map_err(|_| StorageSqlError::UnknownAuthority)?;
    let files = if decl.file_store.is_some() {
        Some(
            collab::tasks::attachment_store(org_id, addon_id, decl)
                .ok_or(StorageSqlError::UnknownAuthority)?,
        )
    } else {
        None
    };
    if !configured {
        // With no rules for this instance there is no physical row policy
        // to discover. Do not queue behind a migration just to read rowid.
        if transaction.is_none()
            && files.is_none()
            && crate::addon::storage_sql::get_addon_pool(org_id, addon_id).is_none()
        {
            return Err(StorageSqlError::UnknownAuthority);
        }
        return Ok((None, before));
    }
    let locate = |table: &str, id: &str| {
        super::sql::storage_authority(db, router, org_id, addon_id, table, id)
    };
    let remote = match locate(&decl.parent_table, "") {
        StorageAuthority::Local => None,
        StorageAuthority::Remote(node, mesh) => {
            Some(collab::authority::Remote::new(db.clone(), node, mesh)?)
        }
        StorageAuthority::Unknown => return Err(StorageSqlError::UnknownAuthority),
    };
    let agree = |table: &str, id: &str| match (&remote, locate(table, id)) {
        (None, StorageAuthority::Local) => Ok(()),
        (Some(remote), StorageAuthority::Remote(peer, _)) if remote.peer == peer => Ok(()),
        (_, StorageAuthority::Unknown) => Err(StorageSqlError::UnknownAuthority),
        _ => Err(StorageSqlError::RemoteStorage),
    };
    if !doc_id.is_empty() {
        agree(&decl.parent_table, doc_id)?;
    }
    for table in decl.core_tables() {
        agree(table, "")?;
    }
    if let Some(files) = files {
        agree(&files.table, "")?;
    }
    // A session node must never read a local replica just to discover
    // the authority's rowid. The authority checks its own physical row.
    if remote.is_none() {
        let pooled;
        let conn = match transaction {
            Some(conn) => conn,
            None => {
                let pool = crate::addon::storage_sql::get_addon_pool(org_id, addon_id)
                    .ok_or(StorageSqlError::UnknownAuthority)?;
                pooled = pool.get().map_err(|_| StorageSqlError::UnknownAuthority)?;
                &pooled
            }
        };
        if let Some(id) = collab::store::parent_rowid(conn, decl, doc_id)
            .map_err(|_| StorageSqlError::UnknownAuthority)?
        {
            agree(&decl.parent_table, &id.to_string())?;
        }
    }
    if crate::db::repository::get_sync_permission_epoch(db, org_id).ok() != Some(before) {
        return Err(StorageSqlError::UnknownAuthority);
    }
    Ok((remote, before))
}

/// The gate of a browser `Open` on `addon_id` (§2.2 step 2): the addon is
/// enabled and visible to the session, its user holds the declared
/// permission "collab" and the entire store resolves to one location
/// within this session's org. Initial opens mask all reasons, but an
/// existing session must distinguish revocation from a route change.
pub(crate) fn browser_open_gate(
    db: &crate::db::DbPool,
    router: Option<&Arc<crate::routing::router::Router>>,
    user_id: &str,
    org_id: &str,
    addon_id: &str,
    doc_id: &str,
) -> Result<collab::handles::OpenTarget, tentaflow_sdk_spec::CollabCloseReason> {
    use tentaflow_sdk_spec::CollabCloseReason::{RemoteStorage, Revoked, Unavailable};
    let exports = collab::hooks::exports().ok_or(Unavailable)?;
    if !exports
        .permitted(addon_id, org_id, user_id, &[PERM_COLLAB])
        .map_err(|_| Unavailable)?
    {
        return Err(Revoked);
    }
    let decl = collab::hooks::decl_of(org_id, addon_id).ok_or(Unavailable)?;
    let (remote, _) =
        store_location(db, router, org_id, addon_id, doc_id, &decl, None).map_err(|error| {
            match error {
                StorageSqlError::RemoteStorage => RemoteStorage,
                _ => Unavailable,
            }
        })?;
    Ok((decl, org_id.to_owned(), remote))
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

pub(crate) fn create_row_of(statement: SqlStatement) -> Result<CreateRow, CollabError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collab_rejects_split_storage_when_authority_cannot_be_resolved() {
        crate::addon::fs_sandbox::with_tmp_home(|| {
            let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
            let decl = collab::tests::decl();
            let (pool, key) = collab::tests::addon("collab-policy");
            let local = |doc| {
                local_store(
                    &db,
                    None,
                    &key.org_id,
                    &key.addon_id,
                    doc,
                    &decl,
                    None,
                    None,
                )
                .is_ok()
            };
            assert!(local("draft"));
            pool.get()
                .unwrap()
                .execute_batch("INSERT INTO docs(rowid,id) VALUES (7,'a'),(8,'b')")
                .unwrap();
            let conn = db.write().unwrap();
            conn.execute(
                "INSERT INTO sync_nodes(node_id, public_key) VALUES('remote', 'remote')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sync_policies(policy_id, org_id, addon_id, resource_type, mode, authority_node_id)
                 VALUES('docs-parent', ?1, ?2, ?3, 'authority_write', 'remote')",
                rusqlite::params![key.org_id, key.addon_id, decl.parent_table],
            )
            .unwrap();
            drop(conn);
            assert!(!local("a"));
            for resource in ["a", "7"] {
                db.write()
                    .unwrap()
                    .execute(
                        "UPDATE sync_policies SET resource_id=?1 WHERE policy_id='docs-parent'",
                        [resource],
                    )
                    .unwrap();
                assert!(!local("a"));
                assert!(local("b"));
            }
            crate::addon::storage_sql::close_addon_db(&key.org_id, &key.addon_id);
            let unavailable = local_store(
                &db,
                None,
                &key.org_id,
                &key.addon_id,
                "b",
                &decl,
                None,
                None,
            )
            .unwrap_err();
            assert!(CollabError::Write(unavailable).is_retryable());
            assert!(
                crate::addon::storage_sql::get_addon_pool(&key.org_id, &key.addon_id).is_none()
            );
        });
    }
}
