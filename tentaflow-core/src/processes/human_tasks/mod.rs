// ============ File: human_tasks/mod.rs - people of a BPMN user task: who does it, what they see, their answers and deadlines ============
//
// The engine keeps one row per task and knows nothing of this layer: its
// assignee stays the initiator, and its proofs see one result. Who may act,
// who may look and what was answered lives here, in side tables that a trigger
// closes together with the engine's row. A private simulation has no people
// layer, only the same form and the same shape of the result.

pub(crate) mod commands;
mod deadlines;
pub(crate) mod form;
mod list;
pub(crate) mod notices;
mod preview;
pub(crate) mod refusal;
mod resolve;
pub(crate) mod spec;
mod store;
mod tick;
mod view;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use deadlines::office_hours;
pub(crate) use preview::options_on as people_options_on;
pub use refusal::TaskRefusal;
pub(crate) use resolve::OrgDay;
pub(crate) use store::{answer_on, reader_sql, reads_instance_on, remind_on, StepBefore, TaskContext};
pub(crate) use tick::drain_due;
pub(crate) use view::{
    has_part_on, instances_waiting_for_on, may_finish_on, open_part_on, simulated_work, summary_on,
    work_on, Reader,
};

use anyhow::Result;
use rusqlite::Connection;
use serde_json::{json, Value};
use tentaflow_protocol::processes::ProcessCalendarPin;

use deadlines::Deadlines;

/// Called in the transaction that opened the engine's task, once the variables
/// of the same transition are written. A calendar that cannot answer costs the
/// task its deadline, never the transition.
pub(crate) fn open_on(
    conn: &Connection,
    context: &TaskContext,
    calendar: Option<&ProcessCalendarPin>,
    timezone: Option<&str>,
    at_ms: i64,
) -> Result<()> {
    let org = OrgDay::today(conn, &context.org_id)?;
    let planned = match &context.work.due {
        None => Ok(Deadlines::default()),
        Some(due) => deadlines::calendar_of(calendar, None, timezone, &org.timezone)
            .and_then(|pin| deadlines::plan(&pin, due, &context.variables, at_ms)),
    };
    let deadlines = planned.as_ref().copied().unwrap_or_default();
    store::open_on(conn, context, &org, deadlines, at_ms)?;
    match planned {
        Err(error) => {
            tracing::warn!(error = %error, "task deadline could not be counted");
            store::log(conn, &context.task_id, at_ms, "deadline_failed", None, json!({}))
        }
        Ok(_) if context.work.due.is_some() && deadlines.due_at_ms.is_none() => {
            store::log(conn, &context.task_id, at_ms, "deadline_without_date", None, json!({}))
        }
        Ok(_) => Ok(()),
    }
}

/// The result of a task answered in a private simulation: one person's answer
/// under the rules of the form, in the shape the durable run would store.
pub(crate) fn simulated_result(context: &TaskContext, sent: &Value) -> Result<Value, TaskRefusal> {
    let (work, fields, variables) = (&context.work, &context.fields, &context.variables);
    let answer = form::check_answer(work, fields, variables, sent, &form::NoDirectory)?;
    let given = form::Given { user_id: String::new(), name: String::new(), answer };
    Ok(form::merge(work, fields, variables, &[given]))
}

/// Who a rule would find today, for a step that has not opened yet.
pub(crate) fn resolve_people(
    org: &OrgDay,
    who: &tentaflow_protocol::processes::ProcessTaskWho,
    variables: &Value,
    starter: &str,
) -> Vec<String> {
    resolve::resolve(org, who, &resolve::Case { variables, starter })
        .people
        .into_iter()
        .map(|person| person.user_id)
        .collect()
}
