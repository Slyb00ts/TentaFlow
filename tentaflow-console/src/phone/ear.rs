// =============================================================================
// File: tentaflow-console/src/phone/ear.rs
// Purpose: Finds in what a microphone hears where a person begins and stops to
//          speak, and keeps what was said, the way a model takes it.
// =============================================================================

use std::collections::VecDeque;

/// Samples in a second a model that recognizes speech is given.
const RATE: f64 = 16_000.0;
/// A quiet room with the microphone of a laptop is under this.
pub const LOUD: f64 = 0.012;
/// Shorter ones are a click or a rustle.
const BEGINS_MS: f64 = 200.0;
/// People stop between words too; longer than this they are done.
const ENDS_MS: f64 = 800.0;
/// The end of one sentence does not begin another.
const RESTS_MS: f64 = 200.0;
/// What was heard before it was known that somebody speaks: the first word.
const BEFORE_MS: f64 = 500.0;
/// One question to the server has to hold all of it (2 MiB).
const LONGEST_MS: f64 = 60_000.0;

/// Something changed in what is heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Begins,
    /// All of it is there to be taken.
    Ends,
    /// It was too short to be anything.
    Nothing,
}

pub struct Ear {
    /// Samples in a second of what is kept, and how much of one a sample that
    /// comes is.
    rate: f64,
    step: f64,
    /// The sample that is being put together: its sum, of how many, and how much
    /// of it there is.
    sum: f32,
    many: f32,
    part: f64,
    kept: VecDeque<i16>,
    speaks: bool,
    /// A key is held for as long as somebody speaks.
    held: bool,
    /// How long it is loud, or quiet, already, and how long they speak.
    loud_ms: f64,
    quiet_ms: f64,
    lasts_ms: f64,
}

impl Ear {
    /// For a microphone with so many samples in a second.
    pub fn new(rate: f64) -> Ear {
        let own = rate.min(RATE);
        Ear { rate: own, step: own / rate, sum: 0.0, many: 0.0, part: 0.0, kept: VecDeque::new(), speaks: false, held: false, loud_ms: 0.0, quiet_ms: RESTS_MS, lasts_ms: 0.0 }
    }

    pub fn speaks(&self) -> bool {
        self.speaks
    }

    pub fn rate(&self) -> u32 {
        self.rate as u32
    }

    /// Forgets what was heard, and who spoke.
    pub fn rests(&mut self) {
        self.kept.clear();
        (self.speaks, self.held) = (false, false);
        (self.loud_ms, self.quiet_ms) = (0.0, RESTS_MS);
    }

    fn many(&self, ms: f64) -> usize {
        (ms * self.rate / 1000.0) as usize
    }

    /// Keeps a piece of sound. While nobody speaks only the last of it stays.
    pub fn takes(&mut self, piece: &[f32]) {
        for sample in piece {
            self.sum += sample;
            self.many += 1.0;
            self.part += self.step;
            if self.part >= 1.0 {
                self.part -= 1.0;
                self.kept.push_back((self.sum / self.many * 32767.0) as i16);
                (self.sum, self.many) = (0.0, 0.0);
            }
        }
        if !self.speaks {
            let over = self.kept.len().saturating_sub(self.many(BEFORE_MS));
            self.kept.drain(..over);
        }
    }

    /// The piece was so loud, and so long.
    pub fn hears(&mut self, level: f64, ms: f64) -> Option<Edge> {
        let is_loud = self.held || level >= LOUD;
        if !self.speaks {
            if !is_loud {
                (self.loud_ms, self.quiet_ms) = (0.0, self.quiet_ms + ms);
                return None;
            }
            self.loud_ms += ms;
            if self.loud_ms < BEGINS_MS {
                return None;
            }
            self.loud_ms = 0.0;
            return (self.quiet_ms >= RESTS_MS).then(|| self.begins());
        }
        self.lasts_ms += ms;
        self.quiet_ms = if is_loud { 0.0 } else { self.quiet_ms + ms };
        (self.quiet_ms >= ENDS_MS || self.lasts_ms >= LONGEST_MS).then(|| self.ends())
    }

    pub fn begins(&mut self) -> Edge {
        self.speaks = true;
        (self.loud_ms, self.quiet_ms, self.lasts_ms) = (0.0, 0.0, 0.0);
        Edge::Begins
    }

    /// Somebody holds the key, or let it go.
    pub fn holds(&mut self, on: bool) -> Option<Edge> {
        let was = std::mem::replace(&mut self.held, on);
        match (was, on) {
            (false, true) => (!self.speaks).then(|| self.begins()),
            (true, false) => self.speaks.then(|| if self.lasts_ms < BEGINS_MS { self.nothing() } else { self.ends() }),
            _ => None,
        }
    }

    fn nothing(&mut self) -> Edge {
        self.rests();
        Edge::Nothing
    }

    fn ends(&mut self) -> Edge {
        (self.speaks, self.held, self.quiet_ms) = (false, false, 0.0);
        Edge::Ends
    }

    /// What was said, as a file: `audio/wav`.
    pub fn gives(&mut self) -> Vec<u8> {
        let rate = self.rate();
        let size = self.kept.len() as u32 * 2;
        let mut file = Vec::with_capacity(44 + size as usize);
        let mut number = |own: u32| file.extend(own.to_le_bytes());
        number(u32::from_le_bytes(*b"RIFF"));
        number(36 + size);
        number(u32::from_le_bytes(*b"WAVE"));
        number(u32::from_le_bytes(*b"fmt "));
        number(16);
        // Whole numbers of 16 bits, one voice.
        number(1 | 1 << 16);
        number(rate);
        number(rate * 2);
        number(2 | 16 << 16);
        number(u32::from_le_bytes(*b"data"));
        number(size);
        for sample in self.kept.drain(..) {
            file.extend(sample.to_le_bytes());
        }
        file
    }
}
