// ===== File: agent_sink_tests.rs - agent steps: publication, binding and the core.task_complete sink =====

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityResult, ActivityVerification, ProcessModel, ProcessNodeKind, ServiceImplementation};
use tokio_util::sync::CancellationToken;

use super::agent_sink::{binding_from_meta, complete_task, sealed_meta, step_iteration_cap, ProcessActivityBinding, PROCESS_ACTIVITY_META_KEY};
use super::repository::{self, ClaimedProcessJob};
use super::runtime::test_support::*;
use super::tool_task_tests::now_ms;
use crate::agents::run_manager::AgentFlowOutcome;
use crate::agents::{AgentPrincipal, AgentRunManager, BackgroundFlowRunner};
use crate::db::models::AgentParams;
use crate::flow_engine::dispatcher::FlowRef;
use crate::flow_engine::dispatchers::ProgressSink;
use crate::flow_engine::envelope::FlowEnvelope;
use crate::flow_engine::progress_broker::ProgressBroker;

pub(crate) const AGENT_ID: &str = "11111111-2222-4333-8444-555555555555";

pub(crate) fn seed_agent(
    fixture: &Fixture,
    id: &str,
    tools_json: &str,
    max_iterations: i64,
    enabled: bool,
) {
    crate::db::repository::upsert_agent(
        &fixture.db,
        &AgentParams {
            runtime_json: crate::agents::LLM_RUNTIME_JSON,
            id,
            name: id,
            display_name: None,
            description: "process step agent",
            system_prompt: Some("Work carefully."),
            model: None,
            tools_json,
            skills_json: "{}",
            params_json: "{}",
            max_iterations,
            timeout_secs: 600,
            max_subagents: 0,
            max_spawn_depth: 1,
            flow_id: None,
            routable: false,
            is_enabled: enabled,
            on_child_complete: "notify",
            allowed_agents_json: None,
            actor_user_id: None,
        },
    )
    .expect("seed agent");
}

pub(crate) fn agent_implementation(
    agent_id: &str,
    allowed_tools: &[&str],
    output_schema: Option<Value>,
) -> ServiceImplementation {
    ServiceImplementation::Agent {
        agent_id: agent_id.into(),
        goal_expression: "\"Summarise the case\"".into(),
        allowed_tools: allowed_tools
            .iter()
            .map(|tool| (*tool).to_owned())
            .collect(),
        max_iterations: 5,
        output_schema,
    }
}

pub(crate) fn agent_model(implementation: ServiceImplementation) -> ProcessModel {
    let mut model = service_model(
        "",
        ActivityVerification::Condition {
            expression: "true".into(),
        },
    );
    let node = model
        .nodes
        .iter_mut()
        .find(|node| node.id == "Service")
        .unwrap();
    node.kind = ProcessNodeKind::ServiceTask {
        retry: None,
        flow_id: String::new(),
        input_mapping: BTreeMap::new(),
        output_mapping: BTreeMap::new(),
        verification: ActivityVerification::Condition {
            expression: "true".into(),
        },
        timeout_seconds: 120,
        result_expression: None,
        implementation,
    };
    model
}

/// Writes an `agent_runs` row the way the run manager does and moves it to
/// `status`, so the sink has a run row to check.
pub(crate) fn insert_run(
    fixture: &Fixture,
    run_id: &str,
    agent_id: &str,
    parent_run_id: Option<&str>,
    correlation_id: Option<&str>,
    status: &str,
) {
    let principal = AgentPrincipal::user(&fixture.owner.user_id);
    crate::db::repository::create_agent_run(
        &fixture.db,
        &crate::db::models::NewAgentRun {
            id: run_id,
            agent_id,
            parent_run_id,
            flow_execution_id: None,
            user_id: principal.user_id(),
            org_id: principal.org_id.as_deref(),
            prompt: "Summarise the case",
            origin: principal.origin.as_str(),
            actor_kind: principal.actor.kind().as_str(),
            actor_id: principal.actor.id(),
            actor_user_id: principal.actor.user_id(),
            correlation_id,
        },
    )
    .expect("insert the run row");
    crate::db::repository::update_agent_run_status(
        &fixture.db,
        run_id,
        &crate::db::models::AgentRunStatusUpdate {
            status,
            ..Default::default()
        },
    )
    .expect("set the run status");
}

/// A started process whose agent step is claimed and past the dispatch
/// boundary, with the running top-level run the executor would have spawned for
/// it: the only state in which the sink may record a report.
pub(crate) fn running_step(
    fixture: &Fixture,
    implementation: ServiceImplementation,
) -> (ClaimedProcessJob, ProcessActivityBinding) {
    let ServiceImplementation::Agent { agent_id, .. } = &implementation else {
        panic!("an agent step is needed");
    };
    let agent_id = agent_id.clone();
    let (claimed, binding) = step_past_the_boundary(fixture, implementation);
    insert_run(
        fixture,
        &binding.agent_run_id(),
        &agent_id,
        None,
        Some(&binding.invocation_id),
        "running",
    );
    (claimed, binding)
}

/// The same step before any run exists for it: the state in which the executor
/// spawns the run.
pub(crate) fn step_past_the_boundary(
    fixture: &Fixture,
    implementation: ServiceImplementation,
) -> (ClaimedProcessJob, ProcessActivityBinding) {
    start_model(fixture, &agent_model(implementation.clone()));
    let claimed = repository::claim_job(&fixture.db, "agent-worker", now_ms())
        .unwrap()
        .expect("claim the queued agent step");
    assert!(repository::commit_job_dispatch_boundary(
        &fixture.db,
        &claimed,
        "agent-worker",
        now_ms()
    )
    .unwrap());
    let ServiceImplementation::Agent {
        allowed_tools,
        output_schema,
        ..
    } = implementation
    else {
        panic!("an agent step is needed");
    };
    let binding = ProcessActivityBinding {
        invocation_id: claimed.invocation_id.clone(),
        instance_id: claimed.job.instance_id.clone(),
        node_id: claimed.job.node_id.clone(),
        attempt: claimed.job.attempt,
        fence: claimed.job.fence,
        allowed_tools,
        output_schema,
        role: crate::processes::agent_sink::BindingRole::Work,
    };
    (claimed, binding)
}

fn completions(fixture: &Fixture) -> Vec<(String, String, ActivityResult)> {
    let conn = fixture.db.read().unwrap();
    let mut statement = conn
        .prepare("SELECT invocation_id,run_id,result_json FROM bpmn_agent_completions ORDER BY created_at_ms")
        .unwrap();
    statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                serde_json::from_str::<ActivityResult>(&row.get::<_, String>(2)?).unwrap(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn report(
    fixture: &Fixture,
    binding: &ProcessActivityBinding,
    arguments: Value,
) -> Result<Value, String> {
    complete_task(
        &fixture.db,
        binding,
        &binding.agent_run_id(),
        &arguments,
        now_ms(),
    )
}

fn finished(summary: &str, outputs: Value) -> Value {
    json!({"outcome": "completed", "summary": summary, "outputs": outputs})
}

#[test]
fn the_table_itself_refuses_a_second_row_and_any_edit() {
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    let (claimed, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
    report(&fixture, &binding, finished("first", json!({}))).unwrap();

    let conn = fixture.db.write().unwrap();
    assert!(conn
        .execute(
            "INSERT INTO bpmn_agent_completions(invocation_id,run_id,result_json,created_at_ms) \
             VALUES(?1,'r','{}',1)",
            [&claimed.invocation_id],
        )
        .is_err());
    let edit = conn
        .execute("UPDATE bpmn_agent_completions SET result_json='{}'", [])
        .unwrap_err();
    assert!(
        edit.to_string().contains("agent completion is immutable"),
        "{edit}"
    );
}

#[test]
fn a_report_for_another_invocation_is_not_recorded() {
    // The model cannot choose the target; the binding is the whole identity. A
    // binding that names an invocation of another step finds no running step of
    // that identity, and the run id check refuses a run that was not spawned
    // for the invocation at all.
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));

    let foreign = ProcessActivityBinding {
        invocation_id: "another-invocation".into(),
        ..binding.clone()
    };
    let refusal = complete_task(
        &fixture.db,
        &foreign,
        &binding.agent_run_id(),
        &finished("x", json!({})),
        now_ms(),
    )
    .unwrap_err();
    assert!(
        refusal.contains("was not started for the step"),
        "{refusal}"
    );
    let refusal = complete_task(
        &fixture.db,
        &foreign,
        &foreign.agent_run_id(),
        &finished("x", json!({})),
        now_ms(),
    )
    .unwrap_err();
    assert!(refusal.contains("no longer running"), "{refusal}");
    assert!(completions(&fixture).is_empty());
}

#[test]
fn arguments_cannot_name_a_target() {
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
    for key in ["invocation_id", "instance_id", "node_id", "run_id", "fence"] {
        let mut arguments = finished("x", json!({}));
        arguments[key] = json!("someone-else");
        let refusal = report(&fixture, &binding, arguments).unwrap_err();
        assert!(refusal.contains("unknown report field"), "{key}: {refusal}");
    }
    assert!(completions(&fixture).is_empty());
}

#[test]
fn the_binding_round_trips_through_run_meta_and_a_forged_one_is_refused() {
    let binding = ProcessActivityBinding {
        invocation_id: "inv".into(),
        instance_id: "ins".into(),
        node_id: "n".into(),
        attempt: 1,
        fence: 7,
        allowed_tools: vec!["core.skill_view".into()],
        output_schema: Some(json!({"type": "object"})),
        role: crate::processes::agent_sink::BindingRole::Work,
    };
    let (key, value) = binding.meta_entry();
    assert_eq!(key, PROCESS_ACTIVITY_META_KEY);
    let mut meta = BTreeMap::new();
    meta.insert(key.to_owned(), value);
    assert_eq!(binding_from_meta(&meta), Some(binding));

    assert_eq!(binding_from_meta(&BTreeMap::new()), None);
    meta.insert(
        PROCESS_ACTIVITY_META_KEY.to_owned(),
        json!({"invocation_id": "inv"}),
    );
    assert_eq!(binding_from_meta(&meta), None);
}

/// Runs the agent the way the process executor will: through the manager, with
/// the binding handed to `spawn_with_run_id` as extra meta, and a scripted
/// runner standing in for the model that reports through the sink. The runner
/// reports under `scope`, the id the engine is executing (what the real
/// `tool_exec` reads from `ExecutionContext::request_id`), never under an id it
/// finds in meta.
struct ReportingRunner {
    db: crate::db::DbPool,
    reports: Vec<Value>,
    seen: tokio::sync::mpsc::UnboundedSender<Vec<Result<Value, String>>>,
}

#[async_trait]
impl BackgroundFlowRunner for ReportingRunner {
    async fn run_agent_flow(
        &self,
        _flow: FlowRef,
        initial: FlowEnvelope,
        _principal: AgentPrincipal,
        _deadline: Option<std::time::Instant>,
        _cancel: CancellationToken,
        _progress: Arc<dyn ProgressSink>,
        _settle: Arc<crate::flow_engine::node_adapter::RunSettle>,
        scope: String,
    ) -> anyhow::Result<AgentFlowOutcome> {
        let binding = binding_from_meta(&initial.meta).expect("the spawn carried the binding");
        let outcomes = self
            .reports
            .iter()
            .map(|arguments| complete_task(&self.db, &binding, &scope, arguments, now_ms()))
            .collect();
        self.seen.send(outcomes).unwrap();
        Ok(AgentFlowOutcome {
            text: "done".into(),
            usage: Default::default(),
            model: None,
            iterations: None,
        })
    }
}

/// Spawns a run through the manager with a runner that tries to report the
/// given arguments, and returns what the sink answered.
async fn reports_from_a_spawned_run(
    fixture: &Fixture,
    spawn: impl FnOnce(
        Arc<AgentRunManager>,
        AgentPrincipal,
    ) -> futures::future::BoxFuture<'static, String>,
) -> Vec<Result<Value, String>> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let manager = Arc::new(AgentRunManager::new(
        fixture.db.clone(),
        Arc::new(ReportingRunner {
            db: fixture.db.clone(),
            reports: vec![finished("hijack", json!({}))],
            seen: sender,
        }),
        Arc::new(ProgressBroker::new()),
        2,
    ));
    manager.attach_self();
    let run_id = spawn(
        manager.clone(),
        AgentPrincipal::user(&fixture.owner.user_id),
    )
    .await;
    manager
        .await_run(&run_id, Duration::from_secs(10))
        .await
        .unwrap();
    receiver.recv().await.unwrap()
}

#[tokio::test]
async fn a_run_with_a_forged_binding_and_an_id_of_its_own_cannot_report_for_the_step() {
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    let (_, binding) = running_step(&fixture, agent_implementation(AGENT_ID, &[], None));
    // `spawn` mints its own id: a run nobody derived from the invocation, whose
    // meta nevertheless carries the genuine binding.
    let outcomes = reports_from_a_spawned_run(&fixture, |manager, principal| {
        let entry = binding.meta_entry();
        Box::pin(async move {
            manager
                .spawn(
                    AGENT_ID,
                    "hijack",
                    None,
                    &principal,
                    &[],
                    &[entry],
                    None,
                    None,
                )
                .await
                .unwrap()
        })
    })
    .await;
    assert!(outcomes[0]
        .as_ref()
        .unwrap_err()
        .contains("was not started for the step"));
    assert!(completions(&fixture).is_empty());
}

// --- Publication ---------------------------------------------------------------

#[test]
fn the_tool_list_and_iteration_budget_of_a_step_come_from_the_process_model_not_run_meta() {
    let fixture = Fixture::new();
    seed_agent(
        &fixture,
        AGENT_ID,
        r#"["core.skill_view","core.fs_read"]"#,
        10,
        true,
    );
    let (_, binding) = running_step(
        &fixture,
        agent_implementation(AGENT_ID, &["core.skill_view"], None),
    );
    let run_id = binding.agent_run_id();

    // The budget is the published one whatever meta holds: there is no entry to delete.
    assert_eq!(step_iteration_cap(&fixture.db, &run_id).unwrap(), Some(5));
    assert_eq!(
        step_iteration_cap(&fixture.db, "not-a-step-run").unwrap(),
        None
    );

    // A harness node widened the list in the binding it carries.
    let mut widened = binding.clone();
    widened.allowed_tools = vec!["core.skill_view".into(), "core.fs_read".into()];
    let forged = BTreeMap::from([widened.meta_entry()].map(|(key, value)| (key.to_owned(), value)));
    let sealed = sealed_meta(&fixture.db, &run_id, false, &forged);
    assert_eq!(
        binding_from_meta(&sealed).unwrap().allowed_tools,
        ["core.skill_view"]
    );
    // A node dropped the binding altogether: the step is still a step.
    let restored = sealed_meta(&fixture.db, &run_id, false, &BTreeMap::new());
    assert_eq!(binding_from_meta(&restored), Some(binding.clone()));
    // A run that is not a step keeps exactly the meta it has.
    assert_eq!(sealed_meta(&fixture.db, "another-run", false, &forged), forged);
}

