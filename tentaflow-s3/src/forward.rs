//! Requests for a bucket another node of the instance keeps (plan LH-01
//! section 9.3, stage S3-8): the node that took the request (the entry)
//! passes it on, unread and unchanged, to the bucket's home node, which
//! checks the signature and the rights itself and answers. The transport is
//! the host's ([`crate::platform::Platform::forward`]); this module has the
//! types and what both ends decide from the request alone.

use crate::authz::ConnInfo;

/// The types a transport between nodes handles; the host needs no s3s of
/// its own.
pub use s3s::service::S3Service;
pub use s3s::Body;

/// Where the requests of one bucket are served.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    Here,
    /// On this node of the instance.
    Node {
        node: String,
        /// The bucket the name means to the asking node. The request is for
        /// that one, also when its turn comes late; `None` for a bucket that
        /// is still to be made, or whose id has not arrived yet.
        bucket_id: Option<String>,
    },
    /// On a node that does not answer now; the text names it for the caller.
    Unavailable(String),
}

/// A request as the client sent it, with the body still unread, and what
/// only the entry node knows about it.
pub struct ForwardRequest {
    pub parts: http::request::Parts,
    pub body: s3s::Body,
    pub conn: ConnInfo,
    /// `x-amz-request-id` of the answer, the same in both nodes' logs.
    pub request_id: String,
    /// The bucket the entry resolved the name to ([`Placement::Node`]): the
    /// home node serves no other one of that name.
    pub bucket_id: Option<String>,
}

/// What the home node tells the entry beside its answer, in the extensions
/// of the response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HomeNote {
    /// The bucket a CreateBucket made: the entry knows its id before the
    /// registration reaches it.
    pub made: Option<String>,
    /// The key whose signature it verified, for a session its parent key:
    /// what the entry counts the client's answers by.
    pub caller: Option<String>,
}

/// What became of a forwarded request.
pub enum Forwarded {
    Response(s3s::HttpResponse),
    /// The other node does not keep the bucket (it moved or is gone) and
    /// read nothing of the body; it named the node that does, if it knows.
    NotHome {
        home: Option<String>,
        request: Box<ForwardRequest>,
    },
}

/// The bucket of a path-style request (`/<bucket>/<key>`), decoded the way
/// s3s decodes it, so both look at the same bucket.
pub fn path_bucket(uri: &http::Uri) -> Option<String> {
    let path = uri.path().strip_prefix('/')?;
    let decoded = urlencoding::decode(path).ok()?;
    let b = decoded.split('/').next()?;
    (!b.is_empty()).then(|| b.to_string())
}

/// CreateBucket: `PUT /<bucket>` without a sub-resource.
pub fn is_create_bucket(method: &http::Method, uri: &http::Uri) -> bool {
    method == http::Method::PUT && is_bucket_itself(uri)
}

/// DeleteBucket: `DELETE /<bucket>` without a sub-resource.
pub fn is_delete_bucket(method: &http::Method, uri: &http::Uri) -> bool {
    method == http::Method::DELETE && is_bucket_itself(uri)
}

/// `/<bucket>` without a key and a sub-resource (`?versioning`, `?policy`,
/// ...); a presigned one carries its signature in the query.
fn is_bucket_itself(uri: &http::Uri) -> bool {
    let path = uri.path().strip_prefix('/').unwrap_or_default();
    path.split_once('/').is_none_or(|(_, key)| key.is_empty())
        && uri
            .query()
            .unwrap_or_default()
            .split('&')
            .filter(|p| !p.is_empty())
            .all(|p| {
                let name = p.split('=').next().unwrap_or_default();
                name == "x-id" || name.to_ascii_lowercase().starts_with("x-amz-")
            })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::platform::{
        AccessRecord, AuthzRequest, BucketRecord, InstanceKey, KeyEntry, StaticPlatform,
    };
    use crate::server::GuardedService;
    use crate::store::{Engine, EngineConfig};
    use crate::{Platform, Result};

    /// Only a plain CreateBucket is placed on a node; every other request
    /// follows the bucket it names.
    #[test]
    fn create_bucket_is_told_from_the_other_bucket_requests() {
        let is = |m: &str, uri: &str| {
            is_create_bucket(
                &http::Method::from_bytes(m.as_bytes()).unwrap(),
                &uri.parse().unwrap(),
            )
        };
        assert!(is("PUT", "/b"));
        assert!(is("PUT", "/b/"));
        assert!(is("PUT", "/b?x-id=CreateBucket"));
        assert!(is("PUT", "/b?X-Amz-Algorithm=a&X-Amz-Signature=s"));
        for (m, uri) in [
            ("PUT", "/b?versioning"),
            ("PUT", "/b?policy=&X-Amz-Signature=s"),
            ("PUT", "/b/key"),
            ("GET", "/b"),
            ("DELETE", "/b"),
        ] {
            assert!(!is(m, uri), "{m} {uri}");
        }
        let delete = |uri: &str| is_delete_bucket(&http::Method::DELETE, &uri.parse().unwrap());
        assert!(delete("/b") && !delete("/b/key") && !delete("/b?policy"));
        assert_eq!(
            path_bucket(&"/a%2Db/k".parse().unwrap()).as_deref(),
            Some("a-b")
        );
        assert_eq!(path_bucket(&"/".parse().unwrap()), None);
    }

    const TEXT: &str = "text/plain";

    /// A request signed in its header by the key `k` with the secret `s`.
    pub(crate) fn signed(method: &str, uri: &str, body: &str) -> http::Request<s3s::Body> {
        use hmac::{Hmac, KeyInit, Mac};
        use sha2::{Digest, Sha256};
        let now = time::OffsetDateTime::now_utc();
        let (y, mo, d) = (now.year(), u8::from(now.month()), now.day());
        let (h, mi, s) = now.to_hms();
        let day = format!("{y:04}{mo:02}{d:02}");
        let at = format!("{day}T{h:02}{mi:02}{s:02}Z");
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let canonical = format!(
            "{method}\n{path}\n{query}\nhost:s3\nx-amz-content-sha256:UNSIGNED-PAYLOAD\n\
             x-amz-date:{at}\n\nhost;x-amz-content-sha256;x-amz-date\nUNSIGNED-PAYLOAD"
        );
        let scope = format!("{day}/us-east-1/s3/aws4_request");
        let text = format!(
            "AWS4-HMAC-SHA256\n{at}\n{scope}\n{}",
            hex::encode(Sha256::digest(canonical))
        );
        let mac = |key: &[u8], data: &str| {
            let mut m = Hmac::<Sha256>::new_from_slice(key).unwrap();
            m.update(data.as_bytes());
            m.finalize().into_bytes().to_vec()
        };
        let key = [day.as_str(), "us-east-1", "s3", "aws4_request", &text]
            .iter()
            .fold(b"AWS4s".to_vec(), |key, part| mac(&key, part));
        http::Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "s3")
            .header("content-type", TEXT)
            .header("content-length", body.len())
            .header("x-amz-content-sha256", "UNSIGNED-PAYLOAD")
            .header("x-amz-date", at)
            .header(
                "authorization",
                format!(
                    "AWS4-HMAC-SHA256 Credential=k/{scope}, \
                     SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={}",
                    hex::encode(key)
                ),
            )
            .body(if body.is_empty() {
                s3s::Body::empty()
            } else {
                s3s::Body::from(body.to_string())
            })
            .unwrap()
    }

    /// The status and the text of an answer.
    pub(crate) async fn read(resp: s3s::HttpResponse) -> (u16, String) {
        let status = resp.status().as_u16();
        let body = http_body_util::BodyExt::collect(resp.into_body());
        let body = body.await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Review S3-8-1-2 B3: a request waited at the entry node while the
    /// bucket it was for was deleted and another one made under its name.
    /// The home node knows by the id that it is not for that one, says so
    /// only to a caller with a valid signature, and leaves the new bucket
    /// alone; the entry learns the id of a bucket made through it with the
    /// answer.
    #[tokio::test]
    async fn a_late_request_never_reaches_a_bucket_made_since_under_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let platform = std::sync::Arc::new(
            StaticPlatform::new(
                [("k".to_string(), "s".to_string())],
                Some(dir.path().join("registry.json")),
            )
            .unwrap(),
        );
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        let service = GuardedService::new(
            crate::service::s3_service(engine.clone()),
            engine.clone(),
            ConnInfo::default(),
        );
        let ask = |request: http::Request<s3s::Body>, id: Option<&str>| {
            let (service, id) = (service.clone(), id.map(str::to_string));
            async move {
                service
                    .serve_forwarded(request, "0123456789ABCDEF", "n1".into(), id)
                    .await
                    .map(|answer| answer.ok().unwrap())
            }
        };
        let make = || async {
            let resp = ask(signed("PUT", "/box", ""), None).await.unwrap();
            let note = resp.extensions().get::<HomeNote>().cloned();
            let (status, text) = read(resp).await;
            assert_eq!(status, 200, "{text}");
            note.unwrap().made.unwrap()
        };
        let old = make().await;
        assert_eq!(
            Some(&old),
            engine
                .bucket_settings("box")
                .await
                .unwrap()
                .map(|(id, _)| id)
                .as_ref()
        );
        let gone = ask(signed("DELETE", "/box", ""), Some(&old)).await.unwrap();
        assert_eq!(gone.status(), 204);
        // Nothing has the name: the entry is told that the bucket is not here.
        assert!(ask(signed("DELETE", "/box/k", ""), Some(&old))
            .await
            .is_err());

        let new = make().await;
        assert_ne!(old, new);
        let put = ask(signed("PUT", "/box/k", "kept"), Some(&new))
            .await
            .unwrap();
        assert_eq!(put.status(), 200);
        for (method, uri, body) in [
            ("DELETE", "/box/k", ""),
            ("PUT", "/box/k", "lost"),
            ("GET", "/box/k", ""),
            ("DELETE", "/box", ""),
        ] {
            let late = ask(signed(method, uri, body), Some(&old)).await.unwrap();
            let (status, text) = read(late).await;
            assert_eq!(status, 409, "{method} {uri}: {text}");
            assert!(text.contains("OperationAborted"), "{text}");
            assert!(!text.contains(&new), "{text}");
        }
        let unsigned = |id: Option<String>| {
            let request = http::Request::get("/box/k").body(s3s::Body::empty());
            let answer = ask(request.unwrap(), id.as_deref());
            async move { read(answer.await.unwrap()).await }
        };
        assert_eq!(unsigned(Some(old)).await, unsigned(None).await);
        let kept = ask(signed("GET", "/box/k", ""), Some(&new)).await.unwrap();
        assert_eq!(read(kept).await, (200, "kept".to_string()));

        // Host work on a bucket looked up before holds to it as well.
        use crate::authz::on_bucket;
        assert!(matches!(
            on_bucket("box", "another", engine.bucket_config("box")).await,
            Err(crate::Error::NoSuchBucket)
        ));
        assert!(on_bucket("box", &new, engine.bucket_config("box"))
            .await
            .is_ok());
        engine.close();
    }

    type Answer = Box<dyn Fn() -> Result<s3s::HttpResponse> + Send + Sync>;

    /// A node that only knows where buckets are kept: `b` on `n2`, which
    /// says it is on `n3`, which does not keep it either. With `answer`,
    /// `n2` keeps it and answers so; `unavailable` names a bucket whose
    /// node cannot be asked.
    pub(crate) struct Entry {
        inner: StaticPlatform,
        asked: parking_lot::Mutex<Vec<String>>,
        answer: Option<Answer>,
        unavailable: Option<&'static str>,
        /// The only bucket the key `k` is for.
        scope: Option<&'static str>,
        /// The id `b` has for this node.
        knows: &'static str,
        log: parking_lot::Mutex<Vec<AccessRecord>>,
        /// A bucket kept by this service on `n2`; every other one is here.
        home: Option<(&'static str, GuardedService)>,
        /// `n2` does not answer now.
        pub(crate) silent: std::sync::atomic::AtomicBool,
    }

    impl Entry {
        fn new(dir: &std::path::Path, answer: Option<Answer>) -> Self {
            Self {
                inner: StaticPlatform::new(
                    [("k".to_string(), "s".to_string())],
                    Some(dir.join("registry.json")),
                )
                .unwrap(),
                asked: Default::default(),
                answer,
                unavailable: None,
                scope: None,
                knows: "b1",
                log: Default::default(),
                home: None,
                silent: Default::default(),
            }
        }

        pub(crate) fn beside(
            dir: &std::path::Path,
            bucket: &'static str,
            home: GuardedService,
        ) -> Self {
            Self {
                home: Some((bucket, home)),
                ..Self::new(dir, None)
            }
        }
    }

    #[async_trait::async_trait]
    impl Platform for Entry {
        async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>> {
            self.inner.lookup_key(access_key).await
        }
        async fn key_of(
            &self,
            owner_id: &str,
        ) -> Result<Option<(String, zeroize::Zeroizing<String>)>> {
            self.inner.key_of(owner_id).await
        }
        async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()> {
            match self.scope {
                Some(scope) if req.bucket != Some(scope) => {
                    Err(crate::Error::AccessDenied("not in the scope".into()))
                }
                _ => self.inner.authorize(req).await,
            }
        }
        async fn list_buckets(&self) -> Result<Vec<BucketRecord>> {
            self.inner.list_buckets().await
        }
        async fn get_bucket(&self, name: &str) -> Result<Option<BucketRecord>> {
            self.inner.get_bucket(name).await
        }
        async fn create_bucket(&self, record: BucketRecord) -> Result<()> {
            self.inner.create_bucket(record).await
        }
        async fn delete_bucket(&self, name: &str, bucket_id: &str) -> Result<()> {
            self.inner.delete_bucket(name, bucket_id).await
        }
        fn node_secret(&self) -> [u8; 32] {
            self.inner.node_secret()
        }
        async fn listing_keys(&self) -> Result<Vec<[u8; 32]>> {
            self.inner.listing_keys().await
        }
        async fn kek(&self, id: Option<&str>) -> Result<InstanceKey> {
            self.inner.kek(id).await
        }
        async fn sts_key(&self, id: Option<&str>) -> Result<InstanceKey> {
            self.inner.sts_key(id).await
        }
        fn access_admit(&self) -> bool {
            true
        }
        fn record_access(&self, rec: AccessRecord) {
            self.log.lock().push(rec);
        }
        fn max_requests_per_key(&self) -> usize {
            0
        }
        async fn placement(&self, bucket: &str) -> Result<Placement> {
            if self.home.as_ref().is_some_and(|(kept, _)| *kept != bucket) {
                return Ok(Placement::Here);
            }
            Ok(if self.unavailable == Some(bucket) {
                Placement::Unavailable("kept on node n2, which does not answer".into())
            } else if self.unavailable.is_some() {
                Placement::Here
            } else {
                Placement::Node {
                    node: "n2".into(),
                    bucket_id: Some(self.knows.into()),
                }
            })
        }
        async fn forward(&self, node: &str, request: ForwardRequest) -> Result<Forwarded> {
            if self.silent.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(crate::Error::NodeUnavailable(
                    "node n2 does not answer".into(),
                ));
            }
            if let Some((_, home)) = &self.home {
                let passed = http::Request::from_parts(request.parts, request.body);
                let answer = home
                    .clone()
                    .serve_forwarded(passed, &request.request_id, "n1".into(), None)
                    .await;
                return Ok(Forwarded::Response(answer.ok().unwrap().ok().unwrap()));
            }
            assert_eq!(request.bucket_id.as_deref(), Some(self.knows));
            self.asked.lock().push(node.to_string());
            if let Some(answer) = &self.answer {
                return answer().map(Forwarded::Response);
            }
            Ok(Forwarded::NotHome {
                home: (node == "n2").then(|| "n3".to_string()),
                request: Box::new(request),
            })
        }
    }

    /// A request another node passed on is answered or handed back, never
    /// passed on again; a client's request follows the bucket one step
    /// further and no more, so two nodes that disagree about a bucket never
    /// send its requests round in circles.
    #[tokio::test]
    async fn a_forwarded_request_is_never_passed_on_again() {
        let dir = tempfile::tempdir().unwrap();
        let platform = std::sync::Arc::new(Entry::new(dir.path(), None));
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        let service = GuardedService::new(
            crate::service::s3_service(engine.clone()),
            engine.clone(),
            ConnInfo::default(),
        );
        let request = || {
            http::Request::builder()
                .uri("/b/k")
                .body(s3s::Body::empty())
                .unwrap()
        };
        let back = service
            .clone()
            .serve_forwarded(request(), "0123456789ABCDEF", "n1".into(), None)
            .await;
        assert_eq!(back.err().unwrap().home.as_deref(), Some("n2"));
        assert!(platform.asked.lock().is_empty());

        let answer = service.serve(request()).await.ok().unwrap();
        assert!(answer.status().is_client_error(), "{}", answer.status());
        assert_eq!(*platform.asked.lock(), ["n2", "n3"]);
        engine.close();
    }

    /// An answer that never ends, counted while it lives.
    struct Endless(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl Endless {
        fn answer(alive: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Answer {
            let alive = alive.clone();
            Box::new(move || {
                alive.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(http::Response::new(s3s::Body::http_body(Endless(
                    alive.clone(),
                ))))
            })
        }
    }

    impl Drop for Endless {
        fn drop(&mut self) {
            self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl hyper::body::Body for Endless {
        type Data = bytes::Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Self::Data>, Self::Error>>>
        {
            static CHUNK: [u8; 64 << 10] = [7; 64 << 10];
            std::task::Poll::Ready(Some(Ok(hyper::body::Frame::data(
                bytes::Bytes::from_static(&CHUNK),
            ))))
        }
    }

    /// A listener in front of `platform`; stops when the guard goes.
    async fn listen(
        dir: &std::path::Path,
        platform: std::sync::Arc<Entry>,
        opts: crate::server::ServerOptions,
    ) -> (std::net::SocketAddr, tokio::sync::watch::Sender<bool>) {
        let engine = Engine::open(EngineConfig::new(dir.join("vol")), platform).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let service = crate::service::s3_service(engine.clone());
        tokio::spawn(crate::server::serve(
            listener, service, engine, opts, stopped,
        ));
        (addr, stop)
    }

    /// A GET of `path` as `access_key` (no valid signature); the connection
    /// with its answer unread.
    async fn get(
        addr: std::net::SocketAddr,
        path: &str,
        access_key: &str,
    ) -> tokio::net::TcpStream {
        use tokio::io::AsyncWriteExt;
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "GET {path} HTTP/1.1\r\nhost: s3\r\nauthorization: AWS4-HMAC-SHA256 \
             Credential={access_key}/20261218/us-east-1/s3/aws4_request, SignedHeaders=host, \
             Signature=00\r\n\r\n"
        );
        c.write_all(head.as_bytes()).await.unwrap();
        c
    }

    /// Audit S3-8-1 B5: a client that takes nothing of a forwarded answer
    /// loses it, as the answer holds room on the connection the nodes
    /// share; a client that takes a little now and then keeps its own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_takes_nothing_loses_its_forwarded_answer_and_a_slow_one_does_not() {
        use std::sync::atomic::Ordering::SeqCst;
        use tokio::io::AsyncReadExt;
        let dir = tempfile::tempdir().unwrap();
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let platform = std::sync::Arc::new(Entry::new(dir.path(), Some(Endless::answer(&alive))));
        let stall = std::time::Duration::from_secs(2);
        let (addr, _stop) = listen(
            dir.path(),
            platform,
            crate::server::ServerOptions {
                client_stall: stall,
                ..Default::default()
            },
        )
        .await;
        let mut slow = get(addr, "/b/k", "slow").await;
        let mut buf = vec![0u8; 2 << 20];
        let until = tokio::time::Instant::now() + stall * 5;
        while tokio::time::Instant::now() < until {
            slow.read_exact(&mut buf)
                .await
                .expect("a slow client was cut");
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
        assert_eq!(alive.load(SeqCst), 1);
        drop(slow);

        let mut stuck = get(addr, "/b/k", "stuck").await;
        stuck.read_exact(&mut buf[..100]).await.unwrap();
        let until = tokio::time::Instant::now() + stall * 8;
        while alive.load(SeqCst) > 0 && tokio::time::Instant::now() < until {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(
            alive.load(SeqCst),
            0,
            "the answer of a client that takes nothing is still held"
        );
    }

    /// Memory of an answer, counted while it lives.
    struct Kept(std::sync::Arc<std::sync::atomic::AtomicUsize>, Vec<u8>);

    impl AsRef<[u8]> for Kept {
        fn as_ref(&self) -> &[u8] {
            &self.1
        }
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Audit N1: an answer the entry holds whole in memory is watched like a
    /// streamed one: a client that takes nothing of it loses it, and the
    /// memory goes with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_takes_nothing_loses_an_answer_held_in_memory() {
        use std::sync::atomic::Ordering::SeqCst;
        use tokio::io::AsyncReadExt;
        let dir = tempfile::tempdir().unwrap();
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let held = alive.clone();
        let answer: Answer = Box::new(move || {
            held.fetch_add(1, SeqCst);
            let kept = Kept(held.clone(), vec![7; 16 << 20]);
            Ok(http::Response::new(s3s::Body::from(
                bytes::Bytes::from_owner(kept),
            )))
        });
        let platform = std::sync::Arc::new(Entry::new(dir.path(), Some(answer)));
        let stall = std::time::Duration::from_secs(2);
        let (addr, _stop) = listen(
            dir.path(),
            platform,
            crate::server::ServerOptions {
                client_stall: stall,
                ..Default::default()
            },
        )
        .await;
        let mut stuck = get(addr, "/b/k", "stuck").await;
        let mut buf = [0u8; 100];
        stuck.read_exact(&mut buf).await.unwrap();
        assert_eq!(alive.load(SeqCst), 1);
        let until = tokio::time::Instant::now() + stall * 8;
        while alive.load(SeqCst) > 0 && tokio::time::Instant::now() < until {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(
            alive.load(SeqCst),
            0,
            "the answer of a client that takes nothing is still held"
        );
    }

    /// Audit S3-8-1-3 W2: that a bucket cannot be reached now is told to a
    /// valid signature only when the scope of its key allows that bucket.
    #[tokio::test]
    async fn a_key_for_another_bucket_learns_nothing_about_one_that_is_away() {
        for (scope, status, code) in [
            ("bucket", 503, "ServiceUnavailable"),
            ("another", 403, "AccessDenied"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut entry = Entry::new(dir.path(), None);
            entry.unavailable = Some("bucket");
            entry.scope = Some(scope);
            let platform = std::sync::Arc::new(entry);
            let engine = Engine::open(EngineConfig::new(dir.path().join("vol")), platform).unwrap();
            let service = GuardedService::new(
                crate::service::s3_service(engine.clone()),
                engine.clone(),
                ConnInfo::default(),
            );
            let answer = service.serve(signed("GET", "/bucket/k", "")).await;
            let (got, text) = read(answer.ok().unwrap()).await;
            assert_eq!(
                (got, text.contains(code)),
                (status, true),
                "{scope}: {text}"
            );
            engine.close();
        }
    }

    /// Audit S3-8-1-3 W1: the access log names a key only for a request it
    /// signed, never because a request claims it.
    #[tokio::test]
    async fn the_access_log_has_only_keys_that_signed() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = Entry::new(dir.path(), None);
        entry.unavailable = Some("another");
        let platform = std::sync::Arc::new(entry);
        let engine =
            Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
        let service = GuardedService::new(
            crate::service::s3_service(engine.clone()),
            engine.clone(),
            ConnInfo::default(),
        );
        let mut forged = signed("GET", "/box/k", "");
        let wrong = forged.headers()["authorization"].to_str().unwrap();
        let wrong = wrong[..wrong.len() - 8].to_string() + "00000000";
        forged
            .headers_mut()
            .insert("authorization", wrong.parse().unwrap());
        let link = http::Request::get("/box/k?X-Amz-Credential=k%2F20261218%2Fus-east-1")
            .body(s3s::Body::empty())
            .unwrap();
        for (request, key) in [
            (forged, None),
            (link, None),
            (signed("GET", "/box/k", ""), Some("k")),
        ] {
            let answer = service.clone().serve(request).await.ok().unwrap();
            assert!(read(answer).await.0 >= 400);
            let logged = platform.log.lock().pop().unwrap();
            assert_eq!(logged.access_key.as_deref(), key);
        }
        engine.close();
    }

    /// Audit S3-8-1 A-2: who signed nothing valid gets for a bucket whose
    /// node does not answer exactly what an unknown bucket gives: neither
    /// the node nor the bucket's existence.
    #[tokio::test]
    async fn an_unsigned_request_learns_nothing_about_a_bucket_whose_node_is_away() {
        for (away, refuses) in [(Some("bucket"), false), (None, true)] {
            let dir = tempfile::tempdir().unwrap();
            let mut entry = Entry::new(dir.path(), None);
            entry.unavailable = away;
            if refuses {
                entry.answer = Some(Box::new(|| {
                    Err(crate::Error::NodeUnavailable(
                        "node n2 does not answer".into(),
                    ))
                }));
            }
            let platform = std::sync::Arc::new(entry);
            let engine =
                Engine::open(EngineConfig::new(dir.path().join("vol")), platform.clone()).unwrap();
            let ask = |authorization: Option<&'static str>, bucket: &'static str, here: bool| {
                let service = GuardedService::new(
                    crate::service::s3_service(engine.clone()),
                    engine.clone(),
                    ConnInfo::default(),
                );
                async move {
                    let mut req = http::Request::builder().uri(format!("/{bucket}/k"));
                    if let Some(a) = authorization {
                        req = req.header("authorization", a);
                    }
                    let req = req.body(s3s::Body::empty()).unwrap();
                    let resp = if here {
                        service.serve_here(req, "0".repeat(16), None, None).await
                    } else {
                        service.serve(req).await
                    }
                    .ok()
                    .unwrap();
                    let status = resp.status().as_u16();
                    let body = http_body_util::BodyExt::collect(resp.into_body())
                        .await
                        .unwrap()
                        .to_bytes();
                    (status, String::from_utf8_lossy(&body).into_owned())
                }
            };
            for authorization in [
                None,
                Some("AWS4-HMAC-SHA256 Credential=k/x/y/s3/aws4_request"),
            ] {
                let unknown = ask(authorization, "nothing", true).await;
                let kept = ask(authorization, "bucket", false).await;
                assert_eq!(kept, unknown, "{authorization:?}");
                assert!(!kept.1.contains("n2"));
            }
            engine.close();
        }
    }
}
