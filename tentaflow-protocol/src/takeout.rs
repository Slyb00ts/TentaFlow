// ===== File: takeout.rs - taking all data of a server out into one folder =====
//
// The files are written by the server into a folder on one of its disks and
// never travel here: only what there is to take, how it is getting on and what
// could not be taken.

use serde::{Deserialize, Serialize};

/// One line of the screen: accounts, flows, messages and so on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutPart {
    /// Name of its folder.
    pub part: String,
    /// About how many bytes it has.
    pub expected: u64,
    pub written: u64,
    pub files: u64,
    /// Nothing more comes to it.
    pub whole: bool,
}

/// What a takeout started now would hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutSurvey {
    pub parts: Vec<TakeoutPart>,
    /// Accounts with private data, which stays.
    pub people: u32,
    /// Tables and folders the program does not know, which stay too.
    pub unknown: u32,
}

/// A new folder a takeout may be written to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutPlace {
    /// The folder without links on the way.
    pub folder: String,
    /// Bytes it may take there.
    pub room: u64,
    /// Whether that disk can close files to other accounts of the server.
    pub keeps_rights: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoutPhase {
    /// The server is finding out what there is to take.
    Looking,
    Writing,
    /// Every file is read once more.
    Checking,
    Paused,
    /// `problem` says what is in the way; it can go on later.
    Stopped,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutStatus {
    pub phase: TakeoutPhase,
    pub problem: Option<String>,
    pub folder: String,
    /// The person who started it; `None` when the account is gone.
    pub started_by: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub parts: Vec<TakeoutPart>,
    /// The file being written or checked, and its part.
    pub file: String,
    pub file_part: Option<String>,
    pub file_bytes: u64,
    pub checked_bytes: u64,
    pub seconds_left: Option<u64>,
    /// How many files could not be taken.
    pub missed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoutMissed {
    pub what: String,
    pub why: String,
}

/// Requests that change something answer with `StatusResponse`. A refusal is an
/// error whose text is a code the screen has a sentence for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TakeoutPayload {
    StatusRequest {},
    /// `None` = there was no takeout yet.
    StatusResponse {
        takeout: Option<TakeoutStatus>,
    },
    /// `again` = the sizes counted before are not good enough.
    SurveyRequest {
        again: bool,
    },
    /// `None` = still counting, to be asked again.
    SurveyResponse {
        survey: Option<TakeoutSurvey>,
    },
    /// The takeout makes a new folder inside the one chosen by the person;
    /// `None` = nobody chose yet, the server proposes a place.
    PlaceRequest {
        inside: Option<String>,
    },
    PlaceResponse {
        place: TakeoutPlace,
    },
    /// `folder` comes from `PlaceResponse`.
    StartRequest {
        folder: String,
        language: String,
    },
    PauseRequest {},
    ResumeRequest {},
    MissedRequest {},
    MissedResponse {
        missed: Vec<TakeoutMissed>,
    },
}
