// =============================================================================
// File: bus/bridge/tls.rs - the TLS client configuration of a bridge
// =============================================================================
// PLAN-M5-MOSTKI sections 3.4 and 12.2: every `ClientConfig` is built with
// `builder_with_provider(ring)` (rustls 0.23 has both `ring` and `aws-lc-rs`
// in the tree, and a process default is not guaranteed), TLS 1.2 is the floor,
// and there is NO "do not verify" option: instead of switching verification
// off a bridge can pin the SPKI of the server certificate.
//
// Trust anchors: the custom CA of the bridge, and/or the SPKI pin. A `server`
// mode with neither trusts the system roots (`rustls-native-certs`, read once
// and kept for ten minutes); a system store that holds no usable root is
// refused rather than silently trusting nothing.
// =============================================================================

use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{ring, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::model::BridgeSecret;

/// A certificate this close to its end is reported as about to expire.
pub const EXPIRY_WARNING_MS: i64 = 14 * 24 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TlsError {
    #[error("tls: {0}")]
    Invalid(String),
    #[error("tls: no trust anchor: the system store holds no usable root; set a CA certificate or a SPKI pin")]
    NoTrustAnchor,
}

fn invalid(msg: impl Into<String>) -> TlsError {
    TlsError::Invalid(msg.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsMode {
    Off,
    Server,
    Mutual,
}

/// The `tls` section of a bridge, parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsSettings {
    pub mode: TlsMode,
    pub ca_pem: Option<String>,
    pub client_cert_pem: Option<String>,
    pub server_name: Option<String>,
    pub pin_sha256: Option<[u8; 32]>,
    /// `min_version` "1.3" allows TLS 1.3 only; anything else TLS 1.2 and 1.3.
    pub tls13_only: bool,
}

impl TlsSettings {
    pub fn from_json(tls: &Map<String, Value>) -> Result<Self, TlsError> {
        let text = |key: &str| {
            tls.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let mode = match tls.get("mode").and_then(Value::as_str).unwrap_or("off") {
            "off" => TlsMode::Off,
            "server" => TlsMode::Server,
            "mutual" => TlsMode::Mutual,
            other => return Err(invalid(format!("unknown mode '{other}'"))),
        };
        let mut tls13_only = false;
        if let Some(min) = tls.get("min_version") {
            match min.as_str() {
                Some("1.2") => {}
                Some("1.3") => tls13_only = true,
                _ => return Err(invalid("min_version must be 1.2 or 1.3")),
            }
        }
        Ok(Self {
            mode,
            ca_pem: text("ca_pem"),
            client_cert_pem: text("client_cert_pem"),
            server_name: text("server_name"),
            pin_sha256: text("pin_sha256").map(|p| parse_pin(&p)).transpose()?,
            tls13_only,
        })
    }
}

/// `sha256/<hex>`, `<hex>` or colon separated hex of the 32-byte SPKI digest.
pub fn parse_pin(text: &str) -> Result<[u8; 32], TlsError> {
    let hex: String = text
        .trim()
        .trim_start_matches("sha256/")
        .chars()
        .filter(|c| *c != ':')
        .collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid("pin_sha256 must be 64 hex characters"));
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
            .map_err(|_| invalid("pin_sha256 is not hex"))?;
    }
    Ok(out)
}

/// SHA-256 of the SubjectPublicKeyInfo of a certificate.
pub fn spki_pin(cert: &CertificateDer<'_>) -> Result<[u8; 32], TlsError> {
    let (_, parsed) = x509_parser::parse_x509_certificate(cert.as_ref())
        .map_err(|e| invalid(format!("certificate does not parse: {e}")))?;
    Ok(Sha256::digest(parsed.tbs_certificate.subject_pki.raw).into())
}

/// `notAfter` of a certificate in epoch milliseconds.
pub fn not_after_ms(cert: &CertificateDer<'_>) -> Result<i64, TlsError> {
    let (_, parsed) = x509_parser::parse_x509_certificate(cert.as_ref())
        .map_err(|e| invalid(format!("certificate does not parse: {e}")))?;
    Ok(parsed.validity().not_after.timestamp() * 1000)
}

pub fn expires_soon(not_after_ms: i64, now_ms: i64) -> bool {
    not_after_ms - now_ms < EXPIRY_WARNING_MS
}

/// What `build_client_config` makes.
#[derive(Clone)]
pub struct TlsBuilt {
    pub config: Arc<ClientConfig>,
    /// Host name to verify the server certificate against, when the bridge
    /// overrides the connection host.
    pub server_name: Option<String>,
    /// Earliest `notAfter` of the client certificate and the custom CAs.
    pub earliest_not_after_ms: Option<i64>,
    verifier: Arc<dyn ServerCertVerifier>,
}

impl TlsBuilt {
    /// The configuration for a connection that is made to a resolved address
    /// but must prove the identity of `verify_name`: the transport is told an
    /// IP address (the one `addr_guard` approved), the certificate is checked
    /// against the name of the host (or the bridge's `server_name`) instead.
    pub fn config_for_name(&self, verify_name: &str) -> Result<Arc<ClientConfig>, TlsError> {
        let name = ServerName::try_from(verify_name.to_string())
            .map_err(|_| invalid("the server name is not a valid DNS name or address"))?;
        let mut config = (*self.config).clone();
        config
            .dangerous()
            .set_certificate_verifier(Arc::new(FixedName {
                inner: self.verifier.clone(),
                name,
            }));
        Ok(Arc::new(config))
    }
}

/// Verifies the certificate against a fixed name whatever name the transport
/// presents (see `TlsBuilt::config_for_name`).
#[derive(Debug)]
struct FixedName {
    inner: Arc<dyn ServerCertVerifier>,
    name: ServerName<'static>,
}

impl ServerCertVerifier for FixedName {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _presented_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.inner
            .verify_server_cert(end_entity, intermediates, &self.name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

impl std::fmt::Debug for TlsBuilt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsBuilt")
            .field("server_name", &self.server_name)
            .field("earliest_not_after_ms", &self.earliest_not_after_ms)
            .finish_non_exhaustive()
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

fn parse_certs(pem: &str, what: &str) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let certs: Vec<_> = rustls_pemfile::certs(&mut pem.as_bytes())
        .collect::<Result<_, _>>()
        .map_err(|e| invalid(format!("{what} is not valid PEM: {e}")))?;
    if certs.is_empty() {
        return Err(invalid(format!("{what} holds no certificate")));
    }
    Ok(certs)
}

/// The verifier of a bridge: the chain and name check of webpki when there is
/// a CA, and the SPKI pin of the end-entity certificate when there is one.
/// With a pin and no CA the pin IS the trust, the handshake signature is still
/// verified against the pinned key.
#[derive(Debug)]
struct BridgeVerifier {
    chain: Option<Arc<WebPkiServerVerifier>>,
    pin: Option<[u8; 32]>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for BridgeVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(chain) = &self.chain {
            chain.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)?;
        }
        if let Some(pin) = &self.pin {
            let actual = spki_pin(end_entity)
                .map_err(|_| rustls::Error::General("server certificate does not parse".into()))?;
            if &actual != pin {
                return Err(rustls::Error::General(
                    "server certificate does not match the pinned key".into(),
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// How long the system trust store is reused before it is read again.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const SYSTEM_ROOTS_TTL: Duration = Duration::from_secs(10 * 60);

/// The roots of the operating system (corporate CAs included). Reading them
/// can take a while (the macOS keychain), so the result is kept for a few
/// minutes; certificates that do not parse are skipped. The cache lock is not
/// held while the store is read (two callers at the same moment may both read
/// it; the later result replaces the earlier). Callers are on the blocking
/// pool (`supervisor::build_connection`, the connection test).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn system_roots() -> Arc<RootCertStore> {
    static CACHE: parking_lot::Mutex<Option<(Instant, Arc<RootCertStore>)>> =
        parking_lot::Mutex::new(None);
    if let Some((at, roots)) = CACHE.lock().as_ref() {
        if at.elapsed() < SYSTEM_ROOTS_TTL {
            return roots.clone();
        }
    }
    let loaded = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    let (added, ignored) = roots.add_parsable_certificates(loaded.certs);
    if ignored > 0 || !loaded.errors.is_empty() {
        tracing::debug!(
            added,
            ignored,
            errors = loaded.errors.len(),
            "bridges: some system root certificates were skipped"
        );
    }
    let roots = Arc::new(roots);
    *CACHE.lock() = Some((Instant::now(), roots.clone()));
    roots
}

/// Mobile builds have no bridges to external brokers (and no
/// `rustls-native-certs`): the store is empty, so a bridge that relies on
/// system roots is refused with `NoTrustAnchor`.
#[cfg(any(target_os = "ios", target_os = "android"))]
fn system_roots() -> Arc<RootCertStore> {
    Arc::new(RootCertStore::empty())
}

/// Builds the client configuration, or `None` for `mode = off`.
/// `client_key` is the private key of the client certificate (a secret).
pub fn build_client_config(
    settings: &TlsSettings,
    client_key: Option<&BridgeSecret>,
) -> Result<Option<TlsBuilt>, TlsError> {
    build_with_system_roots(settings, client_key, system_roots)
}

fn build_with_system_roots(
    settings: &TlsSettings,
    client_key: Option<&BridgeSecret>,
    system: impl FnOnce() -> Arc<RootCertStore>,
) -> Result<Option<TlsBuilt>, TlsError> {
    if settings.mode == TlsMode::Off {
        return Ok(None);
    }
    let provider = provider();
    let mut earliest: Option<i64> = None;
    let mut note_expiry = |not_after: i64| {
        earliest = Some(earliest.map_or(not_after, |e| e.min(not_after)));
    };

    let chain = match &settings.ca_pem {
        Some(ca_pem) => {
            let mut roots = RootCertStore::empty();
            for cert in parse_certs(ca_pem, "ca_pem")? {
                if let Ok(not_after) = not_after_ms(&cert) {
                    note_expiry(not_after);
                }
                roots
                    .add(cert)
                    .map_err(|e| invalid(format!("ca_pem: {e}")))?;
            }
            Some(
                WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
                    .build()
                    .map_err(|e| invalid(format!("ca_pem: {e}")))?,
            )
        }
        // Neither a CA nor a pin: the server must hold a certificate of a
        // public (or system-trusted) authority.
        None if settings.pin_sha256.is_none() => {
            let roots = system();
            if roots.is_empty() {
                return Err(TlsError::NoTrustAnchor);
            }
            Some(
                WebPkiServerVerifier::builder_with_provider(roots, provider.clone())
                    .build()
                    .map_err(|e| invalid(format!("system roots: {e}")))?,
            )
        }
        None => None,
    };
    let verifier: Arc<dyn ServerCertVerifier> = Arc::new(BridgeVerifier {
        chain,
        pin: settings.pin_sha256,
        provider: provider.clone(),
    });

    let versions: &[&'static rustls::SupportedProtocolVersion] = if settings.tls13_only {
        &[&rustls::version::TLS13]
    } else {
        &[&rustls::version::TLS12, &rustls::version::TLS13]
    };
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .map_err(|e| invalid(format!("protocol versions: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone());

    let config = if settings.mode == TlsMode::Mutual {
        let cert_pem = settings
            .client_cert_pem
            .as_deref()
            .ok_or_else(|| invalid("mutual TLS needs client_cert_pem"))?;
        let key =
            client_key.ok_or_else(|| invalid("mutual TLS needs the client_key_pem secret"))?;
        let chain = parse_certs(cert_pem, "client_cert_pem")?;
        if let Some(leaf) = chain.first() {
            if let Ok(not_after) = not_after_ms(leaf) {
                note_expiry(not_after);
            }
        }
        if key.expose().contains("BEGIN ENCRYPTED PRIVATE KEY") {
            return Err(invalid(
                "the client key is encrypted; encrypted keys are not supported, \
                 store it decrypted (openssl pkcs8 -topk8 -nocrypt)",
            ));
        }
        let key = rustls_pemfile::private_key(&mut key.expose().as_bytes())
            .map_err(|_| invalid("the client key is not valid PEM"))?
            .ok_or_else(|| invalid("the client key holds no private key"))?;
        builder
            .with_client_auth_cert(chain, key)
            .map_err(|e| invalid(format!("client certificate: {e}")))?
    } else {
        builder.with_no_client_auth()
    };

    Ok(Some(TlsBuilt {
        config: Arc::new(config),
        server_name: settings.server_name.clone(),
        earliest_not_after_ms: earliest,
        verifier,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::PrivateKeyDer;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    struct TestPki {
        cert_pem: String,
        cert_der: CertificateDer<'static>,
        key_pem: String,
    }

    fn pki(name: &str) -> TestPki {
        let certified = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
        TestPki {
            cert_pem: certified.cert.pem(),
            cert_der: certified.cert.der().clone(),
            key_pem: certified.signing_key.serialize_pem(),
        }
    }

    async fn serve_once(
        server: &TestPki,
        versions: &[&'static rustls::SupportedProtocolVersion],
    ) -> u16 {
        let key = PrivateKeyDer::try_from(
            rustls_pemfile::private_key(&mut server.key_pem.as_bytes())
                .unwrap()
                .unwrap()
                .secret_der()
                .to_vec(),
        )
        .unwrap();
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![server.cert_der.clone()], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((sock, _)) = listener.accept().await {
                if let Ok(mut tls) = acceptor.accept(sock).await {
                    let mut buf = [0u8; 4];
                    let _ = tls.read_exact(&mut buf).await;
                    let _ = tls.write_all(b"pong").await;
                    let _ = tls.shutdown().await;
                }
            }
        });
        port
    }

    async fn handshake(built: &TlsBuilt, port: u16, name: &str) -> Result<String, String> {
        let connector = tokio_rustls::TlsConnector::from(built.config.clone());
        let sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let name = ServerName::try_from(name.to_string()).unwrap();
        let mut tls = connector
            .connect(name, sock)
            .await
            .map_err(|e| e.to_string())?;
        tls.write_all(b"ping").await.map_err(|e| e.to_string())?;
        let mut buf = [0u8; 4];
        tls.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn settings(mode: &str, extra: Value) -> TlsSettings {
        let mut map = Map::new();
        map.insert("mode".into(), Value::String(mode.into()));
        if let Value::Object(extra) = extra {
            map.extend(extra);
        }
        TlsSettings::from_json(&map).unwrap()
    }

    #[test]
    fn off_builds_nothing_and_unknown_mode_is_refused() {
        assert!(build_client_config(&settings("off", Value::Null), None)
            .unwrap()
            .is_none());
        let mut map = Map::new();
        map.insert("mode".into(), Value::String("insecure".into()));
        assert!(TlsSettings::from_json(&map).is_err());
        let mut map = Map::new();
        map.insert("min_version".into(), Value::String("1.0".into()));
        assert!(TlsSettings::from_json(&map).is_err());
    }

    #[test]
    fn server_mode_without_a_ca_or_pin_trusts_the_system_roots_and_needs_some() {
        let empty = || Arc::new(RootCertStore::empty());
        assert_eq!(
            build_with_system_roots(&settings("server", Value::Null), None, empty).unwrap_err(),
            TlsError::NoTrustAnchor
        );
        let one = || {
            let mut roots = RootCertStore::empty();
            roots.add(pki("root.example").cert_der).unwrap();
            Arc::new(roots)
        };
        assert!(
            build_with_system_roots(&settings("server", Value::Null), None, one)
                .unwrap()
                .is_some()
        );
        // A CA or a pin of the bridge never consults the system store.
        let never = || -> Arc<RootCertStore> { unreachable!("the system store is not read") };
        let server = pki("localhost");
        build_with_system_roots(
            &settings("server", serde_json::json!({ "ca_pem": server.cert_pem })),
            None,
            never,
        )
        .unwrap();
        build_with_system_roots(
            &settings(
                "server",
                serde_json::json!({ "pin_sha256": "00".repeat(32) }),
            ),
            None,
            never,
        )
        .unwrap();
    }

    #[tokio::test]
    async fn a_connection_to_an_address_is_verified_against_the_host_name() {
        let server = pki("localhost");
        let built = build_client_config(
            &settings("server", serde_json::json!({ "ca_pem": server.cert_pem })),
            None,
        )
        .unwrap()
        .unwrap();
        // The transport names the IP address; the certificate must still be
        // the one of the host.
        let for_host = built.config_for_name("localhost").unwrap();
        let ok = TlsBuilt {
            config: for_host,
            ..built.clone()
        };
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert_eq!(handshake(&ok, port, "127.0.0.1").await.unwrap(), "pong");

        let wrong = TlsBuilt {
            config: built.config_for_name("other.example").unwrap(),
            ..built.clone()
        };
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert!(handshake(&wrong, port, "127.0.0.1").await.is_err());
        // Without the override the IP address is not in the certificate.
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert!(handshake(&built, port, "127.0.0.1").await.is_err());
    }

    #[test]
    fn an_encrypted_client_key_is_refused_with_a_plain_message() {
        let server = pki("localhost");
        let client = pki("client");
        let key = BridgeSecret::new(
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"
                .to_string(),
        );
        let err = build_client_config(
            &settings(
                "mutual",
                serde_json::json!({ "ca_pem": server.cert_pem, "client_cert_pem": client.cert_pem }),
            ),
            Some(&key),
        )
        .unwrap_err();
        assert!(err.to_string().contains("encrypted"), "{err}");
    }

    #[test]
    fn pin_parsing_accepts_hex_forms_and_rejects_the_rest() {
        let hex = "ab".repeat(32);
        assert_eq!(parse_pin(&hex).unwrap(), [0xab; 32]);
        assert_eq!(parse_pin(&format!("sha256/{hex}")).unwrap(), [0xab; 32]);
        let colons = vec!["AB"; 32].join(":");
        assert_eq!(parse_pin(&colons).unwrap(), [0xab; 32]);
        assert!(parse_pin("abcd").is_err());
        assert!(parse_pin(&"zz".repeat(32)).is_err());
    }

    #[tokio::test]
    async fn a_custom_ca_handshake_succeeds_with_the_right_name_only() {
        let server = pki("localhost");
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        let built = build_client_config(
            &settings("server", serde_json::json!({ "ca_pem": server.cert_pem })),
            None,
        )
        .unwrap()
        .unwrap();
        assert_eq!(handshake(&built, port, "localhost").await.unwrap(), "pong");

        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert!(
            handshake(&built, port, "other.example").await.is_err(),
            "a certificate for another name is refused"
        );
    }

    #[tokio::test]
    async fn the_spki_pin_decides_when_there_is_no_ca() {
        let server = pki("localhost");
        let pin = hex_of(&spki_pin(&server.cert_der).unwrap());
        let good = build_client_config(
            &settings("server", serde_json::json!({ "pin_sha256": pin })),
            None,
        )
        .unwrap()
        .unwrap();
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert_eq!(handshake(&good, port, "localhost").await.unwrap(), "pong");

        let bad = build_client_config(
            &settings(
                "server",
                serde_json::json!({ "pin_sha256": "00".repeat(32) }),
            ),
            None,
        )
        .unwrap()
        .unwrap();
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        let err = handshake(&bad, port, "localhost").await.unwrap_err();
        assert!(err.contains("pinned"), "{err}");
    }

    #[tokio::test]
    async fn a_pin_on_top_of_a_ca_must_match_as_well() {
        let server = pki("localhost");
        let built = build_client_config(
            &settings(
                "server",
                serde_json::json!({ "ca_pem": server.cert_pem, "pin_sha256": "11".repeat(32) }),
            ),
            None,
        )
        .unwrap()
        .unwrap();
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert!(handshake(&built, port, "localhost").await.is_err());
    }

    #[tokio::test]
    async fn tls_1_2_is_the_floor_and_the_provider_is_ring() {
        let server = pki("localhost");
        let built = build_client_config(
            &settings("server", serde_json::json!({ "ca_pem": server.cert_pem })),
            None,
        )
        .unwrap()
        .unwrap();
        // A TLS 1.2 only server is reachable ...
        let port = serve_once(&server, &[&rustls::version::TLS12]).await;
        assert_eq!(handshake(&built, port, "localhost").await.unwrap(), "pong");
        // ... and the configuration was built from the explicit ring provider
        // (it would have panicked on the process default otherwise).
        assert!(built.config.crypto_provider().cipher_suites.len() > 3);
    }

    #[tokio::test]
    async fn min_version_1_3_refuses_a_tls_1_2_only_server() {
        let server = pki("localhost");
        let built = build_client_config(
            &settings(
                "server",
                serde_json::json!({ "ca_pem": server.cert_pem, "min_version": "1.3" }),
            ),
            None,
        )
        .unwrap()
        .unwrap();
        let port = serve_once(&server, &[&rustls::version::TLS12]).await;
        assert!(handshake(&built, port, "localhost").await.is_err());
        let port = serve_once(&server, &[&rustls::version::TLS13]).await;
        assert_eq!(handshake(&built, port, "localhost").await.unwrap(), "pong");
    }

    #[test]
    fn mutual_tls_needs_the_certificate_and_the_key_secret() {
        let server = pki("localhost");
        let client = pki("client");
        let base = serde_json::json!({ "ca_pem": server.cert_pem });
        assert!(build_client_config(&settings("mutual", base.clone()), None).is_err());
        let with_cert = serde_json::json!({
            "ca_pem": server.cert_pem, "client_cert_pem": client.cert_pem
        });
        assert!(build_client_config(&settings("mutual", with_cert.clone()), None).is_err());
        let key = BridgeSecret::new(client.key_pem.clone());
        let built = build_client_config(&settings("mutual", with_cert), Some(&key))
            .unwrap()
            .unwrap();
        assert!(built.earliest_not_after_ms.is_some());
        let garbage = BridgeSecret::new("not a key".to_string());
        assert!(build_client_config(
            &settings(
                "mutual",
                serde_json::json!({ "ca_pem": server.cert_pem, "client_cert_pem": client.cert_pem })
            ),
            Some(&garbage)
        )
        .is_err());
    }

    #[test]
    fn expiry_warning_starts_fourteen_days_before() {
        let now = 1_000_000_000_000;
        assert!(expires_soon(now + 13 * 24 * 3_600_000, now));
        assert!(!expires_soon(now + 15 * 24 * 3_600_000, now));
        assert!(expires_soon(now - 1, now));
    }

    fn hex_of(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
