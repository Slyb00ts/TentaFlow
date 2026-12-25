// =============================================================================
// File: tentaflow-view/src/face/mod.rs
// Purpose: The face of the assistant: it looks around, blinks, listens, thinks and
//          speaks. It lives by itself; the owner only says what is going on. The
//          head is drawn with lines, or the portrait somebody chose instead.
// =============================================================================

mod mesh;
mod portrait;

use std::cell::RefCell;
use std::rc::Rc;

use crate::agents::Mood;
use crate::node::{boxed, Kind, Node, Place};
use crate::scene::{Pen, Scene, Shown, Sight};
use mesh::{Edge, Mesh};
pub use portrait::{expression, Cue, Portrait};
use portrait::Motion;

/// The head looks a little down.
const DOWN: f64 = -0.09;
/// How far the eye stands; nearer, and the nose grows.
const FAR: f64 = 4.0;
/// How much of the shorter side the head takes: on a wide screen, and on a phone,
/// where there is little of it.
const WIDE: f64 = 0.29;
const NEAR: f64 = 0.44;
/// How long going away through the eye takes; whoever comes after it waits so long.
pub const LEAVES_MS: u32 = 1_600;
const LEAVES_CALM_MS: u32 = 200;
/// Speech nobody renews is over.
const STALE: f64 = 0.18;

fn smooth(low: f64, high: f64, own: f64) -> f64 {
    let t = ((own - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease(t: f64) -> f64 {
    if t < 0.5 { 2.0 * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(2) * 0.5 }
}

/// The way that is left when something goes to its place in the time `tau`.
fn follows(own: &mut f64, to: f64, dt: f64, tau: f64) {
    *own += (to - *own) * (1.0 - (-dt / tau).exp());
}

/// Chance that is the same for the same beginning.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// What a face does with its muscles, every one from 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub open: f64,
    pub smile: f64,
    pub frown: f64,
    pub blink: [f64; 2],
    pub brow: [f64; 2],
    pub angry: f64,
    pub aa: f64,
    pub oo: f64,
    pub ee: f64,
    pub ff: f64,
    pub nod: f64,
    pub interest: f64,
}

impl Look {
    fn all(&mut self) -> [&mut f64; 14] {
        let Look { open, smile, frown, blink: [bl, br], brow: [ul, ur], angry, aa, oo, ee, ff, nod, interest } = self;
        [open, smile, frown, bl, br, ul, ur, angry, aa, oo, ee, ff, nod, interest]
    }
}

/// How quickly each of them answers, in the order of `Look::all`: eyelids at once,
/// lips with the sound, the rest slowly.
const QUICK: [f64; 14] = [65.0, 12.0, 12.0, 140.0, 140.0, 12.0, 12.0, 12.0, 65.0, 65.0, 65.0, 65.0, 12.0, 12.0];

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Smile,
    Brow(bool, bool),
    Angry,
    Nod,
    Interest,
}

/// Something the face does once: comes, holds, goes.
struct Act {
    what: What,
    much: f64,
    at: f64,
    comes: f64,
    holds: f64,
    goes: f64,
}

/// How a piece of speech sounds: loudness, and what the lips do for it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sound {
    pub level: f64,
    /// As in „o", as in „i", as in „s"; from 0 to 1.
    pub round: f64,
    pub wide: f64,
    pub hiss: f64,
}

struct State {
    head: Rc<Mesh>,
    portrait: Option<(Rc<Portrait>, Motion)>,
    dice: Dice,
    mood: Mood,
    /// Whether it stands as near as on a phone; unless somebody says, the shape of
    /// its place does.
    near: Option<bool>,
    /// How much of every mood is seen; they pass into each other.
    moods: [f64; 4],
    phase: f64,
    last: Option<f64>,
    look: Look,
    speed: [f64; 14],
    /// Where it was asked to turn, and where it is on the way.
    turn: [f64; 2],
    leans: [f64; 2],
    /// Its beginning, and how long it shuts, stays shut and opens.
    blink: Option<[f64; 4]>,
    next_blink: f64,
    next_smile: f64,
    next_brow: f64,
    acts: Vec<Act>,
    shakes: Option<f64>,
    sound: Sound,
    /// The phase of the last sound.
    heard: f64,
    voice: f64,
    stress: f64,
    next_stress: f64,
    leaves: Option<f64>,
    points: Vec<f32>,
    seen: Seen,
    buckets: Vec<Vec<[f32; 4]>>,
}

/// The points on the screen: where, how near, and how much they look at us.
#[derive(Default)]
struct Seen {
    x: Vec<f32>,
    y: Vec<f32>,
    near: Vec<f32>,
    faces: Vec<f32>,
}

pub struct Face(RefCell<State>);

fn at_of(mood: Mood) -> usize {
    match mood {
        Mood::Idle => 0,
        Mood::Listens => 1,
        Mood::Thinks => 2,
        Mood::Speaks => 3,
    }
}

impl Face {
    /// `seed` is any number; another one blinks at other times.
    pub fn new(seed: u64) -> Rc<Face> {
        thread_local! {
            static HEAD: Rc<Mesh> = Rc::new(Mesh::read(include_bytes!("../../data/head.mesh")).expect("the head is whole"));
        }
        let head = HEAD.with(Rc::clone);
        let many = head.many;
        let mut dice = Dice(seed | 1);
        for _ in 0..4 {
            dice.roll();
        }
        let next = [1.5 + dice.roll() * 2.0, 4.0 + dice.roll() * 4.0, 3.0 + dice.roll() * 5.0];
        Rc::new(Face(RefCell::new(State {
            head,
            portrait: None,
            dice,
            mood: Mood::Idle,
            near: None,
            moods: [1.0, 0.0, 0.0, 0.0],
            phase: 0.0,
            last: None,
            look: Look::default(),
            speed: [0.0; 14],
            turn: [0.0; 2],
            leans: [0.0; 2],
            blink: None,
            next_blink: next[0],
            next_smile: next[1],
            next_brow: next[2],
            acts: Vec::new(),
            shakes: None,
            sound: Sound::default(),
            heard: -1.0,
            voice: 0.0,
            stress: 0.0,
            next_stress: 0.0,
            leaves: None,
            points: Vec::new(),
            seen: Seen { x: vec![0.0; many], y: vec![0.0; many], near: vec![0.0; many], faces: vec![0.0; many] },
            buckets: vec![Vec::new(); 1024],
        })))
    }

    /// Another face; `None` is the head again.
    pub fn becomes(&self, portrait: Option<Rc<Portrait>>) {
        let mut own = self.0.borrow_mut();
        let many = portrait.as_ref().map_or(own.head.many, |own| own.many());
        own.seen = Seen { x: vec![0.0; many], y: vec![0.0; many], near: vec![0.0; many], faces: portrait.as_ref().map_or_else(|| vec![0.0; many], |own| own.faces()) };
        own.portrait = portrait.map(|own| (own, Motion::default()));
    }

    pub fn feels(&self, mood: Mood) {
        self.0.borrow_mut().mood = mood;
    }

    /// What it says sounds like this now; told anew while it speaks.
    pub fn sounds(&self, own: Sound) {
        let is = |own: f64| if own.is_finite() { own.clamp(0.0, 1.0) } else { 0.0 };
        let mut state = self.0.borrow_mut();
        state.sound = Sound { level: is(own.level), round: is(own.round), wide: is(own.wide), hiss: is(own.hiss) };
        state.heard = state.phase;
    }

    /// How loud the person speaks; it nods to them.
    pub fn hears(&self, level: f64) {
        if let Some((_, motion)) = &mut self.0.borrow_mut().portrait {
            motion.hears = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        }
    }

    /// Something to look at, from -1 to 1 each way (right and down); `None` when it
    /// is gone.
    pub fn looks_at(&self, at: Option<(f64, f64)>) {
        let mut own = self.0.borrow_mut();
        let (phase, up) = (own.phase, own.portrait.is_some());
        let at = at.filter(|(x, y)| x.is_finite() && y.is_finite());
        let (x, y) = at.unwrap_or_default();
        let (x, y) = (x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0));
        own.turn = [x * 0.25, if up { y } else { -y } * 0.18];
        if let Some((_, motion)) = &mut own.portrait {
            motion.follows = at.map(|_| ([x, -y], phase + 1.2));
        }
    }

    /// „No": the head goes from side to side, and it is red.
    pub fn shakes(&self) {
        let mut own = self.0.borrow_mut();
        let at = own.phase;
        own.shakes = Some(at);
        own.acts.push(Act { what: What::Angry, much: 0.4, at, comes: 0.1, holds: 0.5, goes: 0.2 });
    }

    /// Comes so near that one goes in through the eye, and is gone.
    pub fn leaves(&self) {
        let mut own = self.0.borrow_mut();
        own.leaves = Some(own.phase);
        own.acts.clear();
        own.turn = [0.0; 2];
        own.leans = [0.0; 2];
    }

    pub fn comes_back(&self) {
        self.0.borrow_mut().leaves = None;
    }

    /// How near it stands, and the part of the place where nothing is before a
    /// portrait: how much of its width, and between which parts of its height. It
    /// dances there.
    pub fn stands_in(&self, near: bool, wide: f64, top: f64, low: f64) {
        let mut own = self.0.borrow_mut();
        own.near = Some(near);
        if let Some((_, motion)) = &mut own.portrait {
            if low > top && wide > 0.0 {
                motion.room = [wide, top, low];
            }
        }
    }

    /// A portrait does what it is asked for, and what it says makes it smile.
    pub fn takes_part(&self, says: &str, own_words: bool, after_ms: f64) {
        let mut own = self.0.borrow_mut();
        let phase = own.phase;
        let Some((_, motion)) = &mut own.portrait else { return };
        if let Some(cue) = expression(says, own_words).filter(|_| !own_words || motion.until <= phase) {
            motion.begins(cue, phase, after_ms / 1000.0);
        }
    }
}

impl Scene for Face {
    fn paint(&self, now: f64, calm: bool, sight: Sight, pen: &mut dyn Pen) {
        self.0.borrow_mut().paint(now, calm, sight, pen);
    }
}

impl State {
    fn paint(&mut self, now: f64, calm: bool, sight: Sight, pen: &mut dyn Pen) {
        if !(sight.wide >= 1.0 && sight.high >= 1.0) {
            return;
        }
        let dt = self.last.map_or(1.0 / 60.0, |last| (now - last).clamp(0.0, 0.05));
        // Calm is painted now and then, and still has to know how much time went by.
        self.phase += if calm { self.last.map_or(0.0, |last| (now - last).max(0.0)) } else { dt };
        self.last = Some(now);
        if calm {
            self.look = Look::default();
            self.moods = std::array::from_fn(|at| if at == at_of(self.mood) { 1.0 } else { 0.0 });
            self.acts.clear();
        } else {
            self.lives(dt);
            for axis in 0..2 {
                follows(&mut self.leans[axis], self.turn[axis], dt, 0.28);
            }
        }
        let phase = self.phase;
        let long = f64::from(if calm { LEAVES_CALM_MS } else { LEAVES_MS }) / 1000.0;
        let gone = self.leaves.map(|began| ((phase - began) / long).clamp(0.0, 1.0));
        let (yaw, pitch) = match self.shakes.map(|began| (phase - began) / 0.8) {
            Some(part) if part < 1.0 && !calm => ((1.0 - part) * (part * std::f64::consts::PI * 6.0).sin() * 0.35, DOWN),
            Some(part) if part >= 1.0 => {
                self.shakes = None;
                (0.0, DOWN)
            }
            _ if calm || gone.is_some() => (0.0, DOWN),
            _ => {
                let yaw = (phase * 0.43).sin() * 0.018 + (phase * 0.17).sin() * 0.012 + self.leans[0];
                let pitch = DOWN + (phase * 1.25).sin() * 0.004 + (phase * 0.31).sin() * 0.009 + self.stress * 0.022 + self.leans[1];
                (yaw, pitch)
            }
        };
        let near = self.near.unwrap_or(sight.wide < sight.high * 0.85);
        let part = if near { NEAR } else { WIDE };
        let size = sight.wide.min(sight.high);
        let mut middle = [sight.wide * 0.5, sight.high * 0.56];
        let mut alpha = 1.0;
        if let Some((portrait, motion)) = &mut self.portrait {
            let alive = !calm && gone.is_none();
            alpha = 1.0 - gone.unwrap_or(0.0);
            portrait.pose(&self.look, motion, &mut self.points);
            let turn = (yaw - 0.045 + if alive { motion.yaw + motion.sway * 0.086 } else { 0.0 }).clamp(-0.17, 0.17);
            let tilt = pitch - DOWN + if alive { motion.pitch + 0.085 * self.look.nod - 0.092 * motion.laugh + 0.055 * motion.tension + 0.069 * motion.bounce } else { 0.0 };
            let roll = if alive { motion.roll - motion.sway * 0.105 + 0.012 * (phase * 0.82).sin() } else { 0.0 };
            portrait.place(motion, [turn, tilt.clamp(-0.13, 0.13), roll], middle, size * part, sight, &self.points, &mut self.seen);
        } else {
            self.head.pose(&self.look, &mut self.points);
            let mut part = part;
            if let Some(gone) = gone {
                if !calm {
                    let way = if gone < 0.5 { 4.0 * gone.powi(3) } else { 1.0 - (-2.0 * gone + 2.0).powi(3) / 2.0 };
                    part += (if near { 18.0 } else { 13.0 } - part) * way;
                    let eye = self.eye();
                    middle = [sight.wide * 0.5 - eye[0] * size * part * FAR, sight.high * 0.5 - eye[1] * size * part * FAR];
                }
                alpha = if calm { 1.0 - gone } else { 1.0 - ((gone - 0.7) / 0.3).max(0.0) };
            }
            self.place(yaw, pitch, middle, size * part * FAR);
        }
        if alpha > 0.0 {
            self.draw(alpha, sight, pen);
        }
    }

    /// Where the eye is, seen from the front.
    fn eye(&self) -> [f64; 2] {
        let (sin, cos) = DOWN.sin_cos();
        let mut all = [0.0; 2];
        for at in &self.head.eye {
            let [x, y, z] = [0, 1, 2].map(|axis| f64::from(self.points[at * 3 + axis]));
            let near = 1.0 / (FAR - (y * sin + z * cos)).max(0.1);
            all[0] += x * near;
            all[1] += (y * cos - z * sin) * near;
        }
        all.map(|own| own / self.head.eye.len().max(1) as f64)
    }

    fn place(&mut self, yaw: f64, pitch: f64, middle: [f64; 2], size: f64) {
        let ((sy, cy), (sp, cp)) = ((yaw.sin() as f32, yaw.cos() as f32), (pitch.sin() as f32, pitch.cos() as f32));
        let (left, top, size, far) = (middle[0] as f32, middle[1] as f32, size as f32, FAR as f32);
        for (at, (own, normal)) in self.points.chunks_exact(3).zip(&self.head.normals).enumerate() {
            let (x, z) = (own[0] * cy + own[2] * sy, own[2] * cy - own[0] * sy);
            let (y, z) = (own[1] * cp - z * sp, own[1] * sp + z * cp);
            let near = 1.0 / (far - z).max(0.1);
            self.seen.x[at] = left + x * near * size;
            self.seen.y[at] = top + y * near * size;
            self.seen.near[at] = z;
            self.seen.faces[at] = normal[1] * sp + (normal[2] * cy - normal[0] * sy) * cp;
        }
    }

    /// White at rest; green, amber and violet while it listens, thinks and speaks.
    fn colour(&self) -> [u8; 3] {
        if let Some(part) = self.shakes.map(|began| (self.phase - began) / 0.8).filter(|own| (0.0..1.0).contains(own)) {
            let much = if part < 0.2 { part / 0.2 } else if part < 0.7 { 1.0 } else { 1.0 - (part - 0.7) / 0.3 };
            let other = (255.0 - 195.0 * smooth(0.0, 1.0, much)).round() as u8;
            return [255, other, other];
        }
        const COLOURS: [[f64; 3]; 4] = [[255.0; 3], [34.0, 197.0, 94.0], [245.0, 158.0, 11.0], [167.0, 139.0, 250.0]];
        std::array::from_fn(|axis| self.moods.iter().zip(COLOURS).map(|(much, own)| much * own[axis]).sum::<f64>().round() as u8)
    }

    /// Lines that look alike are drawn together: a thousand strokes would cost more
    /// than the face.
    fn draw(&mut self, alpha: f64, sight: Sight, pen: &mut dyn Pen) {
        let seen = &self.seen;
        self.buckets.iter_mut().for_each(Vec::clear);
        let portrait = self.portrait.as_ref();
        let zoom = portrait.map_or(0.0, |own| own.1.zoom) as f32;
        let edges: &[Edge] = portrait.map_or(&self.head.edges, |own| own.0.edges(&own.1));
        let back = portrait.map_or(usize::MAX, |own| own.0.back);
        let head = portrait.map_or(usize::MAX, |own| own.0.points());
        let low = sight.high as f32;
        for (nth, (a, b, outline)) in edges.iter().enumerate() {
            let (a, b) = (usize::from(*a), usize::from(*b));
            if portrait.is_some() && seen.y[a] > low && seen.y[b] > low {
                continue;
            }
            let faces = (((seen.faces[a] + seen.faces[b]) * 0.5 + 0.3) / 1.3).clamp(0.0, 1.0);
            let near = (((seen.near[a] + seen.near[b]) * 0.5 + 0.5) * 1.3).clamp(0.0, 1.0);
            let mut much = (near * 0.55 + 0.45) * (0.08 + faces * faces * (3.0 - 2.0 * faces) * 0.92);
            // The nose stands nearer than the rest and would shine; its underside has
            // so many lines that they would be one spot.
            let nose = match portrait {
                Some((own, _)) => (own.nose(a) + own.nose(b)) * 0.5,
                None => (self.head.nose[a] + self.head.nose[b]) * 0.5,
            };
            much *= 1.0 - nose * 0.52;
            if !outline {
                let y = match portrait {
                    Some((own, _)) => (own.low(a) + own.low(b)) * 0.5,
                    None => (self.head.at[a * 3 + 1] + self.head.at[b * 3 + 1]) * 0.5,
                };
                much *= 0.5 * (1.0 - nose * smooth(0.06, 0.17, f64::from(y)) as f32 * 0.72);
            }
            if portrait.is_some() {
                much *= 1.0 - zoom * if a < head { 0.67 } else { 0.18 };
                if nth >= back {
                    much *= zoom;
                }
            }
            if much < 0.01 {
                continue;
            }
            let key = (near * 9.0).round() as usize * 32 + (much.min(1.0) * 19.0).round() as usize;
            self.buckets[key].push([seen.x[a], seen.y[a], seen.x[b], seen.y[b]]);
        }
        let colour = self.colour();
        let thin = (sight.wide.min(sight.high) / 560.0).clamp(0.5, 1.0);
        for (key, own) in self.buckets.iter().enumerate().filter(|own| !own.1.is_empty()) {
            pen.lines(colour, (key % 32) as f64 / 19.0 * alpha, (1.4 + (key / 32) as f64 / 9.0 * 0.5) * thin, own);
        }
    }

    /// One step of its life: what it wants to look like, and the way there.
    fn lives(&mut self, dt: f64) {
        let t = self.phase;
        let mut to = Look::default();
        for (at, own) in self.moods.iter_mut().enumerate() {
            follows(own, if at == at_of(self.mood) { 1.0 } else { 0.0 }, dt, 0.22);
        }
        // One goes in through the open eye: a lid that shuts now would draw its
        // lines over the screen behind it.
        if self.leaves.is_some() {
            self.blink = None;
        } else if self.blink.is_none() && t >= self.next_blink {
            self.blink = Some([t, 0.055 + self.dice.roll() * 0.025, 0.015 + self.dice.roll() * 0.02, 0.12 + self.dice.roll() * 0.05]);
        }
        if let Some([began, shuts, stays, opens]) = self.blink {
            let shut = |time: f64| match time {
                own if own < 0.0 || own >= shuts + stays + opens => 0.0,
                own if own < shuts => ease(own / shuts),
                own if own < shuts + stays => 1.0,
                own => 1.0 - ease((own - shuts - stays) / opens),
            };
            // One eyelid is always a little later.
            to.blink = [shut(t - began), shut(t - began - 0.008)];
            if t - began >= shuts + stays + opens + 0.008 {
                self.blink = None;
                self.next_blink = t + 2.2 + self.dice.roll() * 4.2;
            }
        }
        if self.leaves.is_none() {
            if t >= self.next_smile {
                let much = 0.04 + self.dice.roll() * 0.05;
                self.acts.push(Act { what: What::Smile, much, at: t, comes: 1.1, holds: 1.2, goes: 1.6 });
                self.next_smile = t + 10.0 + self.dice.roll() * 12.0;
            }
            if t >= self.next_brow {
                let (both, much) = (self.dice.roll() < 0.6, 0.04 + self.dice.roll() * 0.05);
                self.acts.push(Act { what: What::Brow(true, both), much, at: t, comes: 0.7, holds: 0.5, goes: 1.1 });
                self.next_brow = t + 7.0 + self.dice.roll() * 10.0;
            }
            to.smile = 0.015 + self.moods[1] * 0.025;
            to.brow = [self.moods[1] * 0.055 + self.moods[2] * 0.025, self.moods[1] * 0.045];
            self.speaks(&mut to, dt);
            self.portrait_lives(&mut to, dt);
        }
        self.acts(&mut to);
        // It keeps its speed when what it wants changes, and never swings past it.
        for ((own, to), (speed, quick)) in self.look.all().into_iter().zip(to.all()).zip(self.speed.iter_mut().zip(QUICK)) {
            let to = to.clamp(0.0, 1.0);
            let off = *own - to;
            let c = *speed + quick * off;
            let left = (-quick * dt).exp();
            *own = to + (off + c * dt) * left;
            *speed = (*speed - quick * c * dt) * left;
        }
    }

    fn acts(&mut self, to: &mut Look) {
        let t = self.phase;
        self.acts.retain(|own| t - own.at < own.comes + own.holds + own.goes);
        for own in &self.acts {
            let time = t - own.at;
            let much = own.much
                * match time {
                    time if time < 0.0 => continue,
                    time if time < own.comes => ease(time / own.comes),
                    time if time < own.comes + own.holds => 1.0,
                    time => ease(1.0 - (time - own.comes - own.holds) / own.goes),
                };
            match own.what {
                What::Smile => to.smile += much,
                What::Brow(left, right) => {
                    to.brow[0] += if left { much } else { 0.0 };
                    to.brow[1] += if right { much } else { 0.0 };
                }
                What::Angry => to.angry += much,
                What::Nod => to.nod += much,
                What::Interest => to.interest += much,
            }
        }
    }

    /// The lips go with the sound, never with a clock: loudness opens them, and what
    /// is heard in it says how.
    fn speaks(&mut self, to: &mut Look, dt: f64) {
        let fresh = self.heard >= 0.0 && self.phase - self.heard < STALE && self.mood == Mood::Speaks;
        let level = if fresh { self.sound.level } else { 0.0 };
        let tau = if level > self.voice { 0.025 } else { 0.065 };
        follows(&mut self.voice, level, dt, tau);
        let much = self.voice * self.moods[3];
        let Sound { round, wide, hiss, .. } = self.sound;
        let wide = wide * (1.0 - round);
        to.open += much * 0.28 * (1.0 - hiss * 0.65);
        to.aa = much * 0.42 * (1.0 - round) * (1.0 - wide) * (1.0 - hiss);
        to.oo = much * round * 0.5 * (1.0 - hiss);
        to.ee = much * wide * 0.45 * (1.0 - hiss);
        to.ff = much * hiss * 0.3;
        to.smile *= 1.0 - much * 0.7;
        follows(&mut self.stress, much, dt, 0.3);
        if much - self.stress > 0.16 && self.phase >= self.next_stress {
            let at = self.phase;
            self.acts.push(Act { what: What::Brow(true, true), much: 0.06 + much * 0.06, at, comes: 0.16, holds: 0.08, goes: 0.55 });
            self.next_stress = if self.portrait.is_some() {
                self.acts.push(Act { what: What::Nod, much: 0.3 + much * 0.86, at: at + 0.06, comes: 0.18, holds: 0.025, goes: 0.36 });
                at + 0.92 + self.dice.roll() * 0.85
            } else {
                at + 1.8 + self.dice.roll() * 2.0
            };
        }
    }

    /// A portrait has eyes that look somewhere, a head that goes after them, and
    /// more to show.
    fn portrait_lives(&mut self, to: &mut Look, dt: f64) {
        let Some((_, motion)) = &mut self.portrait else { return };
        let (t, [_, listens, thinks, speaks]) = (self.phase, self.moods);
        let thinking = self.mood == Mood::Thinks;
        let changed = motion.mood != Some(self.mood);
        if changed || t >= motion.next_look {
            // Mostly at who it talks with; away when it thinks, and now and then.
            let away = thinking || (!changed && self.dice.roll() < 0.25);
            let side = if self.dice.roll() < 0.5 { -1.0 } else { 1.0 };
            motion.aim = [
                side * if away { 0.65 + self.dice.roll() * 0.35 } else { self.dice.roll() * 0.22 },
                if thinking { 0.7 } else if away { -0.38 } else { self.dice.roll() * 0.32 - 0.16 },
            ];
            motion.next_look = t + if away && !thinking { 0.42 } else { 1.3 } + self.dice.roll() * if away { 0.8 } else { 2.0 };
            motion.mood = Some(self.mood);
        }
        let aim = motion.follows.filter(|own| t < own.1).map_or(motion.aim, |own| own.0);
        follows(&mut motion.gaze[0], aim[0], dt, 0.038);
        follows(&mut motion.gaze[1], aim[1], dt, 0.044);
        follows(&mut motion.attention, listens * motion.hears, dt, 0.22);
        if self.mood == Mood::Listens && (changed || motion.attention > 0.09) && t >= motion.next_answer {
            self.acts.push(Act { what: What::Nod, much: 0.72, at: t, comes: 0.25, holds: 0.06, goes: 0.42 });
            self.acts.push(Act { what: What::Interest, much: 0.6, at: t, comes: 0.32, holds: 0.16, goes: 0.88 });
            motion.next_answer = t + 3.2 + self.dice.roll() * 2.4;
        }
        let gaze = motion.gaze;
        follows(&mut motion.yaw, gaze[0] * 0.083, dt, 0.32);
        follows(&mut motion.pitch, -gaze[1] * 0.057 + listens * 0.013, dt, 0.27);
        follows(&mut motion.roll, 0.036 * listens - 0.046 * thinks + 0.028 * gaze[0], dt, 0.48);
        to.angry += 0.23 * thinks;
        to.brow[0] += 0.1 * thinks + 0.07 * self.stress;
        to.brow[1] += 0.04 * self.stress;
        to.smile += 0.05 * listens + 0.032 * speaks;
        motion.lives(t, dt, self.voice, to);
    }
}

/// The face in a circle, as wide as the stylesheet makes it.
pub fn round<M: 'static>(face: &Rc<Face>, mood: Mood) -> Node<M> {
    let mood = match mood {
        Mood::Idle => "idle",
        Mood::Listens => "listens",
        Mood::Thinks => "thinks",
        Mood::Speaks => "speaks",
    };
    boxed("tv-visage").attr("aria-hidden", "true").attr("data-mood", mood).child(Node::new(Kind::Scene, "tv-visage__in").place(Place::Scene(Shown(face.clone()))))
}
