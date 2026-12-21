// ============ File: knowledge.rs - Core-only knowledge source exports ============

use minicbor::{Decode, Encode};

pub const KNOWLEDGE_MANIFEST_EXPORT: &str = "on_knowledge_manifest";
pub const KNOWLEDGE_CHECK_EXPORT: &str = "on_knowledge_check";
pub const KNOWLEDGE_FETCH_EXPORT: &str = "on_knowledge_fetch";

/// Panels opt in by declaring this state key with an empty text value.
/// Core replaces it with an opaque token when the caller's visible project
/// directory changes. Clients must reread the directory before reuse.
pub const PROJECT_ACCESS_REVISION: &str = "project_access_revision";

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeManifestInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub owner: String,
    #[n(2)]
    pub after: Option<String>,
    #[n(3)]
    pub limit: u32,
    #[n(4)]
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeRevision {
    #[n(0)]
    pub doc_id: String,
    /// Local revision of the complete document, including its access list.
    /// Manifest scans never have to load or serialize unmodified markdown.
    #[n(2)]
    pub version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeManifestOutput {
    #[n(0)]
    pub documents: Vec<KnowledgeRevision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeFetchInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub owner: String,
    #[n(2)]
    pub doc_ids: Vec<String>,
    #[n(3)]
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeDocument {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub title: String,
    #[n(2)]
    pub body: String,
    #[n(3)]
    pub grants: Vec<KnowledgeEvidence>,
    #[n(4)]
    pub owner: String,
    #[n(5)]
    pub metadata: KnowledgeMetadata,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeMetadata {
    #[n(0)]
    pub version: i64,
    #[n(1)]
    pub updated_ms: i64,
    #[n(2)]
    pub folder_id: Option<String>,
    #[n(3)]
    pub folder: Option<String>,
    #[n(4)]
    pub tags: Vec<String>,
    #[n(5)]
    pub title_norm: String,
    #[n(6)]
    pub aliases: Vec<String>,
    #[n(7)]
    pub targets: Vec<String>,
    #[n(8)]
    pub links: Vec<String>,
    #[n(9)]
    pub has_image: bool,
    #[n(10)]
    pub project: Option<KnowledgeEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeFetchOutput {
    #[n(0)]
    pub documents: Vec<KnowledgeDocument>,
    /// Revocations remain reportable after the last reader was removed.
    #[n(1)]
    pub withdrawals: Vec<KnowledgeWithdrawal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeWithdrawal {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub owner: String,
    #[n(2)]
    pub subject_kind: u8,
    #[n(3)]
    pub subject_id: String,
    #[n(4)]
    pub stamp_ms: i64,
    /// The withdrawn grant covers this collection. The document remains
    /// the requested member through which the withdrawal was observed.
    #[n(5)]
    pub collection_id: Option<String>,
}

/// Only a routing hint. Core never opens a user scope from a guest-supplied owner.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeChangedInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub owner: String,
    #[n(2)]
    pub doc_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeGrantInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub doc_id: String,
    #[n(2)]
    pub subject_kind: u8,
    #[n(3)]
    pub subject_id: String,
    #[n(4)]
    pub stamp_ms: i64,
    #[n(5)]
    pub collection: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeEvidence {
    #[n(0)]
    pub subject_kind: u8,
    #[n(1)]
    pub subject_id: String,
    #[n(2)]
    pub stamp_ms: i64,
    #[cbor(n(3), with = "minicbor::bytes")]
    pub grant: Vec<u8>,
    /// The signed subject covers this collection instead of a single document.
    #[n(4)]
    pub collection_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeProjectProof {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub owner: String,
    #[n(2)]
    pub evidence: KnowledgeEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeProjectReadersInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub proofs: Vec<KnowledgeProjectProof>,
}

wire_enum! {
    pub enum KnowledgeAuditKind {
        DocumentShare = 0 => "document_share",
        FolderShare = 1 => "folder_share",
        DocumentMove = 2 => "document_move",
        FolderMove = 3 => "folder_move",
        LinkProject = 4 => "link_project",
        UnlinkProject = 5 => "unlink_project",
        Purge = 6 => "purge",
        Retention = 7 => "retention",
    }
}

/// The guest reports only the target of an already committed change. Core
/// supplies the actor, organization, instance, resource type and action.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeAuditInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub kind: KnowledgeAuditKind,
    #[n(2)]
    pub ids: Vec<String>,
}

/// Core resolves the readers from the committed store, never from this request.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeShareApplyInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub doc_ids: Vec<String>,
}

/// Navigation within the calling instance. The host resolves the viewer.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeSearchInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub phrase: String,
    #[n(2)]
    pub limit: u32,
}

/// Only published, authorized documents can appear here. An unfinished
/// text refresh can add further matches without another source edit.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeSearchResult {
    #[n(0)]
    pub ids: Vec<String>,
    #[n(1)]
    pub pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeStatusInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub doc_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeStatus {
    #[n(0)]
    pub text_ready: bool,
    #[n(1)]
    pub embeddings: bool,
    #[n(2)]
    pub generation: bool,
    #[n(3)]
    pub graph_enabled: bool,
    #[n(4)]
    pub can_share_org: bool,
    #[n(5)]
    pub can_federate: bool,
    /// Owned documents awaiting indexing. No other user's work is exposed.
    #[n(6)]
    pub pending: Vec<String>,
    #[n(7)]
    pub can_set_graph: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeGraphSetting {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeProject {
    #[n(0)]
    pub id: String,
    #[n(1)]
    pub name: String,
    #[n(2)]
    pub archived: bool,
}

wire_enum! {
    pub enum KnowledgeViewKind {
        Search = 0 => "search",
        Ask = 1 => "ask",
        Graph = 2 => "graph",
    }
}

wire_enum! {
    pub enum KnowledgeFrameKind {
        Graph = 0 => "graph",
        Patch = 1 => "patch",
        Hits = 2 => "hits",
        Answer = 3 => "answer",
        Finish = 4 => "finish",
        Error = 5 => "error",
        Clear = 6 => "clear",
    }
}

wire_enum! {
    pub enum KnowledgeViewError {
        Denied = 0 => "denied",
        Invalid = 1 => "invalid",
        Unavailable = 2 => "unavailable",
        NoModel = 3 => "no_model",
        Busy = 4 => "busy",
    }
}

wire_enum! {
    pub enum KnowledgeNodeKind {
        Note = 0 => "note",
        Tag = 1 => "tag",
        Project = 2 => "project",
        Entity = 3 => "entity",
        Person = 4 => "person",
        Organization = 5 => "organization",
        Topic = 6 => "topic",
    }
}

wire_enum! {
    pub enum KnowledgeEdgeKind {
        WikiLink = 0 => "wiki-link",
        Mention = 1 => "mention",
        Relation = 2 => "relation",
        Similarity = 3 => "similarity",
        ProjectLink = 4 => "project-link",
        Bridge = 5 => "bridge",
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeFilter {
    #[n(0)]
    pub tags: Vec<String>,
    #[n(1)]
    pub folders: Vec<String>,
    #[n(2)]
    pub authors: Vec<String>,
    #[n(3)]
    pub projects: Vec<String>,
    #[n(4)]
    pub from_ms: Option<i64>,
    #[n(5)]
    pub to_ms: Option<i64>,
    #[n(6)]
    pub has_image: bool,
    #[n(7)]
    pub shared: bool,
    #[n(8)]
    pub mine: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeViewInput {
    #[n(0)]
    pub source: String,
    #[n(1)]
    pub kind: KnowledgeViewKind,
    #[n(2)]
    pub query: String,
    #[n(3)]
    pub center: Option<String>,
    #[n(4)]
    pub depth: u8,
    #[n(5)]
    pub limit: u32,
    #[n(6)]
    pub federate: bool,
    #[n(7)]
    pub filter: KnowledgeFilter,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeSubscription {
    #[n(0)]
    pub handle: String,
    #[n(1)]
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeResult {
    #[n(0)]
    pub doc_id: Option<String>,
    #[n(1)]
    pub title: String,
    #[n(2)]
    pub author: String,
    #[n(3)]
    pub text: String,
    #[n(4)]
    pub project_id: Option<String>,
    #[n(5)]
    pub project_name: Option<String>,
    #[n(6)]
    pub file_id: Option<String>,
    #[n(7)]
    pub location: String,
    #[n(8)]
    pub number: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeLabel {
    #[n(0)]
    pub stable_key: String,
    #[n(1)]
    pub label: String,
    #[n(2)]
    pub doc_id: Option<String>,
    #[n(3)]
    pub tags: Vec<String>,
    #[n(4)]
    pub folder: Option<String>,
    #[n(5)]
    pub owner: Option<String>,
    #[n(6)]
    pub project: Option<String>,
    #[n(7)]
    pub date: Option<i64>,
    #[n(8)]
    pub project_id: Option<String>,
}

/// Dense ids belong to one view only. Node and edge columns are parallel
/// arrays so a page needs no per-edge map, key names or repeated labels.
#[derive(Debug, Default, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeGraphPage {
    #[n(0)]
    pub start: bool,
    #[n(1)]
    pub done: bool,
    #[n(2)]
    pub scope: String,
    #[n(3)]
    pub center_id: Option<u32>,
    #[n(4)]
    pub depth: u8,
    #[n(5)]
    pub nodes: Vec<u32>,
    #[n(6)]
    pub types: Vec<KnowledgeNodeKind>,
    #[n(7)]
    pub weights: Vec<f32>,
    #[n(8)]
    pub groups: Vec<u16>,
    #[n(9)]
    pub labels: Vec<KnowledgeLabel>,
    #[n(10)]
    pub edges: Vec<u32>,
    #[n(11)]
    pub sources: Vec<u32>,
    #[n(12)]
    pub targets: Vec<u32>,
    #[n(13)]
    pub kinds: Vec<KnowledgeEdgeKind>,
    #[cbor(n(14), with = "minicbor::bytes")]
    pub strengths: Vec<u8>,
    #[n(15)]
    pub remove_nodes: Vec<u32>,
    #[n(16)]
    pub remove_edges: Vec<u32>,
}

pub const KNOWLEDGE_FRAME_MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeFrame {
    #[n(0)]
    pub kind: KnowledgeFrameKind,
    #[n(1)]
    pub handle: String,
    #[n(2)]
    pub page: Option<KnowledgeGraphPage>,
    #[n(3)]
    pub hits: Option<Vec<KnowledgeResult>>,
    #[n(4)]
    pub delta: Option<String>,
    #[n(5)]
    pub no_model: bool,
    #[n(6)]
    pub pending: bool,
    #[n(7)]
    pub error: Option<KnowledgeViewError>,
    /// One entry per result in rank order. A positive entry reuses the
    /// previous one-based rank. Zero requires a row in hits at the new rank.
    #[n(8)]
    pub hit_order: Option<Vec<u32>>,
}

impl KnowledgeFrame {
    pub fn new(handle: &str, kind: KnowledgeFrameKind) -> Self {
        Self {
            kind,
            handle: handle.into(),
            page: None,
            hits: None,
            delta: None,
            no_model: false,
            pending: false,
            error: None,
            hit_order: None,
        }
    }
}

/// Revalidation of an indexed candidate before it is ranked or disclosed.
/// Uses KnowledgeFetchInput for the key set and never returns document text.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KnowledgeCheck {
    #[n(0)]
    pub doc_id: String,
    #[n(1)]
    pub owner: String,
    #[n(2)]
    pub version: i64,
    #[n(3)]
    pub grants: Vec<KnowledgeEvidence>,
    #[n(4)]
    pub project: Option<KnowledgeEvidence>,
}
