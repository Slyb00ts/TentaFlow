// =============================================================================
// File: protocol/file_store.rs - wire types of the addon file store (Notes N4 P4d)
// Purpose: CBOR inputs and outputs of the host functions `file_put_v1`,
// `file_commit_v1`, `file_read_v1`, `file_stat_v1`, `file_grant_v1` and
// `file_delete_v1` of an addon that declares a `[[file_store]]`, of the guest
// export `on_file_access` Core calls to ask the addon who may read a scope,
// and of the request a node sends to fetch an on-demand file from a holder.
// A file is a metadata row Core writes into the store's table plus bytes on
// the node's disk addressed by their SHA-256.
// Example:
//   let input = FileCommitInput { store: "attachments".into(), staged_ref,
//       scope_id: note_id, name: "photo.jpg".into(), mode: None };
//   let bytes = minicbor::to_vec(&input)?;
// =============================================================================

use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::ids::Hash32;
use crate::protocol::wire_union::{UnionReader, UnionWriter};

/// Guest export Core calls to ask who may read the files of a scope:
/// `on_file_access(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`,
/// input [`FileAccessInput`], reply [`FileAccessOutput`].
pub const FILE_ACCESS_EXPORT: &str = "on_file_access";

/// File ids one `file_stat_v1` call names.
pub const FILE_STAT_MAX_IDS: usize = 256;

wire_enum! {
    /// Where the bytes of a file live. Fixed when the file is committed.
    pub enum FileMode {
        Replicated = 0 => "replicated",
        OnDemand = 1 => "on_demand",
    }
}

wire_enum! {
    /// Whether this node can serve a file's bytes now.
    pub enum FileAvailability {
        Local = 0 => "local",
        Fetching = 1 => "fetching",
        Remote = 2 => "remote",
        Offline = 3 => "offline",
        Deleted = 4 => "deleted",
        NotFound = 5 => "not_found",
    }
}

wire_enum! {
    /// What the addon lets a user do with the files of a scope.
    pub enum FileAccess {
        Read = 0 => "read",
    }
}

// -----------------------------------------------------------------------------
// Host functions
// -----------------------------------------------------------------------------

wire_enum! {
    /// File archive operations run only for an authenticated live UI call.
    pub enum FileArchiveAction {
        Open = 0 => "open",
        Read = 1 => "read",
        Stage = 2 => "stage",
        Create = 3 => "create",
        Append = 4 => "append",
        Finish = 5 => "finish",
        Close = 6 => "close",
        Resolve = 7 => "resolve",
        Copy = 8 => "copy",
        Commit = 9 => "commit",
    }
}

/// A file to copy into the export. Core checks its live scope independently.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileArchiveAsset {
    #[n(0)]
    pub path: String,
    #[n(1)]
    pub file_id: String,
}

/// Arguments of `file_archive_v1`. Open takes the private staged upload in
/// `handle`, with an empty `path` for a ZIP or the name of a single file.
/// Read and Stage take an entry index, Stage also a destination scope and
/// MIME type. Resolve looks up a relative `path` from the entry at `index`.
/// Append writes `content` at `path` together with assets of `scope_id`.
/// Copy prepares transfers from one readable source scope to a new scope.
/// Commit publishes the prepared files to that scope after it becomes writable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileArchiveArgs {
    #[n(0)]
    pub handle: String,
    #[n(1)]
    pub index: u32,
    #[n(2)]
    pub path: String,
    #[n(3)]
    pub scope_id: String,
    #[n(4)]
    pub mime: String,
    #[cbor(n(5), with = "minicbor::bytes")]
    pub content: Vec<u8>,
    #[n(6)]
    pub assets: Vec<FileArchiveAsset>,
    #[n(7)]
    pub source_scope_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileArchiveInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub action: FileArchiveAction,
    #[n(2)]
    pub args: FileArchiveArgs,
}

/// Open, Create and Copy issue a session handle. Stage and Copy return
/// prospective destination ids, never an unscoped staged reference.
/// Finish issues a download grant. A pending Append or Copy wrote nothing
/// because an asset is being fetched from another node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileArchiveOutput {
    #[n(0)]
    pub handle: String,
    #[n(1)]
    pub paths: Vec<String>,
    #[cbor(n(2), with = "minicbor::bytes")]
    pub content: Vec<u8>,
    #[n(3)]
    pub file_id: String,
    #[n(4)]
    pub pending: bool,
    /// Resolve returns None on a missing or ambiguous path.
    #[n(5)]
    pub index: Option<u32>,
    /// Read reports remaining and total commit capacity in the current window.
    #[n(6)]
    pub available_commits: u32,
    #[n(7)]
    pub max_commits: u32,
    /// Destination ids in the order of the assets supplied to Copy.
    #[n(8)]
    pub target_ids: Vec<String>,
}

/// Metadata of one `file_put_v1` chunk; the chunk bytes cross a separate
/// ptr/len. Chunks `0..total` of one `upload_id` are appended in order.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FilePutInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub upload_id: String,
    #[n(2)]
    pub seq: u32,
    #[n(3)]
    pub total: u32,
    #[n(4)]
    pub mime: String,
}

/// Reply of `file_put_v1`: `staged_ref` after the last chunk.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FilePutOutput {
    #[n(0)]
    pub staged_ref: Option<String>,
}

/// Input of `file_commit_v1`: turns staged bytes into a file of `scope_id`.
/// `mode` narrows the store's declaration (`OnDemand` always, `Replicated`
/// only up to the store's `replicate_max_bytes`); absent = the declaration.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileCommitInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub staged_ref: String,
    #[n(2)]
    pub scope_id: String,
    #[n(3)]
    pub name: String,
    #[n(4)]
    pub mode: Option<FileMode>,
}

/// Reply of `file_commit_v1`. Committing the same content into the same scope
/// again answers the existing file.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileCommitOutput {
    #[n(0)]
    pub file_id: String,
    #[n(1)]
    pub sha256: Hash32,
    #[n(2)]
    pub size: u64,
    #[n(3)]
    pub mode: FileMode,
    #[n(4)]
    pub availability: FileAvailability,
}

/// Input of `file_read_v1`: up to `max_len` bytes from `offset`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileReadInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub file_id: String,
    #[n(2)]
    pub offset: u64,
    #[n(3)]
    pub max_len: u32,
}

/// Metadata reply of `file_read_v1`; the bytes go to the separate byte
/// buffer and are present only when `availability` is `Local`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileReadOutput {
    #[n(0)]
    pub availability: FileAvailability,
    #[n(1)]
    pub size: u64,
}

/// Input of `file_stat_v1`: at most [`FILE_STAT_MAX_IDS`] ids.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileStatInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub file_ids: Vec<String>,
}

/// State of one file. `holder_*` name the node that has the bytes when this
/// one does not; `bytes_done` is the progress of a running fetch.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileStatEntry {
    #[n(0)]
    pub file_id: String,
    #[n(1)]
    pub availability: FileAvailability,
    #[n(2)]
    pub holder_node_id: Option<String>,
    #[n(3)]
    pub holder_last_seen_ms: Option<i64>,
    #[n(4)]
    pub bytes_done: Option<u64>,
}

/// Reply of `file_stat_v1`, one entry per asked id in order.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileStatOutput {
    #[n(0)]
    pub entries: Vec<FileStatEntry>,
}

/// Input of `file_grant_v1`: the addon vouches that the calling user may
/// read this file; only a browser action or panel open may ask.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileGrantInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub file_id: String,
}

/// Reply of `file_grant_v1`: an opaque grant the browser reads the bytes
/// with on the calling connection, valid until `expires_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileGrantOutput {
    #[n(0)]
    pub grant: String,
    #[n(1)]
    pub expires_ms: i64,
}

/// What `file_delete_v1` removes: one file, or every file of a scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDeleteTarget {
    File { file_id: String },
    Scope { scope_id: String },
}

wire_union_meta! {
    FileDeleteTarget => file_delete_target {
        File = 0 => "file" {
            file_id = 1: "tstr",
        },
        Scope = 1 => "scope" {
            scope_id = 1: "tstr",
        },
    }
}

impl<C> Encode<C> for FileDeleteTarget {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use file_delete_target as k;
        match self {
            Self::File { file_id } => {
                let mut w = UnionWriter::new(e, k::File, 1)?;
                w.field(k::File::file_id, file_id, ctx)?;
                w.end()
            }
            Self::Scope { scope_id } => {
                let mut w = UnionWriter::new(e, k::Scope, 1)?;
                w.field(k::Scope::scope_id, scope_id, ctx)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for FileDeleteTarget {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use file_delete_target as k;
        let (mut r, disc) = UnionReader::begin(d, "FileDeleteTarget")?;
        let v = match disc {
            k::File => Self::File {
                file_id: r.req(k::File::file_id, "file_id", ctx)?,
            },
            k::Scope => Self::Scope {
                scope_id: r.req(k::Scope::scope_id, "scope_id", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Input of `file_delete_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileDeleteInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub target: FileDeleteTarget,
}

/// Reply of `file_delete_v1`: how many live files got a tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileDeleteOutput {
    #[n(0)]
    pub deleted: u32,
}

// -----------------------------------------------------------------------------
// Guest export
// -----------------------------------------------------------------------------

/// One (scope, user) pair whose read access Core asks about.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileAccessQuery {
    #[n(0)]
    pub scope_id: String,
    #[n(1)]
    pub user_id: String,
}

/// Input of `on_file_access`. `store` is the `[[file_store]] name`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileAccessInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub queries: Vec<FileAccessQuery>,
}

/// The addon's answer for one queried pair; no `access` = none.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileAccessAnswer {
    #[n(0)]
    pub scope_id: String,
    #[n(1)]
    pub user_id: String,
    #[n(2)]
    pub access: Option<FileAccess>,
}

/// Reply of `on_file_access`. A queried pair without an answer counts as no
/// access (fail closed).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileAccessOutput {
    #[n(0)]
    pub answers: Vec<FileAccessAnswer>,
}

// -----------------------------------------------------------------------------
// Node to node
// -----------------------------------------------------------------------------

/// What a node asks a holder to open for reading: the file is named by its
/// instance, store and id, and the holder serves it only when its own row
/// carries the same `sha256`. Never by digest alone.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FileFetchOpen {
    #[n(0)]
    pub org_id: String,
    #[n(1)]
    pub instance_id: String,
    #[n(2)]
    pub store: String,
    #[n(3)]
    pub file_id: String,
    #[n(4)]
    pub sha256: Hash32,
}
