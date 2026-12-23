// =============================================================================
// File: prompts.rs - wire of the prompt library
// Purpose: one `MessageBody::PromptsBody` slot for the prompts people write once
//          and use in many flows. Every save is a new version; a flow points at
//          a prompt and either one fixed version of it or the newest one.
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// Who wrote a version. The account may be gone since: its number stays, a name
/// taken from anywhere else does not.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PromptAuthor {
    pub id: String,
    /// Absent once the account was removed.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PromptSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Names written as `{name}` in the text, in the order they appear.
    pub fields: Vec<String>,
    /// Language of a factory prompt shipped in several; empty otherwise.
    pub language: String,
    pub version: u32,
    pub version_id: String,
    pub updated_at_epoch: u64,
    /// Absent for a version TentaFlow itself ships.
    pub author: Option<PromptAuthor>,
    /// How many places use the prompt.
    pub used_in: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PromptVersion {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    /// What the author said was changed.
    pub note: String,
    /// The number of the version this one brought back.
    pub restored_from: Option<u32>,
    pub created_at_epoch: u64,
    pub author: Option<PromptAuthor>,
    /// The paired server the version was written on, when it was not this one.
    pub server: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum PromptPlace {
    Flow {
        id: String,
        name: String,
        /// The flow answers requests now, so a change reaches people at once.
        active: bool,
        /// The block of the flow, as its author called it.
        block: String,
    },
    /// A published process works with the copy of the flow it was published with.
    Process {
        id: String,
        name: String,
        block: String,
    },
    /// A process of somebody else. Only its owner sees which one, so this says whom to ask.
    ProcessOf { owner: PromptAuthor },
    /// Meeting notes are always written with the newest version.
    MeetingNotes,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PromptUse {
    pub place: PromptPlace,
    /// The number of the fixed version; absent when the place follows the newest.
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum PromptsPayload {
    ListRequest,
    ListResponse {
        prompts: Vec<PromptSummary>,
    },
    GetRequest {
        id: String,
    },
    GetResponse {
        prompt: PromptSummary,
        content: String,
        /// Newest first, without their texts.
        versions: Vec<PromptVersion>,
        uses: Vec<PromptUse>,
    },
    VersionRequest {
        id: String,
        version_id: String,
    },
    VersionResponse {
        version: PromptVersion,
        content: String,
    },
    SaveRequest {
        /// Absent when creating.
        id: Option<String>,
        /// The version the text was edited from; absent when creating.
        base_version_id: Option<String>,
        name: String,
        description: String,
        content: String,
        note: String,
    },
    RestoreRequest {
        id: String,
        version_id: String,
        base_version_id: String,
    },
    SavedResponse {
        id: String,
        version: u32,
        version_id: String,
        /// Places that follow the newest version and work with the new text now.
        changed_now: Vec<PromptUse>,
    },
    /// Nothing was saved: somebody saved `latest` while the text was being edited.
    OutdatedResponse {
        latest: PromptVersion,
    },
    DeleteRequest {
        id: String,
    },
    /// `deleted` is false while `uses` names the places that still need the prompt,
    /// or `unread` those that could not be read, so nobody knows whether they do.
    DeleteResponse {
        deleted: bool,
        uses: Vec<PromptUse>,
        unread: Vec<PromptPlace>,
    },
}
