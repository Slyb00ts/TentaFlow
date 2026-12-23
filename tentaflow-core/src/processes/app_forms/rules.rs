// ============ File: app_forms/rules.rs - conditions of a form's parts, judged on the values and the steps of a case ============

use std::collections::HashSet;

use serde_json::Value;
use tentaflow_protocol::processes::ProcessCaseCondition;

use crate::processes::human_tasks::form::compares;

/// What a condition is judged on.
pub(crate) struct Facts<'a> {
    pub values: &'a Value,
    /// Steps the case has already left.
    pub done: &'a HashSet<String>,
}

pub(crate) fn holds(condition: &ProcessCaseCondition, facts: &Facts<'_>) -> bool {
    match condition {
        ProcessCaseCondition::Field { field_id, equals, negate } => {
            compares(facts.values.get(field_id), equals, *negate)
        }
        ProcessCaseCondition::Step { node_id, done } => facts.done.contains(node_id) == *done,
    }
}
