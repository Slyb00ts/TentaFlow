// =============================================================================
// Plik: web_research/security.rs
// Opis: URL validation, DNS pinning and public-address checks for web research
//       HTTP requests.
// =============================================================================

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

use url::Url;

use super::error::{Result, WebResearchError};

pub fn validate_public_http_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw)
        .map_err(|e| WebResearchError::InvalidRequest(format!("invalid url: {}", e)))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(WebResearchError::PolicyDenied(
            "only http and https urls are allowed".to_string(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| WebResearchError::PolicyDenied("url has no host".to_string()))?;
    if is_blocked_host_literal(host) {
        return Err(WebResearchError::PolicyDenied(
            "local or metadata host is not allowed".to_string(),
        ));
    }
    if host
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == 'x' || c == 'X')
        && host.parse::<IpAddr>().is_err()
    {
        return Err(WebResearchError::PolicyDenied(
            "numeric host aliases are not allowed".to_string(),
        ));
    }
    Ok(url)
}

pub fn resolve_public_addrs(url: &Url) -> Result<Vec<SocketAddr>> {
    let host = url
        .host_str()
        .ok_or_else(|| WebResearchError::PolicyDenied("url has no host".to_string()))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| WebResearchError::PolicyDenied("url has no port".to_string()))?;
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| WebResearchError::PolicyDenied(format!("dns resolution failed: {}", e)))?;
    let out: Vec<SocketAddr> = addrs.collect();
    if out.is_empty() {
        return Err(WebResearchError::PolicyDenied(
            "dns resolution returned no addresses".to_string(),
        ));
    }
    if out.iter().any(|addr| !is_public_ip(addr.ip())) {
        return Err(WebResearchError::PolicyDenied(
            "dns resolution points to a local or private address".to_string(),
        ));
    }
    Ok(out)
}

fn is_blocked_host_literal(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    matches!(
        host.as_str(),
        "localhost"
            | "127.0.0.1"
            | "0.0.0.0"
            | "::1"
            | "[::1]"
            | "0"
            | "169.254.169.254"
            | "metadata.google.internal"
    )
}

/// Whether an address is globally routable. Every special-purpose range of
/// the IANA registries that is not reachable on the public internet is
/// refused, and an IPv6 address carrying an IPv4 one (mapped, compatible,
/// NAT64, 6to4) is judged by that IPv4 address.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(a == 0
                || a == 10
                || a == 127
                // Shared address space (carrier-grade NAT).
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 168)
                // IETF protocol assignments, TEST-NET-1, 6to4 relay anycast.
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 88 && c == 99)
                // Benchmarking, TEST-NET-2, TEST-NET-3.
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                // Multicast, reserved and broadcast.
                || a >= 224)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let embedded = |hi: u16, lo: u16| {
                IpAddr::V4(std::net::Ipv4Addr::new(
                    (hi >> 8) as u8,
                    hi as u8,
                    (lo >> 8) as u8,
                    lo as u8,
                ))
            };
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            // IPv4-compatible (deprecated), loopback and unspecified.
            if seg[..6].iter().all(|s| *s == 0) {
                return false;
            }
            // NAT64 well-known prefix 64:ff9b::/96.
            if seg[0] == 0x64 && seg[1] == 0xff9b && seg[2..6].iter().all(|s| *s == 0) {
                return is_public_ip(embedded(seg[6], seg[7]));
            }
            // 6to4 2002::/16.
            if seg[0] == 0x2002 {
                return is_public_ip(embedded(seg[1], seg[2]));
            }
            !(
                // Local-use NAT64 64:ff9b:1::/48.
                (seg[0] == 0x64 && seg[1] == 0xff9b && seg[2] == 1)
                // Discard-only 100::/64.
                || (seg[0] == 0x100 && seg[1..4].iter().all(|s| *s == 0))
                // IETF protocol assignments 2001::/23 (Teredo, ORCHID, ...).
                || (seg[0] == 0x2001 && seg[1] < 0x200)
                // Documentation 2001:db8::/32 and 3fff::/20.
                || (seg[0] == 0x2001 && seg[1] == 0xdb8)
                || (seg[0] == 0x3fff && seg[1] < 0x1000)
                // Unique local fc00::/7.
                || (seg[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10 and site-local fec0::/10.
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xffc0) == 0xfec0
                // Multicast ff00::/8.
                || (seg[0] & 0xff00) == 0xff00
            )
        }
    }
}
