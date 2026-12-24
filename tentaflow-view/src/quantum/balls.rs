// =============================================================================
// File: tentaflow-view/src/quantum/balls.rs
// Purpose: One ball for each qubit with an arrow that is seen to turn, and one ball
//          for all of them with a mark for every state they can be found in.
// =============================================================================

use std::f64::consts::TAU;
use std::fmt::Write;
use std::rc::Rc;

use super::circuit::angle_says;
use super::turn::{between, long, Eye, Point};
use super::{hue, state};
use crate::data::Tone;
use crate::locale::Locale;
use crate::node::{boxed, text, Kind, Node, On, Phase, Place};
use crate::parts;
use crate::run::{Control, Cx};

const R: f64 = 46.0;
const FRAME_MS: u32 = 16;
const FRAMES: f64 = 26.0;
/// Below it the qubit has no state of its own: it is entangled, or not known.
const PURE: f64 = 0.99;
const TRAIL: usize = 28;

fn path<M: 'static>(class: &'static str, path: String) -> Node<M> {
    Node::new(Kind::Path, class).place(Place::Shape { path, seen: false })
}

/// Turns a ball by hand, or with the arrows.
fn turned<M: 'static>(node: Node<M>, wrap: impl Fn(Phase, f64, f64) -> M + Clone + 'static) -> Node<M> {
    let key = wrap.clone();
    node.attr("tabindex", "0").on(On::Drag, move |event| Some(wrap(event.phase, event.dx, event.dy))).on(On::Key, move |event| {
        let (x, y) = match event.text.as_str() {
            "ArrowLeft" => (-14.0, 0.0),
            "ArrowRight" => (14.0, 0.0),
            "ArrowUp" => (0.0, -14.0),
            "ArrowDown" => (0.0, 14.0),
            _ => return None,
        };
        Some(key(Phase::Cancel, x, y))
    })
}

/// The eye while a hand turns the ball.
#[derive(Default)]
struct Look {
    eye: Eye,
    held: Option<Eye>,
}

impl Look {
    fn update(&mut self, phase: Phase, dx: f64, dy: f64) -> bool {
        match phase {
            Phase::Start => self.held = Some(self.eye),
            Phase::Move => match self.held {
                Some(held) => self.eye = held.turned(dx / 90.0, dy / 90.0),
                None => return false,
            },
            Phase::End => return self.held.take().is_some(),
            // A key turns it by a step; a drag that was taken away stays where it is.
            Phase::Cancel if self.held.take().is_none() => self.eye = self.eye.turned(dx / 90.0, dy / 90.0),
            Phase::Cancel => {}
        }
        true
    }
}

#[derive(Clone, Debug)]
pub enum BallsMsg {
    Set(Rc<Vec<Point>>),
    Tick,
    Look { phase: Phase, dx: f64, dy: f64 },
}

pub struct Balls {
    locale: Locale,
    look: Look,
    from: Vec<Point>,
    to: Vec<Point>,
    now: Vec<Point>,
    trail: Vec<Vec<Point>>,
    frame: f64,
    runs: bool,
}

impl Balls {
    pub fn new(locale: Locale) -> Balls {
        Balls { locale, look: Look::default(), from: Vec::new(), to: Vec::new(), now: Vec::new(), trail: Vec::new(), frame: 0.0, runs: false }
    }

    fn ball(&self, nth: usize) -> Node<BallsMsg> {
        let (eye, to) = (self.look.eye, self.to[nth]);
        let (front, back) = eye.circle(R, |at| [at.cos(), at.sin(), 0.0]);
        let (side, behind) = eye.circle(R, |at| [0.0, at.cos(), at.sin()]);
        let end = eye.sees(self.now[nth]);
        let at = |own: Point| {
            let own = eye.sees(own);
            (own[0] * R, own[1] * R)
        };
        let axis = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].iter().fold(String::new(), |mut all, own| {
            let ((x, y), (a, b)) = (at(*own), at(own.map(|own| -own)));
            let _ = write!(all, "M{x:.1} {y:.1}L{a:.1} {b:.1}");
            all
        });
        let trail = self.trail[nth].iter().enumerate().fold(String::new(), |mut all, (nth, own)| {
            let (x, y) = at(*own);
            let _ = write!(all, "{}{x:.1} {y:.1}", if nth == 0 { 'M' } else { 'L' });
            all
        });
        let name = |own: Point, says: &'static str| {
            let (x, y) = at(own.map(|own| own * 1.24));
            text("tv-ball__axis", says).place(Place::X(x)).place(Place::Y(y))
        };
        let size = long(to).min(1.0);
        let pure = (1.0 + size * size) / 2.0 >= PURE;
        let one = ((1.0 - to[2]) / 2.0).clamp(0.0, 1.0);
        let chance = chance(&self.locale, one);
        let says = format!("q{nth}, {chance}{}", if pure { String::new() } else { format!(", {}", self.locale.t("q.tied")) });
        boxed("tv-ball")
            .key(nth as u64)
            .child(boxed("tv-ball__head").child(text("tv-ball__name", format!("q{nth}"))).maybe((!pure).then(|| parts::tag(Tone::Data(4), self.locale.t("q.tied").into()).key("tied").leaves(140))))
            .child(turned(
                boxed("tv-ball__in")
                    .attr("role", "img")
                    .attr("aria-label", says)
                    .child(
                        Node::new(Kind::Drawing, "tv-ball__drawing")
                            .attr("viewBox", "-60 -60 120 120")
                            .attr("aria-hidden", "true")
                            .child(path("tv-ball__back", back))
                            .child(path("tv-ball__back", behind))
                            .child(path("tv-ball__axes", axis))
                            .child(path("tv-ball__front", side))
                            .child(path("tv-ball__front", front))
                            .maybe((!trail.is_empty()).then(|| path("tv-ball__trail", trail).key("trail")))
                            .child(path("tv-ball__arrow", format!("M0 0L{:.1} {:.1}", end[0] * R, end[1] * R)).key("arrow")),
                    )
                    .child(boxed("tv-ball__end").key("end").place(Place::X(end[0] * R)).place(Place::Y(end[1] * R)).place(Place::Var("--near", format!("{:.2}", 0.82 + 0.18 * end[2]))))
                    .child(name([0.0, 0.0, 1.0], "0"))
                    .child(name([0.0, 0.0, -1.0], "1")),
                |phase, dx, dy| BallsMsg::Look { phase, dx, dy },
            ))
            .child(text("tv-ball__says", chance))
    }
}

fn chance(locale: &Locale, one: f64) -> String {
    locale.with("q.one", &[&format!("{}%", locale.number(one * 100.0, 0))])
}

impl Control for Balls {
    type Msg = BallsMsg;

    fn view(&self) -> Node<BallsMsg> {
        boxed("tv-balls").all((0..self.to.len()).map(|nth| self.ball(nth)))
    }

    fn update(&mut self, message: BallsMsg, cx: &mut Cx<BallsMsg>) {
        match message {
            BallsMsg::Set(all) => {
                if *all == self.to {
                    cx.draw = false;
                    return;
                }
                if all.len() != self.to.len() {
                    // Another register: nothing to turn from.
                    self.trail = vec![Vec::new(); all.len()];
                    (self.now, self.to, self.runs) = (all.to_vec(), all.to_vec(), false);
                    return;
                }
                (self.from, self.to, self.frame) = (self.now.clone(), all.to_vec(), 0.0);
                for (trail, (from, to)) in self.trail.iter_mut().zip(self.from.iter().zip(&self.to)) {
                    if long([0, 1, 2].map(|nth| from[nth] - to[nth])) > 1e-6 {
                        *trail = vec![*from];
                    }
                }
                if !std::mem::replace(&mut self.runs, true) {
                    cx.after(FRAME_MS, BallsMsg::Tick);
                }
            }
            BallsMsg::Tick => {
                if !self.runs {
                    cx.draw = false;
                    return;
                }
                self.frame += 1.0;
                let part = (self.frame / FRAMES).min(1.0);
                let eased = if part < 0.5 { 4.0 * part.powi(3) } else { 1.0 - (-2.0 * part + 2.0).powi(3) / 2.0 };
                for nth in 0..self.to.len() {
                    self.now[nth] = between(self.from[nth], self.to[nth], eased);
                    if self.from[nth] != self.to[nth] && self.trail[nth].len() < TRAIL {
                        self.trail[nth].push(self.now[nth]);
                    }
                }
                if part < 1.0 {
                    cx.after(FRAME_MS, BallsMsg::Tick);
                } else {
                    self.now.clone_from(&self.to);
                    self.runs = false;
                }
            }
            BallsMsg::Look { phase, dx, dy } => cx.draw = self.look.update(phase, dx, dy),
        }
    }
}

// ---- all of them at once --------------------------------------------------------

/// A state all qubits together can be found in: its number and what stands before
/// it, a complex number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub at: usize,
    pub re: f64,
    pub im: f64,
}

impl Part {
    pub fn share(&self) -> f64 {
        self.re * self.re + self.im * self.im
    }

    pub fn phase(&self) -> f64 {
        self.im.atan2(self.re)
    }
}

#[derive(Clone, Debug)]
pub enum CloudMsg {
    Set { wires: usize, parts: Rc<Vec<Part>> },
    Look { phase: Phase, dx: f64, dy: f64 },
}

const MARKS: usize = 64;
const NAMES: usize = 10;
const WIDE: f64 = 84.0;

pub struct Cloud {
    locale: Locale,
    look: Look,
    wires: usize,
    parts: Vec<Part>,
    left: usize,
}

/// The more ones, the lower; those with as many of them stand around the ball.
fn seat(at: usize, wires: usize) -> Point {
    let ones = at.count_ones() as usize;
    let up = 1.0 - 2.0 * ones as f64 / wires.max(1) as f64;
    // How many with as many ones come before it, and how many there are.
    let choose = |from: usize, take: usize| (0..take).fold(1usize, |all, nth| if from < take { 0 } else { all * (from - nth) / (nth + 1) });
    let mut nth = 0;
    let mut left = ones;
    for bit in (0..wires).rev() {
        if at >> bit & 1 == 1 {
            nth += choose(bit, left);
            left -= 1;
        }
    }
    let around = nth as f64 / choose(wires, ones).max(1) as f64 * TAU;
    let wide = (1.0 - up * up).max(0.0).sqrt();
    [around.cos() * wide, around.sin() * wide, up]
}

impl Cloud {
    pub fn new(locale: Locale) -> Cloud {
        Cloud { locale, look: Look::default(), wires: 0, parts: Vec::new(), left: 0 }
    }
}

impl Control for Cloud {
    type Msg = CloudMsg;

    fn view(&self) -> Node<CloudMsg> {
        let eye = self.look.eye;
        let mut lines = Vec::new();
        for ones in 1..self.wires {
            let up = 1.0 - 2.0 * ones as f64 / self.wires as f64;
            let wide = (1.0 - up * up).sqrt();
            let (front, back) = eye.circle(WIDE, |at| [at.cos() * wide, at.sin() * wide, up]);
            lines.push(path("tv-ball__back", back));
            lines.push(path("tv-ball__front", front));
        }
        let mut marks = Vec::new();
        for (nth, own) in self.parts.iter().enumerate() {
            let [x, y, near] = eye.sees(seat(own.at, self.wires));
            let (name, share) = (state(own.at, self.wires), own.share());
            lines.push(path("tv-cloud__ray", format!("M0 0L{:.1} {:.1}", x * WIDE, y * WIDE)).key(own.at as u64).place(Place::Var("--hue", format!("{:.0}", hue(own.phase())))).place(Place::Var("--much", format!("{:.2}", 0.25 + share.sqrt() * 0.75))));
            let says = format!("{name}: {}%, {} {}", self.locale.number(share * 100.0, 1), self.locale.t("q.phase"), angle_says(own.phase()));
            marks.push(
                boxed(if near < 0.0 { "tv-cloud__mark is-behind" } else { "tv-cloud__mark" })
                    .key(own.at as u64)
                    .attr("role", "img")
                    .attr("title", says.clone())
                    .attr("aria-label", says)
                    .place(Place::X(x * WIDE))
                    .place(Place::Y(y * WIDE))
                    .place(Place::Var("--r", format!("{:.1}px", 3.5 + share.sqrt() * 11.0)))
                    .place(Place::Var("--hue", format!("{:.0}", hue(own.phase()))))
                    .leaves(200)
                    .maybe((nth < NAMES && share >= 0.03).then(|| text(if y > 0.55 { "tv-cloud__name is-low" } else { "tv-cloud__name" }, name).key("name").leaves(120))),
            );
        }
        let node = boxed("tv-cloud")
            .attr("role", "group")
            .attr("aria-label", self.locale.t("q.cloud"))
            .child(Node::new(Kind::Drawing, "tv-cloud__drawing").attr("viewBox", "-110 -110 220 220").attr("aria-hidden", "true").all(lines))
            .all(marks)
            .maybe((self.left > 0).then(|| text("tv-cloud__left", self.locale.with("q.left", &[&self.left.to_string()]))));
        turned(node, |phase, dx, dy| CloudMsg::Look { phase, dx, dy })
    }

    fn update(&mut self, message: CloudMsg, cx: &mut Cx<CloudMsg>) {
        match message {
            CloudMsg::Set { wires, parts } => {
                let mut all: Vec<Part> = parts.iter().copied().filter(|own| own.share() > 1e-6).collect();
                all.sort_by(|a, b| b.share().total_cmp(&a.share()).then(a.at.cmp(&b.at)));
                self.left = all.len().saturating_sub(MARKS);
                all.truncate(MARKS);
                (self.wires, self.parts) = (wires, all);
            }
            CloudMsg::Look { phase, dx, dy } => cx.draw = self.look.update(phase, dx, dy),
        }
    }
}
