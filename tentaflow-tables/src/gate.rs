// =============================================================================
// File: gate.rs - TentaFlow's small address in the network of the containers.
//
//       Four things and nothing else: where the public key is, the key, a
//       token for a program that shows its secret, and the answers to Trino's
//       questions about rights. The question's address holds a secret only
//       Trino knows, because its plugin has no other way to show one.
// =============================================================================

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use http::{header, Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

use crate::decide::{allowed, Question, Rights};
use crate::issuer::{Issuer, FOR_CATALOG};
use crate::secrets::Secrets;

/// A question names every column of a table.
const MAX_BODY: usize = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 512;
const HEADERS_WITHIN: Duration = Duration::from_secs(10);

pub struct Gate {
    pub secrets: Arc<Secrets>,
    pub issuer: Arc<Issuer>,
    pub rights: Rights,
}

/// The names the programs show their secrets under.
pub const QUERIES: &str = "queries";
pub const JOBS: &str = "jobs";

impl Gate {
    /// Serves until dropped.
    pub async fn serve(self: Arc<Self>, listener: TcpListener) {
        let room = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut open = tokio::task::JoinSet::new();
        loop {
            while open.try_join_next().is_some() {}
            let Ok(place) = room.clone().acquire_owned().await else {
                return;
            };
            let tcp = match listener.accept().await {
                Ok((tcp, _)) => tcp,
                Err(e) => {
                    tracing::warn!("tables: accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            let gate = self.clone();
            open.spawn(async move {
                let _place = place;
                let service = service_fn(move |req| {
                    let gate = gate.clone();
                    async move { Ok::<_, Infallible>(gate.answer(req).await) }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(HEADERS_WITHIN)
                    .serve_connection(TokioIo::new(tcp), service)
                    .await;
            });
        }
    }

    async fn answer(&self, req: Request<Incoming>) -> Response<Full<Bytes>> {
        let (head, body) = req.into_parts();
        let path = head.uri.path();
        if head.method == Method::GET {
            return match path {
                "/.well-known/openid-configuration" => say(StatusCode::OK, Issuer::discovery()),
                "/keys" => say(StatusCode::OK, self.issuer.keys().to_string()),
                _ => say(StatusCode::NOT_FOUND, "{}".into()),
            };
        }
        let Ok(body) = Limited::new(body, MAX_BODY).collect().await else {
            return say(StatusCode::PAYLOAD_TOO_LARGE, "{}".into());
        };
        let body = body.to_bytes();
        if path == "/token" {
            let shown = head
                .headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok());
            return self.token(shown, &body);
        }
        match path.strip_prefix("/decide/") {
            Some(secret) if same(secret, &self.secrets.decisions) => self.decide(&body),
            _ => say(StatusCode::NOT_FOUND, "{}".into()),
        }
    }

    /// `client_credentials` only: a program gets a token about itself.
    fn token(&self, authorization: Option<&str>, body: &[u8]) -> Response<Full<Bytes>> {
        let form = String::from_utf8_lossy(body);
        let field = |name: &str| {
            form.split('&').find_map(|pair| {
                let (n, v) = pair.split_once('=')?;
                (n == name).then(|| urlencoding::decode(v).ok().map(|v| v.into_owned()))?
            })
        };
        let basic = authorization
            .and_then(|a| a.strip_prefix("Basic "))
            .and_then(|b| STANDARD.decode(b.trim()).ok())
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|p| {
                p.split_once(':')
                    .map(|(n, s)| (n.to_string(), s.to_string()))
            });
        let shown = basic.or_else(|| Some((field("client_id")?, field("client_secret")?)));
        let refused = || {
            say(
                StatusCode::UNAUTHORIZED,
                r#"{"error":"invalid_client"}"#.into(),
            )
        };
        let Some((name, secret)) = shown else {
            return refused();
        };
        let known = match name.as_str() {
            QUERIES => &self.secrets.queries,
            JOBS => &self.secrets.jobs,
            _ => return refused(),
        };
        if !same(&secret, known) || field("grant_type").as_deref() != Some("client_credentials") {
            return refused();
        }
        match self.issuer.token(&name, FOR_CATALOG) {
            Ok(token) => say(
                StatusCode::OK,
                json!({
                    "access_token": token,
                    "token_type": "bearer",
                    "expires_in": Issuer::life_secs(),
                })
                .to_string(),
            ),
            Err(e) => {
                tracing::error!("tables: token for {name}: {e:#}");
                say(StatusCode::INTERNAL_SERVER_ERROR, "{}".into())
            }
        }
    }

    fn decide(&self, body: &[u8]) -> Response<Full<Bytes>> {
        let yes = match serde_json::from_slice::<Question>(body) {
            Ok(q) => allowed(&q.input, &self.rights),
            Err(e) => {
                tracing::error!("tables: a question about rights that cannot be read: {e}");
                false
            }
        };
        say(StatusCode::OK, json!({ "result": yes }).to_string())
    }
}

fn same(shown: &str, known: &str) -> bool {
    shown.as_bytes().ct_eq(known.as_bytes()).into()
}

fn say(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(Bytes::from(body)));
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    r
}
