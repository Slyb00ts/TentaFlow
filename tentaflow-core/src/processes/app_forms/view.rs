// ============ File: app_forms/view.rs - one record as one reader may see it ============

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::Value;
use tentaflow_protocol::processes::{
    ProcessFieldKind, ProcessFieldSpec, ProcessFormSection, ProcessNodeKind, ProcessOptionUser, ProcessRecordComment,
    ProcessRecordField, ProcessRecordLater, ProcessRecordLogEntry, ProcessRecordSection,
    ProcessRecordTarget, ProcessRecordView, ProcessUserTask,
};

use super::access::{Case, Gate, Ground, Rights};
use super::catalog::{self, AppForm};
use super::files;
use super::store::{self, is_ended, Record};
use crate::db::DbPool;
use crate::processes::human_tasks::{self, OrgDay, TaskRefusal};
use crate::processes::repository::{self, ProcessActor};

const MAX_COMMENTS: u32 = 300;
const MAX_LOG: u32 = 300;

/// A record with everything a request about it is judged on.
pub(super) struct Opened {
    pub record: Record,
    pub form: AppForm,
    pub case: Option<Case>,
    pub org: OrgDay,
    pub ground: Ground,
    /// The task a person without access to the record came with.
    pub task_id: Option<String>,
}

fn no_record() -> anyhow::Error {
    TaskRefusal::denied("record_missing").into()
}

/// Opens what the target names, or answers like a record that does not exist.
pub(super) fn open_on(
    conn: &Connection,
    actor: &ProcessActor,
    target: &ProcessRecordTarget,
) -> Result<Opened> {
    repository::require_actor(conn, actor)?;
    let (record, task_id) = match target {
        ProcessRecordTarget::Record(reference) => {
            (store::by_ref(conn, &actor.org_id, reference)?, None)
        }
        ProcessRecordTarget::Task { instance_id, user_task_id } => (
            store::by_instance(conn, instance_id)?.filter(|record| record.org_id == actor.org_id),
            Some(user_task_id.clone()),
        ),
    };
    let record = record.ok_or_else(no_record)?;
    let form =
        catalog::form_on(conn, &record.addon_id, &record.form_id)?.ok_or_else(no_record)?;
    let org = OrgDay::today(conn, &actor.org_id)?;
    let ground = Gate::on(conn, actor, &org, &record.addon_id)?
        .ground_on(conn, &record, &form.form)?
        .ok_or_else(no_record)?;
    let case = match &record.instance_id {
        Some(instance_id) => Some(Case::of_instance(conn, instance_id, &mut Default::default())?),
        None => bound_case_on(conn, &record.org_id, &record.addon_id, &record.form_id)?,
    };
    Ok(Opened { record, form, case, org, ground, task_id })
}

/// The rules a record without a case will run under, if a process is bound.
pub(super) fn bound_case_on(
    conn: &Connection,
    org_id: &str,
    addon_id: &str,
    form_id: &str,
) -> Result<Option<Case>> {
    Ok(catalog::bound_on(conn, org_id, addon_id, form_id)?
        .map(|bound| Case::before_start(bound.candidate.name, bound.model)))
}

impl Opened {
    pub fn rights<'a>(&'a self, gate: &Gate<'_>) -> Rights<'a> {
        Rights::of(&self.form.form, &self.record, self.case.as_ref(), gate)
    }

    pub fn gate<'a>(&'a self, conn: &Connection, actor: &'a ProcessActor) -> Result<Gate<'a>> {
        Gate::on(conn, actor, &self.org, &self.record.addon_id)
    }

    /// Open tasks of the case: those the reader has a part in, whole, and the
    /// others without a single value.
    pub fn tasks_on(
        &self,
        conn: &Connection,
        actor: &ProcessActor,
    ) -> Result<(Vec<ProcessUserTask>, Vec<ProcessUserTask>)> {
        let Some(instance_id) = &self.record.instance_id else { return Ok(Default::default()) };
        let mut statement = conn.prepare_cached(
            "SELECT t.user_task_id FROM bpmn_user_tasks t JOIN bpmn_task_work w ON w.user_task_id=t.user_task_id \
             WHERE t.instance_id=?1 AND t.status='open' ORDER BY t.created_at_ms,t.user_task_id",
        )?;
        let ids = statement
            .query_map([instance_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        let (mut mine, mut others) = (Vec::new(), Vec::new());
        for id in ids {
            if human_tasks::has_part_on(conn, &id, &actor.user_id)? {
                if self.ground == Ground::Record || self.task_id.as_ref().is_none_or(|own| *own == id) {
                    mine.push(repository::user_task_for_on(conn, actor, instance_id, &id, None)?);
                }
            } else if self.ground == Ground::Record {
                others.push(repository::waiting_task_on(conn, actor, instance_id, &id)?);
            }
        }
        Ok((mine, others))
    }

    /// Whether the reader sees the comments of the record.
    pub fn sees_comments(&self, rights: &Rights<'_>, tasks: &[ProcessUserTask]) -> bool {
        let Some(section) = self.form.form.sections.iter().find(|section| section.comments) else {
            return false;
        };
        (self.ground == Ground::Record && rights.may_comment())
            || tasks.iter().any(|task| {
                task.work.as_ref().is_some_and(|work| work.sections.contains(&section.id))
            })
    }
}

/// Names of the people and units the shown values point at.
fn names_in<'v>(
    org: &OrgDay,
    shown: impl Iterator<Item = (&'v ProcessFieldSpec, &'v Value)>,
) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for (field, value) in shown {
        match field.kind {
            ProcessFieldKind::People => {
                for id in value.as_array().into_iter().flatten().filter_map(Value::as_str) {
                    names.insert(id.to_string(), org.name(id));
                }
            }
            ProcessFieldKind::Unit => {
                if let Some(unit) = value.as_str().and_then(|id| org.snap.unit(id)) {
                    names.insert(unit.unit_id.clone(), unit.name.clone());
                }
            }
            _ => {}
        }
    }
    names
}

pub(super) fn view_on(
    conn: &Connection,
    actor: &ProcessActor,
    opened: &Opened,
    texts: &HashMap<String, String>,
) -> Result<Option<ProcessRecordView>> {
    let record = &opened.record;
    let gate = opened.gate(conn, actor)?;
    let rights = opened.rights(&gate);
    let (tasks, waiting) = opened.tasks_on(conn, actor)?;
    let full = opened.ground == Ground::Record;
    if !full && tasks.is_empty() {
        return Ok(None);
    }
    let form = catalog::spec_on(conn, actor, &record.addon_id, &opened.form, texts, false)?;
    let sees_comments = opened.sees_comments(&rights, &tasks);

    let shown_section = |section: &ProcessFormSection| ProcessRecordSection {
        id: section.id.clone(),
        name: section.name.clone(),
        icon: section.icon.clone(),
        comments: section.comments,
        fields: form
            .fields
            .iter()
            .filter(|field| field.section.as_ref() == Some(&section.id))
            .map(|field| ProcessRecordField {
                value: record.values.get(&field.id).cloned().unwrap_or(Value::Null),
                editable: rights.may_edit(&field.id),
                field: field.clone(),
            })
            .collect(),
    };
    let sections: Vec<ProcessRecordSection> = if full {
        form.sections.iter().filter(|section| rights.sees(&section.id)).map(shown_section).collect()
    } else {
        Vec::new()
    };
    let shown: Vec<(&ProcessFieldSpec, &Value)> = sections
        .iter()
        .flat_map(|section| section.fields.iter().map(|field| (&field.field, &field.value)))
        .chain(tasks.iter().filter_map(|task| task.work.as_ref()).flat_map(|work| {
            work.sees
                .iter()
                .map(|field| (&field.field, &field.value))
                .chain(work.form.iter().map(|field| (&field.field, &field.value)))
        }))
        .collect();
    let names = names_in(&opened.org, shown.iter().copied());
    let file_ids: BTreeSet<&str> = shown
        .iter()
        .filter(|(field, _)| field.kind == ProcessFieldKind::Files)
        .filter_map(|(_, value)| value.as_array())
        .flatten()
        .filter_map(|file| file.get("id")?.as_str())
        .collect();
    let files = files::origins_on(conn, &opened.org, &file_ids.into_iter().collect::<Vec<_>>())?;
    let positions = tasks
        .iter()
        .chain(&waiting)
        .filter_map(|task| task.work.as_ref())
        .flat_map(|work| &work.people)
        .filter_map(|person| Some((person.user_id.clone(), opened.org.position_name(&person.user_id)?)))
        .collect();
    let step_names: HashMap<&str, &str> = opened
        .case
        .iter()
        .flat_map(|case| crate::processes::model::all_nodes(&case.model))
        .map(|node| (node.id.as_str(), node.name.as_str()))
        .collect();
    let later = if full { rights.later() } else { Vec::new() }
        .into_iter()
        .filter_map(|(section, step)| {
            let section = form.sections.iter().find(|own| own.id == section)?;
            Some(ProcessRecordLater {
                section: section.name.clone(),
                icon: section.icon.clone(),
                step: step_names.get(step)?.to_string(),
            })
        })
        .collect();
    let steps = match &opened.case {
        Some(case) => super::steps::steps_on(conn, record, case, &opened.org)?,
        None => Vec::new(),
    };
    Ok(Some(ProcessRecordView {
        record: record.reference(),
        revision: record.revision,
        title: record.title.clone(),
        subtitle: record.subtitle.clone(),
        author: ProcessOptionUser {
            user_id: record.author.clone(),
            display_name: opened.org.name(&record.author),
        },
        created_at_ms: record.created_at_ms,
        updated_at_ms: record.updated_at_ms,
        status: record.status,
        stage: record.stage.clone(),
        process_name: opened.case.as_ref().and_then(|case| case.process_name.clone()),
        instance_id: record.instance_id.clone(),
        full,
        can_start: full && rights.may_start(),
        can_comment: sees_comments && !is_ended(record.status),
        steps,
        tasks,
        waiting,
        sections,
        later,
        comments: if sees_comments {
            comments_on(conn, actor, &record.id, &opened.org)?
        } else {
            Vec::new()
        },
        actions: form
            .actions
            .iter()
            .filter(|action| full && rights.may_act(&action.id))
            .map(|action| action.id.clone())
            .collect(),
        log: if full { log_on(conn, record, opened.case.as_ref(), &opened.org)? } else { Vec::new() },
        names,
        positions,
        files,
        form,
    }))
}

fn comments_on(
    conn: &Connection,
    actor: &ProcessActor,
    record_id: &str,
    org: &OrgDay,
) -> Result<Vec<ProcessRecordComment>> {
    let mut statement = conn.prepare_cached(
        "SELECT comment_id,user_id,at_ms,text FROM app_form_comments WHERE record_id=?1 \
         ORDER BY at_ms DESC,rowid DESC LIMIT ?2",
    )?;
    let mut comments = statement
        .query_map(params![record_id, MAX_COMMENTS], |row| {
            let user_id: String = row.get(1)?;
            Ok(ProcessRecordComment {
                comment_id: row.get(0)?,
                name: org.name(&user_id),
                own: user_id == actor.user_id,
                user_id,
                at_ms: row.get(2)?,
                text: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    comments.reverse();
    Ok(comments)
}

/// What happened to the record and who answered which step, oldest first. A
/// reason given with an answer is meant for the people of the record, so it is
/// part of the history.
fn log_on(
    conn: &Connection,
    record: &Record,
    case: Option<&Case>,
    org: &OrgDay,
) -> Result<Vec<ProcessRecordLogEntry>> {
    let mut statement = conn.prepare_cached(
        "SELECT at_ms,code,user_id,data_json,seq FROM app_form_log WHERE record_id=?1 \
         UNION ALL SELECT l.at_ms,'answered',l.user_id,json_object('step',t.name,'node_id',t.node_id,\
           'outcome',json_extract(l.data_json,'$.outcome'),'note',(SELECT json_extract(p.answer_json,'$.note') \
           FROM bpmn_task_people p WHERE p.user_task_id=l.user_task_id AND p.user_id=l.user_id AND p.state='done' LIMIT 1)),0 \
         FROM bpmn_task_log l JOIN bpmn_user_tasks t ON t.user_task_id=l.user_task_id \
         WHERE t.instance_id=?2 AND l.code='answered' ORDER BY 1 DESC,5 DESC LIMIT ?3",
    )?;
    let label = |data: &Value| -> Option<String> {
        let node = crate::processes::model::all_nodes(&case?.model).into_iter().find(|node| data["node_id"] == node.id.as_str())?;
        let ProcessNodeKind::UserTask { work: Some(work), .. } = &node.kind else { return None };
        work.outcomes.iter().find(|outcome| data["outcome"] == outcome.id.as_str()).map(|outcome| outcome.label.clone())
    };
    let mut rows = statement.query(params![record.id, record.instance_id, MAX_LOG])?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next()? {
        let user_id: Option<String> = row.get(2)?;
        let mut data: Value = serde_json::from_str(&row.get::<_, String>(3)?)?;
        if let Some(label) = label(&data) {
            data["outcome"] = Value::String(label);
        }
        entries.push(ProcessRecordLogEntry {
            at_ms: row.get(0)?,
            code: row.get(1)?,
            name: user_id.as_deref().map(|id| org.name(id)),
            user_id,
            data,
        });
    }
    entries.reverse();
    Ok(entries)
}

/// The record for a reader, read at one moment.
pub(super) fn get(
    pool: &DbPool,
    actor: &ProcessActor,
    locale: &str,
    target: &ProcessRecordTarget,
    if_revision: Option<u64>,
) -> Result<(Option<ProcessRecordView>, bool)> {
    let addon_id = repository::read_snapshot(pool, |conn| match target {
        ProcessRecordTarget::Record(reference) => Ok(Some(reference.addon_id.clone())),
        ProcessRecordTarget::Task { instance_id, .. } => {
            Ok(store::by_instance(conn, instance_id)?.map(|record| record.addon_id))
        }
    })?;
    let texts = addon_id.map(|id| catalog::texts(pool, &id, locale)).unwrap_or_default();
    repository::read_snapshot(pool, |conn| {
        let opened = open_on(conn, actor, target)?;
        if if_revision == Some(opened.record.revision) {
            return Ok((None, true));
        }
        Ok((view_on(conn, actor, &opened, &texts)?, false))
    })
}
