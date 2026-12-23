// ============ File: app_forms/mod.rs - records of application forms and the processes that steer them ============
//
// An addon declares what its form is made of (`addon/process_forms.rs`), an
// administrator binds a published process to it, and Core keeps the records. One
// record has at most one case. While the case runs, the values live in the
// variables of the process and the record mirrors them in the same transaction;
// afterwards the record keeps the last state. What a person sees and changes is
// computed here from the stored state, never from what a screen sent.

mod access;
mod catalog;
pub(crate) mod commands;
pub(crate) mod delivery;
pub(crate) mod files;
mod list;
pub(crate) mod rules;
mod steps;
pub(crate) mod store;
mod view;

#[cfg(test)]
mod tests;

pub(crate) use access::{definition_runs_for_on, done_steps_on};
pub(crate) use steps::leads_straight_to;
pub(crate) use catalog::check_model_on;
pub(crate) use store::Opening;

use anyhow::Result;
use rusqlite::Connection;
use serde_json::json;
use tentaflow_protocol::processes::ProcessRecordStatus;

/// Mirrors a case into its record. Called in every transaction that changed the
/// case, after its variables are written; a case without a record costs one
/// indexed read.
pub(crate) fn case_changed_on(conn: &Connection, instance_id: &str, at_ms: i64) -> Result<()> {
    let Some(mut record) = store::by_instance(conn, instance_id)? else { return Ok(()) };
    let case = access::Case::of_instance(conn, instance_id, &mut Default::default())?;
    let before = (record.stage.clone(), record.status);
    if let Some(values) = record.values.as_object_mut() {
        for id in case.form_field_ids() {
            if let Some(value) = case.values.get(id) {
                values.insert(id.to_string(), value.clone());
            }
        }
    }
    if let Some(form) = catalog::form_on(conn, &record.addon_id, &record.form_id)? {
        record.name_after(&form.form);
    }
    record.status = case.status;
    // A cancelled case moves nowhere: the button that ended it has said where the record ends.
    if record.status != ProcessRecordStatus::Cancelled {
        if let Some(stage) = case.stage_on(conn, instance_id)? {
            record.stage = Some(stage);
        }
    }
    if before.0 != record.stage {
        store::log(conn, &record.id, at_ms, "stage", None, json!({ "stage": record.stage }))?;
    }
    if before.1 != record.status {
        let code = match record.status {
            ProcessRecordStatus::Halted => Some("halted"),
            ProcessRecordStatus::Completed => Some("completed"),
            ProcessRecordStatus::Cancelled => Some("cancelled"),
            ProcessRecordStatus::Running if before.1 == ProcessRecordStatus::Halted => Some("resumed"),
            _ => None,
        };
        if let Some(code) = code {
            store::log(conn, &record.id, at_ms, code, None, json!({}))?;
        }
    }
    store::save(conn, &record, at_ms)
}

/// Whoever looks at the record sees the people of its tasks; their change moves
/// the revision a screen compares, and nothing the addon would want to hear.
pub(crate) fn people_changed_on(conn: &Connection, instance_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE app_form_records SET revision=revision+1 WHERE instance_id=?1",
        [instance_id],
    )?;
    Ok(())
}

/// Whether the case belongs to a record. Its starter then reads it through the
/// form, which may hide parts of it from them.
pub(crate) fn has_record_on(conn: &Connection, instance_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM app_form_records WHERE instance_id=?1)",
        [instance_id],
        |row| row.get(0),
    )?)
}
