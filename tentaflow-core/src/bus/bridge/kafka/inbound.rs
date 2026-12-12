// =============================================================================
// File: bus/bridge/kafka/inbound.rs - the in routes of the Kafka driver
// =============================================================================
// PLAN-M5-MOSTKI section 18.3. A route is read from the first `receive` on,
// by a session that lives until the route is released:
//
//   open         metadata of the topics (rights, `max_partitions`), the saved
//                position (`cursor`), then per partition the start: the saved
//                offset, or the rule of the route (latest, earliest, a time).
//                What was resolved is written to the cursor at once, before a
//                message goes out, so that a restart does not resolve
//                `latest` again, later, and lose what came in between.
//   prefetch     one task per partition reads ahead into a queue. All of the
//                queues together may hold the byte budget of the route, and no
//                fetch is sent while they do (a fetch may still bring one
//                batch past it: the broker always answers with one, KIP-74).
//   receive      takes the queues in turn, up to a chunk of records from one
//                partition, so the records of a partition stay in runs.
//   ack, reject  move the position of the partition past the record (reject
//                is an ack: TentaBus has the dead letter, Kafka no notion of
//                one) and give the bytes back to the budget.
//   housekeeping one task per session writes the cursor, sees an
//                administrator's new epoch, and adds partitions that came into
//                being (from their earliest offset: all their records are newer
//                than the route).
//
// A token is `generation << 48 | slot`. The generation changes with every
// session, so what `ack` brings from an older one means nothing now.
//
// Failures reach the pump from `receive`. A failure of the route ends the
// session (the next `receive` opens it again). A failed write of the cursor
// does not: it reaches the pump through `route_fault` (a session the pump
// must still give back is not dropped by an error) and holds back new
// records, until a write goes through. A partition that fails three fetches
// in a row reports its cause; a request that got no answer (or a connect or
// metadata question that ran out of time) ends the session at its first
// occurrence, because the time limit it ran into is long and three of them
// would hide the fault for minutes.
//
// Whether a saved position still belongs to the topic is asked of two things
// that cost no request of their own: the leader epoch of the partition in the
// metadata (a topic made again starts at 0 again, so a lower epoch than the
// one saved says it), and the record behind the position, which the first
// fetch of the partition brings along (it starts one record early) and which
// must have the fingerprint the cursor kept for it.
// =============================================================================

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use parking_lot::{Mutex, RwLock};
use rskafka::chrono::{DateTime, Utc};
use rskafka::client::partition::OffsetAt;
use rskafka::record::{Record, RecordAndOffset};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::super::cursor_store::{
    CursorPosition, CursorReset, CursorStore, CursorStoreError, Loaded,
};
use super::super::driver::{
    AckToken, DriverError, DriverRoute, EpochCheck, ErrorClass, InMessage, ReceiveLimits, ResetTo,
    SourcePosition, StreamSeq,
};
use super::super::mapping::EXTERNAL_PREFIX;
use super::conn::{Connection, Fetched, TopicView};
use super::cursor::{fingerprint, fingerprint_of, RouteCursor};
use super::driver::{check_topic, Right};
use super::errors::{classify, Failure, FaultKind, TopicSource, Verdict};
use super::out::CORRELATION_ID_HEADER;
use super::settings::{now_ms, InSettings, StartAt};

/// The most records one `receive` takes from a partition before it goes on to
/// the next.
pub const CHUNK: usize = 256;

/// The least a fetch asks for, whatever the share of the budget.
const MIN_FETCH_BYTES: usize = 64 * 1024;

/// Failures of one partition in a row that make `receive` report them.
const STRIKES: usize = 3;

/// How many partitions are placed (two offset questions each) at the same
/// time when a route opens: a route may have 256, and a cluster answers a
/// burst of hundreds of questions on one connection slowly.
const PLACE_CONCURRENCY: usize = 16;

const SLOT_BITS: u32 = 48;
const SLOT_MASK: u64 = (1 << SLOT_BITS) - 1;

/// How long the cursor gets to be written when a session ends.
const FINAL_WRITE: Duration = Duration::from_secs(2);

pub const TOMBSTONE_HEADER: &str = "kafka.tombstone";
pub const TOPIC_HEADER: &str = "kafka.topic";
pub const TIMESTAMP_HEADER: &str = "kafka.timestamp";

/// What the in routes ask of the cluster.
#[async_trait]
pub trait Source: Send + Sync {
    /// The metadata of `topics`.
    async fn topics(&self, topics: Vec<String>) -> Result<Vec<TopicView>, Failure>;

    /// The offset of one partition at `at`; -1 for a time after its last
    /// record.
    async fn offset(&self, topic: &str, partition: i32, at: OffsetAt) -> Result<i64, Failure>;

    /// One fetch: waits up to `max_wait` for the first bytes.
    async fn fetch(
        &self,
        topic: &str,
        partition: i32,
        offset: i64,
        max_bytes: i32,
        max_wait: Duration,
    ) -> Result<Fetched, Failure>;
}

#[async_trait]
impl Source for Connection {
    async fn topics(&self, topics: Vec<String>) -> Result<Vec<TopicView>, Failure> {
        Connection::topics(self, topics).await
    }

    async fn offset(&self, topic: &str, partition: i32, at: OffsetAt) -> Result<i64, Failure> {
        Connection::list_offset(self, topic, partition, at).await
    }

    async fn fetch(
        &self,
        topic: &str,
        partition: i32,
        offset: i64,
        max_bytes: i32,
        max_wait: Duration,
    ) -> Result<Fetched, Failure> {
        Connection::fetch(self, topic, partition, offset, max_bytes, max_wait).await
    }
}

/// The settings of the bridge that in routes use, and the clocks of the
/// housekeeping.
#[derive(Debug, Clone)]
pub struct InLimits {
    pub fetch_max_bytes: usize,
    pub fetch_max_wait: Duration,
    pub metadata_refresh: Duration,
    /// How often the cursor is written (after a change) and its topic is
    /// looked at for a new epoch, for a route of a few partitions.
    pub write_every: Duration,
    /// The pause a partition adds to `write_every`: a route of 256
    /// partitions writes a record of about 10 KB, and the cursor topic must
    /// keep the record of every route (`BRIDGE_CURSOR_RETENTION_BYTES`).
    pub write_per_partition: Duration,
    /// How old the last write may get before one is made without a change.
    pub keep_alive: Duration,
    /// The pauses between the failed fetches of a partition.
    pub retry_delays: [Duration; STRIKES - 1],
    /// How long to wait before the metadata is asked again when it shows a
    /// lower leader epoch than the one saved: a broker that has not caught up
    /// with an election answers with an older one, and the verdict that the
    /// topic was made again stops the route until an administrator moves it.
    pub epoch_recheck: Duration,
    /// The first host of the bridge: what `source` of a message says.
    pub host: String,
    /// Whether ending a session writes its last position. Always true outside
    /// the integration tests that stop a route the way a crash does.
    #[doc(hidden)]
    pub save_on_end: bool,
}

impl InLimits {
    pub fn new(
        fetch_max_bytes: usize,
        fetch_max_wait: Duration,
        metadata_refresh: Duration,
        host: &str,
    ) -> Self {
        Self {
            fetch_max_bytes,
            fetch_max_wait,
            metadata_refresh,
            write_every: Duration::from_secs(2),
            save_on_end: true,
            write_per_partition: Duration::from_millis(25),
            keep_alive: Duration::from_secs(600),
            retry_delays: [Duration::from_millis(500), Duration::from_millis(1500)],
            epoch_recheck: Duration::from_secs(1),
            host: host.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// The budget and the queues
// ---------------------------------------------------------------------------

/// The bytes a route may hold: queued, and handed out and not acknowledged.
struct Budget {
    limit: usize,
    used: AtomicUsize,
    freed: Notify,
}

impl Budget {
    fn add(&self, bytes: usize) {
        self.used.fetch_add(bytes, Ordering::SeqCst);
    }

    fn release(&self, bytes: usize) {
        let _ = self
            .used
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                Some(used.saturating_sub(bytes))
            });
        self.freed.notify_waiters();
    }

    /// Waits until there is room for a fetch. `false` when `cancel` came first.
    async fn wait_room(&self, cancel: &CancellationToken) -> bool {
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if self.used.load(Ordering::SeqCst) < self.limit {
                return !cancel.is_cancelled();
            }
            tokio::select! {
                _ = freed => {}
                _ = cancel.cancelled() => return false,
            }
        }
    }
}

struct Buffered {
    offset: i64,
    record: Record,
    size: usize,
}

struct Part {
    /// Where the partition stands among those of the route (and of its
    /// cursor).
    index: usize,
    topic: String,
    partition: i32,
    /// `kafka://<host>/<topic>`: where its messages say they come from.
    source: String,
    /// The identity of the partition as a stream of TentaBus writes
    /// (`stream_id`), and the epoch of the cursor it was read under.
    producer_id: Arc<str>,
    epoch: u32,
    queue: Mutex<VecDeque<Buffered>>,
    /// The end of the partition as of the last fetch, -1 before the first.
    high: AtomicI64,
    /// The offset after everything the last fetch covered, control records
    /// (transaction markers) included, -1 before the first.
    read_to: AtomicI64,
    /// Records handed out and not yet settled.
    outstanding: AtomicUsize,
    fetched: AtomicBool,
}

impl Part {
    fn new(
        index: usize,
        topic: &str,
        partition: i32,
        host: &str,
        route_id: &str,
        epoch: u32,
    ) -> Self {
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        Self {
            index,
            topic: topic.to_string(),
            partition,
            source: format!("kafka://{host}/{topic}"),
            producer_id: stream_id(route_id, topic, partition).into(),
            epoch,
            queue: Mutex::new(VecDeque::new()),
            high: AtomicI64::new(-1),
            read_to: AtomicI64::new(-1),
            outstanding: AtomicUsize::new(0),
            fetched: AtomicBool::new(false),
        }
    }
}

/// The producer identity of one partition of a route (PLAN-M5-MOSTKI 18.5):
/// the hash keeps the length bounded, a topic name has up to 249 characters.
fn stream_id(route_id: &str, topic: &str, partition: i32) -> String {
    let hash = topic.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!(
        "{}{hash:016x}:{partition}",
        super::super::stream_id_prefix(route_id)
    )
}

/// A record handed out and not yet settled.
struct Entry {
    part: usize,
    /// The position of the partition once this record is settled.
    next: i64,
    bytes: usize,
    ts_ms: i64,
    /// The fingerprint of the record (`cursor::fingerprint`), made when it is
    /// needed.
    identity: Behind,
    done: bool,
}

/// The fingerprint of a record handed out. Only the record behind a position
/// that is saved needs one, and a settle moves a run of records at once, so
/// the hash (a serial chain over up to 1 KiB of the record) is made for the
/// last of the run and not for each. A record without headers keeps its key and
/// value (shares of what the message carries, no copy); one with headers is
/// hashed at once, which is rare for a source topic.
enum Behind {
    Known(u32),
    Parts {
        key: Option<Bytes>,
        value: Option<Bytes>,
    },
}

impl Behind {
    fn of(record: &Record) -> Self {
        if record.headers.is_empty() {
            Self::Parts {
                key: record.key.clone(),
                value: record.value.clone(),
            }
        } else {
            Self::Known(fingerprint(record))
        }
    }

    fn fingerprint(&self) -> u32 {
        match self {
            Self::Known(hash) => *hash,
            Self::Parts { key, value } => {
                fingerprint_of(key.as_deref(), value.as_deref(), std::iter::empty())
            }
        }
    }
}

/// The records handed out, in the order of the slots of their tokens.
#[derive(Default)]
struct Handed {
    base: u64,
    entries: VecDeque<Entry>,
}

impl Handed {
    fn mint(&mut self, entry: Entry) -> u64 {
        self.entries.push_back(entry);
        self.base + self.entries.len() as u64 - 1
    }

    /// Marks the record of `slot` settled: `(partition index, position,
    /// bytes, timestamp, fingerprint)`, `None` when it was settled before or
    /// is unknown.
    fn settle(&mut self, slot: u64) -> Option<(usize, i64, usize, i64, Behind)> {
        let at = usize::try_from(slot.checked_sub(self.base)?).ok()?;
        let entry = self.entries.get_mut(at).filter(|entry| !entry.done)?;
        entry.done = true;
        let identity = std::mem::replace(&mut entry.identity, Behind::Known(0));
        let settled = (entry.part, entry.next, entry.bytes, entry.ts_ms, identity);
        while self.entries.front().is_some_and(|entry| entry.done) {
            self.entries.pop_front();
            self.base += 1;
        }
        Some(settled)
    }
}

struct Session {
    generation: u64,
    route_id: String,
    topics: Vec<String>,
    max_partitions: usize,
    limits: InLimits,
    fetch_bytes: i32,
    cancel: CancellationToken,
    parts: RwLock<Vec<Arc<Part>>>,
    budget: Budget,
    wake: Notify,
    /// What ends the session, for `receive` to report.
    failure: Mutex<Option<DriverError>>,
    /// The last write of the cursor failed: no new record goes out until one
    /// goes through.
    write_failed: AtomicBool,
    /// A higher epoch of the cursor was seen: the session is stale.
    stale: AtomicBool,
    /// Partitions that fetched without a failure at least once.
    ready: AtomicUsize,
    cursor: RouteCursor,
    handed: Mutex<Handed>,
    /// Where the next `receive` starts to go round the partitions.
    turn: AtomicUsize,
    gap: Arc<AtomicU64>,
}

impl Session {
    /// Ends the session with `error`, which `receive` reports once.
    fn fail(&self, error: DriverError) {
        let mut slot = self.failure.lock();
        if slot.is_none() {
            *slot = Some(error);
        }
        drop(slot);
        self.wake.notify_one();
    }

    /// Moves the position of a partition past what its fetches covered
    /// without a record of ours: the control records (transaction markers)
    /// that follow the last record. Only once everything before them is
    /// settled, so a record still queued or handed out is never skipped.
    fn settle_to_read_end(&self, part: &Part) {
        let queue = part.queue.lock();
        if !queue.is_empty() || part.outstanding.load(Ordering::SeqCst) > 0 {
            return;
        }
        let read_to = part.read_to.load(Ordering::SeqCst);
        if read_to >= 0 {
            self.cursor.advance(part.index, read_to, None);
        }
    }
}

// ---------------------------------------------------------------------------
// Where a partition starts
// ---------------------------------------------------------------------------

/// Where the position of a partition comes from.
#[derive(Debug, Clone, Copy)]
enum Origin {
    /// The saved position, and what was kept of the record behind it.
    Saved {
        next: i64,
        last_ts_ms: i64,
        identity: Option<u32>,
    },
    /// A partition that came into being since the route was last seen.
    Earliest,
    /// The rule of the route.
    Rule(StartAt),
}

struct Placed {
    next: i64,
    /// The end of the partition when it was placed.
    latest: i64,
    /// Records the source no longer has between the saved position and its
    /// start.
    gap: u64,
    /// What the first fetch of the partition must find behind the position.
    check: Option<Identity>,
}

/// The record behind a saved position, as the cursor kept it.
#[derive(Debug, Clone)]
struct Identity {
    behind: i64,
    fingerprint: Option<u32>,
    last_ts_ms: i64,
}

impl Identity {
    /// Whether `record` is the one that was behind the position. A cursor
    /// that kept a fingerprint is judged by it alone: the time of a record
    /// may have been rewritten (the log cleaner does so on a topic that
    /// stamps the append time), its key, headers and value never are. One
    /// from before fingerprints existed has only the time.
    fn holds(&self, record: &Record) -> bool {
        match self.fingerprint {
            Some(kept) => kept == fingerprint(record),
            None => record.timestamp.timestamp_millis() == self.last_ts_ms,
        }
    }
}

/// The `DriverError` of a failure of a call that is not the route's own
/// business to retry in place.
fn open_error(failure: &Failure) -> DriverError {
    match classify(failure, TopicSource::Fixed) {
        // A request to one partition's broker that got no answer is that
        // route's: the cluster may answer everyone else. A metadata, bootstrap
        // or connect timeout stays the connection's.
        Verdict::Fault(kind) if failure.is_unanswered() => {
            kind.into_error_after_connect().for_route()
        }
        Verdict::Fault(kind) => kind.into_error_after_connect(),
        Verdict::Retry(code) => {
            DriverError::transient(code, "the broker answered with an error").for_route()
        }
        Verdict::Permanent(_) => FaultKind::Protocol.into_error_after_connect(),
    }
}

async fn place(
    source: &dyn Source,
    topic: &str,
    partition: i32,
    origin: Origin,
) -> Result<Placed, DriverError> {
    let (earliest, latest) = tokio::try_join!(
        source.offset(topic, partition, OffsetAt::Earliest),
        source.offset(topic, partition, OffsetAt::Latest),
    )
    .map_err(|f| open_error(&f))?;
    let mut check = None;
    let next = match origin {
        Origin::Saved { next: saved, .. } if saved > latest => {
            return Err(FaultKind::SourceReset.into_error())
        }
        Origin::Saved { next: saved, .. } if saved < earliest => {
            return Ok(Placed {
                next: earliest,
                latest,
                gap: u64::try_from(earliest - saved).unwrap_or(0),
                check: None,
            })
        }
        Origin::Saved {
            next,
            last_ts_ms,
            identity,
        } => {
            // Nothing is concluded when there is nothing to compare (nothing
            // kept, or the position is the start of the partition). The
            // comparison itself is made by the first fetch of the partition.
            if next > earliest && (identity.is_some() || last_ts_ms > 0) {
                check = Some(Identity {
                    behind: next - 1,
                    fingerprint: identity,
                    last_ts_ms,
                });
            }
            next
        }
        Origin::Earliest | Origin::Rule(StartAt::Earliest) => earliest,
        Origin::Rule(StartAt::Latest) => latest,
        Origin::Rule(StartAt::Timestamp(ms)) => {
            let at = i64::try_from(ms)
                .ok()
                .and_then(DateTime::<Utc>::from_timestamp_millis);
            match at {
                Some(at) => {
                    let found = source
                        .offset(topic, partition, OffsetAt::Timestamp(at))
                        .await
                        .map_err(|f| open_error(&f))?;
                    // No record at or after the time: the end.
                    if found < 0 {
                        latest
                    } else {
                        found.clamp(earliest, latest)
                    }
                }
                None => latest,
            }
        }
    };
    Ok(Placed {
        next,
        latest,
        gap: 0,
        check,
    })
}

/// Takes the record behind the position out of the records of the first
/// fetch of a partition (which started there) and judges it. `false` when it
/// is another record than the cursor kept: the topic was made again and
/// outgrew the position. Nothing is concluded when the fetch has no record at
/// that offset (it is a marker, or compaction removed it).
fn confirm_identity(identity: &Identity, records: &mut Vec<RecordAndOffset>) -> bool {
    let holds = records
        .iter()
        .find(|r| r.offset == identity.behind)
        .is_none_or(|r| identity.holds(&r.record));
    records.retain(|r| r.offset > identity.behind);
    holds
}

/// The partitions of `topics` as a route reads them, with the rights and the
/// limit on their number checked the way `open` checks them.
async fn layout_of(
    source: &dyn Source,
    topics: &[String],
    max_partitions: usize,
) -> Result<(Vec<(String, i32)>, Epochs), DriverError> {
    let views = source
        .topics(topics.to_vec())
        .await
        .map_err(|f| open_error(&f))?;
    let mut layout: Vec<(String, i32)> = Vec::new();
    let mut epochs = Epochs::new();
    for topic in topics {
        let view = views.iter().find(|view| view.topic == *topic);
        let (partitions, _) = check_topic(view, Right::Read)?;
        layout.extend((0..partitions).map(|p| (topic.clone(), p as i32)));
        if let Some(view) = view {
            epochs.extend(
                view.leader_epochs
                    .iter()
                    .map(|(partition, epoch)| ((topic.clone(), *partition), *epoch)),
            );
        }
    }
    if layout.len() > max_partitions {
        return Err(FaultKind::TooManyPartitions.into_error());
    }
    Ok((layout, epochs))
}

/// The leader epoch of the partitions the metadata gave one for.
type Epochs = HashMap<(String, i32), i32>;

/// Whether the metadata shows a lower leader epoch for a partition than the
/// one the cursor kept: epochs only grow, so the topic was made again.
fn epoch_regressed(saved: &[CursorPosition], epochs: &Epochs) -> bool {
    saved.iter().any(|p| {
        matches!(
            (p.leader_epoch, epochs.get(&(p.topic.clone(), p.partition))),
            (Some(kept), Some(&now)) if now < kept
        )
    })
}

/// `place` for each of `layout`, `PLACE_CONCURRENCY` at a time, in the order
/// of `layout`.
async fn place_all(
    source: &dyn Source,
    layout: &[(String, i32)],
    origin_of: impl Fn(&str, i32) -> Origin,
) -> Result<Vec<Placed>, DriverError> {
    let mut placed = Vec::with_capacity(layout.len());
    for chunk in layout.chunks(PLACE_CONCURRENCY) {
        placed.extend(
            futures::future::try_join_all(chunk.iter().map(|(topic, partition)| {
                let origin = origin_of(topic, *partition);
                place(source, topic, *partition, origin)
            }))
            .await?,
        );
    }
    Ok(placed)
}

/// Where `to` would put the read position of the route in every partition of
/// its topics, with the end of each partition. Asks the cluster and changes
/// nothing: an administrator's move writes the answer to the cursor.
pub async fn plan_reset(
    source: &dyn Source,
    route: &DriverRoute,
    to: ResetTo,
) -> Result<Vec<SourcePosition>, DriverError> {
    let settings = InSettings::parse(&route.external, now_ms())
        .map_err(|e| DriverError::config("config_invalid", e.to_string()).for_route())?;
    let (layout, _) = layout_of(source, &settings.topics, settings.max_partitions as usize).await?;
    let rule = match to {
        ResetTo::Earliest => StartAt::Earliest,
        ResetTo::Latest => StartAt::Latest,
        // The time is the administrator's, in the same unit the route's own
        // rule uses.
        ResetTo::Timestamp(ms) => StartAt::Timestamp(u64::try_from(ms).unwrap_or(0)),
    };
    let placed = place_all(source, &layout, |_, _| Origin::Rule(rule)).await?;
    Ok(layout
        .into_iter()
        .zip(placed)
        .map(|((topic, partition), placed)| SourcePosition {
            topic,
            partition,
            next_offset: placed.next,
            high_watermark: placed.latest.max(placed.next),
            last_ts_ms: 0,
        })
        .collect())
}

// ---------------------------------------------------------------------------
// The state of the driver
// ---------------------------------------------------------------------------

pub struct InState {
    limits: InLimits,
    cursor: Option<Arc<dyn CursorStore>>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Records lost to the retention of the source, per route, until the pump
    /// asks (`take_gap`).
    gaps: Mutex<HashMap<String, Arc<AtomicU64>>>,
    generations: AtomicU64,
    closed: AtomicBool,
}

impl InState {
    pub fn new(limits: InLimits, cursor: Option<Arc<dyn CursorStore>>) -> Self {
        Self {
            limits,
            cursor,
            sessions: Mutex::new(HashMap::new()),
            gaps: Mutex::new(HashMap::new()),
            generations: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        }
    }

    fn session(&self, route_id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().get(route_id).cloned()
    }

    pub async fn receive(
        &self,
        source: &Arc<dyn Source>,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        let deadline = Instant::now() + limits.wait;
        loop {
            let session = match self.session(&route.route_id) {
                Some(session) => session,
                None => self.open(source, route, limits).await?,
            };
            if session.stale.load(Ordering::SeqCst) {
                // An administrator moved the position: what is buffered is
                // from the old one, and what is saved is not ours to write.
                self.end(&session, false).await;
                continue;
            }
            let reported = session.failure.lock().take();
            if let Some(error) = reported {
                self.end(&session, true).await;
                return Err(error);
            }
            // While the cursor cannot be written nothing new goes out: what
            // came in is not safe to forget, and the pump's session stays.
            if !session.write_failed.load(Ordering::SeqCst) {
                let taken = self.collect(&session, limits);
                if !taken.is_empty() {
                    return Ok(taken);
                }
            }
            tokio::select! {
                _ = session.wake.notified() => {}
                _ = tokio::time::sleep_until(deadline) => return Ok(Vec::new()),
            }
        }
    }

    /// Takes the queues in turn, a chunk from each, until a limit is reached.
    fn collect(&self, session: &Session, limits: ReceiveLimits) -> Vec<InMessage> {
        let parts: Vec<Arc<Part>> = session.parts.read().clone();
        let count = parts.len();
        let first = session.turn.load(Ordering::Relaxed) % count.max(1);
        let tag = session.generation << SLOT_BITS;
        let mut out: Vec<InMessage> = Vec::new();
        let mut bytes = 0usize;
        let mut next_turn = first;
        let mut handed = session.handed.lock();
        for step in 0..count {
            let index = (first + step) % count;
            let part = &parts[index];
            let mut queue = part.queue.lock();
            let mut taken = 0;
            while taken < CHUNK && out.len() < limits.max_messages {
                // A message always goes, even one above the byte limit.
                if bytes >= limits.max_bytes && !out.is_empty() {
                    break;
                }
                let Some(buffered) = queue.pop_front() else {
                    break;
                };
                bytes += buffered.size;
                taken += 1;
                part.outstanding.fetch_add(1, Ordering::SeqCst);
                let slot = handed.mint(Entry {
                    part: index,
                    next: buffered.offset + 1,
                    bytes: buffered.size,
                    ts_ms: buffered.record.timestamp.timestamp_millis(),
                    identity: Behind::of(&buffered.record),
                    done: false,
                });
                out.push(message(part, buffered, AckToken(tag | slot)));
            }
            if taken > 0 {
                // A chunk that a limit cut short is finished first next time.
                next_turn = if taken < CHUNK && !queue.is_empty() {
                    index
                } else {
                    index + 1
                };
            }
            if out.len() >= limits.max_messages || (bytes >= limits.max_bytes && !out.is_empty()) {
                break;
            }
        }
        session.turn.store(next_turn, Ordering::Relaxed);
        out
    }

    /// Opens the session of a route: see the head of this file.
    async fn open(
        &self,
        source: &Arc<dyn Source>,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Arc<Session>, DriverError> {
        let settings = InSettings::parse(&route.external, now_ms())
            .map_err(|e| DriverError::config("config_invalid", e.to_string()).for_route())?;
        let store = self.cursor.clone().ok_or_else(|| {
            DriverError::config(
                "cursor_unavailable",
                "this connection has nowhere to keep a read position",
            )
            .for_route()
        })?;

        let (layout, mut epochs) = layout_of(
            source.as_ref(),
            &settings.topics,
            settings.max_partitions as usize,
        )
        .await?;
        // Two streams with one id would share a mark and drop each other's
        // records: a hash collision of two topic names, however unlikely, is
        // a fault of the route instead.
        let mut ids = BTreeSet::new();
        if !layout
            .iter()
            .all(|(topic, partition)| ids.insert(stream_id(&route.route_id, topic, *partition)))
        {
            return Err(DriverError::config(
                "stream_id_collision",
                "two partitions of the route would share one deduplication mark",
            )
            .for_route());
        }

        let loaded = store.load(&route.route_id).await.map_err(|e| match e {
            CursorStoreError::Lost => FaultKind::CursorLost.into_error(),
            CursorStoreError::Unavailable(_) => {
                DriverError::transient("cursor_read", "the saved read position could not be read")
                    .for_route()
            }
        })?;
        // The epoch must not be below what the marks of the route's streams
        // already have, or the topic would fence everything it writes. Only
        // the marks this node holds are looked at (`CursorStore::mark_epoch`):
        // those of its own partitions and of the replicas it keeps; a mark
        // that lives only on another node is not seen, and a route that
        // moves there with a cursor older than those marks is fenced and
        // stops with `epoch_regressed` instead of writing.
        let marked = store.mark_epoch(&route.route_id).await.map_err(|_| {
            DriverError::transient("cursor_read", "the marks of the route could not be read")
                .for_route()
        })?;
        let (epoch, saved) = match &loaded {
            // A cursor below the marks is brought above them; one at or above
            // them is kept, which is the normal case after a restart.
            Loaded::Saved(record) => {
                let epoch = record.epoch.max(1);
                (
                    if epoch < marked {
                        marked.saturating_add(1)
                    } else {
                        epoch
                    },
                    record.positions.clone(),
                )
            }
            Loaded::Fresh => (marked.saturating_add(1).max(1), Vec::new()),
        };

        // A topic made again starts at leader epoch 0 again. The metadata of
        // one broker that has not caught up with an election shows an older
        // epoch too, so the verdict waits for a second answer.
        if epoch_regressed(&saved, &epochs) {
            tokio::time::sleep(self.limits.epoch_recheck).await;
            let (_, again) = layout_of(
                source.as_ref(),
                &settings.topics,
                settings.max_partitions as usize,
            )
            .await?;
            if epoch_regressed(&saved, &again) {
                return Err(FaultKind::SourceReset.into_error());
            }
            epochs = again;
        }

        let placed = place_all(source.as_ref(), &layout, |topic, partition| {
            let saved_at = saved
                .iter()
                .find(|p| p.topic == topic && p.partition == partition);
            match saved_at {
                Some(p) => Origin::Saved {
                    next: p.next_offset,
                    last_ts_ms: p.last_ts_ms,
                    identity: p.identity,
                },
                // A partition the saved picture lacks, of a topic it has.
                None if saved.iter().any(|p| p.topic == topic) => Origin::Earliest,
                None => Origin::Rule(settings.start),
            }
        })
        .await?;

        let gap_counter = self
            .gaps
            .lock()
            .entry(route.route_id.clone())
            .or_default()
            .clone();
        let positions: Vec<CursorPosition> = layout
            .iter()
            .zip(&placed)
            .map(|((topic, partition), placed)| {
                let kept = saved
                    .iter()
                    .find(|p| p.topic == *topic && p.partition == *partition);
                // What was kept of the record behind the position holds only
                // while the position is where it was.
                let same = kept.filter(|p| p.next_offset == placed.next);
                CursorPosition {
                    topic: topic.clone(),
                    partition: *partition,
                    next_offset: placed.next,
                    last_ts_ms: same.map_or(0, |p| p.last_ts_ms),
                    identity: same.and_then(|p| p.identity),
                    leader_epoch: epochs
                        .get(&(topic.clone(), *partition))
                        .copied()
                        .or(kept.and_then(|p| p.leader_epoch)),
                }
            })
            .collect();
        let reset = match &loaded {
            Loaded::Saved(record) => record.reset.clone(),
            Loaded::Fresh => None,
        };
        let cursor =
            RouteCursor::new(store, &route.route_id, epoch, positions.clone()).with_reset(reset);
        // Written before the first message: see the head of this file.
        let unchanged = matches!(&loaded, Loaded::Saved(record)
            if record.epoch.max(1) == epoch && same_places(&record.positions, &positions));
        if !unchanged {
            cursor
                .save()
                .await
                .map_err(|_| FaultKind::CursorWrite.into_error())?;
        }
        // Counted once the new start is saved: a failed open that comes again
        // finds the same gap and must not count it twice.
        gap_counter.fetch_add(placed.iter().map(|p| p.gap).sum(), Ordering::Relaxed);

        let parts: Vec<Arc<Part>> = layout
            .iter()
            .enumerate()
            .map(|(index, (topic, partition))| {
                Arc::new(Part::new(
                    index,
                    topic,
                    *partition,
                    &self.limits.host,
                    &route.route_id,
                    epoch,
                ))
            })
            .collect();
        let share = limits.max_bytes / parts.len().max(1);
        let fetch_bytes = self.limits.fetch_max_bytes.min(share).max(MIN_FETCH_BYTES);
        let session = Arc::new(Session {
            // 16 bits: the generation wraps after 65536 sessions of this
            // connection. A token that old would have to be acknowledged by
            // a pump that kept it through all of them, and the pump drops
            // what it holds whenever a session or its connection ends.
            generation: self.generations.fetch_add(1, Ordering::Relaxed) & 0xFFFF,
            route_id: route.route_id.clone(),
            topics: settings.topics.clone(),
            max_partitions: settings.max_partitions as usize,
            limits: self.limits.clone(),
            fetch_bytes: i32::try_from(fetch_bytes).unwrap_or(i32::MAX),
            cancel: CancellationToken::new(),
            parts: RwLock::new(parts.clone()),
            budget: Budget {
                limit: limits.max_bytes,
                used: AtomicUsize::new(0),
                freed: Notify::new(),
            },
            wake: Notify::new(),
            failure: Mutex::new(None),
            write_failed: AtomicBool::new(false),
            stale: AtomicBool::new(false),
            ready: AtomicUsize::new(0),
            cursor,
            handed: Mutex::new(Handed::default()),
            turn: AtomicUsize::new(0),
            gap: gap_counter,
        });
        for (part, placed) in parts.into_iter().zip(placed) {
            tokio::spawn(prefetch(
                session.clone(),
                source.clone(),
                part,
                placed.next,
                placed.check,
            ));
        }
        tokio::spawn(keep(session.clone(), source.clone()));

        let displaced = self
            .sessions
            .lock()
            .insert(route.route_id.clone(), session.clone());
        if let Some(old) = displaced {
            old.cancel.cancel();
        }
        if self.closed.load(Ordering::SeqCst) {
            self.end(&session, true).await;
            return Err(DriverError::transient(
                "closed",
                "the bridge closed the connection",
            ));
        }
        Ok(session)
    }

    /// Ends a session: its tasks stop, its buffers go, and with `save` the
    /// positions reached are written once more. What was handed out and not
    /// acknowledged comes back from the cursor at the next open.
    async fn end(&self, session: &Arc<Session>, save: bool) {
        session.cancel.cancel();
        {
            let mut sessions = self.sessions.lock();
            if sessions
                .get(&session.route_id)
                .is_some_and(|held| Arc::ptr_eq(held, session))
            {
                sessions.remove(&session.route_id);
            }
        }
        if save && session.limits.save_on_end {
            let _ = tokio::time::timeout(FINAL_WRITE, session.cursor.save_if_changed()).await;
        }
    }

    pub async fn release(&self, route: &DriverRoute) {
        if let Some(session) = self.session(&route.route_id) {
            self.end(&session, true).await;
        }
    }

    /// The route is gone for good: its saved position is void.
    pub async fn discard(&self, route: &DriverRoute) {
        if let Some(session) = self.session(&route.route_id) {
            self.end(&session, false).await;
        }
        self.gaps.lock().remove(&route.route_id);
        // The write makes no topic: a bridge with only out routes has no
        // cursor topic, and the tombstone of an out route finds none.
        if let Some(store) = &self.cursor {
            let tombstone = super::super::cursor_store::CursorRecord::tombstone(
                &route.route_id,
                now_ms() as i64,
            );
            let _ = tokio::time::timeout(FINAL_WRITE, store.save(&tombstone)).await;
        }
    }

    /// Ends every session, saving the positions: the connection is closing.
    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let all: Vec<Arc<Session>> = self.sessions.lock().values().cloned().collect();
        futures::future::join_all(all.iter().map(|session| self.end(session, true))).await;
    }

    /// Settles the records of `tokens`: the position of their partitions
    /// moves past them and their bytes go back to the budget.
    pub fn settle(&self, route: &DriverRoute, tokens: &[AckToken]) {
        let Some(session) = self.session(&route.route_id) else {
            return;
        };
        let mut freed = 0;
        let mut touched: Vec<usize> = Vec::new();
        // The last record of each partition that this call settles: the
        // position moves there once, with its fingerprint.
        let mut last: Vec<(usize, i64, i64, Behind)> = Vec::new();
        {
            let mut handed = session.handed.lock();
            for AckToken(token) in tokens {
                if token >> SLOT_BITS != session.generation {
                    continue;
                }
                if let Some((part, next, bytes, ts_ms, identity)) = handed.settle(token & SLOT_MASK)
                {
                    match last.iter_mut().find(|(p, ..)| *p == part) {
                        Some(entry) if next > entry.1 => *entry = (part, next, ts_ms, identity),
                        Some(_) => {}
                        None => last.push((part, next, ts_ms, identity)),
                    }
                    freed += bytes;
                    if let Some(part) = session.parts.read().get(part) {
                        part.outstanding.fetch_sub(1, Ordering::SeqCst);
                    }
                    if !touched.contains(&part) {
                        touched.push(part);
                    }
                }
            }
        }
        for (part, next, ts_ms, identity) in last {
            session
                .cursor
                .advance(part, next, Some((ts_ms, identity.fingerprint())));
        }
        let parts = session.parts.read().clone();
        for index in touched {
            session.settle_to_read_end(&parts[index]);
        }
        if freed > 0 {
            session.budget.release(freed);
        }
    }

    /// Whether every partition of the route has fetched, without a failure,
    /// and the cursor can be written. A route without a session is not
    /// established.
    pub fn ready(&self, route: &DriverRoute) -> bool {
        self.session(&route.route_id).is_some_and(|session| {
            session.failure.lock().is_none()
                && !session.write_failed.load(Ordering::SeqCst)
                && session.ready.load(Ordering::SeqCst) == session.parts.read().len()
        })
    }

    /// What is wrong with the route without ending its session: the cursor
    /// cannot be written. It stays until a write goes through.
    pub fn fault(&self, route: &DriverRoute) -> Option<DriverError> {
        self.session(&route.route_id)
            .filter(|session| session.write_failed.load(Ordering::SeqCst))
            .map(|_| FaultKind::CursorWrite.into_error())
    }

    /// Whether the cursor of `route_id` has a newer epoch than the session's
    /// (see `BridgeDriver::epoch_moved`).
    pub async fn epoch_moved(&self, route_id: &str, epoch: u32) -> EpochCheck {
        // No session: it ended, and so did the tokens of its messages. Their
        // acknowledgement does nothing, and the next session reads again from
        // its own cursor; holding them back would only report a fault that
        // is not there.
        let Some(session) = self.session(route_id) else {
            return EpochCheck::Moved;
        };
        // A session of a higher epoch already replaced the one the fenced
        // messages were read under.
        if session.cursor.epoch() > epoch {
            return EpochCheck::Moved;
        }
        match session.cursor.newer_epoch().await {
            Ok(Some(_)) => {
                session.stale.store(true, Ordering::SeqCst);
                session.wake.notify_one();
            }
            Ok(None) => {}
            // Not reading the news is not finding none: calling it a
            // regression would show a fault of the route for a move that is
            // only not seen yet.
            Err(_) if !session.stale.load(Ordering::SeqCst) => return EpochCheck::Unknown,
            Err(_) => {}
        }
        if session.stale.load(Ordering::SeqCst) {
            EpochCheck::Moved
        } else {
            EpochCheck::Regressed
        }
    }

    /// The epoch the live session of the route reads under, `0` with none.
    pub fn cursor_epoch(&self, route_id: &str) -> u32 {
        self.session(route_id)
            .map_or(0, |session| session.cursor.epoch())
    }

    /// The last manual move of the read position of the route, as the live
    /// session has it.
    pub fn cursor_reset(&self, route: &DriverRoute) -> Option<CursorReset> {
        self.session(&route.route_id)?.cursor.reset()
    }

    pub fn take_gap(&self, route: &DriverRoute) -> u64 {
        self.gaps
            .lock()
            .get(&route.route_id)
            .map_or(0, |gap| gap.swap(0, Ordering::Relaxed))
    }

    pub fn positions(&self, route: &DriverRoute) -> Vec<SourcePosition> {
        let Some(session) = self.session(&route.route_id) else {
            return Vec::new();
        };
        let parts = session.parts.read().clone();
        session
            .cursor
            .positions()
            .into_iter()
            .zip(parts)
            .map(|(position, part)| SourcePosition {
                topic: position.topic,
                partition: position.partition,
                next_offset: position.next_offset,
                high_watermark: part.high.load(Ordering::Relaxed).max(position.next_offset),
                last_ts_ms: position.last_ts_ms,
            })
            .collect()
    }
}

/// The same partitions at the same offsets (the timestamps do not count).
fn same_places(saved: &[CursorPosition], now: &[CursorPosition]) -> bool {
    let key = |p: &CursorPosition| (p.topic.clone(), p.partition, p.next_offset);
    let mut a: Vec<_> = saved.iter().map(key).collect();
    let mut b: Vec<_> = now.iter().map(key).collect();
    a.sort();
    b.sort();
    a == b
}

/// The message of a record. A header of ours that a producer also wrote is
/// kept under the external prefix, like the `tf` names of any source: the
/// producer cannot say a record is a tombstone, or where it comes from.
fn message(part: &Part, buffered: Buffered, token: AckToken) -> InMessage {
    let Buffered { offset, record, .. } = buffered;
    let tombstone = record.value.is_none();
    let correlation_id = record
        .headers
        .get(CORRELATION_ID_HEADER)
        .and_then(|value| std::str::from_utf8(value).ok())
        .map(str::to_string);
    let mut headers: Vec<(String, Bytes)> = record
        .headers
        .into_iter()
        .map(|(name, value)| {
            let ours = [TOMBSTONE_HEADER, TOPIC_HEADER, TIMESTAMP_HEADER].contains(&name.as_str());
            let name = if ours {
                format!("{EXTERNAL_PREFIX}{name}")
            } else {
                name
            };
            (name, Bytes::from(value))
        })
        .collect();
    if tombstone {
        headers.push((TOMBSTONE_HEADER.to_string(), Bytes::from_static(b"1")));
    }
    headers.push((TOPIC_HEADER.to_string(), Bytes::from(part.topic.clone())));
    headers.push((
        TIMESTAMP_HEADER.to_string(),
        Bytes::from(record.timestamp.timestamp_millis().to_string()),
    ));
    InMessage {
        source: part.source.clone(),
        src_id: format!("{}/{}/{}", part.topic, part.partition, offset),
        key: record.key.map(Bytes::from),
        headers,
        payload: Bytes::from(record.value.unwrap_or_default()),
        correlation_id,
        stream: Some(StreamSeq {
            producer_id: part.producer_id.clone(),
            epoch: part.epoch,
            seq: offset as u64,
        }),
        token,
    }
}

// ---------------------------------------------------------------------------
// The tasks of a session
// ---------------------------------------------------------------------------

/// What a failed fetch makes of the partition's task.
enum Reaction {
    /// Try again after a pause; the third in a row is reported.
    Retry(DriverError),
    Fail(DriverError),
}

fn reaction_to(error: DriverError) -> Reaction {
    // A time limit that ran out is not tried three times: it is 30 s by
    // default, and the third would be reported after a minute and a half.
    // (The partition's own fetch connection is dropped with the request, so
    // the next session starts clean.) Answers that come fast and say "not
    // now" (a leader that moved, a connection that closed) are ridden out.
    if error.class == ErrorClass::Transient && error.code != FaultKind::Timeout.code() {
        Reaction::Retry(error)
    } else {
        Reaction::Fail(error)
    }
}

/// Reads one partition ahead of the pump, from `start`. With `check` the first
/// fetch starts at the record behind `start`, judges it, and drops it: the
/// bytes it brought are inside what a fetch may bring anyway, and no request
/// of its own is made for it.
async fn prefetch(
    session: Arc<Session>,
    source: Arc<dyn Source>,
    part: Arc<Part>,
    start: i64,
    mut check: Option<Identity>,
) {
    let cancel = session.cancel.clone();
    let mut offset = check.as_ref().map_or(start, |identity| identity.behind);
    let mut strikes = 0;
    loop {
        if !session.budget.wait_room(&cancel).await {
            return;
        }
        let fetched = tokio::select! {
            _ = cancel.cancelled() => return,
            fetched = source.fetch(
                &part.topic,
                part.partition,
                offset,
                session.fetch_bytes,
                session.limits.fetch_max_wait,
            ) => fetched,
        };
        let failure = match fetched {
            Ok(mut fetched) => {
                if let Some(identity) = check.take() {
                    if !confirm_identity(&identity, &mut fetched.records) {
                        session.fail(FaultKind::SourceReset.into_error());
                        return;
                    }
                    offset = start;
                }
                strikes = 0;
                if !part.fetched.swap(true, Ordering::SeqCst) {
                    session.ready.fetch_add(1, Ordering::SeqCst);
                }
                part.high.store(fetched.high_watermark, Ordering::Relaxed);
                offset = fetched.next_offset.max(offset);
                enqueue(&session, &part, fetched.records, offset);
                session.settle_to_read_end(&part);
                continue;
            }
            Err(failure) => failure,
        };
        // Retention moved on between the placing and the fetch that starts one
        // record early: the position is placed again by the next open, and
        // the fetch goes on from it without the comparison.
        if check.is_some() && matches!(failure.root_cause(), Failure::OffsetOutOfRange) {
            check = None;
            offset = start;
            continue;
        }
        let reaction = if matches!(failure.root_cause(), Failure::OffsetOutOfRange) {
            match recover(&session, source.as_ref(), &part, offset).await {
                Ok(Some(at)) => {
                    offset = at;
                    continue;
                }
                // In range after all: the broker moved meanwhile; once more.
                Ok(None) => reaction_to(open_error(&failure)),
                Err(error) => reaction_to(error),
            }
        } else {
            reaction_to(open_error(&failure))
        };
        match reaction {
            Reaction::Fail(error) => {
                session.fail(error);
                return;
            }
            Reaction::Retry(error) => {
                strikes += 1;
                if strikes >= STRIKES {
                    session.fail(error);
                    return;
                }
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(session.limits.retry_delays[strikes - 1]) => {}
                }
            }
        }
    }
}

/// Queues the records of a fetch, and notes how far the fetch read (`read_to`).
fn enqueue(session: &Session, part: &Part, records: Vec<RecordAndOffset>, read_to: i64) {
    let mut bytes = 0;
    {
        let mut queue = part.queue.lock();
        part.read_to.store(read_to, Ordering::SeqCst);
        for RecordAndOffset { record, offset } in records {
            let size = record.approximate_size();
            bytes += size;
            queue.push_back(Buffered {
                offset,
                record,
                size,
            });
        }
    }
    if bytes > 0 {
        session.budget.add(bytes);
        session.wake.notify_one();
    }
}

/// The offset a partition is read from after the source said it is out of
/// range: the start of the partition when retention went past it (the gap is
/// counted, and the position moves with it), an error when it is beyond the
/// end of the partition (the topic was made again, or a leader that was not
/// in sync took over). `None` when the offset is in range after all.
async fn recover(
    session: &Session,
    source: &dyn Source,
    part: &Part,
    offset: i64,
) -> Result<Option<i64>, DriverError> {
    let (earliest, latest) = tokio::try_join!(
        source.offset(&part.topic, part.partition, OffsetAt::Earliest),
        source.offset(&part.topic, part.partition, OffsetAt::Latest),
    )
    .map_err(|f| open_error(&f))?;
    if offset > latest {
        return Err(FaultKind::SourceReset.into_error());
    }
    if offset < earliest {
        session.cursor.advance(part.index, earliest, None);
        // Counted once the new position is saved: when the save fails the
        // fetch comes back here, and the gap must not be counted twice.
        session
            .cursor
            .save()
            .await
            .map_err(|_| FaultKind::CursorWrite.into_error())?;
        session.gap.fetch_add(
            u64::try_from(earliest - offset).unwrap_or(0),
            Ordering::Relaxed,
        );
        return Ok(Some(earliest));
    }
    Ok(None)
}

/// Writes the cursor, sees a new epoch of it, and looks for new partitions.
async fn keep(session: Arc<Session>, source: Arc<dyn Source>) {
    let limits = session.limits.clone();
    let mut next_refresh = Instant::now() + limits.metadata_refresh;
    loop {
        // A route of many partitions writes a bigger record, less often.
        let partitions = u32::try_from(session.parts.read().len()).unwrap_or(u32::MAX);
        let every = limits
            .write_every
            .max(limits.write_per_partition.saturating_mul(partitions));
        tokio::select! {
            _ = session.cancel.cancelled() => return,
            _ = tokio::time::sleep(every) => {}
        }
        // The epoch first: a driver that has seen a higher one writes nothing,
        // so the window in which it can still write its old one is the time
        // between this look and the write below.
        if matches!(session.cursor.newer_epoch().await, Ok(Some(_))) {
            session.stale.store(true, Ordering::SeqCst);
            session.wake.notify_one();
        }
        match session.cursor.save_if_due(limits.keep_alive).await {
            Ok(()) => {
                if session.write_failed.swap(false, Ordering::SeqCst) {
                    session.wake.notify_one();
                }
            }
            Err(_) => session.write_failed.store(true, Ordering::SeqCst),
        }
        if Instant::now() >= next_refresh {
            next_refresh = Instant::now() + limits.metadata_refresh;
            refresh(&session, &source).await;
        }
    }
}

/// Adds the partitions the topics have gained, and looks at their leader
/// epochs: one below what the cursor kept is a topic made again within one
/// refresh interval, which the position alone cannot show.
async fn refresh(session: &Arc<Session>, source: &Arc<dyn Source>) {
    // A question that fails now is asked again at the next round.
    let Ok(mut views) = source.topics(session.topics.clone()).await else {
        return;
    };
    if !leader_epochs_hold(session, &views) {
        // Metadata of a broker that has not caught up shows an older epoch
        // too: ask again before calling it another topic.
        tokio::select! {
            _ = session.cancel.cancelled() => return,
            _ = tokio::time::sleep(session.limits.epoch_recheck) => {}
        }
        let Ok(again) = source.topics(session.topics.clone()).await else {
            return;
        };
        if !leader_epochs_hold(session, &again) {
            session.fail(FaultKind::SourceReset.into_error());
            return;
        }
        views = again;
    }
    let mut added: Vec<(String, i32)> = Vec::new();
    for topic in &session.topics {
        let view = views.iter().find(|view| view.topic == *topic);
        let partitions = match check_topic(view, Right::Read) {
            Ok((partitions, _)) => partitions,
            Err(error) => {
                session.fail(error);
                return;
            }
        };
        let known = session
            .parts
            .read()
            .iter()
            .filter(|part| part.topic == *topic)
            .count();
        added.extend((known..partitions).map(|p| (topic.clone(), p as i32)));
    }
    if added.is_empty() {
        return;
    }
    if session.parts.read().len() + added.len() > session.max_partitions {
        session.fail(FaultKind::TooManyPartitions.into_error());
        return;
    }
    for (topic, partition) in added {
        let Ok(placed) = place(source.as_ref(), &topic, partition, Origin::Earliest).await else {
            return;
        };
        let leader_epoch = views
            .iter()
            .find(|view| view.topic == topic)
            .and_then(|view| view.leader_epochs.get(&partition).copied());
        let index = session.cursor.push(CursorPosition {
            topic: topic.clone(),
            partition,
            next_offset: placed.next,
            last_ts_ms: 0,
            identity: None,
            leader_epoch,
        });
        let part = Arc::new(Part::new(
            index,
            &topic,
            partition,
            &session.limits.host,
            &session.route_id,
            session.cursor.epoch(),
        ));
        session.parts.write().push(part.clone());
        tokio::spawn(prefetch(
            session.clone(),
            source.clone(),
            part,
            placed.next,
            None,
        ));
    }
    if session.cursor.save().await.is_err() {
        session.write_failed.store(true, Ordering::SeqCst);
    }
}

/// Notes the leader epochs of `views` in the cursor; `false` when one is below
/// what the cursor kept.
fn leader_epochs_hold(session: &Session, views: &[TopicView]) -> bool {
    let parts: Vec<Arc<Part>> = session.parts.read().clone();
    parts.iter().all(|part| {
        let now = views
            .iter()
            .find(|view| view.topic == part.topic)
            .and_then(|view| view.leader_epochs.get(&part.partition).copied());
        session.cursor.observe_leader_epoch(part.index, now)
    })
}
