// ============ File: human_tasks/store.rs - people, answers, log and notices of a task, beside the engine's own row ============
//
// A task has one or more PLACES, each filled by one answer. A task for the
// first who takes it, or for the one a superior picks, has one place; a task in
// which everybody does their part has one per person. A place nobody can fill
// is what "unassigned" means. Going higher adds a person to a place instead of
// replacing the one who is there.

use std::collections::HashSet;

use anyhow::{bail, ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use tentaflow_protocol::processes::{
    ProcessFieldSpec, ProcessTaskEscalateTo, ProcessTaskMany, ProcessTaskPersonState,
    ProcessTaskWork,
};

use super::deadlines::Deadlines;
use super::form::{self, Answer, Given};
use super::refusal::TaskRefusal;
use super::resolve::{chooser, resolve, superior, Case, Chosen, OrgDay};
use crate::processes::app_forms::files::{self, CaseDirectory};

/// Everything the layer knows of one task besides its own rows.
pub(crate) struct TaskContext {
    pub org_id: String,
    pub task_id: String,
    pub starter: String,
    /// Owner of the process definition.
    pub owner: String,
    pub work: ProcessTaskWork,
    pub fields: Vec<ProcessFieldSpec>,
    /// The case as the task sees it; null once the task is closed.
    pub variables: Value,
    /// Steps the case has left; read only when a section of the task asks.
    pub done: HashSet<String>,
    /// The case belongs to a record of an application form, and with it the
    /// rules of what its starter sees.
    pub has_record: bool,
    /// What files of the case are filed under.
    pub case_id: String,
    pub before: Option<StepBefore>,
}

/// The task the case came from straight to this one, answered with a note.
pub(crate) struct StepBefore {
    pub task_id: String,
    pub step: String,
    pub outcome: String,
    pub note: String,
}

impl TaskContext {
    /// Who may never do or hand out this task. Empty excludes nobody.
    pub fn excluded(&self) -> &str {
        if self.work.who.not_starter {
            &self.starter
        } else {
            ""
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Does the task.
    Performer,
    /// May be picked by the chooser; until then has no part in the task.
    Candidate,
    /// Picks the performer.
    Chooser,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Performer => "performer",
            Self::Candidate => "candidate",
            Self::Chooser => "chooser",
        }
    }
}

fn state_text(state: ProcessTaskPersonState) -> &'static str {
    match state {
        ProcessTaskPersonState::Offered => "offered",
        ProcessTaskPersonState::Working => "working",
        ProcessTaskPersonState::Done => "done",
        ProcessTaskPersonState::Released => "released",
    }
}

#[derive(Debug, Clone)]
pub(super) struct Person {
    pub place: u32,
    pub user_id: String,
    pub role: Role,
    pub state: ProcessTaskPersonState,
    pub covering_user_id: Option<String>,
    pub escalated: bool,
    /// Named by hand, not found by the rule.
    pub answer: Option<Answer>,
    pub answered_at_ms: Option<i64>,
    /// An active member of the organization.
    pub active: bool,
}

impl Person {
    /// Can still act: a closed account holds no place.
    pub fn is_live(&self) -> bool {
        self.role != Role::Candidate
            && self.active
            && matches!(
                self.state,
                ProcessTaskPersonState::Offered | ProcessTaskPersonState::Working
            )
    }

    fn holds(&self, role: Role, state: ProcessTaskPersonState) -> bool {
        self.role == role && self.state == state
    }
}

pub(super) struct TaskState {
    pub places: u32,
    pub open: bool,
    pub unassigned: bool,
    pub deadlines: Deadlines,
    pub people: Vec<Person>,
}

/// True while a place of the task `w` has neither an answer nor anybody who can
/// give one. The one definition, used by the lists and by a single task.
pub(super) const UNASSIGNED_SQL: &str = "(w.closed_at_ms IS NULL AND w.places>(\
    SELECT COUNT(DISTINCT p.place) FROM bpmn_task_people p WHERE p.user_task_id=w.user_task_id AND (\
    (p.role='performer' AND p.state='done') OR \
    (p.role<>'candidate' AND p.state IN ('offered','working') AND EXISTS(\
    SELECT 1 FROM user_accounts u JOIN org_memberships m ON m.user_id=u.id \
    WHERE u.id=p.user_id AND u.is_active=1 AND m.org_id=w.org_id)))))";

/// The tasks of an instance that give a user a reason to read it: open ones
/// they have a part in, and any they answered. The one definition, used by the
/// instance list and by a single instance.
pub(crate) fn reader_sql(instance: &str, user: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM bpmn_task_people p \
         JOIN bpmn_user_tasks t ON t.user_task_id=p.user_task_id \
         WHERE t.instance_id={instance} AND p.user_id={user} AND p.role<>'candidate' \
         AND ((t.status='open' AND p.state<>'released') OR (p.role='performer' AND p.state='done')))"
    )
}

pub(crate) fn reads_instance_on(conn: &Connection, instance_id: &str, user_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        &format!("SELECT {}", reader_sql("?1", "?2")),
        params![instance_id, user_id],
        |row| row.get(0),
    )?)
}

pub(super) fn load(conn: &Connection, task_id: &str) -> Result<Option<TaskState>> {
    let header = conn
        .query_row(
            &format!(
                "SELECT w.places,w.closed_at_ms IS NULL,{UNASSIGNED_SQL},w.due_at_ms,w.remind_at_ms,w.escalate_at_ms \
                 FROM bpmn_task_work w WHERE w.user_task_id=?1"
            ),
            [task_id],
            |row| {
                Ok(TaskState {
                    places: row.get(0)?,
                    open: row.get(1)?,
                    unassigned: row.get(2)?,
                    deadlines: Deadlines {
                        due_at_ms: row.get(3)?,
                        remind_at_ms: row.get(4)?,
                        escalate_at_ms: row.get(5)?,
                    },
                    people: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut state) = header else { return Ok(None) };
    let mut statement = conn.prepare(
        "SELECT p.place,p.user_id,p.role,p.state,p.covering_user_id,p.escalated,p.answer_json,p.answered_at_ms,\
         EXISTS(SELECT 1 FROM user_accounts u JOIN org_memberships m ON m.user_id=u.id WHERE u.id=p.user_id AND u.is_active=1 AND m.org_id=w.org_id) \
         FROM bpmn_task_people p JOIN bpmn_task_work w ON w.user_task_id=p.user_task_id \
         WHERE p.user_task_id=?1 ORDER BY p.place,p.ord",
    )?;
    let mut rows = statement.query([task_id])?;
    while let Some(row) = rows.next()? {
        let role = match row.get::<_, String>(2)?.as_str() {
            "performer" => Role::Performer,
            "candidate" => Role::Candidate,
            "chooser" => Role::Chooser,
            other => bail!("unknown task role {other}"),
        };
        let person_state = match row.get::<_, String>(3)?.as_str() {
            "offered" => ProcessTaskPersonState::Offered,
            "working" => ProcessTaskPersonState::Working,
            "done" => ProcessTaskPersonState::Done,
            "released" => ProcessTaskPersonState::Released,
            other => bail!("unknown task person state {other}"),
        };
        state.people.push(Person {
            place: row.get(0)?,
            user_id: row.get(1)?,
            role,
            state: person_state,
            covering_user_id: row.get(4)?,
            escalated: row.get(5)?,
            answer: row
                .get::<_, Option<String>>(6)?
                .map(|text| serde_json::from_str(&text))
                .transpose()?,
            answered_at_ms: row.get(7)?,
            active: row.get(8)?,
        });
    }
    Ok(Some(state))
}

impl TaskState {
    fn answered(&self, place: u32) -> bool {
        self.people
            .iter()
            .any(|p| p.place == place && p.holds(Role::Performer, ProcessTaskPersonState::Done))
    }

    /// People still expected to do something, in the order they were asked.
    pub fn waiting(&self) -> impl Iterator<Item = &Person> {
        self.people.iter().filter(|p| p.is_live() && !self.answered(p.place))
    }

    fn mine<'a>(&'a self, user_id: &'a str, role: Role) -> impl Iterator<Item = &'a Person> {
        self.waiting().filter(move |p| p.user_id == user_id && p.role == role)
    }

    /// Whoever has the only place of the task and is not `user_id`.
    pub fn taken_by_other(&self, user_id: &str) -> Option<&Person> {
        self.waiting().find(|p| {
            p.role == Role::Performer
                && p.state == ProcessTaskPersonState::Working
                && p.user_id != user_id
        })
    }

    /// Why this person may not finish the task now, or `None` when they may.
    /// Somebody added by an escalation acts beside the person who has it.
    pub fn refusal_to_finish(&self, user_id: &str, org: Option<&OrgDay>) -> Option<TaskRefusal> {
        let name = |user: &str| org.map_or_else(|| user.to_string(), |org| org.name(user));
        if !self.open {
            return Some(TaskRefusal::denied("task_closed"));
        }
        let Some(own) = self.mine(user_id, Role::Performer).next() else {
            let answered = self.people.iter().any(|p| {
                p.user_id == user_id && p.holds(Role::Performer, ProcessTaskPersonState::Done)
            });
            if answered {
                return Some(TaskRefusal::denied("task_answered"));
            }
            if self.mine(user_id, Role::Chooser).next().is_some() {
                return Some(TaskRefusal::denied("task_waits_for_choice"));
            }
            return Some(TaskRefusal::denied("task_not_yours"));
        };
        if own.state == ProcessTaskPersonState::Working || own.escalated {
            return None;
        }
        self.taken_by_other(user_id)
            .map(|other| TaskRefusal::denied("task_taken").with("person", name(&other.user_id)))
    }

    pub fn can_take(&self, user_id: &str, many: ProcessTaskMany) -> bool {
        self.open
            && many == ProcessTaskMany::First
            && self.mine(user_id, Role::Performer).any(|p| {
                p.state == ProcessTaskPersonState::Offered
                    && (p.escalated || self.taken_by_other(user_id).is_none())
            })
    }

    pub fn can_release(&self, user_id: &str) -> bool {
        self.open
            && self
                .mine(user_id, Role::Performer)
                .any(|p| p.state == ProcessTaskPersonState::Working)
    }

    pub fn may_choose(&self, user_id: &str) -> bool {
        self.open && self.mine(user_id, Role::Chooser).next().is_some()
    }

    /// Whom the person may name: a chooser picks among the candidates or
    /// themselves, whoever minds the queue picks any member with no part in it.
    pub fn assignable(
        &self,
        user_id: &str,
        minds_queue: bool,
        excluded: &str,
        members: &[(String, String)],
    ) -> Vec<(String, String)> {
        let chooses = self.may_choose(user_id);
        if !chooses && !(self.open && self.unassigned && minds_queue) {
            return Vec::new();
        }
        members
            .iter()
            .filter(|(member, _)| {
                if chooses {
                    member == user_id
                        || self
                            .people
                            .iter()
                            .any(|p| p.role == Role::Candidate && p.user_id == *member)
                } else {
                    member != excluded
                        && !self.people.iter().any(|p| {
                            p.role == Role::Performer
                                && p.user_id == *member
                                && p.state != ProcessTaskPersonState::Released
                        })
                }
            })
            .cloned()
            .collect()
    }
}

fn add_person(
    conn: &Connection,
    task_id: &str,
    person: &Chosen,
    place: u32,
    role: Role,
    state: ProcessTaskPersonState,
    escalated: bool,
    assigned: bool,
) -> Result<()> {
    // Somebody who gave a task back may be handed it again.
    conn.execute(
        "INSERT INTO bpmn_task_people(user_task_id,place,role,user_id,ord,state,covering_user_id,escalated,assigned) \
         VALUES(?1,?2,?3,?4,(SELECT COALESCE(MAX(ord),0)+1 FROM bpmn_task_people WHERE user_task_id=?1),?5,?6,?7,?8) \
         ON CONFLICT(user_task_id,place,role,user_id) DO UPDATE SET \
         state=excluded.state,covering_user_id=excluded.covering_user_id,escalated=excluded.escalated,assigned=excluded.assigned",
        params![
            task_id,
            place,
            role.as_str(),
            person.user_id,
            state_text(state),
            person.covering_user_id,
            escalated,
            assigned
        ],
    )?;
    Ok(())
}

pub(super) fn log(
    conn: &Connection,
    task_id: &str,
    at_ms: i64,
    code: &str,
    user_id: Option<&str>,
    data: Value,
) -> Result<()> {
    conn.execute(
        "INSERT INTO bpmn_task_log(user_task_id,seq,at_ms,code,user_id,data_json) \
         VALUES(?1,(SELECT COALESCE(MAX(seq),0)+1 FROM bpmn_task_log WHERE user_task_id=?1),?2,?3,?4,?5)",
        params![task_id, at_ms, code, user_id, data.to_string()],
    )?;
    Ok(())
}

pub(super) fn notify(
    conn: &Connection,
    task_id: &str,
    user_id: &str,
    code: &str,
    at_ms: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO bpmn_task_notices(user_task_id,user_id,code,queued_at_ms) VALUES(?1,?2,?3,?4)",
        params![task_id, user_id, code, at_ms],
    )?;
    Ok(())
}

/// Tells whoever minds tasks without a performer: the owner of the process or,
/// when their account is closed, the administrators of the organization.
fn notify_queue(
    conn: &Connection,
    context: &TaskContext,
    org: &OrgDay,
    code: &str,
    at_ms: i64,
) -> Result<()> {
    let recipients = if org.avail.is_active(&context.owner) {
        vec![context.owner.clone()]
    } else {
        let mut statement = conn.prepare(
            "SELECT m.user_id FROM org_memberships m JOIN roles r ON r.role_id=m.role_id \
             JOIN user_accounts u ON u.id=m.user_id AND u.is_active=1 \
             WHERE m.org_id=?1 AND EXISTS(SELECT 1 FROM json_each(r.permissions_json) WHERE value='org.admin') \
             ORDER BY m.user_id LIMIT 20",
        )?;
        let admins = statement
            .query_map([&context.org_id], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        admins
    };
    for user_id in recipients {
        notify(conn, &context.task_id, &user_id, code, at_ms)?;
    }
    Ok(())
}

/// Finds the people of a task the engine has just opened and writes them down.
/// The team of a task everybody has a part in is fixed here: a later change of
/// the structure changes who is asked next time, not who was asked.
pub(crate) fn open_on(
    conn: &Connection,
    context: &TaskContext,
    org: &OrgDay,
    deadlines: Deadlines,
    at_ms: i64,
) -> Result<()> {
    let who = &context.work.who;
    let task_id = context.task_id.as_str();
    let mut found =
        resolve(org, who, &Case { variables: &context.variables, starter: &context.starter });
    let everyone = who.many == ProcessTaskMany::Everyone;
    let count = u32::try_from(found.people.len())?;
    let places = if everyone { (count + found.vacant).max(1) } else { 1 };
    conn.execute(
        "INSERT INTO bpmn_task_work(user_task_id,org_id,places,due_at_ms,remind_at_ms,escalate_at_ms) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            task_id,
            context.org_id,
            places,
            deadlines.due_at_ms,
            deadlines.remind_at_ms,
            deadlines.escalate_at_ms
        ],
    )?;
    log(conn, task_id, at_ms, "opened", None, json!({ "people": count, "step": found.matched_step }))?;

    let role = if who.many == ProcessTaskMany::HeadAssigns { Role::Candidate } else { Role::Performer };
    for (index, person) in found.people.iter().enumerate() {
        let place = if everyone { u32::try_from(index)? } else { 0 };
        add_person(conn, task_id, person, place, role, ProcessTaskPersonState::Offered, false, false)?;
        if role == Role::Performer {
            notify(conn, task_id, &person.user_id, "new", at_ms)?;
        }
    }
    if role == Role::Candidate && !found.people.is_empty() {
        match chooser(org, &found.people, context.excluded(), &context.owner) {
            Some(user_id) => {
                let person = Chosen { user_id, covering_user_id: None };
                add_person(conn, task_id, &person, 0, Role::Chooser, ProcessTaskPersonState::Offered, false, false)?;
                log(conn, task_id, at_ms, "chooser", None, json!({ "person_id": person.user_id }))?;
                notify(conn, task_id, &person.user_id, "choose", at_ms)?;
            }
            None => found.trace.push(super::resolve::reason::<String>(false, "chooser_missing", [])),
        }
    }
    let unassigned = load(conn, task_id)?.is_some_and(|state| state.unassigned);
    if unassigned {
        log(conn, task_id, at_ms, "unassigned", None, json!({ "trace": found.trace }))?;
        notify_queue(conn, context, org, "unassigned", at_ms)?;
    }
    Ok(())
}

fn require_state(conn: &Connection, context: &TaskContext) -> Result<TaskState> {
    match load(conn, &context.task_id)? {
        Some(state) if state.open => Ok(state),
        Some(_) => Err(TaskRefusal::denied("task_closed").into()),
        None => Err(TaskRefusal::invalid("task_without_people").into()),
    }
}

pub(super) fn take_on(
    conn: &Connection,
    context: &TaskContext,
    org: &OrgDay,
    user_id: &str,
    at_ms: i64,
) -> Result<()> {
    let state = require_state(conn, context)?;
    if state.can_release(user_id) {
        return Ok(());
    }
    if !state.can_take(user_id, context.work.who.many) {
        return Err(state
            .refusal_to_finish(user_id, Some(org))
            .unwrap_or_else(|| TaskRefusal::denied("task_not_takeable"))
            .into());
    }
    conn.execute(
        "UPDATE bpmn_task_people SET state='working' WHERE user_task_id=?1 AND user_id=?2 AND role='performer' AND state='offered'",
        params![context.task_id, user_id],
    )?;
    log(conn, &context.task_id, at_ms, "taken", Some(user_id), json!({}))
}

/// Gives the task back. Somebody the rule found is asked again with the others;
/// somebody named by hand is out, and the one who named them chooses again.
pub(super) fn release_on(
    conn: &Connection,
    context: &TaskContext,
    org: &OrgDay,
    user_id: &str,
    at_ms: i64,
) -> Result<()> {
    let task_id = context.task_id.as_str();
    if !require_state(conn, context)?.can_release(user_id) {
        return Err(TaskRefusal::denied("task_not_held").into());
    }
    conn.execute(
        "UPDATE bpmn_task_people SET state=CASE WHEN assigned=1 THEN 'released' ELSE 'offered' END \
         WHERE user_task_id=?1 AND user_id=?2 AND role='performer' AND state='working'",
        params![task_id, user_id],
    )?;
    log(conn, task_id, at_ms, "released", Some(user_id), json!({}))?;
    let state = require_state(conn, context)?;
    if state.waiting().any(|p| p.role == Role::Performer) {
        return Ok(());
    }
    conn.execute(
        "UPDATE bpmn_task_people SET state='offered' WHERE user_task_id=?1 AND role='chooser' AND state='done'",
        [task_id],
    )?;
    let state = require_state(conn, context)?;
    for person in state.waiting().filter(|p| p.role == Role::Chooser) {
        notify(conn, task_id, &person.user_id, "choose", at_ms)?;
    }
    if state.unassigned {
        log(conn, task_id, at_ms, "unassigned", None, json!({ "trace": [] }))?;
        notify_queue(conn, context, org, "unassigned", at_ms)?;
    }
    Ok(())
}

pub(super) fn assign_on(
    conn: &Connection,
    context: &TaskContext,
    minds_queue: bool,
    members: &[(String, String)],
    user_id: &str,
    target: &str,
    at_ms: i64,
) -> Result<()> {
    let task_id = context.task_id.as_str();
    let state = require_state(conn, context)?;
    let chooses = state.may_choose(user_id);
    if !chooses && !minds_queue {
        return Err(TaskRefusal::denied("task_assign_denied").into());
    }
    if !chooses && !state.unassigned {
        return Err(TaskRefusal::denied("task_has_performer").into());
    }
    if !state
        .assignable(user_id, minds_queue, context.excluded(), members)
        .iter()
        .any(|(member, _)| member == target)
    {
        return Err(TaskRefusal::invalid("task_person_not_allowed").with("user_id", target).into());
    }
    let place = (0..state.places)
        .find(|place| !state.answered(*place) && (chooses || !state.waiting().any(|p| p.place == *place)))
        .unwrap_or_default();
    // Everybody with their own part answers for themselves; the only place of
    // any other task is taken by the person it was given to.
    let given = match context.work.who.many {
        ProcessTaskMany::Everyone => ProcessTaskPersonState::Offered,
        ProcessTaskMany::First | ProcessTaskMany::HeadAssigns => ProcessTaskPersonState::Working,
    };
    let person = Chosen { user_id: target.to_string(), covering_user_id: None };
    add_person(conn, task_id, &person, place, Role::Performer, given, false, true)?;
    conn.execute(
        "UPDATE bpmn_task_people SET state='done' WHERE user_task_id=?1 AND role='chooser' AND state='offered'",
        [task_id],
    )?;
    log(conn, task_id, at_ms, "assigned", Some(user_id), json!({ "person_id": target }))?;
    if target != user_id {
        notify(conn, task_id, target, "assigned", at_ms)?;
    }
    Ok(())
}

/// Stores one person's answer. `Some` is the task's one result, once every
/// place has its answer; until then the engine hears nothing.
pub(crate) fn answer_on(
    conn: &Connection,
    context: &TaskContext,
    org: &OrgDay,
    user_id: &str,
    sent: &Value,
    at_ms: i64,
) -> Result<Option<Value>> {
    let task_id = context.task_id.as_str();
    let state = require_state(conn, context)?;
    if let Some(refusal) = state.refusal_to_finish(user_id, Some(org)) {
        return Err(refusal.into());
    }
    let directory = CaseDirectory::on(conn, org, &context.org_id, user_id, &context.case_id)?;
    let answer =
        form::check_answer(&context.work, &context.fields, &context.variables, sent, &directory)?;
    files::attach_on(conn, user_id, &context.case_id, answer.values.values())?;
    let text = serde_json::to_string(&answer)?;
    for person in state.mine(user_id, Role::Performer) {
        conn.execute(
            "UPDATE bpmn_task_people SET state='done',answer_json=?1,answered_at_ms=?2 \
             WHERE user_task_id=?3 AND place=?4 AND role='performer' AND user_id=?5",
            params![text, at_ms, task_id, person.place, user_id],
        )?;
        conn.execute(
            "UPDATE bpmn_task_people SET state='released' \
             WHERE user_task_id=?1 AND place=?2 AND role='performer' AND state IN ('offered','working')",
            params![task_id, person.place],
        )?;
    }
    log(conn, task_id, at_ms, "answered", Some(user_id), json!({ "outcome": answer.outcome }))?;

    let state = require_state(conn, context)?;
    // One person may have filled several places; they still answered once.
    let mut seen = HashSet::new();
    let answers: Vec<Given> = state
        .people
        .iter()
        .filter(|p| p.holds(Role::Performer, ProcessTaskPersonState::Done))
        .filter(|p| seen.insert(p.user_id.clone()))
        .filter_map(|p| {
            Some(Given {
                user_id: p.user_id.clone(),
                name: org.name(&p.user_id),
                answer: p.answer.clone()?,
            })
        })
        .collect();
    form::check_size(&answers)?;
    ensure!(!answers.is_empty(), "the stored answer is missing");
    let complete = (0..state.places).all(|place| state.answered(place));
    Ok(complete
        .then(|| form::merge(&context.work, &context.fields, &context.variables, &answers)))
}

/// Reminds whoever the task waits for: the person who has it, otherwise
/// everybody it was offered to. Answers how many people were told.
pub(crate) fn remind_on(conn: &Connection, context: &TaskContext, at_ms: i64) -> Result<usize> {
    let state = require_state(conn, context)?;
    let taken = context.work.who.many != ProcessTaskMany::Everyone
        && state.waiting().any(|p| p.state == ProcessTaskPersonState::Working);
    let mut told = HashSet::new();
    for person in state.waiting() {
        if (!taken || person.state == ProcessTaskPersonState::Working)
            && told.insert(person.user_id.as_str())
        {
            notify(conn, &context.task_id, &person.user_id, "reminder", at_ms)?;
        }
    }
    log(conn, &context.task_id, at_ms, "reminded", None, json!({ "people": told.len() }))?;
    Ok(told.len())
}

/// Adds the superior (or the owner of the process) to every place nobody has
/// answered. The people already there keep the task. With nobody above, no
/// other person is given the decision: the queue is told instead.
pub(super) fn escalate_on(
    conn: &Connection,
    context: &TaskContext,
    org: &OrgDay,
    to: ProcessTaskEscalateTo,
    at_ms: i64,
) -> Result<()> {
    let task_id = context.task_id.as_str();
    let state = require_state(conn, context)?;
    let in_task: HashSet<String> = state
        .people
        .iter()
        .filter(|p| p.role != Role::Candidate && p.state != ProcessTaskPersonState::Released)
        .map(|p| p.user_id.clone())
        .collect();
    let mut added = HashSet::new();
    for place in (0..state.places).filter(|place| !state.answered(*place)) {
        let waiting: Vec<&Person> = state.waiting().filter(|p| p.place == place).collect();
        let next = match to {
            ProcessTaskEscalateTo::ProcessOwner => Some(Chosen {
                user_id: context.owner.clone(),
                covering_user_id: None,
            })
            .filter(|owner| {
                org.avail.is_active(&owner.user_id)
                    && owner.user_id != context.excluded()
                    && !in_task.contains(&owner.user_id)
            }),
            ProcessTaskEscalateTo::Manager => waiting
                .iter()
                .find_map(|p| superior(org, &p.user_id, context.excluded(), &in_task)),
        };
        let Some(next) = next else { continue };
        // Nobody picked yet: the superior picks too, instead of doing the task.
        let role = if waiting.iter().any(|p| p.role == Role::Chooser) {
            Role::Chooser
        } else {
            Role::Performer
        };
        add_person(conn, task_id, &next, place, role, ProcessTaskPersonState::Offered, true, false)?;
        if added.insert(next.user_id.clone()) {
            log(conn, task_id, at_ms, "escalated", None, json!({ "person_id": next.user_id }))?;
            notify(conn, task_id, &next.user_id, "escalated", at_ms)?;
        }
    }
    if added.is_empty() {
        log(conn, task_id, at_ms, "escalation_nobody", None, json!({}))?;
        notify_queue(conn, context, org, "escalation_nobody", at_ms)?;
    }
    Ok(())
}
