//! `org.escalation_chain` and the manager with deputies (docs §2.1a, §1.1).
//!
//! Computed at the moment of the question from one `Snapshot` and one
//! `Availability` of the same day, never remembered: a change of structure in
//! the middle of an SLA run takes effect at the next step.
//!
//! One level of the chain is one position on the primary line above the
//! person. The level answers with ONE person, in this order (the first that is
//! available wins):
//!   1. a holder of the position;
//!   2. when the position heads a unit: the unit's deputy heads, in order -
//!      only now, because a deputy head acts only under the head's absence;
//!   3. a temporary deputy (`org_deputies`) of an absent holder whose scope
//!      covers the question.
//!
//! A level nobody answers is skipped and the walk continues one position up.
//! Functional lines are never followed. The walk stops at the top, on a
//! repeated position (a cycle in the data: reported, not looped on) and after
//! `MAX_LEVELS` levels.
//!
//! Not modeled: several equal heads of one unit ("współprowadzący"). A unit
//! has one `head_position_id`; the plan leaves the setting to the unit, and
//! the unit has none yet.

use std::collections::HashSet;

use serde::Serialize;

use super::availability::{Availability, DeputyScope};
use super::query::{Manager, ManagerSource, Snapshot};
use super::types::Subject;

/// The most levels one chain walks - a guard against bad data.
pub const MAX_LEVELS: u32 = 20;

/// Why the person at a level is the one asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// A holder of the position.
    Holder,
    /// A deputy head of the unit, because the head is away or the seat vacant.
    DeputyHead,
    /// A temporary deputy of an away holder.
    Deputy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// 1 = the position directly above the person; skipped levels count.
    pub level: u32,
    pub user_id: String,
    pub position_id: String,
    pub via: Via,
    /// Whose place the person takes; `None` for the holder itself.
    pub covering_user_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// Nobody holds the position (or only the asking person does).
    Vacant,
    /// Holders exist but none is available and nobody covers them.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub level: u32,
    pub position_id: String,
    pub reason: SkipReason,
}

/// A defect of the structure the walk met. It is data for the administrator;
/// the chain up to it is still returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    /// The line leads back to a position already visited.
    Cycle { position_id: String },
    /// More than `MAX_LEVELS` levels.
    TooDeep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct Chain {
    pub steps: Vec<Step>,
    pub skipped: Vec<Skipped>,
    pub problem: Option<Problem>,
}

/// Why a person or a seat the walk looked at was chosen or passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Chosen,
    /// Nobody holds the position.
    Vacant,
    /// The asking person, who never answers their own question.
    Requester,
    /// Already returned by an earlier level.
    Taken,
    Away,
    /// The account is closed or left the organization.
    Inactive,
}

/// One seat or person the walk looked at, in the order it looked. It is what a
/// screen needs to explain an answer; the answer itself never depends on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Considered {
    /// `None` when a person was asked for directly, not through a seat.
    pub position_id: Option<String>,
    pub user_id: Option<String>,
    pub via: Via,
    pub covering_user_id: Option<String>,
    pub verdict: Verdict,
}

enum Level {
    Found {
        user_id: String,
        position_id: String,
        via: Via,
        covering: Option<String>,
    },
    Skipped(SkipReason),
}

fn user_holders<'a>(snap: &'a Snapshot, position_id: &str) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    snap.holders_of(position_id)
        .filter_map(|a| match &a.subject {
            Subject::User(id) => Some(id.as_str()),
            _ => None,
        })
        .filter(|id| seen.insert(*id))
        .collect()
}

/// One question: whom it concerns, in what scope, and who was already returned.
struct Asked<'a> {
    snap: &'a Snapshot,
    avail: &'a Availability,
    requester: &'a str,
    scope: &'a DeputyScope,
    taken: HashSet<String>,
    seen: Vec<Considered>,
}

impl<'a> Asked<'a> {
    fn new(
        snap: &'a Snapshot,
        avail: &'a Availability,
        requester: &'a str,
        scope: &'a DeputyScope,
    ) -> Self {
        Self {
            snap,
            avail,
            requester,
            scope,
            taken: HashSet::new(),
            seen: Vec::new(),
        }
    }

    /// Whether `user` may answer; the look is recorded either way.
    fn usable(
        &mut self,
        user: &str,
        position_id: Option<&str>,
        via: Via,
        covering: Option<&str>,
    ) -> bool {
        let verdict = if user == self.requester {
            Verdict::Requester
        } else if self.taken.contains(user) {
            Verdict::Taken
        } else if !self.avail.is_active(user) {
            Verdict::Inactive
        } else if !self.avail.is_available(user) {
            Verdict::Away
        } else {
            Verdict::Chosen
        };
        self.seen.push(Considered {
            position_id: position_id.map(str::to_string),
            user_id: Some(user.to_string()),
            via,
            covering_user_id: covering.map(str::to_string),
            verdict,
        });
        verdict == Verdict::Chosen
    }

    /// The temporary deputy who stands in for `person`. A deputy stands in for
    /// a person who is there but away; a closed account has nobody to cover.
    fn cover_of(&mut self, person: &str, position_id: Option<&str>) -> Option<String> {
        if person == self.requester || !self.avail.is_active(person) {
            return None;
        }
        let avail = self.avail;
        for deputy in avail.deputies_of(person, self.scope) {
            if self.usable(&deputy.deputy_user_id, position_id, Via::Deputy, Some(person)) {
                return Some(deputy.deputy_user_id.clone());
            }
        }
        None
    }

    /// Who answers for `position_id` on the day, or why nobody does. People
    /// already returned are not asked twice.
    fn resolve_level(&mut self, position_id: &str) -> Level {
        let snap = self.snap;
        let all = user_holders(snap, position_id);
        for holder in &all {
            if self.usable(holder, Some(position_id), Via::Holder, None) {
                return Level::Found {
                    user_id: holder.to_string(),
                    position_id: position_id.to_string(),
                    via: Via::Holder,
                    covering: None,
                };
            }
        }
        if all.is_empty() {
            self.seen.push(Considered {
                position_id: Some(position_id.to_string()),
                user_id: None,
                via: Via::Holder,
                covering_user_id: None,
                verdict: Verdict::Vacant,
            });
        }
        let holders: Vec<&str> = all.into_iter().filter(|h| *h != self.requester).collect();

        // The person the substitutes stand in for: the first holder, or nobody.
        let covered = holders.first().map(|h| h.to_string());

        if let Some(position) = snap.position(position_id).filter(|p| snap.is_head(p)) {
            for deputy_head in snap
                .deputy_heads
                .iter()
                .filter(|d| d.unit_id == position.unit_id)
            {
                for user in user_holders(snap, &deputy_head.position_id) {
                    if self.usable(
                        user,
                        Some(&deputy_head.position_id),
                        Via::DeputyHead,
                        covered.as_deref(),
                    ) {
                        return Level::Found {
                            user_id: user.to_string(),
                            position_id: deputy_head.position_id.clone(),
                            via: Via::DeputyHead,
                            covering: covered,
                        };
                    }
                }
            }
        }

        for holder in &holders {
            if let Some(deputy) = self.cover_of(holder, Some(position_id)) {
                return Level::Found {
                    user_id: deputy,
                    position_id: position_id.to_string(),
                    via: Via::Deputy,
                    covering: Some((*holder).to_string()),
                };
            }
        }

        Level::Skipped(if holders.is_empty() {
            SkipReason::Vacant
        } else {
            SkipReason::Unavailable
        })
    }

    /// Asks `start`, then every position above it. `below` is the position the
    /// question came from, so a line leading back to it is a cycle.
    fn climb(&mut self, start: &str, below: Option<&str>, first_only: bool) -> Chain {
        let snap = self.snap;
        let mut chain = Chain::default();
        let mut visited: HashSet<String> = below.map(str::to_string).into_iter().collect();
        let mut next = Some(start.to_string());
        let mut level = 0;
        while let Some(position) = next {
            level += 1;
            if level > MAX_LEVELS {
                chain.problem = Some(Problem::TooDeep);
                break;
            }
            if !visited.insert(position.clone()) {
                chain.problem = Some(Problem::Cycle {
                    position_id: position,
                });
                break;
            }
            match self.resolve_level(&position) {
                Level::Found {
                    user_id,
                    position_id,
                    via,
                    covering,
                } => {
                    self.taken.insert(user_id.clone());
                    chain.steps.push(Step {
                        level,
                        user_id,
                        position_id,
                        via,
                        covering_user_id: covering,
                    });
                    if first_only {
                        break;
                    }
                }
                Level::Skipped(reason) => chain.skipped.push(Skipped {
                    level,
                    position_id: position.clone(),
                    reason,
                }),
            }
            next = snap.primary_parent_of(&position).map(str::to_string);
        }
        chain
    }
}

/// An answer together with everybody the walk looked at on the way.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answer {
    pub step: Option<Step>,
    pub considered: Vec<Considered>,
    pub problem: Option<Problem>,
}

/// The first person who answers for `position_id` or, when nobody does, for a
/// position above it. `requester` never answers, not even as somebody's
/// deputy; an empty string excludes nobody.
pub fn first_from(
    snap: &Snapshot,
    avail: &Availability,
    requester: &str,
    position_id: &str,
    scope: &DeputyScope,
) -> Answer {
    let mut asked = Asked::new(snap, avail, requester, scope);
    let chain = asked.climb(position_id, None, true);
    Answer {
        step: chain.steps.into_iter().next(),
        considered: asked.seen,
        problem: chain.problem,
    }
}

/// A person asked for by name: `(user, whom they cover)`, the person or the
/// deputy who stands in for them, and everybody looked at. Nobody above them
/// is asked.
pub fn person_or_cover(
    snap: &Snapshot,
    avail: &Availability,
    requester: &str,
    user_id: &str,
    scope: &DeputyScope,
) -> (Option<(String, Option<String>)>, Vec<Considered>) {
    let mut asked = Asked::new(snap, avail, requester, scope);
    let found = if asked.usable(user_id, None, Via::Holder, None) {
        Some((user_id.to_string(), None))
    } else {
        asked
            .cover_of(user_id, None)
            .map(|deputy| (deputy, Some(user_id.to_string())))
    };
    (found, asked.seen)
}

/// `org.escalation_chain(user, scope)`: the people to ask one after another,
/// from the manager up, on the day of `snap`.
pub fn escalation_chain(
    snap: &Snapshot,
    avail: &Availability,
    user_id: &str,
    scope: &DeputyScope,
) -> Chain {
    let Some(own) = snap.primary_assignment(user_id) else {
        return Chain::default();
    };
    let Some(parent) = snap.primary_parent_of(&own.position_id) else {
        return Chain::default();
    };
    Asked::new(snap, avail, user_id, scope).climb(parent, Some(&own.position_id), false)
}

/// `org.get_manager` with deputies. The structural manager (`Snapshot::manager_of`)
/// when they are available; otherwise the deputy head or temporary deputy
/// (scope `all`) who stands in; and when nobody does, the structural manager
/// all the same - a manager on leave is still the manager.
pub fn effective_manager(snap: &Snapshot, avail: &Availability, user_id: &str) -> Option<Manager> {
    let structural = snap.manager_of(user_id)?;
    if avail.is_available(&structural.user_id) {
        return Some(structural);
    }
    let substitute = match Asked::new(snap, avail, user_id, &DeputyScope::All)
        .resolve_level(&structural.position_id)
    {
        Level::Found {
            user_id,
            position_id,
            via,
            ..
        } => Some(Manager {
            user_id,
            position_id,
            source: match via {
                Via::Holder => ManagerSource::PrimaryHolder,
                Via::DeputyHead => ManagerSource::DeputyHead,
                Via::Deputy => ManagerSource::Deputy,
            },
        }),
        Level::Skipped(_) => None,
    };
    Some(substitute.unwrap_or(structural))
}
