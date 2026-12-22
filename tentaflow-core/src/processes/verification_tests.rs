// ===== File: verification_tests.rs - test and critic verification of Service steps: stage, sink, planner and restart =====

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityOutcome, ActivityResult, ActivityVerification, ProcessInstanceStatus, ProcessModel, ProcessNodeKind, ProcessUserTaskKind, VerificationOnFailure};
use tokio_util::sync::CancellationToken;

use super::agent_exec_tests::{claim_and_execute, incident_codes, install, interrupt_run, report, snapshot, Script};
use super::agent_sink::{complete_task, critic_tools, BindingRole, ProcessActivityBinding};
use super::agent_sink_tests::{
    agent_implementation, agent_model, insert_run, seed_agent, AGENT_ID,
};
use super::repository::{self, ActivityResultOrigin, ClaimedProcessJob};
use super::runtime::test_support::*;
use super::tool_task_tests::now_ms;

const CRITIC_ID: &str = "99999999-8888-4777-8666-555555555555";
const CRITERIA: &str = "The answer must cite a source.";

/// A verification flow whose verdict is the given outcome; `Completed` approves.
fn verifier_graph(outcome: &str, summary: &str) -> String {
    let expression = format!(
        "{{'outcome':'{outcome}','code':null,'summary':'{summary}','outputs':{{}},'evidence':[]}}"
    );
    json!({"nodes":[{"id":"trigger","type":"trigger","config":{}},
        {"id":"result","type":"activity_result","config":{"result_expression":expression}}],
        "edges":[{"from":"trigger","to":"result","from_port":"text","to_port":"in"}]})
    .to_string()
}

fn test_mode(flow_id: &str, on_failure: VerificationOnFailure) -> ActivityVerification {
    ActivityVerification::Test {
        flow_id: flow_id.into(),
        on_failure,
    }
}

fn critic_mode(on_failure: VerificationOnFailure) -> ActivityVerification {
    ActivityVerification::Critic {
        agent_id: CRITIC_ID.into(),
        criteria: CRITERIA.into(),
        on_failure,
    }
}

fn verdict(outcome: &str, summary: &str) -> Value {
    json!({"outcome": outcome, "summary": summary})
}

/// The Flow work step every mode test starts from; `verifier` is the pinned
/// verification flow when the mode is a test.
struct Rigged {
    fixture: Fixture,
    work_flow: String,
}

fn rigged() -> Rigged {
    let fixture = Fixture::new();
    seed_agent(
        &fixture,
        CRITIC_ID,
        r#"["core.fs_read","core.fs_write"]"#,
        10,
        true,
    );
    let work_flow = flow(&fixture.db, &fixture.owner, &graph("work-done", None));
    Rigged { fixture, work_flow }
}

fn test_verifier(rig: &Rigged, outcome: &str, summary: &str) -> String {
    flow(
        &rig.fixture.db,
        &rig.fixture.owner,
        &verifier_graph(outcome, summary),
    )
}

fn events(
    fixture: &Fixture,
    instance_id: &str,
) -> Vec<tentaflow_protocol::processes::ProcessEvent> {
    repository::list_events(&fixture.db, &fixture.owner, instance_id, 0, 200)
        .unwrap()
        .0
}

// ---------------------------------------------------------------- test mode

// -------------------------------------------------------------- critic mode

fn critic_roles(work: Script, critic: Script) -> Script {
    Script::Roles(Box::new(work), Box::new(critic))
}

fn set_verification(model: &mut ProcessModel, verification: ActivityVerification) {
    let node = model
        .nodes
        .iter_mut()
        .find(|node| node.id == "Service")
        .unwrap();
    let ProcessNodeKind::ServiceTask {
        verification: slot, ..
    } = &mut node.kind
    else {
        panic!("a service task is needed");
    };
    *slot = verification;
}

#[test]
fn the_critic_cannot_be_the_agent_that_does_the_work() {
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    let mut model = agent_model(agent_implementation(AGENT_ID, &[], None));
    set_verification(
        &mut model,
        ActivityVerification::Critic {
            agent_id: AGENT_ID.into(),
            criteria: CRITERIA.into(),
            on_failure: VerificationOnFailure::Error,
        },
    );
    let draft = super::model::validate_draft(&model);
    assert!(
        draft
            .unwrap_err()
            .to_string()
            .contains("verified by the agent that does its work"),
        "a draft already refuses it"
    );
    assert!(super::model::validate_model(&model)
        .unwrap_err()
        .to_string()
        .contains("verified by the agent that does its work"));
}

// ------------------------------------------------------------ publication

/// A copy of the Service step under another id, with its own verification.
fn with_second_step(
    model: &mut ProcessModel,
    id: &str,
    verification: ActivityVerification,
) {
    let mut copy = model
        .nodes
        .iter()
        .find(|node| node.id == "Service")
        .unwrap()
        .clone();
    copy.id = id.into();
    let ProcessNodeKind::ServiceTask {
        verification: slot, ..
    } = &mut copy.kind
    else {
        panic!("a service task is needed");
    };
    *slot = verification;
    model.nodes.push(copy);
}

#[test]
fn publication_names_every_refused_verifier_one_line_per_step() {
    let rig = rigged();
    let plain = flow(&rig.fixture.db, &rig.fixture.owner, &graph("x", None));
    let archived = test_verifier(&rig, "Completed", "fine");
    rig.fixture
        .db
        .write()
        .unwrap()
        .execute("UPDATE flows SET status='draft' WHERE id=?1", [&archived])
        .unwrap();
    rig.fixture
        .db
        .write()
        .unwrap()
        .execute("UPDATE agents SET is_enabled=0 WHERE id=?1", [CRITIC_ID])
        .unwrap();
    let missing = "00000000-0000-4000-8000-00000000dead";
    let mut model = service_model(
        &rig.work_flow,
        test_mode(&plain, VerificationOnFailure::Error),
    );
    with_second_step(&mut model, "Second", test_mode(missing, VerificationOnFailure::Error));
    with_second_step(&mut model, "Third", test_mode(&archived, VerificationOnFailure::Error));
    with_second_step(&mut model, "Fourth", critic_mode(VerificationOnFailure::Error));
    let refused = crate::dispatch::processes::pin_service_snapshots(
        rig.fixture.dispatcher(),
        &rig.fixture.owner,
        &model,
    )
    .unwrap_err()
    .message;
    let lines: Vec<&str> = refused.lines().collect();
    assert_eq!(lines.len(), 4, "{refused}");
    assert!(lines.iter().any(|line| line.starts_with(&format!(
        "service task Service test flow {plain}: a verification flow must end with the activity result block"
    ))), "{refused}");
    assert!(lines.contains(&format!("service task Second test flow {missing} does not exist").as_str()), "{refused}");
    assert!(lines.contains(&format!("service task Third test flow {archived} is not active").as_str()), "{refused}");
    assert!(lines.iter().any(|line| line.starts_with("service task Fourth critic: the agent \"")
        && line.ends_with("\" is disabled")), "{refused}");
    assert!(!refused.contains("ACL"), "{refused}");
}

// -------------------------------------------------------------------- sink

fn judge(
    fixture: &Fixture,
    binding: &ProcessActivityBinding,
    run_id: &str,
    arguments: Value,
) -> Result<Value, String> {
    complete_task(&fixture.db, binding, run_id, &arguments, now_ms())
}

// ------------------------------------------------------------------ restart

/// An agent step with a machine verification, past the work's dispatch
/// boundary and with the worker's run row.
fn machine_agent_step(
    fixture: &Fixture,
    verification: ActivityVerification,
) -> (ClaimedProcessJob, ProcessActivityBinding) {
    let mut model = agent_model(agent_implementation(AGENT_ID, &[], None));
    set_verification(&mut model, verification);
    start_model(fixture, &model);
    let claimed = repository::claim_job(&fixture.db, "agent-worker", now_ms())
        .unwrap()
        .unwrap();
    assert!(repository::commit_job_dispatch_boundary(
        &fixture.db,
        &claimed,
        "agent-worker",
        now_ms()
    )
    .unwrap());
    let binding = ProcessActivityBinding {
        role: BindingRole::Work,
        invocation_id: claimed.invocation_id.clone(),
        instance_id: claimed.job.instance_id.clone(),
        node_id: claimed.job.node_id.clone(),
        attempt: claimed.job.attempt,
        fence: claimed.job.fence,
        allowed_tools: Vec::new(),
        output_schema: None,
    };
    insert_run(
        fixture,
        &binding.agent_run_id(),
        AGENT_ID,
        None,
        Some(&binding.invocation_id),
        "running",
    );
    (claimed, binding)
}

#[test]
fn a_report_adopted_after_a_restart_is_never_taken_for_a_verified_result() {
    for verification in [
        critic_mode(VerificationOnFailure::Error),
        test_mode("check-flow", VerificationOnFailure::Error),
    ] {
        let fixture = Fixture::new();
        seed_agent(&fixture, AGENT_ID, "[]", 10, true);
        seed_agent(&fixture, CRITIC_ID, "[]", 10, true);
        let verifier = flow(
            &fixture.db,
            &fixture.owner,
            &verifier_graph("Completed", "fine"),
        );
        let verification = match verification {
            ActivityVerification::Test { on_failure, .. } => test_mode(&verifier, on_failure),
            other => other,
        };
        let (claimed, binding) = machine_agent_step(&fixture, verification);
        complete_task(
            &fixture.db,
            &binding,
            &binding.agent_run_id(),
            &report("finished before the stop", json!({"n": 7})),
            now_ms(),
        )
        .unwrap();
        interrupt_run(&fixture, &binding);

        let authority = super::runtime::tool_authority(fixture.dispatcher());
        repository::recover_jobs(&fixture.db, None, now_ms(), &authority).unwrap();

        // The work is not lost and not approved: a person judges it.
        let current = snapshot(&fixture, &claimed.job.instance_id);
        assert_eq!(current.instance.status, ProcessInstanceStatus::Waiting);
        assert_eq!(current.user_tasks.len(), 1);
        assert_eq!(
            current.user_tasks[0].kind,
            ProcessUserTaskKind::Verification
        );
        assert_eq!(current.user_tasks[0].outputs.get("n"), None);
        // The person reads that the verification did not pass, not a plain
        // completed result.
        let result = current.jobs[0].result.as_ref().unwrap();
        assert_eq!(result.outcome, ActivityOutcome::NeedsHuman);
        assert_eq!(result.code.as_deref(), Some("VERIFICATION_UNAVAILABLE"));
        assert!(
            result.summary.contains("not started"),
            "the verification may never have started: {}",
            result.summary
        );
        assert_eq!(result.outputs, json!({"n": 7}));
        assert!(result
            .evidence
            .iter()
            .any(|entry| entry.starts_with("tentaflow.verification:unavailable:")));
        assert!(!result
            .evidence
            .iter()
            .any(|entry| entry.starts_with("tentaflow.verification:approved:")));
        assert!(!events(&fixture, &claimed.job.instance_id)
            .iter()
            .any(|event| event.kind == "verification_passed"));
    }
}

// ----------------------------------------------------- planner and bytes

#[tokio::test]
async fn a_forged_proof_is_refused_by_the_acceptance() {
    use tentaflow_protocol::processes::VerificationKind;
    for forgery in ["another verifier", "unmarked result"] {
        let rig = rigged();
        let verifier = test_verifier(&rig, "Completed", "fine");
        let model = service_model(
            &rig.work_flow,
            test_mode(&verifier, VerificationOnFailure::Error),
        );
        start_model(&rig.fixture, &model);
        let claimed = repository::claim_job(&rig.fixture.db, "agent-worker", now_ms())
            .unwrap()
            .unwrap();
        assert!(repository::commit_job_dispatch_boundary(
            &rig.fixture.db,
            &claimed,
            "agent-worker",
            now_ms()
        )
        .unwrap());
        let work = repository::ObservedActivityResult {
            result: ActivityResult {
                outcome: ActivityOutcome::Completed,
                code: None,
                summary: "done".into(),
                outputs: json!({"variables": {"marker": "work-done"}}),
                evidence: Vec::new(),
            },
            origin: ActivityResultOrigin::Envelope,
            expression_observation: None,
            verification: None,
        };
        let reference = if forgery == "another verifier" {
            "another-flow"
        } else {
            verifier.as_str()
        };
        // A proof for another verifier, and a result that is not what the
        // verdict makes of the work, never get as far as an approval.
        let forged = repository::ObservedActivityResult {
            verification: Some(super::verification::VerificationRecord::new(
                VerificationKind::Test,
                reference,
                super::verification::VerificationVerdict::Approved,
                "fine",
                &work,
            )),
            ..work
        };
        repository::record_job_observation(
            &rig.fixture.db,
            &claimed,
            "agent-worker",
            &forged,
            now_ms(),
        )
        .unwrap();
        let authority = super::runtime::tool_authority(rig.fixture.dispatcher());
        repository::recover_jobs(&rig.fixture.db, None, now_ms(), &authority).unwrap();
        let current = snapshot(&rig.fixture, &claimed.job.instance_id);
        assert_ne!(
            current.instance.status,
            ProcessInstanceStatus::Completed,
            "{forgery}"
        );
        assert_eq!(current.instance.variables.get("answer"), None, "{forgery}");
        assert!(
            !events(&rig.fixture, &claimed.job.instance_id)
                .iter()
                .any(|event| event.kind == "verification_passed"),
            "{forgery}"
        );
    }
}

#[tokio::test]
async fn human_and_condition_verification_keep_their_history_bytes() {
    let rig = rigged();
    let model = service_model(
        &rig.work_flow,
        ActivityVerification::Condition {
            expression: "true".into(),
        },
    );
    let started = start_model(&rig.fixture, &model);
    claim_and_execute(&rig.fixture).await;
    let events = events(&rig.fixture, &started.instance_id);
    let passed = events
        .iter()
        .find(|event| event.kind == "verification_passed")
        .unwrap();
    assert_eq!(passed.data, json!({"expression": "true"}));
    let result = events
        .iter()
        .find(|event| event.kind == "service_result")
        .unwrap();
    assert_eq!(
        result
            .data
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        [
            "code",
            "evidence",
            "outcome",
            "outputs",
            "result_origin",
            "summary"
        ]
        .iter()
        .map(|key| (*key).to_owned())
        .collect()
    );

    // The observation of a result nobody verified serializes as it always did.
    let plain = repository::ObservedActivityResult {
        result: ActivityResult {
            outcome: ActivityOutcome::Completed,
            code: None,
            summary: "s".into(),
            outputs: json!({}),
            evidence: Vec::new(),
        },
        origin: ActivityResultOrigin::Envelope,
        expression_observation: None,
        verification: None,
    };
    assert_eq!(
        serde_json::to_string(&plain).unwrap(),
        r#"{"result":{"outcome":"Completed","code":null,"summary":"s","outputs":{},"evidence":[]},"origin":"Envelope"}"#
    );
}

// ------------------------------------------------------------- review round

fn harness_with(node_type: &str) -> String {
    json!({"nodes":[{"id":"t1","type":"trigger","config":{}},
        {"id":"x1","type":node_type,"config":{}},
        {"id":"o1","type":"output","config":{}}],
        "edges":[{"from":"t1","to":"x1","from_port":"text","to_port":"in"},
        {"from":"x1","to":"o1","from_port":"text","to_port":"text"}]})
    .to_string()
}

fn set_harness(fixture: &Fixture, harness_flow: &str) {
    fixture
        .db
        .write()
        .unwrap()
        .execute(
            "UPDATE agents SET flow_id=?1 WHERE id=?2",
            [harness_flow, CRITIC_ID],
        )
        .unwrap();
}

#[test]
fn a_work_result_cannot_pass_for_a_verdict() {
    let imitating = |code: Option<&str>, evidence: &[&str]| ActivityResult {
        outcome: ActivityOutcome::Completed,
        code: code.map(str::to_owned),
        summary: "done".into(),
        outputs: json!({}),
        evidence: evidence.iter().map(|entry| (*entry).to_owned()).collect(),
    };
    for result in [
        imitating(Some("VERIFICATION_FAILED"), &[]),
        imitating(Some("VERIFICATION_UNAVAILABLE"), &[]),
        imitating(None, &["tentaflow.verification:approved:critic:someone"]),
        imitating(None, &["ok", "tentaflow.verification:rejected:test:x"]),
        imitating(None, &["tentaflow.verification:unavailable:test:x"]),
    ] {
        assert!(
            super::verification::reject_verdict_imitation(&result).is_err(),
            "{result:?}"
        );
    }
    assert!(super::verification::reject_verdict_imitation(&imitating(
        Some("WORK_DONE"),
        &["flow_execution_latency_ms:3", "verifying the totals"]
    ))
    .is_ok());

    // An agent cannot report one, whatever role it reports for.
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    seed_agent(&fixture, CRITIC_ID, "[]", 10, true);
    let (_, binding) = machine_agent_step(&fixture, critic_mode(VerificationOnFailure::Error));
    for arguments in [
        json!({"outcome": "completed", "summary": "s", "code": "VERIFICATION_FAILED"}),
        json!({"outcome": "completed", "summary": "s", "evidence": ["tentaflow.verification:approved:critic:x"]}),
    ] {
        let refused = complete_task(
            &fixture.db,
            &binding,
            &binding.agent_run_id(),
            &arguments,
            now_ms(),
        )
        .unwrap_err();
        assert!(refused.contains("verification"), "{refused}");
    }

    // A step that asks for no machine verification says what it likes: for it
    // these are ordinary business text, and so is the critic's own verdict.
    let fixture = Fixture::new();
    seed_agent(&fixture, AGENT_ID, "[]", 10, true);
    let (_, human) = machine_agent_step(&fixture, ActivityVerification::Human);
    complete_task(
        &fixture.db,
        &human,
        &human.agent_run_id(),
        &json!({"outcome": "completed", "summary": "s", "code": "VERIFICATION_FAILED",
            "evidence": ["verified: the totals add up"]}),
        now_ms(),
    )
    .expect("a Human step may report any code and evidence");
}

/// A completed observation with the verdict `verdict` of a test flow, as the
/// stage records it.
fn judged(
    verifier: &str,
    verdict: super::verification::VerificationVerdict,
) -> repository::ObservedActivityResult {
    use tentaflow_protocol::processes::VerificationKind;
    let work = repository::ObservedActivityResult {
        result: ActivityResult {
            outcome: ActivityOutcome::Completed,
            code: None,
            summary: "done".into(),
            outputs: json!({"variables": {"marker": "work-done"}}),
            evidence: Vec::new(),
        },
        origin: ActivityResultOrigin::Envelope,
        expression_observation: None,
        verification: None,
    };
    let record = super::verification::VerificationRecord::new(
        VerificationKind::Test,
        verifier,
        verdict,
        "fine",
        &work,
    );
    let (result, origin) = record.final_result(&work.result, VerificationOnFailure::Error);
    repository::ObservedActivityResult {
        result,
        origin,
        expression_observation: None,
        verification: Some(record),
    }
}

#[tokio::test]
async fn a_verdict_of_a_withdrawn_verifier_never_approves_and_never_strands_the_work() {
    use super::verification::VerificationVerdict::{Approved, Rejected, Unavailable};
    for (verdict, withdrawn) in [
        (Approved, false),
        (Approved, true),
        (Rejected, true),
        (Unavailable, true),
    ] {
        let rig = rigged();
        let verifier = test_verifier(&rig, "Completed", "fine");
        let model = service_model(
            &rig.work_flow,
            test_mode(&verifier, VerificationOnFailure::Error),
        );
        start_model(&rig.fixture, &model);
        let claimed = repository::claim_job(&rig.fixture.db, "agent-worker", now_ms())
            .unwrap()
            .unwrap();
        assert!(repository::commit_job_dispatch_boundary(
            &rig.fixture.db,
            &claimed,
            "agent-worker",
            now_ms()
        )
        .unwrap());
        repository::record_job_observation(
            &rig.fixture.db,
            &claimed,
            "agent-worker",
            &judged(&verifier, verdict),
            now_ms(),
        )
        .unwrap();
        if withdrawn {
            rig.fixture
                .db
                .write()
                .unwrap()
                .execute("UPDATE flows SET status='draft' WHERE id=?1", [&verifier])
                .unwrap();
        }
        let authority = super::runtime::tool_authority(rig.fixture.dispatcher());
        repository::recover_jobs(&rig.fixture.db, None, now_ms(), &authority).unwrap();
        let current = snapshot(&rig.fixture, &claimed.job.instance_id);
        let case = format!("{verdict:?}, withdrawn {withdrawn}");
        let unresolved_incidents = incident_codes(&rig.fixture, &claimed.job.job_id);
        match (verdict, withdrawn) {
            (Approved, false) => {
                assert_eq!(
                    current.instance.status,
                    ProcessInstanceStatus::Completed,
                    "{case}"
                );
                assert_eq!(current.instance.variables["answer"], "work-done", "{case}");
            }
            (Rejected, _) => {
                // A rejection approves nothing, so it stands as recorded.
                assert_eq!(unresolved_incidents, ["VERIFICATION_FAILED"], "{case}");
                assert_eq!(current.instance.variables.get("answer"), None, "{case}");
            }
            (Approved | Unavailable, true) => {
                // Not approved, and not an incident: a person gets the work.
                assert!(
                    unresolved_incidents.is_empty(),
                    "{case}: {unresolved_incidents:?}"
                );
                assert_eq!(
                    current.instance.status,
                    ProcessInstanceStatus::Waiting,
                    "{case}"
                );
                assert_eq!(current.user_tasks.len(), 1, "{case}");
                assert_eq!(
                    current.user_tasks[0].kind,
                    ProcessUserTaskKind::Verification,
                    "{case}"
                );
                assert_eq!(current.instance.variables.get("answer"), None, "{case}");
            }
            (Unavailable, false) => unreachable!(),
        }
        if verdict == Approved && withdrawn {
            let result = current.jobs[0].result.as_ref().unwrap();
            assert_eq!(result.outcome, ActivityOutcome::Completed);
            assert_eq!(
                result.outputs["variables"]["marker"], "work-done",
                "the person is given the work the verdict was about"
            );
        }
        let history = events(&rig.fixture, &claimed.job.instance_id);
        let withdrawn_events: Vec<_> = history
            .iter()
            .enumerate()
            .filter(|(_, event)| event.kind == "verification_withdrawn")
            .collect();
        if verdict == Approved && withdrawn {
            // The history says why a person got a result that reads as approved.
            assert_eq!(withdrawn_events.len(), 1, "{case}");
            assert_eq!(
                withdrawn_events[0].1.data,
                json!({"mode": "test", "reference": verifier}),
                "{case}"
            );
            let opened = history
                .iter()
                .position(|event| event.kind == "user_task_opened")
                .unwrap();
            assert!(withdrawn_events[0].0 < opened, "{case}");
        } else {
            assert!(withdrawn_events.is_empty(), "{case}");
        }
    }
}

// ---------------------------------------------------- repeated (multi-instance)

#[tokio::test]
async fn a_repeated_step_with_a_test_approves_every_occurrence() {
    let rig = rigged();
    let verifier = test_verifier(&rig, "Completed", "fine");
    let model = super::repetition_service_tests::repeated_service_model(
        &rig.work_flow,
        test_mode(&verifier, VerificationOnFailure::Error),
    );
    let started = start_model(&rig.fixture, &model);
    claim_and_execute(&rig.fixture).await;
    claim_and_execute(&rig.fixture).await;

    let current = snapshot(&rig.fixture, &started.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Completed);
    assert_eq!(
        events(&rig.fixture, &started.instance_id)
            .iter()
            .filter(|event| event.kind == "verification_passed")
            .count(),
        2
    );
}

#[tokio::test]
async fn a_repeated_step_sends_a_rejected_occurrence_to_a_person() {
    let rig = rigged();
    let verifier = test_verifier(&rig, "Error", "wrong");
    let model = super::repetition_service_tests::repeated_service_model(
        &rig.work_flow,
        test_mode(&verifier, VerificationOnFailure::NeedsHuman),
    );
    let started = start_model(&rig.fixture, &model);
    claim_and_execute(&rig.fixture).await;

    let current = snapshot(&rig.fixture, &started.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Waiting);
    assert_eq!(current.user_tasks.len(), 1);
    assert_eq!(
        current.user_tasks[0].kind,
        ProcessUserTaskKind::Verification
    );
    let result = current.jobs[0].result.as_ref().unwrap();
    assert_eq!(result.code.as_deref(), Some("VERIFICATION_FAILED"));
}

// ------------------------------------------------ reserved words, by step

/// An agent step with a critic whose work report and critic verdict were both
/// written before the worker was gone, ready for the restart to adopt.
fn critic_judged_agent_step(fixture: &Fixture, critic_verdict: Value) -> ClaimedProcessJob {
    seed_agent(fixture, AGENT_ID, "[]", 10, true);
    seed_agent(fixture, CRITIC_ID, "[]", 10, true);
    let (claimed, binding) = machine_agent_step(fixture, critic_mode(VerificationOnFailure::Error));
    complete_task(
        &fixture.db,
        &binding,
        &binding.agent_run_id(),
        &report("finished before the stop", json!({"n": 7})),
        now_ms(),
    )
    .unwrap();
    let critic = ProcessActivityBinding {
        role: BindingRole::Verification,
        allowed_tools: critic_tools(),
        ..binding.clone()
    };
    insert_run(
        fixture,
        &critic.agent_run_id(),
        CRITIC_ID,
        None,
        Some(&critic.invocation_id),
        "running",
    );
    judge(fixture, &critic, &critic.agent_run_id(), critic_verdict).unwrap();
    interrupt_run(fixture, &binding);
    claimed
}

fn adopt_after_restart(fixture: &Fixture) {
    let authority = super::runtime::tool_authority(fixture.dispatcher());
    repository::recover_jobs(&fixture.db, None, now_ms(), &authority).unwrap();
}

#[test]
fn a_critic_verdict_written_before_the_worker_was_gone_is_the_verdict_of_an_adopted_report() {
    let fixture = Fixture::new();
    let claimed = critic_judged_agent_step(&fixture, verdict("error", "the total is wrong"));
    adopt_after_restart(&fixture);

    let current = snapshot(&fixture, &claimed.job.instance_id);
    let result = current.jobs[0].result.as_ref().unwrap();
    assert_eq!(result.outcome, ActivityOutcome::Error);
    assert_eq!(result.code.as_deref(), Some("VERIFICATION_FAILED"));
    assert_eq!(
        result.summary, "the total is wrong",
        "the critic's own verdict, not 'interrupted'"
    );
    assert_eq!(result.outputs, json!({"n": 7}));
    assert_eq!(
        incident_codes(&fixture, &claimed.job.job_id),
        ["VERIFICATION_FAILED"]
    );
}

/// How the critic of an adopted approval can be taken away between its verdict
/// and the restart.
#[derive(Clone, Copy, Debug)]
enum Withdrawal {
    Disabled,
    HarnessWithAnEffect,
}

fn withdraw_critic(fixture: &Fixture, how: Withdrawal) {
    match how {
        Withdrawal::Disabled => {
            fixture
                .db
                .write()
                .unwrap()
                .execute("UPDATE agents SET is_enabled=0 WHERE id=?1", [CRITIC_ID])
                .unwrap();
        }
        Withdrawal::HarnessWithAnEffect => {
            let harness = flow(&fixture.db, &fixture.owner, &harness_with("exec_command"));
            set_harness(fixture, &harness);
        }
    }
}

#[test]
fn an_adopted_critic_approval_of_a_withdrawn_critic_goes_to_a_person_with_its_reason() {
    for how in [Withdrawal::Disabled, Withdrawal::HarnessWithAnEffect] {
        let fixture = Fixture::new();
        let claimed = critic_judged_agent_step(&fixture, verdict("completed", "all correct"));
        withdraw_critic(&fixture, how);
        adopt_after_restart(&fixture);

        let current = snapshot(&fixture, &claimed.job.instance_id);
        assert_eq!(
            current.instance.status,
            ProcessInstanceStatus::Waiting,
            "{how:?}"
        );
        assert_eq!(current.user_tasks.len(), 1, "{how:?}");
        assert_eq!(current.instance.variables.get("answer"), None, "{how:?}");
        assert!(
            incident_codes(&fixture, &claimed.job.job_id).is_empty(),
            "{how:?}: the work is not stranded"
        );
        let history = events(&fixture, &claimed.job.instance_id);
        assert!(
            !history
                .iter()
                .any(|event| event.kind == "verification_passed"),
            "{how:?}"
        );
        let withdrawn: Vec<_> = history
            .iter()
            .filter(|event| event.kind == "verification_withdrawn")
            .collect();
        assert_eq!(withdrawn.len(), 1, "{how:?}");
        assert_eq!(
            withdrawn[0].data,
            json!({"mode": "critic", "reference": CRITIC_ID}),
            "{how:?}"
        );
    }
}

#[test]
fn an_adopted_critic_rejection_stands_even_when_the_critic_is_withdrawn() {
    let fixture = Fixture::new();
    let claimed = critic_judged_agent_step(&fixture, verdict("error", "the total is wrong"));
    withdraw_critic(&fixture, Withdrawal::HarnessWithAnEffect);
    adopt_after_restart(&fixture);

    let current = snapshot(&fixture, &claimed.job.instance_id);
    assert_eq!(
        incident_codes(&fixture, &claimed.job.job_id),
        ["VERIFICATION_FAILED"]
    );
    assert!(current.user_tasks.is_empty());
    assert!(!events(&fixture, &claimed.job.instance_id)
        .iter()
        .any(|event| event.kind == "verification_withdrawn"));
}

// ------------------------------------------------ review round 3: validator

/// What follows the Service step, each tail being a fact the history validator
/// re-proves the whole acceptance for.
#[derive(Clone, Copy, Debug)]
enum Tail {
    Script,
    TerminateEnd,
    Manual,
    Receive,
    Link,
}

fn plain_node(id: &str, kind: ProcessNodeKind) -> tentaflow_protocol::processes::ProcessNode {
    tentaflow_protocol::processes::ProcessNode {
        id: id.into(),
        name: id.into(),
        kind,
        repeat: None,
        activity_io: None,
    }
}

fn link_definition(
    id: &str,
    sources: &[&str],
    target: Option<&str>,
) -> tentaflow_protocol::processes::ProcessLinkEventDefinition {
    tentaflow_protocol::processes::ProcessLinkEventDefinition {
        id: id.into(),
        name: "next".into(),
        source_refs: sources.iter().map(|id| (*id).to_owned()).collect(),
        target_ref: target.map(str::to_owned),
    }
}

fn service_then(flow_id: &str, verification: ActivityVerification, tail: Tail) -> ProcessModel {
    let mut model = service_model(flow_id, verification);
    let (nodes, flows) = match tail {
        Tail::TerminateEnd => {
            model.nodes[2].kind = ProcessNodeKind::TerminateEnd;
            return model;
        }
        Tail::Script => (
            vec![plain_node(
                "Tail",
                ProcessNodeKind::ScriptTask {
                    script: "null".into(),
                    output_mapping: BTreeMap::new(),
                },
            )],
            vec![
                edge("ToTail", "Service", "Tail"),
                edge("FromTail", "Tail", "End_1"),
            ],
        ),
        Tail::Manual => (
            vec![plain_node(
                "Tail",
                ProcessNodeKind::ManualTask {
                    assignee_user_id: None,
                    instructions: "Look at it.".into(),
                },
            )],
            vec![
                edge("ToTail", "Service", "Tail"),
                edge("FromTail", "Tail", "End_1"),
            ],
        ),
        Tail::Receive => {
            model
                .messages
                .push(tentaflow_protocol::processes::ProcessMessageDeclaration {
                    message_id: "Message_1".into(),
                    name: "EvidenceReady".into(),
                });
            (
                vec![plain_node(
                    "Tail",
                    ProcessNodeKind::ReceiveTask {
                        message_ref: "Message_1".into(),
                        correlation_expression: "'case-1'".into(),
                        output_mapping: BTreeMap::new(),
                    },
                )],
                vec![
                    edge("ToTail", "Service", "Tail"),
                    edge("FromTail", "Tail", "End_1"),
                ],
            )
        }
        Tail::Link => (
            vec![
                plain_node(
                    "Throw",
                    ProcessNodeKind::LinkThrow {
                        definition: link_definition("Throw_Def", &[], Some("Catch_Def")),
                    },
                ),
                plain_node(
                    "Catch",
                    ProcessNodeKind::LinkCatch {
                        definition: link_definition("Catch_Def", &["Throw_Def"], None),
                    },
                ),
            ],
            vec![
                edge("ToThrow", "Service", "Throw"),
                edge("FromCatch", "Catch", "End_1"),
            ],
        ),
    };
    model.nodes.splice(2..2, nodes);
    model.sequence_flows = vec![edge("ToService", "Start_1", "Service")];
    model.sequence_flows.extend(flows);
    model
}

fn machine_modes(rig: &Rigged) -> Vec<(ActivityVerification, Value)> {
    let verifier = test_verifier(rig, "Completed", "fine");
    vec![
        (
            test_mode(&verifier, VerificationOnFailure::Error),
            json!({"mode": "test", "reference": verifier}),
        ),
        (
            critic_mode(VerificationOnFailure::Error),
            json!({"mode": "critic", "reference": CRITIC_ID}),
        ),
    ]
}

#[tokio::test]
async fn an_approved_test_or_critic_is_accepted_whatever_follows_the_step() {
    for tail in [
        Tail::Script,
        Tail::TerminateEnd,
        Tail::Manual,
        Tail::Receive,
        Tail::Link,
    ] {
        for index in 0..2 {
            let rig = rigged();
            install(
                &rig.fixture,
                critic_roles(Script::Silent, Script::Report(verdict("completed", "fine"))),
            );
            let (mode, passed_data) = machine_modes(&rig).remove(index);
            let model = service_then(&rig.work_flow, mode, tail);
            let started = start_model(&rig.fixture, &model);
            let claimed = claim_and_execute(&rig.fixture).await;

            let case = format!("{tail:?} after {passed_data}");
            let current = snapshot(&rig.fixture, &started.instance_id);
            assert!(
                current.incidents.is_empty(),
                "{case}: {:?}",
                current.incidents
            );
            assert_eq!(
                current.jobs[0]
                    .result
                    .as_ref()
                    .map(|result| &result.outcome),
                Some(&ActivityOutcome::Completed),
                "{case}"
            );
            assert_eq!(current.instance.variables["answer"], "work-done", "{case}");
            let expected = match tail {
                Tail::Manual | Tail::Receive => ProcessInstanceStatus::Waiting,
                _ => ProcessInstanceStatus::Completed,
            };
            assert_eq!(current.instance.status, expected, "{case}");
            let passed: Vec<_> = events(&rig.fixture, &started.instance_id)
                .into_iter()
                .filter(|event| event.kind == "verification_passed")
                .collect();
            assert_eq!(passed.len(), 1, "{case}");
            assert_eq!(passed[0].data, passed_data, "{case}");
            assert!(incident_codes(&rig.fixture, &claimed.job.job_id).is_empty());
        }
    }
}

#[tokio::test]
async fn a_condition_followed_by_a_script_is_accepted_as_before() {
    let rig = rigged();
    let model = service_then(
        &rig.work_flow,
        ActivityVerification::Condition {
            expression: "true".into(),
        },
        Tail::Script,
    );
    let started = start_model(&rig.fixture, &model);
    claim_and_execute(&rig.fixture).await;

    let current = snapshot(&rig.fixture, &started.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Completed);
    assert!(current.incidents.is_empty(), "{:?}", current.incidents);
}

#[tokio::test]
async fn a_rejection_from_a_critic_withdrawn_while_it_judges_stands() {
    let rig = rigged();
    let db = rig.fixture.db.clone();
    let withdraw: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
        db.write()
            .unwrap()
            .execute("UPDATE agents SET is_enabled=0 WHERE id=?1", [CRITIC_ID])
            .unwrap();
    });
    install(
        &rig.fixture,
        critic_roles(
            Script::Silent,
            Script::ReportAfter(verdict("error", "no source is cited"), withdraw),
        ),
    );
    let model = service_model(&rig.work_flow, critic_mode(VerificationOnFailure::Error));
    let started = start_model(&rig.fixture, &model);
    let claimed = claim_and_execute(&rig.fixture).await;

    // A rejection approves nothing, so it is the same at acceptance as here.
    let current = snapshot(&rig.fixture, &started.instance_id);
    let result = current.jobs[0].result.as_ref().unwrap();
    assert_eq!(result.code.as_deref(), Some("VERIFICATION_FAILED"));
    assert_eq!(result.summary, "no source is cited");
    assert_eq!(
        incident_codes(&rig.fixture, &claimed.job.job_id),
        ["VERIFICATION_FAILED"]
    );
    assert!(current.user_tasks.is_empty());
}

#[tokio::test]
async fn a_repeated_step_tells_the_person_why_a_withdrawn_approval_was_not_relied_on() {
    use super::verification::VerificationVerdict::Approved;
    let rig = rigged();
    let verifier = test_verifier(&rig, "Completed", "fine");
    let model = super::repetition_service_tests::repeated_service_model(
        &rig.work_flow,
        test_mode(&verifier, VerificationOnFailure::Error),
    );
    let started = start_model(&rig.fixture, &model);
    let claimed = repository::claim_job(&rig.fixture.db, "agent-worker", now_ms())
        .unwrap()
        .unwrap();
    assert!(repository::commit_job_dispatch_boundary(
        &rig.fixture.db,
        &claimed,
        "agent-worker",
        now_ms()
    )
    .unwrap());
    repository::record_job_observation(
        &rig.fixture.db,
        &claimed,
        "agent-worker",
        &judged(&verifier, Approved),
        now_ms(),
    )
    .unwrap();
    rig.fixture
        .db
        .write()
        .unwrap()
        .execute("UPDATE flows SET status='draft' WHERE id=?1", [&verifier])
        .unwrap();
    let authority = super::runtime::tool_authority(rig.fixture.dispatcher());
    repository::recover_jobs(&rig.fixture.db, None, now_ms(), &authority).unwrap();

    let current = snapshot(&rig.fixture, &started.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Waiting);
    assert_eq!(current.user_tasks.len(), 1);
    assert!(current.incidents.is_empty(), "{:?}", current.incidents);
    let history = events(&rig.fixture, &started.instance_id);
    let withdrawn: Vec<_> = history
        .iter()
        .filter(|event| event.kind == "verification_withdrawn")
        .collect();
    assert_eq!(withdrawn.len(), 1);
    assert_eq!(
        withdrawn[0].data,
        json!({"mode": "test", "reference": verifier})
    );
    assert!(!history
        .iter()
        .any(|event| event.kind == "verification_passed"));
}

/// A Test step followed by a script, its work observed with an approval from
/// `verifier`, ready to be accepted.
fn observed_approval_before_a_script(
    rig: &Rigged,
    tail: Option<Tail>,
) -> (
    String,
    ClaimedProcessJob,
    repository::ObservedActivityResult,
) {
    use super::verification::VerificationVerdict::Approved;
    let verifier = test_verifier(rig, "Completed", "fine");
    let mode = test_mode(&verifier, VerificationOnFailure::Error);
    let model = match tail {
        Some(tail) => service_then(&rig.work_flow, mode, tail),
        None => service_model(&rig.work_flow, mode),
    };
    start_model(&rig.fixture, &model);
    let claimed = repository::claim_job(&rig.fixture.db, "agent-worker", now_ms())
        .unwrap()
        .unwrap();
    assert!(repository::commit_job_dispatch_boundary(
        &rig.fixture.db,
        &claimed,
        "agent-worker",
        now_ms()
    )
    .unwrap());
    let observed = judged(&verifier, Approved);
    repository::record_job_observation(
        &rig.fixture.db,
        &claimed,
        "agent-worker",
        &observed,
        now_ms(),
    )
    .unwrap();
    (verifier, claimed, observed)
}

/// What the execution path would plan from the observation if nobody had
/// withdrawn the verifier, offered to the acceptance as a supplied plan.
fn accept_supplied(
    rig: &Rigged,
    claimed: &ClaimedProcessJob,
    observed: &repository::ObservedActivityResult,
    planned_as_withdrawn: bool,
    forge: impl FnOnce(&mut repository::RuntimePlan),
) -> anyhow::Result<repository::ProcessTransitionOutcome> {
    let current = snapshot(&rig.fixture, &claimed.job.instance_id);
    let job = current
        .jobs
        .iter()
        .find(|job| job.job_id == claimed.job.job_id)
        .unwrap();
    let mut plan =
        super::runtime::plan_job_result(&current, job, observed, planned_as_withdrawn, now_ms(), None)
            .unwrap();
    forge(&mut plan);
    repository::accept_job_result(
        &rig.fixture.db,
        &claimed.actor,
        &claimed.job.job_id,
        claimed.job.attempt,
        claimed.job.fence,
        "agent-worker",
        observed,
        current.instance.revision,
        repository::ProcessPlanInput::Supplied(&plan),
        now_ms(),
    )
}

#[test]
fn a_supplied_plan_that_approves_is_accepted_only_for_the_verifier_the_observation_names() {
    let rig = rigged();
    let (verifier, claimed, observed) = observed_approval_before_a_script(&rig, Some(Tail::Script));
    for forged in [
        json!({"mode": "test", "reference": "another-flow"}),
        json!({"mode": "critic", "reference": verifier}),
        json!({"expression": "true"}),
        json!({}),
    ] {
        let rejected = accept_supplied(&rig, &claimed, &observed, false, |plan| {
            plan.events
                .iter_mut()
                .find(|event| event.kind == "verification_passed")
                .unwrap()
                .data = forged.clone();
        })
        .expect_err(&format!("{forged}"));
        assert!(
            repository::is_result_refusal(&rejected),
            "{forged}: {rejected:#}"
        );
    }
    let current = snapshot(&rig.fixture, &claimed.job.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Running);

    accept_supplied(&rig, &claimed, &observed, false, |_| {}).unwrap();
    let current = snapshot(&rig.fixture, &claimed.job.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Completed);
}

#[test]
fn a_supplied_plan_cannot_approve_what_a_withdrawn_verifier_approved() {
    // With and without the event the planner would have written, and before a
    // Script as well as a plain End: omitting the event must not be a way past.
    for tail in [Some(Tail::Script), None] {
        for drop_event in [false, true] {
            let rig = rigged();
            let (verifier, claimed, observed) = observed_approval_before_a_script(&rig, tail);
            rig.fixture
                .db
                .write()
                .unwrap()
                .execute("UPDATE flows SET status='draft' WHERE id=?1", [&verifier])
                .unwrap();
            let rejected = accept_supplied(&rig, &claimed, &observed, false, |plan| {
                if drop_event {
                    plan.events.retain(|event| event.kind != "verification_passed");
                }
            })
            .unwrap_err();
            assert!(
                repository::is_result_refusal(&rejected),
                "{drop_event}: {rejected:#}"
            );
            let current = snapshot(&rig.fixture, &claimed.job.instance_id);
            assert_eq!(current.instance.status, ProcessInstanceStatus::Running);
            assert_eq!(current.instance.variables.get("answer"), None);

            // The recorded work is not stranded: the restart pass hands it to a person.
            let authority = super::runtime::tool_authority(rig.fixture.dispatcher());
            repository::recover_jobs(&rig.fixture.db, None, now_ms(), &authority).unwrap();
            let current = snapshot(&rig.fixture, &claimed.job.instance_id);
            assert_eq!(current.instance.status, ProcessInstanceStatus::Waiting);
            assert_eq!(current.user_tasks.len(), 1);
            assert!(current.incidents.is_empty(), "{:?}", current.incidents);
        }
    }
}

#[test]
fn a_supplied_plan_that_hands_a_withdrawn_approval_to_a_person_is_accepted() {
    let rig = rigged();
    let (verifier, claimed, observed) = observed_approval_before_a_script(&rig, None);
    rig.fixture
        .db
        .write()
        .unwrap()
        .execute("UPDATE flows SET status='draft' WHERE id=?1", [&verifier])
        .unwrap();
    accept_supplied(&rig, &claimed, &observed, true, |_| {}).unwrap();
    let current = snapshot(&rig.fixture, &claimed.job.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Waiting);
    assert_eq!(current.user_tasks.len(), 1);
}

#[test]
fn a_supplied_plan_that_waits_for_a_person_cannot_hold_a_proved_approval() {
    let rig = rigged();
    let (_, claimed, observed) = observed_approval_before_a_script(&rig, None);
    let rejected = accept_supplied(&rig, &claimed, &observed, true, |_| {}).unwrap_err();
    assert!(repository::is_result_refusal(&rejected), "{rejected:#}");
    let current = snapshot(&rig.fixture, &claimed.job.instance_id);
    assert_eq!(current.instance.status, ProcessInstanceStatus::Running);
}

#[test]
fn an_approval_withdrawn_after_the_stage_checked_goes_to_a_person_not_to_an_incident() {
    use super::jobs::{AccessCheck, ServiceJob};
    use super::verification::VerificationVerdict::Approved;
    let rig = rigged();
    let verifier = test_verifier(&rig, "Completed", "fine");
    let verification = test_mode(&verifier, VerificationOnFailure::Error);
    // Only the approved branch reaches the Script, and the Script's infrastructure
    // fails once: the person branch never evaluates it.
    let probe = "'b4-withdrawn-approval-probe'";
    let mut model = service_then(&rig.work_flow, verification.clone(), Tail::Script);
    let ProcessNodeKind::ScriptTask { script, .. } = &mut model
        .nodes
        .iter_mut()
        .find(|node| node.id == "Tail")
        .unwrap()
        .kind
    else {
        unreachable!("the tail is a script")
    };
    *script = probe.into();
    let started = start_model(&rig.fixture, &model);
    let claimed = repository::claim_job(&rig.fixture.db, "agent-worker", now_ms())
        .unwrap()
        .unwrap();
    assert!(repository::commit_job_dispatch_boundary(
        &rig.fixture.db,
        &claimed,
        "agent-worker",
        now_ms()
    )
    .unwrap());
    let observed = judged(&verifier, Approved);
    crate::flow_engine::expr::inject_script_infrastructure_failure(probe);
    let cancel = CancellationToken::new();
    let job = ServiceJob {
        pool: &rig.fixture.db,
        dispatcher: rig.fixture.dispatcher(),
        worker_id: "agent-worker",
        claimed: &claimed,
        cancel: &cancel,
        timeout: Duration::from_secs(10),
        result_expression: None,
        verification: &verification,
        implementation: &Default::default(),
        effective: &json!({}),
        repeat_extra: &[],
    };
    // The stage found the verifier usable; it is withdrawn before acceptance.
    let withdraw = || {
        rig.fixture
            .db
            .write()
            .unwrap()
            .execute("UPDATE flows SET status='draft' WHERE id=?1", [&verifier])
            .unwrap();
        AccessCheck::Allowed
    };
    super::jobs::finish_observed(&job, &withdraw, observed).unwrap();

    let current = snapshot(&rig.fixture, &started.instance_id);
    assert!(
        incident_codes(&rig.fixture, &claimed.job.job_id).is_empty(),
        "{:?}",
        current.incidents
    );
    assert_eq!(current.instance.status, ProcessInstanceStatus::Waiting);
    assert_eq!(current.user_tasks.len(), 1);
    assert_eq!(current.user_tasks[0].kind, ProcessUserTaskKind::Verification);
}
