// ============ File: project_studio/service/store.rs - rows of the service reports in project.db ============

use anyhow::Result;
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tentaflow_protocol::project_studio::service::{
    ServiceCategory, ServiceSource, ServiceState, ServiceTarget, ServiceTimeUnit,
};

use super::clock::{Deadline, Deadlines};
use super::{Refusal, Side};
use crate::db::DbPool;

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub report_id: String,
    pub report_no: u32,
    pub title: String,
    pub description: String,
    pub source: ServiceSource,
    /// The person named at an e-mail or a call; empty for the author's own report.
    pub reporter: String,
    pub author_id: String,
    pub arrived_ms: i64,
    pub entered_ms: i64,
    pub category: Option<ServiceCategory>,
    /// Grows with every decision about the category: deadlines are counted
    /// again from the start, and what was recorded before stays.
    pub round: u32,
    /// Like `round`, and also grows when a workaround moves the repair.
    pub repair_round: u32,
    pub state: ServiceState,
    pub repairer_id: String,
    pub received_ms: Option<i64>,
    pub reacted_ms: Option<i64>,
    pub workaround_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub outside: bool,
    pub element: String,
    pub closed_ms: Option<i64>,
    pub deadlines: Deadlines,
    /// When the next warning or overrun is to be written.
    pub next_check_ms: Option<i64>,
}

impl Report {
    /// The deadline of a target, when it was met, and which count it belongs to.
    pub fn line(&self, target: ServiceTarget) -> (Deadline, Option<i64>, u32) {
        let deadlines = &self.deadlines;
        match target {
            ServiceTarget::Reaction => (deadlines.reaction, self.reacted_ms, self.round),
            ServiceTarget::Repair => (deadlines.repair, self.finished_ms, self.repair_round),
            ServiceTarget::Workaround => {
                let due_ms = deadlines.workaround_due_ms;
                let line = Deadline {
                    from_ms: deadlines.counted_from_ms,
                    warn_ms: due_ms,
                    due_ms,
                };
                (line, self.workaround_ms, self.round)
            }
        }
    }

    /// The deadline that runs now; none once the repair was handed over.
    pub fn running(&self) -> Option<ServiceTarget> {
        if self.finished_ms.is_some() || self.state == ServiceState::Closed {
            None
        } else if self.reacted_ms.is_none() {
            Some(ServiceTarget::Reaction)
        } else {
            Some(ServiceTarget::Repair)
        }
    }
}

/// A line of the conversation and of the history of a report.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub entry_id: i64,
    pub at_ms: i64,
    /// Empty when the program wrote it.
    pub author_id: String,
    pub kind: String,
    pub state: String,
    pub text: String,
    pub details: EntryDetails,
    pub attachments_json: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EntryDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_before: Option<ServiceCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category_after: Option<ServiceCategory>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair_due_before_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair_due_after_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<ServiceTarget>,
}

/// The entries that move a report from one side to the other. The rest are
/// words, decisions about the category and what the program wrote by itself.
const MOVES: [&str; 12] = [
    "created",
    "start",
    "undo_start",
    "take_over",
    "workaround",
    "repair",
    "wait",
    "outside",
    "answer",
    "accept",
    "reject",
    "withdraw",
];

/// The last move of the report `id` names, as a subquery.
fn last_move(id: &str) -> String {
    format!(
        "(SELECT e.kind FROM service_report_entries e WHERE e.report_id={id} \
          AND e.kind IN ('{}') ORDER BY e.entry_id DESC LIMIT 1)",
        MOVES.join("','")
    )
}

/// The name of a value on the wire, which is also how it is stored.
pub(super) fn word<T: Serialize>(value: T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(word)) => word,
        _ => String::new(),
    }
}

fn read_word<T: DeserializeOwned>(raw: String) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(raw))
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error)))
}

fn word_of<T: DeserializeOwned>(row: &Row<'_>, column: &str) -> rusqlite::Result<T> {
    read_word(row.get(column)?)
}

fn read_report(row: &Row<'_>) -> rusqlite::Result<Report> {
    let counted_from_ms = row.get("counted_from_ms")?;
    Ok(Report {
        report_id: row.get("report_id")?,
        report_no: row.get("report_no")?,
        title: row.get("title")?,
        description: row.get("description")?,
        source: word_of(row, "source")?,
        reporter: row.get("reporter")?,
        author_id: row.get("author_id")?,
        arrived_ms: row.get("arrived_ms")?,
        entered_ms: row.get("entered_ms")?,
        category: row
            .get::<_, Option<String>>("category")?
            .map(read_word)
            .transpose()?,
        round: row.get("round")?,
        repair_round: row.get("repair_round")?,
        state: word_of(row, "state")?,
        repairer_id: row.get("repairer_id")?,
        received_ms: row.get("received_ms")?,
        reacted_ms: row.get("reacted_ms")?,
        workaround_ms: row.get("workaround_ms")?,
        finished_ms: row.get("finished_ms")?,
        outside: row.get("outside")?,
        element: row.get("element")?,
        closed_ms: row.get("closed_ms")?,
        deadlines: Deadlines {
            counted_from_ms,
            reaction: Deadline {
                from_ms: counted_from_ms,
                warn_ms: row.get("reaction_warn_ms")?,
                due_ms: row.get("reaction_due_ms")?,
            },
            workaround_due_ms: row.get("workaround_due_ms")?,
            repair: Deadline {
                from_ms: row.get("repair_from_ms")?,
                warn_ms: row.get("repair_warn_ms")?,
                due_ms: row.get("repair_due_ms")?,
            },
            repair_due_before_workaround_ms: row.get("repair_due_before_workaround_ms")?,
        },
        next_check_ms: row.get("next_check_ms")?,
    })
}

pub fn read_on(conn: &Connection, report_id: &str) -> Result<Report> {
    conn.query_row(
        "SELECT * FROM service_reports WHERE report_id=?1",
        [report_id],
        read_report,
    )
    .optional()?
    .ok_or_else(|| Refusal::invalid("service_report_missing").into())
}

/// Writes the report as it is now, the first time or again.
pub(super) fn save_on(conn: &Connection, report: &Report) -> Result<()> {
    let deadlines = &report.deadlines;
    conn.execute(
        "INSERT INTO service_reports(report_id,report_no,title,description,source,reporter,\
             author_id,arrived_ms,entered_ms,counted_from_ms,category,round,repair_round,state,\
             repairer_id,received_ms,reacted_ms,workaround_ms,finished_ms,outside,element,\
             closed_ms,reaction_warn_ms,reaction_due_ms,workaround_due_ms,repair_from_ms,\
             repair_warn_ms,repair_due_ms,repair_due_before_workaround_ms,next_check_ms) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,\
             ?23,?24,?25,?26,?27,?28,?29,?30) \
         ON CONFLICT(report_id) DO UPDATE SET counted_from_ms=excluded.counted_from_ms,\
             category=excluded.category,round=excluded.round,repair_round=excluded.repair_round,\
             state=excluded.state,repairer_id=excluded.repairer_id,\
             received_ms=excluded.received_ms,reacted_ms=excluded.reacted_ms,\
             workaround_ms=excluded.workaround_ms,finished_ms=excluded.finished_ms,\
             outside=excluded.outside,element=excluded.element,closed_ms=excluded.closed_ms,\
             reaction_warn_ms=excluded.reaction_warn_ms,reaction_due_ms=excluded.reaction_due_ms,\
             workaround_due_ms=excluded.workaround_due_ms,repair_from_ms=excluded.repair_from_ms,\
             repair_warn_ms=excluded.repair_warn_ms,repair_due_ms=excluded.repair_due_ms,\
             repair_due_before_workaround_ms=excluded.repair_due_before_workaround_ms,\
             next_check_ms=excluded.next_check_ms",
        params![
            report.report_id,
            report.report_no,
            report.title,
            report.description,
            word(report.source),
            report.reporter,
            report.author_id,
            report.arrived_ms,
            report.entered_ms,
            deadlines.counted_from_ms,
            report.category.map(word),
            report.round,
            report.repair_round,
            word(report.state),
            report.repairer_id,
            report.received_ms,
            report.reacted_ms,
            report.workaround_ms,
            report.finished_ms,
            report.outside,
            report.element,
            report.closed_ms,
            deadlines.reaction.warn_ms,
            deadlines.reaction.due_ms,
            deadlines.workaround_due_ms,
            deadlines.repair.from_ms,
            deadlines.repair.warn_ms,
            deadlines.repair.due_ms,
            deadlines.repair_due_before_workaround_ms,
            report.next_check_ms,
        ],
    )?;
    Ok(())
}

pub(super) fn next_number_on(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(report_no),0)+1 FROM service_reports",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn add_entry_on(conn: &Connection, report: &Report, entry: &Entry) -> Result<()> {
    conn.execute(
        "INSERT INTO service_report_entries(report_id,at_ms,author_id,kind,state,text,\
             details_json,attachments_json) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            report.report_id,
            entry.at_ms,
            entry.author_id,
            entry.kind,
            word(report.state),
            entry.text,
            serde_json::to_string(&entry.details)?,
            if entry.attachments_json.is_empty() {
                "[]"
            } else {
                entry.attachments_json.as_str()
            },
        ],
    )?;
    Ok(())
}

pub fn entries_on(conn: &Connection, report_id: &str) -> Result<Vec<Entry>> {
    let mut stmt = conn.prepare(
        "SELECT entry_id,at_ms,author_id,kind,state,text,details_json,attachments_json \
         FROM service_report_entries WHERE report_id=?1 ORDER BY entry_id",
    )?;
    let rows = stmt.query_map([report_id], |row| {
        Ok((
            Entry {
                entry_id: row.get(0)?,
                at_ms: row.get(1)?,
                author_id: row.get(2)?,
                kind: row.get(3)?,
                state: row.get(4)?,
                text: row.get(5)?,
                details: EntryDetails::default(),
                attachments_json: row.get(7)?,
            },
            row.get::<_, String>(6)?,
        ))
    })?;
    rows.map(|row| {
        let (entry, details) = row?;
        Ok(Entry {
            details: serde_json::from_str(&details)?,
            ..entry
        })
    })
    .collect()
}

/// Whether nothing has happened to the report since its repair was started, so
/// that a mistaken start may still be taken back.
pub fn just_started_on(conn: &Connection, report_id: &str) -> Result<bool> {
    let last: Option<String> =
        conn.query_row(&format!("SELECT {}", last_move("?1")), [report_id], |row| {
            row.get(0)
        })?;
    Ok(last.as_deref() == Some("start"))
}

/// When the report was with the contractor, as pairs of from and until.
pub fn contractor_spells(report: &Report, entries: &[Entry], now_ms: i64) -> Vec<(i64, i64)> {
    let theirs = [word(ServiceState::New), word(ServiceState::Repairing)];
    let end = report.closed_ms.unwrap_or(now_ms);
    let mut spells = Vec::new();
    let mut since = None;
    for entry in entries
        .iter()
        .filter(|entry| MOVES.contains(&entry.kind.as_str()))
    {
        match (since, theirs.contains(&entry.state)) {
            (None, true) => {
                since = Some(if entry.kind == "created" {
                    report.arrived_ms
                } else {
                    entry.at_ms
                });
            }
            (Some(from), false) => {
                spells.push((from, entry.at_ms));
                since = None;
            }
            _ => {}
        }
    }
    if let Some(from) = since {
        spells.push((from, end));
    }
    spells
}

/// One recorded warning or overrun.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub mark_id: i64,
    pub report_id: String,
    pub target: ServiceTarget,
    pub overrun: bool,
    pub category: Option<ServiceCategory>,
    pub due_ms: i64,
    pub until_ms: Option<i64>,
    pub late_minutes: i64,
    pub day_minutes: u32,
    pub unit: ServiceTimeUnit,
}

fn read_mark(row: &Row<'_>) -> rusqlite::Result<Mark> {
    Ok(Mark {
        mark_id: row.get("mark_id")?,
        report_id: row.get("report_id")?,
        target: word_of(row, "target")?,
        overrun: row.get::<_, String>("kind")? == "overrun",
        category: row
            .get::<_, Option<String>>("category")?
            .map(read_word)
            .transpose()?,
        due_ms: row.get("due_ms")?,
        until_ms: row.get("until_ms")?,
        late_minutes: row.get::<_, Option<i64>>("late_minutes")?.unwrap_or(0),
        day_minutes: row.get("day_minutes")?,
        unit: word_of(row, "unit")?,
    })
}

pub fn overruns_on(conn: &Connection, report_id: &str) -> Result<Vec<Mark>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM service_report_marks WHERE report_id=?1 AND kind='overrun' ORDER BY mark_id",
    )?;
    let rows = stmt.query_map([report_id], read_mark)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A warning that says nothing new: of a deadline somebody was already warned
/// about, or of one that has passed before anybody could be told.
const OLD_NEWS: &str = "UPDATE service_report_marks AS mark SET announced=1 \
     WHERE announced=0 AND kind='warning' AND EXISTS (\
         SELECT 1 FROM service_report_marks AS other \
         WHERE other.report_id=mark.report_id AND other.target=mark.target AND (\
             other.kind='warning' AND other.due_ms=mark.due_ms AND other.mark_id<mark.mark_id \
             OR other.kind='overrun' AND other.mark_id>mark.mark_id))";

/// The marks nobody was told about yet and should be.
pub(super) fn unannounced(pool: &DbPool) -> Result<Vec<Mark>> {
    let conn = pool.write()?;
    conn.execute(OLD_NEWS, [])?;
    let mut stmt = conn.prepare(
        "SELECT * FROM service_report_marks WHERE announced=0 ORDER BY mark_id LIMIT 200",
    )?;
    let rows = stmt.query_map([], read_mark)?;
    let marks = rows.collect::<rusqlite::Result<_>>()?;
    Ok(marks)
}

pub(super) fn set_announced(pool: &DbPool, mark_id: i64) -> Result<()> {
    pool.write()?.execute(
        "UPDATE service_report_marks SET announced=1 WHERE mark_id=?1",
        [mark_id],
    )?;
    Ok(())
}

/// What a list shows of a report besides the report itself.
pub struct Listed {
    pub report: Report,
    pub overruns: u32,
    pub just_started: bool,
    pub last_note: String,
    pub last_note_by: String,
    pub last_note_ms: i64,
}

pub struct Counts {
    pub open: u32,
    pub closed: u32,
    pub late: u32,
    pub ends_today: u32,
}

const RUNNING_DUE: &str =
    "CASE WHEN reacted_ms IS NULL THEN reaction_due_ms ELSE repair_due_ms END";

/// How many reports there are; `midnight_ms` ends today.
pub fn counts_on(conn: &Connection, now_ms: i64, midnight_ms: i64) -> Result<Counts> {
    Ok(conn.query_row(
        &format!(
            "SELECT COALESCE(SUM(state<>'closed'),0),COALESCE(SUM(state='closed'),0),\
                 COALESCE(SUM(state<>'closed' AND finished_ms IS NULL AND {RUNNING_DUE}<?1),0),\
                 COALESCE(SUM(state<>'closed' AND finished_ms IS NULL AND {RUNNING_DUE}>=?1 \
                     AND {RUNNING_DUE}<?2),0) FROM service_reports"
        ),
        params![now_ms, midnight_ms],
        |row| {
            Ok(Counts {
                open: row.get(0)?,
                closed: row.get(1)?,
                late: row.get(2)?,
                ends_today: row.get(3)?,
            })
        },
    )?)
}

/// How many reports wait for this side; the same rule as `steps::my_turn`.
pub fn turns_on(conn: &Connection, side: Side) -> Result<u32> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM service_reports WHERE state<>'closed' AND (\
             (?1 AND (state IN ('waiting','check') OR category IS NULL)) \
             OR (?2 AND state IN ('new','repairing')))",
        params![side.customer, side.contractor],
        |row| row.get(0),
    )?)
}

/// All reports in the order of their numbers, and how many there are.
pub fn page_on(conn: &Connection, limit: u32, offset: u32) -> Result<(Vec<Report>, u32)> {
    let total = conn.query_row("SELECT COUNT(*) FROM service_reports", [], |row| row.get(0))?;
    let mut stmt =
        conn.prepare("SELECT * FROM service_reports ORDER BY report_no LIMIT ?1 OFFSET ?2")?;
    let rows = stmt.query_map([limit, offset], read_report)?;
    Ok((rows.collect::<rusqlite::Result<_>>()?, total))
}

/// Open reports with the nearest deadline first and the repaired ones last;
/// closed ones from the latest. The number is how many match in all.
pub fn list_on(
    conn: &Connection,
    closed: bool,
    search: &str,
    limit: u32,
    offset: u32,
) -> Result<(Vec<Listed>, u32)> {
    let search = search.trim();
    let pattern = format!(
        "%{}%",
        crate::project_studio::repository::escape_like(search)
    );
    let wanted = "(r.state='closed')=?1 AND (?2='' OR r.description LIKE ?3 ESCAPE '\\' \
                  OR r.reporter LIKE ?3 ESCAPE '\\' OR CAST(r.report_no AS TEXT)=?2)";
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM service_reports r WHERE {wanted}"),
        params![closed, search, pattern],
        |row| row.get(0),
    )?;
    let order = if closed {
        "closed_ms DESC".to_string()
    } else {
        format!("finished_ms IS NOT NULL,{RUNNING_DUE},report_no")
    };
    let last_move = last_move("r.report_id");
    let mut stmt = conn.prepare(&format!(
        "SELECT r.*,(SELECT COUNT(*) FROM service_report_marks m \
                 WHERE m.report_id=r.report_id AND m.kind='overrun') AS overruns,\
             {last_move} AS last_move,\
             n.text AS note,n.author_id AS note_by,n.at_ms AS note_ms \
         FROM service_reports r LEFT JOIN service_report_entries n ON n.entry_id=(\
             SELECT MAX(e.entry_id) FROM service_report_entries e \
             WHERE e.report_id=r.report_id AND e.text<>'' AND e.author_id<>'') \
         WHERE {wanted} ORDER BY {order} LIMIT ?4 OFFSET ?5"
    ))?;
    let rows = stmt.query_map(params![closed, search, pattern, limit, offset], |row| {
        Ok(Listed {
            report: read_report(row)?,
            overruns: row.get("overruns")?,
            just_started: row.get::<_, Option<String>>("last_move")?.as_deref() == Some("start"),
            last_note: row.get::<_, Option<String>>("note")?.unwrap_or_default(),
            last_note_by: row.get::<_, Option<String>>("note_by")?.unwrap_or_default(),
            last_note_ms: row.get::<_, Option<i64>>("note_ms")?.unwrap_or(0),
        })
    })?;
    let listed = rows.collect::<rusqlite::Result<_>>()?;
    Ok((listed, total))
}

/// Reports whose warning or overrun is to be written by `now_ms`.
pub(super) fn waiting_for_check_on(conn: &Connection, now_ms: i64) -> Result<Vec<Report>> {
    let mut stmt = conn
        .prepare("SELECT * FROM service_reports WHERE next_check_ms<=?1 ORDER BY next_check_ms")?;
    let rows = stmt.query_map([now_ms], read_report)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn open_on(conn: &Connection) -> Result<Vec<Report>> {
    let mut stmt =
        conn.prepare("SELECT * FROM service_reports WHERE state<>'closed' ORDER BY report_no")?;
    let rows = stmt.query_map([], read_report)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn next_check_on(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MIN(next_check_ms) FROM service_reports",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn has_unannounced_on(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM service_report_marks WHERE announced=0)",
        [],
        |row| row.get(0),
    )?)
}
