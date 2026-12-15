// ===== File: metrics/traffic/mod.rs - calls, sizes and durations per key, mergeable across nodes =====
//
// What the TentaBus statistics screen shows: how many calls, how many bytes and
// how long, per topic, subscription, flow, flow step and bridge route. Hot paths
// record into lock-free cells (`recorder`); the histograms (`hist`) are what makes
// a percentile of several nodes and several minutes computable.

pub mod hist;
pub mod recorder;

pub use recorder::{enabled, recorder, set_enabled, StatsCell, TrafficKind};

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
        &format!("{topic}/{group}"),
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
