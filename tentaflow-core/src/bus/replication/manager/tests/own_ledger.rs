// =============================================================================
// File: bus/replication/manager/tests/own_ledger.rs - the row a copy learned
// from another one is in its own ledger
// =============================================================================

use super::super::own_ledger::ROW_ARRIVES_WITHIN;
use super::set_change::{connect, copy, names, orders, row_of, tick_until};
use super::*;

/// The row of {A, B}, as it follows that of {A, B, C}.
fn without_c(base: &PartitionAssignment) -> PartitionAssignment {
    let mut row = base.clone();
    row.replicas = names(&["A", "B"]);
    row.isr = names(&["A", "B"]);
    row.leader_epoch = election::epoch_for(base.leader_epoch, 0);
    row.updated_at_ms += 1;
    row
}

/// How many rows the node wrote to its ledger.
fn writes(fx: &Fixture) -> u8 {
    *fx.assignments.next_op.lock() - 1
}

/// The ledger of B never brings the row B runs. B gives it time, then writes
/// the row as it is, once. Until it has, C, whose ledger may be the only one
/// with the row, must not go; what B runs in memory does not count.
#[tokio::test]
async fn a_row_known_from_another_copy_alone_is_written_once_to_the_own_ledger() {
    let base = row_of(&["A", "B", "C"]);
    let row = without_c(&base);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let c = copy("C", &base).await;
    connect(&[&a, &b, &c]);
    a.assignments.seed(row.clone());
    c.assignments.seed(row.clone());
    for fx in [&a, &b] {
        fx.manager.apply_assignment(row.clone()).await;
    }

    let since = Instant::now();
    b.manager.check_leases().await;
    assert!(!c.manager.copies_know(&orders(), &row).await);
    tick_until(&b, "B records the row it runs", || {
        b.assignments.stored(&orders()) == Some(row.clone())
    })
    .await;
    assert!(
        since.elapsed() >= ROW_ARRIVES_WITHIN,
        "written before the ledger had time to bring it"
    );
    assert!(c.manager.copies_know(&orders(), &row).await);

    let until = Instant::now() + ROW_ARRIVES_WITHIN + Duration::from_millis(500);
    while Instant::now() < until {
        b.manager.check_leases().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!((writes(&b), writes(&a)), (1, 0));
}

/// The operation with the row is made, and the database of B does not take the
/// row itself. After a restart B would go by the old one, so it is not done.
#[tokio::test]
async fn a_row_that_did_not_reach_the_database_is_written_again() {
    let base = row_of(&["A", "B", "C"]);
    let row = without_c(&base);
    // A leads, so that B does not stand for an election meanwhile.
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    connect(&[&a, &b]);
    for fx in [&a, &b] {
        fx.manager.apply_assignment(row.clone()).await;
    }
    let store = Arc::clone(&b.assignments);
    let old = base.clone();
    *b.assignments.on_propose.lock() = Some(Box::new(move || store.seed(old)));

    b.manager.record_in_ledger(&row);
    assert_eq!(b.assignments.stored(&orders()), Some(base));

    tick_until(&b, "B writes the row again", || {
        b.assignments.stored(&orders()) == Some(row.clone())
    })
    .await;
    assert_eq!(writes(&b), 2);
}

/// What the ledger holds stays when it is the same row or a later one, of a
/// later incarnation of the topic, or nothing at all: a deleted topic.
#[tokio::test]
async fn a_row_learned_from_another_copy_replaces_only_an_earlier_one_of_its_topic() {
    let base = row_of(&["A", "B", "C"]);
    let row = without_c(&base);
    let mut reordered = row.clone();
    reordered.replicas.reverse();
    reordered.updated_at_ms += 1;
    let mut later = row.clone();
    later.leader_epoch += 1;
    let mut recreated = base.clone();
    recreated.topic_generation += 1;
    recreated.leader_epoch = 1;
    for (what, stored) in [
        ("the same epoch", Some(reordered)),
        ("a later epoch", Some(later)),
        ("a later incarnation", Some(recreated)),
        ("a deleted topic", None),
    ] {
        let b = copy("B", &base).await;
        b.assignments.rows.lock().clear();
        if let Some(stored) = stored.clone() {
            b.assignments.seed(stored);
        }
        b.manager.record_in_ledger(&row);
        assert_eq!(b.assignments.stored(&orders()), stored, "{what}");
        assert_eq!(writes(&b), 0, "{what}");
    }
}
