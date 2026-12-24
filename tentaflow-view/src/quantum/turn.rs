// =============================================================================
// File: tentaflow-view/src/quantum/turn.rs
// Purpose: How a ball is looked at, and how an arrow in it goes from one place to
//          another: a gate is a turn, not a jump.
// =============================================================================

use std::f64::consts::{PI, TAU};
use std::fmt::Write;

pub type Point = [f64; 3];

/// The way the eye looks: around, and from above.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eye {
    pub yaw: f64,
    pub pitch: f64,
}

impl Default for Eye {
    fn default() -> Self {
        Eye { yaw: -0.52, pitch: 0.34 }
    }
}

impl Eye {
    pub fn turned(self, dx: f64, dy: f64) -> Eye {
        Eye { yaw: (self.yaw + dx).rem_euclid(TAU), pitch: (self.pitch + dy).clamp(-1.45, 1.45) }
    }

    /// To the right, down, and towards the eye. `y` is to the right, `x` comes
    /// near, `z` is up, as the ball is drawn in books.
    pub fn sees(self, [x, y, z]: Point) -> Point {
        let (right, near) = (y * self.yaw.cos() + x * self.yaw.sin(), x * self.yaw.cos() - y * self.yaw.sin());
        let (up, near) = (z * self.pitch.cos() - near * self.pitch.sin(), near * self.pitch.cos() + z * self.pitch.sin());
        [right, -up, near]
    }

    /// A circle around the ball in two parts: the one in front, and the one behind.
    pub fn circle(self, r: f64, at: impl Fn(f64) -> Point) -> (String, String) {
        const PARTS: usize = 60;
        let (mut front, mut back) = (String::new(), String::new());
        let mut had: Option<(bool, Point)> = None;
        for nth in 0..=PARTS {
            let own = self.sees(at(nth as f64 / PARTS as f64 * TAU));
            let ahead = own[2] >= 0.0;
            let out = if ahead { &mut front } else { &mut back };
            match had {
                Some((was, _)) if was == ahead => {
                    let _ = write!(out, "L{:.1} {:.1}", own[0] * r, own[1] * r);
                }
                had => {
                    let from = had.map_or(own, |own| own.1);
                    let _ = write!(out, "M{:.1} {:.1}L{:.1} {:.1}", from[0] * r, from[1] * r, own[0] * r, own[1] * r);
                }
            }
            had = Some((ahead, own));
        }
        (front, back)
    }
}

pub fn long([x, y, z]: Point) -> f64 {
    (x * x + y * y + z * z).sqrt()
}

/// Part of the way from one to the other, along the ball; what was whole stays
/// whole all the way.
pub fn between(from: Point, to: Point, part: f64) -> Point {
    let (a, b) = (long(from), long(to));
    let straight = |part: f64| [0, 1, 2].map(|nth| from[nth] + (to[nth] - from[nth]) * part);
    if a < 1e-6 || b < 1e-6 {
        return straight(part);
    }
    let (one, two) = (from.map(|own| own / a), to.map(|own| own / b));
    let same = (one[0] * two[0] + one[1] * two[1] + one[2] * two[2]).clamp(-1.0, 1.0);
    let wide = same.acos();
    if wide < 1e-4 {
        return straight(part);
    }
    let size = a + (b - a) * part;
    if PI - wide < 1e-3 {
        // Straight across: around any axis that stands across the way.
        let axis = if one[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let mut side = [one[1] * axis[2] - one[2] * axis[1], one[2] * axis[0] - one[0] * axis[2], one[0] * axis[1] - one[1] * axis[0]];
        let many = long(side);
        side = side.map(|own| own / many);
        let (sin, cos) = (part * PI).sin_cos();
        return [0, 1, 2].map(|nth| (one[nth] * cos + side[nth] * sin) * size);
    }
    let (first, second) = (((1.0 - part) * wide).sin() / wide.sin(), (part * wide).sin() / wide.sin());
    [0, 1, 2].map(|nth| (one[nth] * first + two[nth] * second) * size)
}
