// ===== File: metrics/traffic/hist.rs - mergeable histograms for traffic statistics =====
//
// Both scales are fixed, so two histograms of any nodes and any minutes merge by
// adding bucket counts: the result does not depend on how the samples were
// split, which is what makes a p95 over seven days and three nodes correct.
//
// Duration: microseconds, log-linear. Values 0..=7 have a bucket of their own;
// from 8 up every octave is cut into 8 sub-buckets, so a bucket is at most 12.5%
// of its lower bound wide and the midpoint of the bucket holding a quantile is
// off by at most 6.25%. 240 buckets cover [0, 2^32) us (about 71 minutes), one
// more takes everything above.
//
// Size: 33 power-of-two buckets, 0, 1, 2-3, ... up to >= 2^31.
//
// Stored form (version 1): for every non-empty bucket in ascending order, the
// bucket index and its count, each as an LEB128 varint.

use std::marker::PhantomData;

/// Version of the blob layout `Histogram::encode` writes; stored next to it.
pub const HIST_VERSION: u8 = 1;

pub const DUR_BUCKETS: usize = 241;
pub const SIZE_BUCKETS: usize = 33;

/// How values map to buckets and back.
pub trait Scale {
    const BUCKETS: usize;
    fn bucket(value: u64) -> usize;
    /// The value that stands for the whole bucket in a percentile.
    fn representative(index: usize) -> u64;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationUs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeBytes;

/// Bucket of a duration in microseconds.
pub fn dur_bucket(us: u64) -> usize {
    if us < 8 {
        return us as usize;
    }
    let exp = 63 - us.leading_zeros() as usize;
    if exp >= 32 {
        return DUR_BUCKETS - 1;
    }
    8 * (exp - 2) + ((us >> (exp - 3)) & 7) as usize
}

/// Bucket of a payload size in bytes.
pub fn size_bucket(bytes: u64) -> usize {
    ((64 - bytes.leading_zeros()) as usize).min(SIZE_BUCKETS - 1)
}

impl Scale for DurationUs {
    const BUCKETS: usize = DUR_BUCKETS;

    fn bucket(value: u64) -> usize {
        dur_bucket(value)
    }

    fn representative(index: usize) -> u64 {
        if index < 8 {
            return index as u64;
        }
        if index >= DUR_BUCKETS - 1 {
            return 1 << 32;
        }
        let exp = index / 8 + 2;
        let lower = (8 + (index % 8) as u64) << (exp - 3);
        lower + (1u64 << (exp - 3)) / 2
    }
}

impl Scale for SizeBytes {
    const BUCKETS: usize = SIZE_BUCKETS;

    fn bucket(value: u64) -> usize {
        size_bucket(value)
    }

    fn representative(index: usize) -> u64 {
        match index {
            0 => 0,
            1 => 1,
            // Bucket i holds [2^(i-1), 2^i): the middle of it.
            i => (1u64 << (i - 1)) + (1u64 << (i - 1)) / 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram<S: Scale> {
    counts: Vec<u64>,
    scale: PhantomData<S>,
}

pub type DurHist = Histogram<DurationUs>;
pub type SizeHist = Histogram<SizeBytes>;

/// Why a stored histogram could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BlobError {
    #[error("histogram blob ends inside a varint")]
    Truncated,
    #[error("histogram blob has a varint longer than 64 bits")]
    Overlong,
    #[error("histogram blob names bucket {0}, past the end of the scale")]
    BucketOutOfRange(u64),
}

impl<S: Scale> Default for Histogram<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: Scale> Histogram<S> {
    pub fn new() -> Self {
        Self {
            counts: vec![0; S::BUCKETS],
            scale: PhantomData,
        }
    }

    pub fn add(&mut self, value: u64) {
        let slot = &mut self.counts[S::bucket(value)];
        *slot = slot.saturating_add(1);
    }

    pub(super) fn add_count(&mut self, bucket: usize, count: u64) {
        let slot = &mut self.counts[bucket];
        *slot = slot.saturating_add(count);
    }

    pub fn count_in(&self, bucket: usize) -> u64 {
        self.counts[bucket]
    }

    pub fn total(&self) -> u64 {
        self.counts.iter().fold(0, |sum, n| sum.saturating_add(*n))
    }

    pub fn merge(&mut self, other: &Self) {
        for (mine, theirs) in self.counts.iter_mut().zip(&other.counts) {
            *mine = mine.saturating_add(*theirs);
        }
    }

    /// The value standing for quantile `q` (0.0..=1.0); `0` when empty. It is
    /// the representative of the bucket the quantile falls into, so it is only
    /// as exact as the scale.
    pub fn percentile(&self, q: f64) -> u64 {
        let total = self.total();
        if total == 0 {
            return 0;
        }
        let rank = ((q.clamp(0.0, 1.0) * total as f64).ceil() as u64).max(1);
        let mut seen = 0u64;
        for (index, count) in self.counts.iter().enumerate() {
            seen = seen.saturating_add(*count);
            if seen >= rank {
                return S::representative(index);
            }
        }
        S::representative(S::BUCKETS - 1)
    }

    /// The stored form, version [`HIST_VERSION`]. Empty histogram, empty blob.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (index, count) in self.counts.iter().enumerate() {
            if *count > 0 {
                put_varint(&mut out, index as u64);
                put_varint(&mut out, *count);
            }
        }
        out
    }

    pub fn decode(blob: &[u8]) -> Result<Self, BlobError> {
        let mut hist = Self::new();
        hist.merge_blob(blob)?;
        Ok(hist)
    }

    /// Adds a stored histogram to this one. Nothing is added when the blob is
    /// damaged.
    pub fn merge_blob(&mut self, blob: &[u8]) -> Result<(), BlobError> {
        let mut pairs = Vec::new();
        let mut rest = blob;
        while !rest.is_empty() {
            let index = take_varint(&mut rest)?;
            let count = take_varint(&mut rest)?;
            if index >= S::BUCKETS as u64 {
                return Err(BlobError::BucketOutOfRange(index));
            }
            pairs.push((index as usize, count));
        }
        // A damaged blob may name a bucket twice or carry huge counts: sums
        // saturate, so reading one can neither panic nor wrap.
        for (index, count) in pairs {
            self.add_count(index, count);
        }
        Ok(())
    }
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn take_varint(rest: &mut &[u8]) -> Result<u64, BlobError> {
    let mut value = 0u64;
    for position in 0..10 {
        let Some((&byte, tail)) = rest.split_first() else {
            return Err(BlobError::Truncated);
        };
        *rest = tail;
        let bits = u64::from(byte & 0x7f);
        if position == 9 && bits > 1 {
            return Err(BlobError::Overlong);
        }
        value |= bits << (7 * position);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(BlobError::Overlong)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic spread over six orders of magnitude, so every octave of the
    /// scale holds samples.
    fn samples() -> Vec<u64> {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        (0..20_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let octave = state % 20;
                (1u64 << octave) + (state >> 8) % (1u64 << octave)
            })
            .collect()
    }

    #[test]
    fn merging_split_histograms_equals_one_and_percentiles_stay_within_the_bucket_error() {
        let all = samples();
        let mut whole = DurHist::new();
        let (mut left, mut right) = (DurHist::new(), DurHist::new());
        for (i, v) in all.iter().enumerate() {
            whole.add(*v);
            if i % 3 == 0 {
                left.add(*v);
            } else {
                right.add(*v);
            }
        }
        // Through the stored form, as two nodes' rows are merged.
        let mut merged = DurHist::decode(&left.encode()).unwrap();
        merged.merge_blob(&right.encode()).unwrap();
        assert_eq!(merged, whole);

        let mut sorted = all.clone();
        sorted.sort_unstable();
        for q in [0.5, 0.95, 0.99] {
            let exact = sorted[((q * sorted.len() as f64).ceil() as usize).max(1) - 1] as f64;
            let estimate = merged.percentile(q) as f64;
            assert!(
                (estimate - exact).abs() / exact <= 0.0625,
                "p{}: estimate {estimate} vs exact {exact}",
                q * 100.0
            );
        }
    }

    /// The stored form is a durable format: these bytes must never change.
    #[test]
    fn blob_v1_golden() {
        let mut hist = DurHist::new();
        for (value, times) in [(0u64, 1), (7, 2), (8, 3), (1_000, 300), (u64::MAX, 1)] {
            for _ in 0..times {
                hist.add(value);
            }
        }
        // Buckets 0, 7, 8, 63 (1000 us: octave 9, sub-bucket 7) and 240 (overflow).
        assert_eq!(
            hist.encode(),
            vec![0x00, 0x01, 0x07, 0x02, 0x08, 0x03, 0x3f, 0xac, 0x02, 0xf0, 0x01, 0x01]
        );
        assert_eq!(dur_bucket(1_000), 63);
        assert_eq!(dur_bucket((1 << 32) - 1), 239);

        let mut sizes = SizeHist::new();
        for value in [0u64, 1, 3, 1 << 20, u64::MAX] {
            sizes.add(value);
        }
        assert_eq!(
            sizes.encode(),
            vec![0x00, 0x01, 0x01, 0x01, 0x02, 0x01, 0x15, 0x01, 0x20, 0x01]
        );
    }

    /// A blob read from a file or a peer may be damaged: it must be refused or
    /// saturate, never panic (debug) or wrap (release).
    #[test]
    fn damaged_blob_neither_panics_nor_wraps() {
        let mut max = Vec::new();
        put_varint(&mut max, 5);
        put_varint(&mut max, u64::MAX);
        let mut doubled = max.clone();
        doubled.extend_from_slice(&max);
        let hist = DurHist::decode(&doubled).unwrap();
        assert_eq!(hist.count_in(5), u64::MAX);
        assert_eq!(hist.total(), u64::MAX);

        let mut kept = DurHist::new();
        kept.add(5);
        assert_eq!(
            kept.merge_blob(&[0x05, 0x80]),
            Err(BlobError::Truncated),
            "a blob that ends inside a varint is refused"
        );
        assert_eq!(kept.total(), 1, "and adds nothing");
    }
}
