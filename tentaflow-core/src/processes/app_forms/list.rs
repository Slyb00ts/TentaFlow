// ============ File: app_forms/list.rs - the records of a form one person may open, as rows and as stage totals ============

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::{Map, Value};
use tentaflow_protocol::processes::{
    ProcessFieldKind, ProcessPayload, ProcessRecordFilter, ProcessRecordRow, ProcessRecordStageSum,
};

use super::access::{Case, Gate, Ground, Models, Rights};
use super::catalog;
use super::steps::steps_on;
use super::store::{self, is_ended, Record};
use super::view::bound_case_on;
use crate::db::DbPool;
use crate::processes::human_tasks::{self, OrgDay};
use crate::processes::repository::{self, ProcessActor};

pub(super) struct Question<'a> {
    pub addon_id: &'a str,
    pub form_id: &'a str,
    pub filter: ProcessRecordFilter,
    pub search: &'a str,
    pub stage: Option<&'a str>,
    pub offset: u32,
    pub limit: u32,
}

pub(super) fn list(pool: &DbPool, actor: &ProcessActor, question: &Question<'_>) -> Result<ProcessPayload> {
    repository::page(question.offset, question.limit)?;
    repository::read_snapshot(pool, |conn| {
        repository::require_actor(conn, actor)?;
        let form = catalog::open_form_on(conn, actor, question.addon_id, question.form_id)?.form;
        let org = OrgDay::today(conn, &actor.org_id)?;
        let mut gate = Gate::on(conn, actor, &org, question.addon_id)?;
        let waiting = human_tasks::instances_waiting_for_on(conn, &actor.org_id, &actor.user_id)?;
        let waits_for_me = |record: &Record| {
            record.instance_id.as_ref().is_some_and(|instance_id| waiting.contains(instance_id))
        };
        let needle = question.search.trim().to_lowercase();
        let mut records = Vec::new();
        let mut for_me = 0;
        for record in store::of_form(conn, &actor.org_id, question.addon_id, question.form_id)? {
            let mine = waits_for_me(&record);
            let ground = if gate.opens(&record, &form) {
                Ground::Record
            } else if mine {
                Ground::Task
            } else {
                continue;
            };
            for_me += u32::from(mine);
            let passes = match question.filter {
                ProcessRecordFilter::Open => !is_ended(record.status),
                ProcessRecordFilter::Closed => is_ended(record.status),
                ProcessRecordFilter::ForMe => mine,
                ProcessRecordFilter::Mine => record.author == actor.user_id,
                ProcessRecordFilter::All => true,
            };
            if passes
                && (needle.is_empty()
                    || record.title.to_lowercase().contains(&needle)
                    || record.subtitle.to_lowercase().contains(&needle))
            {
                records.push((record, ground, mine));
            }
        }

        // The rules of a process are read once however many records run in it, and
        // the totals must not add up an amount its reader may not see.
        let mut sums: Vec<ProcessRecordStageSum> = Vec::new();
        let mut rows = Vec::new();
        let mut models = Models::default();
        let bound = bound_case_on(conn, &actor.org_id, question.addon_id, question.form_id)?;
        for (record, ground, mine) in &records {
            let own = match &record.instance_id {
                Some(instance_id) => Some(Case::of_instance(conn, instance_id, &mut models)?),
                None => None,
            };
            let case = if record.instance_id.is_some() { own.as_ref() } else { bound.as_ref() };
            let rights = Rights::of(&form, record, case, &gate);
            let sees = |id: &str| *ground == Ground::Record && rights.sees_field(id);
            let amount = form
                .amount_field
                .as_deref()
                .filter(|id| sees(id))
                .and_then(|id| record.values.get(id))
                .and_then(Value::as_f64);
            let sum = match sums.iter_mut().find(|sum| sum.stage == record.stage) {
                Some(sum) => sum,
                None => {
                    sums.push(ProcessRecordStageSum { stage: record.stage.clone(), count: 0, amount: 0.0 });
                    sums.last_mut().expect("just pushed")
                }
            };
            sum.count += 1;
            sum.amount += amount.unwrap_or(0.0);
            if question.stage.is_none_or(|stage| record.stage.as_deref() == Some(stage)) {
                let values: Map<String, Value> = form
                    .columns
                    .iter()
                    .filter(|id| sees(id))
                    .filter_map(|id| Some((id.clone(), shown(&form, id, record.values.get(id)?, &org))))
                    .collect();
                rows.push((record, *mine, amount, values));
            }
        }
        let total = u32::try_from(rows.len())?;
        let rows = rows
            .into_iter()
            .skip(question.offset as usize)
            .take(question.limit as usize)
            .map(|(record, for_me, amount, values)| {
                let open = open_steps_on(conn, record, &org)?;
                let path = match &record.instance_id {
                    Some(instance_id) => {
                        let case = Case::of_instance(conn, instance_id, &mut models)?;
                        steps_on(conn, record, &case, &org)?
                    }
                    None => Vec::new(),
                };
                Ok(ProcessRecordRow {
                    record_id: record.id.clone(),
                    title: record.title.clone(),
                    subtitle: record.subtitle.clone(),
                    stage: record.stage.clone(),
                    status: record.status,
                    author_user_id: record.author.clone(),
                    author_name: org.name(&record.author),
                    steps: open.steps,
                    path: path.into_iter().map(|step| step.state).collect(),
                    waiting_for: open.people,
                    for_me,
                    due_at_ms: open.due_at_ms,
                    amount,
                    values: Value::Object(values),
                    created_at_ms: record.created_at_ms,
                    updated_at_ms: record.updated_at_ms,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ProcessPayload::RecordListResponse {
            rows,
            total,
            has_more: question.offset.saturating_add(question.limit) < total,
            stages: sums,
            for_me,
        })
    })
}

/// A list has no room for ids: people and units are shown by name.
fn shown(form: &crate::addon::process_forms::ProcessForm, id: &str, value: &Value, org: &OrgDay) -> Value {
    match form.field(id).map(|field| field.kind.wire()) {
        Some(ProcessFieldKind::People) => value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| Value::from(org.name(id)))
            .collect(),
        Some(ProcessFieldKind::Unit) => value
            .as_str()
            .and_then(|id| org.snap.unit(id))
            .map_or(Value::Null, |unit| unit.name.clone().into()),
        _ => value.clone(),
    }
}

#[derive(Default)]
struct OpenSteps {
    steps: Vec<String>,
    people: Vec<String>,
    due_at_ms: Option<i64>,
}

fn open_steps_on(conn: &Connection, record: &Record, org: &OrgDay) -> Result<OpenSteps> {
    let Some(instance_id) = &record.instance_id else { return Ok(OpenSteps::default()) };
    let mut statement = conn.prepare_cached(
        "SELECT t.name,w.due_at_ms,p.user_id,EXISTS(SELECT 1 FROM bpmn_task_people o WHERE o.user_task_id=t.user_task_id \
           AND o.role='performer' AND o.state='working') AS taken,p.state FROM bpmn_user_tasks t \
         LEFT JOIN bpmn_task_work w ON w.user_task_id=t.user_task_id \
         LEFT JOIN bpmn_task_people p ON p.user_task_id=t.user_task_id AND p.role<>'candidate' AND p.state IN ('offered','working') \
         WHERE t.instance_id=?1 AND t.status='open' ORDER BY t.created_at_ms,t.user_task_id,p.ord",
    )?;
    let mut rows = statement.query(params![instance_id])?;
    let mut open = OpenSteps::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut named: HashSet<String> = HashSet::new();
    while let Some(row) = rows.next()? {
        let step: String = row.get(0)?;
        if seen.insert(step.clone()) {
            open.steps.push(step);
        }
        let due: Option<i64> = row.get(1)?;
        open.due_at_ms = match (open.due_at_ms, due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let taken: bool = row.get(3)?;
        if let Some(user_id) = row.get::<_, Option<String>>(2)? {
            // Once somebody has the task, the case waits for them alone.
            if (!taken || row.get::<_, String>(4)? == "working")
                && named.insert(user_id.clone())
            {
                open.people.push(org.name(&user_id));
            }
        }
    }
    Ok(open)
}
