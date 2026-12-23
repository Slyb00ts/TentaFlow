// ============ File: processes/call_tests.rs - File-backed call instance, return, error, and cancellation behavior ============

use super::{messages, repository, runtime};
use runtime::test_support::*;
use serde_json::json;
use std::collections::BTreeMap;
use tentaflow_protocol::processes::*;
use uuid::Uuid;

pub(super) fn caller(
    target: &ProcessVersion,
    output_mapping: BTreeMap<String, String>,
) -> ProcessModel {
    let mut model = super::model::starter_model();
    model.nodes.insert(
        1,
        ProcessNode {
            id: "Call_1".into(),
            name: "Call the published evidence process".into(),
            kind: ProcessNodeKind::CallActivity(ProcessCallActivity {
                target: ProcessCallTarget::PublishedBody {
                    definition_id: target.definition_id.clone(),
                    version: target.version,
                    called_element: ProcessCallableReference {
                    namespace_uri: target
                        .model
                        .target_namespace
                        .clone()
                        .unwrap_or_else(|| "https://tentaflow.app/bpmn/1".into()),
                    process_id: target.model.process_id.clone(),
                },
                },
                input_mapping: BTreeMap::new(),
                output_mapping,
            }),
            repeat: None,
            activity_io: None,
        },
    );
    model.sequence_flows = vec![
        edge("StartCall", "Start_1", "Call_1"),
        edge("CallEnd", "Call_1", "End_1"),
    ];
    model
}

pub(super) fn child_id(f: &Fixture, parent: &str) -> String {
    let snapshot = repository::runtime_snapshot(&f.db, &f.owner, parent).unwrap();
    snapshot
        .calls
        .iter()
        .find(|call| call.parent_instance_id == parent)
        .unwrap()
        .child_instance_id
        .clone()
}

fn events(f: &Fixture, id: &str) -> Vec<ProcessEvent> {
    repository::list_events(&f.db, &f.owner, id, 0, 200)
        .unwrap()
        .0
}

pub(super) const TRANSITION_TABLES: [&str; 21] = [
    "bpmn_instances",
    "bpmn_scopes",
    "bpmn_tokens",
    "bpmn_gateway_receipts",
    "bpmn_user_tasks",
    "bpmn_jobs",
    "bpmn_service_invocations",
    "bpmn_activity_io_witnesses",
    "bpmn_incidents",
    "bpmn_timers",
    "bpmn_event_subscriptions",
    "bpmn_event_races",
    "bpmn_messages",
    "bpmn_calls",
    "bpmn_events",
    "bpmn_commands",
    "bpmn_repetition_groups",
    "bpmn_repetition_occurrences",
    "bpmn_task_work",
    "bpmn_task_people",
    "bpmn_task_log",
];

/// Process tables that a transition snapshot deliberately leaves out, with the reason.
/// A table in neither list means a transition test would silently miss its rows.
const NON_TRANSITION_TABLES: [&str; 11] = [
    // Authoring tables: a transition reads the pinned version but never writes them.
    "bpmn_definitions",
    "bpmn_versions",
    // Publication-time call pins, snapshotted by `call_pin_tests`.
    "bpmn_call_dependencies",
    "bpmn_call_pins",
    // Signal rows are appended to the snapshot by the signal tests that observe them.
    "bpmn_signal_emissions",
    "bpmn_signal_receipts",
    // Recovery's own bookkeeping about observed tool results; it never changes
    // what a transition is.
    "bpmn_result_recovery",
    // The final report of an agent step, written by the agent's own tool call
    // while the step waits; no transition reads or writes it.
    "bpmn_agent_completions",
    // The verdict of a critic, written by the critic's own tool call while the
    // step waits; no transition reads or writes it.
    "bpmn_verification_completions",
    // Queue of live incident notices: filled by the incident insert, settled by
    // the pusher outside any transition.
    "bpmn_incident_notices",
    // Queue of live notices to the people of a task, settled by the pusher
    // outside any transition.
    "bpmn_task_notices",
];

#[test]
fn transition_snapshots_cover_every_process_table() {
    let fixture = Fixture::new();
    let conn = fixture.db.read().unwrap();
    let tables = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'bpmn\\_%' ESCAPE '\\' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let uncovered = tables
        .iter()
        .filter(|table| !TRANSITION_TABLES.contains(&table.as_str())
            && !NON_TRANSITION_TABLES.contains(&table.as_str()))
        .collect::<Vec<_>>();
    assert!(uncovered.is_empty(), "unclassified process tables: {uncovered:?}");
    assert!(TRANSITION_TABLES.iter().all(|table| tables.iter().any(|name| name == table)),
        "a snapshotted table no longer exists");
}

pub(super) fn transition_rows(f: &Fixture) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    let conn = f.db.read().unwrap();
    TRANSITION_TABLES
        .iter()
        .map(|table| super::call_pin_tests::table_rows(&conn, table, "rowid"))
        .collect()
}

fn error_end_model() -> ProcessModel {
    let mut model = super::model::starter_model();
    model
        .variables
        .insert("evidence".into(), json!({"original":42}));
    model.errors.push(ProcessErrorDeclaration {
        error_id: "Rejected".into(),
        name: "Evidence rejected".into(),
        error_code: "REJECTED".into(),
    });
    model.nodes[1].kind = ProcessNodeKind::ErrorEnd {
        error_ref: "Rejected".into(),
    };
    model
}

fn with_error_handler(mut model: ProcessModel, reference: Option<&str>) -> ProcessModel {
    if reference.is_some() {
        model.errors.push(ProcessErrorDeclaration {
            error_id: "Rejected".into(),
            name: "Evidence rejected".into(),
            error_code: "REJECTED".into(),
        });
    }
    model.nodes.push(ProcessNode {
        id: "Handle".into(),
        name: "Handle the actual child error".into(),
        kind: ProcessNodeKind::BoundaryError {
            attached_to_id: "Call_1".into(),
            error_ref: reference.map(str::to_owned),
            output_mapping: BTreeMap::from([
                ("source".into(), "activity_result".into()),
                ("evidence".into(), "outputs".into()),
            ]),
        },
        repeat: None,
        activity_io: None,
    });
    model
        .sequence_flows
        .push(edge("HandledEnd", "Handle", "End_1"));
    model
}

#[test]
fn child_assignee_reopen_returns_without_parent_read_grant_or_private_relation() {
    let f = Fixture::new();
    let leaf = publish_model(&f, &user_model(Some(&f.participant.user_id)));
    let outer = publish_model(
        &f,
        &caller(
            &leaf,
            BTreeMap::from([("received".into(), "outputs.answer".into())]),
        ),
    );
    let parent = messages::test_support::start_version(&f, &outer);
    let child = child_id(&f, &parent.instance_id);
    let private = repository::get_instance(&f.db, &f.participant, &child, None).unwrap();
    assert!(matches!(
        &private.calls[0],
        ProcessCallSummary::Incoming { parent: None }
    ));
    assert!(repository::get_instance(&f.db, &f.participant, &parent.instance_id, None).is_err());
    let task = private.user_tasks[0].user_task_id.clone();
    let path = f.directory.path().join("processes.db");
    let Fixture {
        directory,
        db,
        router,
        owner,
        participant,
    } = f;
    drop(router);
    drop(db);
    let reopened = crate::db::init(&path).unwrap();
    let snapshot = repository::runtime_snapshot(&reopened, &participant, &child).unwrap();
    let at = chrono::Utc::now().timestamp_millis();
    let output = json!({"answer":"verified"});
    let command = stamp("return after restart");
    let plan = runtime::plan_user_completion(&snapshot, &task, &output, None, at,
        human_input(&snapshot, &task, &command), None).unwrap();
    let result = repository::complete_user_task(
        &reopened,
        &participant,
        &command,
        &child,
        &task,
        snapshot.instance.revision,
        &output,
        None,
        repository::ProcessPlanInput::Supplied(&plan),
        at,
    )
    .unwrap();
    assert_eq!(result.instance.status, ProcessInstanceStatus::Completed);
    let returned = repository::get_instance(&reopened, &owner, &parent.instance_id, None).unwrap();
    assert_eq!(returned.status, ProcessInstanceStatus::Completed);
    assert_eq!(returned.variables["received"], "verified");
    let duplicate = repository::complete_user_task(
        &reopened,
        &participant,
        &command,
        &child,
        &task,
        snapshot.instance.revision,
        &output,
        None,
        repository::ProcessPlanInput::Supplied(&plan),
        at,
    )
    .unwrap();
    assert_eq!(duplicate.instance, result.instance);
    assert!(duplicate.cancelled_claims.is_empty());
    assert!(matches!(
        &duplicate.instance.calls[0],
        ProcessCallSummary::Incoming { parent: None }
    ));
    assert!(repository::get_instance(&reopened, &participant, &parent.instance_id, None).is_err());
    drop(reopened);
    drop(directory);
}

#[test]
fn forged_error_end_missing_node_or_wrong_source_rolls_back_every_transition_fact() {
    let f = Fixture::new();
    let mut model = user_model(None);
    let error_model = error_end_model();
    model.errors = error_model.errors;
    model
        .nodes
        .iter_mut()
        .find(|node| node.id == "End_1")
        .unwrap()
        .kind = ProcessNodeKind::ErrorEnd {
        error_ref: "Rejected".into(),
    };
    let target = publish_model(&f, &model);
    let parent_version = publish_model(
        &f,
        &with_error_handler(caller(&target, BTreeMap::new()), None),
    );
    let parent = messages::test_support::start_version(&f, &parent_version);
    let child = child_id(&f, &parent.instance_id);
    let snapshot = repository::runtime_snapshot(&f.db, &f.owner, &child).unwrap();
    let task = &snapshot.user_tasks[0];
    let at = chrono::Utc::now().timestamp_millis();
    let outputs = json!({"answer":42});
    let command = stamp("forged error source");
    let plan =
        runtime::plan_user_completion(&snapshot, &task.user_task_id, &outputs, None, at,
            human_input(&snapshot, &task.user_task_id, &command), None).unwrap();
    for mutation in 0..4 {
        let mut forged = plan.clone();
        let event = forged
            .events
            .iter_mut()
            .find(|event| event.kind == "error_end_reached")
            .unwrap();
        match mutation {
            0 => event.node_id = None,
            1 => event.data["source_instance_id"] = json!(parent.instance_id),
            2 => event.data["source_token_id"] = json!(task.token_id),
            3 => event.data["source_event_id"] = json!(Uuid::new_v4().to_string()),
            _ => unreachable!(),
        }
        let before = transition_rows(&f);
        assert!(repository::complete_user_task(
            &f.db,
            &f.owner,
            &command,
            &child,
            &task.user_task_id,
            snapshot.instance.revision,
            &outputs,
            None,
            repository::ProcessPlanInput::Supplied(&forged),
            at,
        )
        .is_err());
        assert_eq!(
            transition_rows(&f),
            before,
            "forged fact must not complete/cancel any local or called control"
        );
    }
    let committed = repository::complete_user_task(
        &f.db,
        &f.owner,
        &command,
        &child,
        &task.user_task_id,
        snapshot.instance.revision,
        &outputs,
        None,
        repository::ProcessPlanInput::Supplied(&plan),
        at,
    )
    .unwrap();
    assert_eq!(committed.instance.status, ProcessInstanceStatus::Error);
    let returned = repository::get_instance(&f.db, &f.owner, &parent.instance_id, None).unwrap();
    assert_eq!(returned.status, ProcessInstanceStatus::Completed);
    assert_eq!(returned.variables["source"]["source_instance_id"], child);
    assert_eq!(
        events(&f, &child)
            .iter()
            .filter(|event| event.kind == "error_end_reached")
            .count(),
        1
    );
}

#[test]
fn storage_failure_after_child_start_rolls_back_parent_child_link_and_command() {
    let f = Fixture::new();
    let target = publish_model(&f, &super::model::starter_model());
    let version = publish_model(&f, &caller(&target, BTreeMap::new()));
    let id = Uuid::new_v4().to_string();
    let at = chrono::Utc::now().timestamp_millis();
    let command = stamp("atomic fast child");
    let plan = runtime::plan_start(
        &version.model, &version.model.process_id, crate::processes::runtime::test_support::ordinary_start_id(&version.model),
        &id,
        &f.owner,
        &version.definition_id,
        version.version,
        json!({}),
        runtime::StartCause::Manual,
        at,
        manual_input(&command),
    None)
    .unwrap();
    f.db.write().unwrap().execute_batch("CREATE TRIGGER fail_call_entered BEFORE INSERT ON bpmn_events WHEN NEW.kind='call_entered' BEGIN SELECT RAISE(ABORT,'controlled call storage failure'); END;").unwrap();
    let before = transition_rows(&f);
    let failure = repository::start_instance(
        &f.db,
        &f.owner,
        &command,
        &id,
        &version.definition_id,
        version.version,
        &json!({}), None, None,
        repository::ProcessPlanInput::Supplied(&plan),
        at,
    )
    .unwrap_err();
    assert!(format!("{failure:#}").contains("controlled call storage failure"));
    assert_eq!(transition_rows(&f), before);
    f.db.write()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_call_entered")
        .unwrap();
    let actual = repository::start_instance(
        &f.db,
        &f.owner,
        &command,
        &id,
        &version.definition_id,
        version.version,
        &json!({}), None, None,
        repository::ProcessPlanInput::Supplied(&plan),
        at,
    )
    .unwrap();
    assert_eq!(actual.status, ProcessInstanceStatus::Completed);
    let conn = f.db.read().unwrap();
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM bpmn_instances", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM bpmn_calls", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM bpmn_commands WHERE command_id=?1",
            [&command.command_id],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

