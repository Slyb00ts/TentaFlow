// =============================================================================
// File: model_register.rs - wire of the register of models
// Purpose: one `MessageBody::ModelRegisterBody` slot for the list of all models and
//          for what happened to one of them. There is nothing to write: the program
//          keeps the history by itself.
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

use crate::AccountRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Trained,
    Service,
    Provider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    InUse,
    /// It is being taught now, and there is nothing to use yet.
    Training,
    Unused,
    Withdrawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Import,
    Training,
    Tuning,
    Evaluation,
    Export,
    Deployment,
    Publication,
    Withdrawal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataState {
    Current,
    /// The dataset has another content by now.
    Changed,
    Removed,
}

/// Who did something and when.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Moment {
    pub stage: Stage,
    pub at_epoch: u64,
    /// Absent for what the program did by itself, and where nobody knows.
    pub actor: Option<AccountRef>,
    /// Written down later, from what the program still had.
    pub reconstructed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Version {
    pub id: String,
    pub number: u32,
    pub state: State,
    pub since_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub origin: Origin,
    /// The provider that runs the model, or the weights a service loads.
    pub source: String,
    pub state: State,
    /// The newest first.
    pub versions: Vec<Version>,
    pub last: Moment,
}

/// A version of data, under the id and the digest of the catalogue of data.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct Data {
    pub asset_id: String,
    pub version_id: String,
    pub digest: String,
    pub name: String,
    pub rows: Option<u64>,
    pub created_at_epoch: u64,
    pub state: DataState,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub struct Event {
    pub version_id: String,
    pub moment: Moment,
    /// The paired server it happened on, when it was not this one.
    pub server: Option<String>,
    pub algorithm: String,
    pub algorithm_version: String,
    /// Names and values as text, in the order of names.
    pub parameters: Vec<(String, String)>,
    pub metrics: Vec<(String, f64)>,
    /// The algorithms tried before one was chosen.
    pub compared: Vec<String>,
    pub data: Vec<Data>,
    /// How many versions of data there were, when more than `data` lists.
    pub data_total: Option<u64>,
    /// How long the training took.
    pub seconds: Option<u64>,
    /// Where the weights came from, or the format of the file.
    pub source: String,
    pub service: String,
    /// The name the model answers to.
    pub served_as: String,
    /// The AI task that holds the evidence.
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, SerdeSerialize, SerdeDeserialize)]
pub enum Payload {
    ListRequest,
    ListResponse {
        models: Vec<Model>,
    },
    GetRequest {
        id: String,
    },
    GetResponse {
        model: Model,
        /// The oldest first.
        events: Vec<Event>,
    },
}
