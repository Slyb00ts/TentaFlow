// =============================================================================
// File: api/tls_check.rs
// Purpose: judges a certificate an administrator gives the server: whether the
//          key belongs to it, whether it is valid now, and whether clients can
//          follow it to an issuer they know. What is wrong comes back as a
//          `Problem` the console puts into words.
// =============================================================================

use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::sign::{CertifiedKey, SigningKey};
use x509_parser::certificate::X509Certificate;
use x509_parser::x509::X509Name;

/// What is wrong with a certificate. `code` is the last part of the console's
/// text key (`settings.tls.problem.<code>`), `name` and `at_ms` fill it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub name: String,
    pub at_ms: i64,
}

impl Problem {
    pub(super) fn new(code: &'static str) -> Self {
        Self::of(code, String::new(), 0)
    }

    fn of(code: &'static str, name: String, at_ms: i64) -> Self {
        Self { code, name, at_ms }
    }
}

/// Certificates in the order clients expect, the server's own first, with its
/// key. Fails only when the pair cannot be served at all.
pub fn pair(cert_pem: &[u8], key_pem: &[u8]) -> Result<CertifiedKey, Problem> {
    let mut rest = rustls_pemfile::certs(&mut &cert_pem[..])
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_default();
    if rest.is_empty() {
        return Err(Problem::new("certificate_not_pem"));
    }
    if rest.iter().any(|der| parse(der).is_none()) {
        return Err(Problem::new("certificate_unreadable"));
    }
    let key = signing_key(key_pem)?;
    let public = key
        .public_key()
        .ok_or_else(|| Problem::new("key_unsupported"))?;
    let own = rest
        .iter()
        .position(|der| parse(der).is_some_and(|c| c.public_key().raw == public.as_ref()))
        .ok_or_else(|| Problem::new("key_mismatch"))?;
    let mut chain = vec![rest.remove(own)];
    while let Some(next) = issuer_in(&chain[chain.len() - 1], &rest) {
        chain.push(rest.remove(next));
    }
    Ok(CertifiedKey::new(chain, key))
}

fn signing_key(key_pem: &[u8]) -> Result<Arc<dyn SigningKey>, Problem> {
    let text = String::from_utf8_lossy(key_pem);
    if text.contains("BEGIN ENCRYPTED PRIVATE KEY") || text.contains("Proc-Type: 4,ENCRYPTED") {
        return Err(Problem::new("key_encrypted"));
    }
    let key = rustls_pemfile::private_key(&mut &key_pem[..])
        .ok()
        .flatten()
        .ok_or_else(|| Problem::new("key_not_pem"))?;
    rustls::crypto::ring::default_provider()
        .key_provider
        .load_private_key(key)
        .map_err(|_| Problem::new("key_unsupported"))
}

/// What clients will hold against a chain made by [`pair`]. `roots` are the
/// issuers the system trusts: a chain may stop below one of them, any other
/// has to be there up to its root, or nobody can tell which part is missing.
pub fn judge(chain: &[CertificateDer<'_>], roots: &[CertificateDer<'_>]) -> Option<Problem> {
    let now = chrono::Utc::now().timestamp();
    let certs: Vec<_> = chain.iter().filter_map(parse).collect();
    let own = certs.first()?;
    if let Ok(Some(usage)) = own.extended_key_usage() {
        if !usage.value.any && !usage.value.server_auth {
            return Some(Problem::new("not_for_servers"));
        }
    }
    for (position, cert) in certs.iter().enumerate() {
        let (from, until) = (
            cert.validity().not_before.timestamp(),
            cert.validity().not_after.timestamp(),
        );
        let (code, at) = match position {
            _ if from <= now && now <= until => continue,
            0 if now > until => ("expired", until),
            0 => ("not_yet_valid", from),
            _ if now > until => ("issuer_expired", until),
            _ => ("issuer_not_yet_valid", from),
        };
        return Some(Problem::of(code, name_of(cert.subject()), at * 1000));
    }
    let last = chain.last()?;
    if is_root(last) || issuer_in(last, roots).is_some() {
        return None;
    }
    let missing = name_of(certs.last()?.issuer());
    Some(Problem::of("chain_incomplete", missing, 0))
}

/// The issuers this system trusts.
pub fn system_roots() -> Vec<CertificateDer<'static>> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    return rustls_native_certs::load_native_certs().certs;
    #[cfg(any(target_os = "ios", target_os = "android"))]
    return Vec::new();
}

pub(super) fn parse<'a>(der: &'a CertificateDer<'_>) -> Option<X509Certificate<'a>> {
    x509_parser::parse_x509_certificate(der)
        .ok()
        .map(|(_, cert)| cert)
}

fn is_root(der: &CertificateDer<'_>) -> bool {
    parse(der).is_some_and(|cert| cert.subject() == cert.issuer())
}

/// Which of `candidates` signed `der`. A root signed itself, so nothing more is
/// looked for above it.
fn issuer_in(der: &CertificateDer<'_>, candidates: &[CertificateDer<'_>]) -> Option<usize> {
    use x509_parser::error::X509Error;
    let cert = parse(der)?;
    if is_root(der) {
        return None;
    }
    candidates.iter().position(|candidate| {
        parse(candidate).is_some_and(|issuer| {
            issuer.subject() == cert.issuer()
                && match cert.verify_signature(Some(issuer.public_key())) {
                    // An algorithm this check does not know, clients may.
                    Ok(()) | Err(X509Error::SignatureUnsupportedAlgorithm) => true,
                    Err(_) => false,
                }
        })
    })
}

/// How an administrator knows a subject or an issuer.
pub(super) fn name_of(name: &X509Name<'_>) -> String {
    let common = name.iter_common_name().next();
    let named = common.or_else(|| name.iter_organization().next());
    named
        .and_then(|part| part.as_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| name.to_string())
}
