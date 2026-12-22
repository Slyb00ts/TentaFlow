// ===== File: addon/host_functions/files.rs - file_put_v1, file_commit_v1, file_read_v1, file_stat_v1, file_grant_v1, file_delete_v1 =====
//
// ABI (CBOR in and out, types in `tentaflow_sdk_spec::protocol::file_store`,
// the store must be a `[[file_store]]` of the manifest):
//   file_archive_v1 (in, in_len, out, cap, out_len)                    FileArchiveInput -> FileArchiveOutput file.read (+file.write on import)
//   file_put_v1     (in, in_len, chunk, chunk_len, out, cap, out_len)  FilePutInput -> FilePutOutput      file.write
//   file_commit_v1  (in, in_len, out, cap, out_len)                    FileCommitInput -> FileCommitOutput file.write
//   file_read_v1    (in, in_len, bytes, bytes_cap, bytes_len,
//                    meta, meta_cap, meta_len)                         FileReadInput -> FileReadOutput + bytes file.read
//   file_stat_v1    (in, in_len, out, cap, out_len)                    FileStatInput -> FileStatOutput     file.read
//   file_grant_v1   (in, in_len, out, cap, out_len)                    FileGrantInput -> FileGrantOutput   file.read
//   file_delete_v1  (in, in_len, out, cap, out_len)                    FileDeleteInput -> FileDeleteOutput file.write
//
// The author of a file and the user of a grant are the user of the call; a
// grant's connection is the one of the call's UI stamp. Audit rows carry
// ids, sizes and refusal kinds, never file names or bytes.

use tentaflow_sdk_spec::{
    FileArchiveAction, FileArchiveInput, FileAvailability, FileCommitInput, FileCommitOutput,
    FileDeleteInput, FileDeleteOutput, FileDeleteTarget, FileGrantInput, FileGrantOutput,
    FilePutInput, FilePutOutput, FileReadInput, FileReadOutput, FileStatEntry, FileStatInput,
    FileStatOutput, FILE_STAT_MAX_IDS,
};

use super::abi_helpers::{write_output_with_retry_semantics, PayloadKind};
use super::cbor_io::{read_input_cbor, write_cbor_capped};
use super::{audit_log, check_permission, get_memory, read_guest_bytes, AddonState, WasmCaller};
use crate::addon::errors::AbiError;
use crate::addon::files::store::{self, CommitRequest, StageOutcome, Stager};
use crate::addon::files::{access, archive, fetch, on_phone, quota_bytes, FileError, FileStoreDecl};
use crate::addon::ui_session::UiCallKind;

const PERM_READ: &str = "file.read";
const PERM_WRITE: &str = "file.write";

/// Bounded ZIP reader and writer, private to one authenticated UI panel.
/// File-bearing entries cross the same storage ACL and quota boundary as
/// individual reads and commits. Staging never grants write access.
pub fn file_archive_v1(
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
    let input: FileArchiveInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::Archive) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match declared_store(state, "file.archive", PERM_READ, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    if archive::needs_write(input.action) && !check_permission(state, PERM_WRITE, None) {
        return refuse(state, "file.archive", &input.store, &FileError::NotDeclared);
    }
    let org = org_of(state);
    let stamp = state.call_provenance.ui.as_ref().filter(|s| {
        matches!(
            s.kind,
            UiCallKind::Action | UiCallKind::ServerCall | UiCallKind::PanelOpen
        ) && !s.ticket.is_superseded()
            && s.org_id == org
    });
    let (Some(user), Some(stamp)) = (call_user(state), stamp) else {
        return refuse(state, "file.archive", &input.store, &FileError::NotUiCall);
    };
    let owner = archive::Owner {
        org,
        addon: state.addon_id.clone(),
        user: user.into(),
        connection: stamp.connection_id,
        panel: stamp.panel_id.clone(),
        epoch: stamp.panel_epoch,
        store: input.store,
    };
    let result = match super::sql::central_storage_target(
        state,
        &owner.org,
        &owner.addon,
        &decl.table,
        "",
    ) {
        Ok(None) => archive::execute(&owner, &decl, input.action, input.args, |scope, write| {
            !stamp.ticket.is_superseded()
                && (write
                    || access::user_may_read(&owner.addon, &owner.org, &decl.name, user, &[scope]))
        }),
        Ok(Some((node, mesh))) => {
            crate::collab::authority::Remote::new(state.db.clone(), node, mesh)
                .map_err(|_| FileError::RemoteStorage)
                .and_then(|route| {
                    crate::collab::authority::archive::execute(
                        &owner,
                        route,
                        input.action,
                        input.args,
                    )
                })
        }
        Err(_) => Err(FileError::RemoteStorage),
    };
    let reply = match result {
        Ok(reply) => reply,
        Err(e) => return refuse(state, "file.archive", &owner.store, &e),
    };
    if matches!(
        input.action,
        FileArchiveAction::Open | FileArchiveAction::Finish | FileArchiveAction::Commit
    ) {
        audit_log(
            state,
            "file.archive",
            Some("addon_file"),
            Some(&owner.store),
            "ok",
            None,
        );
    }
    write_cbor_capped(
        &memory,
        &mut caller,
        &reply,
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::Archive,
    )
}

/// Takes one chunk of bytes the addon produced itself (an export, a
/// thumbnail). The last chunk answers the staged reference `file_commit_v1`
/// turns into a file.
///
/// Returns 0 with `FilePutOutput`; `Permission` without "file.write" or for
/// an undeclared store or refused MIME type; `PayloadTooLarge` for a chunk
/// over 8 MiB or a file over the store's limit; `QuotaExceeded` with too
/// many unfinished uploads; `Operation` for an out-of-order chunk.
#[allow(clippy::too_many_arguments)]
pub fn file_put_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    chunk_ptr: i32,
    chunk_len: i32,
    out_ptr: i32,
    out_cap: i32,
    out_len_ptr: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: FilePutInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::DocumentMeta) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match store_decl(state, "file.put", PERM_WRITE, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let chunk = match read_guest_bytes(&memory, &caller, chunk_ptr, chunk_len) {
        Some(bytes) if bytes.len() <= store::MAX_PUT_CHUNK_BYTES => bytes.to_vec(),
        Some(_) => {
            return refuse(
                caller.data(),
                "file.put",
                &input.store,
                &FileError::TooLarge,
            )
        }
        None => return AbiError::Operation.as_i32(),
    };
    let state = caller.data();
    let outcome = store::stage_chunk(
        &org_of(state),
        &state.addon_id,
        &decl,
        &Stager::Addon,
        &input.upload_id,
        input.seq,
        input.total,
        &input.mime,
        &chunk,
        on_phone(),
    );
    let staged_ref = match outcome {
        Ok(StageOutcome::Buffered) => None,
        Ok(StageOutcome::Staged { staged_ref, .. }) => Some(staged_ref),
        Err(e) => return refuse(state, "file.put", &input.store, &e),
    };
    write_cbor_capped(
        &memory,
        &mut caller,
        &FilePutOutput { staged_ref },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::DocumentMeta,
    )
}

/// Turns a staged upload of this instance (one the browser staged only for
/// its own user) into a file of `scope_id`, which the addon chose after its
/// own access check. Idempotent by content and scope.
///
/// Returns 0 with `FileCommitOutput`; `NotFound` for a staged reference that
/// is not this instance's, not the user's or expired; `PayloadTooLarge` when
/// the mode cannot hold the size (a phone keeps to 64 MiB);
/// `QuotaExceeded` over the instance's storage limit or commit rate.
pub fn file_commit_v1(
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
    let input: FileCommitInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::DocumentMeta) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match store_decl(state, "file.commit", PERM_WRITE, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let org_id = org_of(state);
    let request = CommitRequest {
        org_id: &org_id,
        addon_id: &state.addon_id,
        decl: &decl,
        staged_ref: &input.staged_ref,
        scope_id: &input.scope_id,
        name: &input.name,
        mode: input.mode,
        user_id: call_user(state),
        quota_bytes: quota_bytes(&state.db, &state.addon_id),
        phone: on_phone(),
        guard: None,
    };
    let committed = match store::commit(&request) {
        Ok(v) => v,
        Err(e) => return refuse(state, "file.commit", &input.store, &e),
    };
    audit_log(
        state,
        "file.commit",
        Some("addon_file"),
        Some(&committed.file_id),
        "ok",
        None,
    );
    write_cbor_capped(
        &memory,
        &mut caller,
        &FileCommitOutput {
            file_id: committed.file_id,
            sha256: committed.sha256,
            size: committed.size,
            mode: committed.mode,
            availability: FileAvailability::Local,
        },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::DocumentMeta,
    )
}

/// Reads up to `max_len` (at most 4 MiB) bytes of a file from `offset`.
/// In a call with a user, the addon's `on_file_access` must grant that user
/// the file's scope first; a call without one reads what this node holds.
/// Never waits: bytes not here answer their availability and no bytes, and
/// for a call with a user a fetch from a holder starts (`Fetching`), or the
/// answer is `Offline` when no holder is reachable.
///
/// Returns 0 with the bytes in the first buffer (length on `bytes_len_ptr`)
/// and `FileReadOutput` in the second; `NotFound` for an unknown file, one
/// the user may not read, or a store of another declaration;
/// `OutputBufferTooSmall` with the needed length on the matching pointer.
#[allow(clippy::too_many_arguments)]
pub fn file_read_v1(
    mut caller: WasmCaller<'_, AddonState>,
    in_ptr: i32,
    in_len: i32,
    bytes_ptr: i32,
    bytes_cap: i32,
    bytes_len_ptr: i32,
    meta_ptr: i32,
    meta_cap: i32,
    meta_len_ptr: i32,
) -> i32 {
    let Some(memory) = get_memory(&mut caller) else {
        return AbiError::Operation.as_i32();
    };
    let input: FileReadInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::DocumentMeta) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match store_decl(state, "file.read", PERM_READ, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let org_id = org_of(state);
    let row = match store::load_row(&org_id, &state.addon_id, &decl, &input.file_id) {
        Ok(Some(row)) => row,
        Ok(None) => return refuse(state, "file.read", &input.file_id, &FileError::NotFound),
        Err(e) => return refuse(state, "file.read", &input.file_id, &e),
    };
    if let Some(user_id) = call_user(state) {
        if !access::user_may_read(
            &state.addon_id,
            &org_id,
            &decl.name,
            user_id,
            &[&row.scope_id],
        ) {
            return refuse(state, "file.read", &input.file_id, &FileError::NotFound);
        }
    }
    let dir = match store::files_dir(&org_id, &state.addon_id) {
        Ok(dir) => dir,
        Err(e) => return refuse(state, "file.read", &input.file_id, &e),
    };
    let file = fetch::FileRef {
        org_id: &org_id,
        addon_id: &state.addon_id,
        decl: &decl,
        dir: &dir,
        row: &row,
    };
    let availability = fetch::observe(&file, call_user(state)).availability;
    let bytes = if availability == FileAvailability::Local {
        match store::read_range(
            &dir,
            &row.sha256,
            input.offset,
            input.max_len.min(store::MAX_READ_BYTES),
        ) {
            Ok(bytes) => {
                store::touch(&dir, &row.sha256);
                bytes
            }
            Err(e) => return refuse(state, "file.read", &input.file_id, &e),
        }
    } else {
        Vec::new()
    };
    let code = write_output_with_retry_semantics(
        &memory,
        &mut caller,
        &bytes,
        bytes_ptr,
        bytes_cap,
        bytes_len_ptr,
    );
    if code != AbiError::Ok.as_i32() {
        return code;
    }
    write_cbor_capped(
        &memory,
        &mut caller,
        &FileReadOutput {
            availability,
            size: row.size,
        },
        meta_ptr,
        meta_cap,
        meta_len_ptr,
        PayloadKind::DocumentMeta,
    )
}

/// Availability of up to 256 files, for the addon's UI state.
///
/// Returns 0 with `FileStatOutput` (one entry per id, in order; `NotFound`
/// for an id the store does not hold); `Operation` above 256 ids.
pub fn file_stat_v1(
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
    let input: FileStatInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::DocumentMeta) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match store_decl(state, "file.stat", PERM_READ, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    if input.file_ids.len() > FILE_STAT_MAX_IDS {
        return refuse(state, "file.stat", &input.store, &FileError::Invalid);
    }
    let org_id = org_of(state);
    let dir = match store::files_dir(&org_id, &state.addon_id) {
        Ok(dir) => dir,
        Err(e) => return refuse(state, "file.stat", &input.store, &e),
    };
    let mut entries = Vec::with_capacity(input.file_ids.len());
    for file_id in input.file_ids {
        let row = match store::load_row(&org_id, &state.addon_id, &decl, &file_id) {
            Ok(row) => row,
            Err(e) => return refuse(state, "file.stat", &input.store, &e),
        };
        let entry = match row {
            None => FileStatEntry {
                file_id,
                availability: FileAvailability::NotFound,
                holder_node_id: None,
                holder_last_seen_ms: None,
                bytes_done: None,
            },
            Some(row) => {
                let seen = fetch::observe(
                    &fetch::FileRef {
                        org_id: &org_id,
                        addon_id: &state.addon_id,
                        decl: &decl,
                        dir: &dir,
                        row: &row,
                    },
                    None,
                );
                FileStatEntry {
                    file_id,
                    availability: seen.availability,
                    holder_node_id: seen.holder_node_id,
                    holder_last_seen_ms: seen.holder_last_seen_ms,
                    bytes_done: seen.bytes_done,
                }
            }
        };
        entries.push(entry);
    }
    write_cbor_capped(
        &memory,
        &mut caller,
        &FileStatOutput { entries },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::DocumentMeta,
    )
}

/// Mints a 10-minute read grant of a live file for the user and connection
/// of the calling browser action or panel open; the addon calls it for a
/// file its own access check lets that user see.
///
/// Returns 0 with `FileGrantOutput`; `Permission` outside a live UI call
/// (tick, event, job, background work, superseded call); `NotFound` for an
/// unknown or deleted file.
pub fn file_grant_v1(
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
    let input: FileGrantInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::DocumentMeta) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match store_decl(state, "file.grant", PERM_READ, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let stamp = state
        .call_provenance
        .ui
        .clone()
        .filter(|s| match s.kind {
            UiCallKind::Action | UiCallKind::ServerCall | UiCallKind::PanelOpen => true,
            UiCallKind::AuthReplay | UiCallKind::StreamCompletion | UiCallKind::Background => false,
        })
        .filter(|s| !s.ticket.is_superseded());
    let (Some(user_id), Some(stamp)) = (call_user(state), stamp) else {
        return refuse(state, "file.grant", &input.file_id, &FileError::NotUiCall);
    };
    let org_id = org_of(state);
    let row = match store::load_row(&org_id, &state.addon_id, &decl, &input.file_id) {
        Ok(Some(row)) if !row.deleted => row,
        Ok(Some(_)) => return refuse(state, "file.grant", &input.file_id, &FileError::Deleted),
        Ok(None) => return refuse(state, "file.grant", &input.file_id, &FileError::NotFound),
        Err(e) => return refuse(state, "file.grant", &input.file_id, &e),
    };
    let minted = access::mint(access::GrantBinding {
        connection_id: stamp.connection_id,
        user_id: user_id.to_string(),
        org_id,
        addon_id: state.addon_id.clone(),
        store: decl.name.clone(),
        file_id: row.id.clone(),
        scope_id: row.scope_id,
        sha256: row.sha256,
        collab_handle: None,
    });
    let (grant, expires_ms) = match minted {
        Ok(v) => v,
        Err(e) => return refuse(state, "file.grant", &input.file_id, &e),
    };
    audit_log(
        state,
        "file.grant",
        Some("addon_file"),
        Some(&row.id),
        "ok",
        None,
    );
    write_cbor_capped(
        &memory,
        &mut caller,
        &FileGrantOutput { grant, expires_ms },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::DocumentMeta,
    )
}

/// Tombstones a file or every file of a scope (replicated); the bytes leave
/// each node with its sweep, and live grants of them stop reading at once.
///
/// Returns 0 with `FileDeleteOutput` (how many were live).
pub fn file_delete_v1(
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
    let input: FileDeleteInput =
        match read_input_cbor(&memory, &caller, in_ptr, in_len, PayloadKind::DocumentMeta) {
            Ok(v) => v,
            Err(e) => return e.as_i32(),
        };
    let state = caller.data();
    let decl = match store_decl(state, "file.delete", PERM_WRITE, &input.store) {
        Ok(decl) => decl,
        Err(code) => return code,
    };
    let org_id = org_of(state);
    let actor = call_user(state).unwrap_or("system");
    let deleted = match store::delete(&org_id, &state.addon_id, &decl, &input.target, actor) {
        Ok(n) => n,
        Err(e) => return refuse(state, "file.delete", &input.store, &e),
    };
    let target_id = match &input.target {
        FileDeleteTarget::File { file_id } => {
            access::revoke_file(&org_id, &state.addon_id, &decl.name, file_id);
            file_id
        }
        FileDeleteTarget::Scope { scope_id } => {
            access::revoke_scope(&org_id, &state.addon_id, &decl.name, scope_id, None);
            scope_id
        }
    };
    audit_log(
        state,
        "file.delete",
        Some("addon_file"),
        Some(target_id),
        "ok",
        None,
    );
    write_cbor_capped(
        &memory,
        &mut caller,
        &FileDeleteOutput { deleted },
        out_ptr,
        out_cap,
        out_len_ptr,
        PayloadKind::DocumentMeta,
    )
}

/// The permission, the declaration and local SQL storage every file call
/// needs. `Err` carries the ABI code, after the audit row.
fn declared_store(
    state: &AddonState,
    action: &str,
    permission: &str,
    store: &str,
) -> Result<FileStoreDecl, i32> {
    if !check_permission(state, permission, None) {
        return Err(refuse(state, action, store, &FileError::NotDeclared));
    }
    let Some(decl) = state
        .manifest
        .file_stores
        .iter()
        .find(|decl| decl.name == store)
        .cloned()
    else {
        return Err(refuse(state, action, store, &FileError::NotDeclared));
    };
    Ok(decl)
}

fn store_decl(
    state: &AddonState,
    action: &str,
    permission: &str,
    store: &str,
) -> Result<FileStoreDecl, i32> {
    let decl = declared_store(state, action, permission, store)?;
    let org_id = org_of(state);
    if !matches!(
        super::sql::central_storage_target(state, &org_id, &state.addon_id, &decl.table, ""),
        Ok(None)
    ) {
        return Err(refuse(state, action, store, &FileError::RemoteStorage));
    }
    Ok(decl)
}

/// The user of a call; `None` for a system call.
fn call_user(state: &AddonState) -> Option<&str> {
    if state.is_system_call {
        None
    } else {
        state.user_id.as_deref()
    }
}

fn refuse(state: &AddonState, action: &str, resource_id: &str, error: &FileError) -> i32 {
    audit_log(
        state,
        action,
        Some("addon_file"),
        Some(resource_id),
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
