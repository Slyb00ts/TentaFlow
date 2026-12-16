// ===== File: metrics/traffic/query.rs - the question the statistics screen asks, and its mergeable answer =====
//
// The answer carries sums and sparse histograms, never percentiles: percentiles
// do not add up, histograms do. A console node that asked several nodes merges
// the answers with `TrafficResult::merge` and only then reads a percentile off
// the total. Everything here is serde, so it travels as CBOR.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

use super::hist::{DurHist, SizeHist};
use super::recorder::{CellSample, StatsKey, TrafficKind};

/// Most points a chart series has.
pub const MAX_POINTS: i64 = 360;
/// A range up to this long (and not past the minute retention) reads minute rows.
pub const MINUTE_RANGE_MS: i64 = 48 * 3_600_000;
pub const MINUTE_MS: i64 = 60_000;
pub const HOUR_MS: i64 = 3_600_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficFilter {
    /// Empty means every kind.
    #[serde(default)]
    pub kinds: Vec<TrafficKind>,
    /// The leading parts of a subject: `["topic"]` selects a topic's publish key
    /// and every `["topic", group]` key under it; all parts select one key.
    #[serde(default)]
    pub subject: Option<Vec<String>>,
    /// One bus instance. Keys that belong to no instance (flows and their steps,
    /// stored with an empty instance id) pass too.
    #[serde(default)]
    pub instance_id: Option<String>,
    /// Only rows measured by these nodes; empty means every node.
    #[serde(default)]
    pub nodes: Vec<String>,
}

impl TrafficFilter {
    pub(super) fn matches(
        &self,
        kind: TrafficKind,
        instance_id: &str,
        subject: &str,
        node_id: &str,
    ) -> bool {
        (self.kinds.is_empty() || self.kinds.contains(&kind))
            && (self.nodes.is_empty() || self.nodes.iter().any(|n| n == node_id))
            && self
                .instance_id
                .as_deref()
                .is_none_or(|wanted| instance_id.is_empty() || wanted == instance_id)
            && self.subject.as_ref().is_none_or(|wanted| {
                let have: Vec<&str> = subject.split(super::SUBJECT_SEP).collect();
                have.len() >= wanted.len() && have.iter().zip(wanted).all(|(a, b)| a == b)
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficQuery {
    pub org_id: String,
    #[serde(default)]
    pub filter: TrafficFilter,
    /// Inclusive, ms since the epoch.
    pub from_ms: i64,
    /// Exclusive.
    pub to_ms: i64,
    /// The narrowest chart bucket wanted; the series is widened until it has at
    /// most [`MAX_POINTS`] points. `None` means as narrow as the data allows.
    #[serde(default)]
    pub resolution_ms: Option<i64>,
    /// Keep a row per node instead of adding the nodes up.
    #[serde(default)]
    pub per_node: bool,
    /// The keys to draw a series of; empty means no series.
    #[serde(default)]
    pub series_keys: Vec<SeriesKey>,
}

/// One key of a chart series: exactly this kind and subject.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SeriesKey {
    pub kind: TrafficKind,
    pub subject: Vec<String>,
}

/// Up to which bucket (inclusive) the shared history may give one node's rows:
/// the node adds what is past it from its own file, so a row is counted once.
/// `None` means no bound (the node's file holds nothing of that table).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryBounds {
    #[serde(default)]
    pub minute_ms: Option<i64>,
    #[serde(default)]
    pub hour_ms: Option<i64>,
}

/// What a query was answered from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficSource {
    Minutes,
    Hours,
}

/// Counters and histograms of a set of calls. The histograms are the sparse
/// blobs of `hist` (version 1).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    pub calls: u64,
    pub records: u64,
    pub errors: u64,
    pub bytes: u64,
    pub size_max: u64,
    pub dur_sum_us: u64,
    pub dur_max_us: u64,
    pub size_hist: ByteBuf,
    pub dur_hist: ByteBuf,
}

impl Totals {
    pub fn size_hist(&self) -> SizeHist {
        SizeHist::decode(&self.size_hist).unwrap_or_default()
    }

    pub fn dur_hist(&self) -> DurHist {
        DurHist::decode(&self.dur_hist).unwrap_or_default()
    }

    /// Mean processing time in microseconds. The divisor is the number of timed
    /// calls (the histogram total), not `calls`: a long-poll pull read has no
    /// duration and would drag the mean down.
    pub fn avg_dur_us(&self) -> Option<f64> {
        let timed = self.dur_hist().total();
        (timed > 0).then(|| self.dur_sum_us as f64 / timed as f64)
    }

    /// Mean record size in bytes.
    pub fn avg_size_bytes(&self) -> Option<f64> {
        let sized = self.size_hist().total();
        (sized > 0).then(|| self.bytes as f64 / sized as f64)
    }

    pub fn dur_percentile_us(&self, q: f64) -> u64 {
        self.dur_hist().percentile(q)
    }

    pub fn size_percentile_bytes(&self, q: f64) -> u64 {
        self.size_hist().percentile(q)
    }

    pub fn merge(&mut self, other: &Totals) {
        let mut acc = Acc::from_totals(self);
        acc.add_totals(other);
        *self = acc.finish();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficRow {
    pub kind: TrafficKind,
    /// The parts of the subject, as the call site built them (topic and group;
    /// flow and trigger or step; bridge and route).
    pub subject: Vec<String>,
    /// `None` when the query did not ask for a row per node.
    pub node_id: Option<String>,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficPoint {
    /// Start of the bucket, ms since the epoch.
    pub t_ms: i64,
    pub kind: TrafficKind,
    pub subject: Vec<String>,
    /// `None` when the query did not ask for a row per node.
    pub node_id: Option<String>,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficResult {
    pub from_ms: i64,
    pub to_ms: i64,
    pub source: TrafficSource,
    /// Width of a series bucket.
    pub bucket_ms: i64,
    /// The nodes that contributed; a console adds the peers it heard from.
    pub nodes: Vec<String>,
    pub rows: Vec<TrafficRow>,
    pub series: Vec<TrafficPoint>,
}

impl TrafficResult {
    /// Adds the answer of another node. Both must come from the same query. The
    /// series stays on this answer's bucket width: when the widths differ the
    /// other series is folded into this one's buckets (which only works when its
    /// buckets are not wider, so a console asks every node for the same
    /// `resolution_ms`).
    pub fn merge(&mut self, other: TrafficResult) {
        for node in other.nodes {
            if !self.nodes.contains(&node) {
                self.nodes.push(node);
            }
        }
        let mut rows: BTreeMap<(TrafficKind, Vec<String>, Option<String>), Acc> = BTreeMap::new();
        for row in self.rows.drain(..).chain(other.rows) {
            rows.entry((row.kind, row.subject, row.node_id))
                .or_default()
                .add_totals(&row.totals);
        }
        self.rows = rows
            .into_iter()
            .map(|((kind, subject, node_id), acc)| TrafficRow {
                kind,
                subject,
                node_id,
                totals: acc.finish(),
            })
            .collect();
        let width = self.bucket_ms.max(1);
        let mut series: BTreeMap<(i64, TrafficKind, Vec<String>, Option<String>), Acc> =
            BTreeMap::new();
        for point in self.series.drain(..).chain(other.series) {
            let t_ms = point.t_ms.div_euclid(width) * width;
            series
                .entry((t_ms, point.kind, point.subject, point.node_id))
                .or_default()
                .add_totals(&point.totals);
        }
        self.series = series
            .into_iter()
            .map(|((t_ms, kind, subject, node_id), acc)| TrafficPoint {
                t_ms,
                kind,
                subject,
                node_id,
                totals: acc.finish(),
            })
            .collect();
    }
}

/// Counters and decoded histograms while rows are being added up.
#[derive(Default)]
pub(super) struct Acc {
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

impl Acc {
    pub fn from_sample(sample: &CellSample) -> Self {
        let mut acc = Acc::default();
        acc.add_sample(sample);
        acc
    }

    fn from_totals(totals: &Totals) -> Self {
        let mut acc = Acc::default();
        acc.add_totals(totals);
        acc
    }

    pub fn add_sample(&mut self, sample: &CellSample) {
        self.calls += sample.calls;
        self.records += sample.records;
        self.errors += sample.errors;
        self.bytes += sample.bytes;
        self.size_max = self.size_max.max(sample.size_max);
        self.dur_sum_us += sample.dur_sum_us;
        self.dur_max_us = self.dur_max_us.max(sample.dur_max_us);
        self.size_hist.merge(&sample.size_hist);
        self.dur_hist.merge(&sample.dur_hist);
    }

    pub fn add_totals(&mut self, totals: &Totals) {
        self.calls += totals.calls;
        self.records += totals.records;
        self.errors += totals.errors;
        self.bytes += totals.bytes;
        self.size_max = self.size_max.max(totals.size_max);
        self.dur_sum_us += totals.dur_sum_us;
        self.dur_max_us = self.dur_max_us.max(totals.dur_max_us);
        // A damaged blob adds nothing; the counters above still count.
        let _ = self.size_hist.merge_blob(&totals.size_hist);
        let _ = self.dur_hist.merge_blob(&totals.dur_hist);
    }

    pub fn finish(self) -> Totals {
        Totals {
            calls: self.calls,
            records: self.records,
            errors: self.errors,
            bytes: self.bytes,
            size_max: self.size_max,
            dur_sum_us: self.dur_sum_us,
            dur_max_us: self.dur_max_us,
            size_hist: ByteBuf::from(self.size_hist.encode()),
            dur_hist: ByteBuf::from(self.dur_hist.encode()),
        }
    }
}

/// Everything a query adds up, before it becomes a [`TrafficResult`].
pub(super) struct Collector {
    per_node: bool,
    width: i64,
    /// The keys that get a series, with the subject joined as the rows hold it.
    series_keys: BTreeSet<(TrafficKind, String)>,
    rows: BTreeMap<(TrafficKind, String, Option<String>), Acc>,
    series: BTreeMap<(i64, TrafficKind, String, Option<String>), Acc>,
}

impl Collector {
    pub fn new(query: &TrafficQuery, width: i64) -> Self {
        Self {
            per_node: query.per_node,
            width,
            series_keys: query
                .series_keys
                .iter()
                .map(|key| (key.kind, super::join_subject(&key.subject)))
                .collect(),
            rows: BTreeMap::new(),
            series: BTreeMap::new(),
        }
    }

    /// The accumulators a row of `key` at `bucket_ms` adds into: the row, and
    /// the point of its series when the query asked for one.
    pub fn slots(
        &mut self,
        kind: TrafficKind,
        subject: &str,
        node_id: &str,
        bucket_ms: i64,
    ) -> (&mut Acc, Option<&mut Acc>) {
        let node = self.per_node.then(|| node_id.to_string());
        let wanted =
            !self.series_keys.is_empty() && self.series_keys.contains(&(kind, subject.to_string()));
        let point = wanted.then(|| {
            let at = bucket_ms.div_euclid(self.width) * self.width;
            self.series
                .entry((at, kind, subject.to_string(), node.clone()))
                .or_default()
        });
        let row = self
            .rows
            .entry((kind, subject.to_string(), node))
            .or_default();
        (row, point)
    }

    pub fn finish(
        self,
        from_ms: i64,
        to_ms: i64,
        source: TrafficSource,
        node_id: &str,
    ) -> TrafficResult {
        TrafficResult {
            from_ms,
            to_ms,
            source,
            bucket_ms: self.width,
            nodes: vec![node_id.to_string()],
            rows: self
                .rows
                .into_iter()
                .map(|((kind, subject, node_id), acc)| TrafficRow {
                    kind,
                    subject: super::split_subject(&subject),
                    node_id,
                    totals: acc.finish(),
                })
                .collect(),
            series: self
                .series
                .into_iter()
                .map(|((t_ms, kind, subject, node_id), acc)| TrafficPoint {
                    t_ms,
                    kind,
                    subject: super::split_subject(&subject),
                    node_id,
                    totals: acc.finish(),
                })
                .collect(),
        }
    }
}

/// How a query is answered, worked out from the query alone, so every node and
/// the shared database cut a range into the same buckets.
pub(super) struct Plan {
    pub source: TrafficSource,
    /// `from_ms` aligned down to the width of one stored row of `source`.
    pub from: i64,
    /// Where the buckets end: `to_ms`, or the end of the current minute when the
    /// answer includes the minute still being counted.
    pub to: i64,
    /// The width of a chart bucket.
    pub width: i64,
    pub with_live: bool,
    pub current_minute: i64,
}

/// Minute rows answer a range up to [`MINUTE_RANGE_MS`] that is also within the
/// minute retention, hour rows a longer one.
pub(super) fn plan(query: &TrafficQuery, minute_retention_hours: u32, now_ms: i64) -> Plan {
    let minute_limit = MINUTE_RANGE_MS.min(i64::from(minute_retention_hours) * HOUR_MS);
    let (source, step) = if query.to_ms - query.from_ms <= minute_limit {
        (TrafficSource::Minutes, MINUTE_MS)
    } else {
        (TrafficSource::Hours, HOUR_MS)
    };
    let from = query.from_ms.div_euclid(step) * step;
    let current_minute = now_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
    let with_live = query.to_ms >= now_ms - MINUTE_MS && current_minute >= from;
    let to = if with_live {
        query.to_ms.max(current_minute + MINUTE_MS)
    } else {
        query.to_ms
    };
    Plan {
        source,
        from,
        to,
        width: series_width(from, to, step, query.resolution_ms),
        with_live,
        current_minute,
    }
}

/// The chart bucket for a range: at least `wanted` and one `step`, a whole
/// number of steps, and wide enough that the range fits in [`MAX_POINTS`]
/// buckets.
pub(super) fn series_width(from_ms: i64, to_ms: i64, step: i64, wanted: Option<i64>) -> i64 {
    let mut width = wanted.unwrap_or(step).max(step);
    width = (width + step - 1) / step * step;
    let span = (to_ms - from_ms).max(1);
    let needed = (span + MAX_POINTS - 1) / MAX_POINTS;
    width = width.max((needed + step - 1) / step * step);
    // Buckets are aligned to the width, so a range may straddle one more.
    while (to_ms - 1).div_euclid(width) - from_ms.div_euclid(width) + 1 > MAX_POINTS {
        width += step;
    }
    width
}

pub(super) fn matches_key(filter: &TrafficFilter, key: &StatsKey, node_id: &str) -> bool {
    filter.matches(key.kind, &key.instance_id, &key.subject, node_id)
}
