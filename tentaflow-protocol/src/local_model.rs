// =============================================================================
// File: local_model.rs - wire of the deploy wizard's own-model tabs
// Purpose: one `MessageBody::LocalModelBody` slot for a model that comes from no
//          catalog: looking at a folder that is already on the server, and sending
//          the files of one from the browser. The deploy itself is the ordinary one;
//          its config names the model's place in `local_model`.
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

/// One file of a model. In an upload `path` is relative to the model's folder.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct File {
    pub path: String,
    pub size_bytes: u64,
}

/// A model an engine can load.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Model {
    /// Absolute path on the server: what the deploy config carries.
    pub path: String,
    /// The name it would be served under.
    pub name: String,
    pub files: u32,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The path does not begin at the root of the disk.
    NotAbsolute,
    NotFound,
    /// The server may not read it.
    Unreadable,
    /// The engine takes a folder and this is a file.
    NotAFolder,
    /// There is no `config.json`.
    NoConfig,
    /// There are no weights in the engine's format.
    NoWeights,
    /// The index of the weights names a file that is not there (`detail`).
    MissingFile,
    /// The chosen files hold more than one model.
    SeveralModels,
    /// A model of this name was uploaded before (`detail` is its path).
    NameTaken,
    /// The disk has only `detail` bytes left.
    NoSpace,
    /// The upload was cancelled, or the server started again meanwhile.
    UploadGone,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Refusal {
    pub problem: Problem,
    #[serde(default)]
    pub detail: String,
}

/// Exactly one of the three is there; `choices` when the folder holds several
/// models and the person has to say which.
#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Found {
    #[serde(default)]
    pub model: Option<Model>,
    #[serde(default)]
    pub refusal: Option<Refusal>,
    #[serde(default)]
    pub choices: Vec<File>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum Payload {
    /// Whether `engine_id` can load what lies at `path` on the answering node.
    CheckRequest {
        engine_id: String,
        path: String,
    },
    CheckResponse(Found),
    UploadStartRequest {
        engine_id: String,
        name: String,
        files: Vec<File>,
    },
    UploadStartResponse {
        #[serde(default)]
        upload_id: Option<String>,
        #[serde(default)]
        refusal: Option<Refusal>,
    },
    /// The next piece of file number `file`. A piece that does not begin where the
    /// server's copy ends is not written; the answer says where that is.
    UploadChunkRequest {
        upload_id: String,
        file: u32,
        offset: u64,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    UploadChunkResponse {
        /// How much of the file the server has.
        #[serde(default)]
        received_bytes: u64,
        #[serde(default)]
        refusal: Option<Refusal>,
    },
    UploadFinishRequest {
        upload_id: String,
    },
    UploadFinishResponse(Found),
    UploadCancelRequest {
        upload_id: String,
    },
    UploadCancelResponse {},
}
