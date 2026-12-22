// =============================================================================
// File: addon/files/replicate.rs - bytes of replicated addon files in the ledger
// Purpose: the sending side hands the bytes of a `Replicated` file to the
//          Sync Ledger as chunk + manifest operations of the addon instance,
//          routed like the file's metadata row; the receiving side keeps the
//          chunks under the instance's `incoming/` and, once the manifest
//          proved size and SHA-256, the blob under `blobs/`. The paths come
//          from the operation's org, addon and validated digest only.
// Example: replicate::replicate_file(org, addon, &decl, &row, &path, Some(user));
// =============================================================================

use std::path::{Path, PathBuf};

use super::store::{self, BlobOrigin, FileRow};
use super::FileStoreDecl;
use crate::sync::ledger::{LedgerResult, SyncLedgerError};
use crate::sync::runtime::BlobRoute;

/// Ledgers the bytes of `row`. A failure is logged and leaves the file
/// local: the row already replicates, and a reader on another node fetches
/// the bytes from this one over the mesh (`fetch.rs`).
pub fn replicate_file(
    org_id: &str,
    addon_id: &str,
    decl: &FileStoreDecl,
    row: &FileRow,
    path: &Path,
    actor: Option<&str>,
) {
    let capture = crate::sync::blob_capture::BlobWriteCapture::new(
        org_id,
        format!("addon-file:{addon_id}:{}", row.id),
        row.sha256.clone(),
        row.mime.clone(),
        row.size,
        path.to_string_lossy().into_owned(),
        actor.map(str::to_string),
    );
    let route = BlobRoute::AddonFile {
        addon_id: addon_id.to_string(),
        store: decl.name.clone(),
        table: decl.table.clone(),
        file_id: row.id.clone(),
    };
    if let Err(error) = crate::sync::runtime::record_addon_file(capture, route) {
        tracing::warn!(
            addon_id,
            file_id = %row.id,
            %error,
            "file store: bytes not ledgered"
        );
    }
}

fn runtime_error(error: super::FileError) -> SyncLedgerError {
    SyncLedgerError::Runtime(format!("addon file store: {}", error.kind()))
}

/// Chunk directory and blob path of a replicated file of an instance.
pub fn incoming_paths(org_id: &str, addon_id: &str, sha: &str) -> LedgerResult<(PathBuf, PathBuf)> {
    let dir = store::files_dir(org_id, addon_id).map_err(runtime_error)?;
    Ok((store::incoming_dir(&dir, sha), store::blob_path(&dir, sha)))
}

/// The manifest of a replicated file proved its bytes: the instance's index
/// learns them. Called with the instance lock held.
pub fn bytes_arrived(org_id: &str, addon_id: &str, sha: &str, size: u64) -> LedgerResult<()> {
    let dir = store::files_dir(org_id, addon_id).map_err(runtime_error)?;
    let index = store::open_index(&dir).map_err(runtime_error)?;
    store::record_blob(&index, sha, size, BlobOrigin::Replicated).map_err(runtime_error)
}

/// What this node's copy of a store table says about a file, for the
/// compaction of its ledgered bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Live,
    Deleted,
    /// The row has not reached this node (yet).
    Missing,
    /// No instance here, or `table` is not one of its file stores.
    NoStore,
}

/// The state of `file_id` in the store whose table is `table`. Never
/// creates the instance's database.
pub fn file_state(org_id: &str, addon_id: &str, table: &str, file_id: &str) -> FileState {
    let present = crate::addon::fs_sandbox::addon_data_dir_no_create(org_id, addon_id)
        .is_ok_and(|dir| dir.join("data.db").is_file());
    if !present {
        return FileState::NoStore;
    }
    let Ok(pool) = crate::addon::storage_sql::open_addon_db(org_id, addon_id) else {
        return FileState::Missing;
    };
    let Some(decl) = pool
        .file_stores()
        .iter()
        .find(|d| d.table == table)
        .cloned()
    else {
        return FileState::NoStore;
    };
    match store::load_row(org_id, addon_id, &decl, file_id) {
        Ok(Some(row)) if row.deleted => FileState::Deleted,
        Ok(Some(_)) => FileState::Live,
        _ => FileState::Missing,
    }
}
