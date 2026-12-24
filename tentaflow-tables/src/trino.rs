// =============================================================================
// File: trino.rs - asking Trino, as a person or as TentaFlow itself.
//
//       TentaFlow is the only one who can reach Trino. A query goes in one
//       request and its answer comes in parts; each part is asked for with a
//       new token, so a query may run longer than a token lives. Whoever
//       reads the parts decides before each one whether to go on, and stops
//       the query otherwise: Trino itself never asks about rights twice.
// =============================================================================

use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use bytes::Bytes;
use http::{header, Method, Request};
use http_body_util::Full;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use serde::Deserialize;
use tokio_rustls::TlsConnector;

use crate::decide::CATALOG;
use crate::door::Door;
use crate::issuer::{Issuer, FOR_QUERIES};
use crate::secrets::Secrets;
use crate::wire;

/// Its name in the network of the containers, and in its certificate.
pub const NAME: &str = "queries";
const PORT: u16 = 8443;
/// Trino's parts are about a megabyte; one wide row may be more.
const MAX_PART: usize = 64 * 1024 * 1024;
const PARTS: &str = "/v1/statement/";

pub struct Trino {
    door: Door,
    issuer: Arc<Issuer>,
    tls: TlsConnector,
}

/// Who asks and under which numbers: `run` comes back in every question about
/// rights, `trace` is in every request Trino then makes to the store.
pub struct Asker {
    pub user: String,
    pub run: String,
    /// 32 hex digits.
    pub trace: String,
}

/// A part of an answer.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub id: String,
    next_uri: Option<String>,
    #[serde(default)]
    pub columns: Vec<Column>,
    #[serde(default)]
    pub data: Vec<Vec<serde_json::Value>>,
    pub error: Option<Failure>,
}

#[derive(Debug, Deserialize)]
pub struct Column {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Failure {
    pub error_name: String,
    /// `USER_ERROR`, `INSUFFICIENT_RESOURCES`, `EXTERNAL`, `INTERNAL_ERROR`.
    pub error_type: String,
    /// Of any other than a `USER_ERROR` it may have addresses in it that are
    /// for nobody's eyes.
    pub message: String,
}

impl Part {
    /// Where the next part is; `None`: this was the last one.
    pub fn next(&self) -> Result<Option<String>> {
        let Some(uri) = &self.next_uri else {
            return Ok(None);
        };
        // Only the path: the answer does not say whom to ask.
        let uri: http::Uri = uri.parse().context("the address of the next part")?;
        let path = uri.path();
        if !path.starts_with(PARTS) {
            bail!("the next part is not a part of a query: {path}");
        }
        Ok(Some(path.to_string()))
    }
}

impl Trino {
    pub fn new(door: Door, issuer: Arc<Issuer>, secrets: &Secrets) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        for cert in rustls_pemfile::certs(&mut secrets.certificate.as_bytes()) {
            roots.add(cert?)?;
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            door,
            issuer,
            tls: TlsConnector::from(Arc::new(tls)),
        })
    }

    /// Trino takes queries: a query sent earlier fails with
    /// `SERVER_STARTING_UP`.
    pub async fn ready(&self) -> Result<bool> {
        #[derive(Deserialize)]
        struct Info {
            starting: bool,
        }
        let req = request(Method::GET, "/v1/info").body(Full::default())?;
        let info: Info = serde_json::from_slice(&self.exchange(req).await?)?;
        Ok(!info.starting)
    }

    /// Starts a query.
    pub async fn begin(&self, who: &Asker, sql: &str) -> Result<Part> {
        let token = self.issuer.token(&who.user, FOR_QUERIES)?;
        let mut span = [0u8; 8];
        getrandom::fill(&mut span).map_err(|e| anyhow!("random: {e}"))?;
        let req = request(Method::POST, "/v1/statement")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("x-trino-catalog", CATALOG)
            .header("x-trino-source", "tentaflow")
            .header("x-trino-extra-credential", format!("run={}", who.run))
            .header(
                "traceparent",
                format!("00-{}-{}-01", who.trace, hex::encode(span)),
            )
            .body(Full::new(Bytes::from(sql.to_string())))?;
        Ok(serde_json::from_slice(&self.exchange(req).await?)?)
    }

    /// The part at `path` ([`Part::next`]).
    pub async fn go_on(&self, who: &Asker, path: &str) -> Result<Part> {
        let token = self.issuer.token(&who.user, FOR_QUERIES)?;
        let req = request(Method::GET, path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Full::default())?;
        Ok(serde_json::from_slice(&self.exchange(req).await?)?)
    }

    /// Stops the query whose next part is at `path`.
    pub async fn stop(&self, who: &Asker, path: &str) -> Result<()> {
        let token = self.issuer.token(&who.user, FOR_QUERIES)?;
        let req = request(Method::DELETE, path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Full::default())?;
        self.exchange(req).await.map(|_| ())
    }

    /// The whole answer to a short query of TentaFlow itself.
    pub async fn all(&self, who: &Asker, sql: &str) -> Result<Vec<Vec<serde_json::Value>>> {
        let mut rows = Vec::new();
        let mut part = self.begin(who, sql).await?;
        loop {
            if let Some(e) = part.error {
                bail!("{}: {}", e.error_name, e.message);
            }
            rows.append(&mut part.data);
            match part.next()? {
                Some(path) => part = self.go_on(who, &path).await?,
                None => return Ok(rows),
            }
        }
    }

    async fn exchange(&self, req: Request<Full<Bytes>>) -> Result<Bytes> {
        let tcp = self.door.dial(NAME, PORT).await?;
        let name = ServerName::try_from(NAME)?;
        let tls = self.tls.connect(name, tcp).await?;
        wire::send_ok(tls, req, MAX_PART).await
    }
}

fn request(method: Method, path: &str) -> http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, format!("{NAME}:{PORT}"))
}

/// Numbers for one query.
pub fn new_numbers() -> Result<(String, String)> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| anyhow!("random: {e}"))?;
    Ok((hex::encode(&raw[..16]), hex::encode(&raw[16..])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_part_is_never_somewhere_else() {
        let part = |uri: &str| -> Result<Option<String>> {
            let text = format!(r#"{{"id":"q","nextUri":"{uri}","stats":{{}}}}"#);
            serde_json::from_str::<Part>(&text).unwrap().next()
        };
        assert_eq!(
            part("https://queries:8443/v1/statement/executing/q/s/1").unwrap(),
            Some("/v1/statement/executing/q/s/1".into())
        );
        assert_eq!(
            part("https://elsewhere/v1/statement/executing/q/s/1").unwrap(),
            Some("/v1/statement/executing/q/s/1".into()),
            "whom to ask is ours to say"
        );
        assert!(part("https://queries:8443/v1/query/q").is_err());
        let last: Part = serde_json::from_str(r#"{"id":"q","stats":{}}"#).unwrap();
        assert_eq!(last.next().unwrap(), None);
    }
}
