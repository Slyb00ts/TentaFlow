// ============ File: human_tasks/view.rs - what one reader may see of a task ============

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{Map, Value};
use tentaflow_protocol::processes::{
    ProcessFieldSpec, ProcessOptionUser, ProcessTaskFieldValue, ProcessTaskFormValue, ProcessTaskLogEntry,
    ProcessTaskBefore, ProcessTaskMany, ProcessTaskPerson, ProcessUserTaskWork,
};

use super::form;
use super::store::{self, Role, TaskContext, TaskState, UNASSIGNED_SQL};
use crate::processes::app_forms::rules::{holds, Facts};
use crate::services::org_structure::availability::display_names_in;

/// Log entries one answer carries, the latest ones.
const LOG_LIMIT: u32 = 200;

/// On what ground the task is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reader {
    /// Sees the variables of the case anyway: its initiator, the owner of the
    /// definition.
    Case,
    /// Has a part in the task: its fields while it is open, afterwards only
    /// their own answer.
    Person,
    /// Minds the queue: people and deadlines, no field value.
    Queue,
}

/// `None` for a task the engine runs without this layer.
pub(crate) fn may_finish_on(conn: &Connection, task_id: &str, user_id: &str) -> Result<Option<bool>> {
    Ok(store::load(conn, task_id)?
        .map(|state| state.refusal_to_finish(user_id, None).is_none()))
}

/// Whether the person was asked, chose or answered in this task.
pub(crate) fn has_part_on(conn: &Connection, task_id: &str, user_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bpmn_task_people p JOIN bpmn_task_work w ON w.user_task_id=p.user_task_id \
         WHERE p.user_task_id=?1 AND p.user_id=?2 AND p.role<>'candidate' \
         AND ((w.closed_at_ms IS NULL AND p.state<>'released') OR (p.role='performer' AND p.state='done')))",
        params![task_id, user_id],
        |row| row.get(0),
    )?)
}

/// Whether any open task of the case waits for the person.
pub(crate) fn open_part_on(conn: &Connection, instance_id: &str, user_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bpmn_user_tasks t JOIN bpmn_task_people p ON p.user_task_id=t.user_task_id \
         WHERE t.instance_id=?1 AND t.status='open' AND p.user_id=?2 AND p.role<>'candidate' AND p.state<>'released')",
        params![instance_id, user_id],
        |row| row.get(0),
    )?)
}

/// Cases with something for the person to do now.
pub(crate) fn instances_waiting_for_on(
    conn: &Connection,
    org_id: &str,
    user_id: &str,
) -> Result<std::collections::HashSet<String>> {
    let mut statement = conn.prepare_cached(
        "SELECT DISTINCT t.instance_id FROM bpmn_task_people p JOIN bpmn_user_tasks t ON t.user_task_id=p.user_task_id \
         JOIN bpmn_instances i ON i.instance_id=t.instance_id WHERE p.user_id=?1 AND p.role<>'candidate' \
         AND p.state IN ('offered','working') AND t.status='open' AND i.org_id=?2",
    )?;
    let ids = statement
        .query_map(params![user_id, org_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Deadline and vacancy of a task for its summary row.
pub(crate) fn summary_on(conn: &Connection, task_id: &str) -> Result<(Option<i64>, bool)> {
    Ok(conn
        .query_row(
            &format!("SELECT w.due_at_ms,{UNASSIGNED_SQL} FROM bpmn_task_work w WHERE w.user_task_id=?1"),
            [task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or_default())
}

/// The task for one reader, with the result they may see as its `outputs`.
pub(crate) fn work_on(
    conn: &Connection,
    context: &TaskContext,
    stored_outputs: &Value,
    reader: Reader,
    user_id: &str,
    minds_queue: bool,
) -> Result<(ProcessUserTaskWork, Value)> {
    let state = store::load(conn, &context.task_id)?.unwrap_or(TaskState {
        places: 0,
        open: false,
        unassigned: false,
        deadlines: Default::default(),
        people: Vec::new(),
    });
    let names = display_names_in(conn, &context.org_id)?;
    let own = state
        .people
        .iter()
        .find(|p| p.user_id == user_id && p.answer.is_some())
        .and_then(|p| p.answer.as_ref())
        .map(|answer| answer.outputs());
    let outputs = match reader {
        Reader::Case => stored_outputs.clone(),
        Reader::Person => own.clone().unwrap_or(Value::Null),
        Reader::Queue => Value::Null,
    };
    let shows_case = state.open && reader != Reader::Queue;
    let empty = Value::Object(Map::new());
    let variables = if shows_case { &context.variables } else { &empty };
    let answered = if state.open { own.as_ref() } else { Some(&outputs) };
    let assignable = if state.may_choose(user_id) || (state.unassigned && minds_queue) {
        state.assignable(
            user_id,
            minds_queue,
            context.excluded(),
            &super::resolve::members_on(conn, &context.org_id)?,
        )
    } else {
        Vec::new()
    };
    let deadlines = state.deadlines;
    let work = shape(context, variables, answered, shows_case, ProcessUserTaskWork {
        instructions: String::new(),
        sees: Vec::new(),
        sections: Vec::new(),
        form: Vec::new(),
        outcomes: Vec::new(),
        many: ProcessTaskMany::default(),
        people: people(&state, &names),
        can_take: state.can_take(user_id, context.work.who.many),
        can_release: state.can_release(user_id),
        can_assign: state.may_choose(user_id) || (state.open && state.unassigned && minds_queue),
        assignable: assignable
            .into_iter()
            .map(|(user_id, display_name)| ProcessOptionUser { user_id, display_name })
            .collect(),
        unassigned: state.unassigned,
        due_at_ms: deadlines.due_at_ms,
        remind_at_ms: deadlines.remind_at_ms,
        escalate_at_ms: deadlines.escalate_at_ms,
        log: log_on(conn, &context.task_id, &names)?,
        before: match &context.before {
            Some(before) if shows_case => Some(ProcessTaskBefore {
                step: before.step.clone(),
                outcome: before.outcome.clone(),
                names: answered_by_on(conn, &before.task_id, &names)?,
                note: before.note.clone(),
            }),
            _ => None,
        },
    });
    Ok((work, outputs))
}

/// The task as a private simulation shows it: the same form, nobody behind it.
pub(crate) fn simulated_work(context: &TaskContext, open: bool, outputs: &Value) -> ProcessUserTaskWork {
    let answered = if open { None } else { Some(outputs) };
    shape(context, &context.variables, answered, open, ProcessUserTaskWork::default())
}

/// Fills in the settings and the values of the fields. An answer already given
/// shows over the case; a read-only field never changes and is only shown while
/// the case is.
fn shape(
    context: &TaskContext,
    variables: &Value,
    answered: Option<&Value>,
    shows_case: bool,
    work: ProcessUserTaskWork,
) -> ProcessUserTaskWork {
    let value = |id: &str| {
        answered
            .and_then(|answer| answer.get(id))
            .or_else(|| variables.get(id))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let settings = &context.work;
    let facts = Facts { values: variables, done: &context.done };
    let sections: Vec<String> = settings
        .sections
        .iter()
        .filter(|shown| shows_case && shown.when.as_ref().is_none_or(|when| holds(when, &facts)))
        .map(|shown| shown.section.clone())
        .collect();
    // A field the form asks for is shown there, whatever section it is in.
    let in_form = |id: &str| settings.form.iter().any(|entry| entry.field_id == id);
    let in_section = |field: &ProcessFieldSpec| {
        field.section.as_ref().is_some_and(|section| sections.contains(section))
            && !settings.sees.contains(&field.id)
            && !in_form(&field.id)
    };
    let own = settings.sees.iter().filter_map(|id| form::field(&context.fields, id));
    ProcessUserTaskWork {
        instructions: settings.instructions.clone(),
        sees: own
            .chain(context.fields.iter().filter(|field| in_section(field)))
            .filter(|_| shows_case)
            .map(|field| ProcessTaskFieldValue {
                value: variables.get(&field.id).cloned().unwrap_or(Value::Null),
                field: field.clone(),
            })
            .collect(),
        form: settings
            .form
            .iter()
            .filter_map(|entry| {
                let field = form::field(&context.fields, &entry.field_id)?;
                Some(ProcessTaskFormValue {
                    field: field.clone(),
                    mode: entry.mode,
                    when: entry.when.clone(),
                    value: value(&entry.field_id),
                })
            })
            .collect(),
        sections,
        outcomes: settings.outcomes.clone(),
        many: settings.who.many,
        ..work
    }
}

fn people(state: &TaskState, names: &HashMap<String, String>) -> Vec<ProcessTaskPerson> {
    state
        .people
        .iter()
        .filter(|p| p.role == Role::Performer)
        .map(|p| ProcessTaskPerson {
            name: names.get(&p.user_id).cloned().unwrap_or_else(|| p.user_id.clone()),
            user_id: p.user_id.clone(),
            state: p.state,
            covering_user_id: p.covering_user_id.clone(),
            outcome: p.answer.as_ref().map(|answer| answer.outcome.clone()),
            answered_at_ms: p.answered_at_ms,
            escalated: p.escalated,
        })
        .collect()
}

fn answered_by_on(
    conn: &Connection,
    task_id: &str,
    names: &HashMap<String, String>,
) -> Result<Vec<String>> {
    let mut statement = conn.prepare_cached(
        "SELECT user_id FROM bpmn_task_people WHERE user_task_id=?1 AND role='performer' AND state='done' ORDER BY answered_at_ms,place",
    )?;
    let ids: Vec<String> = statement
        .query_map([task_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids.into_iter().map(|id| names.get(&id).cloned().unwrap_or(id)).collect())
}

/// The history of the task, oldest first. Names are added here, from today's
/// accounts, so the stored rows hold only ids.
fn log_on(
    conn: &Connection,
    task_id: &str,
    names: &HashMap<String, String>,
) -> Result<Vec<ProcessTaskLogEntry>> {
    let mut statement = conn.prepare(
        "SELECT at_ms,code,user_id,data_json FROM bpmn_task_log WHERE user_task_id=?1 ORDER BY seq DESC LIMIT ?2",
    )?;
    let mut rows = statement.query(params![task_id, LOG_LIMIT])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let user_id: Option<String> = row.get(2)?;
        let mut data: Value = serde_json::from_str(&row.get::<_, String>(3)?)?;
        if let Some(map) = data.as_object_mut() {
            let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_string());
            if let Some(user_id) = &user_id {
                map.insert("name".into(), name(user_id).into());
            }
            if let Some(person) = map.get("person_id").and_then(Value::as_str).map(&name) {
                map.insert("person".into(), person.into());
            }
        }
        entries.push(ProcessTaskLogEntry { at_ms: row.get(0)?, code: row.get(1)?, user_id, data });
    }
    entries.reverse();
    Ok(entries)
}
