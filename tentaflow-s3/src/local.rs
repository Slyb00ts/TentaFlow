//! A key's S3 requests made inside the node that keeps the bucket, without a
//! connection: signed, and then served by the same service as a client's, so
//! every check, event and access log entry is the same.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::BodyExt;

use crate::authz::{self, Caller, ConnInfo, Question};
use crate::error::{Error, Result};
use crate::forward::S3Service;
use crate::server::GuardedService;
use crate::sign::{Signer, Unsigned};
use crate::store::meta::{Expects, VersionSet};
use crate::store::Engine;

/// The largest answer taken in: a full page of a listing is well below it.
const MAX_ANSWER: usize = 32 << 20;

/// How long the signature of such a request is valid; it is used at once.
const SIGNED_FOR_SECS: u32 = 300;

/// What the files of a request were when somebody decided about it. S3 has no
/// words for it, so it goes beside the request, where nothing from outside
/// can put it; the bucket's writer checks it in the transaction that does the
/// work.
#[derive(Debug, Clone, Default)]
pub struct Expected {
    /// By key and, when the request names one, version id.
    pub each: HashMap<(String, Option<String>), Expects>,
    /// For a deletion of versions of one file: those it has.
    pub versions: Option<VersionSet>,
}

/// Marks a request the node makes itself. It is served on this node, for the
/// bucket with this id whatever the name means by then; `None` = this node
/// had no such bucket when the request was made.
#[derive(Debug, Clone)]
pub(crate) struct Own(pub(crate) Option<String>);

/// An answer, whatever its status.
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    headers: http::HeaderMap,
    pub body: Bytes,
}

impl Answer {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The value of a header (name in lower case).
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
    }

    /// `(name after the prefix, value)` of every header that begins with it.
    pub fn headers_below(&self, prefix: &str) -> Vec<(String, String)> {
        self.headers
            .iter()
            .filter_map(|(k, v)| {
                let name = k.as_str().strip_prefix(prefix)?;
                Some((
                    name.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                ))
            })
            .collect()
    }
}

/// One key's requests about one bucket.
pub struct LocalClient {
    pub service: S3Service,
    pub engine: Arc<Engine>,
    pub access_key: String,
    pub secret: zeroize::Zeroizing<String>,
    pub region: String,
    /// `User-Agent` in the access log.
    pub agent: &'static str,
    /// Name and id of the bucket, when this node keeps it. Nothing done here
    /// reaches another one made under that name since.
    pub bucket: Option<(String, String)>,
}

impl LocalClient {
    pub fn signer(&self) -> Signer<'_> {
        Signer {
            access_key: &self.access_key,
            secret: &self.secret,
            region: &self.region,
        }
    }

    /// Sends a request. The connection counts as encrypted, as the console's
    /// own is, and has no client address: a policy that asks for one treats
    /// the request as coming from nowhere it allows.
    pub async fn send(
        &self,
        req: &Unsigned<'_>,
        body: Vec<u8>,
        expected: Option<Expected>,
    ) -> Result<Answer> {
        let internal = |e: &dyn std::fmt::Display| Error::Internal(format!("own request: {e}"));
        let uri = self
            .signer()
            .presign(req, crate::store::volume::now_ms(), SIGNED_FOR_SECS)?;
        let mut head = http::Request::builder()
            .method(req.method)
            .uri(uri)
            .header(http::header::HOST, req.host)
            .header(http::header::USER_AGENT, self.agent)
            .header(http::header::CONTENT_LENGTH, body.len());
        for (k, v) in &req.headers {
            head = head.header(k, v);
        }
        let mut request = head
            .body(s3s::Body::from(Bytes::from(body)))
            .map_err(|e| internal(&e))?;
        let bucket = self.bucket.as_ref().filter(|(name, _)| name == req.bucket);
        let own = Own(bucket.map(|(_, id)| id.clone()));
        request.extensions_mut().insert(own);
        if let Some(expected) = expected {
            request.extensions_mut().insert(expected);
        }
        let service = GuardedService::new(
            self.service.clone(),
            self.engine.clone(),
            Self::connection(),
        );
        let answer = service.serve(request).await.map_err(|e| internal(&e))?;
        let (parts, body) = answer.into_parts();
        let body = http_body_util::Limited::new(body, MAX_ANSWER)
            .collect()
            .await
            .map_err(|e| internal(&e))?
            .to_bytes();
        Ok(Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body,
        })
    }

    /// Runs work in the engine on the client's bucket and on no other one.
    pub async fn bound<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        match &self.bucket {
            Some((name, id)) => authz::on_bucket(name, id, work).await,
            None => work.await,
        }
    }

    fn connection() -> ConnInfo {
        ConnInfo {
            ip: None,
            secure: true,
        }
    }

    /// Whether the key may run the operation: the question the service asks
    /// for a request of it, asked before one is made.
    pub async fn may(&self, q: Question<'_>) -> Result<bool> {
        let Some(key) = self.engine.platform().lookup_key(&self.access_key).await? else {
            return Ok(false);
        };
        let caller = Caller {
            principal: Some(key.principal),
            session_policy: None,
            conn: Self::connection(),
        };
        let asked = authz::authorize_access(&self.engine, &caller, q);
        match self.bound(asked).await {
            Ok(()) => Ok(true),
            Err(Error::AccessDenied(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}
