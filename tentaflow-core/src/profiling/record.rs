//! What every source of a measurement writes into: one clock, one list of
//! events, one table of names, functions and stacks.

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use tentaflow_protocol::profiling::{EventCategory, EventPayload, Frame, TimelineEvent};

pub struct Recorder {
    started: Instant,
    /// The same moment on the clock `perf` and `nsys` stamp with.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    monotonic_ns: u64,
    pub started_unix_ns: u64,
    book: Mutex<Book>,
}

/// Each value once, known by its place.
struct Table<T> {
    places: HashMap<T, u32>,
    rows: Vec<T>,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self { places: HashMap::new(), rows: Vec::new() }
    }
}

impl<T: Clone + Eq + Hash> Table<T> {
    fn place(&mut self, value: T) -> u32 {
        if let Some(&at) = self.places.get(&value) {
            return at;
        }
        let at = self.rows.len() as u32;
        self.rows.push(value.clone());
        self.places.insert(value, at);
        at
    }
}

#[derive(Default)]
pub struct Book {
    source: u16,
    names: Table<String>,
    frames: Table<(String, String)>,
    stacks: Table<Vec<u32>>,
    events: Vec<TimelineEvent>,
}

/// The finished lists, as the report carries them.
pub struct Written {
    pub names: Vec<String>,
    pub frames: Vec<Frame>,
    pub stacks: Vec<Vec<u32>>,
    pub events: Vec<TimelineEvent>,
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            monotonic_ns: monotonic_ns(),
            started_unix_ns: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as u64),
            book: Mutex::default(),
        }
    }

    /// Nanoseconds since the measurement began.
    pub fn now(&self) -> u64 {
        self.started.elapsed().as_nanos() as u64
    }

    /// The same for a reading of the system's monotonic clock.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn at_monotonic(&self, ns: u64) -> u64 {
        ns.saturating_sub(self.monotonic_ns)
    }

    pub fn write<R>(&self, source: u16, f: impl FnOnce(&mut Book) -> R) -> R {
        let mut book = self.book.lock();
        book.source = source;
        f(&mut book)
    }

    /// Everything written since `from`, in the order of time, which begins there.
    pub fn finish(&self, from: u64) -> Written {
        let book = std::mem::take(&mut *self.book.lock());
        let mut events = book.events;
        events.retain_mut(|e| {
            let seen = e.t_end_ns >= from;
            e.t_start_ns = e.t_start_ns.saturating_sub(from);
            e.t_end_ns = e.t_end_ns.saturating_sub(from);
            seen
        });
        events.sort_by_key(|e| e.t_start_ns);
        Written {
            names: book.names.rows,
            frames: book
                .frames
                .rows
                .into_iter()
                .map(|(symbol, module)| Frame { symbol, module, file: None, line: None })
                .collect(),
            stacks: book.stacks.rows,
            events,
        }
    }
}

impl Book {
    pub fn name(&mut self, name: &str) -> u32 {
        self.names.place(name.to_owned())
    }

    pub fn frame(&mut self, symbol: &str, module: &str) -> u32 {
        self.frames.place((symbol.to_owned(), module.to_owned()))
    }

    /// `frames` from the running function down to the program.
    pub fn stack(&mut self, frames: Vec<u32>) -> u32 {
        self.stacks.place(frames)
    }

    /// A reading at one moment. `lane` keeps apart the cores, cards or disks.
    pub fn reading(&mut self, at: u64, lane: u32, payload: EventPayload) {
        self.span(at, at, lane, payload);
    }

    /// Something that lasted.
    pub fn span(&mut self, from: u64, to: u64, lane: u32, payload: EventPayload) {
        self.events.push(TimelineEvent {
            source_idx: self.source,
            t_start_ns: from,
            t_end_ns: to.max(from),
            category: category(&payload),
            lane_hint: lane.min(u16::MAX.into()) as u16,
            payload,
        });
    }
}

fn category(payload: &EventPayload) -> EventCategory {
    use {EventCategory as C, EventPayload as P};
    match payload {
        P::CpuSample { .. } => C::CpuSample,
        P::CpuCounter { .. } => C::CpuCounter,
        P::CpuUtil { .. } => C::CpuUtil,
        P::RamSample { .. } => C::RamSample,
        P::RamBandwidth { .. } => C::RamBandwidth,
        P::DiskIoBurst { .. } => C::DiskIoBurst,
        P::GpuKernel { .. } => C::GpuKernel,
        P::GpuApiCall { .. } => C::GpuApiCall,
        P::GpuUtilSample { .. } => C::GpuUtilSample,
        P::GpuMemSample { .. } => C::GpuMemSample,
        P::GpuMemTransfer { .. } => C::GpuMemTransfer,
        P::PowerSample { .. } => C::PowerSample,
        P::NvtxRange { .. } => C::NvtxRange,
        P::NetworkSample { .. } => C::NetworkSample,
        P::ProcessRssSample { .. } => C::ProcessRssSample,
        P::ProcessIoSample { .. } => C::ProcessIoSample,
        P::ProcessCpuSample { .. } => C::ProcessCpuSample,
        P::Custom { .. } => C::Custom,
    }
}

#[cfg(unix)]
fn monotonic_ns() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid place for the result.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

#[cfg(not(unix))]
fn monotonic_ns() -> u64 {
    0
}
