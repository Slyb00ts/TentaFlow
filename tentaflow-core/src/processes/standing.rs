// ============ File: processes/standing.rs - where an open case stands: the steps it waits at and the people it waits for ============

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use rusqlite::{params, Connection};
use tentaflow_protocol::processes::{ProcessInstanceStep, ProcessModel};

/// Steps one row of a list shows; a case spread wider is read in its own window.
const MAX_STEPS: u32 = 16;

/// Reads the steps of many cases, parsing every process version once.
#[derive(Default)]
pub(super) struct Standing {
    names: HashMap<(String, u32), HashMap<String, String>>,
}

impl Standing {
    pub(super) fn steps_on(
        &mut self,
        conn: &Connection,
        instance_id: &str,
        definition_id: &str,
        version: u32,
        model_on: impl FnOnce() -> Result<ProcessModel>,
    ) -> Result<Vec<ProcessInstanceStep>> {
        // A token that opened a scope stands for the steps inside it, which have tokens of their own.
        let mut statement = conn.prepare_cached(
            "SELECT DISTINCT t.node_id FROM bpmn_tokens t WHERE t.instance_id=?1 AND t.status IN ('ready','waiting','joining') \
             AND NOT EXISTS(SELECT 1 FROM bpmn_scopes s WHERE s.instance_id=t.instance_id AND s.parent_token_id=t.token_id \
             AND s.status IN ('running','waiting','incident')) ORDER BY t.created_at_ms,t.node_id LIMIT ?2",
        )?;
        let nodes = statement
            .query_map(params![instance_id, MAX_STEPS], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if nodes.is_empty() {
            return Ok(Vec::new());
        }
        let key = (definition_id.to_owned(), version);
        if !self.names.contains_key(&key) {
            let model = model_on()?;
            let names = super::model::all_nodes(&model)
                .into_iter()
                .map(|node| (node.id.clone(), node.name.clone()))
                .collect();
            self.names.insert(key.clone(), names);
        }
        let names = &self.names[&key];
        let mut waits = waits_on(conn, instance_id)?;
        Ok(nodes
            .into_iter()
            .map(|node_id| {
                let (people, due_at_ms) = waits.remove(&node_id).unwrap_or_default();
                ProcessInstanceStep {
                    name: names.get(&node_id).cloned().unwrap_or_default(),
                    node_id,
                    people,
                    due_at_ms,
                }
            })
            .collect())
    }
}

/// People and the nearest deadline of the open tasks of a case, by step.
fn waits_on(conn: &Connection, instance_id: &str) -> Result<BTreeMap<String, (Vec<String>, Option<i64>)>> {
    let mut statement = conn.prepare_cached(
        "SELECT t.node_id,w.due_at_ms,COALESCE(NULLIF(u.display_name,''),u.username) FROM bpmn_user_tasks t \
         LEFT JOIN bpmn_task_work w ON w.user_task_id=t.user_task_id \
         LEFT JOIN bpmn_task_people p ON p.user_task_id=t.user_task_id AND p.role<>'candidate' AND p.state IN ('offered','working') \
         LEFT JOIN user_accounts u ON u.id=CASE WHEN w.user_task_id IS NULL THEN t.assignee_user_id ELSE p.user_id END \
         WHERE t.instance_id=?1 AND t.status='open' ORDER BY t.created_at_ms,t.user_task_id,p.ord",
    )?;
    let mut rows = statement.query([instance_id])?;
    let mut waits: BTreeMap<String, (Vec<String>, Option<i64>)> = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let (people, due) = waits.entry(row.get(0)?).or_default();
        *due = [*due, row.get::<_, Option<i64>>(1)?].into_iter().flatten().min();
        if let Some(name) = row.get::<_, Option<String>>(2)? {
            if !people.contains(&name) {
                people.push(name);
            }
        }
    }
    Ok(waits)
}
