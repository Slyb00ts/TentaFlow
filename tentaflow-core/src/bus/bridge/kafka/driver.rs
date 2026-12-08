// =============================================================================
// File: bus/bridge/kafka/driver.rs - the Kafka driver of TentaBus bridges
// =============================================================================
// PLAN-M5-MOSTKI sections 18.6 and 18.9. Wave K2 is the connection: opening
// it, closing it, proving that every broker of the cluster can be reached
// (`check_endpoints`) and checking the places of the routes (`probe`). Sending
// is wave K3 (`out`); receiving with its read position (`receive`,
// `ack`, wave K4) answers `kafka_not_ready` until it is written.
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::time::Instant;

use super::super::driver::{
    AckToken, BridgeDriver, DriverError, DriverFactory, DriverRoute, DriverSpec, EndpointFault,
    InMessage, OutMessage, PlaceState, ReceiveLimits, SendOutcome,
};
use super::super::model::BridgeKind;
use super::super::net::NetFault;
use super::conn::{driver_error, Connection, TopicView};
use super::errors::{Failure, FaultKind};
use super::out::{OutLimits, OutState};
use super::settings::{now_ms, Compression, InSettings, KafkaSettings, OutSettings, Partitioner};
use super::transport::broker_label;

/// How long the connection test waits for the brokers of the cluster, all of
/// them at once. It is shorter than the step limit of the test, so that the
/// step names the broker that did not answer instead of timing out blind.
const CHECK_DEADLINE: Duration = Duration::from_secs(10);

fn not_ready() -> DriverError {
    DriverError::config(
        "kafka_not_ready",
        "this build does not carry messages of Kafka routes yet",
    )
    .for_route()
}

// ---------------------------------------------------------------------------
// Places
// ---------------------------------------------------------------------------

/// What the bridge does at a topic, so which right it needs there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Right {
    Read,
    Write,
}

/// The topics a route uses, from its `external`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    Out {
        topic: String,
        /// Set for the `fixed` partitioner.
        partition: Option<u32>,
    },
    In {
        topics: Vec<String>,
        max_partitions: u32,
    },
}

impl Plan {
    /// The place a route names. `None` for an out route whose topic comes from
    /// the destination expression: it cannot be checked without a message (the
    /// connection test takes the static topic out of such a route).
    fn of(route: &DriverRoute) -> Result<Option<Self>, DriverError> {
        let invalid = |e: super::settings::KafkaConfigError| {
            DriverError::config("config_invalid", e.to_string()).for_route()
        };
        // An in route is the one that lists `topics`.
        if route.external.get("topics").is_some_and(|t| !t.is_null()) {
            let settings = InSettings::parse(&route.external, now_ms()).map_err(invalid)?;
            return Ok(Some(Self::In {
                topics: settings.topics,
                max_partitions: settings.max_partitions,
            }));
        }
        let settings = OutSettings::parse(&route.external, true).map_err(invalid)?;
        Ok(settings.topic.map(|topic| Self::Out {
            topic,
            partition: (settings.partitioner == Partitioner::Fixed)
                .then_some(settings.partition)
                .flatten(),
        }))
    }

    fn topics(&self) -> &[String] {
        match self {
            Self::Out { topic, .. } => std::slice::from_ref(topic),
            Self::In { topics, .. } => topics,
        }
    }
}

/// A topic that exists and that the login may use as `right`. Returns its
/// partition count and whether the right was verified: a broker that reports
/// no rights leaves it open.
fn check_topic(view: Option<&TopicView>, right: Right) -> Result<(usize, bool), DriverError> {
    let Some(view) = view else {
        return Err(FaultKind::TopicNotFound.into_error());
    };
    if let Some(failure) = &view.failure {
        return Err(driver_error(failure, true));
    }
    match view.rights {
        Some((can_read, can_write)) => {
            let allowed = match right {
                Right::Read => can_read,
                Right::Write => can_write,
            };
            if allowed {
                Ok((view.partitions, true))
            } else {
                Err(FaultKind::TopicNotAuthorized.into_error())
            }
        }
        None => Ok((view.partitions, false)),
    }
}

fn place_state(plan: &Plan, found: &BTreeMap<&str, &TopicView>) -> Result<PlaceState, DriverError> {
    let verified = match plan {
        Plan::Out { topic, partition } => {
            let (partitions, verified) =
                check_topic(found.get(topic.as_str()).copied(), Right::Write)?;
            if partition.is_some_and(|p| usize::try_from(p).map_or(true, |p| p >= partitions)) {
                return Err(FaultKind::PartitionNotFound.into_error());
            }
            verified
        }
        Plan::In {
            topics,
            max_partitions,
        } => {
            let mut total = 0usize;
            let mut verified = true;
            for topic in topics {
                let (partitions, topic_verified) =
                    check_topic(found.get(topic.as_str()).copied(), Right::Read)?;
                total += partitions;
                verified &= topic_verified;
            }
            if total > *max_partitions as usize {
                return Err(FaultKind::TooManyPartitions.into_error());
            }
            verified
        }
    };
    Ok(if verified {
        PlaceState::Exists
    } else {
        PlaceState::ExistsRightsUnverified
    })
}

// ---------------------------------------------------------------------------
// The driver
// ---------------------------------------------------------------------------

fn wire_compression(compression: Compression) -> rskafka::client::partition::Compression {
    use rskafka::client::partition::Compression as Wire;
    match compression {
        Compression::None => Wire::NoCompression,
        Compression::Gzip => Wire::Gzip,
        Compression::Snappy => Wire::Snappy,
        Compression::Lz4 => Wire::Lz4,
        Compression::Zstd => Wire::Zstd,
    }
}

pub struct KafkaDriver {
    connection: Connection,
    out: OutState,
    closed: AtomicBool,
}

#[async_trait]
impl BridgeDriver for KafkaDriver {
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        self.out.send(&self.connection, route, batch).await
    }

    async fn receive(
        &self,
        _route: &DriverRoute,
        _limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        Err(not_ready())
    }

    // `receive` hands out nothing yet, so there is nothing to settle.
    async fn ack(&self, _route: &DriverRoute, _tokens: &[AckToken]) -> Result<(), DriverError> {
        Ok(())
    }

    async fn reject(&self, _route: &DriverRoute, _tokens: &[AckToken]) -> Result<(), DriverError> {
        Ok(())
    }

    async fn release(&self, _route: &DriverRoute) {}

    fn route_ready(&self, _route: &DriverRoute) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    async fn probe(
        &self,
        routes: &[DriverRoute],
    ) -> Vec<(String, Result<PlaceState, DriverError>)> {
        let planned: Vec<(String, Option<Result<Plan, DriverError>>)> = routes
            .iter()
            .map(|route| (route.route_id.clone(), Plan::of(route).transpose()))
            .collect();
        let names: BTreeSet<String> = planned
            .iter()
            .filter_map(|(_, plan)| plan.as_ref()?.as_ref().ok())
            .flat_map(|plan| plan.topics().iter().cloned())
            .collect();
        let asked = if names.is_empty() {
            Ok(Vec::new())
        } else {
            self.connection.topics(names.into_iter().collect()).await
        };
        let views = match &asked {
            Ok(views) => views
                .iter()
                .map(|view| (view.topic.as_str(), view))
                .collect(),
            Err(_) => BTreeMap::new(),
        };
        planned
            .into_iter()
            .filter_map(|(route_id, plan)| {
                let state = match (plan?, &asked) {
                    (Err(e), _) => Err(e),
                    (Ok(_), Err(failure)) => Err(driver_error(failure, true)),
                    (Ok(plan), Ok(_)) => place_state(&plan, &views),
                };
                Some((route_id, state))
            })
            .collect()
    }

    async fn check_endpoints(&self) -> Result<usize, EndpointFault> {
        let brokers = self.connection.brokers();
        // All brokers at once under one deadline, and the first of the list
        // that failed is the one named.
        let deadline = Instant::now() + CHECK_DEADLINE;
        let reached = futures::future::join_all(brokers.iter().map(|broker| async move {
            tokio::time::timeout_at(deadline, self.connection.connect_broker(broker))
                .await
                .unwrap_or(Err(Failure::Net(NetFault::Timeout)))
        }))
        .await;
        for (broker, result) in brokers.iter().zip(reached) {
            if let Err(failure) = result {
                return Err(EndpointFault {
                    endpoint: broker_label(broker),
                    error: driver_error(&failure, false),
                });
            }
        }
        Ok(brokers.len())
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // Requests in flight fail at once; the client goes with the driver.
        self.connection
            .drop_connections("the bridge closed the connection");
    }

    fn protocol(&self) -> Option<String> {
        Some("kafka".to_string())
    }
}

// ---------------------------------------------------------------------------
// The factory
// ---------------------------------------------------------------------------

/// Opens connections for bridges of kind `kafka`.
#[derive(Debug, Default)]
pub struct KafkaDriverFactory {
    /// The bridges (instance and bridge id) that connected at least once: a
    /// connection that fails later is a broker that restarts, where the same
    /// failure on the first connection points at the configuration.
    connected: Mutex<HashSet<(String, String)>>,
}

impl KafkaDriverFactory {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl DriverFactory for KafkaDriverFactory {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        let settings = KafkaSettings::parse(&spec.endpoint, &spec.auth)
            .map_err(|e| DriverError::config("config_invalid", e.to_string()))?;
        let bridge = (spec.instance_id.clone(), spec.bridge_id.clone());
        let after_connect = self.connected.lock().contains(&bridge);
        let connection = Connection::open(spec, &settings, after_connect).await?;
        self.connected.lock().insert(bridge);
        Ok(Arc::new(KafkaDriver {
            connection,
            out: OutState::new(OutLimits {
                compression: wire_compression(settings.compression),
                batch_bytes: settings.batch_bytes,
                metadata_refresh: settings.metadata_refresh,
            }),
            closed: AtomicBool::new(false),
        }))
    }

    fn kinds(&self) -> Vec<BridgeKind> {
        vec![BridgeKind::Kafka]
    }
}
