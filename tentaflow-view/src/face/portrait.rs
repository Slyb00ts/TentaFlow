// =============================================================================
// File: tentaflow-view/src/face/portrait.rs
// Purpose: A person drawn with lines instead of the head: hair, eyes that look
//          somewhere, shoulders, and a whole body when it dances. Its file is large,
//          so it is read only when somebody chose it.
// =============================================================================

use std::rc::Rc;

use super::mesh::{Bytes, Edge};
use super::{follows, smooth, Look, Seen, Sight};
use crate::agents::Mood;

/// What it can be asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Stop,
    Dance,
    Laugh,
    Angry,
    Smile,
    Surprise,
}

/// One point of the body, in metres from the floor.
struct Flesh {
    at: [f32; 3],
    normal: [f32; 3],
    faces: f32,
    /// How much it belongs to an arm.
    arm: f32,
    hair: bool,
}

pub struct Portrait {
    x: Vec<f32>,
    y: Vec<f32>,
    z: Vec<f32>,
    depth: Vec<f32>,
    faces: Vec<f32>,
    nose: Vec<f32>,
    low: Vec<f32>,
    /// How far an open mouth, pursed lips, a shut eye and a smile carry a point.
    opens: Vec<f32>,
    purses: Vec<f32>,
    shuts: Vec<f32>,
    corner: Vec<f32>,
    jaw: Vec<f32>,
    cheek: Vec<f32>,
    brow: Vec<f32>,
    lip: Vec<f32>,
    /// How much it turns with the head.
    head: Vec<f32>,
    eyes: std::ops::Range<usize>,
    body: Vec<Flesh>,
    near: Vec<Edge>,
    whole: Vec<Edge>,
    /// The first line of the back, seen only from afar.
    pub(super) back: usize,
}

/// How it holds itself, and what it is doing.
pub struct Motion {
    cue: Option<(Cue, f64)>,
    pub until: f64,
    pub zoom: f64,
    beat: f64,
    pub sway: f64,
    pub bounce: f64,
    pub tension: f64,
    pub laugh: f64,
    pub gaze: [f64; 2],
    pub aim: [f64; 2],
    pub next_look: f64,
    pub mood: Option<Mood>,
    /// What it was asked to look at, and until when.
    pub follows: Option<([f64; 2], f64)>,
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
    pub next_answer: f64,
    pub attention: f64,
    pub hears: f64,
    pub room: [f64; 3],
}

impl Default for Motion {
    fn default() -> Self {
        Motion {
            cue: None,
            until: 0.0,
            zoom: 0.0,
            beat: 0.0,
            sway: 0.0,
            bounce: 0.0,
            tension: 0.0,
            laugh: 0.0,
            gaze: [0.0; 2],
            aim: [0.0; 2],
            next_look: 0.0,
            mood: None,
            follows: None,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            next_answer: 0.0,
            attention: 0.0,
            hears: 0.0,
            room: [1.0, 0.0, 1.0],
        }
    }
}

impl Motion {
    pub fn begins(&mut self, cue: Cue, now: f64, after: f64) {
        let long = match cue {
            Cue::Stop => {
                self.until = now;
                return;
            }
            Cue::Dance => 9.6,
            Cue::Angry => 3.2,
            Cue::Laugh => 2.45,
            Cue::Surprise => 1.75,
            Cue::Smile => 3.1,
        };
        self.cue = Some((cue, now + after));
        self.until = now + after + long;
    }

    pub fn lives(&mut self, t: f64, dt: f64, voice: f64, to: &mut Look) {
        let (cue, since) = self.cue.map_or((None, 0.0), |(cue, began)| (Some(cue).filter(|_| t >= began && self.until > t), t - began));
        let left = self.until - t;
        let much = |own: Cue| if cue == Some(own) { smooth(0.0, 0.24, since) * smooth(0.0, 0.6, left) } else { 0.0 };
        let pulse = 0.5 + 0.5 * (17.0 * since + 0.5 * (6.0 * since).sin()).sin();
        let (laugh, anger, surprise, smile) = (much(Cue::Laugh), much(Cue::Angry), much(Cue::Surprise), much(Cue::Smile));
        let dances = cue == Some(Cue::Dance);
        follows(&mut self.zoom, if dances { smooth(0.0, 0.92, since) * smooth(0.0, 1.0, left) } else { 0.0 }, dt, 0.085);
        if dances || self.zoom > 0.001 {
            self.beat += dt * std::f64::consts::TAU * 1.85;
        } else {
            self.beat = 0.0;
        }
        let weight = smooth(0.35, 0.95, self.zoom);
        self.sway = weight * (self.beat / 2.0).sin();
        self.bounce = weight * (0.5 - 0.5 * self.beat.cos());
        follows(&mut self.laugh, laugh * pulse, dt, 0.055);
        if self.laugh < 0.0001 {
            self.laugh = 0.0;
        }
        follows(&mut self.tension, anger, dt, 0.09);
        to.smile = (to.smile + 0.26 * smile + 0.29 * laugh + 0.16 * weight) * (1.0 - anger);
        to.angry += anger * 0.88;
        to.frown += anger * 0.34;
        to.brow[0] += surprise * 0.46 + 0.12 * smile;
        to.brow[1] += surprise * 0.4 + 0.07 * laugh;
        let squint = (0.29 + pulse * 0.22) * laugh + 0.13 * smile + 0.17 * anger;
        for own in &mut to.blink {
            *own += (1.0 - *own) * squint;
        }
        // Words come before a laugh.
        let quiet = 1.0 - (voice * 3.0).min(1.0);
        to.open += quiet * (0.09 * surprise + (0.055 + 0.105 * pulse) * laugh);
        to.oo += quiet * 0.18 * surprise;
    }
}

struct Arm {
    step: f32,
    shrug: f32,
    protract: f32,
    raise: f32,
    flex: f32,
    curl: f32,
    pronation: f32,
    wrist: f32,
    turn: [[f32; 3]; 3],
    pitch: (f32, f32),
}

fn soft(low: f32, high: f32, own: f32) -> f32 {
    let t = ((own - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn times(turn: &[[f32; 3]; 3], own: [f32; 3]) -> [f32; 3] {
    turn.map(|row| row[0] * own[0] + row[1] * own[1] + row[2] * own[2])
}

impl std::fmt::Debug for Portrait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Portrait({} points)", self.x.len())
    }
}

impl Portrait {
    /// `None` when the file is not a portrait.
    pub fn read(bytes: &[u8]) -> Option<Rc<Portrait>> {
        let mut bytes = Bytes(bytes);
        let many = bytes.count()?;
        let mut parts = [0; 6];
        for own in &mut parts {
            *own = bytes.count()?;
        }
        let [neck, hair, eyes] = [parts[0]..parts[1], parts[2]..parts[3], parts[4]..parts[5]];
        let mut columns = Vec::with_capacity(12);
        for _ in 0..12 {
            columns.push(bytes.many(many)?);
        }
        let edges = bytes.edges(many)?;
        let flesh = bytes.count()?;
        let body = (0..flesh)
            .map(|_| {
                let mut own = [0.0f32; 8];
                for own in &mut own {
                    *own = f32::from(bytes.whole()?);
                }
                let [x, y, z, faces, arm, nx, ny, nz] = own;
                Some(Flesh { at: [x / 1e4, y / 1e4, z / 1e4], normal: [nx / 100.0, ny / 100.0, nz / 100.0], faces: faces / 100.0, arm: (arm / 100.0).max(0.0), hair: arm < 0.0 })
            })
            .collect::<Option<Vec<_>>>()?;
        let wires = bytes.edges(flesh)?;
        let front = bytes.count()?.min(wires.len());
        if many + flesh > usize::from(u16::MAX) {
            return None;
        }
        let moved = |own: &Edge| (own.0 + many as u16, own.1 + many as u16, own.2);
        // So near only the shoulders are in sight.
        let shoulders = wires[..front].iter().filter(|own| body[usize::from(own.0)].at[1].max(body[usize::from(own.1)].at[1]) > 1.28);
        let near = edges.iter().copied().chain(shoulders.map(moved)).collect();
        let back = edges.len() + front;
        let whole = edges.into_iter().chain(wires.iter().map(moved)).collect();

        let mut columns = columns.into_iter();
        let mut next = || columns.next().expect("there are twelve");
        let [x, y, z, depth, mut faces, nose, low, opens, purses, shuts, corner, raised] = std::array::from_fn(|_| next());
        let bell = |own: f32, wide: f32| (-(own / wide).powi(2)).exp();
        let mut own = Portrait {
            jaw: vec![0.0; many],
            cheek: vec![0.0; many],
            brow: vec![0.0; many],
            lip: vec![0.0; many],
            head: vec![1.0; many],
            nose: nose.into_iter().map(|own| (1.0 - own) / 0.12).collect(),
            faces: { faces.extend(body.iter().map(|own| own.faces)); faces },
            x, y, z, depth, low, opens, purses, shuts, corner, eyes, body, near, whole, back,
        };
        // Hair and neck lie over the skin; no lip or eyelid may carry them.
        for at in 0..many {
            let (x, y, z) = (own.x[at], own.y[at], own.z[at]);
            let (is_neck, is_hair) = (neck.contains(&at), hair.contains(&at));
            if is_neck {
                own.head[at] = 0.7 * soft(-0.15, -0.07, y);
            } else if is_hair {
                own.head[at] = 0.25 + 0.75 * soft(-0.15, -0.045, y);
            }
            if is_neck || is_hair || own.eyes.contains(&at) {
                continue;
            }
            let side = (x + 0.002).abs();
            let front = soft(0.012, 0.058, z);
            own.jaw[at] = soft(0.047 - side * 0.35, 0.078, -y) * soft(0.005, 0.045, z);
            own.cheek[at] = front * bell(side - 0.039, 0.023) * bell(y + 0.012, 0.031);
            own.brow[at] = (raised[at] / 0.005).max(front * bell(side - 0.029, 0.029) * bell(y - 0.042, 0.016));
            own.lip[at] = front * bell(side, 0.025) * bell(y + 0.05, 0.013);
        }
        Some(Rc::new(own))
    }

    pub(super) fn points(&self) -> usize {
        self.x.len()
    }

    pub(super) fn many(&self) -> usize {
        self.x.len() + self.body.len()
    }

    pub(super) fn faces(&self) -> Vec<f32> {
        self.faces.clone()
    }

    pub(super) fn nose(&self, at: usize) -> f32 {
        self.nose.get(at).copied().unwrap_or(0.0)
    }

    pub(super) fn low(&self, at: usize) -> f32 {
        self.low.get(at).copied().unwrap_or(0.0)
    }

    pub(super) fn edges(&self, motion: &Motion) -> &[Edge] {
        if motion.zoom > 0.001 { &self.whole } else { &self.near }
    }

    /// The head as this look has it.
    pub(super) fn pose(&self, look: &Look, motion: &Motion, to: &mut Vec<f32>) {
        let of = |own: f64| own as f32;
        let open = of(3.65 * look.open + 0.55 * look.aa);
        let purse = of(3.6 * look.oo - 1.85 * look.ee);
        let smile = of(look.smile + look.interest * 0.09 - look.frown);
        let (oo, ee, ff, angry, interest) = (of(look.oo), of(look.ee), of(look.ff), of(look.angry), of(look.interest));
        let lift = smile * 2.3 + ee * 0.65;
        // The jaw turns around the ears; the face does not fall down with it.
        let (sin, cos) = (open * 0.113).sin_cos();
        let cos = cos - 1.0;
        let gaze = motion.gaze.map(of);
        to.clear();
        to.reserve(self.x.len() * 3);
        for at in 0..self.x.len() {
            let (x, y, z) = (self.x[at], self.y[at], self.z[at]);
            let side = usize::from(x >= -0.002);
            let sign = if side == 0 { -1.0 } else { 1.0 };
            let blink = of(look.blink[side]);
            let looks = if self.eyes.contains(&at) { 1.0 - blink } else { 0.0 };
            let brow = of(look.brow[side]) + interest * 0.15;
            let arch = brow * 0.015 - angry * 0.011 * (1.0 - soft(0.01, 0.045, x.abs()));
            let cheek = self.cheek[at] * lift;
            let corner = self.corner[at] * (smile * 2.6 + ee * 0.8);
            let (hinge, lip) = (self.jaw[at], self.lip[at]);
            to.push(x - purse * self.purses[at] + sign * (corner * 0.83 + cheek * 0.003) + looks * gaze[0] * 0.00245);
            to.push(
                y + hinge * (cos * y - sin * z) - (1.0 - hinge) * open * self.opens[at] + blink * self.shuts[at] + corner + arch * self.brow[at] + cheek * 0.006 + looks * gaze[1] * 0.00155
                    + lip * ff * if self.opens[at] > 0.0 { 0.009 } else { -0.004 },
            );
            to.push(z + hinge * (sin * y + cos * z) + lip * (0.017 * oo - 0.006 * ee - 0.005 * ff) + cheek * 0.005 + self.brow[at] * arch * 0.19);
        }
    }

    /// Puts all of it on the screen; `turn` is the head: to the side, down, tilted.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn place(&self, motion: &Motion, turn: [f64; 3], middle: [f64; 2], size: f64, sight: Sight, points: &[f32], seen: &mut Seen) {
        let near = size * 9.5 * 0.9;
        let [wide, top, low] = motion.room;
        let far = (sight.high * (low - top) / 2.04).min(sight.wide * wide / 1.76);
        let size = near * (far / near).powf(motion.zoom);
        let [x, mut y] = middle;
        y += (sight.high * (top + low) * 0.5 - y - 0.71 * size) * motion.zoom;
        let [x, y] = self.stand(motion, [x, y], size, seen);
        let ([sy, sp, sr], [cy, cp, cr]) = (turn.map(|own| own.sin() as f32), turn.map(|own| own.cos() as f32));
        let (left, top, size) = (x as f32, y as f32, size as f32);
        for (at, own) in points.chunks_exact(3).enumerate() {
            let (x, y, z) = (own[0], own[1], own[2]);
            let (rx, rz) = (cy * x + sy * z, cy * z - sy * x);
            let ry = cp * y - sp * rz;
            let much = self.head[at];
            seen.x[at] = left + size * (x + much * (cr * rx - sr * ry - x));
            seen.y[at] = top - size * (y + much * (sr * rx + cr * ry - y));
            seen.near[at] = self.depth[at] + (z - self.z[at] + much * (sp * y + cp * rz - z)) / 0.105;
        }
    }

    fn arm(motion: &Motion, weight: f64, left: bool) -> Arm {
        use std::f64::consts::PI;
        let phase = motion.beat;
        let phrase = 0.5 - 0.5 * (phase / 8.0).cos();
        let long = (0.19f64.powi(2) + 1.0 + 0.124f64.powi(2)).sqrt();
        let [ax, ay, az] = [-0.19 / long, 1.0 / long, -0.124 / long];
        let beat = phase / 2.0 + if left { PI } else { 0.0 };
        // The shoulder goes first, then the forearm, and the hand comes last.
        let reach = 0.5 + 0.5 * (phase / 4.0 - 0.7).sin();
        let lift = 0.5 + 0.5 * (beat - 0.55).sin();
        let roll = weight * (0.32 + 0.58 * reach + 0.26 * (beat - 0.85).sin());
        let pitch = weight * (0.10 + 0.27 * (beat - 0.1).sin() + 0.12 * phrase);
        let (sin, cos) = roll.sin_cos();
        let k = 1.0 - cos;
        let of = |own: f64| (weight * own) as f32;
        Arm {
            step: of((-(beat - 0.48).sin()).max(0.0)),
            shrug: of(0.016 * lift + 0.008 * (beat + 0.14).sin()),
            protract: of(0.019 * (beat - 0.2).cos()),
            raise: of(0.13 + 0.55 * lift + 0.46 * reach),
            flex: of(0.96 + 0.39 * (beat - 1.24).sin() + 0.29 * phrase - 0.24 * (phase / 4.0 - 0.9).sin()),
            curl: of(0.29 - 0.12 * (beat - 1.65).sin()),
            pronation: of(0.32 + 0.29 * (beat - 1.48).sin()),
            wrist: of(0.15 * (beat - 1.84).sin() - 0.12),
            // Around the line from the shoulder to the elbow.
            turn: [
                [cos + ax * ax * k, ax * ay * k - az * sin, ax * az * k + ay * sin],
                [ay * ax * k + az * sin, cos + ay * ay * k, ay * az * k - ax * sin],
                [az * ax * k - ay * sin, az * ay * k + ax * sin, cos + az * az * k],
            ]
            .map(|row| row.map(|own| own as f32)),
            pitch: (pitch.sin() as f32, pitch.cos() as f32),
        }
    }

    /// The body under the head; gives back where the head is then.
    fn stand(&self, motion: &Motion, middle: [f64; 2], size: f64, seen: &mut Seen) -> [f64; 2] {
        let weight = smooth(0.35, 0.95, motion.zoom);
        let phase = motion.beat;
        let drop = 0.046 * motion.bounce;
        let hip = (0.085 * motion.sway) as f32;
        let shoulders = 0.047 * weight * (phase / 2.0 - 0.65).sin();
        let twist = (0.24 * weight * (phase / 2.0 + 0.5).sin()) as f32;
        let head = [shoulders + 0.022 * weight * (phase - 0.4).sin(), -drop + 0.007 * motion.laugh];
        let whole = motion.zoom > 0.001;
        let base = self.x.len();
        let moves = weight > 0.0 || motion.laugh > 0.0;
        let arms = moves.then(|| [Portrait::arm(motion, weight, true), Portrait::arm(motion, weight, false)]);
        let (much, shoulders, drop) = (weight as f32, shoulders as f32, drop as f32);
        let (bounce, laugh, sway) = (motion.bounce as f32, motion.laugh as f32, motion.sway as f32);
        let (left, top, scale) = (middle[0] as f32, middle[1] as f32, size as f32);
        for (nth, own) in self.body.iter().enumerate() {
            let [mut x, mut y, mut z] = own.at;
            if !whole && y < 1.2 {
                continue;
            }
            let at = nth + base;
            if own.arm > 0.0 && weight == 0.0 {
                seen.faces[at] = own.faces;
            }
            if let Some(arms) = &arms {
                let side = if x < 0.0 { -1.0 } else { 1.0 };
                let arm = &arms[usize::from(x >= 0.0)];
                let leg = (1.0 - own.arm) * (1.0 - soft(0.83, 1.04, y));
                let planted = if own.arm > 0.0 || own.hair { 1.0 } else { soft(0.12, 0.94, y) };
                let knee = 1.0 - soft(0.0, 0.43, (y - 0.53).abs());
                let spine = if own.hair { 1.0 } else { soft(0.97, 1.43, y + own.arm * 0.65) };
                let turn = (2.0 * spine - 1.0) * twist * planted;
                if own.arm > 0.0 && weight > 0.0 {
                    [x, y, z] = self.reach(own, arm, side, turn, much, &mut seen.faces[at]);
                }
                let turned = x * turn.cos() + z * turn.sin();
                z = z * turn.cos() - x * turn.sin();
                x = turned + planted * (hip + (shoulders - hip) * spine);
                x += side * leg * (0.068 * arm.step * (1.0 - planted) + 0.025 * knee * bounce);
                y += planted * (-drop + 0.007 * laugh * spine) + leg * (1.0 - planted) * 0.04 * arm.step + (1.0 - own.arm) * 0.011 * side * sway * (1.0 - spine) * planted;
                z += leg * knee * (0.085 * bounce + 0.042 * arm.step);
                let neck = soft(1.41, 1.49, own.at[1]) * (1.0 - own.arm);
                x += neck * (head[0] as f32 + own.at[0] - x);
                y += neck * (head[1] as f32 + own.at[1] - y);
            }
            seen.x[at] = left + scale * x;
            seen.y[at] = top - scale * (y - 1.634);
            seen.near[at] = z / 0.23;
        }
        [middle[0] + size * head[0], middle[1] - size * head[1]]
    }

    /// One point of an arm that dances. Every joint turns what hangs on it, so the
    /// bones stay as long as they are.
    fn reach(&self, own: &Flesh, arm: &Arm, side: f32, turn: f32, much: f32, faces: &mut f32) -> [f32; 3] {
        let [x, y, z] = own.at;
        let ((sw, cw), (se, ce), (sa, ca)) = ((arm.wrist * (1.0 - soft(0.984, 1.027, y))).sin_cos(), (arm.flex * (1.0 - soft(1.115, 1.187, y))).sin_cos(), (arm.raise * own.arm).sin_cos());
        let (sp, cp) = arm.pitch;
        let (sc, cc) = (arm.curl * (1.0 - soft(0.90, 0.936, y))).sin_cos();
        let (palm, finger) = (side * x - 0.245, y - 0.924);
        let hand = [palm * cc + finger * sc, finger * cc - palm * sc + 0.924 - 1.002];
        let (st, ct) = (arm.pronation * (1.0 - soft(1.002, 1.15, y))).sin_cos();
        let h = hand[1] * cw + (z - 0.027) * sw + 1.002 - 1.15;
        let deep = (z - 0.027) * cw - hand[1] * sw;
        let u = hand[0] * ct - deep * st + 0.245 - 0.162;
        let d = deep * ct + hand[0] * st + 0.027;
        let v = h * ce + d * se + 1.15 - 1.408;
        let w = d * ce - h * se + 0.032;
        let to = times(&arm.turn, [u, v, w]);
        let [out, up, front] = [u + own.arm * (to[0] - u), v + own.arm * (to[1] - v), w + own.arm * (to[2] - w)];
        let raised = out * sa + up * ca;
        let at = [
            side * (0.162 + out * ca - up * sa),
            1.408 + raised + own.arm * (raised * (cp - 1.0) + front * sp + arm.shrug),
            front - 0.032 + own.arm * (front * (cp - 1.0) - raised * sp + arm.protract),
        ];
        // Another side of the forearm looks at us now.
        let [nx, ny, nz] = own.normal;
        let hand = [side * nx * cc + ny * sc, ny * cc - side * nx * sc];
        let deep = nz * cw - hand[1] * sw;
        let up = hand[1] * cw + nz * sw;
        let depth = deep * ct + hand[0] * st;
        let [tx, ty, tz] = times(&arm.turn, [hand[0] * ct - deep * st, up * ce + depth * se, depth * ce - up * se]);
        let facing = tz * cp - (tx * sa + ty * ca) * sp;
        let visible = facing * turn.cos() - side * (tx * ca - ty * sa) * turn.sin();
        let blend = much * own.arm * (1.0 - 0.82 * soft(1.31, 1.41, y));
        *faces = own.faces + blend * (visible - own.faces);
        at
    }
}

/// What words ask it for (`own_words` false), or what its own words feel like. They
/// are read as words, so a dance somebody tells about is no order.
pub fn expression(says: &str, own_words: bool) -> Option<Cue> {
    let low = says.to_lowercase();
    if !own_words {
        let words: Vec<&str> = low.split(|own: char| !own.is_alphabetic() && own != '\'').filter(|own| !own.is_empty()).collect();
        return words.iter().enumerate().filter(|(at, _)| *at == 0 || !matches!(words[at - 1], "nie" | "don't")).find_map(|(_, word)| {
            Some(match *word {
                "przestań" | "stop" | "wystarczy" => Cue::Stop,
                "zatańcz" | "zatańczyć" | "tańcz" | "zatańczysz" | "dance" => Cue::Dance,
                "zaśmiej" | "roześmiej" | "śmiej" | "laugh" => Cue::Laugh,
                "zezłość" | "zdenerwuj" | "wkurz" | "złość" | "angry" => Cue::Angry,
                "uśmiechnij" | "smile" => Cue::Smile,
                "zdziw" | "zaskoczenie" | "surprised" => Cue::Surprise,
                _ => return None,
            })
        });
    }
    let has = |all: &[&str]| all.iter().any(|own| low.contains(own));
    let begins = |all: &[&str]| all.iter().any(|own| low.starts_with(own));
    if has(&["😂", "🤣"]) || laughs(&low) {
        Some(Cue::Laugh)
    } else if has(&["😡", "😠", "jestem zła", "jestem wściekła", "jestem zirytowana", "ale się zdenerwowałam"]) {
        Some(Cue::Angry)
    } else if has(&["😮", "😲"]) || begins(&["wow", "ojej", "niesamowite", "naprawdę?"]) {
        Some(Cue::Surprise)
    } else if has(&["😊", "😁", "🙂"]) || begins(&["super", "cieszę się", "świetnie", "dziękuję", "gratuluję", "brawo"]) {
        Some(Cue::Smile)
    } else {
        None
    }
}

/// „ha ha", „haha", „hehe".
fn laughs(low: &str) -> bool {
    let mut before = ' ';
    for (at, letter) in low.char_indices() {
        if letter == 'h' && !before.is_alphanumeric() {
            for (sound, gaps) in [("ha", true), ("he", false)] {
                let (mut left, mut many) = (&low[at..], 0);
                while let Some(rest) = left.strip_prefix(sound) {
                    many += 1;
                    left = if gaps { rest.trim_start_matches([' ', ',', '!', '-']) } else { rest };
                }
                if many > 1 {
                    return true;
                }
            }
        }
        before = letter;
    }
    false
}
