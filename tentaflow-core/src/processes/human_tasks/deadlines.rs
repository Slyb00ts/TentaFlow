// ============ File: human_tasks/deadlines.rs - when a task is due, when it is reminded about and when it goes higher ============

use anyhow::{Context, Result};
use serde_json::Value;
use tentaflow_protocol::processes::{
    HolidayPolicy, ProcessCalendarPin, ProcessTaskDue, ProcessTaskDueBasis, ProcessTaskDueUnit,
    ProcessWorkCalendar, WorkWindow,
};

use super::form;
use crate::processes::calendar;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Deadlines {
    pub due_at_ms: Option<i64>,
    pub remind_at_ms: Option<i64>,
    pub escalate_at_ms: Option<i64>,
}

/// Monday to Friday 8-16 without Polish public holidays: what "working time"
/// means in a process that has no calendar of its own.
fn default_calendar() -> ProcessWorkCalendar {
    ProcessWorkCalendar {
        name: "Mon-Fri 8-16".into(),
        weekly_windows: (1..=5)
            .map(|weekday| WorkWindow { weekday, start_minute: 8 * 60, end_minute: 16 * 60 })
            .collect(),
        manual_days_off: Vec::new(),
        holiday_policy: HolidayPolicy::PolandStatutory,
    }
}

/// The calendar a task counts with: the one pinned at publication, the one an
/// unpublished draft carries, or the default one.
pub(crate) fn calendar_of(
    pinned: Option<&ProcessCalendarPin>,
    draft: Option<&ProcessWorkCalendar>,
    process_timezone: Option<&str>,
    org_timezone: &str,
) -> Result<ProcessCalendarPin> {
    if let Some(pin) = pinned {
        return Ok(pin.clone());
    }
    let calendar = draft.cloned().unwrap_or_else(default_calendar);
    calendar::mint_calendar_pin(&calendar, process_timezone.unwrap_or(org_timezone))
}

/// `None` when the date the deadline hangs on is not filled in yet.
///
/// A reminder that would fall before the task even opened is left out: the
/// notice of the new task says the same thing. The step up is counted from the
/// deadline or from now, whichever is later, so a task opened after its own
/// deadline still gives the person their time.
pub(crate) fn plan(
    pin: &ProcessCalendarPin,
    due: &ProcessTaskDue,
    variables: &Value,
    now_ms: i64,
) -> Result<Deadlines> {
    let day = calendar::working_day_seconds(&pin.calendar);
    let days = |count: u32| count.checked_mul(day).context("working time overflow");
    let due_at_ms = match &due.basis {
        ProcessTaskDueBasis::AfterStart { amount, unit } => {
            let seconds = match unit {
                ProcessTaskDueUnit::WorkingDays => days(*amount)?,
                ProcessTaskDueUnit::WorkingHours => {
                    amount.checked_mul(3600).context("working time overflow")?
                }
            };
            calendar::working_due(pin, now_ms, seconds)?
        }
        ProcessTaskDueBasis::BeforeField { field_id, working_days } => {
            let Some(date) = variables.get(field_id).and_then(Value::as_str).and_then(form::date)
            else {
                return Ok(Deadlines::default());
            };
            calendar::close_of_working_day_before(pin, date, *working_days)?
        }
    };
    let remind_at_ms = match due.remind_days_before {
        0 => None,
        before => Some(calendar::working_days_before(pin, due_at_ms, before)?)
            .filter(|at| *at > now_ms),
    };
    let escalate_at_ms = match due.escalate_after_days {
        None => None,
        Some(0) => Some(due_at_ms.max(now_ms)),
        Some(after) => Some(calendar::working_due(pin, due_at_ms.max(now_ms), days(after)?)?),
    };
    Ok(Deadlines { due_at_ms: Some(due_at_ms), remind_at_ms, escalate_at_ms })
}
