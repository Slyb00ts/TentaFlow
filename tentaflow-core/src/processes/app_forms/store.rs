// ============ File: app_forms/store.rs - rows of application records, their log and comments ============

use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use tentaflow_protocol::processes::{ProcessRecordRef, ProcessRecordStatus};

use crate::addon::process_forms::ProcessForm;
use crate::processes::human_tasks::TaskRefusal;

#[derive(Debug, Clone)]
pub(crate) struct Record {
    pub id: String,
    pub org_id: String,
    pub addon_id: String,
    pub form_id: String,
    /// The addon's own key of the object the record is about.
    pub external_key: Option<String>,
    pub author: String,
    pub title: String,
    pub subtitle: String,
    pub values: Value,
    pub stage: Option<String>,
    pub status: ProcessRecordStatus,
    pub instance_id: Option<String>,
    pub revision: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub(super) fn status_text(status: ProcessRecordStatus) -> &'static str {
    match status {
        ProcessRecordStatus::Plain => "plain",
        ProcessRecordStatus::Ready => "ready",
        ProcessRecordStatus::Running => "running",
        ProcessRecordStatus::Halted => "halted",
        ProcessRecordStatus::Completed => "completed",
        ProcessRecordStatus::Cancelled => "cancelled",
    }
}

fn status_of(text: &str) -> Result<ProcessRecordStatus> {
    Ok(match text {
        "plain" => ProcessRecordStatus::Plain,
        "ready" => ProcessRecordStatus::Ready,
        "running" => ProcessRecordStatus::Running,
        "halted" => ProcessRecordStatus::Halted,
        "completed" => ProcessRecordStatus::Completed,
        "cancelled" => ProcessRecordStatus::Cancelled,
        other => bail!("unknown record status {other}"),
    })
}

pub(crate) fn is_ended(status: ProcessRecordStatus) -> bool {
    matches!(status, ProcessRecordStatus::Completed | ProcessRecordStatus::Cancelled)
}

const COLUMNS: &str = "record_id,org_id,addon_id,form_id,external_key,author_user_id,title,subtitle,\
    values_json,stage,status,instance_id,revision,created_at_ms,updated_at_ms";

fn read(row: &Row<'_>) -> Result<Record> {
    Ok(Record {
        id: row.get(0)?,
        org_id: row.get(1)?,
        addon_id: row.get(2)?,
        form_id: row.get(3)?,
        external_key: row.get(4)?,
        author: row.get(5)?,
        title: row.get(6)?,
        subtitle: row.get(7)?,
        values: serde_json::from_str(&row.get::<_, String>(8)?)?,
        stage: row.get(9)?,
        status: status_of(&row.get::<_, String>(10)?)?,
        instance_id: row.get(11)?,
        revision: u64::try_from(row.get::<_, i64>(12)?)?,
        created_at_ms: row.get(13)?,
        updated_at_ms: row.get(14)?,
    })
}

fn one(conn: &Connection, condition: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Option<Record>> {
    let mut statement =
        conn.prepare_cached(&format!("SELECT {COLUMNS} FROM app_form_records WHERE {condition}"))?;
    let mut rows = statement.query(args)?;
    rows.next()?.map(read).transpose()
}

pub(crate) fn by_instance(conn: &Connection, instance_id: &str) -> Result<Option<Record>> {
    one(conn, "instance_id=?1", &[&instance_id])
}

pub(super) fn by_id(conn: &Connection, record_id: &str) -> Result<Option<Record>> {
    one(conn, "record_id=?1", &[&record_id])
}

pub(crate) fn by_ref(
    conn: &Connection,
    org_id: &str,
    record: &ProcessRecordRef,
) -> Result<Option<Record>> {
    one(
        conn,
        "record_id=?1 AND org_id=?2 AND addon_id=?3 AND form_id=?4",
        &[&record.record_id, &org_id, &record.addon_id, &record.form_id],
    )
}

pub(crate) fn by_key(
    conn: &Connection,
    org_id: &str,
    addon_id: &str,
    form_id: &str,
    key: &str,
) -> Result<Option<Record>> {
    one(
        conn,
        "org_id=?1 AND addon_id=?2 AND form_id=?3 AND external_key=?4",
        &[&org_id, &addon_id, &form_id, &key],
    )
}

/// Newest first. A form with more records than this is searched, not scrolled.
const LIST_CAP: u32 = 5_000;

pub(super) fn of_form(
    conn: &Connection,
    org_id: &str,
    addon_id: &str,
    form_id: &str,
) -> Result<Vec<Record>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM app_form_records WHERE org_id=?1 AND addon_id=?2 AND form_id=?3 \
         ORDER BY updated_at_ms DESC,record_id LIMIT {LIST_CAP}"
    ))?;
    let mut rows = statement.query(params![org_id, addon_id, form_id])?;
    let mut records = Vec::new();
    while let Some(row) = rows.next()? {
        records.push(read(row)?);
    }
    Ok(records)
}

impl Record {
    pub fn reference(&self) -> ProcessRecordRef {
        ProcessRecordRef {
            addon_id: self.addon_id.clone(),
            form_id: self.form_id.clone(),
            record_id: self.id.clone(),
        }
    }

    /// Takes the title and the subtitle from the values the form names for them.
    pub fn name_after(&mut self, form: &ProcessForm) {
        let text = |id: &str| match self.values.get(id) {
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        let title = text(&form.title_field);
        let subtitle = form.subtitle_field.as_deref().map(text).unwrap_or_default();
        if !title.is_empty() {
            self.title = title;
        }
        self.subtitle = subtitle;
    }
}

pub(super) fn insert(conn: &Connection, record: &Record) -> Result<()> {
    // The object's earlier case has ended: the key now names the new record.
    if let Some(key) = &record.external_key {
        conn.execute(
            "UPDATE app_form_records SET external_key=NULL WHERE org_id=?1 AND addon_id=?2 AND form_id=?3 \
             AND external_key=?4 AND status IN ('completed','cancelled')",
            params![record.org_id, record.addon_id, record.form_id, key],
        )?;
    }
    conn.execute(
        &format!("INSERT INTO app_form_records({COLUMNS}) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)"),
        params![
            record.id,
            record.org_id,
            record.addon_id,
            record.form_id,
            record.external_key,
            record.author,
            record.title,
            record.subtitle,
            record.values.to_string(),
            record.stage,
            status_text(record.status),
            record.instance_id,
            i64::try_from(record.revision)?,
            record.created_at_ms,
            record.updated_at_ms
        ],
    )?;
    super::files::attach_on(
        conn,
        &record.author,
        &record.id,
        record.values.as_object().into_iter().flat_map(serde_json::Map::values),
    )?;
    mark_undelivered(conn, &record.id, record.updated_at_ms)
}

/// Writes the state of a record and tells its addon. The revision is counted by
/// the row, so two changes in one transaction are two revisions.
pub(super) fn save(conn: &Connection, record: &Record, at_ms: i64) -> Result<()> {
    conn.execute(
        "UPDATE app_form_records SET title=?2,subtitle=?3,values_json=?4,stage=?5,status=?6,instance_id=?7,\
         external_key=?8,revision=revision+1,updated_at_ms=?9 WHERE record_id=?1",
        params![
            record.id,
            record.title,
            record.subtitle,
            record.values.to_string(),
            record.stage,
            status_text(record.status),
            record.instance_id,
            record.external_key,
            at_ms
        ],
    )?;
    mark_undelivered(conn, &record.id, at_ms)
}

fn mark_undelivered(conn: &Connection, record_id: &str, at_ms: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO app_form_outbox(record_id,revision,next_at_ms) \
         SELECT record_id,revision,?2 FROM app_form_records WHERE record_id=?1 \
         ON CONFLICT(record_id) DO UPDATE SET revision=excluded.revision,attempts=0,next_at_ms=excluded.next_at_ms",
        params![record_id, at_ms],
    )?;
    Ok(())
}

pub(super) fn log(
    conn: &Connection,
    record_id: &str,
    at_ms: i64,
    code: &str,
    user_id: Option<&str>,
    data: Value,
) -> Result<()> {
    conn.execute(
        "INSERT INTO app_form_log(record_id,seq,at_ms,code,user_id,data_json) \
         VALUES(?1,(SELECT COALESCE(MAX(seq),0)+1 FROM app_form_log WHERE record_id=?1),?2,?3,?4,?5)",
        params![record_id, at_ms, code, user_id, data.to_string()],
    )?;
    Ok(())
}

/// The record a case is being started for, written in the transaction that
/// starts it: either both exist or none.
pub(crate) struct Opening {
    pub record: Record,
    /// The record does not exist yet.
    pub is_new: bool,
}

impl Opening {
    /// Ties the record to its case. Only the process bound to the form may take
    /// it, which is also what lets somebody who does not own that process start it.
    pub(crate) fn claim_on(
        &self,
        conn: &Connection,
        definition_id: &str,
        version: u32,
        instance_id: &str,
        at_ms: i64,
    ) -> Result<()> {
        let record = &self.record;
        let bound: Option<(String, Option<u32>)> = conn
            .query_row(
                "SELECT b.definition_id,d.published_version FROM app_form_bindings b \
                 JOIN bpmn_definitions d ON d.definition_id=b.definition_id AND d.org_id=b.org_id \
                 WHERE b.org_id=?1 AND b.addon_id=?2 AND b.form_id=?3",
                params![record.org_id, record.addon_id, record.form_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if bound != Some((definition_id.to_string(), Some(version))) {
            return Err(TaskRefusal::invalid("record_process_changed").into());
        }
        if self.is_new {
            insert(conn, record)?;
            log(conn, &record.id, at_ms, "created", Some(&record.author), json!({}))?;
        }
        let claimed = conn.execute(
            "UPDATE app_form_records SET instance_id=?2,status='running' WHERE record_id=?1 AND instance_id IS NULL",
            params![record.id, instance_id],
        )?;
        if claimed != 1 {
            return Err(TaskRefusal::denied("record_already_started").into());
        }
        log(conn, &record.id, at_ms, "started", Some(&record.author), json!({}))
    }
}
