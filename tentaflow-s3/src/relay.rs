//! What the clients of one node may hold of the connections to another node
//! of the instance (audits S3-8-1 B5 and S3-8-1-3 A1). The part of a
//! forwarded answer its client has not taken yet occupies flow-control room
//! that everybody else's requests share. So an answer another node streams
//! needs a place first ([`Places`]): there are fewer places on a connection
//! than its window holds, a client (the address with the identity the other
//! node verified, never what a request claims) has a bounded number of them,
//! and when all are taken the answer that moved least in the last minute gives
//! way to a new one, of those whose clients take nothing now if there are any.
//! A client that takes nothing at all of such an answer for a while loses
//! its connection ([`Watched`]). Requests this node serves itself are not
//! touched by any of this.
//!
//! An answer the node reads whole instead (a short one, the answer to a
//! request with a body) takes room in the node's memory first
//! ([`HeldAnswers`]), which all such answers share and of which one client
//! has a share, and is watched on its way to the client like any other
//! (audit N1); a client that takes too little of it loses it (audit R1). The
//! other node has done what was asked by then, so an answer without room is
//! passed on as it comes, in a place no client is refused
//! ([`Places::enter_owed`], audit R3).
//!
//! The other direction, the uploads a node takes from the others, is bounded
//! by [`UploadPlaces`], given after the signature and the rights were
//! checked; one owner, and one link of theirs, has a share of them only
//! ([`KeyShares`], audits N2 and R4).

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

/// Who takes a forwarded answer: the address, for IPv6 its /64 (a client
/// owns all of it), and the access key whose signature the other node
/// verified (of a session its parent key; `None` for nobody). The address
/// alone would not do: behind a load balancer all programs share one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Client {
    ip: Option<IpAddr>,
    verified: Option<String>,
}

impl Client {
    pub fn new(ip: Option<IpAddr>, verified: Option<String>) -> Self {
        let ip = ip.map(|ip| match ip.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
            v4 => v4,
        });
        Self { ip, verified }
    }
}

/// How many answers a node passes on from another one.
#[derive(Debug, Clone, Copy)]
pub struct PlaceLimits {
    /// On one connection.
    pub per_line: usize,
    /// Of one client, on all connections to that node.
    pub per_client: usize,
    /// How long a client above its own number waits for one of its answers
    /// to end before it is told to slow down.
    pub client_wait: Duration,
    /// How long a new answer waits on a full connection for one that stands
    /// still ([`STILL`]) before it takes the place of one that moves.
    pub line_wait: Duration,
}

/// What counts is how an answer moved in the last minute, in steps of this.
const STEP: Duration = Duration::from_secs(10);
const STEPS: usize = 6;
/// An answer stands still once its client has taken nothing of what is there
/// for it this long. A new answer waits as long before it cuts one, so one
/// that just began has time to show that it is read.
const STILL: Duration = Duration::from_secs(1);
/// How often a new answer looks whether one stands still by now.
const LOOK: Duration = Duration::from_millis(200);

/// The answers one other node streams through this one, over all the
/// connections to it.
pub struct Places {
    limits: PlaceLimits,
    held: Mutex<Held>,
    freed: Notify,
}

#[derive(Default)]
struct Held {
    next: u64,
    answers: HashMap<u64, Answer>,
}

struct Answer {
    client: Client,
    /// The connection it arrives on.
    line: usize,
    stream: Arc<Mutex<Stream>>,
}

/// The body of an answer, shared with whoever may have to cut it.
struct Stream {
    body: Option<s3s::Body>,
    cut: bool,
    waker: Option<Waker>,
    began: Instant,
    /// When something of it was last taken; at first when it began.
    last: Instant,
    /// The client waits for data that has not arrived. Such an answer holds no
    /// room on the connection, so cutting it would free none.
    waits: bool,
    /// Bytes taken in each of the last [`STEPS`] steps.
    taken: [u64; STEPS],
    /// Steps since `began` at the last look.
    step: u64,
}

impl Stream {
    fn new() -> Self {
        let began = Instant::now();
        Self {
            body: None,
            cut: false,
            waker: None,
            began,
            last: began,
            waits: false,
            taken: [0; STEPS],
            step: 0,
        }
    }

    fn take(&mut self, now: Instant, bytes: u64) {
        let step = (now - self.began).as_secs() / STEP.as_secs();
        for old in self.step + 1..=step.min(self.step + STEPS as u64) {
            self.taken[old as usize % STEPS] = 0;
        }
        self.step = step;
        self.taken[step as usize % STEPS] += bytes;
    }

    /// Bytes the client took in the last minute.
    fn moved(&mut self, now: Instant) -> u64 {
        self.take(now, 0);
        self.taken.iter().sum()
    }

    fn stands_still(&self, now: Instant) -> bool {
        !self.waits && now - self.last >= STILL
    }

    /// Ends the answer here: dropping the body gives its room on the
    /// connection back at once, whatever its client does.
    fn cut(&mut self) {
        self.cut = true;
        self.body = None;
        if let Some(w) = self.waker.take() {
            w.wake();
        }
    }
}

/// Why there is no place for an answer now.
enum Full {
    /// Its client has as many as it may have.
    Client,
    /// The connection carries as many as it can, and none has to go yet.
    Line,
}

impl Places {
    pub fn new(limits: PlaceLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            held: Mutex::default(),
            freed: Notify::new(),
        })
    }

    /// Answers arriving over the connection `line` now.
    pub fn used(&self, line: usize) -> usize {
        let held = self.held.lock();
        held.answers.values().filter(|a| a.line == line).count()
    }

    /// A place for one more answer on the connection `line`. `None`: the
    /// client has as many as it may have, and none of them ended in time.
    /// Other clients never make a new answer wait longer than `line_wait`,
    /// give or take a [`LOOK`].
    pub async fn enter(self: &Arc<Self>, line: usize, client: Client) -> Option<Place> {
        let began = Instant::now();
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let until = match self.try_enter(line, &client, began, false) {
                Ok(place) => return Some(place),
                Err(Full::Client) => began + self.limits.client_wait,
                Err(Full::Line) => Instant::now() + LOOK,
            };
            if Instant::now() >= until {
                return None;
            }
            tokio::select! {
                _ = freed => {}
                _ = tokio::time::sleep_until(until) => {}
            }
        }
    }

    /// A place for an answer this node owes its client: the other node has
    /// done what was asked, so the client is never told to slow down and ask
    /// again (audit R3). A client that has all its places gives up the one of
    /// its own answers that moved least; on a full connection the answer
    /// waits as with [`Places::enter`], which always ends with a place.
    pub async fn enter_owed(self: &Arc<Self>, line: usize, client: Client) -> Place {
        let began = Instant::now();
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if let Ok(place) = self.try_enter(line, &client, began, true) {
                return place;
            }
            tokio::select! {
                _ = freed => {}
                _ = tokio::time::sleep(LOOK) => {}
            }
        }
    }

    /// A place for an answer that has waited since `began`. One `owed` to
    /// its client takes the place of the client's own answer that moved
    /// least when the client has as many as it may have.
    fn try_enter(
        self: &Arc<Self>,
        line: usize,
        client: &Client,
        began: Instant,
        owed: bool,
    ) -> Result<Place, Full> {
        let now = Instant::now();
        let mut held = self.held.lock();
        let own = held.answers.values().filter(|a| a.client == *client);
        if own.count() >= self.limits.per_client {
            if !owed {
                return Err(Full::Client);
            }
            let least = held
                .answers
                .iter()
                .filter(|(_, a)| a.client == *client)
                .map(|(id, a)| {
                    let mut stream = a.stream.lock();
                    let moves = !stream.stands_still(now);
                    (moves, stream.waits, stream.moved(now), stream.last, *id)
                })
                .min();
            if let Some(answer) = least.and_then(|(.., id)| held.answers.remove(&id)) {
                answer.stream.lock().cut();
                tracing::warn!(
                    client = ?answer.client.ip,
                    "s3: a client with all its answers of another node at once was owed one \
                     more; its answer that moved least was cut for it"
                );
            }
        }
        let used = held.answers.values().filter(|a| a.line == line).count();
        if used >= self.limits.per_line {
            let waited = now - began;
            let least = held
                .answers
                .iter()
                .filter(|(_, a)| a.line == line && waited >= STILL)
                .filter_map(|(id, a)| {
                    let mut stream = a.stream.lock();
                    let moves = !stream.stands_still(now);
                    if moves && waited < self.limits.line_wait {
                        return None;
                    }
                    Some((moves, stream.waits, stream.moved(now), stream.last, *id))
                })
                .min();
            let Some((.., id)) = least else {
                return Err(Full::Line);
            };
            if let Some(answer) = held.answers.remove(&id) {
                answer.stream.lock().cut();
                tracing::warn!(
                    client = ?answer.client.ip,
                    "s3: {used} answers of another node at once; the one that moved least \
                     was cut for a new one"
                );
            }
        }
        let id = held.next;
        held.next += 1;
        let stream = Arc::new(Mutex::new(Stream::new()));
        held.answers.insert(
            id,
            Answer {
                client: client.clone(),
                line,
                stream: stream.clone(),
            },
        );
        Ok(Place {
            places: self.clone(),
            id,
            stream,
        })
    }
}

/// The place of one answer, free again when dropped.
pub struct Place {
    places: Arc<Places>,
    id: u64,
    stream: Arc<Mutex<Stream>>,
}

impl Place {
    /// `body` in this place: the place is held until its end was handed
    /// over, and the body fails when the place went to somebody else.
    pub fn carry(self, body: s3s::Body) -> s3s::Body {
        {
            let mut stream = self.stream.lock();
            if !stream.cut {
                stream.body = Some(body);
            }
        }
        s3s::Body::http_body(Carried { place: self })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.places.held.lock().answers.remove(&self.id);
        self.places.freed.notify_waiters();
    }
}

struct Carried {
    place: Place,
}

impl hyper::body::Body for Carried {
    type Data = bytes::Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let mut stream = self.place.stream.lock();
        let Some(body) = stream.body.as_mut() else {
            return Poll::Ready(Some(Err("the answer was cut for others".into())));
        };
        let polled = Pin::new(body).poll_frame(cx);
        stream.waits = polled.is_pending();
        match &polled {
            Poll::Pending => stream.waker = Some(cx.waker().clone()),
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    stream.last = Instant::now();
                    let now = stream.last;
                    stream.take(now, data.len() as u64);
                }
            }
            Poll::Ready(_) => {}
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        let stream = self.place.stream.lock();
        stream
            .body
            .as_ref()
            .is_some_and(hyper::body::Body::is_end_stream)
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        let stream = self.place.stream.lock();
        stream
            .body
            .as_ref()
            .map(hyper::body::Body::size_hint)
            .unwrap_or_default()
    }
}

/// The uploads one instance takes from other nodes at a time: each holds
/// buffers and, while it writes, a blocking thread. In the extensions of such
/// a request; the access check takes a place once the caller may do what it
/// asks for, so nobody else keeps one from the uploads of the others.
#[derive(Debug, Clone)]
pub struct UploadPlaces {
    places: Arc<Semaphore>,
    owners: Arc<KeyShares>,
    links: Arc<KeyShares>,
    wait: Duration,
}

/// A place of [`UploadPlaces`], in the extensions of the request that has it.
#[derive(Debug, Clone)]
pub(crate) struct UploadPlace {
    _held: Arc<(KeyShare, Option<KeyShare>, OwnedSemaphorePermit)>,
}

impl UploadPlaces {
    /// `owners`: the shares of the same instance's places per owner,
    /// `links`: what one link of an owner may have of its share.
    pub fn new(
        places: Arc<Semaphore>,
        owners: Arc<KeyShares>,
        links: Arc<KeyShares>,
        wait: Duration,
    ) -> Self {
        Self {
            places,
            owners,
            links,
            wait,
        }
    }

    /// A place for an upload of `owner` (who the caller's key acts as: the
    /// person behind all their keys, or the address of an unsigned caller),
    /// through `link` when the request is a link of theirs. `None` = none
    /// came free in time.
    pub(crate) async fn enter(&self, owner: &str, link: Option<&str>) -> Option<UploadPlace> {
        let until = Instant::now() + self.wait;
        // The shares first, the narrowest one first: a link or an owner that
        // has all of theirs waits without holding a place of the others, nor
        // a share of its owner.
        let link = match link {
            Some(link) => Some(self.links.enter(link, until).await?),
            None => None,
        };
        let share = self.owners.enter(owner, until).await?;
        let place = self.places.clone().acquire_owned();
        let held = tokio::time::timeout_at(until, place).await.ok()?.ok()?;
        Some(UploadPlace {
            _held: Arc::new((share, link, held)),
        })
    }
}

/// How many of an instance's uploads from other nodes one owner (or one link)
/// has at a time (audits N2, R4): at most `most`, fewer than all, so that
/// one of them cannot take every place from the others.
#[derive(Debug)]
pub struct KeyShares {
    most: usize,
    held: Mutex<HashMap<String, usize>>,
    freed: Notify,
}

/// One upload of an owner or a link, counted in its [`KeyShares`] while it
/// lives.
#[derive(Debug)]
struct KeyShare {
    shares: Arc<KeyShares>,
    key: String,
}

impl KeyShares {
    pub fn new(most: usize) -> Arc<Self> {
        Arc::new(Self {
            most: most.max(1),
            held: Mutex::new(HashMap::new()),
            freed: Notify::new(),
        })
    }

    /// `None`: the owner or link had all of its share until `until`.
    async fn enter(self: &Arc<Self>, key: &str, until: Instant) -> Option<KeyShare> {
        loop {
            // Listening before looking: a share given back in between is
            // not missed.
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            {
                let mut held = self.held.lock();
                let n = held.entry(key.to_string()).or_default();
                if *n < self.most {
                    *n += 1;
                    return Some(KeyShare {
                        shares: self.clone(),
                        key: key.to_string(),
                    });
                }
            }
            tokio::time::timeout_at(until, freed).await.ok()?;
        }
    }

    #[cfg(test)]
    fn keys(&self) -> usize {
        self.held.lock().len()
    }
}

impl Drop for KeyShare {
    fn drop(&mut self) {
        let mut held = self.shares.held.lock();
        if let Some(n) = held.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.key);
            }
        }
        drop(held);
        self.shares.freed.notify_waiters();
    }
}

/// The memory a node gives to the answers of other nodes it reads whole
/// before passing them on (audit N1): a short answer, and the answer to a
/// request with a body, which is a document of up to 16 MiB. All of them
/// together, whatever the requests that brought them, take no more than this
/// room, and one client no more than its share of it (audit R1). An answer
/// takes its room before anything of it is read, the whole of its announced
/// length at once, or none: one that finds none is not held, never waits
/// for room and never makes another answer wait (audits R1, R2). It holds
/// the room until its body is dropped, which a client that takes nothing
/// ([`Watched`]) or too little brings about.
#[derive(Debug, Clone)]
pub struct HeldAnswers {
    /// In KiB.
    room: Arc<Semaphore>,
    limits: HeldLimits,
    /// KiB each client holds now.
    clients: Arc<Mutex<HashMap<Client, usize>>>,
}

/// The bounds of [`HeldAnswers`].
#[derive(Debug, Clone, Copy)]
pub struct HeldLimits {
    /// Bytes of all the answers together.
    pub bytes: usize,
    /// Bytes of the answers of one client.
    pub share: usize,
    /// A client takes at least this much of a held answer in each `stall`,
    /// or loses it.
    pub least: usize,
    pub stall: Duration,
}

const KIB: usize = 1024;

/// A body held in memory goes to the client in pieces of this length. hyper
/// lets go of a body once it has taken the last piece, while that piece may
/// still wait for the client: an answer in one piece would be out of the
/// count of answers being sent at once (and so out of [`Watched`]'s reach),
/// with all its memory.
const PIECE: usize = 64 * 1024;

/// The room of one held answer, in its client's share.
#[derive(Debug)]
pub struct Room {
    /// The bytes it holds, the length of its answer.
    bytes: usize,
    kib: usize,
    _permit: OwnedSemaphorePermit,
    client: Client,
    clients: Arc<Mutex<HashMap<Client, usize>>>,
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut clients = self.clients.lock();
        if let Some(n) = clients.get_mut(&self.client) {
            *n -= self.kib.min(*n);
            if *n == 0 {
                clients.remove(&self.client);
            }
        }
    }
}

impl HeldAnswers {
    pub fn new(limits: HeldLimits) -> Self {
        let room = limits.bytes.div_ceil(KIB).min(Semaphore::MAX_PERMITS);
        Self {
            room: Arc::new(Semaphore::new(room)),
            limits,
            clients: Arc::default(),
        }
    }

    /// Room for an answer of `bytes` of `client`, now or not at all: `None`
    /// when the node or the client holds too much already.
    pub fn room(&self, client: &Client, bytes: u64) -> Option<Room> {
        let bytes = usize::try_from(bytes).ok()?;
        let kib = bytes.div_ceil(KIB).max(1);
        let mut clients = self.clients.lock();
        let holds = clients.get(client).copied().unwrap_or(0);
        if holds + kib > self.limits.share.div_ceil(KIB) {
            return None;
        }
        let permit = self
            .room
            .clone()
            .try_acquire_many_owned(u32::try_from(kib).ok()?)
            .ok()?;
        *clients.entry(client.clone()).or_default() += kib;
        Some(Room {
            bytes,
            kib,
            _permit: permit,
            client: client.clone(),
            clients: self.clients.clone(),
        })
    }

    /// Reads `body` whole into `room`, which it must not outgrow.
    pub async fn read<B>(&self, room: Room, body: B) -> Result<s3s::Body, BodyError>
    where
        B: hyper::body::Body<Data = bytes::Bytes>,
        B::Error: Into<BodyError>,
    {
        let kept = Self::whole(&room, body).await?;
        Ok(HeldBody::watched(kept.freeze(), Some(room), self.limits))
    }

    /// The bytes of `body`, in a buffer of exactly the room's length: what
    /// the answer holds is what its room counts (audit R2).
    async fn whole<B>(room: &Room, body: B) -> Result<bytes::BytesMut, BodyError>
    where
        B: hyper::body::Body<Data = bytes::Bytes>,
        B::Error: Into<BodyError>,
    {
        use http_body_util::BodyExt;
        let mut body = std::pin::pin!(body);
        let mut kept = bytes::BytesMut::with_capacity(room.bytes);
        while let Some(frame) = body.frame().await {
            let Ok(data) = frame.map_err(Into::into)?.into_data() else {
                continue;
            };
            if kept.len() + data.len() > room.bytes {
                return Err("an answer longer than its room".into());
            }
            kept.extend_from_slice(&data);
        }
        Ok(kept)
    }

    /// Bytes no answer holds now.
    pub fn free(&self) -> usize {
        self.room.available_permits() * KIB
    }
}

pub type BodyError = Box<dyn std::error::Error + Send + Sync>;

/// A body held in memory, handed on in pieces of [`PIECE`]. Each piece is a
/// copy of its own: one that waits for the client after the body is gone
/// keeps only itself, not the whole answer.
struct HeldBody {
    state: Arc<Mutex<HeldState>>,
}

struct HeldState {
    rest: bytes::Bytes,
    room: Option<Room>,
    /// Bytes taken since the last look.
    taken: usize,
    /// Given up: the client took too little of it.
    cut: bool,
    waker: Option<Waker>,
}

impl HeldBody {
    fn new(rest: bytes::Bytes, room: Option<Room>) -> (Self, Arc<Mutex<HeldState>>) {
        let state = Arc::new(Mutex::new(HeldState {
            rest,
            room,
            taken: 0,
            cut: false,
            waker: None,
        }));
        (
            Self {
                state: state.clone(),
            },
            state,
        )
    }

    /// One that takes more than a piece is looked at every `stall`: a client
    /// that took less than `least` of it since the last look loses it, and
    /// its room comes back (audit R1). Watching the connection is not enough:
    /// a client that takes a byte now and then moves.
    fn watched(rest: bytes::Bytes, room: Option<Room>, limits: HeldLimits) -> s3s::Body {
        let long = rest.len() > PIECE;
        let (body, state) = Self::new(rest, room);
        if long {
            let state = Arc::downgrade(&state);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(limits.stall).await;
                    let Some(state) = state.upgrade() else {
                        return;
                    };
                    let mut held = state.lock();
                    if held.rest.is_empty() {
                        return;
                    }
                    if held.taken < limits.least {
                        held.cut = true;
                        held.rest = bytes::Bytes::new();
                        held.room = None;
                        if let Some(w) = held.waker.take() {
                            w.wake();
                        }
                        tracing::warn!(
                            "s3: a client took {} bytes of a held answer in {:?}; it is given up",
                            held.taken,
                            limits.stall
                        );
                        return;
                    }
                    held.taken = 0;
                }
            });
        }
        s3s::Body::http_body(body)
    }
}

impl hyper::body::Body for HeldBody {
    type Data = bytes::Bytes;
    type Error = BodyError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let mut held = self.state.lock();
        if held.cut {
            return Poll::Ready(Some(Err("the client took too little of the answer".into())));
        }
        if held.rest.is_empty() {
            return Poll::Ready(None);
        }
        held.waker = Some(cx.waker().clone());
        let n = held.rest.len().min(PIECE);
        let piece = bytes::Bytes::copy_from_slice(&held.rest[..n]);
        bytes::Buf::advance(&mut held.rest, n);
        held.taken += n;
        Poll::Ready(Some(Ok(hyper::body::Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        let held = self.state.lock();
        !held.cut && held.rest.is_empty()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::SizeHint::with_exact(self.state.lock().rest.len() as u64)
    }
}

/// The forwarding side of one client connection.
#[derive(Debug, Clone, Default)]
pub(crate) struct Relay {
    /// Forwarded answers this connection is sending, for its [`Watched`].
    sending: Arc<AtomicUsize>,
}

impl Relay {
    /// The answer of another node as it goes to the client.
    pub(crate) fn pass(&self, inner: s3s::Body) -> s3s::Body {
        if hyper::body::Body::is_end_stream(&inner) {
            return inner;
        }
        // One held in memory is watched as well: a client that takes nothing
        // of it would keep its memory for good (audit N1).
        let inner = match inner.bytes() {
            Some(rest) => s3s::Body::http_body(HeldBody::new(rest, None).0),
            None => inner,
        };
        self.sending.fetch_add(1, Ordering::Relaxed);
        s3s::Body::http_body(RelayedBody {
            inner,
            sending: self.sending.clone(),
        })
    }

    /// `io` under the HTTP connection this relay belongs to.
    pub(crate) fn watch<T>(&self, io: T, stall: Duration) -> Watched<T> {
        Watched {
            io,
            stall,
            sending: self.sending.clone(),
            stuck: None,
        }
    }
}

/// The body of a forwarded answer while it is handed over.
struct RelayedBody {
    inner: s3s::Body,
    sending: Arc<AtomicUsize>,
}

impl Drop for RelayedBody {
    fn drop(&mut self) {
        self.sending.fetch_sub(1, Ordering::Relaxed);
    }
}

impl hyper::body::Body for RelayedBody {
    type Data = bytes::Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

/// Bytes the kernel still holds for the client. A slow client that takes
/// some of them moves, even while the socket has no room for a write yet.
pub(crate) trait Unsent {
    /// `None` when the system does not tell.
    fn unsent(&self) -> Option<usize>;
}

impl Unsent for tokio::net::TcpStream {
    #[cfg(unix)]
    fn unsent(&self) -> Option<usize> {
        use std::os::fd::AsRawFd;
        let fd = self.as_raw_fd();
        let mut n: libc::c_int = 0;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        // SAFETY: the descriptor is open as long as `self`; TIOCOUTQ
        // (SIOCOUTQ) writes one int.
        let r = unsafe { libc::ioctl(fd, libc::TIOCOUTQ, &mut n) };
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        // SAFETY: the descriptor is open as long as `self`; SO_NWRITE
        // writes one int of the length given.
        let r = unsafe {
            let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_NWRITE,
                (&mut n as *mut libc::c_int).cast(),
                &mut len,
            )
        };
        #[cfg(not(any(
            target_os = "linux",
            target_os = "android",
            target_os = "macos",
            target_os = "ios"
        )))]
        let r = {
            let _ = (fd, &mut n);
            -1
        };
        (r == 0).then_some(n.max(0) as usize)
    }

    #[cfg(not(unix))]
    fn unsent(&self) -> Option<usize> {
        None
    }
}

/// A write the client had no room for.
#[derive(Debug)]
struct Stuck {
    timer: Pin<Box<Sleep>>,
    unsent: Option<usize>,
}

/// A client's connection that ends when the client takes nothing for
/// `stall` while a forwarded answer is being sent on it. It is cut between
/// `stall` and twice that: the kernel's queue is looked at once per period.
#[derive(Debug)]
pub(crate) struct Watched<T> {
    io: T,
    stall: Duration,
    sending: Arc<AtomicUsize>,
    stuck: Option<Stuck>,
}

impl<T: Unsent> Watched<T> {
    /// Called after every write: `Err` when the client took nothing for the
    /// whole period.
    fn judge<R>(
        &mut self,
        cx: &mut Context<'_>,
        wrote: Poll<io::Result<R>>,
    ) -> Poll<io::Result<R>> {
        if wrote.is_ready() || self.sending.load(Ordering::Relaxed) == 0 {
            self.stuck = None;
            return wrote;
        }
        loop {
            let unsent = self.io.unsent();
            let stall = self.stall;
            let stuck = self.stuck.get_or_insert_with(|| Stuck {
                timer: Box::pin(tokio::time::sleep(stall)),
                unsent,
            });
            if stuck.timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            let moved = match (stuck.unsent, unsent) {
                (Some(before), Some(now)) => now < before,
                _ => false,
            };
            if !moved {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the client takes nothing of a forwarded answer",
                )));
            }
            stuck.unsent = unsent;
            stuck.timer.as_mut().reset(Instant::now() + stall);
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Watched<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unsent + Unpin> AsyncWrite for Watched<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let wrote = Pin::new(&mut self.io).poll_write(cx, buf);
        self.judge(cx, wrote)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let wrote = Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        self.judge(cx, wrote)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    const LIMITS: PlaceLimits = PlaceLimits {
        per_line: 3,
        per_client: 2,
        client_wait: Duration::from_secs(10),
        line_wait: Duration::from_secs(5),
    };

    fn client(ip: &str, verified: Option<&str>) -> Client {
        Client::new(Some(ip.parse().unwrap()), verified.map(str::to_string))
    }

    /// A body that gives pieces of 1000 bytes as fast as they are asked for.
    fn endless() -> s3s::Body {
        struct Endless;
        impl hyper::body::Body for Endless {
            type Data = bytes::Bytes;
            type Error = io::Error;
            fn poll_frame(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<Option<Result<hyper::body::Frame<bytes::Bytes>, io::Error>>> {
                let piece = bytes::Bytes::from_static(&[7; 1000]);
                Poll::Ready(Some(Ok(hyper::body::Frame::data(piece))))
            }
        }
        s3s::Body::http_body(Endless)
    }

    /// A body whose data does not come.
    struct Never;

    impl hyper::body::Body for Never {
        type Data = bytes::Bytes;
        type Error = io::Error;
        fn poll_frame(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<hyper::body::Frame<bytes::Bytes>, io::Error>>> {
            Poll::Pending
        }
    }

    async fn read(body: &mut s3s::Body, pieces: usize) -> bool {
        for _ in 0..pieces {
            if !matches!(body.frame().await, Some(Ok(_))) {
                return false;
            }
        }
        true
    }

    /// A client is its network with the identity that was verified; it has
    /// its own number of places, waits for one of them, and is refused after
    /// a while. Places of other clients are no matter to it.
    #[tokio::test(start_paused = true)]
    async fn a_client_has_its_own_places_by_network_and_verified_key() {
        let places = Places::new(PlaceLimits {
            per_line: 100,
            ..LIMITS
        });
        let began = Instant::now();
        let first = places.enter(1, client("2001:db8::1", Some("k"))).await;
        let _second = places.enter(2, client("2001:db8::2", Some("k"))).await;
        let mut others = Vec::new();
        for (ip, key) in [
            ("2001:db8:0:1::1", Some("k")),
            ("2001:db8::1", Some("k2")),
            ("2001:db8::1", None),
            ("10.0.0.1", None),
            ("::ffff:10.0.0.1", None),
        ] {
            others.push(places.enter(1, client(ip, key)).await.unwrap());
        }
        assert_eq!(began.elapsed(), Duration::ZERO);
        assert!(places.enter(1, client("10.0.0.1", None)).await.is_none());
        assert_eq!(began.elapsed(), LIMITS.client_wait);
        let again = places.enter(1, client("2001:db8::3", Some("k")));
        let (again, ()) = tokio::join!(again, async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            drop(first);
        });
        assert!(again.is_some());
        assert_eq!(began.elapsed(), Duration::from_secs(13));
    }

    /// The places of one connection, to be taken by clients of their own.
    async fn taken(places: &Arc<Places>, n: usize) -> s3s::Body {
        let place = places.enter(1, client(&format!("10.0.0.{n}"), None)).await;
        place.unwrap().carry(endless())
    }

    /// `body` read by a client that takes `pieces` ten times a second, until
    /// it is stopped. Says whether the body went on until then.
    fn reader(
        mut body: s3s::Body,
        pieces: usize,
    ) -> impl FnOnce() -> tokio::task::JoinHandle<bool> {
        let stop = Arc::new(Notify::new());
        let stopped = stop.clone();
        let reads = tokio::spawn(async move {
            loop {
                if !read(&mut body, pieces).await {
                    return false;
                }
                let pause = tokio::time::sleep(Duration::from_millis(100));
                tokio::select! {
                    _ = stopped.notified() => return true,
                    _ = pause => {}
                }
            }
        });
        move || {
            stop.notify_one();
            reads
        }
    }

    /// Audit S3-8-1-3 A1: on a full connection a new answer waits a moment
    /// and then takes the place of the one its client took least of in the
    /// last minute. A slow client is left alone while there is room, and one
    /// that was fast long ago counts for what it does now.
    #[tokio::test(start_paused = true)]
    async fn the_answer_that_moves_least_gives_way_to_a_new_one() {
        let places = Places::new(LIMITS);
        let mut once = taken(&places, 1).await;
        let mut slow = taken(&places, 2).await;
        let mut fast = taken(&places, 3).await;
        assert!(read(&mut once, 1000).await);
        for _ in 0..12 {
            tokio::time::sleep(STEP).await;
            assert!(read(&mut slow, 1).await && read(&mut fast, 50).await);
        }

        // Another connection has room: nobody is cut.
        let began = Instant::now();
        let other = places.enter(2, client("10.0.0.4", None)).await;
        assert!(other.is_some() && began.elapsed() == Duration::ZERO);

        let mut new = taken(&places, 5).await;
        assert_eq!(began.elapsed(), STILL);
        assert!(!read(&mut once, 1).await, "the idle answer was not cut");
        assert!(read(&mut slow, 1).await && read(&mut fast, 1).await);
        assert!(read(&mut new, 20).await);
        let mut newer = taken(&places, 6).await;
        assert!(!read(&mut slow, 1).await, "the slow answer was not cut");
        assert!(read(&mut fast, 1).await && read(&mut new, 1).await);
        assert_eq!(places.used(1), 3);

        // An answer that ends makes room at once.
        drop(fast);
        let began = Instant::now();
        let last = taken(&places, 7).await;
        assert_eq!(began.elapsed(), Duration::ZERO);
        assert!(read(&mut newer, 1).await && read(&mut new, 1).await);
        drop((last, new, newer, other));
        assert!(places.held.lock().answers.is_empty());
    }

    /// New answers nobody reads, one after another, cut each other. They cut
    /// neither one that is read, however little it has moved yet, nor one
    /// whose client waits for data itself: it holds nothing of the
    /// connection. One that moved much and pauses goes after them, too.
    #[tokio::test(start_paused = true)]
    async fn answers_nobody_reads_cut_only_each_other() {
        let places = Places::new(PlaceLimits {
            per_line: 5,
            ..LIMITS
        });
        let mut paused = taken(&places, 1).await;
        assert!(read(&mut paused, 10_000).await);
        let place = places.enter(1, client("10.0.0.2", None)).await;
        let mut waits = place.unwrap().carry(s3s::Body::http_body(Never));
        let waits = tokio::spawn(async move { waits.frame().await.is_none() });
        let moves = reader(taken(&places, 3).await, 1);
        let mut unread = Vec::new();
        for n in 10..30 {
            let mut answer = taken(&places, n).await;
            // Its first bytes fill the buffers on the way to the client.
            assert!(read(&mut answer, 100).await);
            unread.push(answer);
        }
        assert!(moves().await.unwrap(), "the one that is read was cut");
        assert!(!waits.is_finished(), "the one that waits was cut");
        assert!(
            read(&mut paused, 1).await,
            "the one that moved much was cut"
        );
        let mut left = 0;
        for answer in &mut unread {
            left += usize::from(read(answer, 1).await);
        }
        assert_eq!(left, 2);
    }

    /// When all answers move, a new one waits longer, and then the one that
    /// moved least goes.
    #[tokio::test(start_paused = true)]
    async fn among_answers_that_all_move_the_slowest_goes_after_a_longer_wait() {
        let places = Places::new(LIMITS);
        let mut readers = Vec::new();
        for (n, pieces) in [(1, 20), (2, 10), (3, 30)] {
            readers.push(reader(taken(&places, n).await, pieces));
        }
        let began = Instant::now();
        let _new = taken(&places, 4).await;
        assert_eq!(began.elapsed(), LIMITS.line_wait);
        let mut left = Vec::new();
        for stop in readers {
            left.push(stop().await.unwrap());
        }
        assert_eq!(left, [true, false, true]);
    }

    /// Who waits for data of an answer is woken when it is cut.
    #[tokio::test(start_paused = true)]
    async fn a_cut_answer_ends_for_a_reader_that_waits() {
        let places = Places::new(PlaceLimits {
            per_line: 1,
            ..LIMITS
        });
        let place = places.enter(1, client("10.0.0.1", None)).await.unwrap();
        let mut body = place.carry(s3s::Body::http_body(Never));
        let waiting = tokio::spawn(async move { body.frame().await.unwrap().is_err() });
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(places.enter(1, client("10.0.0.2", None)).await.is_some());
        assert!(waiting.await.unwrap());
    }

    /// Audits N2 and R4: one owner has no more than its share of an
    /// instance's uploads, whatever keys or links they come through, and one
    /// link of theirs a smaller share of it. Who has all of theirs waits
    /// without holding a place of the others; the next upload gets the share
    /// that one of its own gives back.
    #[tokio::test(start_paused = true)]
    async fn one_owner_has_no_more_than_its_share_of_the_uploads() {
        let all = Arc::new(Semaphore::new(6));
        let owners = KeyShares::new(3);
        let links = KeyShares::new(1);
        let wait = Duration::from_secs(10);
        let places = UploadPlaces::new(all.clone(), owners.clone(), links.clone(), wait);
        let link = places.enter("user:1", Some("link:a")).await.unwrap();
        let began = Instant::now();
        assert!(
            places.enter("user:1", Some("link:a")).await.is_none(),
            "a second upload through one link"
        );
        assert_eq!(began.elapsed(), wait);
        let first = places.enter("user:1", None).await.unwrap();
        let second = places.enter("user:1", Some("link:b")).await.unwrap();
        assert!(
            places.enter("user:1", None).await.is_none(),
            "a fourth upload of one owner, by another of their keys"
        );
        let other = places.enter("user:2", None).await.unwrap();
        let third = tokio::spawn({
            let places = places.clone();
            async move { places.enter("user:1", None).await.is_some() }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!third.is_finished());
        assert_eq!(
            all.available_permits(),
            2,
            "an owner that waits took a place"
        );
        drop(first);
        assert!(third.await.unwrap());
        assert_eq!((owners.keys(), links.keys()), (2, 2));
        drop((link, second, other));
        assert_eq!(
            (all.available_permits(), owners.keys(), links.keys()),
            (6, 0, 0)
        );
    }

    /// A body as it arrives: `pieces` of `len` bytes.
    fn arriving(
        pieces: usize,
        len: usize,
    ) -> impl hyper::body::Body<Data = bytes::Bytes, Error = io::Error> {
        let piece = move |_| Ok::<_, io::Error>(hyper::body::Frame::data(vec![7u8; len].into()));
        http_body_util::StreamBody::new(futures::stream::iter((0..pieces).map(piece)))
    }

    const HELD: HeldLimits = HeldLimits {
        bytes: 256 * KIB,
        share: 160 * KIB,
        least: PIECE,
        stall: Duration::from_secs(60),
    };

    fn kib(n: usize) -> u64 {
        (n * KIB) as u64
    }

    /// Audits N1, R1 and R2: the answers a node reads whole hold no more than
    /// their room together, and those of one client no more than its share.
    /// An answer takes the room of its whole length before anything of it is
    /// read, or none at once, and its buffer is no larger than that room. The
    /// room comes back when an answer's body goes, and the answer goes out in
    /// pieces.
    #[tokio::test(start_paused = true)]
    async fn answers_read_whole_hold_no_more_than_their_room() {
        let held = HeldAnswers::new(HELD);
        let (a, b, c) = (
            client("10.0.0.1", Some("a")),
            client("10.0.0.1", Some("b")),
            client("10.0.0.2", None),
        );
        let room = held.room(&a, kib(100)).unwrap();
        assert_eq!(held.free(), 156 * KIB, "the room is taken first");
        let first = held.read(room, arriving(10, 10 * KIB)).await.unwrap();
        assert!(
            held.room(&a, kib(80)).is_none(),
            "beyond the client's share"
        );
        let room = held.room(&b, kib(150)).unwrap();
        let second = held.read(room, arriving(1, 150 * KIB)).await.unwrap();
        assert!(held.room(&c, kib(10)).is_none(), "beyond the room of all");
        let room = held.room(&c, kib(6)).unwrap();
        assert!(
            held.read(room, arriving(1, 6 * KIB + 1)).await.is_err(),
            "an answer longer than its room"
        );
        assert_eq!(held.free(), 6 * KIB, "the room of a refused answer");

        let room = held.room(&c, kib(6)).unwrap();
        let kept = HeldAnswers::whole(&room, arriving(3, 2 * KIB))
            .await
            .unwrap();
        assert_eq!(kept.capacity(), 6 * KIB, "the buffer outgrew its room");
        drop((kept, room));

        drop(first);
        assert_eq!(held.free(), 106 * KIB);
        drop(second);
        let room = held.room(&a, (3 * PIECE / 2) as u64).unwrap();
        let mut third = held.read(room, arriving(1, 3 * PIECE / 2)).await.unwrap();
        let mut pieces = Vec::new();
        while let Some(piece) = third.frame().await {
            pieces.push(piece.unwrap().into_data().unwrap().len());
        }
        assert_eq!(pieces, [PIECE, PIECE / 2]);
        assert_eq!(held.free(), 256 * KIB - 3 * PIECE / 2);
        drop(third);
        assert_eq!(held.free(), 256 * KIB);
        assert!(held.clients.lock().is_empty());
    }

    /// Audit R1: a client that takes less than `least` of a held answer in a
    /// `stall` loses it, and its room and its share come back; one that takes
    /// enough keeps it.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_takes_too_little_of_a_held_answer_loses_it() {
        let held = HeldAnswers::new(HELD);
        let (a, b) = (client("10.0.0.1", Some("a")), client("10.0.0.2", None));
        let room = held.room(&a, (2 * PIECE) as u64).unwrap();
        let mut slow = held.read(room, arriving(2, PIECE)).await.unwrap();
        let room = held.room(&b, (2 * PIECE) as u64).unwrap();
        let mut fast = held.read(room, arriving(2, PIECE)).await.unwrap();
        assert!(read(&mut slow, 1).await && read(&mut fast, 1).await);
        tokio::time::sleep(HELD.stall + Duration::from_secs(1)).await;
        assert!(read(&mut fast, 1).await, "a client that took enough");
        assert!(fast.frame().await.is_none());
        drop(fast);
        assert_eq!(held.free(), 256 * KIB - 2 * PIECE);
        tokio::time::sleep(HELD.stall).await;
        assert_eq!(held.free(), 256 * KIB, "the room of a stalled answer");
        assert!(held.room(&a, kib(160)).is_some(), "the share of its client");
        assert!(
            matches!(slow.frame().await, Some(Err(_))),
            "a stalled answer goes on"
        );
    }

    /// Audit R3: an answer owed to its client gets a place at once even when
    /// the client has all of its own: the one of them that moved least gives
    /// way, never an answer of another client.
    #[tokio::test(start_paused = true)]
    async fn an_owed_answer_takes_the_place_of_its_clients_own() {
        let places = Places::new(PlaceLimits {
            per_line: 100,
            ..LIMITS
        });
        let me = client("10.0.0.1", Some("k"));
        let mut fast = places.enter(1, me.clone()).await.unwrap().carry(endless());
        let mut slow = places.enter(2, me.clone()).await.unwrap().carry(endless());
        let mut other = taken(&places, 2).await;
        for _ in 0..6 {
            tokio::time::sleep(STEP).await;
            assert!(read(&mut fast, 50).await && read(&mut slow, 1).await);
            assert!(read(&mut other, 1).await);
        }
        assert!(places.enter(1, me.clone()).await.is_none());
        let began = Instant::now();
        let owed = places.enter_owed(1, me.clone());
        let owed = tokio::time::timeout(Duration::from_secs(60), owed).await;
        let mut owed = owed.expect("no place for an owed answer").carry(endless());
        assert_eq!(began.elapsed(), Duration::ZERO);
        assert!(
            !read(&mut slow, 1).await,
            "its answer that moved least was not cut"
        );
        assert!(read(&mut fast, 1).await && read(&mut other, 1).await);
        assert!(read(&mut owed, 1).await);
        assert_eq!(places.used(1) + places.used(2), 3);
    }
}
