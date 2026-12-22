// ============ File: turns.rs - Share one model between callers by the model time each of them has used. ============

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long the model stays free for a caller that is about to ask again. A scan reads many short
/// fragments one after another, and a long document would otherwise slip in between every two.
const GAP: Duration = Duration::from_millis(20);

/// One value used by many callers, one at a time. Whoever has used it for the shortest time goes
/// first, so a short request does not wait for the whole of a long one, and a long one always
/// comes round again.
pub(crate) struct Turns<T> {
    value: Mutex<T>,
    line: Mutex<Line>,
    changed: Condvar,
}

/// The account of one caller, open for as long as it may ask for turns.
pub(crate) struct Share<'a, T> {
    turns: &'a Turns<T>,
    id: u64,
}

struct Line {
    taken: bool,
    free_since: Instant,
    /// The least time used by anyone present. Whoever comes in starts from here: with an empty
    /// account it would keep everybody else out until it caught up.
    floor: Duration,
    /// In the order of arrival, which decides between equals who wait.
    callers: Vec<Caller>,
    issued: u64,
}

struct Caller {
    id: u64,
    used: Duration,
    standing: Standing,
}

#[derive(Clone, Copy, PartialEq)]
enum Standing {
    /// Busy with something else for longer than the gap.
    Away,
    /// Has a turn or has just finished one.
    Expected,
    Waiting,
}

#[derive(Debug, PartialEq)]
enum Next {
    Caller(u64),
    /// The value is kept until then for somebody who has used it less than all who wait.
    Kept(Instant),
}

impl Line {
    fn new(now: Instant) -> Self {
        Self {
            taken: false,
            free_since: now,
            floor: Duration::ZERO,
            callers: Vec::new(),
            issued: 0,
        }
    }

    fn join(&mut self) -> u64 {
        self.issued += 1;
        self.callers.push(Caller {
            id: self.issued,
            used: Duration::ZERO,
            standing: Standing::Away,
        });
        self.issued
    }

    fn leave(&mut self, id: u64) {
        self.callers.retain(|c| c.id != id);
    }

    fn ask(&mut self, id: u64) {
        let floor = self.floor;
        if let Some(caller) = self.callers.iter_mut().find(|c| c.id == id) {
            if caller.standing == Standing::Away {
                caller.used = caller.used.max(floor);
            }
            caller.standing = Standing::Waiting;
        }
    }

    /// Who takes the free value, asked by somebody who waits for it.
    fn next(&mut self, now: Instant) -> Next {
        let kept = self.free_since + GAP;
        if now >= kept {
            for caller in &mut self.callers {
                if caller.standing == Standing::Expected {
                    caller.standing = Standing::Away;
                }
            }
        }
        let least = self
            .present()
            .min_by_key(|c| (c.used, c.standing != Standing::Waiting));
        match least {
            Some(caller) if caller.standing == Standing::Waiting => Next::Caller(caller.id),
            _ => Next::Kept(kept),
        }
    }

    fn begin(&mut self, id: u64) {
        self.taken = true;
        if let Some(caller) = self.callers.iter_mut().find(|c| c.id == id) {
            caller.standing = Standing::Expected;
        }
    }

    fn finish(&mut self, id: u64, spent: Duration, now: Instant) {
        self.taken = false;
        self.free_since = now;
        if let Some(caller) = self.callers.iter_mut().find(|c| c.id == id) {
            caller.used += spent;
        }
        let least = self.present().map(|c| c.used).min();
        self.floor = self.floor.max(least.unwrap_or_default());
    }

    fn present(&self) -> impl Iterator<Item = &Caller> {
        self.callers.iter().filter(|c| c.standing != Standing::Away)
    }
}

// A panic during a turn leaves nothing half done here, and it must not stop every later caller.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T> Turns<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: Mutex::new(value),
            line: Mutex::new(Line::new(Instant::now())),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn share(&self) -> Share<'_, T> {
        Share {
            turns: self,
            id: lock(&self.line).join(),
        }
    }

    fn wait(&self, id: u64) -> Turn<'_, T> {
        let mut line = lock(&self.line);
        line.ask(id);
        loop {
            let now = Instant::now();
            let next = (!line.taken).then(|| line.next(now));
            line = match next {
                Some(Next::Caller(chosen)) if chosen == id => break,
                Some(Next::Kept(until)) => {
                    let left = until.saturating_duration_since(now);
                    let woken = self.changed.wait_timeout(line, left);
                    woken.unwrap_or_else(PoisonError::into_inner).0
                }
                // The end of every turn and every departure wakes all who wait.
                _ => {
                    let woken = self.changed.wait(line);
                    woken.unwrap_or_else(PoisonError::into_inner)
                }
            };
        }
        line.begin(id);
        Turn {
            turns: self,
            id,
            since: Instant::now(),
        }
    }
}

impl<T> Share<'_, T> {
    /// Waits for a turn and uses the value. Work that does not need the value belongs outside.
    pub(crate) fn run<R>(&mut self, work: impl FnOnce(&mut T) -> R) -> R {
        let _turn = self.turns.wait(self.id);
        let mut value = lock(&self.turns.value);
        work(&mut value)
    }
}

impl<T> Drop for Share<'_, T> {
    fn drop(&mut self) {
        lock(&self.turns.line).leave(self.id);
        self.turns.changed.notify_all();
    }
}

struct Turn<'a, T> {
    turns: &'a Turns<T>,
    id: u64,
    since: Instant,
}

impl<T> Drop for Turn<'_, T> {
    fn drop(&mut self) {
        let now = Instant::now();
        lock(&self.turns.line).finish(self.id, now - self.since, now);
        self.turns.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    const WINDOW: Duration = Duration::from_millis(500);
    const FRAGMENT: Duration = Duration::from_millis(30);

    /// Runs the turn of whoever is next and returns that caller with the time after the turn.
    fn turn(line: &mut Line, now: Instant, spent: impl Fn(u64) -> Duration) -> (u64, Instant) {
        let Next::Caller(id) = line.next(now) else {
            panic!("nobody takes the free value");
        };
        line.begin(id);
        let end = now + spent(id);
        line.finish(id, spent(id), end);
        (id, end)
    }

    #[test]
    fn a_short_request_passes_a_long_document_without_shutting_it_out() {
        let mut now = Instant::now();
        let mut line = Line::new(now);
        let document = line.join();
        let spent = |id| if id == document { WINDOW } else { FRAGMENT };
        for _ in 0..50 {
            line.ask(document);
            now = turn(&mut line, now, spent).1;
        }
        // A request that comes during a window is next, and its short breaks do not cost it a window.
        line.ask(document);
        line.begin(document);
        let request = line.join();
        line.ask(request);
        now += WINDOW;
        line.finish(document, WINDOW, now);
        line.ask(document);
        for _ in 0..WINDOW.as_millis() / FRAGMENT.as_millis() {
            let (id, end) = turn(&mut line, now, spent);
            assert_eq!(id, request);
            now = end + Duration::from_millis(1);
            assert_eq!(line.next(now), Next::Kept(end + GAP));
            line.ask(request);
        }
        // Requests that keep coming still leave the document its share of the time.
        let mut windows = 0;
        let start = now;
        while now - start < 20 * WINDOW {
            let (id, end) = turn(&mut line, now, spent);
            now = end;
            if id == document {
                windows += 1;
            } else {
                line.leave(id);
                line.join();
            }
            for id in line.callers.iter().map(|c| c.id).collect::<Vec<_>>() {
                line.ask(id);
            }
        }
        assert!((8..=11).contains(&windows), "{windows} windows of 20");
    }

    #[test]
    fn a_caller_busy_elsewhere_neither_blocks_the_others_nor_saves_up_time() {
        let mut now = Instant::now();
        let mut line = Line::new(now);
        let (busy, other) = (line.join(), line.join());
        let spent = |_| FRAGMENT;
        line.ask(busy);
        now = turn(&mut line, now, spent).1;
        line.ask(other);
        now = turn(&mut line, now, spent).1;
        line.ask(other);
        assert_eq!(line.next(now), Next::Kept(now + GAP));
        now += GAP;
        for _ in 0..100 {
            let (id, end) = turn(&mut line, now, spent);
            assert_eq!(id, other);
            now = end;
            line.ask(other);
        }
        line.ask(busy);
        let order: Vec<_> = (0..4)
            .map(|_| {
                let (id, end) = turn(&mut line, now, spent);
                now = end;
                line.ask(id);
                id
            })
            .collect();
        assert_eq!(order.iter().filter(|id| **id == busy).count(), 2);
    }

    #[test]
    fn turns_never_overlap_and_a_panic_does_not_end_them() {
        let turns = Turns::new(0_u32);
        let inside = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let (turns, inside) = (&turns, &inside);
                scope.spawn(move || {
                    for n in 0..50 {
                        let run = || {
                            turns.share().run(|count| {
                                assert!(!inside.swap(true, Ordering::SeqCst));
                                *count += 1;
                                inside.store(false, Ordering::SeqCst);
                                if (thread, n) == (0, 10) {
                                    std::panic::resume_unwind(Box::new("a failed turn"));
                                }
                            });
                        };
                        let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
                        assert_eq!(failed.is_err(), (thread, n) == (0, 10));
                    }
                });
            }
        });
        assert_eq!(turns.share().run(|count| *count), 200);
    }
}
