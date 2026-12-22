// ============ File: retry_policy_tests.rs - BPMN B4.6 retry policy per activity: validation, schedule, automatic retries, one incident, restart ============

use tentaflow_protocol::processes::{
    ActivityVerification, ProcessInstance, ProcessNodeKind, ProcessRetryBackoff, ProcessRetryPolicy,
};

use super::model::retry_delay_seconds;
use super::repository::{self, ClaimedProcessJob};
use super::runtime::test_support::*;
use crate::db::DbPool;

fn fixed(max_attempts: u8, delay_seconds: u32) -> ProcessRetryPolicy {
    ProcessRetryPolicy {
        max_attempts,
        delay_seconds,
        backoff: ProcessRetryBackoff::Fixed,
    }
}

fn growing(
    max_attempts: u8,
    delay_seconds: u32,
    factor_percent: u32,
    max_delay_seconds: u32,
) -> ProcessRetryPolicy {
    ProcessRetryPolicy {
        max_attempts,
        delay_seconds,
        backoff: ProcessRetryBackoff::Exponential {
            factor_percent,
            max_delay_seconds,
        },
    }
}

fn model_with(policy: Option<ProcessRetryPolicy>) -> tentaflow_protocol::processes::ProcessModel {
    let mut model = service_model("flow-1", ActivityVerification::Human);
    for node in &mut model.nodes {
        if let ProcessNodeKind::ServiceTask { retry, .. } = &mut node.kind {
            *retry = policy.clone();
        }
    }
    model
}

// ----- the model: limits and bytes -----

#[test]
fn a_step_without_a_policy_keeps_its_bytes_and_a_policy_round_trips() {
    let plain = serde_json::to_string(&model_with(None)).unwrap();
    assert!(
        !plain.contains("retry"),
        "an absent policy is not written: {plain}"
    );
    let with = serde_json::to_string(&model_with(Some(growing(4, 10, 150, 300)))).unwrap();
    assert!(with.contains(r#""retry":{"max_attempts":4,"delay_seconds":10,"backoff":{"Exponential":{"factor_percent":150,"max_delay_seconds":300}}}"#), "{with}");
    let back: tentaflow_protocol::processes::ProcessModel = serde_json::from_str(&with).unwrap();
    assert_eq!(serde_json::to_string(&back).unwrap(), with);
    let old: tentaflow_protocol::processes::ProcessModel = serde_json::from_str(&plain).unwrap();
    assert_eq!(serde_json::to_string(&old).unwrap(), plain);
}

#[test]
fn the_schedule_is_fixed_or_grows_by_the_factor_up_to_the_cap() {
    let schedule = |policy: &ProcessRetryPolicy| -> Vec<u32> {
        (1..=u32::from(policy.max_attempts))
            .map(|n| retry_delay_seconds(policy, n))
            .collect()
    };
    assert_eq!(schedule(&fixed(4, 45)), [45, 45, 45, 45]);
    assert_eq!(
        schedule(&growing(7, 30, 200, 600)),
        [30, 60, 120, 240, 480, 600, 600]
    );
    assert_eq!(schedule(&growing(4, 100, 150, 1000)), [100, 150, 225, 338]);
    // A wait is rounded up, so a small delay still grows: truncation would hold 1 s at 1 s.
    assert_eq!(schedule(&growing(5, 1, 150, 100)), [1, 2, 3, 5, 8]);
    assert_eq!(schedule(&growing(4, 1, 101, 10)), [1, 2, 3, 4]);
    assert_eq!(schedule(&growing(4, 2, 110, 100)), [2, 3, 4, 5]);
    // The largest factor on the largest delay saturates at the cap instead of overflowing.
    assert_eq!(schedule(&growing(10, 86_400, 1000, 86_400)), [86_400; 10]);
}

// ----- the engine -----

fn count(db: &DbPool, sql: &str) -> i64 {
    db.read()
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

/// `(rows, open, attempt_count, attempt_limit, next_attempt_at_ms)` of the instance's incidents.
fn incident_state(db: &DbPool) -> (i64, i64, i64, Option<i64>, Option<i64>) {
    let conn = db.read().unwrap();
    let (rows, open): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*),COALESCE(SUM(resolved_at_ms IS NULL),0) FROM bpmn_incidents",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let (made, limit, next): (i64, Option<i64>, Option<i64>) = conn
        .query_row("SELECT attempt_count,attempt_limit,next_attempt_at_ms FROM bpmn_incidents ORDER BY at_ms LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    (rows, open, made, limit, next)
}

fn notices(db: &DbPool) -> i64 {
    count(db, "SELECT COUNT(*) FROM bpmn_incident_notices")
}

fn started(fixture: &Fixture, policy: Option<ProcessRetryPolicy>) -> ProcessInstance {
    let flow_id = flow(&fixture.db, &fixture.owner, &graph("policy", None));
    let mut model = model_with(policy);
    for node in &mut model.nodes {
        if let ProcessNodeKind::ServiceTask {
            flow_id: slot,
            verification,
            ..
        } = &mut node.kind
        {
            *slot = flow_id.clone();
            *verification = ActivityVerification::Condition {
                expression: "true".into(),
            };
        }
    }
    start_model(fixture, &model)
}

fn claim(db: &DbPool, worker: &str, at_ms: i64) -> ClaimedProcessJob {
    repository::claim_job(db, worker, at_ms)
        .unwrap()
        .expect("a queued job")
}

/// A worker that stopped before the outside call: the failure is proven to have had no effect.
fn interrupt(db: &DbPool, claimed: &ClaimedProcessJob, worker: &str, at_ms: i64) {
    assert!(repository::fail_job(
        db,
        &claimed.job.job_id,
        claimed.job.attempt,
        claimed.job.fence,
        worker,
        "INTERRUPTED",
        "controlled interruption",
        at_ms,
        None
    )
    .unwrap());
}

fn fail_next_attempt(db: &DbPool, worker: &str, at_ms: i64) {
    let claimed = claim(db, worker, at_ms);
    interrupt(db, &claimed, worker, at_ms);
}

#[tokio::test]
async fn an_uncertain_outcome_is_never_repeated_by_the_engine() {
    let fixture = Fixture::new();
    let db = &fixture.db;
    let instance = started(&fixture, Some(fixed(5, 1)));
    let t0 = super::jobs::now_ms();
    let claimed = claim(db, "w", t0);
    assert!(repository::commit_job_dispatch_boundary(db, &claimed, "w", t0).unwrap());
    interrupt(db, &claimed, "w", t0 + 1);
    let shown = repository::get_instance(db, &fixture.owner, &instance.instance_id, None).unwrap();
    assert_eq!(shown.incidents[0].code, "EXTERNAL_OUTCOME_UNCERTAIN");
    assert_eq!(
        incident_state(db),
        (1, 1, 0, None, None),
        "nothing is armed"
    );
    assert!(shown.incidents[0].attempts.is_none());
    assert_eq!(
        notices(db),
        1,
        "a failure the engine will not repeat is told at once"
    );
    assert_eq!(
        repository::drain_automatic_retries(db, t0 + 100_000_000, 32).unwrap(),
        0
    );
}

// ----- a repeat that cannot start yet is put off, not spent -----

// ----- the pass over due repeats -----

#[tokio::test]
async fn two_passes_on_the_same_deadline_make_the_repeat_once() {
    let fixture = Fixture::new();
    let db = &fixture.db;
    let _instance = started(&fixture, Some(fixed(3, 10)));
    let t0 = super::jobs::now_ms();
    fail_next_attempt(db, "w", t0);

    let results: Vec<u32> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| repository::drain_automatic_retries(db, t0 + 10_000, 32).unwrap())
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(results.iter().sum::<u32>(), 1, "{results:?}");
    assert_eq!(incident_state(db), (1, 0, 1, Some(3), None));
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM bpmn_jobs WHERE status='queued'"),
        1,
        "one new attempt, not two"
    );
}

// ----- the row after the incident ends -----
