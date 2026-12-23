// ============ File: app_forms/steps.rs - the way of a case: steps behind it, open now and most likely ahead ============

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::Result;
use rusqlite::Connection;
use serde_json::Value;
use tentaflow_protocol::processes::{
    ProcessModel, ProcessNode, ProcessNodeKind, ProcessOptionUser, ProcessRecordStep,
    ProcessRecordStepState, ProcessSequenceFlow, ProcessTaskTone,
};

use super::access::{done_steps_on, Case};
use super::store::{is_ended, Record};
use crate::processes::human_tasks::{resolve_people, OrgDay};
use crate::processes::runtime;

const MAX_STEPS: usize = 30;

/// Every body of the process as one graph: a sub-process leads to its start, and
/// its end to whatever follows it.
struct Graph<'a> {
    nodes: HashMap<&'a str, &'a ProcessNode>,
    out: HashMap<&'a str, Vec<&'a ProcessSequenceFlow>>,
    into: HashMap<&'a str, &'a str>,
    back: HashMap<&'a str, &'a str>,
}

impl<'a> Graph<'a> {
    fn of(model: &'a ProcessModel) -> Self {
        let mut graph =
            Self { nodes: HashMap::new(), out: HashMap::new(), into: HashMap::new(), back: HashMap::new() };
        graph.add(&model.nodes, &model.sequence_flows, None);
        graph
    }

    fn add(&mut self, nodes: &'a [ProcessNode], flows: &'a [ProcessSequenceFlow], owner: Option<&'a str>) {
        for flow in flows {
            self.out.entry(&flow.source_id).or_default().push(flow);
        }
        for node in nodes {
            self.nodes.insert(&node.id, node);
            match (&node.kind, owner) {
                (ProcessNodeKind::Start, Some(owner)) => {
                    self.into.insert(owner, &node.id);
                }
                (ProcessNodeKind::End, Some(owner)) => {
                    self.back.insert(&node.id, owner);
                }
                (ProcessNodeKind::SubProcess { body, .. }, _) => {
                    self.add(&body.nodes, &body.sequence_flows, Some(&node.id));
                }
                _ => {}
            }
        }
    }

    /// Where the case most likely goes from a node: past a gateway by the answers
    /// given so far, assuming every coming decision lets the case through.
    fn next(&self, node: &'a ProcessNode, values: &Value) -> Vec<&'a str> {
        if let Some(inner) = self.into.get(node.id.as_str()) {
            return vec![inner];
        }
        let from = self.back.get(node.id.as_str()).copied().unwrap_or(&node.id);
        let flows = self.out.get(from).map(Vec::as_slice).unwrap_or_default();
        let every = || flows.iter().map(|flow| flow.target_id.as_str()).collect::<Vec<_>>();
        let (default, only_one) = match &node.kind {
            ProcessNodeKind::ExclusiveGateway { default_flow_id } => (default_flow_id, true),
            ProcessNodeKind::InclusiveGateway { default_flow_id } => (default_flow_id, false),
            ProcessNodeKind::EventBasedGateway => return every().into_iter().take(1).collect(),
            _ => return every(),
        };
        let mut chosen: Vec<&str> = flows
            .iter()
            .filter(|flow| {
                flow.condition.as_deref().is_some_and(|condition| {
                    runtime::condition(condition, values, &Value::Null).unwrap_or(false)
                })
            })
            .map(|flow| flow.target_id.as_str())
            .collect();
        if only_one {
            chosen.truncate(1);
        }
        if chosen.is_empty() {
            let fallback = flows
                .iter()
                .find(|flow| Some(&flow.id) == default.as_ref())
                .or_else(|| flows.first());
            chosen.extend(fallback.map(|flow| flow.target_id.as_str()));
        }
        chosen
    }
}

/// Whether a case that leaves the task `from` can come to `to` with no other task
/// on the way.
pub(crate) fn leads_straight_to(model: &ProcessModel, from: &str, to: &str) -> bool {
    let graph = Graph::of(model);
    let mut queue = VecDeque::from([from]);
    let mut walked = HashSet::new();
    while let Some(id) = queue.pop_front() {
        let left = graph.back.get(id).copied().unwrap_or(id);
        for flow in graph.out.get(left).into_iter().flatten() {
            let target = flow.target_id.as_str();
            let next = graph.into.get(target).copied().unwrap_or(target);
            if next == to {
                return true;
            }
            let is_task = |node: &&ProcessNode| matches!(node.kind, ProcessNodeKind::UserTask { .. });
            if walked.insert(next) && graph.nodes.get(next).is_some_and(|node| !is_task(node)) {
                queue.push_back(next);
            }
        }
    }
    false
}

/// Lets a coming task be answered the way that moves the case on.
fn assume_passed(node: &ProcessNode, values: &mut Value) {
    if let ProcessNodeKind::UserTask { work: Some(work), .. } = &node.kind {
        let passes = work.outcomes.iter().find(|outcome| outcome.tone == ProcessTaskTone::Ok);
        if let (Some(outcome), Some(values)) = (passes, values.as_object_mut()) {
            values.insert(work.outcome_variable.clone(), outcome.id.clone().into());
        }
    }
}

/// Steps a reader of the record follows: tasks of people. An automatic step shows
/// only while the case stands in it.
pub(super) fn steps_on(
    conn: &Connection,
    record: &Record,
    case: &Case,
    org: &OrgDay,
) -> Result<Vec<ProcessRecordStep>> {
    let graph = Graph::of(&case.model);
    let mut tokens: Vec<(String, String)> = Vec::new();
    if let Some(instance_id) = &record.instance_id {
        let mut statement = conn.prepare_cached(
            "SELECT node_id,status FROM bpmn_tokens WHERE instance_id=?1 AND status<>'cancelled' ORDER BY created_at_ms,rowid",
        )?;
        tokens = statement
            .query_map([instance_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
    }
    let is_task = |node: &ProcessNode| matches!(node.kind, ProcessNodeKind::UserTask { .. });
    let waits = |node: &ProcessNode| {
        is_task(node)
            || matches!(
                node.kind,
                ProcessNodeKind::ServiceTask { .. }
                    | ProcessNodeKind::ScriptTask { .. }
                    | ProcessNodeKind::ManualTask { .. }
                    | ProcessNodeKind::CallActivity(_)
                    | ProcessNodeKind::TimerCatch { .. }
                    | ProcessNodeKind::MessageCatch { .. }
                    | ProcessNodeKind::ReceiveTask { .. }
            )
    };
    let is_open = |status: &str| status != "consumed";
    let current: Vec<&ProcessNode> = tokens
        .iter()
        .filter(|(_, status)| is_open(status))
        .filter_map(|(id, _)| graph.nodes.get(id.as_str()).copied())
        .collect();
    let mut seen: HashSet<&str> = current.iter().map(|node| node.id.as_str()).collect();
    let step = |node: &ProcessNode, state, people| ProcessRecordStep {
        node_id: node.id.clone(),
        name: node.name.clone(),
        state,
        people,
    };
    // Who answered a finished task, and whom an open one waits for.
    let mut busy: HashMap<(String, bool), Vec<ProcessOptionUser>> = HashMap::new();
    if let Some(instance_id) = &record.instance_id {
        let mut statement = conn.prepare_cached(
            "SELECT t.node_id,p.user_id,t.status='open' FROM bpmn_user_tasks t \
             JOIN bpmn_task_people p ON p.user_task_id=t.user_task_id \
             WHERE t.instance_id=?1 AND p.role='performer' AND ((t.status='open' AND p.state<>'released') \
             OR (t.status='completed' AND p.state='done' \
             AND NOT EXISTS (SELECT 1 FROM bpmn_user_tasks n WHERE n.instance_id=t.instance_id AND n.node_id=t.node_id \
             AND n.status='completed' AND n.rowid>t.rowid))) ORDER BY p.answered_at_ms,p.place,p.ord",
        )?;
        let rows = statement.query_map([instance_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        for row in rows {
            let (node_id, user_id, open): (String, String, bool) = row?;
            let person = ProcessOptionUser { display_name: org.name(&user_id), user_id };
            busy.entry((node_id, open)).or_default().push(person);
        }
    }
    // Walked before the finished steps are listed: a case sent back goes through some
    // of them again, and such a step lies ahead of it, not behind.
    let mut ahead = Vec::new();
    if !is_ended(record.status) {
        let mut values = case.values.clone();
        if !values.is_object() {
            values = Value::Object(Default::default());
        }
        let mut queue: VecDeque<&ProcessNode> = if tokens.is_empty() {
            case.model.nodes.iter().filter(|node| node.kind == ProcessNodeKind::Start).collect()
        } else {
            current.iter().copied().collect()
        };
        let mut walked: HashSet<&str> = queue.iter().map(|node| node.id.as_str()).collect();
        while let Some(node) = queue.pop_front() {
            assume_passed(node, &mut values);
            for id in graph.next(node, &values) {
                let Some(next) = graph.nodes.get(id).copied() else { continue };
                if !walked.insert(&next.id) {
                    continue;
                }
                if is_task(next) && seen.insert(&next.id) && ahead.len() < MAX_STEPS {
                    let people = match &next.kind {
                        ProcessNodeKind::UserTask { work: Some(work), .. } => {
                            resolve_people(org, &work.who, &case.values, &record.author)
                        }
                        _ => Vec::new(),
                    };
                    let people = people
                        .into_iter()
                        .take(5)
                        .map(|user_id| ProcessOptionUser { display_name: org.name(&user_id), user_id })
                        .collect();
                    ahead.push(step(next, ProcessRecordStepState::Ahead, people));
                }
                queue.push_back(next);
            }
        }
    }

    let answered = done_steps_on(conn, record.instance_id.as_deref().unwrap_or_default())?;
    let mut steps = Vec::new();
    for (id, _) in tokens.iter().filter(|(_, status)| !is_open(status)) {
        if let Some(node) = graph.nodes.get(id.as_str()).filter(|node| is_task(node)) {
            if seen.insert(&node.id) {
                let people = busy.remove(&(id.clone(), false)).unwrap_or_default();
                // Closing the case leaves its open step behind without an answer.
                let state = if answered.contains(id) {
                    ProcessRecordStepState::Done
                } else {
                    ProcessRecordStepState::Ahead
                };
                steps.push(step(node, state, people));
            }
        }
    }
    let mut shown = HashSet::new();
    for node in current.iter().filter(|node| waits(node)) {
        if shown.insert(node.id.as_str()) {
            let people = busy.remove(&(node.id.clone(), true)).unwrap_or_default();
            steps.push(step(node, ProcessRecordStepState::Current, people));
        }
    }
    steps.append(&mut ahead);
    Ok(steps)
}
