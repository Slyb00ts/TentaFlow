// =============================================================================
// File: bus/bridge/addr_guard.rs - where a bridge may connect to
// =============================================================================
// PLAN-M5-MOSTKI section 3.4: a bridge must not become a scanner or an SSRF
// vector. Cloud metadata and link-local addresses are always refused;
// loopback and `localhost` only in a Dev environment. The host name is
// resolved ONCE, every address is checked, and the driver connects to the
// returned addresses (no second resolution that could answer differently);
// the next reconnect resolves again.
// =============================================================================

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use std::time::Duration;

use tentaflow_protocol::environment::NodeEnvironment;

/// A resolver that does not answer must not hold a pump's connect forever.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddrError {
    #[error("address {0} is not allowed for a bridge")]
    Forbidden(IpAddr),
    /// No host text here: a mistyped `user:secret@host` must not travel into
    /// the status, the status topic and the logs through an error.
    #[error("a host of the bridge did not resolve")]
    Unresolved,
    #[error("a host name of the bridge is not allowed")]
    ForbiddenName,
}

fn is_link_local_v6(ip: &Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

/// An IPv4 address carried inside an IPv6 one: mapped (`::ffff:a.b.c.d`),
/// the deprecated v4-compatible form (`::a.b.c.d`) and NAT64 (`64:ff9b::/96`).
/// Each is checked as the IPv4 address it reaches.
fn embedded_v4(ip: &Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return Some(mapped);
    }
    let s = ip.segments();
    let tail = Ipv4Addr::new(
        (s[6] >> 8) as u8,
        (s[6] & 0xff) as u8,
        (s[7] >> 8) as u8,
        (s[7] & 0xff) as u8,
    );
    let compatible = s[..6].iter().all(|x| *x == 0) && s[6] != 0;
    let nat64 = s[0] == 0x0064 && s[1] == 0xff9b && s[2..6].iter().all(|x| *x == 0);
    (compatible || nat64).then_some(tail)
}

/// Cloud metadata endpoints that are not link-local: Alibaba's
/// `100.100.100.200` and AWS's IPv6 `fd00:ec2::254`.
fn is_metadata_only(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4 == Ipv4Addr::new(100, 100, 100, 200),
        IpAddr::V6(v6) => v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254),
    }
}

/// Whether a bridge in `env` may connect to `ip`.
pub fn check_ip(ip: IpAddr, env: NodeEnvironment) -> Result<(), AddrError> {
    let forbidden = Err(AddrError::Forbidden(ip));
    if is_metadata_only(ip) {
        return forbidden;
    }
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_link_local() || v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() {
                return forbidden;
            }
            if v4.is_loopback() && env != NodeEnvironment::Dev {
                return forbidden;
            }
        }
        IpAddr::V6(v6) => {
            if let Some(embedded) = embedded_v4(&v6) {
                return check_ip(IpAddr::V4(embedded), env);
            }
            if is_link_local_v6(&v6) || v6.is_unspecified() || v6.is_multicast() {
                return forbidden;
            }
            if v6.is_loopback() && env != NodeEnvironment::Dev {
                return forbidden;
            }
        }
    }
    Ok(())
}

/// `localhost` (and its subdomains) names loopback whatever `/etc/hosts`
/// says, so it follows the loopback rule before any lookup.
fn check_name(host: &str, env: NodeEnvironment) -> Result<(), AddrError> {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if (lower == "localhost" || lower.ends_with(".localhost")) && env != NodeEnvironment::Dev {
        return Err(AddrError::ForbiddenName);
    }
    Ok(())
}

/// Resolves `host` once and returns the checked addresses. Every resolved
/// address must pass: a name with one forbidden answer is refused whole, so
/// a DNS answer cannot smuggle a metadata address next to a public one.
pub async fn resolve_checked(
    host: &str,
    port: u16,
    env: NodeEnvironment,
) -> Result<Vec<SocketAddr>, AddrError> {
    check_name(host, env)?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        check_ip(ip, env)?;
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let lookup = tokio::time::timeout(LOOKUP_TIMEOUT, tokio::net::lookup_host((host, port)));
    let addrs: Vec<SocketAddr> = lookup
        .await
        .map_err(|_| AddrError::Unresolved)?
        .map_err(|_| AddrError::Unresolved)?
        .collect();
    if addrs.is_empty() {
        return Err(AddrError::Unresolved);
    }
    for addr in &addrs {
        check_ip(addr.ip(), env)?;
    }
    Ok(addrs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn metadata_and_link_local_are_refused_in_every_environment() {
        for env in [
            NodeEnvironment::Dev,
            NodeEnvironment::Test,
            NodeEnvironment::Prod,
        ] {
            assert!(check_ip(ip("169.254.169.254"), env).is_err());
            assert!(check_ip(ip("169.254.0.1"), env).is_err());
            assert!(check_ip(ip("fe80::1"), env).is_err());
            assert!(check_ip(ip("::ffff:169.254.169.254"), env).is_err());
            assert!(check_ip(ip("0.0.0.0"), env).is_err());
            assert!(check_ip(ip("224.0.0.1"), env).is_err());
            assert!(check_ip(ip("100.100.100.200"), env).is_err());
            assert!(check_ip(ip("fd00:ec2::254"), env).is_err());
            // The same addresses behind an IPv6 wrapper.
            assert!(check_ip(ip("64:ff9b::a9fe:a9fe"), env).is_err());
            assert!(check_ip(ip("::169.254.169.254"), env).is_err());
            assert!(check_ip(ip("::ffff:100.100.100.200"), env).is_err());
        }
    }

    #[tokio::test]
    async fn an_error_never_quotes_the_host() {
        let err = resolve_checked("user-s3cret-pw.invalid", 80, NodeEnvironment::Prod)
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("s3cret"), "{err}");
        let err = resolve_checked("s3cret.localhost", 80, NodeEnvironment::Prod)
            .await
            .unwrap_err();
        assert!(!err.to_string().contains("s3cret"), "{err}");
    }

    #[test]
    fn loopback_is_allowed_only_in_dev() {
        assert!(check_ip(ip("127.0.0.1"), NodeEnvironment::Dev).is_ok());
        assert!(check_ip(ip("::1"), NodeEnvironment::Dev).is_ok());
        assert!(check_ip(ip("127.0.0.1"), NodeEnvironment::Test).is_err());
        assert!(check_ip(ip("::1"), NodeEnvironment::Prod).is_err());
        assert!(check_ip(ip("::ffff:127.0.0.1"), NodeEnvironment::Prod).is_err());
    }

    #[test]
    fn private_and_public_addresses_pass() {
        assert!(check_ip(ip("10.1.2.3"), NodeEnvironment::Prod).is_ok());
        assert!(check_ip(ip("192.168.0.9"), NodeEnvironment::Prod).is_ok());
        assert!(check_ip(ip("93.184.216.34"), NodeEnvironment::Prod).is_ok());
        assert!(check_ip(ip("2001:db8::1"), NodeEnvironment::Prod).is_ok());
        // NAT64 and v4-compatible forms of an ordinary address pass.
        assert!(check_ip(ip("64:ff9b::5db8:d822"), NodeEnvironment::Prod).is_ok());
        assert!(check_ip(ip("::5db8:d822"), NodeEnvironment::Prod).is_ok());
    }

    #[tokio::test]
    async fn literal_hosts_resolve_to_themselves_and_are_checked() {
        let ok = resolve_checked("10.0.0.5", 9093, NodeEnvironment::Prod)
            .await
            .unwrap();
        assert_eq!(
            ok,
            vec!["10.0.0.5:9093".parse::<std::net::SocketAddr>().unwrap()]
        );
        assert!(resolve_checked("169.254.169.254", 80, NodeEnvironment::Dev)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn localhost_by_name_follows_the_loopback_rule() {
        assert_eq!(
            resolve_checked("localhost", 1883, NodeEnvironment::Prod)
                .await
                .unwrap_err(),
            AddrError::ForbiddenName
        );
        assert!(resolve_checked("LOCALHOST.", 1883, NodeEnvironment::Test)
            .await
            .is_err());
        let dev = resolve_checked("localhost", 1883, NodeEnvironment::Dev)
            .await
            .unwrap();
        assert!(dev.iter().all(|a| a.ip().is_loopback()));
    }
}
