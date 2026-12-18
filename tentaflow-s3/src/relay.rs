//! What one client may hold of the connections between the nodes of an
//! instance (audit S3-8-1 B5). Every forwarded answer a client does not read
//! occupies flow-control room that the requests of everybody else share, so
//! a listener bounds it twice: a client has a limited number of forwarded
//! requests in flight ([`ClientSlots`]), and one that takes nothing of such
//! an answer for a while loses its connection ([`Watched`]). Requests this
//! node serves itself are not touched by either.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

/// Longest access key kept as part of a client's name; the key is what the
/// request claims, before any signature was checked.
const MAX_KEY_LEN: usize = 128;

/// A client as the entry node can tell it apart without checking a
/// signature. An IPv6 client owns a /64, not one address.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Client {
    ip: Option<IpAddr>,
    access_key: Option<String>,
}

impl Client {
    fn new(ip: Option<IpAddr>, access_key: Option<&str>) -> Self {
        let ip = ip.map(|ip| match ip.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
            v4 => v4,
        });
        Self {
            ip,
            access_key: access_key.map(|k| k.chars().take(MAX_KEY_LEN).collect()),
        }
    }
}

/// The forwarded requests in flight of each client of one listener.
#[derive(Debug)]
pub(crate) struct ClientSlots {
    limit: usize,
    wait: Duration,
    held: Mutex<HashMap<Client, Arc<Semaphore>>>,
}

impl ClientSlots {
    pub(crate) fn new(limit: usize, wait: Duration) -> Arc<Self> {
        Arc::new(Self {
            limit: limit.max(1),
            wait,
            held: Mutex::default(),
        })
    }

    /// A place for one more forwarded request of the client; `None` when
    /// none became free in time.
    async fn enter(
        self: &Arc<Self>,
        ip: Option<IpAddr>,
        access_key: Option<&str>,
    ) -> Option<ClientSlot> {
        let client = Client::new(ip, access_key);
        // Made before the wait, so a cancelled wait cleans up as well.
        let mut slot = ClientSlot {
            slots: self.clone(),
            client: client.clone(),
            permit: None,
        };
        let places = self
            .held
            .lock()
            .entry(client)
            .or_insert_with(|| Arc::new(Semaphore::new(self.limit)))
            .clone();
        slot.permit = tokio::time::timeout(self.wait, places.acquire_owned())
            .await
            .ok()?
            .ok();
        slot.permit.is_some().then_some(slot)
    }
}

/// One place of a client, free again when dropped.
#[derive(Debug)]
struct ClientSlot {
    slots: Arc<ClientSlots>,
    client: Client,
    permit: Option<OwnedSemaphorePermit>,
}

impl Drop for ClientSlot {
    fn drop(&mut self) {
        drop(self.permit.take());
        let mut held = self.slots.held.lock();
        // Nobody holds or waits for a place of this client any more.
        if held
            .get(&self.client)
            .is_some_and(|places| Arc::strong_count(places) == 1)
        {
            held.remove(&self.client);
        }
    }
}

/// The forwarding side of one client connection.
#[derive(Debug, Clone)]
pub(crate) struct Relay {
    slots: Arc<ClientSlots>,
    /// Forwarded answers this connection is sending, for its [`Watched`].
    sending: Arc<AtomicUsize>,
}

impl Relay {
    pub(crate) fn new(slots: Arc<ClientSlots>) -> Self {
        Self {
            slots,
            sending: Arc::default(),
        }
    }

    /// Admits one more forwarded request of the client, or `None`.
    pub(crate) async fn admit(
        &self,
        ip: Option<IpAddr>,
        access_key: Option<&str>,
    ) -> Option<Relayed> {
        let slot = self.slots.enter(ip, access_key).await?;
        self.sending.fetch_add(1, Ordering::Relaxed);
        Some(Relayed {
            _slot: slot,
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

/// A forwarded request in flight; held until its answer was handed over.
#[derive(Debug)]
pub(crate) struct Relayed {
    _slot: ClientSlot,
    sending: Arc<AtomicUsize>,
}

impl Drop for Relayed {
    fn drop(&mut self) {
        self.sending.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The body of a forwarded answer, with its place among the client's
/// requests.
pub(crate) struct RelayedBody {
    inner: s3s::Body,
    _held: Relayed,
}

impl RelayedBody {
    pub(crate) fn wrap(inner: s3s::Body, held: Relayed) -> s3s::Body {
        // Nothing is left to send: the place is free at once.
        if hyper::body::Body::is_end_stream(&inner) {
            return inner;
        }
        s3s::Body::http_body(Self { inner, _held: held })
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

    /// The clients of one listener are told apart by network and key, and
    /// nothing is kept of one that has no request left.
    #[tokio::test]
    async fn a_client_is_forgotten_with_its_last_request() {
        let slots = ClientSlots::new(1, Duration::from_millis(50));
        let relay = Relay::new(slots.clone());
        let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());
        let first = relay.admit(ip("2001:db8::1"), Some("k")).await.unwrap();
        assert!(relay.admit(ip("2001:db8::2"), Some("k")).await.is_none());
        let others = [
            relay.admit(ip("2001:db8:0:1::1"), Some("k")).await.unwrap(),
            relay.admit(ip("2001:db8::1"), Some("k2")).await.unwrap(),
            relay.admit(ip("10.0.0.1"), None).await.unwrap(),
        ];
        assert!(relay.admit(ip("::ffff:10.0.0.1"), None).await.is_none());
        assert_eq!(relay.sending.load(Ordering::Relaxed), 4);
        drop(first);
        assert!(relay.admit(ip("2001:db8::2"), Some("k")).await.is_some());
        drop(others);
        assert!(slots.held.lock().is_empty());
        assert_eq!(relay.sending.load(Ordering::Relaxed), 0);
    }
}
