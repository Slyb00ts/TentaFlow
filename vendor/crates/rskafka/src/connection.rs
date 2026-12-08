use rand::prelude::*;
use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::ops::ControlFlow;
use std::sync::{Arc, Weak};
use std::time::Duration;
use thiserror::Error;
use tokio::{io::BufStream, sync::Mutex};
use tracing::{debug, error, info, warn};

use crate::backoff::ErrorOrThrottle;
use crate::client::metadata_cache::MetadataCacheGeneration;
use crate::connection::topology::{Broker, BrokerTopology};
use crate::connection::transport::Transport;
use crate::messenger::{Messenger, RequestError};
use crate::protocol::messages::{MetadataRequest, MetadataRequestTopic, MetadataResponse};
use crate::protocol::primitives::{Boolean, String_};
use crate::throttle::maybe_throttle;
use crate::{
    backoff::{Backoff, BackoffConfig, BackoffError},
    client::metadata_cache::MetadataCache,
};

pub use self::transport::TlsConfig;
pub use self::transport::{ConnectOptions, Connector};
pub use self::transport::{Credentials, OauthBearerCredentials, OauthCallback, SaslConfig};

mod topology;
mod transport;

/// A connection to a broker
pub type BrokerConnection = Arc<MessengerTransport>;
pub type MessengerTransport = Messenger<BufStream<transport::Transport>>;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("error getting cluster metadata: {0}")]
    Metadata(#[from] RequestError),

    #[error("error connecting to broker \"{broker}\": {error}")]
    Transport {
        broker: String,
        error: transport::Error,
    },

    // TentaFlow patch P1: the limit covers TCP, TLS, ApiVersions and SASL of one broker connection.
    #[error("connecting to broker \"{broker}\" timed out after {limit:?}")]
    ConnectTimeout { broker: String, limit: Duration },

    #[error("cannot sync versions: {0}")]
    SyncVersions(#[from] crate::messenger::SyncVersionsError),

    #[error("all retries failed: {0}")]
    RetryFailed(BackoffError),

    #[error("Sasl handshake failed: {0}")]
    SaslFailed(#[from] crate::messenger::SaslError),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub struct MultiError(Vec<Box<dyn std::error::Error + Send + Sync>>);

impl MultiError {
    /// The error of every broker tried in one round, in the order they were tried.
    ///
    /// TentaFlow patch P9: the bootstrap and metadata retry nests these errors in `BackoffError`, so a caller that
    /// classifies a failed connect needs to reach them.
    pub fn errors(&self) -> &[Box<dyn std::error::Error + Send + Sync>] {
        &self.0
    }
}

impl Display for MultiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut needs_comma = false;
        if self.0.len() > 1 {
            write!(f, "Multiple errors occured: ")?;
        }
        for err in &self.0 {
            if needs_comma {
                write!(f, ", ")?;
            }
            needs_comma = true;
            write!(f, "{err}")?;
        }
        Ok(())
    }
}

/// How to connect to a `Transport`
trait ConnectionHandler {
    type R: RequestHandler + Send + Sync;

    fn connect(
        &self,
        client_id: Arc<str>,
        tls_config: TlsConfig,
        socks5_proxy: Option<String>,
        sasl_config: Option<SaslConfig>,
        max_message_size: usize,
        options: &ConnectOptions,
    ) -> impl Future<Output = Result<Arc<Self::R>>> + Send;
}

/// Defines the possible request modes of metadata retrieval.
#[derive(Debug)]
pub enum MetadataLookupMode<B = BrokerConnection> {
    /// Perform a metadata request using an arbitrary, cached broker connection.
    ArbitraryBroker,
    /// Request metadata using the specified [`BrokerCache`] implementation.
    SpecificBroker(B),
    /// Use cached metadata from an arbitrary broker (if available).
    ///
    /// If a cached entry is not available, the request is satisfied as if
    /// [`MetadataLookupMode::ArbitraryBroker`] was specified.
    CachedArbitrary,
}

impl<B> std::fmt::Display for MetadataLookupMode<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ArbitraryBroker => write!(f, "ArbitraryBroker"),
            Self::SpecificBroker(_) => f.debug_tuple("SpecificBroker").field(&"...").finish(),
            Self::CachedArbitrary => write!(f, "CachedArbitrary"),
        }
    }
}

/// Info needed to connect to a broker, with [optional broker ID](Self::id) for debugging
enum BrokerRepresentation {
    /// URL specified as a bootstrap broker
    Bootstrap(String),

    /// Broker received from the cluster broker topology
    Topology(Broker),
}

impl BrokerRepresentation {
    fn id(&self) -> Option<i32> {
        match self {
            Self::Bootstrap(_) => None,
            Self::Topology(broker) => Some(broker.id),
        }
    }

    fn url(&self) -> String {
        match self {
            Self::Bootstrap(inner) => inner.clone(),
            Self::Topology(broker) => broker.to_string(),
        }
    }
}

impl ConnectionHandler for BrokerRepresentation {
    type R = MessengerTransport;

    async fn connect(
        &self,
        client_id: Arc<str>,
        tls_config: TlsConfig,
        socks5_proxy: Option<String>,
        sasl_config: Option<SaslConfig>,
        max_message_size: usize,
        options: &ConnectOptions,
    ) -> Result<Arc<Self::R>> {
        let url = self.url();
        info!(
            broker = self.id(),
            url = url.as_str(),
            "Establishing new connection",
        );
        let establish = async {
            let transport = Transport::connect(&url, tls_config, socks5_proxy, options)
                .await
                .map_err(|error| Error::Transport {
                    broker: url.to_string(),
                    error,
                })?;

            let mut messenger =
                Messenger::new(BufStream::new(transport), max_message_size, client_id);
            messenger.sync_versions().await?;
            if let Some(sasl_config) = sasl_config {
                messenger.do_sasl(sasl_config).await?;
            }
            Ok(Arc::new(messenger))
        };

        // TentaFlow patch P1: one limit for TCP, TLS, ApiVersions and SASL. A broker that accepts the connection and
        // then stays silent must not hold the caller (or the pool slot of the broker) forever.
        match options.connect_timeout {
            Some(limit) => {
                tokio::time::timeout(limit, establish)
                    .await
                    .map_err(|_| Error::ConnectTimeout {
                        broker: url.clone(),
                        limit,
                    })?
            }
            None => establish.await,
        }
    }
}

/// Caches the broker topology and provides the ability to
///
/// * Get a cached connection to an arbitrary broker
/// * Obtain a connection to a specific broker
///
/// Maintains a list of brokers within the cluster and caches a connection to a broker
pub struct BrokerConnector {
    /// Broker URLs used to boostrap this pool
    bootstrap_brokers: Vec<String>,

    /// Client ID.
    client_id: Arc<str>,

    /// Discovered brokers in the cluster, including bootstrap brokers
    topology: BrokerTopology,

    /// The cached arbitrary broker.
    ///
    /// This one is used for metadata queries.
    cached_arbitrary_broker: Mutex<(Option<BrokerConnection>, BrokerCacheGeneration)>,

    /// A cache of [`MetadataResponse`].
    ///
    /// Used during leader discovery.
    cached_metadata: MetadataCache,

    /// The backoff configuration on error
    backoff_config: Arc<BackoffConfig>,

    /// TLS configuration if any
    tls_config: TlsConfig,

    /// SOCKS5 proxy.
    socks5_proxy: Option<String>,

    /// SASL Configuration
    sasl_config: Option<SaslConfig>,

    /// Maximum message size for framing protocol.
    max_message_size: usize,

    /// TentaFlow patches P1 and P2: connector hook, connect timeout, TLS server name.
    connect_options: ConnectOptions,

    /// TentaFlow patch P8: one shared connection per broker.
    pool: ConnectionPool<MessengerTransport>,

    /// TentaFlow patch P8: the dedicated (fetch) connections, to be able to drop them by broker.
    dedicated: DedicatedConnections<MessengerTransport>,
}

impl BrokerConnector {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        bootstrap_brokers: Vec<String>,
        client_id: Arc<str>,
        tls_config: TlsConfig,
        socks5_proxy: Option<String>,
        sasl_config: Option<SaslConfig>,
        max_message_size: usize,
        backoff_config: Arc<BackoffConfig>,
        connect_options: ConnectOptions,
    ) -> Self {
        Self {
            bootstrap_brokers,
            client_id,
            topology: Default::default(),
            cached_arbitrary_broker: Mutex::new((None, BrokerCacheGeneration::START)),
            cached_metadata: Default::default(),
            backoff_config,
            tls_config,
            socks5_proxy,
            sasl_config,
            max_message_size,
            connect_options,
            pool: Default::default(),
            dedicated: Default::default(),
        }
    }

    /// Fetch and cache metadata
    pub async fn refresh_metadata(&self) -> Result<()> {
        self.request_metadata(&MetadataLookupMode::ArbitraryBroker, None)
            .await?;

        Ok(())
    }

    /// Requests metadata for the provided topics, updating the cached broker information
    ///
    /// Requests data for all topics if `topics` is `None`
    ///
    /// If `broker_override` is provided this will request metadata from that specific broker.
    ///
    /// Note: overriding the broker prevents automatic handling of connection-invalidating errors, which will instead be
    /// returned to the caller
    ///
    /// # Cache
    ///
    /// The caller can request a cached metadata entry by specifying `use_cache: true` in the call. If no cached entry
    /// is available the request will be dispatched to an arbitrary broker.
    ///
    /// Using a cached entry is only valid if:
    ///  * An arbitrary broker was to be queried
    ///  * The caller can tolerate, or validate, a potentially infinitely stale cached entry
    ///
    /// # Panics
    ///
    /// It is invalid to request metadata from a specific broker (by specifying `broker_override`), and request a cached
    /// entry - doing so will panic.
    pub async fn request_metadata(
        &self,
        metadata_mode: &MetadataLookupMode,
        topics: Option<Vec<String>>,
    ) -> Result<(MetadataResponse, Option<MetadataCacheGeneration>)> {
        self.request_metadata_inner(metadata_mode, topics, false)
            .await
    }

    // TentaFlow patch P7: the same request with `include_topic_authorized_operations`.
    pub(crate) async fn request_metadata_with_authorized_operations(
        &self,
        topics: Vec<String>,
    ) -> Result<MetadataResponse> {
        let (response, _gen) = self
            .request_metadata_inner(&MetadataLookupMode::ArbitraryBroker, Some(topics), true)
            .await?;
        Ok(response)
    }

    async fn request_metadata_inner(
        &self,
        metadata_mode: &MetadataLookupMode,
        topics: Option<Vec<String>>,
        include_topic_authorized_operations: bool,
    ) -> Result<(MetadataResponse, Option<MetadataCacheGeneration>)> {
        // Return a cached metadata response as an optimisation to prevent
        // multiple successive metadata queries for the same topic across
        // multiple PartitionClient instances.
        //
        // NOTE: no serialisation / locking is imposed over the cache during
        // this call  - multiple parallel calls to this function will still
        // perform multiple requests until the cache is populated. However, the
        // Client initialises this cache at construction time, so unless
        // invalidated, there will always be a cached entry available.
        if matches!(metadata_mode, MetadataLookupMode::CachedArbitrary) {
            if let Some((m, r#gen)) = self.cached_metadata.get(&topics) {
                return Ok((m, Some(r#gen)));
            }
        }

        let backoff = Backoff::new(&self.backoff_config);
        let request = build_metadata_request(topics, include_topic_authorized_operations);

        let response = metadata_request_with_retry(metadata_mode, &request, backoff, self).await?;

        // If the request was for a full, unfiltered set of topics, cache the
        // response for later calls to make use of.
        if request.topics.is_none() {
            self.cached_metadata.update(response.clone());
        }

        // Since the metadata request contains information about the cluster state, use it to update our view.
        self.topology.update(&response.brokers);

        Ok((response, None))
    }

    pub(crate) fn invalidate_metadata_cache(
        &self,
        reason: &'static str,
        r#gen: MetadataCacheGeneration,
    ) {
        self.cached_metadata.invalidate(reason, r#gen)
    }

    /// Returns the connection to the broker with the provided id
    ///
    /// TentaFlow patch P8: the connection is shared by all callers (the messenger multiplexes requests by correlation
    /// id) and replaced once it is poisoned or the broker address changed. Upstream opened a new connection, with a
    /// full SASL exchange, on every call.
    pub async fn connect(&self, broker_id: i32) -> Result<Option<BrokerConnection>> {
        match self.topology.get_broker(broker_id).await {
            Some(broker) => {
                let url = broker.to_string();
                let representation = BrokerRepresentation::Topology(broker);
                let connection = self
                    .pool
                    .get_or_connect(broker_id, &url, || {
                        representation.connect(
                            Arc::clone(&self.client_id),
                            self.tls_config.clone(),
                            self.socks5_proxy.clone(),
                            self.sasl_config.clone(),
                            self.max_message_size,
                            &self.connect_options,
                        )
                    })
                    .await?;
                Ok(Some(connection))
            }
            None => Ok(None),
        }
    }

    /// Opens a new connection to the broker with the provided id that nobody else uses.
    ///
    /// TentaFlow patch P8: for long-polling fetches. A broker handles the requests of one connection one after the
    /// other, so fetches that wait for data must not share a connection with each other or with produce requests.
    /// The cost is one SASL login per fetching partition and per reconnect, as upstream.
    pub async fn connect_dedicated(&self, broker_id: i32) -> Result<Option<BrokerConnection>> {
        match self.topology.get_broker(broker_id).await {
            Some(broker) => {
                let connection = BrokerRepresentation::Topology(broker)
                    .connect(
                        Arc::clone(&self.client_id),
                        self.tls_config.clone(),
                        self.socks5_proxy.clone(),
                        self.sasl_config.clone(),
                        self.max_message_size,
                        &self.connect_options,
                    )
                    .await?;
                self.dedicated.register(broker_id, &connection);
                Ok(Some(connection))
            }
            None => Ok(None),
        }
    }

    /// Fails every request in flight on the connections to the broker (pooled and dedicated) and removes the pooled
    /// one, so the next call connects again. For a caller that knows the broker hangs (for example a request timed
    /// out), because a connection without an error is otherwise kept for ever. Returns the number of connections
    /// poisoned.
    ///
    /// TentaFlow patch P8.
    pub fn invalidate_broker(&self, broker_id: i32, reason: &str) -> usize {
        self.pool.invalidate(broker_id, reason) + self.dedicated.poison_broker(broker_id, reason)
    }

    /// Fails the requests in flight on the connection that serves the metadata questions and forgets it, so the next
    /// metadata question connects again. [`BrokerConnector::invalidate_broker`] does not reach this connection (it
    /// is not tied to a broker id). Returns the number of connections poisoned (0 or 1).
    ///
    /// A connection that is being opened right now holds the cache lock (bounded by the connect timeout) and has
    /// nothing to drop yet.
    ///
    /// TentaFlow patch P10.
    pub fn drop_metadata_connection(&self, reason: &str) -> usize {
        let Ok(mut cached) = self.cached_arbitrary_broker.try_lock() else {
            return 0;
        };
        match cached.0.take() {
            Some(connection) => {
                connection.poison(reason);
                1
            }
            None => 0,
        }
    }

    /// The brokers the metadata named so far, by broker id.
    ///
    /// TentaFlow patch P9.
    pub fn known_brokers(&self) -> Vec<Broker> {
        let mut brokers = self.topology.get_brokers();
        brokers.sort_by_key(|broker| broker.id);
        brokers
    }

    /// Either the topology or the bootstrap brokers to be used as a connection
    fn brokers(&self) -> Vec<BrokerRepresentation> {
        if self.topology.is_empty() {
            self.bootstrap_brokers
                .iter()
                .cloned()
                .map(BrokerRepresentation::Bootstrap)
                .collect()
        } else {
            self.topology
                .get_brokers()
                .iter()
                .cloned()
                .map(BrokerRepresentation::Topology)
                .collect()
        }
    }
}

impl std::fmt::Debug for BrokerConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrokerConnector")
            .field("bootstrap_brokers", &self.bootstrap_brokers)
            .field("topology", &self.topology)
            .field("cached_arbitrary_broker", &self.cached_arbitrary_broker)
            .field("backoff_config", &self.backoff_config)
            .field("tls_config", &"...")
            .field("max_message_size", &self.max_message_size)
            .finish()
    }
}

trait RequestHandler {
    fn metadata_request(
        &self,
        request_params: &MetadataRequest,
    ) -> impl Future<Output = Result<MetadataResponse, RequestError>> + Send;

    /// TentaFlow patch P8: `true` once the connection failed and can only return errors.
    fn is_poisoned(&self) -> bool;

    /// TentaFlow patch P8: fail the requests in flight and every later one.
    fn poison(&self, reason: &str);
}

impl RequestHandler for MessengerTransport {
    async fn metadata_request(
        &self,
        request_params: &MetadataRequest,
    ) -> Result<MetadataResponse, RequestError> {
        self.request(request_params).await
    }

    fn is_poisoned(&self) -> bool {
        Messenger::is_poisoned(self)
    }

    fn poison(&self, reason: &str) {
        Messenger::poison(self, reason)
    }
}

// TentaFlow patch P3: never let a metadata question create a topic (the wire default of `None` is `true`).
fn build_metadata_request(
    topics: Option<Vec<String>>,
    include_topic_authorized_operations: bool,
) -> MetadataRequest {
    MetadataRequest {
        topics: topics.map(|t| {
            t.into_iter()
                .map(|x| MetadataRequestTopic { name: String_(x) })
                .collect()
        }),
        allow_auto_topic_creation: Some(Boolean(false)),
        include_cluster_authorized_operations: None,
        include_topic_authorized_operations: include_topic_authorized_operations
            .then_some(Boolean(true)),
    }
}

/// TentaFlow patch P8: at most one live connection per broker id.
///
/// The slot of a broker is locked while it connects, so concurrent callers share one connection attempt.
struct ConnectionPool<R> {
    slots: parking_lot::Mutex<HashMap<i32, Arc<Mutex<Option<PooledConnection<R>>>>>>,
}

struct PooledConnection<R> {
    url: String,
    connection: Arc<R>,
}

impl<R> Default for ConnectionPool<R> {
    fn default() -> Self {
        Self {
            slots: Default::default(),
        }
    }
}

impl<R> ConnectionPool<R>
where
    R: RequestHandler,
{
    async fn get_or_connect<F, Fut>(&self, broker_id: i32, url: &str, connect: F) -> Result<Arc<R>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Arc<R>>>,
    {
        let slot = Arc::clone(self.slots.lock().entry(broker_id).or_default());
        let mut slot = slot.lock().await;

        if let Some(pooled) = slot.as_ref() {
            if pooled.url == url && !pooled.connection.is_poisoned() {
                return Ok(Arc::clone(&pooled.connection));
            }
            debug!(broker = broker_id, "Dropping pooled broker connection");
        }
        *slot = None;

        let connection = connect().await?;
        *slot = Some(PooledConnection {
            url: url.to_owned(),
            connection: Arc::clone(&connection),
        });
        Ok(connection)
    }

    /// Poisons and removes the pooled connection of the broker, returns how many that was (0 or 1).
    ///
    /// A slot that is locked is connecting right now (bounded by the connect timeout) and has nothing to drop yet.
    fn invalidate(&self, broker_id: i32, reason: &str) -> usize {
        let Some(slot) = self.slots.lock().get(&broker_id).cloned() else {
            return 0;
        };
        let Ok(mut slot) = slot.try_lock() else {
            return 0;
        };
        match slot.take() {
            Some(pooled) => {
                pooled.connection.poison(reason);
                1
            }
            None => 0,
        }
    }
}

/// TentaFlow patch P8: the live dedicated connections by broker id, held weakly (the partition clients own them).
struct DedicatedConnections<R> {
    connections: parking_lot::Mutex<Vec<(i32, Weak<R>)>>,
}

impl<R> Default for DedicatedConnections<R> {
    fn default() -> Self {
        Self {
            connections: Default::default(),
        }
    }
}

impl<R> DedicatedConnections<R>
where
    R: RequestHandler,
{
    fn register(&self, broker_id: i32, connection: &Arc<R>) {
        let mut connections = self.connections.lock();
        connections.retain(|(_, weak)| weak.strong_count() > 0);
        connections.push((broker_id, Arc::downgrade(connection)));
    }

    fn poison_broker(&self, broker_id: i32, reason: &str) -> usize {
        let mut poisoned = 0;
        for (id, weak) in self.connections.lock().iter() {
            if *id != broker_id {
                continue;
            }
            if let Some(connection) = weak.upgrade() {
                connection.poison(reason);
                poisoned += 1;
            }
        }
        poisoned
    }
}

/// Cache generation for [`BrokerCache`].
///
/// This is used to avoid double-invalidating a cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrokerCacheGeneration(usize);

impl BrokerCacheGeneration {
    /// First generation.
    pub const START: Self = Self(0);

    /// Bump generation.
    pub fn bump(&mut self) -> Self {
        self.0 += 1;
        *self
    }

    /// Gen numeric value of this generation.
    ///
    /// This is mostly useful for logging.
    pub fn get(&self) -> usize {
        self.0
    }
}

pub trait BrokerCache: Send + Sync {
    type R: Send + Sync;
    type E: std::error::Error + Send + Sync;

    fn get(
        &self,
    ) -> impl Future<Output = Result<(Arc<Self::R>, BrokerCacheGeneration), Self::E>> + Send;

    fn invalidate(
        &self,
        reason: &'static str,
        r#gen: BrokerCacheGeneration,
    ) -> impl Future<Output = ()> + Send;
}

/// BrokerConnector caches an arbitrary broker that can successfully connect.
impl BrokerCache for &BrokerConnector {
    type R = MessengerTransport;
    type E = Error;

    async fn get(&self) -> Result<(Arc<Self::R>, BrokerCacheGeneration), Self::E> {
        let mut current_broker = self.cached_arbitrary_broker.lock().await;
        if let Some(broker) = &current_broker.0 {
            return Ok((Arc::clone(broker), current_broker.1));
        }

        let connection = connect_to_a_broker_with_retry(
            self.brokers(),
            Arc::clone(&self.client_id),
            &self.backoff_config,
            self.tls_config.clone(),
            self.socks5_proxy.clone(),
            self.sasl_config.clone(),
            self.max_message_size,
            &self.connect_options,
        )
        .await?;

        current_broker.0 = Some(Arc::clone(&connection));
        current_broker.1.bump();

        Ok((connection, current_broker.1))
    }

    async fn invalidate(&self, reason: &'static str, r#gen: BrokerCacheGeneration) {
        let mut guard = self.cached_arbitrary_broker.lock().await;

        if guard.1 != r#gen {
            // stale request
            debug!(
                reason,
                current_gen = guard.1.0,
                request_gen = r#gen.0,
                "stale invalidation request for arbitrary broker cache",
            );
            return;
        }

        info!(reason, "Invalidating cached arbitrary broker",);
        guard.0.take();
    }
}

/// TentaFlow patch P10: the broker refused the credentials (as opposed to a mechanism or a transport problem).
fn is_sasl_authentication_failure(error: &Error) -> bool {
    matches!(
        error,
        Error::SaslFailed(crate::messenger::SaslError::ApiError(
            crate::protocol::error::Error::SaslAuthenticationFailed
        ))
    )
}

async fn connect_to_a_broker_with_retry<B>(
    mut brokers: Vec<B>,
    client_id: Arc<str>,
    backoff_config: &BackoffConfig,
    tls_config: TlsConfig,
    socks5_proxy: Option<String>,
    sasl_config: Option<SaslConfig>,
    max_message_size: usize,
    connect_options: &ConnectOptions,
) -> Result<Arc<B::R>>
where
    B: ConnectionHandler + Send + Sync,
{
    // Randomise search order to encourage different clients to choose different brokers
    brokers.shuffle(&mut thread_rng());

    let mut backoff = Backoff::new(backoff_config);
    backoff
        .retry_with_backoff("broker_connect", || async {
            let mut errors = Vec::<Box<dyn std::error::Error + Send + Sync>>::new();
            for broker in &brokers {
                let conn = broker
                    .connect(
                        Arc::clone(&client_id),
                        tls_config.clone(),
                        socks5_proxy.clone(),
                        sasl_config.clone(),
                        max_message_size,
                        connect_options,
                    )
                    .await;

                let connection = match conn {
                    Ok(transport) => transport,
                    Err(e) => {
                        warn!(%e, "Failed to connect to broker");
                        // TentaFlow patch P10: every further broker would get the same refused password, and a
                        // lockout policy counts each one.
                        let refused = is_sasl_authentication_failure(&e);
                        errors.push(Box::new(e));
                        if refused {
                            break;
                        }
                        continue;
                    }
                };

                return ControlFlow::Break(connection);
            }
            let err = Box::<dyn std::error::Error + Send + Sync>::from(MultiError(errors));
            let err: Arc<dyn std::error::Error + Send + Sync> = err.into();
            ControlFlow::Continue(ErrorOrThrottle::Error(err))
        })
        .await
        .map_err(Error::RetryFailed)
}

async fn metadata_request_with_retry<A>(
    metadata_mode: &MetadataLookupMode<Arc<A::R>>,
    request_params: &MetadataRequest,
    mut backoff: Backoff,
    arbitrary_broker_cache: A,
) -> Result<MetadataResponse>
where
    A: BrokerCache,
    A::R: RequestHandler,
    Error: From<A::E>,
{
    backoff
        .retry_with_backoff("metadata", || async {
            // Retrieve the broker within the loop, in case it is invalidated
            let (broker, cache_gen) = match metadata_mode {
                MetadataLookupMode::SpecificBroker(b) => (Arc::clone(b), None),
                MetadataLookupMode::ArbitraryBroker | MetadataLookupMode::CachedArbitrary => {
                    match arbitrary_broker_cache.get().await {
                        Ok((broker, cache_gen)) => (broker, Some(cache_gen)),
                        Err(e) => return ControlFlow::Break(Err(e.into())),
                    }
                }
            };

            match broker.metadata_request(request_params).await {
                Ok(response) => {
                    if let Err(e) = maybe_throttle(response.throttle_time_ms) {
                        return ControlFlow::Continue(e);
                    }

                    ControlFlow::Break(Ok(response))
                }
                Err(e @ RequestError::Poisoned(_) | e @ RequestError::IO(_))
                    if !matches!(metadata_mode, MetadataLookupMode::SpecificBroker(_)) =>
                {
                    if let Some(r#gen) = cache_gen {
                        arbitrary_broker_cache
                            .invalidate(
                                "metadata request: arbitrary/cached broker is connection is broken",
                                r#gen,
                            )
                            .await;
                    }
                    ControlFlow::Continue(ErrorOrThrottle::Error(e))
                }
                Err(error) => {
                    error!(
                        e=%error,
                        "metadata request encountered fatal error",
                    );
                    ControlFlow::Break(Err(error.into()))
                }
            }
        })
        .await
        .map_err(Error::RetryFailed)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_info::DEFAULT_CLIENT_ID, protocol::api_key::ApiKey};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FakeBroker(Box<dyn Fn() -> Result<MetadataResponse, RequestError> + Send + Sync>);

    impl FakeBroker {
        fn success() -> Self {
            Self(Box::new(|| Ok(arbitrary_metadata_response())))
        }

        fn fatal_error() -> Self {
            Self(Box::new(|| Err(arbitrary_fatal_error())))
        }

        fn recoverable() -> Self {
            Self(Box::new(|| Err(arbitrary_recoverable_error())))
        }
    }

    impl RequestHandler for FakeBroker {
        async fn metadata_request(
            &self,
            _request_params: &MetadataRequest,
        ) -> Result<MetadataResponse, RequestError> {
            self.0()
        }

        fn is_poisoned(&self) -> bool {
            false
        }

        fn poison(&self, _reason: &str) {}
    }

    struct FakeBrokerCache {
        get: Box<dyn Fn() -> Result<Arc<FakeBroker>> + Send + Sync>,
        invalidate: Box<dyn Fn() + Send + Sync>,
    }

    impl BrokerCache for FakeBrokerCache {
        type R = FakeBroker;
        type E = Error;

        async fn get(&self) -> Result<(Arc<Self::R>, BrokerCacheGeneration)> {
            (self.get)().map(|b| (b, BrokerCacheGeneration::START))
        }

        async fn invalidate(&self, _reason: &'static str, _gen: BrokerCacheGeneration) {
            (self.invalidate)()
        }
    }

    #[tokio::test]
    async fn happy_cached_broker() {
        let metadata_request = arbitrary_metadata_request();
        let success_response = arbitrary_metadata_response();

        let broker_cache = FakeBrokerCache {
            get: Box::new(|| Ok(Arc::new(FakeBroker::success()))),
            invalidate: Box::new(|| {}),
        };

        let result = metadata_request_with_retry(
            &MetadataLookupMode::ArbitraryBroker,
            &metadata_request,
            Backoff::new(&Default::default()),
            broker_cache,
        )
        .await
        .unwrap();

        assert_eq!(success_response, result)
    }

    #[tokio::test]
    async fn fatal_error_cached_broker() {
        let metadata_request = arbitrary_metadata_request();

        let broker_cache = FakeBrokerCache {
            get: Box::new(|| Ok(Arc::new(FakeBroker::fatal_error()))),
            invalidate: Box::new(|| {}),
        };

        let result = metadata_request_with_retry(
            &MetadataLookupMode::ArbitraryBroker,
            &metadata_request,
            Backoff::new(&Default::default()),
            broker_cache,
        )
        .await
        .unwrap_err();

        assert!(matches!(
            result,
            Error::Metadata(RequestError::NoVersionMatch { .. })
        ));
    }

    #[tokio::test]
    async fn sad_cached_broker() {
        // Start with always returning a broker that fails.
        let succeed = Arc::new(AtomicBool::new(false));

        let metadata_request = arbitrary_metadata_request();
        let success_response = arbitrary_metadata_response();

        let broker_cache = FakeBrokerCache {
            get: Box::new({
                let succeed = Arc::clone(&succeed);
                move || {
                    Ok(Arc::new(if succeed.load(Ordering::SeqCst) {
                        FakeBroker::success()
                    } else {
                        FakeBroker::recoverable()
                    }))
                }
            }),
            // If invalidate is called, switch to returning a broker that always succeeds.
            invalidate: Box::new({
                let succeed = Arc::clone(&succeed);
                move || succeed.store(true, Ordering::SeqCst)
            }),
        };

        let result = metadata_request_with_retry(
            &MetadataLookupMode::ArbitraryBroker,
            &metadata_request,
            Backoff::new(&Default::default()),
            broker_cache,
        )
        .await
        .unwrap();

        assert_eq!(success_response, result)
    }

    #[tokio::test]
    async fn happy_broker_override() {
        let broker_override = Arc::new(FakeBroker::success());
        let metadata_request = arbitrary_metadata_request();
        let success_response = arbitrary_metadata_response();

        let broker_cache = FakeBrokerCache {
            get: Box::new(|| unreachable!()),
            invalidate: Box::new(|| unreachable!()),
        };

        let result = metadata_request_with_retry(
            &MetadataLookupMode::SpecificBroker(broker_override),
            &metadata_request,
            Backoff::new(&Default::default()),
            broker_cache,
        )
        .await
        .unwrap();

        assert_eq!(success_response, result)
    }

    #[tokio::test]
    async fn sad_broker_override() {
        let broker_override = Arc::new(FakeBroker::recoverable());
        let metadata_request = arbitrary_metadata_request();

        let broker_cache = FakeBrokerCache {
            get: Box::new(|| unreachable!()),
            invalidate: Box::new(|| unreachable!()),
        };

        let result = metadata_request_with_retry(
            &MetadataLookupMode::SpecificBroker(broker_override),
            &metadata_request,
            Backoff::new(&Default::default()),
            broker_cache,
        )
        .await
        .unwrap_err();

        assert!(matches!(result, Error::Metadata(RequestError::IO { .. })));
    }

    fn arbitrary_metadata_request() -> MetadataRequest {
        MetadataRequest {
            topics: Default::default(),
            allow_auto_topic_creation: Default::default(),
            include_cluster_authorized_operations: Default::default(),
            include_topic_authorized_operations: Default::default(),
        }
    }

    fn arbitrary_metadata_response() -> MetadataResponse {
        MetadataResponse {
            throttle_time_ms: Default::default(),
            brokers: Default::default(),
            cluster_id: Default::default(),
            controller_id: Default::default(),
            topics: Default::default(),
            cluster_authorized_operations: Default::default(),
        }
    }

    fn arbitrary_fatal_error() -> RequestError {
        RequestError::NoVersionMatch {
            api_key: ApiKey::Metadata,
        }
    }

    fn arbitrary_recoverable_error() -> RequestError {
        RequestError::IO(std::io::Error::from(std::io::ErrorKind::UnexpectedEof))
    }

    struct FakeBrokerRepresentation {
        conn: Box<dyn Fn() -> Result<Arc<FakeConn>> + Send + Sync>,
    }

    #[derive(Debug, Default)]
    struct FakeConn {
        poisoned: AtomicBool,
    }

    impl RequestHandler for FakeConn {
        async fn metadata_request(
            &self,
            _request_params: &MetadataRequest,
        ) -> Result<MetadataResponse, RequestError> {
            unreachable!();
        }

        fn is_poisoned(&self) -> bool {
            self.poisoned.load(Ordering::SeqCst)
        }

        fn poison(&self, _reason: &str) {
            self.poisoned.store(true, Ordering::SeqCst);
        }
    }

    impl ConnectionHandler for FakeBrokerRepresentation {
        type R = FakeConn;

        async fn connect(
            &self,
            _client_id: Arc<str>,
            _tls_config: TlsConfig,
            _socks5_proxy: Option<String>,
            _sasl_config: Option<SaslConfig>,
            _max_message_size: usize,
            _options: &ConnectOptions,
        ) -> Result<Arc<Self::R>> {
            (self.conn)()
        }
    }

    #[tokio::test]
    async fn connect_picks_successful_broker() {
        let brokers = vec![
            // One broker where `connection` always succceeds
            FakeBrokerRepresentation {
                conn: Box::new(|| Ok(Arc::new(FakeConn::default()))),
            },
            // One broker where `connection` always fails (recoverable/fatal doesn't matter)
            FakeBrokerRepresentation {
                conn: Box::new(|| Err(Error::Metadata(arbitrary_recoverable_error()))),
            },
        ];

        // No matter what order the brokers are tried in, this call should find the broker that
        // connects successfully.
        let conn = connect_to_a_broker_with_retry(
            brokers,
            Arc::from(DEFAULT_CLIENT_ID),
            &Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            &Default::default(),
        )
        .await
        .unwrap();

        assert!(!conn.is_poisoned());
    }

    // TentaFlow patch P10 tests.

    fn refused_password() -> Error {
        Error::SaslFailed(crate::messenger::SaslError::ApiError(
            crate::protocol::error::Error::SaslAuthenticationFailed,
        ))
    }

    fn counting_broker(calls: &Arc<AtomicUsize>, error: fn() -> Error) -> FakeBrokerRepresentation {
        let calls = Arc::clone(calls);
        FakeBrokerRepresentation {
            conn: Box::new(move || {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(error())
            }),
        }
    }

    async fn connect_round(brokers: Vec<FakeBrokerRepresentation>) -> Result<Arc<FakeConn>> {
        let single_attempt = BackoffConfig {
            deadline: Some(Duration::ZERO),
            ..Default::default()
        };
        connect_to_a_broker_with_retry(
            brokers,
            Arc::from(DEFAULT_CLIENT_ID),
            &single_attempt,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            &Default::default(),
        )
        .await
    }

    #[tokio::test]
    async fn a_refused_password_ends_the_round_after_one_broker() {
        let calls = Arc::new(AtomicUsize::new(0));
        let brokers = (0..3)
            .map(|_| counting_broker(&calls, refused_password))
            .collect();

        let error = connect_round(brokers).await.unwrap_err();

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(matches!(error, Error::RetryFailed(_)));
    }

    #[tokio::test]
    async fn other_failures_still_try_every_broker() {
        let calls = Arc::new(AtomicUsize::new(0));
        let brokers = (0..3)
            .map(|_| counting_broker(&calls, || Error::Metadata(arbitrary_recoverable_error())))
            .collect();

        connect_round(brokers).await.unwrap_err();

        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn only_a_refused_password_is_an_authentication_failure() {
        assert!(is_sasl_authentication_failure(&refused_password()));
        assert!(!is_sasl_authentication_failure(&Error::SaslFailed(
            crate::messenger::SaslError::UnsupportedSaslMechanism
        )));
        assert!(!is_sasl_authentication_failure(&Error::Metadata(
            arbitrary_recoverable_error()
        )));
    }

    #[test]
    fn dropping_the_metadata_connection_of_a_connector_without_one_drops_nothing() {
        let connector = BrokerConnector::new(
            vec![],
            Arc::from(DEFAULT_CLIENT_ID),
            Default::default(),
            None,
            None,
            1024,
            Default::default(),
            Default::default(),
        );

        assert_eq!(connector.drop_metadata_connection("hung"), 0);
    }

    // TentaFlow patch P3 tests.

    #[test]
    fn metadata_requests_never_allow_topic_auto_creation() {
        for topics in [None, Some(vec!["orders".to_owned()])] {
            let request = build_metadata_request(topics, false);
            assert_eq!(request.allow_auto_topic_creation, Some(Boolean(false)));
        }
    }

    #[test]
    fn metadata_v4_wire_carries_allow_auto_topic_creation_false() {
        use crate::protocol::{
            api_version::ApiVersion, messages::WriteVersionedType, primitives::Int16,
        };

        let request = build_metadata_request(Some(vec!["orders".to_owned()]), false);
        let mut wire = vec![];
        request
            .write_versioned(&mut wire, ApiVersion(Int16(4)))
            .unwrap();

        // array length (4) + name length (2) + "orders" (6), then the flag
        assert_eq!(wire.len(), 4 + 2 + 6 + 1);
        assert_eq!(*wire.last().unwrap(), 0, "auto creation flag must be false");

        // the upstream behaviour for `None` was `true` on the wire
        let upstream = MetadataRequest {
            allow_auto_topic_creation: None,
            ..build_metadata_request(Some(vec!["orders".to_owned()]), false)
        };
        let mut wire = vec![];
        upstream
            .write_versioned(&mut wire, ApiVersion(Int16(4)))
            .unwrap();
        assert_eq!(*wire.last().unwrap(), 1);
    }

    // TentaFlow patch P8 tests.

    struct CountingConnect {
        connects: std::sync::atomic::AtomicUsize,
    }

    impl CountingConnect {
        fn new() -> Self {
            Self {
                connects: Default::default(),
            }
        }

        async fn connect(&self) -> Result<Arc<FakeConn>> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            // yield so that concurrent callers really overlap
            tokio::task::yield_now().await;
            Ok(Arc::new(FakeConn::default()))
        }

        fn count(&self) -> usize {
            self.connects.load(Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn pool_shares_one_connection_per_broker() {
        let pool = ConnectionPool::<FakeConn>::default();
        let counter = CountingConnect::new();

        let a = pool
            .get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();
        let b = pool
            .get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();
        let other = pool
            .get_or_connect(2, "b2:9092", || counter.connect())
            .await
            .unwrap();

        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &other));
        assert_eq!(counter.count(), 2);
    }

    #[tokio::test]
    async fn pool_connects_once_for_concurrent_callers() {
        let pool = ConnectionPool::<FakeConn>::default();
        let counter = CountingConnect::new();

        let connections = futures::future::join_all(
            (0..16).map(|_| pool.get_or_connect(7, "b7:9092", || counter.connect())),
        )
        .await;

        assert_eq!(counter.count(), 1);
        let first = connections[0].as_ref().unwrap();
        assert!(
            connections
                .iter()
                .all(|c| Arc::ptr_eq(c.as_ref().unwrap(), first))
        );
    }

    #[tokio::test]
    async fn pool_replaces_a_poisoned_connection() {
        let pool = ConnectionPool::<FakeConn>::default();
        let counter = CountingConnect::new();

        let first = pool
            .get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();
        first.poisoned.store(true, Ordering::SeqCst);
        let second = pool
            .get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(counter.count(), 2);
    }

    #[tokio::test]
    async fn pool_replaces_the_connection_when_the_broker_moved() {
        let pool = ConnectionPool::<FakeConn>::default();
        let counter = CountingConnect::new();

        pool.get_or_connect(1, "old:9092", || counter.connect())
            .await
            .unwrap();
        pool.get_or_connect(1, "new:9092", || counter.connect())
            .await
            .unwrap();

        assert_eq!(counter.count(), 2);
    }

    #[tokio::test]
    async fn pool_does_not_keep_a_failed_connect() {
        let pool = ConnectionPool::<FakeConn>::default();
        let counter = CountingConnect::new();

        let err = pool
            .get_or_connect(1, "b1:9092", || async {
                Err(Error::Metadata(arbitrary_recoverable_error()))
            })
            .await;
        assert!(err.is_err());

        pool.get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();
        assert_eq!(counter.count(), 1);
    }

    #[tokio::test]
    async fn invalidate_poisons_and_removes_the_pooled_connection() {
        let pool = ConnectionPool::<FakeConn>::default();
        let counter = CountingConnect::new();

        let first = pool
            .get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();
        let other = pool
            .get_or_connect(2, "b2:9092", || counter.connect())
            .await
            .unwrap();

        assert_eq!(pool.invalidate(1, "hung"), 1);
        assert!(first.is_poisoned(), "requests in flight must fail at once");
        assert!(!other.is_poisoned(), "other brokers are untouched");
        assert_eq!(pool.invalidate(1, "hung"), 0);
        assert_eq!(pool.invalidate(9, "unknown"), 0);

        let second = pool
            .get_or_connect(1, "b1:9092", || counter.connect())
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
    }

    #[tokio::test]
    async fn invalidate_poisons_the_dedicated_connections_of_the_broker_only() {
        let dedicated = DedicatedConnections::<FakeConn>::default();
        let (a, b, c) = (
            Arc::new(FakeConn::default()),
            Arc::new(FakeConn::default()),
            Arc::new(FakeConn::default()),
        );
        dedicated.register(1, &a);
        dedicated.register(1, &b);
        dedicated.register(2, &c);

        assert_eq!(dedicated.poison_broker(1, "hung"), 2);

        assert!(a.is_poisoned() && b.is_poisoned());
        assert!(!c.is_poisoned());

        // a dropped connection is not counted
        drop(a);
        assert_eq!(dedicated.poison_broker(1, "again"), 1);
    }

    // TentaFlow patch P9 tests.

    #[test]
    fn multi_error_exposes_the_errors_of_the_round() {
        let multi = MultiError(vec![
            Box::new(std::io::Error::other("first")),
            Box::new(std::io::Error::other("second")),
        ]);

        let texts: Vec<String> = multi.errors().iter().map(|e| e.to_string()).collect();

        assert_eq!(texts, ["first", "second"]);
    }

    #[test]
    fn known_brokers_are_sorted_by_id() {
        let connector = BrokerConnector::new(
            vec![],
            Arc::from(DEFAULT_CLIENT_ID),
            Default::default(),
            None,
            None,
            1024,
            Default::default(),
            Default::default(),
        );
        let broker = |id: i32, host: &str| crate::protocol::messages::MetadataResponseBroker {
            node_id: crate::protocol::primitives::Int32(id),
            host: String_(host.to_owned()),
            port: crate::protocol::primitives::Int32(9092),
            rack: None,
        };
        assert!(connector.known_brokers().is_empty());

        connector
            .topology
            .update(&[broker(3, "c"), broker(1, "a"), broker(2, "b")]);

        let known: Vec<(i32, String, i32)> = connector
            .known_brokers()
            .into_iter()
            .map(|b| (b.id, b.host, b.port))
            .collect();
        assert_eq!(
            known,
            [
                (1, "a".to_string(), 9092),
                (2, "b".to_string(), 9092),
                (3, "c".to_string(), 9092)
            ]
        );
    }

    // TentaFlow patch P1 tests: the limit covers everything after the TCP connect.

    /// A server that accepts connections and never says a word.
    async fn silent_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut held = vec![];
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        (addr, task)
    }

    fn options_to(addr: std::net::SocketAddr, limit: Duration) -> ConnectOptions {
        ConnectOptions {
            connector: Some(Arc::new(move |_: &str| {
                Box::pin(async move { tokio::net::TcpStream::connect(addr).await })
            })),
            connect_timeout: Some(limit),
            ..Default::default()
        }
    }

    async fn connect_to_silent_server(
        tls_config: TlsConfig,
        sasl_config: Option<SaslConfig>,
    ) -> (Error, Duration) {
        let (addr, server) = silent_server().await;
        let options = options_to(addr, Duration::from_millis(300));

        let started = std::time::Instant::now();
        let err = BrokerRepresentation::Bootstrap("silent.test:9093".to_owned())
            .connect(
                Arc::from(DEFAULT_CLIENT_ID),
                tls_config,
                None,
                sasl_config,
                1024 * 1024,
                &options,
            )
            .await
            .map(|_| ())
            .unwrap_err();
        server.abort();
        (err, started.elapsed())
    }

    #[tokio::test]
    async fn connect_timeout_covers_api_versions_of_a_silent_plaintext_server() {
        let (err, elapsed) = connect_to_silent_server(Default::default(), None).await;

        assert!(matches!(err, Error::ConnectTimeout { .. }), "{err:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }

    #[cfg(feature = "transport-tls")]
    #[tokio::test]
    async fn connect_timeout_covers_the_tls_handshake_of_a_silent_server() {
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();

        let (err, elapsed) = connect_to_silent_server(Some(Arc::new(tls)), None).await;

        assert!(
            matches!(&err, Error::ConnectTimeout { broker, .. } if broker == "silent.test:9093"),
            "{err:?}"
        );
        assert!(elapsed >= Duration::from_millis(250), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }
}
