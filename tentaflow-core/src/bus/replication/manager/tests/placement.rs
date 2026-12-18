// =============================================================================
// File: bus/replication/manager/tests/placement.rs - what a row that names a
// node leader is worth to it (`ReplicationManager::holds_term`)
// =============================================================================

use super::set_change::{
    connect, copy, copy_on, handle, orders, role, row_of, BASE_EPOCH, LOG_END,
};
use super::*;

/// `row` handed over to `target`, at the epoch its leader would give it.
fn handed_to(row: &PartitionAssignment, target: &str) -> PartitionAssignment {
    let slot = row.epoch_slot(target).expect("the target's slot");
    PartitionAssignment {
        leader_node_id: target.to_string(),
        leader_epoch: election::epoch_for(row.leader_epoch, slot),
        updated_at_ms: row.updated_at_ms + 1,
        ..row.clone()
    }
}

/// Hands `row` to `node` the way the ledger does and waits until the node has
/// either become the leader or stood and lost.
async fn deliver(node: &Fixture, row: &PartitionAssignment) {
    node.assignments.seed(row.clone());
    node.manager.apply_assignment(row.clone()).await;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until && role(node) != LocalRole::Leader {
        tokio::time::sleep(Duration::from_millis(5)).await;
        let stood = node
            .follower_factory
            .events
            .lock()
            .contains(&format!("fence:{}", row.leader_epoch));
        if stood && node.manager.elections.is_empty() {
            break;
        }
    }
}

/// The ordinary handover: the old leader and the third copy hold the same log.
/// The target leads by the very row it was given, with no second one.
#[tokio::test]
async fn a_node_named_leader_by_a_row_wins_a_vote_for_its_term_first() {
    let row = row_of(&["a", "b", "c"]);
    let (a, b, c) = (
        copy("a", &row).await,
        copy("b", &row).await,
        copy("c", &row).await,
    );
    connect(&[&a, &b, &c]);
    let moved = handed_to(&row, "b");
    deliver(&b, &moved).await;
    assert_eq!(
        b.manager.role("org", "orders", 0),
        PartitionRole::Leader {
            epoch: moved.leader_epoch
        }
    );
    assert_eq!(b.assignments.stored(&orders()), Some(moved.clone()));
    let promised = [&a, &c]
        .iter()
        .filter(|voter| {
            voter.follower_factory.recognized.load(Ordering::SeqCst) == moved.leader_epoch
        })
        .count();
    assert!(promised >= 1, "nobody voted for the term");
}

/// Nobody answers: the row may have been made on the minority side of a split.
#[tokio::test]
async fn a_node_named_leader_by_a_row_does_not_lead_by_it_unheard() {
    let row = row_of(&["a", "b", "c"]);
    let b = copy("b", &row).await;
    deliver(&b, &handed_to(&row, "b")).await;
    assert_eq!(role(&b), LocalRole::Follower);
    assert!(b.leader_factory.handles.lock().is_empty());
}

/// `c` was elected at an epoch between the old leader's and the row's and
/// acknowledged a write with `d` and `e`. Followed at its later epoch, `b`
/// would cut that write.
#[tokio::test]
async fn a_node_named_leader_by_a_row_loses_to_a_leader_elected_meanwhile() {
    let set = ["a", "b", "c", "d", "e"];
    let row = row_of(&set);
    let moved = handed_to(&row, "b");
    let elected = moved.leader_epoch - 1;
    assert!(elected > row.leader_epoch);
    let b = copy("b", &row).await;
    let mut nodes = Vec::new();
    for node in ["c", "d", "e"] {
        let voter = copy(node, &row).await;
        *voter.follower_factory.local_epoch.lock() = Some(elected);
        voter
            .follower_factory
            .local_leo
            .store(LOG_END + 1, Ordering::SeqCst);
        nodes.push(voter);
    }
    connect(&[&b, &nodes[0], &nodes[1], &nodes[2]]);
    deliver(&b, &moved).await;
    assert_eq!(role(&b), LocalRole::Follower);
    assert!(b.leader_factory.handles.lock().is_empty());
}

/// What needs no vote: the term this node's own log was written in (it led
/// there before a restart), the row a partition is created with, and any row of
/// at most two copies.
#[tokio::test]
async fn a_node_leads_at_once_by_a_row_whose_term_is_its_own() {
    let row = row_of(&["a", "b", "c"]);
    let a = copy("a", &row).await;
    assert_eq!(role(&a), LocalRole::Leader);

    let disk = FakeFollowerFactory::new();
    *disk.local_epoch.lock() = Some(0);
    let mut created = row.clone();
    created.leader_epoch = 1;
    let a = copy_on("a", &created, disk).await;
    assert_eq!(role(&a), LocalRole::Leader);

    let row = row_of(&["a", "b"]);
    let b = copy("b", &row).await;
    b.manager.apply_assignment(handed_to(&row, "b")).await;
    assert_eq!(role(&b), LocalRole::Leader);
}

/// The order of the copies names the preferred leader and nothing else. A new
/// one is no term of its own: a leader cut off and replaced meanwhile would
/// claim a later epoch than its successor's. Nobody's streams are touched.
#[tokio::test]
async fn a_new_order_of_the_same_copies_keeps_the_term() {
    let row = row_of(&["a", "b", "c"]);
    let (a, b) = (copy("a", &row).await, copy("b", &row).await);
    let order = vec!["b".to_string(), "c".to_string(), "a".to_string()];
    assert_eq!(
        a.manager
            .reorder_replicas("org", "orders", 0, BASE_EPOCH, &order)
            .expect("reorder"),
        Some(BASE_EPOCH)
    );
    let reordered = a.assignments.stored(&orders()).expect("row");
    assert_eq!(reordered.replicas, order);
    assert_eq!(reordered.leader_epoch, BASE_EPOCH);
    assert_eq!(reordered.epoch_slots, row.epoch_slots);

    for node in [&a, &b] {
        let stint = node.manager.registry.get(&orders()).unwrap().leadership;
        node.manager.apply_assignment(reordered.clone()).await;
        let entry = node.manager.registry.get(&orders()).unwrap();
        assert_eq!(entry.assignment.replicas, order);
        assert_eq!(entry.leadership, stint);
    }
    assert_eq!(a.leader_factory.handles.lock().len(), 1);
    assert!(!handle(&a).stopped.load(Ordering::SeqCst));
}

/// `d` was added while the ledger it keeps held a row with a later clock, and
/// refuses its leader as it knows of no copy. The leader publishes the same
/// placement once more, a later row of the same term.
#[tokio::test]
async fn a_leader_publishes_its_row_again_for_a_copy_that_never_got_it() {
    let row = row_of(&["a", "b", "c", "d"]);
    let a = copy("a", &row).await;
    a.manager.publish_lost_rows().await;
    assert_eq!(a.assignments.stored(&orders()), Some(row.clone()));

    handle(&a).row_missing.store(true, Ordering::SeqCst);
    a.manager.publish_lost_rows().await;
    let again = a.assignments.stored(&orders()).expect("the row");
    assert!(again.updated_at_ms > row.updated_at_ms);
    let same = PartitionAssignment {
        updated_at_ms: row.updated_at_ms,
        ..again.clone()
    };
    assert_eq!(same, row);

    a.manager.publish_lost_rows().await;
    assert_eq!(a.assignments.stored(&orders()), Some(again), "once");
}
