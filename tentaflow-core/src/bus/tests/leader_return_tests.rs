//! `leader_return`: a topic goes back to its preferred leader once that node
//! has stayed in the live in-sync set, and a split topic is gathered. The
//! clock is injected: a tick is made "at" an instant a number of seconds
//! after the start, so a stable five minutes costs no time.

use std::time::{Duration, Instant};

use super::super::replication::assignment::PartitionAssignment;
use super::leader_balance_tests::{audit_details, row, service_with, ScriptedCoordinator, ORG};
use super::*;
use crate::bus::leader_return::{LeaderReturnTick, PREFERRED_RESTORE_REASON};

const SAMPLE: u64 = 5;

/// `orders` (two partitions) and its DLQ led by `n2` after a failover, `n1`
/// being the preferred leader of both; this node is `n2`.
fn failed_over_rows() -> Vec<PartitionAssignment> {
    vec![
        row("orders", 0, "n2", &["n1", "n2", "n3"]),
        row("orders", 1, "n2", &["n1", "n2", "n3"]),
        row("__dlq.orders", 0, "n2", &["n1", "n2", "n3"]),
    ]
}

fn everything_in_sync(coordinator: &ScriptedCoordinator) {
    let rows = coordinator.rows.lock().clone();
    for r in rows {
        set_in_sync(coordinator, &r.topic, r.partition, true);
    }
}

/// The preferred node `n1` is in (or out of) the live in-sync set of the
/// partition, as the leader sees it.
fn set_in_sync(coordinator: &ScriptedCoordinator, topic: &str, partition: u32, in_sync: bool) {
    let isr = if in_sync {
        vec!["n2".to_string(), "n1".to_string()]
    } else {
        vec!["n2".to_string()]
    };
    coordinator
        .live
        .lock()
        .insert((topic.to_string(), partition), isr);
}

struct Clock(Instant);

impl Clock {
    fn at(&self, secs: u64) -> Instant {
        self.0 + Duration::from_secs(secs)
    }
}

fn tick(svc: &BusService, clock: &Clock, secs: u64) -> LeaderReturnTick {
    svc.leader_return_tick_at(clock.at(secs), &|| false)
}

/// Ticks every `SAMPLE` seconds from `from` (exclusive) to `to` (inclusive)
/// and returns what the ticks that moved or failed to move something
/// answered, with the second.
fn run(svc: &BusService, clock: &Clock, from: u64, to: u64) -> Vec<(u64, LeaderReturnTick)> {
    let mut out = Vec::new();
    let mut at = from + SAMPLE;
    while at <= to {
        let answer = tick(svc, clock, at);
        if matches!(
            answer,
            LeaderReturnTick::Returned { .. }
                | LeaderReturnTick::Gathered { .. }
                | LeaderReturnTick::Failed { .. }
        ) {
            out.push((at, answer));
        }
        at += SAMPLE;
    }
    out
}

fn returned(topic: &str) -> LeaderReturnTick {
    LeaderReturnTick::Returned {
        org: ORG.to_string(),
        topic: topic.to_string(),
        to: "n1".to_string(),
    }
}

type Started = (
    tempfile::TempDir,
    BusService,
    Arc<ScriptedCoordinator>,
    Clock,
);

/// A service on `local` with `rows`, everything in sync, and nothing ticked.
fn start_on(local: &str, rows: Vec<PartitionAssignment>) -> Started {
    let (dir, svc, coordinator) = service_with(local, rows);
    everything_in_sync(&coordinator);
    (dir, svc, coordinator, Clock(Instant::now()))
}

/// `start_on` the node `n2`, after the first sampling (the start of every
/// clock).
fn start(rows: Vec<PartitionAssignment>) -> Started {
    let started = start_on("n2", rows);
    // The first sampling is the start of every clock.
    assert_eq!(tick(&started.1, &started.3, 0), LeaderReturnTick::Idle);
    started
}

#[test]
fn a_topic_goes_back_after_a_stable_five_minutes_with_its_dlq_and_its_replica_order() {
    let (_dir, svc, coordinator, clock) = start(failed_over_rows());

    assert!(
        run(&svc, &clock, 0, 295).is_empty(),
        "not before five minutes"
    );
    assert!(coordinator.transfers.lock().is_empty());

    let done = run(&svc, &clock, 295, 330);
    assert_eq!(done, vec![(300, returned("orders"))], "{done:?}");
    for topic in ["orders", "__dlq.orders"] {
        assert!(
            coordinator.leaders_of(topic).iter().all(|l| l == "n1"),
            "{topic} is led by the preferred node"
        );
    }
    for r in coordinator.rows.lock().iter() {
        assert_eq!(
            r.replicas,
            vec!["n1", "n2", "n3"],
            "a return leaves the replica order alone: {}",
            r.topic
        );
    }

    let transfers = audit_details(&svc, "bus.leader.transfer");
    assert_eq!(transfers.len(), 3, "{transfers:?}");
    assert!(transfers.iter().all(
        |d| d.contains(&format!("reason={PREFERRED_RESTORE_REASON}"))
            && d.contains("target_node_id=n1")
    ));
    let summary = audit_details(&svc, "bus.leader.rebalance");
    assert_eq!(summary.len(), 1, "{summary:?}");
    assert!(
        summary[0].contains("actor=system reason=preferred_restore moves=1 moved=1 result=ok"),
        "{summary:?}"
    );
}

#[test]
fn a_node_that_keeps_flapping_never_gets_the_topic() {
    let (_dir, svc, coordinator, clock) = start(failed_over_rows());
    for round in 0..8u64 {
        let base = round * 60;
        let moved = run(&svc, &clock, base, base + 40);
        assert!(moved.is_empty());
        set_in_sync(&coordinator, "orders", 0, false);
        run(&svc, &clock, base + 40, base + 45);
        set_in_sync(&coordinator, "orders", 0, true);
        run(&svc, &clock, base + 45, base + 60);
    }
    assert!(coordinator.transfers.lock().is_empty());
}

#[test]
fn a_failed_return_changes_nothing_and_the_topic_waits_another_five_minutes() {
    let (_dir, svc, coordinator, clock) = start(failed_over_rows());
    coordinator.failing.lock().insert(("orders".to_string(), 1));

    let done = run(&svc, &clock, 0, 300);
    assert!(
        matches!(&done[..], [(300, LeaderReturnTick::Failed { topic, partial: false, .. })] if topic == "orders"),
        "{done:?}"
    );
    for topic in ["orders", "__dlq.orders"] {
        assert!(coordinator.leaders_of(topic).iter().all(|l| l == "n2"));
    }

    assert!(
        run(&svc, &clock, 300, 595).is_empty(),
        "not tried again at once"
    );
    coordinator.failing.lock().clear();
    let done = run(&svc, &clock, 595, 630);
    assert_eq!(done, vec![(630, returned("orders"))], "{done:?}");
}

// ---- Moves that overlap -----------------------------------------------------

/// A partition the other mover did not touch is handed back as usual.
#[test]
fn a_return_that_fails_after_its_first_partition_hands_it_back_when_it_is_still_the_returns() {
    let (_dir, svc, coordinator, clock) = start(failed_over_rows());
    assert!(run(&svc, &clock, 0, 295).is_empty());
    let calls = std::sync::atomic::AtomicU32::new(0);
    *coordinator.before_transfer.lock() = Some(Box::new(move |c, topic, partition| {
        // Before the second transfer someone moves that partition on.
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            let mut rows = c.rows.lock();
            let r = rows
                .iter_mut()
                .find(|r| r.topic == topic && r.partition == partition)
                .expect("row");
            r.leader_node_id = "n3".to_string();
            r.leader_epoch += 10;
        }
    }));
    let answer = tick(&svc, &clock, 300);
    assert!(
        matches!(&answer, LeaderReturnTick::Failed { partial: false, .. }),
        "{answer:?}"
    );
    // The first partition of the unit, moved by the return, is back; the one
    // the other mover took stays where that mover put it.
    let led: Vec<String> = coordinator
        .rows
        .lock()
        .iter()
        .map(|r| format!("{}/{}={}", r.topic, r.partition, r.leader_node_id))
        .collect();
    assert_eq!(
        led.iter().filter(|l| l.ends_with("=n1")).count(),
        0,
        "nothing is left on the node the return aimed at: {led:?}"
    );
}
