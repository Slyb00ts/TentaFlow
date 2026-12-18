// ===== File: metrics/traffic/recorder.rs - lock-free traffic counters per (kind, subject) =====
//
// One process-wide recorder holds a `StatsCell` of atomics per key. A hot path
// takes its cell once (the publish path keeps it in the topic config cache) and
// from then on a record is a handful of relaxed atomic adds: no hashing, no
// allocation, no lock. A call that carries many messages collects their sizes in
// a local `SizeTally` and adds it once, only when the call succeeded.
//
// Readers never stop writers. `snapshot` loads, `drain` swaps every counter to
// zero (the per-minute dump of the statistics store). A counter written between
// two swaps of one cell lands in the next minute, which is accepted.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;

use super::hist::{dur_bucket, size_bucket, DurHist, SizeHist, DUR_BUCKETS, SIZE_BUCKETS};

/// Keys one node keeps; the rest of them is counted under [`OTHER_SUBJECT`].
/// The publish keys of existing topics (see [`TrafficRecorder::topic_cell`]) and
/// the `__other` keys themselves do not count against it.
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
    /// Records handed to a flow by a subscription; subject is `topic`, `group`.
    Consume,
    /// A pull read (REST, addon); subject is `topic`, `group`.
    Fetch,
    /// A flow run; subject is `flow_id`, `trigger`, binding. A run started from
    /// a node of another run has the trigger `nested`. The binding is
    /// [`super::flow_binding`] of the definition that ran; a row counted
    /// before flows were bound has no third part.
    Flow,
    /// One step (node) of a flow run; subject is `flow_id`, `node_id` (the id in
    /// the flow's definition, without the suffix of a repeated call), binding
    /// (as for [`TrafficKind::Flow`]).
    Step,
    /// A batch a bridge sent out; subject is `bridge_id`, `route_id`.
    BridgeOut,
    /// A batch a bridge took in; subject is `bridge_id`, `route_id`.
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

/// The sizes of the messages of one call, collected on the stack and added to
/// the key's cell in one go (`StatsCell::record_sizes`), so a call that is
/// refused part way leaves no trace in the size histogram and a big batch
/// costs a few atomic adds instead of two per record.
pub struct SizeTally {
    counts: [u32; SIZE_BUCKETS],
    max: u64,
}

impl Default for SizeTally {
    fn default() -> Self {
        Self::new()
    }
}

impl SizeTally {
    pub const fn new() -> Self {
        Self {
            counts: [0; SIZE_BUCKETS],
            max: 0,
        }
    }

    #[inline]
    pub fn add(&mut self, bytes: u64) {
        let slot = &mut self.counts[size_bucket(bytes)];
        *slot = slot.saturating_add(1);
        self.max = self.max.max(bytes);
    }

    pub fn clear(&mut self) {
        *self = Self::new();
    }
}

/// The counters of one key. `calls` is every recorded call, `errors` those that
/// failed. `records` and `bytes` count what the call was given (a publish:
/// what the caller sent, accepted or not), while the size histogram holds the
/// messages that were taken. Duration samples are the sum of `dur_hist` (a
/// call may have none: a long-poll read).
pub struct StatsCell {
    stripes: Box<[Stripe]>,
    rate: RateWindow,
    /// An `__other` cell that a key refused by [`MAX_KEYS`] was sent to: the
    /// spill of its group is counted once, when it begins, and not when the
    /// cell was made for another reason (a refused read).
    spilled: AtomicBool,
}

/// A one-second tumbling window of what a topic's leader appended: the source of
/// the topic's records per second (`StatsCell::rates`). It is the leader's
/// count, taken when the records are written, whoever accepted the call, and it
/// runs whether or not the statistics are recording. Lock-free; a roll that
/// races an add may put a record in either window, which a rate does not mind.
#[repr(align(128))]
struct RateWindow {
    window_start_ms: AtomicI64,
    msgs: AtomicU64,
    bytes: AtomicU64,
    last_msgs: AtomicU64,
    last_bytes: AtomicU64,
}

impl RateWindow {
    fn new() -> Self {
        Self {
            window_start_ms: AtomicI64::new(0),
            msgs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            last_msgs: AtomicU64::new(0),
            last_bytes: AtomicU64::new(0),
        }
    }

    /// Rolls the window forward once per call that finds it over, however many
    /// whole seconds passed: a topic that went quiet shows the real count of its
    /// last window once, not a synthetic zero window for every second nobody
    /// published.
    fn record(&self, now_ms: i64, msgs: u64, bytes: u64) {
        let start = self.window_start_ms.load(Ordering::Relaxed);
        if now_ms - start >= 1000
            && self
                .window_start_ms
                .compare_exchange(start, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.last_msgs
                .store(self.msgs.swap(0, Ordering::Relaxed), Ordering::Relaxed);
            self.last_bytes
                .store(self.bytes.swap(0, Ordering::Relaxed), Ordering::Relaxed);
        }
        self.msgs.fetch_add(msgs, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Within the open window the previous window's rate (the current one is not
    /// over); once a whole window has passed without a record, the topic is idle.
    fn rates(&self, now_ms: i64) -> (u64, u64) {
        let elapsed = now_ms - self.window_start_ms.load(Ordering::Relaxed);
        if elapsed < 1000 {
            (
                self.last_msgs.load(Ordering::Relaxed),
                self.last_bytes.load(Ordering::Relaxed),
            )
        } else if elapsed < 2000 {
            (
                self.msgs.load(Ordering::Relaxed),
                self.bytes.load(Ordering::Relaxed),
            )
        } else {
            (0, 0)
        }
    }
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
        // The histograms count too: a drain between `record_sizes` and the
        // `record_call` of a call that is still running sees sizes only, and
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
            rate: RateWindow::new(),
            spilled: AtomicBool::new(false),
        }
    }

    /// Counts records the topic's leader appended into its rate window.
    pub fn record_rate(&self, now_ms: i64, msgs: u64, bytes: u64) {
        self.rate.record(now_ms, msgs, bytes);
    }

    /// `(records per second, bytes per second)` of what the leader appended.
    pub fn rates(&self, now_ms: i64) -> (u64, u64) {
        self.rate.rates(now_ms)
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

    /// Records and bytes of a call that is counted under another key (a fetch
    /// that returned records of several topics).
    pub fn record_records(&self, records: u64, bytes: u64) {
        let stripe = self.stripe();
        stripe.records.fetch_add(records, Ordering::Relaxed);
        stripe.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Records the size of one message of a call.
    #[inline]
    pub fn record_size(&self, bytes: u64) {
        let stripe = self.stripe();
        stripe.size_max.fetch_max(bytes, Ordering::Relaxed);
        stripe.size_hist[size_bucket(bytes)].fetch_add(1, Ordering::Relaxed);
    }

    /// Adds the sizes a call collected.
    pub fn record_sizes(&self, tally: &SizeTally) {
        let stripe = self.stripe();
        for (bucket, count) in tally.counts.iter().enumerate() {
            if *count > 0 {
                stripe.size_hist[bucket].fetch_add(u64::from(*count), Ordering::Relaxed);
            }
        }
        if tally.max > 0 {
            stripe.size_max.fetch_max(tally.max, Ordering::Relaxed);
        }
    }

    fn peek(&self) -> CellSample {
        self.read(false)
    }

    fn take(&self) -> CellSample {
        self.read(true)
    }

    fn read(&self, reset: bool) -> CellSample {
        let load = |c: &AtomicU64| {
            if reset {
                c.swap(0, Ordering::Relaxed)
            } else {
                c.load(Ordering::Relaxed)
            }
        };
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
            sample.calls += load(&stripe.calls);
            sample.records += load(&stripe.records);
            sample.errors += load(&stripe.errors);
            sample.bytes += load(&stripe.bytes);
            sample.size_max = sample.size_max.max(load(&stripe.size_max));
            sample.dur_sum_us += load(&stripe.dur_sum_us);
            sample.dur_max_us = sample.dur_max_us.max(load(&stripe.dur_max_us));
            for (bucket, counter) in stripe.dur_hist.iter().enumerate() {
                sample.dur_hist.add_count(bucket, load(counter));
            }
            for (bucket, counter) in stripe.size_hist.iter().enumerate() {
                sample.size_hist.add_count(bucket, load(counter));
            }
        }
        sample
    }
}

/// Whether a key takes one of the [`MAX_KEYS`] places. Publish keys (only an
/// existing topic has one) and the `__other` keys do not, so a node with many
/// topics keeps the whole room for everything else.
fn counts_against_limit(key: &StatsKey) -> bool {
    key.kind != TrafficKind::Publish && key.subject != OTHER_SUBJECT
}

pub struct TrafficRecorder {
    cells: DashMap<StatsKey, Arc<StatsCell>>,
    /// How many keys of `cells` count against the limit ([`counts_against_limit`]),
    /// kept next to it so the limit is checked without walking the map.
    keys: AtomicUsize,
    /// How many times a group of keys (a kind of an org of an instance) began to
    /// spill into its `__other` key.
    overflowed: AtomicU64,
}

/// The recorder of this process.
pub fn recorder() -> &'static TrafficRecorder {
    static RECORDER: OnceLock<TrafficRecorder> = OnceLock::new();
    RECORDER.get_or_init(TrafficRecorder::new)
}

impl TrafficRecorder {
    fn new() -> Self {
        Self {
            cells: DashMap::new(),
            keys: AtomicUsize::new(0),
            overflowed: AtomicU64::new(0),
        }
    }

    /// A recorder of its own, so a test is not disturbed by (and does not
    /// disturb) whatever else records into the process-wide one.
    #[cfg(test)]
    pub(super) fn standalone() -> Self {
        Self::new()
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
        match self.insert(key) {
            Ok((cell, _)) => cell,
            Err(key) => self.overflow_cell(key),
        }
    }

    /// The cell of an existing topic's publish key. Unlike [`Self::cell`] it is
    /// not held to [`MAX_KEYS`]: the number of topics is bounded by the
    /// configuration, and a topic must never show `0 msg/s` or share a key with
    /// others because other subjects used the room first. Call it only for a
    /// topic that exists.
    pub fn topic_cell(&self, instance_id: &str, org_id: &str, topic: &str) -> Arc<StatsCell> {
        let key = StatsKey {
            kind: TrafficKind::Publish,
            org_id: org_id.to_string(),
            instance_id: instance_id.to_string(),
            subject: topic.to_string(),
        };
        if let Some(found) = self.cells.get(&key) {
            return found.clone();
        }
        match self.insert(key) {
            Ok((cell, _)) => cell,
            Err(_) => unreachable!("a publish key is never refused"),
        }
    }

    /// The `__other` cell of a kind: where what has no key of its own is
    /// counted (a pull read that was refused, a flood past [`MAX_KEYS`]). A
    /// cell taken here is no spill: only a key refused by the limit counts in
    /// [`Self::overflowed_total`].
    pub fn other_cell(&self, kind: TrafficKind, instance_id: &str, org_id: &str) -> Arc<StatsCell> {
        self.shared_other(StatsKey {
            kind,
            org_id: org_id.to_string(),
            instance_id: instance_id.to_string(),
            subject: OTHER_SUBJECT.to_string(),
        })
    }

    /// Inserts `key`, unless it counts against [`MAX_KEYS`] and the node already
    /// holds that many; the flag says whether this call created the cell. A
    /// refused key is handed back.
    fn insert(&self, key: StatsKey) -> Result<(Arc<StatsCell>, bool), StatsKey> {
        let stripes = key.kind.stripes();
        match self.cells.entry(key) {
            Entry::Occupied(found) => Ok((found.get().clone(), false)),
            Entry::Vacant(slot) => {
                if counts_against_limit(slot.key())
                    && self.keys.fetch_add(1, Ordering::Relaxed) >= MAX_KEYS
                {
                    self.keys.fetch_sub(1, Ordering::Relaxed);
                    return Err(slot.into_key());
                }
                let cell = Arc::new(StatsCell::new(stripes));
                slot.insert(cell.clone());
                Ok((cell, true))
            }
        }
    }

    /// The `__other` cell of `key`'s kind, org and instance. It is looked up
    /// first: once it exists a flood costs one read lookup per call and no scan
    /// of the map.
    fn shared_other(&self, key: StatsKey) -> Arc<StatsCell> {
        let other = StatsKey {
            subject: OTHER_SUBJECT.to_string(),
            ..key
        };
        if let Some(found) = self.cells.get(&other) {
            return found.clone();
        }
        match self.insert(other) {
            Ok((cell, _)) => cell,
            Err(_) => unreachable!("an __other key is never refused"),
        }
    }

    /// Where a key refused by [`MAX_KEYS`] is counted: its `__other` cell. The
    /// first refusal into a cell is the spill of its group beginning, counted
    /// and logged once, whether or not the cell was there before.
    fn overflow_cell(&self, key: StatsKey) -> Arc<StatsCell> {
        let kind = key.kind;
        let cell = self.shared_other(key);
        if !cell.spilled.swap(true, Ordering::Relaxed) {
            let total = self.overflowed.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(
                limit = MAX_KEYS,
                kind = kind.as_str(),
                overflowed = total,
                "traffic statistics: too many distinct keys, counting the rest under '{OTHER_SUBJECT}'"
            );
        }
        cell
    }

    /// `(records per second, bytes per second)` the leader of `topic` appended,
    /// as of `now_ms`; zero for a topic nobody has published to.
    pub fn publish_rates(
        &self,
        instance_id: &str,
        org_id: &str,
        topic: &str,
        now_ms: i64,
    ) -> (u64, u64) {
        let key = StatsKey {
            kind: TrafficKind::Publish,
            org_id: org_id.to_string(),
            instance_id: instance_id.to_string(),
            subject: topic.to_string(),
        };
        self.cells
            .get(&key)
            .map_or((0, 0), |cell| cell.rates(now_ms))
    }

    /// How many times a group of keys began to spill into its `__other` key.
    pub fn overflowed_total(&self) -> u64 {
        self.overflowed.load(Ordering::Relaxed)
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
        let mut dropped = 0;
        self.cells.retain(|key, cell| {
            let sample = cell.take();
            let idle = sample.is_empty();
            if !idle {
                out.push((key.clone(), sample));
            }
            let keep = !(idle && Arc::strong_count(cell) == 1);
            if !keep && counts_against_limit(key) {
                dropped += 1;
            }
            keep
        });
        self.keys.fetch_sub(dropped, Ordering::Relaxed);
        out
    }

    /// Takes what was counted under the keys `wanted` picks, leaving their
    /// counters at zero: the hot paths may hold their cells, so the keys stay.
    pub(crate) fn take_where(
        &self,
        wanted: impl Fn(&StatsKey) -> bool,
    ) -> Vec<(StatsKey, CellSample)> {
        self.cells
            .iter()
            .filter(|entry| wanted(entry.key()))
            .map(|entry| (entry.key().clone(), entry.value().take()))
            .filter(|(_, sample)| !sample.is_empty())
            .collect()
    }

    /// Forgets every key of one org: those of one instance, and the flows and
    /// their steps, which belong to no instance (they are counted under an
    /// empty one). Called when the org is purged.
    pub fn remove_org(&self, instance_id: &str, org_id: &str) {
        let mut dropped = 0;
        self.cells.retain(|key, _| {
            let gone = key.org_id == org_id
                && (key.instance_id == instance_id
                    || matches!(key.kind, TrafficKind::Flow | TrafficKind::Step));
            if gone && counts_against_limit(key) {
                dropped += 1;
            }
            !gone
        });
        self.keys.fetch_sub(dropped, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The hard limit of keys, what stays outside it, and that a drain gives the
    /// room back.
    #[test]
    fn the_key_limit_spills_into_other_and_publish_keys_stay_outside_it() {
        let recorder = TrafficRecorder::standalone();
        for i in 0..MAX_KEYS {
            recorder.cell(TrafficKind::Fetch, "inst", "org", &format!("t{i}"));
        }
        let call = |cell: Arc<StatsCell>| cell.record_call(1, 1, None, false);
        call(recorder.cell(TrafficKind::Fetch, "inst", "org", "one-too-many"));
        call(recorder.topic_cell("inst", "org", "a-topic"));
        let subjects: Vec<String> = recorder
            .drain()
            .into_iter()
            .map(|(k, _)| k.subject)
            .collect();
        assert_eq!(subjects.len(), 2, "{subjects:?}");
        assert!(subjects.iter().any(|s| s == OTHER_SUBJECT));
        assert!(subjects.iter().any(|s| s == "a-topic"));
        assert_eq!(recorder.overflowed_total(), 1);
        // The idle keys are gone, so a new one has a place again.
        call(recorder.cell(TrafficKind::Fetch, "inst", "org", "one-too-many"));
        assert_eq!(recorder.drain()[0].0.subject, "one-too-many");
    }

    /// A refused read counted under `__other` is no spill; a key refused by the
    /// limit afterwards is, although its `__other` cell is already there.
    #[test]
    fn a_refused_read_is_not_counted_as_a_spill_and_a_later_spill_is() {
        let recorder = TrafficRecorder::standalone();
        let refused = recorder.other_cell(TrafficKind::Fetch, "inst", "org");
        refused.record_call(0, 0, None, true);
        assert_eq!(recorder.overflowed_total(), 0);
        for i in 0..MAX_KEYS {
            recorder.cell(TrafficKind::Fetch, "inst", "org", &format!("t{i}"));
        }
        assert_eq!(recorder.overflowed_total(), 0);
        let spilled = recorder.cell(TrafficKind::Fetch, "inst", "org", "one-too-many");
        assert!(Arc::ptr_eq(&spilled, &refused));
        assert_eq!(recorder.overflowed_total(), 1);
        recorder.cell(TrafficKind::Fetch, "inst", "org", "two-too-many");
        assert_eq!(recorder.overflowed_total(), 1, "one spill, counted once");
    }
}
