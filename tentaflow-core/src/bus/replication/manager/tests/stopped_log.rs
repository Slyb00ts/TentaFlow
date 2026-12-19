// =============================================================================
// File: bus/replication/manager/tests/stopped_log.rs - when a leader whose log
// has stopped gives its partition up, and one without a claim makes it again
// =============================================================================

use super::set_change::{copy, handle, names, role, row_of};
use super::*;

async fn leads_after_the_log_stopped(replicas: &[&str], in_sync: &[&str]) -> bool {
    let a = copy("A", &row_of(replicas)).await;
    let leader = handle(&a);
    *leader.isr.lock() = names(in_sync);
    a.manager.check_leader_logs();
    assert_eq!(role(&a), LocalRole::Leader, "its log is well");
    leader.log_stopped.store(true, Ordering::SeqCst);
    a.manager.check_leader_logs();
    role(&a) == LocalRole::Leader
}

#[tokio::test]
async fn a_leader_whose_log_stopped_leaves_only_to_copies_that_can_do_without_it() {
    assert!(!leads_after_the_log_stopped(&["A", "B", "C"], &["A", "B", "C"]).await);
    assert!(leads_after_the_log_stopped(&["A", "B", "C"], &["A", "B"]).await);
    assert!(leads_after_the_log_stopped(&["A", "B"], &["A", "B"]).await);
    assert!(leads_after_the_log_stopped(&["A"], &["A"]).await);
}

#[tokio::test]
async fn a_term_that_could_not_be_claimed_is_claimed_on_a_later_tick() {
    let a = copy("A", &row_of(&["A", "B", "C"])).await;
    let leader = handle(&a);
    leader.claimed.store(false, Ordering::SeqCst);
    leader.log_epoch.store(0, Ordering::SeqCst);
    a.manager.check_leader_logs();
    assert!(leader.claimed.swap(false, Ordering::SeqCst));
    leader
        .log_epoch
        .store(row_of(&["A"]).leader_epoch, Ordering::SeqCst);
    a.manager.check_leader_logs();
    assert!(!leader.claimed.load(Ordering::SeqCst), "it has its claim");
}
