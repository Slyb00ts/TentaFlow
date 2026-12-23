// ============ File: project_studio/service/marks.rs - warnings and overruns, each written exactly once ============
//
// A mark belongs to one count of one deadline, so the database itself refuses
// a second one: after a restart, from two loops at once, or when a day off
// moves the deadline later. A report nobody has judged yet is warned about,
// but an overrun is written only once its category is known.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use tentaflow_protocol::project_studio::service::{ServiceState, ServiceTarget, ServiceTimeUnit};

use super::clock::Clock;
use super::store::{self, word, Entry, EntryDetails, Report};

const TARGETS: [ServiceTarget; 3] = [
    ServiceTarget::Reaction,
    ServiceTarget::Workaround,
    ServiceTarget::Repair,
];

/// Brings the marks of a report up to `now_ms` and finds when to look again.
/// The caller saves the report in the same transaction.
pub(super) fn settle_on(
    conn: &Connection,
    clock: &Clock,
    report: &mut Report,
    now_ms: i64,
) -> Result<()> {
    let mut next_check = None;
    for target in TARGETS {
        let (line, done_ms, _) = report.line(target);
        let open = done_ms.is_none() && report.state != ServiceState::Closed;
        // A workaround is offered, not owed: only one that came late is an overrun.
        let watched = open && target != ServiceTarget::Workaround;
        let late = done_ms.map_or(watched && now_ms > line.due_ms, |done| done > line.due_ms);
        if late && report.category.is_some() {
            write_on(conn, clock, report, target, true, now_ms)?;
        } else if watched && now_ms >= line.warn_ms {
            write_on(conn, clock, report, target, false, now_ms)?;
        }
        measure_on(conn, clock, report, target, done_ms.or(report.closed_ms))?;
        if watched {
            let next = if now_ms < line.warn_ms {
                Some(line.warn_ms)
            } else if report.category.is_some() && !late {
                Some(line.due_ms + 1)
            } else {
                None
            };
            next_check = next_check.into_iter().chain(next).min();
        }
    }
    report.next_check_ms = next_check;
    Ok(())
}

fn write_on(
    conn: &Connection,
    clock: &Clock,
    report: &Report,
    target: ServiceTarget,
    overrun: bool,
    now_ms: i64,
) -> Result<()> {
    let (line, _, round) = report.line(target);
    let unit = clock.terms(report.category).unit;
    let kind = if overrun { "overrun" } else { "warning" };
    let written = conn.execute(
        "INSERT INTO service_report_marks(report_id,round,target,kind,category,due_ms,unit,\
             day_minutes,recorded_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9) \
         ON CONFLICT(report_id,round,target,kind) DO NOTHING",
        params![
            report.report_id,
            round,
            word(target),
            kind,
            report.category.map(word),
            line.due_ms,
            word(unit),
            clock.day_minutes(unit),
            now_ms,
        ],
    )?;
    if written == 0 {
        return Ok(());
    }
    let entry = Entry {
        at_ms: if overrun { line.due_ms } else { now_ms },
        kind: kind.into(),
        details: EntryDetails {
            target: Some(target),
            ..EntryDetails::default()
        },
        ..Entry::default()
    };
    store::add_entry_on(conn, report, &entry)
}

/// How late the thing was, or nothing yet while the overrun still grows.
fn measure_on(
    conn: &Connection,
    clock: &Clock,
    report: &Report,
    target: ServiceTarget,
    until_ms: Option<i64>,
) -> Result<()> {
    let (_, _, round) = report.line(target);
    let found: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT mark_id,due_ms,unit FROM service_report_marks \
             WHERE report_id=?1 AND round=?2 AND target=?3 AND kind='overrun'",
            params![report.report_id, round, word(target)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((mark_id, due_ms, unit)) = found else {
        return Ok(());
    };
    // Counted in the unit the overrun was written in, whatever the settings say now.
    let unit: ServiceTimeUnit = serde_json::from_value(serde_json::Value::String(unit))?;
    let late_minutes = until_ms
        .map(|until| clock.minutes_between(unit, due_ms, until))
        .transpose()?;
    conn.execute(
        "UPDATE service_report_marks SET until_ms=?2,late_minutes=?3 WHERE mark_id=?1",
        params![mark_id, until_ms, late_minutes],
    )?;
    Ok(())
}

/// Stops the overruns of a count that is about to be replaced by a new one.
pub(super) fn close_round_on(
    conn: &Connection,
    clock: &Clock,
    report: &Report,
    targets: &[ServiceTarget],
    now_ms: i64,
) -> Result<()> {
    for target in targets {
        let (_, done_ms, _) = report.line(*target);
        measure_on(conn, clock, report, *target, done_ms.or(Some(now_ms)))?;
    }
    Ok(())
}

pub(super) const ALL_TARGETS: &[ServiceTarget] = &TARGETS;
