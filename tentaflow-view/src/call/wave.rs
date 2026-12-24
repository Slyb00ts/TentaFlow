// =============================================================================
// File: tentaflow-view/src/call/wave.rs
// Purpose: The wave under the face. It is as high as what is heard or said is
//          loud; while the assistant thinks, a calm swell goes through it.
// =============================================================================

use std::cell::RefCell;
use std::rc::Rc;

use crate::agents::Mood;
use crate::scene::{Pen, Scene, Sight};

const BARS: usize = 41;
const WIDE: f64 = 4.0;
const STEP: f64 = 8.0;
const COLOURS: [[f64; 3]; 4] = [[91.0, 98.0, 144.0], [34.0, 197.0, 94.0], [245.0, 158.0, 11.0], [167.0, 139.0, 250.0]];

struct State {
    mood: Mood,
    /// The loudest since the last frame, and what is seen of it.
    level: f64,
    seen: f64,
    colour: [f64; 3],
    bars: [f64; BARS],
    last: Option<f64>,
}

pub struct Wave(RefCell<State>);

impl Wave {
    pub fn new() -> Rc<Wave> {
        Rc::new(Wave(RefCell::new(State { mood: Mood::Idle, level: 0.0, seen: 0.0, colour: COLOURS[0], bars: [0.0; BARS], last: None })))
    }

    pub fn feels(&self, mood: Mood) {
        self.0.borrow_mut().mood = mood;
    }

    pub fn level(&self, level: f64) {
        let mut own = self.0.borrow_mut();
        own.level = own.level.max(if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 });
    }
}

impl Scene for Wave {
    fn paint(&self, now: f64, calm: bool, sight: Sight, pen: &mut dyn Pen) {
        let mut own = self.0.borrow_mut();
        let own = &mut *own;
        let dt = own.last.map_or(0.016, |last| (now - last).clamp(0.0, 0.05));
        own.last = Some(now);
        let (level, mood) = (std::mem::take(&mut own.level), own.mood);
        let near = |tau: f64| if calm { 1.0 } else { 1.0 - (-dt / tau).exp() };
        own.seen += (level - own.seen) * near(if level > own.seen { 0.03 } else { 0.16 });
        let to = COLOURS[match mood {
            Mood::Idle => 0,
            Mood::Listens => 1,
            Mood::Thinks => 2,
            Mood::Speaks => 3,
        }];
        for (own, to) in own.colour.iter_mut().zip(to) {
            *own += (to - *own) * near(0.2);
        }
        // As many as there is place for, and one of them in the middle.
        let many = (((sight.wide - WIDE).max(0.0) / STEP) as usize + 1).min(BARS);
        let many = many - usize::from(many % 2 == 0);
        let left = (sight.wide - (many - 1) as f64 * STEP) / 2.0;
        let (middle, most) = (sight.high / 2.0, sight.high - WIDE - 2.0);
        let mut lines = Vec::with_capacity(many);
        for (at, bar) in own.bars.iter_mut().enumerate().take(many) {
            let far = (at as f64 - (many - 1) as f64 / 2.0) / (many as f64 / 2.0);
            // Highest in the middle; every bar has a rhythm of its own.
            let shape = (1.0 - far * far).max(0.0).powf(0.7);
            let own_way = 0.62 + 0.24 * (now * (7.3 + (at * 7 % 5) as f64) + at as f64 * 1.9).sin() + 0.14 * (now * 13.7 + at as f64 * 0.8).sin();
            let swell = if mood == Mood::Thinks { 0.09 + 0.16 * (now * 2.6 - at as f64 * 0.34).sin().max(0.0) } else { 0.0 };
            let high = if calm { own.seen * shape * 0.6 } else { own.seen.sqrt() * shape * own_way * 1.35 + swell * shape };
            *bar += (high.clamp(0.0, 1.0) - *bar) * near(0.045);
            let half = (*bar * most / 2.0).max(0.4);
            let x = (left + at as f64 * STEP) as f32;
            lines.push([x, (middle - half) as f32, x, (middle + half) as f32]);
        }
        pen.lines(own.colour.map(|own| own.round() as u8), 0.92, WIDE, &lines);
    }
}
