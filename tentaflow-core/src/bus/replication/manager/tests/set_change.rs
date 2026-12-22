// =============================================================================
// File: bus/replication/manager/tests/set_change.rs - leaving one replica set
// for the next, between real managers on fake partitions
// =============================================================================
//
// Every node has an assignment store of its own, so a row one of them
// publishes reaches the others only when a test hands it over or they ask for
// it: the case of a copy that never receives the new row is the default here.

use super::super::set_change::Answer;
use super::*;
use crate::bus::replication::frames::{ReplSetChange, ReplSetChangeReply};

pub(super) const BASE_EPOCH: u32 = 4;
pub(super) const LOG_END: u64 = 10;

pub(super) fn names(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

pub(super) fn orders() -> PartitionKey {
    ("org".to_string(), "orders".to_string(), 0)
}

/// The row of `set`, led by its first node.
pub(super) fn row_of(set: &[&str]) -> PartitionAssignment {
    let mut row = assignment("org", "orders", 0, set[0], set, set, BASE_EPOCH);
    row.epoch_slots = row.resolved_epoch_slots();
    row
}

/// `node` on `row` with the whole log of its leader, on the partition files
/// `disk` stands for.
pub(super) async fn copy_on(
    node: &str,
    row: &PartitionAssignment,
    disk: Arc<FakeFollowerFactory>,
) -> Fixture {
    let fx = build_on(node, disk);
    fx.assignments.seed(row.clone());
    fx.manager.apply_assignment(row.clone()).await;
    fx
}

pub(super) async fn copy(node: &str, row: &PartitionAssignment) -> Fixture {
    let disk = FakeFollowerFactory::new();
    disk.local_leo.store(LOG_END, Ordering::SeqCst);
    *disk.local_epoch.lock() = Some(row.leader_epoch);
    disk.recognized.store(row.leader_epoch, Ordering::SeqCst);
    let fx = copy_on(node, row, disk).await;
    if let Some(handle) = fx.leader_factory.handles.lock().first() {
        handle.leo.store(LOG_END, Ordering::SeqCst);
        handle.log_epoch.store(row.leader_epoch, Ordering::SeqCst);
    }
    fx
}

/// Lets `from` reach `to` (one way).
fn reach(from: &Fixture, to: &Fixture) {
    from.transport.set_script(
        &to.manager.local_node_id,
        PeerScript::Node {
            manager: Arc::clone(&to.manager),
            from: from.manager.local_node_id.clone(),
        },
    );
}

pub(super) fn connect(nodes: &[&Fixture]) {
    for (i, a) in nodes.iter().enumerate() {
        for b in &nodes[i + 1..] {
            reach(a, b);
            reach(b, a);
        }
    }
}

async fn add(fx: &Fixture, set: &[&str]) -> Result<u32, ReplError> {
    let manager = Arc::clone(&fx.manager);
    let set = names(set);
    tokio::task::spawn_blocking(move || manager.add_replicas("org", "orders", 0, BASE_EPOCH, &set))
        .await
        .expect("add_replicas task")
}

pub(super) fn handle(fx: &Fixture) -> Arc<FakeLeaderHandle> {
    fx.leader_factory.handles.lock()[0].clone()
}

pub(super) fn role(fx: &Fixture) -> LocalRole {
    fx.manager.registry.get(&orders()).expect("entry").role
}

pub(super) fn left_below(fx: &Fixture) -> Option<u32> {
    fx.manager
        .registry
        .get(&orders())
        .expect("entry")
        .left_below()
}

/// The change whose agreement is on the node's disk.
pub(super) fn recorded(fx: &Fixture) -> Option<SetChange> {
    let record = fx.follower_factory.set_change.lock().clone()?;
    (!record.is_empty()).then(|| SetChange::decode(&record).expect("a readable record"))
}

/// Asks `voter` to elect `candidate`, which stands on `set`, at `epoch`.
pub(super) async fn ask_for_vote(
    voter: &Fixture,
    candidate: &str,
    set: Option<&PartitionAssignment>,
    epoch: u32,
) -> ReplLeoReply {
    let query = ReplFrame::LeoQuery(ReplLeoQuery {
        instance_id: "tentabus-00000001".to_string(),
        org_id: "org".to_string(),
        topic: "orders".to_string(),
        partition: 0,
        known_epoch: set.map_or(BASE_EPOCH, |row| row.leader_epoch),
        candidate_epoch: Some(epoch),
        isr_shrink_epoch: None,
        isr_shrink_generation: 0,
        isr_shrink_seq: 0,
        leaving_epoch: None,
        candidate_set: set.map(|row| ReplicaSetRef {
            epoch: row.leader_epoch,
            replicas: row.replicas.clone(),
        }),
    });
    match accept_roundtrip_from(Arc::clone(&voter.manager), candidate, &query).await {
        ReplFrame::LeoReply(reply) => reply,
        other => panic!("expected LeoReply, got {other:?}"),
    }
}

/// The change from `base` to `base` and `joining`, asked for by its leader.
pub(super) fn change_of(base: &PartitionAssignment, joining: &str) -> SetChange {
    let mut row = base.clone();
    row.replicas.push(joining.to_string());
    row.epoch_slots.clear();
    row.epoch_slots = row.resolved_epoch_slots();
    let slot = row.epoch_slot(&row.leader_node_id).expect("leader slot");
    row.leader_epoch = election::epoch_for(base.leader_epoch, slot);
    SetChange {
        base_epoch: base.leader_epoch,
        base_replicas: base.replicas.clone(),
        log_epoch: base.leader_epoch,
        log_end: LOG_END,
        row,
    }
}

pub(super) async fn ask_to_agree(
    copy: &Fixture,
    from: &str,
    change: &SetChange,
) -> ReplSetChangeReply {
    let request = ReplFrame::SetChange(ReplSetChange {
        instance_id: "tentabus-00000001".to_string(),
        environment: NodeEnvironment::Prod,
        change: change.clone(),
    });
    match accept_roundtrip_from(Arc::clone(&copy.manager), from, &request).await {
        ReplFrame::SetChangeReply(reply) => reply,
        other => panic!("expected SetChangeReply, got {other:?}"),
    }
}

/// Runs the lease tick until `done`.
pub(super) async fn tick_until(fx: &Fixture, what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < until, "never happened: {what}");
        fx.manager.check_leases().await;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The row is published only once a majority of the old set has left it, on
/// disk: {A,B,C} with C cut off needs both A and B.
#[tokio::test]
async fn a_new_set_is_published_only_after_a_majority_of_the_old_one_left_it() {
    let base = row_of(&["A", "B", "C"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    connect(&[&a, &b]);
    let at_propose = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&at_propose);
    let disks = [
        Arc::clone(&a.follower_factory),
        Arc::clone(&b.follower_factory),
    ];
    *a.assignments.on_propose.lock() = Some(Box::new(move || {
        *seen.lock() = disks.iter().map(|d| d.set_change.lock().clone()).collect();
    }));

    assert_eq!(add(&a, &["A", "B", "C", "D"]).await.expect("add D"), 1);

    let grown = a.assignments.stored(&orders()).expect("grown row");
    assert_eq!(grown.replicas, names(&["A", "B", "C", "D"]));
    assert!(grown.leader_epoch > BASE_EPOCH, "{grown:?}");
    let records = at_propose.lock().clone();
    assert_eq!(records.len(), 2);
    for record in &records {
        let record = record
            .as_ref()
            .expect("agreed before the row was published");
        assert_eq!(SetChange::decode(record).unwrap().row, grown);
    }
    assert_eq!(a.leader_factory.handles.lock().len(), 2, "the new set runs");
    assert!(
        !handle(&a).events.lock().contains(&"reopen"),
        "the old row took writes again"
    );
    assert_eq!(left_below(&a), None);
}

/// Round 3, blocker 2: "Uzupełnij kopie" only adds, and only to the row it was
/// planned against. A plan made before the copies changed is refused, and so
/// is one that drops a copy, either of which could leave a majority without an
/// acknowledged write; nothing is proposed for either. A plan for the current
/// row appends the new copy after the ones already there, under a new epoch.
#[tokio::test]
async fn adding_copies_refuses_a_stale_plan_and_any_removal() {
    let base = row_of(&["A", "B"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    connect(&[&a, &b]);

    let stale = a
        .manager
        .add_replicas("org", "orders", 0, 3, &names(&["A", "B", "C"]))
        .expect_err("planned against an older row");
    assert!(
        matches!(
            stale,
            ReplError::ReplicaPlanStale {
                expected_epoch: 3,
                leader_epoch: BASE_EPOCH,
                ..
            }
        ),
        "{stale:?}"
    );
    let shrink = add(&a, &["A", "C"])
        .await
        .expect_err("B would lose its copy");
    assert!(
        matches!(&shrink, ReplError::ReplicaRemovalUnsupported { node_id, .. } if node_id == "B"),
        "{shrink:?}"
    );
    assert_eq!(
        a.assignments.stored(&orders()),
        Some(base),
        "nothing proposed"
    );

    assert_eq!(add(&a, &["C", "A", "B"]).await.expect("add C"), 1);
    let grown = a.assignments.stored(&orders()).expect("grown row");
    assert_eq!(grown.replicas, names(&["A", "B", "C"]));
    assert!(grown.leader_epoch > BASE_EPOCH, "{grown:?}");
    assert_eq!(
        a.manager
            .add_replicas("org", "orders", 0, grown.leader_epoch, &grown.replicas)
            .expect("nothing to add"),
        0
    );
}

/// Round 4, blocker 2: a copy joins empty and votes at once, so {A,B,C} grows
/// to four only while two of its copies hold the leader's whole log. With B
/// and C behind, they and D would make a majority of four without a record A
/// holds: the change is refused after the wait, nothing is proposed, and the
/// writes closed for the count open again. Once B holds the log the set grows
/// and B enters the in-sync set of the new row.
#[tokio::test]
async fn a_copy_is_added_only_while_every_majority_of_the_grown_set_meets_the_whole_log() {
    let mut base = row_of(&["A", "B", "C"]);
    base.isr = names(&["A"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let c = copy("C", &base).await;
    connect(&[&a, &b, &c]);
    let leading = handle(&a);
    leading.set_isr(names(&["A", "B", "C"]));
    leading.set_progress("B", LOG_END - 1, 0);
    leading.set_progress("C", LOG_END - 1, 0);

    let started = Instant::now();
    let refused = add(&a, &["A", "B", "C", "D"])
        .await
        .expect_err("B and C lack the last record");
    assert!(
        matches!(
            refused,
            ReplError::ReplicaAddCopiesNotReady {
                ready: 1,
                needed: 2,
                ..
            }
        ),
        "{refused:?}"
    );
    assert!(
        started.elapsed() >= TRANSFER_CATCH_UP_MAX,
        "nobody was waited for"
    );
    assert_eq!(
        a.assignments.stored(&orders()),
        Some(base),
        "nothing proposed"
    );
    let events = leading.events.lock().clone();
    assert_eq!(events.first(), Some(&"close"), "events: {events:?}");
    assert_eq!(events.last(), Some(&"reopen"), "events: {events:?}");

    leading.set_progress("B", LOG_END, 0);
    leading.events.lock().clear();
    assert_eq!(add(&a, &["A", "B", "C", "D"]).await.expect("add D"), 1);
    let grown = a.assignments.stored(&orders()).expect("grown row");
    assert_eq!(grown.isr, names(&["A", "B"]), "{grown:?}");
    assert!(!leading.events.lock().contains(&"reopen"));
    assert!(leading.writes_closed.load(Ordering::SeqCst));
}

/// A change that cannot be carried out is refused before anybody is asked to
/// leave the set: nothing is recorded or published, and writes go on.
#[tokio::test]
async fn a_change_the_old_copies_cannot_agree_to_is_refused_and_changes_nothing() {
    struct Case {
        what: &'static str,
        base: &'static [&'static str],
        to: &'static [&'static str],
        b: PeerScript,
        expected: fn(&ReplError) -> bool,
    }
    // A build without set changes: an ordinary reply, no feature bit.
    let outdated = PeerScript::LeoReply {
        leo: LOG_END,
        in_isr: true,
    };
    let cases = [
        Case {
            what: "two copies at once",
            base: &["A", "B"],
            to: &["A", "B", "C", "D"],
            b: outdated.clone(),
            expected: |e| matches!(e, ReplError::ReplicaAddTooMany { max_copies: 3, .. }),
        },
        Case {
            what: "the other of two copies is unreachable",
            base: &["A", "B"],
            to: &["A", "B", "C"],
            b: PeerScript::Unreachable,
            expected: |e| {
                matches!(
                    e,
                    ReplError::ReplicaAddCopiesNotReady {
                        ready: 1,
                        needed: 2,
                        ..
                    }
                )
            },
        },
        Case {
            what: "an old copy runs a build that cannot agree",
            base: &["A", "B", "C"],
            to: &["A", "B", "C", "D"],
            b: outdated.clone(),
            expected: |e| matches!(e, ReplError::ReplicaAddNodeOutdated { node_id, .. } if node_id == "B"),
        },
    ];
    for case in cases {
        let base = row_of(case.base);
        let a = copy("A", &base).await;
        a.transport.set_script("B", case.b);
        let c = copy("C", &base).await;
        if case.base.contains(&"C") {
            reach(&a, &c);
        }

        let refused = add(&a, case.to).await.expect_err(case.what);

        assert!((case.expected)(&refused), "{}: {refused:?}", case.what);
        assert_eq!(a.assignments.stored(&orders()), Some(base), "{}", case.what);
        assert_eq!(role(&a), LocalRole::Leader, "{}", case.what);
        assert!(
            !handle(&a).writes_closed.load(Ordering::SeqCst),
            "{}: writes stayed closed",
            case.what
        );
        assert!(recorded(&a).is_none(), "{}", case.what);
        assert!(recorded(&c).is_none(), "{}", case.what);
    }
}

/// B agreed to leave {A,B,C} and never hears of the next row. It gives a
/// candidate of the old set no vote at any later epoch and follows no leader
/// of it, and neither does the process that starts on its disk afterwards.
/// Once the row arrives it votes in the new set, still not in the old one.
#[tokio::test]
async fn a_copy_that_agreed_gives_the_old_set_nothing_also_after_a_restart() {
    let base = row_of(&["A", "B", "C"]);
    let change = change_of(&base, "D");
    let b = copy("B", &base).await;
    let reply = ask_to_agree(&b, "A", &change).await;
    assert!(reply.agreed, "{reply:?}");
    assert_eq!(recorded(&b), Some(change.clone()));

    let restarted = copy_on("B", &base, Arc::clone(&b.follower_factory)).await;
    for (what, node) in [("running", &b), ("restarted", &restarted)] {
        assert_eq!(left_below(node), Some(change.epoch()), "{what}");
        for epoch in [change.epoch() - 1, change.epoch(), change.epoch() + 1000] {
            let vote = ask_for_vote(node, "C", Some(&base), epoch).await;
            assert!(vote.withheld, "{what} at {epoch}: {vote:?}");
            assert_ne!(vote.promised_epoch, Some(epoch), "{what}");
        }
        // A build that does not say what it stands on may stand on that set.
        let vote = ask_for_vote(node, "C", None, change.epoch() + 1000).await;
        assert!(vote.withheld, "{what}: {vote:?}");
        assert!(
            !node
                .follower_factory
                .events
                .lock()
                .contains(&format!("fence:{}", change.epoch() + 1000)),
            "{what}: a refused candidate moved the epoch"
        );
        let ack = hello_roundtrip(Arc::clone(&node.manager), hello_from(&base)).await;
        assert!(!ack.accepted, "{what}: followed the old row's leader");
        // Nor does it stand itself.
        tokio::time::sleep(FAKE_UNDIALED_LEASE * 2).await;
        node.manager.check_leases().await;
        node.manager.settle_elections().await;
        assert_eq!(role(node), LocalRole::Follower, "{what}");
        assert_eq!(node.assignments.stored(&orders()), Some(base.clone()));
    }

    restarted.manager.apply_assignment(change.row.clone()).await;
    assert_eq!(left_below(&restarted), None);
    let next = change.epoch() + 1000;
    let old = ask_for_vote(&restarted, "C", Some(&base), next).await;
    assert!(old.withheld, "{old:?}");
    let new = ask_for_vote(&restarted, "D", Some(&change.row), next).await;
    assert_eq!((new.withheld, new.promised_epoch), (false, Some(next)));
}

/// One epoch is given to a candidate of the old set or to the change, never
/// to both, in whichever order they ask.
#[tokio::test]
async fn an_epoch_goes_to_a_candidate_or_to_the_change_never_to_both() {
    let base = row_of(&["A", "B", "C"]);
    let change = change_of(&base, "D");

    let b = copy("B", &base).await;
    let vote = ask_for_vote(&b, "C", Some(&base), change.epoch()).await;
    assert_eq!(vote.promised_epoch, Some(change.epoch()));
    let reply = ask_to_agree(&b, "A", &change).await;
    assert!(!reply.agreed && reply.never, "{reply:?}");
    assert_eq!(left_below(&b), None);
    assert!(recorded(&b).is_none());
    // The promise was made by the last process: only the partition knows.
    let restarted = copy_on("B", &base, Arc::clone(&b.follower_factory)).await;
    let reply = ask_to_agree(&restarted, "A", &change).await;
    assert!(!reply.agreed && reply.never, "{reply:?}");
    assert_eq!(left_below(&restarted), None);

    let b = copy("B", &base).await;
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
    let vote = ask_for_vote(&b, "C", Some(&base), change.epoch()).await;
    assert!(vote.withheld, "{vote:?}");
    // The same request again changes nothing.
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
}

/// A copy refuses a change that does not know the end of its log, that comes
/// from outside the set, or that adds more than one copy.
#[tokio::test]
async fn a_copy_agrees_only_to_one_step_by_its_own_set_that_covers_its_log() {
    let base = row_of(&["A", "B", "C"]);
    let change = change_of(&base, "D");

    let ahead = copy("B", &base).await;
    ahead
        .follower_factory
        .local_leo
        .store(LOG_END + 1, Ordering::SeqCst);
    let reply = ask_to_agree(&ahead, "A", &change).await;
    assert!(!reply.agreed && reply.refused.is_some(), "{reply:?}");
    assert_eq!(left_below(&ahead), None);
    assert!(recorded(&ahead).is_none());

    let b = copy("B", &base).await;
    assert!(!ask_to_agree(&b, "D", &change).await.agreed, "not a member");
    let mut two = change.clone();
    two.row.replicas.push("E".to_string());
    assert!(!ask_to_agree(&b, "A", &two).await.agreed, "two steps");
    let mut other = change.clone();
    other.base_epoch -= 1;
    assert!(!ask_to_agree(&b, "A", &other).await.agreed, "another row");
    assert_eq!(left_below(&b), None);
}

/// The leader asked and got no answer: a copy may have agreed all the same,
/// so it never writes under the old row again and reports that the change is
/// not confirmed.
#[tokio::test]
async fn a_leader_whose_request_goes_unanswered_stops_leading() {
    let base = row_of(&["A", "B"]);
    let a = copy("A", &base).await;
    // Able to agree by its answer to the probe, silent when asked to.
    a.transport.set_script(
        "B",
        PeerScript::Reply(ReplLeoReply {
            leo: LOG_END,
            hw: LOG_END,
            leader_epoch: BASE_EPOCH,
            in_isr: true,
            log_epoch: Some(BASE_EPOCH),
            leading: false,
            ineligible: false,
            committed: Some(LOG_END),
            leader_alive: true,
            promised_epoch: None,
            promises: true,
            instance_unhosted: false,
            log_known: true,
            isr_shrink_acked: false,
            bus_features: frames::LOCAL_BUS_FEATURES,
            withheld: false,
            placed: None,
            ledger_epoch: None,
        }),
    );

    let refused = add(&a, &["A", "B", "C"]).await.expect_err("no agreement");

    assert!(
        matches!(refused, ReplError::ReplicaAddUnconfirmed { .. }),
        "{refused:?}"
    );
    assert_eq!(a.assignments.stored(&orders()), Some(base));
    assert_eq!(role(&a), LocalRole::Follower);
    let handle = handle(&a);
    assert!(handle.stopped.load(Ordering::SeqCst));
    assert!(!handle.events.lock().contains(&"reopen"));
    assert!(recorded(&a).is_none(), "the leader agrees last");
}

/// The leader is gone between the agreements and the row: the copies that
/// agreed publish the very row it had asked for.
#[tokio::test]
async fn copies_finish_a_change_whose_leader_is_gone() {
    let base = row_of(&["A", "B", "C"]);
    let change = change_of(&base, "D");
    let (b, c) = (copy("B", &base).await, copy("C", &base).await);
    connect(&[&b, &c]);
    assert!(ask_to_agree(&b, "A", &change).await.agreed);

    // C never heard of the change; B asks it.
    tick_until(&b, "the change finished", || {
        b.assignments.stored(&orders()) == Some(change.row.clone())
    })
    .await;
    assert_eq!(recorded(&c), Some(change.clone()));
    tick_until(&b, "the new row taken over", || left_below(&b).is_none()).await;
    // C learns of the row from B although its own store never gets it.
    tick_until(&c, "the new row learned from a peer", || {
        left_below(&c).is_none()
    })
    .await;
}

/// C was down while the set grew, and its ledger store refuses the row for
/// good: the one it holds carries a later clock. With the best log of all it is
/// also the copy the others wait for. It learns the row from the answer to its
/// own pre-vote, epoch slots included.
#[tokio::test]
async fn a_copy_whose_ledger_refused_the_next_set_learns_it_from_a_peer() {
    let base = row_of(&["A", "B", "C"]);
    let next = change_of(&base, "D").row;
    let (b, c) = (copy("B", &next).await, copy("C", &base).await);
    connect(&[&b, &c]);

    c.manager.run_election(orders()).await;

    tick_until(&c, "the next set taken over", || {
        let held = c.manager.registry.get(&orders()).expect("entry");
        held.assignment.leader_epoch >= next.leader_epoch
    })
    .await;
    let held = c
        .manager
        .registry
        .get(&orders())
        .expect("entry")
        .assignment
        .clone();
    assert_eq!(held.replicas, next.replicas);
    assert_eq!(held.epoch_slots, next.epoch_slots);
    assert_eq!(c.assignments.stored(&orders()), Some(base));
}

/// The same for a later row of the very same nodes. B agreed to leave them for
/// {A,B,C,D} and cannot decide it alone, and C cannot agree as long as its row
/// is the one before: neither would ever lead or follow.
#[tokio::test]
async fn a_copy_behind_the_row_a_change_starts_from_learns_it_and_settles_the_change() {
    let before = row_of(&["A", "B", "C"]);
    let mut base = before.clone();
    base.leader_epoch = election::epoch_for(before.leader_epoch, 0);
    base.updated_at_ms += 1;
    let change = change_of(&base, "D");
    let (b, c) = (copy("B", &base).await, copy("C", &before).await);
    connect(&[&b, &c]);
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
    assert!(!ask_to_agree(&c, "B", &change).await.agreed);

    c.manager.run_election(orders()).await;

    let epoch = |fx: &Fixture| {
        let held = fx.manager.registry.get(&orders()).expect("entry");
        held.assignment.leader_epoch
    };
    tick_until(&c, "the row before the change taken over", || {
        epoch(&c) == base.leader_epoch
    })
    .await;
    tick_until(&b, "the change finished", || epoch(&b) == change.epoch()).await;
}

/// A change of {A,B} that B agreed to and A never will, because A gave the
/// epoch away before it heard of it, can never be decided: B takes its
/// agreement back, on disk too, and the two go on as before.
#[tokio::test]
async fn an_agreement_is_taken_back_only_when_the_change_can_no_longer_be_decided() {
    let base = row_of(&["A", "B"]);
    let change = change_of(&base, "C");
    let b = copy("B", &base).await;
    assert!(ask_to_agree(&b, "A", &change).await.agreed);

    // A out of reach: the agreement stands, however long it takes.
    for _ in 0..5 {
        tokio::time::sleep(FAKE_LEADER_LEASE).await;
        b.manager.check_leases().await;
    }
    assert_eq!(left_below(&b), Some(change.epoch()));
    assert_eq!(recorded(&b), Some(change.clone()));

    // A back after a crash, having promised itself that epoch.
    let a = copy("A", &base).await;
    a.manager.abdicate(&orders(), |_| true).expect("A led");
    a.follower_factory
        .recognized
        .store(change.epoch(), Ordering::SeqCst);
    connect(&[&a, &b]);
    tick_until(&b, "the agreement taken back", || left_below(&b).is_none()).await;
    assert!(recorded(&b).is_none());
    let vote = ask_for_vote(&b, "A", Some(&base), change.epoch() + 1000).await;
    assert_eq!(vote.promised_epoch, Some(change.epoch() + 1000));
}

/// Lets every row `fx` proposes be acknowledged by `by`.
fn acknowledged_by(fx: &Fixture, by: &[&str]) {
    for raw in 1..=u8::MAX {
        fx.ledger
            .set_acked(OperationId::from_hash([raw; 32]), names(by));
    }
}

/// At RF 2 a copy does not stand against a leader the mesh reaches, until that
/// leader answers that it leads no more: it stepped down over a change that was
/// not decided, and with the same log on both it leaves the term to A.
#[tokio::test]
async fn a_leader_of_a_pair_that_gave_it_up_lets_the_other_copy_lead() {
    let base = row_of(&["B", "A"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    connect(&[&a, &b]);
    *a.follower_factory.alone_after.lock() = Duration::from_secs(3600);
    a.manager.on_peer_connected("B");
    acknowledged_by(&a, &["B"]);
    for _ in 0..3 {
        tokio::time::sleep(FAKE_LEADER_LEASE).await;
        a.manager.check_leases().await;
    }
    assert_eq!(role(&a), LocalRole::Follower, "B leads");
    assert_eq!(a.assignments.stored(&orders()), Some(base));

    b.manager.abdicate(&orders(), |_| true).expect("B led");
    tick_until(&a, "A leads", || role(&a) == LocalRole::Leader).await;
}

/// Round 5, blocker 2. The leader asked for a change, stopped, and asked again
/// after it came back, at the same epoch: B holds the first request, C the
/// second, and A recognized the epoch on disk but stopped before it stored
/// either. No request can be decided. With everyone back each copy learns that
/// from the others, takes its agreement back, and the old set elects a leader.
/// The second request may differ in its timestamp only, or add another node.
#[tokio::test]
async fn two_requests_for_one_epoch_do_not_keep_a_healthy_set_from_electing() {
    let base = row_of(&["A", "B", "C"]);
    let first = change_of(&base, "D");
    let mut retried = first.clone();
    retried.row.updated_at_ms += 5_000;
    let elsewhere = change_of(&base, "E");
    for (what, second) in [("another time", retried), ("another node", elsewhere)] {
        assert_eq!(first.epoch(), second.epoch(), "{what}");
        assert_ne!(first, second, "{what}");
        let (a, b) = (copy("A", &base).await, copy("B", &base).await);
        let c = copy("C", &base).await;
        assert!(ask_to_agree(&b, "A", &first).await.agreed, "{what}");
        assert!(ask_to_agree(&c, "A", &second).await.agreed, "{what}");
        // A recognizes the epoch and stops before its own record.
        a.follower_factory.store_fails.store(true, Ordering::SeqCst);
        let serving = a.manager.registry.get(&orders()).unwrap().leader.clone();
        let answer = a.manager.agree_to(&second, serving.as_ref()).await;
        assert!(matches!(answer, Answer::Refused { .. }), "{what}");
        assert!(recorded(&a).is_none(), "{what}");
        assert_eq!(
            a.follower_factory.recognized.load(Ordering::SeqCst),
            second.epoch(),
            "{what}"
        );
        a.follower_factory
            .store_fails
            .store(false, Ordering::SeqCst);
        let a = copy_on("A", &base, Arc::clone(&a.follower_factory)).await;
        // Its partition refuses the term it would lead at (`stale_epoch`).
        a.manager.abdicate(&orders(), |_| true).expect("A led");

        // One of the two alone settles nothing: A may still come back with
        // either agreement.
        reach(&b, &c);
        reach(&c, &b);
        for _ in 0..5 {
            tokio::time::sleep(FAKE_LEADER_LEASE).await;
            b.manager.check_leases().await;
            c.manager.check_leases().await;
        }
        assert_eq!(recorded(&b), Some(first.clone()), "{what}");
        assert_eq!(recorded(&c), Some(second.clone()), "{what}");

        connect(&[&a, &b, &c]);
        for (node, others) in [(&a, ["B", "C"]), (&b, ["A", "C"]), (&c, ["A", "B"])] {
            acknowledged_by(node, &others);
        }
        let until = Instant::now() + Duration::from_secs(20);
        // Two copies are enough to elect: the first of B and C to take its
        // agreement back and A. The other learns of the row they elected by,
        // which is past the epoch its own agreement binds it to.
        while ![&a, &b, &c].iter().any(|n| role(n) == LocalRole::Leader)
            || [&a, &b, &c].iter().any(|n| left_below(n).is_some())
        {
            assert!(
                Instant::now() < until,
                "{what}: leaders {:?}, left below: {:?} {:?} {:?}",
                [&a, &b, &c].map(|n| role(n) == LocalRole::Leader),
                left_below(&a),
                left_below(&b),
                left_below(&c)
            );
            for node in [&a, &b, &c] {
                node.manager.check_leases().await;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Taking it back does not free the epoch: neither request is agreed
        // to any more.
        for node in [&b, &c] {
            for change in [&first, &second] {
                let reply = ask_to_agree(node, "A", change).await;
                assert!(!reply.agreed, "{what}: {reply:?}");
            }
        }
    }
}

/// Round 6, found by the protocol simulation. D alone holds the row of a
/// handover that an election overtook. A, elected, asks the others to leave the
/// set by the row D never got, recognizes the epoch and stops; B and C agreed.
/// D is past that row for good, so it rules the change out, or B and C would
/// wait for it and three healthy copies of four could never elect.
#[tokio::test]
async fn a_copy_past_the_row_a_change_starts_from_rules_the_change_out() {
    let base = row_of(&["A", "B", "C", "D"]);
    let change = change_of(&base, "E");
    let mut handed_over = base.clone();
    handed_over.leader_node_id = "B".to_string();
    handed_over.leader_epoch += 1;
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    let (c, d) = (copy("C", &base).await, copy("D", &handed_over).await);
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
    assert!(ask_to_agree(&c, "A", &change).await.agreed);
    a.manager.abdicate(&orders(), |_| true).expect("A led");
    a.follower_factory
        .recognized
        .store(change.epoch(), Ordering::SeqCst);

    let reply = ask_to_agree(&d, "B", &change).await;
    assert!(!reply.agreed && reply.never, "{reply:?}");
    let recognized = d.follower_factory.recognized.load(Ordering::SeqCst);
    assert_eq!(recognized, change.epoch(), "it says so for good");

    let nodes = [&a, &b, &c, &d];
    connect(&nodes);
    for node in nodes {
        acknowledged_by(node, &["A", "B", "C", "D"]);
    }
    let until = Instant::now() + Duration::from_secs(20);
    while !nodes.iter().any(|n| role(n) == LocalRole::Leader)
        || nodes.iter().any(|n| left_below(n).is_some())
    {
        assert!(Instant::now() < until, "four healthy copies, no leader");
        for node in nodes {
            node.manager.check_leases().await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A leader past that row does not fence its own term over a change it will
/// never agree to: it only refuses.
#[tokio::test]
async fn a_leader_past_the_row_a_change_starts_from_goes_on_leading() {
    let base = row_of(&["B", "A", "C"]);
    let change = change_of(&base, "D");
    let mut elected = base.clone();
    elected.leader_node_id = "A".to_string();
    elected.leader_epoch += 1;
    let a = copy("A", &elected).await;
    assert_eq!(role(&a), LocalRole::Leader);
    let recognized = a.follower_factory.recognized.load(Ordering::SeqCst);
    let reply = ask_to_agree(&a, "C", &change).await;
    assert!(!reply.agreed && !reply.never, "{reply:?}");
    assert_eq!(role(&a), LocalRole::Leader);
    assert_eq!(
        a.follower_factory.recognized.load(Ordering::SeqCst),
        recognized
    );
}

/// A copy says "never" to a second request only on the strength of what is on
/// its disk. While its first agreement is not stored, or the record cannot be
/// read, it only refuses.
#[tokio::test]
async fn a_second_request_is_ruled_out_only_by_a_stored_agreement() {
    let base = row_of(&["A", "B", "C"]);
    let (first, second) = (change_of(&base, "D"), change_of(&base, "E"));
    let b = copy("B", &base).await;
    b.follower_factory.store_fails.store(true, Ordering::SeqCst);
    assert!(!ask_to_agree(&b, "A", &first).await.agreed);
    let reply = ask_to_agree(&b, "A", &second).await;
    assert!(!reply.agreed && !reply.never, "{reply:?}");

    b.follower_factory
        .store_fails
        .store(false, Ordering::SeqCst);
    assert!(ask_to_agree(&b, "A", &first).await.agreed);
    let reply = ask_to_agree(&b, "A", &second).await;
    assert!(!reply.agreed && reply.never, "{reply:?}");
    assert!(
        ask_to_agree(&b, "A", &first).await.agreed,
        "the first stands"
    );
    let mut later = second.clone();
    later.row.leader_epoch += election::EPOCH_SLOTS;
    let reply = ask_to_agree(&b, "A", &later).await;
    assert!(!reply.agreed && !reply.never, "a later epoch: {reply:?}");

    b.follower_factory.load_fails.store(true, Ordering::SeqCst);
    let restarted = copy_on("B", &base, Arc::clone(&b.follower_factory)).await;
    let reply = ask_to_agree(&restarted, "A", &second).await;
    assert!(!reply.agreed && !reply.never, "unreadable: {reply:?}");
}

/// Round 5, blocker 1. {A,B} grew to {A,B,C}; its row names A and B in sync. C
/// caught up and acknowledged a write with A, but has not heard that it is
/// committed, and A is gone. B, a record shorter, stands first: C's log
/// outranks it, whatever set B knows, so it does not win and C is not cut
/// back. C restarted, so no leader's report names it in sync either; it stands
/// all the same and is elected with the record.
#[tokio::test]
async fn a_copy_outside_the_known_in_sync_set_is_neither_outvoted_nor_kept_from_standing() {
    let mut base = row_of(&["A", "B", "C"]);
    base.isr = names(&["A", "B"]);
    let (b, c) = (copy("B", &base).await, copy("C", &base).await);
    c.follower_factory
        .local_leo
        .store(LOG_END + 1, Ordering::SeqCst);
    // What C knows of the committed offset is a write behind.
    c.follower_factory.local_hw.store(LOG_END, Ordering::SeqCst);
    c.follower_factory.caught_up.store(false, Ordering::SeqCst);
    connect(&[&b, &c]);
    acknowledged_by(&b, &["C"]);
    acknowledged_by(&c, &["B"]);

    b.manager.run_election(orders()).await;
    assert_eq!(role(&b), LocalRole::Follower);
    assert_eq!(b.assignments.stored(&orders()), Some(base.clone()));
    assert!(matches!(
        &b.manager.registry.get(&orders()).unwrap().promotion,
        PromotionState::Abandoned { reason: AbandonReason::Outranked { by } } if by == "C"
    ));

    tick_until(&c, "C leads", || role(&c) == LocalRole::Leader).await;
    let row = c.assignments.stored(&orders()).expect("row");
    assert_eq!(row.leader_node_id, "C");
    // B, outvoted, gives up nothing it was told is safe.
    assert!(row.isr.contains(&"C".to_string()), "{row:?}");
}

/// Two copies, where one alone may take over: the one no in-sync set names
/// does so only when the other answered. Without an answer the other may hold
/// more; with one, the longer log wins and keeps the shorter from winning.
#[tokio::test]
async fn a_lone_copy_no_in_sync_set_names_takes_over_only_with_the_others_answer() {
    let mut base = row_of(&["A", "B"]);
    base.isr = names(&["A"]);
    let b = copy("B", &base).await;
    b.follower_factory
        .local_leo
        .store(LOG_END + 1, Ordering::SeqCst);
    b.manager.run_election(orders()).await;
    assert_eq!(role(&b), LocalRole::Follower, "A did not answer");
    assert_eq!(b.assignments.stored(&orders()), Some(base.clone()));

    let a = copy("A", &base).await;
    a.manager.abdicate(&orders(), |_| true).expect("A led");
    connect(&[&a, &b]);
    a.manager.run_election(orders()).await;
    assert_eq!(role(&a), LocalRole::Follower, "B holds a record more");
    tick_until(&b, "B leads", || role(&b) == LocalRole::Leader).await;
}

/// An agreement that could not be stored does not count, but the write may
/// have landed: the copy keeps to it, and the change goes through once the
/// disk works again.
#[tokio::test]
async fn an_agreement_that_could_not_be_stored_does_not_count_and_is_kept() {
    let base = row_of(&["A", "B"]);
    let (a, b) = (copy("A", &base).await, copy("B", &base).await);
    connect(&[&a, &b]);
    b.follower_factory.store_fails.store(true, Ordering::SeqCst);

    let refused = add(&a, &["A", "B", "C"])
        .await
        .expect_err("B stored nothing");
    assert!(
        matches!(refused, ReplError::ReplicaAddUnconfirmed { .. }),
        "{refused:?}"
    );
    assert_eq!(a.assignments.stored(&orders()), Some(base.clone()));
    assert!(
        left_below(&b).is_some(),
        "B keeps to what may be on its disk"
    );

    b.follower_factory
        .store_fails
        .store(false, Ordering::SeqCst);
    tick_until(&b, "the change finished", || {
        b.assignments
            .stored(&orders())
            .is_some_and(|row| row.replicas == names(&["A", "B", "C"]))
    })
    .await;
    assert!(recorded(&a).is_some() && recorded(&b).is_some());
}

/// A record that cannot be read may say anything: the copy takes no part
/// below the epoch its partition recognized until it can be read again.
#[tokio::test]
async fn a_copy_whose_record_cannot_be_read_takes_no_part_until_it_can() {
    let base = row_of(&["A", "B", "C"]);
    let change = change_of(&base, "D");
    let b = copy("B", &base).await;
    assert!(ask_to_agree(&b, "A", &change).await.agreed);
    b.follower_factory.load_fails.store(true, Ordering::SeqCst);

    let restarted = copy_on("B", &base, Arc::clone(&b.follower_factory)).await;
    assert_eq!(left_below(&restarted), Some(change.epoch()));
    let vote = ask_for_vote(&restarted, "C", Some(&base), change.epoch() + 1000).await;
    assert!(vote.withheld, "{vote:?}");
    assert!(!ask_to_agree(&restarted, "A", &change).await.agreed);

    b.follower_factory.load_fails.store(false, Ordering::SeqCst);
    tokio::time::sleep(FAKE_LEADER_LEASE * 2).await;
    tick_until(&restarted, "the record read again", || {
        matches!(
            restarted.manager.registry.get(&orders()).unwrap().agreed,
            Some(Agreed::Change { .. })
        )
    })
    .await;
    assert!(ask_to_agree(&restarted, "A", &change).await.agreed);
}

/// Round 6, found by the protocol simulation. A candidate that never won left
/// a promise of its epoch on B; C, back from a restart, leads by its old row,
/// is refused over that promise and steps down. Nobody leads at the promised
/// epoch. C must not report it as the epoch of its row: A and B would wait for
/// the leader it seems to speak of, while C loses every tie to them, and three
/// healthy copies would never elect.
#[tokio::test]
async fn a_leader_refused_over_a_promise_alone_leaves_the_set_free_to_elect() {
    let base = row_of(&["C", "A", "B"]);
    let (a, b, c) = (
        copy("A", &base).await,
        copy("B", &base).await,
        copy("C", &base).await,
    );
    let promised = BASE_EPOCH + 5 * election::EPOCH_SLOTS;
    let vote = ask_for_vote(&b, "A", Some(&base), promised).await;
    assert_eq!(vote.promised_epoch, Some(promised));

    handle(&c).note_stale_epoch(promised);
    c.manager.check_stale_leadership().await;
    c.manager.settle_step_downs().await;
    assert_eq!(role(&c), LocalRole::Follower);

    connect(&[&a, &b, &c]);
    for (node, others) in [(&a, ["B", "C"]), (&b, ["A", "C"]), (&c, ["A", "B"])] {
        acknowledged_by(node, &others);
    }
    let until = Instant::now() + Duration::from_secs(20);
    while ![&a, &b, &c].iter().any(|n| role(n) == LocalRole::Leader) {
        assert!(Instant::now() < until, "three healthy copies, no leader");
        for node in [&a, &b, &c] {
            node.manager.check_leases().await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
