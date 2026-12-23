// =============================================================================
// File: api/tls_identity.rs - the https certificate this program makes itself
//
// An EC P-256 self-signed certificate covering localhost, the hostname, the
// local addresses and `[server.tls] extra_sans`. Where it is kept, when it is
// made anew and which certificate is served is up to `tls_store.rs`.
// =============================================================================

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::ops::RangeInclusive;

use anyhow::{anyhow, Context};
use rcgen::{CertificateParams, DnType, KeyPair, SanType, PKCS_ECDSA_P256_SHA256};
use x509_parser::certificate::X509Certificate;

const VALIDITY_YEARS: i32 = 10;
/// Whose name and how many days [`generate`] puts into a certificate: a year
/// back and `VALIDITY_YEARS` ahead. `tls_store` knows its own certificates by it.
pub(super) const ORGANIZATION: &str = "TentaFlow";
pub(super) const TERM_DAYS: RangeInclusive<i64> = 4017..=4019;

/// One subject alternative name. Ordered so a set has a stable textual form.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum San {
    Dns(String),
    Ip(IpAddr),
}

impl San {
    /// `extra_sans` entries: an IP literal becomes an IP SAN, anything else
    /// a DNS SAN.
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(match trimmed.parse::<IpAddr>() {
            Ok(ip) => San::Ip(ip),
            Err(_) => San::Dns(trimmed.to_ascii_lowercase()),
        })
    }

    fn to_rcgen(&self) -> anyhow::Result<SanType> {
        Ok(match self {
            San::Dns(name) => SanType::DnsName(
                name.as_str()
                    .try_into()
                    .map_err(|e| anyhow!("invalid DNS SAN {name:?}: {e}"))?,
            ),
            San::Ip(ip) => SanType::IpAddress(*ip),
        })
    }

    pub fn text(&self) -> String {
        match self {
            San::Dns(name) => name.clone(),
            San::Ip(ip) => ip.to_string(),
        }
    }

    /// Whether a certificate for `names` is good for this name. A host known by
    /// its short name is covered by the certificate of its full one.
    pub fn is_covered_by(&self, names: &BTreeSet<San>) -> bool {
        if names.contains(self) {
            return true;
        }
        let San::Dns(wanted) = self else { return false };
        names.iter().any(|name| {
            let San::Dns(name) = name else { return false };
            match (name.strip_prefix("*."), wanted.split_once('.')) {
                (Some(domain), Some((_, rest))) => domain == rest,
                (None, None) => name.split_once('.').is_some_and(|(host, _)| host == wanted),
                _ => false,
            }
        })
    }
}

/// A network Docker made for some containers (`br-` and the start of its id).
/// It comes and goes with them, and a new certificate for each would shut out
/// every program that was given the one before. The bridge all containers
/// share, `docker0`, stays, and an administrator's own `br-lan` is a real one.
fn made_for_containers(interface: &str) -> bool {
    let id = interface.strip_prefix("br-");
    id.is_some_and(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Include active interface addresses except scoped IPv6 link-local addresses
/// and those of networks that come and go with containers.
/// Explicit hostnames and `extra_sans` are always considered separately.
pub fn desired_sans(hostname: &str, extra_sans: &[String]) -> BTreeSet<San> {
    let mut sans = BTreeSet::new();
    sans.insert(San::Dns("localhost".into()));
    // macOS can expose a human-readable computer name instead of a DNS name.
    // It remains a valid certificate common name, but cannot be a DNS SAN.
    if let Some(host) = San::parse(hostname).filter(|host| match host {
        San::Dns(name) => rustls::pki_types::DnsName::try_from(name.as_str()).is_ok(),
        San::Ip(_) => true,
    }) {
        sans.insert(host);
    }
    sans.insert(San::Ip(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)));
    sans.insert(San::Ip(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)));
    for iface in netdev::get_interfaces() {
        if !iface.is_up() || made_for_containers(&iface.name) {
            continue;
        }
        for net in &iface.ipv4 {
            sans.insert(San::Ip(IpAddr::V4(net.addr())));
        }
        for net in &iface.ipv6 {
            // macOS rotates link-local addresses on peer interfaces. Including
            // them would invalidate browser trust on unrelated Wi-Fi restarts.
            if !net.addr().is_unicast_link_local() {
                sans.insert(San::Ip(IpAddr::V6(net.addr())));
            }
        }
    }
    for extra in extra_sans {
        if let Some(san) = San::parse(extra) {
            sans.insert(san);
        }
    }
    sans
}

/// The names a certificate is good for.
pub fn sans_of(cert: &X509Certificate<'_>) -> anyhow::Result<BTreeSet<San>> {
    use x509_parser::extensions::GeneralName;
    let mut out = BTreeSet::new();
    let names = cert
        .subject_alternative_name()
        .map_err(|e| anyhow!("SAN extension: {e}"))?;
    for name in names.iter().flat_map(|ext| &ext.value.general_names) {
        match name {
            GeneralName::DNSName(dns) => {
                out.insert(San::Dns(dns.to_ascii_lowercase()));
            }
            GeneralName::IPAddress(bytes) => {
                let v4 = <[u8; 4]>::try_from(*bytes).map(IpAddr::from);
                let v6 = <[u8; 16]>::try_from(*bytes).map(IpAddr::from);
                out.extend(v4.or(v6).ok().map(San::Ip));
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Generates a fresh EC P-256 self-signed certificate (PEM cert, PEM key).
pub fn generate(hostname: &str, sans: &BTreeSet<San>) -> anyhow::Result<(String, String)> {
    let mut params = CertificateParams::default();
    params.subject_alt_names = sans
        .iter()
        .map(San::to_rcgen)
        .collect::<anyhow::Result<Vec<_>>>()?;
    params.distinguished_name.push(DnType::CommonName, hostname);
    params
        .distinguished_name
        .push(DnType::OrganizationName, ORGANIZATION);
    let now = chrono::Utc::now();
    use chrono::Datelike;
    // Clamp the day so the +10y date exists in every year (Feb 29).
    let day = now.day().min(28) as u8;
    params.not_before = rcgen::date_time_ymd(now.year() - 1, now.month() as u8, day);
    params.not_after = rcgen::date_time_ymd(now.year() + VALIDITY_YEARS, now.month() as u8, day);
    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).context("generate EC key")?;
    let cert = params
        .self_signed(&key_pair)
        .context("self-sign certificate")?;
    Ok((cert.pem(), key_pair.serialize_pem()))
}

#[cfg(test)]
mod tests {
    use super::made_for_containers;

    #[test]
    fn a_network_of_containers_does_not_change_the_certificate() {
        assert!(made_for_containers("br-3f2a1b4c5d6e"));
        for stays in [
            "br-lan",
            "br-0",
            "docker0",
            "eth0",
            "br-3f2a1b4c5d6",
            "br-3f2a1b4c5d6eff",
        ] {
            assert!(!made_for_containers(stays), "{stays}");
        }
    }
}
