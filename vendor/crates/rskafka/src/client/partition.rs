use crate::{
    backoff::{Backoff, BackoffConfig, ErrorOrThrottle},
    client::error::{Error, RequestContext, Result},
    connection::{
        BrokerCache, BrokerCacheGeneration, BrokerConnection, BrokerConnector, MessengerTransport,
        MetadataLookupMode,
    },
    messenger::RequestError,
    protocol::{
        error::Error as ProtocolError,
        messages::{
            DeleteRecordsRequest, DeleteRecordsResponse, DeleteRequestPartition,
            DeleteRequestTopic, DeleteResponsePartition, FetchRequest, FetchRequestPartition,
            FetchRequestTopic, FetchResponse, FetchResponseAbortedTransaction,
            FetchResponsePartition, IsolationLevel, ListOffsetsRequest,
            ListOffsetsRequestPartition, ListOffsetsRequestTopic, ListOffsetsResponse,
            ListOffsetsResponsePartition, NORMAL_CONSUMER, ProduceRequest,
            ProduceRequestPartitionData, ProduceRequestTopicData, ProduceResponse,
        },
        primitives::*,
        record::{Record as ProtocolRecord, *},
    },
    record::{Record, RecordAndOffset},
    throttle::{maybe_throttle, throttle_of},
    validation::ExactlyOne,
};
use chrono::{DateTime, LocalResult, TimeZone, Utc};
use std::{
    collections::HashSet,
    ops::{ControlFlow, Deref, Range},
    sync::Arc,
};
use tokio::sync::Mutex;
use tracing::{debug, error, info};

use super::{error::ServerErrorResponse, metadata_cache::MetadataCacheGeneration};

/// How strongly a [`PartitionClient`] is bound to a partition.
///
/// Under some circumstances and broker implementations, you might face a [`ProtocolError::UnknownTopicOrPartition`]
/// for nearly all operations directly after topic/partition creation. Since the Kafka protocol offers no (at least
/// to our knowledge) way to differentiate between "a topic/partition actually does not exist" and "our multiverse
/// split brain is not synced up yet", we can only offer you a manual way to wait for topic existence.
///
/// We offer the following ways to deal with this:
///
/// - Use a [`Error`](Self::Error). All other methods (including the creation of a [`PartitionClient`]) may produce
///   sporadic [`ProtocolError::UnknownTopicOrPartition`] errors.
/// - Use a [`Retry`](Self::Error) which assumes a partition exists and retries [`ProtocolError::UnknownTopicOrPartition`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownTopicHandling {
    /// When a [`ProtocolError::UnknownTopicOrPartition`] is returned by Kafka,
    /// it is passed up to the user to handle.
    ///
    /// These errors may occur spuriously.
    Error,

    /// Always retry operations that return a
    /// [`ProtocolError::UnknownTopicOrPartition`], until the operation succeeds
    /// or a different error is returned.
    ///
    /// This may unpredictably increase operation latency.
    Retry,
}

/// Compression of records.
///
/// This is only relevant for [produce requests](PartitionClient::produce). There the client compresses the records.
///
/// For [fetch requests](PartitionClient::fetch_records) we have to accept a message as it exists, i.e. how it was
/// originally compressed. The broker will NOT change the data compression based on our request.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    #[default]
    NoCompression,
    #[cfg(feature = "compression-gzip")]
    Gzip,
    #[cfg(feature = "compression-lz4")]
    Lz4,
    #[cfg(feature = "compression-snappy")]
    Snappy,
    #[cfg(feature = "compression-zstd")]
    Zstd,
}

/// Which type of offset should be requested by [`PartitionClient::get_offset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffsetAt {
    /// Earliest existing record.
    ///
    /// This is NOT the earliest produced record but the earliest record that is still kept, i.e. the offset might
    /// change if records are pruned by Kafka (retention policy) or if the are deleted.
    Earliest,

    /// The latest existing record.
    Latest,

    /// Timestamp
    ///
    /// The Kafka API supports querying an offset based on a timestamp, but the behavior seems to be
    /// semi-defined, unintuitive (even within Apache Kafka) and inconsistent between Apache Kafka and Redpanda. Mostly it
    /// offers timestamp based querying with millisecond precision.
    Timestamp(DateTime<Utc>),
}

/// Result of [`PartitionClient::fetch`].
///
/// TentaFlow patch P4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedRecords {
    /// The visible records, in offset order.
    pub records: Vec<RecordAndOffset>,

    /// The current high watermark.
    pub high_watermark: i64,

    /// The last stable offset, `None` when the broker did not report it.
    pub last_stable_offset: Option<i64>,

    /// The offset after the last batch of the response, including control batches and aborted batches.
    ///
    /// Never smaller than the requested offset; equals it when the response holds no batch.
    pub next_offset: i64,
}

#[derive(Debug)]
struct CurrentBroker {
    broker: Option<BrokerConnection>,
    gen_broker: BrokerCacheGeneration,
    gen_leader_from_arbitrary: Option<MetadataCacheGeneration>,
    gen_leader_from_self: Option<MetadataCacheGeneration>,
}

/// Many operations must be performed on the leader for a partition
///
/// Additionally a partition is the unit of concurrency within Kafka
///
/// As such a [`PartitionClient`] is a dedicated connection to the broker that
/// is the leader for a given partition.
///
/// In the event of a leadership change, [`PartitionClient`] will transparently
/// handle migrating to the new broker
///
pub struct PartitionClient {
    topic: String,
    partition: i32,
    brokers: Arc<BrokerConnector>,

    backoff_config: Arc<BackoffConfig>,

    /// Current broker connection if any
    current_broker: Mutex<CurrentBroker>,

    /// TentaFlow patch P8: connection used by fetches only
    fetch_broker: Mutex<CurrentBroker>,

    /// TentaFlow patch P11: until when the broker asked this client to hold back its next produce. A broker reports
    /// the throttle of a produce it has already stored, so the produce is never sent again because of it.
    produce_throttle: std::sync::Mutex<Option<tokio::time::Instant>>,

    unknown_topic_handling: UnknownTopicHandling,
}

impl std::fmt::Debug for PartitionClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PartitionClient({}:{})", self.topic, self.partition)
    }
}

impl PartitionClient {
    pub(super) async fn new(
        topic: String,
        partition: i32,
        brokers: Arc<BrokerConnector>,
        unknown_topic_handling: UnknownTopicHandling,
        backoff_config: Arc<BackoffConfig>,
    ) -> Result<Self> {
        let p = Self {
            topic,
            partition,
            brokers: Arc::clone(&brokers),
            backoff_config,
            current_broker: Mutex::new(CurrentBroker {
                broker: None,
                gen_broker: BrokerCacheGeneration::START,
                gen_leader_from_arbitrary: None,
                gen_leader_from_self: None,
            }),
            fetch_broker: Mutex::new(CurrentBroker {
                broker: None,
                gen_broker: BrokerCacheGeneration::START,
                gen_leader_from_arbitrary: None,
                gen_leader_from_self: None,
            }),
            unknown_topic_handling,
            produce_throttle: std::sync::Mutex::new(None),
        };

        // Force discover and establish a cached connection to the leader
        let scope = &p;
        maybe_retry(
            &p.backoff_config,
            p.unknown_topic_handling,
            &*brokers,
            "leader_detection",
            || async move {
                scope
                    .get()
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e, None)))?;
                Ok(())
            },
        )
        .await?;

        Ok(p)
    }

    /// Fails the requests in flight on the connection this client writes to and forgets it, so the next request
    /// connects again (the pool skips a poisoned connection). For a broker that does not answer: dropping the
    /// future of a request leaves the connection, and the answer that never comes, behind. Other brokers are not
    /// touched. Returns the number of connections poisoned (0 or 1).
    ///
    /// TentaFlow patch P12.
    pub fn poison_connection(&self, reason: &str) -> usize {
        Self::poison_slot(&self.current_broker, reason)
    }

    /// Like [`poison_connection`](Self::poison_connection), for the dedicated fetch connection of the partition
    /// (P8) instead of the pooled one: a fetch that gets no answer must not fail a produce in flight on the pooled
    /// connection of the same broker.
    ///
    /// TentaFlow patch P13.
    pub fn poison_fetch_connection(&self, reason: &str) -> usize {
        Self::poison_slot(&self.fetch_broker, reason)
    }

    fn poison_slot(slot: &Mutex<CurrentBroker>, reason: &str) -> usize {
        let Ok(mut current) = slot.try_lock() else {
            return 0;
        };
        match current.broker.take() {
            Some(connection) => {
                connection.poison(reason);
                1
            }
            None => 0,
        }
    }

    /// Topic
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// Partition
    pub fn partition(&self) -> i32 {
        self.partition
    }

    /// Produce a batch of records to the partition
    pub async fn produce(
        &self,
        records: Vec<Record>,
        compression: Compression,
    ) -> Result<Vec<i64>> {
        // skip request entirely if `records` is empty
        if records.is_empty() {
            return Ok(vec![]);
        }

        let n = records.len() as i64;
        let request = &build_produce_request(self.partition, &self.topic, records, compression);

        // TentaFlow patch P11: honour the throttle of the previous produce before sending the next one.
        let held_until = *self.produce_throttle.lock().unwrap();
        if let Some(until) = held_until {
            tokio::time::sleep_until(until).await;
        }

        maybe_retry(
            &self.backoff_config,
            self.unknown_topic_handling,
            self,
            "produce",
            || async move {
                let (broker, r#gen) = self
                    .get()
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e, None)))?;
                let response = broker
                    .request(&request)
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e.into(), Some(r#gen))))?;
                // TentaFlow patch P11: the answer is dealt with first. A produce the broker accepted is stored, and
                // `maybe_throttle` here made the retry loop send it again after the sleep, once per throttle.
                let throttle = throttle_of(response.throttle_time_ms);
                let result = process_produce_response(self.partition, &self.topic, n, response);
                if let Some(throttle) = throttle {
                    *self.produce_throttle.lock().unwrap() =
                        Some(tokio::time::Instant::now() + throttle);
                }
                result.map_err(|e| ErrorOrThrottle::Error((e, Some(r#gen))))
            },
        )
        .await
    }

    /// Fetch `bytes` bytes of record data starting at sequence number `offset`
    ///
    /// Returns the records, and the current high watermark.
    ///
    ///
    /// # Error Handling
    /// Fetching records outside the range known the to broker (marked by low and high watermark) will lead to a
    /// [`ServerError`](Error::ServerError) with [`OffsetOutOfRange`](ProtocolError::OffsetOutOfRange). You may use
    /// [`get_offset`](Self::get_offset) to determine the offset range.
    pub async fn fetch_records(
        &self,
        offset: i64,
        bytes: Range<i32>,
        max_wait_ms: i32,
    ) -> Result<(Vec<RecordAndOffset>, i64)> {
        let fetched = self.fetch(offset, bytes, max_wait_ms).await?;
        Ok((fetched.records, fetched.high_watermark))
    }

    /// Like [`fetch_records`](Self::fetch_records), but also tells where to continue reading.
    ///
    /// TentaFlow patch P4: records of aborted transactions are dropped, and
    /// [`next_offset`](FetchedRecords::next_offset) covers the transaction markers and aborted batches that return no
    /// record, so a reader that continues at `next_offset` never stalls in front of them.
    pub async fn fetch(
        &self,
        offset: i64,
        bytes: Range<i32>,
        max_wait_ms: i32,
    ) -> Result<FetchedRecords> {
        let request = &build_fetch_request(offset, bytes, max_wait_ms, self.partition, &self.topic);

        let partition = maybe_retry(
            &self.backoff_config,
            self.unknown_topic_handling,
            FetchConnection(self),
            "fetch_records",
            || async move {
                let (broker, r#gen) = FetchConnection(self)
                    .get()
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e, None)))?;
                let response = broker
                    .request(&request)
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e.into(), Some(r#gen))))?;
                maybe_throttle(response.throttle_time_ms)?;
                process_fetch_response(self.partition, &self.topic, response, offset)
                    .map_err(|e| ErrorOrThrottle::Error((e, Some(r#gen))))
            },
        )
        .await?;

        let (records, next_offset) = extract_records(
            partition.records.0,
            offset,
            partition.high_watermark.0,
            &partition.aborted_transactions,
        )?;

        Ok(FetchedRecords {
            records,
            high_watermark: partition.high_watermark.0,
            last_stable_offset: partition.last_stable_offset.map(|x| x.0),
            next_offset,
        })
    }

    /// Get offset for this partition.
    ///
    /// Note that the value returned by this method should be considered stale data, since:
    ///
    /// - **[`OffsetAt::Earliest`]:** Might be change at any time due to the Kafka retention policy or by
    ///   [deleting records](Self::delete_records).
    /// - **[`OffsetAt::Latest`]:** Might be change at any time by [producing records](Self::produce).
    pub async fn get_offset(&self, at: OffsetAt) -> Result<i64> {
        let request = &build_list_offsets_request(self.partition, &self.topic, at);

        let partition = maybe_retry(
            &self.backoff_config,
            self.unknown_topic_handling,
            self,
            "get_offset",
            || async move {
                let (broker, r#gen) = self
                    .get()
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e, None)))?;
                let response = broker
                    .request(&request)
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e.into(), Some(r#gen))))?;
                maybe_throttle(response.throttle_time_ms)?;
                process_list_offsets_response(self.partition, &self.topic, response)
                    .map_err(|e| ErrorOrThrottle::Error((e, Some(r#gen))))
            },
        )
        .await?;

        extract_offset(partition)
    }

    /// Delete records whose offset is smaller than the given offset.
    ///
    /// # Supported Brokers
    /// Currently this is only supported by Apache Kafka but NOT by Redpanda, see
    /// <https://github.com/redpanda-data/redpanda/issues/1016>.
    pub async fn delete_records(&self, offset: i64, timeout_ms: i32) -> Result<()> {
        let request =
            &build_delete_records_request(offset, timeout_ms, &self.topic, self.partition);

        maybe_retry(
            &self.backoff_config,
            self.unknown_topic_handling,
            self,
            "delete_records",
            || async move {
                let (broker, r#gen) = self
                    .get()
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e, None)))?;
                let response = broker
                    .request(&request)
                    .await
                    .map_err(|e| ErrorOrThrottle::Error((e.into(), Some(r#gen))))?;
                maybe_throttle(Some(response.throttle_time_ms))?;
                process_delete_records_response(&self.topic, self.partition, response)
                    .map_err(|e| ErrorOrThrottle::Error((e, Some(r#gen))))
            },
        )
        .await?;

        Ok(())
    }

    /// Retrieve the broker ID of the partition leader
    async fn get_leader(
        &self,
        metadata_mode: MetadataLookupMode,
    ) -> Result<(i32, Option<MetadataCacheGeneration>)> {
        let (metadata, r#gen) = self
            .brokers
            .request_metadata(&metadata_mode, Some(vec![self.topic.clone()]))
            .await?;

        let topic = metadata
            .topics
            .exactly_one()
            .map_err(Error::exactly_one_topic)?;

        if topic.name.0 != self.topic {
            return Err(Error::InvalidResponse(format!(
                "Expected metadata for topic \"{}\" got \"{}\"",
                self.topic, topic.name.0
            )));
        }

        if let Some(e) = topic.error {
            // TODO: Add retry logic
            return Err(Error::ServerError {
                protocol_error: e,
                error_message: None,
                request: RequestContext::Topic(self.topic.clone()),
                response: None,
                is_virtual: false,
            });
        }

        let partition = topic
            .partitions
            .iter()
            .find(|p| p.partition_index.0 == self.partition)
            .ok_or_else(|| {
                Error::InvalidResponse(format!(
                    "Could not find metadata for partition {} in topic \"{}\"",
                    self.partition, self.topic
                ))
            })?;

        if let Some(e) = partition.error {
            // TODO: Add retry logic
            return Err(Error::ServerError {
                protocol_error: e,
                error_message: None,
                request: RequestContext::Partition(self.topic.clone(), self.partition),
                response: None,
                is_virtual: false,
            });
        }

        if partition.leader_id.0 == -1 {
            return Err(Error::ServerError {
                protocol_error: ProtocolError::LeaderNotAvailable,
                error_message: None,
                request: RequestContext::Partition(self.topic.clone(), self.partition),
                response: None,
                is_virtual: true,
            });
        }

        info!(
            topic=%self.topic,
            partition=%self.partition,
            leader=partition.leader_id.0,
            %metadata_mode,
            "Detected leader",
        );
        Ok((partition.leader_id.0, r#gen))
    }
}

impl PartitionClient {
    /// Connection of this partition to its leader, kept in `slot`.
    ///
    /// TentaFlow patch P8: `dedicated` connections serve the long-polling fetches (one per partition, as upstream), the
    /// others come from the shared pool of the broker.
    async fn get_from(
        &self,
        slot: &Mutex<CurrentBroker>,
        dedicated: bool,
    ) -> Result<(Arc<MessengerTransport>, BrokerCacheGeneration)> {
        let mut current_broker = slot.lock().await;
        if let Some(broker) = &current_broker.broker {
            return Ok((Arc::clone(broker), current_broker.gen_broker));
        }

        info!(
            topic=%self.topic,
            partition=%self.partition,
            "Creating new partition-specific broker connection",
        );

        // Perform a request to fetch the topic metadata to determine the
        // current leader.
        //
        // Accept a cached metadata entry as a response because:
        //   * If the leader is offline, the connection call below fails and the cache is invalidated - the next call
        //     will cause the cache to be re-populate with a fresh entry.
        //   * A subsequent query is performed against the leader that does not use the cached entry - this validates
        //     the correctness of the cached entry.
        //
        let (leader, gen_leader_from_arbitrary) =
            self.get_leader(MetadataLookupMode::CachedArbitrary).await?;
        let connected = if dedicated {
            self.brokers.connect_dedicated(leader).await
        } else {
            self.brokers.connect(leader).await
        };
        let broker = match connected {
            Ok(Some(c)) => Ok(c),
            Ok(None) => {
                if let Some(r#gen) = gen_leader_from_arbitrary {
                    self.brokers.invalidate_metadata_cache(
                        "partition client: broker that is leader is unknown",
                        r#gen,
                    );
                }
                // TentaFlow patch P14: a typed error, so a caller does not match on the text.
                Err(Error::LeaderNotFound(leader))
            }
            Err(e) => {
                if let Some(r#gen) = gen_leader_from_arbitrary {
                    self.brokers.invalidate_metadata_cache(
                        "partition client: error connecting to partition leader",
                        r#gen,
                    );
                }
                Err(e.into())
            }
        }?;

        // Check if the chosen leader also thinks it is the leader.
        //
        // For Kafka (+ Zookeeper) this seems to be required if we don't want to blindly retry `UnknownTopicOrPartition`
        // that happen after we connect to a leader (as advised by another broker) which doesn't know about its assigned
        // partition yet. The metadata query below seems to result in an LeaderNotAvailable in this case and is retried
        // by the layer above.
        //
        // This does not seem to be required for redpanda.
        //
        // Because this check requires the most up-to-date metadata from a specific broker, do not accept a cached
        // metadata response.
        let (leader_self, gen_leader_from_self) = self
            .get_leader(MetadataLookupMode::SpecificBroker(Arc::clone(&broker)))
            .await?;
        if leader != leader_self {
            if let Some(r#gen) = gen_leader_from_self {
                // The cached metadata identified an incorrect leader - it is stale and should be refreshed.
                self.brokers.invalidate_metadata_cache(
                    "partition client: broker that should be leader does treat itself as a leader",
                    r#gen,
                );
            }

            // this might happen if the leader changed after we got the hint from a arbitrary broker and this specific
            // metadata call.
            return Err(Error::ServerError {
                protocol_error: ProtocolError::NotLeaderOrFollower,
                error_message: None,
                request: RequestContext::Partition(self.topic.clone(), self.partition),
                response: Some(ServerErrorResponse::LeaderForward {
                    broker: leader,
                    new_leader: leader_self,
                }),
                is_virtual: true,
            });
        }

        *current_broker = CurrentBroker {
            broker: Some(Arc::clone(&broker)),
            gen_broker: current_broker.gen_broker.bump(),
            gen_leader_from_arbitrary,
            gen_leader_from_self,
        };

        info!(
            topic=%self.topic,
            partition=%self.partition,
            leader,
            "Created new partition-specific broker connection",
        );
        Ok((broker, current_broker.gen_broker))
    }

    async fn invalidate_slot(
        &self,
        slot: &Mutex<CurrentBroker>,
        reason: &'static str,
        r#gen: BrokerCacheGeneration,
    ) {
        let mut current_broker = slot.lock().await;

        if current_broker.gen_broker != r#gen {
            // stale request
            debug!(
                reason,
                current_gen = current_broker.gen_broker.get(),
                request_gen = r#gen.get(),
                "stale invalidation request for arbitrary broker cache",
            );
            return;
        }

        info!(
            topic = self.topic.deref(),
            partition = self.partition,
            reason,
            "Invaliding cached leader",
        );

        if let Some(r#gen) = current_broker.gen_leader_from_arbitrary {
            self.brokers.invalidate_metadata_cache(reason, r#gen);
        }
        if let Some(r#gen) = current_broker.gen_leader_from_self {
            self.brokers.invalidate_metadata_cache(reason, r#gen);
        }

        current_broker.broker = None
    }
}

/// Caches the partition leader broker (shared pool connection).
impl BrokerCache for &PartitionClient {
    type R = MessengerTransport;
    type E = Error;

    async fn get(&self) -> Result<(Arc<Self::R>, BrokerCacheGeneration)> {
        self.get_from(&self.current_broker, false).await
    }

    async fn invalidate(&self, reason: &'static str, r#gen: BrokerCacheGeneration) {
        self.invalidate_slot(&self.current_broker, reason, r#gen)
            .await
    }
}

/// TentaFlow patch P8: the dedicated connection of the partition for fetches.
///
/// A broker handles the requests of one connection one after the other, so a long-polling fetch (`max_wait_ms`) on a
/// shared connection would delay every other request of that connection by up to `max_wait_ms`.
struct FetchConnection<'a>(&'a PartitionClient);

impl BrokerCache for FetchConnection<'_> {
    type R = MessengerTransport;
    type E = Error;

    async fn get(&self) -> Result<(Arc<Self::R>, BrokerCacheGeneration)> {
        self.0.get_from(&self.0.fetch_broker, true).await
    }

    async fn invalidate(&self, reason: &'static str, r#gen: BrokerCacheGeneration) {
        self.0
            .invalidate_slot(&self.0.fetch_broker, reason, r#gen)
            .await
    }
}

/// Takes a `request_name` and a function yielding a fallible future
/// and handles certain classes of error
async fn maybe_retry<B, R, F, T>(
    backoff_config: &BackoffConfig,
    unknown_topic_handling: UnknownTopicHandling,
    broker_cache: B,
    request_name: &str,
    f: R,
) -> Result<T>
where
    B: BrokerCache,
    R: (Fn() -> F) + Send + Sync,
    F: std::future::Future<
            Output = Result<T, ErrorOrThrottle<(Error, Option<BrokerCacheGeneration>)>>,
        > + Send,
{
    let mut backoff = Backoff::new(backoff_config);

    backoff
        .retry_with_backoff(request_name, || async {
            let (error, cache_gen) = match f().await {
                Ok(v) => {
                    return ControlFlow::Break(Ok(v));
                }
                Err(ErrorOrThrottle::Throttle(throttle)) => {
                    return ControlFlow::Continue(ErrorOrThrottle::Throttle(throttle));
                }
                Err(ErrorOrThrottle::Error(e)) => e,
            };

            let retry = match error {
                Error::Request(RequestError::Poisoned(_) | RequestError::IO(_))
                | Error::Connection(_) => {
                    if let Some(cache_gen) = cache_gen {
                        broker_cache
                            .invalidate("partition client: connection broken", cache_gen)
                            .await;
                    }
                    true
                }
                Error::ServerError {
                    protocol_error:
                        ProtocolError::InvalidReplicationFactor
                        | ProtocolError::LeaderNotAvailable
                        | ProtocolError::OffsetNotAvailable,
                    ..
                } => true,
                Error::ServerError {
                    protocol_error: ProtocolError::NotLeaderOrFollower,
                    ..
                } => {
                    if let Some(cache_gen) = cache_gen {
                        broker_cache
                            .invalidate(
                                "partition client: server error: not leader or follower",
                                cache_gen,
                            )
                            .await;
                    }
                    true
                }
                Error::ServerError {
                    protocol_error: ProtocolError::UnknownTopicOrPartition,
                    ..
                } => {
                    if let Some(cache_gen) = cache_gen {
                        broker_cache
                            .invalidate(
                                "partition client: server error: unknown topic or partition",
                                cache_gen,
                            )
                            .await;
                    }
                    unknown_topic_handling == UnknownTopicHandling::Retry
                }
                _ => false,
            };

            if retry {
                ControlFlow::Continue(ErrorOrThrottle::Error(error))
            } else {
                error!(
                    e=%error,
                    request_name,
                    "request encountered fatal error",
                );
                ControlFlow::Break(Err(error))
            }
        })
        .await
        .map_err(Error::RetryFailed)?
}

fn build_produce_request(
    partition: i32,
    topic: &str,
    records: Vec<Record>,
    compression: Compression,
) -> ProduceRequest {
    let n = records.len() as i32;

    // TODO: Retry on failure

    let first_timestamp = records.first().unwrap().timestamp;
    let mut max_timestamp = first_timestamp;

    let records = records
        .into_iter()
        .enumerate()
        .map(|(offset_delta, record)| {
            max_timestamp = max_timestamp.max(record.timestamp);

            ProtocolRecord {
                key: record.key,
                value: record.value,
                timestamp_delta: (record.timestamp - first_timestamp).num_milliseconds(),
                offset_delta: offset_delta as i32,
                headers: record
                    .headers
                    .into_iter()
                    .map(|(key, value)| RecordHeader { key, value })
                    .collect(),
            }
        })
        .collect();

    let record_batch = ProduceRequestPartitionData {
        index: Int32(partition),
        records: Records(vec![RecordBatch {
            base_offset: 0,
            partition_leader_epoch: 0,
            last_offset_delta: n - 1,
            is_transactional: false,
            base_sequence: -1,
            compression: match compression {
                Compression::NoCompression => RecordBatchCompression::NoCompression,
                #[cfg(feature = "compression-gzip")]
                Compression::Gzip => RecordBatchCompression::Gzip,
                #[cfg(feature = "compression-lz4")]
                Compression::Lz4 => RecordBatchCompression::Lz4,
                #[cfg(feature = "compression-snappy")]
                Compression::Snappy => RecordBatchCompression::Snappy,
                #[cfg(feature = "compression-zstd")]
                Compression::Zstd => RecordBatchCompression::Zstd,
            },
            timestamp_type: RecordBatchTimestampType::CreateTime,
            producer_id: -1,
            producer_epoch: -1,
            first_timestamp: first_timestamp.timestamp_millis(),
            max_timestamp: max_timestamp.timestamp_millis(),
            records: ControlBatchOrRecords::Records(records),
        }]),
    };

    ProduceRequest {
        transactional_id: crate::protocol::primitives::NullableString(None),
        acks: Int16(-1),
        timeout_ms: Int32(30_000),
        topic_data: vec![ProduceRequestTopicData {
            name: String_(topic.to_string()),
            partition_data: vec![record_batch],
        }],
    }
}

fn process_produce_response(
    partition: i32,
    topic: &str,
    num_records: i64,
    response: ProduceResponse,
) -> Result<Vec<i64>> {
    let response = response
        .responses
        .exactly_one()
        .map_err(Error::exactly_one_topic)?;

    if response.name.0 != topic {
        return Err(Error::InvalidResponse(format!(
            "Expected write for topic \"{}\" got \"{}\"",
            topic, response.name.0,
        )));
    }

    let response = response
        .partition_responses
        .exactly_one()
        .map_err(Error::exactly_one_partition)?;

    if response.index.0 != partition {
        return Err(Error::InvalidResponse(format!(
            "Expected partition {} for topic \"{}\" got {}",
            partition, topic, response.index.0,
        )));
    }

    match response.error {
        Some(e) => Err(Error::ServerError {
            protocol_error: e,
            error_message: None,
            request: RequestContext::Partition(topic.to_owned(), partition),
            response: None,
            is_virtual: false,
        }),
        None => Ok((0..num_records)
            .map(|x| x + response.base_offset.0)
            .collect()),
    }
}

fn build_fetch_request(
    offset: i64,
    bytes: Range<i32>,
    max_wait_ms: i32,
    partition: i32,
    topic: &str,
) -> FetchRequest {
    FetchRequest {
        replica_id: NORMAL_CONSUMER,
        max_wait_ms: Int32(max_wait_ms),
        min_bytes: Int32(bytes.start),
        max_bytes: Some(Int32(bytes.end.saturating_sub(1))),
        isolation_level: Some(IsolationLevel::ReadCommitted),
        topics: vec![FetchRequestTopic {
            topic: String_(topic.to_string()),
            partitions: vec![FetchRequestPartition {
                partition: Int32(partition),
                fetch_offset: Int64(offset),
                partition_max_bytes: Int32(bytes.end.saturating_sub(1)),
            }],
        }],
    }
}

fn process_fetch_response(
    partition: i32,
    topic: &str,
    response: FetchResponse,
    request_offset: i64,
) -> Result<FetchResponsePartition> {
    let response_topic = response
        .responses
        .exactly_one()
        .map_err(Error::exactly_one_topic)?;

    if response_topic.topic.0 != topic {
        return Err(Error::InvalidResponse(format!(
            "Expected data for topic '{}' but got data for topic '{}'",
            topic, response_topic.topic.0
        )));
    }

    let response_partition = response_topic
        .partitions
        .exactly_one()
        .map_err(Error::exactly_one_partition)?;

    if response_partition.partition_index.0 != partition {
        return Err(Error::InvalidResponse(format!(
            "Expected data for partition {} but got data for partition {}",
            partition, response_partition.partition_index.0
        )));
    }

    if let Some(err) = response_partition.error_code {
        return Err(Error::ServerError {
            protocol_error: err,
            error_message: None,
            request: RequestContext::Fetch {
                topic_name: topic.to_owned(),
                partition_id: partition,
                offset: request_offset,
            },
            response: Some(ServerErrorResponse::PartitionFetchState {
                high_watermark: response_partition.high_watermark.0,
                last_stable_offset: response_partition.last_stable_offset.map(|x| x.0),
            }),
            is_virtual: false,
        });
    }

    Ok(response_partition)
}

fn extract_records(
    partition_records: Vec<RecordBatch>,
    request_offset: i64,
    high_watermark: i64,
    aborted_transactions: &[FetchResponseAbortedTransaction],
) -> Result<(Vec<RecordAndOffset>, i64)> {
    let mut records = vec![];
    let mut next_offset = request_offset;

    // TentaFlow patch P4: aborted transactions (first offset, producer id) in the order of their first offset. A
    // producer is "aborted" from the batch that holds the first offset of one of its aborted transactions until its
    // abort marker, and the transactional batches in between are dropped (the same rule as the Java consumer).
    let mut pending: Vec<(i64, i64)> = aborted_transactions
        .iter()
        .map(|t| (t.first_offset.0, t.producer_id.0))
        .collect();
    pending.sort_unstable();
    let mut pending = pending.into_iter().peekable();
    let mut aborted_producers: HashSet<i64> = HashSet::new();

    for batch in partition_records {
        let last_offset = batch
            .base_offset
            .saturating_add(batch.last_offset_delta as i64);
        // A batch never ends beyond the high watermark of the same response. A broken delta must be an error, not a
        // next offset that skips the rest of the partition.
        if batch.last_offset_delta < 0 || last_offset >= high_watermark {
            return Err(Error::InvalidResponse(format!(
                "Record batch at offset {} ends at offset {} (last_offset_delta={}), beyond the high watermark {}",
                batch.base_offset, last_offset, batch.last_offset_delta, high_watermark
            )));
        }
        next_offset = next_offset.max(last_offset.saturating_add(1));
        while let Some((_, producer_id)) =
            pending.next_if(|(first_offset, _)| *first_offset <= last_offset)
        {
            aborted_producers.insert(producer_id);
        }

        match batch.records {
            ControlBatchOrRecords::ControlBatch(marker) => {
                if marker == ControlBatchRecord::Abort {
                    aborted_producers.remove(&batch.producer_id);
                }
            }
            ControlBatchOrRecords::Records(_)
                if batch.is_transactional && aborted_producers.contains(&batch.producer_id) =>
            {
                // dropped, the transaction was aborted
            }
            ControlBatchOrRecords::Records(protocol_records) => {
                records.reserve(protocol_records.len());

                for record in protocol_records {
                    let offset = batch.base_offset + record.offset_delta as i64;
                    if offset < request_offset {
                        // Kafka does not split record batches on the server side, so we need to do this filtering on
                        // the client side
                        continue;
                    }

                    let timestamp_millis =
                        match batch.first_timestamp.checked_add(record.timestamp_delta) {
                            Some(ts) => ts,
                            None => {
                                return Err(Error::InvalidResponse(format!(
                                    "Timestamp overflow (first_timestamp={}, delta={}",
                                    batch.first_timestamp, record.timestamp_delta
                                )));
                            }
                        };
                    let timestamp = match Utc.timestamp_millis_opt(timestamp_millis) {
                        LocalResult::None => {
                            return Err(Error::InvalidResponse(format!(
                                "Not a valid timestamp ({timestamp_millis})"
                            )));
                        }
                        LocalResult::Single(ts) => ts,
                        LocalResult::Ambiguous(a, b) => {
                            return Err(Error::InvalidResponse(format!(
                                "Ambiguous timestamp ({timestamp_millis}): {a} or {b}"
                            )));
                        }
                    };

                    records.push(RecordAndOffset {
                        record: Record {
                            key: record.key,
                            value: record.value,
                            headers: record
                                .headers
                                .into_iter()
                                .map(|header| (header.key, header.value))
                                .collect(),
                            timestamp,
                        },
                        offset,
                    })
                }
            }
        }
    }

    Ok((records, next_offset))
}

fn build_list_offsets_request(partition: i32, topic: &str, at: OffsetAt) -> ListOffsetsRequest {
    let timestamp = match at {
        OffsetAt::Earliest => -2,
        OffsetAt::Latest => -1,
        OffsetAt::Timestamp(ts) => ts.timestamp_millis(),
    };

    ListOffsetsRequest {
        replica_id: NORMAL_CONSUMER,
        isolation_level: Some(IsolationLevel::ReadCommitted),
        topics: vec![ListOffsetsRequestTopic {
            name: String_(topic.to_owned()),
            partitions: vec![ListOffsetsRequestPartition {
                partition_index: Int32(partition),
                timestamp: Int64(timestamp),
                max_num_offsets: Some(Int32(1)),
            }],
        }],
    }
}

fn process_list_offsets_response(
    partition: i32,
    topic: &str,
    response: ListOffsetsResponse,
) -> Result<ListOffsetsResponsePartition> {
    let response_topic = response
        .topics
        .exactly_one()
        .map_err(Error::exactly_one_topic)?;

    if response_topic.name.0 != topic {
        return Err(Error::InvalidResponse(format!(
            "Expected data for topic '{}' but got data for topic '{}'",
            topic, response_topic.name.0
        )));
    }

    let response_partition = response_topic
        .partitions
        .exactly_one()
        .map_err(Error::exactly_one_partition)?;

    if response_partition.partition_index.0 != partition {
        return Err(Error::InvalidResponse(format!(
            "Expected data for partition {} but got data for partition {}",
            partition, response_partition.partition_index.0
        )));
    }

    match response_partition.error_code {
        Some(err) => Err(Error::ServerError {
            protocol_error: err,
            error_message: None,
            request: RequestContext::Partition(topic.to_owned(), partition),
            response: None,
            is_virtual: false,
        }),
        None => Ok(response_partition),
    }
}

fn extract_offset(partition: ListOffsetsResponsePartition) -> Result<i64> {
    match (
        partition.old_style_offsets.as_ref(),
        partition.offset.as_ref(),
    ) {
        // old style
        (Some(offsets), None) => match offsets.0.as_ref() {
            Some(offsets) => match offsets.len() {
                1 => Ok(offsets[0].0),
                n => Err(Error::InvalidResponse(format!(
                    "Expected 1 offset to be returned but got {}",
                    n
                ))),
            },
            None => Err(Error::InvalidResponse(
                "Got NULL as offset array".to_owned(),
            )),
        },
        // new style
        (None, Some(offset)) => Ok(offset.0),
        _ => unreachable!(),
    }
}

fn build_delete_records_request(
    offset: i64,
    timeout_ms: i32,
    topic: &str,
    partition: i32,
) -> DeleteRecordsRequest {
    DeleteRecordsRequest {
        topics: vec![DeleteRequestTopic {
            name: String_(topic.to_string()),
            partitions: vec![DeleteRequestPartition {
                partition_index: Int32(partition),
                offset: Int64(offset),
                tagged_fields: None,
            }],
            tagged_fields: None,
        }],
        timeout_ms: Int32(timeout_ms),
        tagged_fields: None,
    }
}

fn process_delete_records_response(
    topic: &str,
    partition: i32,
    response: DeleteRecordsResponse,
) -> Result<DeleteResponsePartition> {
    let response_topic = response
        .topics
        .exactly_one()
        .map_err(Error::exactly_one_topic)?;

    if response_topic.name.0 != topic {
        return Err(Error::InvalidResponse(format!(
            "Expected data for topic '{}' but got data for topic '{}'",
            topic, response_topic.name.0
        )));
    }

    let response_partition = response_topic
        .partitions
        .exactly_one()
        .map_err(Error::exactly_one_partition)?;

    if response_partition.partition_index.0 != partition {
        return Err(Error::InvalidResponse(format!(
            "Expected data for partition {} but got data for partition {}",
            partition, response_partition.partition_index.0
        )));
    }

    match response_partition.error {
        Some(err) => Err(Error::ServerError {
            protocol_error: err,
            error_message: None,
            request: RequestContext::Partition(topic.to_owned(), partition),
            response: None,
            is_virtual: false,
        }),
        None => Ok(response_partition),
    }
}

// TentaFlow patch P4 tests.
#[cfg(test)]
mod tests {
    use super::*;

    fn batch(
        base_offset: i64,
        records: ControlBatchOrRecords,
        producer_id: i64,
        transactional: bool,
    ) -> RecordBatch {
        let last_offset_delta = match &records {
            ControlBatchOrRecords::ControlBatch(_) => 0,
            ControlBatchOrRecords::Records(r) => r.len() as i32 - 1,
        };
        RecordBatch {
            base_offset,
            partition_leader_epoch: 0,
            last_offset_delta,
            first_timestamp: 1_700_000_000_000,
            max_timestamp: 1_700_000_000_000,
            producer_id,
            producer_epoch: 0,
            base_sequence: 0,
            records,
            compression: RecordBatchCompression::NoCompression,
            is_transactional: transactional,
            timestamp_type: RecordBatchTimestampType::CreateTime,
        }
    }

    // TentaFlow patch P15: `Bytes` in the test records.
    fn data(base_offset: i64, n: i32, producer_id: i64, transactional: bool) -> RecordBatch {
        let records = (0..n)
            .map(|i| ProtocolRecord {
                timestamp_delta: 0,
                offset_delta: i,
                key: None,
                value: Some(format!("v{}", base_offset + i as i64).into()),
                headers: vec![],
            })
            .collect();
        batch(
            base_offset,
            ControlBatchOrRecords::Records(records),
            producer_id,
            transactional,
        )
    }

    fn marker(offset: i64, producer_id: i64, marker: ControlBatchRecord) -> RecordBatch {
        batch(
            offset,
            ControlBatchOrRecords::ControlBatch(marker),
            producer_id,
            true,
        )
    }

    fn aborted(producer_id: i64, first_offset: i64) -> FetchResponseAbortedTransaction {
        FetchResponseAbortedTransaction {
            producer_id: Int64(producer_id),
            first_offset: Int64(first_offset),
        }
    }

    fn offsets(records: &[RecordAndOffset]) -> Vec<i64> {
        records.iter().map(|r| r.offset).collect()
    }

    #[test]
    fn next_offset_follows_a_response_that_holds_only_a_marker() {
        let batches = vec![marker(40, 7, ControlBatchRecord::Commit)];

        let (records, next_offset) = extract_records(batches, 40, 1000, &[]).unwrap();

        assert!(records.is_empty());
        assert_eq!(
            next_offset, 41,
            "upstream returned nothing and stayed at 40 forever"
        );
    }

    #[test]
    fn next_offset_is_the_end_of_the_last_batch() {
        let batches = vec![
            data(10, 3, -1, false),
            marker(13, 7, ControlBatchRecord::Commit),
            data(14, 2, -1, false),
        ];

        let (records, next_offset) = extract_records(batches, 10, 1000, &[]).unwrap();

        assert_eq!(offsets(&records), vec![10, 11, 12, 14, 15]);
        assert_eq!(next_offset, 16);
    }

    #[test]
    fn next_offset_is_the_request_offset_without_batches_and_never_goes_back() {
        assert_eq!(extract_records(vec![], 99, 1000, &[]).unwrap().1, 99);

        // a batch that starts before the requested offset ends after it
        let (records, next_offset) =
            extract_records(vec![data(10, 5, -1, false)], 12, 1000, &[]).unwrap();
        assert_eq!(offsets(&records), vec![12, 13, 14]);
        assert_eq!(next_offset, 15);
    }

    #[test]
    fn records_of_an_aborted_transaction_are_dropped() {
        // producer 7 aborts 10..=11 (marker at 12), producer 8 commits 13..=13 (marker at 14), then plain data
        let batches = vec![
            data(10, 2, 7, true),
            marker(12, 7, ControlBatchRecord::Abort),
            data(13, 1, 8, true),
            marker(14, 8, ControlBatchRecord::Commit),
            data(15, 2, -1, false),
        ];

        let (records, next_offset) = extract_records(batches, 10, 1000, &[aborted(7, 10)]).unwrap();

        assert_eq!(offsets(&records), vec![13, 15, 16]);
        assert_eq!(next_offset, 17);
    }

    #[test]
    fn a_producer_is_only_dropped_between_its_first_offset_and_its_abort_marker() {
        // producer 7: committed transaction 10..=10 (marker 11), aborted transaction 12..=12 (marker 13), then a
        // transactional batch again that was committed (14..=14, marker 15)
        let batches = vec![
            data(10, 1, 7, true),
            marker(11, 7, ControlBatchRecord::Commit),
            data(12, 1, 7, true),
            marker(13, 7, ControlBatchRecord::Abort),
            data(14, 1, 7, true),
            marker(15, 7, ControlBatchRecord::Commit),
        ];

        let (records, _) = extract_records(batches, 10, 1000, &[aborted(7, 12)]).unwrap();

        assert_eq!(offsets(&records), vec![10, 14]);
    }

    #[test]
    fn a_fetch_that_starts_inside_an_aborted_transaction_drops_the_rest_of_it() {
        // the transaction began at 5, before the requested offset 10
        let batches = vec![
            data(10, 2, 7, true),
            marker(12, 7, ControlBatchRecord::Abort),
            data(13, 1, -1, false),
        ];

        let (records, next_offset) = extract_records(batches, 10, 1000, &[aborted(7, 5)]).unwrap();

        assert_eq!(offsets(&records), vec![13]);
        assert_eq!(next_offset, 14);
    }

    #[test]
    fn non_transactional_batches_of_the_same_producer_id_are_kept() {
        let batches = vec![
            data(10, 1, 7, false),
            data(11, 1, 7, true),
            marker(12, 7, ControlBatchRecord::Abort),
        ];

        let (records, _) = extract_records(batches, 10, 1000, &[aborted(7, 11)]).unwrap();

        assert_eq!(offsets(&records), vec![10]);
    }

    #[test]
    fn unfinished_aborted_transactions_are_dropped_up_to_the_end_of_the_response() {
        // The broker lists the transaction as aborted but its marker comes in a later response.
        let batches = vec![data(10, 2, 7, true)];

        let (records, next_offset) = extract_records(batches, 10, 1000, &[aborted(7, 10)]).unwrap();

        assert!(records.is_empty());
        assert_eq!(next_offset, 12);
    }

    #[test]
    fn the_fetch_request_asks_for_read_committed() {
        let request = build_fetch_request(5, 1..1000, 100, 0, "t");
        assert!(matches!(
            request.isolation_level,
            Some(IsolationLevel::ReadCommitted)
        ));
    }

    #[test]
    fn a_batch_that_ends_beyond_the_high_watermark_is_an_error() {
        let mut broken = data(10, 2, -1, false);
        broken.last_offset_delta = i32::MAX;

        let err = extract_records(vec![broken], 10, 12, &[]).unwrap_err();
        assert!(matches!(err, Error::InvalidResponse(_)), "{err:?}");

        let mut negative = data(10, 2, -1, false);
        negative.last_offset_delta = -5;
        assert!(extract_records(vec![negative], 10, 12, &[]).is_err());

        // ends exactly at the high watermark: fine
        let (records, next_offset) =
            extract_records(vec![data(10, 2, -1, false)], 10, 12, &[]).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(next_offset, 12);
    }

    #[test]
    fn an_unknown_marker_type_is_skipped_and_does_not_abort_the_producer() {
        let batches = vec![
            data(10, 1, 7, true),
            marker(11, 7, ControlBatchRecord::Other),
            data(12, 1, 7, true),
        ];

        let (records, next_offset) = extract_records(batches, 10, 1000, &[]).unwrap();

        assert_eq!(offsets(&records), vec![10, 12]);
        assert_eq!(next_offset, 13);
    }
}
