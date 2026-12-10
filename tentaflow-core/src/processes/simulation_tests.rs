// ============ File: simulation_tests.rs - deterministic simulation store regressions ============

use super::model::starter_model;
use super::repository::ProcessActor;
use super::simulation::{PrivateSimulationMode, AuthenticatedSimulationAction, AuthenticatedSimulationSource, SimulationDatabase, SimulationRegistry, SimulationSourceInput, SimulationStore};
use super::simulation_schema;
use rusqlite::{params, Connection};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tentaflow_protocol::processes::{ProcessNode, ProcessNodeKind, ProcessSequenceFlow};

pub(super) fn linear_activity_model(kind: ProcessNodeKind) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = starter_model();
    model.nodes.insert(
        1,
        ProcessNode {
            id: "Script_1".into(),
            name: "Compute answer".into(),
            kind,
            repeat: None,
            activity_io: None,
        },
    );
    model.sequence_flows = vec![
        ProcessSequenceFlow {
            id: "Flow_ToScript".into(),
            source_id: "Start_1".into(),
            target_id: "Script_1".into(),
            condition: None,
            call_start_node_id: None,
        },
        ProcessSequenceFlow {
            id: "Flow_ToEnd".into(),
            source_id: "Script_1".into(),
            target_id: "End_1".into(),
            condition: None,
            call_start_node_id: None,
        },
    ];
    model
}

fn script_model() -> tentaflow_protocol::processes::ProcessModel {
    linear_activity_model(ProcessNodeKind::ScriptTask {
        script: "vars.value + 1".into(),
        output_mapping: BTreeMap::from([("answer".into(), "outputs".into())]),
    })
}

pub(super) fn source_input_for(model: tentaflow_protocol::processes::ProcessModel) -> SimulationSourceInput {
    let model_json = serde_json::to_string(&model).expect("simulation model serializes");
    let model_sha256 = hex::encode(Sha256::digest(model_json.as_bytes()));
    SimulationSourceInput {
        org_id: "org-simulation".into(),
        owner_user_id: "user-simulation".into(),
        actor_user_id: "user-simulation".into(),
        definition_id: "definition-simulation".into(),
        definition_name: "Simulation definition".into(),
        version: 1,
        model_json,
        model_sha256,
        selected_process_id: "Process_1".into(),
        start_node_id: "Start_1".into(),
        acl_snapshot_json: json!({"permitted_user_ids":["user-simulation"]}).to_string(),
        scenario_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        start_ms: 1_000,
        horizon_ms: 10_000,
        tick_duration_ms: 100,
        call_closure: Default::default(),
    }
}

fn source_input() -> SimulationSourceInput {
    source_input_for(script_model())
}

pub(super) fn create_store(input: SimulationSourceInput) -> anyhow::Result<SimulationStore> {
    SimulationStore::create(AuthenticatedSimulationSource::from_test(input))
}

pub(super) fn test_authorization(store: &SimulationStore) -> AuthenticatedSimulationAction {
    let source = store.source();
    AuthenticatedSimulationAction::for_test(
        source,
        &ProcessActor {
            org_id: source.org_id.clone(),
            user_id: source.actor_user_id.clone(),
        },
    )
}

pub(super) fn reopen_store(
    database: SimulationDatabase,
    simulation_id: &str,
    actor: ProcessActor,
) -> anyhow::Result<SimulationStore> {
    let source = SimulationStore::source_pin(&database, simulation_id)?;
    let authorization = AuthenticatedSimulationAction::for_test(&source, &actor);
    SimulationStore::open(database, simulation_id, actor, authorization)
        .map_err(|error| error.error)
}

#[test]
fn simulation_private_schema_rejects_orphan_rows_and_rolls_back_full_transaction() {
    let mut connection = Connection::open_in_memory().expect("open private connection");
    crate::db::migrations::run(&connection).expect("initialize production schema");
    simulation_schema::initialize(&connection).expect("initialize private schema");
    let transaction = connection.transaction().expect("begin private transaction");
    transaction
        .execute(
            "INSERT INTO simulation_meta(simulation_id,scenario_sha256,profile,org_id,actor_user_id,definition_id,version,model_sha256,status,revision,instance_id,created_at_ms,updated_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'running',1,NULL,0,0)",
            params![
                "00000000-0000-5000-8000-000000000001",
                "a".repeat(64),
                "script_user_manual",
                "org-simulation",
                "user-simulation",
                "definition-simulation",
                1,
                "b".repeat(64),
            ],
        )
        .expect("insert temporary simulation identity");
    assert!(transaction
        .execute(
            "INSERT INTO simulation_trace_steps(trace_step_id,simulation_id,ordinal,action,at_ms,request_sha256,result_sha256,data_json) VALUES(?1,?2,0,'test',0,?3,?4,'{}')",
            params![
                "00000000-0000-5000-8000-000000000002",
                "00000000-0000-5000-8000-000000000001",
                "b".repeat(64),
                "c".repeat(64),
            ],
        )
        .is_err());
    transaction.rollback().expect("rollback orphan transaction");
    let identities: i64 = connection
        .query_row("SELECT COUNT(*) FROM simulation_meta", [], |row| row.get(0))
        .expect("count rolled back identities");
    assert_eq!(identities, 0);
}

#[test]
fn simulation_reader_rejects_actor_outside_captured_acl() {
    let mut store = create_store(source_input()).expect("capture source pin");
    let simulation_id = store.simulation_id().to_owned();
    store
        .start(test_authorization(&store), json!({"value": 1}))
        .expect("start sandbox");
    let database = store.into_database();
    assert!(reopen_store(
        database,
        &simulation_id,
        ProcessActor {
            org_id: "org-simulation".into(),
            user_id: "user-outside-acl".into(),
        },
    )
    .is_err());
}

#[test]
fn simulation_registry_caps_one_organization_without_starving_another() {
    let registry = SimulationRegistry::new();
    let mut reservations = Vec::new();
    for index in 0..4 {
        reservations.push(
            registry
                .reserve_start("org-greedy", &format!("greedy-owner-{index}"))
                .expect("reserve within the organization share"),
        );
    }
    let error = registry
        .reserve_start("org-greedy", "greedy-owner-4")
        .expect_err("a fifth reservation must exceed the organization share");
    assert!(format!("{error:#}").contains("organization has reached"));
    registry
        .reserve_start("org-modest", "modest-owner")
        .expect("another organization still has capacity");
    drop(reservations.pop());
    registry
        .reserve_start("org-greedy", "greedy-owner-4")
        .expect("releasing a reservation frees the organization slot");
}

#[test]
fn production_transaction_is_refused_a_simulation_transition() {
    let simulation = create_store(source_input()).expect("capture source pin");
    let proof = PrivateSimulationMode::prove_for_test(
        &simulation.into_database().into_connection_for_test(),
    )
    .expect("a private simulation database proves its mode");

    let directory = tempfile::tempdir().expect("production fixture directory");
    let production = crate::db::init(&directory.path().join("processes.db"))
        .expect("production process database");
    assert!(PrivateSimulationMode::prove_for_test(&production.read().expect("read")).is_err());
    let mut connection = production.write().expect("production writer");
    let transaction = connection.transaction().expect("production transaction");
    let error = super::repository::apply_simulation_plan_on(
        &transaction,
        proof,
        &ProcessActor {
            org_id: "org-simulation".into(),
            user_id: "user-simulation".into(),
        },
        "instance-1",
        1,
        &super::repository::RuntimePlan::initial(json!({})),
        1_000,
        None,
        None,
    )
    .expect_err("a proof minted on a private database must not authorize a production write");
    assert!(
        format!("{error:#}").contains("private simulation database"),
        "{error:#}"
    );
}

