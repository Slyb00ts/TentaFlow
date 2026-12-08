// =============================================================================
// File: bus/bridge/runtime_tests.rs - pumps, supervisor and the engine pieces
// =============================================================================
// Everything here runs against a real `BusService` and the `MockDriver`; no
// network. Waits poll with `eventually` (no fixed sleeps stand in for events).
// =============================================================================

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;

use crate::bus::dlq::dlq_topic_name;
use crate::bus::{BusServiceError, PartitionRole, PublishRecord, RecordFate, RejectMode};

use super::driver::mock::SendScript;
use super::driver::{AckToken, DriverError, InMessage, SendOutcome};
use super::mapping::{HOPS_HEADER, ORIGIN_HEADER};
use super::model::RouteDirection;
use super::pump_out::DeliveredAhead;
use super::status::BridgeState;
use super::test_support::{admin_ctx, eventually, Fixture, Roles, RouteSpec, INSTANCE, ORG};
use super::{pump_in, pump_out};

const WAIT: Duration = Duration::from_secs(10);

fn origin() -> crate::bus::dlq::BridgeDlqOrigin {
    crate::bus::dlq::BridgeDlqOrigin {
        bridge_id: "b-1".to_string(),
        bridge: "mqtt-szpital".to_string(),
        route_id: "r-1".to_string(),
        direction: "in",
        external: "lab/odczyty/#".to_string(),
    }
}

fn header(record: &(u32, u64, String, Vec<(String, String)>), name: &str) -> Option<String> {
    record
        .3
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

fn payloads(sent: &[super::driver::OutMessage]) -> Vec<String> {
    sent.iter()
        .map(|m| String::from_utf8_lossy(&m.payload).into_owned())
        .collect()
}

fn inbound(n: u64, payload: &str) -> InMessage {
    InMessage {
        source: "ext/topic".to_string(),
        src_id: format!("src-{n}"),
        key: None,
        headers: Vec::new(),
        payload: Bytes::from(payload.to_string()),
        correlation_id: None,
        stream: None,
        token: AckToken(n),
    }
}

// ---------------------------------------------------------------------------
// out pump
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn out_pump_sends_in_order_and_commits_what_was_delivered() {
    let fx = Fixture::new(&[("t.out", 1)], vec![RouteSpec::out("t.out")], true);
    fx.publish("t.out", Some(0), &["m0", "m1", "m2", "m3", "m4"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 5).await);
    assert_eq!(payloads(&fx.driver.sent()), ["m0", "m1", "m2", "m3", "m4"]);
    assert!(eventually(WAIT, || fx.committed(0, "t.out", 0) == 5).await);
    let sent = fx.driver.sent();
    assert!(sent.iter().all(|m| !m.msg_id.is_empty()));
    assert!(sent
        .iter()
        .any(|m| m.headers.iter().any(|(k, _)| k == ORIGIN_HEADER)));

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_send_never_moves_the_offset_and_the_batch_is_retried() {
    let fx = Fixture::new(&[("t.retry", 1)], vec![RouteSpec::out("t.retry")], true);
    fx.driver
        .script_send(SendScript::Fail(DriverError::transient(
            "connection_lost",
            "peer reset",
        )));
    fx.publish("t.retry", Some(0), &["a", "b", "c"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 3).await);
    assert_eq!(payloads(&fx.driver.sent()), ["a", "b", "c"]);
    assert!(fx.driver.send_calls() >= 2, "the failed call was repeated");
    assert!(eventually(WAIT, || fx.committed(0, "t.retry", 0) == 3).await);
    assert!(stats.errors.load(Ordering::Relaxed) >= 1);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_contiguous_delivered_prefix_is_committed() {
    let fx = Fixture::new(&[("t.prefix", 1)], vec![RouteSpec::out("t.prefix")], true);
    // The first call takes m0 and m2 but not m1: the offset may move to 1 only.
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Delivered,
        SendOutcome::Transient("busy".to_string()),
        SendOutcome::Delivered,
    ]));
    // The retry takes a while, so the state between the two calls can be seen.
    fx.driver
        .script_send(SendScript::Delay(Duration::from_millis(600)));
    fx.publish("t.prefix", Some(0), &["m0", "m1", "m2"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.send_calls() >= 2).await);
    assert_eq!(
        fx.committed(0, "t.prefix", 0),
        1,
        "only m0 is before the first failure: the offset stands at 1, not 3"
    );
    assert!(eventually(WAIT, || fx.committed(0, "t.prefix", 0) == 3).await);
    // m2 was taken by the first call, behind the m1 that stopped the walk: the
    // retry offers m1 alone, so nothing is sent twice.
    assert_eq!(payloads(&fx.driver.sent()), ["m0", "m2", "m1"]);
    assert_eq!(fx.driver.batch_sizes(), [3, 1]);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_permanent_refusal_ends_in_the_dlq_and_the_walk_goes_on() {
    let fx = Fixture::new(&[("t.poison", 1)], vec![RouteSpec::out("t.poison")], true);
    // max_delivery_attempts is 2 on this topic: the second refusal dead-letters.
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Delivered,
        SendOutcome::Permanent("rejected by the broker".to_string()),
        SendOutcome::Delivered,
    ]));
    // The retry offers the poison record alone: ok2 was taken the first time.
    fx.driver
        .script_send(SendScript::Outcomes(vec![SendOutcome::Permanent(
            "rejected by the broker".to_string(),
        )]));
    fx.publish("t.poison", Some(0), &["ok0", "poison", "ok2"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.poison", 0) == 3).await);
    let dlq = fx.read_all(&dlq_topic_name("t.poison"));
    assert_eq!(dlq.len(), 1, "the poison record is in the DLQ once");
    assert_eq!(dlq[0].2, "poison");
    assert!(dlq[0]
        .3
        .iter()
        .any(|(k, v)| k.contains("reason") && v == "bridge_delivery_failed"));
    assert_eq!(payloads(&fx.driver.sent()), ["ok0", "ok2"]);
    // The counter is bumped right after the commit that the wait above saw.
    assert!(
        eventually(WAIT, || stats.msgs.load(Ordering::Relaxed) == 2).await,
        "ok2 counts once, in the round whose commit passes it: {}",
        stats.msgs.load(Ordering::Relaxed)
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge").as_deref(),
        Some(fx.row.name.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_route").as_deref(),
        Some(fx.routes[0].route_id.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_direction").as_deref(),
        Some("out")
    );
    assert_eq!(stats.rejected.load(Ordering::Relaxed), 1);
    assert_eq!(
        stats.last_error().expect("last error").code,
        "bridge_delivery_failed"
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn records_delivered_behind_a_poison_record_are_not_sent_again_on_every_retry() {
    let fx = Fixture::new(&[("t.ahead", 1)], vec![RouteSpec::out("t.ahead")], true);
    let refused = || SendOutcome::Permanent("rejected by the broker".to_string());
    // Round 1: the poison record is refused, the three behind it are taken.
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Delivered,
        refused(),
        SendOutcome::Delivered,
        SendOutcome::Delivered,
        SendOutcome::Delivered,
    ]));
    // Round 2 offers the poison record alone, and so does the dead-lettering
    // round: nothing behind it is sent again.
    fx.driver.script_send(SendScript::Outcomes(vec![refused()]));
    fx.publish("t.ahead", Some(0), &["ok0", "poison", "ok2", "ok3", "ok4"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.ahead", 0) == 5).await);
    assert_eq!(
        payloads(&fx.driver.sent()),
        ["ok0", "ok2", "ok3", "ok4"],
        "every routable record was sent exactly once"
    );
    assert_eq!(fx.driver.batch_sizes(), [5, 1]);
    assert_eq!(fx.read_all(&dlq_topic_name("t.ahead")).len(), 1);
    assert!(
        eventually(WAIT, || stats.msgs.load(Ordering::Relaxed) == 4).await,
        "a skipped record is counted once, when the commit passes it: {}",
        stats.msgs.load(Ordering::Relaxed)
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(stats.msgs.load(Ordering::Relaxed), 4, "and not again");

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_call_after_a_partial_success_keeps_what_the_broker_took() {
    let fx = Fixture::new(&[("t.keep", 1)], vec![RouteSpec::out("t.keep")], true);
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Transient("busy".to_string()),
        SendOutcome::Delivered,
        SendOutcome::Delivered,
    ]));
    // The whole next call fails (a lost connection), the one after succeeds:
    // the memory of the two taken records survives the reset.
    fx.driver
        .script_send(SendScript::Fail(DriverError::transient("closed", "gone")));
    fx.publish("t.keep", Some(0), &["a", "b", "c"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.keep", 0) == 3).await);
    assert_eq!(payloads(&fx.driver.sent()), ["b", "c", "a"]);
    assert_eq!(fx.driver.batch_sizes(), [3, 1, 1]);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[test]
fn the_delivered_ahead_memory_prunes_by_partition_and_is_capped() {
    let mut ahead = DeliveredAhead::default();
    for offset in 5..10 {
        ahead.insert(0, offset);
        ahead.insert(1, offset);
    }
    ahead.prune_below(0, 8);
    assert!(
        !ahead.contains(0, 7),
        "below the committed offset: forgotten"
    );
    assert!(ahead.contains(0, 8));
    assert!(ahead.contains(1, 5), "another partition is untouched");

    assert_eq!(ahead.enforce_cap(4), 3);
    assert_eq!(ahead.records.len(), 4);
    assert!(
        ahead.contains(0, 8) && ahead.contains(0, 9),
        "the lowest offsets stay, they are reached first"
    );
    ahead.clear();
    assert!(ahead.records.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_that_came_from_this_bridge_is_not_sent_back() {
    let fx = Fixture::new(&[("t.loop", 1)], vec![RouteSpec::out("t.loop")], true);
    let env = fx.pump_env(0, fx.connection());
    let origin = env.identity.origin();
    let records = vec![
        PublishRecord {
            key: None,
            headers: vec![
                (ORIGIN_HEADER.to_string(), Bytes::from(origin)),
                (HOPS_HEADER.to_string(), Bytes::from_static(b"1")),
            ],
            payload: Bytes::from_static(b"echo"),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
            seq: None,
        },
        PublishRecord {
            key: None,
            headers: Vec::new(),
            payload: Bytes::from_static(b"fresh"),
            timestamp_ms: crate::bus::now_ms(),
            schema_id: 0,
            seq: None,
        },
    ];
    super::test_support::sync(|| {
        fx.svc
            .publish(
                &admin_ctx(),
                "t.loop",
                crate::bus::PublishBatch {
                    partition: Some(0),
                    producer: None,
                    records,
                },
            )
            .expect("publish")
    });
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.loop", 0) == 2).await);
    assert_eq!(payloads(&fx.driver.sent()), ["fresh"]);
    assert_eq!(stats.loop_dropped.load(Ordering::Relaxed), 1);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_paused_by_the_administrator_sends_nothing_until_resumed() {
    let fx = Fixture::new(&[("t.pause", 1)], vec![RouteSpec::out("t.pause")], true);
    let env = fx.pump_env(0, fx.connection());
    let group = env.group();
    let ctx = env.ctx.clone();
    // The group exists after the first open; pause it before data arrives.
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));
    assert!(
        eventually(WAIT, || fx.svc.pause_group(&ctx, &group, "t.pause").is_ok()).await,
        "the pump created its group"
    );
    fx.publish("t.pause", Some(0), &["held"]);
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::PausedByAdmin).await);
    assert!(fx.driver.sent().is_empty());

    fx.svc
        .resume_group(&ctx, &group, "t.pause")
        .expect("resume");
    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::Running).await);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn losing_the_lead_stops_the_reading_and_regaining_it_resumes() {
    let fx = Fixture::new(&[("t.lead", 1)], vec![RouteSpec::out("t.lead")], true);
    let roles = fx.roles.clone().expect("roles");
    fx.publish("t.lead", Some(0), &["first"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));
    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);

    roles.set("t.lead", 0, Roles::follower(2));
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::Idle).await);
    // Another node leads: nothing is read or sent from here, however long.
    let calls = fx.driver.send_calls();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fx.driver.send_calls(), calls);

    roles.set("t.lead", 0, PartitionRole::Leader { epoch: 3 });
    fx.publish("t.lead", Some(0), &["second"]);
    assert!(eventually(WAIT, || fx.driver.sent().len() == 2).await);
    assert_eq!(payloads(&fx.driver.sent()), ["first", "second"]);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connection_failures_back_off_and_the_backlog_waits_in_the_topic() {
    let fx = Fixture::new(&[("t.conn", 1)], vec![RouteSpec::out("t.conn")], true);
    fx.factory
        .fail_connects(DriverError::transient("connect", "no route"), 2);
    fx.publish("t.conn", Some(0), &["x"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    assert_eq!(fx.factory.connects(), 3);
    assert!(eventually(WAIT, || fx.committed(0, "t.conn", 0) == 1).await);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_auth_refusals_put_the_bridge_in_access_refused() {
    let fx = Fixture::new(&[("t.auth", 1)], vec![RouteSpec::out("t.auth")], true);
    fx.factory
        .fail_connects(DriverError::auth("bad credentials"), 3);
    fx.publish("t.auth", Some(0), &["x"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || stats.state().0 == BridgeState::AccessRefused).await);
    assert!(stats.last_error().is_some_and(|e| e.code == "auth_refused"));
    // The next try is ten minutes away on the injected clock: nothing is sent
    // and no further connect is made.
    let connects = fx.factory.connects();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fx.factory.connects(), connects);
    assert!(fx.driver.sent().is_empty());

    fx.clock.advance(Duration::from_secs(601));
    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    // Running again, the route no longer reports the refusal it got over.
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::Running).await);
    assert!(stats.last_error().is_none(), "{:?}", stats.last_error());

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_error_is_dropped_when_the_route_connects_again_without_traffic() {
    let fx = Fixture::new(&[("t.login", 1)], vec![RouteSpec::out("t.login")], true);
    fx.factory
        .fail_connects(DriverError::auth("bad credentials"), 3);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || stats.state().0 == BridgeState::AccessRefused).await);
    assert_eq!(stats.last_error().unwrap().code, "auth_refused");

    // The operator fixed the password; nothing is published.
    fx.clock.advance(Duration::from_secs(601));
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::Running).await);
    assert!(eventually(WAIT, || stats.last_error().is_none()).await);
    assert!(fx.driver.sent().is_empty());
    assert_eq!(stats.errors.load(Ordering::Relaxed), 3, "the count stays");

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_route_error_that_persists_never_reads_as_running_without_it() {
    let fx = Fixture::new(&[("t.403", 1)], vec![RouteSpec::out("t.403")], true);
    for _ in 0..40 {
        fx.driver.script_send(SendScript::Fail(
            DriverError::transient("topic_not_authorized", "no write right").for_route(),
        ));
    }
    fx.publish("t.403", Some(0), &["x"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || stats.last_error().is_some()).await);
    // Several fetch, connect and send cycles: the pump sets `Running` after
    // every fetch, and the error must stay through all of them.
    let first_call = fx.driver.send_calls();
    let mut polls = 0;
    while fx.driver.send_calls() < first_call + 8 && polls < 4000 {
        let error = stats.last_error();
        assert_eq!(
            error.as_ref().map(|e| e.code.as_str()),
            Some("topic_not_authorized"),
            "state {:?}",
            stats.state()
        );
        polls += 1;
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
    assert!(fx.driver.send_calls() >= first_call + 8, "cycles ran");
    assert!(fx.driver.sent().is_empty());

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_route_error_is_dropped_by_the_next_delivered_send() {
    let fx = Fixture::new(&[("t.fix", 1)], vec![RouteSpec::out("t.fix")], true);
    fx.driver.script_send(SendScript::Fail(
        DriverError::transient("topic_not_authorized", "no write right").for_route(),
    ));
    fx.publish("t.fix", Some(0), &["x"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    assert!(eventually(WAIT, || stats.last_error().is_none()).await);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 1, "the count stays");

    cancel.cancel();
    task.await.expect("pump ends");
}

// ---------------------------------------------------------------------------
// in pump
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_writes_then_acknowledges_in_order() {
    let fx = Fixture::new(&[("t.in", 1)], vec![RouteSpec::inbound("t.in")], true);
    fx.driver
        .push_inbound(vec![inbound(1, "e1"), inbound(2, "e2"), inbound(3, "e3")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.acked().len() == 3).await);
    let stored = fx.read_all("t.in");
    assert_eq!(
        stored.iter().map(|r| r.2.as_str()).collect::<Vec<_>>(),
        ["e1", "e2", "e3"]
    );
    // Every stored record names the bridge's key and the bridge as origin.
    assert!(stored[0]
        .3
        .iter()
        .any(|(k, v)| k == "tf.origin" && v == "bridge"));
    assert!(stored[0]
        .3
        .iter()
        .any(|(k, v)| k == "tf.actor" && v == fx.key_uid()));
    assert!(stored[0]
        .3
        .iter()
        .any(|(k, v)| k == "tf.actor_kind" && v == "api_key"));

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_reads_nothing_while_another_node_leads_partition_zero() {
    let fx = Fixture::new(&[("t.in2", 2)], vec![RouteSpec::inbound("t.in2")], true);
    let roles = fx.roles.clone().expect("roles");
    roles.set("t.in2", 0, Roles::follower(2));
    fx.driver.push_inbound(vec![inbound(1, "e1")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fx.driver.receive_calls(), 0);
    assert!(fx.driver.acked().is_empty());

    roles.set("t.in2", 0, PartitionRole::Leader { epoch: 3 });
    assert!(eventually(WAIT, || fx.driver.acked().len() == 1).await);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_does_not_acknowledge_when_the_lead_is_lost_during_the_batch() {
    let fx = Fixture::new(&[("t.in3", 1)], vec![RouteSpec::inbound("t.in3")], true);
    let roles = fx.roles.clone().expect("roles");
    // The node leads when the batch is taken and when it starts to be written;
    // the lead goes while the write is waiting for its acknowledgement, so the
    // check right before the ack is the one that has to catch it.
    let hook_roles = roles.clone();
    roles.once_during_write(move || hook_roles.set("t.in3", 0, Roles::follower(2)));
    fx.driver.push_inbound(vec![inbound(1, "e1")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.released() >= 1).await);
    assert!(fx.driver.acked().is_empty(), "no ack from a lost lead");
    assert!(fx.driver.rejected().is_empty());
    // Written, not acknowledged: the source redelivers it to the new leader.
    assert_eq!(fx.read_all("t.in3").len(), 1);
    assert!(
        !fx.driver.closed(),
        "only the route is released, not the connection"
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lead_regained_under_another_epoch_during_the_batch_is_not_acknowledged_either() {
    let fx = Fixture::new(&[("t.in3e", 1)], vec![RouteSpec::inbound("t.in3e")], true);
    let roles = fx.roles.clone().expect("roles");
    // Still the leader at the check, but of a newer epoch: another leadership.
    let hook_roles = roles.clone();
    roles
        .once_during_write(move || hook_roles.set("t.in3e", 0, PartitionRole::Leader { epoch: 9 }));
    fx.driver.push_inbound(vec![inbound(1, "e1")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.released() >= 1).await);
    assert!(fx.driver.acked().is_empty());

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_publish_failure_is_retried_in_order_and_nothing_is_acknowledged_past_it() {
    let fx = Fixture::new(&[("t.b1", 1)], vec![RouteSpec::inbound("t.b1")], true);
    let roles = fx.roles.clone().expect("roles");
    roles.fail_writes(true);
    let env = fx.pump_env(0, fx.connection());
    // m1 cannot be written now; the echo and m3 come after it.
    let mut echo = inbound(2, "echo");
    echo.headers = vec![
        (
            ORIGIN_HEADER.to_string(),
            Bytes::from(env.identity.origin()),
        ),
        (HOPS_HEADER.to_string(), Bytes::from_static(b"1")),
    ];
    fx.driver
        .push_inbound(vec![inbound(1, "m1"), echo, inbound(3, "m3")]);
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || stats.errors.load(Ordering::Relaxed) >= 2).await);
    assert!(
        fx.driver.acked().is_empty(),
        "the loop-dropped echo behind m1 is not acknowledged ahead of it"
    );
    // The retry is visible in the status: not "running".
    assert_eq!(stats.state().0, BridgeState::Reconnecting);
    assert!(stats.detail().is_some_and(|d| d.contains("retrying")));
    assert!(fx.read_all("t.b1").is_empty(), "m3 was not written past m1");

    // A newer message waits at the source: it is not taken while m1.. are open.
    fx.driver.push_inbound(vec![inbound(4, "m4")]);
    let calls = fx.driver.receive_calls();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fx.driver.receive_calls(), calls);

    roles.fail_writes(false);
    assert!(eventually(WAIT, || fx.driver.acked().len() == 4).await);
    assert_eq!(
        fx.driver.acked(),
        vec![AckToken(1), AckToken(2), AckToken(3), AckToken(4)]
    );
    let stored: Vec<String> = fx.read_all("t.b1").into_iter().map(|r| r.2).collect();
    assert_eq!(
        stored,
        ["m1", "m3", "m4"],
        "nothing lost, nothing out of order"
    );
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::Running).await);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_quarantine_stops_the_walk_like_any_other_failure() {
    let fx = Fixture::new(&[("t.b1q", 1)], vec![RouteSpec::inbound("t.b1q")], true);
    let roles = fx.roles.clone().expect("roles");
    write_rule(&fx, "t.b1q");
    // The first message is refused by the field policy and must go to the DLQ;
    // the DLQ cannot be written now. The good one after it must wait.
    let dlq = dlq_topic_name("t.b1q");
    roles.set(&dlq, 0, Roles::follower(2));
    fx.driver.push_inbound(vec![
        inbound(1, r#"{"id":1,"extra":true}"#),
        inbound(2, r#"{"id":2}"#),
    ]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || stats.errors.load(Ordering::Relaxed) >= 1).await);
    assert!(fx.driver.acked().is_empty() && fx.driver.rejected().is_empty());
    assert!(
        fx.read_all("t.b1q").is_empty(),
        "the message behind the unquarantined one is not written ahead of it"
    );

    roles.set(&dlq, 0, PartitionRole::Leader { epoch: 3 });
    assert!(
        eventually(WAIT, || {
            fx.driver.rejected().len() + fx.driver.acked().len() == 2
        })
        .await
    );
    assert_eq!(fx.driver.rejected(), vec![AckToken(1)]);
    assert_eq!(fx.driver.acked(), vec![AckToken(2)]);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_leaves_a_message_unacknowledged_when_the_acknowledgement_fails() {
    let fx = Fixture::new(&[("t.in4", 1)], vec![RouteSpec::inbound("t.in4")], true);
    fx.driver
        .fail_next_ack(DriverError::transient("ack", "connection closed"));
    fx.driver.push_inbound(vec![inbound(1, "e1")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || stats.errors.load(Ordering::Relaxed) >= 1).await);
    // Written, not acknowledged: the source would redeliver (a duplicate).
    assert_eq!(fx.read_all("t.in4").len(), 1);
    assert!(fx.driver.acked().is_empty());

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_drops_a_message_that_this_bridge_sent_out() {
    let fx = Fixture::new(&[("t.in5", 1)], vec![RouteSpec::inbound("t.in5")], true);
    let env = fx.pump_env(0, fx.connection());
    let mut echo = inbound(1, "echo");
    echo.headers = vec![
        (
            ORIGIN_HEADER.to_string(),
            Bytes::from(env.identity.origin()),
        ),
        (HOPS_HEADER.to_string(), Bytes::from_static(b"1")),
    ];
    fx.driver.push_inbound(vec![echo, inbound(2, "real")]);
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.acked().len() == 2).await);
    let stored = fx.read_all("t.in5");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].2, "real");
    assert_eq!(stats.loop_dropped.load(Ordering::Relaxed), 1);

    cancel.cancel();
    task.await.expect("pump ends");
}

fn streamed(n: u64, producer: &str, epoch: u32, seq: u64) -> InMessage {
    InMessage {
        stream: Some(super::driver::StreamSeq {
            producer_id: producer.into(),
            epoch,
            seq,
        }),
        ..inbound(n, &format!("{producer}#{seq}"))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_writes_each_message_of_a_replayed_stream_once_and_drops_a_fenced_epoch() {
    let fx = Fixture::new(&[("t.in7", 1)], vec![RouteSpec::inbound("t.in7")], true);
    let mut token = 0;
    let mut run = |producer: &str, epoch: u32, seqs: std::ops::Range<u64>| -> Vec<InMessage> {
        seqs.map(|seq| {
            token += 1;
            streamed(token, producer, epoch, seq)
        })
        .collect()
    };
    // Two partitions of the source arrive interleaved in runs, then the pump
    // restarts from a position behind what it wrote: it gets the tail again.
    let mut first = run("p0", 1, 0..3);
    first.extend(run("p1", 1, 0..3));
    first.extend(run("p0", 1, 3..6));
    let mut replay = run("p0", 1, 2..8);
    replay.extend(run("p1", 1, 1..4));
    // A position that was moved: epoch 2 starts over, and what is still in
    // flight of epoch 1 is stale.
    let mut moved = run("p0", 2, 0..2);
    moved.extend(run("p0", 1, 8..10));
    let total = (first.len() + replay.len() + moved.len()) as u64;
    fx.driver.push_inbound(first);
    fx.driver.push_inbound(replay);
    fx.driver.push_inbound(moved);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.acked().len() as u64 == total).await);
    let mut stored: Vec<String> = fx.read_all("t.in7").into_iter().map(|r| r.2).collect();
    stored.sort();
    let mut expected: Vec<String> = (0..8)
        .map(|n| format!("p0#{n}"))
        .chain((0..4).map(|n| format!("p1#{n}")))
        .chain((0..2).map(|n| format!("p0#{n}")))
        .collect();
    expected.sort();
    assert_eq!(
        stored, expected,
        "each message once, the rewind written again"
    );
    assert_eq!(stats.fenced.load(Ordering::Relaxed), 2);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 0);
    assert!(fx.driver.rejected().is_empty());

    cancel.cancel();
    task.await.expect("pump ends");
}

/// The topic says a stream is at a newer epoch, the cursor of the route says
/// it is not: nothing is acknowledged for the stale messages and the route
/// shows `epoch_regressed` instead of dropping them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_keeps_the_messages_of_an_epoch_the_cursor_does_not_know_and_reports_it() {
    let fx = Fixture::new(&[("t.in8", 1)], vec![RouteSpec::inbound("t.in8")], true);
    fx.driver.set_epoch_moved(false);
    fx.driver.push_inbound(vec![streamed(1, "p0", 2, 0)]);
    fx.driver.push_inbound(vec![streamed(2, "p0", 1, 5)]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || {
            stats
                .last_error()
                .is_some_and(|e| e.code == "epoch_regressed")
        })
        .await
    );
    assert_eq!(fx.driver.acked(), vec![AckToken(1)]);
    assert_eq!(
        fx.read_all("t.in8").len(),
        1,
        "the stale message was not written"
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_pump_quarantines_a_message_the_field_policy_refuses_and_keeps_the_rest() {
    let fx = Fixture::new(&[("t.in6", 1)], vec![RouteSpec::inbound("t.in6")], true);
    crate::bus::field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "t.in6",
        "api_key",
        fx.key_uid(),
        crate::bus::field_policies::Direction::Write,
        &BTreeSet::from(["id".to_string()]),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        crate::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("write rule");
    fx.driver.push_inbound(vec![
        inbound(1, r#"{"id":1}"#),
        inbound(2, r#"{"id":2,"secret":"x"}"#),
        inbound(3, r#"{"id":3}"#),
    ]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || {
            fx.driver.acked().len() + fx.driver.rejected().len() == 3
        })
        .await
    );
    assert_eq!(fx.driver.rejected(), vec![AckToken(2)]);
    assert_eq!(fx.driver.acked(), vec![AckToken(1), AckToken(3)]);
    // The route says it refused one: counted, and the last error names it.
    assert_eq!(stats.rejected.load(Ordering::Relaxed), 1);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 0);
    let last = stats.last_error().expect("a rejection is the last error");
    assert_eq!(last.code, "bridge_rejected");
    let stored = fx.read_all("t.in6");
    assert_eq!(
        stored.iter().map(|r| r.2.as_str()).collect::<Vec<_>>(),
        [r#"{"id":1}"#, r#"{"id":3}"#]
    );
    let dlq = fx.read_all(&dlq_topic_name("t.in6"));
    assert_eq!(dlq.len(), 1);
    assert!(dlq[0]
        .3
        .iter()
        .any(|(k, v)| k.contains("reason") && v == "bridge_rejected"));
    // From outside, from this bridge and route, and why.
    assert_eq!(
        header(&dlq[0], "dlq.bridge_reason").as_deref(),
        Some("field_policy")
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge").as_deref(),
        Some(fx.row.name.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_id").as_deref(),
        Some(fx.row.bridge_id.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_route").as_deref(),
        Some(fx.routes[0].route_id.as_str())
    );
    assert_eq!(
        header(&dlq[0], "dlq.bridge_direction").as_deref(),
        Some("in")
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

/// A message larger than the route's limit never reaches the topic and is
/// never copied whole into the dead letters (which inherit the topic's limit,
/// so a copy with the payload would fail and stop the walk for ever).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_oversize_message_is_dead_lettered_without_its_payload_and_the_walk_goes_on() {
    let fx = Fixture::new(&[("t.big", 1)], vec![RouteSpec::inbound("t.big")], true);
    fx.driver.push_inbound(vec![
        inbound(1, "small-1"),
        inbound(2, &"x".repeat(100)),
        inbound(3, "small-3"),
    ]);
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_msg_bytes = 10;
    let (cancel, stats) = (env.cancel.clone(), env.stats.clone());
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || {
            fx.driver.acked().len() + fx.driver.rejected().len() == 3
        })
        .await
    );
    assert_eq!(fx.driver.acked(), vec![AckToken(1), AckToken(3)]);
    assert_eq!(fx.driver.rejected(), vec![AckToken(2)]);
    let stored = fx.read_all("t.big");
    assert_eq!(
        stored.iter().map(|r| r.2.as_str()).collect::<Vec<_>>(),
        ["small-1", "small-3"]
    );
    let dlq = fx.read_all(&dlq_topic_name("t.big"));
    assert_eq!(dlq.len(), 1);
    assert_eq!(dlq[0].2, "", "the dead letter carries no payload");
    assert!(dlq[0]
        .3
        .iter()
        .any(|(k, v)| k.contains("error_message") && v.contains("payload_too_large")));
    assert!(dlq[0]
        .3
        .iter()
        .any(|(k, v)| k.ends_with("payload_size") && v == "100"));
    assert_eq!(stats.rejected.load(Ordering::Relaxed), 1);
    assert_eq!(
        stats.last_error().map(|e| e.code).as_deref(),
        Some("payload_too_large")
    );

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_above_the_topics_limit_is_dead_lettered_too_whatever_the_routes_limit() {
    let fx = Fixture::new(&[("t.big2", 1)], vec![RouteSpec::inbound("t.big2")], true);
    let topic_max = fx
        .svc
        .topic_max_inline_bytes(ORG, "t.big2")
        .expect("topic limit");
    fx.driver.push_inbound(vec![
        inbound(1, &"y".repeat(topic_max + 1)),
        inbound(2, "after"),
    ]);
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_msg_bytes = topic_max * 4;
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(
        eventually(WAIT, || {
            fx.driver.acked().len() + fx.driver.rejected().len() == 2
        })
        .await
    );
    assert_eq!(fx.driver.rejected(), vec![AckToken(1)]);
    assert_eq!(fx.driver.acked(), vec![AckToken(2)]);
    let dlq = fx.read_all(&dlq_topic_name("t.big2"));
    assert_eq!(dlq.len(), 1);
    assert!(dlq[0].2.is_empty());
    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_drop_mode_an_oversize_message_is_acknowledged_and_counted_as_a_drop() {
    let fx = Fixture::new(
        &[("t.big3", 1)],
        vec![RouteSpec::inbound("t.big3").on_reject(serde_json::json!("drop"))],
        true,
    );
    fx.driver
        .push_inbound(vec![inbound(1, &"z".repeat(50)), inbound(2, "ok")]);
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_msg_bytes = 10;
    let (cancel, stats) = (env.cancel.clone(), env.stats.clone());
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.acked().len() == 2).await);
    assert!(fx.driver.rejected().is_empty());
    assert!(fx.read_all(&dlq_topic_name("t.big3")).is_empty());
    assert_eq!(stats.dropped.load(Ordering::Relaxed), 1);
    assert_eq!(
        stats.last_error().map(|e| e.code).as_deref(),
        Some("payload_too_large")
    );
    cancel.cancel();
    task.await.expect("pump ends");
}

/// A transport failure of an in route reaches the shared connection (which
/// resolves its addresses anew); a failure of the route's own subscription
/// leaves it alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transport_error_of_an_in_route_reconnects_but_a_subscription_error_does_not() {
    let fx = Fixture::new(&[("t.scope", 1)], vec![RouteSpec::inbound("t.scope")], true);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    fx.driver
        .fail_next_receive(DriverError::transient("network", "the connection failed"));
    let task = tokio::spawn(pump_in::run(env));
    assert!(eventually(WAIT, || fx.factory.connects() >= 2).await);

    let connects = fx.factory.connects();
    let calls = fx.driver.receive_calls();
    fx.driver
        .fail_next_receive(DriverError::config("subscribe_refused", "refused").for_route());
    assert!(eventually(WAIT, || fx.driver.receive_calls() >= calls + 3).await);
    assert_eq!(
        fx.factory.connects(),
        connects,
        "no reconnect for a route fault"
    );
    cancel.cancel();
    task.await.expect("pump ends");
}

/// A source that connects in the background (MQTT) answers an empty batch
/// while its client is still connecting. That says nothing about a refusal
/// the route had before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_empty_receive_from_a_route_that_is_not_established_keeps_the_error() {
    let fx = Fixture::new(&[("t.flick", 1)], vec![RouteSpec::inbound("t.flick")], true);
    fx.driver.set_route_ready(false);
    for _ in 0..12 {
        fx.driver
            .fail_next_receive(DriverError::transient("network", "the login was refused"));
        fx.driver.empty_next_receive();
    }
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || stats.last_error().is_some()).await);
    let mut polls = 0;
    while fx.driver.receive_calls() < 30 && polls < 6000 {
        assert_eq!(
            stats.last_error().map(|e| e.code),
            Some("network".to_string()),
            "state {:?}",
            stats.state()
        );
        polls += 1;
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
    assert!(fx.driver.receive_calls() >= 30, "cycles ran");

    // Connected and subscribed at last: the same idle route lets go of it.
    fx.driver.set_route_ready(true);
    assert!(eventually(WAIT, || stats.last_error().is_none()).await);
    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_established_idle_in_route_drops_a_stale_connection_error() {
    let fx = Fixture::new(&[("t.idle", 1)], vec![RouteSpec::inbound("t.idle")], true);
    fx.driver
        .fail_next_receive(DriverError::transient("network", "the connection failed"));
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));

    assert!(eventually(WAIT, || fx.driver.receive_calls() >= 3).await);
    assert!(eventually(WAIT, || stats.last_error().is_none()).await);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 1, "the count stays");
    cancel.cancel();
    task.await.expect("pump ends");
}

// ---------------------------------------------------------------------------
// supervisor
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_supervisor_runs_an_out_pump_and_an_in_pump_after_a_stable_role() {
    let fx = Fixture::new(
        &[("t.sup.out", 1), ("t.sup.in", 1)],
        vec![RouteSpec::out("t.sup.out"), RouteSpec::inbound("t.sup.in")],
        true,
    );
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let running = sup.running_pumps();
    assert_eq!(running.len(), 1, "the in pump waits for a stable role");
    assert_eq!(running[0].1, RouteDirection::Out);

    tokio::time::sleep(Duration::from_millis(120)).await;
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 2);

    // The role of partition 0 goes: the in pump is stopped.
    fx.roles
        .as_ref()
        .expect("roles")
        .set("t.sup.in", 0, Roles::follower(2));
    sup.reconcile_once().await;
    assert!(eventually(WAIT, || sup.running_pumps().len() == 1).await);

    sup.close(Duration::from_secs(2)).await;
    assert!(sup.running_pumps().is_empty());
    assert!(fx.driver.closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disabled_key_stops_the_pumps_and_shows_its_own_state() {
    let fx = Fixture::new(&[("t.key", 1)], vec![RouteSpec::out("t.key")], true);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 1);

    crate::db::repository::set_api_key_active(&fx.db, fx.key_uid(), false).expect("disable key");
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    let snapshots = sup.snapshots();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].1.state, BridgeState::KeyDisabled);

    // Nothing is sent while the key is off, however much is waiting.
    fx.publish("t.key", Some(0), &["x"]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(fx.driver.sent().is_empty());

    crate::db::repository::set_api_key_active(&fx.db, fx.key_uid(), true).expect("enable key");
    sup.reconcile_once().await;
    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bridge_of_another_environment_never_pumps() {
    let fx = Fixture::new(&[("t.env", 1)], vec![RouteSpec::out("t.env")], true);
    let other =
        if fx.svc.node_environment() == tentaflow_protocol::environment::NodeEnvironment::Prod {
            "dev"
        } else {
            "prod"
        };
    {
        let conn = fx.db.write().expect("db");
        conn.execute("UPDATE bus_bridges SET environment = ?1", [other])
            .expect("set environment");
    }
    fx.publish("t.env", Some(0), &["x"]);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    assert_eq!(sup.snapshots()[0].1.state, BridgeState::EnvironmentMismatch);
    assert!(fx.driver.sent().is_empty());
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disabled_bridge_runs_nothing_and_a_driverless_build_says_so() {
    let fx = Fixture::new(&[("t.dis", 1)], vec![RouteSpec::out("t.dis")], true);
    {
        let conn = fx.db.write().expect("db");
        conn.execute("UPDATE bus_bridges SET enabled = 0", [])
            .expect("disable");
    }
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    assert_eq!(sup.snapshots()[0].1.state, BridgeState::BridgeDisabled);
    sup.close(Duration::from_secs(1)).await;

    // The default factory has no protocol: the pump runs and reports it.
    let sup = super::supervisor::BridgeSupervisor::new(
        fx.svc.clone(),
        std::sync::Arc::new(super::driver::UnavailableDriverFactory),
        None,
        fx.clock.clone(),
        super::test_support::fast_supervisor_config(),
    );
    {
        let conn = fx.db.write().expect("db");
        conn.execute("UPDATE bus_bridges SET enabled = 1", [])
            .expect("enable");
    }
    sup.reconcile_once().await;
    assert!(
        eventually(WAIT, || {
            sup.snapshots()
                .first()
                .is_some_and(|(_, s)| s.state == BridgeState::DriverUnavailable)
        })
        .await
    );
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_status_reaches_the_internal_topic_with_one_record_per_bridge_and_node() {
    let fx = Fixture::new(&[("t.stat", 1)], vec![RouteSpec::out("t.stat")], true);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    // The first call creates the topic; a leader opens writes on it.
    sup.publish_status_once().await;
    fx.svc
        .local_partition(
            &super::test_support::system_ctx(),
            crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME,
            0,
        )
        .expect("status partition")
        .open_leader_writes();
    sup.publish_status_once().await;
    sup.publish_status_once().await;

    let rows = fx.read_all(crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME);
    assert_eq!(rows.len(), 2);
    let snapshot: serde_json::Value = serde_json::from_str(&rows[1].2).expect("json");
    assert_eq!(snapshot["bridge_id"], fx.row.bridge_id.as_str());
    assert_eq!(snapshot["node_id"], "node-test");
    assert_eq!(snapshot["routes"].as_array().map(Vec::len), Some(1));
    sup.close(Duration::from_secs(1)).await;
}

// ---------------------------------------------------------------------------
// engine pieces
// ---------------------------------------------------------------------------

#[test]
fn the_partition_role_helpers_follow_the_coordinator() {
    let fx = Fixture::new(&[("t.role", 3)], vec![RouteSpec::out("t.role")], true);
    let roles = fx.roles.clone().expect("roles");
    assert_eq!(fx.svc.led_partitions(ORG, "t.role").unwrap(), vec![0, 1, 2]);
    roles.set("t.role", 1, Roles::follower(4));
    assert_eq!(fx.svc.led_partitions(ORG, "t.role").unwrap(), vec![0, 2]);
    assert!(fx.svc.is_partition_leader(ORG, "t.role", 0));
    assert!(!fx.svc.is_partition_leader(ORG, "t.role", 1));
    assert!(matches!(
        fx.svc.led_partitions(ORG, "t.nope"),
        Err(BusServiceError::TopicNotFound { .. })
    ));
}

#[test]
fn stable_leadership_needs_the_same_epoch_for_the_whole_interval() {
    let fx = Fixture::new(&[("t.stable", 1)], vec![RouteSpec::out("t.stable")], true);
    let roles = fx.roles.clone().expect("roles");
    let min = Duration::from_millis(80);
    assert!(!fx.svc.leadership_stable(ORG, "t.stable", 0, min));
    std::thread::sleep(Duration::from_millis(100));
    assert!(fx.svc.leadership_stable(ORG, "t.stable", 0, min));
    // A new epoch restarts the clock, a lost role is never stable.
    roles.set("t.stable", 0, PartitionRole::Leader { epoch: 9 });
    assert!(!fx.svc.leadership_stable(ORG, "t.stable", 0, min));
    std::thread::sleep(Duration::from_millis(100));
    assert!(fx.svc.leadership_stable(ORG, "t.stable", 0, min));
    roles.set("t.stable", 0, Roles::follower(10));
    assert!(!fx.svc.leadership_stable(ORG, "t.stable", 0, min));
}

#[test]
fn a_topic_a_bridge_route_targets_cannot_be_deleted() {
    let fx = Fixture::new(
        &[("t.keep", 1), ("t.free", 1)],
        vec![RouteSpec::out("t.keep")],
        false,
    );
    match fx.svc.delete_topic(&admin_ctx(), "t.keep") {
        Err(BusServiceError::TopicUsedByBridge { topic, bridge }) => {
            assert_eq!(topic, "t.keep");
            assert_eq!(bridge, "test-bridge");
        }
        other => panic!("expected TopicUsedByBridge, got {other:?}"),
    }
    assert!(
        fx.svc.topic_config(ORG, "t.keep").is_ok(),
        "topic still there"
    );
    fx.svc
        .delete_topic(&admin_ctx(), "t.free")
        .expect("an unrelated topic can go");

    super::store::delete_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("delete bridge");
    fx.svc
        .delete_topic(&admin_ctx(), "t.keep")
        .expect("allowed once the route is gone");
}

fn set_secret(fx: &Fixture, value: &str) {
    let cipher = crate::crypto::SettingsCipher::new(&[7u8; 32]);
    super::store::secret_set(
        &fx.db,
        &cipher,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        SECRET_NAME,
        super::model::BridgeSecret::new(value.to_string()),
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("secret");
}

fn count(fx: &Fixture, sql: &str) -> i64 {
    fx.db
        .read()
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn local_count(fx: &Fixture, sql: &str) -> i64 {
    fx.svc
        .local_db()
        .read()
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

#[test]
fn purging_an_org_removes_the_bridge_its_key_rules_secrets_groups_and_history() {
    let _registry = super::test_support::registry_guard();
    let fx = Fixture::new(&[("t.purge", 1)], vec![RouteSpec::out("t.purge")], false);
    set_secret(&fx, "s3cret-value");
    write_rule(&fx, "t.purge");
    // The route's consumer group exists (its first open creates it) ...
    fx.committed(0, "t.purge", 0);
    let group = super::pump::out_group(fx.key_uid(), &fx.routes[0].route_id);
    assert_eq!(
        local_count(
            &fx,
            &format!("SELECT COUNT(*) FROM bus_groups WHERE group_id = '{group}'")
        ),
        1
    );
    // ... and this node has history of the bridge.
    super::status::write_state(
        fx.svc.local_db(),
        &fx.row.bridge_id,
        &fx.routes[0].route_id,
        Some(1),
        None,
    )
    .expect("history");
    let rules = format!(
        "SELECT COUNT(*) FROM bus_field_policies WHERE subject_id = '{}'",
        fx.key_uid()
    );
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridges"), 1);
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridge_secrets"), 1);
    assert_eq!(count(&fx, &rules), 1);

    let report = fx.svc.purge_org(ORG).expect("purge");
    assert_eq!(report.bridges_deleted, 1);
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridges"), 0);
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridge_secrets"), 0);
    assert_eq!(count(&fx, &rules), 0, "the key's own rules go with it");
    assert_eq!(
        count(
            &fx,
            &format!(
                "SELECT COUNT(*) FROM api_keys WHERE uid = '{}'",
                fx.key_uid()
            )
        ),
        0,
        "the bridge's key goes with it"
    );
    assert_eq!(
        local_count(
            &fx,
            &format!("SELECT COUNT(*) FROM bus_groups WHERE group_id = '{group}'")
        ),
        0,
        "the route's group goes with the org's groups"
    );
    assert_eq!(
        local_count(&fx, "SELECT COUNT(*) FROM bus_bridge_state"),
        0,
        "this node's history of the bridge goes too"
    );
}

#[test]
fn a_bridge_that_cannot_be_deleted_stops_the_purge_before_anything_else_is_touched() {
    let _registry = super::test_support::registry_guard();
    let fx = Fixture::new(&[("t.purge2", 1)], vec![RouteSpec::out("t.purge2")], false);
    set_secret(&fx, "s3cret-value");
    {
        let conn = fx.db.write().unwrap();
        conn.execute_batch("ALTER TABLE bus_bridge_secrets RENAME TO bus_bridge_secrets_off")
            .unwrap();
    }
    assert!(fx.svc.purge_org(ORG).is_err());
    // The bridges come BEFORE the org's data: an error leaves the org's topic
    // and the bridge in place, and the purge can be run again.
    assert!(fx.svc.topic_config(ORG, "t.purge2").is_ok());
    assert_eq!(count(&fx, "SELECT COUNT(*) FROM bus_bridges"), 1);
    {
        let conn = fx.db.write().unwrap();
        conn.execute_batch("ALTER TABLE bus_bridge_secrets_off RENAME TO bus_bridge_secrets")
            .unwrap();
    }
    let report = fx.svc.purge_org(ORG).expect("purge after the repair");
    assert_eq!(report.bridges_deleted, 1);
    assert!(fx.svc.topic_config(ORG, "t.purge2").is_err());
}

const SECRET_NAME: &str = "password";

fn plain(payload: &str) -> PublishRecord {
    PublishRecord {
        key: None,
        headers: Vec::new(),
        payload: Bytes::from(payload.to_string()),
        timestamp_ms: crate::bus::now_ms(),
        schema_id: 0,
        seq: None,
    }
}

fn write_rule(fx: &Fixture, topic: &str) {
    crate::bus::field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        topic,
        "api_key",
        fx.key_uid(),
        crate::bus::field_policies::Direction::Write,
        &BTreeSet::from(["id".to_string()]),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        crate::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("write rule");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clean_batch_is_one_publish_and_every_record_is_accepted() {
    let fx = Fixture::new(&[("t.q1", 1)], vec![RouteSpec::inbound("t.q1")], true);
    write_rule(&fx, "t.q1");
    let fates = fx
        .svc
        .publish_each_quarantining(
            &fx.bridge_ctx(),
            "t.q1",
            vec![plain(r#"{"id":1}"#), plain(r#"{"id":2}"#)],
            None,
            RejectMode::Quarantine,
            &origin(),
        )
        .await
        .fates;
    assert!(fates.iter().all(|f| matches!(f, RecordFate::Accepted)));
    assert_eq!(fx.read_all("t.q1").len(), 2);
    assert_eq!(
        fx.roles.as_ref().expect("roles").writes(),
        1,
        "two clean records are ONE write, not one each"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_violation_mid_batch_is_quarantined_and_the_others_keep_their_order() {
    let fx = Fixture::new(&[("t.q2", 1)], vec![RouteSpec::inbound("t.q2")], true);
    write_rule(&fx, "t.q2");
    let fates = fx
        .svc
        .publish_each_quarantining(
            &fx.bridge_ctx(),
            "t.q2",
            vec![
                plain(r#"{"id":1}"#),
                plain(r#"{"id":2,"extra":true}"#),
                plain(r#"{"id":3}"#),
            ],
            None,
            RejectMode::Quarantine,
            &origin(),
        )
        .await
        .fates;
    assert!(matches!(fates[0], RecordFate::Accepted));
    assert!(matches!(fates[1], RecordFate::Quarantined), "{fates:?}");
    assert!(matches!(fates[2], RecordFate::Accepted));
    let stored: Vec<String> = fx.read_all("t.q2").into_iter().map(|r| r.2).collect();
    assert_eq!(stored, [r#"{"id":1}"#, r#"{"id":3}"#]);
    let dead = fx.read_all(&dlq_topic_name("t.q2"));
    assert_eq!(dead.len(), 1);
    assert_eq!(
        header(&dead[0], "dlq.reason").as_deref(),
        Some("bridge_rejected")
    );
    assert_eq!(
        header(&dead[0], "dlq.bridge_reason").as_deref(),
        Some("field_policy")
    );
    assert_eq!(
        header(&dead[0], "dlq.bridge").as_deref(),
        Some("mqtt-szpital")
    );
    assert_eq!(header(&dead[0], "dlq.bridge_route").as_deref(), Some("r-1"));
    assert_eq!(
        header(&dead[0], "dlq.bridge_direction").as_deref(),
        Some("in")
    );
}

fn numbered(payload: &str, seq: u64) -> PublishRecord {
    PublishRecord {
        seq: Some(seq),
        ..plain(payload)
    }
}

async fn run_stream(
    fx: &Fixture,
    topic: &str,
    records: Vec<PublishRecord>,
) -> crate::bus::BridgeWrite {
    fx.svc
        .publish_each_quarantining(
            &fx.bridge_ctx(),
            topic,
            records,
            Some(stream_identity()),
            RejectMode::Quarantine,
            &origin(),
        )
        .await
}

fn stream_identity() -> crate::bus::producer::ProducerIdentity {
    crate::bus::producer::ProducerIdentity {
        producer_id: "br:r-1:00ff:0".to_string(),
        epoch: 1,
        base_seq: 10,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replay_through_the_per_record_walk_writes_only_the_records_after_the_mark() {
    let fx = Fixture::new(&[("t.q5", 1)], vec![RouteSpec::inbound("t.q5")], true);
    write_rule(&fx, "t.q5");
    // A violation mid-run sends the walk to one publish per record.
    let first = run_stream(
        &fx,
        "t.q5",
        vec![
            numbered(r#"{"id":10}"#, 10),
            numbered(r#"{"id":11,"extra":true}"#, 11),
            numbered(r#"{"id":12}"#, 12),
        ],
    )
    .await;
    assert!(
        matches!(first.fates[1], RecordFate::Quarantined),
        "{:?}",
        first.fates
    );

    // After a restart the run starts again from the saved position, which is
    // behind the write, and one more record has arrived.
    let replay = run_stream(
        &fx,
        "t.q5",
        vec![
            numbered(r#"{"id":10}"#, 10),
            numbered(r#"{"id":11,"extra":true}"#, 11),
            numbered(r#"{"id":12}"#, 12),
            numbered(r#"{"id":13}"#, 13),
        ],
    )
    .await;
    assert!(
        replay.fates.iter().all(RecordFate::is_resolved),
        "{:?}",
        replay.fates
    );
    assert_eq!(replay.fenced, 0);
    let stored: Vec<String> = fx.read_all("t.q5").into_iter().map(|r| r.2).collect();
    assert_eq!(stored, [r#"{"id":10}"#, r#"{"id":12}"#, r#"{"id":13}"#]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn drop_mode_discards_the_violating_record_without_a_dead_letter() {
    let fx = Fixture::new(&[("t.q3", 1)], vec![RouteSpec::inbound("t.q3")], true);
    write_rule(&fx, "t.q3");
    let fates = fx
        .svc
        .publish_each_quarantining(
            &fx.bridge_ctx(),
            "t.q3",
            vec![plain(r#"{"id":1,"extra":1}"#), plain(r#"{"id":2}"#)],
            None,
            RejectMode::Drop,
            &origin(),
        )
        .await
        .fates;
    assert!(matches!(fates[0], RecordFate::Dropped));
    assert!(matches!(fates[1], RecordFate::Accepted));
    assert!(fx.read_all(&dlq_topic_name("t.q3")).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_topic_that_does_not_exist_fails_the_whole_batch_without_a_dead_letter() {
    let fx = Fixture::new(&[("t.q4", 1)], vec![RouteSpec::inbound("t.q4")], true);
    let fates = fx
        .svc
        .publish_each_quarantining(
            &fx.bridge_ctx(),
            "t.missing",
            vec![plain("a"), plain("b")],
            None,
            RejectMode::Quarantine,
            &origin(),
        )
        .await
        .fates;
    assert!(matches!(fates[0], RecordFate::Failed(_)));
    assert!(!fates[1].is_resolved());
    // Nothing was quarantined anywhere: not for the missing topic, nor for the
    // source topic that does exist.
    assert!(fx.read_all(&dlq_topic_name("t.missing")).is_empty());
    assert!(fx.read_all(&dlq_topic_name("t.q4")).is_empty());
}

// ---------------------------------------------------------------------------
// shared connection, draining, replication gate, restarts (review round)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pump_that_ends_leaves_the_shared_connection_to_the_other_routes() {
    let fx = Fixture::new(
        &[("t.s1", 1), ("t.s2", 1)],
        vec![RouteSpec::out("t.s1"), RouteSpec::out("t.s2")],
        true,
    );
    let conn = fx.connection();
    let first = fx.pump_env(0, conn.clone());
    let second = fx.pump_env(1, conn);
    let (cancel_first, cancel_second) = (first.cancel.clone(), second.cancel.clone());
    let task_first = tokio::spawn(pump_out::run(first));
    let task_second = tokio::spawn(pump_out::run(second));
    fx.publish("t.s1", Some(0), &["a"]);
    fx.publish("t.s2", Some(0), &["b"]);
    assert!(eventually(WAIT, || fx.driver.sent().len() == 2).await);

    cancel_first.cancel();
    task_first.await.expect("first ends");
    assert!(!fx.driver.closed(), "the other route still uses it");
    assert_eq!(fx.factory.connects(), 1);
    fx.publish("t.s2", Some(0), &["c"]);
    assert!(eventually(WAIT, || fx.driver.sent().len() == 3).await);
    assert_eq!(fx.factory.connects(), 1, "no reconnect storm");

    cancel_second.cancel();
    task_second.await.expect("second ends");
    assert!(
        !fx.driver.closed(),
        "only the supervisor closes a connection"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn losing_the_lead_releases_the_in_route_and_keeps_the_connection() {
    let fx = Fixture::new(&[("t.rel", 1)], vec![RouteSpec::inbound("t.rel")], true);
    let roles = fx.roles.clone().expect("roles");
    fx.driver.push_inbound(vec![inbound(1, "e1")]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));
    assert!(eventually(WAIT, || fx.driver.acked().len() == 1).await);

    roles.set("t.rel", 0, Roles::follower(2));
    assert!(eventually(WAIT, || stats.state().0 == BridgeState::Idle).await);
    assert!(eventually(WAIT, || fx.driver.released() == 1).await);
    assert!(!fx.driver.closed());

    cancel.cancel();
    task.await.expect("pump ends");
    assert!(!fx.driver.closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_second_pump_starts_for_a_route_whose_old_pump_is_still_ending() {
    let fx = Fixture::new(&[("t.drain", 1)], vec![RouteSpec::inbound("t.drain")], true);
    let roles = fx.roles.clone().expect("roles");
    roles.set("t.drain", 0, Roles::follower(2));
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    // The old pump of the route is still inside a publish ...
    sup.inject_draining(
        &fx.row.bridge_id,
        &fx.routes[0].route_id,
        tokio::spawn(tokio::time::sleep(Duration::from_millis(500))),
    );
    // ... and this node leads again, stably.
    roles.set("t.drain", 0, PartitionRole::Leader { epoch: 3 });
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_millis(350) {
        sup.reconcile_once().await;
        assert!(
            sup.running_pumps().is_empty(),
            "a replacement started over a pump that has not ended"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Once the old one has ended the route gets its pump.
    let mut running = false;
    for _ in 0..40 {
        sup.reconcile_once().await;
        if !sup.running_pumps().is_empty() {
            running = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(running);
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pumps_wait_for_replication_when_a_mesh_is_expected() {
    let fx = Fixture::new(&[("t.gate", 1)], vec![RouteSpec::out("t.gate")], false);
    let mut config = super::test_support::fast_supervisor_config();
    config.replication_required = Some(true);
    let sup = fx.supervisor_with(config);
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty(), "no coordinator, no pump");
    assert_eq!(
        sup.state_of(&fx.row.bridge_id),
        Some(BridgeState::WaitingForReplication)
    );

    fx.svc.set_replication(Roles::leader());
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 1);
    assert_ne!(
        sup.state_of(&fx.row.bridge_id),
        Some(BridgeState::WaitingForReplication)
    );
    sup.close(Duration::from_secs(2)).await;

    // A single-node setup (no mesh expected) pumps without a coordinator.
    let fx = Fixture::new(&[("t.gate2", 1)], vec![RouteSpec::out("t.gate2")], false);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 1);
    sup.close(Duration::from_secs(2)).await;
}

/// A restart builds a new connection (the pumps' counters are carried over,
/// so their identity no longer tells).
fn restarted(
    sup: &std::sync::Arc<super::supervisor::BridgeSupervisor>,
    bridge_id: &str,
    before: &std::sync::Arc<super::driver::SharedConnection>,
) -> bool {
    sup.connection_of(bridge_id)
        .is_some_and(|now| !std::sync::Arc::ptr_eq(&now, before))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_changed_row_or_secret_restarts_the_pumps_and_an_unchanged_one_does_not() {
    let fx = Fixture::new(&[("t.restart", 1)], vec![RouteSpec::out("t.restart")], true);
    let sup = fx.supervisor();
    let route = fx.row.bridge_id.clone();
    sup.reconcile_once().await;
    let first = sup.connection_of(&route).expect("connection");
    sup.reconcile_once().await;
    assert!(!restarted(&sup, &route, &first), "nothing changed");

    // A secret written (twice, with the same text: still a new sealed value).
    set_secret(&fx, "first-value");
    sup.reconcile_once().await;
    assert!(restarted(&sup, &route, &first), "a secret was set");
    let second = sup.connection_of(&route).expect("connection");
    set_secret(&fx, "first-value");
    sup.reconcile_once().await;
    assert!(
        restarted(&sup, &route, &second),
        "the same text, written again"
    );
    let third = sup.connection_of(&route).expect("connection");

    // The row edited: its generation moves.
    let mut config = super::model::BridgeConfig::from_row(&fx.row).expect("config");
    config
        .endpoint
        .insert("port".into(), serde_json::json!(1884));
    let current = super::store::get(&fx.db, INSTANCE, ORG, &fx.row.bridge_id)
        .unwrap()
        .expect("row");
    super::store::update_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        &config,
        current.updated_at_ms,
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("update");
    sup.reconcile_once().await;
    assert!(restarted(&sup, &route, &third), "the row was edited");
    assert!(fx.driver.closed(), "the old connection was closed");
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_secret_that_cannot_be_read_skips_the_tick_instead_of_restarting_or_blocking() {
    let fx = Fixture::new(&[("t.skip", 1)], vec![RouteSpec::out("t.skip")], true);
    let sup = fx.supervisor();
    let route = fx.row.bridge_id.clone();
    sup.reconcile_once().await;
    let before = sup.connection_of(&route).expect("connection");
    {
        let conn = fx.db.write().unwrap();
        conn.execute_batch("ALTER TABLE bus_bridge_secrets RENAME TO bus_bridge_secrets_off")
            .unwrap();
    }
    sup.reconcile_once().await;
    assert!(
        !restarted(&sup, &route, &before),
        "an unreadable table is not a change"
    );
    assert_eq!(sup.running_pumps().len(), 1);
    {
        let conn = fx.db.write().unwrap();
        conn.execute_batch("ALTER TABLE bus_bridge_secrets_off RENAME TO bus_bridge_secrets")
            .unwrap();
    }
    sup.reconcile_once().await;
    assert!(
        !restarted(&sup, &route, &before),
        "and nothing changed once it reads again"
    );
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_bridge_stops_its_pumps_and_forgets_its_local_history() {
    let fx = Fixture::new(&[("t.del", 1)], vec![RouteSpec::out("t.del")], true);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 1);
    super::status::write_state(
        fx.svc.local_db(),
        &fx.row.bridge_id,
        &fx.routes[0].route_id,
        Some(5),
        None,
    )
    .expect("history");

    super::store::delete_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("delete");
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    assert!(sup.snapshots().is_empty());
    assert!(fx.driver.closed());
    assert!(super::status::read_state(
        fx.svc.local_db(),
        &fx.row.bridge_id,
        &fx.routes[0].route_id
    )
    .expect("read")
    .is_none());
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_returns_within_the_budget_even_when_a_pump_is_stuck_in_a_send() {
    let fx = Fixture::new(&[("t.close", 1)], vec![RouteSpec::out("t.close")], true);
    fx.driver
        .script_send(SendScript::Delay(Duration::from_secs(60)));
    fx.publish("t.close", Some(0), &["x"]);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert!(eventually(WAIT, || fx.driver.send_calls() == 1).await);

    let started = std::time::Instant::now();
    sup.close(Duration::from_millis(300)).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
    assert!(sup.running_pumps().is_empty());
    assert!(sup.is_closed());
    // Nothing was committed for the message that never got an answer.
    assert_eq!(fx.committed(0, "t.close", 0), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_secret_reaches_a_snapshot_the_status_topic_or_a_driver_spec_debug() {
    let fx = Fixture::new(
        &[("t.nosecret", 1)],
        vec![RouteSpec::out("t.nosecret")],
        true,
    );
    const SECRET: &str = "S3CRET-PASSWORD-9d41";
    set_secret(&fx, SECRET);
    fx.factory.fail_connects(
        DriverError::transient("connect", "the broker refused the connection"),
        3,
    );
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let route = fx.routes[0].route_id.clone();
    assert!(
        eventually(WAIT, || {
            sup.stats_of(&route)
                .is_some_and(|s| s.errors.load(Ordering::Relaxed) >= 1)
        })
        .await
    );
    sup.publish_status_once().await;
    fx.svc
        .local_partition(
            &super::test_support::system_ctx(),
            crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME,
            0,
        )
        .expect("status partition")
        .open_leader_writes();
    sup.publish_status_once().await;

    let snapshots = serde_json::to_string(&sup.snapshots()).expect("json");
    assert!(!snapshots.contains(SECRET));
    let topic: String = fx
        .read_all(crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME)
        .into_iter()
        .map(|r| r.2)
        .collect();
    assert!(!topic.is_empty() && !topic.contains(SECRET));
    let spec = super::driver::DriverSpec {
        kind: super::model::BridgeKind::Mqtt,
        instance_id: fx.row.instance_id.clone(),
        bridge_id: fx.row.bridge_id.clone(),
        endpoint: Default::default(),
        auth: Default::default(),
        limits: Default::default(),
        tls: None,
        secrets: std::collections::BTreeMap::from([(
            "password".to_string(),
            super::model::BridgeSecret::new(SECRET.to_string()),
        )]),
        addresses: Vec::new(),
        env: tentaflow_protocol::environment::NodeEnvironment::Dev,
        cursor: None,
    };
    assert!(!format!("{spec:?}").contains(SECRET));
    sup.close(Duration::from_secs(1)).await;
}

#[test]
fn a_host_is_never_quoted_in_an_error() {
    let endpoint = |hosts: serde_json::Value| {
        serde_json::json!({ "hosts": hosts })
            .as_object()
            .unwrap()
            .clone()
    };
    for hosts in [
        serde_json::json!(["secret-host-name:notaport"]),
        serde_json::json!(["secret-host-name"]),
        serde_json::json!(["[secret-host-name"]),
        serde_json::json!([42]),
    ] {
        let err = super::supervisor::parse_hosts(&endpoint(hosts)).unwrap_err();
        assert!(!err.contains("secret-host-name"), "{err}");
    }
    assert_eq!(
        super::supervisor::parse_hosts(&endpoint(serde_json::json!(["broker.example:9093"])))
            .unwrap(),
        vec![("broker.example".to_string(), 9093)]
    );
}

#[test]
fn two_routes_that_share_their_first_eight_characters_have_different_groups() {
    let key = "11111111-2222-3333-4444-555555555555";
    let a = super::pump::out_group(key, "aaaaaaaa-0000-4000-8000-000000000001");
    let b = super::pump::out_group(key, "aaaaaaaa-0000-4000-8000-000000000002");
    assert_ne!(a, b);
    assert!(a.starts_with("k:11111111-2222-3333-4444-555555555555.br-"));
}

// ---------------------------------------------------------------------------
// out pump: budget, led set, read projection
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_inflight_budget_bounds_what_one_fetch_hands_to_the_driver() {
    let fx = Fixture::new(&[("t.budget", 1)], vec![RouteSpec::out("t.budget")], true);
    // Ten batches of one record each: a fetch returns whole batches, so the
    // budget can only cut between them.
    let payload = "x".repeat(40);
    for _ in 0..10 {
        fx.publish("t.budget", Some(0), &[payload.as_str()]);
    }
    let mut env = fx.pump_env(0, fx.connection());
    env.limits.max_inflight_bytes = 100;
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.committed(0, "t.budget", 0) == 10).await);
    let sizes = fx.driver.batch_sizes();
    assert_eq!(sizes.iter().sum::<usize>(), 10);
    assert!(
        sizes.iter().all(|n| *n <= 3),
        "100 bytes hold at most three 40-byte records, saw {sizes:?}"
    );
    assert!(sizes.len() >= 4);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_changed_led_set_reopens_the_consumer_over_the_new_partitions() {
    let fx = Fixture::new(&[("t.led", 2)], vec![RouteSpec::out("t.led")], true);
    let roles = fx.roles.clone().expect("roles");
    roles.set("t.led", 1, Roles::follower(2));
    fx.publish("t.led", Some(0), &["p0-a"]);
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));
    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);

    // Partition 1 comes to this node: the scoped consumer must take it in.
    roles.set("t.led", 1, PartitionRole::Leader { epoch: 3 });
    fx.publish("t.led", Some(1), &["p1-a"]);
    assert!(eventually(WAIT, || fx.driver.sent().len() == 2).await);
    assert_eq!(payloads(&fx.driver.sent()), ["p0-a", "p1-a"]);
    assert!(eventually(WAIT, || fx.committed(0, "t.led", 1) == 1).await);

    // And partition 0 goes: records written there meanwhile are not read here.
    roles.set("t.led", 0, Roles::follower(4));
    tokio::time::sleep(Duration::from_millis(100)).await;
    fx.publish("t.led", Some(1), &["p1-b"]);
    assert!(eventually(WAIT, || fx.driver.sent().len() == 3).await);

    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_read_rule_of_the_bridge_key_hides_fields_from_what_the_driver_gets() {
    let fx = Fixture::new(&[("t.proj", 1)], vec![RouteSpec::out("t.proj")], true);
    crate::bus::field_policies::set_policy(
        &fx.db,
        INSTANCE,
        ORG,
        "t.proj",
        "api_key",
        fx.key_uid(),
        crate::bus::field_policies::Direction::Read,
        &BTreeSet::from(["id".to_string()]),
        &Default::default(),
        &Default::default(),
        &Default::default(),
        crate::bus::field_policies::BusFieldPolicyExpect::Any,
    )
    .expect("read rule");
    fx.publish(
        "t.proj",
        Some(0),
        &[r#"{"id":7,"diagnosis":"confidential"}"#],
    );
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_out::run(env));

    assert!(eventually(WAIT, || fx.driver.sent().len() == 1).await);
    let sent = payloads(&fx.driver.sent());
    assert!(sent[0].contains("\"id\""), "{}", sent[0]);
    assert!(!sent[0].contains("confidential"), "{}", sent[0]);
    assert!(!sent[0].contains("diagnosis"), "{}", sent[0]);

    cancel.cancel();
    task.await.expect("pump ends");
}

// ---------------------------------------------------------------------------
// last review round
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_published_to_the_status_topic_while_replication_is_awaited() {
    let fx = Fixture::new(&[("t.nostat", 1)], vec![RouteSpec::out("t.nostat")], false);
    let mut config = super::test_support::fast_supervisor_config();
    config.replication_required = Some(true);
    let sup = fx.supervisor_with(config);
    sup.reconcile_once().await;
    assert_eq!(
        sup.state_of(&fx.row.bridge_id),
        Some(BridgeState::WaitingForReplication)
    );
    let status_topic = crate::bus::topics::BRIDGE_STATUS_TOPIC_NAME;
    let exists = || {
        crate::bus::topics::get_topic(&fx.db, INSTANCE, ORG, status_topic)
            .unwrap()
            .is_some()
    };
    tokio::time::sleep(Duration::from_millis(60)).await;
    sup.housekeeping().await;
    assert!(
        !exists(),
        "the status topic is not created while replication is awaited"
    );
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_wait_for_replication_says_so_in_the_status() {
    let fx = Fixture::new(
        &[("t.longwait", 1)],
        vec![RouteSpec::out("t.longwait")],
        false,
    );
    let mut config = super::test_support::fast_supervisor_config();
    config.replication_required = Some(true);
    config.wait_warn_after = Duration::from_millis(60);
    let sup = fx.supervisor_with(config);
    let detail = |sup: &super::supervisor::BridgeSupervisor| {
        sup.snapshots()
            .first()
            .and_then(|(_, s)| s.detail.clone())
            .unwrap_or_default()
    };
    sup.reconcile_once().await;
    assert!(!detail(&sup).contains("has not come up"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    sup.reconcile_once().await;
    assert!(detail(&sup).contains("has not come up"), "{}", detail(&sup));
    assert_eq!(
        sup.state_of(&fx.row.bridge_id),
        Some(BridgeState::WaitingForReplication)
    );
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_route_that_only_ever_received_nothing_is_still_released() {
    let fx = Fixture::new(&[("t.empty", 1)], vec![RouteSpec::inbound("t.empty")], true);
    let roles = fx.roles.clone().expect("roles");
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let task = tokio::spawn(pump_in::run(env));
    assert!(eventually(WAIT, || fx.driver.receive_calls() >= 2).await);

    // The lead goes: the session is given back although nothing was delivered.
    roles.set("t.empty", 0, Roles::follower(2));
    assert!(eventually(WAIT, || fx.driver.released() >= 1).await);
    cancel.cancel();
    task.await.expect("pump ends");
    assert!(!fx.driver.closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fault_the_driver_reports_beside_the_session_keeps_the_session_to_give_back() {
    let fx = Fixture::new(&[("t.fault", 1)], vec![RouteSpec::inbound("t.fault")], true);
    let roles = fx.roles.clone().expect("roles");
    let env = fx.pump_env(0, fx.connection());
    let cancel = env.cancel.clone();
    let stats = env.stats.clone();
    let task = tokio::spawn(pump_in::run(env));
    assert!(eventually(WAIT, || fx.driver.receive_calls() >= 2).await);

    // The cursor cannot be written: shown, once, and the pump goes on asking.
    fx.driver.set_route_fault(Some(
        DriverError::transient("cursor_write", "the read position could not be saved").for_route(),
    ));
    assert!(
        eventually(WAIT, || {
            stats.last_error().is_some_and(|e| e.code == "cursor_write")
        })
        .await
    );
    let calls = fx.driver.receive_calls();
    assert!(eventually(WAIT, || fx.driver.receive_calls() > calls + 2).await);
    assert_eq!(stats.errors.load(Ordering::Relaxed), 1, "counted once");
    assert_eq!(fx.driver.released(), 0);

    // The lead goes while the fault stands: the session is still given back.
    roles.set("t.fault", 0, Roles::follower(2));
    assert!(eventually(WAIT, || fx.driver.released() >= 1).await);
    cancel.cancel();
    task.await.expect("pump ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_purge_lets_the_orgs_bridges_run_again() {
    let _registry = super::test_support::registry_guard();
    let fx = Fixture::new(&[("t.resume", 1)], vec![RouteSpec::out("t.resume")], true);
    let sup = fx.supervisor();
    super::supervisor::register_for_test(sup.clone());
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 1);

    {
        let conn = fx.db.write().unwrap();
        conn.execute_batch("ALTER TABLE bus_bridge_secrets RENAME TO bus_bridge_secrets_off")
            .unwrap();
    }
    let failed = super::test_support::sync(|| fx.svc.purge_org(ORG));
    {
        let conn = fx.db.write().unwrap();
        conn.execute_batch("ALTER TABLE bus_bridge_secrets_off RENAME TO bus_bridge_secrets")
            .unwrap();
    }
    super::supervisor::unregister_for_test(INSTANCE);
    assert!(failed.is_err());
    // The purge stopped the pumps; its failure puts the bridge back to work.
    sup.reconcile_once().await;
    assert_eq!(sup.running_pumps().len(), 1);
    sup.close(Duration::from_secs(1)).await;
}

// ---------------------------------------------------------------------------
// sessions of removed routes
// ---------------------------------------------------------------------------

fn edit_config(fx: &Fixture, edit: impl FnOnce(&mut super::model::BridgeConfig)) {
    let current = super::store::get(&fx.db, INSTANCE, ORG, &fx.row.bridge_id)
        .unwrap()
        .expect("row");
    let mut config = super::model::BridgeConfig::from_row(&current).expect("config");
    edit(&mut config);
    super::store::update_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        &config,
        current.updated_at_ms,
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("update");
}

/// An edit retires the whole entry and builds a new one with no pumps, so the
/// routes that left are found by comparing the old entry with the new
/// configuration, and the source is told through the old connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_in_route_removed_by_an_edit_is_discarded_at_the_source_but_a_switched_off_one_is_not() {
    let fx = Fixture::new(
        &[("t.d1", 1), ("t.d2", 1), ("t.d3", 1), ("t.d4", 1)],
        vec![
            RouteSpec::inbound("t.d1"),
            RouteSpec::inbound("t.d2"),
            RouteSpec::inbound("t.d3"),
            RouteSpec::out("t.d4"),
        ],
        true,
    );
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let (removed, off, kept) = (
        fx.routes[0].route_id.clone(),
        fx.routes[1].route_id.clone(),
        fx.routes[2].route_id.clone(),
    );
    assert!(fx.driver.discarded().is_empty());

    edit_config(&fx, |config| {
        config.routes.retain(|r| r.route_id != removed);
        for route in &mut config.routes {
            if route.route_id == off {
                route.enabled = false;
            }
        }
        // The out route is removed as well: nothing to forget for it.
        config.routes.retain(|r| r.direction == RouteDirection::In);
    });
    sup.reconcile_once().await;
    assert_eq!(fx.driver.discarded(), vec![removed.clone()]);

    // Deleting the bridge forgets what is left of its in routes.
    super::store::delete_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        super::store::Actor {
            user_id: Some("admin-1"),
            node_id: None,
        },
    )
    .expect("delete");
    sup.reconcile_once().await;
    let mut discarded = fx.driver.discarded();
    discarded.sort();
    let mut expected = vec![removed, off, kept];
    expected.sort();
    assert_eq!(discarded, expected);
    sup.close(Duration::from_secs(1)).await;
}

// ---------------------------------------------------------------------------
// TB-07 review: orphan consumer groups, environment fence, missing secret,
// counters that survive an edit
// ---------------------------------------------------------------------------

fn current_config(fx: &Fixture) -> (super::model::BridgeConfig, i64) {
    let row = super::store::get(&fx.db, INSTANCE, ORG, &fx.row.bridge_id)
        .expect("read bridge")
        .expect("bridge exists");
    (
        super::model::BridgeConfig::from_row(&row).expect("config"),
        row.updated_at_ms,
    )
}

fn save_config(fx: &Fixture, config: &super::model::BridgeConfig, expected: i64) {
    super::store::update_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        config,
        expected,
        super::store::Actor::default(),
    )
    .expect("save config");
}

fn group_count(fx: &Fixture) -> usize {
    fx.svc.group_ids_with_prefix("k:").expect("groups").len()
}

fn committed_in_group(fx: &Fixture, route_index: usize, topic: &str) -> u64 {
    let group = super::pump::out_group(fx.key_uid(), &fx.routes[route_index].route_id);
    fx.svc
        .group_committed_offset(ORG, &group, topic, 0)
        .expect("committed offset")
}

/// Ticks the supervisor until `done` holds (a tick sweeps; no fixed sleeps).
async fn tick_until(
    sup: &std::sync::Arc<super::supervisor::BridgeSupervisor>,
    done: impl Fn() -> bool,
) -> bool {
    for _ in 0..200 {
        sup.reconcile_once().await;
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

/// A supervisor whose orphan sweep would not act for an hour: what it deletes
/// is deleted by the removal itself.
fn supervisor_without_sweep(fx: &Fixture) -> std::sync::Arc<super::supervisor::BridgeSupervisor> {
    let mut config = super::test_support::fast_supervisor_config();
    config.orphan_grace = Duration::from_secs(3600);
    fx.supervisor_with(config)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_a_route_deletes_its_consumer_group_and_offsets_and_keeps_the_others() {
    let fx = Fixture::new(
        &[("t.gone", 1), ("t.keep", 1)],
        vec![RouteSpec::out("t.gone"), RouteSpec::out("t.keep")],
        true,
    );
    fx.publish("t.gone", Some(0), &["a", "b"]);
    fx.publish("t.keep", Some(0), &["c"]);
    let sup = supervisor_without_sweep(&fx);
    assert!(
        tick_until(&sup, || committed_in_group(&fx, 0, "t.gone") == 2
            && committed_in_group(&fx, 1, "t.keep") == 1)
        .await
    );
    assert_eq!(group_count(&fx), 2);

    let (mut config, expected) = current_config(&fx);
    let gone_route = fx.routes[0].route_id.clone();
    config.routes.retain(|r| r.route_id != gone_route);
    save_config(&fx, &config, expected);

    assert!(tick_until(&sup, || group_count(&fx) == 1).await);
    assert_eq!(
        committed_in_group(&fx, 0, "t.gone"),
        0,
        "offsets went with it"
    );
    assert_eq!(
        committed_in_group(&fx, 1, "t.keep"),
        1,
        "the other route keeps its place"
    );
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_a_bridge_deletes_every_consumer_group_of_its_routes() {
    let fx = Fixture::new(
        &[("t.d1", 1), ("t.d2", 1)],
        vec![RouteSpec::out("t.d1"), RouteSpec::out("t.d2")],
        true,
    );
    fx.publish("t.d1", Some(0), &["a"]);
    fx.publish("t.d2", Some(0), &["b"]);
    let sup = supervisor_without_sweep(&fx);
    assert!(
        tick_until(&sup, || committed_in_group(&fx, 0, "t.d1") == 1
            && committed_in_group(&fx, 1, "t.d2") == 1)
        .await
    );
    assert_eq!(group_count(&fx), 2);

    super::store::delete_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        super::store::Actor::default(),
    )
    .expect("delete bridge");
    assert!(tick_until(&sup, || group_count(&fx) == 0).await);
    assert_eq!(committed_in_group(&fx, 0, "t.d1"), 0);
    assert_eq!(committed_in_group(&fx, 1, "t.d2"), 0);
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_the_groups_of_a_gone_key_or_route_are_swept() {
    let fx = Fixture::new(&[("t.own", 1)], vec![RouteSpec::out("t.own")], true);
    fx.publish("t.own", Some(0), &["a"]);
    let sup = fx.supervisor();
    assert!(tick_until(&sup, || committed_in_group(&fx, 0, "t.own") == 1).await);
    let open = |group: &str| {
        let handle = super::test_support::sync(|| {
            fx.svc.open_consumer(
                &admin_ctx(),
                group,
                &["t.own".to_string()],
                crate::bus::ConsumerConfig {
                    commit_mode: crate::bus::groups::CommitMode::Explicit,
                },
            )
        })
        .expect("open consumer");
        drop(handle);
    };
    // A key that exists but has no bridge row on this node (its row may only be
    // late): its group is not touched.
    let (_, other_key) = crate::db::repository::create_api_key(
        &fx.db,
        &"cd".repeat(32),
        "sk-...o",
        "other",
        "general",
        None,
        60,
    )
    .expect("key");
    let kept = format!("k:{other_key}.br-00000000-0000-4000-8000-000000000001");
    // A key that is gone: an orphan.
    let orphan = "k:00000000-0000-4000-8000-0000000000ff.br-00000000-0000-4000-8000-000000000002";
    // A general key's own groups that merely look like an out group.
    let decoys = [
        format!("k:{other_key}.x.br-y"),
        format!("k:{other_key}.orders.br-00000000-0000-4000-8000-000000000003"),
        format!("k:{other_key}.br-not-a-route"),
    ];
    open(&kept);
    open(orphan);
    for decoy in &decoys {
        open(decoy);
    }
    assert_eq!(group_count(&fx), 3 + decoys.len());

    assert!(tick_until(&sup, || group_count(&fx) == 2 + decoys.len()).await);
    let left: Vec<String> = fx
        .svc
        .group_ids_with_prefix("k:")
        .expect("groups")
        .into_iter()
        .map(|(_, g)| g)
        .collect();
    assert!(left.contains(&kept), "{left:?}");
    for decoy in &decoys {
        assert!(left.contains(decoy), "{decoy} must survive: {left:?}");
    }
    assert!(!left.iter().any(|g| g == orphan), "{left:?}");
    assert_eq!(committed_in_group(&fx, 0, "t.own"), 1);
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_orphan_group_goes_only_after_it_has_been_one_for_the_grace_period() {
    let fx = Fixture::new(&[("t.own", 1)], vec![RouteSpec::out("t.own")], true);
    let mut config = super::test_support::fast_supervisor_config();
    config.orphan_grace = Duration::from_millis(600);
    let sup = fx.supervisor_with(config);
    let orphan = "k:00000000-0000-4000-8000-0000000000ff.br-00000000-0000-4000-8000-000000000002";
    let handle = super::test_support::sync(|| {
        fx.svc.open_consumer(
            &admin_ctx(),
            orphan,
            &["t.own".to_string()],
            crate::bus::ConsumerConfig {
                commit_mode: crate::bus::groups::CommitMode::Explicit,
            },
        )
    })
    .expect("open consumer");
    drop(handle);
    let present = || {
        fx.svc
            .group_ids_with_prefix("k:")
            .expect("groups")
            .iter()
            .any(|(_, g)| g == orphan)
    };
    assert!(present());

    sup.reconcile_once().await;
    sup.reconcile_once().await;
    assert!(present(), "a fresh orphan is kept");

    tokio::time::sleep(Duration::from_millis(700)).await;
    sup.reconcile_once().await;
    assert!(!present(), "an aged orphan goes");
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_route_without_a_pump_shows_the_backlog_of_its_group_and_keeps_its_counters() {
    let fx = Fixture::new(&[("t.idle", 1)], vec![RouteSpec::out("t.idle")], true);
    fx.publish("t.idle", Some(0), &["a", "b"]);
    let sup = fx.supervisor();
    assert!(tick_until(&sup, || committed_in_group(&fx, 0, "t.idle") == 2).await);
    let route_of =
        |sup: &super::supervisor::BridgeSupervisor| sup.snapshots().remove(0).1.routes.remove(0);

    // The key goes off: nothing sends, and what is published piles up in the
    // group - the number the consumers tab shows, not 0.
    crate::db::repository::set_api_key_active(&fx.db, fx.key_uid(), false).expect("disable key");
    fx.publish("t.idle", Some(0), &["c", "d", "e"]);
    assert!(tick_until(&sup, || route_of(&sup).lag == 3).await);
    let idle = route_of(&sup);
    assert_eq!(idle.state, BridgeState::KeyDisabled);
    assert_eq!(idle.msgs, 2, "the counters stay while the route is stopped");
    assert_eq!(sup.snapshots()[0].1.routes.len(), 1);

    // A paused bridge reads the same way, and the counters go on afterwards.
    crate::db::repository::set_api_key_active(&fx.db, fx.key_uid(), true).expect("enable key");
    assert!(
        tick_until(&sup, || {
            sup.stats_of(&fx.routes[0].route_id)
                .is_some_and(|s| s.msgs.load(Ordering::Relaxed) == 5)
        })
        .await,
        "totals continue from 2, they do not start again"
    );
    sup.close(Duration::from_secs(2)).await;
}

/// A route added now on a topic that already has history: the history stays
/// where it is, what is published after the route exists goes out.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_out_route_sends_what_is_published_after_it_was_added_not_the_history() {
    let fx = Fixture::new(&[("t.hist", 1)], vec![RouteSpec::out("t.hist")], true);
    let t0 = crate::bus::now_ms();
    fx.publish_at("t.hist", Some(0), &["old-1", "old-2"], t0 - 60_000);
    fx.publish_at("t.hist", Some(0), &["new-1"], t0 + 1);
    set_route_time(&fx, t0);

    let sup = fx.supervisor();
    assert!(tick_until(&sup, || fx.driver.sent().len() == 1).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(payloads(&fx.driver.sent()), vec!["new-1".to_string()]);
    assert_eq!(committed_in_group(&fx, 0, "t.hist"), 3);
    sup.close(Duration::from_secs(2)).await;
}

/// The clocks of the node that took the request and of a publisher differ: a
/// record a few seconds older than the route is read (a duplicate at worst),
/// never lost; one far older is history.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_out_route_starts_a_skew_margin_before_its_time() {
    let fx = Fixture::new(&[("t.skew", 1)], vec![RouteSpec::out("t.skew")], true);
    let t0 = crate::bus::now_ms();
    fx.publish_at("t.skew", Some(0), &["far"], t0 - 10_000);
    fx.publish_at("t.skew", Some(0), &["near"], t0 - 3_000);
    fx.publish_at("t.skew", Some(0), &["new"], t0 + 1);
    set_route_time(&fx, t0);

    let sup = fx.supervisor();
    assert!(tick_until(&sup, || fx.driver.sent().len() == 2).await);
    assert_eq!(
        payloads(&fx.driver.sent()),
        vec!["near".to_string(), "new".to_string()]
    );
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_published_while_the_bridge_is_paused_goes_out_when_it_runs_and_is_the_only_backlog(
) {
    let fx = Fixture::new(&[("t.pause", 1)], vec![RouteSpec::out("t.pause")], true);
    super::store::set_enabled(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        false,
        super::store::Actor::default(),
    )
    .expect("pause");
    let t0 = crate::bus::now_ms();
    fx.publish_at(
        "t.pause",
        Some(0),
        &["old-1", "old-2", "old-3"],
        t0 - 60_000,
    );
    set_route_time(&fx, t0);
    fx.publish_at("t.pause", Some(0), &["after-1"], t0 + 1);

    let sup = fx.supervisor();
    let route_lag = |sup: &super::supervisor::BridgeSupervisor| {
        sup.snapshots().remove(0).1.routes.remove(0).lag
    };
    assert!(
        tick_until(&sup, || route_lag(&sup) == 1).await,
        "the backlog counts what the route will send, not the history"
    );
    assert!(fx.driver.sent().is_empty());

    super::store::set_enabled(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        true,
        super::store::Actor::default(),
    )
    .expect("enable");
    assert!(tick_until(&sup, || fx.driver.sent().len() == 1).await);
    assert_eq!(payloads(&fx.driver.sent()), vec!["after-1".to_string()]);
    sup.close(Duration::from_secs(2)).await;
}

/// Every node adds up the status of the partitions it leads; a partition this
/// node only follows is its leader's to count (and a node that holds no copy
/// of it must not report 0 for the whole route).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_idle_backlog_counts_only_the_partitions_this_node_leads() {
    let fx = Fixture::new(&[("t.led", 2)], vec![RouteSpec::out("t.led")], true);
    super::store::set_enabled(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        false,
        super::store::Actor::default(),
    )
    .expect("pause");
    let t0 = crate::bus::now_ms();
    set_route_time(&fx, t0);
    fx.publish_at("t.led", Some(0), &["a", "b"], t0 + 1);
    fx.publish_at("t.led", Some(1), &["c", "d", "e"], t0 + 1);
    fx.roles
        .as_ref()
        .expect("roles")
        .set("t.led", 1, Roles::follower(2));

    let sup = fx.supervisor();
    let route_lag = |sup: &super::supervisor::BridgeSupervisor| {
        sup.snapshots().remove(0).1.routes.remove(0).lag
    };
    assert!(tick_until(&sup, || route_lag(&sup) == 2).await);
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_route_with_committed_offsets_resumes_from_them_whatever_its_creation_time() {
    let fx = Fixture::new(&[("t.resume", 1)], vec![RouteSpec::out("t.resume")], true);
    fx.publish("t.resume", Some(0), &["a", "b"]);
    let sup = fx.supervisor();
    assert!(tick_until(&sup, || committed_in_group(&fx, 0, "t.resume") == 2).await);
    sup.close(Duration::from_secs(2)).await;

    // The route's time is now far ahead of every record: a new group would
    // start at the end, but this one has a place.
    set_route_time(&fx, i64::MAX / 2);
    fx.publish("t.resume", Some(0), &["c"]);
    let sup = fx.supervisor();
    assert!(tick_until(&sup, || committed_in_group(&fx, 0, "t.resume") == 3).await);
    assert_eq!(
        payloads(&fx.driver.sent()),
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
    sup.close(Duration::from_secs(2)).await;
}

/// A route stored before routes had a time starts when its bridge was
/// created: never at the earliest offset, and not at the end of a topic that
/// may hold what the route was retrying.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_route_stored_without_a_creation_time_starts_when_its_bridge_was_created() {
    let fx = Fixture::new(&[("t.legacy", 1)], vec![RouteSpec::out("t.legacy")], true);
    let t0 = crate::bus::now_ms();
    fx.publish_at("t.legacy", Some(0), &["old-1", "old-2"], t0 - 60_000);
    fx.publish_at("t.legacy", Some(0), &["new-1"], t0 + 1);
    clear_route_time(&fx);
    {
        let conn = fx.db.write().expect("db");
        conn.execute(
            "UPDATE bus_bridges SET created_at_ms = ?1 WHERE bridge_id = ?2",
            rusqlite::params![t0, fx.row.bridge_id],
        )
        .expect("bridge time");
    }
    let sup = fx.supervisor();
    assert!(tick_until(&sup, || fx.driver.sent().len() == 1).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(payloads(&fx.driver.sent()), vec!["new-1".to_string()]);
    sup.close(Duration::from_secs(2)).await;
}

/// The same route id with another topic is another stream: its group and
/// counters start over, from the moment of the change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn changing_the_topic_of_a_route_resets_its_group_and_starts_at_the_change() {
    let fx = Fixture::new(
        &[("t.old", 1), ("t.new", 1)],
        vec![RouteSpec::out("t.old")],
        true,
    );
    fx.publish("t.old", Some(0), &["a"]);
    let t_hist = crate::bus::now_ms() - 60_000;
    fx.publish_at("t.new", Some(0), &["history"], t_hist);
    let sup = supervisor_without_sweep(&fx);
    assert!(tick_until(&sup, || committed_in_group(&fx, 0, "t.old") == 1).await);

    let (mut config, expected) = current_config(&fx);
    config.routes[0].topic = "t.new".to_string();
    save_config(&fx, &config, expected);
    let restamped = {
        let (config, _) = current_config(&fx);
        config.routes[0].created_at_ms.expect("a time")
    };
    assert!(
        restamped >= t_hist + 60_000,
        "the topic change is a new route"
    );

    fx.publish("t.new", Some(0), &["fresh"]);
    assert!(tick_until(&sup, || fx.driver.sent().len() == 2).await);
    assert_eq!(
        payloads(&fx.driver.sent()),
        vec!["a".to_string(), "fresh".to_string()],
        "the history of the new topic is not sent"
    );
    assert_eq!(
        committed_in_group(&fx, 0, "t.old"),
        0,
        "the old topic's place went"
    );

    // The group of the route (same name, new topic) is the new pump's: the
    // re-check of the removal must leave its row and offsets alone, and its
    // backlog is not the history of the new topic.
    for _ in 0..6 {
        sup.reconcile_once().await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(group_count(&fx), 1, "the group row of the new pump stays");
    assert_eq!(
        committed_in_group(&fx, 0, "t.new"),
        2,
        "the history is skipped and the fresh record is committed"
    );
    assert_eq!(sup.snapshots().remove(0).1.routes.remove(0).lag, 0);
    sup.close(Duration::from_secs(2)).await;
}

/// An offset a pump wrote while it was being dropped does not outlive the
/// group: the removal deletes the group again on the next ticks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_recreated_by_a_late_commit_is_deleted_again() {
    let fx = Fixture::new(&[("t.late", 1)], vec![RouteSpec::out("t.late")], true);
    fx.publish("t.late", Some(0), &["a"]);
    let sup = supervisor_without_sweep(&fx);
    assert!(tick_until(&sup, || committed_in_group(&fx, 0, "t.late") == 1).await);
    let group = super::pump::out_group(fx.key_uid(), &fx.routes[0].route_id);

    let (mut config, expected) = current_config(&fx);
    config.routes.clear();
    save_config(&fx, &config, expected);
    assert!(tick_until(&sup, || group_count(&fx) == 0).await);

    // A late write: the group's offsets are back.
    super::test_support::sync(|| {
        fx.svc
            .open_consumer(
                &admin_ctx(),
                &group,
                &["t.late".to_string()],
                crate::bus::ConsumerConfig {
                    commit_mode: crate::bus::groups::CommitMode::Explicit,
                },
            )
            .map(drop)
    })
    .expect("late consumer");
    assert_eq!(group_count(&fx), 1);
    assert!(tick_until(&sup, || group_count(&fx) == 0).await);
    sup.close(Duration::from_secs(2)).await;
}

/// Removes the creation time of the routes of the fixture's bridge, as a route
/// stored before the field existed has none.
fn clear_route_time(fx: &Fixture) {
    let conn = fx.db.write().expect("db");
    let routes: String = conn
        .query_row(
            "SELECT routes_json FROM bus_bridges WHERE bridge_id = ?1",
            [&fx.row.bridge_id],
            |r| r.get(0),
        )
        .expect("routes");
    let mut routes: Vec<serde_json::Value> = serde_json::from_str(&routes).expect("json");
    for route in &mut routes {
        route
            .as_object_mut()
            .expect("route")
            .remove("created_at_ms");
    }
    conn.execute(
        "UPDATE bus_bridges SET routes_json = ?1 WHERE bridge_id = ?2",
        rusqlite::params![serde_json::to_string(&routes).unwrap(), fx.row.bridge_id],
    )
    .expect("update");
}

/// Sets the creation time of the only route of the fixture's bridge.
fn set_route_time(fx: &Fixture, ms: i64) {
    let conn = fx.db.write().expect("db");
    let routes: String = conn
        .query_row(
            "SELECT routes_json FROM bus_bridges WHERE bridge_id = ?1",
            [&fx.row.bridge_id],
            |r| r.get(0),
        )
        .expect("routes");
    let mut routes: Vec<serde_json::Value> = serde_json::from_str(&routes).expect("json");
    for route in &mut routes {
        route["created_at_ms"] = serde_json::json!(ms);
    }
    conn.execute(
        "UPDATE bus_bridges SET routes_json = ?1 WHERE bridge_id = ?2",
        rusqlite::params![serde_json::to_string(&routes).unwrap(), fx.row.bridge_id],
    )
    .expect("update");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_topic_of_another_environment_says_so_instead_of_idling() {
    let fx = Fixture::new(&[("t.fence", 1)], vec![RouteSpec::out("t.fence")], true);
    let node = fx.svc.node_environment();
    let other = if node == tentaflow_protocol::environment::NodeEnvironment::Prod {
        tentaflow_protocol::environment::NodeEnvironment::Dev
    } else {
        tentaflow_protocol::environment::NodeEnvironment::Prod
    };
    // The node moves to another environment and the bridge follows it; the
    // topic stays where it was made.
    crate::services::environment::set_node_environment(&fx.db, other).expect("node env");
    fx.svc.invalidate_environment_cache();
    {
        let conn = fx.db.write().expect("db");
        conn.execute("UPDATE bus_bridges SET environment = ?1", [other.as_str()])
            .expect("bridge env");
    }
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    assert!(sup.running_pumps().is_empty());
    let snapshots = sup.snapshots();
    assert_eq!(snapshots[0].1.state, BridgeState::EnvironmentMismatch);
    let route = &snapshots[0].1.routes[0];
    assert_eq!(route.state, BridgeState::EnvironmentMismatch);
    let (code, facts) = super::status::split_detail(route.detail.as_deref());
    assert_eq!(code.as_deref(), Some("topic_environment_mismatch"));
    assert_eq!(
        facts.as_deref(),
        Some(format!("topic={} node={}", node.as_str(), other.as_str()).as_str())
    );
    let (bridge_code, _) = super::status::split_detail(snapshots[0].1.detail.as_deref());
    assert_eq!(bridge_code.as_deref(), Some("topic_environment_mismatch"));
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bridge_of_another_environment_gives_a_coded_reason() {
    let fx = Fixture::new(&[("t.envc", 1)], vec![RouteSpec::out("t.envc")], true);
    let other =
        if fx.svc.node_environment() == tentaflow_protocol::environment::NodeEnvironment::Prod {
            "dev"
        } else {
            "prod"
        };
    {
        let conn = fx.db.write().expect("db");
        conn.execute("UPDATE bus_bridges SET environment = ?1", [other])
            .expect("set environment");
    }
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let (code, facts) = super::status::split_detail(sup.snapshots()[0].1.detail.as_deref());
    assert_eq!(code.as_deref(), Some("bridge_environment_mismatch"));
    assert!(facts
        .expect("facts")
        .starts_with(&format!("bridge={other} node=")));
    sup.close(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_without_its_password_says_the_secret_is_missing_before_connecting() {
    let fx = Fixture::new(&[("t.nopw", 1)], vec![RouteSpec::out("t.nopw")], true);
    let (mut config, expected) = current_config(&fx);
    config.auth = serde_json::json!({"mechanism": "plain", "username": "svc"})
        .as_object()
        .expect("object")
        .clone();
    save_config(&fx, &config, expected);
    let sup = fx.supervisor();
    sup.reconcile_once().await;
    let snapshot = &sup.snapshots()[0].1;
    assert_eq!(snapshot.state, BridgeState::AccessRefused);
    let (code, facts) = super::status::split_detail(snapshot.detail.as_deref());
    assert_eq!(code.as_deref(), Some("secret_missing"));
    assert_eq!(facts.as_deref(), Some("secret=password"));
    assert!(sup.running_pumps().is_empty());
    assert_eq!(fx.factory.connects(), 0, "nothing was dialled");

    // With the password set, it runs.
    set_secret(&fx, "hunter2");
    assert!(tick_until(&sup, || sup.running_pumps().len() == 1).await);
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_counters_of_a_route_survive_an_edit_of_the_bridge() {
    let fx = Fixture::new(&[("t.cnt", 1)], vec![RouteSpec::out("t.cnt")], true);
    fx.publish("t.cnt", Some(0), &["a", "b", "c"]);
    let sup = fx.supervisor();
    assert!(
        tick_until(&sup, || {
            sup.stats_of(&fx.routes[0].route_id)
                .is_some_and(|s| s.msgs.load(Ordering::Relaxed) == 3)
        })
        .await
    );

    // An edit that restarts the bridge (a generation change).
    let (mut config, expected) = current_config(&fx);
    config.environment = fx.row.environment.clone();
    config
        .endpoint
        .insert("keepalive_s".to_string(), serde_json::json!(30));
    save_config(&fx, &config, expected);
    fx.publish("t.cnt", Some(0), &["d"]);
    assert!(
        tick_until(&sup, || {
            sup.stats_of(&fx.routes[0].route_id)
                .is_some_and(|s| s.msgs.load(Ordering::Relaxed) == 4)
        })
        .await
    );
    sup.close(Duration::from_secs(2)).await;
}

// ---------------------------------------------------------------------------
// exported metrics (PLAN-M5-MOSTKI 5.5)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exported_counters_never_go_backwards_when_a_route_or_the_bridge_goes() {
    let fx = Fixture::new(
        &[("t.m1", 1), ("t.m2", 1)],
        vec![RouteSpec::out("t.m1"), RouteSpec::out("t.m2")],
        true,
    );
    fx.publish("t.m1", Some(0), &["a", "b"]);
    fx.publish("t.m2", Some(0), &["c"]);
    let sup = supervisor_without_sweep(&fx);
    assert!(tick_until(&sup, || sup.metrics().bridge_out_msgs_total == 3).await);
    let started = sup.metrics();
    assert_eq!(started.bridges_configured, 1);
    assert_eq!(started.bridges_running, 1);
    assert_eq!(started.bridges_failing, 0);
    assert_eq!(started.bridge_out_bytes_total, 3, "one byte per payload");

    // The first route is removed: its pump and its counters are dropped, and
    // what it sent still counts. The second route goes on counting on top.
    let (mut config, expected) = current_config(&fx);
    let gone_route = fx.routes[0].route_id.clone();
    config.routes.retain(|r| r.route_id != gone_route);
    save_config(&fx, &config, expected);
    let last = std::cell::Cell::new(started.bridge_out_msgs_total);
    assert!(
        tick_until(&sup, || {
            let now = sup.metrics().bridge_out_msgs_total;
            assert!(now >= last.get(), "went back from {} to {now}", last.get());
            last.set(now);
            sup.stats_of(&gone_route).is_none()
        })
        .await
    );
    fx.publish("t.m2", Some(0), &["d"]);
    assert!(
        tick_until(&sup, || sup.metrics().bridge_out_msgs_total >= 4).await,
        "2 of the removed route + 2 of the one that stays"
    );
    assert_eq!(sup.metrics().bridge_out_msgs_total, 4);
    assert_eq!(sup.metrics().bridge_out_bytes_total, 4);

    // The bridge is deleted: nothing counted so far disappears with it.
    super::store::delete_bridge(
        &fx.db,
        INSTANCE,
        ORG,
        &fx.row.bridge_id,
        super::store::Actor::default(),
    )
    .expect("delete bridge");
    assert!(tick_until(&sup, || sup.metrics().bridges_configured == 0).await);
    let after = sup.metrics();
    assert_eq!(after.bridge_out_msgs_total, 4);
    assert_eq!(after.bridge_out_bytes_total, 4);
    assert_eq!((after.bridges_running, after.bridges_failing), (0, 0));
    sup.close(Duration::from_secs(2)).await;
    assert_eq!(sup.metrics().bridge_out_msgs_total, 4, "also after close");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pump_restart_keeps_the_exported_counters_and_a_new_supervisor_with_the_same_ledger_continues(
) {
    let fx = Fixture::new(&[("t.rs", 1)], vec![RouteSpec::out("t.rs")], true);
    fx.publish("t.rs", Some(0), &["a", "b", "c"]);
    let ledger = std::sync::Arc::new(super::metrics::BridgeLedger::default());
    let build = || {
        super::supervisor::BridgeSupervisor::new_with_ledger(
            fx.svc.clone(),
            fx.factory.clone(),
            Some(std::sync::Arc::new(crate::crypto::SettingsCipher::new(
                &[7u8; 32],
            ))),
            fx.clock.clone(),
            super::test_support::fast_supervisor_config(),
            ledger.clone(),
        )
    };
    let first = build();
    assert!(tick_until(&first, || first.metrics().bridge_out_msgs_total == 3).await);
    first.close(Duration::from_secs(2)).await;
    drop(first);

    // Another supervisor of the same instance (the instance was disabled and
    // enabled again): its pumps start with fresh stats, the totals go on.
    let second = build();
    fx.publish("t.rs", Some(0), &["d"]);
    assert!(tick_until(&second, || second.metrics().bridge_out_msgs_total >= 4).await);
    assert_eq!(second.metrics().bridge_out_msgs_total, 4);
    second.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn errors_reconnects_and_dead_letters_of_an_out_route_are_exported() {
    let fx = Fixture::new(&[("t.err", 1)], vec![RouteSpec::out("t.err")], true);
    fx.driver
        .script_send(SendScript::Fail(DriverError::transient(
            "connection_lost",
            "peer reset",
        )));
    fx.driver.script_send(SendScript::Outcomes(vec![
        SendOutcome::Delivered,
        SendOutcome::Permanent("rejected by the broker".to_string()),
        SendOutcome::Delivered,
    ]));
    // The retry offers the poison record alone: ok2 was taken the first time.
    fx.driver
        .script_send(SendScript::Outcomes(vec![SendOutcome::Permanent(
            "rejected by the broker".to_string(),
        )]));
    fx.publish("t.err", Some(0), &["ok0", "poison", "ok2"]);
    let sup = supervisor_without_sweep(&fx);
    assert!(
        tick_until(&sup, || committed_in_group(&fx, 0, "t.err") == 3
            && sup.metrics().bridge_out_msgs_total == 2)
        .await
    );
    let m = sup.metrics();
    assert!(m.bridge_delivery_errors_total >= 1, "{m:?}");
    assert!(m.bridge_reconnects_total >= 1, "{m:?}");
    assert_eq!(m.bridge_dlq_total, 1, "{m:?}");
    assert_eq!(
        m.bridge_out_msgs_total, 2,
        "the poison record is committed but was not delivered"
    );
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_out_lag_in_seconds_is_the_age_of_the_record_that_waits_for_delivery() {
    let fx = Fixture::new(&[("t.age", 1)], vec![RouteSpec::out("t.age")], true);
    // The send takes 3 s: the record is in the pump's hands and grows older.
    fx.driver
        .script_send(SendScript::Delay(Duration::from_millis(3000)));
    fx.publish("t.age", Some(0), &["waiting"]);
    let sup = fx.supervisor();
    assert!(
        tick_until(&sup, || sup.metrics().bridge_out_lag_seconds_max >= 2).await,
        "the age of the undelivered record is exported"
    );
    assert!(
        tick_until(&sup, || {
            let m = sup.metrics();
            m.bridge_out_msgs_total == 1 && m.bridge_out_lag_seconds_max == 0
        })
        .await,
        "delivered: nothing waits any more"
    );
    sup.close(Duration::from_secs(2)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_bridge_that_is_switched_off_or_refused_is_counted_but_only_the_refused_one_fails() {
    let fx = Fixture::new(&[("t.st", 1)], vec![RouteSpec::out("t.st")], true);
    let sup = fx.supervisor();
    assert!(tick_until(&sup, || sup.metrics().bridges_running == 1).await);

    crate::db::repository::set_api_key_active(&fx.db, fx.key_uid(), false).expect("disable key");
    assert!(tick_until(&sup, || sup.metrics().bridges_failing == 1).await);
    let m = sup.metrics();
    assert_eq!((m.bridges_configured, m.bridges_running), (1, 0));
    sup.close(Duration::from_secs(2)).await;
}
