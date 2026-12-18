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
    Node(String),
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
mod tests {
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

    type Answer = Box<dyn Fn() -> Result<s3s::HttpResponse> + Send + Sync>;

    /// A node that only knows where buckets are kept: `b` on `n2`, which
    /// says it is on `n3`, which does not keep it either. With `answer`,
    /// `n2` keeps it and answers so; `unavailable` names a bucket whose
    /// node cannot be asked.
    struct Entry {
        inner: StaticPlatform,
        asked: parking_lot::Mutex<Vec<String>>,
        answer: Option<Answer>,
        unavailable: Option<&'static str>,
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
            }
        }
    }

    #[async_trait::async_trait]
    impl Platform for Entry {
        async fn lookup_key(&self, access_key: &str) -> Result<Option<KeyEntry>> {
            self.inner.lookup_key(access_key).await
        }
        async fn authorize(&self, req: &AuthzRequest<'_>) -> Result<()> {
            self.inner.authorize(req).await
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
        fn record_access(&self, _rec: AccessRecord) {}
        fn max_requests_per_key(&self) -> usize {
            0
        }
        async fn placement(&self, bucket: &str) -> Result<Placement> {
            Ok(if self.unavailable == Some(bucket) {
                Placement::Unavailable("kept on node n2, which does not answer".into())
            } else if self.unavailable.is_some() {
                Placement::Here
            } else {
                Placement::Node("n2".into())
            })
        }
        async fn forward(&self, node: &str, request: ForwardRequest) -> Result<Forwarded> {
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
            .serve_forwarded(request(), "0123456789ABCDEF", "n1".into())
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

    /// Audit S3-8-1 B5: one client has a bounded number of requests in
    /// flight to other nodes; one more waits a little and is told to slow
    /// down, another client is not affected, and an ended answer frees its
    /// place.
    #[tokio::test(flavor = "multi_thread")]
    async fn one_client_has_a_bounded_number_of_forwarded_requests() {
        use tokio::io::AsyncReadExt;
        let dir = tempfile::tempdir().unwrap();
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let platform = std::sync::Arc::new(Entry::new(dir.path(), Some(Endless::answer(&alive))));
        let (addr, _stop) = listen(
            dir.path(),
            platform.clone(),
            crate::server::ServerOptions {
                forwarded_per_client: 2,
                forwarded_wait: std::time::Duration::from_millis(500),
                ..Default::default()
            },
        )
        .await;
        let status = |mut c: tokio::net::TcpStream| async move {
            let mut head = [0u8; 12];
            c.read_exact(&mut head).await.unwrap();
            (String::from_utf8_lossy(&head[9..]).into_owned(), c)
        };
        let (s1, first) = status(get(addr, "/b/k", "one").await).await;
        let (s2, _second) = status(get(addr, "/b/k", "one").await).await;
        assert_eq!((s1.as_str(), s2.as_str()), ("200", "200"));
        let (s3, _) = status(get(addr, "/b/k", "one").await).await;
        assert_ne!(s3, "200", "a third request of one client went through");
        assert_eq!(platform.asked.lock().len(), 2);
        let (other, _keep) = status(get(addr, "/b/k", "two").await).await;
        assert_eq!(other, "200");
        drop(first);
        let (again, _) = status(get(addr, "/b/k", "one").await).await;
        assert_eq!(again, "200");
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
                        service.serve_here(req, "0".repeat(16), None).await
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
