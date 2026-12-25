// =============================================================================
// File: tentaflow-view/src/data/spread.rs
// Purpose: How numbers and days are counted for a filter. A source in memory and
//          one over a database count the same way, so the picture in the head of a
//          column does not depend on where the rows are.
// =============================================================================

use super::{Facets, FieldKind};
use crate::locale::sort_key;
use crate::node::Str;

const BUCKETS: usize = 24;
/// More different numbers than this are not a list to choose from.
pub const LISTED: usize = 1000;
/// The same for texts, which a person looks for by typing.
pub const LISTED_TEXTS: usize = 20_000;
/// Days are grouped in months and years, so there may be more of them.
pub const LISTED_DAYS: usize = 20_000;
pub const DAY: f64 = 86_400_000.0;

/// Buckets between the least and the most value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Buckets {
    /// Where the first one begins.
    pub edge: f64,
    pub step: f64,
    pub many: usize,
}

impl Buckets {
    /// Buckets of whole numbers hold the same count of them, or the picture would
    /// have gaps the data does not have.
    pub fn new(kind: &FieldKind, from: f64, to: f64) -> Buckets {
        let unit = match kind {
            FieldKind::Number { decimals, .. } => 10f64.powi(-i32::from(*decimals)),
            _ => 0.0,
        };
        let values = if unit > 0.0 { ((to - from) / unit).round() + 1.0 } else { f64::INFINITY };
        let (step, many) = if to == from {
            (0.0, 1)
        } else if values < 20.0 * BUCKETS as f64 {
            let each = (values / BUCKETS as f64).ceil();
            (each * unit, (values / each).ceil() as usize)
        } else {
            ((to - from) / BUCKETS as f64, BUCKETS)
        };
        // Half a unit keeps 0.3 out of the bucket of 0.2999.
        Buckets { edge: if values.is_finite() { from - unit * 0.5 } else { from }, step, many }
    }

    pub fn of(&self, number: f64) -> usize {
        let bucket = if self.step > 0.0 { ((number - self.edge) / self.step) as usize } else { 0 };
        bucket.min(self.many - 1)
    }
}

/// Nothing to count but the rows without a value.
pub fn none(missing: usize) -> Facets {
    Facets::Spread { from: 0.0, to: 0.0, step: 0.0, buckets: Vec::new(), missing, values: Vec::new() }
}

/// The day a moment belongs to, by the clock of the person.
pub fn day_of(ms: f64, clock: impl Fn(i64) -> i32) -> i64 {
    (ms + f64::from(clock(ms as i64)) * 60_000.0).div_euclid(DAY) as i64
}

/// The first and the last moment of a day. The day the clock is moved has another
/// length than the others.
pub fn day_range(day: i64, clock: impl Fn(i64) -> i32) -> (f64, f64) {
    let start = |day: i64| {
        let ms = day as f64 * DAY;
        ms - f64::from(clock(ms as i64)) * 60_000.0
    };
    (start(day), start(day + 1) - 1.0)
}

/// Puts the most frequent first; `true` when some had to be left out.
pub fn most_first(counts: &mut Vec<(Str, usize)>) -> bool {
    counts.sort_by_cached_key(|(word, count)| (std::cmp::Reverse(*count), sort_key(word)));
    let more = counts.len() > LISTED_TEXTS;
    counts.truncate(if more { 200 } else { LISTED_TEXTS });
    more
}
