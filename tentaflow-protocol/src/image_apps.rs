// =============================================================================
// File: image_apps.rs - wire of applications that answer about a picture
// Purpose: one `MessageBody::ImageAppsBody` slot for the models that read
//          pictures and for the applications people build on them without code:
//          a picture, an instruction and a model, published for a group.
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PictureModel {
    /// The name the model is asked by.
    pub id: String,
}

/// Why nothing answers a question with a picture.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum NoReader {
    /// No model on this server reads pictures. One elsewhere does not count: no
    /// picture leaves the server.
    NoModel,
    /// There are such models, but none this person may use.
    NoRight,
    /// Nobody confirmed the version of a model that reads them.
    Version,
    /// The data protection policy lets no model read a picture.
    Policy,
    /// The flow gives pictures to no model.
    Flow,
    /// The flow always asks this model, which reads none.
    SetModel { model: String },
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ImageAppGroup {
    pub id: String,
    pub name: String,
}

/// What only a person who may change the application sees.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ImageAppSetup {
    pub instruction: String,
    pub model: String,
    /// The groups that may use the application.
    pub groups: Vec<String>,
    /// The version the setup was read from, sent back with a change.
    pub version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum ImageAppsPayload {
    /// What would answer a question with a picture sent to this flow and model.
    ModelsRequest {
        flow_id: Option<String>,
        model_id: Option<String>,
    },
    ModelsResponse {
        /// What was named answers it as it is.
        reads: bool,
        /// Models that may answer instead, the first one being the usual choice.
        models: Vec<PictureModel>,
        refusal: Option<NoReader>,
    },
    GetRequest {
        id: String,
    },
    GetResponse {
        name: String,
        description: String,
        /// Absent for a person who only uses the application.
        setup: Option<ImageAppSetup>,
    },
    /// Every group an application can be published for.
    GroupsRequest,
    GroupsResponse {
        groups: Vec<ImageAppGroup>,
    },
    SaveRequest {
        /// Absent when publishing for the first time.
        id: Option<String>,
        /// The version the change was made from; absent when publishing for the first time.
        version: Option<i64>,
        name: String,
        description: String,
        instruction: String,
        model: String,
        groups: Vec<String>,
    },
    SavedResponse {
        id: String,
    },
}
