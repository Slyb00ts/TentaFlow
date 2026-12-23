// ============ File: human_tasks/spec.rs - rules for a process's own fields and a task's settings, in a draft and at publication ============

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;
use rusqlite::{params, Connection};
use tentaflow_protocol::processes::{
    ProcessCaseCondition, ProcessFieldKind, ProcessFieldSpec, ProcessModel, ProcessNodeKind,
    ProcessPeopleRule,
    ProcessTaskAmount, ProcessTaskDueBasis, ProcessTaskDueUnit, ProcessTaskFieldMode,
    ProcessTaskWork, ProcessUnitSource,
};

use super::form::{field, NOTE_KEY, OUTCOME_KEY};
use super::refusal::TaskRefusal;
use super::resolve::OrgDay;

const MAX_FIELDS: usize = 100;
const MAX_FIELD_ID_BYTES: usize = 64;
const MAX_NAME_CHARS: usize = 256;
const MAX_OPTIONS: usize = 200;
const MAX_INSTRUCTION_CHARS: usize = 4_096;
const MAX_OUTCOMES: usize = 20;
const MAX_STEPS: usize = 20;
/// A year of working days or hours: beyond it the calendar has no holidays to
/// count with.
const MAX_WORKING_DAYS: u32 = 365;
const MAX_WORKING_HOURS: u32 = 2_000;

fn refuse(code: &'static str) -> TaskRefusal {
    TaskRefusal::invalid(code)
}

/// A field id is written into expressions as `vars.<id>` and `outputs.<id>`,
/// where `a-b` would read as a subtraction, so it is narrower than an element id.
fn valid_field_id(id: &str) -> bool {
    id.len() <= MAX_FIELD_ID_BYTES
        && id.starts_with(|c: char| c.is_ascii_alphabetic())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn valid_text(text: &str, limit: usize) -> bool {
    text.chars().count() <= limit && !text.chars().any(char::is_control)
}

/// What a draft must keep to: identities and sizes. A draft may be unfinished,
/// so nothing here asks for a missing choice.
pub(crate) fn check_draft_fields(fields: &[ProcessFieldSpec]) -> Result<(), TaskRefusal> {
    if fields.len() > MAX_FIELDS {
        return Err(refuse("work_too_many").with("limit", MAX_FIELDS.to_string()));
    }
    let mut seen = HashSet::new();
    for spec in fields {
        let about = |code| refuse(code).with("field_id", spec.id.clone());
        if !valid_field_id(&spec.id) || spec.id == OUTCOME_KEY || spec.id == NOTE_KEY {
            return Err(about("work_field_id"));
        }
        if !seen.insert(spec.id.as_str()) {
            return Err(about("work_field_repeated"));
        }
        if !valid_text(&spec.name, MAX_NAME_CHARS)
            || spec.options.len() > MAX_OPTIONS
            || !spec.options.iter().all(|option| valid_text(option, MAX_NAME_CHARS))
            || !spec.unit.as_deref().is_none_or(|unit| valid_text(unit, 32))
            || !spec.group.as_deref().is_none_or(|group| valid_text(group, MAX_NAME_CHARS))
            || !spec.section.as_deref().is_none_or(valid_field_id)
        {
            return Err(about("work_text"));
        }
    }
    Ok(())
}

pub(crate) fn check_draft_work(work: &ProcessTaskWork) -> Result<(), TaskRefusal> {
    let steps = work.who.amount.as_ref().map_or(0, |amount| amount.steps.len());
    if work.sees.len() > MAX_FIELDS
        || work.sections.len() > MAX_FIELDS
        || work.form.len() > MAX_FIELDS
        || work.outcomes.len() > MAX_OUTCOMES
        || steps > MAX_STEPS
    {
        return Err(refuse("work_too_many"));
    }
    if work.instructions.chars().count() > MAX_INSTRUCTION_CHARS
        || work.outcomes.iter().any(|outcome| {
            !valid_text(&outcome.id, MAX_NAME_CHARS) || !valid_text(&outcome.label, MAX_NAME_CHARS)
        })
    {
        return Err(refuse("work_text"));
    }
    let finite = |amount: &ProcessTaskAmount| {
        amount.steps.iter().all(|step| step.up_to.is_none_or(f64::is_finite))
    };
    if !work.who.amount.as_ref().is_none_or(finite) {
        return Err(refuse("work_steps_order"));
    }
    Ok(())
}

/// What a task must have before the process may run.
pub(crate) fn check_work(
    work: &ProcessTaskWork,
    model: &ProcessModel,
    output_mapping: &BTreeMap<String, String>,
) -> Result<(), TaskRefusal> {
    let fields = model.fields.as_slice();
    if !work.sections.is_empty() && model.application.is_none() {
        return Err(refuse("app_sections_without_form"));
    }
    for when in work.sections.iter().filter_map(|shown| shown.when.as_ref()) {
        check_condition(when, model)?;
    }
    let known = |id: &str| {
        field(fields, id).ok_or_else(|| refuse("work_field_unknown").with("field_id", id))
    };
    let of_kind = |id: &str, kinds: &[ProcessFieldKind]| {
        let spec = known(id)?;
        if kinds.contains(&spec.kind) {
            Ok(())
        } else {
            Err(refuse("work_field_kind").with("field_id", id))
        }
    };

    let mut seen = HashSet::new();
    for id in &work.sees {
        known(id)?;
        if !seen.insert(id) {
            return Err(refuse("work_field_repeated").with("field_id", id.clone()));
        }
    }
    let mut seen = HashSet::new();
    for entry in &work.form {
        let spec = known(&entry.field_id)?;
        let about = |code| refuse(code).with("field_id", entry.field_id.clone());
        if !seen.insert(&entry.field_id) {
            return Err(about("work_field_repeated"));
        }
        match (&entry.when, entry.mode == ProcessTaskFieldMode::RequiredWhen) {
            (Some(when), true) if when.field_id != entry.field_id => {
                known(&when.field_id)?;
            }
            (None, false) => {}
            _ => return Err(about("work_condition")),
        }
        if entry.mode == ProcessTaskFieldMode::ReadOnly {
            continue;
        }
        if spec.kind == ProcessFieldKind::Choice && spec.options.is_empty() {
            return Err(about("work_field_options"));
        }
        if output_mapping.get(&entry.field_id) != Some(&format!("outputs.{}", entry.field_id)) {
            return Err(about("work_mapping"));
        }
    }

    if work.outcomes.is_empty() {
        return Err(refuse("work_outcomes_missing"));
    }
    let mut seen = HashSet::new();
    for outcome in &work.outcomes {
        if outcome.id.is_empty() || outcome.label.trim().is_empty() || !seen.insert(&outcome.id) {
            return Err(refuse("work_outcome").with("outcome", outcome.id.clone()));
        }
    }
    // An outcome stored under the name of a field would overwrite the field.
    if !valid_field_id(&work.outcome_variable) || field(fields, &work.outcome_variable).is_some() {
        return Err(refuse("work_outcome_variable")
            .with("variable", work.outcome_variable.clone()));
    }
    if output_mapping.get(&work.outcome_variable).map(String::as_str) != Some("outputs.outcome") {
        return Err(refuse("work_mapping").with("field_id", work.outcome_variable.clone()));
    }

    let rules: Vec<&ProcessPeopleRule> = match &work.who.amount {
        None => vec![&work.who.rule],
        Some(amount) => {
            of_kind(&amount.field_id, &[ProcessFieldKind::Amount, ProcessFieldKind::Number])?;
            let limits: Vec<Option<f64>> = amount.steps.iter().map(|step| step.up_to).collect();
            let ordered = match limits.split_last() {
                Some((None, below)) => {
                    below.iter().all(Option::is_some)
                        && below.windows(2).all(|pair| pair[0] < pair[1])
                }
                _ => false,
            };
            if !ordered {
                return Err(refuse("work_steps_order"));
            }
            amount.steps.iter().map(|step| &step.rule).collect()
        }
    };
    for rule in rules {
        let unit = match rule {
            ProcessPeopleRule::UnitHead { unit } => Some(unit),
            ProcessPeopleRule::RoleInUnit { role_id, unit } => {
                if role_id.is_empty() {
                    return Err(refuse("work_role_missing"));
                }
                Some(unit)
            }
            ProcessPeopleRule::Starter if work.who.not_starter => {
                return Err(refuse("work_starter_excluded"));
            }
            ProcessPeopleRule::PeopleField { field_id } => {
                of_kind(field_id, &[ProcessFieldKind::People])?;
                None
            }
            ProcessPeopleRule::Person { user_id } if user_id.is_empty() => {
                return Err(refuse("work_person_missing"));
            }
            ProcessPeopleRule::StarterManager
            | ProcessPeopleRule::Starter
            | ProcessPeopleRule::Person { .. } => None,
        };
        match unit {
            Some(ProcessUnitSource::Fixed { unit_id }) if unit_id.is_empty() => {
                return Err(refuse("work_unit_missing"));
            }
            Some(ProcessUnitSource::Field { field_id }) => {
                of_kind(field_id, &[ProcessFieldKind::Unit])?;
            }
            _ => {}
        }
    }

    if let Some(due) = &work.due {
        let in_range = match &due.basis {
            ProcessTaskDueBasis::AfterStart { amount, unit } => {
                let limit = match unit {
                    ProcessTaskDueUnit::WorkingDays => MAX_WORKING_DAYS,
                    ProcessTaskDueUnit::WorkingHours => MAX_WORKING_HOURS,
                };
                (1..=limit).contains(amount)
            }
            ProcessTaskDueBasis::BeforeField { field_id, working_days } => {
                of_kind(field_id, &[ProcessFieldKind::Date])?;
                *working_days <= MAX_WORKING_DAYS
            }
        };
        if !in_range
            || due.remind_days_before > MAX_WORKING_DAYS
            || due.escalate_after_days.is_some_and(|days| days > MAX_WORKING_DAYS)
        {
            return Err(refuse("work_due_range"));
        }
    }
    Ok(())
}

/// Sizes only: a draft may name what does not exist yet.
pub(crate) fn check_draft_application(model: &ProcessModel) -> Result<(), TaskRefusal> {
    let Some(app) = &model.application else { return Ok(()) };
    let lists = [&app.author, &app.others].map(|rules| {
        rules.hidden.len()
            + rules.when.len()
            + rules.edit.len()
            + rules.actions_off.len()
            + rules.actions_when.len()
    });
    if lists.iter().any(|count| *count > 4 * MAX_FIELDS) || app.stages.len() > 10 * MAX_FIELDS {
        return Err(refuse("work_too_many"));
    }
    if !valid_text(&app.addon_id, MAX_NAME_CHARS) || !valid_text(&app.form_id, MAX_NAME_CHARS) {
        return Err(refuse("work_text"));
    }
    Ok(())
}

/// What the rules of an application form must have before the process may run.
/// Whether the form itself still has these sections is checked against the
/// installed addon (`app_forms::check_model_on`).
pub(crate) fn check_application(model: &ProcessModel) -> Result<(), TaskRefusal> {
    let Some(app) = &model.application else { return Ok(()) };
    if app.addon_id.is_empty() || app.form_id.is_empty() {
        return Err(refuse("app_form_missing"));
    }
    for rules in [&app.author, &app.others] {
        let conditions = rules
            .when
            .iter()
            .map(|rule| &rule.when)
            .chain(rules.actions_when.iter().map(|rule| &rule.when))
            .chain(rules.edit.iter().filter_map(|grant| grant.when.as_ref()));
        for condition in conditions {
            check_condition(condition, model)?;
        }
        for grant in &rules.edit {
            if !field(&model.fields, &grant.field_id).is_some_and(|spec| spec.section.is_some()) {
                return Err(refuse("work_field_unknown").with("field_id", grant.field_id.clone()));
            }
        }
    }
    let nodes = crate::processes::model::all_nodes(model);
    for at in &app.stages {
        if !nodes.iter().any(|node| node.id == at.node_id) {
            return Err(refuse("app_step_unknown").with("step", at.node_id.clone()));
        }
    }
    // The record shows whom the case waits for and lets them answer there; a task
    // without people settings has neither.
    for node in nodes {
        if matches!(&node.kind, ProcessNodeKind::UserTask { work: None, .. }) {
            return Err(crate::processes::model::at_node(refuse("app_task_without_people"), node));
        }
    }
    Ok(())
}

fn check_condition(condition: &ProcessCaseCondition, model: &ProcessModel) -> Result<(), TaskRefusal> {
    match condition {
        ProcessCaseCondition::Field { field_id, equals, .. } => {
            if field(&model.fields, field_id).is_none() {
                return Err(refuse("work_field_unknown").with("field_id", field_id.clone()));
            }
            if equals.is_empty() {
                return Err(refuse("app_condition_incomplete").with("field_id", field_id.clone()));
            }
        }
        ProcessCaseCondition::Step { node_id, .. } => {
            let nodes = crate::processes::model::all_nodes(model);
            if !nodes.iter().any(|node| node.id == *node_id) {
                return Err(refuse("app_step_unknown").with("step", node_id.clone()));
            }
        }
    }
    Ok(())
}

/// Publication only: the person, the unit, the role and the unit type a task
/// names must exist today. A later change of the structure shows as a task
/// without a performer, never as a wrong one.
pub(crate) fn check_references_on(
    conn: &Connection,
    org_id: &str,
    model: &ProcessModel,
) -> Result<()> {
    let mut org = None;
    for node in crate::processes::model::all_nodes(model) {
        let ProcessNodeKind::UserTask { work: Some(work), .. } = &node.kind else { continue };
        let org = match &mut org {
            Some(org) => org,
            None => org.insert(OrgDay::today(conn, org_id)?),
        };
        let at = |code| crate::processes::model::at_node(refuse(code), node);
        let steps = work.who.amount.iter().flat_map(|amount| &amount.steps).map(|step| &step.rule);
        let rules: Vec<&ProcessPeopleRule> =
            if work.who.amount.is_some() { steps.collect() } else { vec![&work.who.rule] };
        for rule in rules {
            let unit = match rule {
                ProcessPeopleRule::Person { user_id } if !org.avail.is_active(user_id) => {
                    return Err(at("work_person_missing").into());
                }
                ProcessPeopleRule::RoleInUnit { role_id, unit } => {
                    let known: bool = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM role_catalog WHERE id=?1 AND org_id=?2 AND is_active=1)",
                        params![role_id, org_id],
                        |row| row.get(0),
                    )?;
                    if !known {
                        return Err(at("work_role_missing").into());
                    }
                    unit
                }
                ProcessPeopleRule::UnitHead { unit } => unit,
                _ => continue,
            };
            match unit {
                ProcessUnitSource::Fixed { unit_id } if org.snap.unit(unit_id).is_none() => {
                    return Err(at("work_unit_missing").into());
                }
                ProcessUnitSource::StarterUnit { type_id: Some(type_id) } => {
                    let known: bool = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM org_unit_types WHERE id=?1 AND org_id=?2)",
                        params![type_id, org_id],
                        |row| row.get(0),
                    )?;
                    if !known {
                        return Err(at("work_unit_type_missing").into());
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}
