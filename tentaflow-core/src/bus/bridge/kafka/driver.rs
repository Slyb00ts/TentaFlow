// =============================================================================
// File: bus/bridge/kafka/driver.rs - the Kafka driver of TentaBus bridges
// =============================================================================
// PLAN-M5-MOSTKI sections 18.6 and 18.9. Wave K2 is the connection: opening
// it, closing it, proving that every broker of the cluster can be reached
// (`check_endpoints`) and checking the places of the routes (`probe`). Sending
// is wave K3 (`out`); receiving, with the read position it keeps, is wave K4
// (`inbound`).
// =============================================================================

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use parking_lot::Mutex;
use tokio::time::Instant;

use super::super::cursor_store::CursorReset;
use super::super::driver::{
    AckToken, BridgeDriver, DriverError, DriverFactory, DriverRoute, DriverSpec, EndpointFault,
    EpochCheck, InMessage, OutMessage, PlaceState, ReceiveLimits, ResetTo, SendOutcome,
    SourcePosition,
};
use super::super::model::BridgeKind;
use super::super::net::NetFault;
use super::conn::{driver_error, Connection, TopicView};
use super::errors::{Failure, FaultKind};
use super::inbound::{self, InLimits, InState, Source};
use super::out::{OutLimits, OutState};
use super::settings::{now_ms, Compression, InSettings, KafkaSettings, OutSettings, Partitioner};
use super::transport::broker_label;

/// How long the connection test waits for the brokers of the cluster, all of
/// them at once. It is shorter than the step limit of the test, so that the
/// step names the broker that did not answer instead of timing out blind.
const CHECK_DEADLINE: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Places
// ---------------------------------------------------------------------------

/// What the bridge does at a topic, so which right it needs there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Right {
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
pub(super) fn check_topic(
    view: Option<&TopicView>,
    right: Right,
) -> Result<(usize, bool), DriverError> {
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

/// A place error that says which place: the fixed words of `facts` (`key=value`
/// of names and numbers, never a server's text) replace the message, and the
/// connection test passes them on to the screen.
fn at_place(error: DriverError, facts: String) -> DriverError {
    DriverError {
        message: facts,
        ..error
    }
}

/// What the metadata says of the places of one route: one answer for a route
/// whose places are all fine (or that cannot be told, a request that got no
/// answer), and one per place that is not, so a check names every topic that
/// is missing, not only the first.
fn place_states(
    plan: &Plan,
    found: &BTreeMap<&str, &TopicView>,
) -> Vec<Result<PlaceState, DriverError>> {
    let verdict = |verified: bool| {
        Ok(if verified {
            PlaceState::Exists
        } else {
            PlaceState::ExistsRightsUnverified
        })
    };
    match plan {
        Plan::Out { topic, partition } => {
            let (partitions, verified) =
                match check_topic(found.get(topic.as_str()).copied(), Right::Write) {
                    Ok(checked) => checked,
                    Err(e) => return vec![Err(at_place(e, format!("topic={topic}")))],
                };
            match partition.filter(|p| usize::try_from(*p).map_or(true, |p| p >= partitions)) {
                Some(wanted) => vec![Err(at_place(
                    FaultKind::PartitionNotFound.into_error(),
                    format!("topic={topic} partition={wanted} partitions={partitions}"),
                ))],
                None => vec![verdict(verified)],
            }
        }
        Plan::In {
            topics,
            max_partitions,
        } => {
            let mut total = 0usize;
            let mut verified = true;
            let mut refused = Vec::new();
            for topic in topics {
                match check_topic(found.get(topic.as_str()).copied(), Right::Read) {
                    Ok((partitions, topic_verified)) => {
                        total += partitions;
                        verified &= topic_verified;
                    }
                    Err(e) => refused.push(Err(at_place(e, format!("topic={topic}")))),
                }
            }
            if !refused.is_empty() {
                return refused;
            }
            if total > *max_partitions as usize {
                return vec![Err(at_place(
                    FaultKind::TooManyPartitions.into_error(),
                    format!("partitions={total} max={max_partitions}"),
                ))];
            }
            vec![verdict(verified)]
        }
    }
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
    connection: Arc<Connection>,
    out: OutState,
    inbound: InState,
    closed: AtomicBool,
}

#[async_trait]
impl BridgeDriver for KafkaDriver {
    async fn send(
        &self,
        route: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        self.out.send(self.connection.as_ref(), route, batch).await
    }

    async fn receive(
        &self,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        let source: Arc<dyn Source> = self.connection.clone();
        self.inbound.receive(&source, route, limits).await
    }

    fn prepare_out(&self, batch: &mut [OutMessage]) {
        super::out::prebuild(batch);
    }

    // Tokens settle one record at a time by their slot, the position of a
    // partition moves to the last record settled, and `release` ends the
    // session whatever is held: two batches in hand lose nothing.
    fn receive_ahead(&self) -> bool {
        true
    }

    async fn ack(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.inbound.settle(route, tokens);
        Ok(())
    }

    // Kafka has no refusal to tell the source: TentaBus has the dead letter
    // already, and the position moves past the record like for an ack.
    async fn reject(&self, route: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.inbound.settle(route, tokens);
        Ok(())
    }

    async fn release(&self, route: &DriverRoute) {
        self.inbound.release(route).await;
    }

    async fn discard(&self, route: &DriverRoute) {
        self.inbound.discard(route).await;
    }

    fn route_ready(&self, route: &DriverRoute) -> bool {
        !self.closed.load(Ordering::SeqCst) && self.inbound.ready(route)
    }

    fn route_fault(&self, route: &DriverRoute) -> Option<DriverError> {
        self.inbound.fault(route)
    }

    async fn epoch_moved(&self, route: &DriverRoute, epoch: u32) -> EpochCheck {
        self.inbound.epoch_moved(&route.route_id, epoch).await
    }

    fn cursor_epoch(&self, route: &DriverRoute) -> u32 {
        self.inbound.cursor_epoch(&route.route_id)
    }

    fn cursor_reset(&self, route: &DriverRoute) -> Option<CursorReset> {
        self.inbound.cursor_reset(route)
    }

    async fn plan_reset(
        &self,
        route: &DriverRoute,
        to: ResetTo,
    ) -> Result<Vec<SourcePosition>, DriverError> {
        inbound::plan_reset(self.connection.as_ref(), route, to).await
    }

    fn take_gap(&self, route: &DriverRoute) -> u64 {
        self.inbound.take_gap(route)
    }

    fn source_positions(&self, route: &DriverRoute) -> Vec<SourcePosition> {
        self.inbound.positions(route)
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
            .flat_map(|(route_id, plan)| {
                let states = match (plan, &asked) {
                    (None, _) => Vec::new(),
                    (Some(Err(e)), _) => vec![Err(e)],
                    (Some(Ok(_)), Err(failure)) => vec![Err(driver_error(failure, true))],
                    (Some(Ok(plan)), Ok(_)) => place_states(&plan, &views),
                };
                states
                    .into_iter()
                    .map(move |state| (route_id.clone(), state))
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
        // The positions of the in routes are written before the connections
        // under their fetches go.
        self.inbound.close().await;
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
    /// The in routes stop as a crash does: only the position written when
    /// the route opened is kept. Not a setting of a bridge: only the
    /// integration tests of the exact replay set it.
    crash_stops: bool,
}

impl KafkaDriverFactory {
    pub fn new() -> Self {
        Self::default()
    }

    /// For integration tests: see `crash_stops`.
    #[doc(hidden)]
    pub fn with_crash_stops() -> Self {
        Self {
            crash_stops: true,
            ..Self::default()
        }
    }
}

#[async_trait]
impl DriverFactory for KafkaDriverFactory {
    async fn connect(&self, spec: &DriverSpec) -> Result<Arc<dyn BridgeDriver>, DriverError> {
        let settings = KafkaSettings::parse(&spec.endpoint, &spec.auth)
            .map_err(|e| DriverError::config("config_invalid", e.to_string()))?;
        let bridge = (spec.instance_id.clone(), spec.bridge_id.clone());
        // The connection test has no instance (and a draft has no bridge): it
        // asks about the settings it is given, so every call of it is a first
        // connection, whatever an earlier test of the same name reached.
        let remembered = !spec.instance_id.is_empty();
        let after_connect = remembered && self.connected.lock().contains(&bridge);
        let connection = Connection::open(spec, &settings, after_connect).await?;
        if remembered {
            self.connected.lock().insert(bridge);
        }
        let host = settings.hosts.first().map_or("", |(host, _)| host.as_str());
        Ok(Arc::new(KafkaDriver {
            connection: Arc::new(connection),
            out: OutState::new(OutLimits {
                compression: wire_compression(settings.compression),
                batch_bytes: settings.batch_bytes,
                metadata_refresh: settings.metadata_refresh,
            }),
            inbound: InState::new(
                {
                    let mut limits = InLimits::new(
                        settings.fetch_max_bytes,
                        settings.fetch_max_wait,
                        settings.metadata_refresh,
                        host,
                    );
                    if self.crash_stops {
                        limits.write_every = Duration::from_secs(3_600);
                        limits.save_on_end = false;
                    }
                    limits
                },
                spec.cursor.clone(),
            ),
            closed: AtomicBool::new(false),
        }))
    }

    fn kinds(&self) -> Vec<BridgeKind> {
        vec![BridgeKind::Kafka]
    }
}
