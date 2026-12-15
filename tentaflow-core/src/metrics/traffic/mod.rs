// ===== File: metrics/traffic/mod.rs - calls, sizes and durations per key, mergeable across nodes =====
//
// What the TentaBus statistics screen shows: how many calls, how many bytes and
// how long, per topic, subscription, flow, flow step and bridge route. Hot paths
// record into lock-free cells (`recorder`); the histograms (`hist`) are what makes
// a percentile of several nodes and several minutes computable. `service` dumps
// the counters once a minute into the node's own file (`store`), `query` answers
// from it, and `settings` says where the history goes and how long it is kept.

pub mod hist;
pub mod query;
pub mod recorder;
pub mod service;
pub mod settings;
pub mod store;

pub use query::{
    Totals, TrafficFilter, TrafficPoint, TrafficQuery, TrafficResult, TrafficRow, TrafficSource,
};
pub use recorder::{enabled, recorder, set_enabled, StatsCell, TrafficKind};
pub use settings::{StatsStorage, TrafficSettings};
pub use store::StatsStore;

/// Separates the parts of a statistics subject (`topic`, `group`; `flow_id`,
/// `node_id`; `bridge_id`, `route_id`). A unit separator cannot occur in an id,
/// unlike `/`, so a subject always splits back into the parts it was built from.
pub const SUBJECT_SEP: char = '\u{1f}';

/// Builds a subject from its parts. A separator inside a part is replaced, so
/// the result cannot be misread.
pub fn subject(parts: &[&str]) -> String {
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            out.push(SUBJECT_SEP);
        }
        out.extend(part.chars().map(|c| if c == SUBJECT_SEP { '?' } else { c }));
    }
    out
}

/// The parts of a subject built by [`subject`].
pub fn split_subject(subject: &str) -> Vec<String> {
    subject.split(SUBJECT_SEP).map(str::to_string).collect()
}

/// Microseconds since `since`, saturating.
#[inline]
pub fn elapsed_us(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Records one pull read (REST, addon) of `topic` by `group`. `payload_sizes`
/// are the records it returned, `None` when it failed. A read that was willing
/// to wait for data (`long_poll`) carries no duration: its time is mostly the
/// wait, which says nothing about the work.
pub fn record_pull(
    instance_id: &str,
    org_id: &str,
    topic: &str,
    group: &str,
    started: std::time::Instant,
    long_poll: bool,
    payload_sizes: Option<impl Iterator<Item = u64>>,
) {
    if !enabled() {
        return;
    }
    let cell = recorder().cell(
        TrafficKind::Fetch,
        instance_id,
        org_id,
        &subject(&[topic, group]),
    );
    let dur_us = (!long_poll).then(|| elapsed_us(started));
    match payload_sizes {
        Some(sizes) => {
            let (mut records, mut bytes) = (0u64, 0u64);
            for size in sizes {
                cell.record_size(size);
                records += 1;
                bytes += size;
            }
            cell.record_call(records, bytes, dur_us, false);
        }
        None => cell.record_call(0, 0, dur_us, true),
    }
}
