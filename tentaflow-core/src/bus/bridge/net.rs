// =============================================================================
// File: bus/bridge/net.rs - what the network drivers of the bridges share
// =============================================================================
// PLAN-M5-MOSTKI section 17.1 ("Shared helpers"). The MQTT and the AMQP driver
// classify TLS and I/O failures the same way, read the numbers of their
// settings the same way and walk the approved addresses the same way. What
// differs (the fault kinds of a protocol, the code of a refusal) stays in the
// driver: this module knows no protocol.
// =============================================================================

use std::net::SocketAddr;
use std::ops::RangeInclusive;

use serde_json::{Map, Value};

use super::driver::ResolvedHost;

/// What a transport failure comes down to, before a driver gives it its own
/// words. The texts of a driver are fixed: nothing a peer said is passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetFault {
    /// The server certificate (or the one of the client) was refused: wrong
    /// authority, expired, wrong name, pin mismatch.
    Certificate,
    /// The two sides cannot agree on a TLS version or a name: a setting that
    /// retrying does not change.
    Handshake,
    /// Refused, reset, closed, no route, any other TLS failure that may pass.
    Network,
    Timeout,
}

/// The rustls error somewhere in the source chain of an I/O error.
pub fn rustls_error(error: &std::io::Error) -> Option<&rustls::Error> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
}

pub fn classify_rustls(error: &rustls::Error) -> NetFault {
    use rustls::AlertDescription as A;
    match error {
        rustls::Error::InvalidCertificate(_)
        | rustls::Error::NoCertificatesPresented
        | rustls::Error::InvalidCertRevocationList(_) => NetFault::Certificate,
        // The pin verifier of `tls.rs` says so in these words.
        rustls::Error::General(text) if text.contains("pinned") || text.contains("certificate") => {
            NetFault::Certificate
        }
        rustls::Error::AlertReceived(
            A::BadCertificate
            | A::UnsupportedCertificate
            | A::CertificateRevoked
            | A::CertificateExpired
            | A::CertificateUnknown
            | A::UnknownCA
            | A::AccessDenied
            | A::CertificateRequired
            // Signed by another authority of the same name, or the key of another
            // certificate.
            | A::DecryptError,
        ) => NetFault::Certificate,
        // The peer cannot agree with us on versions or ciphers: a setting,
        // which retrying does not change.
        rustls::Error::PeerIncompatible(_)
        | rustls::Error::AlertReceived(
            A::HandshakeFailure
            | A::ProtocolVersion
            | A::InsufficientSecurity
            | A::NoApplicationProtocol
            | A::UnrecognisedName,
        ) => NetFault::Handshake,
        // Any other alert or failure may pass: a broker that is starting up, a
        // load balancer that resets a connection.
        _ => NetFault::Network,
    }
}

pub fn classify_io(error: &std::io::Error) -> NetFault {
    if let Some(tls) = rustls_error(error) {
        return classify_rustls(tls);
    }
    match error.kind() {
        std::io::ErrorKind::TimedOut => NetFault::Timeout,
        _ => NetFault::Network,
    }
}

/// A setting that is not a whole number in its range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberError {
    pub field: String,
    pub message: String,
}

/// `map[key]` as a whole number in `range`, or `default` when it is absent.
pub fn number(
    map: &Map<String, Value>,
    section: &str,
    key: &str,
    range: RangeInclusive<u64>,
    default: u64,
) -> Result<u64, NumberError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => match value.as_u64().filter(|n| range.contains(n)) {
            Some(n) => Ok(n),
            None => Err(NumberError {
                field: format!("{section}.{key}"),
                message: format!(
                    "must be a whole number from {} to {}",
                    range.start(),
                    range.end()
                ),
            }),
        },
    }
}

/// The addresses the runtime approved, in the order the hosts are listed, as
/// `(host, address)` pairs. `skip_ipv6` leaves IPv6 out (a driver whose TLS
/// library cannot take a separate server name). The error is a fixed sentence.
pub fn candidates(
    addresses: &[ResolvedHost],
    skip_ipv6: bool,
) -> Result<Vec<(String, SocketAddr)>, &'static str> {
    let mut out = Vec::new();
    for resolved in addresses {
        for addr in &resolved.addrs {
            if skip_ipv6 && addr.is_ipv6() {
                continue;
            }
            out.push((resolved.host.clone(), *addr));
        }
    }
    if out.is_empty() {
        return Err(if addresses.is_empty() {
            "the connection has no approved address"
        } else {
            "only IPv6 addresses were found; TLS connections need IPv4"
        });
    }
    Ok(out)
}

/// The more telling of two failures: one that retrying cannot fix wins.
pub fn worse<K: Copy>(current: Option<K>, next: K, is_fatal: impl Fn(K) -> bool) -> K {
    match current {
        Some(kind) if is_fatal(kind) && !is_fatal(next) => kind,
        _ => next,
    }
}
