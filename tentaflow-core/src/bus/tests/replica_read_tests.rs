//! TB-04 K7: the read-only views (`peek`, `peek_runs`, `group_lag`, the lag
//! sampler) are served by a replica, bounded by its own high watermark, while
//! everything that changes state still answers `NotLeader` naming the leader.
//! The in-process cluster tests are in `tests/bus_replication_three_node.rs`.

use super::*;

const TOPIC: &str = "orders.replica-read";

/// A one-partition topic whose five records were written as ONE batch and
/// whose high watermark stops at 3, as a replica's does while the leader has
/// committed only that far: the watermark lies inside a fetched batch.
fn topic_with_hw_inside_a_batch(svc: &BusService, ctx: &BusCallContext) {
    topic_with_watermarks(svc, ctx, 3, 3);
}

/// The same five records with the high watermark at `hw` and the committed
/// offset (what a replica is never cut below) at `committed`: `acks=leader`
/// lets the first run ahead of the second.
fn topic_with_watermarks(svc: &BusService, ctx: &BusCallContext, hw: u64, committed: u64) {
    one_partition_topic(svc, ctx, TOPIC);
    let part = svc.local_partition(ctx, TOPIC, 0).unwrap();
    part.set_hw_tracking(tentaflow_bus::HwTracking::Manual);
    let records = (0..5).map(|i| record(&format!("r{i}"))).collect();
    // The broker stamps the correlation id itself; a caller's `tf.*` header
    // is stripped.
    let stamped = BusCallContext {
        correlation_id: Some("chain-1".to_string()),
        ..ctx.clone()
    };
    svc.publish(
        &stamped,
        TOPIC,
        PublishBatch {
            partition: Some(0),
            producer: None,
            records,
        },
    )
    .unwrap();
    assert_eq!(part.log_end_offset(), 5);
    assert_eq!(part.set_high_watermark(hw), hw);
    assert_eq!(part.set_committed_offset(committed), committed);
}

fn offsets(result: &PeekResult) -> Vec<u64> {
    result.records.iter().map(|r| r.offset).collect()
}

#[test]
fn a_node_that_holds_no_replica_still_refuses_a_read() {
    let (_tmp, svc) = test_service();
    let ctx = test_ctx("org-1");
    topic_with_hw_inside_a_batch(&svc, &ctx);
    let coord = FakeCoordinator::leader(1);
    coord.set_role(PartitionRole::Unavailable {
        reason: UnavailableReason::NoAssignment,
    });
    svc.set_replication(coord);

    assert!(matches!(
        svc.peek(&ctx, TOPIC, 0, 0, 10, PEEK_MAX_BYTES),
        Err(BusServiceError::NotLeader {
            leader_node_id: None,
            ..
        })
    ));
    assert!(matches!(
        svc.peek_runs(&ctx, TOPIC, 0, &[0..2], 16),
        Err(BusServiceError::NotLeader { .. })
    ));
    assert!(matches!(
        svc.group_lag(&ctx, "g1", TOPIC),
        Err(BusServiceError::NotLeader { .. })
    ));
}

/// Every state change reachable from a read-only screen is refused on a
/// replica with `NotLeader` naming the leader and its epoch, and changes
/// nothing.
#[test]
fn every_mutation_on_a_replica_is_refused_naming_the_leader() {
    let (_tmp, svc) = test_service();
    let ctx = test_ctx("org-1");
    one_partition_topic(&svc, &ctx, TOPIC);
    svc.ensure_dlq_topic(&ctx, TOPIC, &svc.topic_config("org-1", TOPIC).unwrap())
        .unwrap();
    insert_group_row(&svc, "org-1", "g1", TOPIC);
    publish_to(&svc, &ctx, TOPIC, vec![record("a"), record("b")]);
    let dlq_topic = dlq::dlq_topic_name(TOPIC);
    let coord = FakeCoordinator::leader(1);
    coord.set_role(follower_of("node-b", 7));
    svc.set_replication(coord.clone());

    let refused: Vec<(&str, Result<(), BusServiceError>)> = vec![
        ("pause", svc.pause_group(&ctx, "g1", TOPIC)),
        ("resume", svc.resume_group(&ctx, "g1", TOPIC)),
        ("reset", svc.reset_offset(&ctx, "g1", TOPIC, 0, 1)),
        (
            "reset of a group this node never served",
            svc.reset_offset(&ctx, "never-opened-here", TOPIC, 0, 1),
        ),
        ("discard", svc.dlq_discard(&ctx, &dlq_topic, 0, 0)),
        ("retry", svc.dlq_retry(&ctx, &dlq_topic, 0, 0).map(|_| ())),
        (
            "retry all (leader check before the scan)",
            svc.require_partition_leader(&ctx, &dlq_topic, 0),
        ),
    ];
    for (what, outcome) in refused {
        match outcome {
            Err(BusServiceError::NotLeader {
                leader_node_id,
                leader_epoch,
            }) => assert_eq!(
                (leader_node_id.as_deref(), leader_epoch),
                (Some("node-b"), 7),
                "{what}"
            ),
            other => panic!("{what}: expected NotLeader naming node-b, got {other:?}"),
        }
    }
    assert!(!svc.is_group_paused("org-1", "g1", TOPIC).unwrap());
    assert_eq!(
        svc.offsets
            .committed_offset("org-1", "g1", TOPIC, 0)
            .unwrap(),
        0
    );
    assert!(coord.note_offset_commit_calls.lock().is_empty());
    assert!(coord.note_dlq_handled_calls.lock().is_empty());
}

/// Under `acks=leader` the leader's high watermark runs ahead of any
/// majority, and a replica can be cut back to its committed offset, so it
/// shows nothing past that.
#[test]
fn a_replica_read_stops_at_the_committed_offset_when_the_high_watermark_runs_ahead() {
    let (_tmp, svc) = test_service();
    let ctx = test_ctx("org-1");
    topic_with_watermarks(&svc, &ctx, 3, 2);
    let coord = FakeCoordinator::leader(1);
    svc.set_replication(coord.clone());

    let on_leader = svc.peek(&ctx, TOPIC, 0, 0, 100, PEEK_MAX_BYTES).unwrap();
    assert_eq!(offsets(&on_leader), vec![0, 1, 2]);

    coord.set_role(follower_of("node-a", 1));
    let on_replica = svc.peek(&ctx, TOPIC, 0, 0, 100, PEEK_MAX_BYTES).unwrap();
    assert_eq!(offsets(&on_replica), vec![0, 1]);
    assert_eq!(
        on_replica.high_watermark, 2,
        "the page reports its own bound"
    );
    assert_eq!(
        offsets(&svc.peek_runs(&ctx, TOPIC, 0, &[0..5], 16).unwrap()),
        vec![0, 1]
    );
    let filtered = svc
        .peek_filtered(&ctx, TOPIC, 0, 0, 100, PEEK_MAX_BYTES, Some("chain-1"))
        .unwrap();
    assert_eq!(offsets(&filtered), vec![0, 1]);
    assert_eq!(filtered.next_offset, Some(2));
    assert_eq!(svc.read_window(&ctx, TOPIC, 0).unwrap().high_watermark, 2);

    svc.offsets
        .commit("org-1", "g1", TOPIC, 0, 1, now_ms())
        .unwrap();
    let lag = svc.group_lag(&ctx, "g1", TOPIC).unwrap();
    assert_eq!((lag[0].high_watermark, lag[0].lag), (2, 1));
    coord.set_role(PartitionRole::Leader { epoch: 2 });
    let lag = svc.group_lag(&ctx, "g1", TOPIC).unwrap();
    assert_eq!((lag[0].high_watermark, lag[0].lag), (3, 2));
}
