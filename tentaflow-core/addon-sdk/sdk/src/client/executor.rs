// =============================================================================
// File: addon-sdk/sdk/src/client/executor.rs - single-threaded task executor
// of the browser client module
// Purpose: runs the futures of `#[client]` handlers inside one module
// instance. An export call (`tf_cli__<name>`, `tentaflow_client_wake`) is one
// segment: it admits work, then polls every ready task until none can move.
// A `latest` handler drops its previous task (whose pending server calls and
// timers tell the host on drop); a `serial` handler queues up to 16 events.
// The host wakes a parked task through `ClientWake`: a server reply, a timer
// or a watched path. The module has one thread, so the state lives in a
// thread-local and is never borrowed while user code runs.
// =============================================================================

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use tentaflow_sdk_spec::protocol::ui::client_abi::{ClientWake, ClientWakeKind, ServerReplyBody};
use tentaflow_sdk_spec::protocol::ui::client_module::{ClientLogLevel, CLIENT_SERIAL_QUEUE_MAX};

use super::{ClientCx, ClientError, EventDetail};

/// The future of one handler run.
pub type HandlerFuture = Pin<Box<dyn Future<Output = Result<(), ClientError>>>>;
/// Starts a handler run; the `#[client]` macro passes the handler itself.
pub type HandlerStart = fn(&'static ClientCx, EventDetail) -> HandlerFuture;

/// Ordering of one client handler's runs inside the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientLane {
    /// Runs one at a time, later events queue (at most 16).
    Serial,
    /// A new event drops the run still in progress.
    Latest,
}

/// What a parked future waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WakeKey {
    Reply(u32),
    Timer(u32),
    Watch(u32),
}

struct Task {
    handler: &'static str,
    future: Option<HandlerFuture>,
}

#[derive(Default)]
struct Lane {
    running: Option<u64>,
    queued: VecDeque<(EventDetail, HandlerStart)>,
}

#[derive(Default)]
struct Executor {
    segment: u64,
    next_task: u64,
    tasks: BTreeMap<u64, Task>,
    ready: VecDeque<u64>,
    lanes: HashMap<&'static str, Lane>,
    wakers: HashMap<WakeKey, Waker>,
    /// Server calls and timers whose future is still alive.
    pending: HashSet<WakeKey>,
    replies: HashMap<u32, ServerReplyBody>,
    fired_timers: HashSet<u32>,
    watch_changes: HashMap<u32, u64>,
    /// A handler of the current segment ended with an error.
    failed: bool,
}

thread_local! {
    static EXECUTOR: RefCell<Executor> = RefCell::new(Executor::default());
}

fn with<R>(f: impl FnOnce(&mut Executor) -> R) -> R {
    EXECUTOR.with(|e| f(&mut e.borrow_mut()))
}

const VTABLE: RawWakerVTable = RawWakerVTable::new(clone_waker, wake, wake, drop_waker);

fn raw_waker(task: u64) -> RawWaker {
    RawWaker::new(task as usize as *const (), &VTABLE)
}
fn clone_waker(data: *const ()) -> RawWaker {
    RawWaker::new(data, &VTABLE)
}
fn wake(data: *const ()) {
    let task = data as usize as u64;
    with(|e| {
        if e.tasks.contains_key(&task) && !e.ready.contains(&task) {
            e.ready.push_back(task);
        }
    });
}
fn drop_waker(_: *const ()) {}

impl Executor {
    fn spawn(&mut self, handler: &'static str, event: EventDetail, start: HandlerStart) -> u64 {
        self.next_task += 1;
        let id = self.next_task;
        self.tasks.insert(
            id,
            Task {
                handler,
                future: Some(start(&super::runtime::CLIENT_CX, event)),
            },
        );
        self.ready.push_back(id);
        id
    }
}

/// Admits one handler event under its lane rule and runs the segment.
/// `Err` when a `serial` queue is full or a handler failed in the segment.
pub(crate) fn admit(
    handler: &'static str,
    lane: ClientLane,
    event: EventDetail,
    start: HandlerStart,
) -> Result<(), ()> {
    let superseded = with(|e| {
        let running = e.lanes.entry(handler).or_default().running;
        match (lane, running) {
            (ClientLane::Serial, Some(_)) => {
                let queue = &mut e.lanes.get_mut(handler).expect("lane exists").queued;
                if queue.len() >= CLIENT_SERIAL_QUEUE_MAX {
                    return Err(());
                }
                queue.push_back((event, start));
                Ok(None)
            }
            (_, previous) => {
                let dropped = previous.and_then(|id| e.tasks.remove(&id));
                let id = e.spawn(handler, event, start);
                e.lanes.get_mut(handler).expect("lane exists").running = Some(id);
                Ok(dropped)
            }
        }
    });
    let superseded = match superseded {
        Ok(task) => task,
        Err(()) => {
            super::log::write(
                ClientLogLevel::Warn,
                &format!("{handler}: serial queue full"),
            );
            return Err(());
        }
    };
    // Dropping the old future tells the host which wake ids it abandoned;
    // that reaches back into the executor, so it happens unborrowed.
    drop(superseded);
    run_segment()
}

/// Applies one host wake-up and runs the segment.
pub(crate) fn wake_up(w: ClientWake) -> Result<(), ()> {
    let waker = with(|e| match w.kind {
        ClientWakeKind::Reply => {
            let key = WakeKey::Reply(w.wake_id);
            match w.reply {
                Some(reply) if e.pending.contains(&key) => {
                    e.replies.insert(w.wake_id, reply);
                    e.wakers.remove(&key)
                }
                _ => None,
            }
        }
        ClientWakeKind::Timer => {
            let key = WakeKey::Timer(w.wake_id);
            if e.pending.contains(&key) {
                e.fired_timers.insert(w.wake_id);
                e.wakers.remove(&key)
            } else {
                None
            }
        }
        ClientWakeKind::Watch => {
            let id = w.watch_id.unwrap_or_default();
            let key = WakeKey::Watch(id);
            if e.pending.contains(&key) {
                *e.watch_changes.entry(id).or_default() += 1;
                e.wakers.remove(&key)
            } else {
                None
            }
        }
    });
    if let Some(waker) = waker {
        waker.wake();
    }
    run_segment()
}

impl super::runtime::ClientCx {
    /// Events drained in the same segment precede the host applying any of its
    /// effects. A queued click cannot be a response to a notice from that segment.
    pub fn segment_id(&self) -> u64 {
        with(|e| e.segment)
    }
}

/// Polls ready tasks until none can move.
fn run_segment() -> Result<(), ()> {
    with(|e| {
        e.segment += 1;
        e.failed = false;
    });
    while let Some((id, mut future)) = with(|e| {
        while let Some(id) = e.ready.pop_front() {
            if let Some(future) = e.tasks.get_mut(&id).and_then(|t| t.future.take()) {
                return Some((id, future));
            }
        }
        None
    }) {
        let waker = unsafe { Waker::from_raw(raw_waker(id)) };
        let poll = future.as_mut().poll(&mut Context::from_waker(&waker));
        match poll {
            Poll::Pending => {
                // A task superseded while it ran is gone; its future drops here.
                let orphan = with(|e| match e.tasks.get_mut(&id) {
                    Some(task) => {
                        task.future = Some(future);
                        None
                    }
                    None => Some(future),
                });
                drop(orphan);
            }
            Poll::Ready(result) => {
                drop(future);
                finish(id, result);
            }
        }
    }
    if with(|e| e.failed) {
        Err(())
    } else {
        Ok(())
    }
}

fn finish(id: u64, result: Result<(), ClientError>) {
    let handler = with(|e| e.tasks.remove(&id).map(|t| t.handler));
    let Some(handler) = handler else { return };
    if let Err(error) = result {
        super::log::write(ClientLogLevel::Error, &format!("{handler}: {error}"));
        with(|e| e.failed = true);
    }
    with(|e| {
        let Some(lane) = e.lanes.get_mut(handler) else {
            return;
        };
        if lane.running != Some(id) {
            return;
        }
        lane.running = None;
        if let Some((event, start)) = lane.queued.pop_front() {
            let next = e.spawn(handler, event, start);
            e.lanes.get_mut(handler).expect("lane exists").running = Some(next);
        }
    });
}

/// Marks a server call or timer as awaited.
pub(crate) fn track(key: WakeKey) {
    with(|e| {
        e.pending.insert(key);
    });
}

/// Forgets an awaited id; `true` when it was still pending (the caller then
/// tells the host it abandoned it).
pub(crate) fn untrack(key: WakeKey) -> bool {
    with(|e| {
        e.wakers.remove(&key);
        match key {
            WakeKey::Reply(id) => {
                e.replies.remove(&id);
            }
            WakeKey::Timer(id) => {
                e.fired_timers.remove(&id);
            }
            WakeKey::Watch(id) => {
                e.watch_changes.remove(&id);
            }
        }
        e.pending.remove(&key)
    })
}

/// The reply of a server call, once the host delivered it.
pub(crate) fn take_reply(wake_id: u32, cx: &Context<'_>) -> Option<ServerReplyBody> {
    with(|e| {
        let reply = e.replies.remove(&wake_id);
        if reply.is_some() {
            e.pending.remove(&WakeKey::Reply(wake_id));
        } else {
            e.wakers.insert(WakeKey::Reply(wake_id), cx.waker().clone());
        }
        reply
    })
}

/// Whether a timer fired.
pub(crate) fn take_timer(wake_id: u32, cx: &Context<'_>) -> bool {
    with(|e| {
        let fired = e.fired_timers.remove(&wake_id);
        if fired {
            e.pending.remove(&WakeKey::Timer(wake_id));
        } else {
            e.wakers.insert(WakeKey::Timer(wake_id), cx.waker().clone());
        }
        fired
    })
}

/// Changes of a watched path since the last call.
pub(crate) fn take_watch(watch_id: u32, cx: &Context<'_>) -> u64 {
    with(|e| {
        let changes = e.watch_changes.remove(&watch_id).unwrap_or_default();
        if changes == 0 {
            e.wakers
                .insert(WakeKey::Watch(watch_id), cx.waker().clone());
        }
        changes
    })
}
