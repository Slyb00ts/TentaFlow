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

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use rskafka::client::partition::{Compression, PartitionClient, UnknownTopicHandling};
use rskafka::client::{BrokerInfo, Client, TopicAuthorizedOperations};
use rskafka::record::Record;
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
        Verdict::Fault(FaultKind::Closed) if !after_connect => FaultKind::Protocol.into_error(),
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
            rights: info.operations.map(|ops| (ops.can_read(), ops.can_write())),
        }
    }
}

pub struct Connection {
    client: Client,
    request_timeout: Duration,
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
        // Boxed: the futures of rskafka's retry loops nest deep enough to
        // overflow the layout queries of the compiler through the pump's own.
        let found =
            tokio::time::timeout_at(deadline, Box::pin(self.partition_client(topic, partition)))
                .await;
        let client = match found {
            Ok(Ok(client)) => client,
            Ok(Err(e)) => return Err(self.failed(failure_of(&e))),
            Err(_) => {
                // The leader is looked up through the metadata connection.
                self.client
                    .drop_metadata_connection("the leader lookup got no answer");
                return Err(Failure::Net(NetFault::Timeout));
            }
        };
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
                Err(Failure::Net(NetFault::Timeout))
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
