// =============================================================================
// File: wire.rs - one HTTP request over a connection `door.rs` handed over.
// =============================================================================

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use bytes::Bytes;
use http::{Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};

/// Trino holds a request for an answer up to a second, and a catalog call
/// writes a file to the store.
const WITHIN: Duration = Duration::from_secs(60);

pub async fn send<S>(io: S, req: Request<Full<Bytes>>, most: usize) -> Result<(StatusCode, Bytes)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let exchange = async {
        let (mut to, connection) = hyper::client::conn::http1::handshake(TokioIo::new(io)).await?;
        // Ends with the answer: `to` is dropped below.
        let running = tokio::spawn(connection);
        let answer = to.send_request(req).await?;
        let status = answer.status();
        let body = Limited::new(answer.into_body(), most)
            .collect()
            .await
            .map_err(|e| anyhow!("answer: {e}"))?;
        drop(to);
        running.abort();
        Ok((status, body.to_bytes()))
    };
    tokio::time::timeout(WITHIN, exchange)
        .await
        .context("no answer in time")?
}

/// [`send`] for an answer that must be a success.
pub async fn send_ok<S>(io: S, req: Request<Full<Bytes>>, most: usize) -> Result<Bytes>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let what = format!("{} {}", req.method(), req.uri());
    let (status, body) = send(io, req, most).await?;
    if !status.is_success() {
        let text: String = String::from_utf8_lossy(&body).chars().take(500).collect();
        bail!("{what}: {status}: {text}");
    }
    Ok(body)
}
