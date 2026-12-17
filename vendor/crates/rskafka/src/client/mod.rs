use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

use crate::{
    backoff::BackoffConfig,
    build_info::DEFAULT_CLIENT_ID,
    client::partition::PartitionClient,
    connection::{BrokerConnector, ConnectOptions, MetadataLookupMode, TlsConfig},
    protocol::{error::Error as ProtocolError, messages::MetadataResponse, primitives::Boolean},
    topic::Topic,
};

pub mod consumer;
pub mod controller;
pub mod error;
pub(crate) mod metadata_cache;
pub mod partition;
pub mod producer;

use error::{Error, Result};

use self::{controller::ControllerClient, partition::UnknownTopicHandling};

pub use crate::connection::{
    Connector, Credentials, OauthBearerCredentials, OauthCallback, SaslConfig,
};

#[derive(Debug, Error)]
pub enum ProduceError {
    #[error("Broker error: {0}")]
    BrokerError(#[from] crate::connection::Error),

    #[error("Request error: {0}")]
    RequestError(#[from] crate::messenger::RequestError),

    #[error("Got duplicate results for topic '{topic}' and partition {partition}")]
    DuplicateResult { topic: String, partition: i32 },

    #[error("No result for record {index}")]
    NoResult { index: usize },
}

/// Builder for [`Client`].
pub struct ClientBuilder {
    bootstrap_brokers: Vec<String>,
    client_id: Option<Arc<str>>,
    max_message_size: usize,
    socks5_proxy: Option<String>,
    tls_config: TlsConfig,
    sasl_config: Option<SaslConfig>,
    backoff_config: Arc<BackoffConfig>,
    connect_options: ConnectOptions,
}

impl ClientBuilder {
    /// Create a new [`ClientBuilder`] with the list of bootstrap brokers
    pub fn new(bootstrap_brokers: Vec<String>) -> Self {
        Self {
            bootstrap_brokers,
            client_id: None,
            max_message_size: 100 * 1024 * 1024, // 100MB
            socks5_proxy: None,
            tls_config: TlsConfig::default(),
            sasl_config: None,
            backoff_config: Default::default(),
            connect_options: Default::default(),
        }
    }

    /// Sets client ID.
    pub fn client_id(mut self, client_id: impl Into<Arc<str>>) -> Self {
        self.client_id = Some(client_id.into());
        self
    }

    /// Set maximum size (in bytes) of message frames that can be received from a broker.
    ///
    /// Setting this to larger sizes allows you to specify larger size limits in [`PartitionClient::fetch_records`],
    /// however it increases maximum memory consumption per broker connection. Settings this too small will result in
    /// failures all over the place since metadata requests cannot be handled any longer.
    pub fn max_message_size(mut self, max_message_size: usize) -> Self {
        self.max_message_size = max_message_size;
        self
    }

    /// Set up backoff configuration
    pub fn backoff_config(mut self, backoff_config: BackoffConfig) -> Self {
        self.backoff_config = Arc::from(backoff_config);
        self
    }

    /// Use SOCKS5 proxy.
    #[cfg(feature = "transport-socks5")]
    pub fn socks5_proxy(mut self, proxy: String) -> Self {
        self.socks5_proxy = Some(proxy);
        self
    }

    /// Setup TLS.
    #[cfg(feature = "transport-tls")]
    pub fn tls_config(mut self, tls_config: Arc<rustls::ClientConfig>) -> Self {
        self.tls_config = Some(tls_config);
        self
    }

    /// Open every broker connection with `connector` instead of `TcpStream::connect`.
    ///
    /// The function gets the broker as `host:port` (`[v6]:port` for IPv6 literals), for the bootstrap brokers and for the
    /// addresses learned from the cluster metadata. TLS and SASL still run on top of the returned stream.
    ///
    /// TentaFlow patch P1.
    pub fn connector(mut self, connector: Connector) -> Self {
        self.connect_options.connector = Some(connector);
        self
    }

    /// Limit the time to open one broker connection: TCP (including the connector), TLS, ApiVersions and SASL.
    ///
    /// TentaFlow patch P1.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_options.connect_timeout = Some(timeout);
        self
    }

    /// Name used for the TLS handshake (SNI and certificate check) instead of the host of the broker.
    ///
    /// It applies to **every** broker, including the ones learned from the metadata. Leave it unset when each broker
    /// has its own certificate: every connection then uses the host of that broker. Set it only when all brokers are
    /// reached under an address that their certificates do not name (an IP address, a tunnel) and they share one
    /// certificate name.
    ///
    /// TentaFlow patch P2.
    #[cfg(feature = "transport-tls")]
    pub fn tls_server_name(mut self, name: impl Into<String>) -> Self {
        self.connect_options.tls_server_name = Some(name.into());
        self
    }

    /// Setup SASL username and password. Mechanism is assumed to be PLAIN.
    pub fn sasl_config(mut self, sasl_config: SaslConfig) -> Self {
        self.sasl_config = Some(sasl_config);
        self
    }

    /// Build [`Client`].
    pub async fn build(self) -> Result<Client> {
        let brokers = Arc::new(BrokerConnector::new(
            self.bootstrap_brokers,
            self.client_id
                .unwrap_or_else(|| Arc::from(DEFAULT_CLIENT_ID)),
            self.tls_config,
            self.socks5_proxy,
            self.sasl_config,
            self.max_message_size,
            Arc::clone(&self.backoff_config),
            self.connect_options,
        ));
        brokers.refresh_metadata().await?;

        Ok(Client {
            brokers,
            backoff_config: self.backoff_config,
        })
    }
}

impl std::fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientBuilder").finish_non_exhaustive()
    }
}

/// Top-level cluster-wide client.
///
/// This client can be used to query some cluster-wide metadata and construct task-specific sub-clients like
/// [`ControllerClient`] and [`PartitionClient`].
///
/// Must be constructed using [`ClientBuilder`].
#[derive(Debug)]
pub struct Client {
    brokers: Arc<BrokerConnector>,
    backoff_config: Arc<BackoffConfig>,
}

impl Client {
    /// Returns a client for performing certain cluster-wide operations.
    pub fn controller_client(&self) -> Result<ControllerClient> {
        Ok(ControllerClient::new(
            Arc::clone(&self.brokers),
            Arc::clone(&self.backoff_config),
        ))
    }

    /// Returns a client for performing operations on a specific partition
    pub async fn partition_client(
        &self,
        topic: impl Into<String> + Send,
        partition: i32,
        unknown_topic_handling: UnknownTopicHandling,
    ) -> Result<PartitionClient> {
        PartitionClient::new(
            topic.into(),
            partition,
            Arc::clone(&self.brokers),
            unknown_topic_handling,
            Arc::clone(&self.backoff_config),
        )
        .await
    }

    /// Drops the connections to a broker that is known to hang: the requests in flight on them fail at once and
    /// the next request connects again. Returns the number of connections dropped.
    ///
    /// A broker that was stopped (`SIGSTOP`) or a network that loses packets silently gives neither a read nor a
    /// write error, so the connection would be kept for ever. Does not touch the connection that serves the
    /// metadata questions of the client itself, see [`Client::drop_metadata_connection`].
    ///
    /// TentaFlow patch P8.
    pub fn invalidate_broker(&self, broker_id: i32, reason: &str) -> usize {
        self.brokers.invalidate_broker(broker_id, reason)
    }

    /// The brokers the cluster metadata named so far, by broker id, with the address each one announces.
    ///
    /// Reads what the last metadata answer held, no request is made: the bootstrap answer is already there after
    /// [`ClientBuilder::build`], and [`Client::topic_authorized_operations`] refreshes it.
    ///
    /// TentaFlow patch P9.
    pub fn brokers(&self) -> Vec<BrokerInfo> {
        self.brokers
            .known_brokers()
            .into_iter()
            .map(|broker| BrokerInfo {
                id: broker.id,
                host: broker.host,
                port: broker.port,
            })
            .collect()
    }

    /// Opens (or reuses) the pooled connection to the broker with `broker_id`: TCP, TLS, ApiVersions and SASL, with
    /// the connect limit. This is how a caller proves that an address the metadata announced can be reached.
    ///
    /// TentaFlow patch P9.
    pub async fn connect_broker(&self, broker_id: i32) -> Result<()> {
        match self.brokers.connect(broker_id).await? {
            Some(_) => Ok(()),
            None => Err(Error::InvalidResponse(format!(
                "broker {broker_id} is not in the cluster metadata"
            ))),
        }
    }

    /// Returns what the connected account may do with each of the topics.
    ///
    /// The answer comes from the `topic_authorized_operations` of Metadata v8. A broker older than that cannot be
    /// asked: the topics are looked up with a plain metadata request and every `operations` is `None` (TentaFlow
    /// patch P10). Topics that do not exist are reported with their error and no operations.
    ///
    /// TentaFlow patch P7.
    pub async fn topic_authorized_operations(
        &self,
        topics: Vec<String>,
    ) -> Result<Vec<TopicAuthorizedOperations>> {
        let response = match self
            .brokers
            .request_metadata_with_authorized_operations(topics.clone())
            .await
        {
            Err(error) if is_operations_unsupported(&error) => {
                self.brokers
                    .request_metadata(&MetadataLookupMode::ArbitraryBroker, Some(topics))
                    .await?
                    .0
            }
            other => other?,
        };
        Ok(topic_authorized_operations(response))
    }

    /// Fails the requests in flight on the connection that serves the metadata questions of the client and forgets
    /// it, so the next question connects again. [`Client::invalidate_broker`] does not reach it. Returns the number
    /// of connections dropped (0 or 1).
    ///
    /// TentaFlow patch P10.
    pub fn drop_metadata_connection(&self, reason: &str) -> usize {
        self.brokers.drop_metadata_connection(reason)
    }

    /// Returns a list of topics in the cluster
    pub async fn list_topics(&self) -> Result<Vec<Topic>> {
        // Do not used a cached metadata response to satisfy this request, in
        // order to prevent:
        //
        //  * Client creates a topic
        //  * Client calls list_topics() and does not see new topic
        //
        // Because this is an unconstrained metadata request (all topics) it
        // will update the cached metadata entry.
        let (response, _gen) = self
            .brokers
            .request_metadata(&MetadataLookupMode::ArbitraryBroker, None)
            .await?;

        Ok(response
            .topics
            .into_iter()
            .filter(|t| !matches!(t.is_internal, Some(Boolean(true))))
            .map(|t| Topic {
                name: t.name.0,
                partitions: t
                    .partitions
                    .into_iter()
                    .map(|p| p.partition_index.0)
                    .collect(),
            })
            .collect())
    }
}

/// A broker as the cluster metadata announces it (its advertised listener).
///
/// TentaFlow patch P9.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerInfo {
    pub id: i32,
    pub host: String,
    pub port: i32,
}

impl BrokerInfo {
    /// `host:port`, with brackets around an IPv6 literal.
    pub fn address(&self) -> String {
        if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Operations (ACL operation codes of Kafka) the account may perform, as reported by the broker.
///
/// TentaFlow patch P7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthorizedOperations(i32);

impl AuthorizedOperations {
    const READ: u32 = 3;
    const WRITE: u32 = 4;
    const DESCRIBE: u32 = 8;

    /// Wraps the bit field of the response. `None` when the broker did not report operations (`i32::MIN`).
    pub fn from_bits(bits: i32) -> Option<Self> {
        (bits != i32::MIN).then_some(Self(bits))
    }

    /// The raw bit field: bit `n` is set when the operation with ACL code `n` is allowed.
    pub fn bits(self) -> i32 {
        self.0
    }

    pub fn can_read(self) -> bool {
        self.has(Self::READ)
    }

    pub fn can_write(self) -> bool {
        self.has(Self::WRITE)
    }

    pub fn can_describe(self) -> bool {
        self.has(Self::DESCRIBE)
    }

    fn has(self, code: u32) -> bool {
        self.0 & (1 << code) != 0
    }
}

/// The operations of one topic, see [`Client::topic_authorized_operations`].
///
/// TentaFlow patch P7.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicAuthorizedOperations {
    pub topic: String,

    /// Error of the topic (for example `UnknownTopicOrPartition` or `TopicAuthorizationFailed`).
    pub error: Option<ProtocolError>,

    /// The partitions the metadata lists for the topic, also those with an error of their own (TentaFlow patch P9).
    pub partitions: BTreeSet<i32>,

    /// The leader epoch of each partition that reports one (Metadata v7 and later; TentaFlow patch P14). A topic that
    /// is made again starts at epoch 0 again, so an epoch below one seen before says it is another topic.
    pub leader_epochs: BTreeMap<i32, i32>,

    /// `None` when the broker did not report operations for the topic.
    pub operations: Option<AuthorizedOperations>,
}

/// TentaFlow patch P10: the request writer refuses `include_topic_authorized_operations` for a broker whose
/// Metadata version is below 8. Nothing was sent, so the connection is fine.
fn is_operations_unsupported(error: &crate::connection::Error) -> bool {
    matches!(
        error,
        crate::connection::Error::Metadata(crate::messenger::RequestError::WriteError(
            crate::protocol::messages::WriteVersionedError::FieldNotAvailable { .. }
        ))
    )
}

fn topic_authorized_operations(response: MetadataResponse) -> Vec<TopicAuthorizedOperations> {
    response
        .topics
        .into_iter()
        .map(|topic| TopicAuthorizedOperations {
            topic: topic.name.0,
            error: topic.error,
            partitions: topic
                .partitions
                .iter()
                .map(|partition| partition.partition_index.0)
                .collect(),
            leader_epochs: topic
                .partitions
                .iter()
                .filter_map(|partition| {
                    partition
                        .leader_epoch
                        .filter(|epoch| epoch.0 >= 0)
                        .map(|epoch| (partition.partition_index.0, epoch.0))
                })
                .collect(),
            operations: topic
                .topic_authorized_operations
                .and_then(|ops| AuthorizedOperations::from_bits(ops.0)),
        })
        .collect()
}

// TentaFlow patch P7 tests.
#[cfg(test)]
mod tests {
    // TentaFlow patch P10: the fallback applies to the refused field only.
    #[test]
    fn only_the_refused_operations_field_selects_the_plain_request() {
        use crate::messenger::RequestError;
        use crate::protocol::{
            api_version::ApiVersion, messages::WriteVersionedError, primitives::Int16,
        };

        use crate::connection::Error as ConnectionError;

        let refused = ConnectionError::Metadata(RequestError::WriteError(
            WriteVersionedError::FieldNotAvailable {
                version: ApiVersion(Int16(7)),
                field: "include_topic_authorized_operations".to_owned(),
            },
        ));
        let broken = ConnectionError::Metadata(RequestError::IO(std::io::Error::other("reset")));

        assert!(super::is_operations_unsupported(&refused));
        assert!(!super::is_operations_unsupported(&broken));
        assert!(!super::is_operations_unsupported(
            &ConnectionError::SaslFailed(crate::messenger::SaslError::UnsupportedSaslMechanism)
        ));
    }

    use crate::protocol::{
        messages::{MetadataResponsePartition, MetadataResponseTopic},
        primitives::{Array, Int32, String_},
    };

    use super::*;

    fn topic(name: &str, error: Option<ProtocolError>, ops: Option<i32>) -> MetadataResponseTopic {
        MetadataResponseTopic {
            error,
            name: String_(name.to_owned()),
            is_internal: None,
            partitions: vec![],
            topic_authorized_operations: ops.map(Int32),
        }
    }

    #[test]
    fn operations_are_read_from_the_bit_field() {
        let write_describe = (1 << 4) | (1 << 8);
        let read_only = (1 << 3) | (1 << 8);
        let response = MetadataResponse {
            throttle_time_ms: None,
            brokers: vec![],
            cluster_id: None,
            controller_id: None,
            topics: vec![
                topic("w", None, Some(write_describe)),
                topic("r", None, Some(read_only)),
                topic("none", None, Some(0)),
                topic("unreported", None, Some(i32::MIN)),
                topic("old", None, None),
                topic(
                    "gone",
                    Some(ProtocolError::UnknownTopicOrPartition),
                    Some(i32::MIN),
                ),
            ],
            cluster_authorized_operations: None,
        };

        let got = topic_authorized_operations(response);

        let ops = |i: usize| got[i].operations;
        assert!(ops(0).unwrap().can_write() && ops(0).unwrap().can_describe());
        assert!(!ops(0).unwrap().can_read());
        assert!(ops(1).unwrap().can_read() && !ops(1).unwrap().can_write());
        assert!(!ops(2).unwrap().can_write() && !ops(2).unwrap().can_read());
        assert_eq!(ops(3), None);
        assert_eq!(ops(4), None);
        assert_eq!(got[5].error, Some(ProtocolError::UnknownTopicOrPartition));
        assert_eq!(ops(5), None);
    }

    // TentaFlow patch P9 tests.

    fn partition(index: i32, error: Option<ProtocolError>) -> MetadataResponsePartition {
        MetadataResponsePartition {
            error,
            partition_index: Int32(index),
            leader_id: Int32(1),
            leader_epoch: None,
            replica_nodes: Array(Some(vec![])),
            isr_nodes: Array(Some(vec![])),
            offline_replicas: None,
        }
    }

    #[test]
    fn partitions_are_listed_also_when_one_has_an_error() {
        let mut with_partitions = topic("t", None, Some(0));
        with_partitions.partitions = vec![
            partition(2, None),
            partition(0, None),
            partition(1, Some(ProtocolError::LeaderNotAvailable)),
        ];
        let response = MetadataResponse {
            throttle_time_ms: None,
            brokers: vec![],
            cluster_id: None,
            controller_id: None,
            topics: vec![
                with_partitions,
                topic("gone", Some(ProtocolError::UnknownTopicOrPartition), None),
            ],
            cluster_authorized_operations: None,
        };

        let got = topic_authorized_operations(response);

        assert_eq!(got[0].partitions, BTreeSet::from([0, 1, 2]));
        assert!(got[1].partitions.is_empty());
    }

    // TentaFlow patch P14 tests.

    #[test]
    fn the_leader_epochs_are_listed_for_the_partitions_that_report_one() {
        let epoch = |index: i32, epoch: Option<i32>| MetadataResponsePartition {
            leader_epoch: epoch.map(Int32),
            ..partition(index, None)
        };
        let mut with_epochs = topic("t", None, Some(0));
        // Partition 2 has no epoch (Metadata below v7), partition 1 reports
        // -1 (it has an error of its own).
        with_epochs.partitions = vec![epoch(0, Some(3)), epoch(1, Some(-1)), epoch(2, None)];
        let response = MetadataResponse {
            throttle_time_ms: None,
            brokers: vec![],
            cluster_id: None,
            controller_id: None,
            topics: vec![with_epochs],
            cluster_authorized_operations: None,
        };

        let got = topic_authorized_operations(response);

        assert_eq!(got[0].leader_epochs, BTreeMap::from([(0, 3)]));
        assert_eq!(got[0].partitions, BTreeSet::from([0, 1, 2]));
    }

    #[test]
    fn a_broker_address_brackets_an_ipv6_literal() {
        let broker = |host: &str| BrokerInfo {
            id: 1,
            host: host.to_owned(),
            port: 9093,
        };
        assert_eq!(broker("kafka-1.example").address(), "kafka-1.example:9093");
        assert_eq!(broker("10.1.2.3").address(), "10.1.2.3:9093");
        assert_eq!(broker("2001:db8::1").address(), "[2001:db8::1]:9093");
        assert_eq!(broker("[::1]").address(), "[::1]:9093");
    }

    #[tokio::test]
    async fn brokers_are_empty_before_any_metadata_and_an_unknown_broker_is_an_error() {
        let client = Client {
            brokers: Arc::new(BrokerConnector::new(
                vec![],
                Arc::from("test"),
                Default::default(),
                None,
                None,
                1024,
                Default::default(),
                Default::default(),
            )),
            backoff_config: Default::default(),
        };

        assert!(client.brokers().is_empty());
        let error = client.connect_broker(7).await.unwrap_err();
        assert!(matches!(error, Error::InvalidResponse(text) if text.contains("broker 7")));
    }
}
