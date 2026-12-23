// ============ File: human_tasks/resolve.rs - who a task's rule means today, and why ============

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use tentaflow_protocol::processes::{
    ProcessPeopleRule, ProcessPreviewReason, ProcessTaskWho, ProcessUnitSource,
};

use crate::services::org_structure::availability::{
    active_members_in, display_names_in, Availability, DeputyScope,
};
use crate::services::org_structure::escalation::{
    escalation_chain, first_from, person_or_cover, Considered, Problem, Verdict, Via,
};
use crate::services::org_structure::query::Snapshot;
use crate::services::org_structure::{repo, validate, Subject};

/// Most people one rule may put on a task. A role held by more is cut, and the
/// cut is said in the trace.
pub(super) const MAX_PEOPLE: usize = 200;

/// The organization as the rules read it: the structure and presence of one day.
pub(crate) struct OrgDay {
    pub snap: Snapshot,
    pub avail: Availability,
    pub names: HashMap<String, String>,
    pub timezone: String,
}

impl OrgDay {
    pub fn today(conn: &Connection, org_id: &str) -> Result<Self> {
        let timezone = repo::timezone_of(conn, org_id)?;
        let day = validate::today_in_zone(&timezone)?;
        Ok(Self {
            snap: Snapshot::load(conn, org_id, day)?,
            avail: Availability::load(conn, org_id, day)?,
            names: display_names_in(conn, org_id)?,
            timezone,
        })
    }

    pub fn name(&self, user_id: &str) -> String {
        self.names.get(user_id).cloned().unwrap_or_else(|| user_id.to_string())
    }

    /// The name of the position the person is known by.
    pub fn position_name(&self, user_id: &str) -> Option<String> {
        let position_id = &self.snap.primary_assignment(user_id)?.position_id;
        self.snap.position(position_id).map(|position| position.name.clone())
    }
}

/// Everybody the task may be handed to by name, sorted by name.
pub(super) fn members_on(conn: &Connection, org_id: &str) -> Result<Vec<(String, String)>> {
    Ok(active_members_in(conn, org_id)?
        .into_iter()
        .map(|member| (member.user_id, member.display_name))
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chosen {
    pub user_id: String,
    pub covering_user_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Resolution {
    pub people: Vec<Chosen>,
    /// People the rule means who are away or gone and whom nobody covers. When
    /// everybody has a part to do, each of them is a place waiting for a person.
    pub vacant: u32,
    pub matched_step: Option<u32>,
    pub trace: Vec<ProcessPreviewReason>,
}

/// The case a rule is asked about.
pub(crate) struct Case<'a> {
    pub variables: &'a Value,
    pub starter: &'a str,
}

impl Case<'_> {
    fn text(&self, field_id: &str) -> Option<&str> {
        self.variables.get(field_id)?.as_str().filter(|value| !value.is_empty())
    }
}

/// The user ids of a people field; anything that is not a list of text is none.
pub(super) fn people_of(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| !id.is_empty() && seen.insert(id.to_string()))
        .map(str::to_string)
        .collect()
}

struct Resolver<'a> {
    org: &'a OrgDay,
    case: &'a Case<'a>,
    /// Never chosen, not even as somebody's deputy. Empty excludes nobody.
    excluded: &'a str,
    out: Resolution,
}

/// Who does the task today. An amount rule picks the first step the amount
/// fits in; a missing amount picks NO step, because the lowest one would let a
/// blank field decide who may approve.
pub(crate) fn resolve(org: &OrgDay, who: &ProcessTaskWho, case: &Case<'_>) -> Resolution {
    let mut resolver = Resolver {
        org,
        case,
        excluded: if who.not_starter { case.starter } else { "" },
        out: Resolution::default(),
    };
    let rule = match &who.amount {
        None => &who.rule,
        Some(amount) => {
            let Some(value) = case
                .variables
                .get(&amount.field_id)
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
            else {
                resolver.say(false, "amount_missing", [("field_id", amount.field_id.clone())]);
                return resolver.out;
            };
            let step = amount
                .steps
                .iter()
                .position(|step| step.up_to.is_none_or(|limit| value <= limit));
            let Some(index) = step else {
                resolver.say(false, "amount_above_steps", [("amount", value.to_string())]);
                return resolver.out;
            };
            resolver.out.matched_step = u32::try_from(index).ok();
            let mut params = vec![
                ("step", (index + 1).to_string()),
                ("amount", value.to_string()),
            ];
            if let Some(limit) = amount.steps[index].up_to {
                params.push(("up_to", limit.to_string()));
            }
            resolver.say(true, "amount_step", params);
            &amount.steps[index].rule
        }
    };
    resolver.rule(rule);
    let mut out = resolver.out;
    let mut seen = HashSet::new();
    out.people.retain(|chosen| seen.insert(chosen.user_id.clone()));
    if out.people.len() > MAX_PEOPLE {
        out.trace.push(reason(
            false,
            "people_cut",
            [("count", out.people.len().to_string()), ("limit", MAX_PEOPLE.to_string())],
        ));
        out.people.truncate(MAX_PEOPLE);
    }
    out
}

pub(super) fn reason<K: Into<String>>(
    ok: bool,
    code: &str,
    params: impl IntoIterator<Item = (K, String)>,
) -> ProcessPreviewReason {
    ProcessPreviewReason {
        ok,
        code: code.to_string(),
        params: params.into_iter().map(|(key, value)| (key.into(), value)).collect::<BTreeMap<_, _>>(),
    }
}

impl Resolver<'_> {
    fn say(
        &mut self,
        ok: bool,
        code: &str,
        params: impl IntoIterator<Item = (&'static str, String)>,
    ) {
        self.out.trace.push(reason(ok, code, params));
    }

    fn rule(&mut self, rule: &ProcessPeopleRule) {
        match rule {
            ProcessPeopleRule::UnitHead { unit } => {
                if let Some(unit_id) = self.unit(unit) {
                    self.head_of(&unit_id);
                }
            }
            ProcessPeopleRule::RoleInUnit { role_id, unit } => {
                if let Some(unit_id) = self.unit(unit) {
                    self.role_in(role_id, &unit_id);
                }
            }
            ProcessPeopleRule::StarterManager => {
                let org = self.org;
                let Some(own) = org.snap.primary_assignment(self.case.starter) else {
                    return self.starter_reason("starter_without_position");
                };
                let Some(parent) = org.snap.primary_parent_of(&own.position_id) else {
                    return self.starter_reason("starter_without_manager");
                };
                // Nobody is their own manager, whether or not the task forbids it.
                self.climb(parent, self.case.starter);
            }
            ProcessPeopleRule::Starter => self.person(self.case.starter),
            ProcessPeopleRule::PeopleField { field_id } => {
                let people = people_of(self.case.variables.get(field_id));
                if people.is_empty() {
                    self.say(false, "people_field_empty", [("field_id", field_id.clone())]);
                }
                for person in people.iter().take(MAX_PEOPLE + 1) {
                    self.person(person);
                }
            }
            ProcessPeopleRule::Person { user_id } => self.person(user_id),
        }
    }

    fn starter_reason(&mut self, code: &str) {
        let person = self.org.name(self.case.starter);
        self.say(false, code, [("person", person)]);
    }

    fn unit(&mut self, source: &ProcessUnitSource) -> Option<String> {
        let org = self.org;
        let unit_id = match source {
            ProcessUnitSource::Fixed { unit_id } => unit_id.clone(),
            ProcessUnitSource::Field { field_id } => match self.case.text(field_id) {
                Some(unit_id) => unit_id.to_string(),
                None => {
                    self.say(false, "unit_field_empty", [("field_id", field_id.clone())]);
                    return None;
                }
            },
            ProcessUnitSource::StarterUnit { type_id } => {
                let own = org
                    .snap
                    .primary_assignment(self.case.starter)
                    .and_then(|own| org.snap.position(&own.position_id))
                    .map(|position| position.unit_id.clone());
                let Some(own) = own else {
                    self.starter_reason("starter_without_position");
                    return None;
                };
                match type_id {
                    None => own,
                    Some(type_id) => match org.snap.unit_of_type_from(&own, type_id) {
                        Some(unit) => unit.unit_id.clone(),
                        None => {
                            self.say(false, "starter_unit_type_missing", [
                                ("person", org.name(self.case.starter)),
                                ("type_id", type_id.clone()),
                            ]);
                            return None;
                        }
                    },
                }
            }
        };
        if org.snap.unit(&unit_id).is_none() {
            self.say(false, "unit_missing", [("unit_id", unit_id)]);
            return None;
        }
        Some(unit_id)
    }

    fn unit_name(&self, unit_id: &str) -> String {
        self.org.snap.unit(unit_id).map_or_else(|| unit_id.to_string(), |unit| unit.name.clone())
    }

    fn head_of(&mut self, unit_id: &str) {
        let org = self.org;
        match org.snap.head_of_unit(unit_id) {
            Some(head) => self.climb(head, self.excluded),
            None => self.say(false, "unit_without_head", [("unit", self.unit_name(unit_id))]),
        }
    }

    /// Everybody in the role in the unit and below it, each by their own cover
    /// when they are away. With nobody left the head of the unit is asked, so a
    /// role on leave does not stop the case.
    fn role_in(&mut self, role_id: &str, unit_id: &str) {
        let org = self.org;
        let units: HashSet<&str> =
            org.snap.units_under(unit_id).into_iter().map(|unit| unit.unit_id.as_str()).collect();
        let mut asked = HashSet::new();
        let holders: Vec<String> = org
            .snap
            .positions
            .iter()
            .filter(|position| {
                position.role_id.as_deref() == Some(role_id)
                    && units.contains(position.unit_id.as_str())
            })
            .flat_map(|position| org.snap.holders_of(&position.position_id))
            .filter_map(|assignment| match &assignment.subject {
                Subject::User(id) if asked.insert(id.clone()) => Some(id.clone()),
                _ => None,
            })
            .collect();
        for holder in &holders {
            self.person(holder);
        }
        if self.out.people.is_empty() {
            self.out.vacant = 0;
            self.say(false, "role_without_people", [("unit", self.unit_name(unit_id))]);
            self.head_of(unit_id);
        }
    }

    fn climb(&mut self, position_id: &str, requester: &str) {
        let answer = first_from(
            &self.org.snap,
            &self.org.avail,
            requester,
            position_id,
            &DeputyScope::Approvals,
        );
        self.explain(&answer.considered);
        match answer.problem {
            Some(Problem::Cycle { .. }) => self.say(false, "structure_cycle", []),
            Some(Problem::TooDeep) => self.say(false, "structure_too_deep", []),
            None => {}
        }
        if let Some(step) = answer.step {
            self.out.people.push(Chosen {
                user_id: step.user_id,
                covering_user_id: step.covering_user_id,
            });
        }
    }

    fn person(&mut self, user_id: &str) {
        let (found, considered) = person_or_cover(
            &self.org.snap,
            &self.org.avail,
            self.excluded,
            user_id,
            &DeputyScope::Approvals,
        );
        self.explain(&considered);
        match found {
            Some((user_id, covering_user_id)) => {
                self.out.people.push(Chosen { user_id, covering_user_id })
            }
            // The excluded starter leaves no gap: the task was never theirs.
            None if user_id != self.excluded => self.out.vacant += 1,
            None => {}
        }
    }

    fn explain(&mut self, considered: &[Considered]) {
        for look in considered {
            let mut params = Vec::new();
            if let Some(position) =
                look.position_id.as_deref().and_then(|id| self.org.snap.position(id))
            {
                params.push(("position", position.name.clone()));
                params.push(("unit", self.unit_name(&position.unit_id)));
            }
            if let Some(user_id) = &look.user_id {
                params.push(("person", self.org.name(user_id)));
            }
            if let Some(covering) = &look.covering_user_id {
                params.push(("covering", self.org.name(covering)));
            }
            let code = match (look.verdict, look.via) {
                (Verdict::Chosen, Via::Holder) => "chosen",
                (Verdict::Chosen, Via::DeputyHead) => "chosen_deputy_head",
                (Verdict::Chosen, Via::Deputy) => "chosen_cover",
                (Verdict::Vacant, _) => "position_vacant",
                (Verdict::Requester, _) => "person_is_starter",
                (Verdict::Taken, _) => "person_already_asked",
                (Verdict::Away, _) => "person_away",
                (Verdict::Inactive, _) => "person_inactive",
            };
            self.out.trace.push(reason(look.verdict == Verdict::Chosen, code, params));
        }
    }
}

/// Who hands the task out when the superior chooses: the first person above
/// any candidate who is not a candidate themselves, otherwise the owner of the
/// process. Never the excluded starter.
pub(crate) fn chooser(
    org: &OrgDay,
    candidates: &[Chosen],
    excluded: &str,
    owner: &str,
) -> Option<String> {
    let allowed = |user: &str| {
        user != excluded
            && org.avail.is_available(user)
            && candidates.iter().all(|candidate| candidate.user_id != user)
    };
    if candidates.is_empty() {
        return None;
    }
    candidates
        .iter()
        .find_map(|candidate| {
            escalation_chain(&org.snap, &org.avail, &candidate.user_id, &DeputyScope::Approvals)
                .steps
                .into_iter()
                .map(|step| step.user_id)
                .find(|user| allowed(user))
        })
        .or_else(|| Some(owner.to_string()).filter(|user| allowed(user)))
}

/// Who is asked after `person` did not answer in time: the nearest superior who
/// is not in the task already and is not the excluded starter.
pub(crate) fn superior(
    org: &OrgDay,
    person: &str,
    excluded: &str,
    in_task: &HashSet<String>,
) -> Option<Chosen> {
    escalation_chain(&org.snap, &org.avail, person, &DeputyScope::Escalations)
        .steps
        .into_iter()
        .find(|step| step.user_id != excluded && !in_task.contains(&step.user_id))
        .map(|step| Chosen { user_id: step.user_id, covering_user_id: step.covering_user_id })
}
