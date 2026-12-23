// =============================================================================
// Plik: compliance.rs
// Opis: Binarny protokół CBOR dla administracyjnego odczytu Compliance Core.
// Przykład: MessageBody::ComplianceAdminBody(ComplianceAdminPayload::ListAiEventsRequest(...))
// =============================================================================

use serde::{Deserialize as SerdeDeserialize, Serialize as SerdeSerialize};

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ComplianceLocalizedText {
    pub locale: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ComplianceDataCategorySummary {
    pub category_id: String,
    pub slug: String,
    pub name_translations: Vec<ComplianceLocalizedText>,
    pub description_translations: Vec<ComplianceLocalizedText>,
    pub personal_data: bool,
    pub sensitive_data: bool,
    pub risk_class: String,
    pub source_scope: String,
    pub addon_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ComplianceRetentionPolicySummary {
    pub retention_policy_id: String,
    pub slug: String,
    pub name_translations: Vec<ComplianceLocalizedText>,
    pub scope_kind: String,
    pub category_id: Option<String>,
    pub retention_days: i64,
    pub minimum_days: i64,
    pub action_after_retention: String,
    pub is_default: bool,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, SerdeSerialize, SerdeDeserialize)]
pub struct ComplianceAiEventListFilter {
    pub status: Option<String>,
    pub user_id: Option<String>,
    pub addon_id: Option<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ComplianceAiEventSummary {
    pub event_id: String,
    pub user_id: Option<String>,
    pub node_id: String,
    pub addon_id: Option<String>,
    pub instance_id: Option<String>,
    pub flow_id: Option<String>,
    pub flow_node_id: Option<String>,
    pub request_id: String,
    pub model_id: String,
    pub backend: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: String,
    pub risk_class: String,
    pub legal_basis_id: Option<String>,
    pub retention_policy_id: String,
    pub prompt_hash: String,
    pub response_hash: String,
    pub audit_log_id: Option<i64>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum ComplianceAdminPayload {
    ListDataCategoriesRequest,
    ListDataCategoriesResponse {
        categories: Vec<ComplianceDataCategorySummary>,
    },
    ListRetentionPoliciesRequest,
    ListRetentionPoliciesResponse {
        policies: Vec<ComplianceRetentionPolicySummary>,
    },
    ListAiEventsRequest(ComplianceAiEventListFilter),
    ListAiEventsResponse {
        events: Vec<ComplianceAiEventSummary>,
    },
    GovernanceRequest {
        org_id: String,
        action: DataAction,
    },
    GovernanceResponse {
        org_id: String,
        result: DataResult,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegisterKind {
    Activity,
    Breach,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DataFilter {
    pub query: String,
    pub status: String,
    pub kind: String,
    pub from: String,
    pub until: String,
    pub actor_id: String,
    pub asset_id: String,
    pub version_id: String,
    pub model_id: String,
    pub model_version: String,
    pub personal: String,
    pub missing: bool,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RegisterDetails {
    pub legal_basis: String,
    pub categories: String,
    pub subjects: String,
    pub recipients: String,
    pub transfers: String,
    pub erasure: String,
    pub safeguards: String,
    pub source: String,
    pub detected_at: String,
    pub severity: String,
    pub impact: String,
    pub measures: String,
    pub dpa_notified_at: String,
    pub subjects_notified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterEntry {
    pub entry_id: String,
    pub kind: RegisterKind,
    pub revision: i64,
    pub title: String,
    pub description: String,
    pub status: String,
    pub owner_id: Option<String>,
    pub asset_ids: Vec<String>,
    pub details: RegisterDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct MemberLabel {
    pub id: String,
    pub name: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct RegisterRow {
    pub entry: RegisterEntry,
    pub owner: Option<MemberLabel>,
    pub created_at: String,
    pub updated_at: String,
    pub writable_here: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct DataRevision {
    pub revision: i64,
    pub actor_id: String,
    pub actor_name: String,
    pub changed_at: String,
    pub reason: String,
    pub fields: Vec<DataDifference>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct DataDifference {
    pub field: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AssetRow {
    pub asset_id: String,
    pub kind: String,
    pub namespace_id: String,
    pub native_id: String,
    pub name: String,
    pub owner_id: Option<String>,
    pub version_id: String,
    /// Place of that version in the history of the asset, counted from 1.
    pub version_number: u32,
    pub source_version: String,
    pub status: String,
    pub categories: Vec<String>,
    pub removed_at: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AssetAssessment {
    pub assessment_id: String,
    pub version_id: String,
    pub status: String,
    /// What was found in the content. Of an exclusion: what the person ruled out.
    pub categories: Vec<String>,
    pub reason: String,
    pub detector: Option<String>,
    pub task_id: Option<String>,
    pub actor_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AssetVersion {
    pub version_id: String,
    /// Place in the history of the asset, counted from 1.
    pub version_number: u32,
    pub source_version: String,
    pub digest: String,
    pub created_at: String,
    /// The one that counts comes first, the others follow from the newest. The first is not always
    /// the newest: an automatic result does not replace the decision of a person.
    pub assessments: Vec<AssetAssessment>,
    #[serde(default)]
    pub extent: Option<DataExtent>,
}

/// How much one version of data handed straight to a model holds. It has no name of its own, so
/// this is what tells a reader what the version is. Absent for data that has a source.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct DataExtent {
    /// Texts, pictures, recordings and the like, as the kind of the asset says.
    pub elements: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPrivacy {
    pub personal: String,
    pub purpose: String,
    pub activity_id: Option<String>,
    pub external_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TaskRow {
    pub task_id: String,
    pub parent_task_id: Option<String>,
    pub conversation_id: String,
    /// One id for every task made to answer one question, whichever of its
    /// executions made it.
    pub question_id: String,
    /// The execution was not the first one of the question.
    #[serde(default)]
    pub repeat: bool,
    pub run_id: Option<String>,
    pub origin: String,
    pub operation: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub actor_name: String,
    /// Whose account `actor_id` is. It differs from `actor_kind` for a task made with the key of
    /// a person, which is recorded under that person: `user`. `api_key` is a key of nobody.
    #[serde(default)]
    pub account_kind: String,
    pub node_id: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub status: String,
    pub privacy: TaskPrivacy,
    pub personal_source: String,
    pub purpose_revision: Option<i64>,
    pub revision: i64,
    pub attempts: u32,
    pub matching: u32,
    /// Distinct model calls that did the work, without privacy checks.
    pub calls: u32,
    /// Distinct privacy checks made around those calls.
    pub checks: u32,
    /// Attempts beyond the first of each call or check.
    pub retries: u32,
    /// `(model_id, model_version, model_role)` of the matching attempts.
    pub models: Vec<(String, String, String)>,
    pub writable_here: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TaskInput {
    pub asset_id: String,
    pub version_id: String,
    pub assessment_id: Option<String>,
    pub selection: String,
}

/// What a task worked on: one of its assets, the first by name, and how many there were.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TaskSubject {
    pub task_id: String,
    pub asset_id: String,
    pub name: String,
    pub kind: String,
    pub assets: u32,
    pub messages: Option<MessagesRead>,
}

/// What a run worked on: the first of its assets by name, and how many there were.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct RunSources {
    pub run_id: String,
    /// `(name, kind)`
    pub assets: Vec<(String, String)>,
    pub total: u32,
    pub messages: Option<MessagesRead>,
}

/// The messages of one topic a task or a run was given.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct MessagesRead {
    pub count: u64,
    /// Absent when they came from several partitions or with gaps between them.
    pub range: Option<MessageRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct MessageRange {
    pub partition: u32,
    pub first: u64,
    pub last: u64,
}

/// An asset by its name, with what tells it from others of that name.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct AssetLabel {
    pub asset_id: String,
    pub name: String,
    pub kind: String,
    /// The names of the place it is kept in, the widest first: a project, a source of it and a
    /// folder. Empty when the reader may not open that place.
    pub place: Vec<String>,
    pub updated_at: String,
    pub removed: bool,
}

/// What a reader calls the version of an asset a task used.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct InputLabel {
    pub asset_id: String,
    pub version_id: String,
    pub name: String,
    pub kind: String,
    pub version_number: u32,
    #[serde(default)]
    pub extent: Option<DataExtent>,
}

/// Whose call of a model Core carried out: an account's own, or one made by an access key, an
/// addon or a part of the system. It stands beside the account the task is recorded under and
/// never replaces it.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TaskPerformer {
    /// `user`, `api_key`, `addon` or `system`.
    pub kind: String,
    pub id: String,
    /// Its name at the time of the call. Empty when Core knows none, as for a part of the system.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TaskAttempt {
    pub operation_id: String,
    pub parent_operation_id: Option<String>,
    pub step_id: Option<String>,
    pub kind: String,
    pub attempt_id: String,
    pub node_id: String,
    pub model_id: String,
    pub model_version: String,
    pub version_source: String,
    pub model_role: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub inputs: Vec<TaskInput>,
    /// Absent for an attempt from before performers were recorded.
    #[serde(default)]
    pub performer: Option<TaskPerformer>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct PurposeDefault {
    pub origin: String,
    pub operation: String,
    pub purpose: String,
    pub activity_id: Option<String>,
    pub external_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelPin {
    pub service_id: String,
    pub model_id: String,
    pub model_version: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct ReleaseProfile {
    pub destination: String,
    pub scope: String,
    pub target: String,
    pub format: String,
    pub private_fields: Vec<String>,
    pub public_fields: Vec<String>,
    pub purpose: String,
    pub recipient: String,
    pub risk_assessment: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub struct TrainingApproval {
    pub fingerprint: String,
    pub justification: String,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum DataAction {
    TrainingTargets {
        dataset_id: String,
    },
    TrainingPage {
        dataset_id: String,
        target: String,
        policy_revision: i64,
        ticket: String,
    },
    PrepareTraining {
        dataset_id: String,
        target: String,
        approval: Option<TrainingApproval>,
    },
    RunLabels {
        run_ids: Vec<String>,
    },
    AssetLabels {
        asset_ids: Vec<String>,
    },
    /// The catalogue entries of the listed items of one source (a project's files, a
    /// project's datasets), keyed the way the source itself names them.
    SourceAssets {
        kind: String,
        namespace_id: String,
        native_ids: Vec<String>,
    },
    TaskChoices {
        field: String,
        query: String,
    },
    ListMembers {
        query: String,
    },
    ListAssets(DataFilter),
    /// `version_id` names the version that comes first in the answer, by its id in the
    /// catalogue or by the id its own source gave it.
    GetAsset {
        asset_id: String,
        version_id: String,
        offset: u32,
    },
    ReviewAsset {
        asset_id: String,
        version_id: String,
        assessment_id: String,
        /// Every category named by the assessments the reviewer was showing; a different current
        /// set is a conflict. An exclusion rules out exactly these.
        shown: Vec<String>,
        personal: bool,
        reason: String,
    },
    ListRecords {
        kind: RegisterKind,
        filter: DataFilter,
    },
    GetRecord {
        kind: RegisterKind,
        entry_id: String,
        offset: u32,
    },
    SaveRecord {
        entry: RegisterEntry,
        reason: String,
    },
    ListTasks(DataFilter),
    GetTask {
        task_id: String,
        offset: u32,
    },
    UpdateTask {
        task_id: String,
        revision: i64,
        /// The declaration the editor was showing; a different current one is a conflict. The
        /// revision counts only the edits of people, while the evidence of a task moves its mark
        /// and its default purpose without one.
        shown: TaskPrivacy,
        privacy: TaskPrivacy,
        reason: String,
    },
    Export {
        kind: String,
        filter: DataFilter,
    },
    Download {
        ticket: String,
    },
    Policy,
    InstallDetector,
    SetPolicy {
        revision: i64,
        enforcement: String,
        models: Vec<ModelPin>,
        releases: Vec<ReleaseProfile>,
        purposes: Vec<PurposeDefault>,
    },
    MemberAccess {
        user_id: String,
    },
    SetMemberAccess {
        user_id: String,
        /// What the editor was showing; a different current role, its rights or own set is a
        /// conflict, also when the member may do the same with it.
        previous: MemberRights,
        /// The member's own set, or `None` to follow the role again.
        permissions: Option<Vec<String>>,
    },
}

/// The rights of a member of an organization to the catalogue, registers and AI evidence.
#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberRights {
    pub role: String,
    pub from_role: Vec<String>,
    /// In force instead of `from_role`, whatever role the member is given; `None` while the
    /// rights follow the role. The same rights as the role's are still a set of their own.
    pub own: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, SerdeSerialize, SerdeDeserialize)]
pub enum DataResult {
    TrainingTargets {
        releases: Vec<ReleaseProfile>,
    },
    TrainingReview {
        fingerprint: String,
        task_id: String,
        records: u64,
        changed: u64,
        counts: Vec<(String, u64)>,
        ticket: String,
        output_digest: String,
        version_id: String,
        policy_revision: i64,
    },
    Choices {
        /// `(id, name, kind, moment)`. The kind of an asset or an account, or
        /// the operation a model was used for. The moment tells entries of one
        /// name apart: when a model version was first used, an asset was
        /// catalogued or an account last worked.
        options: Vec<(String, String, String, String)>,
    },
    Labels {
        assets: Vec<AssetLabel>,
    },
    Sources {
        runs: Vec<RunSources>,
    },
    Members {
        rows: Vec<MemberLabel>,
    },
    Assets {
        rows: Vec<AssetRow>,
        total: u64,
        incomplete: bool,
    },
    Asset {
        asset: AssetRow,
        versions: Vec<AssetVersion>,
        /// `(user_id, name)` of the organization members named by this answer.
        people: Vec<(String, String)>,
        total: u64,
    },
    Records {
        rows: Vec<RegisterRow>,
        total: u64,
        incomplete: bool,
    },
    Record {
        row: RegisterRow,
        history: Vec<DataRevision>,
        /// `(user_id, name)` of the organization members named by the history.
        people: Vec<(String, String)>,
        total: u64,
    },
    Tasks {
        rows: Vec<TaskRow>,
        /// `(model_id, model_version, first_used_at)` of the models in `rows`.
        versions: Vec<(String, String, String)>,
        /// Only for a reader of the catalog; a task without inputs has none.
        #[serde(default)]
        subjects: Vec<TaskSubject>,
        total: u64,
        incomplete: bool,
    },
    Task {
        row: TaskRow,
        attempts: Vec<TaskAttempt>,
        history: Vec<DataRevision>,
        /// `(model_id, model_version, first_used_at)` of the models in `row`.
        versions: Vec<(String, String, String)>,
        /// Names of the inputs of `attempts`; empty without the catalogue right.
        inputs: Vec<InputLabel>,
        /// `(entry_id, title)` of the activities named here; empty without the
        /// right to read them.
        activities: Vec<(String, String)>,
        total: u64,
        /// The reader may open the run of this job in the event browser, and it
        /// is still there.
        #[serde(default)]
        run_opens: bool,
    },
    Saved {
        id: String,
        revision: i64,
    },
    File {
        ticket: Option<String>,
        data: String,
        rows: u64,
        entries: u64,
    },
    Policy {
        revision: i64,
        enforcement: String,
        models: Vec<ModelPin>,
        detector: Option<String>,
        releases: Vec<ReleaseProfile>,
        purposes: Vec<PurposeDefault>,
        /// `(entry_id, title)` of the activities in `purposes`; empty without
        /// the right to read them.
        activities: Vec<(String, String)>,
        /// `(dataset_id, name)` of the training sets in `releases`; empty
        /// without the right to read the catalogue.
        datasets: Vec<(String, String)>,
        /// `(service_id, name, address)` of the external services of the
        /// organization, a possible destination of anonymized content.
        #[serde(default)]
        services: Vec<(String, String, String)>,
    },
    MemberAccess {
        user_id: String,
        organization: String,
        rights: MemberRights,
        /// What the caller may switch on for this member.
        grantable: Vec<String>,
        /// False for the caller's own membership.
        editable: bool,
    },
}
