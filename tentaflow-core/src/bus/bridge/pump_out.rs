// =============================================================================
// File: bus/bridge/pump_out.rs - TentaBus to an external system
// =============================================================================
// PLAN-M5-MOSTKI section 14.5. One pump per route on every node that can run
// bridges. It reads only the partitions this node leads
// (`open_consumer_scoped(.., Some(&led))`, the set looked at again every
// iteration), sends in order, and commits only the contiguous prefix of what
// the external system took:
//
//   delivered            moves the prefix on
//   transient / Err      stops that partition at the record; the offset does
//                        not move, the backlog grows in TentaBus (retention is
//                        the buffer); the consumer is reopened from the
//                        committed offset after the wait
//   permanent            the prefix is committed first (the engine advances
//                        the group past a poison record only when the group
//                        stands exactly at it), then `note_delivery_failure`
//                        counts the attempt; when attempts are used up the
//                        record is in the DLQ and the walk goes on after it
//
// A `ConsumerHandle` never returns a record twice, so a pump that leaves
// anything unresolved drops the handle: the next one starts at the committed
// offset and the unresolved records come again.
// =============================================================================

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::bus::dlq::{DlqOutcome, DlqReason};
use crate::bus::groups::CommitMode;
use crate::bus::{
    BusServiceError, ConsumerConfig, ConsumerHandle, FetchedBatch, FetchedRecordMeta,
    TopicPartition,
};

use super::backoff::Backoff;
use super::driver::{DriverError, SendOutcome};
use super::mapping::{map_out, record_loop_verdict, LoopVerdict};
use super::pump::{blocking, PumpEnv, FETCH_MAX_BYTES};
use super::status::BridgeState;

/// What became of one fetched record.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fate {
    Delivered,
    Transient(String),
    Permanent(String),
}

struct Open {
    handle: Arc<ConsumerHandle>,
    led: Vec<u32>,
}

/// The result of settling one batch.
#[derive(Debug, Default)]
struct Settled {
    /// Every record is delivered or dead-lettered and committed.
    complete: bool,
    /// The wait the engine asked for after a counted failed attempt.
    retry_wait: Option<Duration>,
    delivered: u64,
    delivered_bytes: u64,
}

/// The longest pause between two looks at an idle topic.
const IDLE_POLL_CAP: Duration = Duration::from_secs(1);

pub async fn run(env: PumpEnv) {
    let mut backoff = Backoff::new();
    let mut open: Option<Open> = None;
    let mut lag_at = std::time::Instant::now();
    let mut empty_rounds = 0u32;
    let org = env.ctx.org_id.clone();
    let topic = env.route.topic.clone();
    let group = env.group();
    let driver_route = env.driver_route();

    while !env.cancelled() {
        // What this node leads of the topic, looked at every round: a lost
        // lead ends the reading at once, a gained one starts it.
        let led = match env.svc.led_partitions(&org, &topic) {
            Ok(led) => led,
            Err(BusServiceError::TopicNotFound { .. }) => {
                open = None;
                env.stats
                    .record_error("topic_missing", "the topic does not exist", env.now_ms());
                env.set_state(BridgeState::ConfigInvalid, Some("the topic does not exist"));
                if env.sleep(env.timings.idle).await {
                    break;
                }
                continue;
            }
            Err(e) => {
                open = None;
                env.stats
                    .record_error("topic", &e.to_string(), env.now_ms());
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
        };
        if led.is_empty() {
            open = None;
            env.set_state(
                BridgeState::Idle,
                Some("this node leads no partition of the topic"),
            );
            if env.sleep(env.timings.idle).await {
                break;
            }
            continue;
        }

        // The external connection comes before the first read: while it is
        // down nothing is fetched and the backlog stays in TentaBus.
        let driver = match env.conn.get().await {
            Ok(driver) => driver,
            Err(e) => {
                env.note_connect_error(&e);
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
        };
        backoff.note_connected(env.clock.now());

        if open.as_ref().is_none_or(|o| o.led != led) {
            open = None;
            let svc = env.svc.clone();
            let ctx = env.ctx.clone();
            let (group, topic, only) = (group.clone(), topic.clone(), led.clone());
            let opened = blocking(move || {
                svc.open_consumer_scoped(
                    &ctx,
                    &group,
                    &[topic],
                    ConsumerConfig {
                        commit_mode: CommitMode::Explicit,
                    },
                    Some(&only),
                )
            })
            .await;
            match opened {
                Some(Ok(handle)) => {
                    // A group that has never committed starts where the route
                    // was added, not at the first record the topic ever had.
                    let created_at = env.route.created_at_ms;
                    let starting = Arc::new(handle);
                    let begin = starting.clone();
                    match blocking(move || begin.start_new_partitions_at(created_at)).await {
                        Some(Ok(())) => {}
                        Some(Err(e)) => {
                            note_open_error(&env, &e);
                            let wait = env.backoff_delay(&mut backoff);
                            if env.sleep(wait).await {
                                break;
                            }
                            continue;
                        }
                        None => continue,
                    }
                    open = Some(Open {
                        handle: starting,
                        led: led.clone(),
                    });
                }
                Some(Err(e)) => {
                    note_open_error(&env, &e);
                    let wait = env.backoff_delay(&mut backoff);
                    if env.sleep(wait).await {
                        break;
                    }
                    continue;
                }
                None => {
                    // The blocking task panicked: not a hot loop.
                    let wait = env.backoff_delay(&mut backoff);
                    if env.sleep(wait).await {
                        break;
                    }
                    continue;
                }
            }
        }
        let Some(current) = open.as_ref() else {
            continue;
        };
        let handle = current.handle.clone();

        let max_bytes = FETCH_MAX_BYTES.min(env.limits.max_inflight_bytes);
        let max_records = env.limits.max_batch_msgs;
        let wait_ms = env.timings.fetch_wait_ms;
        let fetching = handle.clone();
        let fetched = blocking(move || fetching.fetch_up_to(max_bytes, max_records, wait_ms)).await;
        let batch = match fetched {
            Some(Ok(batch)) => batch,
            Some(Err(BusServiceError::GroupPaused { .. })) => {
                env.set_state(BridgeState::PausedByAdmin, None);
                if env.sleep(env.timings.paused).await {
                    break;
                }
                continue;
            }
            Some(Err(BusServiceError::OffsetOutOfRange {
                topic,
                partition,
                requested,
                earliest,
                ..
            })) => {
                // Retention overtook the pump: skip the gap, count it.
                env.stats.note_data_gap(
                    earliest.saturating_sub(requested),
                    &format!("records of '{topic}'/{partition} were removed by retention"),
                    env.now_ms(),
                );
                let seeking = handle.clone();
                let _ = blocking(move || seeking.seek_to_earliest(&topic, partition)).await;
                continue;
            }
            Some(Err(
                BusServiceError::NotLeader { .. } | BusServiceError::PartitionUnavailable { .. },
            )) => {
                // The lead moved: look at what is led now before anything else.
                open = None;
                if env.sleep(Duration::from_millis(50)).await {
                    break;
                }
                continue;
            }
            Some(Err(e)) => {
                open = None;
                env.stats
                    .record_error("fetch", &e.to_string(), env.now_ms());
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
            None => {
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
        };
        env.set_state(BridgeState::Running, None);
        env.stats.head_ms.store(
            batch
                .records
                .iter()
                .map(|r| r.timestamp_ms)
                .filter(|ms| *ms > 0)
                .min()
                .unwrap_or(0),
            Ordering::Relaxed,
        );
        if lag_at.elapsed() >= env.timings.led_refresh {
            lag_at = std::time::Instant::now();
            if let Ok(lag) = handle.lag() {
                env.stats
                    .lag
                    .store(lag.iter().map(|(_, l)| *l).sum(), Ordering::Relaxed);
            }
        }
        if batch.records.is_empty() {
            // Nothing to read: wait on the runtime, not in a blocking thread.
            // The wait doubles with every empty round (up to 16 times the
            // poll, at most a second), so an idle route costs next to nothing;
            // the first record after a pause is picked up within that time.
            let wait = env
                .timings
                .fetch_poll
                .saturating_mul(1 << empty_rounds.min(4))
                .min(IDLE_POLL_CAP.max(env.timings.fetch_poll));
            empty_rounds = empty_rounds.saturating_add(1);
            if env.sleep(wait).await {
                break;
            }
            continue;
        }
        empty_rounds = 0;

        let (fates, connection_suspect) = send_batch(&env, &driver_route, &driver, &batch).await;
        if connection_suspect {
            env.conn.invalidate(&driver).await;
        }
        let settled = settle(&env, &handle, &group, &batch, &fates).await;
        env.stats.inflight_bytes.store(0, Ordering::Relaxed);
        env.stats
            .record_ok(settled.delivered, settled.delivered_bytes, env.now_ms());
        if settled.complete {
            env.stats.head_ms.store(0, Ordering::Relaxed);
            continue;
        }
        open = None;
        let wait = match settled.retry_wait {
            Some(wait) => wait,
            None => env.backoff_delay(&mut backoff),
        };
        if env.sleep(wait).await {
            break;
        }
    }
}

fn note_open_error(env: &PumpEnv, error: &BusServiceError) {
    match error {
        BusServiceError::PermissionDenied { .. } => {
            env.stats
                .record_error("access_denied", &error.to_string(), env.now_ms());
            env.set_state(
                BridgeState::ConfigInvalid,
                Some("the bridge key has no read right on the topic"),
            );
        }
        BusServiceError::EnvironmentMismatch { .. } => {
            env.stats
                .record_error("environment", &error.to_string(), env.now_ms());
            env.set_state(
                BridgeState::EnvironmentMismatch,
                Some("the topic belongs to another environment"),
            );
        }
        // A race with a lead that just moved resolves on the next round.
        BusServiceError::NotLeader { .. } => {}
        other => env
            .stats
            .record_error("open_consumer", &other.to_string(), env.now_ms()),
    }
}

/// Maps and sends a batch; one fate per fetched record, in order.
async fn send_batch(
    env: &PumpEnv,
    route: &super::driver::DriverRoute,
    driver: &Arc<dyn super::driver::BridgeDriver>,
    batch: &FetchedBatch,
) -> (Vec<Fate>, bool) {
    let mut fates: Vec<Option<Fate>> = vec![None; batch.records.len()];
    // Whether the connection is to be dropped: the driver said it is unusable
    // or left a message undelivered for a reason that may be the connection.
    // A broker's verdict on one message, or a failure of one route, is not.
    let mut suspect = false;
    let mut to_send = Vec::new();
    let mut inflight = 0u64;
    for (i, record) in batch.records.iter().enumerate() {
        match record_loop_verdict(record, &env.identity, &env.route.mapping) {
            LoopVerdict::Pass => {}
            _ => {
                // A record that came in through a bridge and has crossed the
                // hop limit (or came from this very bridge) stays here: it
                // counts as handled so the group moves on.
                env.stats.loop_dropped.fetch_add(1, Ordering::Relaxed);
                fates[i] = Some(Fate::Delivered);
                continue;
            }
        }
        if record.payload.len() > env.limits.max_msg_bytes {
            fates[i] = Some(Fate::Permanent(format!(
                "message of {} bytes exceeds the limit of {}",
                record.payload.len(),
                env.limits.max_msg_bytes
            )));
            continue;
        }
        match map_out(record, &env.identity, &env.route.mapping) {
            Ok(message) => {
                inflight += record.payload.len() as u64;
                to_send.push((i, message));
            }
            Err(e) => fates[i] = Some(Fate::Permanent(e.to_string())),
        }
    }
    env.stats.inflight_bytes.store(inflight, Ordering::Relaxed);
    if !to_send.is_empty() {
        let indices: Vec<usize> = to_send.iter().map(|(i, _)| *i).collect();
        let messages = to_send.into_iter().map(|(_, m)| m).collect::<Vec<_>>();
        match driver.send(route, messages).await {
            Ok(outcomes) if outcomes.len() == indices.len() => {
                env.conn.note_ok();
                for (i, outcome) in indices.into_iter().zip(outcomes) {
                    fates[i] = Some(match outcome {
                        SendOutcome::Delivered => Fate::Delivered,
                        SendOutcome::Transient(m) => {
                            suspect = true;
                            Fate::Transient(m)
                        }
                        SendOutcome::Retry(m) => Fate::Transient(m),
                        SendOutcome::Permanent(m) => Fate::Permanent(m),
                    });
                }
                if let Some(Fate::Transient(message)) = indices_first_transient(&fates) {
                    env.stats.record_error("send", &message, env.now_ms());
                    env.set_state(BridgeState::Reconnecting, Some(&message));
                }
            }
            Ok(_) => {
                let e = DriverError::transient(
                    "protocol",
                    "the driver answered for another number of messages",
                );
                suspect = true;
                env.note_driver_error(&e);
                for i in indices {
                    fates[i] = Some(Fate::Transient(e.message.clone()));
                }
            }
            Err(e) => {
                suspect = e.scope == super::driver::ErrorScope::Connection;
                env.note_driver_error(&e);
                for i in indices {
                    fates[i] = Some(Fate::Transient(e.message.clone()));
                }
            }
        }
    }
    let fates = fates
        .into_iter()
        .map(|f| f.unwrap_or_else(|| Fate::Transient("not sent".to_string())))
        .collect();
    (fates, suspect)
}

fn indices_first_transient(fates: &[Option<Fate>]) -> Option<Fate> {
    fates
        .iter()
        .flatten()
        .find(|f| matches!(f, Fate::Transient(_)))
        .cloned()
}

/// Commits the contiguous delivered prefix of every partition and settles
/// permanent failures (see the module doc for the order).
async fn settle(
    env: &PumpEnv,
    handle: &Arc<ConsumerHandle>,
    group: &str,
    batch: &FetchedBatch,
    fates: &[Fate],
) -> Settled {
    let mut by_partition: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, record) in batch.records.iter().enumerate() {
        by_partition.entry(record.partition).or_default().push(i);
    }
    let mut settled = Settled {
        complete: true,
        ..Settled::default()
    };
    for (partition, indices) in by_partition {
        let mut prefix: Option<u64> = None;
        for i in indices {
            let record = &batch.records[i];
            match &fates[i] {
                Fate::Delivered => {
                    prefix = Some(record.offset + 1);
                    settled.delivered += 1;
                    settled.delivered_bytes += record.payload.len() as u64;
                }
                Fate::Transient(_) => {
                    settled.complete = false;
                    break;
                }
                Fate::Permanent(message) => {
                    // The group must stand exactly at the poison record.
                    if let Some(offset) = prefix.take() {
                        if !commit(handle, &env.route.topic, partition, offset).await {
                            settled.complete = false;
                            return settled;
                        }
                    }
                    match report_failure(env, group, record, message).await {
                        Some(DlqOutcome::SentToDlq { .. }) => {
                            env.stats.note_rejection(
                                "bridge_delivery_failed",
                                message,
                                env.now_ms(),
                            );
                        }
                        Some(DlqOutcome::Retry { backoff_ms, .. }) => {
                            env.stats.record_error("delivery", message, env.now_ms());
                            let wait = Duration::from_millis(u64::from(backoff_ms))
                                / env.timings.backoff_divisor.max(1);
                            settled.retry_wait =
                                Some(settled.retry_wait.map_or(wait, |w| w.max(wait)));
                            settled.complete = false;
                            break;
                        }
                        _ => {
                            settled.complete = false;
                            break;
                        }
                    }
                }
            }
        }
        if let Some(offset) = prefix {
            if !commit(handle, &env.route.topic, partition, offset).await {
                settled.complete = false;
            }
        }
    }
    settled
}

async fn commit(handle: &Arc<ConsumerHandle>, topic: &str, partition: u32, offset: u64) -> bool {
    let handle = handle.clone();
    let tp = TopicPartition {
        topic: topic.to_string(),
        partition,
    };
    matches!(
        blocking(move || handle.commit(&[(tp, offset)])).await,
        Some(Ok(()))
    )
}

async fn report_failure(
    env: &PumpEnv,
    group: &str,
    record: &FetchedRecordMeta,
    message: &str,
) -> Option<DlqOutcome> {
    let svc = env.svc.clone();
    let ctx = env.ctx.clone();
    let (group, topic, record, message) = (
        group.to_string(),
        env.route.topic.clone(),
        record.clone(),
        message.to_string(),
    );
    let origin = env.dlq_origin("out");
    let outcome = blocking(move || {
        crate::bus::dlq::with_bridge_origin(&origin, || {
            svc.note_delivery_failure(
                &ctx,
                &group,
                &topic,
                record.partition,
                record.offset,
                &record,
                DlqReason::BridgeDeliveryFailed,
                &message,
            )
        })
    })
    .await?;
    match outcome {
        Ok(outcome) => Some(outcome),
        Err(e) => {
            env.stats
                .record_error("delivery_failure", &e.to_string(), env.now_ms());
            None
        }
    }
}
