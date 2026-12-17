// =============================================================================
// File: bus/bridge/kafka/errors.rs - what went wrong, in the runtime's terms
// =============================================================================
// PLAN-M5-MOSTKI section 18.7. The classification works on `Failure`, an
// abstract description of a failure, so it can be tested without a broker; the
// driver turns what rskafka reports into a `Failure` (descending through its
// nested retry errors to the cause) and asks `classify` what it means.
//
// The texts are fixed words: nothing a broker or the system said is passed on,
// because it may quote what was sent to it.
// =============================================================================

use super::super::driver::DriverError;
use super::super::net::NetFault;

/// What a failure of the Kafka client or broker comes down to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    // Login.
    SaslAuthenticationFailed,
    UnsupportedSaslMechanism,
    IllegalSaslState,
    // Transport, sorted by `net::classify_io`.
    Net(NetFault),
    /// A request to the broker of one partition (produce, fetch, offsets), or
    /// the lookup of that broker, got no answer within the request limit
    /// while the metadata of the cluster still answers. Unlike
    /// `Net(Timeout)` (a metadata question, the bootstrap, or a lookup after
    /// which the metadata does not answer either) it says nothing about the
    /// cluster: the other brokers answer, and only the connection that
    /// carried the request was dropped.
    RequestUnanswered,
    /// The stream ended or a frame did not parse (TLS on a plain port and the
    /// other way round, SASL against a listener without SASL).
    Protocol,
    /// The broker no longer accepts the version of a request this client
    /// speaks (`UNSUPPORTED_VERSION`).
    UnsupportedVersion,
    /// A broker named by the metadata sits at an address the guard refuses.
    AddressNotAllowed,
    /// The name of a broker does not resolve.
    AddressUnresolved,
    /// The connection was closed (reset, end of stream).
    Closed,
    // Per partition answers of the broker that the pump rides out.
    NotLeaderOrFollower,
    LeaderNotAvailable,
    RequestTimedOut,
    /// `NotEnoughReplicas` and `NotEnoughReplicasAfterAppend`.
    NotEnoughReplicas,
    KafkaStorageError,
    /// The broker asked the client to slow down (quota).
    Throttled,
    // Answers about a topic.
    TopicAuthorizationFailed,
    UnknownTopicOrPartition,
    /// `InvalidTopicException`, `PolicyViolation`, `UnsupportedCompressionType`.
    TopicRefused,
    // Answers that make one request permanently undeliverable.
    MessageTooLarge,
    RecordListTooLarge,
    CorruptMessage,
    /// `INVALID_RECORD`: the broker refused one record of the request.
    InvalidRecord,
    /// The broker refuses the timestamp the records carry (all of them: the
    /// time of this node), so splitting the request cannot narrow it down.
    InvalidTimestamp,
    /// The offset asked for is outside what the partition holds (retention
    /// went past it, or the topic was made again).
    OffsetOutOfRange,
    /// Any other answer of the broker.
    Other,
    /// A retried call that gave up (`RetryFailed`, `DeadlineExceeded`,
    /// `MultiError`): the causes of its attempts, oldest first.
    Retried(Vec<Failure>),
}

impl Failure {
    /// The failure a nested retry error comes down to: the cause no retry can
    /// fix that matters most (see `unretryable_rank`), else the first cause.
    /// `Other` when the nesting holds none. The order of the causes is not
    /// significant (rskafka shuffles the bootstrap hosts), so a refused login
    /// beats a protocol mistake whichever broker answered first.
    pub fn root_cause(&self) -> &Failure {
        match self {
            Failure::Retried(causes) => {
                let roots: Vec<&Failure> = causes.iter().map(Failure::root_cause).collect();
                roots
                    .iter()
                    .copied()
                    .filter_map(|f| f.unretryable_rank().map(|rank| (rank, f)))
                    .min_by_key(|(rank, _)| *rank)
                    .map(|(_, f)| f)
                    .or_else(|| roots.first().copied())
                    .unwrap_or(&Failure::Other)
            }
            other => other,
        }
    }

    /// Where a cause that no retry can fix stands (lower wins): a refused
    /// login, the SASL mechanism, the certificate, the TLS handshake, the
    /// protocol, an address the guard refuses, a topic the login may not see.
    fn unretryable_rank(&self) -> Option<u8> {
        match self {
            Failure::SaslAuthenticationFailed => Some(0),
            Failure::UnsupportedSaslMechanism | Failure::IllegalSaslState => Some(1),
            Failure::Net(NetFault::Certificate) => Some(2),
            Failure::Net(NetFault::Handshake) => Some(3),
            Failure::Protocol | Failure::UnsupportedVersion => Some(4),
            Failure::AddressNotAllowed => Some(5),
            Failure::TopicAuthorizationFailed => Some(6),
            _ => None,
        }
    }

    /// Whether the failure, or any cause of its retries, is a stream that
    /// ended while no cause that no retry can fix (a refused login, a
    /// certificate, a protocol mistake) is among them: at the first
    /// connection that is a listener that does not speak what we speak,
    /// whichever cause the shuffled bootstrap hosts put first.
    pub fn ended_without_fatal_cause(&self) -> bool {
        fn any_closed(failure: &Failure) -> bool {
            match failure {
                Failure::Closed => true,
                Failure::Retried(causes) => causes.iter().any(any_closed),
                _ => false,
            }
        }
        any_closed(self) && self.root_cause().unretryable_rank().is_none()
    }

    /// Whether a request to the broker of one partition was sent and got no
    /// answer (as against a metadata, bootstrap or connect that timed out).
    pub fn is_unanswered(&self) -> bool {
        matches!(self.root_cause(), Failure::RequestUnanswered)
    }

    /// Whether the failure is the time limit, of whichever kind.
    pub fn is_timeout(&self) -> bool {
        matches!(
            self.root_cause(),
            Failure::RequestUnanswered | Failure::Net(NetFault::Timeout)
        )
    }

    /// A refusal of a whole produce request that splitting the request can
    /// narrow down to the record that causes it (18.2, point 5).
    pub fn is_batch_permanent(&self) -> bool {
        matches!(
            self,
            Failure::MessageTooLarge
                | Failure::RecordListTooLarge
                | Failure::CorruptMessage
                | Failure::InvalidRecord
        )
    }
}

/// Where the topic of a send came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicSource {
    /// `external.topic` of the route: a wrong topic is a wrong route.
    Fixed,
    /// The destination expression: a wrong topic is a wrong message.
    Expression,
}

// Why a message went to the dead letters: the code, then a sentence (as the
// AMQP bridge words `unroutable`).
pub const PERMANENT_TOPIC_NOT_AUTHORIZED: &str =
    "topic_not_authorized: the login has no right on the message's topic";
pub const PERMANENT_TOPIC_NOT_FOUND: &str = "topic_not_found: the broker has no such topic";
pub const PERMANENT_TOPIC_REFUSED: &str = "route_invalid: the broker refused the message's topic";
pub const PERMANENT_INVALID_TOPIC_NAME: &str =
    "invalid_topic_name: the message's topic is not a valid Kafka topic name";
pub const PERMANENT_MESSAGE_TOO_LARGE: &str =
    "message_too_large: the message is larger than the broker accepts";
pub const PERMANENT_RECORD_LIST_TOO_LARGE: &str =
    "record_list_too_large: the batch is larger than the broker accepts";
pub const PERMANENT_CORRUPT_MESSAGE: &str = "corrupt_message: the broker refused the record";
pub const PERMANENT_INVALID_RECORD: &str = "invalid_record: the broker refused the record";
pub const PERMANENT_PARTITION_NOT_FOUND: &str =
    "partition_not_found: the message's topic has no such partition";

/// What a failure means for the pump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A `DriverError` (or the `Transient` outcome of a message when the
    /// kind is of connection scope and transient).
    Fault(FaultKind),
    /// `SendOutcome::Retry`: the connection is fine, try again in order.
    Retry(&'static str),
    /// `SendOutcome::Permanent` for the message (after bisection).
    Permanent(&'static str),
}

/// Sorts `failure` into what the runtime does about it (the table of 18.7).
pub fn classify(failure: &Failure, topic: TopicSource) -> Verdict {
    use FaultKind as K;
    match failure.root_cause() {
        Failure::SaslAuthenticationFailed => Verdict::Fault(K::AuthRefused),
        Failure::UnsupportedSaslMechanism | Failure::IllegalSaslState => {
            Verdict::Fault(K::SaslMechanism)
        }
        Failure::Net(NetFault::Certificate) => Verdict::Fault(K::TlsCertificate),
        Failure::Net(NetFault::Handshake) => Verdict::Fault(K::TlsHandshake),
        Failure::Net(NetFault::Network) => Verdict::Fault(K::Network),
        Failure::Net(NetFault::Timeout) | Failure::RequestUnanswered => Verdict::Fault(K::Timeout),
        Failure::Protocol | Failure::UnsupportedVersion => Verdict::Fault(K::Protocol),
        Failure::AddressNotAllowed => Verdict::Fault(K::AddressNotAllowed),
        Failure::AddressUnresolved => Verdict::Fault(K::AddressUnresolved),
        Failure::Closed => Verdict::Fault(K::Closed),
        Failure::NotLeaderOrFollower => Verdict::Retry("not_leader"),
        Failure::LeaderNotAvailable => Verdict::Retry("leader_not_available"),
        Failure::RequestTimedOut => Verdict::Retry("request_timed_out"),
        Failure::NotEnoughReplicas => Verdict::Retry("not_enough_replicas"),
        Failure::KafkaStorageError => Verdict::Retry("storage_error"),
        Failure::Throttled => Verdict::Retry("throttled"),
        // With ACLs a broker answers "not authorized" for a topic the login
        // may not describe, whether it exists or not: for a topic named by
        // the message that is one wrong message, not a broken route.
        Failure::TopicAuthorizationFailed => match topic {
            TopicSource::Fixed => Verdict::Fault(K::TopicNotAuthorized),
            TopicSource::Expression => Verdict::Permanent(PERMANENT_TOPIC_NOT_AUTHORIZED),
        },
        Failure::UnknownTopicOrPartition => match topic {
            TopicSource::Fixed => Verdict::Fault(K::TopicNotFound),
            TopicSource::Expression => Verdict::Permanent(PERMANENT_TOPIC_NOT_FOUND),
        },
        Failure::TopicRefused => match topic {
            TopicSource::Fixed => Verdict::Fault(K::RouteInvalid),
            TopicSource::Expression => Verdict::Permanent(PERMANENT_TOPIC_REFUSED),
        },
        Failure::MessageTooLarge => Verdict::Permanent(PERMANENT_MESSAGE_TOO_LARGE),
        Failure::RecordListTooLarge => Verdict::Permanent(PERMANENT_RECORD_LIST_TOO_LARGE),
        Failure::CorruptMessage => Verdict::Permanent(PERMANENT_CORRUPT_MESSAGE),
        Failure::InvalidRecord => Verdict::Permanent(PERMANENT_INVALID_RECORD),
        // The same time is on every record of the request, so this is the
        // clock of this node, not one message.
        Failure::InvalidTimestamp => Verdict::Fault(K::ClockSkew),
        // An in route answers this itself, by comparing its position with the
        // ends of the partition; asked of anything else it is unexpected.
        Failure::OffsetOutOfRange => Verdict::Retry("offset_out_of_range"),
        // An answer nobody planned for: retried in order on the same
        // connection, which it gives no reason to distrust.
        Failure::Other => Verdict::Retry("broker_error"),
        // `root_cause` never returns a nested failure.
        Failure::Retried(_) => Verdict::Fault(K::Network),
    }
}

/// The failures that reach the runtime as a `DriverError` (and the status).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// SASL: the broker refused the login (credentials).
    AuthRefused,
    /// SASL: the mechanism is not offered by the listener, or the exchange
    /// was out of order.
    SaslMechanism,
    TlsCertificate,
    TlsHandshake,
    /// The broker sent something this client could not follow.
    Protocol,
    AddressNotAllowed,
    AddressUnresolved,
    Network,
    Closed,
    Timeout,
    /// The login has no right on the topic (never a login problem).
    TopicNotAuthorized,
    /// The topic of a route (out) or of an in route does not exist.
    TopicNotFound,
    /// `fixed` names a partition the topic does not have.
    PartitionNotFound,
    /// An in route's topics have more partitions than `max_partitions`.
    TooManyPartitions,
    /// The broker refuses the route's topic (invalid name, policy, codec).
    RouteInvalid,
    /// An in route's saved position is beyond the end of the partition.
    SourceReset,
    /// An in route has no saved position after it may have been lost.
    CursorLost,
    /// The position of an in route could not be saved.
    CursorWrite,
    /// The broker refuses the time this node puts on the records.
    ClockSkew,
}

/// The code of the gap an in route skipped (`gap_msgs` counts the messages).
/// Not a fault: the state of the route does not change.
pub const SOURCE_GAP_CODE: &str = "source_gap";

impl FaultKind {
    /// The stable token of the status and of the logs.
    pub fn code(self) -> &'static str {
        match self {
            Self::AuthRefused => "auth_refused",
            Self::SaslMechanism => "sasl_mechanism",
            Self::TlsCertificate => "tls_certificate",
            Self::TlsHandshake => "tls_handshake",
            Self::Protocol => "protocol",
            Self::AddressNotAllowed => "address_not_allowed",
            Self::AddressUnresolved => "address_unresolved",
            Self::Network => "network",
            Self::Closed => "closed",
            Self::Timeout => "timeout",
            Self::TopicNotAuthorized => "topic_not_authorized",
            Self::TopicNotFound => "topic_not_found",
            Self::PartitionNotFound => "partition_not_found",
            Self::TooManyPartitions => "too_many_partitions",
            Self::RouteInvalid => "route_invalid",
            Self::SourceReset => "source_reset",
            Self::CursorLost => "cursor_lost",
            Self::CursorWrite => "cursor_write",
            Self::ClockSkew => "clock_skew",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::AuthRefused => "the broker refused the login (credentials)",
            Self::SaslMechanism => {
                "the broker does not offer this login mechanism, or the login went out of order"
            }
            Self::TlsCertificate => {
                "a certificate was refused (untrusted, expired, wrong name or pin mismatch)"
            }
            Self::TlsHandshake => "the TLS handshake with the broker failed",
            Self::Protocol => {
                "the broker sent something this client could not follow (TLS or login settings \
                 that do not match the listener?)"
            }
            Self::AddressNotAllowed => "a broker address is not allowed",
            Self::AddressUnresolved => "the name of a broker does not resolve",
            Self::Network => "the connection to the broker failed",
            Self::Closed => {
                "the connection to the broker was closed (or the listener the broker advertises \
                 does not match the TLS or login settings)"
            }
            Self::Timeout => "the broker did not answer in time",
            Self::TopicNotAuthorized => "the broker refused the operation: not authorized",
            Self::TopicNotFound => "the broker has no such topic",
            Self::PartitionNotFound => "the topic has no such partition",
            Self::TooManyPartitions => "the topic has more partitions than the route allows",
            Self::RouteInvalid => "the broker refused the route's topic",
            Self::SourceReset => {
                "the saved read position is beyond the end of the partition or not of this topic"
            }
            Self::CursorLost => "the saved read position is missing and may have been lost",
            Self::CursorWrite => "the read position could not be saved",
            Self::ClockSkew => "the broker refuses the time of this node (clock skew)",
        }
    }

    /// A failure of one route's own resource: the connection and the other
    /// routes are left alone.
    pub fn is_route_scope(self) -> bool {
        matches!(
            self,
            Self::TopicNotAuthorized
                | Self::TopicNotFound
                | Self::PartitionNotFound
                | Self::TooManyPartitions
                | Self::RouteInvalid
                | Self::SourceReset
                | Self::CursorLost
                | Self::CursorWrite
                | Self::ClockSkew
        )
    }

    /// Retrying the same connection cannot help; the runtime is told at once.
    pub fn is_fatal(self) -> bool {
        matches!(
            self,
            Self::AuthRefused
                | Self::SaslMechanism
                | Self::TlsCertificate
                | Self::TlsHandshake
                | Self::Protocol
                | Self::AddressNotAllowed
        )
    }

    /// The same, now that the connection has worked once: a handshake or a
    /// protocol error then is a broker that restarts or a certificate rolled
    /// over, ridden out like a lost connection.
    pub fn is_fatal_after_connect(self) -> bool {
        self.is_fatal() && !matches!(self, Self::TlsHandshake | Self::Protocol)
    }

    pub fn into_error(self) -> DriverError {
        let error = match self {
            Self::AuthRefused => DriverError::auth(self.message()),
            Self::SaslMechanism
            | Self::TlsCertificate
            | Self::TlsHandshake
            | Self::Protocol
            | Self::AddressNotAllowed
            | Self::TopicNotAuthorized
            | Self::TopicNotFound
            | Self::PartitionNotFound
            | Self::TooManyPartitions
            | Self::RouteInvalid
            | Self::SourceReset
            | Self::CursorLost
            | Self::ClockSkew => DriverError::config(self.code(), self.message()),
            Self::AddressUnresolved
            | Self::Network
            | Self::Closed
            | Self::Timeout
            | Self::CursorWrite => DriverError::transient(self.code(), self.message()),
        };
        if self.is_route_scope() {
            error.for_route()
        } else {
            error
        }
    }

    /// `into_error` for a failure of a connection that has worked before.
    pub fn into_error_after_connect(self) -> DriverError {
        if matches!(self, Self::TlsHandshake | Self::Protocol) {
            DriverError::transient(self.code(), self.message())
        } else {
            self.into_error()
        }
    }
}
