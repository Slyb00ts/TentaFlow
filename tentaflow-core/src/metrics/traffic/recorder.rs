// ===== File: metrics/traffic/recorder.rs - lock-free traffic counters per (kind, subject) =====
//
// One process-wide recorder holds a `StatsCell` of atomics per key. A hot path
// takes its cell once (the publish path keeps it in the topic config cache) and
// from then on a record is a handful of relaxed atomic adds: no hashing, no
// allocation, no lock.
//
// Readers never stop writers. `snapshot` loads, `drain` swaps every counter to
// zero (the per-minute dump of the statistics store). A counter written between
// two swaps of one cell lands in the next minute, which is accepted.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use dashmap::DashMap;

use super::hist::{dur_bucket, size_bucket, DurHist, SizeHist, DUR_BUCKETS, SIZE_BUCKETS};

/// Keys one node keeps; the rest of them is counted under [`OTHER_SUBJECT`].
pub const MAX_KEYS: usize = 10_000;

/// The subject that collects every key past [`MAX_KEYS`] (one per kind, org
/// and instance).
pub const OTHER_SUBJECT: &str = "__other";

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether traffic is being recorded (the `stats.enabled` setting). One relaxed
/// load: this is what every hot path asks first.
#[inline]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// What a key counts. The names are the values of the `kind` column of the
/// statistics store.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TrafficKind {
    /// A publish accepted on this node; subject is the topic.
    Publish,
    /// Records handed to a flow by a subscription; subject is `topic/group`.
    Consume,
    /// A pull read (REST, addon); subject is `topic/group`.
    Fetch,
    /// A top-level flow run; subject is `flow_id/trigger`.
    Flow,
    /// One step (node) of a flow run; subject is `flow_id/node_id`.
    Step,
    /// A batch a bridge sent out; subject is `bridge_id/route_id`.
    BridgeOut,
    /// A batch a bridge took in; subject is `bridge_id/route_id`.
    BridgeIn,
}

impl TrafficKind {
    fn stripes(self) -> usize {
        match self {
            TrafficKind::Publish => PUBLISH_STRIPES,
            _ => 1,
        }
    }

    /// The kind named by a `kind` column value.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "publish" => TrafficKind::Publish,
            "consume" => TrafficKind::Consume,
            "fetch" => TrafficKind::Fetch,
            "flow" => TrafficKind::Flow,
            "step" => TrafficKind::Step,
            "bridge_out" => TrafficKind::BridgeOut,
            "bridge_in" => TrafficKind::BridgeIn,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TrafficKind::Publish => "publish",
            TrafficKind::Consume => "consume",
            TrafficKind::Fetch => "fetch",
            TrafficKind::Flow => "flow",
            TrafficKind::Step => "step",
            TrafficKind::BridgeOut => "bridge_out",
            TrafficKind::BridgeIn => "bridge_in",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StatsKey {
    pub kind: TrafficKind,
    pub org_id: String,
    /// TentaBus instance; empty for what does not belong to one (flows).
    pub instance_id: String,
    pub subject: String,
}

/// How many independent copies of its counters a key of this kind keeps. Many
/// producers hit one topic at once, and every one of them adding to the same
/// cache lines made a record cost a microsecond instead of a few nanoseconds
/// (see `Stripe`); the other kinds are not written by that many threads at
/// once. A power of two.
const PUBLISH_STRIPES: usize = 8;

/// One copy of a key's counters. A thread always writes the same stripe, so the
/// threads of a busy key stop sharing cache lines, and a reader adds the stripes
/// up. Aligned so two stripes never share a line.
#[repr(align(128))]
struct Stripe {
    calls: AtomicU64,
    records: AtomicU64,
    errors: AtomicU64,
    bytes: AtomicU64,
    size_max: AtomicU64,
    dur_sum_us: AtomicU64,
    dur_max_us: AtomicU64,
    dur_hist: [AtomicU64; DUR_BUCKETS],
    size_hist: [AtomicU64; SIZE_BUCKETS],
}

impl Stripe {
    fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            records: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            size_max: AtomicU64::new(0),
            dur_sum_us: AtomicU64::new(0),
            dur_max_us: AtomicU64::new(0),
            dur_hist: std::array::from_fn(|_| AtomicU64::new(0)),
            size_hist: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

/// The stripe of the calling thread: threads take turns in the order they first
/// record, so up to as many threads as there are stripes never share one.
fn thread_slot() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static SLOT: usize = NEXT.fetch_add(1, Ordering::Relaxed);
    }
    SLOT.with(|slot| *slot)
}

/// The counters of one key. `calls` is every recorded call, `errors` those that
/// failed. `records` and `bytes` count what the call carried. Duration samples
/// are the sum of `dur_hist` (a call may have none: a long-poll read).
pub struct StatsCell {
    stripes: Box<[Stripe]>,
    // What the 1 s rate ticker works from. `drain` zeroes `records` and `bytes`,
    // so the ticker adds back what was drained to see a counter that only grows.
    drained_records: AtomicU64,
    drained_bytes: AtomicU64,
    tick_records: AtomicU64,
    tick_bytes: AtomicU64,
    rate_records: AtomicU64,
    rate_bytes: AtomicU64,
}

/// A copy of one cell's counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellSample {
    pub calls: u64,
    pub records: u64,
    pub errors: u64,
    pub bytes: u64,
    pub size_max: u64,
    pub dur_sum_us: u64,
    pub dur_max_us: u64,
    pub size_hist: SizeHist,
    pub dur_hist: DurHist,
}

impl CellSample {
    fn is_empty(&self) -> bool {
        // The histograms count too: a drain between `record_size` and the
        // `record_call` of a publish that waits for acks sees sizes only, and
        // must not throw them away.
        self.calls == 0
            && self.errors == 0
            && self.records == 0
            && self.bytes == 0
            && self.dur_sum_us == 0
            && self.size_hist.total() == 0
            && self.dur_hist.total() == 0
    }
}

impl StatsCell {
    fn new(stripes: usize) -> Self {
        debug_assert!(stripes.is_power_of_two());
        Self {
            stripes: (0..stripes).map(|_| Stripe::new()).collect(),
            drained_records: AtomicU64::new(0),
            drained_bytes: AtomicU64::new(0),
            tick_records: AtomicU64::new(0),
            tick_bytes: AtomicU64::new(0),
            rate_records: AtomicU64::new(0),
            rate_bytes: AtomicU64::new(0),
        }
    }

    #[inline]
    fn stripe(&self) -> &Stripe {
        if self.stripes.len() == 1 {
            return &self.stripes[0];
        }
        &self.stripes[thread_slot() & (self.stripes.len() - 1)]
    }

    /// Records one call. `dur_us` is `None` for a call whose time says nothing
    /// (it waited for data).
    #[inline]
    pub fn record_call(&self, records: u64, bytes: u64, dur_us: Option<u64>, failed: bool) {
        let stripe = self.stripe();
        stripe.calls.fetch_add(1, Ordering::Relaxed);
        stripe.records.fetch_add(records, Ordering::Relaxed);
        stripe.bytes.fetch_add(bytes, Ordering::Relaxed);
        if failed {
            stripe.errors.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(us) = dur_us {
            stripe.dur_sum_us.fetch_add(us, Ordering::Relaxed);
            stripe.dur_max_us.fetch_max(us, Ordering::Relaxed);
            stripe.dur_hist[dur_bucket(us)].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Records the size of one message of a call.
    #[inline]
    pub fn record_size(&self, bytes: u64) {
        let stripe = self.stripe();
        stripe.size_max.fetch_max(bytes, Ordering::Relaxed);
        stripe.size_hist[size_bucket(bytes)].fetch_add(1, Ordering::Relaxed);
    }

    /// Records per second and bytes per second as of the last tick.
    pub fn rates(&self) -> (u64, u64) {
        (
            self.rate_records.load(Ordering::Relaxed),
            self.rate_bytes.load(Ordering::Relaxed),
        )
    }

    fn peek(&self) -> CellSample {
        self.read(false)
    }

    fn take(&self) -> CellSample {
        let sample = self.read(true);
        self.drained_records
            .fetch_add(sample.records, Ordering::Relaxed);
        self.drained_bytes
            .fetch_add(sample.bytes, Ordering::Relaxed);
        sample
    }

    fn read(&self, reset: bool) -> CellSample {
        let wide = |c: &AtomicU64| {
            if reset {
                c.swap(0, Ordering::Relaxed)
            } else {
                c.load(Ordering::Relaxed)
            }
        };
        let narrow = wide;
        let mut sample = CellSample {
            calls: 0,
            records: 0,
            errors: 0,
            bytes: 0,
            size_max: 0,
            dur_sum_us: 0,
            dur_max_us: 0,
            size_hist: SizeHist::new(),
            dur_hist: DurHist::new(),
        };
        for stripe in self.stripes.iter() {
            sample.calls += wide(&stripe.calls);
            sample.records += wide(&stripe.records);
            sample.errors += wide(&stripe.errors);
            sample.bytes += wide(&stripe.bytes);
            sample.size_max = sample.size_max.max(wide(&stripe.size_max));
            sample.dur_sum_us += wide(&stripe.dur_sum_us);
            sample.dur_max_us = sample.dur_max_us.max(wide(&stripe.dur_max_us));
            for (bucket, counter) in stripe.dur_hist.iter().enumerate() {
                sample.dur_hist.add_count(bucket, narrow(counter));
            }
            for (bucket, counter) in stripe.size_hist.iter().enumerate() {
                sample.size_hist.add_count(bucket, narrow(counter));
            }
        }
        sample
    }

    fn tick(&self, elapsed_ms: u64) {
        let (mut live_records, mut live_bytes) = (0, 0);
        for stripe in self.stripes.iter() {
            live_records += stripe.records.load(Ordering::Relaxed);
            live_bytes += stripe.bytes.load(Ordering::Relaxed);
        }
        let records = self.drained_records.load(Ordering::Relaxed) + live_records;
        let bytes = self.drained_bytes.load(Ordering::Relaxed) + live_bytes;
        // A drain between the loads above can make the sum dip for one tick;
        // the next tick then sees the difference twice over.
        let delta_records =
            records.saturating_sub(self.tick_records.swap(records, Ordering::Relaxed));
        let delta_bytes = bytes.saturating_sub(self.tick_bytes.swap(bytes, Ordering::Relaxed));
        let per_sec = |delta: u64| delta.saturating_mul(1000) / elapsed_ms.max(1);
        self.rate_records
            .store(per_sec(delta_records), Ordering::Relaxed);
        self.rate_bytes
            .store(per_sec(delta_bytes), Ordering::Relaxed);
    }
}

pub struct TrafficRecorder {
    cells: DashMap<StatsKey, Arc<StatsCell>>,
    overflowed: AtomicU64,
}

/// The recorder of this process.
pub fn recorder() -> &'static TrafficRecorder {
    static RECORDER: OnceLock<TrafficRecorder> = OnceLock::new();
    RECORDER.get_or_init(|| TrafficRecorder {
        cells: DashMap::new(),
        overflowed: AtomicU64::new(0),
    })
}

impl TrafficRecorder {
    /// A recorder of its own, so a test is not disturbed by (and does not
    /// disturb) whatever else records into the process-wide one.
    #[cfg(test)]
    pub(super) fn standalone() -> Self {
        Self {
            cells: DashMap::new(),
            overflowed: AtomicU64::new(0),
        }
    }

    /// The cell of a key, created on first use. Past [`MAX_KEYS`] a new key gets
    /// the shared `__other` cell of its kind instead, so a flood of distinct
    /// subjects cannot grow the node without bound.
    ///
    /// Allocates the key: a hot path calls this once and keeps the handle.
    pub fn cell(
        &self,
        kind: TrafficKind,
        instance_id: &str,
        org_id: &str,
        subject: &str,
    ) -> Arc<StatsCell> {
        let key = StatsKey {
            kind,
            org_id: org_id.to_string(),
            instance_id: instance_id.to_string(),
            subject: subject.to_string(),
        };
        if let Some(found) = self.cells.get(&key) {
            return found.clone();
        }
        if self.cells.len() >= MAX_KEYS {
            let total = self.overflowed.fetch_add(1, Ordering::Relaxed) + 1;
            if total == 1 || total % 10_000 == 0 {
                tracing::warn!(
                    limit = MAX_KEYS,
                    overflowed = total,
                    "traffic statistics: too many distinct keys, counting the rest under '{OTHER_SUBJECT}'"
                );
            }
            let other = StatsKey {
                subject: OTHER_SUBJECT.to_string(),
                ..key
            };
            return self.new_cell(other);
        }
        self.new_cell(key)
    }

    fn new_cell(&self, key: StatsKey) -> Arc<StatsCell> {
        let stripes = key.kind.stripes();
        self.cells
            .entry(key)
            .or_insert_with(|| Arc::new(StatsCell::new(stripes)))
            .clone()
    }

    /// Keys that were refused a cell of their own since start.
    pub fn overflowed_total(&self) -> u64 {
        self.overflowed.load(Ordering::Relaxed)
    }

    /// `(records per second, bytes per second)` of a publish key as of the last
    /// [`Self::tick_rates`]; zero for a key nobody published to.
    pub fn publish_rates(&self, instance_id: &str, org_id: &str, topic: &str) -> (u64, u64) {
        let key = StatsKey {
            kind: TrafficKind::Publish,
            org_id: org_id.to_string(),
            instance_id: instance_id.to_string(),
            subject: topic.to_string(),
        };
        self.cells.get(&key).map_or((0, 0), |cell| cell.rates())
    }

    /// Turns the growth of every publish counter of `instance_id` since the last
    /// call into a per-second rate. `elapsed_ms` is the time since that call.
    pub fn tick_rates(&self, instance_id: &str, elapsed_ms: u64) {
        for entry in self.cells.iter() {
            let key = entry.key();
            if key.kind == TrafficKind::Publish && key.instance_id == instance_id {
                entry.value().tick(elapsed_ms);
            }
        }
    }

    /// The current counters of every key that has seen a call, without
    /// resetting them.
    pub fn snapshot(&self) -> Vec<(StatsKey, CellSample)> {
        self.cells
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().peek()))
            .filter(|(_, sample)| !sample.is_empty())
            .collect()
    }

    /// What was counted since the last drain, resetting every counter. Keys that
    /// saw nothing are left out, and their cells are dropped when no hot path
    /// holds a handle to them, so an idle key costs nothing.
    pub fn drain(&self) -> Vec<(StatsKey, CellSample)> {
        let mut out = Vec::new();
        self.cells.retain(|key, cell| {
            let sample = cell.take();
            let idle = sample.is_empty();
            if !idle {
                out.push((key.clone(), sample));
            }
            !(idle && Arc::strong_count(cell) == 1)
        });
        out
    }

    /// Forgets every key of one org of one instance (the org was purged).
    pub fn remove_org(&self, instance_id: &str, org_id: &str) {
        self.cells
            .retain(|key, _| !(key.instance_id == instance_id && key.org_id == org_id));
    }
}
