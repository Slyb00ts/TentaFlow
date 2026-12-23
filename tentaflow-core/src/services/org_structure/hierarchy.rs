//! Who reports to whom on one day.
//!
//! A position reports to the head of its unit, and the head to the head of the
//! nearest unit above. That is the default and nobody has to enter it; a primary
//! reporting line is stored only where the organization departs from it. This is
//! the one place the rule is written: the snapshot every reader goes through and
//! the write path that refuses a loop both ask here.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use rusqlite::Connection;

use super::error::Result;
use super::repo::fmt;

struct UnitNode {
    parent: Option<String>,
    head: Option<String>,
}

struct PositionNode {
    unit_id: String,
    is_staff: bool,
}

#[derive(Default)]
pub struct Hierarchy {
    units: HashMap<String, UnitNode>,
    positions: HashMap<String, PositionNode>,
    explicit: HashMap<String, String>,
}

impl Hierarchy {
    pub(super) fn add_unit(&mut self, unit_id: &str, parent: Option<&str>, head: Option<&str>) {
        self.units.insert(
            unit_id.to_string(),
            UnitNode {
                parent: parent.map(str::to_string),
                head: head.map(str::to_string),
            },
        );
    }

    pub(super) fn add_position(&mut self, position_id: &str, unit_id: &str, is_staff: bool) {
        self.positions.insert(
            position_id.to_string(),
            PositionNode {
                unit_id: unit_id.to_string(),
                is_staff,
            },
        );
    }

    /// Positions first: a line to or from a position that is not valid on the
    /// day leads nowhere and is left out.
    pub(super) fn add_line(&mut self, position_id: &str, parent_position_id: &str) {
        if self.positions.contains_key(position_id)
            && self.positions.contains_key(parent_position_id)
        {
            self.explicit
                .insert(position_id.to_string(), parent_position_id.to_string());
        }
    }

    /// The hierarchy alone, without names and people: what a write has to look
    /// at to know that it closed no loop.
    pub(super) fn load(conn: &Connection, org_id: &str, day: NaiveDate) -> Result<Self> {
        const ON_DAY: &str =
            "org_id = ?1 AND valid_from <= ?2 AND (valid_to IS NULL OR valid_to > ?2)";
        let mut out = Self::default();
        let params = [org_id, &fmt(day)];
        let mut units = conn.prepare(&format!(
            "SELECT unit_id, parent_unit_id, head_position_id FROM org_units WHERE {ON_DAY}"
        ))?;
        let mut rows = units.query(params)?;
        while let Some(r) = rows.next()? {
            out.add_unit(
                &r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?.as_deref(),
                r.get::<_, Option<String>>(2)?.as_deref(),
            );
        }
        let mut positions = conn.prepare(&format!(
            "SELECT position_id, unit_id, is_staff FROM org_positions WHERE {ON_DAY}"
        ))?;
        let mut rows = positions.query(params)?;
        while let Some(r) = rows.next()? {
            out.add_position(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?, r.get(2)?);
        }
        let mut lines = conn.prepare(&format!(
            "SELECT position_id, parent_position_id FROM org_reporting_lines \
             WHERE kind = 'primary' AND {ON_DAY} ORDER BY position_id, priority, id"
        ))?;
        let mut rows = lines.query(params)?;
        while let Some(r) = rows.next()? {
            out.add_line(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
        }
        Ok(out)
    }

    /// The line somebody entered, when there is one.
    pub fn explicit_parent(&self, position_id: &str) -> Option<&str> {
        self.explicit.get(position_id).map(String::as_str)
    }

    pub fn parent(&self, position_id: &str) -> Option<&str> {
        self.explicit_parent(position_id)
            .or_else(|| self.default_parent(position_id))
    }

    /// The head of the position's unit, or of the nearest unit above when the
    /// unit has none, the head is a staff position or the head is asking.
    pub fn default_parent(&self, position_id: &str) -> Option<&str> {
        let own = self.positions.get(position_id)?;
        self.head_from(&own.unit_id, Some(position_id))
    }

    /// The head who answers for the unit: its own or the nearest one above.
    pub fn head_of(&self, unit_id: &str) -> Option<&str> {
        self.head_from(unit_id, None)
    }

    pub fn parent_unit(&self, unit_id: &str) -> Option<&str> {
        self.units.get(unit_id)?.parent.as_deref()
    }

    fn head_from(&self, unit_id: &str, except: Option<&str>) -> Option<&str> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut current = self.units.get_key_value(unit_id);
        while let Some((id, unit)) = current {
            // Two nodes merged offline can leave a loop of units; the walk ends there.
            if !seen.insert(id.as_str()) {
                return None;
            }
            if let Some(head) = unit.head.as_deref() {
                let leads = self.positions.get(head).is_some_and(|p| !p.is_staff);
                if leads && except != Some(head) {
                    return Some(head);
                }
            }
            current = unit
                .parent
                .as_deref()
                .and_then(|parent| self.units.get_key_value(parent));
        }
        None
    }

    /// True when following the managers up from `start` leads back to it.
    pub fn loops_through(&self, start: &str) -> bool {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut current = self.parent(start);
        while let Some(position) = current {
            if position == start {
                return true;
            }
            if !seen.insert(position) {
                return false;
            }
            current = self.parent(position);
        }
        false
    }

    /// Every loop on the day, once, under its smallest member.
    pub fn loops(&self) -> Vec<String> {
        let mut found: Vec<String> = self
            .positions
            .keys()
            .filter(|start| self.loops_through(start))
            .filter(|start| {
                let mut current = self.parent(start);
                while let Some(position) = current.filter(|p| *p != start.as_str()) {
                    if position < start.as_str() {
                        return false;
                    }
                    current = self.parent(position);
                }
                true
            })
            .cloned()
            .collect();
        found.sort();
        found
    }
}
