// =============================================================================
// File: bus/replication/manager/tests/leaving.rs - a node takes its copies out
// of their replica sets, between real managers on fake partitions
// =============================================================================

use super::set_change::{
    ask_for_vote, ask_to_agree, change_of, connect, copy, handle, left_below, names, orders,
    recorded, row_of, tick_until, BASE_EPOCH, LOG_END,
};
use super::*;
use crate::bus::replication::frames::RemoveCopy;

/// Plays the ledger: every row one of `nodes` stores reaches the others, as it
/// would through the materializer and the assignment poll. Ends with the guard.
fn share_rows(nodes: &[&Fixture]) -> tokio_util::task::AbortOnDropHandle<()> {
    let nodes: Vec<_> = nodes
        .iter()
        .map(|fx| (Arc::clone(&fx.manager), Arc::clone(&fx.assignments)))
        .collect();
    tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            let newest = nodes
                .iter()
                .filter_map(|(_, store)| store.stored(&orders()))
                .max_by_key(|row| row.leader_epoch);
            for (manager, store) in &nodes {
                let held = store.stored(&orders());
                let Some(row) = newest.clone().filter(|row| held.as_ref() != Some(row)) else {
                    continue;
                };
                store.seed(row.clone());
                if row.replicas.contains(&manager.local_node_id) {
                    manager.apply_assignment(row).await;
                } else {
                    manager.forget_partition(&orders());
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }))
}

async fn leave(fx: &Fixture, budget: Duration) -> Result<Departure, ReplError> {
    let manager = Arc::clone(&fx.manager);
    tokio::task::spawn_blocking(move || manager.leave_replica_sets(budget))
        .await
        .expect("leave_replica_sets task")
}

/// What a leader answers when `from` asks to be taken out.
async fn ask_to_go(leader: &Fixture, from: &str, environment: NodeEnvironment) -> ReplFrame {
    let request = ReplFrame::RemoveCopy(RemoveCopy {
        instance_id: "tentabus-00000001".to_string(),
        environment,
        org_id: "org".to_string(),
        topic: "orders".to_string(),
        partition: 0,
    });
    accept_roundtrip_from(Arc::clone(&leader.manager), from, &request).await
}

/// C leaves {A,B,C}: the row without it is published only once a majority of
/// the three left the old set, on disk, and names the two that hold the whole
/// log. C, should it ever stand on the old set again, gets no vote from them,
/// and its epoch slot stays its own.
#[tokio::test]
async fn a_copy_is_taken_out_only_after_a_majority_of_the_old_set_left_it() {
    let base = row_of(&["A", "B", "C"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let c = copy("C", &base).await;
    connect(&[&a, &b, &c]);
    let at_propose = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&at_propose);
    let disks = [&a, &b, &c].map(|fx| Arc::clone(&fx.follower_factory));
    *a.assignments.on_propose.lock() = Some(Box::new(move || {
        *seen.lock() = disks
            .iter()
            .filter_map(|disk| disk.set_change.lock().clone())
            .collect();
    }));
    let _ledger = share_rows(&[&a, &b, &c]);

    let departure = leave(&c, Duration::from_secs(10)).await.expect("C leaves");

    assert_eq!((departure.left, departure.kept.len()), (1, 0));
    let row = a.assignments.stored(&orders()).expect("the row without C");
    assert_eq!(row.replicas, names(&["A", "B"]));
    assert_eq!(row.isr, names(&["A", "B"]));
    assert!(row.leader_epoch > BASE_EPOCH, "{row:?}");
    let records = at_propose.lock().clone();
    assert!(records.len() >= 2, "{} agreed", records.len());
    for record in &records {
        assert_eq!(SetChange::decode(record).unwrap().row, row);
    }
    assert!(
        !handle(&a).events.lock().contains(&"reopen"),
        "the old row took writes again"
    );
    assert_eq!(
        *a.audit.removals.lock(),
        vec![("C".to_string(), row.leader_epoch, 2)]
    );

    let vote = ask_for_vote(&b, "C", Some(&base), row.leader_epoch + 1000).await;
    assert!(vote.withheld, "{vote:?}");
    assert_eq!(row.epoch_slots.get("C"), Some(&2), "C's slot is reserved");
    // Asked again, the leader changes nothing.
    let ReplFrame::TransferForwardReply(again) = ask_to_go(&a, "C", NodeEnvironment::Prod).await
    else {
        panic!("expected TransferForwardReply");
    };
    assert_eq!(again.leader_epoch, Some(row.leader_epoch), "{again:?}");
    assert_eq!(a.assignments.stored(&orders()), Some(row));
}

/// Of two copies each may act alone, so both have to agree that one goes.
#[tokio::test]
async fn the_last_but_one_copy_goes_with_its_own_agreement() {
    let base = row_of(&["A", "C"]);
    let (a, c) = (copy("A", &base).await, copy("C", &base).await);
    connect(&[&a, &c]);
    let _ledger = share_rows(&[&a, &c]);

    let departure = leave(&c, Duration::from_secs(10)).await.expect("C leaves");

    assert_eq!((departure.left, departure.kept.len()), (1, 0));
    let row = a.assignments.stored(&orders()).expect("the row without C");
    assert_eq!(row.replicas, names(&["A"]));
    for (node, fx) in [("A", &a), ("C", &c)] {
        assert_eq!(
            recorded(fx).map(|change| change.row),
            Some(row.clone()),
            "{node}"
        );
    }
}

/// B is down: the two copies that would stay cannot both hold what the three
/// acknowledged. C stays in the set, its node hears why, and the leader's
/// writes were not held back for it.
#[tokio::test]
async fn a_copy_stays_when_the_others_do_not_hold_the_whole_log() {
    let base = row_of(&["A", "B", "C"]);
    let (a, c) = (copy("A", &base).await, copy("C", &base).await);
    connect(&[&a, &c]);
    let leading = handle(&a);
    leading.set_isr(names(&["A", "C"]));

    let departure = leave(&c, Duration::from_millis(600))
        .await
        .expect("nothing is under way");

    assert_eq!(departure.left, 0);
    let [kept] = departure.kept.as_slice() else {
        panic!("{departure:?}");
    };
    assert_eq!((kept.topic.as_str(), kept.partition), ("orders", 0));
    assert!(
        kept.reason.contains("only 1 of the 2 present copies"),
        "{kept:?}"
    );
    assert_eq!(a.assignments.stored(&orders()), Some(base));
    assert!(leading.events.lock().is_empty(), "the writes were held");
    for (node, fx) in [("A", &a), ("C", &c)] {
        assert!(recorded(fx).is_none(), "{node}");
        assert_eq!(left_below(fx), None, "{node}");
    }
    assert!(a.audit.removals.lock().is_empty());
}

/// B answers the leader's streams and lacks the last record: waited for, then
/// refused, and the writes go on. Once it holds the record, C goes.
#[tokio::test]
async fn a_copy_waits_until_a_majority_of_those_that_stay_hold_the_whole_log() {
    let base = row_of(&["A", "B", "C"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let c = copy("C", &base).await;
    connect(&[&a, &b, &c]);
    let leading = handle(&a);
    leading.set_progress("B", LOG_END - 1, 0);
    let refused = ask_to_go(&a, "C", NodeEnvironment::Prod).await;
    let ReplFrame::TransferForwardReply(refused) = refused else {
        panic!("expected TransferForwardReply, got {refused:?}");
    };
    assert!(refused.error.is_some(), "{refused:?}");
    assert_eq!(a.assignments.stored(&orders()), Some(base));
    assert_eq!(leading.events.lock().last(), Some(&"reopen"));

    leading.set_progress("B", LOG_END, 0);
    let _ledger = share_rows(&[&a, &b, &c]);
    let departure = leave(&c, Duration::from_secs(10)).await.expect("C leaves");
    assert_eq!(departure.left, 1, "{departure:?}");
}

/// C agreed to a change of the set whose leader stopped in the middle: with C
/// gone for good the copies could not finish it, so C is told to stay for now.
#[tokio::test]
async fn a_node_needed_to_finish_a_change_is_told_not_to_go() {
    let base = row_of(&["A", "B", "C"]);
    let c = copy("C", &base).await;
    assert!(ask_to_agree(&c, "A", &change_of(&base, "D")).await.agreed);

    let refused = leave(&c, Duration::from_millis(600))
        .await
        .expect_err("the change is open");

    assert!(
        matches!(
            refused,
            ReplError::ReplicaAddUnconfirmed { partition: 0, .. }
        ),
        "{refused:?}"
    );
}

/// B agreed to go on without C and has not received the row: should A fail
/// now, B would wait for it, and C would be out of its reach. C goes once B
/// has the row.
#[tokio::test]
async fn a_node_goes_only_when_the_copies_that_stay_have_the_row_without_it() {
    let base = row_of(&["A", "B", "C"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let c = copy("C", &base).await;
    connect(&[&a, &b, &c]);
    let ledger = share_rows(&[&a, &c]);

    let refused = leave(&c, Duration::from_secs(1))
        .await
        .expect_err("B does not know the row");

    assert!(
        matches!(
            refused,
            ReplError::ReplicaAddUnconfirmed { partition: 0, .. }
        ),
        "{refused:?}"
    );
    let row = c.assignments.stored(&orders()).expect("the row without C");
    assert_eq!(row.replicas, names(&["A", "B"]));
    assert_eq!(left_below(&b), Some(row.leader_epoch), "B waits for it");

    drop(ledger);
    let _ledger = share_rows(&[&a, &b, &c]);
    let departure = leave(&c, Duration::from_secs(10)).await.expect("C leaves");
    assert_eq!((departure.left, departure.kept.len()), (1, 0));
    assert_eq!(left_below(&b), None);
}

/// C finished a change that A asked for before it went down, and B, which
/// agreed to it, has not received the row. C cannot be taken out without A, but
/// it does not go before B has that row either.
#[tokio::test]
async fn a_node_does_not_go_with_a_row_the_others_wait_for() {
    let base = row_of(&["A", "B", "C"]);
    let (b, c) = (copy("B", &base).await, copy("C", &base).await);
    connect(&[&b, &c]);
    let change = change_of(&base, "D");
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
    c.assignments.seed(change.row.clone());
    c.manager.apply_assignment(change.row.clone()).await;

    let refused = leave(&c, Duration::from_millis(600))
        .await
        .expect_err("B waits for the row");
    assert!(
        matches!(
            refused,
            ReplError::ReplicaAddUnconfirmed { partition: 0, .. }
        ),
        "{refused:?}"
    );

    b.assignments.seed(change.row.clone());
    b.manager.apply_assignment(change.row).await;
    let departure = leave(&c, Duration::from_millis(600))
        .await
        .expect("nothing is needed of C any more");
    assert_eq!((departure.left, departure.kept.len()), (0, 1));
}

/// C agreed to go, published the row without itself and restarted before
/// anybody else had it. It holds no copy any more, so nothing it runs tells it
/// that A and B still need the row from it; its disk does. Once the two have a
/// later row, C owes them nothing, also when they cannot be asked.
#[tokio::test]
async fn a_node_that_restarted_after_it_left_still_waits_until_its_row_is_known() {
    let base = row_of(&["A", "B", "C"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let mut change = change_of(&base, "D");
    change.row.replicas = names(&["A", "B"]);
    change.row.isr = names(&["A", "B"]);
    change.row.epoch_slots = base.epoch_slots.clone();
    let before = copy("C", &base).await;
    assert!(ask_to_agree(&before, "A", &change).await.agreed);
    let disk = Arc::clone(&before.follower_factory);
    drop(before);
    let c = build_on("C", disk);
    c.assignments.seed(change.row.clone());

    let refused = leave(&c, Duration::from_millis(600))
        .await
        .expect_err("nobody else has the row, and nobody answers");
    assert!(
        matches!(
            refused,
            ReplError::ReplicaAddUnconfirmed { partition: 0, .. }
        ),
        "{refused:?}"
    );

    connect(&[&a, &b, &c]);
    for fx in [&a, &b] {
        fx.assignments.seed(change.row.clone());
        fx.manager.apply_assignment(change.row.clone()).await;
    }
    leave(&c, Duration::from_millis(600))
        .await
        .expect("A and B have the row");

    let alone = build_on("C", Arc::clone(&c.follower_factory));
    let mut later = change.row.clone();
    later.leader_epoch += 1;
    alone.assignments.seed(later);
    leave(&alone, Duration::from_millis(600))
        .await
        .expect("A and B went on from the row long ago");
}

/// C finished its own removal after A went down, and the ledger of B refused
/// the row (it holds one with a later clock). B, which agreed and waits, gets
/// the row from C, which has no copy any more.
#[tokio::test]
async fn a_node_that_was_taken_out_shows_the_row_to_a_copy_that_waits_for_it() {
    let base = row_of(&["A", "B", "C"]);
    let (b, c) = (copy("B", &base).await, copy("C", &base).await);
    connect(&[&b, &c]);
    let mut change = change_of(&base, "D");
    change.row.replicas = names(&["A", "B"]);
    change.row.isr = names(&["A", "B"]);
    change.row.epoch_slots = base.epoch_slots.clone();
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
    c.assignments.seed(change.row.clone());
    c.manager.forget_partition(&orders());

    tick_until(&b, "B runs the row without C", || left_below(&b).is_none()).await;

    let runs = b.manager.registry.get(&orders()).expect("entry");
    assert_eq!(runs.assignment, change.row);
}

/// A node asks for itself only, and only in the environment of the leader. The
/// only copy of a partition is not asked about at all.
#[tokio::test]
async fn nobody_else_is_taken_out_and_the_only_copy_stays() {
    let base = row_of(&["A", "B", "C"]);
    let a = copy("A", &base).await;
    let b = copy("B", &base).await;
    connect(&[&a, &b]);
    for (what, from, environment) in [
        ("a node without a copy", "D", NodeEnvironment::Prod),
        ("another environment", "C", NodeEnvironment::Test),
        ("the leader itself", "A", NodeEnvironment::Prod),
    ] {
        let _ = ask_to_go(&a, from, environment).await;
        assert_eq!(
            a.assignments.stored(&orders()),
            Some(base.clone()),
            "{what}"
        );
    }
    // A follower has no set to change.
    let ReplFrame::TransferForwardReply(reply) = ask_to_go(&b, "C", NodeEnvironment::Prod).await
    else {
        panic!("expected TransferForwardReply");
    };
    assert!(reply.error.is_some(), "{reply:?}");

    let alone = copy("A", &row_of(&["A"])).await;
    let departure = leave(&alone, Duration::from_secs(1))
        .await
        .expect("nothing to leave");
    assert_eq!((departure.left, departure.kept.len()), (0, 0));
    assert_eq!(alone.assignments.stored(&orders()), Some(row_of(&["A"])));
}

/// A copy that was taken out keeps its epoch slot, so a later one gets a slot
/// nobody ever held and no two leaders can mint one epoch.
#[tokio::test]
async fn a_copy_added_after_a_removal_gets_a_slot_nobody_held() {
    let base = row_of(&["A", "B", "C"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let c = copy("C", &base).await;
    connect(&[&a, &b, &c]);
    let ledger = share_rows(&[&a, &b, &c]);
    leave(&c, Duration::from_secs(10)).await.expect("C leaves");
    drop(ledger);
    let row = a.assignments.stored(&orders()).expect("the row without C");

    let next = a.leader_factory.handles.lock()[1].clone();
    next.leo.store(LOG_END, Ordering::SeqCst);
    next.log_epoch.store(BASE_EPOCH, Ordering::SeqCst);
    let (leader, epoch) = (Arc::clone(&a.manager), row.leader_epoch);
    tokio::task::spawn_blocking(move || {
        leader.add_replicas("org", "orders", 0, epoch, &names(&["A", "B", "D"]))
    })
    .await
    .expect("add_replicas task")
    .expect("add D");
    let joined = a.assignments.stored(&orders()).expect("the row with D");
    assert_eq!(joined.epoch_slots.get("C"), Some(&2));
    assert_eq!(joined.epoch_slots.get("D"), Some(&3));
}
