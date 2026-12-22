// =============================================================================
// File: bus/replication/seam.rs - where replication meets the machine
// =============================================================================
//
// Blocking work, sleeps, the clock and chance, behind one set of functions. In
// a normal build each is exactly the tokio or std call it names. Under the
// protocol simulation (`manager/simulation`, tests only) the same replication
// code runs on one thread, on a virtual clock and from one seed, so a run that
// found something can be repeated. Nothing here decides anything.

use std::time::Duration;

use parking_lot::{Condvar, Mutex, MutexGuard};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// `std::time::Instant` in a normal build; under a paused tokio clock (tests)
/// the virtual one.
pub(crate) use tokio::time::Instant;

/// `tokio::task::spawn_blocking`.
pub(crate) fn spawn_blocking<F, R>(work: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        return machine.spawn_blocking(work);
    }
    tokio::task::spawn_blocking(work)
}

/// `tokio::task::block_in_place`.
pub(crate) fn block_in_place<R>(work: impl FnOnce() -> R) -> R {
    #[cfg(test)]
    if simulated::current().is_some() {
        return work();
    }
    tokio::task::block_in_place(work)
}

/// `std::thread::sleep`, on a thread that may block.
pub(crate) fn sleep(pause: Duration) {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        return machine.sleep(pause);
    }
    std::thread::sleep(pause)
}

/// Waits on `changed` until it is notified or `deadline` passes; `false` once
/// it has passed. The caller checks its condition again either way.
pub(crate) fn wait_until<T>(
    changed: &Condvar,
    guard: &mut MutexGuard<'_, T>,
    deadline: Instant,
) -> bool {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        MutexGuard::unlocked(guard, || machine.sleep(simulated::POLL));
        return Instant::now() < deadline;
    }
    !changed.wait_until(guard, deadline.into_std()).timed_out()
}

/// `Mutex::lock`, for a mutex held across one of the waits here.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        loop {
            if let Some(guard) = mutex.try_lock() {
                return guard;
            }
            machine.sleep(simulated::POLL);
        }
    }
    mutex.lock()
}

/// `Mutex::try_lock_until`, for a mutex held across one of the waits here.
pub(crate) fn try_lock_until<T>(mutex: &Mutex<T>, deadline: Instant) -> Option<MutexGuard<'_, T>> {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        loop {
            let guard = mutex.try_lock();
            if guard.is_some() || Instant::now() >= deadline {
                return guard;
            }
            machine.sleep(simulated::POLL);
        }
    }
    mutex.try_lock_until(deadline.into_std())
}

/// Receives the one value a task sends to a thread that may block; `None` when
/// the task ended without sending.
pub(crate) fn recv<T>(outcome: &std::sync::mpsc::Receiver<T>) -> Option<T> {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        loop {
            match outcome.try_recv() {
                Ok(value) => return Some(value),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
                Err(std::sync::mpsc::TryRecvError::Empty) => machine.sleep(simulated::POLL),
            }
        }
    }
    outcome.recv().ok()
}

/// `Receiver::recv_timeout`, on a thread that may block.
pub(crate) fn recv_timeout<T>(
    outcome: &std::sync::mpsc::Receiver<T>,
    timeout: Duration,
) -> Result<T, std::sync::mpsc::RecvTimeoutError> {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
        let until = Instant::now() + timeout;
        loop {
            match outcome.try_recv() {
                Ok(value) => return Ok(value),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) if Instant::now() >= until => {
                    return Err(RecvTimeoutError::Timeout)
                }
                Err(TryRecvError::Empty) => machine.sleep(simulated::POLL),
            }
        }
    }
    outcome.recv_timeout(timeout)
}

/// `watch::Receiver::changed`, where several tasks may wait for one change.
/// Tokio wakes them in an order it draws for itself, so a simulation, whose
/// seed alone may decide, wakes them in the order they began to wait.
pub(crate) async fn changed<T>(
    value: &mut watch::Receiver<T>,
) -> Result<(), watch::error::RecvError>
where
    T: Clone + Send + Sync + 'static,
{
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        return machine.changed(value).await;
    }
    value.changed().await
}

/// Waits for an answer of the log engine's writer thread. The virtual clock
/// must not run on while that thread works, so a simulation waits in place.
pub(crate) async fn engine<F: std::future::Future>(answer: F) -> F::Output {
    #[cfg(test)]
    if simulated::current().is_some() {
        return futures::executor::block_on(tokio::task::unconstrained(answer));
    }
    answer.await
}

/// Wall-clock milliseconds, for what is stored and compared across nodes.
pub(crate) fn now_ms() -> i64 {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        return machine.now_ms();
    }
    chrono::Utc::now().timestamp_millis()
}

/// A random number below `limit`, which is not zero.
pub(crate) fn random_below(limit: u64) -> u64 {
    #[cfg(test)]
    if let Some(machine) = simulated::current() {
        return machine.random_below(limit);
    }
    rand::random_range(0..limit)
}

/// `tokio::select!`, which picks at random among the arms that are ready; a
/// simulation takes them top to bottom, so that its seed alone decides.
macro_rules! fair_select {
    ($($arms:tt)*) => {{
        #[cfg(test)]
        {
            if $crate::bus::replication::seam::simulated::current().is_some() {
                tokio::select! { biased; $($arms)* }
            } else {
                tokio::select! { $($arms)* }
            }
        }
        #[cfg(not(test))]
        {
            tokio::select! { $($arms)* }
        }
    }};
}
pub(crate) use fair_select;

/// The machine a simulation runs its nodes on. Everything happens on the one
/// thread of a paused current-thread runtime. Work handed to `spawn_blocking`
/// runs on a thread of its own, but never beside anything else: the runtime's
/// thread stands still until the work ends or sleeps, and a sleep hands the
/// turn back for that much virtual time.
#[cfg(test)]
pub(crate) mod simulated {
    use std::any::Any;
    use std::cell::RefCell;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    use parking_lot::Mutex;
    use tokio::runtime::Handle;
    use tokio::sync::{watch, Notify};
    use tokio::task::JoinHandle;
    use tokio::time::Instant;

    /// How often a blocking wait looks again.
    pub(super) const POLL: Duration = Duration::from_millis(10);

    thread_local! {
        static CURRENT: RefCell<Option<Machine>> = const { RefCell::new(None) };
    }

    /// The simulation this thread belongs to, if any.
    pub(crate) fn current() -> Option<Machine> {
        CURRENT.with(|current| current.borrow().clone())
    }

    /// Ends the simulation on the thread that installed it.
    pub(crate) struct Installed(());

    impl Drop for Installed {
        fn drop(&mut self) {
            CURRENT.with(|current| *current.borrow_mut() = None);
        }
    }

    /// SplitMix64: small, and the same on every platform and release.
    pub(crate) struct Dice(u64);

    impl Dice {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed)
        }

        pub(crate) fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        pub(crate) fn below(&mut self, limit: u64) -> u64 {
            self.next() % limit.max(1)
        }
    }

    type Job = Box<dyn FnOnce() + Send>;

    struct Shared {
        runtime: Handle,
        /// What the replication code draws.
        dice: Mutex<Dice>,
        /// What the simulation around it draws, so that neither shifts the
        /// other.
        script: Mutex<Dice>,
        started: Instant,
        last_ms: Mutex<i64>,
        idle_threads: Mutex<Vec<mpsc::Sender<Job>>>,
        /// The values waited on (`Machine::changed`), each a
        /// `(watch::Receiver<T>, Arc<Notify>)`.
        watched: Mutex<Vec<Box<dyn Any + Send>>>,
        panicked: Mutex<Option<String>>,
    }

    /// Has every panic on a thread of a simulation recorded there as well.
    fn record_panics() {
        static RECORDING: std::sync::Once = std::sync::Once::new();
        RECORDING.call_once(|| {
            let report = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |panic| {
                let machine = CURRENT
                    .try_with(|current| current.try_borrow().ok()?.clone())
                    .ok()
                    .flatten();
                if let Some(machine) = machine {
                    let mut first = machine.shared.panicked.lock();
                    first.get_or_insert_with(|| panic.to_string());
                }
                report(panic);
            }));
        });
    }

    /// What a piece of blocking work tells the runtime's thread.
    enum Turn {
        Sleep(Duration),
        Done,
    }

    /// The blocking side's end of the turn taking.
    struct Work {
        turns: mpsc::Sender<Turn>,
        go_on: Mutex<mpsc::Receiver<()>>,
    }

    /// Unwinds work whose simulation is over.
    struct Abandoned;

    #[derive(Clone)]
    pub(crate) struct Machine {
        shared: Arc<Shared>,
        /// Set on the threads of `spawn_blocking` only.
        work: Option<Arc<Work>>,
    }

    impl Machine {
        /// Makes this thread, which must be running a paused current-thread
        /// runtime, the simulation's.
        pub(crate) fn install(seed: u64) -> Installed {
            record_panics();
            let machine = Self {
                shared: Arc::new(Shared {
                    runtime: Handle::current(),
                    dice: Mutex::new(Dice::new(!seed)),
                    script: Mutex::new(Dice::new(seed)),
                    started: Instant::now(),
                    last_ms: Mutex::new(0),
                    idle_threads: Mutex::new(Vec::new()),
                    watched: Mutex::new(Vec::new()),
                    panicked: Mutex::new(None),
                }),
                work: None,
            };
            CURRENT.with(|current| *current.borrow_mut() = Some(machine));
            Installed(())
        }

        /// The first panic in it. Tokio keeps a task's panic to the task.
        pub(crate) fn panicked(&self) -> Option<String> {
            self.shared.panicked.lock().clone()
        }

        /// Virtual time since the simulation began.
        pub(crate) fn elapsed(&self) -> Duration {
            self.shared.started.elapsed()
        }

        pub(super) fn random_below(&self, limit: u64) -> u64 {
            self.shared.dice.lock().below(limit)
        }

        pub(crate) fn roll(&self, limit: u64) -> u64 {
            self.shared.script.lock().below(limit)
        }

        /// Never the same twice: no two steps of real nodes that depend on
        /// each other fall into one millisecond, and the virtual clock stands
        /// still while anything runs.
        pub(super) fn now_ms(&self) -> i64 {
            const START: i64 = 1_800_000_000_000;
            let mut last = self.shared.last_ms.lock();
            *last = (START + self.elapsed().as_millis() as i64).max(*last + 1);
            *last
        }

        pub(super) fn sleep(&self, pause: Duration) {
            if std::thread::panicking() {
                return;
            }
            let Some(work) = self.work.as_ref() else {
                panic!("a blocking wait on the simulation's own thread");
            };
            let _ = work.turns.send(Turn::Sleep(pause));
            if work.go_on.lock().recv().is_err() {
                resume_unwind(Box::new(Abandoned));
            }
        }

        pub(super) fn spawn_blocking<F, R>(&self, work: F) -> JoinHandle<R>
        where
            F: FnOnce() -> R + Send + 'static,
            R: Send + 'static,
        {
            self.shared.runtime.spawn(self.run(work))
        }

        pub(super) async fn changed<T>(
            &self,
            value: &mut watch::Receiver<T>,
        ) -> Result<(), watch::error::RecvError>
        where
            T: Clone + Send + Sync + 'static,
        {
            let relay = self.relay_of(value);
            loop {
                let mut woken = std::pin::pin!(relay.notified());
                woken.as_mut().enable();
                if value.has_changed()? {
                    value.mark_unchanged();
                    return Ok(());
                }
                woken.await;
            }
        }

        /// What passes on the changes of `value` in the order its waiters came:
        /// one task that alone waits for them at tokio's.
        fn relay_of<T>(&self, value: &watch::Receiver<T>) -> Arc<Notify>
        where
            T: Clone + Send + Sync + 'static,
        {
            type Watched<T> = (watch::Receiver<T>, Arc<Notify>);
            let mut watched = self.shared.watched.lock();
            let known = watched
                .iter()
                .filter_map(|entry| entry.downcast_ref::<Watched<T>>())
                .find(|(known, _)| known.same_channel(value));
            if let Some((_, relay)) = known {
                return Arc::clone(relay);
            }
            let relay = Arc::new(Notify::new());
            watched.push(Box::new((value.clone(), Arc::clone(&relay))));
            drop(watched);
            let (mut value, waiters) = (value.clone(), Arc::clone(&relay));
            let shared = Arc::downgrade(&self.shared);
            self.shared.runtime.spawn(async move {
                while value.changed().await.is_ok() {
                    waiters.notify_waiters();
                }
                waiters.notify_waiters();
                if let Some(shared) = shared.upgrade() {
                    shared.watched.lock().retain(|entry| {
                        entry
                            .downcast_ref::<Watched<T>>()
                            .is_none_or(|(known, _)| !known.same_channel(&value))
                    });
                }
            });
            relay
        }

        fn run<F, R>(&self, work: F) -> impl std::future::Future<Output = R> + Send + 'static
        where
            F: FnOnce() -> R + Send + 'static,
            R: Send + 'static,
        {
            let (turns, taken) = mpsc::channel();
            let (go_on, resumed) = mpsc::channel();
            let outcome: Arc<Mutex<Option<Result<R, Box<dyn Any + Send>>>>> = Arc::default();
            let there = Self {
                shared: Arc::clone(&self.shared),
                work: Some(Arc::new(Work {
                    turns: turns.clone(),
                    go_on: Mutex::new(resumed),
                })),
            };
            let result = Arc::clone(&outcome);
            let job: Job = Box::new(move || {
                let started = {
                    let work = there.work.as_ref().expect("set above");
                    let go = work.go_on.lock().recv();
                    go.is_ok()
                };
                if !started {
                    return;
                }
                let runtime = there.shared.runtime.clone();
                let _runtime = runtime.enter();
                CURRENT.with(|current| *current.borrow_mut() = Some(there));
                let ended = catch_unwind(AssertUnwindSafe(work));
                CURRENT.with(|current| *current.borrow_mut() = None);
                *result.lock() = Some(ended);
                let _ = turns.send(Turn::Done);
            });
            let shared = Arc::clone(&self.shared);
            async move {
                shared.on_a_thread(job);
                loop {
                    let _ = go_on.send(());
                    match taken.recv() {
                        Ok(Turn::Sleep(pause)) => tokio::time::sleep(pause).await,
                        Ok(Turn::Done) | Err(_) => break,
                    }
                }
                let ended = outcome.lock().take();
                match ended.expect("the work ended without an outcome") {
                    Ok(value) => value,
                    Err(panic) => resume_unwind(panic),
                }
            }
        }
    }

    impl Shared {
        fn on_a_thread(self: &Arc<Self>, job: Job) {
            let idle = self.idle_threads.lock().pop();
            let threads = match idle {
                Some(thread) => thread,
                None => {
                    let (jobs, next) = mpsc::channel::<Job>();
                    std::thread::spawn(move || {
                        while let Ok(job) = next.recv() {
                            job();
                        }
                    });
                    jobs
                }
            };
            let back = Arc::downgrade(self);
            let again = threads.clone();
            let _ = threads.send(Box::new(move || {
                job();
                if let Some(shared) = back.upgrade() {
                    shared.idle_threads.lock().push(again);
                }
            }));
        }
    }
}
