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
    /// How the range is cut. The console of a cluster query chooses it once
    /// for every node and the shared database (`cluster::run`), so answers
    /// measured on other clocks and under other retention settings add up
    /// bucket by bucket; `None`: chosen by [`plan`] from this node's clock.
    #[serde(default)]
    pub cut: Option<Cut>,
}

/// How every part of one answer cuts the range: the rows it is read from,
/// where the buckets end and how wide a chart bucket is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cut {
    pub source: TrafficSource,
    /// Where the buckets end, exclusive: `to_ms`, or the end of the minute in
    /// progress on the console when the answer includes it.
    pub end_ms: i64,
    /// The width of a chart bucket, a whole number of rows of `source`.
    pub bucket_ms: i64,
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryBounds {
    #[serde(default)]
    pub minute_ms: Option<i64>,
    #[serde(default)]
    pub hour_ms: Option<i64>,
    /// The database the marks behind these bounds were made for
    /// (`PgTarget::identity`): the bounds hold for that database only. `None`
    /// when the file shipped nothing; empty for marks nobody recorded the
    /// database of (a file from before the marks named it).
    #[serde(default)]
    pub target: Option<String>,
}

/// How long the stored rows of each table are kept: what decides which rows a
/// range is answered from, and how much of the range they still cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub minute_hours: u32,
    pub hour_days: u32,
}

impl Retention {
    fn minute_ms(self) -> i64 {
        i64::from(self.minute_hours) * HOUR_MS
    }

    fn hour_ms(self) -> i64 {
        i64::from(self.hour_days) * 24 * HOUR_MS
    }
}

/// What a query was answered from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficSource {
    Minutes,
    Hours,
}

impl TrafficSource {
    /// The width of one stored row.
    pub fn step_ms(self) -> i64 {
        match self {
            TrafficSource::Minutes => MINUTE_MS,
            TrafficSource::Hours => HOUR_MS,
        }
    }
}

/// Why two answers do not add up: they were cut another way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("statistics answers cut another way: {0:?} of {1} ms and {2:?} of {3} ms")]
pub struct CutMismatch(pub TrafficSource, pub i64, pub TrafficSource, pub i64);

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
    /// flow and trigger or step; bridge, route and topic).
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
    /// The range starts before the oldest rows of `source` are kept: the
    /// answer covers the range from here only. `None`: all of it.
    #[serde(default)]
    pub covered_from_ms: Option<i64>,
}

impl TrafficResult {
    /// Adds the answer of another node. Both must come from the same query and
    /// the same [`Cut`]: an answer of other rows or of other buckets is
    /// refused and this one is left as it was.
    pub fn merge(&mut self, other: TrafficResult) -> Result<(), CutMismatch> {
        if other.source != self.source || other.bucket_ms != self.bucket_ms {
            return Err(CutMismatch(
                self.source,
                self.bucket_ms,
                other.source,
                other.bucket_ms,
            ));
        }
        // What one part does not cover, the whole does not either.
        self.covered_from_ms = match (self.covered_from_ms, other.covered_from_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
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
        Ok(())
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
        // A series of a flow or a step is asked by its first two parts: the
        // rows of every definition that ran under that name join it.
        let wanted = !self.series_keys.is_empty()
            && (self.series_keys.contains(&(kind, subject.to_string()))
                || super::without_binding(kind, subject)
                    .is_some_and(|bare| self.series_keys.contains(&(kind, bare.to_string()))));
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
            covered_from_ms: None,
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

/// How a query is answered: its [`Cut`] (chosen here when the query carries
/// none) and what this node's clock and retention make of it.
pub(super) struct Plan {
    pub source: TrafficSource,
    /// `from_ms` aligned down to the width of one stored row of `source`.
    pub from: i64,
    /// Where the buckets end ([`Cut::end_ms`]).
    pub to: i64,
    /// The width of a chart bucket.
    pub width: i64,
    /// Whether this node's minute in progress is part of the answer: only
    /// when it falls into the buckets of the cut.
    pub with_live: bool,
    pub current_minute: i64,
    /// Where the rows of `source` that are kept begin, when the range starts
    /// before that (`TrafficResult::covered_from_ms`).
    pub covered_from: Option<i64>,
}

/// Plans `query` on a node whose clock says `now_ms` and that keeps its rows
/// for `retention`: the cut of the query, or [`cut`] when it carries none.
pub(super) fn plan(query: &TrafficQuery, retention: Retention, now_ms: i64) -> Plan {
    let Cut {
        source,
        end_ms,
        bucket_ms,
    } = query
        .cut
        .unwrap_or_else(|| cut(query, retention, now_ms, None));
    let step = source.step_ms();
    let kept_for = match source {
        TrafficSource::Minutes => retention.minute_ms(),
        TrafficSource::Hours => retention.hour_ms(),
    };
    // The retention deletes the rows before `now - kept_for`: the first whole
    // bucket after that is the oldest one sure to be there.
    let kept_from = (now_ms - kept_for + step - 1).div_euclid(step) * step;
    let covered_from = (query.from_ms < kept_from).then_some(kept_from);
    let from = query.from_ms.div_euclid(step) * step;
    let current_minute = now_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
    Plan {
        source,
        from,
        to: end_ms,
        width: bucket_ms.max(step),
        with_live: current_minute >= from && current_minute < end_ms,
        current_minute,
        covered_from,
    }
}

/// How a node whose clock says `now_ms` and that keeps its rows for
/// `retention` cuts `query`: minute rows for a range up to
/// [`MINUTE_RANGE_MS`] whose start the minute retention still reaches, hour
/// rows for any other (`source` forces them); the buckets end with the minute
/// in progress when the range reaches it, and the chart bucket is as narrow as
/// [`series_width`] allows.
pub(super) fn cut(
    query: &TrafficQuery,
    retention: Retention,
    now_ms: i64,
    source: Option<TrafficSource>,
) -> Cut {
    let minute_limit = MINUTE_RANGE_MS.min(retention.minute_ms());
    let source = source.unwrap_or(
        if query.to_ms - query.from_ms <= minute_limit
            && query.from_ms >= now_ms - retention.minute_ms()
        {
            TrafficSource::Minutes
        } else {
            TrafficSource::Hours
        },
    );
    let step = source.step_ms();
    let from = query.from_ms.div_euclid(step) * step;
    let current_minute = now_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
    let with_live = query.to_ms >= now_ms - MINUTE_MS && current_minute >= from;
    let end_ms = if with_live {
        query.to_ms.max(current_minute + MINUTE_MS)
    } else {
        query.to_ms
    };
    Cut {
        source,
        end_ms,
        bucket_ms: series_width(from, end_ms, step, query.resolution_ms),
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

#[cfg(test)]
mod tests {
    use super::*;

    const RETENTION: Retention = Retention {
        minute_hours: 48,
        hour_days: 90,
    };

    fn question(from_ms: i64, to_ms: i64) -> TrafficQuery {
        TrafficQuery {
            org_id: "org".to_string(),
            filter: TrafficFilter::default(),
            from_ms,
            to_ms,
            resolution_ms: None,
            per_node: false,
            series_keys: Vec::new(),
            cut: None,
        }
    }

    /// A short range is answered from minutes only while the minutes of its
    /// start are still kept; older, or across the edge of the minute
    /// retention, from hours; past the hour retention the answer says from
    /// where it covers the range. A source chosen by the console wins.
    #[test]
    fn the_rows_of_a_range_depend_on_how_old_its_start_is() {
        let now = 1_000 * 24 * HOUR_MS + 17 * MINUTE_MS;
        let recent = plan(&question(now - HOUR_MS, now), RETENTION, now);
        assert_eq!(recent.source, TrafficSource::Minutes);
        assert_eq!(recent.covered_from, None);

        let week_ago = now - 7 * 24 * HOUR_MS;
        let old = plan(&question(week_ago, week_ago + HOUR_MS), RETENTION, now);
        assert_eq!(old.source, TrafficSource::Hours);
        assert_eq!(old.covered_from, None);

        let across = plan(
            &question(now - 49 * HOUR_MS, now - 47 * HOUR_MS),
            RETENTION,
            now,
        );
        assert_eq!(across.source, TrafficSource::Hours);

        let too_old = now - 100 * 24 * HOUR_MS;
        let partial = plan(&question(too_old, now), RETENTION, now);
        assert_eq!(partial.source, TrafficSource::Hours);
        let kept_from = partial.covered_from.expect("not all of it is kept");
        assert_eq!(kept_from % HOUR_MS, 0);
        assert!(kept_from >= now - 90 * 24 * HOUR_MS);
        assert!(kept_from < now - 90 * 24 * HOUR_MS + HOUR_MS);

        let mut forced = question(week_ago, week_ago + HOUR_MS);
        forced.cut = Some(cut(&forced, RETENTION, now, Some(TrafficSource::Minutes)));
        let forced = plan(&forced, RETENTION, now);
        assert_eq!(forced.source, TrafficSource::Minutes);
        assert!(forced.covered_from.is_some(), "the minutes are gone there");
    }

    /// From 06:01 to 12:00:59 the console counts the minute in progress up
    /// to 12:01: 360 minute buckets. A node asked at 12:01:01 would count its
    /// own minute in progress up to 12:02 and pick buckets of two minutes;
    /// with the cut of the console it answers on the same buckets, and its
    /// minute in progress, past the end of them, is not part of the answer.
    #[test]
    fn a_node_on_another_clock_answers_on_the_buckets_of_the_console() {
        let day = 20_000 * 24 * HOUR_MS;
        let (from, to) = (day + 6 * HOUR_MS + MINUTE_MS, day + 12 * HOUR_MS + 59_000);
        let console_now = to;
        let node_now = day + 12 * HOUR_MS + MINUTE_MS + 1_000;
        let mut asked = question(from, to);
        let chosen = cut(&asked, RETENTION, console_now, None);
        assert_eq!(
            chosen,
            Cut {
                source: TrafficSource::Minutes,
                end_ms: day + 12 * HOUR_MS + MINUTE_MS,
                bucket_ms: MINUTE_MS,
            }
        );
        let own = plan(&asked, RETENTION, node_now);
        assert_eq!(own.width, 2 * MINUTE_MS, "the node alone cuts another way");

        asked.cut = Some(chosen);
        let on_node = plan(&asked, RETENTION, node_now);
        assert_eq!(
            (on_node.source, on_node.to, on_node.width),
            (TrafficSource::Minutes, chosen.end_ms, MINUTE_MS)
        );
        assert!(!on_node.with_live, "12:01 is past the last bucket");
        let on_console = plan(&asked, RETENTION, console_now);
        assert!(on_console.with_live);
        assert_eq!(on_console.to, on_node.to);
    }

    fn answer(source: TrafficSource, bucket_ms: i64, at: i64, calls: u64) -> TrafficResult {
        let totals = Totals {
            calls,
            ..Totals::default()
        };
        TrafficResult {
            from_ms: 0,
            to_ms: 10 * MINUTE_MS,
            source,
            bucket_ms,
            nodes: vec![format!("node-{calls}")],
            rows: vec![TrafficRow {
                kind: TrafficKind::Publish,
                subject: vec!["orders".to_string()],
                node_id: None,
                totals: totals.clone(),
            }],
            series: vec![TrafficPoint {
                t_ms: at,
                kind: TrafficKind::Publish,
                subject: vec!["orders".to_string()],
                node_id: None,
                totals,
            }],
            covered_from_ms: None,
        }
    }

    /// Answers of other buckets or other rows do not add up: a merge refuses
    /// them and leaves the total as it was.
    #[test]
    fn answers_cut_another_way_are_not_merged() {
        let mut total = answer(TrafficSource::Minutes, MINUTE_MS, 2 * MINUTE_MS, 3);
        let wider = answer(TrafficSource::Minutes, 2 * MINUTE_MS, 2 * MINUTE_MS, 4);
        assert!(total.merge(wider).is_err());
        let hours = answer(TrafficSource::Hours, MINUTE_MS, 2 * MINUTE_MS, 4);
        assert!(total.merge(hours).is_err());
        assert_eq!(total.rows[0].totals.calls, 3);
        assert_eq!(total.nodes, ["node-3"]);

        let same = answer(TrafficSource::Minutes, MINUTE_MS, 3 * MINUTE_MS, 4);
        total.merge(same).unwrap();
        assert_eq!(total.rows[0].totals.calls, 7);
        let points: Vec<(i64, u64)> = total
            .series
            .iter()
            .map(|p| (p.t_ms, p.totals.calls))
            .collect();
        assert_eq!(points, [(2 * MINUTE_MS, 3), (3 * MINUTE_MS, 4)]);
    }
}
