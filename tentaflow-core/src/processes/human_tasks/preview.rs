// ============ File: human_tasks/preview.rs - the lists the editor picks from, and who would get a task today ============

use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use std::collections::HashSet;
use tentaflow_protocol::processes::{
    ProcessFieldSpec, ProcessOptionUser, ProcessOrgRoleOption, ProcessOrgUnitOption,
    ProcessOrgUnitTypeOption, ProcessPayload, ProcessPreviewPerson, ProcessTaskEscalateTo,
    ProcessTaskMany, ProcessTaskWork, ProcessWorkCalendar,
};

use super::deadlines::{self, Deadlines};
use super::refusal::TaskRefusal;
use super::resolve::{chooser, members_on, reason, resolve, superior, Case, Chosen, OrgDay};
use super::spec;
use crate::processes::repository::ProcessActor;
use crate::services::org_structure::{repo, Subject};

/// People one preview may set aside to see who is next.
const MAX_AWAY: usize = 200;

pub(crate) fn options_on(conn: &Connection, org_id: &str) -> Result<ProcessPayload> {
    let org = OrgDay::today(conn, org_id)?;
    let units = org
        .snap
        .units
        .iter()
        .map(|unit| ProcessOrgUnitOption {
            unit_id: unit.unit_id.clone(),
            name: unit.name.clone(),
            parent_unit_id: unit.parent_unit_id.clone(),
            type_id: unit.type_id.clone(),
            head_name: unit.head_position_id.as_deref().and_then(|head| {
                org.snap.holders_of(head).find_map(|holder| match &holder.subject {
                    Subject::User(id) => Some(org.name(id)),
                    Subject::External(_) => None,
                })
            }),
        })
        .collect();
    let mut statement = conn.prepare(
        "SELECT id,slug,name_translations FROM role_catalog WHERE org_id=?1 AND is_active=1 ORDER BY slug",
    )?;
    let mut rows = statement.query([org_id])?;
    let mut roles = Vec::new();
    while let Some(row) = rows.next()? {
        let names: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let slug: String = row.get(1)?;
        // The request carries no language; the client knows the id and may
        // show the name in its own.
        let name = ["pl", "en"]
            .iter()
            .find_map(|locale| names.get(locale)?.as_str().filter(|name| !name.is_empty()))
            .unwrap_or(&slug);
        roles.push(ProcessOrgRoleOption { role_id: row.get(0)?, name: name.to_string() });
    }
    Ok(ProcessPayload::PeopleOptionsResponse {
        units,
        roles,
        unit_types: repo::unit_types_in(conn, org_id)?
            .into_iter()
            .map(|kind| ProcessOrgUnitTypeOption { type_id: kind.id, name: kind.name })
            .collect(),
        users: members_on(conn, org_id)?
            .into_iter()
            .map(|(user_id, display_name)| ProcessOptionUser { user_id, display_name })
            .collect(),
    })
}

pub(crate) struct Question<'a> {
    pub work: &'a ProcessTaskWork,
    pub fields: &'a [ProcessFieldSpec],
    pub variables: &'a Value,
    pub starter_user_id: Option<&'a str>,
    pub away_user_ids: &'a [String],
    pub calendar: Option<&'a ProcessWorkCalendar>,
    pub timezone: Option<&'a str>,
}

/// Who would get the task if it opened now. Only today is asked about, so an
/// absence of another day cannot be read out of the answer.
pub(crate) fn preview_on(
    conn: &Connection,
    actor: &ProcessActor,
    question: &Question<'_>,
    now_ms: i64,
) -> Result<ProcessPayload> {
    spec::check_draft_fields(question.fields)?;
    spec::check_draft_work(question.work)?;
    crate::processes::model::validate_variables(question.variables)?;
    if question.away_user_ids.len() > MAX_AWAY {
        return Err(TaskRefusal::invalid("work_too_many").into());
    }
    let mut org = OrgDay::today(conn, &actor.org_id)?;
    org.avail = org.avail.with_away(question.away_user_ids.iter().map(String::as_str));
    let work = question.work;
    let starter = question.starter_user_id.unwrap_or(&actor.user_id);
    let case = Case { variables: question.variables, starter };
    let excluded = if work.who.not_starter { starter } else { "" };
    let owner = actor.user_id.as_str();

    let mut found = resolve(&org, &work.who, &case);
    let picks = work.who.many == ProcessTaskMany::HeadAssigns && !found.people.is_empty();
    let chosen_by =
        picks.then(|| chooser(&org, &found.people, excluded, owner)).flatten();
    if picks && chosen_by.is_none() {
        found.trace.push(reason::<String>(false, "chooser_missing", []));
    }

    let deadlines = match &work.due {
        None => Deadlines::default(),
        Some(due) => {
            let pin =
                deadlines::calendar_of(None, question.calendar, question.timezone, &org.timezone)?;
            deadlines::plan(&pin, due, question.variables, now_ms)?
        }
    };
    let asked = chosen_by.as_deref().or(found.people.first().map(|p| p.user_id.as_str()));
    let in_task: HashSet<String> = match &chosen_by {
        Some(user_id) => HashSet::from([user_id.clone()]),
        None => found.people.iter().map(|p| p.user_id.clone()).collect(),
    };
    let escalate_to = work
        .due
        .as_ref()
        .filter(|due| due.escalate_after_days.is_some())
        .zip(asked)
        .and_then(|(due, asked)| match due.escalate_to {
            ProcessTaskEscalateTo::Manager => superior(&org, asked, excluded, &in_task),
            ProcessTaskEscalateTo::ProcessOwner => Some(Chosen {
                user_id: owner.to_string(),
                covering_user_id: None,
            })
            .filter(|owner| owner.user_id != excluded && !in_task.contains(&owner.user_id)),
        });

    let shown = |org: &OrgDay, person: &Chosen| ProcessPreviewPerson {
        user_id: person.user_id.clone(),
        name: org.name(&person.user_id),
        position: org.position_name(&person.user_id),
        covering_name: person.covering_user_id.as_deref().map(|id| org.name(id)),
    };
    let people: Vec<_> = found.people.iter().map(|person| shown(&org, person)).collect();
    let chosen_by = chosen_by
        .map(|user_id| shown(&org, &Chosen { user_id, covering_user_id: None }));
    let escalate_to = escalate_to.map(|person| shown(&org, &person));
    let next = match found.people.first() {
        None => None,
        Some(first) => {
            org.avail = org.avail.with_away([first.user_id.as_str()]);
            resolve(&org, &work.who, &case)
                .people
                .iter()
                .find(|person| person.user_id != first.user_id)
                .map(|person| shown(&org, person))
        }
    };
    Ok(ProcessPayload::TaskPeoplePreviewResponse {
        people,
        chooser: chosen_by,
        next,
        matched_step: found.matched_step,
        trace: found.trace,
        due_at_ms: deadlines.due_at_ms,
        remind_at_ms: deadlines.remind_at_ms,
        escalate_at_ms: deadlines.escalate_at_ms,
        escalate_to,
    })
}
