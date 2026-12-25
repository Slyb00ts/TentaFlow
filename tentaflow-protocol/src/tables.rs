// =============================================================================
// File: tables.rs
// Purpose: binary protocol of the "Tabele i zapytania" native app: tables and
//          queries over the files of "Magazyn danych". One `MessageBody`
//          variant (`TablesBody`) carries the whole family. The app has one
//          instance, and it works on one node, which the envelope names;
//          `TablesStatus::node_id` tells which one.
//
//          No password or key of the programs behind it is in any answer.
//
// Append-only: new variants go at the END of `TablesPayload`, new struct
// fields carry `#[serde(default)]`.
// =============================================================================

use serde::{Deserialize, Serialize};

use crate::message_body::ErrorReason;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TablesPayload {
    /// How the app is; whoever may use it.
    StatusRequest {},
    StatusResponse {
        status: TablesStatus,
    },
    /// Turns the app on, on the node the request goes to.
    EnableRequest {
        /// Which store of that node keeps the tables; not needed when there
        /// is one.
        store_instance_id: Option<String>,
    },
    /// Turns it off. The tables and the list of them stay.
    DisableRequest {},
    /// Makes a copy of the list of tables now.
    CopyRequest {},
    CopyListRequest {},
    CopyListResponse {
        copies: Vec<TablesCopy>,
    },
    /// Puts the list of tables back from a copy. It goes on after the answer;
    /// the status says when it is done and which tables have newer changes.
    RestoreRequest {
        copy_id: String,
    },
    /// Makes a table show its last state in the store
    /// ([`TablesAdmin::newer`]).
    TakeNewerRequest {
        schema: String,
        table: String,
    },
    /// Leaves the tables of [`TablesAdmin::newer`] as the list shows them.
    LeaveNewerRequest {},
    /// The order was carried out, or was taken up when it takes long.
    DoneResponse {},

    // ---- collections ----
    /// The collections the person may see.
    CollectionListRequest {},
    CollectionListResponse {
        collections: Vec<TablesCollection>,
    },
    /// Adds a collection, or gives one to a schema that has none
    /// ([`TablesCollection::collection_id`] is empty there).
    CollectionAddRequest {
        schema: Option<String>,
        about: TablesAbout,
    },
    CollectionAddResponse {
        collection_id: String,
    },
    CollectionChangeRequest {
        collection_id: String,
        about: TablesAbout,
    },
    /// Removes a collection that has no tables.
    CollectionRemoveRequest {
        collection_id: String,
    },
    AccessListRequest {
        collection_id: String,
    },
    AccessListResponse {
        grants: Vec<TablesGrant>,
    },
    AccessSetRequest {
        collection_id: String,
        /// `user` | `group`.
        subject_type: String,
        subject_id: String,
        /// `view` | `edit` | `manage`; `None` takes every right away.
        level: Option<String>,
    },

    // ---- tables ----
    TableListRequest {
        collection_id: String,
    },
    TableListResponse {
        tables: Vec<String>,
    },
    TableRequest {
        collection_id: String,
        table: String,
    },
    TableResponse {
        table: TablesTable,
    },

    // ---- queries ----
    /// Starts a query. Its answer is asked for part by part; when nobody asks
    /// for 15 seconds, the query is stopped.
    QueryRequest {
        ask: TablesAsk,
        /// The answer as the text of a CSV file, up to the limit of rows for
        /// files.
        csv: bool,
    },
    QueryResponse {
        run_id: String,
        /// The query as it was sent, also one the program wrote.
        sql: String,
    },
    /// Waits up to two seconds for the next part.
    QueryPartRequest {
        run_id: String,
    },
    QueryPartResponse {
        part: TablesPart,
    },
    QueryStopRequest {
        run_id: String,
    },

    // ---- the queries a person keeps ----
    SavedListRequest {},
    SavedListResponse {
        queries: Vec<TablesSaved>,
    },
    /// A new query has an empty id.
    SavedPutRequest {
        query: TablesSaved,
    },
    SavedPutResponse {
        query_id: String,
    },
    SavedRemoveRequest {
        query_id: String,
    },

    // ---- the journal and the limits, for the administrators ----
    JournalRequest {
        filters: TablesJournalFilters,
        /// `next` of the page before.
        after: Option<String>,
        limit: u32,
    },
    JournalResponse {
        entries: Vec<TablesJournalEntry>,
        next: Option<String>,
    },
    LimitsRequest {},
    LimitsResponse {
        limits: TablesLimits,
    },
    /// More or less memory starts the programs anew.
    LimitsSetRequest {
        limits: TablesLimits,
    },

    // ---- people to give rights to ----
    /// People and groups of the organization whose name or login has
    /// `text`, for whoever may give rights to some collection.
    WhoFindRequest {
        text: String,
    },
    WhoFindResponse {
        found: Vec<TablesWho>,
        /// More would match: the person types more.
        more: bool,
    },

    // ---- rows from a file, added by Spark ----
    /// Adds the rows of a CSV or Parquet file of "Magazyn danych" to a table,
    /// for whoever may change the collection and read the file. One file at a
    /// time on the node; it goes on after the answer, `JobRequest` tells how.
    AppendRequest {
        collection_id: String,
        table: String,
        file: TablesFile,
        /// `csv` | `parquet`.
        format: String,
        /// The first line of a CSV file names the columns.
        header: bool,
    },
    AppendResponse {
        job_id: String,
    },
    /// A job the person started; an administrator of the app sees every one.
    /// Jobs are remembered for an hour after their end.
    JobRequest {
        job_id: String,
    },
    JobResponse {
        job: TablesJob,
    },

    // ---- the files of the store the tables name ----
    /// Checks every file every table names now, beside the check once a day;
    /// `tables.admin`. It goes on after the answer.
    FilesCheckRequest {},
    /// What the last check found. `collection_id`: of its tables, for whoever
    /// may read it; `None`: of every collection the administrator of the app
    /// may read. The files not there as they were come first; `all`: the
    /// others too.
    FilesRequest {
        collection_id: Option<String>,
        #[serde(default)]
        all: bool,
    },
    FilesResponse {
        /// The check that runs, or the last one; `None`: none ran.
        check: Option<TablesFilesCheck>,
        files: Vec<TablesFileUse>,
        /// There are more than these.
        more: bool,
    },
    /// The tables that name a file, for whoever may read it: who deletes it
    /// is told. Tables the person may not read are only counted.
    FileUsesRequest {
        file: TablesFile,
    },
    FileUsesResponse {
        uses: Vec<TablesFileUse>,
        hidden: u64,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesStatus {
    /// `off` | `starting` | `works` | `interrupted` | `restoring` |
    /// `stopping` | `elsewhere`: on the node `node_id`, which knows the rest.
    pub state: String,
    /// What is being started: `images` | `database` | `catalog` | `queries` |
    /// `restore`.
    pub step: Option<String>,
    /// Why it does not work.
    pub reason: Option<ErrorReason>,
    /// The node it works on; `None` = it was never turned on.
    pub node_id: Option<String>,
    /// For the administrators of the app.
    pub admin: Option<TablesAdmin>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesAdmin {
    /// What it takes and what the node that answers has.
    pub needs: TablesNeeds,
    /// The stores of this node that can keep the tables.
    pub stores: Vec<TablesStore>,
    pub programs: Vec<TablesProgram>,
    /// The words of the program that failed.
    pub detail: Option<String>,
    pub last_copy: Option<TablesCopy>,
    /// Why the last copy of the list was not made.
    pub copy_reason: Option<ErrorReason>,
    /// Why the list was not put back from a copy.
    pub restore_reason: Option<ErrorReason>,
    /// The list of tables is empty, but there are copies of one.
    pub list_lost: bool,
    /// The programs of this version did not start, the earlier ones work.
    pub kept_earlier: bool,
    /// Tables whose files in the store know more than the list, after it was
    /// put back from a copy.
    pub newer: Vec<TablesNewer>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesNeeds {
    pub memory_bytes: u64,
    pub memory_free_bytes: u64,
    pub disk_bytes: u64,
    pub disk_free_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesStore {
    pub instance_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesProgram {
    pub name: String,
    pub version: String,
}

/// A copy of the list of tables, in the store beside them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesCopy {
    pub copy_id: String,
    pub made_ms: i64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesNewer {
    pub schema: String,
    pub table: String,
    /// `changed`: the list shows an earlier state; `broken`: the table does
    /// not open; `missing`: the list does not have it.
    pub why: String,
    /// When its last state was written.
    pub written_ms: i64,
    /// When the state the list shows was written. Later than `written_ms`:
    /// people went on from the earlier state, and the last one does not have
    /// what they did since.
    pub shown_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesCollection {
    /// Empty: a schema without a collection, which only the administrators
    /// see and nobody can read until it is given one.
    pub collection_id: String,
    /// The name in a query.
    pub schema: String,
    pub name: String,
    pub description: String,
    /// Only people named one by one see it.
    pub personal_data: bool,
    /// What the person who asks may do: `view` | `edit` | `manage`; `None`:
    /// an administrator who may give rights to it, but not read it.
    pub level: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesAbout {
    pub name: String,
    pub description: String,
    pub personal_data: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesGrant {
    /// `user` | `group`.
    pub subject_type: String,
    pub subject_id: String,
    pub name: String,
    pub level: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesWho {
    /// `user` | `group`.
    pub subject_type: String,
    pub subject_id: String,
    pub name: String,
    /// Of a person; empty for a group.
    pub login: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesTable {
    pub name: String,
    pub description: Option<String>,
    pub columns: Vec<TablesColumn>,
    /// The newest first.
    pub changes: Vec<TablesChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesColumn {
    pub name: String,
    /// The type as Trino calls it.
    pub kind: String,
    pub description: Option<String>,
    /// A person can filter and sort by it.
    pub plain: bool,
    /// It holds files of the store: where each is, its version and its
    /// SHA-256.
    #[serde(default)]
    pub file: bool,
}

/// A state of a table. The first of the list is the one shown now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesChange {
    /// A number longer than a page can count with.
    pub change_id: String,
    pub made_ms: i64,
    /// `create` (the first state) | `append` | `overwrite` | `delete` | `replace`.
    pub what: String,
    pub added_rows: Option<u64>,
    pub removed_rows: Option<u64>,
    pub rows: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TablesAsk {
    Sql {
        sql: String,
    },
    /// The rows of a table as a person looks through them.
    Rows {
        look: TablesLook,
    },
    /// How many of them there are.
    Count {
        look: TablesLook,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesLook {
    pub collection_id: String,
    pub table: String,
    /// An earlier state of the table.
    pub change_id: Option<String>,
    pub search: String,
    pub filters: Vec<TablesFilter>,
    pub sort: Option<TablesSort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesFilter {
    pub column: String,
    /// `has` | `equal` | `from` | `to` | `empty` | `filled`.
    pub is: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesSort {
    pub column: String,
    pub down: bool,
}

/// A part of an answer. Empty and without `ended`: nothing came yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesPart {
    /// Once, with the first part that has anything.
    pub columns: Option<Vec<TablesColumn>>,
    /// Each value as text; `None` = no value.
    pub rows: Vec<Vec<Option<String>>>,
    /// The next piece of the file, when CSV was asked for.
    pub csv: String,
    pub ended: Option<TablesEnded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesEnded {
    /// `whole` | `more_rows`: there are more than the limit | `stopped` |
    /// `left` | `signed_out` | `rights_lost` | `no_right` | `time` |
    /// `memory` | `not_written`: the store took no more, the table is as it
    /// was | `wrong`: the query itself, see `said` | `broken`: the programs
    /// stopped answering | `failed`.
    pub code: String,
    /// The words of Trino about a mistake in the query.
    pub said: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesSaved {
    pub query_id: String,
    pub name: String,
    pub sql: String,
    pub changed_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesJournalFilters {
    /// A part of the name of a person.
    pub person: String,
    /// A part of the name of a table or a collection's schema.
    pub table: String,
    /// Codes of [`TablesEnded`], `running` and `cut_off`, and for rows from a
    /// file `file_wrong`: the file did not fit the table; none = all.
    pub outcomes: Vec<String>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesJournalEntry {
    pub run_id: String,
    pub time_ms: i64,
    pub user_id: String,
    /// `None`: the account is gone.
    pub person: Option<String>,
    pub tables: Vec<TablesUsed>,
    pub rows: u64,
    pub duration_ms: u64,
    pub outcome: String,
    /// The number of the query in Trino.
    pub query: Option<String>,
    /// The number the store wrote beside each file the query read.
    pub trace: String,
    /// The file whose rows Spark added; `None` for a query.
    #[serde(default)]
    pub source: Option<TablesFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesUsed {
    pub schema: String,
    /// Empty when the query was refused a whole schema.
    pub table: String,
    pub changed: bool,
    /// The query was not let into it.
    #[serde(default)]
    pub refused: bool,
}

/// A file of "Magazyn danych" on the node of the tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesFile {
    pub instance_id: String,
    pub bucket: String,
    pub key: String,
    /// The current version when `None`.
    pub version_id: Option<String>,
}

/// The rows of a file on their way into a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesJob {
    pub job_id: String,
    pub collection_id: String,
    pub table: String,
    pub file: TablesFile,
    /// `running` | `done` | `refused`: the file does not fit the table, and
    /// nothing was written | `failed`: the table is as it was.
    pub state: String,
    pub started_ms: i64,
    pub ended_ms: Option<i64>,
    pub added_rows: Option<u64>,
    /// The rows of the table after them, as Spark counts them.
    pub rows: Option<u64>,
    /// Why it was refused or failed.
    pub reason: Option<ErrorReason>,
}

/// A file of "Magazyn danych" a row of a table names, and what became of it
/// at the last check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesFileUse {
    pub collection_id: String,
    pub table: String,
    pub column: String,
    /// The version the row names; `None`: whatever is the latest.
    pub file: TablesFile,
    /// What the row says the file holds, in hex.
    pub sha256: Option<String>,
    /// `there` | `changed`: it reads, but another version or a deletion took
    /// its place, or it holds something else | `gone`: the version does not
    /// read any more | `unchecked`: its store did not answer.
    pub state: String,
    /// Since when it is so, as far as the checks saw.
    pub since_ms: i64,
    pub checked_ms: i64,
}

/// How a check of the files went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesFilesCheck {
    pub began_ms: i64,
    /// `None`: it runs.
    pub ended_ms: Option<i64>,
    /// Tables with a column of files, and the files they name.
    pub tables: u64,
    pub files: u64,
    pub changed: u64,
    pub gone: u64,
    pub unchecked: u64,
    /// Tables that could not be read; what they named stays as it was.
    pub failed: Vec<TablesFilesFailed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesFilesFailed {
    pub collection_id: String,
    /// Empty: none of the collection's tables could be listed.
    pub table: String,
    pub reason: ErrorReason,
}

/// What a query may take, and how long the journal is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TablesLimits {
    pub minutes: u32,
    /// Rows of one CSV file.
    pub file_rows: u64,
    /// Memory of all queries together, in GB.
    pub memory_gb: u32,
    pub journal_days: u32,
}

impl Default for TablesLimits {
    fn default() -> Self {
        Self {
            minutes: 30,
            file_rows: 1_000_000,
            memory_gb: 8,
            journal_days: 365,
        }
    }
}
