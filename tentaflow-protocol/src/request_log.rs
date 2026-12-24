// =============================================================================
// File: request_log.rs - the requests sent to the HTTP addresses of the server
//
// Who sent a request, when, from where, to which route, how it ended and how
// long it took. What was asked and answered is not kept, so it is not here.
// =============================================================================

use serde::{Deserialize, Serialize};

/// How far the requests that fit the filters are counted.
pub const REQUEST_LOG_COUNTED: u64 = 100_000;

/// A route the page knows by a name, with the method it is asked with; `None` =
/// any. A `start` that ends with `/` stands for all routes under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLogRoute {
    pub method: Option<String>,
    pub start: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestLogResult {
    Ok,
    /// Nobody let it in: no right, no key, too many at once.
    Refused,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLogFilters {
    /// Part of a path, of the name of a person or a key, or of an address.
    pub search: Option<String>,
    /// The routes whose name has the searched text in it: the page names them.
    pub routes: Vec<RequestLogRoute>,
    pub result: Option<RequestLogResult>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLogEntry {
    pub id: String,
    pub time_ms: i64,
    pub method: String,
    /// The route that served it (`/v1/bus/topics/:topic/records`).
    pub route: String,
    /// The route with the names that may be shown.
    pub path: String,
    pub status: u16,
    pub duration_ms: u64,
    pub from: Option<String>,
    /// The person, or the owner of the key.
    pub who: Option<String>,
    pub key_name: Option<String>,
    pub node_id: String,
    pub node_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLogNode {
    pub node_id: String,
    pub name: String,
}

/// A PostgreSQL database the requests may be kept in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLogDatabase {
    pub id: String,
    pub name: String,
}

/// Where the requests are kept and for how long, and what there is now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLogStore {
    pub keep_days: u32,
    /// `sqlite` or `postgres`.
    pub storage: String,
    pub pg_bridge_id: Option<String>,
    pub pg_bridges: Vec<RequestLogDatabase>,
    pub rows: u64,
    pub bytes: u64,
    /// Requests that were served and could not be written down.
    pub lost: u64,
    pub lost_since_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestLogPayload {
    ListRequest {
        filters: RequestLogFilters,
        /// `next` of the page before.
        before: Option<String>,
        limit: u32,
    },
    ListResponse {
        requests: Vec<RequestLogEntry>,
        next: Option<String>,
        /// How many there are in all with these filters; above
        /// [`REQUEST_LOG_COUNTED`] only that there are more.
        total: u64,
        keep_days: u32,
        /// The nodes, or the database, that did not answer.
        away: Vec<RequestLogNode>,
    },
    ExportRequest {
        filters: RequestLogFilters,
    },
    ExportResponse {
        csv: String,
        row_count: u64,
        /// There are older ones that did not fit in the file.
        more: bool,
        /// Whose requests are not in it.
        away: Vec<RequestLogNode>,
    },
    StoreRequest {},
    StoreSetRequest {
        keep_days: u32,
        storage: String,
        pg_bridge_id: Option<String>,
    },
    StoreResponse {
        store: RequestLogStore,
    },
    /// Whether what is done with data is written down: requests to the API, files
    /// of S3 and the entries about data in the audit log.
    DataActionsRequest {},
    DataActionsSetRequest {
        on: bool,
        /// Why; asked for when this is turned off.
        reason: String,
    },
    DataActionsResponse {
        on: bool,
        /// The login of who turned it last; empty while nobody has.
        by: String,
        at_ms: i64,
        reason: String,
    },
}
