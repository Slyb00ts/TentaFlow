// ============ File: project_studio/service/steps.rs - what each side may do with a service report ============

use anyhow::Result;
use rusqlite::Connection;
use tentaflow_protocol::project_studio::service::{
    ServiceCategory, ServiceSettings, ServiceSource, ServiceState, ServiceStep, ServiceTarget,
};

use super::clock::Clock;
use super::store::{self, word, Entry, EntryDetails, Report};
use super::{marks, settings, watch, Refusal, Side};
use crate::db::DbPool;

const MAX_DESCRIPTION: usize = 20_000;
const MAX_TEXT: usize = 10_000;
const MAX_NAME: usize = 200;
const TITLE_CHARS: usize = 120;
/// How far back an e-mail or a call may have come.
const OLDEST_ARRIVAL_MS: i64 = 366 * 24 * 60 * 60 * 1000;

pub struct NewReport<'a> {
    pub description: &'a str,
    pub source: ServiceSource,
    pub reporter: &'a str,
    /// Counts only for an e-mail and a call; the rest arrive when they are written.
    pub arrived_ms: Option<i64>,
    pub category: Option<ServiceCategory>,
    pub attachments_json: &'a str,
}

pub struct Move<'a> {
    pub step: ServiceStep,
    pub text: &'a str,
    pub element: &'a str,
    pub category: Option<ServiceCategory>,
    pub attachments_json: &'a str,
}

/// The first sentence of a description, cut at a word when it is long.
fn title_of(description: &str) -> String {
    let line = description
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let end = line
        .char_indices()
        .find(|(at, sign)| {
            // A full stop before a small letter ends an abbreviation.
            let rest = &line[at + sign.len_utf8()..];
            matches!(sign, '.' | '!' | '?')
                && rest.starts_with(char::is_whitespace)
                && !rest.trim_start().starts_with(char::is_lowercase)
        })
        .map_or(line.len(), |(at, _)| at);
    let sentence = line[..end].trim_end_matches(['.', '!', '?']);
    if sentence.chars().count() <= TITLE_CHARS {
        return sentence.to_string();
    }
    let cut: String = sentence.chars().take(TITLE_CHARS).collect();
    let words = cut
        .rsplit_once(' ')
        .map_or(cut.as_str(), |(words, _)| words);
    format!("{words}…")
}

/// When a report came. An e-mail or a call may have come earlier than somebody
/// wrote it down, never later.
pub fn arrival(source: ServiceSource, arrived_ms: Option<i64>, now_ms: i64) -> Result<i64> {
    let told = matches!(source, ServiceSource::Email | ServiceSource::Phone);
    match arrived_ms.filter(|_| told) {
        None => Ok(now_ms),
        Some(at) if (now_ms - OLDEST_ARRIVAL_MS..=now_ms).contains(&at) => Ok(at),
        Some(_) => Err(Refusal::invalid("service_arrival_range").into()),
    }
}

/// Writes a new report down and starts its deadlines.
pub fn create(
    project_id: &str,
    pool: &DbPool,
    timezone: &str,
    new: &NewReport<'_>,
    side: Side,
    author_id: &str,
    now_ms: i64,
) -> Result<Report> {
    if !side.any() {
        return Err(Refusal::denied("service_side_missing").into());
    }
    if new.category.is_some() && !side.customer {
        return Err(Refusal::denied("service_customer_decides").into());
    }
    let description = new.description.trim();
    if description.is_empty() {
        return Err(Refusal::invalid("service_description_missing").into());
    }
    if description.chars().count() > MAX_DESCRIPTION {
        return Err(Refusal::invalid("service_text_long")
            .with("most", MAX_DESCRIPTION.to_string())
            .into());
    }
    let told = matches!(new.source, ServiceSource::Email | ServiceSource::Phone);
    let reporter = if told { new.reporter.trim() } else { "" };
    if reporter.chars().count() > MAX_NAME {
        return Err(Refusal::invalid("service_text_long")
            .with("most", MAX_NAME.to_string())
            .into());
    }
    let arrived_ms = arrival(new.source, new.arrived_ms, now_ms)?;
    watch::expect(project_id)?;
    let report = {
        let conn = pool.write()?;
        let tx = conn.unchecked_transaction()?;
        refuse_copy_on(&tx)?;
        let clock = Clock::new(settings::read_on(&tx)?, timezone)?;
        let mut report = Report {
            report_id: uuid::Uuid::new_v4().to_string(),
            report_no: store::next_number_on(&tx)?,
            title: title_of(description),
            description: description.to_string(),
            source: new.source,
            reporter: reporter.to_string(),
            author_id: author_id.to_string(),
            arrived_ms,
            entered_ms: now_ms,
            category: new.category,
            round: 0,
            repair_round: 0,
            state: ServiceState::New,
            repairer_id: String::new(),
            received_ms: None,
            reacted_ms: None,
            workaround_ms: None,
            finished_ms: None,
            outside: false,
            element: String::new(),
            closed_ms: None,
            deadlines: clock.deadlines(new.category, arrived_ms, None)?,
            next_check_ms: None,
        };
        store::save_on(&tx, &report)?;
        let entry = Entry {
            at_ms: now_ms,
            author_id: author_id.to_string(),
            kind: "created".into(),
            details: EntryDetails {
                category_after: new.category,
                ..EntryDetails::default()
            },
            attachments_json: new.attachments_json.to_string(),
            ..Entry::default()
        };
        store::add_entry_on(&tx, &report, &entry)?;
        marks::settle_on(&tx, &clock, &mut report, now_ms)?;
        store::save_on(&tx, &report)?;
        tx.commit()?;
        report
    };
    watch::refresh_or_log(project_id, pool);
    Ok(report)
}

/// An imported copy only shows what the original knew, until its owner takes
/// the deadlines over: two servers must not write one overrun twice.
fn refuse_copy_on(conn: &Connection) -> Result<()> {
    if settings::is_copy_on(conn)? {
        return Err(Refusal::invalid("service_copy").into());
    }
    Ok(())
}

/// The steps a person may take now, the expected one first.
pub fn allowed(report: &Report, side: Side, me: &str, just_started: bool) -> Vec<ServiceStep> {
    use ServiceStep as S;
    if !side.any() {
        return Vec::new();
    }
    let mut steps = Vec::new();
    if side.customer {
        match report.state {
            ServiceState::Check => steps.extend([S::Accept, S::Reject]),
            ServiceState::Waiting => steps.push(S::Answer),
            _ => {}
        }
        if report.state != ServiceState::Closed {
            steps.push(S::Category);
        }
    }
    if side.contractor {
        match report.state {
            ServiceState::New => steps.extend([S::Start, S::Repair, S::Wait, S::Outside]),
            ServiceState::Repairing => steps.extend([S::Repair, S::Wait, S::Outside]),
            ServiceState::Waiting => steps.extend([S::Repair, S::Outside]),
            _ => {}
        }
        let repairing = !matches!(report.state, ServiceState::Check | ServiceState::Closed);
        if repairing && report.workaround_ms.is_none() {
            steps.push(S::Workaround);
        }
        if report.received_ms.is_none() && report.state != ServiceState::Closed {
            steps.push(S::Receive);
        }
        if repairing && report.reacted_ms.is_some() && report.repairer_id != me {
            steps.push(S::TakeOver);
        }
        if just_started && report.state == ServiceState::Repairing {
            steps.push(S::UndoStart);
        }
        // An answer may also come by phone, to the contractor.
        if report.state == ServiceState::Waiting && !steps.contains(&S::Answer) {
            steps.push(S::Answer);
        }
    }
    if side.customer
        && matches!(
            report.state,
            ServiceState::New | ServiceState::Repairing | ServiceState::Waiting
        )
    {
        steps.push(S::Withdraw);
    }
    steps.push(S::Comment);
    steps
}

/// Whether the report waits for this person's side.
pub fn my_turn(report: &Report, side: Side) -> bool {
    match report.state {
        ServiceState::Closed => false,
        ServiceState::New | ServiceState::Repairing => {
            side.contractor || (side.customer && report.category.is_none())
        }
        ServiceState::Waiting | ServiceState::Check => side.customer,
    }
}

/// Why a step is refused: it is the other side's, or the report has moved on.
fn refusal_of(step: ServiceStep, side: Side) -> Refusal {
    use ServiceStep as S;
    match step {
        S::Category => {
            if side.customer {
                Refusal::invalid("service_step_passed")
            } else {
                Refusal::denied("service_customer_decides")
            }
        }
        S::Accept | S::Reject | S::Withdraw if !side.customer => {
            Refusal::denied("service_customer_only")
        }
        S::Comment | S::Answer if !side.any() => Refusal::denied("service_side_missing"),
        S::Receive
        | S::Start
        | S::UndoStart
        | S::TakeOver
        | S::Workaround
        | S::Repair
        | S::Wait
        | S::Outside
            if !side.contractor =>
        {
            Refusal::denied("service_contractor_only")
        }
        _ => Refusal::invalid("service_step_passed"),
    }
}

/// What has to be written for a step to mean something to the other side.
fn needed(report: &Report, step: &Move<'_>) -> Option<&'static str> {
    use ServiceStep as S;
    let silent = step.text.trim().is_empty();
    match step.step {
        S::Workaround if silent => Some("service_workaround_text"),
        S::Repair if silent => Some("service_repair_text"),
        S::Wait if silent => Some("service_wait_text"),
        S::Reject if silent => Some("service_reject_text"),
        S::Withdraw if silent => Some("service_withdraw_text"),
        S::Comment if silent => Some("service_comment_text"),
        S::Category if silent && report.category.is_some() => Some("service_category_reason"),
        S::Outside if step.element.trim().is_empty() => Some("service_element_missing"),
        _ => None,
    }
}

/// Takes one step with a report, in one transaction with everything it causes.
#[allow(clippy::too_many_arguments)]
pub fn take(
    project_id: &str,
    pool: &DbPool,
    timezone: &str,
    report_id: &str,
    step: &Move<'_>,
    side: Side,
    me: &str,
    now_ms: i64,
) -> Result<Report> {
    let length = step.text.chars().count().max(step.element.chars().count());
    if length > MAX_TEXT {
        return Err(Refusal::invalid("service_text_long")
            .with("most", MAX_TEXT.to_string())
            .into());
    }
    watch::expect(project_id)?;
    let report = {
        let conn = pool.write()?;
        let tx = conn.unchecked_transaction()?;
        let mut report = store::read_on(&tx, report_id)?;
        let just_started = store::just_started_on(&tx, report_id)?;
        if !allowed(&report, side, me, just_started).contains(&step.step) {
            return Err(refusal_of(step.step, side).into());
        }
        refuse_copy_on(&tx)?;
        if let Some(code) = needed(&report, step) {
            return Err(Refusal::invalid(code).into());
        }
        let clock = Clock::new(settings::read_on(&tx)?, timezone)?;
        // What has run out until now is recorded before the step can change it.
        marks::settle_on(&tx, &clock, &mut report, now_ms)?;
        match step.step {
            ServiceStep::Category => {
                let category = step
                    .category
                    .filter(|category| report.category != Some(*category))
                    .ok_or_else(|| Refusal::invalid("service_category_same"))?;
                judge_on(&tx, &clock, &mut report, category, step, me, now_ms)?;
            }
            // A report is not closed before it is known how serious it was.
            ServiceStep::Accept if report.category.is_none() => {
                let category = step
                    .category
                    .ok_or_else(|| Refusal::invalid("service_category_first"))?;
                let silent = Move {
                    text: "",
                    attachments_json: "",
                    ..*step
                };
                judge_on(&tx, &clock, &mut report, category, &silent, me, now_ms)?;
                move_on(&tx, &clock, &mut report, step, me, now_ms)?;
            }
            _ => move_on(&tx, &clock, &mut report, step, me, now_ms)?,
        }
        marks::settle_on(&tx, &clock, &mut report, now_ms)?;
        store::save_on(&tx, &report)?;
        tx.commit()?;
        report
    };
    watch::refresh_or_log(project_id, pool);
    Ok(report)
}

/// Gives the report a category: every deadline is counted again from the start.
fn judge_on(
    conn: &Connection,
    clock: &Clock,
    report: &mut Report,
    category: ServiceCategory,
    step: &Move<'_>,
    me: &str,
    now_ms: i64,
) -> Result<()> {
    marks::close_round_on(conn, clock, report, marks::ALL_TARGETS, now_ms)?;
    let mut details = EntryDetails {
        category_before: report.category,
        category_after: Some(category),
        repair_due_before_ms: Some(report.deadlines.repair.due_ms),
        ..EntryDetails::default()
    };
    report.category = Some(category);
    report.round += 1;
    report.repair_round += 1;
    report.deadlines = clock.deadlines(report.category, report.arrived_ms, report.workaround_ms)?;
    details.repair_due_after_ms = Some(report.deadlines.repair.due_ms);
    store::add_entry_on(
        conn,
        report,
        &entry_of(step, ServiceStep::Category, details, me, now_ms),
    )
}

fn entry_of(
    step: &Move<'_>,
    kind: ServiceStep,
    details: EntryDetails,
    me: &str,
    now_ms: i64,
) -> Entry {
    let element = step.element.trim();
    let text = step.text.trim();
    Entry {
        at_ms: now_ms,
        author_id: me.to_string(),
        kind: word(kind),
        // The history keeps what was blamed, also after the customer disagreed.
        text: match (kind, text.is_empty()) {
            (ServiceStep::Outside, true) => element.to_string(),
            (ServiceStep::Outside, false) => format!("{element}\n{text}"),
            _ => text.to_string(),
        },
        details,
        attachments_json: step.attachments_json.to_string(),
        ..Entry::default()
    }
}

fn move_on(
    conn: &Connection,
    clock: &Clock,
    report: &mut Report,
    step: &Move<'_>,
    me: &str,
    now_ms: i64,
) -> Result<()> {
    use ServiceStep as S;
    let mut details = EntryDetails::default();
    if matches!(step.step, S::Start | S::Workaround | S::Repair | S::Outside)
        && report.reacted_ms.is_none()
    {
        // Whoever already has a workaround or a repair has begun to repair.
        report.reacted_ms = Some(now_ms);
        report.repairer_id = me.to_string();
    }
    match step.step {
        S::Receive => report.received_ms = Some(now_ms),
        S::Start => report.state = ServiceState::Repairing,
        S::UndoStart => {
            report.reacted_ms = None;
            report.repairer_id.clear();
            report.state = ServiceState::New;
        }
        S::TakeOver => report.repairer_id = me.to_string(),
        S::Workaround => {
            if report.state == ServiceState::New {
                report.state = ServiceState::Repairing;
            }
            report.workaround_ms = Some(now_ms);
            let before = report.deadlines.repair.due_ms;
            let deadlines =
                clock.deadlines(report.category, report.arrived_ms, report.workaround_ms)?;
            if deadlines.repair.due_ms != before {
                marks::close_round_on(conn, clock, report, &[ServiceTarget::Repair], now_ms)?;
                report.repair_round += 1;
                details.repair_due_before_ms = Some(before);
                details.repair_due_after_ms = Some(deadlines.repair.due_ms);
            }
            report.deadlines = deadlines;
        }
        S::Repair | S::Outside => {
            report.finished_ms = Some(now_ms);
            report.outside = step.step == S::Outside;
            report.element = if report.outside {
                step.element.trim().to_string()
            } else {
                String::new()
            };
            report.state = ServiceState::Check;
        }
        S::Wait => report.state = ServiceState::Waiting,
        S::Answer => {
            report.state = if report.reacted_ms.is_some() {
                ServiceState::Repairing
            } else {
                ServiceState::New
            };
        }
        // What does not work was never repaired: the time runs on from the start.
        S::Reject => {
            report.finished_ms = None;
            report.outside = false;
            report.element.clear();
            report.state = ServiceState::Repairing;
        }
        S::Accept | S::Withdraw => {
            report.closed_ms = Some(now_ms);
            report.state = ServiceState::Closed;
        }
        S::Category | S::Comment => {}
    }
    store::add_entry_on(
        conn,
        report,
        &entry_of(step, step.step, details, me, now_ms),
    )
}

/// Saves the settings and counts the deadlines of the open reports again. What
/// was recorded stays; every report whose repair moved says so in its history.
pub fn save_settings(
    project_id: &str,
    pool: &DbPool,
    timezone: &str,
    wanted: ServiceSettings,
    owner_id: &str,
    now_ms: i64,
) -> Result<u32> {
    let after = settings::checked(wanted)?;
    let clock = Clock::new(after.clone(), timezone)?;
    watch::expect(project_id)?;
    let recounted = {
        let conn = pool.write()?;
        let tx = conn.unchecked_transaction()?;
        refuse_copy_on(&tx)?;
        let before = settings::read_on(&tx)?;
        if before == after {
            return Ok(0);
        }
        settings::write_on(&tx, &before, &after, owner_id, now_ms)?;
        let clock_before = Clock::new(before, timezone)?;
        let mut recounted = 0;
        for mut report in store::open_on(&tx)? {
            marks::settle_on(&tx, &clock_before, &mut report, now_ms)?;
            let deadlines =
                clock.deadlines(report.category, report.arrived_ms, report.workaround_ms)?;
            if deadlines == report.deadlines {
                store::save_on(&tx, &report)?;
                continue;
            }
            let entry = Entry {
                at_ms: now_ms,
                kind: "recounted".into(),
                details: EntryDetails {
                    repair_due_before_ms: Some(report.deadlines.repair.due_ms),
                    repair_due_after_ms: Some(deadlines.repair.due_ms),
                    ..EntryDetails::default()
                },
                ..Entry::default()
            };
            report.deadlines = deadlines;
            store::add_entry_on(&tx, &report, &entry)?;
            marks::settle_on(&tx, &clock, &mut report, now_ms)?;
            store::save_on(&tx, &report)?;
            recounted += 1;
        }
        tx.commit()?;
        recounted
    };
    watch::refresh_or_log(project_id, pool);
    Ok(recounted)
}
