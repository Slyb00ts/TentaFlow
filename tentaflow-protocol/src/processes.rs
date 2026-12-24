// ============ File: processes.rs - BPMN process definitions, instances, and typed wire requests ============

use std::collections::BTreeMap;

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessModel {
    pub schema_version: u32,
    pub process_id: String,
    pub nodes: Vec<ProcessNode>,
    pub sequence_flows: Vec<ProcessSequenceFlow>,
    pub variables: BTreeMap<String, Value>,
    pub diagram: ProcessDiagram,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_calendar: Option<ProcessWorkCalendar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_pin: Option<ProcessCalendarPin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<ProcessMessageDeclaration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ProcessErrorDeclaration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub escalations: Vec<ProcessEscalationDeclaration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<ProcessSignalDeclaration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_processes: Vec<ProcessExecutableProcess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modeling: Option<ProcessBodyModeling>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<ProcessCollaboration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_stores: Vec<ProcessDataStore>,
    /// The process's own form fields, shared by every body of the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<ProcessFieldSpec>,
    /// The application form this process steers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<ProcessApplication>,
    /// What a field that is not there means to the inputs of a step and to what
    /// the process sends out. Publishing sets it, not the author; a version
    /// published before it existed has none and keeps reading such a field as
    /// `false`, so its cases replay as they ran.
    #[serde(default, skip_serializing_if = "ProcessFieldRule::is_lenient")]
    pub field_rule: ProcessFieldRule,
}

/// How an expression of a process treats `a.b` when `a` has no field `b`.
/// Conditions are always lenient; the rule governs only the inputs of a step
/// and the content the process sends out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessFieldRule {
    /// `a.b` of something without fields is `false`.
    #[default]
    Lenient,
    /// A field that is not there is an error of the step.
    Strict,
}

impl ProcessFieldRule {
    pub fn is_lenient(&self) -> bool {
        *self == Self::Lenient
    }
}

/// The form of an application steered by the process. The sections and buttons
/// are the application's; what each person sees of them is said here and in the
/// tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessApplication {
    pub addon_id: String,
    pub form_id: String,
    /// Rules for whoever started the case and has no task in it now.
    #[serde(default)]
    pub author: ProcessBystander,
    /// Rules for everybody else who may open the record.
    #[serde(default)]
    pub others: ProcessBystander,
    /// The stage of the record from the moment the case reaches a step.
    #[serde(default)]
    pub stages: Vec<ProcessStageAt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessBystander {
    /// Sections never shown.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Sections shown only while a condition holds.
    #[serde(default)]
    pub when: Vec<ProcessSectionWhen>,
    /// Fields that stay editable outside a task.
    #[serde(default)]
    pub edit: Vec<ProcessFieldGrant>,
    #[serde(default)]
    pub actions_off: Vec<String>,
    #[serde(default)]
    pub actions_when: Vec<ProcessActionWhen>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSectionWhen {
    pub section: String,
    pub when: ProcessCaseCondition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessFieldGrant {
    pub field_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ProcessCaseCondition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessActionWhen {
    pub action: String,
    pub when: ProcessCaseCondition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessStageAt {
    pub node_id: String,
    pub stage: String,
}

/// What a part of the form depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessCaseCondition {
    /// An empty field meets neither form.
    Field {
        field_id: String,
        equals: String,
        #[serde(default)]
        negate: bool,
    },
    /// Whether the case has already left the step.
    Step { node_id: String, done: bool },
}

/// A field a person fills in or reads in a task. Its value lives in the process
/// variable `id`: `Date` is `YYYY-MM-DD`, `People` a list of user ids, `Unit` a
/// unit id, `Amount` and `Number` a number, `YesNo` a boolean, `Files` a list of
/// `{id, name, size}`, the rest text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessFieldSpec {
    pub id: String,
    pub name: String,
    pub kind: ProcessFieldKind,
    /// The choices of a `Choice` field, in the order that decides which of two
    /// answers goes further.
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Heading the field is shown under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Section of the application form the field belongs to; absent for a field
    /// of the process itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessFieldKind {
    Text,
    LongText,
    Number,
    Amount,
    Date,
    Choice,
    YesNo,
    People,
    Unit,
    Files,
}

/// What a user task asks of people: who does it, what they see and fill in,
/// how they finish it and by when.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskWork {
    #[serde(default)]
    pub instructions: String,
    pub who: ProcessTaskWho,
    /// Fields shown to the person, by id, on top of the form.
    #[serde(default)]
    pub sees: Vec<String>,
    /// Sections of the application form shown to the person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ProcessTaskSection>,
    #[serde(default)]
    pub form: Vec<ProcessTaskFormField>,
    #[serde(default)]
    pub outcomes: Vec<ProcessTaskOutcome>,
    /// The process variable that receives the id of the chosen outcome.
    pub outcome_variable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<ProcessTaskDue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskSection {
    pub section: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ProcessCaseCondition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskWho {
    pub rule: ProcessPeopleRule,
    /// With it the rule comes from the first step the amount fits in and
    /// `rule` is not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<ProcessTaskAmount>,
    #[serde(default)]
    pub many: ProcessTaskMany,
    #[serde(default)]
    pub agree: ProcessTaskAgree,
    /// Whoever started the case may not do the task, not even as a deputy.
    #[serde(default)]
    pub not_starter: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskAmount {
    pub field_id: String,
    /// Rising limits; the last step has none.
    pub steps: Vec<ProcessTaskAmountStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskAmountStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to: Option<f64>,
    pub rule: ProcessPeopleRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessPeopleRule {
    UnitHead { unit: ProcessUnitSource },
    RoleInUnit { role_id: String, unit: ProcessUnitSource },
    StarterManager,
    Starter,
    PeopleField { field_id: String },
    Person { user_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessUnitSource {
    Fixed {
        unit_id: String,
    },
    Field {
        field_id: String,
    },
    /// The starter's unit or, with a type, the nearest unit of that type from
    /// it upwards.
    StarterUnit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        type_id: Option<String>,
    },
}

/// What happens when the rule finds several people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProcessTaskMany {
    /// Offered to all; whoever takes it does it.
    #[default]
    First,
    /// Everybody answers and the answers are merged.
    Everyone,
    /// Their superior picks one of them.
    HeadAssigns,
}

/// The outcome of a task everybody answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProcessTaskAgree {
    #[default]
    StrictestWins,
    Majority,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskFormField {
    pub field_id: String,
    pub mode: ProcessTaskFieldMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ProcessTaskFieldWhen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTaskFieldMode {
    Required,
    Optional,
    RequiredWhen,
    ReadOnly,
}

/// Condition of a `RequiredWhen` field. An empty field meets neither form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskFieldWhen {
    pub field_id: String,
    pub equals: String,
    #[serde(default)]
    pub negate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskOutcome {
    pub id: String,
    pub label: String,
    pub tone: ProcessTaskTone,
    #[serde(default)]
    pub requires_note: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTaskTone {
    Ok,
    Warn,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTaskDue {
    pub basis: ProcessTaskDueBasis,
    /// Working days before the deadline; 0 = no reminder.
    #[serde(default)]
    pub remind_days_before: u32,
    /// Working days after the deadline; absent = the task never goes higher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate_after_days: Option<u32>,
    #[serde(default)]
    pub escalate_to: ProcessTaskEscalateTo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessTaskDueBasis {
    AfterStart { amount: u32, unit: ProcessTaskDueUnit },
    BeforeField { field_id: String, working_days: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTaskDueUnit {
    WorkingDays,
    WorkingHours,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProcessTaskEscalateTo {
    #[default]
    Manager,
    ProcessOwner,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessExecutableProcess {
    pub process_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_name: Option<String>,
    pub nodes: Vec<ProcessNode>,
    pub sequence_flows: Vec<ProcessSequenceFlow>,
    pub variables: BTreeMap<String, Value>,
    pub diagram: ProcessDiagram,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timer_timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_calendar: Option<ProcessWorkCalendar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_pin: Option<ProcessCalendarPin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modeling: Option<ProcessBodyModeling>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ProcessBodyModeling {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lane_sets: Vec<ProcessLaneSet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_objects: Vec<ProcessDataObject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_object_references: Vec<ProcessDataObjectReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_annotations: Vec<ProcessTextAnnotation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub associations: Vec<ProcessAssociation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_store_references: Vec<ProcessDataStoreReference>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessLaneSet {
    pub id: String,
    pub lanes: Vec<ProcessLane>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessLane {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub flow_node_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_lane_sets: Vec<ProcessLaneSet>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessDataObject {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessDataObjectReference {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub data_object_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variable_binding_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessDataStore {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_unlimited: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessDataStoreReference {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub data_store_ref: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTextAnnotation {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessAssociation {
    pub id: String,
    pub source_ref: String,
    pub target_ref: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCollaboration {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub participants: Vec<ProcessParticipant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub message_flows: Vec<ProcessMessageFlow>,
    pub diagram: ProcessDiagram,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessParticipant {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_ref: Option<ProcessCallableReference>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMessageFlow {
    pub id: String,
    pub source_ref: String,
    pub target_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMessageDeclaration {
    pub message_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessErrorDeclaration {
    pub error_id: String,
    pub name: String,
    pub error_code: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessEscalationDeclaration {
    pub escalation_id: String,
    pub name: String,
    pub escalation_code: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSignalDeclaration {
    pub signal_id: String,
    pub namespace_uri: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessMessageTargetSpec {
    Start {
        definition_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        process_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_node_id: Option<String>,
    },
    Catch {
        definition_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance_id_expression: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id_expression: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessWorkCalendar {
    pub name: String,
    pub weekly_windows: Vec<WorkWindow>,
    pub manual_days_off: Vec<ManualDayOff>,
    pub holiday_policy: HolidayPolicy,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkWindow {
    pub weekday: u8,
    pub start_minute: u16,
    pub end_minute: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManualDayOff {
    pub date: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HolidayPolicy {
    PolandStatutory,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCalendarPin {
    pub calendar: ProcessWorkCalendar,
    pub legal_release: ProcessLegalRelease,
    pub timezone_data: ProcessTimezoneData,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessLegalRelease {
    pub release_id: String,
    pub as_of_date: String,
    pub valid_from: String,
    pub valid_until: String,
    pub audit_manifest_sha256: String,
    pub sources: Vec<ProcessCalendarSource>,
    pub rules: Vec<ProcessHolidayRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCalendarSource {
    pub source_id: String,
    pub url: String,
    pub sha256: String,
    pub retrieved_on: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessHolidayRule {
    pub rule_id: String,
    pub source_id: String,
    pub effective_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<String>,
    pub kind: ProcessHolidayRuleKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessHolidayRuleKind {
    Fixed { month: u8, day: u8 },
    GregorianEasterOffset { days: i16 },
    Weekday { weekday: u8 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTimezoneData {
    pub iana_name: String,
    pub release_id: String,
    pub horizon_start_ms: i64,
    pub horizon_end_ms: i64,
    pub initial_offset_seconds: i32,
    pub transitions: Vec<ProcessOffsetTransition>,
    pub source_url: String,
    pub source_sha256: String,
    pub dataset_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessOffsetTransition {
    pub at_utc_ms: i64,
    pub offset_seconds: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessCalendarPinState {
    Unpinned,
    Current,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessNode {
    pub id: String,
    pub name: String,
    pub kind: ProcessNodeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<ProcessRepeatSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_io: Option<ProcessActivityIo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessActivityIo {
    pub data_inputs: Vec<ProcessIoDataInput>,
    pub data_outputs: Vec<ProcessIoDataOutput>,
    pub input_set_id: String,
    pub input_set: Vec<String>,
    pub output_set_id: String,
    pub output_set: Vec<String>,
    pub input_associations: Vec<ProcessInputAssociation>,
    pub output_associations: Vec<ProcessOutputAssociation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinator_output: Option<ProcessCoordinatorOutputIo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCoordinatorOutputIo {
    pub data_outputs: Vec<ProcessIoDataOutput>,
    pub output_set_id: String,
    pub output_set: Vec<String>,
    pub output_associations: Vec<ProcessOutputAssociation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIoDataInput {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIoDataOutput {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub value_expression: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessInputAssociation {
    DirectRef {
        id: String,
        source_object_ref_id: String,
        target_input_id: String,
    },
    CelAssignment {
        id: String,
        from_expression: String,
        target_input_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessOutputAssociation {
    pub id: String,
    pub source_output_id: String,
    pub target_object_ref_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessRepeatSpec {
    MultiInstance {
        mode: ProcessMultiInstanceMode,
        input: ProcessMultiInstanceInput,
        output_collection_variable: String,
    },
    StructuredLoop {
        condition: String,
        test_before: bool,
        max_iterations: u8,
        output_collection_variable: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessMultiInstanceMode {
    Sequential,
    Parallel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessMultiInstanceInput {
    Cardinality { count: u8 },
    CollectionExpression { expression: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSubProcess {
    pub nodes: Vec<ProcessNode>,
    pub sequence_flows: Vec<ProcessSequenceFlow>,
    pub variables: BTreeMap<String, Value>,
    pub diagram: ProcessDiagram,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modeling: Option<ProcessBodyModeling>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCallableReference {
    pub namespace_uri: String,
    pub process_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProcessCallTarget {
    PublishedBody {
        definition_id: String,
        version: u32,
        called_element: ProcessCallableReference,
    },
    LocalBody {
        called_element: ProcessCallableReference,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessCallActivity {
    pub target: ProcessCallTarget,
    pub input_mapping: BTreeMap<String, String>,
    pub output_mapping: BTreeMap<String, String>,
}

impl Serialize for ProcessCallActivity {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match &self.target {
            ProcessCallTarget::PublishedBody {
                definition_id,
                version,
                called_element,
            } => {
                let mut call = serializer.serialize_struct("ProcessCallActivity", 5)?;
                call.serialize_field("called_definition_id", definition_id)?;
                call.serialize_field("called_version", version)?;
                call.serialize_field("called_element", called_element)?;
                call.serialize_field("input_mapping", &self.input_mapping)?;
                call.serialize_field("output_mapping", &self.output_mapping)?;
                call.end()
            }
            ProcessCallTarget::LocalBody { called_element } => {
                let mut call = serializer.serialize_struct("ProcessCallActivity", 3)?;
                call.serialize_field("local_body", called_element)?;
                call.serialize_field("input_mapping", &self.input_mapping)?;
                call.serialize_field("output_mapping", &self.output_mapping)?;
                call.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for ProcessCallActivity {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct CallVisitor;

        impl<'de> Visitor<'de> for CallVisitor {
            type Value = ProcessCallActivity;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("one published or local CallActivity target")
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut definition_id: Option<String> = None;
                let mut version: Option<u32> = None;
                let mut called_element: Option<ProcessCallableReference> = None;
                let mut local_body: Option<ProcessCallableReference> = None;
                let mut input_mapping: Option<BTreeMap<String, String>> = None;
                let mut output_mapping: Option<BTreeMap<String, String>> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "called_definition_id" => {
                            if definition_id.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("called_definition_id"));
                            }
                        }
                        "called_version" => {
                            if version.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("called_version"));
                            }
                        }
                        "called_element" => {
                            if called_element.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("called_element"));
                            }
                        }
                        "local_body" => {
                            if local_body.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("local_body"));
                            }
                        }
                        "input_mapping" => {
                            if input_mapping.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("input_mapping"));
                            }
                        }
                        "output_mapping" => {
                            if output_mapping.replace(map.next_value()?).is_some() {
                                return Err(de::Error::duplicate_field("output_mapping"));
                            }
                        }
                        _ => return Err(de::Error::unknown_field(&key, &[
                            "called_definition_id", "called_version", "called_element",
                            "local_body", "input_mapping", "output_mapping",
                        ])),
                    }
                }
                let target = if let Some(local_reference) = local_body {
                    if definition_id.is_some() || version.is_some() || called_element.is_some() {
                        return Err(de::Error::custom("local and published Call targets are mixed"));
                    }
                    ProcessCallTarget::LocalBody { called_element: local_reference }
                } else {
                    let definition_id = definition_id
                        .ok_or_else(|| de::Error::missing_field("called_definition_id"))?;
                    let version = version
                        .ok_or_else(|| de::Error::missing_field("called_version"))?;
                    if version == 0 {
                        return Err(de::Error::custom("published Call version must be positive"));
                    }
                    let called_element = called_element
                        .ok_or_else(|| de::Error::missing_field("called_element"))?;
                    ProcessCallTarget::PublishedBody {
                        definition_id,
                        version,
                        called_element,
                    }
                };
                Ok(ProcessCallActivity {
                    target,
                    input_mapping: input_mapping
                        .ok_or_else(|| de::Error::missing_field("input_mapping"))?,
                    output_mapping: output_mapping
                        .ok_or_else(|| de::Error::missing_field("output_mapping"))?,
                })
            }
        }

        deserializer.deserialize_map(CallVisitor)
    }
}

fn deserialize_manual_assignee<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessNodeKind {
    Start,
    End,
    UserTask {
        assignee_user_id: Option<String>,
        output_mapping: BTreeMap<String, String>,
        /// People, form and deadline; without it the task is the assignee's
        /// (or the initiator's) alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work: Option<ProcessTaskWork>,
    },
    ServiceTask {
        flow_id: String,
        input_mapping: BTreeMap<String, String>,
        output_mapping: BTreeMap<String, String>,
        verification: ActivityVerification,
        timeout_seconds: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_expression: Option<String>,
        #[serde(default, skip_serializing_if = "ServiceImplementation::is_flow")]
        implementation: ServiceImplementation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry: Option<ProcessRetryPolicy>,
    },
    ExclusiveGateway {
        default_flow_id: Option<String>,
    },
    ParallelGateway,
    TimerStart {
        timer: ProcessTimerSpec,
    },
    TimerCatch {
        timer: ProcessTimerSpec,
    },
    BoundaryTimer {
        attached_to_id: String,
        cancel_activity: bool,
        timer: ProcessTimerSpec,
    },
    MessageStart {
        message_ref: String,
        output_mapping: BTreeMap<String, String>,
    },
    MessageCatch {
        message_ref: String,
        correlation_expression: String,
        output_mapping: BTreeMap<String, String>,
    },
    MessageThrow {
        message_ref: String,
        target: ProcessMessageTargetSpec,
        correlation_expression: String,
        payload_expression: String,
        ttl_seconds: u32,
    },
    BoundaryMessage {
        attached_to_id: String,
        cancel_activity: bool,
        message_ref: String,
        correlation_expression: String,
        output_mapping: BTreeMap<String, String>,
    },
    EventBasedGateway,
    BoundaryError {
        attached_to_id: String,
        error_ref: Option<String>,
        output_mapping: BTreeMap<String, String>,
    },
    SubProcess {
        body: ProcessSubProcess,
        input_mapping: BTreeMap<String, String>,
        output_mapping: BTreeMap<String, String>,
    },
    CallActivity(ProcessCallActivity),
    ErrorEnd {
        error_ref: String,
    },
    InclusiveGateway {
        default_flow_id: Option<String>,
    },
    BoundaryEscalation {
        attached_to_id: String,
        escalation_ref: Option<String>,
        cancel_activity: bool,
        output_mapping: BTreeMap<String, String>,
    },
    TerminateEnd,
    ScriptTask {
        script: String,
        output_mapping: BTreeMap<String, String>,
    },
    ManualTask {
        #[serde(deserialize_with = "deserialize_manual_assignee")]
        assignee_user_id: Option<String>,
        instructions: String,
    },
    SendTask {
        message_ref: String,
        target: ProcessMessageTargetSpec,
        correlation_expression: String,
        payload_expression: String,
        ttl_seconds: u32,
    },
    ReceiveTask {
        message_ref: String,
        correlation_expression: String,
        output_mapping: BTreeMap<String, String>,
    },
    SignalThrow {
        signal_ref: String,
        payload_expression: String,
        ttl_seconds: u32,
    },
    SignalCatch {
        signal_ref: String,
        output_mapping: BTreeMap<String, String>,
    },
    LinkThrow {
        definition: ProcessLinkEventDefinition,
    },
    LinkCatch {
        definition: ProcessLinkEventDefinition,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessLinkEventDefinition {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessTimerSpec {
    Date { at: String },
    Duration { seconds: u32 },
    Cycle {
        seconds: u32,
        total_firings: Option<u32>,
    },
    Daily {
        hour: u8,
        minute: u8,
        total_firings: Option<u32>,
    },
    WorkingDuration { seconds: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessTimerKind {
    Start,
    Catch,
    Boundary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessTimerStatus {
    Pending,
    Fired,
    Cancelled,
    Archived,
    Blocked,
    Missed,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessTimerSummary {
    pub timer_id: String,
    pub node_id: String,
    pub node_name: String,
    pub kind: ProcessTimerKind,
    pub status: ProcessTimerStatus,
    pub due_at_ms: Option<i64>,
    pub timezone: String,
    pub occurrence: u64,
    pub total_firings: Option<u32>,
    pub last_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attached_to_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_time: Option<ProcessWorkingTimeSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessWorkingTimeSummary {
    pub calendar_name: String,
    pub holiday_policy: HolidayPolicy,
    pub pin_sha256: String,
    pub legal_release_id: String,
    pub legal_as_of_date: String,
    pub tzdb_release_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_offset_seconds: Option<i32>,
}

/// What a Service task runs. `Flow` is the original behaviour and is never
/// serialized, so every model published before other implementations existed
/// keeps its exact bytes (and therefore its pinned SHA-256). New variants are
/// appended; the tag is the variant NAME.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub enum ServiceImplementation {
    #[default]
    Flow,
    AddonTool {
        addon_id: String,
        tool_name: String,
    },
    /// One Flow Builder block on the server allow-list, run on its own. The
    /// publication pins the one-block graph built from `node_type` and
    /// `config`, so a later change to the block's code never alters the pin.
    Block {
        node_type: String,
        config: serde_json::Value,
    },
    /// One run of a platform agent that reports through the `core.task_complete`
    /// sink. `allowed_tools` narrows the agent's own allow-list for this step
    /// and can never widen it; `output_schema` (a JSON Schema subset) bounds the
    /// `outputs` of a `completed` report.
    Agent {
        agent_id: String,
        goal_expression: String,
        allowed_tools: Vec<String>,
        max_iterations: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_schema: Option<serde_json::Value>,
    },
    /// A draft-only placeholder left by an import of a foreign process engine's
    /// service task (`origin` records the foreign form, e.g.
    /// `delegateExpression:${bean}`). It can be saved and exported but never
    /// published, simulated or run: a person has to pick a real implementation.
    Unbound {
        origin: String,
    },
}

impl ServiceImplementation {
    pub fn is_flow(&self) -> bool {
        matches!(self, Self::Flow)
    }

    pub fn kind(&self) -> ServiceImplementationKind {
        match self {
            Self::Flow => ServiceImplementationKind::Flow,
            Self::AddonTool { .. } => ServiceImplementationKind::AddonTool,
            Self::Block { .. } => ServiceImplementationKind::Block,
            Self::Agent { .. } => ServiceImplementationKind::Agent,
            Self::Unbound { .. } => ServiceImplementationKind::Unbound,
        }
    }

    /// Stable reference to the implementation, stored in the immutable
    /// invocation row and in the publication pin: the Flow id itself for a
    /// Flow, `tool:<addon>/<tool>` for an addon tool, `block:<node_type>` for a
    /// block, `agent:<agent_id>` for an agent. Flow ids are UUIDs and the other
    /// identifiers cannot contain `/` or `:`, so the forms never collide.
    pub fn source_ref(&self, flow_id: &str) -> String {
        match self {
            Self::Flow => flow_id.to_owned(),
            Self::AddonTool { addon_id, tool_name } => tool_source_ref(addon_id, tool_name),
            Self::Block { node_type, .. } => block_source_ref(node_type),
            Self::Agent { agent_id, .. } => agent_source_ref(agent_id),
            Self::Unbound { .. } => UNBOUND_SOURCE_REF.to_owned(),
        }
    }
}

/// Source reference of an unbound step. It names nothing: no pin, invocation
/// or verification can ever resolve it.
pub const UNBOUND_SOURCE_REF: &str = "unbound:";

/// `agent:<agent_id>` - see [`ServiceImplementation::source_ref`].
pub fn agent_source_ref(agent_id: &str) -> String {
    format!("agent:{agent_id}")
}

/// Splits an `agent:<agent_id>` reference; `None` for anything else.
pub fn parse_agent_source_ref(source_ref: &str) -> Option<&str> {
    source_ref.strip_prefix("agent:")
}

/// `block:<node_type>` - see [`ServiceImplementation::source_ref`].
pub fn block_source_ref(node_type: &str) -> String {
    format!("block:{node_type}")
}

/// Splits a `block:<node_type>` reference; `None` for anything else.
pub fn parse_block_source_ref(source_ref: &str) -> Option<&str> {
    source_ref.strip_prefix("block:")
}

/// `tool:<addon>/<tool>` - see [`ServiceImplementation::source_ref`].
pub fn tool_source_ref(addon_id: &str, tool_name: &str) -> String {
    format!("tool:{addon_id}/{tool_name}")
}

/// Splits a `tool:<addon>/<tool>` reference; `None` for a Flow id.
pub fn parse_tool_source_ref(source_ref: &str) -> Option<(&str, &str)> {
    source_ref.strip_prefix("tool:")?.split_once('/')
}

/// How many times, and how long after, the engine repeats a Service task on
/// its own once it failed with proof that nothing happened outside. Absent on a
/// task means no automatic retry, which is what every model published before
/// this field existed does. `max_attempts` counts the repeats after the first
/// run, so 3 is up to four runs in all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRetryPolicy {
    pub max_attempts: u8,
    pub delay_seconds: u32,
    pub backoff: ProcessRetryBackoff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessRetryBackoff {
    /// Every repeat waits `delay_seconds`.
    Fixed,
    /// The wait before repeat `n` is `delay_seconds * (factor_percent / 100)^(n-1)`,
    /// never more than `max_delay_seconds`.
    Exponential {
        factor_percent: u32,
        max_delay_seconds: u32,
    },
}

/// Persisted discriminator of [`ServiceImplementation`] (pins and invocation
/// rows). `Flow` is the default so rows written before it existed read back
/// unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ServiceImplementationKind {
    #[default]
    Flow,
    AddonTool,
    Block,
    Agent,
    Unbound,
}

impl ServiceImplementationKind {
    pub fn is_flow(&self) -> bool {
        matches!(self, Self::Flow)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flow => "flow",
            Self::AddonTool => "addon_tool",
            Self::Block => "block",
            Self::Agent => "agent",
            Self::Unbound => "unbound",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub enum ActivityVerification {
    Condition {
        expression: String,
    },
    #[default]
    Human,
    /// A pinned verification flow decides: the work result is its input, and
    /// the activity result it ends with is the verdict (`Completed` approves).
    Test {
        flow_id: String,
        #[serde(default)]
        on_failure: VerificationOnFailure,
    },
    /// A second agent, other than the one that did the work, judges the result
    /// against `criteria` and reports a verdict through `core.task_complete`.
    Critic {
        agent_id: String,
        criteria: String,
        #[serde(default)]
        on_failure: VerificationOnFailure,
    },
}

/// What a rejection by a `Test` or `Critic` verification turns the result into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub enum VerificationOnFailure {
    /// A business error `VERIFICATION_FAILED` that boundary events can handle.
    #[default]
    Error,
    /// A `NeedsHuman` result `VERIFICATION_FAILED` that opens a verification task.
    NeedsHuman,
}

impl ActivityVerification {
    /// The mode by which a machine decides, with its failure handling.
    pub fn automatic(&self) -> Option<(VerificationKind, &str, VerificationOnFailure)> {
        match self {
            Self::Test { flow_id, on_failure } => {
                Some((VerificationKind::Test, flow_id, *on_failure))
            }
            Self::Critic { agent_id, on_failure, .. } => {
                Some((VerificationKind::Critic, agent_id, *on_failure))
            }
            Self::Human | Self::Condition { .. } => None,
        }
    }
}

/// Which machine verified a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationKind {
    Test,
    Critic,
}

impl VerificationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Critic => "critic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessSequenceFlow {
    pub id: String,
    pub source_id: String,
    pub target_id: String,
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_start_node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ProcessDiagram {
    pub shapes: Vec<ProcessShape>,
    pub edges: Vec<ProcessEdgeDiagram>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modeling_shapes: Vec<ProcessModelingShape>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modeling_edges: Vec<ProcessModelingEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessModelingShape {
    pub di_id: String,
    pub element_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessModelingEdge {
    pub di_id: String,
    pub element_id: String,
    pub waypoints: Vec<ProcessPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessShape {
    pub element_id: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEdgeDiagram {
    pub sequence_flow_id: String,
    pub waypoints: Vec<ProcessPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessDefinition {
    pub definition_id: String,
    pub name: String,
    pub description: String,
    pub owner_user_id: String,
    pub draft_revision: u64,
    pub model: ProcessModel,
    pub published_version: Option<u32>,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_pin_state: Option<ProcessCalendarPinState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessDefinitionSummary {
    pub definition_id: String,
    pub name: String,
    pub description: String,
    pub owner_user_id: String,
    pub draft_revision: u64,
    pub published_version: Option<u32>,
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_pin_state: Option<ProcessCalendarPinState>,
    /// Only the rows of a definition list carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<ProcessDefinitionActivity>,
}

/// What a list says about a definition beside its own row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessDefinitionActivity {
    pub published_at_ms: Option<i64>,
    /// The draft differs from the version in force; false before the first publication.
    pub changed_since_publish: bool,
    /// Cases of every person and version that have not ended.
    pub open_instances: u32,
}

impl From<&ProcessDefinition> for ProcessDefinitionSummary {
    fn from(value: &ProcessDefinition) -> Self {
        Self {
            definition_id: value.definition_id.clone(),
            name: value.name.clone(),
            description: value.description.clone(),
            owner_user_id: value.owner_user_id.clone(),
            draft_revision: value.draft_revision,
            published_version: value.published_version,
            archived: value.archived,
            calendar_pin_state: value.calendar_pin_state.clone(),
            activity: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinnedFlowInfo {
    pub node_id: String,
    pub flow_id: String,
    pub source_version: u32,
    pub graph_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessCallPinInfo {
    pub node_id: String,
    pub called_definition_id: String,
    pub called_version: u32,
    pub called_element: ProcessCallableReference,
    pub model_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessVersion {
    pub definition_id: String,
    pub version: u32,
    pub model: ProcessModel,
    pub published_at_ms: i64,
    pub published_by: String,
    pub model_sha256: String,
    /// What the author said changed; empty for a version published before notes existed.
    #[serde(default)]
    pub note: String,
    pub service_flows: Vec<PinnedFlowInfo>,
    pub call_activities: Vec<ProcessCallPinInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessVersionSummary {
    pub definition_id: String,
    pub version: u32,
    pub published_at_ms: i64,
    pub published_by: String,
    pub model_sha256: String,
    #[serde(default)]
    pub note: String,
}

impl From<&ProcessVersion> for ProcessVersionSummary {
    fn from(value: &ProcessVersion) -> Self {
        Self {
            definition_id: value.definition_id.clone(),
            version: value.version,
            published_at_ms: value.published_at_ms,
            published_by: value.published_by.clone(),
            model_sha256: value.model_sha256.clone(),
            note: value.note.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessInstanceStatus {
    Running,
    Waiting,
    Completed,
    Incident,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTerminalError {
    pub error_ref: String,
    pub error_code: String,
    pub source_event_id: String,
    pub source_node_id: String,
    pub source_scope_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessCallStatus {
    Waiting,
    Returned,
    Error,
    Cancelled,
    ReturnIncident,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRelatedInstance {
    pub instance_id: String,
    pub definition_name: String,
    pub version: u32,
    pub status: ProcessInstanceStatus,
    pub can_open: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessCallSummary {
    Outgoing {
        call_node_id: String,
        call_node_name: String,
        status: ProcessCallStatus,
        child: Option<ProcessRelatedInstance>,
    },
    Incoming {
        parent: Option<ProcessRelatedInstance>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessUserTaskKind {
    Work,
    Verification,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessUserTaskStatus {
    Open,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessUserTaskInputValue {
    Missing,
    Present(Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessUserTaskInput {
    pub position: u16,
    pub declaration_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub value: ProcessUserTaskInputValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessUserTask {
    pub user_task_id: String,
    pub node_id: String,
    pub name: String,
    pub assignee_user_id: String,
    pub kind: ProcessUserTaskKind,
    pub status: ProcessUserTaskStatus,
    pub outputs: Value,
    pub revision: u64,
    pub can_complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    pub scope_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity_inputs: Vec<ProcessUserTaskInput>,
    /// Present for a task whose step has `work` settings, as this reader may
    /// see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<ProcessUserTaskWork>,
}

/// A task of a step with `work` settings, for one reader.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ProcessUserTaskWork {
    pub instructions: String,
    pub sees: Vec<ProcessTaskFieldValue>,
    /// Sections of the application form shown in this task; their fields are in
    /// `sees`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<String>,
    pub form: Vec<ProcessTaskFormValue>,
    pub outcomes: Vec<ProcessTaskOutcome>,
    pub many: ProcessTaskMany,
    pub people: Vec<ProcessTaskPerson>,
    pub can_take: bool,
    pub can_release: bool,
    pub can_assign: bool,
    /// Whom the reader may name; empty unless `can_assign`.
    pub assignable: Vec<ProcessOptionUser>,
    pub unassigned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remind_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate_at_ms: Option<i64>,
    pub log: Vec<ProcessTaskLogEntry>,
    /// What the step that led here was answered with, when a note came with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<ProcessTaskBefore>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessTaskBefore {
    pub step: String,
    pub outcome: String,
    pub names: Vec<String>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessTaskFieldValue {
    pub field: ProcessFieldSpec,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessTaskFormValue {
    pub field: ProcessFieldSpec,
    pub mode: ProcessTaskFieldMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ProcessTaskFieldWhen>,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessTaskPerson {
    pub user_id: String,
    pub name: String,
    pub state: ProcessTaskPersonState,
    /// Whose place the person takes, as a deputy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covering_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at_ms: Option<i64>,
    /// Added because nobody answered in time.
    pub escalated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTaskPersonState {
    Offered,
    Working,
    Done,
    /// Gave the task back, or somebody else finished it.
    Released,
}

/// One line of a task's history: a code and its data, worded by the client.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessTaskLogEntry {
    pub at_ms: i64,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessUserTaskSummary {
    pub user_task_id: String,
    pub node_id: String,
    pub name: String,
    pub assignee_user_id: String,
    pub kind: ProcessUserTaskKind,
    pub status: ProcessUserTaskStatus,
    pub revision: u64,
    pub can_complete: bool,
    pub scope_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<i64>,
    /// Nobody can do the task until somebody is named.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unassigned: bool,
}

impl From<&ProcessUserTask> for ProcessUserTaskSummary {
    fn from(value: &ProcessUserTask) -> Self {
        Self {
            user_task_id: value.user_task_id.clone(),
            node_id: value.node_id.clone(),
            name: value.name.clone(),
            assignee_user_id: value.assignee_user_id.clone(),
            kind: value.kind.clone(),
            status: value.status.clone(),
            revision: value.revision,
            can_complete: value.can_complete,
            scope_id: value.scope_id.clone(),
            due_at_ms: value.work.as_ref().and_then(|work| work.due_at_ms),
            unassigned: value.work.as_ref().is_some_and(|work| work.unassigned),
        }
    }
}

/// What a retry of an incident would be, decided by the server from the
/// incident code and the proof held for its job; the client never guesses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProcessRetryKind {
    /// The task never took effect outside: a fresh attempt of the same task.
    Job,
    /// The outside effect may have happened: a repeat could double it.
    JobUncertain,
    /// The work is accepted and only its mapping into variables failed.
    OutputMapping,
    /// A retry would repeat the same failure or belongs to another mechanism.
    #[default]
    None,
}

/// Why this reader is not offered a retry of the incident. Always an answer to
/// "why not", never a raw code: the client turns each one into a sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessRetryDenied {
    /// The reader may look at the instance but not operate it.
    ViewOnly,
    /// The work runs in the initiator's name and the initiator no longer owns the process.
    InitiatorNotOwner,
    /// The initiator is deactivated, so nothing can run in their name.
    InitiatorUnavailable,
    /// The flow, block, tool or agent behind the task can no longer be used by the initiator.
    SourceUnavailable,
    /// Another step of the instance is already running.
    ActivationBusy,
    /// The task is not proven to have had no effect.
    NoProofOfNoEffect,
    /// The outcome is unknown and repeating it is not available here.
    OutcomeUncertain,
    /// The same data would give the same failure.
    SameFailureRepeats,
    /// A person has to decide, not the engine.
    NeedsPerson,
    /// Handled by another mechanism: calls, timers, messages, signals, scopes.
    OtherMechanism,
    /// The engine could not finish recording the step and no loop of its own
    /// will: cancel the run or have an administrator look at the node.
    NeedsAdministrator,
    /// The process, or a process in its call chain, can no longer be run in the initiator's name.
    ExecutionUnavailable,
    /// The accepted result was already applied again as many times as one step allows.
    OutputRetryLimit,
    /// The accepted result of this kind of step is not kept in a form that can be applied again.
    ResultNotRetained,
    /// Nothing the mapping depends on has changed since the last attempt, so it would fail the same way.
    VariablesUnchanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIncidentRetry {
    pub kind: ProcessRetryKind,
    /// Set whenever the reader is not offered a retry of a kind that is
    /// otherwise retryable, and for every kind `None` that has a known reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denied_reason: Option<ProcessRetryDenied>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessIncident {
    pub incident_id: String,
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub job_id: Option<String>,
    pub code: String,
    pub message: String,
    pub at_ms: i64,
    pub can_retry: bool,
    pub scope_id: String,
    #[serde(default)]
    pub retry: ProcessIncidentRetry,
    /// Present when the step has a retry policy: what the one incident of this
    /// failure has been through, instead of a row per attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<ProcessIncidentAttempts>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIncidentAttempts {
    /// Repeats already made of this failure, by the engine or by a person.
    pub made: u32,
    /// What the step's policy allows the engine to make.
    pub limit: u32,
    /// When the engine repeats it next; absent once it will not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProcessMessageTarget {
    Start {
        definition_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        process_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_node_id: Option<String>,
    },
    Catch {
        definition_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessMessageStatus {
    Pending,
    Blocked,
    Ambiguous,
    Delivered,
    Expired,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessMessageOrigin {
    Api,
    Process,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessSubscriptionKind {
    MessageCatch,
    BoundaryMessage,
    BoundaryError,
    BoundaryEscalation,
    ReceiveTask,
    SignalCatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessSubscriptionStatus {
    Open,
    Consumed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessEventRaceStatus {
    Open,
    Won,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMessageSummary {
    pub message_id: String,
    pub sender_user_id: String,
    pub origin: ProcessMessageOrigin,
    pub target: ProcessMessageTarget,
    pub message_name: String,
    pub correlation_key: String,
    pub revision: u64,
    pub status: ProcessMessageStatus,
    pub received_at_ms: i64,
    pub expires_at_ms: i64,
    pub updated_at_ms: i64,
    pub delivered_at_ms: Option<i64>,
    pub matched_instance_id: Option<String>,
    pub matched_version: Option<u32>,
    pub matched_subscription_id: Option<String>,
    pub source_instance_id: Option<String>,
    pub source_node_id: Option<String>,
    pub last_reason: Option<String>,
    pub payload_sha256: String,
    pub payload_bytes: u32,
    pub payload_available: bool,
    pub can_resolve: bool,
    pub can_cancel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scope_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMessageDetail {
    pub message: ProcessMessageSummary,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "deserialize_present_message_payload")]
    pub payload: Option<Value>,
}

fn deserialize_present_message_payload<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessPageSpec {
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessPageInfo {
    pub offset: u32,
    pub total: u32,
    pub next_offset: Option<u32>,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessInstancePageRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_tasks: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incidents: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timers: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscriptions: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_races: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgoing_messages: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_user_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_incident_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repetition_groups: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repetition_occurrences: Option<ProcessPageSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_repetition_group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_repetition_occurrence_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_repetition_value: Option<ProcessRepetitionValueKind>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessInstancePageInfo {
    pub user_tasks: ProcessPageInfo,
    pub incidents: ProcessPageInfo,
    pub timers: ProcessPageInfo,
    pub subscriptions: ProcessPageInfo,
    pub event_races: ProcessPageInfo,
    pub outgoing_messages: ProcessPageInfo,
    pub scopes: ProcessPageInfo,
    pub calls: ProcessPageInfo,
    pub repetition_groups: ProcessPageInfo,
    pub repetition_occurrences: ProcessPageInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRepetitionGroupMode {
    MultiInstanceSequential,
    MultiInstanceParallel,
    StructuredLoop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRepetitionGroupStatus {
    Open,
    Incident,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRepetitionOccurrenceStatus {
    Pending,
    Active,
    AwaitingVerification,
    /// Reserved wire value that no engine path produces; it stays so the append-only
    /// status vocabulary keeps decoding rows written under it.
    RetryableError,
    AcceptedBlocked,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRepetitionValueKind {
    Item,
    Aggregate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessActivityResultOrigin {
    Envelope,
    Contract,
    Platform,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRepetitionGroupSummary {
    pub group_id: String,
    pub node_id: String,
    pub node_name: String,
    pub scope_id: String,
    pub parent_token_id: String,
    pub mode: ProcessRepetitionGroupMode,
    pub status: ProcessRepetitionGroupStatus,
    pub total: Option<u32>,
    pub created_count: u32,
    pub completed: u32,
    pub max_iterations: Option<u8>,
    pub revision: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRepetitionOccurrenceSummary {
    pub occurrence_id: String,
    pub group_id: String,
    pub ordinal: u32,
    pub status: ProcessRepetitionOccurrenceStatus,
    pub token_id: String,
    pub user_task_id: Option<String>,
    pub job_id: Option<String>,
    pub verification_user_task_id: Option<String>,
    pub accepted_source_event_id: Option<String>,
    pub approval_event_id: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRepetitionOccurrenceDetail {
    pub summary: ProcessRepetitionOccurrenceSummary,
    pub value_kind: ProcessRepetitionValueKind,
    pub value_available: bool,
    pub value: Value,
    pub accepted_origin: Option<ProcessActivityResultOrigin>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessScopeSummary {
    pub scope_id: String,
    pub parent_scope_id: Option<String>,
    pub subprocess_node_id: Option<String>,
    pub subprocess_node_name: Option<String>,
    pub parent_token_id: Option<String>,
    pub revision: u64,
    pub status: ProcessInstanceStatus,
    pub depth: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_error: Option<ProcessTerminalError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessIncidentSelection {
    pub incident: ProcessIncident,
    pub resolved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessMessageStartSummary {
    pub node_id: String,
    pub node_name: String,
    pub message_name: String,
    pub version: u32,
    pub can_send: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessStartCatalogEntry {
    pub process_id: String,
    pub process_name: Option<String>,
    pub start_node_id: String,
    pub start_node_name: String,
    pub version: u32,
    pub trigger: ProcessStartTrigger,
}

#[derive(Deserialize)]
struct RequiredNullable<T>(Option<T>);

impl<'de> Deserialize<'de> for ProcessStartCatalogEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            process_id: String,
            process_name: RequiredNullable<String>,
            start_node_id: String,
            start_node_name: String,
            version: u32,
            trigger: ProcessStartTrigger,
        }
        let value = Wire::deserialize(deserializer)?;
        Ok(Self {
            process_id: value.process_id,
            process_name: value.process_name.0,
            start_node_id: value.start_node_id,
            start_node_name: value.start_node_name,
            version: value.version,
            trigger: value.trigger,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum ProcessStartTrigger {
    Start { can_start: bool },
    MessageStart {
        message_ref: String,
        message_name: String,
        can_send: bool,
    },
    TimerStart {
        timer: ProcessTimerSpec,
        timezone: String,
        working_time: Option<ProcessWorkingTimeSummary>,
        persisted_timer: Option<ProcessTimerSummary>,
    },
}

impl<'de> Deserialize<'de> for ProcessStartTrigger {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        enum Wire {
            Start { can_start: bool },
            MessageStart {
                message_ref: String,
                message_name: String,
                can_send: bool,
            },
            TimerStart {
                timer: ProcessTimerSpec,
                timezone: String,
                working_time: RequiredNullable<ProcessWorkingTimeSummary>,
                persisted_timer: RequiredNullable<ProcessTimerSummary>,
            },
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Start { can_start } => Self::Start { can_start },
            Wire::MessageStart { message_ref, message_name, can_send } =>
                Self::MessageStart { message_ref, message_name, can_send },
            Wire::TimerStart { timer, timezone, working_time, persisted_timer } =>
                Self::TimerStart {
                    timer,
                    timezone,
                    working_time: working_time.0,
                    persisted_timer: persisted_timer.0,
                },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSubscriptionSummary {
    pub subscription_id: String,
    pub node_id: String,
    pub node_name: String,
    pub token_id: String,
    pub kind: ProcessSubscriptionKind,
    pub status: ProcessSubscriptionStatus,
    pub revision: u64,
    pub message_name: Option<String>,
    pub correlation_key: Option<String>,
    pub error_code: Option<String>,
    pub attached_to_id: Option<String>,
    pub race_id: Option<String>,
    pub last_reason: Option<String>,
    pub scope_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalation_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessEventRaceSummary {
    pub race_id: String,
    pub gateway_node_id: String,
    pub gateway_name: String,
    pub status: ProcessEventRaceStatus,
    pub revision: u64,
    pub winner_node_id: Option<String>,
    pub branch_subscription_ids: Vec<String>,
    pub branch_timer_ids: Vec<String>,
    pub scope_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessInstance {
    pub instance_id: String,
    pub definition_id: String,
    pub definition_name: String,
    pub initiator_user_id: String,
    pub version: u32,
    pub revision: u64,
    pub status: ProcessInstanceStatus,
    pub variables: Value,
    pub active_node_ids: Vec<String>,
    pub user_tasks: Vec<ProcessUserTaskSummary>,
    pub incidents: Vec<ProcessIncident>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub can_cancel: bool,
    pub can_retry: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timers: Vec<ProcessTimerSummary>,
    #[serde(default)]
    pub subscriptions: Vec<ProcessSubscriptionSummary>,
    #[serde(default)]
    pub event_races: Vec<ProcessEventRaceSummary>,
    #[serde(default)]
    pub outgoing_messages: Vec<ProcessMessageSummary>,
    #[serde(default)]
    pub message_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_send_message: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<ProcessInstancePageInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_user_task: Option<ProcessUserTaskSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_incident: Option<ProcessIncidentSelection>,
    #[serde(default)]
    pub scopes: Vec<ProcessScopeSummary>,
    pub calls: Vec<ProcessCallSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_error: Option<ProcessTerminalError>,
    pub repetition_groups: Vec<ProcessRepetitionGroupSummary>,
    pub repetition_occurrences: Vec<ProcessRepetitionOccurrenceSummary>,
    pub selected_repetition_occurrence: Option<ProcessRepetitionOccurrenceDetail>,
    pub process_id: String,
    pub start_node_id: String,
    /// Why the caller may read this instance; absent in answers of older nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<ProcessInstanceAccess>,
    /// `variables` carries only the type name of each variable instead of its value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub variables_redacted: bool,
}

/// The ground on which the caller reads an instance. The first applicable one
/// wins, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessInstanceAccess {
    /// Started the instance: reads, cancels and retries.
    Initiator,
    /// Owns the definition: reads and retries in the initiator's name.
    Owner,
    /// Holds a task of the instance: reads it as before.
    Assignee,
    /// Holds `processes.monitor`: reads only, variable values redacted.
    Monitor,
}

/// Which instances a list request covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessInstanceListScope {
    /// Instances the caller started or holds a task of.
    Mine,
    /// Instances of definitions the caller owns.
    Owned,
    /// Every instance of the organization; needs `processes.monitor`.
    Monitor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessInstanceSummary {
    pub instance_id: String,
    pub definition_id: String,
    pub definition_name: String,
    pub initiator_user_id: String,
    pub version: u32,
    pub revision: u64,
    pub status: ProcessInstanceStatus,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub can_cancel: bool,
    pub can_retry: bool,
    pub process_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<ProcessInstanceAccess>,
    /// Where an open case stands. Only the rows of an instance list carry it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<ProcessInstanceStep>,
}

/// One step an open case waits at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessInstanceStep {
    pub node_id: String,
    pub name: String,
    /// Display names of the people it waits for; empty for an automatic step
    /// and for a task nobody holds.
    pub people: Vec<String>,
    pub due_at_ms: Option<i64>,
}

impl From<&ProcessInstance> for ProcessInstanceSummary {
    fn from(value: &ProcessInstance) -> Self {
        Self {
            instance_id: value.instance_id.clone(),
            definition_id: value.definition_id.clone(),
            definition_name: value.definition_name.clone(),
            initiator_user_id: value.initiator_user_id.clone(),
            version: value.version,
            revision: value.revision,
            status: value.status.clone(),
            created_at_ms: value.created_at_ms,
            updated_at_ms: value.updated_at_ms,
            can_cancel: value.can_cancel,
            can_retry: value.can_retry,
            process_id: value.process_id.clone(),
            access: value.access,
            steps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ActivityOutcome {
    Completed,
    Error,
    NeedsHuman,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityResult {
    pub outcome: ActivityOutcome,
    pub code: Option<String>,
    pub summary: String,
    pub outputs: Value,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEvent {
    pub event_id: String,
    pub seq: u64,
    pub at_ms: i64,
    pub kind: String,
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub actor_user_id: Option<String>,
    pub data: Value,
    pub scope_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessDiagnostic {
    pub code: String,
    pub message: String,
    pub element_id: Option<String>,
    pub offset: Option<usize>,
    pub fatal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ProcessEscalationPathReason>,
    /// Absent on strict-import diagnostics, which are fatal or nothing. The
    /// tolerant Camunda import sets it, and `fatal` then equals
    /// `severity == Fatal`, so a reader that ignores this field stays correct.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<ProcessDiagnosticSeverity>,
    /// The `name` of the element the diagnostic is about (at most 200
    /// characters), so a refused import can still show a readable label.
    /// Filled by the tolerant Camunda import only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessDiagnosticSeverity {
    /// The element cannot be imported.
    Fatal,
    /// The element was imported but some meaning was lost.
    Warning,
    /// A foreign detail was ignored without any effect on behavior.
    Info,
}

/// One expression rewritten by the Camunda import, shown as "before -> after".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessImportTranslation {
    pub element_id: String,
    /// `condition`, `input_parameter`, `output_parameter`, `script`,
    /// `multi_instance_collection`.
    pub kind: String,
    pub original: String,
    pub translated: String,
    /// Codes (`EXPR_*`) of the translator's warnings for this expression.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessEscalationPathReason {
    CrossBody,
    ScopeEntry,
    CallEntry,
    TerminalBeforeWait,
    VariableWrite,
    InvalidGateway,
    NoDurableWait,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOptionUser {
    pub user_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOptionFlow {
    pub flow_id: String,
    pub name: String,
    /// The flow's own description; empty when it has none.
    #[serde(default)]
    pub description: String,
}

/// A Flow Builder block a Service task may run on its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOptionBlock {
    pub node_type: String,
    pub label: String,
    pub description: String,
    pub category: String,
    /// Settings the block cannot run without, so a new task starts with each
    /// of them present and empty instead of the client guessing per block type.
    #[serde(default)]
    pub required_settings: Vec<String>,
}

/// An addon tool the requesting user may publish as a Service task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOptionTool {
    pub addon_id: String,
    pub tool_name: String,
    pub description: String,
    /// Installed name of the addon instance, so two instances of one package
    /// (same tool names) can be told apart in the palette.
    #[serde(default)]
    pub addon_name: String,
}

/// An agent the requesting user may publish as a Service task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOptionAgent {
    pub agent_id: String,
    /// Display name when the agent has one, its name otherwise.
    pub name: String,
    pub description: String,
    /// Iteration budget of the agent; a step may ask for no more.
    pub max_iterations: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationSource {
    pub simulation_id: String,
    pub definition_id: String,
    pub version: u32,
    pub model_sha256: String,
    pub selected_process_id: String,
    pub start_node_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationClock {
    pub start_ms: i64,
    pub now_ms: i64,
    pub horizon_ms: i64,
    pub tick_duration_ms: i64,
    pub step_index: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationEvent {
    pub event_id: String,
    pub seq: u64,
    pub at_ms: i64,
    pub kind: String,
    pub node_id: Option<String>,
    pub actor_user_id: Option<String>,
    pub data: Value,
    pub scope_id: String,
    /// The instance of the run the event belongs to; a run that calls other
    /// processes has one per call. Empty in a frame from before calls were simulated.
    #[serde(default)]
    pub instance_id: String,
    /// The node's name in the model of the instance the event belongs to.
    #[serde(default)]
    pub node_name: Option<String>,
}

/// One process instance of a simulated run: the simulated one and every one it called.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationInstance {
    pub instance_id: String,
    pub definition_id: String,
    pub definition_name: String,
    pub version: u32,
    pub process_id: String,
    pub status: ProcessInstanceStatus,
    /// The calling instance; `None` for the simulated one.
    pub parent_instance_id: Option<String>,
    /// 0 for the simulated instance, 1 for what it calls, and so on.
    pub depth: u32,
}

/// One call of a simulated run, from the activity that made it to the child it started.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationCall {
    pub call_id: String,
    pub parent_instance_id: String,
    pub parent_scope_id: String,
    pub call_node_id: String,
    pub call_node_name: String,
    pub child_instance_id: String,
    pub called_definition_id: String,
    pub called_definition_name: String,
    pub called_version: u32,
    pub called_process_id: String,
    /// The body belongs to the same document as the caller (a local call).
    pub local: bool,
    pub status: ProcessCallStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationTraceStep {
    pub trace_step_id: String,
    pub ordinal: u64,
    pub action: String,
    pub at_ms: i64,
    pub request_sha256: String,
    pub result_sha256: String,
    pub data: Value,
}

/// How a simulated Service step gets its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProcessSimulationServiceMode {
    /// The step waits until the operator resolves it.
    #[default]
    Result,
    /// The step takes its prepared result when the simulation advances.
    Fixture,
    /// The step would really run its flow, agent, tool or block. Needs the
    /// explicit confirmation of side effects and costs, and is refused by the
    /// error code `SIMULATION_REAL_EXECUTION_UNSUPPORTED`.
    RealExecution,
}

/// The verdict a simulation operator gives for a Test or Critic verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessSimulationVerdict {
    Approved,
    Rejected,
    Unavailable,
}

/// A prepared answer for one Service step, given when the simulation starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationServiceFixture {
    pub node_id: String,
    #[serde(default)]
    pub mode: ProcessSimulationServiceMode,
    /// Required for `Fixture`, absent for the other modes.
    #[serde(default)]
    pub result: Option<ActivityResult>,
    /// Required for `Fixture` on a step with a Test or Critic verification whose
    /// result completes.
    #[serde(default)]
    pub verdict: Option<ProcessSimulationVerdict>,
    /// The operator's acknowledgement that a real execution has side effects and
    /// costs. Only meaningful for `RealExecution`.
    #[serde(default)]
    pub confirm_side_effects: bool,
}

/// A Service step waiting in a simulation for its result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationServiceWait {
    pub job_id: String,
    /// The instance of the run that owns the step; a called process can wait on a
    /// node with the same id as the caller's. Empty in a frame from before calls
    /// were simulated.
    #[serde(default)]
    pub instance_id: String,
    pub node_id: String,
    /// The step's name in the model of the instance that owns it.
    #[serde(default)]
    pub node_name: Option<String>,
    pub scope_id: String,
    pub token_id: String,
    /// The input the step would have been given.
    pub input: Value,
    pub mode: ProcessSimulationServiceMode,
    /// The step has a Test or Critic verification: a result that completes needs
    /// a verdict from the operator.
    pub verdict_applicable: bool,
    /// The step decides its own outcome by a result expression, so the engine alone
    /// knows whether a verdict is needed.
    #[serde(default)]
    pub has_result_expression: bool,
}

/// A message or signal wait of a simulated run that the operator can answer
/// (a message) or that only the model itself can release (a signal).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationSubscription {
    pub subscription_id: String,
    pub kind: ProcessSubscriptionKind,
    pub node_id: String,
    pub node_name: String,
    pub scope_id: String,
    pub token_id: String,
    #[serde(default)]
    pub message_name: Option<String>,
    #[serde(default)]
    pub correlation_key: Option<String>,
    #[serde(default)]
    pub signal_namespace_uri: Option<String>,
    #[serde(default)]
    pub signal_declaration_id: Option<String>,
    /// The event-based gateway race this wait belongs to.
    #[serde(default)]
    pub race_id: Option<String>,
    /// Virtual time at which a timer of the same activation or race fires: the
    /// moment the wait stops being the only way forward.
    #[serde(default)]
    pub due_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessSimulationView {
    pub simulation_id: String,
    pub source: ProcessSimulationSource,
    pub clock: ProcessSimulationClock,
    pub instance: Option<ProcessInstance>,
    pub user_tasks: Vec<ProcessUserTask>,
    pub timers: Vec<ProcessTimerSummary>,
    pub incidents: Vec<ProcessIncident>,
    pub events: Vec<ProcessSimulationEvent>,
    pub trace_steps: Vec<ProcessSimulationTraceStep>,
    pub activity_io_witnesses: Vec<Value>,
    /// Service steps waiting for a result, oldest first.
    #[serde(default)]
    pub service_waits: Vec<ProcessSimulationServiceWait>,
    /// Open message and signal waits of the run, oldest first.
    #[serde(default)]
    pub subscriptions: Vec<ProcessSimulationSubscription>,
    /// Every message the run sent or received, oldest first, with its lifetime
    /// judged on the simulation clock.
    #[serde(default)]
    pub messages: Vec<ProcessMessageSummary>,
    /// Every embedded scope the run has opened, root first, with the sub-process
    /// that opened it, its parent and its status.
    #[serde(default)]
    pub scopes: Vec<ProcessScopeSummary>,
    /// Every repetition group (multi-instance or loop) the run has opened, oldest
    /// first, with how many occurrences it created and completed.
    #[serde(default)]
    pub repetition_groups: Vec<ProcessRepetitionGroupSummary>,
    /// The occurrences of those groups, by group and ordinal.
    #[serde(default)]
    pub repetition_occurrences: Vec<ProcessRepetitionOccurrenceSummary>,
    /// The simulated instance first, then every instance it called, parents before children.
    #[serde(default)]
    pub instances: Vec<ProcessSimulationInstance>,
    /// The calls the run made, in the order they were made.
    #[serde(default)]
    pub calls: Vec<ProcessSimulationCall>,
    /// Oldest events dropped from `events` to keep the response within one frame.
    #[serde(default)]
    pub events_omitted: u64,
    /// Oldest trace steps dropped from `trace_steps` for the same reason.
    #[serde(default)]
    pub trace_steps_omitted: u64,
}

/// Where a token stands, for the monitor overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTokenStatus {
    Ready,
    Waiting,
    Joining,
}

/// What a live token waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTokenWait {
    UserTask { user_task_id: String },
    Job { job_id: String },
    Timer {
        timer_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at_ms: Option<i64>,
    },
    Message { subscription_id: String },
    Call { child_instance_id: String },
    Gateway,
    /// The token holds an embedded subprocess; `active_tokens` counts the live
    /// tokens inside it, nested scopes included.
    Scope { scope_id: String, active_tokens: u32 },
}

/// The repetition occurrence a token belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTokenOccurrence {
    pub group_id: String,
    pub ordinal: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessTokenView {
    pub token_id: String,
    pub scope_id: String,
    pub node_id: String,
    pub status: ProcessTokenStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<ProcessTokenWait>,
    #[serde(default)]
    pub incident_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<ProcessTokenOccurrence>,
    pub since_ms: i64,
}

/// The token state of one scope of an instance. When `not_modified` is set the
/// caller's `if_revision` is still current and every collection is empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInstanceTokens {
    pub instance_revision: u64,
    pub not_modified: bool,
    pub version: u32,
    pub process_id: String,
    pub tokens: Vec<ProcessTokenView>,
    pub taken_edge_ids: Vec<String>,
    pub visited_node_ids: Vec<String>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOrgUnitOption {
    pub unit_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_unit_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOrgRoleOption {
    pub role_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessOrgUnitTypeOption {
    pub type_id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessPreviewPerson {
    pub user_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covering_name: Option<String>,
}

/// One step of the search for a person, as a code the client words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessPreviewReason {
    pub ok: bool,
    pub code: String,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessTaskListScope {
    /// Open tasks the caller has a part in.
    Mine,
    /// Open tasks nobody can do: of the caller's processes and, for an
    /// administrator, of the whole organization.
    Unassigned,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessTaskRow {
    pub instance_id: String,
    pub instance_revision: u64,
    pub user_task_id: String,
    pub node_id: String,
    pub name: String,
    pub kind: ProcessUserTaskKind,
    pub definition_id: String,
    pub definition_name: String,
    pub starter_name: String,
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<i64>,
    pub overdue: bool,
    pub unassigned: bool,
    /// The task has the settings of a human task (people, form, answers); without
    /// them it is answered in the window of its case.
    #[serde(default)]
    pub has_form: bool,
    /// Name of the person who has the task now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_by: Option<String>,
    /// Several people may do the task and none of them has taken it.
    #[serde(default)]
    pub up_for_grabs: bool,
    /// The application record the case is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<ProcessRecordRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_title: Option<String>,
}

/// One record of an application form.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessRecordRef {
    pub addon_id: String,
    pub form_id: String,
    pub record_id: String,
}

/// A form an installed addon declares, with names in the reader's language.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessFormSpec {
    pub addon_id: String,
    pub addon_name: String,
    pub form_id: String,
    pub name: String,
    pub plural: String,
    /// What the button that adds a record says.
    pub create_label: String,
    pub icon: String,
    pub title_field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount_field: Option<String>,
    /// The case starts with the record, not from a button on it.
    pub starts_on_create: bool,
    pub columns: Vec<String>,
    pub create: Vec<String>,
    pub sections: Vec<ProcessFormSection>,
    pub fields: Vec<ProcessFieldSpec>,
    /// Text fields that suggest values from another addon.
    pub lookups: Vec<String>,
    pub stages: Vec<ProcessFormStage>,
    /// Buttons that end the case, each with its own wording.
    pub actions: Vec<ProcessFormAction>,
    /// Choices whose shown text differs from the stored one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub option_names: BTreeMap<String, String>,
    /// The process that runs for its records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound: Option<ProcessFormCandidate>,
    /// Published processes that steer this form; only for an administrator.
    #[serde(default)]
    pub candidates: Vec<ProcessFormCandidate>,
    /// The reader may create a record.
    pub can_create: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFormCandidate {
    pub definition_id: String,
    pub name: String,
    pub version: u32,
    pub owner_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFormSection {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// The section carries the comments of the record.
    pub comments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFormStage {
    pub id: String,
    pub name: String,
    pub tone: ProcessFormTone,
    /// The record is finished in this stage.
    pub closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessFormTone {
    #[default]
    Muted,
    Info,
    Ok,
    Warn,
    Bad,
    Accent,
    Pink,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFormAction {
    pub id: String,
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessRecordFilter {
    Open,
    /// Records waiting for the reader.
    ForMe,
    /// Records the reader created.
    Mine,
    Closed,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessRecordStatus {
    /// No process runs for the form; the record is an ordinary card.
    Plain,
    /// The case has not been started yet.
    Ready,
    Running,
    /// The case stopped on an error the process owner must solve.
    Halted,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordRow {
    pub record_id: String,
    pub title: String,
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub status: ProcessRecordStatus,
    pub author_user_id: String,
    pub author_name: String,
    /// Steps open now.
    pub steps: Vec<String>,
    /// The steps of the record's page in their order, without what they say.
    pub path: Vec<ProcessRecordStepState>,
    pub waiting_for: Vec<String>,
    /// Something waits for the reader.
    pub for_me: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at_ms: Option<i64>,
    /// Absent when the reader may not see the amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// Values of the list's columns the reader may see, by field id.
    pub values: Value,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordStageSum {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub count: u32,
    pub amount: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessRecordStepState {
    Done,
    Current,
    Ahead,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordStep {
    pub node_id: String,
    pub name: String,
    pub state: ProcessRecordStepState,
    pub people: Vec<ProcessOptionUser>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordField {
    pub field: ProcessFieldSpec,
    pub value: Value,
    /// The reader may change it now.
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordSection {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub comments: bool,
    pub fields: Vec<ProcessRecordField>,
}

/// A section that shows up once the case leaves a step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRecordLater {
    pub section: String,
    pub icon: String,
    pub step: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRecordComment {
    pub comment_id: String,
    pub user_id: String,
    pub name: String,
    pub at_ms: i64,
    pub text: String,
    pub own: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordLogEntry {
    pub at_ms: i64,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub data: Value,
}

/// A record as one reader may see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRecordView {
    pub record: ProcessRecordRef,
    pub revision: u64,
    pub form: ProcessFormSpec,
    pub title: String,
    pub subtitle: String,
    pub author: ProcessOptionUser,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub status: ProcessRecordStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_name: Option<String>,
    /// The case of the record, for the requests about its tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The reader sees the record itself, not only a task of its case.
    pub full: bool,
    pub can_start: bool,
    pub can_comment: bool,
    pub steps: Vec<ProcessRecordStep>,
    /// Open tasks the reader has a part in.
    pub tasks: Vec<ProcessUserTask>,
    /// Open tasks of other people.
    pub waiting: Vec<ProcessUserTask>,
    pub sections: Vec<ProcessRecordSection>,
    pub later: Vec<ProcessRecordLater>,
    pub comments: Vec<ProcessRecordComment>,
    pub actions: Vec<String>,
    pub log: Vec<ProcessRecordLogEntry>,
    /// Display names of the people and units the values name.
    pub names: BTreeMap<String, String>,
    /// The position of each person of the open tasks, by user id.
    pub positions: BTreeMap<String, String>,
    /// Where the files the reader sees came from.
    pub files: Vec<ProcessRecordFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessRecordFile {
    pub id: String,
    pub added_by: String,
    pub added_at_ms: i64,
}

/// What a request about a record points at. A person who has only a task of the
/// case names the task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessRecordTarget {
    Record(ProcessRecordRef),
    Task {
        instance_id: String,
        user_task_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessFileRef {
    pub id: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessLookupItem {
    pub value: String,
    pub hint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProcessPayload {
    OptionsRequest {},
    OptionsResponse {
        assignees: Vec<ProcessOptionUser>,
        service_flows: Vec<ProcessOptionFlow>,
        #[serde(default)]
        service_blocks: Vec<ProcessOptionBlock>,
        #[serde(default)]
        service_tools: Vec<ProcessOptionTool>,
        #[serde(default)]
        service_agents: Vec<ProcessOptionAgent>,
    },
    DefinitionListRequest {
        offset: u32,
        limit: u32,
    },
    DefinitionListResponse {
        definitions: Vec<ProcessDefinitionSummary>,
        total: u32,
        has_more: bool,
    },
    DefinitionGetRequest {
        definition_id: String,
    },
    DefinitionGetResponse {
        definition: ProcessDefinition,
        start_catalog: Vec<ProcessStartCatalogEntry>,
    },
    DefinitionSaveRequest {
        command_id: String,
        definition_id: Option<String>,
        expected_revision: u64,
        name: String,
        description: String,
        model: ProcessModel,
    },
    DefinitionSaveResponse {
        definition: ProcessDefinition,
    },
    DefinitionPublishRequest {
        command_id: String,
        definition_id: String,
        expected_revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repin_calendar: Option<bool>,
        /// One sentence for the version history.
        note: String,
    },
    DefinitionPublishResponse {
        definition: ProcessDefinitionSummary,
        version: ProcessVersion,
    },
    DefinitionArchiveRequest {
        command_id: String,
        definition_id: String,
        expected_revision: u64,
        archived: bool,
    },
    DefinitionArchiveResponse {
        definition: ProcessDefinition,
    },
    VersionListRequest {
        definition_id: String,
        offset: u32,
        limit: u32,
    },
    VersionListResponse {
        versions: Vec<ProcessVersionSummary>,
        total: u32,
        has_more: bool,
    },
    VersionGetRequest {
        definition_id: String,
        version: u32,
    },
    VersionGetResponse {
        version: ProcessVersion,
        start_catalog: Vec<ProcessStartCatalogEntry>,
    },
    XmlImportRequest {
        xml: String,
    },
    XmlImportResponse {
        model: Option<ProcessModel>,
        diagnostics: Vec<ProcessDiagnostic>,
        #[serde(default)]
        translations: Vec<ProcessImportTranslation>,
    },
    XmlExportRequest {
        definition_id: String,
        version: Option<u32>,
    },
    XmlExportResponse {
        xml: String,
    },
    InstanceStartRequest {
        command_id: String,
        definition_id: String,
        version: u32,
        variables: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        process_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_node_id: Option<String>,
    },
    InstanceStartResponse {
        instance: ProcessInstance,
    },
    InstanceListRequest {
        definition_id: Option<String>,
        offset: u32,
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<ProcessInstanceStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        has_incident: Option<bool>,
        /// Absent means every instance the caller may read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<ProcessInstanceListScope>,
    },
    InstanceListResponse {
        instances: Vec<ProcessInstanceSummary>,
        total: u32,
        has_more: bool,
    },
    InstanceGetRequest {
        instance_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pages: Option<ProcessInstancePageRequest>,
    },
    InstanceGetResponse {
        instance: ProcessInstance,
    },
    UserTaskCompleteRequest {
        command_id: String,
        instance_id: String,
        user_task_id: String,
        expected_revision: u64,
        outputs: Value,
        approved: Option<bool>,
    },
    UserTaskCompleteResponse {
        instance: ProcessInstance,
    },
    InstanceCancelRequest {
        command_id: String,
        instance_id: String,
        expected_revision: u64,
    },
    InstanceCancelResponse {
        instance: ProcessInstance,
    },
    JobRetryRequest {
        command_id: String,
        instance_id: String,
        job_id: String,
        expected_revision: u64,
    },
    JobRetryResponse {
        instance: ProcessInstance,
    },
    HistoryRequest {
        instance_id: String,
        after_seq: u64,
        limit: u32,
    },
    HistoryResponse {
        events: Vec<ProcessEvent>,
        next_seq: u64,
        has_more: bool,
        /// Event `data` is withheld (null) because the caller reads as a monitor.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        data_redacted: bool,
    },
    UserTaskGetRequest {
        instance_id: String,
        user_task_id: String,
    },
    UserTaskGetResponse {
        task: ProcessUserTask,
    },
    MessageSendRequest {
        command_id: String,
        message_id: String,
        target: ProcessMessageTarget,
        message_name: String,
        correlation_key: String,
        payload: Value,
        ttl_seconds: u32,
    },
    MessageSendResponse {
        message: ProcessMessageSummary,
    },
    MessageGetRequest {
        sender_user_id: String,
        message_id: String,
    },
    MessageGetResponse {
        message: ProcessMessageDetail,
    },
    MessageListRequest {
        definition_id: Option<String>,
        instance_id: Option<String>,
        offset: u32,
        limit: u32,
    },
    MessageListResponse {
        messages: Vec<ProcessMessageSummary>,
        total: u32,
        has_more: bool,
    },
    MessageResolveRequest {
        command_id: String,
        message_id: String,
        expected_revision: u64,
        instance_id: String,
        subscription_id: String,
    },
    MessageResolveResponse {
        message: ProcessMessageSummary,
    },
    MessageCancelRequest {
        command_id: String,
        message_id: String,
        expected_revision: u64,
    },
    MessageCancelResponse {
        message: ProcessMessageSummary,
    },
    ScopeGetRequest {
        instance_id: String,
        scope_id: String,
    },
    ScopeGetResponse {
        scope: ProcessScopeSummary,
        variables: Value,
        active_node_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        variables_redacted: bool,
    },
    ManualTaskAcknowledgeRequest {
        command_id: String,
        instance_id: String,
        user_task_id: String,
        expected_revision: u64,
    },
    ManualTaskAcknowledgeResponse {
        instance: ProcessInstance,
    },
    SimulationStartRequest {
        definition_id: String,
        /// Absent = the saved draft; otherwise the version in force.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u32>,
        selected_process_id: String,
        start_node_id: String,
        variables: Value,
        start_ms: i64,
        horizon_ms: i64,
        tick_duration_ms: i64,
        #[serde(default)]
        service_fixtures: Vec<ProcessSimulationServiceFixture>,
    },
    SimulationStartResponse {
        view: ProcessSimulationView,
    },
    SimulationViewRequest {
        simulation_id: String,
    },
    SimulationViewResponse {
        view: ProcessSimulationView,
    },
    SimulationAdvanceRequest {
        simulation_id: String,
    },
    SimulationAdvanceResponse {
        view: ProcessSimulationView,
    },
    SimulationUserTaskCompleteRequest {
        simulation_id: String,
        user_task_id: String,
        outputs: Value,
        /// Decides a Verification task; absent for a Work task.
        #[serde(default)]
        approved: Option<bool>,
    },
    SimulationUserTaskCompleteResponse {
        view: ProcessSimulationView,
    },
    SimulationManualTaskAcknowledgeRequest {
        simulation_id: String,
        user_task_id: String,
    },
    SimulationManualTaskAcknowledgeResponse {
        view: ProcessSimulationView,
    },
    SimulationReleaseRequest {
        simulation_id: String,
    },
    SimulationReleaseResponse {
        simulation_id: String,
    },
    SimulationServiceResolveRequest {
        simulation_id: String,
        node_id: String,
        /// Names the job when several wait on `node_id`.
        #[serde(default)]
        job_id: Option<String>,
        result: ActivityResult,
        /// Required when the step has a Test or Critic verification and the
        /// result completes.
        #[serde(default)]
        verdict: Option<ProcessSimulationVerdict>,
    },
    SimulationServiceResolveResponse {
        view: ProcessSimulationView,
    },
    SimulationMessageSendRequest {
        simulation_id: String,
        message_name: String,
        correlation_key: String,
        #[serde(default)]
        payload: Value,
        /// Lifetime on the simulation clock; the default is one hour.
        #[serde(default)]
        ttl_seconds: Option<u32>,
        /// Addresses one wait exactly when several share a name and key.
        #[serde(default)]
        subscription_id: Option<String>,
    },
    SimulationMessageSendResponse {
        view: ProcessSimulationView,
    },
    /// Token state of one scope for the monitor overlay. `if_revision` equal to
    /// the instance revision answers `not_modified` without the collections.
    InstanceTokensGetRequest {
        instance_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        if_revision: Option<u64>,
    },
    InstanceTokensGetResponse {
        instance_revision: u64,
        not_modified: bool,
        version: u32,
        process_id: String,
        tokens: Vec<ProcessTokenView>,
        taken_edge_ids: Vec<String>,
        visited_node_ids: Vec<String>,
        truncated: bool,
    },
    /// The model pinned by an instance, for the diagram of its monitor. The
    /// definition owner receives the model as published; any other reader of
    /// the instance receives its structural projection (`structure_only`).
    InstanceModelGetRequest {
        instance_id: String,
    },
    /// With `structure_only` set, every value that is not structure
    /// (expressions, mappings, settings, timer values, assignees, call
    /// targets) is a neutral placeholder, never the authored value, and must
    /// not be read as one.
    InstanceModelGetResponse {
        version: u32,
        model: ProcessModel,
        structure_only: bool,
    },
    /// What the rules of a task may point at: units, roles, unit types, people.
    PeopleOptionsRequest {},
    PeopleOptionsResponse {
        units: Vec<ProcessOrgUnitOption>,
        roles: Vec<ProcessOrgRoleOption>,
        unit_types: Vec<ProcessOrgUnitTypeOption>,
        users: Vec<ProcessOptionUser>,
    },
    /// Who would get the task if it opened now, and why.
    TaskPeoplePreviewRequest {
        work: ProcessTaskWork,
        fields: Vec<ProcessFieldSpec>,
        variables: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        starter_user_id: Option<String>,
        #[serde(default)]
        away_user_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        calendar: Option<ProcessWorkCalendar>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timezone: Option<String>,
    },
    TaskPeoplePreviewResponse {
        people: Vec<ProcessPreviewPerson>,
        /// Who picks one of `people`, when their superior does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chooser: Option<ProcessPreviewPerson>,
        /// Who it would be without the first person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<ProcessPreviewPerson>,
        /// Index of the amount step that decided.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        matched_step: Option<u32>,
        trace: Vec<ProcessPreviewReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remind_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        escalate_at_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        escalate_to: Option<ProcessPreviewPerson>,
    },
    TaskListRequest {
        scope: ProcessTaskListScope,
        offset: u32,
        limit: u32,
    },
    TaskListResponse {
        tasks: Vec<ProcessTaskRow>,
        total: u32,
        has_more: bool,
    },
    TaskTakeRequest {
        command_id: String,
        instance_id: String,
        user_task_id: String,
    },
    TaskReleaseRequest {
        command_id: String,
        instance_id: String,
        user_task_id: String,
    },
    TaskAssignRequest {
        command_id: String,
        instance_id: String,
        user_task_id: String,
        user_id: String,
    },
    /// The task after it was taken, given back or assigned, as the caller sees
    /// it.
    TaskPeopleResponse {
        task: ProcessUserTask,
    },
    /// The forms of installed addons.
    FormListRequest {
        locale: String,
    },
    FormListResponse {
        forms: Vec<ProcessFormSpec>,
    },
    /// Which published process runs for the records of a form; none = the
    /// records are ordinary cards. For an administrator.
    FormBindingSetRequest {
        locale: String,
        addon_id: String,
        form_id: String,
        #[serde(default)]
        definition_id: Option<String>,
    },
    FormBindingSetResponse {
        form: ProcessFormSpec,
    },
    RecordListRequest {
        addon_id: String,
        form_id: String,
        filter: ProcessRecordFilter,
        #[serde(default)]
        search: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage: Option<String>,
        offset: u32,
        limit: u32,
    },
    RecordListResponse {
        rows: Vec<ProcessRecordRow>,
        total: u32,
        has_more: bool,
        /// Over every record the filter and the search let through.
        stages: Vec<ProcessRecordStageSum>,
        for_me: u32,
    },
    RecordGetRequest {
        locale: String,
        target: ProcessRecordTarget,
        /// Answers without the record when it is still at this revision.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        if_revision: Option<u64>,
    },
    RecordCreateRequest {
        command_id: String,
        locale: String,
        addon_id: String,
        form_id: String,
        values: Value,
    },
    RecordStartRequest {
        command_id: String,
        locale: String,
        record: ProcessRecordRef,
    },
    /// Fields changed outside a task. Only the fields that changed are sent.
    RecordEditRequest {
        locale: String,
        record: ProcessRecordRef,
        values: Value,
    },
    RecordCommentAddRequest {
        locale: String,
        target: ProcessRecordTarget,
        text: String,
    },
    RecordCommentRemoveRequest {
        locale: String,
        target: ProcessRecordTarget,
        comment_id: String,
    },
    RecordActionRequest {
        command_id: String,
        locale: String,
        record: ProcessRecordRef,
        action_id: String,
        note: String,
    },
    /// Reminds the people an open task waits for. At most once an hour a task.
    RecordRemindRequest {
        locale: String,
        record: ProcessRecordRef,
        user_task_id: String,
    },
    /// Finishes a task of a record. Unlike `UserTaskCompleteRequest` it names no
    /// revision: a comment or an edit made meanwhile must not refuse the answer.
    RecordTaskCompleteRequest {
        command_id: String,
        locale: String,
        instance_id: String,
        user_task_id: String,
        outputs: Value,
    },
    /// The record after a request, or nothing when it did not change
    /// (`if_revision`) or the reader no longer has a ground to see it.
    RecordResponse {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<ProcessRecordView>,
        not_modified: bool,
    },
    /// Turns a finished upload of the caller into a file a `Files` field may
    /// name. Until a value names it, only the caller may use it.
    RecordFileAddRequest {
        upload_id: String,
        name: String,
    },
    RecordFileAddResponse {
        file: ProcessFileRef,
    },
    RecordFileReadRequest {
        target: ProcessRecordTarget,
        file_id: String,
        offset: u64,
    },
    RecordFileReadResponse {
        name: String,
        size: u64,
        #[serde(with = "serde_bytes")]
        bytes: Vec<u8>,
    },
    /// Suggestions for a text field with a lookup.
    RecordLookupRequest {
        addon_id: String,
        form_id: String,
        field_id: String,
        query: String,
    },
    RecordLookupResponse {
        items: Vec<ProcessLookupItem>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_body_tag_and_paged_summary_shape_are_stable() {
        let body =
            crate::message_body::MessageBody::ProcessBody(ProcessPayload::DefinitionListResponse {
                definitions: vec![ProcessDefinitionSummary {
                    definition_id: "d".into(),
                    name: "Decision".into(),
                    description: String::new(),
                    owner_user_id: "u".into(),
                    draft_revision: 2,
                    published_version: Some(1),
                    archived: false,
                    calendar_pin_state: None,
                    activity: Some(ProcessDefinitionActivity {
                        published_at_ms: Some(5),
                        changed_since_publish: true,
                        open_instances: 3,
                    }),
                }],
                total: 1,
                has_more: false,
            });
        let encoded = crate::cbor::encode(&body).unwrap();
        let decoded: crate::message_body::MessageBody = crate::cbor::decode(&encoded).unwrap();
        assert_eq!(decoded, body);
        let golden = serde_json::json!({"ProcessBody":{"DefinitionListResponse":{
            "definitions":[{"definition_id":"d","name":"Decision","description":"",
                "owner_user_id":"u","draft_revision":2,"published_version":1,"archived":false,
                "activity":{"published_at_ms":5,"changed_since_publish":true,"open_instances":3}}],
            "total":1,"has_more":false
        }}});
        assert_eq!(serde_json::to_value(decoded).unwrap(), golden);
    }
}
