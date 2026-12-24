// =============================================================================
// File: bus/bridge/mllp/connect.rs - sending messages to a hospital system
// =============================================================================
// One connection, one message at a time: the next one goes only after the answer to the
// one before, whichever route it comes from. What the answer means:
//
//   taken (AA, CA)        delivered
//   wrong (AE, CE)        the same message will never be taken: a failed delivery
//   not now (AR, CR)      tried again later; nothing behind the message goes before it.
//                         With the code of an unknown kind or version it is "wrong"
//   no answer in time     the connection is dropped and the message sent again: the
//                         receiver may have it already and knows it by its number
//
// Many receivers hang up after every answer, or after a while. That is no fault, so a
// connection found closed before a message goes is opened again on the spot.
// =============================================================================

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use rustls::pki_types::ServerName;
use tentaflow_health::hl7v2::{number_to_send, verdict, Verdict};
use tentaflow_health::mllp::Frames;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;

use super::super::driver::{
    AckToken, BridgeDriver, DriverError, DriverRoute, DriverSpec, EndpointFault, InMessage,
    OutMessage, ReceiveLimits, SendOutcome,
};
use super::super::net::{self, NetFault};
use super::{write, Stream, PIECE};

/// Answers are short; a longer one is no answer.
const LONGEST_ANSWER: usize = 1024 * 1024;

/// How long the connection test waits to see the other side close the door again: a
/// client certificate it does not know, or an address it does not let in, shows only then.
const DOOR_SHUTS_WITHIN: Duration = Duration::from_millis(700);

const NO_ANSWER: &str = "the receiver did not answer in time";
const HUNG_UP: &str = "the connection ended before the answer came";
const NO_ANSWER_READ: &str = "the receiver sent something that is no answer";
const NOT_SENT: &str = "not sent: it waits for the messages before it";

/// Where to connect, by addresses the runtime approved.
struct Dial {
    /// The approved address and the name its certificate must hold.
    places: Vec<(SocketAddr, Option<ServerName<'static>>)>,
    tls: Option<TlsConnector>,
    within: Duration,
}

impl Dial {
    fn of(spec: &DriverSpec, within: Duration) -> Result<Self, DriverError> {
        let candidates = net::candidates(&spec.addresses, false)
            .map_err(|text| DriverError::config("address_not_allowed", text))?;
        let tls = spec.tls.as_ref();
        let named = |(host, address): (String, SocketAddr)| {
            let Some(tls) = tls else {
                return Ok((address, None));
            };
            let name = tls.server_name.clone().unwrap_or(host);
            let name = ServerName::try_from(name).map_err(|_| {
                DriverError::config("tls_invalid", "the server name is not usable for TLS")
            })?;
            Ok((address, Some(name)))
        };
        Ok(Self {
            places: candidates
                .into_iter()
                .map(named)
                .collect::<Result<_, _>>()?,
            tls: tls.map(|tls| TlsConnector::from(tls.config.clone())),
            within,
        })
    }

    /// The first place that answers.
    async fn open(&self) -> Result<Line, DriverError> {
        let mut worst = None;
        for (address, name) in &self.places {
            let opening = self.open_one(*address, name.clone());
            let opened = tokio::time::timeout(self.within, opening).await;
            let fault = match opened {
                Ok(Ok(stream)) => {
                    return Ok(Line {
                        stream,
                        frames: Frames::new(LONGEST_ANSWER),
                    })
                }
                Ok(Err(e)) => net::classify_io(&e),
                Err(_) => NetFault::Timeout,
            };
            let is_final = |fault| matches!(fault, NetFault::Certificate | NetFault::Handshake);
            worst = Some(net::worse(worst, fault, is_final));
        }
        Err(failure(worst.unwrap_or(NetFault::Network)))
    }

    async fn open_one(
        &self,
        address: SocketAddr,
        name: Option<ServerName<'static>>,
    ) -> std::io::Result<Box<dyn Stream>> {
        let stream = TcpStream::connect(address).await?;
        stream.set_nodelay(true)?;
        Ok(match (&self.tls, name) {
            (Some(tls), Some(name)) => Box::new(tls.connect(name, stream).await?),
            _ => Box::new(stream),
        })
    }
}

/// Why an open connection broke. A refused certificate of ours is said only here: the
/// other side checks it after we already see the connection as open.
fn why_ended(error: &std::io::Error) -> DriverError {
    match net::classify_io(error) {
        NetFault::Network => DriverError::transient("hung_up", HUNG_UP),
        fault => failure(fault),
    }
}

fn failure(fault: NetFault) -> DriverError {
    match fault {
        NetFault::Certificate => DriverError::config(
            "tls_certificate",
            "the certificate of the server or of the client was refused",
        ),
        NetFault::Handshake => {
            DriverError::config("tls_handshake", "the two sides cannot agree on TLS")
        }
        NetFault::Network => DriverError::transient("network", "the server cannot be reached"),
        NetFault::Timeout => DriverError::transient("timeout", "the server did not answer in time"),
    }
}

/// An open connection.
struct Line {
    stream: Box<dyn Stream>,
    frames: Frames,
}

impl Line {
    /// Whether the other side is still there, as far as it said. What came without being
    /// asked for (an answer of the second kind of the newer way) is passed over.
    fn is_alive(&mut self) -> bool {
        let mut piece = [0; PIECE];
        loop {
            match self.stream.read(&mut piece).now_or_never() {
                None => break,
                Some(Ok(length)) if length > 0 => self.frames.push(&piece[..length]),
                Some(_) => return false,
            }
        }
        while let Ok(Some(_)) = self.frames.take() {}
        true
    }

    /// Sends a message and reads on until its answer comes.
    async fn ask(&mut self, message: &[u8], number: &str) -> Result<Verdict, String> {
        let ended = |e: std::io::Error| why_ended(&e).message;
        write(&mut *self.stream, message).await.map_err(ended)?;
        let mut piece = vec![0; PIECE];
        loop {
            while let Some(answer) = self.frames.take().map_err(|_| NO_ANSWER_READ)? {
                if let Some(verdict) = verdict(&answer, number) {
                    return Ok(verdict);
                }
            }
            match self.stream.read(&mut piece).await.map_err(ended)? {
                0 => return Err(HUNG_UP.to_string()),
                length => self.frames.push(&piece[..length]),
            }
        }
    }
}

pub(super) struct Sender {
    dial: Dial,
    answer_within: Duration,
    line: Mutex<Option<Line>>,
}

impl Sender {
    pub async fn open(
        spec: &DriverSpec,
        within: Duration,
        answer_within: Duration,
    ) -> Result<Self, DriverError> {
        let dial = Dial::of(spec, within)?;
        let line = dial.open().await?;
        Ok(Self {
            dial,
            answer_within,
            line: Mutex::new(Some(line)),
        })
    }

    async fn deliver(&self, line: &mut Option<Line>, message: &[u8]) -> SendOutcome {
        let number = match number_to_send(message) {
            Ok(number) => number,
            Err(problem) => return SendOutcome::Permanent(problem.to_string()),
        };
        if !line.as_mut().is_some_and(Line::is_alive) {
            *line = None;
            match self.dial.open().await {
                Ok(opened) => *line = Some(opened),
                Err(e) => return SendOutcome::Transient(e.to_string()),
            }
        }
        let Some(open) = line.as_mut() else {
            return SendOutcome::Transient(NOT_SENT.to_string());
        };
        let asked = tokio::time::timeout(self.answer_within, open.ask(message, &number)).await;
        match asked.unwrap_or_else(|_| Err(NO_ANSWER.to_string())) {
            Ok(Verdict::Taken) => SendOutcome::Delivered,
            Ok(Verdict::Wrong(said)) => {
                SendOutcome::Permanent(format!("the receiver refused the message: {said}"))
            }
            Ok(Verdict::NotNow(said)) => {
                SendOutcome::Retry(format!("the receiver cannot take the message now: {said}"))
            }
            Err(text) => {
                // An answer that comes late would be taken for the next message's.
                *line = None;
                SendOutcome::Transient(text)
            }
        }
    }
}

#[async_trait]
impl BridgeDriver for Sender {
    async fn send(
        &self,
        _: &DriverRoute,
        batch: Vec<OutMessage>,
    ) -> Result<Vec<SendOutcome>, DriverError> {
        let mut line = self.line.lock().await;
        let mut outcomes = Vec::with_capacity(batch.len());
        for message in &batch {
            let is_stopped = matches!(
                outcomes.last(),
                Some(SendOutcome::Transient(_) | SendOutcome::Retry(_))
            );
            outcomes.push(if is_stopped {
                SendOutcome::Retry(NOT_SENT.to_string())
            } else {
                self.deliver(&mut line, &message.payload).await
            });
        }
        Ok(outcomes)
    }

    async fn receive(
        &self,
        _: &DriverRoute,
        _: ReceiveLimits,
    ) -> Result<Vec<InMessage>, DriverError> {
        let text = "a connection we open takes no messages in";
        Err(DriverError::config("route_invalid", text).for_route())
    }

    async fn ack(&self, _: &DriverRoute, _: &[AckToken]) -> Result<(), DriverError> {
        Ok(())
    }

    async fn reject(&self, _: &DriverRoute, _: &[AckToken]) -> Result<(), DriverError> {
        Ok(())
    }

    async fn release(&self, _: &DriverRoute) {}

    async fn check_endpoints(&self) -> Result<usize, EndpointFault> {
        let mut line = self.line.lock().await;
        let Some(open) = line.as_mut() else {
            return Ok(0);
        };
        let mut piece = [0; PIECE];
        let read = tokio::time::timeout(DOOR_SHUTS_WITHIN, open.stream.read(&mut piece)).await;
        let error = match read {
            Err(_) => return Ok(0),
            Ok(Ok(length)) if length > 0 => return Ok(0),
            Ok(Ok(_)) => DriverError::transient("hung_up", "the other side hung up at once"),
            Ok(Err(e)) => why_ended(&e),
        };
        let endpoint = self.dial.places.first();
        Err(EndpointFault {
            endpoint: endpoint.map_or_else(String::new, |(address, _)| address.to_string()),
            error,
        })
    }

    async fn close(&self) {
        *self.line.lock().await = None;
    }

    fn protocol(&self) -> Option<String> {
        Some("mllp".to_string())
    }
}
