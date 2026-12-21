// =============================================================================
// File: protocol/collab.rs - wire types of collaborative editing (Notes N4)
// Purpose: CBOR inputs and outputs of the host functions `collab_open_v1`,
// `collab_apply_v1` and `collab_revoke_v1`, of the guest exports
// `on_collab_materialize` / `on_collab_access` Core calls on an addon that
// declares a `[[collab_store]]`, and the `CollabFrame` union the browser and
// Core exchange inside `MessageBody::CollabCbor` / `CollabEnvelope`. Yjs
// updates, state vectors and relative positions are opaque byte strings.
// Example:
//   let frame = CollabFrame::Join { handle, state_vector, prior_client_id: None, schema: 1,
//                                   prior_client_ids: vec![], epoch: 0 };
//   let bytes = minicbor::to_vec(&frame)?;
// =============================================================================

use minicbor::bytes::ByteVec;
use minicbor::decode::Error as DecodeError;
use minicbor::encode::{Error as EncodeError, Write};
use minicbor::{Decode, Decoder, Encode, Encoder};

use crate::protocol::ids::Hash32;
use crate::protocol::sql::SqlStatement;
use crate::protocol::ui::schema::{FieldMeta, InlineMeta};
use crate::protocol::wire_union::{count, UnionReader, UnionWriter};

/// Largest encoded `CollabFrame` one WebSocket message carries; a bigger one
/// travels as `Part` frames.
pub const COLLAB_FRAME_MAX_BYTES: usize = 256 * 1024;
/// Data bytes of one `Part`, so a `Part` frame with its keys stays within
/// [`COLLAB_FRAME_MAX_BYTES`].
pub const COLLAB_PART_DATA_MAX_BYTES: usize = COLLAB_FRAME_MAX_BYTES - 64;
/// Bytes of unfinished `Part` messages a browser holds per connection. Core
/// keeps every message it sends below it: a large sync or source travels as
/// a batch of frames, each well within it.
pub const COLLAB_PART_PENDING_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Largest note: bytes of its title plus its canonical markdown, as the
/// addon's view stores them. Core refuses an update or a write that would
/// take a note past it (`NoteFull`); one at or below it opens, syncs, is
/// materialized and saved from source mode.
pub const COLLAB_NOTE_MAX_BYTES: usize = 20_000_000;
/// Bytes of unfinished `Part` messages Core holds per connection: a source
/// mode save of the largest note (`ApplyMarkdown`) with room for its frame.
pub const COLLAB_CORE_PART_PENDING_MAX_BYTES: usize = COLLAB_NOTE_MAX_BYTES + 4 * 1024 * 1024;
/// Client ids one `PresenceGone` frame names.
pub const COLLAB_PRESENCE_GONE_MAX: usize = 1024;
/// Client ids one `Join` names in `prior_client_ids`, beside
/// `prior_client_id`: with the handle's own id, the four a handle accepts.
pub const COLLAB_PRIOR_CLIENTS_MAX: usize = 2;
/// Entries one `Versions` frame lists.
pub const COLLAB_VERSIONS_MAX: usize = 4096;
/// Line numbers one `Preview` frame carries (one per top-level block).
pub const COLLAB_PREVIEW_BLOCKS_MAX: usize = 65_536;

/// Guest export Core calls with materialized documents:
/// `on_collab_materialize(in_ptr, in_len) -> i32`, input [`CollabMaterializeInput`].
pub const COLLAB_MATERIALIZE_EXPORT: &str = "on_collab_materialize";
/// Guest export Core calls to re-check access after a replicated write:
/// `on_collab_access(in_ptr, in_len, out_ptr, out_cap, out_len_ptr) -> i32`,
/// input [`CollabAccessInput`], reply [`CollabAccessOutput`].
pub const COLLAB_ACCESS_EXPORT: &str = "on_collab_access";
/// `EventDelivery::event_type` Core hands the owning addon's `on_event`
/// (never the bus) when the first edit of a draft created its parent row;
/// the payload is [`CollabCreatedEvent`] and `source_user` its author.
pub const COLLAB_CREATED_EVENT: &str = "collab.created";
/// `EventDelivery::event_type` Core hands the owning addon's `on_event`
/// (never the bus) after a dictation transcript (`InsertMarkdown` with
/// `dictated`) was written into a document, new or existing; the payload is
/// [`CollabDictatedEvent`] and `source_user` the speaker. A created draft
/// hears `collab.created` first.
pub const COLLAB_DICTATED_EVENT: &str = "collab.dictated";
/// A panel opts in with an empty text entry at this root in its initial
/// state. A targeted change on its storage authority replaces that value
/// with a map keyed by declared server collection ids. Each entry is
/// null until woken, then holds an opaque text "revision" and, for a
/// resumable cursor, "seq" (u64) and "current" (true only for a send
/// in this epoch). Compare revisions per collection as several wakes
/// can coalesce. Resume through the normal, authorized read path.
/// A signal conveys neither content nor permission to read it.
pub const COLLAB_STORE_REVISION: &str = "collab_store_revision";
/// An opted-in panel initializes this independent root to null. A targeted
/// background patch of it also wakes the remote panel. Each node creates
/// its own opaque text value. Only a fresh authorized read may claim a notice.
pub const COLLAB_NOTICE_REVISION: &str = "collab_notice_revision";
/// Largest external image `FetchImage` loads. It travels back in one
/// `FetchedImage` (split into parts), which must fit the connection's 4 MiB
/// outbox beside other frames.
pub const COLLAB_EXTERNAL_IMAGE_MAX_BYTES: usize = 3 * 1024 * 1024;

wire_enum! {
    /// What a collab handle may do with its document.
    pub enum CollabAccess {
        Read = 0 => "read",
        Write = 1 => "write",
    }
}

wire_enum! {
    /// How `collab_apply_v1` writes its content into the document.
    pub enum CollabApplyMode {
        Create = 0 => "create",
        Append = 1 => "append",
        Replace = 2 => "replace",
    }
}

wire_enum! {
    /// Outcome of `collab_apply_v1`.
    pub enum CollabApplyStatus {
        Applied = 0 => "applied",
        Stale = 1 => "stale",
        Unchanged = 2 => "unchanged",
    }
}

wire_enum! {
    /// Why Core closed a collab handle (`CollabFrame::Closed`).
    /// `not_found`: the document is confirmed missing. `unavailable`: the
    /// store could not be read, also after retries; the document may well
    /// exist and opening it again may succeed.
    pub enum CollabCloseReason {
        Revoked = 0 => "revoked",
        Expired = 1 => "expired",
        NotFound = 2 => "not_found",
        TooLarge = 3 => "too_large",
        Invalid = 4 => "invalid",
        RemoteStorage = 5 => "remote_storage",
        Outdated = 6 => "outdated",
        Unavailable = 7 => "unavailable",
    }
}

wire_enum! {
    /// Why Core answered a browser's `Open` with `OpenRefused`. `Unavailable`
    /// covers a missing document, no access, no permission, no confirmation
    /// in time, a room that failed to load and a closed addon alike, so a
    /// refusal never tells whether the document exists. `Busy` (room full)
    /// comes only after access was confirmed. `Cancelled`: the panel or its
    /// epoch is no longer current.
    pub enum CollabOpenRefusal {
        Unavailable = 0 => "unavailable",
        RateLimited = 1 => "rate_limited",
        HandleLimit = 2 => "handle_limit",
        Busy = 3 => "busy",
        Cancelled = 4 => "cancelled",
    }
}

wire_enum! {
    /// Why Core refused or failed a room task (`Transcript`, `FetchedImage`,
    /// `Attachment`, `Written`, `VersionState`, `Preview`, `Refused`).
    /// `Stale`: a markdown write against a base or a position the document
    /// no longer holds; the browser reads it again. `NotReady`: this node
    /// does not hold all the stored updates a version is rebuilt from yet.
    /// `NoteFull`: the change would take the note past
    /// [`COLLAB_NOTE_MAX_BYTES`].
    pub enum CollabTaskError {
        Denied = 0 => "denied",
        PrivateAddress = 1 => "private_address",
        NotImage = 2 => "not_image",
        TooLarge = 3 => "too_large",
        Failed = 4 => "failed",
        RateLimited = 5 => "rate_limited",
        NotFound = 6 => "not_found",
        Stale = 7 => "stale",
        NotReady = 8 => "not_ready",
        NoteFull = 9 => "note_full",
    }
}

wire_enum! {
    /// How a version of a document came to be (`VersionEntry::kind`).
    /// `Session`: the room closed or sat idle after edits; `Restore`: a
    /// `RestoreVersion` wrote an earlier version back; `Write`: a
    /// `collab_apply_v1` while no room was open.
    pub enum VersionKind {
        Session = 0 => "session",
        Restore = 1 => "restore",
        Write = 2 => "write",
    }
}

// -----------------------------------------------------------------------------
// Host functions
// -----------------------------------------------------------------------------

/// Input of `collab_open_v1`. `create_row` is the addon's `INSERT` of the
/// parent row of a document that has none yet (a draft); Core runs it in the
/// transaction of the first update and refuses any other statement.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CollabOpenInput {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub access: CollabAccess,
    #[n(2)]
    pub create_row: Option<SqlStatement>,
}

/// Output of `collab_open_v1`. Both numbers are below 2^53, so the browser
/// keeps them as Numbers.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabOpenOutput {
    #[n(0)]
    pub handle: u64,
    #[n(1)]
    pub client_id: u64,
}

/// Content of `collab_apply_v1`: canonical markdown Core converts, or a Yjs
/// v1 update built by the addon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollabContent {
    Markdown { text: String },
    Update { data: Vec<u8> },
}

wire_union_meta! {
    CollabContent => collab_content {
        Markdown = 0 => "markdown" {
            text = 1: "tstr",
        },
        Update = 1 => "update" {
            data = 1: "bstr",
        },
    }
}

impl<C> Encode<C> for CollabContent {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use collab_content as k;
        match self {
            Self::Markdown { text } => {
                let mut w = UnionWriter::new(e, k::Markdown, 1)?;
                w.field(k::Markdown::text, text, ctx)?;
                w.end()
            }
            Self::Update { data } => {
                let mut w = UnionWriter::new(e, k::Update, 1)?;
                w.key(k::Update::data)?.bytes(data)?;
                w.end()
            }
        }
    }
}

impl<'b, C> Decode<'b, C> for CollabContent {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use collab_content as k;
        let (mut r, disc) = UnionReader::begin(d, "CollabContent")?;
        let v = match disc {
            k::Markdown => Self::Markdown {
                text: r.req(k::Markdown::text, "text", ctx)?,
            },
            k::Update => Self::Update {
                data: r.req::<_, ByteVec>(k::Update::data, "data", ctx)?.into(),
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

/// Input of `collab_apply_v1`: a write without a client (flow blocks, tools,
/// jobs, import). `base_sha256` is required by `Replace` and names the
/// materialized markdown the new content was derived from. `title`, when
/// present, becomes the document's title in the same update (a `Create`
/// without it starts untitled); it takes no part in the `base_sha256` check.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CollabApplyInput {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub content: CollabContent,
    #[n(2)]
    pub mode: CollabApplyMode,
    #[n(3)]
    pub base_sha256: Option<Hash32>,
    #[n(4)]
    pub create_row: Option<SqlStatement>,
    #[n(5)]
    pub title: Option<String>,
}

/// Output of `collab_apply_v1`: `content_sha256` is the digest of the
/// materialized markdown after the call (before it, on `Stale`).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabApplyOutput {
    #[n(0)]
    pub status: CollabApplyStatus,
    #[n(1)]
    pub content_sha256: Hash32,
}

/// Input of `collab_revoke_v1`; no `user_id` closes every handle of the
/// document.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabRevokeInput {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub user_id: Option<String>,
}

/// Output of `collab_revoke_v1`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabRevokeOutput {
    #[n(0)]
    pub closed: u32,
}

// -----------------------------------------------------------------------------
// Guest exports (owner decision D3 b)
// -----------------------------------------------------------------------------

/// One materialized document: what the addon writes into its view table and
/// indexes. `state_vector` is the Yjs v1 state vector the text was taken at.
/// `authored_here` and `edited` describe the document's newest stored
/// update row, read in the same transaction as the text: `edited` says it is
/// an edit or a write rather than the update backfilled from text written
/// before collaborative editing, and `authored_here` is true only on the
/// node that wrote it (once the rows replicated, on exactly one node).
/// Writes that must happen once per document (aliases, the analysis queue)
/// are made only there and keyed by the merged content (`content_sha256`,
/// `title`), which a late row of another node can change while the newest
/// row stays; every node still writes its own view.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabMaterialized {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub title: String,
    #[n(2)]
    pub markdown: String,
    #[cbor(n(3), with = "minicbor::bytes")]
    pub state_vector: Vec<u8>,
    #[n(4)]
    pub content_sha256: Hash32,
    #[n(5)]
    pub word_count: u32,
    #[n(6)]
    pub schema: u32,
    #[n(7)]
    pub materialized_ms: i64,
    #[n(8)]
    pub authored_here: bool,
    // Key 9 (the newest row id) is retired: it named a batch, not the merged
    // content an addon must key its work by (`content_sha256` + `title`).
    #[n(10)]
    pub edited: bool,
    /// Maximum update timestamp in the read transaction that built this document.
    #[n(11)]
    pub edited_ms: i64,
    /// Number of rows of the document in that same append-only update log.
    #[n(12)]
    pub update_count: u64,
}

/// Input of `on_collab_materialize`. `store` is the `[[collab_store]] name`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabMaterializeInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub docs: Vec<CollabMaterialized>,
}

/// One (document, user) pair whose access Core re-checks.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabAccessQuery {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub user_id: String,
}

/// Input of `on_collab_access`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabAccessInput {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub queries: Vec<CollabAccessQuery>,
}

/// The addon's answer for one queried pair; no `access` = none.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabAccessAnswer {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub user_id: String,
    #[n(2)]
    pub access: Option<CollabAccess>,
}

/// Reply of `on_collab_access`. A queried pair without an answer counts as
/// no access (fail closed).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabAccessOutput {
    #[n(0)]
    pub answers: Vec<CollabAccessAnswer>,
}

/// Payload of the [`COLLAB_CREATED_EVENT`] delivery.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabCreatedEvent {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub doc_id: String,
}

/// Payload of the [`COLLAB_DICTATED_EVENT`] delivery.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CollabDictatedEvent {
    #[n(0)]
    pub store: String,
    #[n(1)]
    pub doc_id: String,
}

// -----------------------------------------------------------------------------
// Version history (browser <-> Core)
// -----------------------------------------------------------------------------

/// One author of a version, with the presence identity Core gives the room.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct VersionAuthor {
    #[n(1)]
    pub user_id: String,
    #[n(2)]
    pub name: String,
    #[n(3)]
    pub tone: u8,
}

impl VersionAuthor {
    pub const META: InlineMeta = InlineMeta {
        name: "VersionAuthor",
        fields: &[
            field(1, "user_id", "tstr", true),
            field(2, "name", "tstr", true),
            field(3, "tone", "u8", true),
        ],
    };
}

/// One version of a document in a `Versions` frame. `id` is the hex SHA-256
/// of the stored snapshot, `number` its place in the document's history
/// (counted when read, oldest = 1), `ins`/`del` the characters it inserted
/// and deleted against the previous version, `restored_from` the `number`
/// a `Restore` version brought back.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct VersionEntry {
    #[n(1)]
    pub id: String,
    #[n(2)]
    pub number: u32,
    #[n(3)]
    pub kind: VersionKind,
    #[n(4)]
    pub name: Option<String>,
    #[n(5)]
    pub created_ms: u64,
    #[n(6)]
    pub authors: Vec<VersionAuthor>,
    #[n(7)]
    pub ins: u32,
    #[n(8)]
    pub del: u32,
    #[n(9)]
    pub restored_from: Option<u32>,
}

impl VersionEntry {
    pub const META: InlineMeta = InlineMeta {
        name: "VersionEntry",
        fields: &[
            field(1, "id", "tstr", true),
            field(2, "number", "u32", true),
            field(3, "kind", "Enum<VersionKind>", true),
            field(4, "name", "Option<tstr>", false),
            field(5, "created_ms", "u64", true),
            field(6, "authors", "Array<Inline<VersionAuthor>>", true),
            field(7, "ins", "u32", true),
            field(8, "del", "u32", true),
            field(9, "restored_from", "Option<u32>", false),
        ],
    };
}

const fn field(key: u8, name: &'static str, wire: &'static str, required: bool) -> FieldMeta {
    FieldMeta {
        key,
        name,
        wire,
        required,
        default: None,
    }
}

// -----------------------------------------------------------------------------
// Room frames (browser <-> Core)
// -----------------------------------------------------------------------------

/// One frame of a collab room connection. Join .. Transcribe, ReadAttachment,
/// FetchImage, GetSource, InsertMarkdown and ListVersions .. PreviewMarkdown
/// come from the browser
/// (`MessageBody::CollabCbor`), the others from Core
/// (`MessageBody::CollabEnvelope`); `Part` goes both ways: the concatenated
/// `data` of parts `0..total` of one `msg` is one encoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollabFrame {
    /// Sync step 1. `schema` is the document schema the client's editor
    /// bundle knows; Core closes a `Write` handle whose `schema` is below the
    /// document's `meta.schema` with `Outdated`. `prior_client_id` and
    /// `prior_client_ids` (absent when empty) are the client ids of earlier
    /// sessions whose updates the tab has not seen saved; several when the
    /// connection dropped again before `Saved`.
    Join {
        handle: u64,
        state_vector: Vec<u8>,
        prior_client_id: Option<u64>,
        schema: u32,
        prior_client_ids: Vec<u64>,
        /// The room rebuild generation of the copy the tab holds (0 before
        /// its first `Hello`).
        epoch: u64,
    },
    /// `epoch` is the generation of the copy the change was made on; Core
    /// ignores a change made on a copy older than the room.
    Update {
        handle: u64,
        seq: u64,
        data: Vec<u8>,
        epoch: u64,
    },
    Presence {
        handle: u64,
        clock: u32,
        anchor: Option<Vec<u8>>,
        head: Option<Vec<u8>>,
    },
    Leave {
        handle: u64,
    },
    Flush {
        handle: u64,
    },
    /// Source mode writes the note back; answered by `Written` of `seq`.
    ApplyMarkdown {
        handle: u64,
        text: String,
        base_sha256: Hash32,
        seq: u64,
    },
    Transcribe {
        handle: u64,
        upload_ref: String,
        seq: u64,
        final_: bool,
    },
    Part {
        msg: u32,
        index: u16,
        total: u16,
        data: Vec<u8>,
    },
    Hello {
        handle: u64,
        doc_id: String,
        access: CollabAccess,
        client_id: u64,
        state_vector: Vec<u8>,
        state: Option<Vec<u8>>,
        /// The room rebuild generation: raised every time Core rebuilds the
        /// room after the store refused a batch. A tab holding a copy of
        /// another generation discards it before applying this sync.
        epoch: u64,
    },
    /// An update to apply. The sync answering a `Join` may come as a batch
    /// of pieces: each names the batch (`batch`), how many pieces follow it
    /// (`left`, 0 on the last) and how many it has (`total`), so a batch
    /// whose first piece was lost is told apart from a new one; the browser
    /// applies the whole batch in one transaction, never a part of it (a
    /// piece alone can hold a block whose content is in the next one). All
    /// three absent for a single update. `epoch` is the room rebuild
    /// generation the update was read from: the browser drops one of
    /// another generation than its copy (it may have been read before a
    /// rebuild it already took). `sync` marks the answer to a `Join`
    /// (every piece of it): once it is applied the copy holds all of Core's
    /// document, and only then may the tab edit a copy greeted without its
    /// state.
    RemoteUpdate {
        handle: u64,
        data: Vec<u8>,
        batch: Option<u32>,
        left: Option<u32>,
        total: Option<u32>,
        epoch: u64,
        sync: bool,
    },
    Saved {
        handle: u64,
        upto_seq: u64,
    },
    /// Presence of one other participant; Core adds the identity.
    PeerPresence {
        handle: u64,
        client_id: u64,
        user_id: String,
        name: String,
        tone: u8,
        clock: u32,
        anchor: Option<Vec<u8>>,
        head: Option<Vec<u8>>,
    },
    PresenceGone {
        handle: u64,
        client_ids: Vec<u64>,
    },
    /// `error` set = nothing was transcribed (`text` empty).
    Transcript {
        handle: u64,
        seq: u64,
        text: String,
        final_: bool,
        error: Option<CollabTaskError>,
    },
    Closed {
        handle: u64,
        reason: CollabCloseReason,
    },
    Resync {
        handle: u64,
    },
    /// A read grant for an attachment (`att:<file_id>`) of the document.
    ReadAttachment {
        handle: u64,
        file_id: String,
    },
    /// Answer to `ReadAttachment`; no `grant` = not readable. `error` is
    /// `rate_limited` when Core refused the request for load, otherwise
    /// absent whatever the reason (no existence leak).
    Attachment {
        handle: u64,
        file_id: String,
        grant: Option<String>,
        expires_ms: Option<i64>,
        error: Option<CollabTaskError>,
        /// The stored filename is disclosed only with a read grant.
        name: Option<String>,
    },
    /// Loads an external image through Core; `save` also stores it as an
    /// attachment of the document (Write handle).
    FetchImage {
        handle: u64,
        seq: u64,
        url: String,
        save: bool,
    },
    /// Answer to `FetchImage`: `mime` and `data` for a load, `mime` and
    /// `file_id` (the new attachment) for a save; or `error`.
    FetchedImage {
        handle: u64,
        seq: u64,
        error: Option<CollabTaskError>,
        mime: Option<String>,
        data: Option<Vec<u8>>,
        file_id: Option<String>,
    },
    /// Source mode asks for the canonical markdown.
    GetSource {
        handle: u64,
    },
    /// Canonical markdown of the document and its SHA-256 (the
    /// `base_sha256` of a later `ApplyMarkdown`). A long text comes as a
    /// batch of frames like a sync (`batch`, `left`, `total`); the text is
    /// their `text` joined in order, every frame carrying the same `sha256`.
    /// `epoch`: the room rebuild generation the text was read from.
    Source {
        handle: u64,
        text: String,
        sha256: Hash32,
        batch: Option<u32>,
        left: Option<u32>,
        total: Option<u32>,
        epoch: u64,
    },
    /// Markdown pasted at the cursor: its blocks go before the top-level
    /// block `at` names (Yjs relative position in the `body` fragment).
    /// `dictated`: the text is a dictation transcript, so a draft it creates
    /// is a dictated note. A selection the paste replaces is `anchor` and
    /// `head` (Yjs relative positions, all three fields or none) with `seen`,
    /// the browser's state vector: Core resolves them on the live document
    /// and deletes only what the browser had seen between them, in the same
    /// write as the insertion. Key 6 (a delete set) is retired. Answered by
    /// `Written` of `seq`.
    InsertMarkdown {
        handle: u64,
        text: String,
        at: Vec<u8>,
        seq: u64,
        dictated: bool,
        anchor: Option<Vec<u8>>,
        head: Option<Vec<u8>>,
        seen: Option<Vec<u8>>,
    },
    /// Outcome of the `ApplyMarkdown` / `InsertMarkdown` / `MarkVersion` /
    /// `RestoreVersion` of `seq`: written without `error`.
    Written {
        handle: u64,
        seq: u64,
        error: Option<CollabTaskError>,
    },
    /// Asks for the document's versions; answered by `Versions` of `seq`.
    ListVersions {
        handle: u64,
        seq: u64,
    },
    /// Asks for the state of one version; answered by `VersionState`.
    GetVersion {
        handle: u64,
        seq: u64,
        version_id: String,
    },
    /// Names the current state of the document: the same state as the
    /// newest version renames it, otherwise a new named version is taken.
    /// Answered by `Written` of `seq`.
    MarkVersion {
        handle: u64,
        seq: u64,
        name: String,
    },
    /// Writes an earlier version back into the live document as new
    /// changes. `base` is the snapshot (Yjs v1 `encodeSnapshot`: delete set
    /// and state vector) of the copy the user restored from: the document -
    /// title and body, insertions and deletions - must still be exactly
    /// that, otherwise the answer is `Written{error: Stale}`. Answered by
    /// `Written` of `seq`.
    RestoreVersion {
        handle: u64,
        seq: u64,
        version_id: String,
        base: Vec<u8>,
    },
    /// Renders markdown of the source mode for its preview; answered by
    /// `Preview` of `seq`.
    PreviewMarkdown {
        handle: u64,
        seq: u64,
        text: String,
    },
    /// The document's versions. `seq` 0: sent unsolicited after a version
    /// was added, to every handle of the room. `head` is the number of the
    /// newest version; `entries` (newest first) are absent for a `Read`
    /// handle, which sees only `head`.
    Versions {
        handle: u64,
        seq: u64,
        head: u32,
        entries: Vec<VersionEntry>,
    },
    /// Answer to `GetVersion`: the version as a Yjs v1 update of a fresh
    /// document, or `error`.
    VersionState {
        handle: u64,
        seq: u64,
        state: Option<Vec<u8>>,
        error: Option<CollabTaskError>,
    },
    /// Answer to `PreviewMarkdown`: the rendered document as a Yjs v1 update
    /// of a fresh document and, per top-level block, the 1-based source line
    /// it starts at; or `error` (`block_lines` empty).
    Preview {
        handle: u64,
        seq: u64,
        state: Option<Vec<u8>>,
        block_lines: Vec<u32>,
        error: Option<CollabTaskError>,
    },
    /// Core did not take the `Update` of `seq` (`NoteFull`). The browser
    /// already applied it, so its document now differs from Core's: Core
    /// takes no update of the handle until its next `Join`, and the browser
    /// sets its edits aside and joins again with a fresh document.
    Refused {
        handle: u64,
        seq: u64,
        error: CollabTaskError,
    },
    /// What the editor shows about the document beside its text. `full`:
    /// the note is at [`COLLAB_NOTE_MAX_BYTES`] (an update adding to it is
    /// refused); `unindexed`: the addon did not store the latest
    /// materialization, Core tries again later. Sent after `Hello` when
    /// either is set and to every participant when one changes.
    DocState {
        handle: u64,
        full: bool,
        unindexed: bool,
    },
    /// The store refused part of what the room had applied: the document a
    /// tab holds may carry it (an insertion or a deletion Yjs cannot take
    /// back), so the tab drops its document and builds a new one from the
    /// next `Hello`. Its own unsaved updates are not merged into the new
    /// one; the tab keeps them aside for the user.
    Reset {
        handle: u64,
    },
    /// The browser asks for a handle on a document of the panel's addon's
    /// collab store. `request_id` is strictly increasing per collab
    /// connection; Core answers each one it handles with exactly one
    /// `Opened` or `OpenRefused`.
    Open {
        request_id: u32,
        addon_id: String,
        panel_id: String,
        panel_epoch: u64,
        doc_id: String,
        want: CollabAccess,
    },
    /// Answer to `Open`: the handle Core published, with the access it
    /// granted (never above `want`). `Hello` follows on the handle.
    Opened {
        request_id: u32,
        handle: u64,
        access: CollabAccess,
    },
    /// Answer to `Open` that carries no handle.
    OpenRefused {
        request_id: u32,
        reason: CollabOpenRefusal,
    },
}

wire_union_meta! {
    CollabFrame => collab_frame {
        Join = 0 => "join" {
            handle = 1: "u64",
            state_vector = 2: "bstr",
            prior_client_id = 3: "Option<u64>",
            schema = 4: "u32",
            prior_client_ids = 5: "Option<Array<u64>>" => "[]",
            epoch = 6: "u64",
        },
        Update = 1 => "update" {
            handle = 1: "u64",
            seq = 2: "u64",
            data = 3: "bstr",
            epoch = 4: "u64",
        },
        Presence = 2 => "presence" {
            handle = 1: "u64",
            clock = 2: "u32",
            anchor = 3: "Option<bstr>",
            head = 4: "Option<bstr>",
        },
        Leave = 3 => "leave" {
            handle = 1: "u64",
        },
        Flush = 4 => "flush" {
            handle = 1: "u64",
        },
        ApplyMarkdown = 5 => "apply_markdown" {
            handle = 1: "u64",
            text = 2: "tstr",
            base_sha256 = 3: "bstr",
            seq = 4: "u64",
        },
        Transcribe = 6 => "transcribe" {
            handle = 1: "u64",
            upload_ref = 2: "tstr",
            seq = 3: "u64",
            final_ = 4: "bool",
        },
        Part = 7 => "part" {
            msg = 1: "u32",
            index = 2: "u16",
            total = 3: "u16",
            data = 4: "bstr",
        },
        Hello = 8 => "hello" {
            handle = 1: "u64",
            doc_id = 2: "tstr",
            access = 3: "Enum<CollabAccess>",
            client_id = 4: "u64",
            state_vector = 5: "bstr",
            state = 6: "Option<bstr>",
            epoch = 7: "u64",
        },
        RemoteUpdate = 9 => "remote_update" {
            handle = 1: "u64",
            data = 2: "bstr",
            batch = 3: "Option<u32>",
            left = 4: "Option<u32>",
            total = 5: "Option<u32>",
            epoch = 6: "u64",
            sync = 7: "bool",
        },
        Saved = 10 => "saved" {
            handle = 1: "u64",
            upto_seq = 2: "u64",
        },
        PeerPresence = 11 => "peer_presence" {
            handle = 1: "u64",
            client_id = 2: "u64",
            user_id = 3: "tstr",
            name = 4: "tstr",
            tone = 5: "u8",
            clock = 6: "u32",
            anchor = 7: "Option<bstr>",
            head = 8: "Option<bstr>",
        },
        PresenceGone = 12 => "presence_gone" {
            handle = 1: "u64",
            client_ids = 2: "Array<u64>",
        },
        Transcript = 13 => "transcript" {
            handle = 1: "u64",
            seq = 2: "u64",
            text = 3: "tstr",
            final_ = 4: "bool",
            error = 5: "Option<Enum<CollabTaskError>>",
        },
        Closed = 14 => "closed" {
            handle = 1: "u64",
            reason = 2: "Enum<CollabCloseReason>",
        },
        Resync = 15 => "resync" {
            handle = 1: "u64",
        },
        ReadAttachment = 16 => "read_attachment" {
            handle = 1: "u64",
            file_id = 2: "tstr",
        },
        Attachment = 17 => "attachment" {
            handle = 1: "u64",
            file_id = 2: "tstr",
            grant = 3: "Option<tstr>",
            expires_ms = 4: "Option<i64>",
            error = 5: "Option<Enum<CollabTaskError>>",
            name = 6: "Option<tstr>",
        },
        FetchImage = 18 => "fetch_image" {
            handle = 1: "u64",
            seq = 2: "u64",
            url = 3: "tstr",
            save = 4: "bool",
        },
        FetchedImage = 19 => "fetched_image" {
            handle = 1: "u64",
            seq = 2: "u64",
            error = 3: "Option<Enum<CollabTaskError>>",
            mime = 4: "Option<tstr>",
            data = 5: "Option<bstr>",
            file_id = 6: "Option<tstr>",
        },
        GetSource = 20 => "get_source" {
            handle = 1: "u64",
        },
        Source = 21 => "source" {
            handle = 1: "u64",
            text = 2: "tstr",
            sha256 = 3: "bstr",
            batch = 4: "Option<u32>",
            left = 5: "Option<u32>",
            total = 6: "Option<u32>",
            epoch = 7: "u64",
        },
        InsertMarkdown = 22 => "insert_markdown" {
            handle = 1: "u64",
            text = 2: "tstr",
            at = 3: "bstr",
            seq = 4: "u64",
            dictated = 5: "bool",
            anchor = 7: "Option<bstr>",
            head = 8: "Option<bstr>",
            seen = 9: "Option<bstr>",
        },
        Written = 23 => "written" {
            handle = 1: "u64",
            seq = 2: "u64",
            error = 3: "Option<Enum<CollabTaskError>>",
        },
        ListVersions = 24 => "list_versions" {
            handle = 1: "u64",
            seq = 2: "u64",
        },
        GetVersion = 25 => "get_version" {
            handle = 1: "u64",
            seq = 2: "u64",
            version_id = 3: "tstr",
        },
        MarkVersion = 26 => "mark_version" {
            handle = 1: "u64",
            seq = 2: "u64",
            name = 3: "tstr",
        },
        RestoreVersion = 27 => "restore_version" {
            handle = 1: "u64",
            seq = 2: "u64",
            version_id = 3: "tstr",
            base = 4: "bstr",
        },
        PreviewMarkdown = 28 => "preview_markdown" {
            handle = 1: "u64",
            seq = 2: "u64",
            text = 3: "tstr",
        },
        Versions = 29 => "versions" {
            handle = 1: "u64",
            seq = 2: "u64",
            head = 3: "u32",
            entries = 4: "Option<Array<Inline<VersionEntry>>>" => "[]",
        },
        VersionState = 30 => "version_state" {
            handle = 1: "u64",
            seq = 2: "u64",
            state = 3: "Option<bstr>",
            error = 4: "Option<Enum<CollabTaskError>>",
        },
        Preview = 31 => "preview" {
            handle = 1: "u64",
            seq = 2: "u64",
            state = 3: "Option<bstr>",
            block_lines = 4: "Array<u32>",
            error = 5: "Option<Enum<CollabTaskError>>",
        },
        Refused = 32 => "refused" {
            handle = 1: "u64",
            seq = 2: "u64",
            error = 3: "Enum<CollabTaskError>",
        },
        DocState = 33 => "doc_state" {
            handle = 1: "u64",
            full = 2: "bool",
            unindexed = 3: "bool",
        },
        Reset = 34 => "reset" {
            handle = 1: "u64",
        },
        Open = 35 => "open" {
            request_id = 1: "u32",
            addon_id = 2: "tstr",
            panel_id = 3: "tstr",
            panel_epoch = 4: "u64",
            doc_id = 5: "tstr",
            want = 6: "Enum<CollabAccess>",
        },
        Opened = 36 => "opened" {
            request_id = 1: "u32",
            handle = 2: "u64",
            access = 3: "Enum<CollabAccess>",
        },
        OpenRefused = 37 => "open_refused" {
            request_id = 1: "u32",
            reason = 2: "Enum<CollabOpenRefusal>",
        },
    }
}

impl CollabFrame {
    /// True for the frames a browser may send (`Part` goes both ways).
    pub fn from_client(&self) -> bool {
        matches!(
            self,
            Self::Join { .. }
                | Self::Update { .. }
                | Self::Presence { .. }
                | Self::Leave { .. }
                | Self::Flush { .. }
                | Self::ApplyMarkdown { .. }
                | Self::Transcribe { .. }
                | Self::Part { .. }
                | Self::ReadAttachment { .. }
                | Self::FetchImage { .. }
                | Self::GetSource { .. }
                | Self::InsertMarkdown { .. }
                | Self::ListVersions { .. }
                | Self::GetVersion { .. }
                | Self::MarkVersion { .. }
                | Self::RestoreVersion { .. }
                | Self::PreviewMarkdown { .. }
                | Self::Open { .. }
        )
    }

    /// Wire name of the variant, for logs and the browser projection.
    pub fn kind(&self) -> &'static str {
        let disc = self.discriminant();
        Self::META
            .variants
            .iter()
            .find(|v| v.discriminant == disc)
            .map_or("unknown", |v| v.name)
    }

    fn discriminant(&self) -> u16 {
        use collab_frame as k;
        match self {
            Self::Join { .. } => k::Join,
            Self::Update { .. } => k::Update,
            Self::Presence { .. } => k::Presence,
            Self::Leave { .. } => k::Leave,
            Self::Flush { .. } => k::Flush,
            Self::ApplyMarkdown { .. } => k::ApplyMarkdown,
            Self::Transcribe { .. } => k::Transcribe,
            Self::Part { .. } => k::Part,
            Self::Hello { .. } => k::Hello,
            Self::RemoteUpdate { .. } => k::RemoteUpdate,
            Self::Saved { .. } => k::Saved,
            Self::PeerPresence { .. } => k::PeerPresence,
            Self::PresenceGone { .. } => k::PresenceGone,
            Self::Transcript { .. } => k::Transcript,
            Self::Closed { .. } => k::Closed,
            Self::Resync { .. } => k::Resync,
            Self::ReadAttachment { .. } => k::ReadAttachment,
            Self::Attachment { .. } => k::Attachment,
            Self::FetchImage { .. } => k::FetchImage,
            Self::FetchedImage { .. } => k::FetchedImage,
            Self::GetSource { .. } => k::GetSource,
            Self::Source { .. } => k::Source,
            Self::InsertMarkdown { .. } => k::InsertMarkdown,
            Self::Written { .. } => k::Written,
            Self::ListVersions { .. } => k::ListVersions,
            Self::GetVersion { .. } => k::GetVersion,
            Self::MarkVersion { .. } => k::MarkVersion,
            Self::RestoreVersion { .. } => k::RestoreVersion,
            Self::PreviewMarkdown { .. } => k::PreviewMarkdown,
            Self::Versions { .. } => k::Versions,
            Self::VersionState { .. } => k::VersionState,
            Self::Preview { .. } => k::Preview,
            Self::Refused { .. } => k::Refused,
            Self::DocState { .. } => k::DocState,
            Self::Reset { .. } => k::Reset,
            Self::Open { .. } => k::Open,
            Self::Opened { .. } => k::Opened,
            Self::OpenRefused { .. } => k::OpenRefused,
        }
    }

    /// Splits one encoded frame into `Part` frames of message `msg`, or
    /// `None` when it fits one frame or needs more than `u16::MAX` parts.
    pub fn split_into_parts(encoded: &[u8], msg: u32) -> Option<Vec<CollabFrame>> {
        if encoded.len() <= COLLAB_FRAME_MAX_BYTES {
            return None;
        }
        let total = u16::try_from(encoded.len().div_ceil(COLLAB_PART_DATA_MAX_BYTES)).ok()?;
        Some(
            encoded
                .chunks(COLLAB_PART_DATA_MAX_BYTES)
                .enumerate()
                .map(|(index, data)| CollabFrame::Part {
                    msg,
                    index: index as u16,
                    total,
                    data: data.to_vec(),
                })
                .collect(),
        )
    }
}

impl<C> Encode<C> for CollabFrame {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), EncodeError<W::Error>> {
        use collab_frame as k;
        match self {
            Self::Join {
                handle,
                state_vector,
                prior_client_id,
                schema,
                prior_client_ids,
                epoch,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::Join,
                    count(
                        4,
                        &[prior_client_id.is_some(), !prior_client_ids.is_empty()],
                    ),
                )?;
                w.field(k::Join::handle, handle, ctx)?;
                w.key(k::Join::state_vector)?.bytes(state_vector)?;
                w.opt(k::Join::prior_client_id, prior_client_id, ctx)?
                    .field(k::Join::schema, schema, ctx)?;
                if !prior_client_ids.is_empty() {
                    w.field(k::Join::prior_client_ids, prior_client_ids, ctx)?;
                }
                w.field(k::Join::epoch, epoch, ctx)?;
                w.end()
            }
            Self::Update {
                handle,
                seq,
                data,
                epoch,
            } => {
                let mut w = UnionWriter::new(e, k::Update, 4)?;
                w.field(k::Update::handle, handle, ctx)?
                    .field(k::Update::seq, seq, ctx)?;
                w.key(k::Update::data)?.bytes(data)?;
                w.field(k::Update::epoch, epoch, ctx)?;
                w.end()
            }
            Self::Presence {
                handle,
                clock,
                anchor,
                head,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::Presence,
                    count(2, &[anchor.is_some(), head.is_some()]),
                )?;
                w.field(k::Presence::handle, handle, ctx)?
                    .field(k::Presence::clock, clock, ctx)?;
                opt_bytes(&mut w, k::Presence::anchor, anchor)?;
                opt_bytes(&mut w, k::Presence::head, head)?;
                w.end()
            }
            Self::Leave { handle } => handle_only(e, k::Leave, handle, ctx),
            Self::Flush { handle } => handle_only(e, k::Flush, handle, ctx),
            Self::ApplyMarkdown {
                handle,
                text,
                base_sha256,
                seq,
            } => {
                let mut w = UnionWriter::new(e, k::ApplyMarkdown, 4)?;
                w.field(k::ApplyMarkdown::handle, handle, ctx)?
                    .field(k::ApplyMarkdown::text, text, ctx)?
                    .field(k::ApplyMarkdown::base_sha256, base_sha256, ctx)?
                    .field(k::ApplyMarkdown::seq, seq, ctx)?;
                w.end()
            }
            Self::Transcribe {
                handle,
                upload_ref,
                seq,
                final_,
            } => {
                let mut w = UnionWriter::new(e, k::Transcribe, 4)?;
                w.field(k::Transcribe::handle, handle, ctx)?
                    .field(k::Transcribe::upload_ref, upload_ref, ctx)?
                    .field(k::Transcribe::seq, seq, ctx)?
                    .field(k::Transcribe::final_, final_, ctx)?;
                w.end()
            }
            Self::Part {
                msg,
                index,
                total,
                data,
            } => {
                let mut w = UnionWriter::new(e, k::Part, 4)?;
                w.field(k::Part::msg, msg, ctx)?
                    .field(k::Part::index, index, ctx)?
                    .field(k::Part::total, total, ctx)?;
                w.key(k::Part::data)?.bytes(data)?;
                w.end()
            }
            Self::Hello {
                handle,
                doc_id,
                access,
                client_id,
                state_vector,
                state,
                epoch,
            } => {
                let mut w = UnionWriter::new(e, k::Hello, count(6, &[state.is_some()]))?;
                w.field(k::Hello::handle, handle, ctx)?
                    .field(k::Hello::doc_id, doc_id, ctx)?
                    .field(k::Hello::access, access, ctx)?
                    .field(k::Hello::client_id, client_id, ctx)?;
                w.key(k::Hello::state_vector)?.bytes(state_vector)?;
                opt_bytes(&mut w, k::Hello::state, state)?;
                w.field(k::Hello::epoch, epoch, ctx)?;
                w.end()
            }
            Self::RemoteUpdate {
                handle,
                data,
                batch,
                left,
                total,
                epoch,
                sync,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::RemoteUpdate,
                    count(4, &[batch.is_some(), left.is_some(), total.is_some()]),
                )?;
                w.field(k::RemoteUpdate::handle, handle, ctx)?;
                w.key(k::RemoteUpdate::data)?.bytes(data)?;
                w.opt(k::RemoteUpdate::batch, batch, ctx)?
                    .opt(k::RemoteUpdate::left, left, ctx)?
                    .opt(k::RemoteUpdate::total, total, ctx)?
                    .field(k::RemoteUpdate::epoch, epoch, ctx)?
                    .field(k::RemoteUpdate::sync, sync, ctx)?;
                w.end()
            }
            Self::Saved { handle, upto_seq } => {
                let mut w = UnionWriter::new(e, k::Saved, 2)?;
                w.field(k::Saved::handle, handle, ctx)?
                    .field(k::Saved::upto_seq, upto_seq, ctx)?;
                w.end()
            }
            Self::PeerPresence {
                handle,
                client_id,
                user_id,
                name,
                tone,
                clock,
                anchor,
                head,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::PeerPresence,
                    count(6, &[anchor.is_some(), head.is_some()]),
                )?;
                w.field(k::PeerPresence::handle, handle, ctx)?
                    .field(k::PeerPresence::client_id, client_id, ctx)?
                    .field(k::PeerPresence::user_id, user_id, ctx)?
                    .field(k::PeerPresence::name, name, ctx)?
                    .field(k::PeerPresence::tone, tone, ctx)?
                    .field(k::PeerPresence::clock, clock, ctx)?;
                opt_bytes(&mut w, k::PeerPresence::anchor, anchor)?;
                opt_bytes(&mut w, k::PeerPresence::head, head)?;
                w.end()
            }
            Self::PresenceGone { handle, client_ids } => {
                let mut w = UnionWriter::new(e, k::PresenceGone, 2)?;
                w.field(k::PresenceGone::handle, handle, ctx)?.field(
                    k::PresenceGone::client_ids,
                    client_ids,
                    ctx,
                )?;
                w.end()
            }
            Self::Transcript {
                handle,
                seq,
                text,
                final_,
                error,
            } => {
                let mut w = UnionWriter::new(e, k::Transcript, count(4, &[error.is_some()]))?;
                w.field(k::Transcript::handle, handle, ctx)?
                    .field(k::Transcript::seq, seq, ctx)?
                    .field(k::Transcript::text, text, ctx)?
                    .field(k::Transcript::final_, final_, ctx)?
                    .opt(k::Transcript::error, error, ctx)?;
                w.end()
            }
            Self::Closed { handle, reason } => {
                let mut w = UnionWriter::new(e, k::Closed, 2)?;
                w.field(k::Closed::handle, handle, ctx)?
                    .field(k::Closed::reason, reason, ctx)?;
                w.end()
            }
            Self::Resync { handle } => handle_only(e, k::Resync, handle, ctx),
            Self::ReadAttachment { handle, file_id } => {
                let mut w = UnionWriter::new(e, k::ReadAttachment, 2)?;
                w.field(k::ReadAttachment::handle, handle, ctx)?.field(
                    k::ReadAttachment::file_id,
                    file_id,
                    ctx,
                )?;
                w.end()
            }
            Self::Attachment {
                handle,
                file_id,
                grant,
                expires_ms,
                error,
                name,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::Attachment,
                    count(
                        2,
                        &[
                            grant.is_some(),
                            expires_ms.is_some(),
                            error.is_some(),
                            name.is_some(),
                        ],
                    ),
                )?;
                w.field(k::Attachment::handle, handle, ctx)?
                    .field(k::Attachment::file_id, file_id, ctx)?
                    .opt(k::Attachment::grant, grant, ctx)?
                    .opt(k::Attachment::expires_ms, expires_ms, ctx)?
                    .opt(k::Attachment::error, error, ctx)?
                    .opt(k::Attachment::name, name, ctx)?;
                w.end()
            }
            Self::FetchImage {
                handle,
                seq,
                url,
                save,
            } => {
                let mut w = UnionWriter::new(e, k::FetchImage, 4)?;
                w.field(k::FetchImage::handle, handle, ctx)?
                    .field(k::FetchImage::seq, seq, ctx)?
                    .field(k::FetchImage::url, url, ctx)?
                    .field(k::FetchImage::save, save, ctx)?;
                w.end()
            }
            Self::FetchedImage {
                handle,
                seq,
                error,
                mime,
                data,
                file_id,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::FetchedImage,
                    count(
                        2,
                        &[
                            error.is_some(),
                            mime.is_some(),
                            data.is_some(),
                            file_id.is_some(),
                        ],
                    ),
                )?;
                w.field(k::FetchedImage::handle, handle, ctx)?
                    .field(k::FetchedImage::seq, seq, ctx)?
                    .opt(k::FetchedImage::error, error, ctx)?
                    .opt(k::FetchedImage::mime, mime, ctx)?;
                opt_bytes(&mut w, k::FetchedImage::data, data)?;
                w.opt(k::FetchedImage::file_id, file_id, ctx)?;
                w.end()
            }
            Self::GetSource { handle } => handle_only(e, k::GetSource, handle, ctx),
            Self::Source {
                handle,
                text,
                sha256,
                batch,
                left,
                total,
                epoch,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::Source,
                    count(4, &[batch.is_some(), left.is_some(), total.is_some()]),
                )?;
                w.field(k::Source::handle, handle, ctx)?
                    .field(k::Source::text, text, ctx)?
                    .field(k::Source::sha256, sha256, ctx)?
                    .opt(k::Source::batch, batch, ctx)?
                    .opt(k::Source::left, left, ctx)?
                    .opt(k::Source::total, total, ctx)?
                    .field(k::Source::epoch, epoch, ctx)?;
                w.end()
            }
            Self::InsertMarkdown {
                handle,
                text,
                at,
                seq,
                dictated,
                anchor,
                head,
                seen,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::InsertMarkdown,
                    count(5, &[anchor.is_some(), head.is_some(), seen.is_some()]),
                )?;
                w.field(k::InsertMarkdown::handle, handle, ctx)?.field(
                    k::InsertMarkdown::text,
                    text,
                    ctx,
                )?;
                w.key(k::InsertMarkdown::at)?.bytes(at)?;
                w.field(k::InsertMarkdown::seq, seq, ctx)?.field(
                    k::InsertMarkdown::dictated,
                    dictated,
                    ctx,
                )?;
                opt_bytes(&mut w, k::InsertMarkdown::anchor, anchor)?;
                opt_bytes(&mut w, k::InsertMarkdown::head, head)?;
                opt_bytes(&mut w, k::InsertMarkdown::seen, seen)?;
                w.end()
            }
            Self::Written { handle, seq, error } => {
                let mut w = UnionWriter::new(e, k::Written, count(2, &[error.is_some()]))?;
                w.field(k::Written::handle, handle, ctx)?
                    .field(k::Written::seq, seq, ctx)?
                    .opt(k::Written::error, error, ctx)?;
                w.end()
            }
            Self::ListVersions { handle, seq } => {
                let mut w = UnionWriter::new(e, k::ListVersions, 2)?;
                w.field(k::ListVersions::handle, handle, ctx)?.field(
                    k::ListVersions::seq,
                    seq,
                    ctx,
                )?;
                w.end()
            }
            Self::GetVersion {
                handle,
                seq,
                version_id,
            } => seq_text(e, k::GetVersion, handle, seq, version_id, ctx),
            Self::MarkVersion { handle, seq, name } => {
                seq_text(e, k::MarkVersion, handle, seq, name, ctx)
            }
            Self::RestoreVersion {
                handle,
                seq,
                version_id,
                base,
            } => {
                let mut w = UnionWriter::new(e, k::RestoreVersion, 4)?;
                w.field(k::RestoreVersion::handle, handle, ctx)?
                    .field(k::RestoreVersion::seq, seq, ctx)?
                    .field(k::RestoreVersion::version_id, version_id, ctx)?;
                w.key(k::RestoreVersion::base)?.bytes(base)?;
                w.end()
            }
            Self::PreviewMarkdown { handle, seq, text } => {
                seq_text(e, k::PreviewMarkdown, handle, seq, text, ctx)
            }
            Self::Versions {
                handle,
                seq,
                head,
                entries,
            } => {
                let mut w = UnionWriter::new(e, k::Versions, count(3, &[!entries.is_empty()]))?;
                w.field(k::Versions::handle, handle, ctx)?
                    .field(k::Versions::seq, seq, ctx)?
                    .field(k::Versions::head, head, ctx)?;
                if !entries.is_empty() {
                    w.field(k::Versions::entries, entries, ctx)?;
                }
                w.end()
            }
            Self::VersionState {
                handle,
                seq,
                state,
                error,
            } => {
                let mut w = UnionWriter::new(
                    e,
                    k::VersionState,
                    count(2, &[state.is_some(), error.is_some()]),
                )?;
                w.field(k::VersionState::handle, handle, ctx)?.field(
                    k::VersionState::seq,
                    seq,
                    ctx,
                )?;
                opt_bytes(&mut w, k::VersionState::state, state)?;
                w.opt(k::VersionState::error, error, ctx)?;
                w.end()
            }
            Self::Preview {
                handle,
                seq,
                state,
                block_lines,
                error,
            } => {
                let mut w =
                    UnionWriter::new(e, k::Preview, count(3, &[state.is_some(), error.is_some()]))?;
                w.field(k::Preview::handle, handle, ctx)?
                    .field(k::Preview::seq, seq, ctx)?;
                opt_bytes(&mut w, k::Preview::state, state)?;
                w.field(k::Preview::block_lines, block_lines, ctx)?.opt(
                    k::Preview::error,
                    error,
                    ctx,
                )?;
                w.end()
            }
            Self::Refused { handle, seq, error } => {
                let mut w = UnionWriter::new(e, k::Refused, 3)?;
                w.field(k::Refused::handle, handle, ctx)?
                    .field(k::Refused::seq, seq, ctx)?
                    .field(k::Refused::error, error, ctx)?;
                w.end()
            }
            Self::DocState {
                handle,
                full,
                unindexed,
            } => {
                let mut w = UnionWriter::new(e, k::DocState, 3)?;
                w.field(k::DocState::handle, handle, ctx)?
                    .field(k::DocState::full, full, ctx)?
                    .field(k::DocState::unindexed, unindexed, ctx)?;
                w.end()
            }
            Self::Reset { handle } => handle_only(e, k::Reset, handle, ctx),
            Self::Open {
                request_id,
                addon_id,
                panel_id,
                panel_epoch,
                doc_id,
                want,
            } => {
                let mut w = UnionWriter::new(e, k::Open, 6)?;
                w.field(k::Open::request_id, request_id, ctx)?
                    .field(k::Open::addon_id, addon_id, ctx)?
                    .field(k::Open::panel_id, panel_id, ctx)?
                    .field(k::Open::panel_epoch, panel_epoch, ctx)?
                    .field(k::Open::doc_id, doc_id, ctx)?
                    .field(k::Open::want, want, ctx)?;
                w.end()
            }
            Self::Opened {
                request_id,
                handle,
                access,
            } => {
                let mut w = UnionWriter::new(e, k::Opened, 3)?;
                w.field(k::Opened::request_id, request_id, ctx)?
                    .field(k::Opened::handle, handle, ctx)?
                    .field(k::Opened::access, access, ctx)?;
                w.end()
            }
            Self::OpenRefused { request_id, reason } => {
                let mut w = UnionWriter::new(e, k::OpenRefused, 2)?;
                w.field(k::OpenRefused::request_id, request_id, ctx)?
                    .field(k::OpenRefused::reason, reason, ctx)?;
                w.end()
            }
        }
    }
}

/// A request of `{1: handle, 2: seq, 3: text}`.
fn seq_text<C, W: Write>(
    e: &mut Encoder<W>,
    discriminant: u16,
    handle: &u64,
    seq: &u64,
    text: &str,
    ctx: &mut C,
) -> Result<(), EncodeError<W::Error>> {
    let mut w = UnionWriter::new(e, discriminant, 3)?;
    w.field(1, handle, ctx)?
        .field(2, seq, ctx)?
        .field(3, text, ctx)?;
    w.end()
}

/// A variant whose only field is the handle at key 1.
fn handle_only<C, W: Write>(
    e: &mut Encoder<W>,
    discriminant: u16,
    handle: &u64,
    ctx: &mut C,
) -> Result<(), EncodeError<W::Error>> {
    let mut w = UnionWriter::new(e, discriminant, 1)?;
    w.field(1, handle, ctx)?;
    w.end()
}

fn opt_bytes<W: Write>(
    w: &mut UnionWriter<'_, W>,
    key: u8,
    value: &Option<Vec<u8>>,
) -> Result<(), EncodeError<W::Error>> {
    if let Some(bytes) = value {
        w.key(key)?.bytes(bytes)?;
    }
    Ok(())
}

fn req_bytes<C>(
    r: &mut UnionReader<'_, '_>,
    key: u8,
    name: &str,
    ctx: &mut C,
) -> Result<Vec<u8>, DecodeError> {
    Ok(r.req::<_, ByteVec>(key, name, ctx)?.into())
}

fn opt_bytes_read<C>(
    r: &mut UnionReader<'_, '_>,
    key: u8,
    ctx: &mut C,
) -> Result<Option<Vec<u8>>, DecodeError> {
    Ok(r.opt::<_, ByteVec>(key, ctx)?.map(Into::into))
}

impl<'b, C> Decode<'b, C> for CollabFrame {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, DecodeError> {
        use collab_frame as k;
        let (mut r, disc) = UnionReader::begin(d, "CollabFrame")?;
        let v = match disc {
            k::Join => Self::Join {
                handle: r.req(k::Join::handle, "handle", ctx)?,
                state_vector: req_bytes(&mut r, k::Join::state_vector, "state_vector", ctx)?,
                prior_client_id: r.opt(k::Join::prior_client_id, ctx)?,
                schema: r.req(k::Join::schema, "schema", ctx)?,
                prior_client_ids: r.list_or_empty(
                    k::Join::prior_client_ids,
                    COLLAB_PRIOR_CLIENTS_MAX,
                    "prior_client_ids",
                    ctx,
                )?,
                epoch: r.req(k::Join::epoch, "epoch", ctx)?,
            },
            k::Update => Self::Update {
                handle: r.req(k::Update::handle, "handle", ctx)?,
                seq: r.req(k::Update::seq, "seq", ctx)?,
                data: req_bytes(&mut r, k::Update::data, "data", ctx)?,
                epoch: r.req(k::Update::epoch, "epoch", ctx)?,
            },
            k::Presence => Self::Presence {
                handle: r.req(k::Presence::handle, "handle", ctx)?,
                clock: r.req(k::Presence::clock, "clock", ctx)?,
                anchor: opt_bytes_read(&mut r, k::Presence::anchor, ctx)?,
                head: opt_bytes_read(&mut r, k::Presence::head, ctx)?,
            },
            k::Leave => Self::Leave {
                handle: r.req(k::Leave::handle, "handle", ctx)?,
            },
            k::Flush => Self::Flush {
                handle: r.req(k::Flush::handle, "handle", ctx)?,
            },
            k::ApplyMarkdown => Self::ApplyMarkdown {
                handle: r.req(k::ApplyMarkdown::handle, "handle", ctx)?,
                text: r.req(k::ApplyMarkdown::text, "text", ctx)?,
                base_sha256: r.req(k::ApplyMarkdown::base_sha256, "base_sha256", ctx)?,
                seq: r.req(k::ApplyMarkdown::seq, "seq", ctx)?,
            },
            k::Transcribe => Self::Transcribe {
                handle: r.req(k::Transcribe::handle, "handle", ctx)?,
                upload_ref: r.req(k::Transcribe::upload_ref, "upload_ref", ctx)?,
                seq: r.req(k::Transcribe::seq, "seq", ctx)?,
                final_: r.req(k::Transcribe::final_, "final", ctx)?,
            },
            k::Part => {
                let msg = r.req(k::Part::msg, "msg", ctx)?;
                let index: u16 = r.req(k::Part::index, "index", ctx)?;
                let total: u16 = r.req(k::Part::total, "total", ctx)?;
                if total < 2 || index >= total {
                    return Err(r.invalid("part index must be below a total of at least 2"));
                }
                let data = req_bytes(&mut r, k::Part::data, "data", ctx)?;
                if data.is_empty() || data.len() > COLLAB_PART_DATA_MAX_BYTES {
                    return Err(
                        r.invalid("part data must hold 1 to COLLAB_PART_DATA_MAX_BYTES bytes")
                    );
                }
                Self::Part {
                    msg,
                    index,
                    total,
                    data,
                }
            }
            k::Hello => Self::Hello {
                handle: r.req(k::Hello::handle, "handle", ctx)?,
                doc_id: r.req(k::Hello::doc_id, "doc_id", ctx)?,
                access: r.req(k::Hello::access, "access", ctx)?,
                client_id: r.req(k::Hello::client_id, "client_id", ctx)?,
                state_vector: req_bytes(&mut r, k::Hello::state_vector, "state_vector", ctx)?,
                state: opt_bytes_read(&mut r, k::Hello::state, ctx)?,
                epoch: r.req(k::Hello::epoch, "epoch", ctx)?,
            },
            k::RemoteUpdate => Self::RemoteUpdate {
                handle: r.req(k::RemoteUpdate::handle, "handle", ctx)?,
                data: req_bytes(&mut r, k::RemoteUpdate::data, "data", ctx)?,
                batch: r.opt(k::RemoteUpdate::batch, ctx)?,
                left: r.opt(k::RemoteUpdate::left, ctx)?,
                total: r.opt(k::RemoteUpdate::total, ctx)?,
                epoch: r.req(k::RemoteUpdate::epoch, "epoch", ctx)?,
                sync: r.req(k::RemoteUpdate::sync, "sync", ctx)?,
            },
            k::Saved => Self::Saved {
                handle: r.req(k::Saved::handle, "handle", ctx)?,
                upto_seq: r.req(k::Saved::upto_seq, "upto_seq", ctx)?,
            },
            k::PeerPresence => Self::PeerPresence {
                handle: r.req(k::PeerPresence::handle, "handle", ctx)?,
                client_id: r.req(k::PeerPresence::client_id, "client_id", ctx)?,
                user_id: r.req(k::PeerPresence::user_id, "user_id", ctx)?,
                name: r.req(k::PeerPresence::name, "name", ctx)?,
                tone: r.req(k::PeerPresence::tone, "tone", ctx)?,
                clock: r.req(k::PeerPresence::clock, "clock", ctx)?,
                anchor: opt_bytes_read(&mut r, k::PeerPresence::anchor, ctx)?,
                head: opt_bytes_read(&mut r, k::PeerPresence::head, ctx)?,
            },
            k::PresenceGone => Self::PresenceGone {
                handle: r.req(k::PresenceGone::handle, "handle", ctx)?,
                client_ids: r.req_list(
                    k::PresenceGone::client_ids,
                    COLLAB_PRESENCE_GONE_MAX,
                    "client_ids",
                    ctx,
                )?,
            },
            k::Transcript => Self::Transcript {
                handle: r.req(k::Transcript::handle, "handle", ctx)?,
                seq: r.req(k::Transcript::seq, "seq", ctx)?,
                text: r.req(k::Transcript::text, "text", ctx)?,
                final_: r.req(k::Transcript::final_, "final", ctx)?,
                error: r.opt(k::Transcript::error, ctx)?,
            },
            k::Closed => Self::Closed {
                handle: r.req(k::Closed::handle, "handle", ctx)?,
                reason: r.req(k::Closed::reason, "reason", ctx)?,
            },
            k::Resync => Self::Resync {
                handle: r.req(k::Resync::handle, "handle", ctx)?,
            },
            k::ReadAttachment => Self::ReadAttachment {
                handle: r.req(k::ReadAttachment::handle, "handle", ctx)?,
                file_id: r.req(k::ReadAttachment::file_id, "file_id", ctx)?,
            },
            k::Attachment => Self::Attachment {
                handle: r.req(k::Attachment::handle, "handle", ctx)?,
                file_id: r.req(k::Attachment::file_id, "file_id", ctx)?,
                grant: r.opt(k::Attachment::grant, ctx)?,
                expires_ms: r.opt(k::Attachment::expires_ms, ctx)?,
                error: r.opt(k::Attachment::error, ctx)?,
                name: r.opt(k::Attachment::name, ctx)?,
            },
            k::FetchImage => Self::FetchImage {
                handle: r.req(k::FetchImage::handle, "handle", ctx)?,
                seq: r.req(k::FetchImage::seq, "seq", ctx)?,
                url: r.req(k::FetchImage::url, "url", ctx)?,
                save: r.req(k::FetchImage::save, "save", ctx)?,
            },
            k::FetchedImage => Self::FetchedImage {
                handle: r.req(k::FetchedImage::handle, "handle", ctx)?,
                seq: r.req(k::FetchedImage::seq, "seq", ctx)?,
                error: r.opt(k::FetchedImage::error, ctx)?,
                mime: r.opt(k::FetchedImage::mime, ctx)?,
                data: opt_bytes_read(&mut r, k::FetchedImage::data, ctx)?,
                file_id: r.opt(k::FetchedImage::file_id, ctx)?,
            },
            k::GetSource => Self::GetSource {
                handle: r.req(k::GetSource::handle, "handle", ctx)?,
            },
            k::Source => Self::Source {
                handle: r.req(k::Source::handle, "handle", ctx)?,
                text: r.req(k::Source::text, "text", ctx)?,
                sha256: r.req(k::Source::sha256, "sha256", ctx)?,
                batch: r.opt(k::Source::batch, ctx)?,
                left: r.opt(k::Source::left, ctx)?,
                total: r.opt(k::Source::total, ctx)?,
                epoch: r.req(k::Source::epoch, "epoch", ctx)?,
            },
            k::InsertMarkdown => Self::InsertMarkdown {
                handle: r.req(k::InsertMarkdown::handle, "handle", ctx)?,
                text: r.req(k::InsertMarkdown::text, "text", ctx)?,
                at: req_bytes(&mut r, k::InsertMarkdown::at, "at", ctx)?,
                seq: r.req(k::InsertMarkdown::seq, "seq", ctx)?,
                dictated: r.req(k::InsertMarkdown::dictated, "dictated", ctx)?,
                anchor: opt_bytes_read(&mut r, k::InsertMarkdown::anchor, ctx)?,
                head: opt_bytes_read(&mut r, k::InsertMarkdown::head, ctx)?,
                seen: opt_bytes_read(&mut r, k::InsertMarkdown::seen, ctx)?,
            },
            k::Written => Self::Written {
                handle: r.req(k::Written::handle, "handle", ctx)?,
                seq: r.req(k::Written::seq, "seq", ctx)?,
                error: r.opt(k::Written::error, ctx)?,
            },
            k::ListVersions => Self::ListVersions {
                handle: r.req(k::ListVersions::handle, "handle", ctx)?,
                seq: r.req(k::ListVersions::seq, "seq", ctx)?,
            },
            k::GetVersion => Self::GetVersion {
                handle: r.req(k::GetVersion::handle, "handle", ctx)?,
                seq: r.req(k::GetVersion::seq, "seq", ctx)?,
                version_id: r.req(k::GetVersion::version_id, "version_id", ctx)?,
            },
            k::MarkVersion => Self::MarkVersion {
                handle: r.req(k::MarkVersion::handle, "handle", ctx)?,
                seq: r.req(k::MarkVersion::seq, "seq", ctx)?,
                name: r.req(k::MarkVersion::name, "name", ctx)?,
            },
            k::RestoreVersion => Self::RestoreVersion {
                handle: r.req(k::RestoreVersion::handle, "handle", ctx)?,
                seq: r.req(k::RestoreVersion::seq, "seq", ctx)?,
                version_id: r.req(k::RestoreVersion::version_id, "version_id", ctx)?,
                base: req_bytes(&mut r, k::RestoreVersion::base, "base", ctx)?,
            },
            k::PreviewMarkdown => Self::PreviewMarkdown {
                handle: r.req(k::PreviewMarkdown::handle, "handle", ctx)?,
                seq: r.req(k::PreviewMarkdown::seq, "seq", ctx)?,
                text: r.req(k::PreviewMarkdown::text, "text", ctx)?,
            },
            k::Versions => Self::Versions {
                handle: r.req(k::Versions::handle, "handle", ctx)?,
                seq: r.req(k::Versions::seq, "seq", ctx)?,
                head: r.req(k::Versions::head, "head", ctx)?,
                entries: r.list_or_empty(
                    k::Versions::entries,
                    COLLAB_VERSIONS_MAX,
                    "entries",
                    ctx,
                )?,
            },
            k::VersionState => Self::VersionState {
                handle: r.req(k::VersionState::handle, "handle", ctx)?,
                seq: r.req(k::VersionState::seq, "seq", ctx)?,
                state: opt_bytes_read(&mut r, k::VersionState::state, ctx)?,
                error: r.opt(k::VersionState::error, ctx)?,
            },
            k::Preview => Self::Preview {
                handle: r.req(k::Preview::handle, "handle", ctx)?,
                seq: r.req(k::Preview::seq, "seq", ctx)?,
                state: opt_bytes_read(&mut r, k::Preview::state, ctx)?,
                block_lines: r.req_list(
                    k::Preview::block_lines,
                    COLLAB_PREVIEW_BLOCKS_MAX,
                    "block_lines",
                    ctx,
                )?,
                error: r.opt(k::Preview::error, ctx)?,
            },
            k::Refused => Self::Refused {
                handle: r.req(k::Refused::handle, "handle", ctx)?,
                seq: r.req(k::Refused::seq, "seq", ctx)?,
                error: r.req(k::Refused::error, "error", ctx)?,
            },
            k::DocState => Self::DocState {
                handle: r.req(k::DocState::handle, "handle", ctx)?,
                full: r.req(k::DocState::full, "full", ctx)?,
                unindexed: r.req(k::DocState::unindexed, "unindexed", ctx)?,
            },
            k::Reset => Self::Reset {
                handle: r.req(k::Reset::handle, "handle", ctx)?,
            },
            k::Open => Self::Open {
                request_id: r.req(k::Open::request_id, "request_id", ctx)?,
                addon_id: r.req(k::Open::addon_id, "addon_id", ctx)?,
                panel_id: r.req(k::Open::panel_id, "panel_id", ctx)?,
                panel_epoch: r.req(k::Open::panel_epoch, "panel_epoch", ctx)?,
                doc_id: r.req(k::Open::doc_id, "doc_id", ctx)?,
                want: r.req(k::Open::want, "want", ctx)?,
            },
            k::Opened => Self::Opened {
                request_id: r.req(k::Opened::request_id, "request_id", ctx)?,
                handle: r.req(k::Opened::handle, "handle", ctx)?,
                access: r.req(k::Opened::access, "access", ctx)?,
            },
            k::OpenRefused => Self::OpenRefused {
                request_id: r.req(k::OpenRefused::request_id, "request_id", ctx)?,
                reason: r.req(k::OpenRefused::reason, "reason", ctx)?,
            },
            other => return Err(r.unknown_variant(other)),
        };
        r.end()?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_err(build: impl FnOnce(&mut Encoder<&mut Vec<u8>>)) -> String {
        let mut buf = Vec::new();
        build(&mut Encoder::new(&mut buf));
        match minicbor::decode::<CollabFrame>(&buf) {
            Ok(v) => panic!("decoded {v:?}"),
            Err(e) => e.to_string(),
        }
    }

    /// Key 9 of `CollabMaterialized` is retired (structs have no lock
    /// entries): no field may take it again, or an addon built against the
    /// old meaning would read a new value as the newest row id.
    #[test]
    fn collab_materialized_never_reuses_key_9() {
        let doc = CollabMaterialized {
            doc_id: "d".into(),
            title: "t".into(),
            markdown: "m".into(),
            state_vector: vec![0],
            content_sha256: Hash32([0; 32]),
            word_count: 1,
            schema: 1,
            materialized_ms: 1,
            authored_here: true,
            edited: true,
            edited_ms: 1,
            update_count: 2,
        };
        let bytes = minicbor::to_vec(&doc).expect("encode");
        let mut d = minicbor::Decoder::new(&bytes);
        let len = d.map().expect("map").expect("definite");
        let mut keys = Vec::new();
        for _ in 0..len {
            keys.push(d.u32().expect("key"));
            d.skip().expect("value");
        }
        assert!(!keys.contains(&9), "key 9 is retired: {keys:?}");
    }

    /// Key 6 of `InsertMarkdown` (a delete set computed by the browser) is
    /// retired: no field may take it again, and a frame still carrying it is
    /// refused instead of read as a paste without its selection.
    #[test]
    fn insert_markdown_never_reuses_key_6() {
        let frame = CollabFrame::InsertMarkdown {
            handle: 1,
            text: "- a".into(),
            at: vec![1],
            seq: 2,
            dictated: false,
            anchor: Some(vec![3]),
            head: Some(vec![4]),
            seen: Some(vec![0]),
        };
        let bytes = minicbor::to_vec(&frame).expect("encode");
        let mut d = minicbor::Decoder::new(&bytes);
        let len = d.map().expect("map").expect("definite");
        let mut keys = Vec::new();
        for _ in 0..len {
            keys.push(d.u32().expect("key"));
            d.skip().expect("value");
        }
        assert!(!keys[1..].contains(&6), "key 6 is retired: {keys:?}");
        let err = decode_err(|e| {
            e.map(7).unwrap().u8(0).unwrap().u8(22).unwrap();
            e.u8(1).unwrap().u64(1).unwrap();
            e.u8(2).unwrap().str("- a").unwrap();
            e.u8(3).unwrap().bytes(&[1]).unwrap();
            e.u8(4).unwrap().u64(2).unwrap();
            e.u8(5).unwrap().bool(false).unwrap();
            e.u8(6).unwrap().bytes(&[0]).unwrap();
        });
        assert!(err.contains("unknown key 6"), "{err}");
    }

    /// The browser is untrusted: a frame with a missing required field, an
    /// explicit null for an absent one, a key the variant lacks or an unknown
    /// discriminant must never reach the room as a partial frame.
    #[test]
    fn reader_refuses_malformed_collab_frames() {
        // Join = {0: 0, 1: handle, 2: state_vector, 3?: prior_client_id, 4: schema}.
        let err = decode_err(|e| {
            e.map(3).unwrap().u8(0).unwrap().u8(0).unwrap();
            e.u8(1).unwrap().u64(7).unwrap();
            e.u8(2).unwrap().bytes(&[0]).unwrap();
        });
        assert!(err.contains("missing schema"), "{err}");
        let err = decode_err(|e| {
            e.map(5).unwrap().u8(0).unwrap().u8(0).unwrap();
            e.u8(1).unwrap().u64(7).unwrap();
            e.u8(2).unwrap().bytes(&[0]).unwrap();
            e.u8(3).unwrap().null().unwrap();
            e.u8(4).unwrap().u32(1).unwrap();
        });
        assert!(err.contains("null"), "{err}");
        let err = decode_err(|e| {
            e.map(3).unwrap().u8(0).unwrap().u8(3).unwrap();
            e.u8(1).unwrap().u64(7).unwrap();
            e.u8(2).unwrap().u64(1).unwrap();
        });
        assert!(err.contains("unknown key 2"), "{err}");
        let err = decode_err(|e| {
            e.map(2).unwrap().u8(0).unwrap().u16(999).unwrap();
            e.u8(1).unwrap().u64(7).unwrap();
        });
        assert!(err.contains("unknown variant 999"), "{err}");
        // A part claiming index past its total.
        let err = decode_err(|e| {
            e.map(5).unwrap().u8(0).unwrap().u8(7).unwrap();
            e.u8(1).unwrap().u32(1).unwrap();
            e.u8(2).unwrap().u16(2).unwrap();
            e.u8(3).unwrap().u16(2).unwrap();
            e.u8(4).unwrap().bytes(&[1]).unwrap();
        });
        assert!(err.contains("part index"), "{err}");
    }
}
