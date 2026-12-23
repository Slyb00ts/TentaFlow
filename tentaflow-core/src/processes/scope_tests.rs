// ============ File: scope_tests.rs - Persisted embedded process scope behavior ============

use std::collections::BTreeMap;

use serde_json::json;
use tentaflow_protocol::processes::{ProcessDiagram, ProcessInstanceStatus, ProcessNode, ProcessNodeKind, ProcessSubProcess};
use uuid::Uuid;

use super::model::starter_model;
use super::repository::{self, PlannedEvent, PlannedScope, ProcessToken, RuntimePlan};
use super::runtime::{
    self,
    test_support::{edge, stamp, start_model, Fixture},
};

fn nested_model(
    owner: &str,
    outer_large: &str,
    inner_large: &str,
) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = starter_model();
    model.variables = BTreeMap::from([
        ("source_ID".into(), json!("origin")),
        ("shadow".into(), json!("root")),
    ]);
    let inner = ProcessSubProcess {
        nodes: vec![
            ProcessNode {
                id: "InnerStart".into(),
                name: "Start inner".into(),
                kind: ProcessNodeKind::Start,
                repeat: None,
                activity_io: None,
            },
            ProcessNode {
                id: "InnerWork".into(),
                name: "Approve inner".into(),
                kind: ProcessNodeKind::UserTask {
                    assignee_user_id: Some(owner.into()),
                    output_mapping: BTreeMap::from([("answer".into(), "outputs.answer".into())]),
                    work: None,
                },
                repeat: None,
                activity_io: None,
            },
            ProcessNode {
                id: "InnerEnd".into(),
                name: "End inner".into(),
                kind: ProcessNodeKind::End,
                repeat: None,
                activity_io: None,
            },
        ],
        sequence_flows: vec![
            edge("InnerFlow1", "InnerStart", "InnerWork"),
            edge("InnerFlow2", "InnerWork", "InnerEnd"),
        ],
        variables: BTreeMap::from([
            ("innerBig".into(), json!(inner_large)),
            ("inner_ID".into(), json!("original")),
        ]),
        diagram: ProcessDiagram::default(), modeling: None,
    };
    let outer = ProcessSubProcess {
        nodes: vec![
            ProcessNode {
                id: "OuterStart".into(),
                name: "Start outer".into(),
                kind: ProcessNodeKind::Start,
                repeat: None,
                activity_io: None,
            },
            ProcessNode {
                id: "Inner".into(),
                name: "Inner scope".into(),
                kind: ProcessNodeKind::SubProcess {
                    body: inner,
                    input_mapping: BTreeMap::from([(
                        "inner_from_outer".into(),
                        "vars.outer_from_root".into(),
                    )]),
                    output_mapping: BTreeMap::from([(
                        "inner_answer".into(),
                        "outputs.answer".into(),
                    )]),
                },
                repeat: None,
                activity_io: None,
            },
            ProcessNode {
                id: "OuterEnd".into(),
                name: "End outer".into(),
                kind: ProcessNodeKind::End,
                repeat: None,
                activity_io: None,
            },
        ],
        sequence_flows: vec![
            edge("OuterFlow1", "OuterStart", "Inner"),
            edge("OuterFlow2", "Inner", "OuterEnd"),
        ],
        variables: BTreeMap::from([
            ("shadow".into(), json!("local")),
            ("outerBig".into(), json!(outer_large)),
        ]),
        diagram: ProcessDiagram::default(), modeling: None,
    };
    model.nodes.insert(
        1,
        ProcessNode {
            id: "Outer".into(),
            name: "Outer scope".into(),
            kind: ProcessNodeKind::SubProcess {
                body: outer,
                input_mapping: BTreeMap::from([(
                    "outer_from_root".into(),
                    "vars.source_ID".into(),
                )]),
                output_mapping: BTreeMap::from([(
                    "result_ID".into(),
                    "outputs.inner_answer".into(),
                )]),
            },
            repeat: None,
            activity_io: None,
        },
    );
    model.sequence_flows = vec![
        edge("RootFlow1", "Start_1", "Outer"),
        edge("RootFlow2", "Outer", "End_1"),
    ];
    model
}

fn event_count(fixture: &Fixture, instance_id: &str) -> i64 {
    fixture
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM bpmn_events WHERE instance_id=?1",
            [instance_id],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn scoped_work_uses_lexical_inputs_outputs_and_authorized_scope_detail() {
    let fixture = Fixture::new();
    let model = nested_model(&fixture.owner.user_id, "", "");
    let waiting = start_model(&fixture, &model);
    assert_eq!(waiting.status, ProcessInstanceStatus::Waiting);
    assert_eq!(waiting.scopes.len(), 3);
    let root = waiting
        .scopes
        .iter()
        .find(|scope| scope.parent_scope_id.is_none())
        .unwrap();
    let outer = waiting
        .scopes
        .iter()
        .find(|scope| scope.subprocess_node_id.as_deref() == Some("Outer"))
        .unwrap();
    let inner = waiting
        .scopes
        .iter()
        .find(|scope| scope.subprocess_node_id.as_deref() == Some("Inner"))
        .unwrap();
    assert_eq!(root.scope_id, waiting.instance_id);
    assert_eq!(
        outer.parent_scope_id.as_deref(),
        Some(root.scope_id.as_str())
    );
    assert_eq!(
        inner.parent_scope_id.as_deref(),
        Some(outer.scope_id.as_str())
    );
    let (detail, local, active, _) = repository::get_scope(
        &fixture.db,
        &fixture.owner,
        &waiting.instance_id,
        &inner.scope_id,
    )
    .unwrap();
    assert_eq!(detail.subprocess_node_name.as_deref(), Some("Inner scope"));
    assert_eq!(local["inner_from_outer"], "origin");
    assert_eq!(active, vec!["InnerWork"]);
    assert!(repository::get_scope(
        &fixture.db,
        &fixture.participant,
        &waiting.instance_id,
        &inner.scope_id
    )
    .is_err());
    assert!(repository::get_scope(
        &fixture.db,
        &fixture.owner,
        &waiting.instance_id,
        "forged-scope"
    )
    .is_err());
    let other_instance = start_model(&fixture, &model);
    assert!(repository::get_scope(
        &fixture.db,
        &fixture.owner,
        &other_instance.instance_id,
        &inner.scope_id
    )
    .is_err());

    let snapshot =
        repository::runtime_snapshot(&fixture.db, &fixture.owner, &waiting.instance_id).unwrap();
    let task_id = snapshot
        .user_tasks
        .iter()
        .find(|task| task.scope_id == inner.scope_id)
        .unwrap()
        .user_task_id
        .clone();
    let outputs = json!({"answer":"approved"});
    let command = stamp("scoped-complete");
    let plan = runtime::plan_user_completion(&snapshot, &task_id, &outputs, None, 2_000,
        runtime::test_support::human_input(&snapshot, &task_id, &command), None).unwrap();
    let completed = repository::complete_user_task(
        &fixture.db,
        &fixture.owner,
        &command,
        &waiting.instance_id,
        &task_id,
        waiting.revision,
        &outputs,
        None,
        repository::ProcessPlanInput::Supplied(&plan),
        2_000,
    )
    .unwrap()
    .instance;
    assert_eq!(completed.status, ProcessInstanceStatus::Completed);
    assert_eq!(completed.variables["result_ID"], "approved");
    assert_eq!(completed.scopes.len(), 3);
    assert!(completed
        .scopes
        .iter()
        .all(|scope| scope.status == ProcessInstanceStatus::Completed));
}

#[test]
fn forged_scope_parent_or_cross_body_node_cannot_publish_a_partial_transition() {
    let fixture = Fixture::new();
    let model = nested_model(&fixture.owner.user_id, "", "");
    let waiting = start_model(&fixture, &model);
    let outer = waiting
        .scopes
        .iter()
        .find(|scope| scope.subprocess_node_id.as_deref() == Some("Outer"))
        .unwrap();
    let events_before = event_count(&fixture, &waiting.instance_id);
    for (parent_scope_id, node_id) in [
        (Uuid::new_v4().to_string(), "Outer"),
        (outer.scope_id.clone(), "Outer"),
    ] {
        let scope_id = Uuid::new_v4().to_string();
        let parent_token_id = Uuid::new_v4().to_string();
        let mut forged = RuntimePlan::initial(waiting.variables.clone());
        forged.status = waiting.status.clone();
        forged.create_tokens.push(ProcessToken {
            token_id: parent_token_id.clone(),
            scope_id: parent_scope_id.clone(),
            node_id: node_id.into(),
            arrival_edge_id: None,
            fork_stack: Vec::new(),
            status: "waiting".into(),
        });
        forged.create_scopes.push(PlannedScope {
            scope_id: scope_id.clone(),
            parent_scope_id: parent_scope_id.clone(),
            parent_token_id: parent_token_id.clone(),
            subprocess_node_id: node_id.into(),
            variables: json!({}),
        });
        forged.events.push(PlannedEvent {
            scope_id: scope_id.clone(),
            kind: "scope_entered".into(),
            node_id: None,
            data: json!({"scope_id":scope_id,"parent_scope_id":parent_scope_id,
                "parent_token_id":parent_token_id,"subprocess_node_id":node_id}),
        });
        assert!(repository::apply_transition(
            &fixture.db,
            &fixture.owner,
            &waiting.instance_id,
            waiting.revision,
            repository::ProcessPlanInput::Supplied(&forged),
            2_000
        )
        .is_err());
        assert!(repository::get_scope(
            &fixture.db,
            &fixture.owner,
            &waiting.instance_id,
            &scope_id
        )
        .is_err());
        assert_eq!(
            repository::get_instance(&fixture.db, &fixture.owner, &waiting.instance_id, None)
                .unwrap()
                .revision,
            waiting.revision
        );
        assert_eq!(event_count(&fixture, &waiting.instance_id), events_before);
    }
}

