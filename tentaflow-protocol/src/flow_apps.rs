// =============================================================================
// File: flow_apps.rs - wire of applications with a form
// Purpose: one `MessageBody::FlowAppsBody` slot for the applications a flow is
//          offered as: people fill in the fields its author chose, the flow works
//          on them and its result is shown to whoever sent them.
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum AppFieldKind {
    Text,
    LongText,
    Number,
    /// One of `AppField::options`.
    Choice,
    YesNo,
    /// `YYYY-MM-DD`.
    Date,
    /// The flow gets `{ "name", "type", "data" }`, the content in base64.
    File,
}

/// One field of the form. Also how a flow keeps it in its definition.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AppField {
    /// What the blocks of the flow read it by: `payload.<id>`.
    pub id: String,
    /// What people see.
    pub name: String,
    pub kind: AppFieldKind,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

/// A file picked for a field, sent before with `DocumentsUploadChunkRequest`.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AppFile {
    pub field: String,
    pub upload_id: String,
    pub name: String,
    pub mime: String,
}

/// What somebody sent to an application, and how far it is.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AppRun {
    pub id: String,
    /// `waiting`, `running`, `done`, `failed` or `cancelled`.
    pub state: String,
    pub created_ms: i64,
    pub ended_ms: Option<i64>,
    /// Why it failed, a code.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum FlowAppsPayload {
    GetRequest {
        id: String,
    },
    GetResponse {
        name: String,
        description: String,
        fields: Vec<AppField>,
        /// What the caller sent before, the newest first.
        runs: Vec<AppRun>,
    },
    StartRequest {
        id: String,
        /// The values of the fields, a JSON object.
        values: String,
        files: Vec<AppFile>,
    },
    StartResponse {
        run: AppRun,
    },
    RunsRequest {
        id: String,
    },
    RunsResponse {
        runs: Vec<AppRun>,
    },
    /// A part of the result, because one frame does not hold every file.
    ResultRequest {
        id: String,
        run_id: String,
        offset: u64,
    },
    ResultResponse {
        /// Absent when the flow ended without a result.
        mime: Option<String>,
        /// The name of a file.
        name: Option<String>,
        total: u64,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    /// Stops a run that has not ended, deletes one that has.
    StopRequest {
        id: String,
        run_id: String,
    },
    StopResponse {
        runs: Vec<AppRun>,
    },
}
