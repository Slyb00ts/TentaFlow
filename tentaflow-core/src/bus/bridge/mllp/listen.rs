// =============================================================================
// File: bus/bridge/mllp/listen.rs - a port hospital systems send to
// =============================================================================
// The port is open while the pump of the route reads: `receive` opens it, `release`
// closes it. A node that does not lead the topic has it closed, so a message is never
// taken by a node that cannot write it.
//
// Every connection is a conversation of its own: one message is read, given to the pump,
// answered, and only then the next is read. Messages of one connection keep their order;
// nothing orders one connection against another.
//
// A message carries a producer mark of its own (`producer::single_id`), so the topic
// itself recognizes a repeat, also after a restart and on the node that took over.
// =============================================================================

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use dashmap::DashMap;
use ipnet::IpNet;
use tentaflow_health::hl7v2::{arrived, Accepted, Problem, Refused, Rule};
use tentaflow_health::mllp::Frames;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

use crate::bus::producer;

use super::super::driver::{
    AckToken, BridgeDriver, DriverError, DriverRoute, EndpointFault, InMessage, OutMessage,
    ReceiveLimits, Refusals, SendOutcome, StreamSeq,
};
use super::{new_id, now, write, Stream, Taking, PIECE};

const HANDSHAKE_WITHIN: Duration = Duration::from_secs(10);
/// From the first byte of a message to its last.
const MESSAGE_WITHIN: Duration = Duration::from_secs(120);
/// Hospital systems stay connected for days in silence. One that vanished must not keep
/// its place: the system asks after this time whether it is still there.
const KEEPALIVE_AFTER: Duration = Duration::from_secs(60);
const KEEPALIVE_EVERY: Duration = Duration::from_secs(15);
/// How long the conversations may take to end once the port is closed.
const GOODBYE: Duration = Duration::from_secs(2);
const MOST_PLACES_SAID: usize = 3;

/// The ports this program has open, with the bridge of each: the connection test of a
/// running bridge must not take its own port for a taken one.
static OPEN_PORTS: std::sync::LazyLock<DashMap<SocketAddr, String>> =
    std::sync::LazyLock::new(DashMap::new);

pub(super) struct Port {
    pub bridge_id: String,
    pub address: SocketAddr,
    pub allowed: Vec<IpNet>,
    pub connections: usize,
    pub answer_within: Duration,
    pub longest: usize,
    pub tls: Option<TlsAcceptor>,
}

impl Port {
    fn lets_in(&self, peer: IpAddr) -> bool {
        self.allowed.is_empty() || self.allowed.iter().any(|network| network.contains(&peer))
    }

    async fn bind(&self) -> Result<TcpListener, DriverError> {
        TcpListener::bind(self.address).await.map_err(|e| {
            use std::io::ErrorKind as E;
            let (code, text) = match e.kind() {
                // It may be free in a moment: the last owner is still closing it.
                E::AddrInUse => {
                    let text = "another program of this computer already uses the port";
                    return DriverError::transient("port_in_use", text).for_route();
                }
                E::AddrNotAvailable => (
                    "address_not_here",
                    "this computer does not have the address to listen on",
                ),
                E::PermissionDenied => (
                    "port_not_allowed",
                    "the system does not let this program open the port",
                ),
                _ => ("port_not_opened", "the port could not be opened"),
            };
            DriverError::config(code, text).for_route()
        })
    }
}

/// A message on its way to the pump.
struct Arrival {
    message: InMessage,
    verdict: oneshot::Sender<Accepted>,
}

/// The port while it is open.
struct Open {
    /// Dropped with this, which ends every conversation.
    closing: CancellationToken,
    accepting: JoinHandle<()>,
    arrivals: mpsc::Receiver<Arrival>,
    /// Did not fit into the batch before.
    held: Option<Arrival>,
    waiting: HashMap<AckToken, oneshot::Sender<Accepted>>,
}

impl Open {
    async fn close(mut self) {
        self.closing.cancel();
        // Whoever still waits hears "not now" and sends again.
        self.waiting.clear();
        self.held = None;
        self.arrivals.close();
        while self.arrivals.try_recv().is_ok() {}
        if tokio::time::timeout(GOODBYE, &mut self.accepting)
            .await
            .is_err()
        {
            self.accepting.abort();
        }
    }
}

pub(super) struct Listener {
    port: Arc<Port>,
    open: Mutex<Option<Open>>,
    tokens: Arc<AtomicU64>,
    turned_away: Arc<parking_lot::Mutex<Option<Refusals>>>,
}

impl Listener {
    pub fn new(port: Port) -> Self {
        Self {
            port: Arc::new(port),
            open: Mutex::new(None),
            tokens: Arc::default(),
            turned_away: Arc::default(),
        }
    }

    async fn open(&self, route: &DriverRoute) -> Result<Open, DriverError> {
        let taking = Taking::parse(&route.external)
            .map_err(|e| DriverError::config("route_invalid", e.to_string()).for_route())?;
        let listener = self.port.bind().await?;
        let closing = CancellationToken::new();
        let (queue, arrivals) = mpsc::channel(self.port.connections);
        let desk = Arc::new(Desk {
            port: self.port.clone(),
            route_id: route.route_id.clone(),
            taking,
            queue,
            tokens: self.tokens.clone(),
            turned_away: self.turned_away.clone(),
        });
        Ok(Open {
            accepting: tokio::spawn(accept(listener, desk, closing.clone())),
            closing,
            arrivals,
            held: None,
            waiting: HashMap::new(),
        })
    }

    async fn answer(&self, tokens: &[AckToken], accepted: Accepted) {
        if let Some(open) = self.open.lock().await.as_mut() {
            for token in tokens {
                if let Some(verdict) = open.waiting.remove(token) {
                    let _ = verdict.send(accepted);
                }
            }
        }
    }
}

#[async_trait]
impl BridgeDriver for Listener {
    async fn send(
        &self,
        _: &DriverRoute,
        _: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        Err(DriverError::config("route_invalid", "a listener sends nothing").for_route())
    }

    async fn receive(
        &self,
        route: &DriverRoute,
        limits: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        let mut slot = self.open.lock().await;
        if slot.is_none() {
            *slot = Some(self.open(route).await?);
        }
        let Some(open) = slot.as_mut() else {
            return Ok(Vec::new());
        };
        let first = match open.held.take() {
            Some(held) => Some(held),
            None => match tokio::time::timeout(limits.wait, open.arrivals.recv()).await {
                Ok(None) => {
                    *slot = None;
                    let text = "the port was closed by a fault; it is opened again";
                    return Err(DriverError::transient("port_closed", text).for_route());
                }
                Ok(arrival) => arrival,
                Err(_) => None,
            },
        };
        let mut messages = Vec::new();
        let mut bytes = 0;
        let mut next = first;
        while let Some(arrival) = next {
            bytes += arrival.message.payload.len();
            let is_over = messages.len() >= limits.max_messages || bytes > limits.max_bytes;
            if is_over && !messages.is_empty() {
                open.held = Some(arrival);
                break;
            }
            open.waiting.insert(arrival.message.token, arrival.verdict);
            messages.push(arrival.message);
            next = open.arrivals.try_recv().ok();
        }
        Ok(messages)
    }

    async fn ack(&self, _: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.answer(tokens, Accepted::Taken).await;
        Ok(())
    }

    async fn reject(&self, _: &DriverRoute, tokens: &[AckToken]) -> Result<(), DriverError> {
        self.answer(tokens, Accepted::Wrong).await;
        Ok(())
    }

    async fn release(&self, _: &DriverRoute) {
        self.close().await;
    }

    fn take_refusals(&self, _: &DriverRoute) -> Option<Refusals> {
        self.turned_away.lock().take()
    }

    /// Whether the port can be opened here.
    async fn check_endpoints(&self) -> Result<usize, EndpointFault> {
        let is_own = |owner: &str| owner == self.port.bridge_id;
        if OPEN_PORTS.view(&self.port.address, |_, owner| is_own(owner)) == Some(true) {
            return Ok(0);
        }
        let opened = self.port.bind().await;
        opened.map(|_| 0).map_err(|error| EndpointFault {
            endpoint: self.port.address.to_string(),
            error,
        })
    }

    async fn close(&self) {
        if let Some(open) = self.open.lock().await.take() {
            open.close().await;
        }
    }

    fn protocol(&self) -> Option<String> {
        Some("mllp".to_string())
    }
}

/// What the conversations of one open port share.
struct Desk {
    port: Arc<Port>,
    route_id: String,
    taking: Taking,
    queue: mpsc::Sender<Arrival>,
    tokens: Arc<AtomicU64>,
    turned_away: Arc<parking_lot::Mutex<Option<Refusals>>>,
}

async fn accept(listener: TcpListener, desk: Arc<Desk>, closing: CancellationToken) {
    OPEN_PORTS.insert(desk.port.address, desk.port.bridge_id.clone());
    let mut conversations = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            () = closing.cancelled() => break,
            Some(_) = conversations.join_next() => continue,
            accepted = listener.accept() => accepted,
        };
        let Ok((stream, peer)) = accepted else {
            // Out of handles, or a caller that hung up at once.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        while conversations.try_join_next().is_some() {}
        let peer = peer.ip().to_canonical();
        if !desk.port.lets_in(peer) {
            desk.turn_away("peer_not_allowed", format!("{peer} is not on the list"));
        } else if conversations.len() >= desk.port.connections {
            let text = format!("{peer} found all places for connections taken");
            desk.turn_away("too_many_connections", text);
        } else {
            let (desk, closing) = (desk.clone(), closing.clone());
            conversations.spawn(async move { desk.serve(stream, peer, closing).await });
        }
    }
    drop(listener);
    OPEN_PORTS.remove(&desk.port.address);
    while conversations.join_next().await.is_some() {}
}

impl Desk {
    fn turn_away(&self, code: &'static str, text: String) {
        tracing::debug!(bridge = %self.port.bridge_id, code, "mllp: a connection was refused");
        let mut turned_away = self.turned_away.lock();
        let messages = turned_away.as_ref().map_or(0, |before| before.messages);
        *turned_away = Some(Refusals {
            messages,
            code,
            text,
        });
    }

    fn note_refused(&self, problems: &[Problem]) {
        let places = problems.iter().take(MOST_PLACES_SAID);
        let text: Vec<String> = places.map(Problem::to_string).collect();
        let text = text.join("; ");
        tracing::warn!(bridge = %self.port.bridge_id, problems = %text, "mllp: a message was refused");
        let mut turned_away = self.turned_away.lock();
        let messages = turned_away.as_ref().map_or(0, |before| before.messages);
        *turned_away = Some(Refusals {
            messages: messages + 1,
            code: "message_refused",
            text,
        });
    }

    async fn serve(&self, stream: TcpStream, peer: IpAddr, closing: CancellationToken) {
        let keepalive = socket2::TcpKeepalive::new()
            .with_time(KEEPALIVE_AFTER)
            .with_interval(KEEPALIVE_EVERY);
        let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&keepalive);
        let _ = stream.set_nodelay(true);
        let Some(tls) = &self.port.tls else {
            return self.converse(stream, peer, closing).await;
        };
        match tokio::time::timeout(HANDSHAKE_WITHIN, tls.accept(stream)).await {
            Ok(Ok(stream)) => self.converse(stream, peer, closing).await,
            _ => {
                let text = format!("{peer} did not agree on TLS or showed no known certificate");
                self.turn_away("peer_tls", text);
            }
        }
    }

    async fn converse(&self, mut stream: impl Stream, peer: IpAddr, closing: CancellationToken) {
        let mut frames = Frames::new(self.port.longest);
        let mut piece = vec![0; PIECE];
        let mut deadline = None;
        loop {
            match frames.take() {
                Ok(Some(message)) => {
                    deadline = None;
                    if let Some(reply) = self.reply(&message, peer).await {
                        if write(&mut stream, &reply).await.is_err() {
                            return;
                        }
                    }
                    continue;
                }
                Ok(None) => {}
                Err(_) => {
                    let refused = Refused::whole(Rule::TooLarge);
                    self.note_refused(&refused.problems);
                    if let Some(reply) = refused.reply(&now(), &new_id()) {
                        let _ = write(&mut stream, &reply).await;
                    }
                    return;
                }
            }
            if frames.is_open() && deadline.is_none() {
                deadline = Some(Instant::now() + MESSAGE_WITHIN);
            }
            let is_late = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            let read = tokio::select! {
                () = closing.cancelled() => return,
                () = is_late => return,
                read = stream.read(&mut piece) => read,
            };
            match read {
                Ok(length) if length > 0 => frames.push(&piece[..length]),
                _ => return,
            }
        }
    }

    /// Gives a message to the pump and waits for what became of it. `None`: its sender
    /// wants no answer.
    async fn reply(&self, message: &[u8], peer: IpAddr) -> Option<Vec<u8>> {
        let taking = &self.taking;
        let arrived = match arrived(message, taking.letters.as_deref(), taking.is_checked) {
            Ok(arrived) => arrived,
            Err(refused) => {
                self.note_refused(&refused.problems);
                return refused.reply(&now(), &new_id());
            }
        };
        let (verdict, answer) = oneshot::channel();
        let arrival = Arrival {
            message: InMessage {
                source: format!("mllp://{peer}"),
                src_id: arrived.message.text("MSH-10"),
                // All messages of a system go to one partition, so they stay in order.
                key: Some(Bytes::from(arrived.sender())),
                headers: Vec::new(),
                payload: Bytes::from(arrived.payload.clone()),
                correlation_id: None,
                stream: Some(StreamSeq {
                    producer_id: producer::single_id(&self.route_id, &arrived.identity()).into(),
                    epoch: 0,
                    seq: 0,
                }),
                token: AckToken(self.tokens.fetch_add(1, Ordering::Relaxed)),
            },
            verdict,
        };
        let waiting = async {
            self.queue.send(arrival).await.ok()?;
            answer.await.ok()
        };
        // Late is no refusal: the message may still get in, and its repeat is recognized.
        let accepted = tokio::time::timeout(self.port.answer_within, waiting).await;
        let accepted = accepted.ok().flatten().unwrap_or(Accepted::NotNow);
        arrived.reply(accepted, &now(), &new_id())
    }
}
