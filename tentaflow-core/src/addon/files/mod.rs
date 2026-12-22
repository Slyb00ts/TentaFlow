// =============================================================================
// File: addon/files/mod.rs - the addon file store (Notes N4, P4d)
// Purpose: an addon declares `[[file_store]]` stores; a file is a metadata row
//          Core writes into the store's table (replicated by the ordinary SQL
//          path) plus bytes on this node's disk addressed by their SHA-256.
//          A `Replicated` file sends its bytes through the Sync Ledger to
//          every node the row goes to (`replicate.rs`); an `OnDemand` file
//          keeps them on the node that took them, and a reader elsewhere
//          fetches them over the mesh (`fetch.rs` asks, `serve.rs` answers),
//          which also repairs a replicated file whose ledger bytes are
//          missing. Fetched bytes are a cache evicted under the instance's
//          quota (`cache.rs`). Bytes are read by the addon (`file_read_v1`)
//          or by the browser with a grant the addon minted (`access.rs`).
//          Tombstones and a per-node sweep remove bytes (`gc.rs`).
// Example: let mode = decl.resolve_mode(size, None, files::on_phone())?;
// =============================================================================

pub mod access;
pub mod archive;
pub mod cache;
pub mod fetch;
pub mod gc;
pub mod replicate;
pub mod serve;
pub mod store;

use serde::{Deserialize, Serialize};
use tentaflow_sdk_spec::FileMode;

use crate::addon::errors::AbiError;

/// Largest replicated file: 64 Sync Ledger chunks of 1 MiB. A declaration
/// above it is refused when the addon is enabled.
pub const FILE_REPLICATE_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Largest file any store may declare.
pub const FILE_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// `[[file_store]]` entries one addon may declare.
pub const FILE_STORES_PER_ADDON: usize = 8;
/// Default of the admin setting `addon_file_storage_mb:<addon_id>`: the sum
/// of the live files of all stores of one instance.
pub const DEFAULT_FILE_STORAGE_MB: i64 = 10_240;
/// Settings key prefix of the per-instance file quota (MB, 0 = none).
pub const FILE_STORAGE_SETTING_PREFIX: &str = "addon_file_storage_mb:";
/// Ledger table of one replicated chunk of a file.
pub const FILE_CHUNK_TABLE: &str = "__tentaflow_file_chunk";
/// Ledger table of the manifest that completes a replicated file.
pub const FILE_MANIFEST_TABLE: &str = "__tentaflow_file_manifest";
/// Columns Core writes into a store table, with the SQLite type it expects;
/// the scope column comes on top. `deleted_at` alone may be NULL.
pub const STORE_COLUMNS: &[(&str, &str)] = &[
    ("id", "TEXT"),
    ("sha256", "TEXT"),
    ("size", "INTEGER"),
    ("mime", "TEXT"),
    ("name", "TEXT"),
    ("mode", "INTEGER"),
    ("origin_node_id", "TEXT"),
    ("author_user_id", "TEXT"),
    ("created_at", "INTEGER"),
    ("deleted_at", "INTEGER"),
];

/// How a store decides the mode of a new file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreMode {
    Replicated,
    OnDemand,
    /// Replicated up to `replicate_max_bytes`, on demand above.
    Auto,
}

impl StoreMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "replicated" => Some(Self::Replicated),
            "on_demand" => Some(Self::OnDemand),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replicated => "replicated",
            Self::OnDemand => "on_demand",
            Self::Auto => "auto",
        }
    }
}

/// `[[file_store]]` of an addon manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStoreDecl {
    /// Name the host functions use.
    pub name: String,
    /// Metadata table, written by Core only.
    pub table: String,
    /// Column of `table` naming the scope the addon checks access by.
    pub scope_column: String,
    pub mode: StoreMode,
    pub replicate_max_bytes: u64,
    pub max_file_bytes: u64,
    /// Accepted MIME types (`type/subtype`, `type/*`, `*/*`); empty = all.
    pub mime_allow: Vec<String>,
}

impl FileStoreDecl {
    pub fn mime_allowed(&self, mime: &str) -> bool {
        if self.mime_allow.is_empty() {
            return true;
        }
        let mime = mime.trim().to_ascii_lowercase();
        let major = mime.split('/').next().unwrap_or_default();
        self.mime_allow.iter().any(|allowed| {
            allowed == "*/*"
                || *allowed == mime
                || allowed
                    .strip_suffix("/*")
                    .is_some_and(|prefix| prefix == major)
        })
    }

    /// Largest file this node takes into the store. A phone serves files
    /// only in the foreground, so it never becomes the one holder of an
    /// on-demand file and keeps to what replicates.
    pub fn max_bytes(&self, phone: bool) -> u64 {
        if phone {
            self.max_file_bytes.min(FILE_REPLICATE_MAX_BYTES)
        } else {
            self.max_file_bytes
        }
    }

    /// The mode a file of `size` bytes gets. `OnDemand` is always allowed,
    /// `Replicated` only up to the store's threshold; on a phone every file
    /// up to [`FILE_REPLICATE_MAX_BYTES`] replicates and a larger one is
    /// refused.
    pub fn resolve_mode(
        &self,
        size: u64,
        requested: Option<FileMode>,
        phone: bool,
    ) -> Result<FileMode, FileError> {
        if size > self.max_bytes(phone) {
            return Err(if phone && size <= self.max_file_bytes {
                FileError::TooLargeOnPhone
            } else {
                FileError::TooLarge
            });
        }
        if phone {
            return Ok(FileMode::Replicated);
        }
        let fits = size <= self.replicate_max_bytes;
        match (requested, self.mode) {
            (Some(FileMode::OnDemand), _) => Ok(FileMode::OnDemand),
            (Some(FileMode::Replicated), _) if fits => Ok(FileMode::Replicated),
            (Some(FileMode::Replicated), _) => Err(FileError::TooLarge),
            (None, StoreMode::OnDemand) => Ok(FileMode::OnDemand),
            (None, StoreMode::Replicated) if fits => Ok(FileMode::Replicated),
            (None, StoreMode::Replicated) => Err(FileError::TooLarge),
            (None, StoreMode::Auto) if fits => Ok(FileMode::Replicated),
            (None, StoreMode::Auto) => Ok(FileMode::OnDemand),
        }
    }
}

/// The admin's limit on the live files of an instance, `None` = no limit.
/// An unreadable setting counts as the default, never as no limit.
pub fn quota_bytes(db: &crate::db::DbPool, addon_id: &str) -> Option<u64> {
    let key = format!("{FILE_STORAGE_SETTING_PREFIX}{addon_id}");
    let mb = crate::db::repository::get_setting(db, &key)
        .ok()
        .flatten()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(DEFAULT_FILE_STORAGE_MB);
    (mb > 0).then(|| (mb as u64).saturating_mul(1024 * 1024))
}

/// Whether this build runs on a phone (iOS, Android).
pub fn on_phone() -> bool {
    cfg!(any(target_os = "ios", target_os = "android"))
}

/// Id of the file holding `sha256` (hex) in `scope_id` of `store`: the same
/// content added to the same scope on two nodes is one row, the same content
/// in two scopes two rows.
pub fn file_id(store: &str, scope_id: &str, sha256: &str) -> String {
    hex::encode(tentaflow_richdoc::fields_digest(&[
        b"tentaflow.file.v1",
        store.as_bytes(),
        scope_id.as_bytes(),
        sha256.as_bytes(),
    ]))
}

/// A lowercase hex SHA-256.
pub fn valid_sha(sha: &str) -> bool {
    sha.len() == 64
        && sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Why a file call failed. Never carries file names or bytes.
#[derive(Debug, Clone, PartialEq, Eq, minicbor::Encode, minicbor::Decode)]
#[cbor(index_only)]
pub enum FileError {
    /// No `[[file_store]]` of that name, or the permission is missing.
    #[n(0)]
    NotDeclared,
    /// `file_grant_v1` outside a live browser action or panel open.
    #[n(1)]
    NotUiCall,
    /// The instance keeps its SQL on another node (J25).
    #[n(2)]
    RemoteStorage,
    #[n(3)]
    Invalid,
    #[n(4)]
    NotFound,
    #[n(5)]
    Deleted,
    #[n(6)]
    TooLarge,
    /// Above what a phone takes into the store.
    #[n(7)]
    TooLargeOnPhone,
    #[n(8)]
    MimeRefused,
    #[n(9)]
    QuotaExceeded,
    #[n(10)]
    RateLimited,
    #[n(11)]
    Io,
}

impl FileError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NotDeclared => "file_store_not_declared",
            Self::NotUiCall => "file_not_ui_call",
            Self::RemoteStorage => "file_store_remote_storage",
            Self::Invalid => "file_invalid",
            Self::NotFound => "file_not_found",
            Self::Deleted => "file_deleted",
            Self::TooLarge => "file_too_large",
            Self::TooLargeOnPhone => "file_too_large_on_phone",
            Self::MimeRefused => "file_mime_refused",
            Self::QuotaExceeded => "file_quota_exceeded",
            Self::RateLimited => "file_rate_limited",
            Self::Io => "file_io",
        }
    }

    pub fn as_abi(&self) -> AbiError {
        match self {
            Self::NotDeclared | Self::NotUiCall | Self::MimeRefused => AbiError::Permission,
            Self::RemoteStorage => AbiError::NoAvailableTarget,
            Self::NotFound | Self::Deleted => AbiError::NotFound,
            Self::TooLarge | Self::TooLargeOnPhone => AbiError::PayloadTooLarge,
            Self::QuotaExceeded | Self::RateLimited => AbiError::QuotaExceeded,
            Self::Invalid | Self::Io => AbiError::Operation,
        }
    }
}

/// One instance with an `attachments` store, under a private home, for the
/// tests of this module.
#[cfg(test)]
pub(crate) mod testing {
    use super::store::{commit, stage_chunk, CommitRequest, StageOutcome, Stager};
    use super::{FileError, FileStoreDecl, StoreMode};

    pub const ORG: &str = "org-default";

    /// `auto`: replicated up to 1 MiB, on demand up to 16 MiB.
    pub fn decl() -> FileStoreDecl {
        FileStoreDecl {
            name: "attachments".into(),
            table: "attachments".into(),
            scope_column: "note_id".into(),
            mode: StoreMode::Auto,
            replicate_max_bytes: 1 << 20,
            max_file_bytes: 16 << 20,
            mime_allow: Vec::new(),
        }
    }

    /// Runs `f` with `TENTAFLOW_HOME` in a fresh directory.
    pub fn with_home<T>(f: impl FnOnce(&std::path::Path) -> T) -> T {
        let _guard = crate::addon::fs_sandbox::test_home_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("TENTAFLOW_HOME");
        std::env::set_var("TENTAFLOW_HOME", tmp.path());
        let out = f(tmp.path());
        match previous {
            Some(home) => std::env::set_var("TENTAFLOW_HOME", home),
            None => std::env::remove_var("TENTAFLOW_HOME"),
        }
        out
    }

    /// A new instance with the store table and declaration in its database.
    pub fn instance(prefix: &str) -> String {
        let addon_id = crate::addon::fs_sandbox::unique_test_addon_id(prefix);
        let pool = crate::addon::storage_sql::open_addon_db(ORG, &addon_id).expect("db");
        pool.get()
            .expect("conn")
            .execute_batch(
                "CREATE TABLE attachments (id TEXT PRIMARY KEY, note_id TEXT NOT NULL, \
                 sha256 TEXT NOT NULL, size INTEGER NOT NULL, mime TEXT NOT NULL, \
                 name TEXT NOT NULL DEFAULT '', mode INTEGER NOT NULL, \
                 origin_node_id TEXT NOT NULL, author_user_id TEXT NOT NULL, \
                 created_at INTEGER NOT NULL, deleted_at INTEGER);",
            )
            .expect("schema");
        pool.set_file_stores(&[decl()]).expect("decl");
        addon_id
    }

    /// Stages `bytes` as `user` in one chunk; the staged reference.
    pub fn stage(addon_id: &str, user: &str, upload: &str, bytes: &[u8]) -> String {
        let stager = Stager::Browser {
            user_id: user.into(),
            connection_id: 1,
        };
        let staged = stage_chunk(
            ORG,
            addon_id,
            &decl(),
            &stager,
            upload,
            0,
            1,
            "image/png",
            bytes,
            false,
        )
        .expect("stage");
        match staged {
            StageOutcome::Staged { staged_ref, .. } => staged_ref,
            StageOutcome::Buffered => panic!("one chunk stages"),
        }
    }

    /// Commits a staged upload into `scope` as `user`; the file id.
    pub fn commit_as(
        addon_id: &str,
        staged_ref: &str,
        scope: &str,
        user: &str,
    ) -> Result<String, FileError> {
        let decl = decl();
        commit(&CommitRequest {
            org_id: ORG,
            addon_id,
            decl: &decl,
            staged_ref,
            scope_id: scope,
            name: "a.png",
            mode: None,
            user_id: Some(user),
            quota_bytes: None,
            phone: false,
            guard: None,
        })
        .map(|c| c.file_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decl(mode: StoreMode) -> FileStoreDecl {
        FileStoreDecl {
            name: "attachments".into(),
            table: "attachments".into(),
            scope_column: "note_id".into(),
            mode,
            replicate_max_bytes: 16 << 20,
            max_file_bytes: 512 << 20,
            mime_allow: Vec::new(),
        }
    }

    /// A cancelled browser upload frees its pending slot at once (it used to
    /// hold one of the eight for the whole hour, until every upload of the
    /// instance was refused), only for its own uploader, and a closed
    /// connection frees all of its slots.
    #[test]
    fn a_cancelled_upload_frees_its_slot() {
        use super::store::{abort_upload, release_connection, stage_chunk, Stager};
        testing::with_home(|_| {
            let addon = testing::instance("files-abort");
            let connection = 0x7a00_0000_0000_0000 | u64::from(std::process::id());
            let stager = Stager::Browser {
                user_id: "u1".into(),
                connection_id: connection,
            };
            let start = |upload: &str| {
                stage_chunk(
                    testing::ORG,
                    &addon,
                    &testing::decl(),
                    &stager,
                    upload,
                    0,
                    2,
                    "image/png",
                    b"part",
                    false,
                )
            };
            for i in 0..8 {
                start(&format!("up-{i}")).expect("slot free");
            }
            assert_eq!(start("up-8"), Err(FileError::QuotaExceeded));
            let other = Stager::Browser {
                user_id: "u2".into(),
                connection_id: connection,
            };
            assert!(!abort_upload(testing::ORG, &addon, &other, "up-0"));
            assert!(abort_upload(testing::ORG, &addon, &stager, "up-0"));
            start("up-8").expect("the aborted slot is free");
            release_connection(connection);
            for i in 9..17 {
                start(&format!("up-{i}")).expect("the closed connection held nothing");
            }
            release_connection(connection);
        });
    }

    /// A file never becomes a Sync Ledger payload above 64 MiB: `auto` sends a
    /// large file on demand, an explicit `Replicated` above the threshold is
    /// refused, and a phone replicates up to 64 MiB and refuses the rest.
    #[test]
    fn replicated_file_never_exceeds_operation_limit() {
        let manifest = |replicate: u64| {
            format!(
                "[addon]\nid = \"files-limit\"\nname = \"F\"\nversion = \"0.1.0\"\n\
                 wasm_file = \"addon.wasm\"\ndescription = \"d\"\n\
                 [storage]\nsql = true\nsql_backends = [\"sqlite\"]\n\
                 [[permission]]\nid = \"file.read\"\ndisplay_name = \"r\"\nrisk = \"low\"\n\
                 [[permission]]\nid = \"file.write\"\ndisplay_name = \"w\"\nrisk = \"low\"\n\
                 [[file_store]]\nname = \"a\"\ntable = \"a\"\nscope_column = \"s\"\n\
                 replicate_max_bytes = {replicate}\n"
            )
        };
        crate::addon::lifecycle::parse_manifest_toml(&manifest(FILE_REPLICATE_MAX_BYTES))
            .expect("64 MiB is the limit");
        assert!(crate::addon::lifecycle::parse_manifest_toml(&manifest(
            FILE_REPLICATE_MAX_BYTES + 1
        ))
        .is_err());
        let auto = decl(StoreMode::Auto);
        assert_eq!(
            auto.resolve_mode(16 << 20, None, false),
            Ok(FileMode::Replicated)
        );
        assert_eq!(
            auto.resolve_mode(100 << 20, None, false),
            Ok(FileMode::OnDemand)
        );
        assert_eq!(
            auto.resolve_mode(100 << 20, Some(FileMode::Replicated), false),
            Err(FileError::TooLarge)
        );
        assert_eq!(
            auto.resolve_mode(600 << 20, None, false),
            Err(FileError::TooLarge)
        );
        assert_eq!(
            auto.resolve_mode(60 << 20, None, true),
            Ok(FileMode::Replicated)
        );
        assert_eq!(
            auto.resolve_mode(100 << 20, None, true),
            Err(FileError::TooLargeOnPhone)
        );
    }
}
