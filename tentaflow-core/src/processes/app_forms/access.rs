// ============ File: app_forms/access.rs - who may open a record and what of it they see and change ============

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::{Map, Value};
use tentaflow_protocol::processes::{
    ProcessApplication, ProcessBystander, ProcessModel, ProcessNodeKind, ProcessRecordStatus,
    ProcessTaskFieldMode,
};

use super::catalog;
use super::rules::{holds, Facts};
use super::store::{is_ended, Record};
use crate::addon::process_forms::{FormVisibility, ProcessForm};
use crate::processes::human_tasks::{self, OrgDay};
use crate::processes::model::all_nodes;
use crate::processes::repository::{self, ProcessActor};
use crate::services::org_structure::query::SeatScope;

/// Whether the actor may run a process they do not own: it is bound to a form
/// of their organization, or a case of theirs that belongs to a record already
/// runs in it, or either of these calls it as a subprocess. The binding is the
/// administrator's consent; without one only the owner runs a process.
pub(crate) fn definition_runs_for_on(
    conn: &Connection,
    actor: &ProcessActor,
    definition_id: &str,
) -> Result<bool> {
    Ok(conn.query_row(
        "WITH RECURSIVE runs(definition_id) AS (\
         SELECT b.definition_id FROM app_form_bindings b JOIN bpmn_definitions d \
           ON d.definition_id=b.definition_id AND d.org_id=b.org_id WHERE b.org_id=?1 \
         UNION SELECT i.definition_id FROM app_form_records r JOIN bpmn_instances i ON i.instance_id=r.instance_id \
           WHERE r.org_id=?1 AND i.org_id=?1 AND i.initiator_user_id=?2 \
         UNION SELECT c.called_definition_id FROM bpmn_call_dependencies c JOIN runs ON runs.definition_id=c.definition_id) \
         SELECT EXISTS(SELECT 1 FROM runs WHERE definition_id=?3)",
        params![actor.org_id, actor.user_id, definition_id],
        |row| row.get(0),
    )?)
}

/// The case behind a record, or the process that will run for it.
pub(super) struct Case {
    pub process_name: Option<String>,
    pub model: Rc<ProcessModel>,
    pub values: Value,
    pub status: ProcessRecordStatus,
    /// Steps the case has left.
    pub done: HashSet<String>,
    /// Fields an open task is filling in now.
    pub locked: HashSet<String>,
}

fn empty() -> Value {
    Value::Object(Map::new())
}

/// Models of pinned versions, read once however many records run in them.
#[derive(Default)]
pub(super) struct Models(HashMap<(String, u32), Rc<ProcessModel>>);

impl Models {
    fn of(&mut self, conn: &Connection, definition_id: &str, version: u32) -> Result<Rc<ProcessModel>> {
        let key = (definition_id.to_string(), version);
        if let Some(model) = self.0.get(&key) {
            return Ok(model.clone());
        }
        let model = Rc::new(repository::current_version_model_on(conn, definition_id, version)?);
        self.0.insert(key, model.clone());
        Ok(model)
    }
}

impl Case {
    pub fn of_instance(conn: &Connection, instance_id: &str, models: &mut Models) -> Result<Self> {
        let (definition_id, version, status, variables, name): (String, u32, String, String, String) =
            conn.query_row(
                "SELECT i.definition_id,i.version,i.status,i.variables_json,d.name FROM bpmn_instances i \
                 JOIN bpmn_definitions d ON d.definition_id=i.definition_id WHERE i.instance_id=?1",
                [instance_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )?;
        let mut case = Self {
            process_name: Some(name),
            model: models.of(conn, &definition_id, version)?,
            values: serde_json::from_str(&variables)?,
            status: match status.as_str() {
                "completed" => ProcessRecordStatus::Completed,
                "cancelled" | "error" => ProcessRecordStatus::Cancelled,
                "incident" => ProcessRecordStatus::Halted,
                _ => ProcessRecordStatus::Running,
            },
            done: done_steps_on(conn, instance_id)?,
            locked: HashSet::new(),
        };
        case.locked = case.locked_on(conn, instance_id)?;
        Ok(case)
    }

    /// The bound process before its case starts: its rules already say what is
    /// shown, no step is behind.
    pub fn before_start(name: String, model: Rc<ProcessModel>) -> Self {
        Self {
            process_name: Some(name),
            model,
            values: empty(),
            status: ProcessRecordStatus::Ready,
            done: HashSet::new(),
            locked: HashSet::new(),
        }
    }

    fn application(&self) -> Option<&ProcessApplication> {
        self.model.application.as_ref()
    }

    /// Fields of the form the process keeps the values of.
    pub fn form_field_ids(&self) -> impl Iterator<Item = &str> {
        self.model.fields.iter().filter(|field| field.section.is_some()).map(|field| field.id.as_str())
    }

    fn locked_on(&self, conn: &Connection, instance_id: &str) -> Result<HashSet<String>> {
        let mut statement = conn.prepare_cached(
            "SELECT node_id FROM bpmn_user_tasks WHERE instance_id=?1 AND status='open'",
        )?;
        let open: HashSet<String> = statement
            .query_map([instance_id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(all_nodes(&self.model)
            .into_iter()
            .filter(|node| open.contains(&node.id))
            .filter_map(|node| match &node.kind {
                ProcessNodeKind::UserTask { work: Some(work), .. } => Some(work),
                _ => None,
            })
            .flat_map(|work| &work.form)
            .filter(|entry| entry.mode != ProcessTaskFieldMode::ReadOnly)
            .map(|entry| entry.field_id.clone())
            .collect())
    }

    /// The stage of the step the case reached last among those that set one.
    pub fn stage_on(&self, conn: &Connection, instance_id: &str) -> Result<Option<String>> {
        let stages = self.application().map(|app| app.stages.as_slice()).unwrap_or_default();
        if stages.is_empty() {
            return Ok(None);
        }
        let mut statement = conn.prepare_cached(
            "SELECT node_id FROM bpmn_tokens WHERE instance_id=?1 ORDER BY created_at_ms DESC,rowid DESC",
        )?;
        let mut rows = statement.query([instance_id])?;
        while let Some(row) = rows.next()? {
            let node_id: String = row.get(0)?;
            if let Some(at) = stages.iter().find(|at| at.node_id == node_id) {
                return Ok(Some(at.stage.clone()));
            }
        }
        Ok(None)
    }
}

/// A waiting step swaps the token it was reached with for one it waits on, so a
/// used token alone does not say the case has left it; closing the case cancels
/// the one it waits on, and the step stays without an answer.
pub(crate) fn done_steps_on(conn: &Connection, instance_id: &str) -> Result<HashSet<String>> {
    let mut statement = conn.prepare_cached(
        "SELECT node_id FROM bpmn_tokens WHERE instance_id=?1 GROUP BY node_id \
         HAVING SUM(status='consumed')>0 AND SUM(status IN ('ready','waiting','joining'))=0 \
         AND MAX(CASE status WHEN 'consumed' THEN rowid END)>MAX(CASE status WHEN 'cancelled' THEN rowid ELSE 0 END)",
    )?;
    let done = statement
        .query_map([instance_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(done)
}

/// On what ground somebody opens a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ground {
    /// The record itself.
    Record,
    /// Only the open task they have in its case.
    Task,
}

/// Answers "may this person open it" for many records of one form.
pub(super) struct Gate<'a> {
    pub actor: &'a ProcessActor,
    org: &'a OrgDay,
    sees_addon: bool,
    is_admin: bool,
    superior_of: HashMap<String, bool>,
}

impl<'a> Gate<'a> {
    pub fn on(
        conn: &Connection,
        actor: &'a ProcessActor,
        org: &'a OrgDay,
        addon_id: &str,
    ) -> Result<Self> {
        Ok(Self {
            actor,
            org,
            sees_addon: catalog::sees_addon_on(conn, actor, addon_id)?,
            is_admin: repository::actor_administers_on(conn, actor)?,
            superior_of: HashMap::new(),
        })
    }

    pub fn opens(&mut self, record: &Record, form: &ProcessForm) -> bool {
        if !self.sees_addon {
            return false;
        }
        if record.author == self.actor.user_id
            || self.is_admin
            || form.visibility == FormVisibility::Everyone
        {
            return true;
        }
        let (org, reader) = (self.org, self.actor.user_id.as_str());
        *self.superior_of.entry(record.author.clone()).or_insert_with(|| {
            org.snap.is_subordinate_of(&record.author, reader, SeatScope::Primary)
        })
    }

    pub fn ground_on(
        &mut self,
        conn: &Connection,
        record: &Record,
        form: &ProcessForm,
    ) -> Result<Option<Ground>> {
        if self.opens(record, form) {
            return Ok(Some(Ground::Record));
        }
        let Some(instance_id) = &record.instance_id else { return Ok(None) };
        Ok(human_tasks::open_part_on(conn, instance_id, &self.actor.user_id)?.then_some(Ground::Task))
    }
}

/// What a person without a task sees and may do with a record.
pub(super) struct Rights<'a> {
    form: &'a ProcessForm,
    case: Option<&'a Case>,
    /// Values the conditions are judged on.
    values: &'a Value,
    rules: Option<&'a ProcessBystander>,
    is_author: bool,
    is_admin: bool,
    status: ProcessRecordStatus,
}

impl<'a> Rights<'a> {
    pub fn of(
        form: &'a ProcessForm,
        record: &'a Record,
        case: Option<&'a Case>,
        gate: &Gate<'_>,
    ) -> Self {
        let is_author = record.author == gate.actor.user_id;
        let rules = case.and_then(Case::application).map(|app| {
            if is_author {
                &app.author
            } else {
                &app.others
            }
        });
        Self {
            form,
            case,
            values: &record.values,
            rules,
            is_author,
            is_admin: gate.is_admin,
            status: record.status,
        }
    }

    fn holds(&self, condition: &tentaflow_protocol::processes::ProcessCaseCondition) -> bool {
        static NOTHING: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
        let done = self.case.map_or_else(|| NOTHING.get_or_init(HashSet::new), |case| &case.done);
        holds(condition, &Facts { values: self.values, done })
    }

    /// Once the case is over there is nothing left to wait for, so a condition
    /// hides no more; what is never shown stays hidden.
    pub fn sees(&self, section: &str) -> bool {
        let Some(rules) = self.rules else { return true };
        !rules.hidden.iter().any(|id| id == section)
            && (is_ended(self.status)
                || rules.when.iter().filter(|rule| rule.section == section).all(|rule| self.holds(&rule.when)))
    }

    pub fn sees_field(&self, field_id: &str) -> bool {
        self.form
            .fields()
            .find(|(_, field)| field.id == field_id)
            .is_some_and(|(section, _)| self.sees(&section.id))
    }

    pub fn may_edit(&self, field_id: &str) -> bool {
        if !self.sees_field(field_id) {
            return false;
        }
        match self.status {
            // Nobody steers the record yet, so it is its author's.
            ProcessRecordStatus::Plain | ProcessRecordStatus::Ready => self.is_author || self.is_admin,
            ProcessRecordStatus::Running | ProcessRecordStatus::Halted => {
                self.rules.is_some_and(|rules| {
                    rules.edit.iter().any(|grant| {
                        grant.field_id == field_id
                            && grant.when.as_ref().is_none_or(|when| self.holds(when))
                    })
                }) && self.case.is_some_and(|case| !case.locked.contains(field_id))
            }
            ProcessRecordStatus::Completed | ProcessRecordStatus::Cancelled => false,
        }
    }

    /// Buttons end a running case; without one there is nothing to end.
    pub fn may_act(&self, action_id: &str) -> bool {
        matches!(self.status, ProcessRecordStatus::Running | ProcessRecordStatus::Halted)
            && self.form.actions.iter().any(|action| action.id == action_id)
            && self.rules.is_some_and(|rules| {
                !rules.actions_off.iter().any(|id| id == action_id)
                    && rules
                        .actions_when
                        .iter()
                        .filter(|rule| rule.action == action_id)
                        .all(|rule| self.holds(&rule.when))
            })
    }

    /// A record made before a process was bound is an ordinary card until its
    /// author starts the case.
    pub fn may_start(&self) -> bool {
        matches!(self.status, ProcessRecordStatus::Plain | ProcessRecordStatus::Ready)
            && self.case.is_some()
            && (self.is_author || self.is_admin)
    }

    /// Whoever sees the comments may add one.
    pub fn may_comment(&self) -> bool {
        self.form.sections.iter().any(|section| section.comments && self.sees(&section.id))
    }

    /// Sections that show up once the case leaves a step.
    pub fn later(&self) -> Vec<(&str, &str)> {
        let Some(rules) = self.rules.filter(|_| !is_ended(self.status)) else { return Vec::new() };
        rules
            .when
            .iter()
            .filter(|rule| !rules.hidden.contains(&rule.section) && !self.holds(&rule.when))
            .filter_map(|rule| Some((rule.section.as_str(), catalog::waits_for_step(&rule.when)?)))
            .collect()
    }
}
