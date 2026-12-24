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
//
// Preparing the next batch overlaps with writing this one, for a source that
// numbers its messages and can hold two batches unacknowledged
// (`BridgeDriver::receive_ahead`: Kafka). As soon as a batch is in hand the
// next one is received and mapped on another task while this one is written
// and acknowledged. Only that preparation overlaps: a batch is written and
// acknowledged only after the one before it is resolved, so the order of a
// source partition and "acknowledge only after the write" hold as before, and a
// batch that leaves an unresolved tail finishes that tail first. What is
// prepared is the received messages and their mapped records; authorization,
// the field policy, the pause of the route and the size limit of the topic are
// looked at by the write itself (the limit is compared again before a prepared
// batch is used, and the batch is mapped again when it changed). A pump that
// loses its lead, its connection or its place drops the prepared batch (the
// task is aborted) and gives the route back to the source, so nothing
// prepared outlives the conditions it was prepared under. The memory budget
// (`max_inflight_bytes`) covers both batches, so each receive asks for half.
//
// The records of one batch that come from different source streams (Kafka
// partitions) are first written side by side (`BusService::publish_lanes_whole`,
// one publish per run, for a topic that allows it): the order inside a stream
// is kept and nothing orders one stream against another. That phase only
// writes. Everything that can leave a side effect other than the record (a
// dead letter) is done by the walk in the order received, which ends at the
// first unresolved record, so a dead letter is never written behind a failure
// that makes the batch repeat. A record written behind a message that failed is
// not acknowledged; the marks of its stream make the repeat skip it.
// =============================================================================

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bytes::Bytes;

use crate::bus::producer::ProducerIdentity;
use crate::bus::{
    BridgeWrite, BusService, BusServiceError, LaneOutcome, PartitionRole, PublishRecord,
    RecordFate, RejectMode, StreamRun,
};

use crate::metrics::traffic::{self, TrafficKind};

use super::backoff::Backoff;
use super::driver::{
    AckToken, BridgeDriver, DriverError, DriverRoute, EpochCheck, ErrorScope, InMessage,
    ReceiveLimits, StreamSeq,
};
use super::mapping::{map_in, InMapped, RejectChoice, RouteMapping, WireIdentity, EXTERNAL_PREFIX};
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
    /// The records of `messages`, mapped ahead of the write; `None` when they
    /// are to be mapped when the batch is written (a tail that is tried again).
    plan: Option<Plan>,
    /// Per message: written by an earlier pass over this batch and counted
    /// then (a tail that is tried again does not write it, charge its quota or
    /// count it a second time). Dropped with the batch on a loss of the lead
    /// or of the connection.
    written: Vec<bool>,
}

/// The messages of a batch mapped to what is written for each, and the size
/// limit they were mapped under.
struct Plan {
    max: usize,
    items: Vec<Planned>,
}

/// What mapping a batch needs; made once per pump.
struct Planner {
    svc: Arc<BusService>,
    org_id: String,
    topic: String,
    identity: WireIdentity,
    mapping: RouteMapping,
    max_msg_bytes: usize,
}

impl Planner {
    /// The payload limit now: the dead letters of a topic inherit its limit,
    /// so a message the topic refuses cannot be quarantined with its payload
    /// either.
    fn max(&self) -> usize {
        self.svc
            .topic_max_inline_bytes(&self.org_id, &self.topic)
            .map_or(self.max_msg_bytes, |topic_max| {
                topic_max.min(self.max_msg_bytes)
            })
    }

    fn plan(&self, messages: &[InMessage]) -> Plan {
        let now = crate::bus::now_ms();
        let max = self.max();
        let items = messages
            .iter()
            .map(|message| {
                if message.payload.len() > max {
                    return oversize(message, now, max);
                }
                match map_in(message, &self.topic, &self.identity, &self.mapping, now) {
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
        Plan { max, items }
    }
}

/// What the receive that ran while the batch before it was written brought.
struct Received {
    messages: Result<Vec<InMessage>, DriverError>,
    plan: Option<Plan>,
}

/// The next batch, received and mapped on its own task. Dropping it aborts the
/// task: a batch that nobody takes is given back to the source by the caller.
struct Ahead {
    driver: Arc<dyn BridgeDriver>,
    task: tokio::task::JoinHandle<Received>,
    /// The payload bytes the task has received so far (0 until it has).
    held: Arc<AtomicU64>,
}

impl Ahead {
    /// Ends the task and waits until it has ended: a receive that is still
    /// running when the route is given back could open its session again.
    async fn cancel(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn spawn_ahead(
    driver: &Arc<dyn BridgeDriver>,
    route: &DriverRoute,
    limits: ReceiveLimits,
    planner: &Arc<Planner>,
) -> Ahead {
    let (task_driver, route, planner) = (driver.clone(), route.clone(), planner.clone());
    let held = Arc::new(AtomicU64::new(0));
    let task_held = held.clone();
    let task = tokio::spawn(async move {
        match task_driver.receive(&route, limits).await {
            Ok(messages) => {
                task_held.store(
                    messages.iter().map(|m| m.payload.len() as u64).sum(),
                    Ordering::Relaxed,
                );
                let plan = planner.plan(&messages);
                Received {
                    messages: Ok(messages),
                    plan: Some(plan),
                }
            }
            Err(e) => Received {
                messages: Err(e),
                plan: None,
            },
        }
    });
    Ahead {
        driver: driver.clone(),
        task,
        held,
    }
}

pub async fn run(env: PumpEnv) {
    let mut backoff = Backoff::new();
    let route = env.driver_route();
    let mut pending: Option<Pending> = None;
    // The batch after `pending`, received and mapped while `pending` is written.
    let mut ahead: Option<Ahead> = None;
    let planner = Arc::new(Planner {
        svc: env.svc.clone(),
        org_id: env.ctx.org_id.clone(),
        topic: env.route.topic.clone(),
        identity: env.identity.clone(),
        mapping: env.route.mapping.clone(),
        max_msg_bytes: env.limits.max_msg_bytes,
    });
    // Whether the source may hold unacknowledged messages for this route that
    // a `release` has to give back.
    let mut holding: Option<Arc<dyn BridgeDriver>> = None;
    let traffic_cell = env.traffic_cell(TrafficKind::BridgeIn);

    while !env.cancelled() {
        if leader_epoch(&env).is_none() {
            pending = None;
            if let Some(prepared) = ahead.take() {
                prepared.cancel().await;
            }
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
                ahead = None;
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
        if ahead
            .as_ref()
            .is_some_and(|a| !Arc::ptr_eq(&a.driver, &driver))
        {
            ahead = None;
        }

        if pending.is_none() {
            let prepares = driver.receive_ahead();
            let limits = ReceiveLimits {
                max_messages: env.limits.max_batch_msgs,
                // Both batches of a pump that prepares ahead are held at once.
                max_bytes: if prepares {
                    env.limits.max_inflight_bytes / 2
                } else {
                    env.limits.max_inflight_bytes
                },
                wait: env.timings.receive_wait,
            };
            let received = match ahead.take() {
                Some(mut prepared) => match (&mut prepared.task).await {
                    Ok(received) => received,
                    Err(_) => {
                        // The task died after it may have taken messages from
                        // the source: they are given back with the route.
                        give_back(&mut holding, &route).await;
                        continue;
                    }
                },
                None => Received {
                    messages: driver.receive(&route, limits).await,
                    plan: None,
                },
            };
            match received.messages {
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
                    if let Some(refused) = driver.take_refusals(&route) {
                        let (code, text) = (refused.code, refused.text.as_str());
                        if refused.messages > 0 {
                            env.stats
                                .note_rejections(refused.messages, code, text, env.now_ms());
                        } else {
                            env.stats.record_error(code, text, env.now_ms());
                        }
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
                        written: vec![false; messages.len()],
                        messages,
                        plan: received.plan,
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
        // The call is timed from the moment the batch is taken up to the source's
        // acknowledgement; what it wrote is read off the route's own counters.
        let metered = traffic::enabled().then(|| {
            (
                std::time::Instant::now(),
                env.stats.msgs.load(Ordering::Relaxed),
                env.stats.bytes.load(Ordering::Relaxed),
            )
        });

        // The role this batch is written under; checked again before the ack.
        let Some(epoch) = leader_epoch(&env) else {
            // The prepared receive is ended first: it could open the session
            // again after it was given back.
            if let Some(prepared) = ahead.take() {
                prepared.cancel().await;
            }
            give_back(&mut holding, &route).await;
            continue;
        };
        let lock = route_lock(&env);
        let route_guard = tokio::select! {
            guard = lock.lock() => guard,
            _ = env.cancel.cancelled() => break,
        };
        // The next batch is received and mapped while this one is written.
        if ahead.is_none() && driver.receive_ahead() && !env.cancelled() {
            ahead = Some(spawn_ahead(
                &driver,
                &route,
                ReceiveLimits {
                    max_messages: env.limits.max_batch_msgs,
                    max_bytes: env.limits.max_inflight_bytes / 2,
                    wait: env.timings.receive_wait,
                },
                &planner,
            ));
        }
        // What is held at the source for the route: this batch and, for a
        // pump that prepares ahead, the one received behind it.
        let held_ahead = |ahead: &Option<Ahead>| {
            ahead
                .as_ref()
                .map_or(0, |prepared| prepared.held.load(Ordering::Relaxed))
        };
        let inflight: u64 = batch.messages.iter().map(|m| m.payload.len() as u64).sum();
        env.stats
            .inflight_bytes
            .store(inflight + held_ahead(&ahead), Ordering::Relaxed);
        // A plan made under another size limit of the topic is made again.
        let plan = match batch.plan.take() {
            Some(plan) if plan.max == planner.max() => plan,
            _ => planner.plan(&batch.messages),
        };
        let walk = resolve_in_order(
            &env,
            driver.as_ref(),
            &route,
            &batch.messages,
            plan,
            &mut batch.written,
        )
        .await;
        env.stats
            .inflight_bytes
            .store(held_ahead(&ahead), Ordering::Relaxed);

        if leader_epoch(&env) != Some(epoch) {
            // Written (perhaps), not acknowledged: whoever leads now gets the
            // redelivery, the prepared batch with it.
            if let Some(prepared) = ahead.take() {
                prepared.cancel().await;
            }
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
                // A batch received after the one that failed to be
                // acknowledged goes back with it, or the source would count
                // it as read.
                if let Some(prepared) = ahead.take() {
                    prepared.cancel().await;
                    give_back(&mut holding, &route).await;
                }
                holding = None;
                env.note_driver_error(&e);
                ack_failed = true;
                break;
            }
        }
        drop(route_guard);
        if let Some((started, msgs, bytes)) = metered {
            // What the topic took (the messages written, resolved in this
            // pass), and a call that left messages unresolved or could not
            // acknowledge them is a failed one.
            let mut sizes = traffic::SizeTally::new();
            for (message, taken) in batch.messages[..resolved_count].iter().zip(&walk.taken) {
                if *taken {
                    sizes.add(message.payload.len() as u64);
                }
            }
            traffic_cell.record_sizes(&sizes);
            traffic_cell.record_call(
                env.stats.msgs.load(Ordering::Relaxed).saturating_sub(msgs),
                env.stats
                    .bytes
                    .load(Ordering::Relaxed)
                    .saturating_sub(bytes),
                Some(traffic::elapsed_us(started)),
                ack_failed || resolved_count < batch.messages.len(),
            );
        }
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
        batch.written.drain(..resolved_count);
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
    if let Some(prepared) = ahead.take() {
        prepared.cancel().await;
    }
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
    /// Per resolved message: whether the topic took it in this pass (a loop, a
    /// drop and a dead letter are resolved without being taken).
    taken: Vec<bool>,
}

enum Planned {
    Publish(PublishRecord),
    /// A `Publish` that has been handed to the write.
    Taken,
    Loop,
    /// The payload is above what the route (or the topic, and so its dead
    /// letters) takes. The record is the message WITHOUT its payload.
    Oversize(PublishRecord, String),
    /// The route's mapping cannot read this message.
    Unreadable(PublishRecord, String),
}

/// Writes the mapped messages in order and resolves a contiguous prefix.
async fn resolve_in_order(
    env: &PumpEnv,
    driver: &dyn BridgeDriver,
    route: &DriverRoute,
    messages: &[InMessage],
    plan: Plan,
    written: &mut [bool],
) -> Walk {
    let topic = env.route.topic.as_str();
    let mut plan = plan.items;
    let mode = match env.route.mapping.on_reject {
        RejectChoice::Quarantine => RejectMode::Quarantine,
        RejectChoice::Drop => RejectMode::Drop,
    };
    let mut resolved: Vec<Resolved> = Vec::with_capacity(plan.len());
    let mut taken: Vec<bool> = Vec::with_capacity(plan.len());
    let mut i = 0;
    while i < plan.len() {
        match &plan[i] {
            Planned::Loop => {
                env.stats.loop_dropped.fetch_add(1, Ordering::Relaxed);
                resolved.push(Resolved::Ack);
                taken.push(false);
                i += 1;
            }
            // Written by a run that has ended the walk of the batch already.
            Planned::Taken => break,
            Planned::Oversize(stripped, reason) => {
                if mode == RejectMode::Drop {
                    env.stats.dropped.fetch_add(1, Ordering::Relaxed);
                    env.stats
                        .record_error("payload_too_large", reason, env.now_ms());
                    resolved.push(Resolved::Ack);
                    taken.push(false);
                    i += 1;
                    continue;
                }
                match quarantine(env, topic, "payload_too_large", reason, stripped.clone()).await {
                    Some(Ok(())) => {
                        env.stats.rejected.fetch_add(1, Ordering::Relaxed);
                        env.stats
                            .record_error("payload_too_large", reason, env.now_ms());
                        resolved.push(Resolved::Reject);
                        taken.push(false);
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
                let reason=if env.svc.private_topic(&env.ctx.org_id,topic){"invalid protected record"}else{reason.as_str()};
                match quarantine(env, topic, "mapping", reason, raw.clone()).await {
                    Some(Ok(())) => {
                        env.stats.note_rejection("mapping", reason, env.now_ms());
                        resolved.push(Resolved::Reject);
                        taken.push(false);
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
                let (prefix, prefix_taken, stopped) = write_run(
                    env,
                    driver,
                    route,
                    messages,
                    &mut plan,
                    written,
                    i..end,
                    mode,
                )
                .await;
                resolved.extend(prefix);
                taken.extend(prefix_taken);
                if stopped {
                    break;
                }
                i = end;
            }
        }
    }
    Walk { resolved, taken }
}

/// The messages of `range` as lanes: one lane per producer of the source
/// (a Kafka partition), the lanes in order of first appearance, each lane the
/// runs of its messages in received order, a new run where the epoch changes.
/// A producer is one lane even when other producers come between its
/// messages: its marks are only sound when its records reach the topic in the
/// order the source numbered them, while nothing orders one producer against
/// another.
fn lanes_of(
    messages: &[InMessage],
    positions: impl Iterator<Item = usize>,
) -> Vec<Vec<Vec<usize>>> {
    let mut lanes: Vec<Vec<Vec<usize>>> = Vec::new();
    for at in positions {
        let stream = messages[at].stream.as_ref();
        let lane = lanes.iter_mut().find(|lane| {
            same_producer(
                lane.first()
                    .and_then(|run| run.first())
                    .and_then(|&first| messages[first].stream.as_ref()),
                stream,
            )
        });
        match lane {
            Some(lane) => match lane.last_mut() {
                Some(run)
                    if run.first().is_some_and(|&first| {
                        same_stream(messages[first].stream.as_ref(), stream)
                    }) =>
                {
                    run.push(at)
                }
                _ => lane.push(vec![at]),
            },
            None => lanes.push(vec![vec![at]]),
        }
    }
    lanes
}

/// Writes the publishable messages of `range` and answers what resolved of
/// them as a prefix of the range, and whether the walk of the batch must stop
/// there.
///
/// Two phases. When the range holds several producers and the topic allows it
/// (`BusService::lanes_may_overlap`), the producers are first written side by
/// side, each run by one publish; this phase only writes, it never
/// quarantines. Then the range is walked in the order received: what the
/// first phase wrote is skipped, a run the first phase did not try or the
/// topic refused is written by the record-by-record walk (which quarantines),
/// and the walk ends at the first record that is not resolved. A dead letter
/// is therefore written only for a record that comes before every unresolved
/// one, which the pump acknowledges, so a repeat of the batch never writes it
/// twice.
///
/// What a pass wrote and counted is remembered in `written`: a repeat of the
/// batch (a tail behind a failure) takes those messages as resolved without
/// publishing them again, so they are neither charged to the quota and the
/// storage ceiling a second time nor counted as repeats of our own writes.
///
/// A fault of one run is shown only after the whole range was settled, and the
/// last error is cleared only for a record of the prefix that goes to the
/// source: a run that was written does not wipe the fault of one that was not.
#[allow(clippy::too_many_arguments)]
async fn write_run(
    env: &PumpEnv,
    driver: &dyn BridgeDriver,
    route: &DriverRoute,
    messages: &[InMessage],
    plan: &mut [Planned],
    written: &mut [bool],
    range: std::ops::Range<usize>,
    mode: RejectMode,
) -> (Vec<Resolved>, Vec<bool>, bool) {
    let topic = env.route.topic.as_str();
    let (start, end) = (range.start, range.end);
    let sizes: Vec<u64> = range
        .clone()
        .map(|at| match &plan[at] {
            Planned::Publish(record) => record.payload.len() as u64,
            _ => 0,
        })
        .collect();
    // What became of each message of the range; `None` is unresolved.
    let mut fate_at: Vec<Option<Resolved>> = vec![None; range.len()];
    // Messages of a run the first phase failed to write: the walk stops there.
    let mut blocked = vec![false; range.len()];
    // Messages the topic took in this pass (the last error is cleared for them).
    let mut accepted_at = vec![false; range.len()];
    let mut late = Late::default();
    for at in range.clone() {
        if written[at] {
            plan[at] = Planned::Taken;
            fate_at[at - start] = Some(Resolved::Ack);
        }
    }

    let lanes = lanes_of(messages, range.clone().filter(|&at| !written[at]));
    if lanes.len() > 1 && env.svc.lanes_may_overlap(&env.ctx, topic) {
        let mut engine_lanes: Vec<Vec<StreamRun>> = Vec::with_capacity(lanes.len());
        for lane in &lanes {
            let mut engine_runs = Vec::with_capacity(lane.len());
            for run in lane {
                let records: Vec<PublishRecord> = run
                    .iter()
                    .filter_map(
                        |&at| match std::mem::replace(&mut plan[at], Planned::Taken) {
                            Planned::Publish(record) => Some(record),
                            _ => None,
                        },
                    )
                    .collect();
                engine_runs.push(StreamRun {
                    records,
                    producer: run.first().and_then(|&at| producer_identity(&messages[at])),
                });
            }
            engine_lanes.push(engine_runs);
        }
        let outcomes = env
            .svc
            .publish_lanes_whole(&env.ctx, topic, engine_lanes, &env.dlq_origin("in"))
            .await;
        for (group, outcome) in lanes
            .iter()
            .zip(outcomes)
            .flat_map(|(lane, outcomes)| lane.iter().zip(outcomes))
        {
            match outcome {
                LaneOutcome::Written {
                    fenced,
                    deduplicated,
                } => {
                    let write = BridgeWrite {
                        fates: vec![RecordFate::Accepted; group.len()],
                        fenced,
                        deduplicated,
                    };
                    let fates = settle(
                        env, driver, route, messages, group, &sizes, start, write, &mut late,
                    )
                    .await;
                    for (&at, fate) in group.iter().zip(fates) {
                        if fate.is_some() {
                            written[at] = true;
                            accepted_at[at - start] = true;
                        } else {
                            // Written, but not yet to be told to the source
                            // (a fence the cursor does not explain).
                            blocked[at - start] = true;
                        }
                        fate_at[at - start] = fate;
                    }
                }
                LaneOutcome::Refused(records) | LaneOutcome::NotAttempted(records) => {
                    for (&at, record) in group.iter().zip(records) {
                        plan[at] = Planned::Publish(record);
                    }
                }
                LaneOutcome::Failed(error) => {
                    late.errors.push(Arc::new(error));
                    for &at in group {
                        blocked[at - start] = true;
                    }
                }
            }
        }
    }

    // The walk, in the order received.
    let mut at = start;
    while at < end {
        let slot = at - start;
        if fate_at[slot].is_some() {
            at += 1;
            continue;
        }
        if blocked[slot] {
            break;
        }
        let first = messages[at].stream.as_ref();
        let mut group = vec![at];
        while at + group.len() < end {
            let next = at + group.len();
            if fate_at[next - start].is_some()
                || blocked[next - start]
                || !same_stream(first, messages[next].stream.as_ref())
            {
                break;
            }
            group.push(next);
        }
        debug_assert!(
            group
                .iter()
                .all(|&at| matches!(plan[at], Planned::Publish(_))),
            "a message the walk writes is still to be published"
        );
        let records: Vec<PublishRecord> = group
            .iter()
            .filter_map(
                |&at| match std::mem::replace(&mut plan[at], Planned::Taken) {
                    Planned::Publish(record) => Some(record),
                    _ => None,
                },
            )
            .collect();
        debug_assert_eq!(records.len(), group.len());
        let write = env
            .svc
            .publish_each_quarantining(
                &env.ctx,
                topic,
                records,
                producer_identity(&messages[at]),
                mode,
                &env.dlq_origin("in"),
            )
            .await;
        let accepted: Vec<bool> = write
            .fates
            .iter()
            .map(|fate| matches!(fate, RecordFate::Accepted))
            .collect();
        let fates = settle(
            env, driver, route, messages, &group, &sizes, start, write, &mut late,
        )
        .await;
        let whole = fates.iter().all(Option::is_some);
        for (k, (&at, fate)) in group.iter().zip(fates).enumerate() {
            if fate.is_some() {
                accepted_at[at - start] = accepted.get(k).copied().unwrap_or(false);
            }
            fate_at[at - start] = fate;
        }
        if !whole {
            break;
        }
        at += group.len();
    }

    let prefix: Vec<Resolved> = fate_at.iter().map_while(|fate| *fate).collect();
    let stopped = prefix.len() < fate_at.len();
    if accepted_at[..prefix.len()].iter().any(|&taken| taken) {
        env.stats.clear_error_if(ErrorScope::Route);
    }
    late.show(env);
    let taken = accepted_at[..prefix.len()].to_vec();
    (prefix, taken, stopped)
}

/// Faults found while a range was settled, shown once it is: a run that was
/// written must not clear the fault of one that was not.
#[derive(Default)]
struct Late {
    errors: Vec<Arc<BusServiceError>>,
    regressed: bool,
}

impl Late {
    fn show(self, env: &PumpEnv) {
        for error in &self.errors {
            note_publish_error(env, error);
        }
        if self.regressed {
            env.stats.hold_fault(
                "epoch_regressed",
                "the topic holds marks of a newer epoch than the route's cursor; \
                 the messages are kept at the source",
                ErrorScope::Route,
                env.now_ms(),
            );
        }
    }
}

/// What one run's write means for the route: its counters and, for each
/// message of `group`, whether the source may be told (`None`: not yet).
#[allow(clippy::too_many_arguments)]
async fn settle(
    env: &PumpEnv,
    driver: &dyn BridgeDriver,
    route: &DriverRoute,
    messages: &[InMessage],
    group: &[usize],
    sizes: &[u64],
    start: usize,
    write: BridgeWrite,
    late: &mut Late,
) -> Vec<Option<Resolved>> {
    let mut accepted = 0u64;
    let mut accepted_bytes = 0u64;
    let mut fates: Vec<Option<Resolved>> = Vec::with_capacity(group.len());
    for (fate, &at) in write.fates.iter().zip(group) {
        match fate {
            RecordFate::Accepted => {
                accepted += 1;
                accepted_bytes += sizes[at - start];
                fates.push(Some(Resolved::Ack));
            }
            RecordFate::Dropped => {
                env.stats.dropped.fetch_add(1, Ordering::Relaxed);
                fates.push(Some(Resolved::Ack));
            }
            RecordFate::Quarantined => {
                env.stats.note_rejection(
                    "bridge_rejected",
                    "the topic refused the message; it is in the unprocessed ones",
                    env.now_ms(),
                );
                fates.push(Some(Resolved::Reject));
            }
            RecordFate::Failed(error) => {
                late.errors.push(error.clone());
                break;
            }
            RecordFate::NotAttempted => break,
        }
    }
    let mut written = accepted;
    if write.fenced > 0 {
        // The lead lost meanwhile: whoever leads now reads these
        // again, and nothing here is a fault of the route.
        if leader_epoch(env).is_none() {
            fates.clear();
        } else {
            // Fenced says the source stream moved to a newer
            // epoch. Nothing of the source says so: do not
            // acknowledge what was not written for it.
            let fenced_epoch = group
                .first()
                .and_then(|&at| messages[at].stream.as_ref())
                .map_or(0, |s| s.epoch);
            match driver.epoch_moved(route, fenced_epoch).await {
                // The cursor cannot be read, so a move cannot be told
                // from a regression: keep the messages at the source and
                // ask again, with no fault.
                EpochCheck::Unknown => fates.clear(),
                EpochCheck::Regressed => {
                    late.regressed = true;
                    fates.clear();
                }
                EpochCheck::Moved => {
                    env.stats
                        .fenced
                        .fetch_add(u64::from(write.fenced), Ordering::Relaxed);
                    written = written.saturating_sub(u64::from(write.fenced));
                }
            }
        }
    }
    if !fates.is_empty() && write.deduplicated > 0 {
        env.stats
            .deduplicated
            .fetch_add(u64::from(write.deduplicated), Ordering::Relaxed);
        written = written.saturating_sub(u64::from(write.deduplicated));
    }
    if !fates.is_empty() {
        // The bytes of what this call wrote: the records it skipped (marks,
        // fence) are not told apart in the answer, so their share is taken
        // off in proportion.
        let bytes = if accepted > 0 {
            accepted_bytes * written / accepted
        } else {
            0
        };
        env.stats.record_ok(written, bytes, env.now_ms());
    }
    fates.resize(group.len(), None);
    fates
}

fn same_producer(a: Option<&StreamSeq>, b: Option<&StreamSeq>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            Arc::ptr_eq(&a.producer_id, &b.producer_id) || a.producer_id == b.producer_id
        }
        _ => false,
    }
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
