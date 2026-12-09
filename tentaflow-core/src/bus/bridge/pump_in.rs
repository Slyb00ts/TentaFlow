// =============================================================================
// File: bus/bridge/pump_in.rs - an external system to TentaBus
// =============================================================================
// PLAN-M5-MOSTKI section 14.5. One pump per route, on the leader of partition
// 0 of the target topic (the supervisor starts it after the role has been
// stable for a second). Writes to other partitions are forwarded by the
// engine, which no longer answers `NotLeader` for them, so the pump checks the
// role of partition 0 itself: before it takes a batch to TentaBus and again
// right before it tells the source the batch is safe. The second check also
// compares the epoch the batch was written under: a role that was lost and
// regained in between is a different leadership. A node that has just lost
// the role neither publishes nor acknowledges: the source redelivers to the
// new leader, a duplicate at worst.
//
// Order. The messages of a batch are resolved strictly in the order received,
// and the source is told about a contiguous prefix only:
//   written, deduplicated, dropped by the route, dropped by the loop guard
//                  -> acknowledged
//   quarantined to the DLQ -> rejected
//   anything that failed   -> the walk stops there; that message and every
//                  later one stay in `pending` and are tried again, in the
//                  same order, before the next `receive` (so nothing is
//                  published or acknowledged past an unresolved message, and a
//                  source with a bounded window is never asked for more than
//                  `max_inflight_bytes` at a time).
// The acknowledgements go out in runs of the same kind (ack, reject, ack...),
// in received order.
// =============================================================================

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;

use crate::bus::producer::ProducerIdentity;
use crate::bus::{BusServiceError, PartitionRole, PublishRecord, RecordFate, RejectMode};

use super::backoff::Backoff;
use super::driver::{
    AckToken, BridgeDriver, DriverRoute, EpochCheck, ErrorScope, InMessage, ReceiveLimits,
    StreamSeq,
};
use super::mapping::{map_in, InMapped, RejectChoice, EXTERNAL_PREFIX};
use super::pump::PumpEnv;
use super::status::BridgeState;

/// One lock per route, held while a batch is written to the topic and
/// acknowledged. A pump that is retired while it is inside the (synchronous,
/// not cancellable) publish cannot be stopped, and its successor may start
/// before it has ended: the successor waits here for the retired one to
/// finish its batch, so the two never write one route at the same time.
fn route_locks() -> &'static dashmap::DashMap<String, Arc<tokio::sync::Mutex<()>>> {
    static LOCKS: std::sync::OnceLock<dashmap::DashMap<String, Arc<tokio::sync::Mutex<()>>>> =
        std::sync::OnceLock::new();
    LOCKS.get_or_init(dashmap::DashMap::new)
}

fn route_lock(env: &PumpEnv) -> Arc<tokio::sync::Mutex<()>> {
    route_locks()
        .entry(format!("{}/{}", env.bridge_id, env.route.route_id))
        .or_default()
        .clone()
}

/// The route is gone for good (removed from the bridge, or the bridge is):
/// its lock is not needed again.
pub fn forget_route_lock(bridge_id: &str, route_id: &str) {
    route_locks().remove(&format!("{bridge_id}/{route_id}"));
}

/// What became of one message of the walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    Ack,
    Reject,
}

/// The epoch this node leads partition 0 under, `None` when it does not lead.
fn leader_epoch(env: &PumpEnv) -> Option<u32> {
    match env.svc.partition_role(&env.ctx.org_id, &env.route.topic, 0) {
        PartitionRole::Leader { epoch } => Some(epoch),
        _ => None,
    }
}

/// Messages taken from the source and not yet resolved, with the connection
/// they belong to (their tokens mean nothing on another one).
struct Pending {
    driver: Arc<dyn BridgeDriver>,
    messages: Vec<InMessage>,
}

pub async fn run(env: PumpEnv) {
    let mut backoff = Backoff::new();
    let route = env.driver_route();
    let mut pending: Option<Pending> = None;
    // Whether the source may hold unacknowledged messages for this route that
    // a `release` has to give back.
    let mut holding: Option<Arc<dyn BridgeDriver>> = None;

    while !env.cancelled() {
        if leader_epoch(&env).is_none() {
            pending = None;
            give_back(&mut holding, &route).await;
            env.set_state(
                BridgeState::Idle,
                Some("this node does not lead partition 0 of the topic"),
            );
            if env.sleep(env.timings.idle).await {
                break;
            }
            continue;
        }
        let driver = match env.conn.get().await {
            Ok(driver) => driver,
            Err(e) => {
                pending = None;
                holding = None;
                env.note_connect_error(&e);
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
        };
        backoff.note_connected(env.clock.now());
        // Tokens of an older connection are void: the source redelivers them.
        if pending
            .as_ref()
            .is_some_and(|p| !Arc::ptr_eq(&p.driver, &driver))
        {
            pending = None;
        }

        if pending.is_none() {
            let limits = ReceiveLimits {
                max_messages: env.limits.max_batch_msgs,
                max_bytes: env.limits.max_inflight_bytes,
                wait: env.timings.receive_wait,
            };
            match driver.receive(&route, limits).await {
                Ok(messages) => {
                    env.conn.note_ok();
                    // Messages, or a route the source says is established,
                    // prove the cause of an old error is gone; an empty batch
                    // from a client that is still connecting proves nothing.
                    let fault = driver.route_fault(&route);
                    if fault.is_none() && (!messages.is_empty() || driver.route_ready(&route)) {
                        env.stats.clear_error_if(ErrorScope::Route);
                    }
                    env.set_state(BridgeState::Running, None);
                    // The route holds a session from its first receive on,
                    // empty or not: it is given back when the lead goes or the
                    // pump ends.
                    holding = Some(driver.clone());
                    let dropped = driver.take_dropped(&route);
                    if dropped > 0 {
                        env.stats.record_error(
                            "source_dropped",
                            &format!(
                                "{dropped} messages were dropped at the source: the topic did \
                                 not keep up, or they no longer match the route's filters"
                            ),
                            env.now_ms(),
                        );
                    }
                    // A fault that goes on beside the session proves nothing
                    // is cured, and is counted once, when it first shows.
                    if let Some(fault) = fault {
                        env.stats.hold_fault(
                            &fault.code,
                            &fault.message,
                            fault.scope,
                            env.now_ms(),
                        );
                    }
                    let gap = driver.take_gap(&route);
                    if gap > 0 {
                        env.stats.note_data_gap(
                            "source_gap",
                            gap,
                            &format!(
                                "{gap} messages were removed from the source by its retention \
                                 before the route read them"
                            ),
                            env.now_ms(),
                        );
                    }
                    env.stats
                        .set_source_positions(driver.source_positions(&route));
                    env.stats.set_cursor_reset(driver.cursor_reset(&route));
                    env.stats.set_session_epoch(driver.cursor_epoch(&route));
                    if messages.is_empty() {
                        continue;
                    }
                    pending = Some(Pending {
                        driver: driver.clone(),
                        messages,
                    });
                }
                Err(e) => {
                    // A failure of this route alone (a refused subscription)
                    // leaves the connection and the other routes running.
                    if e.scope == ErrorScope::Connection {
                        env.conn.invalidate(&driver).await;
                    }
                    holding = None;
                    env.note_driver_error(&e);
                    let wait = env.backoff_delay(&mut backoff);
                    if env.sleep(wait).await {
                        break;
                    }
                    continue;
                }
            }
        }
        let Some(mut batch) = pending.take() else {
            continue;
        };

        // The role this batch is written under; checked again before the ack.
        let Some(epoch) = leader_epoch(&env) else {
            give_back(&mut holding, &route).await;
            continue;
        };
        let lock = route_lock(&env);
        let route_guard = tokio::select! {
            guard = lock.lock() => guard,
            _ = env.cancel.cancelled() => break,
        };
        let inflight: usize = batch.messages.iter().map(|m| m.payload.len()).sum();
        env.stats
            .inflight_bytes
            .store(inflight as u64, Ordering::Relaxed);
        let walk = resolve_in_order(&env, driver.as_ref(), &route, &batch.messages).await;
        env.stats.inflight_bytes.store(0, Ordering::Relaxed);

        if leader_epoch(&env) != Some(epoch) {
            // Written (perhaps), not acknowledged: whoever leads now gets the
            // redelivery.
            give_back(&mut holding, &route).await;
            continue;
        }
        let resolved_count = walk.resolved.len();
        let mut ack_failed = false;
        for (kind, tokens) in runs(&walk.resolved, &batch.messages) {
            let answer = match kind {
                Resolved::Ack => driver.ack(&route, &tokens).await,
                Resolved::Reject => driver.reject(&route, &tokens).await,
            };
            if let Err(e) = answer {
                // Written but not acknowledged: the source redelivers and the
                // topic sees a duplicate (at-least-once). The tokens of this
                // connection are void with it.
                if e.scope == ErrorScope::Connection {
                    env.conn.invalidate(&driver).await;
                }
                holding = None;
                env.note_driver_error(&e);
                ack_failed = true;
                break;
            }
        }
        drop(route_guard);
        env.stats
            .set_source_positions(driver.source_positions(&route));
        env.stats.set_cursor_reset(driver.cursor_reset(&route));
        env.stats.set_session_epoch(driver.cursor_epoch(&route));
        if ack_failed {
            let wait = env.backoff_delay(&mut backoff);
            if env.sleep(wait).await {
                break;
            }
            continue;
        }
        batch.messages.drain(..resolved_count);
        if batch.messages.is_empty() {
            continue;
        }
        // The unresolved tail is tried again, in order, before anything new;
        // until then the status says so instead of "running".
        env.set_state(
            BridgeState::Reconnecting,
            Some("writing to the topic was refused; retrying in order"),
        );
        pending = Some(batch);
        let wait = env.backoff_delay(&mut backoff);
        if env.sleep(wait).await {
            break;
        }
    }
    // The route stops reading; the connection is the supervisor's to close.
    give_back(&mut holding, &route).await;
}

async fn give_back(holding: &mut Option<Arc<dyn BridgeDriver>>, route: &DriverRoute) {
    if let Some(driver) = holding.take() {
        driver.release(route).await;
    }
}

/// Consecutive tokens of the same kind, in received order.
fn runs(resolved: &[Resolved], messages: &[InMessage]) -> Vec<(Resolved, Vec<AckToken>)> {
    let mut out: Vec<(Resolved, Vec<AckToken>)> = Vec::new();
    for (kind, message) in resolved.iter().zip(messages) {
        match out.last_mut() {
            Some((last, tokens)) if last == kind => tokens.push(message.token),
            _ => out.push((*kind, vec![message.token])),
        }
    }
    out
}

/// What the walk of one batch produced: the resolution of the leading
/// messages that were handled, in order. A message after the first failure is
/// never resolved.
struct Walk {
    resolved: Vec<Resolved>,
}

enum Planned {
    Publish(PublishRecord),
    Loop,
    /// The payload is above what the route (or the topic, and so its dead
    /// letters) takes. The record is the message WITHOUT its payload.
    Oversize(PublishRecord, String),
    /// The route's mapping cannot read this message.
    Unreadable(PublishRecord, String),
}

/// Maps the messages, writes them in order and resolves a contiguous prefix.
async fn resolve_in_order(
    env: &PumpEnv,
    driver: &dyn BridgeDriver,
    route: &DriverRoute,
    messages: &[InMessage],
) -> Walk {
    let topic = env.route.topic.as_str();
    let now = env.now_ms();
    // The dead letters of a topic inherit its payload limit, so a message the
    // topic refuses cannot be quarantined with its payload either.
    let max = env
        .svc
        .topic_max_inline_bytes(&env.ctx.org_id, topic)
        .map_or(env.limits.max_msg_bytes, |topic_max| {
            topic_max.min(env.limits.max_msg_bytes)
        });
    let plan: Vec<Planned> = messages
        .iter()
        .map(|message| {
            if message.payload.len() > max {
                return oversize(message, now, max);
            }
            match map_in(message, topic, &env.identity, &env.route.mapping, now) {
                Ok(InMapped::Publish(record)) if record.payload.len() > max => {
                    oversize(message, now, max)
                }
                Ok(InMapped::Publish(mut record)) => {
                    record.seq = message.stream.as_ref().map(|stream| stream.seq);
                    Planned::Publish(record)
                }
                Ok(InMapped::Loop(_)) => Planned::Loop,
                Err(e) => Planned::Unreadable(raw_record(message, now), e.to_string()),
            }
        })
        .collect();

    let mode = match env.route.mapping.on_reject {
        RejectChoice::Quarantine => RejectMode::Quarantine,
        RejectChoice::Drop => RejectMode::Drop,
    };
    let mut resolved: Vec<Resolved> = Vec::with_capacity(plan.len());
    let mut i = 0;
    while i < plan.len() {
        match &plan[i] {
            Planned::Loop => {
                env.stats.loop_dropped.fetch_add(1, Ordering::Relaxed);
                resolved.push(Resolved::Ack);
                i += 1;
            }
            Planned::Oversize(stripped, reason) => {
                if mode == RejectMode::Drop {
                    env.stats.dropped.fetch_add(1, Ordering::Relaxed);
                    env.stats
                        .record_error("payload_too_large", reason, env.now_ms());
                    resolved.push(Resolved::Ack);
                    i += 1;
                    continue;
                }
                match quarantine(env, topic, "payload_too_large", reason, stripped.clone()).await {
                    Some(Ok(())) => {
                        env.stats.rejected.fetch_add(1, Ordering::Relaxed);
                        env.stats
                            .record_error("payload_too_large", reason, env.now_ms());
                        resolved.push(Resolved::Reject);
                        i += 1;
                    }
                    _ => {
                        env.stats
                            .record_error("payload_too_large", reason, env.now_ms());
                        break;
                    }
                }
            }
            Planned::Unreadable(raw, reason) => {
                match quarantine(env, topic, "mapping", reason, raw.clone()).await {
                    Some(Ok(())) => {
                        env.stats.note_rejection("mapping", reason, env.now_ms());
                        resolved.push(Resolved::Reject);
                        i += 1;
                    }
                    _ => {
                        env.stats.record_error("mapping", reason, env.now_ms());
                        break;
                    }
                }
            }
            Planned::Publish(_) => {
                // The run of consecutive publishable messages goes in one call.
                let end = plan[i..]
                    .iter()
                    .position(|p| !matches!(p, Planned::Publish(_)))
                    .map_or(plan.len(), |n| i + n);
                let mut start = i;
                let mut stopped = false;
                while start < end && !stopped {
                    // One call per stream: the records of a Kafka partition are
                    // numbered by their offsets, and the topic skips the ones
                    // it already has from that stream.
                    let sub_end = stream_run_end(messages, start, end);
                    let records: Vec<PublishRecord> = plan[start..sub_end]
                        .iter()
                        .filter_map(|p| match p {
                            Planned::Publish(r) => Some(r.clone()),
                            _ => None,
                        })
                        .collect();
                    let bytes: u64 = records.iter().map(|r| r.payload.len() as u64).sum();
                    let write = env
                        .svc
                        .publish_each_quarantining(
                            &env.ctx,
                            topic,
                            records,
                            producer_identity(&messages[start]),
                            mode,
                            &env.dlq_origin("in"),
                        )
                        .await;
                    let mut written = 0u64;
                    let resolved_before = resolved.len();
                    for fate in &write.fates {
                        match fate {
                            RecordFate::Accepted => {
                                written += 1;
                                env.stats.clear_error_if(ErrorScope::Route);
                                resolved.push(Resolved::Ack);
                            }
                            RecordFate::Dropped => {
                                env.stats.dropped.fetch_add(1, Ordering::Relaxed);
                                resolved.push(Resolved::Ack);
                            }
                            RecordFate::Quarantined => {
                                env.stats.note_rejection(
                                    "bridge_rejected",
                                    "the topic refused the message; it is in the unprocessed ones",
                                    env.now_ms(),
                                );
                                resolved.push(Resolved::Reject);
                            }
                            RecordFate::Failed(error) => {
                                note_publish_error(env, error);
                                stopped = true;
                                break;
                            }
                            RecordFate::NotAttempted => {
                                stopped = true;
                                break;
                            }
                        }
                    }
                    if write.fenced > 0 {
                        // The lead lost meanwhile: whoever leads now reads these
                        // again, and nothing here is a fault of the route.
                        if leader_epoch(env).is_none() {
                            resolved.truncate(resolved_before);
                            stopped = true;
                            break;
                        }
                        // Fenced says the source stream moved to a newer
                        // epoch. Nothing of the source says so: do not
                        // acknowledge what was not written for it.
                        let fenced_epoch = messages[start].stream.as_ref().map_or(0, |s| s.epoch);
                        let checked = driver.epoch_moved(route, fenced_epoch).await;
                        if checked == EpochCheck::Unknown {
                            // The cursor cannot be read, so a move cannot
                            // be told from a regression: keep the messages
                            // at the source and ask again, with no fault.
                            resolved.truncate(resolved_before);
                            stopped = true;
                            break;
                        }
                        if checked == EpochCheck::Regressed {
                            env.stats.hold_fault(
                                "epoch_regressed",
                                "the topic holds marks of a newer epoch than the route's cursor; \
                                 the messages are kept at the source",
                                ErrorScope::Route,
                                env.now_ms(),
                            );
                            resolved.truncate(resolved_before);
                            stopped = true;
                            break;
                        }
                        env.stats
                            .fenced
                            .fetch_add(u64::from(write.fenced), Ordering::Relaxed);
                        written = written.saturating_sub(u64::from(write.fenced));
                    }
                    if write.deduplicated > 0 {
                        env.stats
                            .deduplicated
                            .fetch_add(u64::from(write.deduplicated), Ordering::Relaxed);
                        written = written.saturating_sub(u64::from(write.deduplicated));
                    }
                    env.stats.record_ok(written, bytes, env.now_ms());
                    start = sub_end;
                }
                if stopped {
                    break;
                }
                i = end;
            }
        }
    }
    Walk { resolved }
}

/// The end of the run that starts at `start` and comes from one stream of the
/// source (or from none), within `..end`.
fn stream_run_end(messages: &[InMessage], start: usize, end: usize) -> usize {
    let first = messages[start].stream.as_ref();
    let mut at = start + 1;
    while at < end && same_stream(first, messages[at].stream.as_ref()) {
        at += 1;
    }
    at
}

fn same_stream(a: Option<&StreamSeq>, b: Option<&StreamSeq>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.epoch == b.epoch
                && (Arc::ptr_eq(&a.producer_id, &b.producer_id) || a.producer_id == b.producer_id)
        }
        _ => false,
    }
}

/// What the topic keys the marks of the stream `first` belongs to by. The
/// numbers travel on the records (`PublishRecord::seq`), not here.
fn producer_identity(first: &InMessage) -> Option<ProducerIdentity> {
    first.stream.as_ref().map(|stream| ProducerIdentity {
        producer_id: stream.producer_id.to_string(),
        epoch: stream.epoch,
        base_seq: stream.seq,
    })
}

fn note_publish_error(env: &PumpEnv, error: &BusServiceError) {
    env.stats.record_fault(
        "publish",
        &error.to_string(),
        ErrorScope::Route,
        env.now_ms(),
    );
}

async fn quarantine(
    env: &PumpEnv,
    topic: &str,
    underlying: &str,
    reason: &str,
    record: PublishRecord,
) -> Option<Result<(), BusServiceError>> {
    // On this thread, like the publish: a task that is aborted while the write
    // is under way must not give up the route's lock before the write ends
    // (a spawned blocking task would go on after its waiter was dropped).
    let origin = env.dlq_origin("in");
    Some(tokio::task::block_in_place(|| {
        crate::bus::dlq::with_bridge_origin(&origin, || {
            env.svc
                .quarantine_rejected(&env.ctx, topic, underlying, reason, &record)
        })
    }))
}

/// The dead letter of a message too large to keep: its headers and size, not
/// its payload (the dead letters of a topic take no more than the topic).
fn oversize(message: &InMessage, now_ms: i64, max: usize) -> Planned {
    let size = message.payload.len();
    let mut record = raw_record(message, now_ms);
    record.payload = Bytes::new();
    record.headers.push((
        format!("{EXTERNAL_PREFIX}payload_size"),
        Bytes::from(size.to_string()),
    ));
    Planned::Oversize(
        record,
        format!("payload_too_large: {size} bytes, the limit is {max}"),
    )
}

/// The message as it came, for the dead letter of one the mapping cannot
/// read. Foreign `tf` names are prefixed like any other external header.
fn raw_record(message: &InMessage, now_ms: i64) -> PublishRecord {
    let mut headers: Vec<(String, Bytes)> = message
        .headers
        .iter()
        .map(|(k, v)| {
            if k.to_ascii_lowercase().starts_with("tf") {
                (format!("{EXTERNAL_PREFIX}{k}"), v.clone())
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect();
    headers.push((
        format!("{EXTERNAL_PREFIX}source"),
        Bytes::from(message.source.clone()),
    ));
    headers.push((
        format!("{EXTERNAL_PREFIX}src_id"),
        Bytes::from(message.src_id.clone()),
    ));
    PublishRecord {
        key: message.key.clone(),
        headers,
        payload: message.payload.clone(),
        timestamp_ms: now_ms,
        schema_id: 0,
        seq: None,
    }
}
