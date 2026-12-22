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
// offset and the unresolved records come again. The ones the external system
// already took BEHIND the stopping record are remembered (`DeliveredAhead`), so
// the next round does not send them a second time. Counting: a record counts
// as delivered once, in the round whose commit moves the offset past it, never
// when it is skipped.
//
// Preparing the next batch overlaps with sending this one: as soon as a batch
// is in hand, the next one is fetched and mapped (loop guard, size limit,
// `map_out`) on a blocking thread while the driver sends and the pump commits
// this one. Only that preparation overlaps. The sends stay strictly one batch
// after the other, so nothing in the external system can overtake a record of
// its partition, and a batch that does not complete drops the prepared one with
// the handle (it is fetched again from the committed offset, like any record
// left unresolved). The preparation sees the `DeliveredAhead` of the moment it
// starts: the commit of the batch before it prunes only offsets below that
// batch, and a batch that fails never reaches the next one.
//
// A prepared batch was authorized and projected when it was fetched, and the
// pause, the read right, the field policy and the offset resets are looked at
// only by a fetch. So a prepared batch must go straight from its fetch to the
// driver: every round that does not (no connection, lost lead, any failure)
// drops the whole consumer, prepared batch included, and the next consumer
// fetches again from the committed offset. The window left is the one send
// the preparation overlaps. The memory budget (`max_inflight_bytes`) covers
// the batch in hand and the prepared one, so each fetch asks for half of it;
// the status counts the bytes of both. A consumer dropped while its fetch is
// still running lets that fetch finish on its own.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::bus::dlq::{DlqOutcome, DlqReason};
use crate::bus::groups::CommitMode;
use crate::bus::{
    BusServiceError, ConsumerConfig, ConsumerHandle, FetchedBatch, FetchedRecordMeta, JournalRead,
    NewGroupStarts, TopicPartition,
};

use crate::metrics::traffic::{self, StatsCell, TrafficKind};

use super::backoff::Backoff;
use super::driver::OutMessage;
use super::driver::{BridgeDriver, DriverError, DriverRoute, ErrorScope, SendOutcome};
use super::journal::{self, ContentMode, JournalOrigin, JournalRoute};
use super::mapping::{loop_verdict, map_out, LoopVerdict, RouteMapping, WireIdentity};
use super::pump::{blocking, PumpEnv, FETCH_MAX_BYTES};
use super::status::{self, BridgeState, PumpStats};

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
    /// The next batch, fetched and mapped while the one in hand is sent.
    next: Option<tokio::task::JoinHandle<Result<Prepared, BusServiceError>>>,
}

/// What preparing a batch needs; made once per pump.
struct Preparer {
    identity: WireIdentity,
    mapping: RouteMapping,
    max_msg_bytes: usize,
    stats: Arc<PumpStats>,
    /// `Some` for the route of a message journal: records are not mapped, they
    /// are described to the driver (`journal::out_message`).
    journal: Option<JournalRoute>,
}

/// What preparing a batch of a journal route needs besides the `Preparer`.
struct JournalBatch {
    origin: Arc<JournalOrigin>,
    generation: u64,
}

/// A fetched batch with the loop guard, the size limit and the mapping applied:
/// what is left to do is the send.
struct Prepared {
    stats: Arc<PumpStats>,
    batch: FetchedBatch,
    /// One slot per record; filled for the ones that need no send.
    fates: Vec<Option<Fate>>,
    /// The messages to send, with what the driver made of them ahead of the
    /// send (`BridgeDriver::prepare_out`), and the index of the record each
    /// came from.
    to_send: Vec<OutMessage>,
    send_indices: Vec<usize>,
    /// Payload bytes to send; counted in `PumpStats::inflight_bytes` for as
    /// long as this value lives, sent or dropped.
    inflight: u64,
    /// Records the loop guard kept here; counted when the batch is sent, not
    /// when it is prepared, so a dropped batch does not count twice.
    loop_dropped: u64,
}

impl Drop for Prepared {
    fn drop(&mut self) {
        self.stats
            .inflight_bytes
            .fetch_sub(self.inflight, Ordering::Relaxed);
    }
}

/// What one fetch asks of the consumer.
#[derive(Clone, Copy)]
struct FetchAsk {
    max_bytes: usize,
    max_records: usize,
    wait_ms: u32,
}

/// Fetches and prepares a batch on a blocking thread.
fn spawn_fetch(
    handle: Arc<ConsumerHandle>,
    preparer: Arc<Preparer>,
    driver: Arc<dyn BridgeDriver>,
    ahead: DeliveredAhead,
    ask: FetchAsk,
    origin: Option<Arc<JournalOrigin>>,
    topic: String,
) -> tokio::task::JoinHandle<Result<Prepared, BusServiceError>> {
    tokio::task::spawn_blocking(move || {
        let batch = handle.fetch_up_to(ask.max_bytes, ask.max_records, ask.wait_ms)?;
        let journal = origin.map(|origin| JournalBatch {
            origin,
            generation: handle.topic_generation(&topic).unwrap_or(0),
        });
        Ok(prepare(
            &preparer,
            driver.as_ref(),
            batch,
            &ahead,
            journal.as_ref(),
        ))
    })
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

/// The records the external system took past the committed offset, as
/// `(partition, offset)`. A confirmed delivery stays true whatever happens to
/// the driver, so the memory survives a reset of the connection; it is lost
/// with the pump and on a change of the led partitions (the next one starts
/// from the committed offset and sends them again, which at-least-once allows).
#[derive(Debug, Default, Clone)]
pub(super) struct DeliveredAhead {
    pub(super) records: BTreeSet<(u32, u64)>,
}

impl DeliveredAhead {
    pub(super) fn contains(&self, partition: u32, offset: u64) -> bool {
        self.records.contains(&(partition, offset))
    }

    pub(super) fn insert(&mut self, partition: u32, offset: u64) {
        self.records.insert((partition, offset));
    }

    /// Forgets the records of `partition` before `next_offset`: the group has
    /// moved past them.
    pub(super) fn prune_below(&mut self, partition: u32, next_offset: u64) {
        self.records
            .retain(|&(p, o)| p != partition || o >= next_offset);
    }

    pub(super) fn clear(&mut self) {
        self.records.clear();
    }

    /// Keeps at most `cap` records (the lowest offsets are the ones the next
    /// fetch reaches first); a record dropped here is sent again, which is
    /// only a cost. Returns how many were dropped.
    pub(super) fn enforce_cap(&mut self, cap: usize) -> usize {
        let mut dropped = 0;
        while self.records.len() > cap {
            self.records.pop_last();
            dropped += 1;
        }
        dropped
    }
}

pub async fn run(env: PumpEnv) {
    let mut backoff = Backoff::new();
    let mut open: Option<Open> = None;
    let mut lag_at = std::time::Instant::now();
    let mut empty_rounds = 0u32;
    let org = env.ctx.org_id.clone();
    let topic = env.route.topic.clone();
    let group = env.group();
    let driver_route = env.driver_route();
    let mut ahead = DeliveredAhead::default();
    let mut new_group_starts = NewGroupStarts::default();
    let traffic_cell = env.traffic_cell(TrafficKind::BridgeOut);
    let preparer = Arc::new(Preparer {
        identity: env.identity.clone(),
        mapping: env.route.mapping.clone(),
        max_msg_bytes: env.limits.max_msg_bytes,
        stats: env.stats.clone(),
        journal: env.route.journal,
    });

    while !env.cancelled() {
        // What this node leads of the topic, looked at every round: a lost
        // lead ends the reading at once, a gained one starts it.
        let led = match env.svc.led_partitions(&org, &topic) {
            Ok(led) => led,
            Err(BusServiceError::TopicNotFound { .. }) => {
                open = None;
                // A topic made again under the name reuses the offsets.
                ahead.clear();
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
            ahead.clear();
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
                // Nothing prepared waits out the backoff (see the head).
                open = None;
                env.note_connect_error(&e);
                if lag_at.elapsed() >= env.timings.led_refresh {
                    lag_at = std::time::Instant::now();
                    refresh_unread_backlog(&env, &group, &mut new_group_starts).await;
                }
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
        };
        backoff.note_connected(env.clock.now());
        env.stats.clear_error_if(ErrorScope::Connection);

        if open.as_ref().is_some_and(|o| o.led != led) {
            // The lead moved: another node may have read and committed.
            ahead.clear();
        }
        if open.as_ref().is_none_or(|o| o.led != led) {
            open = None;
            let svc = env.svc.clone();
            let ctx = env.ctx.clone();
            let (group, topic, only) = (group.clone(), topic.clone(), led.clone());
            let journal = env.route.journal;
            let opened = blocking(move || {
                let cfg = ConsumerConfig {
                    commit_mode: CommitMode::Explicit,
                };
                match journal {
                    // A journal reads as the mode of its route says: the
                    // payload never leaves the bus in the metadata mode.
                    Some(journal) => svc.open_consumer_journal(
                        &ctx,
                        &group,
                        &[topic],
                        cfg,
                        Some(&only),
                        match journal.content {
                            ContentMode::Metadata => JournalRead::Metadata,
                            ContentMode::ContentMasked if journal.full_content => {
                                JournalRead::ContentFull
                            }
                            ContentMode::ContentMasked => JournalRead::Content,
                        },
                    ),
                    None => svc.open_consumer_scoped(&ctx, &group, &[topic], cfg, Some(&only)),
                }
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
                        next: None,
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
        let Some(current) = open.as_mut() else {
            continue;
        };
        let handle = current.handle.clone();

        let ask = FetchAsk {
            max_bytes: FETCH_MAX_BYTES.min(env.limits.max_inflight_bytes / 2),
            max_records: env.limits.max_batch_msgs,
            wait_ms: env.timings.fetch_wait_ms,
        };
        let fetching = match current.next.take() {
            Some(prefetched) => prefetched,
            None => spawn_fetch(
                handle.clone(),
                preparer.clone(),
                driver.clone(),
                ahead.clone(),
                ask,
                journal_origin(&env),
                topic.clone(),
            ),
        };
        let fetched = fetching.await.ok();
        let mut prepared = match fetched {
            Some(Ok(prepared)) => prepared,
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
                ahead
                    .records
                    .retain(|&(p, o)| p != partition || o >= earliest);
                env.stats.note_data_gap(
                    "offset_gap",
                    earliest.saturating_sub(requested),
                    &format!("records of '{topic}'/{partition} were removed by retention"),
                    env.now_ms(),
                );
                let seeking = handle.clone();
                let _ = blocking(move || seeking.seek_to_earliest(&topic, partition)).await;
                // The fetch that failed may have read the partitions before
                // this one and moved their cursors; those records are lost to
                // this handle. The next consumer starts at the committed
                // offsets (the seek committed this partition's).
                open = None;
                continue;
            }
            Some(Err(
                BusServiceError::NotLeader { .. } | BusServiceError::PartitionUnavailable { .. },
            )) => {
                // The lead moved: look at what is led now before anything else.
                open = None;
                ahead.clear();
                if env.sleep(Duration::from_millis(50)).await {
                    break;
                }
                continue;
            }
            Some(Err(BusServiceError::KeyNeedsTopicWideRule { topic, .. }))
                if env.route.journal.is_some() =>
            {
                // The content mode needs a read rule for the key of the
                // bridge: without one nothing of the content is journaled.
                open = None;
                env.stats.hold_fault(
                    "content_needs_rule",
                    &format!("the bridge key has no read rule on '{topic}'"),
                    ErrorScope::Route,
                    env.now_ms(),
                );
                env.set_state(
                    BridgeState::ConfigInvalid,
                    Some(&status::coded_detail(
                        "journal_content_needs_rule",
                        &format!("topic={topic}"),
                    )),
                );
                if env.sleep(env.timings.idle).await {
                    break;
                }
                continue;
            }
            Some(Err(BusServiceError::JournalRuleConcealsNothing { topic }))
                if env.route.journal.is_some() =>
            {
                // The read rule of the bridge key was changed to show
                // everything, and the route does not say it stores the full
                // content (decision 12): nothing of the content is journaled.
                open = None;
                env.stats.hold_fault(
                    "rule_conceals_nothing",
                    &format!("the read rule of the bridge key on '{topic}' conceals nothing"),
                    ErrorScope::Route,
                    env.now_ms(),
                );
                env.set_state(
                    BridgeState::ConfigInvalid,
                    Some(&status::coded_detail(
                        "journal_rule_conceals_nothing",
                        &format!("topic={topic}"),
                    )),
                );
                if env.sleep(env.timings.idle).await {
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
                // The fetch task panicked, perhaps after it moved cursors.
                open = None;
                let wait = env.backoff_delay(&mut backoff);
                if env.sleep(wait).await {
                    break;
                }
                continue;
            }
        };
        // A journal that works but has something to say (a file over its
        // limit, tomorrow's partition missing) shows it as the detail of the
        // running route.
        let alarm = env.route.journal.and_then(|_| {
            driver
                .route_fault(&driver_route)
                .map(|fault| status::coded_detail(&fault.code, &fault.message))
        });
        env.set_state(BridgeState::Running, alarm.as_deref());
        let batch = &prepared.batch;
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
            // The maintenance of a journal speaks on an idle route too (a
            // failed run must reach the audit log without waiting for a record).
            if env.route.journal.is_some() {
                journal_report(&env, &driver, &driver_route).await;
            }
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
        env.stats
            .loop_dropped
            .fetch_add(prepared.loop_dropped, Ordering::Relaxed);

        // The next batch is fetched and mapped while this one is sent and
        // committed (see the head of the file).
        if !env.cancelled() {
            if let Some(current) = open.as_mut() {
                current.next = Some(spawn_fetch(
                    handle.clone(),
                    preparer.clone(),
                    driver.clone(),
                    ahead.clone(),
                    ask,
                    journal_origin(&env),
                    topic.clone(),
                ));
            }
        }
        let (fates, connection_suspect) =
            send_prepared(&env, &driver_route, &driver, &mut prepared, &traffic_cell).await;
        if connection_suspect {
            env.conn.invalidate(&driver).await;
        }
        if env.route.journal.is_some() {
            journal_report(&env, &driver, &driver_route).await;
        }
        let settled = settle(&env, &handle, &group, &prepared.batch, &fates, &mut ahead).await;
        let dropped = ahead.enforce_cap(env.limits.max_batch_msgs.max(1));
        if dropped > 0 {
            tracing::warn!(
                route = %env.route.route_id,
                dropped,
                "bridge out pump: too many delivered records are remembered past the committed \
                 offset; the oldest are kept, the rest will be sent again"
            );
        }
        drop(prepared);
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

/// Sets the backlog of the route from what its group has not committed, for a
/// round that reads nothing because the external system cannot be reached.
/// The backlog the last read left would stay put while the topic grows, and
/// the status ("Zaległość", "Czeka na wysłanie") and the exporter
/// (`bridge_out_lag_max`) would show it through the whole outage. It is the
/// number the supervisor shows for a route without a pump.
async fn refresh_unread_backlog(env: &PumpEnv, group: &str, starts: &mut NewGroupStarts) {
    let svc = env.svc.clone();
    let (org, group, topic) = (
        env.ctx.org_id.clone(),
        group.to_string(),
        env.route.topic.clone(),
    );
    let created_at = env.route.created_at_ms;
    let mut cache = std::mem::take(starts);
    let read = blocking(move || {
        let backlog = svc.route_group_backlog(&org, &group, &topic, created_at, &mut cache);
        (backlog, cache)
    })
    .await;
    if let Some((backlog, cache)) = read {
        *starts = cache;
        if let Ok(backlog) = backlog {
            env.stats.lag.store(backlog, Ordering::Relaxed);
        }
    }
}

/// Who writes the rows of this route, for a journal route.
fn journal_origin(env: &PumpEnv) -> Option<Arc<JournalOrigin>> {
    env.route.journal.map(|_| env.journal_origin())
}

/// What a journal driver says after a send, besides the outcomes: the rows it
/// already held, the rows it had to keep as metadata only, and what it did
/// behind the pump's back (the maintenance), which the audit log records.
async fn journal_report(env: &PumpEnv, driver: &Arc<dyn BridgeDriver>, route: &DriverRoute) {
    let held = driver.take_deduplicated(route);
    if held > 0 {
        env.stats.deduplicated.fetch_add(held, Ordering::Relaxed);
    }
    let degraded = driver.take_degraded(route);
    if degraded > 0 {
        env.stats.note_rejections(
            degraded,
            "journal_content_omitted",
            "the database refused these rows with their content: they are kept as metadata only",
            env.now_ms(),
        );
    }
    let notes = driver.take_audit();
    if notes.is_empty() {
        return;
    }
    let (svc, bridge, node) = (env.svc.clone(), env.bridge_id.clone(), env.node_id());
    let _ = blocking(move || {
        for note in notes {
            let _ = crate::db::repository::log_audit(
                svc.db(),
                None,
                None,
                note.action,
                Some(&format!("bridge:{bridge}")),
                Some(&note.details),
                None,
                Some(&node),
            );
        }
    })
    .await;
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

/// Applies the loop guard, the size limit and the mapping to a fetched batch.
/// Runs on a blocking thread, while the batch before it is being sent.
fn prepare(
    preparer: &Preparer,
    driver: &dyn BridgeDriver,
    batch: FetchedBatch,
    ahead: &DeliveredAhead,
    journal: Option<&JournalBatch>,
) -> Prepared {
    let mut fates: Vec<Option<Fate>> = vec![None; batch.records.len()];
    let mut to_send = Vec::with_capacity(batch.records.len());
    let mut send_indices = Vec::with_capacity(batch.records.len());
    let mut inflight = 0u64;
    let mut loop_dropped = 0u64;
    for (i, record) in batch.records.iter().enumerate() {
        if ahead.contains(record.partition, record.offset) {
            // The external system took it in an earlier round, behind a record
            // that stopped the walk.
            fates[i] = Some(Fate::Delivered);
            continue;
        }
        if let (Some(route), Some(journal)) = (&preparer.journal, journal) {
            // A journal describes every record: no loop guard (it logs what
            // crossed the bus, whoever brought it), no size limit (a long
            // payload is cut when the row is made), no mapping.
            let size = batch
                .payload_sizes
                .get(i)
                .copied()
                .unwrap_or_else(|| u32::try_from(record.payload.len()).unwrap_or(u32::MAX));
            inflight += record.payload.len() as u64;
            to_send.push(journal::out_message(
                record,
                size,
                batch.unconcealed_topics.contains(&record.topic),
                route,
                &journal.origin,
                journal.generation,
                &preparer.identity,
            ));
            send_indices.push(i);
            continue;
        }
        match loop_verdict(&record.headers, &preparer.identity, &preparer.mapping) {
            LoopVerdict::Pass => {}
            _ => {
                // A record that came in through a bridge and has crossed the
                // hop limit (or came from this very bridge) stays here: it
                // counts as handled so the group moves on.
                loop_dropped += 1;
                fates[i] = Some(Fate::Delivered);
                continue;
            }
        }
        if record.payload.len() > preparer.max_msg_bytes {
            fates[i] = Some(Fate::Permanent(format!(
                "message of {} bytes exceeds the limit of {}",
                record.payload.len(),
                preparer.max_msg_bytes
            )));
            continue;
        }
        match map_out(record, &preparer.identity, &preparer.mapping) {
            Ok(message) => {
                inflight += record.payload.len() as u64;
                to_send.push(message);
                send_indices.push(i);
            }
            Err(e) => fates[i] = Some(Fate::Permanent(e.to_string())),
        }
    }
    // Off the send path: what the driver builds per message (the Kafka
    // records) is built here, while the batch before this one is being sent.
    driver.prepare_out(&mut to_send);
    preparer
        .stats
        .inflight_bytes
        .fetch_add(inflight, Ordering::Relaxed);
    Prepared {
        stats: preparer.stats.clone(),
        batch,
        fates,
        to_send,
        send_indices,
        inflight,
        loop_dropped,
    }
}

/// Sends a prepared batch; one fate per fetched record, in order.
async fn send_prepared(
    env: &PumpEnv,
    route: &super::driver::DriverRoute,
    driver: &Arc<dyn super::driver::BridgeDriver>,
    prepared: &mut Prepared,
    traffic_cell: &StatsCell,
) -> (Vec<Fate>, bool) {
    let mut fates = std::mem::take(&mut prepared.fates);
    let messages = std::mem::take(&mut prepared.to_send);
    let indices = std::mem::take(&mut prepared.send_indices);
    // Whether the connection is to be dropped: the driver said it is unusable
    // or left a message undelivered for a reason that may be the connection.
    // A broker's verdict on one message, or a failure of one route, is not.
    let mut suspect = false;
    if !messages.is_empty() {
        // The call is timed from the send to the external system's answer; the
        // payload sizes are taken first because the driver consumes the messages.
        let metered = traffic::enabled().then(|| {
            (
                std::time::Instant::now(),
                messages
                    .iter()
                    // A journal row of metadata only carries no payload, but
                    // the size it describes is the record's.
                    .map(|m| {
                        m.record
                            .as_ref()
                            .map_or(m.payload.len() as u64, |meta| u64::from(meta.size_bytes))
                    })
                    .collect::<Vec<_>>(),
                indices.clone(),
            )
        });
        match driver.send(route, messages).await {
            Ok(outcomes) if outcomes.len() == indices.len() => {
                env.conn.note_ok();
                if outcomes.iter().any(|o| matches!(o, SendOutcome::Delivered)) {
                    env.stats.clear_error_if(ErrorScope::Route);
                }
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
                    let scope = if suspect {
                        ErrorScope::Connection
                    } else {
                        ErrorScope::Route
                    };
                    env.stats
                        .record_fault("send", &message, scope, env.now_ms());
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
                suspect = e.scope == ErrorScope::Connection;
                env.note_driver_error(&e);
                for i in indices {
                    fates[i] = Some(Fate::Transient(e.message.clone()));
                }
            }
        }
        if let Some((started, lens, sent)) = metered {
            let (mut sizes, mut records, mut bytes, mut failed) =
                (traffic::SizeTally::new(), 0u64, 0u64, false);
            for (size, &i) in lens.iter().zip(&sent) {
                if matches!(fates[i], Some(Fate::Delivered)) {
                    sizes.add(*size);
                    records += 1;
                    bytes += size;
                } else {
                    failed = true;
                }
            }
            traffic_cell.record_sizes(&sizes);
            traffic_cell.record_call(records, bytes, Some(traffic::elapsed_us(started)), failed);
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
/// permanent failures (see the module doc for the order). The records that were
/// delivered behind the one that stopped a partition are remembered in `ahead`,
/// the ones the group has moved past are forgotten.
async fn settle(
    env: &PumpEnv,
    handle: &Arc<ConsumerHandle>,
    group: &str,
    batch: &FetchedBatch,
    fates: &[Fate],
    ahead: &mut DeliveredAhead,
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
        // Where the group stands after this round, and where the walk stopped.
        let mut committed_to: Option<u64> = None;
        let mut stopped_at: Option<usize> = None;
        for (position, &i) in indices.iter().enumerate() {
            let record = &batch.records[i];
            match &fates[i] {
                Fate::Delivered => {
                    prefix = Some(record.offset + 1);
                    settled.delivered += 1;
                    settled.delivered_bytes += record.payload.len() as u64;
                }
                Fate::Transient(_) => {
                    settled.complete = false;
                    stopped_at = Some(position);
                    break;
                }
                Fate::Permanent(message) => {
                    // The group must stand exactly at the poison record.
                    if let Some(offset) = prefix.take() {
                        if !commit(handle, &env.route.topic, partition, offset).await {
                            settled.complete = false;
                            return settled;
                        }
                        committed_to = Some(offset);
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
                            stopped_at = Some(position);
                            break;
                        }
                        _ => {
                            settled.complete = false;
                            stopped_at = Some(position);
                            break;
                        }
                    }
                }
            }
        }
        if let Some(offset) = prefix {
            if commit(handle, &env.route.topic, partition, offset).await {
                committed_to = Some(offset);
            } else {
                settled.complete = false;
            }
        }
        if let Some(offset) = committed_to {
            ahead.prune_below(partition, offset);
        }
        if let Some(position) = stopped_at {
            for &i in &indices[position + 1..] {
                if fates[i] == Fate::Delivered {
                    ahead.insert(partition, batch.records[i].offset);
                }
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
