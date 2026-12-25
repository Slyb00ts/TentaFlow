// =============================================================================
// File: tentaflow-console/src/chat/pace.rs
// Purpose: How fast the answers of one conversation come, measured from what
//          comes in that conversation and from nothing else: what other people
//          ask must never move these numbers.
// =============================================================================

use super::kept::Perf;

/// Over a shorter time a number says nothing: two pieces in one moment would be
/// thousands of tokens a second.
const LEAST_MS: f64 = 400.0;
/// The bar tells of the near past; an old fast answer does not hold the average
/// for ever.
const MOST: usize = 40;

/// Measures one answer.
#[derive(Clone, Debug)]
pub struct Meter {
    since: f64,
    first: Option<f64>,
    last: f64,
    tokens: f64,
    /// Where the piece of time measured now began, and how many there were then.
    from: (f64, f64),
    pub sampled: bool,
}

impl Meter {
    pub fn new(now: f64) -> Meter {
        Meter { since: now, first: None, last: now, tokens: 0.0, from: (now, 0.0), sampled: false }
    }

    /// The time begins again: what had to be sent first says nothing about the
    /// answer.
    pub fn restart(&mut self, now: f64) {
        self.since = now;
    }

    /// The time to the first word.
    pub fn first_ms(&self) -> Option<f64> {
        self.first.map(|first| (first - self.since).max(0.0).round())
    }

    /// A piece came. `true` with the first one.
    pub fn comes(&mut self, now: f64) -> bool {
        let is_first = self.first.is_none();
        if is_first {
            (self.first, self.from) = (Some(now), (now, 0.0));
        }
        self.last = now;
        self.tokens += 1.0;
        is_first
    }

    /// Tokens in a second since it was looked at last.
    pub fn sample(&mut self, now: f64) -> Option<f64> {
        self.first?;
        let took = now - self.from.0;
        if took < LEAST_MS {
            return None;
        }
        let rate = (self.tokens - self.from.1) * 1000.0 / took;
        (self.from, self.sampled) = ((now, self.tokens), true);
        Some(rate)
    }

    /// The speed of all of it. One piece alone took no time.
    pub fn overall(&self) -> Option<f64> {
        let took = self.last - self.first?;
        (self.tokens >= 2.0 && took >= LEAST_MS).then(|| (self.tokens - 1.0) * 1000.0 / took)
    }
}

/// How the answers of a conversation came lately.
#[derive(Clone, Debug, Default)]
pub struct Pace {
    pub values: Vec<f64>,
    pub first_ms: Option<f64>,
}

pub struct Stats {
    pub now: f64,
    pub average: f64,
    pub least: f64,
    pub most: f64,
}

impl Pace {
    /// From the answers that were given before.
    pub fn of<'a>(answers: impl Iterator<Item = &'a Perf>) -> Pace {
        let mut pace = Pace::default();
        for perf in answers {
            pace.push(perf.decode_tps);
            pace.first(perf.ttft_ms);
        }
        pace
    }

    pub fn push(&mut self, rate: f64) -> bool {
        let says = rate.is_finite() && rate > 0.0;
        if says {
            self.values.push(rate);
            if self.values.len() > MOST {
                self.values.remove(0);
            }
        }
        says
    }

    /// Takes back what an answer gave that was cut off.
    pub fn forget(&mut self, last: usize) {
        self.values.truncate(self.values.len().saturating_sub(last));
    }

    pub fn first(&mut self, ms: f64) {
        if ms.is_finite() && ms > 0.0 {
            self.first_ms = Some(ms.round());
        }
    }

    pub fn stats(&self) -> Option<Stats> {
        let now = *self.values.last()?;
        Some(Stats {
            now,
            average: self.values.iter().sum::<f64>() / self.values.len() as f64,
            least: self.values.iter().copied().fold(now, f64::min),
            most: self.values.iter().copied().fold(now, f64::max),
        })
    }
}
