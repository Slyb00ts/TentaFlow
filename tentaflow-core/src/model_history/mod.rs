// =============================================================================
// File: model_history/mod.rs - what happened to every model, from its data to its withdrawal
// Purpose: a list of events that only grows. The program writes one at the moment
//          something happens; nobody types it in. The register of models and the page
//          of a model are read from it, so a model keeps its past after its service,
//          its dataset or the person who trained it is gone.
// =============================================================================

pub mod places;
pub mod register;
pub mod store;
#[cfg(test)]
pub(crate) mod tests;
pub mod trained;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A step in the life of a model, in the order a reader expects them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

impl Stage {
    const ALL: [Self; 8] = [
        Self::Import,
        Self::Training,
        Self::Tuning,
        Self::Evaluation,
        Self::Export,
        Self::Deployment,
        Self::Publication,
        Self::Withdrawal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Training => "training",
            Self::Tuning => "tuning",
            Self::Evaluation => "evaluation",
            Self::Export => "export",
            Self::Deployment => "deployment",
            Self::Publication => "publication",
            Self::Withdrawal => "withdrawal",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stage| stage.as_str() == text)
    }
}

/// Where a model comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Trained,
    Service,
    Provider,
}

impl Origin {
    const ALL: [Self; 3] = [Self::Trained, Self::Service, Self::Provider];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trained => "trained",
            Self::Service => "service",
            Self::Provider => "provider",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|origin| origin.as_str() == text)
    }
}

/// One version of one model of the register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    /// The organization that sees it. Empty for a model that serves every organization of the
    /// server, as every service does.
    pub org_id: String,
    pub id: String,
    pub name: String,
    pub origin: Origin,
    /// The id of the model in ML Studio, or the weights a service was told to load.
    pub version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: String,
    /// The server it happened on. Empty when the row it was read from does not say.
    pub node_id: String,
    pub model: Model,
    pub stage: Stage,
    /// What runs or offers the model, for a deployment, a publication and the end of either.
    pub place: String,
    pub at: String,
    /// The number of the account. `None` for what the program did by itself.
    pub actor_id: Option<String>,
    pub details: Details,
}

/// What a stage can say about itself. Left out where there is nothing to say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub algorithm: String,
    /// The trainer or the base weights, by the version the evidence of the training names.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub algorithm_version: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metrics: BTreeMap<String, f64>,
    /// The algorithms tried before one was chosen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub compared: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<Data>,
    /// How many versions of data there were, when more than `data` lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_total: Option<usize>,
    /// How long the training took.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    /// Where the weights came from, or the file format they were exported to.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// The service that runs the model.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub service: String,
    /// The name the model answers to.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub served_as: String,
    /// The AI task that holds the evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Read later from what the program still had. The history was not kept at the time, so a
    /// missing person means that nobody knows, not that the program did it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reconstructed: bool,
}

/// A version of data, under the id and the digest the catalogue of data and the evidence of
/// trainings use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Data {
    pub asset_id: String,
    pub version_id: String,
    pub digest: String,
    pub name: String,
    pub rows: Option<u64>,
    pub created_at: String,
}

/// Who does something, and on which server.
#[derive(Debug, Clone, PartialEq)]
pub struct By {
    pub node_id: String,
    pub actor_id: Option<String>,
}

impl By {
    pub fn person(node_id: &str, user_id: Option<&str>) -> Self {
        Self {
            node_id: node_id.to_string(),
            actor_id: user_id.map(str::to_string),
        }
    }

    pub fn program(node_id: &str) -> Self {
        Self::person(node_id, None)
    }
}

/// The same thing has the same id on every server and after every repetition.
fn id_of(parts: &[&str]) -> String {
    // The length in front keeps ("a", "bc") and ("ab", "c") apart.
    let name: String = parts
        .iter()
        .map(|part| format!("{}:{part}", part.len()))
        .collect();
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, name.as_bytes()).to_string()
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

/// A moment as SQLite writes it (`YYYY-MM-DD HH:MM:SS`, in UTC), in the form events use, so
/// that moments from both sources sort together.
fn moment(sqlite: &str) -> String {
    chrono::NaiveDateTime::parse_from_str(sqlite, "%Y-%m-%d %H:%M:%S")
        .map(|at| {
            at.and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
        })
        .unwrap_or_else(|_| sqlite.to_string())
}
