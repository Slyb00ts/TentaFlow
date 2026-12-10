// ============ File: repetition_group_incident_tests.rs - parallel repeated Service groups that already hold an incident ============

use serde_json::{json, Value};
use tentaflow_protocol::processes::{ActivityVerification, ProcessMultiInstanceInput, ProcessMultiInstanceMode, ProcessNodeKind, ProcessRepeatSpec};

use super::repetition_service_tests::{observed_flow_result, repeated_service_model};
use super::repository::{self, ClaimedProcessJob, ObservedActivityResult, RuntimeSnapshot};
use super::runtime::{self, test_support::{flow, start_model, Fixture}};

pub(super) fn service_result(outcome: &str, code: Option<&str>, answer: u32) -> Value {
    json!({"outcome":outcome,"code":code,"summary":format!("{outcome} {answer}"),
        "outputs":{"answer":answer},"evidence":[]})
}

pub(super) struct Member {
    pub(super) worker: String,
    pub(super) claim: ClaimedProcessJob,
    pub(super) observed: ObservedActivityResult,
}

/// A Parallel two-ordinal repeated Service whose ordinal N returns `results[N]`;
/// both ordinals are claimed and observed, nothing is accepted yet.
pub(super) struct ParallelGroup {
    pub(super) fixture: Fixture,
    pub(super) instance_id: String,
    pub(super) members: Vec<Member>,
}

impl ParallelGroup {
    pub(super) async fn start(results: [Value; 2], verification: ActivityVerification) -> Self {
        Self::start_shaped(results, verification, |model| model).await
    }

    /// `shape` reshapes the model around the repeated Service (boundaries, a
    /// surrounding sub-process, extra branches) before it is published.
    pub(super) async fn start_shaped(
        results: [Value; 2], verification: ActivityVerification,
        shape: impl FnOnce(tentaflow_protocol::processes::ProcessModel)
            -> tentaflow_protocol::processes::ProcessModel,
    ) -> Self {
        let fixture = Fixture::new();
        let graph = json!({"nodes":[{"id":"trigger","type":"trigger","config":{
            "output_mapping":{"res0":results[0].to_string(),"res1":results[1].to_string()}}},
            {"id":"output","type":"output","config":{}}],
            "edges":[{"from":"trigger","to":"output","from_port":"text","to_port":"text"}],
            "variables":[{"name":"res0","type":"json"},{"name":"res1","type":"json"}]}).to_string();
        let flow_id = flow(&fixture.db, &fixture.owner, &graph);
        let mut model = repeated_service_model(&flow_id, verification);
        let service = model.nodes.iter_mut().find(|node| node.id == "Service").unwrap();
        service.repeat = Some(ProcessRepeatSpec::MultiInstance {
            mode: ProcessMultiInstanceMode::Parallel,
            input: ProcessMultiInstanceInput::CollectionExpression {
                expression: "vars.items".into(),
            },
            output_collection_variable: "results".into(),
        });
        let ProcessNodeKind::ServiceTask { result_expression, output_mapping, .. } =
            &mut service.kind else { panic!("fixture Service node changed kind") };
        *result_expression = Some(
            "repeat.index == 0 ? outputs.variables.res0 : outputs.variables.res1".into());
        output_mapping.insert("answer".into(), "outputs.answer".into());
        let started = start_model(&fixture, &shape(model));
        let mut claimed = Vec::new();
        for index in 0..2 {
            let worker = format!("group-incident-worker-{index}");
            let claim = repository::claim_job(&fixture.db, &worker,
                chrono::Utc::now().timestamp_millis()).unwrap().unwrap();
            let ordinal = claim.snapshot.repetition_occurrences.iter()
                .find(|row| row.job_id.as_deref() == Some(claim.job.job_id.as_str()))
                .unwrap().ordinal;
            claimed.push((ordinal, worker, claim));
        }
        claimed.sort_by_key(|(ordinal, _, _)| *ordinal);
        let mut members = Vec::new();
        for (_, worker, claim) in claimed {
            let observed = observed_flow_result(&fixture, &claim).await;
            members.push(Member { worker, claim, observed });
        }
        Self { fixture, instance_id: started.instance_id, members }
    }

    pub(super) fn snapshot(&self) -> RuntimeSnapshot {
        repository::runtime_snapshot(&self.fixture.db, &self.fixture.owner,
            &self.instance_id).unwrap()
    }

    /// Plans from the current durable state, so a sibling accepted earlier is seen.
    pub(super) fn accept(&self, ordinal: usize) -> anyhow::Result<()> {
        let snapshot = self.snapshot();
        let member = &self.members[ordinal];
        let job = snapshot.jobs.iter().find(|job| job.job_id == member.claim.job.job_id).unwrap();
        let at = chrono::Utc::now().timestamp_millis();
        let plan = runtime::plan_job_result(&snapshot, job, &member.observed, false, at, None)?;
        repository::accept_job_result(&self.fixture.db, &self.fixture.owner,
            &member.claim.job.job_id, member.claim.job.attempt, member.claim.job.fence,
            &member.worker, &member.observed, snapshot.instance.revision,
            repository::ProcessPlanInput::Supplied(&plan), at).map(|_| ())
    }

    /// The plan the engine makes for `ordinal` when its Service node is pinned with
    /// `verification` instead of the configuration the instance really holds.
    pub(super) fn plan_pinned_as(
        &self, ordinal: usize, verification: ActivityVerification, at: i64,
    ) -> repository::RuntimePlan {
        let mut snapshot = self.snapshot();
        let service = snapshot.model.nodes.iter_mut().find(|node| node.id == "Service").unwrap();
        let ProcessNodeKind::ServiceTask { verification: pinned, .. } = &mut service.kind
            else { panic!("fixture Service node changed kind") };
        *pinned = verification;
        let member = &self.members[ordinal];
        let job = snapshot.jobs.iter().find(|job| job.job_id == member.claim.job.job_id).unwrap();
        runtime::plan_job_result(&snapshot, job, &member.observed, false, at, None).unwrap()
    }

    pub(super) fn accept_plan(
        &self, ordinal: usize, plan: &repository::RuntimePlan, at: i64,
    ) -> anyhow::Result<()> {
        let member = &self.members[ordinal];
        repository::accept_job_result(&self.fixture.db, &self.fixture.owner,
            &member.claim.job.job_id, member.claim.job.attempt, member.claim.job.fence,
            &member.worker, &member.observed, self.snapshot().instance.revision,
            repository::ProcessPlanInput::Supplied(plan), at).map(|_| ())
    }

}

fn condition_true() -> ActivityVerification {
    ActivityVerification::Condition { expression: "true".into() }
}

// A plan that blocks a result the pinned configuration does not block is read as an
// ordinary completion, and refused for lacking what a completion needs.
const UNMET_VERIFICATION: &str = "repeated Service completion differs from its required factual Verification";

#[tokio::test]
async fn a_plan_cannot_replace_the_incident_a_group_already_names() {
    let group = ParallelGroup::start(
        [service_result("Error", Some("CODE_A"), 1), service_result("Error", Some("CODE_B"), 2)],
        condition_true()).await;
    group.accept(0).unwrap();
    let first = group.snapshot().repetition_groups[0].terminal_incident_id.clone().unwrap();
    let at = chrono::Utc::now().timestamp_millis();
    let mut plan = group.plan_pinned_as(1, condition_true(), at);
    assert_eq!(plan.repetition_groups[0].terminal_incident_id.as_deref(), Some(first.as_str()));
    plan.repetition_groups[0].terminal_incident_id = Some(plan.add_incidents[0].incident_id.clone());
    let before = super::call_tests::transition_rows(&group.fixture);
    let refusal = group.accept_plan(1, &plan, at).unwrap_err();
    assert!(format!("{refusal:#}").contains(UNMET_VERIFICATION), "{refusal:#}");
    assert_eq!(super::call_tests::transition_rows(&group.fixture), before);
    group.accept(1).unwrap();
    assert_eq!(group.snapshot().repetition_groups[0].terminal_incident_id.as_deref(), Some(first.as_str()));
}

