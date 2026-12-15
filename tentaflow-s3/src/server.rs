//! TCP listener with optional TLS (rustls, TLS 1.2 + 1.3, AEAD suites only)
//! serving an s3s service over HTTP/1.1 (hyper).

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use s3s::service::S3Service;
use s3s::{HttpError, HttpResponse};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

use crate::error::{Error, Result};

/// rustls crypto provider. `ring` is the product choice (as in tentaflow-core);
/// `aws-lc-rs` exists only behind the `bench-aws-lc` feature for measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsProvider {
    Ring,
    #[cfg(feature = "bench-aws-lc")]
    AwsLc,
}

pub fn tls_config(
    cert_pem: &Path,
    key_pem: &Path,
    provider: TlsProvider,
) -> Result<Arc<rustls::ServerConfig>> {
    let certs = CertificateDer::pem_file_iter(cert_pem)
        .map_err(|e| Error::Internal(format!("certificate {}: {e}", cert_pem.display())))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::Internal(format!("certificate {}: {e}", cert_pem.display())))?;
    let key = PrivateKeyDer::from_pem_file(key_pem)
        .map_err(|e| Error::Internal(format!("private key {}: {e}", key_pem.display())))?;
    let provider = match provider {
        TlsProvider::Ring => rustls::crypto::ring::default_provider(),
        #[cfg(feature = "bench-aws-lc")]
        TlsProvider::AwsLc => rustls::crypto::aws_lc_rs::default_provider(),
    };
    // The default suites of both providers are AEAD only (AES-GCM, ChaCha20-Poly1305).
    let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| Error::Internal(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| Error::Internal(e.to_string()))?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

pub struct ServerOptions {
    pub tls: Option<Arc<rustls::ServerConfig>>,
    /// Time allowed to receive request headers (slowloris guard).
    pub header_read_timeout: Duration,
    /// Max bytes of buffered request head.
    pub max_header_bytes: usize,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            tls: None,
            header_read_timeout: Duration::from_secs(30),
            max_header_bytes: 64 * 1024,
        }
    }
}

/// Front guard in front of s3s. s3s 0.17.0 serves a request with several
/// `Authorization` headers as anonymous (fixed on its `main`, #934); such a
/// request is refused here before it reaches s3s.
#[derive(Clone)]
pub struct GuardedService {
    inner: S3Service,
}

impl GuardedService {
    pub fn new(inner: S3Service) -> Self {
        Self { inner }
    }
}

impl hyper::service::Service<http::Request<hyper::body::Incoming>> for GuardedService {
    type Response = HttpResponse;
    type Error = HttpError;
    type Future = futures::future::BoxFuture<'static, std::result::Result<HttpResponse, HttpError>>;

    fn call(&self, req: http::Request<hyper::body::Incoming>) -> Self::Future {
        if req
            .headers()
            .get_all(http::header::AUTHORIZATION)
            .iter()
            .count()
            > 1
        {
            let err = s3s::S3Error::with_message(
                s3s::S3ErrorCode::InvalidArgument,
                "Only one Authorization header is allowed.",
            );
            return Box::pin(async move {
                err.to_http_response().map_err(|e| {
                    HttpError::from_std_error(Box::new(std::io::Error::other(e.to_string())))
                })
            });
        }
        hyper::service::Service::call(&self.inner, req)
    }
}

/// Serves until `shutdown` turns true.
pub async fn serve(
    listener: TcpListener,
    service: S3Service,
    opts: ServerOptions,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let service = GuardedService::new(service);
    let acceptor = opts.tls.clone().map(TlsAcceptor::from);
    let opts = Arc::new(opts);
    loop {
        let (tcp, peer): (tokio::net::TcpStream, SocketAddr) = tokio::select! {
            r = listener.accept() => match r {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("s3 accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = shutdown.changed() => {
                if *shutdown.borrow() { return Ok(()); }
                continue;
            }
        };
        let _ = tcp.set_nodelay(true);
        let service = service.clone();
        let acceptor = acceptor.clone();
        let opts = opts.clone();
        tokio::spawn(async move {
            let mut builder = hyper::server::conn::http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(opts.header_read_timeout)
                .max_buf_size(opts.max_header_bytes.max(8192))
                .keep_alive(true);
            let res = match acceptor {
                Some(acc) => {
                    match tokio::time::timeout(Duration::from_secs(10), acc.accept(tcp)).await {
                        Ok(Ok(tls)) => builder.serve_connection(TokioIo::new(tls), service).await,
                        Ok(Err(e)) => {
                            tracing::debug!(%peer, "s3 TLS handshake failed: {e}");
                            return;
                        }
                        Err(_) => return,
                    }
                }
                None => builder.serve_connection(TokioIo::new(tcp), service).await,
            };
            if let Err(e) = res {
                tracing::debug!(%peer, "s3 connection ended: {e}");
            }
        });
    }
}
