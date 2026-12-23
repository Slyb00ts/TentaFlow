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
//       Who does what:
//         * the home node checks the client's signature and every right
//           itself, from the unchanged request. The entry states only what
//           the home cannot see: the client's address, whether the client
//           used TLS, and the request id; the access log names the entry node
//           beside them;
//         * only a paired node (its node key, proven by QUIC) is served or
//           asked, checked for every stream; the connections of a node
//           removed from the mesh are closed, with what runs on them. No
//           addon reaches this: addons have no node key;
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
//       What one client or one node may hold up (audits S3-8-1 B5, S3-8-1-3
//       A1): an answer its client does not read stays in the stream's window,
//       and all the streams of a connection share the connection's. A small
//       answer, and the answer to a request with a body, is read whole into
//       memory at once when it has room there, which all such answers of the
//       node share and of which one client has a share (`HELD`, audits N1,
//       R1). Without room it is passed on as it comes, in a place of the
//       connection that is never refused: the home has done what was asked,
//       and a client told to slow down would ask again (audit R3). A larger
//       answer to a request without a body waits at the home, behind its
//       head, until the entry says "go": it finishes its own half of the
//       stream, which a request without a body leaves open for this. The
//       entry does so once the answer has a place
//       (`tentaflow_s3::relay::Places`), and the places of a connection
//       together are less than its window, so the head of an answer always
//       gets through. The home says every few seconds that it is still
//       working; an entry that hears nothing gives up, so a long operation is
//       not cut and a dead one does not hold the client. The uploads an
//       instance takes from all nodes share one budget, of which one owner
//       (all their keys and links) has a quarter and one link a few, and
//       one that brings less than 64 KiB in a minute is dropped (audits N2,
//       R4).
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
use bytes::{Buf, Bytes, BytesMut};
use http_body_util::BodyExt;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use hyper::http::{self, HeaderMap, HeaderName, HeaderValue};
use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, VarInt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tentaflow_s3::authz::ConnInfo;
use tentaflow_s3::forward::{Body, ForwardRequest, Forwarded, HomeNote, S3Service};
use tentaflow_s3::relay::{
    Client, HeldAnswers, HeldLimits, KeyShares, PlaceLimits, Places, UploadPlaces,
};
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
/// Bytes a stream may hold that its reader has not taken yet. 2 MiB carry
/// 100 MB/s over a link of 20 ms, far more inside one building.
const STREAM_WINDOW: u32 = 2 * 1024 * 1024;
/// The same for all the streams of a connection together.
const CONNECTION_WINDOW: u32 = 160 * 1024 * 1024;
/// Room in the window that was given back and the other end does not know of:
/// QUIC tells it only once there is an eighth of the window to tell.
const UNTOLD_ROOM: u32 = CONNECTION_WINDOW / 8;
/// Answers a node passes on from one other node. The windows of those on one
/// connection, with the room the home may not know of, leave 16 MiB for heads
/// and small answers.
const ANSWERS: PlaceLimits = PlaceLimits {
    per_line: 60,
    per_client: 64,
    client_wait: Duration::from_secs(10),
    line_wait: Duration::from_secs(10),
};
const _: () = assert!(
    ANSWERS.per_line as u64 * STREAM_WINDOW as u64 + UNTOLD_ROOM as u64 + 16 * 1024 * 1024
        <= CONNECTION_WINDOW as u64
);
/// An answer up to this length goes out right behind its head.
const SMALL: u64 = 64 * 1024;
/// Longest answer to a request with a body: an XML document, at most the
/// results of a DeleteObjects for 1000 keys.
const LONGEST_REPORT: usize = 16 * 1024 * 1024;
/// Connections kept to one peer. Each is driven by one task on either side,
/// so one connection tops out at what one core encrypts; requests spread
/// over them.
const CONNECTIONS: usize = 4;
/// Uploads of other nodes one instance takes at a time, over all connections.
pub const UPLOADS: usize = 128;
/// Of them, the uploads of one owner, through all their keys and links
/// (audits N2, R4).
pub const UPLOADS_PER_OWNER: usize = UPLOADS / 4;
/// Of those, the uploads through one link (audit R4): anybody who has it
/// may use it.
pub const UPLOADS_PER_LINK: usize = 4;
/// Answers of other nodes this node holds whole at a time, over all
/// instances and connections (audits N1, R1): the documents of 16 answers to
/// requests with a body, or thousands of short answers; of one client, the
/// longest document. A client takes at least 64 KiB of such an answer a
/// minute, or loses it.
const HELD: HeldLimits = HeldLimits {
    bytes: 256 * 1024 * 1024,
    share: LONGEST_REPORT,
    least: 64 * 1024,
    stall: Duration::from_secs(60),
};
static HELD_ANSWERS: LazyLock<HeldAnswers> = LazyLock::new(|| HeldAnswers::new(HELD));
/// How often an open connection is asked whether its peer is still paired.
const TRUST_CHECK: Duration = Duration::from_secs(1);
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
/// little, and a fresh buffer for each would cost more than the copy. A body
/// whose length is known gets no larger one than what is left of it (audit
/// R2).
const READ_CHUNK: usize = 256 * 1024;
const READ_MIN: usize = 32 * 1024;

/// Reset and stop code: the transfer was abandoned.
const ABORTED: VarInt = VarInt::from_u32(1);

/// Time limits of a forwarded request.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// The entry gives up a home it heard nothing from for this long, unless
    /// it is still passing the body on.
    silence: Duration,
    /// How often the home says that it is still working.
    working: Duration,
    /// How long an upload waits for its turn at the home.
    upload_wait: Duration,
    /// How long an upload may bring too little while the home waits for
    /// data...
    upload_stall: Duration,
    /// ... and what is too little.
    upload_least: u64,
}

const LIMITS: Limits = Limits {
    silence: Duration::from_secs(30),
    working: Duration::from_secs(10),
    upload_wait: Duration::from_secs(10),
    upload_stall: Duration::from_secs(60),
    upload_least: 64 * 1024,
};

/// Transport settings of the connections this node dials.
pub fn transport_config() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .keep_alive_interval(KEEP_ALIVE)
        .max_idle_timeout(Some(
            IDLE.try_into().expect("a short timeout fits in a VarInt"),
        ))
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_STREAMS))
        .stream_receive_window(VarInt::from_u32(STREAM_WINDOW))
        .receive_window(VarInt::from_u32(CONNECTION_WINDOW))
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
    /// The host asked for this name and does not register it after all.
    ReleaseName {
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
    /// The bucket the entry took the request for.
    #[serde(default)]
    bucket_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Header(String, #[serde(with = "serde_bytes")] Vec<u8>);

#[derive(Debug, Serialize, Deserialize)]
enum Answer {
    /// The home's engine started to read: send the body.
    Continue,
    /// No answer yet, the home is still at it.
    Working,
    Response {
        status: u16,
        headers: Vec<Header>,
        /// Length of the body that follows, when it is known.
        length: Option<u64>,
        /// The bucket a CreateBucket made.
        #[serde(default)]
        made: Option<String>,
        /// The key whose signature the home verified (of a session its
        /// parent key).
        #[serde(default)]
        caller: Option<String>,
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
    Released,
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

    /// Passes a body on to its end, or until the other end wants no more of it.
    /// That has to be asked for beside the write: a write that waits for room
    /// is not told when the connection as a whole had none at that moment
    /// (noq 1.2), and would wait, with all it holds, until the connection ends.
    async fn body(&mut self, body: &mut Body) -> std::result::Result<(), Broken> {
        let unwanted = self.stream.stopped();
        tokio::pin!(unwanted);
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| Broken::Source(e.to_string()))?;
            // HTTP trailers carry nothing of S3: checksums sent after the
            // data are part of the (aws-chunked) body.
            if let Ok(data) = frame.into_data() {
                let sent = tokio::select! {
                    biased;
                    sent = self.stream.write_chunk(data) => sent.map_err(|e| e.to_string()),
                    _ = &mut unwanted => Err("it wants no more of the body".into()),
                };
                sent.map_err(Broken::Peer)?;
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

/// The heads at the start of a stream. Nothing after the head asked for is
/// read, so the body is still in `recv`.
struct Heads {
    recv: RecvStream,
    /// What of the next head has arrived, its length (4 bytes) first.
    buf: BytesMut,
}

impl Heads {
    fn new(recv: RecvStream) -> Self {
        Self {
            recv,
            buf: BytesMut::new(),
        }
    }

    /// The next head. Dropping the future loses nothing: the next call goes
    /// on where it stopped.
    async fn next<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        let mut piece = [0u8; 4096];
        loop {
            let missing = if self.buf.len() < 4 {
                4 - self.buf.len()
            } else {
                let len = (&self.buf[..4]).get_u32() as usize;
                if len > MAX_HEAD {
                    bail!("head of {len} bytes");
                }
                if self.buf.len() == 4 + len {
                    let head = self.buf.split().freeze().slice(4..);
                    return Ok(ciborium::de::from_reader(head.as_ref())?);
                }
                4 + len - self.buf.len()
            };
            let part = missing.min(piece.len());
            match self.recv.read(&mut piece[..part]).await? {
                Some(n) => self.buf.extend_from_slice(&piece[..n]),
                None => bail!("the stream ended inside a head"),
            }
        }
    }

    /// The home's next answer that says more than "still working". With a
    /// limit, hearing nothing at all for that long is an error.
    async fn answer(&mut self, silence: Option<Duration>) -> Result<Answer> {
        loop {
            let next = self.next::<Answer>();
            let heard = match silence {
                Some(limit) => within(limit, next).await?,
                None => next.await?,
            };
            if !matches!(heard, Answer::Working) {
                return Ok(heard);
            }
        }
    }
}

/// `what` of the other node, which must not take longer than `limit`.
async fn within<T>(
    limit: Duration,
    what: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(limit, what).await {
        Ok(r) => r,
        Err(_) => bail!("nothing heard from it for {limit:?}"),
    }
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
    stall: Option<Stall>,
}

/// Runs while the reader of a body waits for data: in `limit` from when it
/// began to wait at least `least` bytes must come. Single bytes now and then
/// would keep an upload's place for good (audit N2).
struct Stall {
    limit: Duration,
    least: u64,
    /// Bytes since the last wait that brought enough.
    brought: u64,
    timer: Pin<Box<tokio::time::Sleep>>,
    waiting: bool,
}

impl Stall {
    fn new(limit: Duration, least: u64) -> Self {
        Self {
            limit,
            least: least.max(1),
            brought: 0,
            timer: Box::pin(tokio::time::sleep(limit)),
            waiting: false,
        }
    }

    /// `n` bytes came: the wait is over once they are enough.
    fn came(&mut self, n: u64) {
        self.brought += n;
        if self.brought >= self.least {
            self.waiting = false;
            self.brought = 0;
        }
    }

    fn why(&self) -> String {
        match self.brought {
            0 => format!("no data for {:?}", self.limit),
            n => format!("{n} bytes in {:?}, fewer than {}", self.limit, self.least),
        }
    }

    /// Nothing arrived now; ready once that is so for the whole limit.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if !self.waiting {
            self.waiting = true;
            let until = tokio::time::Instant::now() + self.limit;
            self.timer.as_mut().reset(until);
        }
        std::future::Future::poll(self.timer.as_mut(), cx)
    }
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
            stall: None,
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
            let left = this.length.map_or(u64::MAX, |n| n.saturating_sub(this.got));
            // One byte more than is left: the end of the stream, or more
            // than was announced, is seen in the same read.
            let size =
                usize::try_from(left.saturating_add(1)).map_or(READ_CHUNK, |n| n.min(READ_CHUNK));
            this.buf = BytesMut::zeroed(size);
        }
        match this.recv.poll_read(cx, &mut this.buf) {
            Poll::Pending => {
                let stalled = this.stall.as_mut();
                match stalled.and_then(|s| s.poll(cx).is_ready().then(|| s.why())) {
                    Some(why) => failed(this, why),
                    None => Poll::Pending,
                }
            }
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
                if let Some(stall) = &mut this.stall {
                    stall.came(n as u64);
                }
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
struct Peer {
    connections: Vec<Connection>,
    /// The answers that arrive over them.
    places: Arc<Places>,
    /// Until when no new dial is tried, and why the last one failed.
    down: Option<(Instant, String)>,
    /// One dial at a time; whoever waits uses its connection.
    dial: Arc<tokio::sync::Mutex<()>>,
}

impl Default for Peer {
    fn default() -> Self {
        Self {
            connections: Vec::new(),
            places: Places::new(ANSWERS),
            down: None,
            dial: Arc::default(),
        }
    }
}

static PEERS: LazyLock<Mutex<HashMap<String, Peer>>> = LazyLock::new(Default::default);
static NEXT: AtomicUsize = AtomicUsize::new(0);

pub(super) fn mesh() -> Result<Arc<IrohMeshManager>> {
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
    // In turn, unless one has more room for an answer than the next.
    let next = NEXT.fetch_add(1, Ordering::Relaxed) % p.connections.len();
    let (rest, first) = p.connections.split_at(next);
    let c = first
        .iter()
        .chain(rest)
        .min_by_key(|c| p.places.used(c.stable_id()));
    Ok((c.cloned(), full, p.dial.clone()))
}

fn places(node: &str) -> Arc<Places> {
    let mut peers = PEERS.lock();
    peers.entry(node.to_string()).or_default().places.clone()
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
    pass_on(
        &c,
        instance_id,
        request,
        &places(node),
        &HELD_ANSWERS,
        LIMITS,
    )
    .await
    .map_err(|e| {
        e.downcast::<tentaflow_s3::Error>()
            .unwrap_or_else(|e| unavailable(node, format!("{e:#}")))
    })
}

/// [`forward`] over a given connection.
async fn pass_on(
    c: &Connection,
    instance_id: &str,
    mut request: ForwardRequest,
    places: &Arc<Places>,
    held: &HeldAnswers,
    limits: Limits,
) -> Result<Forwarded> {
    let has_body = !HttpBody::is_end_stream(&request.body);
    let head = Ask::Request(RequestHead {
        instance_id: instance_id.to_string(),
        method: request.parts.method.as_str().to_string(),
        uri: request.parts.uri.to_string(),
        headers: headers_out(&request.parts.headers),
        remote_ip: request.conn.ip,
        secure: request.conn.secure,
        request_id: request.request_id.clone(),
        has_body,
        bucket_id: request.bucket_id.clone(),
    });
    // Also a connection without room for one more stream or byte is a home
    // that does not answer.
    let (mut send, mut heads) = within(limits.silence, async {
        let (send, recv) = c.open_bi().await?;
        let mut send = Sender::new(send);
        send.head(&head).await?;
        Ok((send, Heads::new(recv)))
    })
    .await?;
    let mut answer = heads.answer(Some(limits.silence)).await?;
    if has_body && matches!(answer, Answer::Continue) {
        let pump = send.body(&mut request.body);
        tokio::pin!(pump);
        let mut pumping = true;
        answer = loop {
            // How fast the body goes is the client's and the home's matter
            // (the home gives up a body that brings nothing); after it the
            // home is silent only when something is wrong.
            let silence = (!pumping).then_some(limits.silence);
            tokio::select! {
                // An answer before the end of the body (a refusal) ends the
                // upload, as it does for a client of this node.
                biased;
                a = heads.answer(silence) => break a?,
                sent = &mut pump, if pumping => match sent {
                    Ok(()) | Err(Broken::Peer(_)) => pumping = false,
                    Err(Broken::Source(e)) => bail!("the client broke off: {e}"),
                },
            }
        };
    }
    let recv = heads.recv;
    match answer {
        Answer::Response {
            status,
            headers,
            length,
            made,
            caller,
        } => {
            let mut body = StreamBody::new(recv, length);
            let body = if length == Some(0) {
                Body::empty()
            } else if waits_for_go(has_body, length) {
                let client = Client::new(request.conn.ip, caller.clone());
                let Some(place) = places.enter(c.stable_id(), client).await else {
                    return Err(tentaflow_s3::Error::Busy(
                        "the client takes too many answers of another node at once".into(),
                    )
                    .into());
                };
                send.finish();
                place.carry(Body::http_body(body))
            } else {
                // The home has done what was asked: the client gets the
                // answer, never a request to ask again (audit R3). Held whole
                // when its length is known and there is room for it at once,
                // in the node's memory and the client's share (audits N1, R1,
                // R2); else passed on as it comes, in a place of the
                // connection.
                let holder = holder(&request, caller.clone());
                let room = length
                    .filter(|n| *n <= LONGEST_REPORT as u64)
                    .and_then(|n| held.room(&holder, n));
                match room {
                    Some(room) => {
                        body.stall = Some(Stall::new(limits.silence, 1));
                        held.read(room, body).await.map_err(|e| anyhow!("{e}"))?
                    }
                    None => {
                        let client = Client::new(request.conn.ip, caller.clone());
                        let place = places.enter_owed(c.stable_id(), client).await;
                        place.carry(Body::http_body(body))
                    }
                }
            };
            let mut resp = http::Response::new(body);
            *resp.status_mut() = http::StatusCode::from_u16(status)?;
            *resp.headers_mut() = headers_in(headers)?;
            resp.extensions_mut().insert(HomeNote { made, caller });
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

/// Whose share of the answers held whole an answer takes (audit R1): that of
/// the key the home verified, wherever its requests come from; for a link,
/// which anybody who has it may use, and for an unsigned request, that of
/// the address as well.
fn holder(request: &ForwardRequest, caller: Option<String>) -> Client {
    let link = tentaflow_s3::access::is_signed_link(request.parts.uri.query());
    let ip = request.conn.ip.filter(|_| link || caller.is_none());
    Client::new(ip, caller)
}

/// Does the body of an answer wait for the entry's "go"? Both ends decide it
/// from the same facts. A request with a body ended its half of the stream
/// with that body; its answer is an XML document, never an object.
fn waits_for_go(has_body: bool, length: Option<u64>) -> bool {
    !has_body && length.is_none_or(|n| n > SMALL)
}

async fn ask(node: &str, question: &Ask) -> Result<Answer> {
    let asked = async { ask_on(&connection(node).await?, question).await };
    match tokio::time::timeout(ASK_WAIT, asked).await {
        Ok(r) => r,
        Err(_) => bail!("no answer within {} s", ASK_WAIT.as_secs()),
    }
}

async fn ask_on(c: &Connection, question: &Ask) -> Result<Answer> {
    let (send, recv) = c.open_bi().await?;
    let mut send = Sender::new(send);
    send.head(question).await?;
    send.finish();
    Heads::new(recv).next::<Answer>().await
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

/// Gives back a name [`claim_name`] got for this bucket id.
pub async fn release_name(
    instance_id: &str,
    node: &str,
    bucket: &str,
    bucket_id: &str,
) -> Result<()> {
    let q = Ask::ReleaseName {
        instance_id: instance_id.to_string(),
        bucket: bucket.to_string(),
        bucket_id: bucket_id.to_string(),
    };
    match ask(node, &q).await? {
        Answer::Released => Ok(()),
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

/// The bucket was deleted or is not registered after all: its name is free
/// again at once. A name kept for another bucket stays.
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

/// A request of another node, or of the console, in the instance it works
/// with. Made by [`super::guest`] only, under the lock a stop takes the
/// instance away with.
pub struct Guest(Arc<super::Running>);

impl Guest {
    pub fn enter(run: &Arc<super::Running>) -> Self {
        run.guests.count.send_modify(|n| *n += 1);
        Self(run.clone())
    }

    pub fn running(&self) -> &Arc<super::Running> {
        &self.0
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
    uploads: Arc<tokio::sync::Semaphore>,
    upload_owners: Arc<KeyShares>,
    upload_links: Arc<KeyShares>,
    cut: tokio::sync::watch::Receiver<bool>,
    guest: Guest,
}

/// The place of a request among the instance's guests. It travels in the
/// request's extensions, so work that goes on after the entry gave up keeps
/// it to its end (review S3-8-1-2 I2).
#[derive(Clone)]
struct Visit {
    _guest: Arc<Guest>,
}

/// Closes a connection once its peer was removed from the mesh; ends with the
/// connection.
pub async fn close_when_removed(c: Connection, peer: String, security: Arc<MeshSecurity>) {
    let removed = async {
        while security.is_trusted(&peer) {
            tokio::time::sleep(TRUST_CHECK).await;
        }
    };
    tokio::select! {
        _ = c.closed() => {}
        _ = removed => {
            tracing::warn!(peer = %peer, "s3 cluster: the node was removed from the mesh, connection closed");
            c.close(ABORTED, b"untrusted");
        }
    }
}

/// Serves the streams `peer` opens on an accepted connection.
pub async fn serve_connection(c: Connection, peer: String, security: Arc<MeshSecurity>) {
    serve_connection_within(c, peer, security, LIMITS).await
}

async fn serve_connection_within(
    c: Connection,
    peer: String,
    security: Arc<MeshSecurity>,
    limits: Limits,
) {
    c.set_max_concurrent_bi_streams(VarInt::from_u32(MAX_STREAMS));
    c.set_receive_window(VarInt::from_u32(CONNECTION_WINDOW));
    tokio::spawn(close_when_removed(
        c.clone(),
        peer.clone(),
        security.clone(),
    ));
    while let Ok((send, recv)) = c.accept_bi().await {
        let (peer, security) = (peer.clone(), security.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_stream(send, recv, &peer, &security, limits).await {
                tracing::debug!(peer = %peer, "s3 cluster: stream: {e:#}");
            }
        });
    }
}

async fn serve_stream(
    send: SendStream,
    recv: RecvStream,
    peer: &str,
    security: &MeshSecurity,
    limits: Limits,
) -> Result<()> {
    let mut send = Sender::new(send);
    let mut heads = Heads::new(recv);
    let asked = within(HEAD_WAIT, heads.next::<Ask>()).await?;
    let recv = heads.recv;
    let (Ask::Request(RequestHead { instance_id, .. })
    | Ask::FreeSpace { instance_id }
    | Ask::ClaimName { instance_id, .. }
    | Ask::ReleaseName { instance_id, .. }) = &asked;
    let guest = match admitted(security, instance_id, peer) {
        Ok(guest) => guest,
        Err(why) => {
            tracing::warn!(peer = %peer, instance = %instance_id, "s3 cluster: refused: {why}");
            send.head(&Answer::Refused { why }).await?;
            send.finish();
            return Ok(());
        }
    };
    let run = guest.0.clone();
    match asked {
        Ask::Request(head) => {
            let home = Home {
                service: run.service.clone(),
                engine: run.engine.clone(),
                uploads: run.uploads.clone(),
                upload_owners: run.upload_owners.clone(),
                upload_links: run.upload_links.clone(),
                cut: run.guests.cut.subscribe(),
                guest,
            };
            serve_request(home, head, send, recv, peer, limits).await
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
        Ask::ReleaseName {
            instance_id,
            bucket,
            bucket_id,
        } => {
            forget_claim(&instance_id, &bucket, &bucket_id);
            send.head(&Answer::Released).await?;
            send.finish();
            Ok(())
        }
    }
}

/// The instance `peer` may ask about, held from stopping under the request,
/// or the refusal told to it.
fn admitted(
    security: &MeshSecurity,
    instance_id: &str,
    peer: &str,
) -> std::result::Result<Guest, String> {
    if !security.is_trusted(peer) {
        return Err("the node is not trusted".into());
    }
    super::guest(instance_id).ok_or_else(|| "the instance does not run there now".to_string())
}

async fn serve_request(
    mut home: Home,
    head: RequestHead,
    mut send: Sender,
    recv: RecvStream,
    peer: &str,
    limits: Limits,
) -> Result<()> {
    let wanted = Arc::new(tokio::sync::Notify::new());
    let headers = headers_in(head.headers)?;
    let mut go = None;
    let body = if head.has_body {
        let length = headers
            .get(http::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok());
        let mut b = StreamBody::new(recv, length);
        b.wanted = Some(wanted.clone());
        b.stall = Some(Stall::new(limits.upload_stall, limits.upload_least));
        Body::http_body(b)
    } else {
        go = Some(recv);
        Body::empty()
    };
    let mut req = http::Request::new(body);
    *req.method_mut() = http::Method::from_bytes(head.method.as_bytes())?;
    *req.uri_mut() = head.uri.parse()?;
    *req.headers_mut() = headers;
    let visit = Visit {
        _guest: Arc::new(home.guest),
    };
    req.extensions_mut().insert(visit.clone());
    if head.has_body {
        let places = UploadPlaces::new(
            home.uploads,
            home.upload_owners,
            home.upload_links,
            limits.upload_wait,
        );
        req.extensions_mut().insert(places);
    }
    let conn = ConnInfo {
        ip: head.remote_ip,
        secure: head.secure,
    };
    let served = GuardedService::new(home.service, home.engine, conn).serve_forwarded(
        req,
        &head.request_id,
        peer.to_string(),
        head.bucket_id,
    );
    let gone = send.stream.stopped();
    let answer = tokio::select! {
        a = announced(&mut send, &wanted, limits.working, served) => a?,
        // The entry gave up (its client left): stop the work, as the
        // listener does when a client hangs up.
        _ = gone => bail!("the entry node gave up"),
        _ = cut(&mut home.cut) => bail!("the instance stopped"),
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
    tokio::select! {
        sent = send_answer(&mut send, go, resp, limits) => sent,
        _ = cut(&mut home.cut) => bail!("the instance stopped"),
    }
}

/// Sends the answer to a request. `go` is the entry's half of the stream when
/// the request had no body.
async fn send_answer(
    send: &mut Sender,
    go: Option<RecvStream>,
    resp: http::Response<Body>,
    limits: Limits,
) -> Result<()> {
    let (mut parts, mut body) = resp.into_parts();
    let note = parts.extensions.remove::<HomeNote>().unwrap_or_default();
    // The stream of a stored object does not know its length, its head does.
    let length = HttpBody::size_hint(&body).exact().or_else(|| {
        let length = parts.headers.get(http::header::CONTENT_LENGTH)?;
        length.to_str().ok()?.parse().ok()
    });
    send.head(&Answer::Response {
        status: parts.status.as_u16(),
        headers: headers_out(&parts.headers),
        length,
        made: note.made,
        caller: note.caller,
    })
    .await?;
    if let Some(mut go) = go.filter(|_| waits_for_go(false, length)) {
        within(limits.silence, async {
            match go.read(&mut [0]).await? {
                None => Ok(()),
                Some(_) => bail!("a body nobody announced"),
            }
        })
        .await?;
    }
    send.body(&mut body).await.map_err(|e| match e {
        Broken::Source(e) => anyhow!("reading the answer: {e}"),
        Broken::Peer(e) => anyhow!("the entry node gave up: {e}"),
    })
}

/// Does `work` and tells the entry meanwhile to send the body, once `wanted`
/// says so, and `every` so often that the work goes on. The words go out
/// beside the work, which never waits for them; one under way is finished
/// before the result is handed back, so the stream stays readable.
async fn announced<T>(
    send: &mut Sender,
    wanted: &tokio::sync::Notify,
    every: Duration,
    work: impl std::future::Future<Output = T>,
) -> Result<T> {
    let (say, mut said) = tokio::sync::mpsc::unbounded_channel::<Answer>();
    let telling = async {
        while let Some(a) = said.recv().await {
            send.head(&a).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    // It owns `say`: the channel closes with the work, and the telling ends.
    let working = async move {
        tokio::pin!(work);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        let mut asked = false;
        let done = loop {
            // A closed channel means the telling failed, which ends this too.
            let _ = tokio::select! {
                done = &mut work => break done,
                _ = wanted.notified(), if !asked => {
                    asked = true;
                    say.send(Answer::Continue)
                }
                _ = tick.tick() => say.send(Answer::Working),
            };
        };
        Ok::<_, anyhow::Error>(done)
    };
    let (done, ()) = tokio::try_join!(working, telling)?;
    Ok(done)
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

    /// Review S3-8-1 R-8: a request of another node takes the instance and its
    /// place among the guests in one step. The test stops it between the two, by
    /// holding the counter, and stops the instance then: the stop may not take
    /// the instance away, or it would close the engine under a request it did
    /// not count.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_stop_cannot_pass_a_guest_that_is_not_counted_yet() {
        use super::super::{guest, running, stop_locked, LIFECYCLE, RUNNING};
        const INSTANCE: &str = "s3-0000ffff";
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrations::run(&conn).unwrap();
        let db = Arc::new(crate::db::Db::from_connection(conn));
        let dir = tempfile::tempdir().unwrap();
        crate::api::tls_store::TlsStore::open(dir.path().into(), "localhost".into(), Vec::new());
        let settings = settings_in(dir.path(), "127.0.0.1:0");
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            &super::super::settings_key(&super::super::local_node_id()),
            &serde_json::to_string(&settings).unwrap(),
            false,
            None,
        )
        .unwrap();
        assert!(super::super::start(&db, INSTANCE, &dir.path().join("data")).unwrap());

        let run = running(INSTANCE).unwrap();
        let moment = Duration::from_millis(400);
        let (came, entering) = std::sync::mpsc::channel();
        let counter = run.guests.count.borrow();
        let entry = std::thread::spawn(move || {
            came.send(()).unwrap();
            guest(INSTANCE)
        });
        entering.recv().unwrap();
        // It has the instance once it holds the list of them and waits there.
        for _ in 0..10 {
            if RUNNING.try_lock_for(moment).is_none() {
                break;
            }
        }
        let (came, stopping) = std::sync::mpsc::channel();
        let stop = std::thread::spawn(move || {
            let _one = LIFECYCLE.lock();
            came.send(()).unwrap();
            stop_locked(INSTANCE)
        });
        stopping.recv().unwrap();
        std::thread::sleep(moment);
        let taken = *run.shutdown.borrow();
        drop(counter);
        let visiting = entry.join().unwrap();
        assert!(
            !taken,
            "the stop took the instance from a guest it had not counted"
        );
        let visiting = visiting.expect("the guest was first");
        std::thread::sleep(moment);
        assert!(!stop.is_finished(), "the stop did not wait for the guest");
        assert!(
            run.engine.work().is_ok(),
            "the engine was closed under the guest"
        );
        drop(visiting);
        tokio::task::spawn_blocking(move || stop.join().unwrap())
            .await
            .unwrap();
        assert!(run.engine.work().is_err() && guest(INSTANCE).is_none());
    }

    fn settings_in(dir: &std::path::Path, bind: &str) -> tentaflow_protocol::s3::S3NodeSettings {
        tentaflow_protocol::s3::S3NodeSettings {
            volume_path: dir.join("volume").display().to_string(),
            bind: bind.into(),
            plain_bind: None,
            region: "us-east-1".into(),
            tls_cert_path: Some(dir.join("cert.pem").display().to_string()),
            tls_key_path: Some(dir.join("key.pem").display().to_string()),
            public_url: None,
            durability: "relaxed".into(),
            access_log_retention_days: 30,
            access_log_archive_days: 365,
            enabled: true,
            index_db: None,
        }
    }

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
    /// over a real connection. Only a paired node is served, and it vouches
    /// for nobody: a request without the client's signature is refused as if
    /// it came from outside. A node removed from the mesh is not served on a
    /// connection it already has, and loses the connection with what runs on
    /// it. Who may not write takes no place among the uploads, and learns
    /// nothing about them (audit S3-8-1-3 A3).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn only_a_paired_node_is_served_and_it_vouches_for_nobody() {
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
        crate::api::tls_store::TlsStore::open(dir.path().into(), "localhost".into(), Vec::new());
        // Other tests give instances the IPv4 loopback, and two instances may
        // not name one address.
        let settings = settings_in(dir.path(), "[::1]:0");
        repository::upsert_addon_config_value(
            &db,
            INSTANCE,
            &super::super::settings_key(&super::super::local_node_id()),
            &serde_json::to_string(&settings).unwrap(),
            false,
            None,
        )
        .unwrap();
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
        let short = Limits {
            upload_wait: Duration::from_millis(100),
            ..LIMITS
        };
        {
            let (security, entry_id) = (security.clone(), entry_id.clone());
            tokio::spawn(async move {
                while let Some(incoming) = home.inner().accept().await {
                    let c = incoming.await.unwrap();
                    assert_eq!(hex::encode(c.remote_id().as_bytes()), entry_id);
                    let (security, entry_id) = (security.clone(), entry_id.clone());
                    tokio::spawn(serve_connection_within(c, entry_id, security, short));
                }
            });
        }
        let dial = || async {
            entry
                .connect_with(addr.clone(), ALPN_S3, transport_config())
                .await
                .unwrap()
        };
        let closed = |c: Connection| async move {
            let why = tokio::time::timeout(Duration::from_secs(5), c.closed()).await;
            format!("{}", why.expect("the connection was kept"))
        };
        let send = |c: Connection, body: &'static str| async move {
            let (mut parts, _) = http::Request::new(()).into_parts();
            // CreateBucket: for a bucket it does not have, the home serves
            // nothing else.
            parts.method = http::Method::PUT;
            parts.uri = "/some-bucket".parse().unwrap();
            let request = ForwardRequest {
                parts,
                body: if body.is_empty() {
                    Body::empty()
                } else {
                    Body::from(body.to_string())
                },
                conn: ConnInfo {
                    ip: Some([10, 0, 0, 7].into()),
                    secure: true,
                },
                request_id: "0123456789ABCDEF".into(),
                bucket_id: None,
            };
            let places = Places::new(ANSWERS);
            match pass_on(&c, INSTANCE, request, &places, &HELD_ANSWERS, LIMITS).await {
                Ok(Forwarded::Response(r)) => Ok(r),
                Ok(Forwarded::NotHome { .. }) => Err("not home".to_string()),
                Err(e) => Err(format!("{e:#}")),
            }
        };
        assert!(closed(dial().await).await.contains("untrusted"));

        security
            .add_trusted_key(&entry_id, &peer.public_key_hex(), "entry", None)
            .unwrap();
        let c = dial().await;
        let answer = send(c.clone(), "").await.unwrap();
        assert_eq!(answer.status(), http::StatusCode::FORBIDDEN);
        assert_eq!(answer.headers()["x-amz-request-id"], "0123456789ABCDEF");

        // Review S3-8-1-2 I3: a name this node keeps for another one is free
        // when that one gives it back, but only the bucket it was kept for.
        let name = |bucket_id: &str| Ask::ClaimName {
            instance_id: INSTANCE.into(),
            bucket: "new-name".into(),
            bucket_id: bucket_id.into(),
        };
        let give_back = |bucket_id: &str| Ask::ReleaseName {
            instance_id: INSTANCE.into(),
            bucket: "new-name".into(),
            bucket_id: bucket_id.into(),
        };
        let asked = ask_on(&c, &name("id-1")).await.unwrap();
        assert!(matches!(asked, Answer::Name(NameAnswer::Yours)));
        let third = |id: &str| claim_here(INSTANCE, "new-name", "third-node", id);
        for (what, id, free) in [
            ("another bucket's", "id-0", false),
            ("its own", "id-1", true),
        ] {
            let answer = ask_on(&c, &give_back(id)).await.unwrap();
            assert!(matches!(answer, Answer::Released), "{what}: {answer:?}");
            assert_eq!(third("id-3"), free, "{what}");
        }

        let uploads = super::super::running(INSTANCE).unwrap().uploads.clone();
        let all = uploads.acquire_many(UPLOADS as u32).await.unwrap();
        for body in ["body", ""] {
            let answer = send(c.clone(), body).await.unwrap();
            assert_eq!(answer.status(), http::StatusCode::FORBIDDEN);
        }
        drop(all);

        // A stream in the middle of its work when the node is removed.
        let (_running, mut waits) = c.open_bi().await.unwrap();
        security.revoke_trust(&entry_id, None).unwrap();
        let refused = send(c.clone(), "").await.unwrap_err();
        assert!(
            refused.contains("untrusted") || refused.contains("not trusted"),
            "{refused}"
        );
        assert!(closed(c).await.contains("untrusted"));
        assert!(waits.read_chunk(1).await.is_err());
        tokio::task::spawn_blocking(|| super::super::stop(INSTANCE))
            .await
            .unwrap();
    }

    /// Two nodes and a connection from the first to the second.
    async fn pair() -> ([IrohEndpoint; 2], Connection, Connection) {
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
        ([entry, home], from.unwrap(), to)
    }

    const MS: Duration = Duration::from_millis(1);

    /// Audit S3-8-1 B5: an entry gives up a home it hears nothing from, and
    /// waits for one that says it is still working, however long it takes;
    /// while the client's body is on its way the home need not say anything.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_entry_gives_up_a_silent_home_and_waits_for_a_working_one() {
        #[derive(Clone, Copy, PartialEq)]
        enum Does {
            Nothing,
            Works,
            TakesTheBody,
            ForgetsTheBody,
        }
        let (_nodes, from, to) = pair().await;
        let limits = Limits {
            silence: 400 * MS,
            ..LIMITS
        };
        let asked = |does: Does| {
            let (from, to) = (from.clone(), to.clone());
            async move {
                let home = async move {
                    let (send, recv) = to.accept_bi().await.unwrap();
                    let mut send = Sender::new(send);
                    let mut heads = Heads::new(recv);
                    heads.next::<Ask>().await.unwrap();
                    let answer = Answer::Response {
                        status: 200,
                        headers: Vec::new(),
                        length: Some(0),
                        made: None,
                        caller: None,
                    };
                    let wanted = tokio::sync::Notify::new();
                    let work = async {
                        match does {
                            Does::Works => tokio::time::sleep(1500 * MS).await,
                            Does::TakesTheBody => {
                                wanted.notify_one();
                                let body = StreamBody::new(heads.recv, None).collect().await;
                                assert_eq!(body.unwrap().to_bytes().len(), 10);
                            }
                            Does::Nothing | Does::ForgetsTheBody => {}
                        }
                    };
                    match does {
                        Does::Nothing => tokio::time::sleep(3000 * MS).await,
                        Does::ForgetsTheBody => {
                            send.head(&Answer::Continue).await.unwrap();
                            tokio::time::sleep(3000 * MS).await;
                        }
                        // It works long and says so; while it takes a body
                        // it need not.
                        _ => {
                            let every = if does == Does::Works { 100 } else { 10_000 };
                            announced(&mut send, &wanted, every * MS, work)
                                .await
                                .unwrap()
                        }
                    }
                    let _ = send.head(&answer).await;
                    send.finish();
                };
                tokio::spawn(home);
                // Ten bytes in two seconds.
                let body = futures::stream::unfold(0, |n| async move {
                    if n == 10 {
                        return None;
                    }
                    tokio::time::sleep(200 * MS).await;
                    let frame = Frame::data(Bytes::from_static(b"x"));
                    Some((Ok::<_, std::io::Error>(frame), n + 1))
                });
                let (mut parts, _) = http::Request::new(()).into_parts();
                parts.method = http::Method::PUT;
                let request = ForwardRequest {
                    parts,
                    body: match does {
                        Does::TakesTheBody => {
                            Body::http_body_unsync(http_body_util::StreamBody::new(body))
                        }
                        Does::ForgetsTheBody => Body::from("short".to_string()),
                        _ => Body::empty(),
                    },
                    conn: ConnInfo::default(),
                    request_id: "0123456789ABCDEF".into(),
                    bucket_id: None,
                };
                let asked = Instant::now();
                let places = Places::new(ANSWERS);
                let answer =
                    pass_on(&from, INSTANCE, request, &places, &HELD_ANSWERS, limits).await;
                (answer.is_ok(), asked.elapsed())
            }
        };
        for does in [Does::Nothing, Does::ForgetsTheBody] {
            let (answered, after) = asked(does).await;
            assert!(!answered && after < 2000 * MS, "{answered} after {after:?}");
        }
        for does in [Does::Works, Does::TakesTheBody] {
            let (answered, after) = asked(does).await;
            assert!(answered && after > 1000 * MS, "{answered} after {after:?}");
        }
    }

    /// Audit S3-8-1-3 A1: more clients than there are places ask for long
    /// answers over one connection and read none of them. Each still gets the
    /// head of its answer, so does everybody after them, and short answers
    /// arrive whole, also when they are many: more than the room the long ones
    /// leave, so the home has to hear of what was given back. The places are
    /// never more than the connection holds, and the home ends every answer
    /// that was cut: one it kept would hold its stream until the connection
    /// ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn answers_nobody_reads_never_keep_the_head_of_another_back() {
        let (_nodes, from, to) = pair().await;
        let at_home = Arc::new(());
        let running = at_home.clone();
        tokio::spawn(async move {
            while let Ok((send, recv)) = to.accept_bi().await {
                let running = running.clone();
                tokio::spawn(async move {
                    let _running = running;
                    let (mut send, mut heads) = (Sender::new(send), Heads::new(recv));
                    let Ok(Ask::Request(head)) = heads.next::<Ask>().await else {
                        panic!("not a request");
                    };
                    let piece = || {
                        let data = Bytes::from(vec![7u8; SMALL as usize]);
                        Ok::<_, std::io::Error>(Frame::data(data))
                    };
                    let long = futures::stream::repeat_with(piece);
                    let mut resp = http::Response::new(if head.uri == "/short" {
                        // Like a stored object: a stream of a length only the
                        // head of the answer tells.
                        let short = futures::stream::iter([piece()]);
                        Body::http_body_unsync(http_body_util::StreamBody::new(short))
                    } else {
                        Body::http_body_unsync(http_body_util::StreamBody::new(long))
                    });
                    if head.uri == "/short" {
                        resp.headers_mut().insert("content-length", SMALL.into());
                    }
                    resp.extensions_mut().insert(HomeNote {
                        made: None,
                        caller: None,
                    });
                    let _ = send_answer(&mut send, Some(heads.recv), resp, LIMITS).await;
                });
            }
        });
        let places = Places::new(ANSWERS);
        let ask = |uri: &'static str, client: u8| {
            let (from, places) = (from.clone(), places.clone());
            async move {
                let (mut parts, _) = http::Request::new(()).into_parts();
                parts.uri = uri.parse().unwrap();
                let request = ForwardRequest {
                    parts,
                    body: Body::empty(),
                    conn: ConnInfo {
                        ip: Some([10, 0, 0, client].into()),
                        secure: true,
                    },
                    request_id: "0123456789ABCDEF".into(),
                    bucket_id: None,
                };
                let answer = pass_on(&from, INSTANCE, request, &places, &HELD_ANSWERS, LIMITS);
                match tokio::time::timeout(10_000 * MS, answer).await {
                    Ok(Ok(Forwarded::Response(r))) => Some(r),
                    _ => None,
                }
            }
        };
        let short = |client: u8| {
            let ask = &ask;
            async move {
                for n in 0..400 {
                    let short = ask("/short", client).await;
                    let short = short.unwrap_or_else(|| panic!("short answer {n}"));
                    let short = short.into_body().collect().await.unwrap().to_bytes();
                    assert_eq!(short.len() as u64, SMALL);
                }
            }
        };
        let long = |clients: std::ops::Range<u8>| {
            futures::future::join_all(clients.map(|i| ask("/long", i)))
        };
        // First the places are all taken and none was cut. A cut answer gives
        // back more room than it had (noq 1.2 counts what was not read
        // twice), which would hide that there are too many places.
        let (first, clients) = (ANSWERS.per_line as u8, 100);
        let mut answers = long(0..first).await;
        tokio::time::sleep(1000 * MS).await;
        short(200).await;
        answers.extend(long(first..clients).await);
        let heads = answers.iter().flatten().count();
        assert_eq!(heads, clients as usize, "heads of long answers");
        assert_eq!(places.used(from.stable_id()), ANSWERS.per_line);
        // Whatever fits into the windows has arrived.
        tokio::time::sleep(1000 * MS).await;
        for client in [200, 201] {
            short(client).await;
            let asked = Instant::now();
            let used = places.used(from.stable_id());
            assert_eq!(used, ANSWERS.per_line, "a short answer took a place");
            answers.push(ask("/long", client).await);
            assert!(answers.last().unwrap().is_some());
            assert!(asked.elapsed() < 4000 * MS, "{:?}", asked.elapsed());
        }
        // One of `at_home` is ours, one the accept loop's.
        let still = || Arc::strong_count(&at_home) - 2;
        let asked = Instant::now();
        while still() > ANSWERS.per_line && asked.elapsed() < 5000 * MS {
            tokio::time::sleep(50 * MS).await;
        }
        assert_eq!(still(), ANSWERS.per_line, "answers the home goes on with");
        let mut cut = 0;
        for answer in answers.into_iter().flatten() {
            cut += usize::from(!matches!(answer.into_body().frame().await, Some(Ok(_))));
        }
        assert_eq!(cut, clients as usize + 2 - ANSWERS.per_line);
    }

    /// A body that brings nothing for a while is given up, so a stalled
    /// upload does not keep its place; a slow one is not.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_upload_that_brings_nothing_is_dropped_and_a_slow_one_is_not() {
        let (_nodes, from, to) = pair().await;
        let passed = |pieces: u32, pause: Duration| {
            let (from, to) = (from.clone(), to.clone());
            async move {
                tokio::spawn(async move {
                    let mut sender = Sender::new(from.open_bi().await.unwrap().0);
                    for _ in 0..pieces {
                        let piece = Bytes::from_static(b"x");
                        if sender.stream.write_chunk(piece).await.is_err() {
                            return;
                        }
                        tokio::time::sleep(pause).await;
                    }
                    sender.finish();
                });
                let (_answer, recv) = to.accept_bi().await.unwrap();
                let mut body = StreamBody::new(recv, None);
                body.stall = Some(Stall::new(500 * MS, 1));
                body.collect().await.map(|b| b.to_bytes().len())
            }
        };
        assert_eq!(passed(10, 200 * MS).await.unwrap(), 10);
        let why = passed(2, 3000 * MS).await.unwrap_err().to_string();
        assert!(why.contains("no data for"), "{why}");
    }

    /// Audit N2: an upload that brings a byte now and then is given up like
    /// one that brings nothing, so it does not keep its place for good; one
    /// that brings enough while it is waited for goes on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_upload_that_brings_too_little_is_dropped() {
        let (_nodes, from, to) = pair().await;
        let passed = |piece: &'static [u8], pause: Duration| {
            let (from, to) = (from.clone(), to.clone());
            async move {
                tokio::spawn(async move {
                    let mut sender = Sender::new(from.open_bi().await.unwrap().0);
                    for _ in 0..10 {
                        let piece = Bytes::from_static(piece);
                        if sender.stream.write_chunk(piece).await.is_err() {
                            return;
                        }
                        tokio::time::sleep(pause).await;
                    }
                    sender.finish();
                });
                let (_answer, recv) = to.accept_bi().await.unwrap();
                let mut body = StreamBody::new(recv, None);
                body.stall = Some(Stall::new(500 * MS, 3));
                body.collect().await.map(|b| b.to_bytes().len())
            }
        };
        assert_eq!(passed(b"xyz", 200 * MS).await.unwrap(), 30);
        let why = passed(b"x", 400 * MS).await.unwrap_err().to_string();
        assert!(why.contains("fewer than 3"), "{why}");
    }

    /// Audits N1, R1, R2 and R3: the answers an entry reads whole hold no
    /// more of its memory than their room, exactly their length, and those of
    /// one client no more than its share, whatever the requests. The home has
    /// done what was asked by then: an answer without room is never refused
    /// (the client would ask again), it is passed on as it comes, in a place
    /// of the connection, and arrives whole.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn answers_read_whole_hold_no_more_than_their_room() {
        let (_nodes, from, to) = pair().await;
        tokio::spawn(async move {
            while let Ok((send, recv)) = to.accept_bi().await {
                tokio::spawn(async move {
                    let (mut send, mut heads) = (Sender::new(send), Heads::new(recv));
                    let Ok(Ask::Request(head)) = heads.next::<Ask>().await else {
                        panic!("not a request");
                    };
                    assert!(head.has_body);
                    let mut resp = http::Response::new(Body::from(vec![7u8; 40 << 10]));
                    // The key the home verified: the bucket's name here.
                    let caller = head.uri.trim_start_matches('/').split('?').next();
                    resp.extensions_mut().insert(HomeNote {
                        made: None,
                        caller: caller.map(str::to_string),
                    });
                    let _ = send_answer(&mut send, None, resp, LIMITS).await;
                });
            }
        });
        let places = Places::new(ANSWERS);
        let held = HeldAnswers::new(HeldLimits {
            bytes: 100 << 10,
            share: 60 << 10,
            ..HELD
        });
        let ask = |caller: &'static str| {
            let (from, places, held) = (from.clone(), places.clone(), held.clone());
            async move {
                let (mut parts, _) = http::Request::new(()).into_parts();
                parts.method = http::Method::POST;
                parts.uri = format!("/{caller}?delete").parse().unwrap();
                let request = ForwardRequest {
                    parts,
                    body: Body::from("<Delete/>".to_string()),
                    conn: ConnInfo::default(),
                    request_id: "0123456789ABCDEF".into(),
                    bucket_id: None,
                };
                match pass_on(&from, INSTANCE, request, &places, &held, LIMITS).await {
                    Ok(Forwarded::Response(r)) => r,
                    Ok(Forwarded::NotHome { .. }) => panic!("not home"),
                    Err(e) => panic!("{e:#}"),
                }
            }
        };
        let line = from.stable_id();
        let first = ask("a").await;
        assert_eq!(held.free(), 60 << 10);
        // Beyond the share of its client.
        let second = ask("a").await;
        assert_eq!((held.free(), places.used(line)), (60 << 10, 1));
        let third = ask("b").await;
        assert_eq!((held.free(), places.used(line)), (20 << 10, 1));
        // Beyond the room of all.
        let fourth = ask("c").await;
        assert_eq!((held.free(), places.used(line)), (20 << 10, 2));
        drop(first);
        let fifth = ask("c").await;
        assert_eq!((held.free(), places.used(line)), (20 << 10, 2));
        for answer in [second, third, fourth, fifth] {
            let body = answer.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, vec![7u8; 40 << 10]);
        }
        assert_eq!((held.free(), places.used(line)), (100 << 10, 0));
    }

    /// Audit R2: a body of a known length is read into a buffer no larger
    /// than what is left of it, so a short answer holds no more memory than
    /// its length.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_short_body_is_read_into_a_buffer_of_its_length() {
        let (_nodes, from, to) = pair().await;
        let mut sender = Sender::new(from.open_bi().await.unwrap().0);
        let data = Bytes::from(vec![7u8; 300]);
        sender.stream.write_chunk(data).await.unwrap();
        sender.finish();
        let (_answer, recv) = to.accept_bi().await.unwrap();
        let mut body = StreamBody::new(recv, Some(300));
        let mut got = 0;
        while let Some(frame) = body.frame().await {
            let data = frame.unwrap().into_data().unwrap();
            got += data.len();
            // A piece keeps the buffer it was cut from.
            let held = data.len() + body.buf.capacity();
            assert!(held <= 301, "a buffer of {held} bytes");
        }
        assert_eq!(got, 300);
    }

    /// The reader of a body learns that its sender gave up, also when no
    /// length was announced, and that a finished one is short of its length.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_body_cut_short_never_looks_complete() {
        let (_nodes, from, to) = pair().await;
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
