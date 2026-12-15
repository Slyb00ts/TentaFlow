//! TCP listener with optional TLS (rustls, TLS 1.2 + 1.3, AEAD suites only)
//! serving an s3s service over HTTP/1.1 (hyper).

use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use hyper_util::rt::{TokioIo, TokioTimer};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use s3s::service::S3Service;
use s3s::{HttpError, HttpResponse};
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tokio_rustls::TlsAcceptor;

use crate::access::AccessSlot;
use crate::error::{Error, Result};
use crate::platform::{AccessRecord, Platform};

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
    /// Open connections per listener; further accepts wait (plan §7.2).
    pub max_connections: usize,
    /// On shutdown: how long open connections may finish their request.
    pub shutdown_grace: Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            tls: None,
            header_read_timeout: Duration::from_secs(30),
            max_header_bytes: 64 * 1024,
            max_connections: 4096,
            shutdown_grace: Duration::from_secs(10),
        }
    }
}

/// Front of s3s for one connection: refuses ambiguous requests, admits the
/// request into the access log and records it when the response ends.
///
/// s3s 0.17.0 serves a request with several `Authorization` headers as
/// anonymous (fixed on its `main`, #934); such a request is refused here
/// before it reaches s3s.
#[derive(Clone)]
pub struct GuardedService {
    inner: S3Service,
    platform: Arc<dyn Platform>,
    peer: Option<SocketAddr>,
}

impl GuardedService {
    pub fn new(inner: S3Service, platform: Arc<dyn Platform>, peer: Option<SocketAddr>) -> Self {
        Self {
            inner,
            platform,
            peer,
        }
    }
}

fn error_response(code: s3s::S3ErrorCode, msg: &'static str) -> Result<HttpResponse, HttpError> {
    s3s::S3Error::with_message(code, msg)
        .to_http_response()
        .map_err(|e| HttpError::from_std_error(Box::new(std::io::Error::other(e.to_string()))))
}

/// Access key named by the request's credential (header or presigned query),
/// known before s3s verifies the signature.
fn credential_key(req: &http::Request<hyper::body::Incoming>) -> Option<String> {
    let from = |s: &str| {
        let s = &s[s.find("Credential=")? + "Credential=".len()..];
        let end = s.find(['/', ',', '&', ' ', '%']).unwrap_or(s.len());
        (end > 0).then(|| s[..end].to_string())
    };
    if let Some(h) = req.headers().get(http::header::AUTHORIZATION) {
        return h.to_str().ok().and_then(from);
    }
    let q = req.uri().query()?;
    q.split('&')
        .find_map(|kv| kv.strip_prefix("X-Amz-Credential="))
        .and_then(|v| {
            let end = v.find("%2F").or_else(|| v.find('/')).unwrap_or(v.len());
            (end > 0).then(|| v[..end].to_string())
        })
}

fn declared_length(req: &http::Request<hyper::body::Incoming>) -> u64 {
    let h = req.headers();
    h.get("x-amz-decoded-content-length")
        .or_else(|| h.get(http::header::CONTENT_LENGTH))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// `<Code>..</Code>` of an S3 error document.
fn error_code(body: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(body).ok()?;
    let from = s.find("<Code>")? + "<Code>".len();
    let to = from + s[from..].find("</Code>")?;
    Some(s[from..to].to_string())
}

/// Builds the access record when dropped: at the end of the response body,
/// or when the connection goes away before that.
struct Finish {
    platform: Arc<dyn Platform>,
    rec: Option<AccessRecord>,
    slot: Arc<AccessSlot>,
    started: Instant,
    bytes_out: u64,
}

impl Drop for Finish {
    fn drop(&mut self) {
        if let Some(mut rec) = self.rec.take() {
            let d = self.slot.snapshot();
            rec.access_key = d.access_key;
            rec.owner_id = d.owner_id;
            rec.operation = d.operation;
            rec.bucket = d.bucket;
            rec.key = d.key;
            rec.bytes_out = self.bytes_out;
            rec.duration_us = self.started.elapsed().as_micros() as u64;
            self.platform.record_access(rec);
        }
    }
}

/// Response body that counts what it hands to hyper.
struct CountingBody {
    inner: s3s::Body,
    finish: Finish,
}

impl hyper::body::Body for CountingBody {
    type Data = bytes::Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let this = &mut *self;
        let poll = Pin::new(&mut this.inner).poll_frame(cx);
        if let Poll::Ready(Some(Ok(frame))) = &poll {
            if let Some(d) = frame.data_ref() {
                this.finish.bytes_out += d.len() as u64;
            }
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

impl hyper::service::Service<http::Request<hyper::body::Incoming>> for GuardedService {
    type Response = HttpResponse;
    type Error = HttpError;
    type Future = futures::future::BoxFuture<'static, std::result::Result<HttpResponse, HttpError>>;

    fn call(&self, mut req: http::Request<hyper::body::Incoming>) -> Self::Future {
        if req
            .headers()
            .get_all(http::header::AUTHORIZATION)
            .iter()
            .count()
            > 1
        {
            return Box::pin(async {
                error_response(
                    s3s::S3ErrorCode::InvalidArgument,
                    "Only one Authorization header is allowed.",
                )
            });
        }
        if !self.platform.access_admit() {
            return Box::pin(async {
                error_response(
                    s3s::S3ErrorCode::SlowDown,
                    "The access log is full; please retry.",
                )
            });
        }
        let started = Instant::now();
        let mut id = [0u8; 8];
        let _ = getrandom::fill(&mut id);
        let request_id = hex::encode_upper(id);
        let slot = Arc::new(AccessSlot::default());
        if let Some(ak) = credential_key(&req) {
            slot.set_access_key(ak);
        }
        let rec = AccessRecord {
            time_ms: crate::store::volume::now_ms(),
            request_id: request_id.clone(),
            access_key: None,
            owner_id: None,
            operation: None,
            bucket: None,
            key: None,
            status: 0,
            error_code: None,
            bytes_in: declared_length(&req),
            bytes_out: 0,
            duration_us: 0,
            remote_ip: self.peer.map(|p| p.ip()),
            user_agent: req
                .headers()
                .get(http::header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.chars().take(256).collect()),
        };
        req.extensions_mut().insert(slot.clone());
        let mut finish = Finish {
            platform: self.platform.clone(),
            rec: Some(rec),
            slot,
            started,
            bytes_out: 0,
        };
        let fut = hyper::service::Service::call(&self.inner, req);
        Box::pin(async move {
            let resp = match fut.await {
                Ok(r) => r,
                Err(e) => {
                    if let Some(rec) = finish.rec.as_mut() {
                        rec.status = 500;
                    }
                    return Err(e);
                }
            };
            let (mut parts, mut body) = resp.into_parts();
            if let Ok(v) = http::HeaderValue::from_str(&request_id) {
                parts.headers.entry("x-amz-request-id").or_insert(v);
            }
            if let Some(rec) = finish.rec.as_mut() {
                rec.status = parts.status.as_u16();
                if parts.status.as_u16() >= 300 {
                    rec.error_code = body.bytes().as_deref().and_then(error_code);
                }
            }
            // A body held in memory: no stream to count, record now.
            if let Some(b) = body.bytes() {
                finish.bytes_out = b.len() as u64;
                drop(finish);
                return Ok(http::Response::from_parts(parts, body));
            }
            let inner = std::mem::take(&mut body);
            Ok(http::Response::from_parts(
                parts,
                s3s::Body::http_body(CountingBody { inner, finish }),
            ))
        })
    }
}

/// Serves until `shutdown` turns true.
pub async fn serve(
    listener: TcpListener,
    service: S3Service,
    platform: Arc<dyn Platform>,
    opts: ServerOptions,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    let acceptor = opts.tls.clone().map(TlsAcceptor::from);
    let connections = Arc::new(Semaphore::new(opts.max_connections.max(1)));
    let opts = Arc::new(opts);
    let mut open = tokio::task::JoinSet::new();
    loop {
        // Reap finished connections so the set does not grow.
        while open.try_join_next().is_some() {}
        let permit = tokio::select! {
            p = connections.clone().acquire_owned() => match p {
                Ok(p) => p,
                Err(_) => break,
            },
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
                continue;
            }
        };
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
                if *shutdown.borrow() { break; }
                continue;
            }
        };
        let _ = tcp.set_nodelay(true);
        let service = GuardedService::new(service.clone(), platform.clone(), Some(peer));
        let acceptor = acceptor.clone();
        let opts = opts.clone();
        let stop = shutdown.clone();
        open.spawn(async move {
            let _permit = permit;
            let res = match acceptor {
                Some(acc) => {
                    match tokio::time::timeout(Duration::from_secs(10), acc.accept(tcp)).await {
                        Ok(Ok(tls)) => serve_conn(TokioIo::new(tls), service, &opts, stop).await,
                        Ok(Err(e)) => {
                            tracing::debug!(%peer, "s3 TLS handshake failed: {e}");
                            return;
                        }
                        Err(_) => return,
                    }
                }
                None => serve_conn(TokioIo::new(tcp), service, &opts, stop).await,
            };
            if let Err(e) = res {
                tracing::debug!(%peer, "s3 connection ended: {e}");
            }
        });
    }
    // Stop accepting first (the port is free for a restart), then let the
    // open connections finish their request in flight; whatever is still
    // running after the grace period is cut.
    drop(listener);
    let drained = tokio::time::timeout(opts.shutdown_grace, async {
        while open.join_next().await.is_some() {}
    })
    .await;
    if drained.is_err() {
        open.shutdown().await;
    }
    Ok(())
}

/// One HTTP/1.1 connection; on shutdown it finishes the request in flight and
/// closes instead of keeping the connection alive.
async fn serve_conn<I>(
    io: I,
    service: GuardedService,
    opts: &ServerOptions,
    mut stop: watch::Receiver<bool>,
) -> std::result::Result<(), hyper::Error>
where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + Send + 'static,
{
    let mut builder = hyper::server::conn::http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(opts.header_read_timeout)
        .max_buf_size(opts.max_header_bytes.max(8192))
        .keep_alive(true);
    let conn = builder.serve_connection(io, service);
    tokio::pin!(conn);
    loop {
        if *stop.borrow() {
            conn.as_mut().graceful_shutdown();
            return conn.await;
        }
        tokio::select! {
            r = conn.as_mut() => return r,
            changed = stop.changed() => {
                if changed.is_err() {
                    // Sender gone: treat as shutdown.
                    conn.as_mut().graceful_shutdown();
                    return conn.await;
                }
            }
        }
    }
}
