// =============================================================================
// File: bus/bridge/kafka/conn.rs - the live connection of a Kafka bridge
// =============================================================================
// PLAN-M5-MOSTKI section 18.6. One rskafka `Client` per (bridge, node) and the
// calls the driver makes on it. Every call has the request time limit; a call
// that runs out of time, or fails on the network, drops the connections the
// client keeps to the brokers (`Client::invalidate_broker`) and the one that
// serves its metadata questions (`Client::drop_metadata_connection`, which
// `invalidate_broker` does not reach), because a connection to a hung broker
// gives no error of its own and would be kept for ever. What a failure means is `errors::classify`'s business; here it is only
// turned into a `DriverError`.
// =============================================================================

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use rskafka::client::partition::{Compression, OffsetAt, PartitionClient, UnknownTopicHandling};
use rskafka::client::{BrokerInfo, Client, TopicAuthorizedOperations};
use rskafka::record::{Record, RecordAndOffset};
use tokio::time::Instant;

use super::super::driver::{DriverError, DriverSpec};
use super::super::net::NetFault;
use super::errors::{classify, Failure, FaultKind, TopicSource, Verdict};
use super::settings::KafkaSettings;
use super::transport::{client_builder, failure_of};

/// The `DriverError` a failure comes down to. `after_connect` is whether the
/// connection has worked before (a broker that restarts is not a protocol
/// mistake any more).
pub fn driver_error(failure: &Failure, after_connect: bool) -> DriverError {
    match classify(failure, TopicSource::Fixed) {
        // A stream that is closed on the first bytes is a listener that does
        // not speak what we speak (TLS on a plain port, the other way round).
        // So is a round over several hosts in which any one did that and
        // none failed for a reason of its own: the order of its causes is the
        // shuffle of the bootstrap hosts, and the verdict must not depend on it.
        Verdict::Fault(_) if !after_connect && failure.ended_without_fatal_cause() => {
            FaultKind::Protocol.into_error()
        }
        Verdict::Fault(kind) if after_connect => kind.into_error_after_connect(),
        Verdict::Fault(kind) => kind.into_error(),
        Verdict::Retry(code) => DriverError::transient(code, "the broker answered with an error"),
        // An answer about one message (too large, corrupt) to a question that
        // carries none: the broker said something this client cannot follow.
        Verdict::Permanent(_) => FaultKind::Protocol.into_error(),
    }
}

/// What the metadata says about one topic, reduced to what `places` asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicView {
    pub topic: String,
    /// The failure the broker reported for the topic (it does not exist, the
    /// login may not describe it), if any.
    pub failure: Option<Failure>,
    pub partitions: usize,
    /// The leader epoch of each partition that reports one (Metadata v7 and
    /// later): a topic made again starts at 0 again.
    pub leader_epochs: BTreeMap<i32, i32>,
    /// `Some((can_read, can_write))`, `None` when the broker reports no
    /// rights (an old broker): the caller says they are unverified.
    pub rights: Option<(bool, bool)>,
}

impl TopicView {
    fn of(info: TopicAuthorizedOperations) -> Self {
        Self {
            topic: info.topic,
            failure: info.error.map(super::transport::server_failure),
            partitions: info.partitions.len(),
            leader_epochs: info.leader_epochs,
            rights: info.operations.map(|ops| (ops.can_read(), ops.can_write())),
        }
    }
}

/// What one fetch brought.
#[derive(Debug)]
pub struct Fetched {
    pub records: Vec<RecordAndOffset>,
    pub high_watermark: i64,
    /// Where to read on: past the last batch of the answer, the batches that
    /// hold no record (transaction markers) included.
    pub next_offset: i64,
}

/// Whether the client of a partition should be made again after `failure`: it
/// holds the leader and the fetch connection, and these answers say either is
/// not good any more.
fn stale_client(failure: &Failure) -> bool {
    matches!(
        failure.root_cause(),
        Failure::Net(NetFault::Timeout | NetFault::Network)
            | Failure::Closed
            | Failure::Protocol
            | Failure::NotLeaderOrFollower
            | Failure::LeaderNotAvailable
            | Failure::UnknownTopicOrPartition
    )
}

pub struct Connection {
    client: Client,
    request_timeout: Duration,
    connect_timeout: Duration,
    /// The producers per (topic, partition): a `PartitionClient` knows the
    /// leader of its partition and finds the new one by itself after a change.
    /// They go with the connections they hold.
    partitions: Mutex<Producers>,
    /// A producer unused for this long (`metadata_refresh`) is let go.
    idle: Duration,
}

/// The producers by (topic, partition).
type Producers = HashMap<(String, i32), Pooled<Arc<PartitionClient>>>;

/// The most producers kept: topics named by an expression come and go.
const MAX_PARTITION_CLIENTS: usize = 4096;

struct Pooled<T> {
    client: T,
    used: Instant,
}

/// Lets go of what was not used within `idle`, then of the least recently
/// used until at most `keep` are left.
fn trim_idle<K: Clone + Eq + std::hash::Hash, T>(
    pool: &mut HashMap<K, Pooled<T>>,
    now: Instant,
    idle: Duration,
    keep: usize,
) {
    pool.retain(|_, p| now.saturating_duration_since(p.used) < idle);
    while pool.len() > keep {
        let Some(oldest) = pool
            .iter()
            .min_by_key(|(_, p)| p.used)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        pool.remove(&oldest);
    }
}

impl Connection {
    /// Connects to a bootstrap broker, asks it for the metadata of the
    /// cluster, and keeps the client. Everything of the first connection (TCP,
    /// TLS, login) is bounded by `connect_timeout` per broker, with a margin
    /// for one metadata request over all bootstrap hosts as the outer limit.
    /// `after_connect` is whether a connection of this bridge has worked
    /// before: a reset or an end of stream is then a broker that restarts
    /// (transient), not a listener that speaks another protocol.
    pub async fn open(
        spec: &DriverSpec,
        settings: &KafkaSettings,
        after_connect: bool,
    ) -> Result<Self, DriverError> {
        let builder = client_builder(spec, settings)?;
        let hosts = u32::try_from(settings.hosts.len()).unwrap_or(u32::MAX);
        let limit = settings
            .connect_timeout
            .saturating_mul(hosts)
            .saturating_add(settings.request_timeout);
        match tokio::time::timeout(limit, builder.build()).await {
            Ok(Ok(client)) => Ok(Self {
                client,
                request_timeout: settings.request_timeout,
                connect_timeout: settings.connect_timeout,
                partitions: Mutex::new(HashMap::new()),
                idle: settings.metadata_refresh,
            }),
            Ok(Err(e)) => Err(driver_error(&failure_of(&e), after_connect)),
            Err(_) => Err(FaultKind::Timeout.into_error()),
        }
    }

    /// The brokers the cluster metadata named at the last question.
    pub fn brokers(&self) -> Vec<BrokerInfo> {
        self.client.brokers()
    }

    /// Opens the connection to one broker of the metadata (TCP, TLS, login),
    /// within the connect limit of the client. A broker that cannot be reached
    /// says nothing about the connections that work.
    pub async fn connect_broker(&self, broker: &BrokerInfo) -> Result<(), Failure> {
        let result = self.client.connect_broker(broker.id).await;
        result.map_err(|e| failure_of(&e))
    }

    /// The metadata (and rights) of `topics`. This also refreshes the brokers.
    pub async fn topics(&self, topics: Vec<String>) -> Result<Vec<TopicView>, Failure> {
        match tokio::time::timeout(
            self.request_timeout,
            self.client.topic_authorized_operations(topics),
        )
        .await
        {
            Ok(Ok(found)) => Ok(found.into_iter().map(TopicView::of).collect()),
            Ok(Err(e)) => Err(self.failed(failure_of(&e))),
            Err(_) => {
                let timeout = Failure::Net(NetFault::Timeout);
                Err(self.failed(timeout))
            }
        }
    }

    /// Writes `records` to one partition as one request, within the request
    /// limit. The broker takes them all or none (`acks=all`), so a failed call
    /// leaves nothing behind that a retry would repeat, except when the answer
    /// was lost on the way.
    ///
    /// A broker that does not answer in time costs only its own connection:
    /// the requests in flight to the other brokers are not touched.
    pub async fn produce(
        &self,
        topic: &str,
        partition: i32,
        records: Vec<Record>,
        compression: Compression,
    ) -> Result<(), Failure> {
        let deadline = Instant::now() + self.request_timeout;
        let client = self.client_by(deadline, topic, partition, true).await?;
        let sent =
            tokio::time::timeout_at(deadline, Box::pin(client.produce(records, compression))).await;
        match sent {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => {
                let failure = failure_of(&e);
                // A refusal of the records says nothing about the leader the
                // client knows; any other answer may.
                if !failure.root_cause().is_batch_permanent() {
                    self.partitions
                        .lock()
                        .remove(&(topic.to_string(), partition));
                }
                Err(self.failed(failure))
            }
            Err(_) => {
                self.partitions
                    .lock()
                    .remove(&(topic.to_string(), partition));
                client.poison_connection("a produce got no answer");
                Err(Failure::RequestUnanswered)
            }
        }
    }

    /// The client of a partition, found before `deadline`. A lookup that got
    /// no answer takes the metadata connection with it, which serves it.
    /// `probe` asks the metadata question that tells a silent leader from a
    /// silent cluster; the calls that read leave it out, because the session
    /// they belong to asks the metadata when it is opened again, and the
    /// question would only delay the report of the request that got no answer.
    async fn client_by(
        &self,
        deadline: Instant,
        topic: &str,
        partition: i32,
        probe: bool,
    ) -> Result<Arc<PartitionClient>, Failure> {
        // Boxed: the futures of rskafka's retry loops nest deep enough to
        // overflow the layout queries of the compiler through the pump's own.
        let found =
            tokio::time::timeout_at(deadline, Box::pin(self.partition_client(topic, partition)))
                .await;
        match found {
            Ok(Ok(client)) => Ok(client),
            Ok(Err(e)) => {
                let failure = self.failed(failure_of(&e));
                if failure.root_cause() == &Failure::Net(NetFault::Timeout) {
                    // The connect to the leader ran out of time.
                    return Err(self.lookup_timed_out(topic, probe).await);
                }
                Err(failure)
            }
            Err(_) => {
                self.client
                    .drop_metadata_connection("the leader lookup got no answer");
                Err(self.lookup_timed_out(topic, probe).await)
            }
        }
    }

    /// What a lookup of a partition's leader that ran out of time means. It
    /// is either that broker that does not answer (the failure of that
    /// partition's request, like a produce without an answer: the other
    /// brokers and the routes that use them are fine) or the cluster (the
    /// metadata, which any broker serves, gets no answer either: the failure
    /// of the connection). One metadata question tells them apart.
    async fn lookup_timed_out(&self, topic: &str, probe: bool) -> Failure {
        if !probe {
            return Failure::RequestUnanswered;
        }
        // The question goes to a broker the client picks at random, and one
        // that is frozen too costs its connect limit before the next is tried.
        let asked = tokio::time::timeout(
            self.request_timeout + self.connect_timeout,
            self.client
                .topic_authorized_operations(vec![topic.to_string()]),
        )
        .await;
        match asked {
            Ok(Ok(_)) => Failure::RequestUnanswered,
            Ok(Err(e)) => self.failed(failure_of(&e)),
            Err(_) => {
                self.client
                    .drop_metadata_connection("the metadata got no answer");
                self.drop_connections("neither the leader nor the metadata answered");
                Failure::Net(NetFault::Timeout)
            }
        }
    }

    fn forget_partition(&self, topic: &str, partition: i32) {
        self.partitions
            .lock()
            .remove(&(topic.to_string(), partition));
    }

    /// Reads from one partition: waits up to `max_wait` at the broker for
    /// the first bytes and takes at most `max_bytes` (the broker may send one
    /// batch above it). The fetch connection belongs to the client of the
    /// partition, so a hung one costs this partition only: it is dropped with
    /// the client, and the others read on.
    pub async fn fetch(
        &self,
        topic: &str,
        partition: i32,
        offset: i64,
        max_bytes: i32,
        max_wait: Duration,
    ) -> Result<Fetched, Failure> {
        let deadline = Instant::now() + self.request_timeout + max_wait;
        let client = self.client_by(deadline, topic, partition, false).await?;
        let wait_ms = i32::try_from(max_wait.as_millis()).unwrap_or(i32::MAX);
        let range = 1..max_bytes.saturating_add(1);
        match tokio::time::timeout_at(deadline, Box::pin(client.fetch(offset, range, wait_ms)))
            .await
        {
            Ok(Ok(fetched)) => Ok(Fetched {
                records: fetched.records,
                high_watermark: fetched.high_watermark,
                next_offset: fetched.next_offset,
            }),
            Ok(Err(e)) => {
                let failure = failure_of(&e);
                if stale_client(&failure) {
                    self.forget_partition(topic, partition);
                }
                Err(failure)
            }
            Err(_) => {
                self.forget_partition(topic, partition);
                client.poison_fetch_connection("a fetch got no answer");
                Err(Failure::RequestUnanswered)
            }
        }
    }

    /// The offset of one partition at `at` (its start, its end, or the first
    /// record at a time; -1 for a time after its last record).
    pub async fn list_offset(
        &self,
        topic: &str,
        partition: i32,
        at: OffsetAt,
    ) -> Result<i64, Failure> {
        let deadline = Instant::now() + self.request_timeout;
        let client = self.client_by(deadline, topic, partition, false).await?;
        match tokio::time::timeout_at(deadline, Box::pin(client.get_offset(at))).await {
            Ok(Ok(offset)) => Ok(offset),
            Ok(Err(e)) => {
                let failure = failure_of(&e);
                if stale_client(&failure) {
                    self.forget_partition(topic, partition);
                }
                Err(failure)
            }
            Err(_) => {
                self.forget_partition(topic, partition);
                client.poison_connection("an offset request got no answer");
                Err(Failure::RequestUnanswered)
            }
        }
    }

    async fn partition_client(
        &self,
        topic: &str,
        partition: i32,
    ) -> rskafka::client::error::Result<Arc<PartitionClient>> {
        let key = (topic.to_string(), partition);
        if let Some(pooled) = self.partitions.lock().get_mut(&key) {
            pooled.used = Instant::now();
            return Ok(pooled.client.clone());
        }
        let client = Arc::new(
            self.client
                .partition_client(topic, partition, UnknownTopicHandling::Error)
                .await?,
        );
        let now = Instant::now();
        let mut pool = self.partitions.lock();
        trim_idle(&mut pool, now, self.idle, MAX_PARTITION_CLIENTS - 1);
        pool.insert(
            key,
            Pooled {
                client: client.clone(),
                used: now,
            },
        );
        Ok(client)
    }

    /// Drops what the client holds open to every broker and the connection
    /// that serves its metadata questions: requests in flight fail at once
    /// and the next call connects again. Returns how many connections went.
    pub fn drop_connections(&self, reason: &str) -> usize {
        self.partitions.lock().clear();
        let to_brokers: usize = self
            .client
            .brokers()
            .iter()
            .map(|broker| self.client.invalidate_broker(broker.id, reason))
            .sum();
        to_brokers + self.client.drop_metadata_connection(reason)
    }

    /// Passes `failure` on, after dropping the connections when it says one of
    /// them is bad (no answer in time, the network, a stream that ended).
    fn failed(&self, failure: Failure) -> Failure {
        if matches!(
            failure.root_cause(),
            Failure::Net(NetFault::Timeout | NetFault::Network)
                | Failure::Closed
                | Failure::Protocol
        ) {
            self.drop_connections("a request failed on the connection");
        }
        failure
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(used: &[(u32, u64)], origin: Instant) -> HashMap<u32, Pooled<()>> {
        used.iter()
            .map(|(key, secs)| {
                (
                    *key,
                    Pooled {
                        client: (),
                        used: origin + Duration::from_secs(*secs),
                    },
                )
            })
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn idle_producers_go_and_the_least_recently_used_make_room() {
        let origin = Instant::now();
        let mut kept = pool(&[(1, 0), (2, 50), (3, 70), (4, 80)], origin);
        // Now is 100 s, a producer idle for 45 s goes: 1 (100 s) and 2 (50 s).
        trim_idle(
            &mut kept,
            origin + Duration::from_secs(100),
            Duration::from_secs(45),
            10,
        );
        let mut left: Vec<u32> = kept.keys().copied().collect();
        left.sort();
        assert_eq!(left, [3, 4]);

        // Over the cap the oldest use goes first.
        let mut many = pool(&[(1, 10), (2, 40), (3, 30), (4, 20)], origin);
        trim_idle(
            &mut many,
            origin + Duration::from_secs(41),
            Duration::from_secs(60),
            2,
        );
        let mut left: Vec<u32> = many.keys().copied().collect();
        left.sort();
        assert_eq!(left, [2, 3]);
    }
}
