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
use rustls::server::ResolvesServerCert;
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use s3s::service::S3Service;
use s3s::{HttpError, HttpResponse};
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tokio_rustls::TlsAcceptor;

use crate::access::{AccessSlot, Unserved};
use crate::authz::{ConnInfo, Decided};
use crate::error::{Error, Result};
use crate::forward::{
    is_create_bucket, path_bucket, ForwardRequest, Forwarded, HomeNote, Placement,
};
use crate::local::Own;
use crate::platform::{AccessRecord, Platform};
use crate::relay::Relay;
use crate::search;
use crate::sign;
use crate::store::cors::{CorsConfig, CorsRule};
use crate::store::Engine;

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
    let key = CertifiedKey::from_der(certs, key, &crypto(provider))
        .map_err(|e| Error::Internal(format!("certificate {}: {e}", cert_pem.display())))?;
    tls_config_with(Arc::new(SingleCertAndKey::from(key)), provider)
}

fn crypto(provider: TlsProvider) -> rustls::crypto::CryptoProvider {
    match provider {
        TlsProvider::Ring => rustls::crypto::ring::default_provider(),
        #[cfg(feature = "bench-aws-lc")]
        TlsProvider::AwsLc => rustls::crypto::aws_lc_rs::default_provider(),
    }
}

/// [`tls_config`] for a host that keeps the certificate itself and may change it
/// while the listener runs: `certificate` is asked at every handshake.
pub fn tls_config_with(
    certificate: Arc<dyn ResolvesServerCert>,
    provider: TlsProvider,
) -> Result<Arc<rustls::ServerConfig>> {
    // The default suites of both providers are AEAD only (AES-GCM, ChaCha20-Poly1305).
    let mut cfg = rustls::ServerConfig::builder_with_provider(Arc::new(crypto(provider)))
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| Error::Internal(e.to_string()))?
        .with_no_client_auth()
        .with_cert_resolver(certificate);
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// How long a request with a body may take to its access check: s3s reads up
/// to 8 KiB of one that names the service `sts` before it verifies the
/// signature. Bytes that come one at a time do not prolong it.
const UNSIGNED_BODY_WAIT: Duration = Duration::from_secs(10);

/// How long a GET or HEAD whose head does not say that it has no body (a
/// chunked one, or HTTP/2 without the end of the stream on the head) has to
/// show that its body is empty.
const EMPTY_BODY_WAIT: Duration = Duration::from_secs(10);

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
    /// How long a client may take nothing at all of an answer another node
    /// sends. Its unread answer holds room on the connection between the
    /// nodes that everybody else's requests share.
    pub client_stall: Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            tls: None,
            header_read_timeout: Duration::from_secs(30),
            max_header_bytes: 64 * 1024,
            max_connections: 4096,
            shutdown_grace: Duration::from_secs(10),
            client_stall: Duration::from_secs(60),
        }
    }
}

/// Front of s3s for one connection: refuses ambiguous requests, admits the
/// request into the access log and records it when the response ends. It
/// also answers CORS preflights (`OPTIONS`, which s3s does not route) and
/// adds the CORS headers of the bucket's rules to cross-origin responses.
///
/// s3s 0.17.0 serves a request with several `Authorization` headers as
/// anonymous (fixed on its `main`, #934); such a request, one signed in two
/// ways and a browser's form upload are refused here before they reach s3s
/// or another node ([`refused_at_the_door`]).
///
/// A request for a bucket another node of the instance keeps goes there
/// unread ([`crate::forward`]); that node serves it through
/// [`GuardedService::serve_forwarded`], which never passes it on again.
#[derive(Clone)]
pub struct GuardedService {
    inner: S3Service,
    engine: Arc<Engine>,
    platform: Arc<dyn Platform>,
    conn: ConnInfo,
    /// The forwarded answers of the client's connection.
    relay: Relay,
}

/// [`GuardedService::serve_forwarded`] did not serve the request: the bucket
/// is not here. Nothing of its body was read.
#[derive(Debug)]
pub struct NotHome {
    /// The node that keeps it, as far as this one knows.
    pub home: Option<String>,
}

impl GuardedService {
    /// `conn`: the client's connection (for a forwarded request the one it
    /// has with the entry node).
    pub fn new(inner: S3Service, engine: Arc<Engine>, conn: ConnInfo) -> Self {
        Self {
            inner,
            platform: engine.platform().clone(),
            engine,
            conn,
            relay: Relay::default(),
        }
    }

    /// Serves a client's request: here, or on the node that keeps its
    /// bucket.
    pub async fn serve(
        self,
        mut req: http::Request<s3s::Body>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        if let Some((code, why)) = refused_at_the_door(&req) {
            return error_response(code, why);
        }
        if let Some((code, why)) = without_body(&mut req).await {
            return error_response(code, why);
        }
        let request_id = new_request_id();
        if let Some(Own(bucket_id)) = req.extensions_mut().remove() {
            return self.serve_here(req, request_id, None, bucket_id).await;
        }
        if search::is_search(req.method(), req.uri()) {
            return self.search(req, request_id).await;
        }
        let Some(bucket) = path_bucket(req.uri()) else {
            return self.serve_here(req, request_id, None, None).await;
        };
        let mut place = self.platform.placement(&bucket).await;
        if matches!(place, Ok(Placement::Here)) && is_create_bucket(req.method(), req.uri()) {
            place = match self.platform.get_bucket(&bucket).await {
                Ok(None) => self.platform.place_new_bucket(&bucket).await,
                Ok(Some(_)) => Ok(Placement::Here),
                Err(e) => Err(e),
            };
        }
        if matches!(place, Ok(Placement::Here)) {
            return self.serve_here(req, request_id, None, None).await;
        }
        // The bucket this request is for, whatever the name means by the
        // time it is served (review S3-8-1-2 B3): it may wait for its turn,
        // and the other node may know better where the bucket is.
        let wanted = match &place {
            Ok(Placement::Node { bucket_id, .. }) => bucket_id.clone(),
            _ => None,
        };
        // The head alone answers a request the other node does not serve.
        let head = head_of(&req);
        let (parts, body) = req.into_parts();
        let mut request = Box::new(ForwardRequest {
            parts,
            body,
            conn: self.conn,
            request_id: request_id.clone(),
            bucket_id: wanted,
        });
        // A node that keeps the bucket no longer names the one that does:
        // asked at most once more.
        for _ in 0..2 {
            let node = match place {
                Ok(Placement::Here) => break,
                Ok(Placement::Node { node, .. }) => node,
                Ok(Placement::Unavailable(why)) => {
                    return self
                        .unserved(head, &bucket, request_id, Unserved::Unavailable, &why)
                        .await
                }
                Err(e) => {
                    let why = e.to_string();
                    return self
                        .unserved(head, &bucket, request_id, Unserved::of(&e), &why)
                        .await;
                }
            };
            match self.platform.forward(&node, *request).await {
                Ok(Forwarded::Response(resp)) => {
                    return Ok(resp.map(|body| self.relay.pass(body)));
                }
                Ok(Forwarded::NotHome {
                    home,
                    request: back,
                }) => {
                    request = back;
                    place = match home {
                        Some(h) if h != node => Ok(Placement::Node {
                            node: h,
                            bucket_id: request.bucket_id.clone(),
                        }),
                        _ => Ok(Placement::Here),
                    };
                }
                Err(e) => {
                    let why = e.to_string();
                    return self
                        .unserved(head, &bucket, request_id, Unserved::of(&e), &why)
                        .await;
                }
            }
        }
        let req = http::Request::from_parts(request.parts, request.body);
        self.serve_here(req, request_id, None, request.bucket_id)
            .await
    }

    /// A search in the buckets of every node: all of them look at the same
    /// time, each checks the caller itself, and the answers become one.
    async fn search(
        self,
        req: http::Request<s3s::Body>,
        request_id: String,
    ) -> std::result::Result<HttpResponse, HttpError> {
        let others = match self.platform.other_hosts().await {
            Ok(nodes) => nodes,
            Err(e) => {
                tracing::warn!(request_id, "s3: the other nodes were not read: {e}");
                return error_response(
                    s3s::S3ErrorCode::InternalError,
                    "We encountered an internal error.",
                );
            }
        };
        // A query that does not read is refused by the search itself.
        let limit = search::Query::parse(req.uri().query())
            .map(|(q, _)| q.limit())
            .unwrap_or_default();
        let theirs = others.into_iter().map(|node| {
            let request = ForwardRequest {
                parts: head_of(&req).into_parts().0,
                body: s3s::Body::empty(),
                conn: self.conn,
                request_id: request_id.clone(),
                bucket_id: None,
            };
            let platform = self.platform.clone();
            async move {
                let asked = search::ask(&*platform, &node, request).await;
                (node, asked)
            }
        });
        let theirs = futures::future::join_all(theirs.collect::<Vec<_>>());
        let engine = self.engine.clone();
        let mine = self.serve_here(req, request_id.clone(), None, None);
        let (mine, theirs) = futures::join!(mine, theirs);
        let (mut parts, body) = mine?.into_parts();
        if !parts.status.is_success() {
            return Ok(http::Response::from_parts(parts, body));
        }
        let mut found = Vec::new();
        let mut absent = Vec::new();
        for (node, answer) in theirs {
            match answer {
                Ok(a) => found.push(a),
                Err(e) => {
                    tracing::warn!(request_id, node, "s3: a node did not search: {e}");
                    absent.push(node);
                }
            }
        }
        let whole = async {
            found.push(search::read(body).await?);
            let reply = search::reply(&engine, search::merge(found, limit), absent).await?;
            serde_json::to_vec(&reply).map_err(|e| Error::Internal(e.to_string()))
        };
        match whole.await {
            Ok(json) => {
                parts.headers.insert(
                    http::header::CONTENT_TYPE,
                    http::HeaderValue::from_static("application/json"),
                );
                parts.headers.remove(http::header::CONTENT_LENGTH);
                Ok(http::Response::from_parts(parts, s3s::Body::from(json)))
            }
            Err(e) => {
                tracing::error!(request_id, "s3: the search was not answered: {e}");
                error_response(
                    s3s::S3ErrorCode::InternalError,
                    "We encountered an internal error.",
                )
            }
        }
    }

    /// Serves a request the node `from` took for a bucket of this one,
    /// exactly as if the client had sent it here: signature, rights, locks,
    /// quotas, access log and audit are this node's, with the caller's
    /// address. `bucket_id` is the bucket that node took it for: when the
    /// name belongs to another one here, the caller is told to try again
    /// (409 `OperationAborted`). Not `NoSuchBucket`, which clients take for
    /// final: the name does exist, only the other node has not heard yet.
    pub async fn serve_forwarded(
        self,
        mut req: http::Request<s3s::Body>,
        request_id: &str,
        from: String,
        bucket_id: Option<String>,
    ) -> std::result::Result<std::result::Result<HttpResponse, HttpError>, NotHome> {
        if let Some((code, why)) = refused_at_the_door(&req) {
            return Ok(error_response(code, why));
        }
        if let Some((code, why)) = without_body(&mut req).await {
            return Ok(error_response(code, why));
        }
        let request_id = if is_request_id(request_id) {
            request_id.to_string()
        } else {
            new_request_id()
        };
        if search::is_search(req.method(), req.uri()) {
            return Ok(self.serve_here(req, request_id, Some(from), None).await);
        }
        let Some(bucket) = path_bucket(req.uri()) else {
            return Err(NotHome { home: None });
        };
        let home = match self.platform.placement(&bucket).await {
            Ok(Placement::Here) => None,
            Ok(Placement::Node { node, .. }) => return Err(NotHome { home: Some(node) }),
            Ok(Placement::Unavailable(_)) => return Err(NotHome { home: None }),
            Err(e) => Some(e),
        };
        if let Some(e) = home {
            tracing::warn!(
                bucket,
                request_id,
                "s3: placement of a bucket not read: {e}"
            );
            return Ok(error_response(
                s3s::S3ErrorCode::InternalError,
                "We encountered an internal error.",
            ));
        }
        let known = self.platform.get_bucket(&bucket).await.ok().flatten();
        let makes = is_create_bucket(req.method(), req.uri());
        if known.is_none() && !makes {
            return Err(NotHome { home: None });
        }
        let wanted = bucket_id.filter(|_| !makes);
        if let (Some(wanted), Some(known)) = (&wanted, &known) {
            if *wanted != known.bucket_id {
                tracing::info!(
                    bucket,
                    request_id,
                    "s3: a request for bucket {wanted} came when {} had its name",
                    known.bucket_id
                );
                let mut head = head_of(&req);
                head.extensions_mut().insert(Unserved::Replaced);
                return Ok(self.serve_here(head, request_id, Some(from), None).await);
            }
        }
        let platform = self.platform.clone();
        let mut answer = self.serve_here(req, request_id, Some(from), wanted).await;
        if let (true, Ok(resp)) = (makes, &mut answer) {
            if resp.status().is_success() {
                let made = platform.get_bucket(&bucket).await.ok().flatten();
                if let Some(note) = resp.extensions_mut().get_mut::<HomeNote>() {
                    note.made = made.map(|b| b.bucket_id);
                }
            }
        }
        Ok(answer)
    }

    /// The answer to a request another node should have served and did not.
    /// Only a caller whose signature is valid is told that the bucket cannot
    /// be reached now; anybody else gets what an unknown bucket gives (audit
    /// S3-8-1 A-2). Which node and why is in the log, under the request id.
    async fn unserved(
        self,
        mut head: http::Request<s3s::Body>,
        bucket: &str,
        request_id: String,
        answer: Unserved,
        why: &str,
    ) -> std::result::Result<HttpResponse, HttpError> {
        tracing::warn!(bucket, request_id, "s3: request not served: {why}");
        head.extensions_mut().insert(answer);
        self.serve_here(head, request_id, None, None).await
    }
}

/// A request without its body, which stays unread.
fn head_of(req: &http::Request<s3s::Body>) -> http::Request<s3s::Body> {
    let mut head = http::Request::new(s3s::Body::empty());
    *head.method_mut() = req.method().clone();
    *head.uri_mut() = req.uri().clone();
    *head.version_mut() = req.version();
    *head.headers_mut() = req.headers().clone();
    head
}

/// What the access log keeps of a request's head. The access key it names is
/// not among it: the log has the key only once the signature was verified
/// (`access.rs`), so nobody can write to the history of a key that is not
/// theirs (audit S3-8-1-3 W1).
struct Seen {
    bytes_in: u64,
    user_agent: Option<String>,
    trace: Option<String>,
}

/// The number in `Root=1-<8 digits>-<24 digits>;Parent=...`, the way the
/// clients of AWS write a W3C trace id. Nothing else is kept of the header.
fn trace_of(h: &http::HeaderMap) -> Option<String> {
    let text = h.get("x-amzn-trace-id")?.to_str().ok()?;
    let root = text
        .split(';')
        .find_map(|p| p.trim().strip_prefix("Root=1-"))?;
    let (time, rest) = root.split_once('-')?;
    let number = format!("{time}{rest}");
    let whole =
        time.len() == 8 && rest.len() == 24 && number.bytes().all(|b| b.is_ascii_hexdigit());
    whole.then(|| number.to_ascii_lowercase())
}

impl Seen {
    fn of<B>(req: &http::Request<B>) -> Self {
        Self {
            bytes_in: declared_length(req),
            user_agent: req
                .headers()
                .get(http::header::USER_AGENT)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.chars().take(256).collect()),
            trace: trace_of(req.headers()),
        }
    }

    /// A record of the request without its outcome.
    fn record(&self, request_id: &str, ip: Option<std::net::IpAddr>) -> AccessRecord {
        AccessRecord {
            time_ms: crate::store::volume::now_ms(),
            request_id: request_id.to_string(),
            access_key: None,
            owner_id: None,
            operation: None,
            bucket: None,
            key: None,
            status: 0,
            error_code: None,
            bytes_in: self.bytes_in,
            bytes_out: 0,
            duration_us: 0,
            remote_ip: ip,
            user_agent: self.user_agent.clone(),
            session_parent: None,
            session_name: None,
            session_issued: None,
            forwarded_by: None,
            trace: self.trace.clone(),
        }
    }
}

/// Requests refused from their head alone, on the node that took them and on
/// the one they were passed on to, before anything of the body is read:
///
/// - one signed in more than one way: which of the signatures counts would be
///   a guess, and two parts of the server could guess differently (audit
///   S3-8-1-3 W3);
/// - the upload of a browser's form. Its signature is inside the body, so up
///   to 20 MiB would be read for anybody, and s3s checks its rights for the
///   bucket only, not for the key (audit S3-8-1-3 A2, A3);
/// - a GET or HEAD that says it has a body: a length other than 0. None of
///   them has one, and the node that passes a request with a body on reads
///   its answer whole (audit N1). One whose body may still be empty is left
///   to [`without_body`].
fn refused_at_the_door<B: hyper::body::Body>(
    req: &http::Request<B>,
) -> Option<(s3s::S3ErrorCode, &'static str)> {
    let h = req.headers();
    let signed = h.get_all(http::header::AUTHORIZATION).iter().count();
    if signed > 1 {
        return Some((
            s3s::S3ErrorCode::InvalidArgument,
            "Only one Authorization header is allowed.",
        ));
    }
    let form = req.method() == http::Method::POST
        && h.get_all(http::header::CONTENT_TYPE).iter().any(|v| {
            let v = v.as_bytes().trim_ascii_start();
            v.get(..FORM.len())
                .is_some_and(|v| v.eq_ignore_ascii_case(FORM))
        });
    if signed == 1 && (form || crate::access::is_signed_link(req.uri().query())) {
        return Some((
            s3s::S3ErrorCode::InvalidArgument,
            "Only one way of signing a request is allowed.",
        ));
    }
    if is_get_or_head(req) && says_it_has_a_body(req.headers()) {
        return Some((s3s::S3ErrorCode::InvalidRequest, NO_BODY));
    }
    form.then_some((
        s3s::S3ErrorCode::NotImplemented,
        "Uploads of browser forms (POST with multipart/form-data) are not supported.",
    ))
}

const FORM: &[u8] = b"multipart/form-data";

const NO_BODY: &str = "A GET or HEAD request carries no body.";

fn is_get_or_head<B>(req: &http::Request<B>) -> bool {
    matches!(*req.method(), http::Method::GET | http::Method::HEAD)
}

/// The head gives the request a length other than 0, or one that cannot be
/// read. A transfer coding says nothing yet: an empty chunked body is no
/// body, as for AWS.
fn says_it_has_a_body(h: &http::HeaderMap) -> bool {
    let length = |v: &http::HeaderValue| v.to_str().ok()?.trim().parse::<u64>().ok();
    h.get_all(http::header::CONTENT_LENGTH)
        .iter()
        .any(|v| length(v) != Some(0))
}

/// A GET or HEAD whose body has not ended with its head is read until it
/// does, within [`EMPTY_BODY_WAIT`]: one that ends without data is served
/// as having none, one that brings data is refused at its first piece, and
/// so is one that does not end in time (audit N1).
async fn without_body(
    req: &mut http::Request<s3s::Body>,
) -> Option<(s3s::S3ErrorCode, &'static str)> {
    use http_body_util::BodyExt;
    if !is_get_or_head(req) || hyper::body::Body::is_end_stream(req.body()) {
        return None;
    }
    let body = req.body_mut();
    let empty = tokio::time::timeout(EMPTY_BODY_WAIT, async {
        while let Some(frame) = body.frame().await {
            match frame.map(hyper::body::Frame::into_data) {
                Ok(Ok(data)) if !data.is_empty() => return false,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        true
    })
    .await;
    if !matches!(empty, Ok(true)) {
        return Some((s3s::S3ErrorCode::InvalidRequest, NO_BODY));
    }
    *req.body_mut() = s3s::Body::empty();
    None
}

fn new_request_id() -> String {
    let mut id = [0u8; 8];
    let _ = getrandom::fill(&mut id);
    hex::encode_upper(id)
}

fn is_request_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn header_str(h: &http::HeaderMap, name: impl http::header::AsHeaderName) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn forbidden(msg: &'static str) -> Result<HttpResponse, HttpError> {
    let mut e = s3s::S3Error::with_message(s3s::S3ErrorCode::Custom("AccessForbidden".into()), msg);
    e.set_status_code(http::StatusCode::FORBIDDEN);
    e.to_http_response()
        .map_err(|e| HttpError::from_std_error(Box::new(std::io::Error::other(e.to_string()))))
}

/// The CORS response headers of a matched rule.
fn cors_headers(h: &mut http::HeaderMap, rule: &CorsRule, origin: &str) {
    let mut set = |name: &'static str, v: &str| {
        if let Ok(v) = http::HeaderValue::from_str(v) {
            h.insert(name, v);
        }
    };
    if rule.any_origin() {
        set("access-control-allow-origin", "*");
    } else {
        set("access-control-allow-origin", origin);
        set("access-control-allow-credentials", "true");
        set("vary", "Origin");
    }
    set(
        "access-control-allow-methods",
        &rule.allowed_methods.join(", "),
    );
    if !rule.expose_headers.is_empty() {
        set(
            "access-control-expose-headers",
            &rule.expose_headers.join(", "),
        );
    }
    if let Some(age) = rule.max_age_secs {
        set("access-control-max-age", &age.to_string());
    }
}

/// The rule of a link of the console, for the page it was made for: an
/// upload needs the `ETag` of every part, a refusal its request id.
fn link_cors(origin: String) -> CorsConfig {
    CorsConfig {
        rules: vec![CorsRule {
            id: None,
            allowed_origins: vec![origin],
            allowed_methods: ["GET", "PUT", "POST", "DELETE"].map(String::from).to_vec(),
            allowed_headers: vec!["*".into()],
            expose_headers: [
                "ETag",
                "x-amz-version-id",
                "x-amz-request-id",
                "x-tentaflow-stored-key",
                "x-tentaflow-name-example",
            ]
            .map(String::from)
            .to_vec(),
            max_age_secs: Some(600),
        }],
    }
}

/// Answers a CORS preflight from the bucket's rules (as S3: 400 without
/// `Origin` or `Access-Control-Request-Method`, 403 when no rule allows it).
async fn preflight(
    engine: &Engine,
    bucket: Option<&str>,
    headers: &http::HeaderMap,
    link: Option<&CorsConfig>,
) -> Result<HttpResponse, HttpError> {
    let origin = header_str(headers, http::header::ORIGIN);
    let method = header_str(headers, http::header::ACCESS_CONTROL_REQUEST_METHOD);
    let (Some(origin), Some(method)) = (origin, method) else {
        return error_response(
            s3s::S3ErrorCode::InvalidRequest,
            "Insufficient information. Origin and Access-Control-Request-Method headers are needed.",
        );
    };
    let Some(bucket) = bucket else {
        return forbidden("CORSResponse: This CORS request is not allowed.");
    };
    let cfg = match engine.cors_of(bucket).await {
        Ok(_) if link.is_some_and(|l| l.actual(&origin, &method).is_some()) => {
            link.cloned().unwrap_or_default()
        }
        Ok(Some(c)) => c,
        Ok(None) => return forbidden("CORSResponse: CORS is not enabled for this bucket."),
        Err(Error::NoSuchBucket) => {
            return error_response(
                s3s::S3ErrorCode::NoSuchBucket,
                "The specified bucket does not exist",
            )
        }
        Err(e) => {
            tracing::warn!(bucket, "s3 CORS preflight: {e}");
            return error_response(
                s3s::S3ErrorCode::InternalError,
                "We encountered an internal error.",
            );
        }
    };
    let requested = header_str(headers, http::header::ACCESS_CONTROL_REQUEST_HEADERS);
    let wanted: Vec<&str> = requested
        .as_deref()
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let Some(rule) = cfg.preflight(&origin, &method, &wanted) else {
        return forbidden(
            "CORSResponse: This CORS request is not allowed. This is usually because the evalution of Origin, request method / Access-Control-Request-Method or Access-Control-Request-Headers are not whitelisted by the resource's CORS spec.",
        );
    };
    let mut resp = http::Response::new(s3s::Body::empty());
    cors_headers(resp.headers_mut(), rule, &origin);
    if let Some(r) = requested.filter(|r| !r.trim().is_empty()) {
        if let Ok(v) = http::HeaderValue::from_str(&r) {
            resp.headers_mut().insert("access-control-allow-headers", v);
        }
    }
    Ok(resp)
}

fn error_response(code: s3s::S3ErrorCode, msg: &'static str) -> Result<HttpResponse, HttpError> {
    s3s::S3Error::with_message(code, msg)
        .to_http_response()
        .map_err(|e| HttpError::from_std_error(Box::new(std::io::Error::other(e.to_string()))))
}

fn declared_length<B>(req: &http::Request<B>) -> u64 {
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
            rec.session_parent = d.session_parent;
            rec.session_name = d.session_name;
            rec.session_issued = d.session_issued;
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

    fn call(&self, req: http::Request<hyper::body::Incoming>) -> Self::Future {
        Box::pin(self.clone().serve(req.map(s3s::Body::from)))
    }
}

impl GuardedService {
    /// Serves the request on this node, recorded in its access log. With
    /// `bucket_id` only that bucket, from the check of the rights on.
    pub(crate) async fn serve_here(
        self,
        mut req: http::Request<s3s::Body>,
        request_id: String,
        forwarded_by: Option<String>,
        bucket_id: Option<String>,
    ) -> std::result::Result<HttpResponse, HttpError> {
        if !self.platform.access_admit() {
            return error_response(
                s3s::S3ErrorCode::SlowDown,
                "The access log is full; please retry.",
            );
        }
        let started = Instant::now();
        let slot = Arc::new(AccessSlot::default());
        let seen = Seen::of(&req);
        let mut rec = seen.record(&request_id, self.conn.ip);
        let forwarded = forwarded_by.is_some();
        rec.forwarded_by = forwarded_by;
        req.extensions_mut().insert(slot.clone());
        req.extensions_mut().insert(self.conn);
        let bucket = path_bucket(req.uri());
        if req.method() == http::Method::OPTIONS {
            slot.set_target("PreflightCORS", bucket.clone());
        }
        let mut finish = Finish {
            platform: self.platform.clone(),
            rec: Some(rec),
            slot: slot.clone(),
            started,
            bytes_out: 0,
        };
        let engine = self.engine.clone();
        let link = sign::link_origin(req.uri().query()).map(link_cors);
        if req.method() == http::Method::OPTIONS {
            let asked = preflight(&engine, bucket.as_deref(), req.headers(), link.as_ref());
            let resp = match asked.await {
                Ok(r) => r,
                Err(e) => {
                    if let Some(rec) = finish.rec.as_mut() {
                        rec.status = 500;
                    }
                    return Err(e);
                }
            };
            let (mut parts, body) = resp.into_parts();
            if let Ok(v) = http::HeaderValue::from_str(&request_id) {
                parts.headers.entry("x-amz-request-id").or_insert(v);
            }
            if let Some(rec) = finish.rec.as_mut() {
                rec.status = parts.status.as_u16();
                rec.error_code = body.bytes().as_deref().and_then(error_code);
            }
            finish.bytes_out = body.bytes().map_or(0, |b| b.len() as u64);
            drop(finish);
            return Ok(http::Response::from_parts(parts, body));
        }
        let origin = header_str(req.headers(), http::header::ORIGIN);
        let method = req.method().as_str().to_string();
        let decided = Decided::of(bucket.as_deref().zip(bucket_id.as_deref()));
        let reads = !hyper::body::Body::is_end_stream(req.body());
        let called = decided.scope(self.inner.call(req));
        let answer = if reads {
            tokio::select! {
                biased;
                answer = called => answer,
                _ = slot.unchecked_for(UNSIGNED_BODY_WAIT) => error_response(
                    s3s::S3ErrorCode::RequestTimeout,
                    "The body of the request did not arrive in time.",
                ),
            }
        } else {
            called.await
        };
        let resp = match answer {
            Ok(r) => r,
            Err(e) => {
                if let Some(rec) = finish.rec.as_mut() {
                    rec.status = 500;
                }
                return Err(e);
            }
        };
        let (mut parts, mut body) = resp.into_parts();
        if forwarded {
            parts.extensions.insert(HomeNote {
                made: None,
                caller: slot.caller(),
            });
        }
        if let Ok(v) = http::HeaderValue::from_str(&request_id) {
            parts.headers.entry("x-amz-request-id").or_insert(v);
        }
        // Cross-origin request: the headers of the bucket's matching
        // rule, on errors too (a browser reads neither otherwise).
        if let (Some(origin), Some(b)) = (origin, bucket) {
            if let Some(rule) = link.as_ref().and_then(|l| l.actual(&origin, &method)) {
                cors_headers(&mut parts.headers, rule, &origin);
            } else if let Ok(Some(cfg)) = engine.cors_of(&b).await {
                if let Some(rule) = cfg.actual(&origin, &method) {
                    cors_headers(&mut parts.headers, rule, &origin);
                }
            }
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
    }
}

/// Serves until `shutdown` turns true.
pub async fn serve(
    listener: TcpListener,
    service: S3Service,
    engine: Arc<Engine>,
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
        let mut service = GuardedService::new(
            service.clone(),
            engine.clone(),
            ConnInfo {
                ip: Some(peer.ip()),
                secure: acceptor.is_some(),
            },
        );
        let relay = Relay::default();
        let tcp = relay.watch(tcp, opts.client_stall);
        service.relay = relay;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forward::tests::{read, signed};
    use crate::platform::StaticPlatform;
    use crate::store::engine::failpoints;
    use crate::store::meta::ConfigChange;
    use crate::store::transfer::TransferRules;
    use crate::store::EngineConfig;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn only_a_whole_trace_number_is_kept() {
        let of = |text: &str| {
            let mut h = http::HeaderMap::new();
            h.insert("x-amzn-trace-id", text.parse().unwrap());
            trace_of(&h)
        };
        let number = "643641f92d01adbcfd0f4714b037689b";
        for text in [
            "Root=1-643641f9-2d01adbcfd0f4714b037689b;Parent=9367527a78cfe5f7;Sampled=1",
            "Parent=9367527a78cfe5f7; Root=1-643641F9-2d01adbcfd0f4714b037689b",
        ] {
            assert_eq!(of(text).as_deref(), Some(number), "{text}");
        }
        for text in [
            "Root=1-643641f9-2d01adbcfd0f4714b037689",
            "Root=1-643641f9-2d01adbcfd0f4714b037689z",
            "Self=1-643641f9-2d01adbcfd0f4714b037689b",
            "anything else",
        ] {
            assert_eq!(of(text), None, "{text}");
        }
    }

    /// A volume with the empty bucket `box`, for the key `k`.
    struct Volume {
        dir: tempfile::TempDir,
        platform: Arc<StaticPlatform>,
    }

    impl Volume {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let keys = [("k".to_string(), "s".to_string())];
            let platform = StaticPlatform::new(keys, Some(dir.path().join("registry.json")));
            let vol = Self {
                platform: Arc::new(platform.unwrap()),
                dir,
            };
            let engine = vol.open().unwrap();
            assert_eq!(ask(&engine, "PUT", "/box", "").await.0, 200);
            engine.close();
            vol
        }

        fn open(&self) -> Result<Arc<Engine>> {
            let config = EngineConfig::new(self.dir.path().join("vol"));
            Engine::open(config, self.platform.clone())
        }
    }

    fn front(engine: &Arc<Engine>) -> GuardedService {
        let service = crate::service::s3_service(engine.clone());
        GuardedService::new(service, engine.clone(), ConnInfo::default())
    }

    async fn ask(engine: &Arc<Engine>, method: &str, uri: &str, body: &str) -> (u16, String) {
        let answer = front(engine).serve(signed(method, uri, body)).await;
        read(answer.ok().unwrap()).await
    }

    /// An upload of the one part `kept`: its id and the body that completes it.
    async fn one_part(engine: &Arc<Engine>, key: &str) -> (String, String) {
        let between = |text: &str, from: &str, to: &str| {
            let start = text.find(from).unwrap() + from.len();
            text[start..start + text[start..].find(to).unwrap()].to_string()
        };
        let (_, made) = ask(engine, "POST", &format!("/box/{key}?uploads="), "").await;
        let id = between(&made, "<UploadId>", "</UploadId>");
        let part = format!("/box/{key}?partNumber=1&uploadId={id}");
        assert_eq!(ask(engine, "PUT", &part, "kept").await.0, 200);
        let (_, parts) = ask(engine, "GET", &format!("/box/{key}?uploadId={id}"), "").await;
        let list = format!(
            "<CompleteMultipartUpload><Part><PartNumber>1</PartNumber><ETag>{}</ETag></Part>\
             </CompleteMultipartUpload>",
            between(&parts, "<ETag>", "</ETag>")
        );
        (id, list)
    }

    async fn idle(engine: &Arc<Engine>, limit: Duration) -> bool {
        let engine = engine.clone();
        tokio::task::spawn_blocking(move || engine.wait_idle(limit))
            .await
            .unwrap()
    }

    /// Review S3-8-1-2 B5: the delete of an empty bucket goes on when its
    /// client is gone, also while the instance moves to another port. The
    /// volume stays with the stopped engine until the delete is done, and a
    /// delete that removed nothing yet gives up: the bucket and what the next
    /// engine stored in it stay.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_delete_without_its_client_never_touches_what_the_next_engine_stores() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = watch::channel(false);
        let listening = tokio::spawn(serve(
            listener,
            crate::service::s3_service(engine.clone()),
            engine.clone(),
            ServerOptions::default(),
            stopped,
        ));

        let (reached, go) = failpoints::stop_after_close_if_empty(engine.volume().root());
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut head = "DELETE /box HTTP/1.1\r\n".to_string();
        for (name, value) in signed("DELETE", "/box", "").headers() {
            head += &format!("{name}: {}\r\n", value.to_str().unwrap());
        }
        client.write_all((head + "\r\n").as_bytes()).await.unwrap();
        reached.await.unwrap();
        drop(client);

        stop.send(true).unwrap();
        listening.await.unwrap().unwrap();
        engine.close();
        assert!(!idle(&engine, Duration::ZERO).await);
        assert!(vol.open().is_err(), "two engines hold the volume");
        go.send(()).unwrap();
        assert!(idle(&engine, Duration::from_secs(20)).await);

        let next = vol.open().unwrap();
        assert_eq!(ask(&next, "PUT", "/box/k", "kept").await.0, 200);
        let kept = (200, "kept".to_string());
        assert_eq!(ask(&next, "GET", "/box/k", "").await, kept);
        next.close();
        assert!(
            engine.work().is_err(),
            "a stopped engine takes no more work"
        );
        let last = vol.open().unwrap();
        assert_eq!(ask(&last, "GET", "/box/k", "").await, kept);
        last.close();
    }

    /// Review S3-8-1-2 I2: an upload being put together goes on when its
    /// client is gone, and keeps the places its request held until it is
    /// done.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_upload_put_together_without_its_client_keeps_the_places_of_the_request() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        let (id, list) = one_part(&engine, "k").await;

        // With the writes paused the Complete waits before its first one.
        let paused = engine.quiesce(Duration::from_secs(5)).await.unwrap();
        let place = Arc::new(());
        let mut request = signed("POST", &format!("/box/k?uploadId={id}"), &list);
        request.extensions_mut().insert(place.clone());
        let client = tokio::spawn(front(&engine).serve(request));
        while idle(&engine, Duration::ZERO).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        client.abort();
        assert!(client.await.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(Arc::strong_count(&place) > 1, "the places are free already");
        drop(paused);
        assert!(idle(&engine, Duration::from_secs(20)).await);
        assert_eq!(Arc::strong_count(&place), 1);
        let kept = (200, "kept".to_string());
        assert_eq!(ask(&engine, "GET", "/box/k", "").await, kept);
        engine.close();
    }

    /// A body that gives one of `pieces` after every `pause`, and how often it
    /// was asked for one.
    struct Slow {
        pieces: Vec<&'static [u8]>,
        pause: Duration,
        sleep: Pin<Box<tokio::time::Sleep>>,
        asked: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Slow {
        fn body(
            pieces: Vec<&'static [u8]>,
            pause: Duration,
        ) -> (s3s::Body, Arc<std::sync::atomic::AtomicUsize>) {
            let asked = Arc::<std::sync::atomic::AtomicUsize>::default();
            let slow = Self {
                pieces,
                pause,
                sleep: Box::pin(tokio::time::sleep(pause)),
                asked: asked.clone(),
            };
            (s3s::Body::http_body(slow), asked)
        }
    }

    impl hyper::body::Body for Slow {
        type Data = bytes::Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<std::result::Result<hyper::body::Frame<bytes::Bytes>, std::io::Error>>>
        {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::task::ready!(std::future::Future::poll(self.sleep.as_mut(), cx));
            let next = tokio::time::Instant::now() + self.pause;
            self.sleep.as_mut().reset(next);
            let piece = self.pieces.pop().map(bytes::Bytes::from_static);
            Poll::Ready(piece.map(|p| Ok(hyper::body::Frame::data(p))))
        }
    }

    /// Audit S3-8-1-3 A2, A3 and W3: a browser's form is not taken, and a
    /// request signed in two ways is refused, on the node that takes it and
    /// on the one it was passed on to, without a byte of the body.
    #[tokio::test]
    async fn a_form_and_a_request_signed_in_two_ways_are_refused_unread() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        let link = "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature=00";
        for (method, uri, kind, header, status, code) in [
            (
                "POST",
                "/box",
                "multipart/form-data; boundary=x",
                false,
                501,
                "NotImplemented",
            ),
            (
                "POST",
                "/box/k",
                "Multipart/Form-Data;boundary=x",
                false,
                501,
                "NotImplemented",
            ),
            (
                "POST",
                "/box",
                "multipart/form-data; boundary=x",
                true,
                400,
                "InvalidArgument",
            ),
            (
                "PUT",
                &format!("/box/k?{link}"),
                "text/plain",
                true,
                400,
                "InvalidArgument",
            ),
            (
                "GET",
                "/box/k?awsaccesskeyid=k",
                "text/plain",
                true,
                400,
                "InvalidArgument",
            ),
            (
                "GET",
                "/box/k?X%2DAmz-Signature=0",
                "text/plain",
                true,
                400,
                "InvalidArgument",
            ),
        ] {
            for passed_on in [false, true] {
                let mut request = signed(method, uri, "");
                let h = request.headers_mut();
                h.insert("content-type", kind.parse().unwrap());
                h.insert("content-length", "1000".parse().unwrap());
                if !header {
                    h.remove("authorization");
                }
                let (body, asked) = Slow::body(vec![b"x"; 1000], Duration::from_millis(1));
                *request.body_mut() = body;
                let answer = if passed_on {
                    front(&engine)
                        .serve_forwarded(request, "0123456789ABCDEF", "n1".into(), None)
                        .await
                        .unwrap()
                } else {
                    front(&engine).serve(request).await
                };
                let (got, text) = read(answer.ok().unwrap()).await;
                assert_eq!((got, text.contains(code)), (status, true), "{uri}: {text}");
                assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0, "{uri}");
            }
        }
        // The type of an object that is uploaded with PUT is the client's
        // matter.
        let mut request = signed("PUT", "/box/k", "kept");
        let form = "multipart/form-data; boundary=x".parse().unwrap();
        request.headers_mut().insert("content-type", form);
        let answer = front(&engine).serve(request).await.ok().unwrap();
        assert_eq!(answer.status(), 200);
        // Also by the name of the operation there is no such upload.
        let (status, _) = ask(&engine, "POST", "/box?x-id=PostObject", "").await;
        assert!(status == 501 || status == 400, "{status}");
        engine.close();
    }

    /// Audit N1: a GET or HEAD that says it has a body is refused on the
    /// node that takes it and on the one it was passed on to, without a byte
    /// of the body, and one whose body brings data after its first piece of
    /// it. One whose body is empty, chunked or not, is served, as by AWS.
    #[tokio::test]
    async fn a_get_or_head_with_a_body_is_refused_unread() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        let data: &[&'static [u8]] = &[b"y", b"x"];
        // The length, a chunked body, its pieces, and for a refused request
        // how often its body may be asked for a piece.
        let cases: [(Option<&str>, bool, Option<&[&'static [u8]]>, Option<usize>); 10] = [
            (Some("1"), false, Some(&[b"x"]), Some(0)),
            (Some("x"), false, None, Some(0)),
            (Some("1"), true, Some(&[]), Some(0)),
            (Some("0"), false, Some(data), Some(2)),
            (None, true, Some(data), Some(2)),
            (None, false, Some(data), Some(2)),
            (None, true, Some(&[]), None),
            (None, true, Some(&[b""]), None),
            (Some("0"), false, None, None),
            (None, true, None, None),
        ];
        for method in ["GET", "HEAD"] {
            for (length, chunked, pieces, refused) in cases {
                for passed_on in [false, true] {
                    let mut request = signed(method, "/box/k", "");
                    let h = request.headers_mut();
                    h.remove("content-length");
                    if let Some(length) = length {
                        h.insert("content-length", length.parse().unwrap());
                    }
                    if chunked {
                        h.insert("transfer-encoding", "chunked".parse().unwrap());
                    }
                    let pieces = pieces.map(<[_]>::to_vec);
                    let (slow, asked) =
                        Slow::body(pieces.clone().unwrap_or_default(), Duration::from_millis(1));
                    if pieces.is_some() {
                        *request.body_mut() = slow;
                    }
                    let answer = if passed_on {
                        front(&engine)
                            .serve_forwarded(request, "0123456789ABCDEF", "n1".into(), None)
                            .await
                            .unwrap()
                    } else {
                        front(&engine).serve(request).await
                    };
                    let (got, text) = read(answer.ok().unwrap()).await;
                    let case = format!("{method} {length:?} {chunked} {pieces:?} {passed_on}");
                    let asked = asked.load(std::sync::atomic::Ordering::SeqCst);
                    match refused {
                        Some(most) => {
                            assert_eq!(
                                (got, text.contains("InvalidRequest")),
                                (400, true),
                                "{case}: {text}"
                            );
                            assert!(asked <= most, "{case}: asked {asked} times");
                        }
                        None => assert_eq!(got, 404, "{case}: {text}"),
                    }
                }
            }
            assert_eq!(ask(&engine, method, "/box/k", "").await.0, 404, "{method}");
        }
        engine.close();
    }

    /// Audit N1: a GET or HEAD whose body does not end is refused after a
    /// while, even when the pieces it sends are empty.
    #[tokio::test]
    async fn a_get_whose_body_does_not_end_is_refused_in_time() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        tokio::time::pause();
        let began = tokio::time::Instant::now();
        let mut request = signed("GET", "/box/k", "");
        request.headers_mut().remove("content-length");
        let empty: &'static [u8] = b"";
        let (slow, _) = Slow::body(vec![empty; 1000], Duration::from_secs(1));
        *request.body_mut() = slow;
        let (got, text) = read(front(&engine).serve(request).await.ok().unwrap()).await;
        assert_eq!(
            (got, text.contains("InvalidRequest")),
            (400, true),
            "{text}"
        );
        let took = began.elapsed();
        let within = EMPTY_BODY_WAIT..EMPTY_BODY_WAIT + Duration::from_secs(1);
        assert!(within.contains(&took), "{took:?}");
        engine.close();
    }

    /// Audit S3-8-1-3 A3: what is read of a body before the signature is
    /// verified has a hard time limit, which single bytes do not renew; an
    /// upload whose signature was verified has none.
    #[tokio::test]
    async fn a_body_read_before_the_signature_is_verified_has_a_hard_time_limit() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        tokio::time::pause();
        let began = tokio::time::Instant::now();
        let mut request = signed("PUT", "/box/k", "");
        let h = request.headers_mut();
        let scope = h["authorization"]
            .to_str()
            .unwrap()
            .replace("/s3/", "/sts/");
        h.insert("authorization", scope.parse().unwrap());
        h.remove("x-amz-content-sha256");
        h.insert("content-length", "8000".parse().unwrap());
        let (body, asked) = Slow::body(vec![b"x"; 8000], Duration::from_secs(3));
        *request.body_mut() = body;
        let (status, text) = read(front(&engine).serve(request).await.ok().unwrap()).await;
        assert_eq!(
            (status, text.contains("RequestTimeout")),
            (400, true),
            "{text}"
        );
        assert!(asked.load(std::sync::atomic::Ordering::SeqCst) > 1);
        assert_eq!(began.elapsed().as_secs(), UNSIGNED_BODY_WAIT.as_secs());

        let mut request = signed("PUT", "/box/k", "");
        let length = "40".parse().unwrap();
        request.headers_mut().insert("content-length", length);
        let (body, _) = Slow::body(vec![b"0123456789"; 4], Duration::from_secs(8));
        *request.body_mut() = body;
        let (status, text) = read(front(&engine).serve(request).await.ok().unwrap()).await;
        assert_eq!(status, 200, "{text}");
        assert!(began.elapsed() > UNSIGNED_BODY_WAIT * 4);
        engine.close();
    }

    /// Audit S3-8-1-3 A3: only who may write takes a place among the uploads
    /// of other nodes; the place is free again after the upload.
    #[tokio::test]
    async fn a_place_for_an_upload_is_given_after_the_rights() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        let all = Arc::new(Semaphore::new(1));
        let (owners, links) = (
            crate::relay::KeyShares::new(1),
            crate::relay::KeyShares::new(1),
        );
        let wait = Duration::from_millis(50);
        let places = crate::relay::UploadPlaces::new(all.clone(), owners, links, wait);
        let put = |signs: bool| {
            let mut request = signed("PUT", "/box/k", "kept");
            if !signs {
                request.headers_mut().remove("authorization");
            }
            request.extensions_mut().insert(places.clone());
            let front = front(&engine);
            async move {
                let answer = front.serve_forwarded(request, "0123456789ABCDEF", "n1".into(), None);
                read(answer.await.unwrap().ok().unwrap()).await
            }
        };
        let taken = all.clone().acquire_owned().await.unwrap();
        let (status, text) = put(false).await;
        assert_eq!(
            (status, text.contains("AccessDenied")),
            (403, true),
            "{text}"
        );
        let (status, text) = put(true).await;
        assert_eq!((status, text.contains("SlowDown")), (503, true), "{text}");
        drop(taken);
        assert_eq!(put(true).await.0, 200);
        assert_eq!(all.available_permits(), 1);
        engine.close();
    }

    async fn one_of_each(engine: &Arc<Engine>) {
        let rules = TransferRules {
            refuse_same_content: true,
            ..Default::default()
        };
        let change = ConfigChange::Transfer(Some(rules));
        let set = engine.change_config("box", change, None, None).await;
        set.unwrap();
    }

    /// GEN 11: who sends a file the bucket has already learns which one it is
    /// when they may read it, and otherwise only that it is there.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_sent_twice_is_named_only_to_who_may_read_it() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        one_of_each(&engine).await;
        assert_eq!(ask(&engine, "PUT", "/box/dane/o.txt", "x").await.0, 200);
        let again = || async {
            let answer = front(&engine).serve(signed("PUT", "/box/k", "x")).await;
            let answer = answer.ok().unwrap();
            let named = answer.headers().get("x-tentaflow-stored-key").cloned();
            let (status, text) = read(answer).await;
            assert_eq!((status, text.contains("ObjectAlreadyStored")), (409, true));
            (named, text.contains("o.txt"))
        };
        let key = http::HeaderValue::from_static("dane/o.txt");
        assert_eq!(again().await, (Some(key), true));
        let closed = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Deny",
            "Principal":"*","Action":"s3:GetObject","Resource":"arn:aws:s3:::box/dane/*"}]}"#;
        let set = engine.put_bucket_policy("box", Some(closed), None).await;
        set.unwrap();
        assert_eq!(again().await, (None, false));
        engine.close();
    }

    /// A file of many parts takes long to put together and compare: its
    /// client gets an answer that goes on, and at its end the result, also
    /// when that is a refusal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_complete_keeps_its_client() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        one_of_each(&engine).await;
        for (key, end) in [
            ("a", "</CompleteMultipartUploadResult>"),
            ("b", "<Code>ObjectAlreadyStored</Code>"),
        ] {
            let (id, list) = one_part(&engine, key).await;
            let paused = engine.quiesce(Duration::from_secs(5)).await.unwrap();
            let request = signed("POST", &format!("/box/{key}?uploadId={id}"), &list);
            let answer = front(&engine).serve(request).await.ok().unwrap();
            assert_eq!(answer.status(), 200);
            drop(paused);
            let (_, text) = read(answer).await;
            assert!(text.contains(end), "{text}");
        }
        engine.close();
    }

    /// ST-O 8: a program reads from the refusal how the file should be named.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_refused_name_is_answered_with_a_good_one() {
        let vol = Volume::new().await;
        let engine = vol.open().unwrap();
        let part = |label: &str, values: &[&str]| crate::store::naming::NamePart {
            label: label.into(),
            values: values.iter().map(|v| v.to_string()).collect(),
        };
        let rules = crate::store::naming::NameRules {
            enabled: true,
            parts: vec![part("Projekt", &[]), part("Okolica", &["głowa", "klatka"])],
        };
        let change = ConfigChange::Naming(Some(rules));
        let set = engine.change_config("box", change, None, None).await;
        set.unwrap();
        let answer = front(&engine).serve(signed("PUT", "/box/onko/noga/a%20b.dcm", "x"));
        let answer = answer.await.ok().unwrap();
        let example = answer.headers()["x-tentaflow-name-example"].clone();
        assert_eq!(example, "onko/g%C5%82owa/a%20b.dcm");
        let (status, text) = read(answer).await;
        assert_eq!(status, 400);
        assert!(text.contains("<Code>InvalidObjectName</Code>"), "{text}");
        assert!(text.contains("głowa, klatka"), "{text}");
        let good = format!("/box/{}", example.to_str().unwrap());
        assert_eq!(ask(&engine, "PUT", &good, "x").await.0, 200);
        engine.close();
    }
}
