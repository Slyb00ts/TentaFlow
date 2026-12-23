// ============ File: simulation_service_tests.rs - simulated Service steps, verification and production parity ============

use std::collections::BTreeMap;

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityOutcome, ActivityResult, ActivityVerification, ProcessModel, ProcessNode, ProcessNodeKind, ProcessSimulationServiceFixture, ProcessSimulationServiceMode, ServiceImplementation};

use super::model::starter_model;
use super::runtime::test_support::edge;
use super::simulation::{SimulationServiceError, SimulationStore, SimulationView, SERVICE_FIXTURE_INVALID, SERVICE_REAL_EXECUTION_UNSUPPORTED, SERVICE_SIDE_EFFECTS_NOT_CONFIRMED};
use super::simulation_tests::{create_store, source_input_for, test_authorization};

const SERVICE: &str = "Service_1";

fn node(id: &str, kind: ProcessNodeKind) -> ProcessNode {
    ProcessNode {
        id: id.into(),
        name: format!("Step {id}"),
        kind,
        repeat: None,
        activity_io: None,
    }
}

fn service_kind(
    verification: ActivityVerification,
    result_expression: Option<&str>,
) -> ProcessNodeKind {
    ProcessNodeKind::ServiceTask {
        retry: None,
        flow_id: "flow-simulation-service".into(),
        input_mapping: BTreeMap::from([("seed".into(), "vars.answer".into())]),
        output_mapping: BTreeMap::from([("service_answer".into(), "outputs.answer".into())]),
        verification,
        timeout_seconds: 30,
        result_expression: result_expression.map(str::to_owned),
        implementation: ServiceImplementation::default(),
    }
}

/// Start, a script, a Service task, a user task and End: the path a process
/// takes when a step is handed to a flow in the middle of human work.
fn chain_model(
    verification: ActivityVerification,
    result_expression: Option<&str>,
    implementation: ServiceImplementation,
) -> ProcessModel {
    let mut model = starter_model();
    let mut service = service_kind(verification, result_expression);
    if let ProcessNodeKind::ServiceTask { implementation: slot, flow_id, .. } = &mut service {
        // Only a flow step names a flow; a tool or an unbound step must not.
        if !matches!(implementation, ServiceImplementation::Flow) {
            flow_id.clear();
        }
        *slot = implementation;
    }
    model.nodes = vec![
        model.nodes[0].clone(),
        node(
            "Script_1",
            ProcessNodeKind::ScriptTask {
                script: "vars.value + 1".into(),
                output_mapping: BTreeMap::from([("answer".into(), "outputs".into())]),
            },
        ),
        node(SERVICE, service),
        node(
            "User_1",
            ProcessNodeKind::UserTask {
                assignee_user_id: Some("user-simulation".into()),
                output_mapping: BTreeMap::new(),
                work: None,
            },
        ),
        model.nodes.last().expect("starter End").clone(),
    ];
    model.sequence_flows = vec![
        edge("ToScript", "Start_1", "Script_1"),
        edge("ToService", "Script_1", SERVICE),
        edge("ToUser", SERVICE, "User_1"),
        edge("ToEnd", "User_1", "End_1"),
    ];
    model
}

fn human_chain() -> ProcessModel {
    chain_model(ActivityVerification::Human, None, ServiceImplementation::default())
}

fn completed(outputs: Value) -> ActivityResult {
    ActivityResult {
        outcome: ActivityOutcome::Completed,
        code: None,
        summary: "The pinned flow returned an activity result".into(),
        outputs,
        evidence: Vec::new(),
    }
}

fn authorize(store: &SimulationStore) -> super::simulation::AuthenticatedSimulationAction {
    test_authorization(store)
}

/// Advances until the first Service step waits, or the run stops moving.
fn drive_to_service(store: &mut SimulationStore) -> SimulationView {
    let mut view = store.view(authorize(store)).expect("read the run");
    for _ in 0..8 {
        if !view.service_waits.is_empty() {
            break;
        }
        view = store.advance(authorize(store)).expect("advance the run");
    }
    view
}

fn service_error(error: &anyhow::Error) -> &'static str {
    error
        .downcast_ref::<SimulationServiceError>()
        .unwrap_or_else(|| panic!("a typed Service refusal was expected, got {error:#}"))
        .code
}

fn fixture(node_id: &str, mode: ProcessSimulationServiceMode) -> ProcessSimulationServiceFixture {
    ProcessSimulationServiceFixture {
        node_id: node_id.into(),
        mode,
        result: None,
        verdict: None,
        confirm_side_effects: false,
    }
}

#[test]
fn fixtures_are_refused_with_stable_codes_and_real_execution_never_runs() {
    let cases: Vec<(Vec<ProcessSimulationServiceFixture>, &str)> = vec![
        (vec![fixture("Nope", ProcessSimulationServiceMode::Fixture)], SERVICE_FIXTURE_INVALID),
        (vec![fixture(SERVICE, ProcessSimulationServiceMode::Fixture)], SERVICE_FIXTURE_INVALID),
        (
            vec![ProcessSimulationServiceFixture {
                result: Some(completed(json!({}))),
                ..fixture(SERVICE, ProcessSimulationServiceMode::Result)
            }],
            SERVICE_FIXTURE_INVALID,
        ),
        (
            vec![
                fixture(SERVICE, ProcessSimulationServiceMode::Result),
                fixture(SERVICE, ProcessSimulationServiceMode::Result),
            ],
            SERVICE_FIXTURE_INVALID,
        ),
        (
            vec![fixture(SERVICE, ProcessSimulationServiceMode::RealExecution)],
            SERVICE_SIDE_EFFECTS_NOT_CONFIRMED,
        ),
        (
            vec![ProcessSimulationServiceFixture {
                confirm_side_effects: true,
                ..fixture(SERVICE, ProcessSimulationServiceMode::RealExecution)
            }],
            SERVICE_REAL_EXECUTION_UNSUPPORTED,
        ),
    ];
    for (fixtures, code) in cases {
        let mut store = create_store(source_input_for(human_chain())).expect("capture");
        let error = store
            .set_service_fixtures(&fixtures)
            .expect_err("the fixture set is refused");
        assert_eq!(service_error(&error), code, "{error:#}");
        assert!(format!("{error:#}").starts_with(code));
        // Nothing of a refused set is kept.
        let waiting = {
            store.start(authorize(&store), json!({"value": 1})).expect("start");
            drive_to_service(&mut store)
        };
        assert_eq!(waiting.service_waits[0].mode, ProcessSimulationServiceMode::Result);
    }
}

