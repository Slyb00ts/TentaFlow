// ============ File: acceptance_failure_tests.rs - what an observed result does when its acceptance fails ============

use std::sync::atomic::{AtomicUsize, Ordering};

use tentaflow_protocol::processes::ActivityVerification;

use super::super::repetition_group_incident_tests::{service_result, Member, ParallelGroup};
use super::super::repository::self;
use crate::db::READ_POOL_ACQUIRE_TIMEOUT;
use super::{finish_observed, AccessCheck, ServiceJob};

fn condition_true() -> ActivityVerification {
    ActivityVerification::Condition { expression: "true".into() }
}

async fn two_completed_ordinals() -> ParallelGroup {
    ParallelGroup::start(
        [service_result("Completed", None, 1), service_result("Completed", None, 2)],
        condition_true()).await
}

/// Drives the worker's own publication step for an already observed result.
fn publish(group: &ParallelGroup, member: &Member, authorize: &(dyn Fn() -> AccessCheck + Send + Sync)) {
    let cancel = tokio_util::sync::CancellationToken::new();
    let effective = serde_json::Value::Null;
    let job = ServiceJob {
        pool: &group.fixture.db,
        dispatcher: group.fixture.dispatcher(),
        worker_id: &member.worker,
        claimed: &member.claim,
        cancel: &cancel,
        timeout: std::time::Duration::from_secs(10),
        result_expression: None,
        verification: &tentaflow_protocol::processes::ActivityVerification::Human,
        implementation: &tentaflow_protocol::processes::ServiceImplementation::Flow,
        effective: &effective,
        repeat_extra: &[],
    };
    finish_observed(&job, authorize, member.observed.clone()).unwrap();
}

fn phase(group: &ParallelGroup, member: &Member) -> String {
    group.fixture.db.read().unwrap().query_row(
        "SELECT phase FROM bpmn_service_invocations WHERE job_id=?1",
        [&member.claim.job.job_id], |row| row.get(0)).unwrap()
}

#[tokio::test]
async fn a_revoked_authority_blocks_the_observed_result_instead_of_retrying() {
    let group = two_completed_ordinals().await;
    let member = &group.members[0];
    let polls = AtomicUsize::new(0);
    let revoke = || {
        polls.fetch_add(1, Ordering::SeqCst);
        // The actor still reads the instance, but no longer owns its definition.
        let conn = group.fixture.db.write().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO user_accounts(id,username,password_hash,is_active) VALUES('another-owner','another-owner','x',1)",
            []).unwrap();
        conn.execute(
            "UPDATE bpmn_definitions SET owner_user_id='another-owner' WHERE definition_id=(SELECT definition_id FROM bpmn_instances WHERE instance_id=?1)",
            [&group.instance_id]).unwrap();
        AccessCheck::Allowed
    };
    publish(&group, member, &revoke);
    assert_eq!(polls.load(Ordering::SeqCst), 1, "a revoked authority is not retried eight times");
    assert_ne!(phase(&group, member), "observed", "the result is blocked, not left hanging");
}

#[test]
fn a_failing_store_is_never_a_verdict_on_the_plan() {
    use rusqlite::ffi::{Error as SqliteError, ErrorCode};
    let sqlite = |code: ErrorCode| anyhow::Error::new(rusqlite::Error::SqliteFailure(
        SqliteError { code, extended_code: 0 }, None));
    for failing in [ErrorCode::DatabaseBusy, ErrorCode::DiskFull, ErrorCode::ReadOnly,
        ErrorCode::CannotOpen, ErrorCode::DatabaseCorrupt] {
        assert!(!repository::is_result_refusal(&repository::refuse_result(sqlite(failing))),
            "{failing:?}");
    }
    assert!(repository::is_result_refusal(&repository::refuse_result(
        sqlite(ErrorCode::ConstraintViolation))), "a plan the schema rejects is a refusal");
}

/// Lost race on the first look (so the worker reads the snapshot again) plus whatever
/// `disturb` does to the store before that second read.
fn lose_the_race_then<'a>(group: &'a ParallelGroup, disturb: impl Fn() + 'a) -> impl Fn() -> AccessCheck + 'a {
    let first = std::sync::Once::new();
    let disturb_once = move || first.call_once(|| {
        group.fixture.db.write().unwrap().execute(
            "UPDATE bpmn_instances SET revision=revision+1 WHERE instance_id=?1",
            [&group.instance_id]).unwrap();
        disturb();
    });
    move || { disturb_once(); AccessCheck::Allowed }
}

/// Publishes `member` while every read connection is taken for `hold`. The first
/// look loses its revision race and `damage` runs, so the acceptance that follows
/// fails on the empty pool and the NEXT snapshot read is the one that meets the
/// pool (when `hold` outlasts the 5 s acquisition timeout) and the damage.
fn publish_with_read_pool_held(
    group: &ParallelGroup, member: &Member, hold: std::time::Duration,
    damage: impl Fn() + Send + Sync,
) {
    let (start_tx, start_rx) = std::sync::mpsc::channel::<()>();
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let (start_tx, held_rx) = (std::sync::Mutex::new(start_tx), std::sync::Mutex::new(held_rx));
    let exhaust = || {
        damage();
        start_tx.lock().unwrap().send(()).unwrap();
        held_rx.lock().unwrap().recv().unwrap();
    };
    let authorize = lose_the_race_then(group, exhaust);
    std::thread::scope(|scope| {
        let db = group.fixture.db.clone();
        scope.spawn(move || {
            start_rx.recv().unwrap();
            let guards = (0..crate::db::read_pool_size()).map(|_| db.read().unwrap()).collect::<Vec<_>>();
            held_tx.send(()).unwrap();
            std::thread::sleep(hold);
            drop(guards);
        });
        publish(group, member, &authorize);
    });
}

#[tokio::test]
async fn a_snapshot_read_the_actor_is_denied_blocks_the_result() {
    let group = two_completed_ordinals().await;
    let member = &group.members[0];
    let deactivate = || {
        group.fixture.db.write().unwrap().execute(
            "UPDATE user_accounts SET is_active=0 WHERE id=?1",
            [&group.fixture.owner.user_id]).unwrap();
    };
    publish_with_read_pool_held(&group, member, READ_POOL_ACQUIRE_TIMEOUT + std::time::Duration::from_secs(2), deactivate);
    assert_eq!(phase(&group, member), "observed_blocked");
}

