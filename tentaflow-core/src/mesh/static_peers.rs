// =============================================================================
// File: mesh/static_peers.rs
// Purpose: tells which server stands at a `[mesh] static_peers` address. An
//          administrator knows the addresses of the servers and not their
//          identities, and iroh dials an identity. A server proves its identity
//          in the first half of the QUIC handshake, so the finder starts one,
//          reads the key and drops the connection: nothing of the mesh is
//          exchanged and neither side trusts the other because of it.
// =============================================================================

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};
use iroh::EndpointId;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::ResolvesClientCert;
use rustls::crypto::{verify_tls13_signature_with_raw_key, WebPkiSupportedAlgorithms};
use rustls::pki_types::{alg_id, CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::sign::{public_key_to_spki, CertifiedKey};
use rustls::{DigitallySignedStruct, SignatureScheme};

use crate::net::iroh::ALPN_MESH;

/// How long one address may take to answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) struct PeerFinder {
    v4: Option<noq::Endpoint>,
    v6: Option<noq::Endpoint>,
}

impl PeerFinder {
    /// `bind` is the address the mesh listens on: when an administrator pinned
    /// it to one interface, this traffic leaves through that interface too.
    pub(crate) fn new(bind: IpAddr) -> Result<Self> {
        let open = |ip: IpAddr| noq::Endpoint::client(SocketAddr::new(ip, 0));
        let (v4, v6) = match bind {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED) => (
                Some(open(bind)?),
                // A host without IPv6 is an ordinary one.
                open(Ipv6Addr::UNSPECIFIED.into()).ok(),
            ),
            IpAddr::V4(_) => (Some(open(bind)?), None),
            IpAddr::V6(_) => (None, Some(open(bind)?)),
        };
        Ok(Self { v4, v6 })
    }

    /// The server at `address` (`host:port`) and the IP address it answered on.
    pub(crate) async fn identify(&self, address: &str) -> Result<(EndpointId, SocketAddr)> {
        let mut last = None;
        for socket in tokio::net::lookup_host(address)
            .await
            .context("the address is not a known `host:port`")?
        {
            match self.ask(socket).await {
                Ok(id) => return Ok((id, socket)),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("the name has no address")))
    }

    async fn ask(&self, socket: SocketAddr) -> Result<EndpointId> {
        let endpoint = if socket.is_ipv4() { &self.v4 } else { &self.v6 };
        let endpoint = endpoint
            .as_ref()
            .with_context(|| format!("this server does not use the network of {socket}"))?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let reader = Arc::new(IdentityReader {
            algorithms: provider.signature_verification_algorithms,
            seen: OnceLock::new(),
        });
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(reader.clone())
            .with_client_cert_resolver(reader.clone());
        tls.alpn_protocols = vec![ALPN_MESH.to_vec()];
        let quic = noq::crypto::rustls::QuicClientConfig::try_from(tls)?;
        // The server picks its key without looking at the name.
        let connecting = endpoint.connect_with(
            noq::ClientConfig::new(Arc::new(quic)),
            socket,
            "peer.invalid",
        )?;
        let outcome = tokio::time::timeout(ANSWER_TIMEOUT, connecting).await;
        if let Some(id) = reader.seen.get() {
            return Ok(*id);
        }
        match outcome {
            Ok(Err(e)) => Err(anyhow::anyhow!("{socket}: {e}")),
            _ => Err(anyhow::anyhow!("{socket} does not answer")),
        }
    }
}

/// Reads the key of the server, checks that the server holds it, and ends the
/// handshake there.
#[derive(Debug)]
struct IdentityReader {
    algorithms: WebPkiSupportedAlgorithms,
    seen: OnceLock<EndpointId>,
}

/// The identity in the raw public key an iroh server presents.
fn identity_of(spki: &[u8]) -> Option<EndpointId> {
    let key: &[u8; 32] = spki.last_chunk()?;
    (public_key_to_spki(&alg_id::ED25519, key).as_ref() == spki)
        .then(|| EndpointId::from_bytes(key).ok())
        .flatten()
}

impl ServerCertVerifier for IdentityReader {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // Any server may answer: which one it is, is the question.
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::PeerIncompatible::Tls12NotOffered.into())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let spki = SubjectPublicKeyInfoDer::from(cert.as_ref());
        verify_tls13_signature_with_raw_key(message, &spki, dss, &self.algorithms)?;
        if let Some(id) = identity_of(cert) {
            let _ = self.seen.set(id);
        }
        Err(rustls::Error::General(
            "the identity is all we came for".into(),
        ))
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// A mesh server talks only to clients that offer a raw public key. Ours is
/// never asked for: the handshake ends before that.
impl ResolvesClientCert for IdentityReader {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        None
    }

    fn only_raw_public_keys(&self) -> bool {
        true
    }

    fn has_certs(&self) -> bool {
        false
    }
}
