// =============================================================================
// File: bus/bridge/tls.rs - the TLS configuration of a bridge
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
//
// A bridge that waits for others to connect (MLLP) is the server: the certificate
// and the key of the bridge are then its own, and `mutual` lets in only those whose
// certificate the custom CA signed.
// =============================================================================

use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{ring, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme};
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
    let mut expiry = Expiry::default();

    let chain = match &settings.ca_pem {
        Some(ca_pem) => {
            let roots = custom_roots(ca_pem, &mut expiry)?;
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

    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions(settings))
        .map_err(|e| invalid(format!("protocol versions: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone());

    let config = if settings.mode == TlsMode::Mutual {
        let (chain, key) = own_certificate(settings, client_key, &mut expiry)?;
        builder
            .with_client_auth_cert(chain, key)
            .map_err(|e| invalid(format!("certificate: {e}")))?
    } else {
        builder.with_no_client_auth()
    };

    Ok(Some(TlsBuilt {
        config: Arc::new(config),
        server_name: settings.server_name.clone(),
        earliest_not_after_ms: expiry.0,
        verifier,
    }))
}

/// The earliest `notAfter` of the certificates a configuration was made of.
#[derive(Default)]
struct Expiry(Option<i64>);

impl Expiry {
    fn note(&mut self, cert: &CertificateDer<'_>) {
        if let Ok(not_after) = not_after_ms(cert) {
            self.0 = Some(self.0.map_or(not_after, |earliest| earliest.min(not_after)));
        }
    }
}

fn custom_roots(ca_pem: &str, expiry: &mut Expiry) -> Result<RootCertStore, TlsError> {
    let mut roots = RootCertStore::empty();
    for cert in parse_certs(ca_pem, "ca_pem")? {
        expiry.note(&cert);
        roots
            .add(cert)
            .map_err(|e| invalid(format!("ca_pem: {e}")))?;
    }
    Ok(roots)
}

type Versions = &'static [&'static rustls::SupportedProtocolVersion];
static TLS_1_3: Versions = &[&rustls::version::TLS13];
static TLS_1_2_AND_1_3: Versions = &[&rustls::version::TLS12, &rustls::version::TLS13];

fn versions(settings: &TlsSettings) -> Versions {
    if settings.tls13_only {
        TLS_1_3
    } else {
        TLS_1_2_AND_1_3
    }
}

/// The certificate the bridge shows with its private key (a secret).
fn own_certificate(
    settings: &TlsSettings,
    key: Option<&BridgeSecret>,
    expiry: &mut Expiry,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), TlsError> {
    let cert_pem = settings
        .client_cert_pem
        .as_deref()
        .ok_or_else(|| invalid("this mode needs client_cert_pem"))?;
    let key = key.ok_or_else(|| invalid("this mode needs the client_key_pem secret"))?;
    let chain = parse_certs(cert_pem, "client_cert_pem")?;
    if let Some(leaf) = chain.first() {
        expiry.note(leaf);
    }
    if key.expose().contains("BEGIN ENCRYPTED PRIVATE KEY") {
        return Err(invalid(
            "the key is encrypted; encrypted keys are not supported, \
             store it decrypted (openssl pkcs8 -topk8 -nocrypt)",
        ));
    }
    let key = rustls_pemfile::private_key(&mut key.expose().as_bytes())
        .map_err(|_| invalid("the key is not valid PEM"))?
        .ok_or_else(|| invalid("the key holds no private key"))?;
    Ok((chain, key))
}

/// What `build_server_config` makes.
#[derive(Clone)]
pub struct ServerTls {
    pub config: Arc<ServerConfig>,
    /// Earliest `notAfter` of the certificate and the custom CAs.
    pub earliest_not_after_ms: Option<i64>,
}

/// Builds the configuration of a bridge others connect to, or `None` for `mode = off`.
/// In `mutual` only a certificate signed by `ca_pem` gets in.
pub fn build_server_config(
    settings: &TlsSettings,
    key: Option<&BridgeSecret>,
) -> Result<Option<ServerTls>, TlsError> {
    if settings.mode == TlsMode::Off {
        return Ok(None);
    }
    let provider = provider();
    let mut expiry = Expiry::default();
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(versions(settings))
        .map_err(|e| invalid(format!("protocol versions: {e}")))?;
    let builder = if settings.mode == TlsMode::Mutual {
        let ca_pem = settings
            .ca_pem
            .as_deref()
            .ok_or_else(|| invalid("mutual TLS needs ca_pem to know the others by"))?;
        let roots = Arc::new(custom_roots(ca_pem, &mut expiry)?);
        let verifier = WebPkiClientVerifier::builder_with_provider(roots, provider)
            .build()
            .map_err(|e| invalid(format!("ca_pem: {e}")))?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };
    let (chain, key) = own_certificate(settings, key, &mut expiry)?;
    let config = builder
        .with_single_cert(chain, key)
        .map_err(|e| invalid(format!("certificate: {e}")))?;
    Ok(Some(ServerTls {
        config: Arc::new(config),
        earliest_not_after_ms: expiry.0,
    }))
}

/// The TLS of a bridge on its side of the connection.
#[derive(Default)]
pub struct OwnSide {
    pub client: Option<TlsBuilt>,
    pub server: Option<ServerTls>,
}

impl OwnSide {
    pub fn build(
        settings: &TlsSettings,
        key: Option<&BridgeSecret>,
        listens: bool,
    ) -> Result<Self, TlsError> {
        Ok(if listens {
            Self {
                client: None,
                server: build_server_config(settings, key)?,
            }
        } else {
            Self {
                client: build_client_config(settings, key)?,
                server: None,
            }
        })
    }

    pub fn is_off(&self) -> bool {
        self.client.is_none() && self.server.is_none()
    }

    pub fn earliest_not_after_ms(&self) -> Option<i64> {
        let client = self
            .client
            .as_ref()
            .and_then(|tls| tls.earliest_not_after_ms);
        client.or_else(|| self.server.as_ref()?.earliest_not_after_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn hex_of(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
