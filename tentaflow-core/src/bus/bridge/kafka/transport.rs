// =============================================================================
// File: bus/bridge/kafka/transport.rs - where rskafka meets the rest of the bridge
// =============================================================================
// PLAN-M5-MOSTKI sections 18.1 and 18.7. Three things live here, all of them
// the seam to the vendored rskafka (vendor/crates/rskafka/PATCHES.md):
//
// - the connector that opens every broker connection, the bootstrap ones and
//   the ones the cluster metadata announces, through `addr_guard` (patch P1);
// - the wiring of a `ClientBuilder` from the settings of a bridge (TLS, the
//   server name only when one is configured (P2), SASL, the connect limit);
// - `failure_of`, which turns what rskafka reports into a `Failure` by
//   descending through its nested retry errors to the cause.
//
// What a broker or the system said is never kept: a `Failure` is a kind.
// =============================================================================

use std::error::Error as _;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use rskafka::client::error::{Error as ClientError, ProtocolError, RequestError};
use rskafka::client::{BrokerInfo, ClientBuilder, Connector, Credentials, SaslConfig};
use rskafka::{BackoffConfig, BackoffError, ConnectionError, MultiError, SaslError};
use tentaflow_protocol::environment::NodeEnvironment;
use tokio::net::TcpStream;

use super::super::addr_guard::{self, AddrError};
use super::super::driver::{DriverError, DriverSpec};
use super::super::net::{self, NetFault};
use super::errors::Failure;
use super::settings::{KafkaSettings, Sasl};

// ---------------------------------------------------------------------------
// The connector
// ---------------------------------------------------------------------------

/// The reason an `io::Error` of the connector carries when the address rules
/// refused the broker (or its name did not resolve). `failure_of` finds it
/// again at the end of rskafka's error chain.
#[derive(Debug)]
struct AddressRefusal(AddrError);

impl std::fmt::Display for AddressRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a broker address was refused by the address rules")
    }
}

impl std::error::Error for AddressRefusal {}

/// `host:port` of a broker as rskafka hands it over: `[v6]:port` for an IPv6
/// literal, `host:port` otherwise.
fn split_broker(broker: &str) -> Option<(&str, u16)> {
    if let Some(rest) = broker.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        return Some((host, tail.strip_prefix(':')?.parse().ok()?));
    }
    let (host, port) = broker.rsplit_once(':')?;
    Some((host, port.parse().ok()?))
}

/// The longest `host:port` a broker is named by in a message: a host name of
/// 253 bytes, the colon, five digits of port and the brackets of an IPv6
/// literal.
const MAX_BROKER_LABEL: usize = 262;

/// How a broker of the cluster metadata is named in a status or a test step.
/// The address is text the broker sent: it is echoed only when it is a
/// `host:port` of printable characters and of a plausible length, else the
/// broker is named by its id.
pub fn broker_label(broker: &BrokerInfo) -> String {
    let address = broker.address();
    let plausible = address.len() <= MAX_BROKER_LABEL
        && !address.chars().any(char::is_control)
        && split_broker(&address).is_some();
    if plausible {
        address
    } else {
        format!("id:{}", broker.id)
    }
}

/// `host:port` for a bootstrap host (brackets around an IPv6 literal).
fn broker_address(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

async fn connect_guarded(broker: &str, env: NodeEnvironment) -> io::Result<TcpStream> {
    // An address the metadata announced that is no `host:port` (a port above
    // 65535, no port) is a name that does not resolve, not a protocol or TLS
    // mistake.
    let (host, port) = split_broker(broker).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            AddressRefusal(AddrError::Unresolved),
        )
    })?;
    // Resolved here, at the moment of the connect, and the stream goes to what
    // was checked: no second lookup that could answer differently.
    let addrs = addr_guard::resolve_checked(host, port, env)
        .await
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, AddressRefusal(e)))?;
    let mut last = io::Error::other("no address to connect to");
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The connector rskafka opens every broker connection with: the bootstrap
/// hosts and the brokers of the cluster metadata alike go through
/// `addr_guard::resolve_checked` under `env` (K-D8).
pub fn guarded_connector(env: NodeEnvironment) -> Connector {
    Arc::new(move |broker: &str| {
        let broker = broker.to_string();
        Box::pin(async move { connect_guarded(&broker, env).await })
    })
}

// ---------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------

/// One pass and no more: a refused login or an unreachable broker is reported
/// at once and retried by the pump with its own backoff and its own count of
/// refusals (three refusals pause the bridge). With rskafka's own retry a
/// wrong password would be sent again and again inside one connect. Within
/// the one pass the vendored round stops at the first refused login (patch
/// P10), so the password goes to one broker, not to every bootstrap host.
fn single_attempt() -> BackoffConfig {
    BackoffConfig {
        deadline: Some(Duration::ZERO),
        ..BackoffConfig::default()
    }
}

fn credentials(spec: &DriverSpec, username: &str) -> Result<Credentials, DriverError> {
    let password = spec.secrets.get("password").ok_or_else(|| {
        DriverError::config("config_invalid", "this login mechanism needs a password")
    })?;
    Ok(Credentials::new(
        username.to_string(),
        password.expose().to_string(),
    ))
}

/// The builder of the client of a bridge. A missing password is a refusal of
/// the configuration, not of the broker.
pub fn client_builder(
    spec: &DriverSpec,
    settings: &KafkaSettings,
) -> Result<ClientBuilder, DriverError> {
    let brokers = settings
        .hosts
        .iter()
        .map(|(host, port)| broker_address(host, *port))
        .collect();
    let mut builder = ClientBuilder::new(brokers)
        .client_id(settings.client_id_or_default(&spec.instance_id, &spec.bridge_id))
        .connector(guarded_connector(spec.env))
        .connect_timeout(settings.connect_timeout)
        .backoff_config(single_attempt());
    if let Some(built) = &spec.tls {
        builder = builder.tls_config(built.config.clone());
        // Only a configured name replaces the name of the broker, and then it
        // is the name of every broker (P2).
        if let Some(name) = &built.server_name {
            builder = builder.tls_server_name(name.clone());
        }
    }
    builder = match &settings.auth {
        Sasl::None => builder,
        Sasl::Plain { username } => {
            builder.sasl_config(SaslConfig::Plain(credentials(spec, username)?))
        }
        Sasl::ScramSha256 { username } => {
            builder.sasl_config(SaslConfig::ScramSha256(credentials(spec, username)?))
        }
        Sasl::ScramSha512 { username } => {
            builder.sasl_config(SaslConfig::ScramSha512(credentials(spec, username)?))
        }
    };
    Ok(builder)
}

// ---------------------------------------------------------------------------
// Failures
// ---------------------------------------------------------------------------

/// What an error of a call of the client comes down to.
pub fn failure_of(error: &ClientError) -> Failure {
    match error {
        ClientError::Connection(e) => connection_failure(e),
        ClientError::Request(e) => request_failure(e),
        // The metadata names a leader that the list of brokers no longer has:
        // a broker that is gone before the cluster gave its partitions to
        // another one. The cluster is mid-election, not speaking another
        // protocol, and the next lookup finds the new leader.
        ClientError::InvalidResponse(text) if names_a_leader_that_is_gone(text) => {
            Failure::LeaderNotAvailable
        }
        ClientError::InvalidResponse(_) => Failure::Protocol,
        ClientError::ServerError { protocol_error, .. } => server_failure(*protocol_error),
        ClientError::RetryFailed(e) => backoff_failure(e),
        ClientError::Timeout => Failure::Net(NetFault::Timeout),
        _ => Failure::Other,
    }
}

/// The text of the vendored client (`PartitionClient::get_from`) for a leader
/// id that is not among the brokers of the metadata.
fn names_a_leader_that_is_gone(text: &str) -> bool {
    text.starts_with("Partition leader ") && text.ends_with(" not found in metadata response")
}

/// The answer code of a broker.
pub fn server_failure(code: ProtocolError) -> Failure {
    use ProtocolError as E;
    match code {
        E::SaslAuthenticationFailed => Failure::SaslAuthenticationFailed,
        E::UnsupportedSaslMechanism => Failure::UnsupportedSaslMechanism,
        E::IllegalSaslState => Failure::IllegalSaslState,
        E::UnsupportedVersion => Failure::UnsupportedVersion,
        // Answers to a request this client wrote that no retry can change: it
        // is the protocol (we send `acks=all` and a record format every
        // broker of the versions we speak takes).
        E::InvalidRequiredAcks | E::InvalidRequest | E::UnsupportedForMessageFormat => {
            Failure::Protocol
        }
        E::NotLeaderOrFollower => Failure::NotLeaderOrFollower,
        E::LeaderNotAvailable => Failure::LeaderNotAvailable,
        E::RequestTimedOut => Failure::RequestTimedOut,
        E::NotEnoughReplicas | E::NotEnoughReplicasAfterAppend => Failure::NotEnoughReplicas,
        E::KafkaStorageError => Failure::KafkaStorageError,
        E::ThrottlingQuotaExceeded => Failure::Throttled,
        E::TopicAuthorizationFailed | E::ClusterAuthorizationFailed => {
            Failure::TopicAuthorizationFailed
        }
        E::UnknownTopicOrPartition => Failure::UnknownTopicOrPartition,
        E::InvalidTopicException
        | E::PolicyViolation
        | E::UnsupportedCompressionType
        | E::InvalidConfig => Failure::TopicRefused,
        E::MessageTooLarge => Failure::MessageTooLarge,
        E::RecordListTooLarge => Failure::RecordListTooLarge,
        E::CorruptMessage => Failure::CorruptMessage,
        E::InvalidRecord => Failure::InvalidRecord,
        E::InvalidTimestamp => Failure::InvalidTimestamp,
        E::OffsetOutOfRange => Failure::OffsetOutOfRange,
        _ => Failure::Other,
    }
}

fn connection_failure(error: &ConnectionError) -> Failure {
    match error {
        ConnectionError::Metadata(e) => request_failure(e),
        ConnectionError::Transport { error, .. } => {
            io_in_chain(error).map_or(Failure::Protocol, io_failure)
        }
        ConnectionError::ConnectTimeout { .. } => Failure::Net(NetFault::Timeout),
        // The version exchange failed: the request itself (an I/O error or a
        // frame), or the two sides have no version in common.
        ConnectionError::SyncVersions(e) => e
            .source()
            .and_then(|inner| inner.downcast_ref::<RequestError>())
            .map_or(Failure::UnsupportedVersion, request_failure),
        ConnectionError::RetryFailed(e) => backoff_failure(e),
        ConnectionError::SaslFailed(e) => sasl_failure(e),
        _ => Failure::Other,
    }
}

fn sasl_failure(error: &SaslError) -> Failure {
    match error {
        SaslError::RequestError(e) => request_failure(e),
        SaslError::ApiError(code) => server_failure(*code),
        SaslError::InvalidSaslMechanism(_)
        | SaslError::InvalidConfig(_)
        | SaslError::UnsupportedSaslMechanism => Failure::UnsupportedSaslMechanism,
        SaslError::SaslSessionError(_) => Failure::IllegalSaslState,
        SaslError::Callback(_) => Failure::Other,
    }
}

fn request_failure(error: &RequestError) -> Failure {
    match error {
        RequestError::NoVersionMatch { .. } => Failure::UnsupportedVersion,
        RequestError::IO(e) => io_failure(e),
        RequestError::Poisoned(inner) => request_failure(inner),
        RequestError::ReadError(e) => io_in_chain(e).map_or(Failure::Protocol, io_failure),
        RequestError::ReadFramedMessageError(e) => {
            io_in_chain(e).map_or(Failure::Protocol, io_failure)
        }
        RequestError::ReadVersionedError(e) => io_in_chain(e).map_or(Failure::Protocol, io_failure),
        // Nothing was sent: the request could not be written (a field the
        // version of the broker lacks, a message beyond the frame limit). The
        // connection is fine and the listener speaks Kafka, so this is
        // neither a reason to drop the connection nor a protocol mistake.
        RequestError::WriteError(_)
        | RequestError::WriteMessageError(_)
        | RequestError::TooMuchData { .. } => Failure::Other,
        _ => Failure::Other,
    }
}

fn backoff_failure(error: &BackoffError) -> Failure {
    let BackoffError::DeadlineExceded { source, .. } = error;
    Failure::Retried(vec![nested_failure(source.as_ref())])
}

/// A cause rskafka kept as a `dyn Error`: the retry loops box the error of the
/// last attempt, and a round over several brokers is a `MultiError` inside an
/// `Arc`.
fn nested_failure(error: &(dyn std::error::Error + 'static)) -> Failure {
    if let Some(e) = error.downcast_ref::<ClientError>() {
        failure_of(e)
    } else if let Some(e) = error.downcast_ref::<ConnectionError>() {
        connection_failure(e)
    } else if let Some(e) = error.downcast_ref::<RequestError>() {
        request_failure(e)
    } else if let Some(e) = error.downcast_ref::<SaslError>() {
        sasl_failure(e)
    } else if let Some(e) = error.downcast_ref::<BackoffError>() {
        backoff_failure(e)
    } else if let Some(e) = error.downcast_ref::<MultiError>() {
        Failure::Retried(
            e.errors()
                .iter()
                .map(|cause| nested_failure(cause.as_ref()))
                .collect(),
        )
    } else if let Some(e) = error.downcast_ref::<io::Error>() {
        io_failure(e)
    } else if let Some(shared) =
        error.downcast_ref::<Arc<dyn std::error::Error + Send + Sync + 'static>>()
    {
        nested_failure(shared.as_ref())
    } else {
        Failure::Other
    }
}

/// The first I/O error along the source chain of `error`.
fn io_in_chain<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a io::Error> {
    let mut current = Some(error);
    while let Some(e) = current {
        if let Some(io) = e.downcast_ref::<io::Error>() {
            return Some(io);
        }
        current = e.source();
    }
    None
}

fn io_failure(error: &io::Error) -> Failure {
    if let Some(AddressRefusal(refused)) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<AddressRefusal>())
    {
        return match refused {
            AddrError::Unresolved => Failure::AddressUnresolved,
            AddrError::Forbidden(_) | AddrError::ForbiddenName => Failure::AddressNotAllowed,
        };
    }
    // A TLS failure is told by its rustls cause, whatever kind carries it.
    if net::rustls_error(error).is_some() {
        return Failure::Net(net::classify_io(error));
    }
    match error.kind() {
        // A frame that is not one.
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => Failure::Protocol,
        // The stream ended: TLS on a plain port, SASL against a listener
        // without it, or a broker that was killed or restarts. The driver
        // tells the first connection (a protocol mismatch, `driver_error`)
        // from the later ones. It must not count as a protocol failure here:
        // that one outranks every retryable cause of a round over several
        // brokers (`Failure::root_cause`), so one dead broker of a cluster
        // would make the whole round look like a mismatch.
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe => Failure::Closed,
        _ => Failure::Net(net::classify_io(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broker_string_is_split_with_and_without_brackets() {
        assert_eq!(
            split_broker("kafka-1.example:9093"),
            Some(("kafka-1.example", 9093))
        );
        assert_eq!(split_broker("10.0.0.5:9092"), Some(("10.0.0.5", 9092)));
        assert_eq!(
            split_broker("[2001:db8::1]:9092"),
            Some(("2001:db8::1", 9092))
        );
        assert_eq!(split_broker("no-port"), None);
        assert_eq!(split_broker("host:notaport"), None);
        assert_eq!(split_broker("[::1]9092"), None);
    }

    #[test]
    fn a_bootstrap_host_is_written_the_way_rskafka_reads_it() {
        assert_eq!(broker_address("kafka.example", 9092), "kafka.example:9092");
        assert_eq!(broker_address("2001:db8::1", 9092), "[2001:db8::1]:9092");
    }
}
