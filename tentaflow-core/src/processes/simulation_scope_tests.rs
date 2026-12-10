// ============ File: simulation_scope_tests.rs - embedded sub-processes in a private simulation ============

use serde_json::Value;
use tentaflow_protocol::processes::{
    ProcessNode, ProcessNodeKind, ProcessUserTaskKind, ProcessUserTaskStatus,
};

use super::simulation::{SimulationStore, SimulationView};
use super::simulation_tests::test_authorization;

pub(crate) fn node(id: &str, kind: ProcessNodeKind) -> ProcessNode {
    ProcessNode {
        id: id.into(),
        name: format!("Step {id}"),
        kind,
        repeat: None,
        activity_io: None,
    }
}

fn authorize(store: &SimulationStore) -> super::simulation::AuthenticatedSimulationAction {
    test_authorization(store)
}

/// Advances until the predicate holds, or panics when the run never gets there.
pub(crate) fn advance_until(
    store: &mut SimulationStore,
    what: &str,
    done: impl Fn(&SimulationView) -> bool,
) -> SimulationView {
    let mut view = store.view(authorize(store)).expect("read the run");
    for _ in 0..60 {
        if done(&view) {
            return view;
        }
        view = store.advance(authorize(store)).expect("advance the run");
    }
    panic!("the run never reached: {what}");
}

pub(crate) fn open_work(
    view: &SimulationView,
) -> Vec<&tentaflow_protocol::processes::ProcessUserTask> {
    view.user_tasks
        .iter()
        .filter(|task| {
            task.status == ProcessUserTaskStatus::Open && task.kind == ProcessUserTaskKind::Work
        })
        .collect()
}

pub(crate) fn complete_open_work(store: &mut SimulationStore, outputs: Value) -> SimulationView {
    let view = store.view(authorize(store)).expect("read the run");
    let task_id = open_work(&view)
        .first()
        .expect("an open task")
        .user_task_id
        .clone();
    store
        .complete_user_task(authorize(store), &task_id, outputs, None)
        .expect("complete the task")
}
