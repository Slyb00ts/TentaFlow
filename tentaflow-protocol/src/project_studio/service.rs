// ============ File: project_studio/service.rs - service reports of a project: what does not work, its deadlines and its history ============

use serde::{Deserialize, Serialize};

use super::AttachmentWire;
use crate::processes::ProcessWorkCalendar;

/// How serious the fault is. Only the customer decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceCategory {
    Critical,
    Serious,
    Low,
}

/// What the amounts of a category are counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTimeUnit {
    WorkingHours,
    WorkingDays,
    CalendarDays,
}

/// How the contractor learned about the fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceSource {
    Program,
    Own,
    Email,
    Phone,
}

/// Whose move it is: `New` and `Repairing` are with the contractor, `Waiting`
/// and `Check` with the customer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    New,
    Repairing,
    Waiting,
    Check,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceStep {
    /// The contractor confirms having received the report; moves no deadline.
    Receive,
    Start,
    UndoStart,
    TakeOver,
    Workaround,
    Repair,
    /// The contractor needs something done by the customer.
    Wait,
    /// The cause lies outside the program.
    Outside,
    Answer,
    Category,
    Accept,
    Reject,
    /// The customer closes a report that was a mistake.
    Withdraw,
    Comment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTarget {
    Reaction,
    Workaround,
    Repair,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceTerms {
    pub unit: ServiceTimeUnit,
    pub reaction: u32,
    pub repair: u32,
    pub workaround: u32,
    /// How long a workaround may stand in for the repair.
    pub workaround_lasts: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceSettings {
    pub critical: ServiceTerms,
    pub serious: ServiceTerms,
    pub low: ServiceTerms,
    pub calendar: ProcessWorkCalendar,
}

/// The deadline that runs now. Minutes are of the time the category counts in:
/// working time, or any time for calendar days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceClockWire {
    pub target: ServiceTarget,
    pub due_ms: i64,
    /// Negative once the deadline has passed.
    pub left_minutes: i64,
    pub total_minutes: i64,
    pub day_minutes: u32,
    pub unit: ServiceTimeUnit,
    /// A weekend or a day off lies between now and the deadline.
    pub over_days_off: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceReportInfo {
    pub report_id: String,
    pub report_no: u32,
    pub title: String,
    pub category: Option<ServiceCategory>,
    pub state: ServiceState,
    pub source: ServiceSource,
    /// Who told about it: the person named at an e-mail or a call, else the author.
    pub reporter: String,
    pub repairer: String,
    pub arrived_ms: i64,
    pub counted_from_ms: i64,
    pub finished_ms: Option<i64>,
    /// Finished with the cause outside the program, not with a repair.
    pub outside: bool,
    pub closed_ms: Option<i64>,
    pub clock: Option<ServiceClockWire>,
    pub overruns: u32,
    pub last_note: String,
    pub last_note_by: String,
    pub last_note_ms: i64,
    pub my_turn: bool,
    /// The steps this person may take now, the expected one first.
    pub steps: Vec<ServiceStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceEntryWire {
    pub entry_id: i64,
    pub at_ms: i64,
    /// Empty when the program wrote the entry.
    pub author: String,
    pub kind: String,
    pub text: String,
    pub attachments: Vec<AttachmentWire>,
    pub category_before: Option<ServiceCategory>,
    pub category_after: Option<ServiceCategory>,
    pub repair_due_before_ms: Option<i64>,
    pub repair_due_after_ms: Option<i64>,
    pub target: Option<ServiceTarget>,
}

/// One recorded overrun; it stays when the category or the calendar changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceOverrunWire {
    pub target: ServiceTarget,
    pub category: ServiceCategory,
    pub due_ms: i64,
    /// `None` while it still grows.
    pub until_ms: Option<i64>,
    pub late_minutes: i64,
    pub day_minutes: u32,
    pub unit: ServiceTimeUnit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceReportDetail {
    pub info: ServiceReportInfo,
    pub description: String,
    pub received_ms: Option<i64>,
    pub reacted_ms: Option<i64>,
    pub workaround_ms: Option<i64>,
    pub reaction_due_ms: i64,
    pub workaround_due_ms: i64,
    pub repair_due_ms: i64,
    /// Set when a workaround has moved the deadline of the repair.
    pub repair_due_before_workaround_ms: Option<i64>,
    /// What causes the fault, when it lies outside the program.
    pub element: String,
    /// Working time the report has spent with the contractor.
    pub contractor_minutes: i64,
    pub day_minutes: u32,
    pub entries: Vec<ServiceEntryWire>,
    pub overruns: Vec<ServiceOverrunWire>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceSettingsChange {
    pub at_ms: i64,
    pub author: String,
    pub before: ServiceSettings,
    pub after: ServiceSettings,
}

/// Service requests of a project, kept apart from the pinned parent payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProjectServicePayload {
    ReportsListRequest {
        project_id: String,
        closed: bool,
        search: String,
        limit: u32,
        offset: u32,
    },
    ReportsListResponse {
        /// The most urgent first; closed ones the latest first.
        reports: Vec<ServiceReportInfo>,
        total: u32,
        open: u32,
        closed: u32,
        late: u32,
        ends_today: u32,
        my_turn: u32,
        calendar: ProcessWorkCalendar,
        /// Days without work in the next two weeks that are working days otherwise.
        days_off: Vec<String>,
        customer: bool,
        contractor: bool,
        owner: bool,
        can_report: bool,
        /// Somebody in the project may decide the categories.
        has_customer: bool,
        /// This is an imported copy: the original watches the deadlines.
        copy: bool,
        now_ms: i64,
    },
    ReportGetRequest {
        project_id: String,
        report_id: String,
    },
    ReportGetResponse {
        report: ServiceReportDetail,
        now_ms: i64,
    },
    ReportCreateRequest {
        project_id: String,
        description: String,
        source: ServiceSource,
        reporter: String,
        /// Where the person who wrote or called gets the confirmation.
        #[serde(default)]
        reporter_email: String,
        /// When the e-mail or the call came; now when absent.
        arrived_ms: Option<i64>,
        category: Option<ServiceCategory>,
        attachments_json: String,
    },
    ReportCreateResponse {
        report_id: String,
        report_no: u32,
        counted_from_ms: i64,
    },
    ReportStepRequest {
        project_id: String,
        report_id: String,
        step: ServiceStep,
        text: String,
        element: String,
        category: Option<ServiceCategory>,
        attachments_json: String,
    },
    ReportStepResponse {
        report: ServiceReportDetail,
        now_ms: i64,
    },
    /// From when the time of a report would count, before it is saved.
    StartPreviewRequest {
        project_id: String,
        arrived_ms: Option<i64>,
    },
    StartPreviewResponse {
        arrived_ms: i64,
        counted_from_ms: i64,
    },
    SettingsGetRequest {
        project_id: String,
    },
    SettingsGetResponse {
        settings: ServiceSettings,
        changes: Vec<ServiceSettingsChange>,
        open: u32,
        can_change: bool,
    },
    SettingsSaveRequest {
        project_id: String,
        settings: ServiceSettings,
    },
    SettingsSaveResponse {
        recounted: u32,
    },
    /// Makes an imported copy watch the deadlines from now on.
    WatchTakeRequest {
        project_id: String,
    },
    WatchTakeResult {
        ok: bool,
    },
    /// All reports with their moments, deadlines and overruns, a page at a
    /// time in the order of their numbers; `entries` stay empty.
    ReportsExportRequest {
        project_id: String,
        offset: u32,
    },
    ReportsExportResponse {
        reports: Vec<ServiceReportDetail>,
        total: u32,
        now_ms: i64,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::ProjectStudioPayload;
    use super::*;
    use crate::message_body::MessageBody;

    /// The dashboard builds a step from these names and words.
    #[test]
    fn a_step_keeps_its_names_on_the_wire() {
        let step = ProjectServicePayload::ReportStepRequest {
            project_id: "p1".into(),
            report_id: "r1".into(),
            step: ServiceStep::TakeOver,
            text: String::new(),
            element: String::new(),
            category: Some(ServiceCategory::Critical),
            attachments_json: "[]".into(),
        };
        let body = MessageBody::ProjectStudioBody(ProjectStudioPayload::Service(step));
        let expected = json!({"ProjectStudioBody": {"Service": {"ReportStepRequest": {
            "project_id": "p1",
            "report_id": "r1",
            "step": "take_over",
            "text": "",
            "element": "",
            "category": "critical",
            "attachments_json": "[]",
        }}}});
        assert_eq!(serde_json::to_value(&body).unwrap(), expected);

        let bytes = crate::cbor::encode(&expected).unwrap();
        let read: MessageBody = crate::cbor::decode(&bytes).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), expected);
    }

    /// Every screen of the reports reads its deadline from this.
    #[test]
    fn a_running_deadline_keeps_its_names_on_the_wire() {
        let clock = ServiceClockWire {
            target: ServiceTarget::Repair,
            due_ms: 2_000,
            left_minutes: -30,
            total_minutes: 2_880,
            day_minutes: 480,
            unit: ServiceTimeUnit::WorkingHours,
            over_days_off: true,
        };
        let expected = json!({
            "target": "repair",
            "due_ms": 2_000,
            "left_minutes": -30,
            "total_minutes": 2_880,
            "day_minutes": 480,
            "unit": "working_hours",
            "over_days_off": true,
        });
        assert_eq!(serde_json::to_value(clock).unwrap(), expected);
    }
}
