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

use std::time::Duration;

use rskafka::client::{BrokerInfo, Client, TopicAuthorizedOperations};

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

    /// Drops what the client holds open to every broker and the connection
    /// that serves its metadata questions: requests in flight fail at once
    /// and the next call connects again. Returns how many connections went.
    pub fn drop_connections(&self, reason: &str) -> usize {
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
