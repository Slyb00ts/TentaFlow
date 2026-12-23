// ============ File: simulation_call_tests.rs - process calls in a private simulation ============

use std::collections::BTreeMap;

use serde_json::json;
use tentaflow_protocol::processes::{ProcessCallActivity, ProcessCallTarget, ProcessCallableReference, ProcessModel, ProcessNodeKind};

use super::model::starter_model;
use super::repository;
use super::runtime::test_support::{edge, publish_model, user_model, Fixture};
use super::simulation::SimulationStore;
use super::simulation_scope_tests::{advance_until, complete_open_work, node, open_work};
use super::simulation_tests::test_authorization;

const NAMESPACE: &str = "https://tentaflow.app/bpmn/1";

fn reference(process_id: &str) -> ProcessCallableReference {
    ProcessCallableReference {
        namespace_uri: NAMESPACE.into(),
        process_id: process_id.into(),
    }
}

fn call_node(
    id: &str,
    target: ProcessCallTarget,
    output: &[(&str, &str)],
) -> tentaflow_protocol::processes::ProcessNode {
    node(
        id,
        ProcessNodeKind::CallActivity(ProcessCallActivity {
            target,
            input_mapping: BTreeMap::new(),
            output_mapping: output
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
        }),
    )
}

/// Start, one call to the published callee, End.
fn caller_of(callee: &tentaflow_protocol::processes::ProcessVersion) -> ProcessModel {
    let mut model = starter_model();
    model.nodes = vec![
        model.nodes[0].clone(),
        call_node(
            "Call_1",
            ProcessCallTarget::PublishedBody {
                definition_id: callee.definition_id.clone(),
                version: callee.version,
                called_element: reference(&callee.model.process_id),
            },
            &[("result", "outputs.answer")],
        ),
        model.nodes.last().expect("starter End").clone(),
    ];
    model.sequence_flows = vec![
        edge("ToCall", "Start_1", "Call_1"),
        edge("CallEnd", "Call_1", "End_1"),
    ];
    model
}

/// Captures the published caller from production exactly as a Start request does
/// and opens the private run on it.
fn started_from(
    fixture: &Fixture,
    caller: &tentaflow_protocol::processes::ProcessVersion,
) -> anyhow::Result<SimulationStore> {
    // The scenario supplies the whole initial scope: the model's defaults are handed over.
    let variables = serde_json::to_value(&caller.model.variables)?;
    let source = repository::capture_simulation_source(
        &fixture.db,
        &fixture.owner,
        &caller.definition_id,
        Some(caller.version),
        &caller.model.process_id,
        "Start_1",
        &variables,
        1_000,
        20_000,
        100,
    )?;
    let mut store = SimulationStore::create(source)?;
    let authorization = test_authorization(&store);
    store.start(authorization, variables)?;
    Ok(store)
}

/// The contents of every process table of production plus the audit trail, authoring,
/// call-pin and signal tables included: a private run may read them, never write them.
fn all_production_rows(fixture: &Fixture) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    let conn = fixture.db.read().expect("production connection");
    let tables = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND (name LIKE 'bpmn\\_%' ESCAPE '\\' OR name='audit_log') ORDER BY name")
        .expect("list tables")
        .query_map([], |row| row.get::<_, String>(0))
        .expect("tables")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("table names");
    assert!(tables.iter().any(|name| name == "audit_log"));
    assert!(tables.iter().any(|name| name == "bpmn_signal_emissions"));
    tables
        .into_iter()
        .map(|table| {
            let rows = super::call_pin_tests::table_rows(&conn, &table, "rowid");
            (table, rows)
        })
        .collect()
}

#[test]
fn a_simulated_call_writes_nothing_to_production_and_pins_only_by_reading() {
    let fixture = Fixture::new();
    let callee = publish_model(&fixture, &user_model(Some(&fixture.owner.user_id)));
    let caller = publish_model(&fixture, &caller_of(&callee));
    let before = all_production_rows(&fixture);

    let mut store = started_from(&fixture, &caller).expect("start the run");
    advance_until(&mut store, "the callee's task", |view| {
        !open_work(view).is_empty()
    });
    complete_open_work(&mut store, json!({"answer": "x"}));

    // Production holds no instance, call, event or audit row of the run.
    assert_eq!(all_production_rows(&fixture), before);
    let rows: (i64, i64) = fixture
        .db
        .read()
        .expect("production connection")
        .query_row(
            "SELECT (SELECT COUNT(*) FROM bpmn_instances),(SELECT COUNT(*) FROM bpmn_calls)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("production counts");
    assert_eq!(rows, (0, 0));
    // The pinned callee is a copy inside the private database.
    let private = store.private_row_snapshot().expect("private rows");
    let versions = &private["bpmn_versions"];
    assert_eq!(
        versions.len(),
        2,
        "the simulated version and its pinned callee"
    );
    assert!(private["bpmn_call_pins"].len() == 1 && private["bpmn_calls"].len() == 1);
}

#[test]
fn a_callee_task_for_another_member_cannot_be_completed_by_the_simulating_owner() {
    use super::runtime::test_support::actor;
    let fixture = Fixture::new();
    let other = actor(&fixture.db, "other-assignee");
    let callee = publish_model(&fixture, &user_model(Some(&other.user_id)));
    let caller = publish_model(&fixture, &caller_of(&callee));
    let mut store = started_from(&fixture, &caller).expect("the run starts");
    let view = advance_until(&mut store, "the callee's task", |view| {
        view.user_tasks.iter().any(|task| task.node_id == "Work")
    });
    let task = view
        .user_tasks
        .iter()
        .find(|task| task.node_id == "Work")
        .expect("task");
    assert_eq!(task.assignee_user_id, other.user_id);
    // Only the assignee completes a task, in a call exactly as in a root step: the
    // simulation does not impersonate another member, so such a task waits. The
    // private organisation making every installed identity an admin gives no
    // shortcut either: completion is decided by the assignee, not by role.
    assert!(!task.can_complete);
    let error = store
        .complete_user_task(
            test_authorization(&store),
            &task.user_task_id,
            json!({"answer": "x"}),
            None,
        )
        .expect_err("the owner is not the assignee");
    assert!(
        format!("{error:#}").contains("assigned to another actor"),
        "{error:#}"
    );
    store
        .advance(test_authorization(&store))
        .expect("the run is not wedged");
    let root = super::simulation_tests::create_store(super::simulation_tests::source_input_for(
        user_model(Some("user-other")),
    ))
    .and_then(|mut root| {
        let authorization = test_authorization(&root);
        root.start(authorization, json!({}))?;
        Ok(root)
    })
    .expect("a root step for another member");
    let view = root.view(test_authorization(&root)).expect("view");
    assert!(!open_work(&view).is_empty() && !view.user_tasks[0].can_complete);
}

