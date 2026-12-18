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

    /// A node that only knows where buckets are kept: `b` on `n2`, which
    /// says it is on `n3`, which does not keep it either.
    struct Entry {
        inner: StaticPlatform,
        asked: parking_lot::Mutex<Vec<String>>,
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
        async fn delete_bucket(&self, name: &str) -> Result<()> {
            self.inner.delete_bucket(name).await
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
        async fn placement(&self, _bucket: &str) -> Result<Placement> {
            Ok(Placement::Node("n2".into()))
        }
        async fn forward(&self, node: &str, request: ForwardRequest) -> Result<Forwarded> {
            self.asked.lock().push(node.to_string());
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
        let platform = std::sync::Arc::new(Entry {
            inner: StaticPlatform::new(
                [("k".to_string(), "s".to_string())],
                Some(dir.path().join("registry.json")),
            )
            .unwrap(),
            asked: Default::default(),
        });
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
}
