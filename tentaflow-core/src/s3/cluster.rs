// =============================================================================
// File: s3/cluster.rs - the nodes of an S3 instance talking to one another
//       (SUM/lakehouse/PLAN-LH01-TENTAFLOW-S3.md section 9.3, stage S3-8).
//
//       A client may send its request to any host of the instance. The one
//       that took it (the entry) passes a request for a bucket of another
//       host (its home) on over `ALPN_S3`: one bidi stream per request, the
//       head of the HTTP request as CBOR, then the body as the client sends
//       it; the answer comes back the same way. Neither node ever holds a
//       whole object: QUIC's flow control stops the sender when the receiver
//       does not keep up.
//
//       Who is trusted with what:
//         * the home node checks the client's signature and every right
//           itself, from the unchanged request. The entry asserts nothing
//           about who the caller is, so a host that lies cannot act for
//           somebody whose secret it does not use. It states only what the
//           home cannot see: the client's address, whether the client used
//           TLS, and the request id; the access log names the entry node
//           beside them;
//         * a stream is served only when the peer (its node key, proven by
//           QUIC) is a trusted node AND an approved host of the instance it
//           names, checked for every stream, so a withdrawn approval counts
//           at once. No addon reaches this: addons have no node key;
//         * a forwarded request is never passed on again: the home answers
//           it or says the bucket is not its own.
//
//       How a transfer ends: FIN after the last byte = complete. Anything
//       else (the client gone, a node killed, a broken link) resets the
//       stream or fails the connection, and the reader sees an error, never
//       a short body: the home's engine then drops the upload as it does for
//       a client that hangs up, and the entry breaks the client's connection
//       instead of ending the download early. The home starts reading the
//       body only when its engine asks for it, so a refused upload costs its
//       head, and `Expect: 100-continue` keeps its meaning.
//
//       Also here: the free space a host offers for a new bucket, and the
//       claim of a bucket name, which keeps two hosts that see each other
//       from making the same bucket at the same moment.
// =============================================================================

use std::collections::HashMap;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use bytes::{Bytes, BytesMut};
use http_body_util::BodyExt;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use hyper::http::{self, HeaderMap, HeaderName, HeaderValue};
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tentaflow_s3::authz::ConnInfo;
use tentaflow_s3::forward::{Body, ForwardRequest, Forwarded, S3Service};
use tentaflow_s3::server::{GuardedService, NotHome};
use tentaflow_s3::store::Engine;

use crate::mesh::iroh_manager::IrohMeshManager;
use crate::mesh::security::MeshSecurity;

/// Largest head of a forwarded request: the listener admits 64 KiB of HTTP
/// head, CBOR adds its framing.
const MAX_HEAD: usize = 256 * 1024;
/// The peer's head must arrive within this after it opened the stream.
const HEAD_WAIT: Duration = Duration::from_secs(10);
/// Streams (requests in flight) one connection may carry.
const MAX_STREAMS: u32 = 4096;
/// Connections kept to one peer. Each is driven by one task on either side,
/// so one connection tops out at what one core encrypts; requests spread
/// over them.
const CONNECTIONS: usize = 4;
const DIAL_WAIT: Duration = Duration::from_secs(5);
/// After a failed dial the next requests fail at once for this long.
const DIAL_AGAIN: Duration = Duration::from_secs(5);
/// A peer that answers nothing is given up after this; what waits on it
/// fails then.
const IDLE: Duration = Duration::from_secs(15);
const KEEP_ALIVE: Duration = Duration::from_secs(4);
/// A short question to a peer (free space, a name).
const ASK_WAIT: Duration = Duration::from_secs(2);
/// Buffer a body is read into. The pieces handed on are cut from it, and a
/// new one is made when less than [`READ_MIN`] is left: a read often brings
/// little, and a fresh buffer for each would cost more than the copy.
const READ_CHUNK: usize = 256 * 1024;
const READ_MIN: usize = 32 * 1024;

/// Reset and stop code: the transfer was abandoned.
const ABORTED: VarInt = VarInt::from_u32(1);

/// Transport settings of the connections this node dials.
pub fn transport_config() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .keep_alive_interval(KEEP_ALIVE)
        .max_idle_timeout(Some(
            IDLE.try_into().expect("a short timeout fits in a VarInt"),
        ))
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_STREAMS))
        .stream_receive_window(VarInt::from_u32(16 * 1024 * 1024))
        .receive_window(VarInt::from_u32(128 * 1024 * 1024))
        .send_window(128 * 1024 * 1024)
        .build()
}

/// What the opener of a stream asks for.
#[derive(Debug, Serialize, Deserialize)]
enum Ask {
    Request(RequestHead),
    /// Free bytes on the host's volume.
    FreeSpace {
        instance_id: String,
    },
    /// The host is about to register this bucket name.
    ClaimName {
        instance_id: String,
        bucket: String,
        bucket_id: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct RequestHead {
    instance_id: String,
    method: String,
    uri: String,
    headers: Vec<Header>,
    remote_ip: Option<IpAddr>,
    secure: bool,
    request_id: String,
    has_body: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Header(String, #[serde(with = "serde_bytes")] Vec<u8>);

#[derive(Debug, Serialize, Deserialize)]
enum Answer {
    /// The home's engine started to read: send the body.
    Continue,
    Response {
        status: u16,
        headers: Vec<Header>,
        /// Length of the body that follows, when it is known.
        length: Option<u64>,
    },
    /// The bucket is kept elsewhere; nothing of the body was read.
    NotHome {
        home: Option<String>,
    },
    /// The host does not serve this peer, or not now.
    Refused {
        why: String,
    },
    FreeSpace {
        bytes: u64,
    },
    Name(NameAnswer),
}

/// What a host says about a bucket name another one wants to register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NameAnswer {
    /// Free, and kept for the asking node for [`CLAIM_HOLD`].
    Yours,
    /// Another node is registering it now.
    Busy,
    /// Registered, for this owner.
    Taken { owner: String },
}

fn headers_out(h: &HeaderMap) -> Vec<Header> {
    h.iter()
        .map(|(k, v)| Header(k.as_str().to_string(), v.as_bytes().to_vec()))
        .collect()
}

fn headers_in(list: Vec<Header>) -> Result<HeaderMap> {
    let mut h = HeaderMap::with_capacity(list.len());
    for Header(k, v) in list {
        h.append(
            HeaderName::from_bytes(k.as_bytes())?,
            HeaderValue::from_bytes(&v)?,
        );
    }
    Ok(h)
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

/// The sending half of a stream. A dropped `SendStream` finishes by itself,
/// which would make an abandoned body look complete; this one resets unless
/// it was finished.
struct Sender {
    stream: SendStream,
    done: bool,
}

impl Sender {
    fn new(stream: SendStream) -> Self {
        Self {
            stream,
            done: false,
        }
    }

    async fn head<T: Serialize>(&mut self, head: &T) -> Result<()> {
        let mut buf = vec![0u8; 4];
        ciborium::ser::into_writer(head, &mut buf)?;
        let len = buf.len() - 4;
        if len > MAX_HEAD {
            bail!("head of {len} bytes");
        }
        buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
        self.stream.write_chunk(buf.into()).await?;
        Ok(())
    }

    /// Passes a body on to its end.
    async fn body(&mut self, body: &mut Body) -> std::result::Result<(), Broken> {
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| Broken::Source(e.to_string()))?;
            // HTTP trailers carry nothing of S3: checksums sent after the
            // data are part of the (aws-chunked) body.
            if let Ok(data) = frame.into_data() {
                self.stream
                    .write_chunk(data)
                    .await
                    .map_err(|e| Broken::Peer(e.to_string()))?;
            }
        }
        self.finish();
        Ok(())
    }

    fn finish(&mut self) {
        self.done = true;
        let _ = self.stream.finish();
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.stream.reset(ABORTED);
        }
    }
}

/// Which side broke a body being passed on.
#[derive(Debug)]
enum Broken {
    Source(String),
    Peer(String),
}

async fn read_head<T: serde::de::DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_HEAD {
        bail!("head of {len} bytes");
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(ciborium::de::from_reader(buf.as_slice())?)
}

/// A body arriving over a stream. It ends only where the sender finished it
/// and, when the length was announced, only with that many bytes; a reset or
/// a lost connection is an error of the body.
struct StreamBody {
    recv: RecvStream,
    length: Option<u64>,
    got: u64,
    buf: BytesMut,
    done: bool,
    /// Told once, when the reader first asks for data.
    wanted: Option<Arc<tokio::sync::Notify>>,
}

impl StreamBody {
    fn new(recv: RecvStream, length: Option<u64>) -> Self {
        Self {
            recv,
            length,
            got: 0,
            buf: BytesMut::new(),
            done: false,
            wanted: None,
        }
    }
}

type BodyError = Box<dyn std::error::Error + Send + Sync>;

impl HttpBody for StreamBody {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, BodyError>>> {
        let this = &mut *self;
        if let Some(w) = this.wanted.take() {
            w.notify_one();
        }
        if this.done {
            return Poll::Ready(None);
        }
        let failed = |this: &mut Self, why: String| {
            this.done = true;
            Poll::Ready(Some(Err(BodyError::from(why))))
        };
        if this.buf.len() < READ_MIN {
            this.buf = BytesMut::zeroed(READ_CHUNK);
        }
        match this.recv.poll_read(cx, &mut this.buf) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => failed(this, format!("the other node broke off: {e}")),
            Poll::Ready(Ok(0)) => {
                if let Some(n) = this.length.filter(|n| *n != this.got) {
                    let got = this.got;
                    return failed(this, format!("body of {got} bytes instead of {n}"));
                }
                this.done = true;
                Poll::Ready(None)
            }
            Poll::Ready(Ok(n)) => {
                this.got += n as u64;
                if this.length.is_some_and(|l| this.got > l) {
                    return failed(this, "body longer than announced".into());
                }
                Poll::Ready(Some(Ok(Frame::data(this.buf.split_to(n).freeze()))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }

    fn size_hint(&self) -> SizeHint {
        match self.length {
            Some(n) => SizeHint::with_exact(n - self.got.min(n)),
            None => SizeHint::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// The entry node
// ---------------------------------------------------------------------------

/// Connections to one peer.
#[derive(Default)]
struct Peer {
    connections: Vec<Connection>,
    /// Until when no new dial is tried, and why the last one failed.
    down: Option<(Instant, String)>,
    /// One dial at a time; whoever waits uses its connection.
    dial: Arc<tokio::sync::Mutex<()>>,
}

static PEERS: LazyLock<Mutex<HashMap<String, Peer>>> = LazyLock::new(Default::default);
static NEXT: AtomicUsize = AtomicUsize::new(0);

fn mesh() -> Result<Arc<IrohMeshManager>> {
    crate::code_studio::remote_proxy::node_state()
        .and_then(|s| s.quic_mesh.clone())
        .ok_or_else(|| anyhow!("the mesh is not running on this node"))
}

/// A live connection to `node` from the pool, and whether the pool is full.
fn pooled(node: &str) -> Result<(Option<Connection>, bool, Arc<tokio::sync::Mutex<()>>)> {
    let mut peers = PEERS.lock();
    let p = peers.entry(node.to_string()).or_default();
    p.connections.retain(|c| c.close_reason().is_none());
    let full = p.connections.len() >= CONNECTIONS;
    if p.connections.is_empty() {
        if let Some((until, why)) = &p.down {
            if Instant::now() < *until {
                bail!("{why}");
            }
        }
        return Ok((None, full, p.dial.clone()));
    }
    let i = NEXT.fetch_add(1, Ordering::Relaxed) % p.connections.len();
    Ok((Some(p.connections[i].clone()), full, p.dial.clone()))
}

async fn dial(node: &str) -> Result<Connection> {
    let dialed = match tokio::time::timeout(DIAL_WAIT, mesh()?.connect_s3(node)).await {
        Ok(r) => r,
        Err(_) => Err(anyhow!("no answer within {} s", DIAL_WAIT.as_secs())),
    };
    let mut peers = PEERS.lock();
    let p = peers.entry(node.to_string()).or_default();
    match dialed {
        Ok(c) => {
            p.down = None;
            p.connections.push(c.clone());
            Ok(c)
        }
        Err(e) => {
            p.down = Some((Instant::now() + DIAL_AGAIN, format!("{e:#}")));
            Err(e)
        }
    }
}

async fn connection(node: &str) -> Result<Connection> {
    let (found, full, gate) = pooled(node)?;
    if let Some(c) = found {
        if !full {
            // The pool fills beside the requests, one dial at a time.
            if let Ok(turn) = gate.try_lock_owned() {
                let node = node.to_string();
                tokio::spawn(async move {
                    let _turn = turn;
                    if let Err(e) = dial(&node).await {
                        tracing::debug!(peer = %node, "s3 cluster: another connection: {e:#}");
                    }
                });
            }
        }
        return Ok(c);
    }
    let _turn = gate.lock().await;
    match pooled(node)?.0 {
        Some(c) => Ok(c),
        None => dial(node).await,
    }
}

fn unavailable(node: &str, what: impl std::fmt::Display) -> tentaflow_s3::Error {
    tentaflow_s3::Error::NodeUnavailable(format!(
        "The bucket is kept on node {node}, which does not answer: {what}"
    ))
}

/// Passes a request on to `node` and its answer back.
pub async fn forward(
    instance_id: &str,
    node: &str,
    request: ForwardRequest,
) -> tentaflow_s3::Result<Forwarded> {
    let c = connection(node)
        .await
        .map_err(|e| unavailable(node, format!("{e:#}")))?;
    pass_on(&c, instance_id, request)
        .await
        .map_err(|e| unavailable(node, format!("{e:#}")))
}

/// [`forward`] over a given connection.
async fn pass_on(
    c: &Connection,
    instance_id: &str,
    mut request: ForwardRequest,
) -> Result<Forwarded> {
    let (send, mut recv) = c.open_bi().await?;
    let mut send = Sender::new(send);
    let has_body = !HttpBody::is_end_stream(&request.body);
    send.head(&Ask::Request(RequestHead {
        instance_id: instance_id.to_string(),
        method: request.parts.method.as_str().to_string(),
        uri: request.parts.uri.to_string(),
        headers: headers_out(&request.parts.headers),
        remote_ip: request.conn.ip,
        secure: request.conn.secure,
        request_id: request.request_id.clone(),
        has_body,
    }))
    .await?;
    if !has_body {
        send.finish();
    }
    let mut answer = read_head::<Answer>(&mut recv).await?;
    if has_body && matches!(answer, Answer::Continue) {
        let pump = send.body(&mut request.body);
        tokio::pin!(pump);
        let next = read_head::<Answer>(&mut recv);
        tokio::pin!(next);
        answer = tokio::select! {
            // An answer before the end of the body (a refusal) ends the
            // upload, as it does for a client of this node.
            biased;
            a = &mut next => a?,
            sent = &mut pump => match sent {
                Ok(()) | Err(Broken::Peer(_)) => next.await?,
                Err(Broken::Source(e)) => bail!("the client broke off: {e}"),
            },
        };
    }
    match answer {
        Answer::Response {
            status,
            headers,
            length,
        } => {
            let mut resp = http::Response::new(match length {
                Some(0) => Body::empty(),
                _ => Body::http_body(StreamBody::new(recv, length)),
            });
            *resp.status_mut() = http::StatusCode::from_u16(status)?;
            *resp.headers_mut() = headers_in(headers)?;
            Ok(Forwarded::Response(resp))
        }
        Answer::NotHome { home } => Ok(Forwarded::NotHome {
            home,
            request: Box::new(request),
        }),
        Answer::Refused { why } => bail!("{why}"),
        other => bail!("unexpected answer {other:?}"),
    }
}

async fn ask(node: &str, question: &Ask) -> Result<Answer> {
    let asked = async {
        let c = connection(node).await?;
        let (send, mut recv) = c.open_bi().await?;
        let mut send = Sender::new(send);
        send.head(question).await?;
        send.finish();
        read_head::<Answer>(&mut recv).await
    };
    match tokio::time::timeout(ASK_WAIT, asked).await {
        Ok(r) => r,
        Err(_) => bail!("no answer within {} s", ASK_WAIT.as_secs()),
    }
}

/// Free bytes on the volume of a host.
pub async fn free_space(instance_id: &str, node: &str) -> Result<u64> {
    let q = Ask::FreeSpace {
        instance_id: instance_id.to_string(),
    };
    match ask(node, &q).await? {
        Answer::FreeSpace { bytes } => Ok(bytes),
        Answer::Refused { why } => bail!("{why}"),
        other => bail!("unexpected answer {other:?}"),
    }
}

/// Asks a host for a bucket name this node wants to register.
pub async fn claim_name(
    instance_id: &str,
    node: &str,
    bucket: &str,
    bucket_id: &str,
) -> Result<NameAnswer> {
    let q = Ask::ClaimName {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        bucket_id: bucket_id.to_string(),
    };
    match ask(node, &q).await? {
        Answer::Name(a) => Ok(a),
        Answer::Refused { why } => bail!("{why}"),
        other => bail!("unexpected answer {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Names being registered
// ---------------------------------------------------------------------------

/// How long a name stays with the node that asked for it: long enough for
/// its registration to reach the other hosts.
pub const CLAIM_HOLD: Duration = Duration::from_secs(60);

struct Claim {
    node: String,
    bucket_id: String,
    until: Instant,
}

static CLAIMS: LazyLock<Mutex<HashMap<(String, String), Claim>>> = LazyLock::new(Default::default);

/// Keeps `bucket` for `node` unless another node holds it. A node's later
/// claim replaces its own earlier one: it settles its own clients itself.
pub fn claim_here(instance_id: &str, bucket: &str, node: &str, bucket_id: &str) -> bool {
    let now = Instant::now();
    let mut claims = CLAIMS.lock();
    claims.retain(|_, c| c.until > now);
    let key = (instance_id.to_string(), bucket.to_string());
    if claims.get(&key).is_some_and(|c| c.node != node) {
        return false;
    }
    claims.insert(
        key,
        Claim {
            node: node.to_string(),
            bucket_id: bucket_id.to_string(),
            until: now + CLAIM_HOLD,
        },
    );
    true
}

/// A bucket was deleted: its name is free again at once.
pub fn forget_claim(instance_id: &str, bucket: &str, bucket_id: &str) {
    let key = (instance_id.to_string(), bucket.to_string());
    let mut claims = CLAIMS.lock();
    if claims.get(&key).is_some_and(|c| c.bucket_id == bucket_id) {
        claims.remove(&key);
    }
}

// ---------------------------------------------------------------------------
// The home node
// ---------------------------------------------------------------------------

/// Requests of other nodes an instance is serving. A stop lets them finish
/// like the listeners' own, then cuts them.
pub struct Guests {
    count: tokio::sync::watch::Sender<usize>,
    cut: tokio::sync::watch::Sender<bool>,
}

impl Default for Guests {
    fn default() -> Self {
        Self {
            count: tokio::sync::watch::Sender::new(0),
            cut: tokio::sync::watch::Sender::new(false),
        }
    }
}

struct Guest(Arc<super::Running>);

impl Guest {
    fn enter(run: Arc<super::Running>) -> Self {
        run.guests.count.send_modify(|n| *n += 1);
        Self(run)
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.0.guests.count.send_modify(|n| *n -= 1);
    }
}

impl Guests {
    /// Waits until the last one left or `deadline`, then cuts the rest and
    /// gives them a moment to go.
    pub fn leave(&self, deadline: Instant) -> bool {
        let empty = |until: Instant| loop {
            if *self.count.borrow() == 0 {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        if empty(deadline) {
            return true;
        }
        let _ = self.cut.send(true);
        empty(Instant::now() + Duration::from_millis(500));
        false
    }
}

/// The home side of one request, apart from where the instance comes from.
struct Home {
    service: S3Service,
    engine: Arc<Engine>,
    cut: tokio::sync::watch::Receiver<bool>,
}

/// Serves the streams a peer opens on an accepted connection.
pub async fn serve_connection(c: Connection, peer: String, security: Arc<MeshSecurity>) {
    c.set_max_concurrent_bi_streams(VarInt::from_u32(MAX_STREAMS));
    c.set_receive_window(VarInt::from_u32(128 * 1024 * 1024));
    while let Ok((send, recv)) = c.accept_bi().await {
        let (peer, security) = (peer.clone(), security.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_stream(send, recv, &peer, &security).await {
                tracing::debug!(peer = %peer, "s3 cluster: stream: {e:#}");
            }
        });
    }
}

async fn serve_stream(
    send: SendStream,
    mut recv: RecvStream,
    peer: &str,
    security: &MeshSecurity,
) -> Result<()> {
    let mut send = Sender::new(send);
    let asked = tokio::time::timeout(HEAD_WAIT, read_head::<Ask>(&mut recv))
        .await
        .map_err(|_| anyhow!("no head within {} s", HEAD_WAIT.as_secs()))??;
    let (Ask::Request(RequestHead { instance_id, .. })
    | Ask::FreeSpace { instance_id }
    | Ask::ClaimName { instance_id, .. }) = &asked;
    let run = match admitted(security, instance_id, peer) {
        Ok(run) => run,
        Err(why) => {
            tracing::warn!(peer = %peer, instance = %instance_id, "s3 cluster: refused: {why}");
            send.head(&Answer::Refused { why }).await?;
            send.finish();
            return Ok(());
        }
    };
    let guest = Guest::enter(run);
    let run = &guest.0;
    match asked {
        Ask::Request(head) => {
            let home = Home {
                service: run.service.clone(),
                engine: run.engine.clone(),
                cut: run.guests.cut.subscribe(),
            };
            serve_request(home, head, send, recv, peer).await
        }
        Ask::FreeSpace { .. } => {
            let bytes = run.engine.volume().free_bytes()?;
            send.head(&Answer::FreeSpace { bytes }).await?;
            send.finish();
            Ok(())
        }
        Ask::ClaimName {
            bucket, bucket_id, ..
        } => {
            let a = run.platform.name_asked(&bucket, &bucket_id, peer)?;
            send.head(&Answer::Name(a)).await?;
            send.finish();
            Ok(())
        }
    }
}

/// The instance `peer` may ask about, or the refusal told to it.
fn admitted(
    security: &MeshSecurity,
    instance_id: &str,
    peer: &str,
) -> std::result::Result<Arc<super::Running>, String> {
    if !security.is_trusted(peer) {
        return Err("the node is not trusted".into());
    }
    let run = super::running(instance_id)
        .ok_or_else(|| "the instance does not run there now".to_string())?;
    match run.platform.is_host(peer) {
        Ok(true) => Ok(run),
        Ok(false) => Err("the asking node is not an approved host of the instance".into()),
        Err(e) => {
            tracing::warn!(instance = %instance_id, "s3 cluster: hosts not read: {e:#}");
            Err("the hosts of the instance are not known there now".into())
        }
    }
}

async fn serve_request(
    mut home: Home,
    head: RequestHead,
    mut send: Sender,
    recv: RecvStream,
    peer: &str,
) -> Result<()> {
    let wanted = Arc::new(tokio::sync::Notify::new());
    let headers = headers_in(head.headers)?;
    let body = if head.has_body {
        let length = headers
            .get(http::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let mut b = StreamBody::new(recv, length);
        b.wanted = Some(wanted.clone());
        Body::http_body(b)
    } else {
        Body::empty()
    };
    let mut req = http::Request::new(body);
    *req.method_mut() = http::Method::from_bytes(head.method.as_bytes())?;
    *req.uri_mut() = head.uri.parse()?;
    *req.headers_mut() = headers;
    let conn = ConnInfo {
        ip: head.remote_ip,
        secure: head.secure,
    };
    let served = GuardedService::new(home.service, home.engine, conn).serve_forwarded(
        req,
        &head.request_id,
        peer.to_string(),
    );
    tokio::pin!(served);
    let gone = send.stream.stopped();
    tokio::pin!(gone);
    let mut told = false;
    let answer = loop {
        tokio::select! {
            a = &mut served => break a,
            _ = wanted.notified(), if !told => {
                told = true;
                send.head(&Answer::Continue).await?;
            }
            // The entry gave up (its client left): stop the work, as the
            // listener does when a client hangs up.
            _ = &mut gone => bail!("the entry node gave up"),
            _ = cut(&mut home.cut) => bail!("the instance stopped"),
        }
    };
    let resp = match answer {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => bail!("no response: {e:?}"),
        Err(NotHome { home }) => {
            send.head(&Answer::NotHome { home }).await?;
            send.finish();
            return Ok(());
        }
    };
    let (parts, mut body) = resp.into_parts();
    send.head(&Answer::Response {
        status: parts.status.as_u16(),
        headers: headers_out(&parts.headers),
        length: HttpBody::size_hint(&body).exact(),
    })
    .await?;
    tokio::select! {
        sent = send.body(&mut body) => sent.map_err(|e| match e {
            Broken::Source(e) => anyhow!("reading the answer: {e}"),
            Broken::Peer(e) => anyhow!("the entry node gave up: {e}"),
        }),
        _ = cut(&mut home.cut) => bail!("the instance stopped"),
    }
}

async fn cut(rx: &mut tokio::sync::watch::Receiver<bool>) {
    // A dropped sender is a stopped instance too.
    let _ = rx.wait_for(|c| *c).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::repository::{self, s3 as repo};
    use crate::net::iroh::{IrohConfig, IrohEndpoint, ALPN_S3};

    const INSTANCE: &str = "s3-0000dddd";

    async fn endpoint(secret_key: iroh::SecretKey) -> IrohEndpoint {
        IrohEndpoint::bind(IrohConfig {
            secret_key,
            bind_addr: ([127, 0, 0, 1], 0).into(),
            relay_url: None,
            enable_lan_discovery: false,
            enable_dht_discovery: false,
            addr_filter: None,
            disable_portmapper: true,
        })
        .await
        .unwrap()
    }

    /// An instance running here and a peer that passes requests on to it,
    /// over a real connection. The peer is served only while it is a trusted
    /// node and an approved host, asked anew for every request of the same
    /// connection; and an approved one still vouches for nobody: a request
    /// without the client's signature is refused as if it came from outside.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn only_an_approved_host_is_served_and_it_vouches_for_nobody() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        conn.execute(
            "INSERT INTO addons (addon_id, name, version, package_id) VALUES (?1, 'S3', '1', ?2)",
            rusqlite::params![INSTANCE, repo::S3_PACKAGE_ID],
        )
        .unwrap();
        let db = Arc::new(crate::db::Db::from_connection(conn));
        let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[7u8; 32]));
        let security = Arc::new(MeshSecurity::new(db.clone(), cipher).unwrap());
        let dir = tempfile::tempdir().unwrap();
        crate::api::tls_identity::load_or_generate(dir.path(), "localhost", &[]).unwrap();
        let here = super::super::local_node_id();
        let host = |node: &str| {
            let settings = tentaflow_protocol::s3::S3NodeSettings {
                volume_path: dir.path().join("volume").display().to_string(),
                // Other tests give instances the IPv4 loopback, and two
                // instances may not name one address.
                bind: "[::1]:0".into(),
                plain_bind: None,
                region: "us-east-1".into(),
                tls_cert_path: Some(dir.path().join("cert.pem").display().to_string()),
                tls_key_path: Some(dir.path().join("key.pem").display().to_string()),
                durability: "relaxed".into(),
                access_log_retention_days: 30,
                access_log_archive_days: 365,
            };
            repository::upsert_addon_config_value(
                &db,
                INSTANCE,
                &super::super::settings_key(node),
                &serde_json::to_string(&settings).unwrap(),
                false,
                None,
            )
            .unwrap();
            repo::s3_host_join(&db, INSTANCE, node, "u-admin").unwrap()
        };
        assert_eq!(host(&here), repo::HostState::Approved);
        assert!(super::super::start(&db, INSTANCE, &dir.path().join("data")).unwrap());

        // The entry node's mesh identity is the key its connections prove.
        let peer = {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            crate::db::migrations::run(&conn).unwrap();
            let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[8u8; 32]));
            MeshSecurity::new(Arc::new(crate::db::Db::from_connection(conn)), cipher).unwrap()
        };
        let home = endpoint(iroh::SecretKey::generate()).await;
        let entry =
            endpoint(crate::mesh::iroh_manager::build_secret_key_from_security(&peer).unwrap())
                .await;
        let entry_id = peer.ed25519_public_key_hex();
        let addr = home
            .inner()
            .bound_sockets()
            .into_iter()
            .filter(|a| a.is_ipv4())
            .fold(iroh::EndpointAddr::new(home.id()), |a, s| a.with_ip_addr(s));
        {
            let (security, entry_id) = (security.clone(), entry_id.clone());
            tokio::spawn(async move {
                let c = home.inner().accept().await.unwrap().await.unwrap();
                assert_eq!(hex::encode(c.remote_id().as_bytes()), entry_id);
                serve_connection(c, entry_id, security).await;
                drop(home);
            });
        }
        let c = entry
            .connect_with(addr, ALPN_S3, transport_config())
            .await
            .unwrap();
        let send = || async {
            let (mut parts, _) = http::Request::new(()).into_parts();
            // CreateBucket: for a bucket it does not have, the home serves
            // nothing else.
            parts.method = http::Method::PUT;
            parts.uri = "/some-bucket".parse().unwrap();
            let request = ForwardRequest {
                parts,
                body: Body::empty(),
                conn: ConnInfo {
                    ip: Some([10, 0, 0, 7].into()),
                    secure: true,
                },
                request_id: "0123456789ABCDEF".into(),
            };
            match pass_on(&c, INSTANCE, request).await {
                Ok(Forwarded::Response(r)) => Ok(r),
                Ok(Forwarded::NotHome { .. }) => Err("not home".to_string()),
                Err(e) => Err(format!("{e:#}")),
            }
        };
        assert!(send().await.unwrap_err().contains("not trusted"));

        security
            .add_trusted_key(&entry_id, &peer.public_key_hex(), "entry", None)
            .unwrap();
        assert!(send().await.unwrap_err().contains("not an approved host"));
        assert_eq!(host(&entry_id), repo::HostState::Pending);
        assert!(send().await.unwrap_err().contains("not an approved host"));

        let decide = |approve: bool| {
            repo::s3_host_decide(&db, INSTANCE, &entry_id, approve, "u-admin", &here).unwrap()
        };
        assert!(matches!(decide(true), repo::HostDecision::Done(_)));
        let answer = send().await.unwrap();
        assert_eq!(answer.status(), http::StatusCode::FORBIDDEN);
        assert_eq!(answer.headers()["x-amz-request-id"], "0123456789ABCDEF");

        assert!(matches!(decide(false), repo::HostDecision::Done(_)));
        assert!(send().await.unwrap_err().contains("not an approved host"));
        tokio::task::spawn_blocking(|| super::super::stop(INSTANCE))
            .await
            .unwrap();
    }

    /// The reader of a body learns that its sender gave up, also when no
    /// length was announced, and that a finished one is short of its length.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_body_cut_short_never_looks_complete() {
        let home = endpoint(iroh::SecretKey::generate()).await;
        let entry = endpoint(iroh::SecretKey::generate()).await;
        let addr = home
            .inner()
            .bound_sockets()
            .into_iter()
            .filter(|a| a.is_ipv4())
            .fold(iroh::EndpointAddr::new(home.id()), |a, s| a.with_ip_addr(s));
        let (from, to) = tokio::join!(
            entry.connect_with(addr, ALPN_S3, transport_config()),
            async { home.inner().accept().await.unwrap().await.unwrap() }
        );
        let from = from.unwrap();
        let passed = |length: Option<u64>, finished: bool| {
            let (from, to) = (from.clone(), to.clone());
            async move {
                let mut sender = Sender::new(from.open_bi().await.unwrap().0);
                let data = Bytes::from_static(b"half");
                sender.stream.write_chunk(data).await.unwrap();
                if finished {
                    sender.finish();
                }
                drop(sender);
                let (_answer, recv) = to.accept_bi().await.unwrap();
                StreamBody::new(recv, length).collect().await
            }
        };
        assert_eq!(passed(None, true).await.unwrap().to_bytes(), "half");
        assert!(passed(None, false).await.is_err());
        assert!(passed(Some(8), true).await.is_err());
    }
}
