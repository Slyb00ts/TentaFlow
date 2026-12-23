// ============ File: app_forms/delivery.rs - tells an addon the newest state of the records of its forms ============

use anyhow::Result;
use rusqlite::params;
use serde_json::Value;
use tentaflow_protocol::processes::ProcessRecordStatus;
use tentaflow_sdk_spec::protocol::value_json::json_to_value;
use tentaflow_sdk_spec::{CborMap, ProcessRecord, ProcessRecordState};

use super::store::{self, Record};
use crate::db::DbPool;
use crate::processes::tool_host::ProcessToolHost;

const PAGE: u32 = 50;
const FIRST_RETRY_MS: i64 = 5_000;
const LAST_RETRY_MS: i64 = 10 * 60 * 1000;

/// The record as its addon reads it. An empty field is left out.
pub(crate) fn wire(record: &Record) -> Result<ProcessRecord> {
    let mut values = Vec::new();
    for (id, value) in record.values.as_object().into_iter().flatten() {
        if *value != Value::Null {
            values.push((id.clone(), json_to_value(value).map_err(|e| anyhow::anyhow!("{e}"))?));
        }
    }
    Ok(ProcessRecord {
        form_id: record.form_id.clone(),
        record_id: record.id.clone(),
        external_key: record.external_key.clone(),
        title: record.title.clone(),
        values: CborMap(values),
        stage: record.stage.clone(),
        state: match record.status {
            ProcessRecordStatus::Plain => ProcessRecordState::Plain,
            ProcessRecordStatus::Ready => ProcessRecordState::Ready,
            ProcessRecordStatus::Running => ProcessRecordState::Running,
            ProcessRecordStatus::Halted => ProcessRecordState::Halted,
            ProcessRecordStatus::Completed => ProcessRecordState::Completed,
            ProcessRecordStatus::Cancelled => ProcessRecordState::Cancelled,
        },
        author: record.author.clone(),
        revision: record.revision,
    })
}

/// Delivers a page of undelivered records. A record of a disabled addon waits
/// for the addon; one the addon refused comes back later, each time after a
/// longer pause. Returns whether another page may be waiting.
pub(crate) fn deliver_due(pool: &DbPool, host: &dyn ProcessToolHost, now_ms: i64) -> Result<bool> {
    let due: Vec<(Record, i64, u32)> = {
        let conn = pool.read()?;
        let mut statement = conn.prepare_cached(
            "SELECT o.record_id,o.revision,o.attempts FROM app_form_outbox o \
             JOIN app_form_records r ON r.record_id=o.record_id \
             JOIN addons a ON a.addon_id=r.addon_id AND a.is_enabled=1 \
             WHERE o.next_at_ms<=?1 ORDER BY o.next_at_ms,o.record_id LIMIT ?2",
        )?;
        let marks = statement
            .query_map(params![now_ms, PAGE], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<Vec<(String, i64, u32)>>>()?;
        let mut due = Vec::with_capacity(marks.len());
        for (record_id, revision, attempts) in marks {
            if let Some(record) = store::by_id(&conn, &record_id)? {
                due.push((record, revision, attempts));
            }
        }
        due
    };
    let is_full = due.len() == PAGE as usize;
    for (record, revision, attempts) in due {
        let sent = wire(&record)
            .and_then(|wire| host.deliver_record(&record.addon_id, &record.org_id, &wire));
        // The mark of a state written meanwhile stays: it is another revision.
        let conn = pool.write()?;
        match sent {
            Ok(_) => conn.execute(
                "DELETE FROM app_form_outbox WHERE record_id=?1 AND revision=?2",
                params![record.id, revision],
            )?,
            Err(error) => {
                let pause = (FIRST_RETRY_MS << attempts.min(10)).min(LAST_RETRY_MS);
                tracing::warn!(addon = %record.addon_id, record = %record.id, error = %error, "an addon did not take a record");
                conn.execute(
                    "UPDATE app_form_outbox SET attempts=attempts+1,next_at_ms=?3 WHERE record_id=?1 AND revision=?2",
                    params![record.id, revision, now_ms + pause],
                )?
            }
        };
    }
    Ok(is_full)
}
