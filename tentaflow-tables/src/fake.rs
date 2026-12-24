// =============================================================================
// File: fake.rs - a stand-in for Trino, for tests of what stops a query.
//
//       It speaks as much of Trino's protocol as `trino.rs` asks for: a query
//       gives `rows` rows, one in a part, and then either ends or goes on
//       without a word until it is stopped.
// =============================================================================

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::door::Door;
use crate::issuer::Issuer;
use crate::secrets::{Secrets, StoreKey, StoreKeys};
use crate::trino::Trino;

/// How long it holds a question for the next part.
const HOLDS: Duration = Duration::from_millis(50);

pub struct Fake {
    pub trino: Arc<Trino>,
    stopped: Arc<AtomicU64>,
}

impl Fake {
    pub async fn start(rows: u64, ends: bool) -> Result<Self> {
        let key = || StoreKey {
            id: "id".into(),
            secret: "secret".into(),
        };
        let secrets = Secrets::new(StoreKeys {
            catalog: key(),
            queries: key(),
            jobs: key(),
        })?;
        let certs = rustls_pemfile::certs(&mut secrets.certificate.as_bytes())
            .collect::<std::io::Result<Vec<_>>>()?;
        let key = rustls_pemfile::private_key(&mut secrets.certificate_key.as_bytes())?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(certs, key.context("no key")?)?;
        let tls = TlsAcceptor::from(Arc::new(tls));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let at = listener.local_addr()?;
        let stopped = Arc::new(AtomicU64::new(0));
        let count = stopped.clone();
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (tls, count) = (tls.clone(), count.clone());
                tokio::spawn(async move {
                    let Ok(io) = tls.accept(tcp).await else {
                        return;
                    };
                    let answers = service_fn(move |req| answer(req, rows, ends, count.clone()));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(io), answers)
                        .await;
                });
            }
        });
        let issuer = Arc::new(Issuer::new(&secrets)?);
        Ok(Self {
            trino: Arc::new(Trino::new(Door::straight(at), issuer, &secrets)?),
            stopped,
        })
    }

    /// How many queries were stopped.
    pub fn stopped(&self) -> u64 {
        self.stopped.load(Ordering::SeqCst)
    }
}

async fn answer(
    req: Request<Incoming>,
    rows: u64,
    ends: bool,
    stopped: Arc<AtomicU64>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let said = |status, body: serde_json::Value| {
        let mut answer = Response::new(Full::new(Bytes::from(body.to_string())));
        *answer.status_mut() = status;
        Ok(answer)
    };
    let next = |n: u64| format!("https://queries:8443/v1/statement/executing/q/s/{n}");
    if req.method() == Method::DELETE {
        stopped.fetch_add(1, Ordering::SeqCst);
        return said(StatusCode::NO_CONTENT, json!({}));
    }
    if req.method() == Method::POST {
        return said(StatusCode::OK, json!({ "id": "q", "nextUri": next(1) }));
    }
    tokio::time::sleep(HOLDS).await;
    let last = req.uri().path().rsplit('/').next();
    let n: u64 = last.and_then(|n| n.parse().ok()).unwrap_or(0);
    let columns = json!([{ "name": "n", "type": "bigint" }]);
    said(
        StatusCode::OK,
        match n {
            _ if n <= rows => json!({
                "id": "q", "columns": columns, "data": [[n]], "nextUri": next(n + 1),
            }),
            _ if ends => json!({ "id": "q", "columns": columns }),
            _ => json!({ "id": "q", "columns": columns, "nextUri": next(n + 1) }),
        },
    )
}
