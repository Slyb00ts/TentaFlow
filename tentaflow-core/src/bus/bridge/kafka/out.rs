// =============================================================================
// File: bus/bridge/kafka/out.rs - the out routes of the Kafka driver
// =============================================================================
// PLAN-M5-MOSTKI section 18.2. A batch of `OutMessage`s becomes produce
// requests, one per (topic, partition) of the cluster at a time:
//
//   destination  the expression result, else `external.topic`; a name from an
//                expression is checked here (`validate_topic_name`)
//   partition    key: Java's murmur2 of the key, or the TentaBus partition of
//                the record when it has none; round: one partition for the
//                whole batch, the next batch takes the next one; fixed
//   grouping     the messages of a (topic, partition) keep their order and
//                are cut into requests of `batch_bytes`; groups run side by
//                side, the requests of a group one after the other
//   bisection    a request the broker refuses as a whole for a reason that
//                lies in one record (too large, corrupt, invalid) is
//                halved, first half first, down to the record; the records
//                behind a refused one are still sent and delivered
//
// Anything else that goes wrong with a request stops its group: the messages
// not yet sent get the same outcome, so no message overtakes another of its
// partition. `Err` is for the case where no message got an answer at all.
//
// The topics' partition counts are looked up in `OutState::topics`, refreshed
// when older than `metadata_refresh`, and forgotten after a leader error. A
// topic the broker refuses stays refused for `NEGATIVE_TTL`, for a topic named
// by an expression only: it is one wrong message, and asking the broker again
// for each of them would be the same question over and over.
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use parking_lot::Mutex;
use rskafka::chrono::{DateTime, Utc};
use rskafka::client::partition::Compression;
use rskafka::record::Record;
use serde_json::Value;
use tokio::time::Instant;

use super::super::driver::{
    DriverError, DriverRoute, ErrorClass, ErrorScope, OutMessage, SendOutcome,
};
use super::conn::{Connection, TopicView};
use super::errors::{
    classify, Failure, FaultKind, TopicSource, Verdict, PERMANENT_INVALID_TOPIC_NAME,
    PERMANENT_PARTITION_NOT_FOUND,
};
use super::murmur2::partition_for_key;
use super::settings::{validate_topic_name, OutSettings, Partitioner};

/// How long a topic that the broker refused (it does not exist, the login may
/// not use it) is not asked about again, for a topic named by an expression.
pub const NEGATIVE_TTL: Duration = Duration::from_secs(30);

/// The most topics whose partition count is remembered. Topics named by an
/// expression come and go; the oldest are forgotten first.
const MAX_CACHED_TOPICS: usize = 4096;

/// What a record and a request add to the bytes of key, value and headers on
/// the wire (record batch v2): the batch header, and per record its length,
/// attributes, deltas and the lengths of key, value and header count.
const BATCH_OVERHEAD: usize = 61;
const RECORD_OVERHEAD: usize = 36;
/// The two lengths in front of a header's name and value.
const HEADER_OVERHEAD: usize = 10;

const CONTENT_TYPE_HEADER: &str = "content-type";
pub(super) const CORRELATION_ID_HEADER: &str = "correlation-id";

/// What the out routes ask of the cluster.
#[async_trait]
pub trait Cluster: Send + Sync {
    /// The metadata of `topics`.
    async fn topics(&self, topics: Vec<String>) -> Result<Vec<TopicView>, Failure>;

    /// One produce request: all the records or none.
    async fn produce(
        &self,
        topic: &str,
        partition: i32,
        records: Vec<Record>,
        compression: Compression,
    ) -> Result<(), Failure>;
}

#[async_trait]
impl Cluster for Connection {
    async fn topics(&self, topics: Vec<String>) -> Result<Vec<TopicView>, Failure> {
        Connection::topics(self, topics).await
    }

    async fn produce(
        &self,
        topic: &str,
        partition: i32,
        records: Vec<Record>,
        compression: Compression,
    ) -> Result<(), Failure> {
        Connection::produce(self, topic, partition, records, compression).await
    }
}

/// The most groups of a batch that are found by a scan; a batch of a handful
/// of partitions (the usual one) is cheaper to scan than to hash by name.
const SCAN_GROUPS: usize = 32;

/// The settings of the bridge that out routes use.
#[derive(Debug, Clone, Copy)]
pub struct OutLimits {
    pub compression: Compression,
    pub batch_bytes: usize,
    pub metadata_refresh: Duration,
}

/// The partition count of a topic, or why the broker has none to tell.
type Known = Result<usize, Failure>;

struct Cached {
    known: Known,
    at: Instant,
}

impl Cached {
    fn usable(&self, source: TopicSource, now: Instant, refresh: Duration) -> bool {
        let age = now.saturating_duration_since(self.at);
        match (&self.known, source) {
            (Ok(_), _) => age < refresh,
            (Err(_), TopicSource::Expression) => age < NEGATIVE_TTL,
            // A topic of the route may have been created since.
            (Err(_), TopicSource::Fixed) => false,
        }
    }
}

/// What became of a message before the broker was asked, or of a group.
#[derive(Debug, Clone)]
enum Settled {
    Out(SendOutcome),
    /// The call failed in a way that is no answer about the message (the
    /// network, the login, a topic of the route that is not there).
    Fault(DriverError),
}

fn settle(failure: &Failure, source: TopicSource) -> Settled {
    match classify(failure, source) {
        Verdict::Permanent(text) => Settled::Out(SendOutcome::Permanent(text.to_string())),
        Verdict::Retry(code) => Settled::Out(SendOutcome::Retry(code.to_string())),
        // A broker that no longer takes the version of a request is no
        // restarting broker, whatever the connection did before.
        Verdict::Fault(kind) if matches!(failure.root_cause(), Failure::UnsupportedVersion) => {
            Settled::Fault(kind.into_error())
        }
        // A produce that got no answer has already cost the connection of its
        // leader and its partition client (`Connection::produce`), so there is
        // nothing left for the pump to drop: the connection of the bridge,
        // which the other routes share, is not suspect for it. (A frozen
        // broker that leads one partition used to cut the in route off for a
        // connect timeout at every produce that ran out of time.) Only that
        // one: a metadata question, the bootstrap or a connect that ran out
        // of time says the cluster itself does not answer, and that is the
        // connection's fault (an out-only bridge has no other way to learn
        // it).
        Verdict::Fault(FaultKind::Timeout) if failure.is_unanswered() => {
            Settled::Fault(FaultKind::Timeout.into_error_after_connect().for_route())
        }
        Verdict::Fault(kind) => Settled::Fault(kind.into_error_after_connect()),
    }
}

/// The messages of one (topic, partition), as indices into the batch.
struct Group<'a> {
    topic: &'a str,
    partition: i32,
    source: TopicSource,
    indices: Vec<usize>,
}

/// What is kept of an out route between its batches: its settings, parsed
/// once, and the partition its next `round` batch sticks to.
struct RouteState {
    external: Value,
    settings: Arc<OutSettings>,
    turn: usize,
}

pub struct OutState {
    limits: OutLimits,
    topics: Mutex<HashMap<String, Cached>>,
    routes: Mutex<HashMap<String, RouteState>>,
}

impl OutState {
    pub fn new(limits: OutLimits) -> Self {
        Self {
            limits,
            topics: Mutex::new(HashMap::new()),
            routes: Mutex::new(HashMap::new()),
        }
    }

    /// The settings of `route` (parsed again only when they changed) and the
    /// turn of its next batch.
    fn route_settings(
        &self,
        route: &DriverRoute,
    ) -> Result<(Arc<OutSettings>, usize), DriverError> {
        let mut routes = self.routes.lock();
        if let Some(state) = routes
            .get_mut(&route.route_id)
            .filter(|state| state.external == route.external)
        {
            state.turn = state.turn.wrapping_add(1);
            return Ok((state.settings.clone(), state.turn.wrapping_sub(1)));
        }
        // A route without a topic needs a destination expression; the driver
        // is not told whether the mapping has one, so a batch tells (in `send`).
        let settings = Arc::new(
            OutSettings::parse(&route.external, true)
                .map_err(|e| DriverError::config("config_invalid", e.to_string()).for_route())?,
        );
        let turn = routes.get(&route.route_id).map_or(0, |state| state.turn);
        routes.insert(
            route.route_id.clone(),
            RouteState {
                external: route.external.clone(),
                settings: settings.clone(),
                turn: turn.wrapping_add(1),
            },
        );
        Ok((settings, turn))
    }

    /// How many topics are remembered.
    #[cfg(test)]
    pub fn cached_topics(&self) -> usize {
        self.topics.lock().len()
    }

    /// Remembers what was learned of some topics: first forgets what is too
    /// old to be used any more, then the oldest beyond the cap.
    fn remember(&self, learned: Vec<(String, Cached)>, now: Instant) {
        let keep = self.limits.metadata_refresh.max(NEGATIVE_TTL);
        let mut cache = self.topics.lock();
        cache.retain(|_, c| now.saturating_duration_since(c.at) < keep);
        cache.extend(learned);
        while cache.len() > MAX_CACHED_TOPICS {
            let Some(oldest) = cache
                .iter()
                .min_by_key(|(_, c)| c.at)
                .map(|(t, _)| t.clone())
            else {
                break;
            };
            cache.remove(&oldest);
        }
    }

    pub async fn send<C: Cluster>(
        &self,
        cluster: &C,
        route: &DriverRoute,
        mut batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        let (settings, turn) = self.route_settings(route)?;
        // The records the pump built ahead of the send (`prebuild`), by index;
        // a record that is sent again (a refused request is halved) is built
        // from its message.
        let ready = Mutex::new(
            batch
                .iter_mut()
                .map(|message| message.prebuilt.take())
                .collect::<Vec<Option<Record>>>(),
        );
        if settings.topic.is_none() && batch.iter().any(|m| m.destination.is_none()) {
            return Err(DriverError::config(
                "topic_required",
                "an out route needs a topic or a destination expression",
            )
            .for_route());
        }
        let fixed_topic = settings.topic.as_deref().unwrap_or_default();
        let mut settled: Vec<Option<Settled>> = vec![None; batch.len()];

        // Where each message goes; the names an expression made are checked.
        let mut destinations: Vec<Option<(&str, TopicSource)>> = Vec::with_capacity(batch.len());
        let mut wanted: BTreeMap<&str, TopicSource> = BTreeMap::new();
        // The name checked last: a route sends nearly all its messages to one
        // topic, and its name is not checked or looked up again for each.
        let mut previous: Option<(&str, TopicSource)> = None;
        for (i, message) in batch.iter().enumerate() {
            let (name, source) = match &message.destination {
                Some(name) => (name.as_str(), TopicSource::Expression),
                None => (fixed_topic, TopicSource::Fixed),
            };
            if previous == Some((name, source)) {
                destinations.push(previous);
                continue;
            }
            if name.is_empty() || validate_topic_name(name).is_err() {
                settled[i] = Some(Settled::Out(SendOutcome::Permanent(
                    PERMANENT_INVALID_TOPIC_NAME.to_string(),
                )));
                destinations.push(None);
                continue;
            }
            let entry = wanted.entry(name).or_insert(source);
            if source == TopicSource::Fixed {
                *entry = source;
            }
            previous = Some((name, source));
            destinations.push(previous);
        }

        let known = self.resolve(cluster, &wanted).await;
        let mut groups: Vec<Group> = Vec::new();
        // Past `SCAN_GROUPS` groups (many topics from an expression) the
        // groups are found by hash instead of by a scan.
        let mut group_of: Option<HashMap<(&str, i32), usize>> = None;
        for (i, message) in batch.iter().enumerate() {
            let Some((topic, source)) = destinations[i] else {
                continue;
            };
            let placed = match &known[topic] {
                Ok(partitions) => place(&settings, message, *partitions, turn, source),
                Err(failure) => Err(settle(failure, source)),
            };
            match placed {
                Ok(partition) => {
                    let found = match &group_of {
                        Some(index) => index.get(&(topic, partition)).copied(),
                        None => groups
                            .iter()
                            .position(|g| g.partition == partition && g.topic == topic),
                    };
                    let at = match found {
                        Some(at) => at,
                        None => {
                            groups.push(Group {
                                topic,
                                partition,
                                // The topic of the route wins over the same name
                                // from an expression: its failures are the route's.
                                source: wanted[topic],
                                indices: Vec::new(),
                            });
                            let at = groups.len() - 1;
                            match &mut group_of {
                                Some(index) => {
                                    index.insert((topic, partition), at);
                                }
                                None if groups.len() > SCAN_GROUPS => {
                                    group_of = Some(
                                        groups
                                            .iter()
                                            .enumerate()
                                            .map(|(at, g)| ((g.topic, g.partition), at))
                                            .collect(),
                                    );
                                }
                                None => {}
                            }
                            at
                        }
                    };
                    groups[at].indices.push(i);
                }
                Err(early) => settled[i] = Some(early),
            }
        }

        let timestamp = Utc::now();
        let ran = futures::future::join_all(
            groups
                .iter()
                .map(|group| self.run_group(cluster, group, &batch, timestamp, &ready)),
        )
        .await;
        let mut answered = false;
        for (i, result) in ran.into_iter().flatten() {
            answered |= matches!(result, Settled::Out(_));
            settled[i] = Some(result);
        }

        if !answered {
            let fault = settled.iter().flatten().find_map(|s| match s {
                Settled::Fault(e) => Some(e.clone()),
                Settled::Out(_) => None,
            });
            if let Some(fault) = fault {
                return Err(fault);
            }
        }
        Ok(settled
            .into_iter()
            .map(|s| match s {
                Some(Settled::Out(outcome)) => outcome,
                // A fault that the messages answered by the broker did not
                // share. `Err` would make the pump send the delivered ones
                // again, so it is an outcome. A fault of the route or of the
                // configuration (a topic that is not there, a version the
                // broker no longer takes) is `Retry`: the pump waits and tries
                // again in order and does not rebuild a connection that is
                // fine. The status then shows the retry code until the next
                // batch fails as a whole and reports the fault itself.
                // Only a lost connection is `Transient`, which makes the pump
                // suspect it.
                Some(Settled::Fault(e))
                    if e.scope == ErrorScope::Route || e.class != ErrorClass::Transient =>
                {
                    SendOutcome::Retry(e.code)
                }
                Some(Settled::Fault(e)) => SendOutcome::Transient(e.code),
                None => SendOutcome::Transient("not_sent".to_string()),
            })
            .collect())
    }

    /// The partition count of every topic of `wanted`, from the cache where it
    /// is fresh and from one metadata request for the rest.
    async fn resolve<'a, C: Cluster>(
        &self,
        cluster: &C,
        wanted: &BTreeMap<&'a str, TopicSource>,
    ) -> HashMap<&'a str, Known> {
        let now = Instant::now();
        let mut known = HashMap::with_capacity(wanted.len());
        let mut stale: Vec<&'a str> = Vec::new();
        {
            let cache = self.topics.lock();
            for (&topic, &source) in wanted {
                match cache
                    .get(topic)
                    .filter(|c| c.usable(source, now, self.limits.metadata_refresh))
                {
                    Some(cached) => {
                        known.insert(topic, cached.known.clone());
                    }
                    None => stale.push(topic),
                }
            }
        }
        if stale.is_empty() {
            return known;
        }
        match cluster
            .topics(stale.iter().map(|t| t.to_string()).collect())
            .await
        {
            Ok(views) => {
                let mut learned = Vec::new();
                for topic in stale {
                    let view = views.iter().find(|v| v.topic == topic);
                    let (entry, cacheable) = match view {
                        None => (Err(Failure::UnknownTopicOrPartition), true),
                        Some(v) => match &v.failure {
                            Some(failure) => (Err(failure.clone()), true),
                            // A topic that is just being created.
                            None if v.partitions == 0 => (Err(Failure::LeaderNotAvailable), false),
                            None => (Ok(v.partitions), true),
                        },
                    };
                    if cacheable {
                        learned.push((
                            topic.to_string(),
                            Cached {
                                known: entry.clone(),
                                at: now,
                            },
                        ));
                    }
                    known.insert(topic, entry);
                }
                self.remember(learned, now);
            }
            Err(failure) => {
                for topic in stale {
                    known.insert(topic, Err(failure.clone()));
                }
            }
        }
        known
    }

    /// Sends the messages of a group, request after request. The outcome of
    /// each message of the group is in the answer.
    async fn run_group<C: Cluster>(
        &self,
        cluster: &C,
        group: &Group<'_>,
        batch: &[OutMessage],
        timestamp: DateTime<Utc>,
        ready: &Mutex<Vec<Option<Record>>>,
    ) -> Vec<(usize, Settled)> {
        let mut results = Vec::with_capacity(group.indices.len());
        // Requests still to send, the next one on top.
        let mut pending: Vec<&[usize]> = cut(&group.indices, batch, self.limits.batch_bytes);
        pending.reverse();
        let mut stopped: Option<Settled> = None;
        while let Some(part) = pending.pop() {
            if let Some(outcome) = &stopped {
                results.extend(part.iter().map(|&i| (i, outcome.clone())));
                continue;
            }
            let records = {
                let mut ready = ready.lock();
                part.iter()
                    .map(|&i| {
                        ready[i]
                            .take()
                            .unwrap_or_else(|| record(&batch[i], timestamp))
                    })
                    .collect()
            };
            match cluster
                .produce(
                    group.topic,
                    group.partition,
                    records,
                    self.limits.compression,
                )
                .await
            {
                Ok(()) => results.extend(
                    part.iter()
                        .map(|&i| (i, Settled::Out(SendOutcome::Delivered))),
                ),
                Err(failure) => {
                    self.note_refusal(group.topic, group.source, &failure);
                    if failure.root_cause().is_batch_permanent() && part.len() > 1 {
                        let (first, second) = part.split_at(part.len() / 2);
                        pending.push(second);
                        pending.push(first);
                        continue;
                    }
                    let outcome = settle(&failure, group.source);
                    results.extend(part.iter().map(|&i| (i, outcome.clone())));
                    // A refused single record is that record's own business:
                    // the ones behind it go on. Anything else stops the group.
                    if !failure.root_cause().is_batch_permanent() {
                        stopped = Some(outcome);
                    }
                }
            }
        }
        results
    }

    /// Updates what is known of `topic` from the failure of a request.
    fn note_refusal(&self, topic: &str, source: TopicSource, failure: &Failure) {
        let cause = failure.root_cause();
        match cause {
            Failure::NotLeaderOrFollower | Failure::LeaderNotAvailable => {
                self.topics.lock().remove(topic);
            }
            Failure::UnknownTopicOrPartition
            | Failure::TopicAuthorizationFailed
            | Failure::TopicRefused => match source {
                TopicSource::Expression => {
                    let now = Instant::now();
                    let refused = Cached {
                        known: Err(cause.clone()),
                        at: now,
                    };
                    self.remember(vec![(topic.to_string(), refused)], now);
                }
                TopicSource::Fixed => {
                    self.topics.lock().remove(topic);
                }
            },
            _ => {}
        }
    }
}

/// The partition of Kafka a message goes to, in a topic of `partitions`.
/// `Err` is the outcome when the route's settings name none.
fn place(
    settings: &OutSettings,
    message: &OutMessage,
    partitions: usize,
    turn: usize,
    source: TopicSource,
) -> Result<i32, Settled> {
    let count = u32::try_from(partitions).unwrap_or(u32::MAX);
    let partition = match settings.partitioner {
        Partitioner::Key => match &message.key {
            Some(key) => partition_for_key(key, count),
            None => u32::try_from(message.partition)
                .ok()
                .and_then(|p| p.checked_rem(count)),
        },
        Partitioner::Round => u32::try_from(turn % partitions.max(1)).ok(),
        Partitioner::Fixed => settings.partition.filter(|p| *p < count),
    };
    partition
        .and_then(|p| i32::try_from(p).ok())
        .ok_or_else(|| match source {
            TopicSource::Fixed => Settled::Fault(FaultKind::PartitionNotFound.into_error()),
            // One message for a topic of its own that has fewer partitions
            // than the route's `fixed` asks for: it does not stop the route.
            TopicSource::Expression => Settled::Out(SendOutcome::Permanent(
                PERMANENT_PARTITION_NOT_FOUND.to_string(),
            )),
        })
}

/// What a message weighs in a request: key, value and headers with the
/// framing of the record, before compression.
fn weight(message: &OutMessage) -> usize {
    let named = |name: &str, value: Option<&String>| {
        value.map_or(0, |value| name.len() + value.len() + HEADER_OVERHEAD)
    };
    message.key.as_ref().map_or(0, |k| k.len())
        + message.payload.len()
        + message
            .headers
            .iter()
            .map(|(name, value)| name.len() + value.len() + HEADER_OVERHEAD)
            .sum::<usize>()
        + RECORD_OVERHEAD
        + named(CONTENT_TYPE_HEADER, message.content_type.as_ref())
        + named(CORRELATION_ID_HEADER, message.correlation_id.as_ref())
}

/// Cuts the messages of a group into the requests of at most `limit` bytes,
/// the batch header included (one message alone may be larger), in order.
fn cut<'a>(indices: &'a [usize], batch: &[OutMessage], limit: usize) -> Vec<&'a [usize]> {
    let mut requests = Vec::new();
    let (mut start, mut size) = (0, BATCH_OVERHEAD);
    for (at, &i) in indices.iter().enumerate() {
        let next = weight(&batch[i]);
        if at > start && size + next > limit {
            requests.push(&indices[start..at]);
            (start, size) = (at, BATCH_OVERHEAD);
        }
        size += next;
    }
    if start < indices.len() {
        requests.push(&indices[start..]);
    }
    requests
}

/// Builds the records of `batch` ahead of its send (`OutMessage::prebuilt`).
/// The batch gets one timestamp, as `send` gives it one; a prebuilt batch is
/// stamped when it is prepared, which is one batch (a few milliseconds)
/// before it is sent; a record built again for a retry or a bisection is stamped
/// at send time.
pub fn prebuild(batch: &mut [OutMessage]) {
    let timestamp = Utc::now();
    for message in batch {
        message.prebuilt = Some(record(message, timestamp));
    }
}

/// The record of a message. A header name that comes twice is kept once (the
/// last), as `Record.headers` is a map. Key, value and header values are
/// shares of the message's `Bytes`: nothing of the payload is copied here.
fn record(message: &OutMessage, timestamp: DateTime<Utc>) -> Record {
    let mut headers: BTreeMap<String, Bytes> = message
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if let Some(content_type) = &message.content_type {
        headers.insert(
            CONTENT_TYPE_HEADER.to_string(),
            Bytes::copy_from_slice(content_type.as_bytes()),
        );
    }
    if let Some(correlation_id) = &message.correlation_id {
        headers.insert(
            CORRELATION_ID_HEADER.to_string(),
            Bytes::copy_from_slice(correlation_id.as_bytes()),
        );
    }
    Record {
        key: message.key.clone(),
        value: Some(message.payload.clone()),
        headers,
        timestamp,
    }
}
