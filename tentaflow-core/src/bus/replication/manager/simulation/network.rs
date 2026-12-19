// The network of a simulation: streams whose bytes take a random time to
// arrive. One stream keeps its order, two streams do not keep each other's. A
// cut link holds back what is on its way, and breaks the streams over it when
// it stays cut, like a QUIC connection that idles out.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use parking_lot::Mutex;
use tentaflow_bus::disk::SimulatedDisk;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Sleep;

use super::roll;
use crate::bus::replication::manager::{BusRecv, BusSend};
use crate::bus::replication::seam::{simulated::Dice, Instant};

/// One run of one node's process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Process {
    pub node: usize,
    pub life: u64,
}

struct State {
    /// `cut[a][b]`: nothing `a` sends reaches `b`.
    cut: Vec<Vec<bool>>,
    /// Counts the changes of a link, so a timer knows its cut is the one it
    /// was set for.
    changes: Vec<Vec<u64>>,
    /// The longest a write from `a` to `b` may take, in milliseconds.
    slow: Vec<Vec<u64>>,
    /// What decides how long a write from `a` to `b` takes. One of its own for
    /// every link: two tasks of one node that wake together run in an order
    /// tokio draws by itself, and must not trade each other's delays.
    dice: Vec<Vec<Dice>>,
    running: Vec<Option<(u64, Arc<SimulatedDisk>)>>,
    pipes: Vec<Weak<Pipe>>,
}

pub(super) struct Network {
    state: Mutex<State>,
}

pub(super) type Stream = (BusRecv, BusSend);

impl Network {
    pub(super) fn new(nodes: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                cut: vec![vec![false; nodes]; nodes],
                changes: vec![vec![0; nodes]; nodes],
                slow: vec![vec![FAST; nodes]; nodes],
                dice: (0..nodes)
                    .map(|_| (0..nodes).map(|_| Dice::new(roll(u64::MAX))).collect())
                    .collect(),
                running: vec![None; nodes],
                pipes: Vec::new(),
            }),
        })
    }

    pub(super) fn started(&self, process: Process, disk: Arc<SimulatedDisk>) {
        self.state.lock().running[process.node] = Some((process.life, disk));
    }

    /// Whether the process runs: a stopped disk is a dead machine from that
    /// very step on, whoever notices first.
    pub(super) fn runs(&self, process: Process) -> bool {
        self.state.lock().runs(process)
    }

    pub(super) fn process(&self, node: usize) -> Option<Process> {
        let state = self.state.lock();
        let life = state.running[node].as_ref()?.0;
        let process = Process { node, life };
        state.runs(process).then_some(process)
    }

    /// Both run and reach each other both ways.
    pub(super) fn connected(&self, a: usize, b: usize) -> bool {
        let state = self.state.lock();
        state.up(a) && state.up(b) && !state.cut[a][b] && !state.cut[b][a]
    }

    /// Whether what `a` sends arrives at `b`.
    pub(super) fn reaches(&self, a: usize, b: usize) -> bool {
        let state = self.state.lock();
        state.up(a) && state.up(b) && !state.cut[a][b]
    }

    pub(super) fn is_cut(&self, a: usize, b: usize) -> bool {
        self.state.lock().cut[a][b]
    }

    /// Cuts the direction from `a` to `b`.
    pub(super) fn cut(self: &Arc<Self>, a: usize, b: usize) {
        let change = {
            let mut state = self.state.lock();
            if state.cut[a][b] {
                return;
            }
            state.cut[a][b] = true;
            state.changes[a][b] += 1;
            state.changes[a][b]
        };
        let net = Arc::clone(self);
        let idle_out = Duration::from_millis(2_000 + roll(13_000));
        tokio::spawn(async move {
            tokio::time::sleep(idle_out).await;
            if net.state.lock().changes[a][b] == change {
                net.break_streams(|from, to| {
                    (from.node, to.node) == (a, b) || (from.node, to.node) == (b, a)
                });
            }
        });
    }

    pub(super) fn heal(&self, a: usize, b: usize) {
        let mut state = self.state.lock();
        if !state.cut[a][b] {
            return;
        }
        state.cut[a][b] = false;
        state.changes[a][b] += 1;
        drop(state);
        self.wake_all();
    }

    pub(super) fn heal_all(&self) {
        let mut state = self.state.lock();
        let nodes = state.cut.len();
        for a in 0..nodes {
            for b in 0..nodes {
                if state.cut[a][b] {
                    state.cut[a][b] = false;
                    state.changes[a][b] += 1;
                }
                state.slow[a][b] = FAST;
            }
        }
        drop(state);
        self.wake_all();
    }

    /// The longest a write from `a` to `b` takes from now on.
    pub(super) fn set_latency(&self, a: usize, b: usize, limit_ms: u64) {
        self.state.lock().slow[a][b] = limit_ms;
    }

    /// The process is gone. `noticed`: its machine still answers, so its
    /// streams end at once; otherwise the peers only miss it.
    pub(super) fn stopped(self: &Arc<Self>, process: Process, noticed: bool) {
        {
            let mut state = self.state.lock();
            if state.running[process.node]
                .as_ref()
                .is_some_and(|(life, _)| *life == process.life)
            {
                state.running[process.node] = None;
            }
        }
        let after = Duration::from_millis(if noticed {
            roll(20)
        } else {
            2_000 + roll(13_000)
        });
        let net = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            net.break_streams(|from, to| from == process || to == process);
        });
    }

    fn break_streams(&self, over: impl Fn(Process, Process) -> bool) {
        let pipes = self.live_pipes();
        for pipe in pipes {
            if over(pipe.from, pipe.to) {
                pipe.broken.store(true, Ordering::SeqCst);
                pipe.wake();
            }
        }
    }

    fn live_pipes(&self) -> Vec<Arc<Pipe>> {
        let mut state = self.state.lock();
        state.pipes.retain(|pipe| pipe.strong_count() > 0);
        state.pipes.iter().filter_map(Weak::upgrade).collect()
    }

    fn wake_all(&self) {
        for pipe in self.live_pipes() {
            pipe.wake();
        }
    }

    fn delay(&self, from: usize, to: usize) -> Duration {
        let mut state = self.state.lock();
        let limit = state.slow[from][to];
        let dice = &mut state.dice[from][to];
        // Mostly prompt, now and then as late as the link allows.
        Duration::from_millis(if dice.below(10) == 0 {
            dice.below(limit + 1)
        } else {
            dice.below(limit.min(FAST) + 1)
        })
    }

    /// Opens a stream from `from` to `to`: the near and the far end, with the
    /// process the far end belongs to. `None` when the peer did not answer.
    pub(super) async fn dial(
        self: &Arc<Self>,
        from: Process,
        to: usize,
    ) -> Option<(Stream, Process, Stream)> {
        let patience = {
            let mut state = self.state.lock();
            [300, 1_000, 5_000, 10_000][state.dice[from.node][to].below(4) as usize]
        };
        let give_up = Instant::now() + Duration::from_millis(patience);
        tokio::time::sleep(self.delay(from.node, to) + self.delay(to, from.node)).await;
        let there = loop {
            if !self.runs(from) {
                return None;
            }
            if self.connected(from.node, to) {
                if let Some(there) = self.process(to) {
                    break there;
                }
            }
            if Instant::now() >= give_up {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let broken = Arc::new(AtomicBool::new(false));
        let out = self.pipe(from, there, &broken);
        let back = self.pipe(there, from, &broken);
        let near: Stream = (Pipe::reader(&back), Pipe::writer(&out));
        let far: Stream = (Pipe::reader(&out), Pipe::writer(&back));
        Some((near, there, far))
    }

    fn pipe(self: &Arc<Self>, from: Process, to: Process, broken: &Arc<AtomicBool>) -> Arc<Pipe> {
        let pipe = Arc::new(Pipe {
            net: Arc::clone(self),
            from,
            to,
            broken: Arc::clone(broken),
            flow: Mutex::new(Flow {
                on_the_way: VecDeque::new(),
                last_due: Instant::now(),
                finished: false,
                unread: false,
                reader: None,
            }),
        });
        self.state.lock().pipes.push(Arc::downgrade(&pipe));
        pipe
    }
}

impl State {
    fn runs(&self, process: Process) -> bool {
        self.running[process.node]
            .as_ref()
            .is_some_and(|(life, disk)| *life == process.life && !disk.is_stopped())
    }

    fn up(&self, node: usize) -> bool {
        self.running[node]
            .as_ref()
            .is_some_and(|(_, disk)| !disk.is_stopped())
    }
}

/// The longest delay of a healthy link, in milliseconds.
pub(super) const FAST: u64 = 5;

/// One direction of one stream.
struct Pipe {
    net: Arc<Network>,
    from: Process,
    to: Process,
    /// Shared by both directions of the stream.
    broken: Arc<AtomicBool>,
    flow: Mutex<Flow>,
}

struct Flow {
    on_the_way: VecDeque<(Instant, Bytes)>,
    last_due: Instant,
    /// The writer is done; what is on the way still arrives.
    finished: bool,
    /// The reader is gone.
    unread: bool,
    reader: Option<Waker>,
}

impl Pipe {
    fn reader(pipe: &Arc<Self>) -> BusRecv {
        Box::new(PipeReader {
            pipe: Arc::clone(pipe),
            arrived: Bytes::new(),
            due: None,
        })
    }

    fn writer(pipe: &Arc<Self>) -> BusSend {
        Box::new(PipeWriter {
            pipe: Arc::clone(pipe),
        })
    }

    fn wake(&self) {
        if let Some(reader) = self.flow.lock().reader.take() {
            reader.wake();
        }
    }
}

struct PipeReader {
    pipe: Arc<Pipe>,
    arrived: Bytes,
    due: Option<Pin<Box<Sleep>>>,
}

impl AsyncRead for PipeReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            if !self.arrived.is_empty() {
                let taken = self.arrived.len().min(buf.remaining());
                let part = self.arrived.split_to(taken);
                buf.put_slice(&part);
                return Poll::Ready(Ok(()));
            }
            let pipe = Arc::clone(&self.pipe);
            if pipe.broken.load(Ordering::SeqCst) {
                return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
            }
            let held = pipe.net.is_cut(pipe.from.node, pipe.to.node);
            let mut flow = pipe.flow.lock();
            flow.reader = Some(cx.waker().clone());
            if held {
                return Poll::Pending;
            }
            let Some((due, _)) = flow.on_the_way.front() else {
                return if flow.finished {
                    Poll::Ready(Ok(()))
                } else {
                    Poll::Pending
                };
            };
            let due = *due;
            if due <= Instant::now() {
                if let Some((_, bytes)) = flow.on_the_way.pop_front() {
                    self.arrived = bytes;
                }
                continue;
            }
            drop(flow);
            let mut sleep = Box::pin(tokio::time::sleep_until(due));
            if sleep.as_mut().poll(cx).is_pending() {
                self.due = Some(sleep);
                return Poll::Pending;
            }
        }
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        self.pipe.flow.lock().unread = true;
    }
}

struct PipeWriter {
    pipe: Arc<Pipe>,
}

impl AsyncWrite for PipeWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let pipe = &self.pipe;
        if pipe.broken.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
        }
        // A dead process sends nothing, and nobody is there to be told.
        if !pipe.net.runs(pipe.from) {
            return Poll::Ready(Ok(bytes.len()));
        }
        let delay = pipe.net.delay(pipe.from.node, pipe.to.node);
        let mut flow = pipe.flow.lock();
        if flow.unread {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let due = (Instant::now() + delay).max(flow.last_due);
        flow.last_due = due;
        flow.on_the_way
            .push_back((due, Bytes::copy_from_slice(bytes)));
        drop(flow);
        pipe.wake();
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.pipe.flow.lock().finished = true;
        self.pipe.wake();
        Poll::Ready(Ok(()))
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        // A process that died sends no end of stream: its peer finds out when
        // the connection idles out (`Network::stopped`).
        if self.pipe.net.runs(self.pipe.from) {
            self.pipe.flow.lock().finished = true;
            self.pipe.wake();
        }
    }
}
