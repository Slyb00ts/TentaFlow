// =============================================================================
// File: tentaflow-console/src/phone/mouth.rs
// Purpose: Speaks an answer while it comes: puts its pieces one after another
//          without a break, and knows which words are heard now and what the lips
//          do meanwhile.
// =============================================================================

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::rc::Rc;

use tentaflow_view::face::Sound;

use crate::place::Audio;

/// Seconds of sound that wait before the first of them is heard, and when what
/// was there ran out: the line may stall for a moment.
const FIRST: f64 = 0.64;
/// So much goes to the loudspeaker at once, or less when it has less than this.
const BLOCK: f64 = 0.48;
const LOW: f64 = 0.2;
/// The loudspeaker needs a moment to begin.
const SOON: f64 = 0.08;
/// Letters spoken in a second, until it is known how long a piece lasts.
const LETTERS: f64 = 17.0;
/// Samples the lips are read from; a power of two.
const WAVE: usize = 1024;

/// A piece of an answer that is spoken.
#[derive(Clone, Debug, Default)]
pub struct Voice {
    pub samples: Vec<f32>,
    pub rate: u32,
    /// The words of the answer that begin with it; the pieces after it go on with
    /// the same ones.
    pub says: Option<Rc<str>>,
}

impl Voice {
    /// Whole numbers of 16 bits, one after another. `None` when they are not that.
    pub fn read(bytes: &[u8], rate: u32, says: Option<Rc<str>>) -> Option<Voice> {
        let (pairs, rest) = bytes.as_chunks::<2>();
        let is_whole = !pairs.is_empty() && rest.is_empty() && rate > 0;
        is_whole.then(|| Voice { samples: pairs.iter().map(|own| f32::from(i16::from_le_bytes(*own)) / 32768.0).collect(), rate, says })
    }

    fn lasts(&self) -> f64 {
        self.samples.len() as f64 / f64::from(self.rate.max(1))
    }
}

/// The words of one piece, from when, and for how long as far as it is known.
struct Piece {
    nth: u32,
    says: Rc<str>,
    from: f64,
    lasts: f64,
    is_whole: bool,
}

#[derive(Default)]
pub struct Mouth {
    /// What waits to be spoken, and since when.
    waits: Voice,
    since: f64,
    /// What the loudspeaker has, each with its time.
    given: VecDeque<(f64, Voice)>,
    pieces: VecDeque<Piece>,
    nth: u32,
    /// When it has nothing to say any more.
    until: f64,
    /// Nothing more comes.
    is_over: bool,
}

/// How it stands with the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaks {
    Now,
    /// Nothing is heard, but it soon may be.
    Waits,
    /// Nothing is heard for a while, and more is to come.
    Stalls,
    Done,
}

impl Mouth {
    /// Another answer begins.
    pub fn begins(&mut self) {
        *self = Mouth { nth: self.nth, ..Mouth::default() };
    }

    pub fn takes(&mut self, voice: Voice, audio: &dyn Audio) {
        let says = voice.says.as_ref().is_some_and(|says| !says.trim().is_empty());
        if says || self.waits.rate != voice.rate {
            self.gives(audio);
        }
        if self.waits.samples.is_empty() {
            (self.waits, self.since) = (voice, audio.now());
        } else {
            self.waits.samples.extend(voice.samples);
        }
        self.goes(audio);
    }

    /// Nothing more comes.
    pub fn ends(&mut self, audio: &dyn Audio) {
        self.gives(audio);
        self.is_over = true;
        if let Some(last) = self.pieces.back_mut() {
            last.is_whole = true;
        }
    }

    /// Gives the loudspeaker what waits, when there is enough of it, or when it has
    /// too little.
    fn goes(&mut self, audio: &dyn Audio) {
        let now = audio.now();
        let (left, has) = (self.until - now, self.waits.lasts());
        let is_time = if left <= 0.0 { has >= FIRST || now - self.since >= FIRST } else { has >= BLOCK || left < LOW };
        if is_time {
            self.gives(audio);
        }
    }

    fn gives(&mut self, audio: &dyn Audio) {
        let mut voice = std::mem::take(&mut self.waits);
        if voice.samples.is_empty() {
            return;
        }
        let now = audio.now();
        let at = if self.until > now { self.until } else { now + SOON };
        audio.plays(&voice.samples, voice.rate, at);
        self.until = at + voice.lasts();
        if let Some(says) = voice.says.take().filter(|says| !says.trim().is_empty()) {
            if let Some(last) = self.pieces.back_mut() {
                last.is_whole = true;
            }
            self.nth += 1;
            self.pieces.push_back(Piece { nth: self.nth, says, from: at, lasts: 0.0, is_whole: false });
        }
        if let Some(last) = self.pieces.back_mut() {
            last.lasts = self.until - last.from;
        }
        self.given.push_back((at, voice));
    }

    /// Time went on.
    pub fn speaks(&mut self, audio: &dyn Audio) -> Speaks {
        self.goes(audio);
        let now = audio.now();
        while self.given.front().is_some_and(|(at, voice)| at + voice.lasts() < now) {
            self.given.pop_front();
        }
        while self.pieces.get(1).is_some_and(|next| next.from <= now) {
            self.pieces.pop_front();
        }
        match () {
            () if self.until > now => Speaks::Now,
            () if self.is_over => Speaks::Done,
            () if self.until == 0.0 || !self.waits.samples.is_empty() || now - self.until < FIRST => Speaks::Waits,
            () => Speaks::Stalls,
        }
    }

    /// The words that are heard now, which piece they are, and how much of it was
    /// heard already.
    pub fn now(&self, now: f64) -> Option<(u32, Rc<str>, f64)> {
        let own = self.pieces.front().filter(|own| own.from <= now)?;
        let went = (now - own.from).min(own.lasts);
        let whole = if own.is_whole { own.lasts } else { own.says.chars().count() as f64 / LETTERS };
        Some((own.nth, own.says.clone(), (went / whole.max(0.001)).min(1.0)))
    }

    /// How loud it is now, and how the lips stand.
    pub fn sounds(&self, now: f64) -> (f64, Sound) {
        let Some((at, voice)) = self.given.iter().find(|(at, voice)| (*at..at + voice.lasts()).contains(&now)) else { return Default::default() };
        let end = (((now - at) * f64::from(voice.rate)) as usize).min(voice.samples.len());
        let wave = &voice.samples[end.saturating_sub(WAVE)..end];
        (level(wave), sound(wave, voice.rate))
    }
}

/// How loud a piece of sound is.
pub fn level(wave: &[f32]) -> f64 {
    let sum: f32 = wave.iter().map(|own| own * own).sum();
    f64::from(sum / wave.len().max(1) as f32).sqrt()
}

/// How the lips stand. It is read from how much of the sound is low, in the
/// middle and high; which letter it is nobody knows.
fn sound(wave: &[f32], rate: u32) -> Sound {
    let powers = powers(wave);
    let nth = |hz: u32| (hz as usize * WAVE).div_ceil(rate as usize).min(powers.len());
    let of = |from, to| -> f32 { powers[nth(from)..nth(to)].iter().sum() };
    let (low, middle, high) = (of(180, 900), of(900, 2_800), of(2_800, 8_000));
    let part = |own: f32| f64::from(own / (low + middle + high + 1e-9));
    Sound {
        level: 0.9 * (1.0 - (-5.0 * (level(wave) - 0.008).max(0.0)).exp()),
        round: ((part(low) - 0.65) * 1.5).clamp(0.0, 0.5),
        wide: ((part(middle) - 0.2) * 1.7).clamp(0.0, 1.0),
        hiss: ((part(high) - 0.12) * 2.5).clamp(0.0, 1.0),
    }
}

/// How strong every frequency is, up to half of those there are (a Fourier
/// transform). What is shorter than `WAVE` goes on with silence.
fn powers(wave: &[f32]) -> [f32; WAVE / 2] {
    let mut all = [(0.0f32, 0.0f32); WAVE];
    for (nth, own) in wave.iter().enumerate() {
        // The ends are faded, or they would sound like a click.
        let fades = 0.5 - 0.5 * (2.0 * PI * nth as f32 / wave.len() as f32).cos();
        all[nth.reverse_bits() >> (usize::BITS - WAVE.trailing_zeros())].0 = own * fades;
    }
    let mut half = 1;
    while half < WAVE {
        let (sin, cos) = (-PI / half as f32).sin_cos();
        for block in all.chunks_exact_mut(half * 2) {
            let (left, right) = block.split_at_mut(half);
            let mut turn = (1.0f32, 0.0f32);
            for (one, two) in left.iter_mut().zip(right) {
                let turned = (two.0 * turn.0 - two.1 * turn.1, two.0 * turn.1 + two.1 * turn.0);
                *two = (one.0 - turned.0, one.1 - turned.1);
                *one = (one.0 + turned.0, one.1 + turned.1);
                turn = (turn.0 * cos - turn.1 * sin, turn.0 * sin + turn.1 * cos);
            }
        }
        half *= 2;
    }
    std::array::from_fn(|nth| all[nth].0 * all[nth].0 + all[nth].1 * all[nth].1)
}
