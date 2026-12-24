// =============================================================================
// File: tentaflow-view/src/relations/mod.rs
// Purpose: What is tied with what: things as points, ties as lines. One thing is
//          chosen and shows its ties while the rest steps back; a thing is found
//          by name, a kind of things is put away, and a hand moves them apart.
// =============================================================================

mod layout;
mod view;

use std::collections::HashMap;
use std::rc::Rc;

use crate::data::{Tone, Value};
use crate::locale::{plain, Locale};
use crate::node::{Event, Node, Phase, Str};
use crate::plane::{Area, Plane, PlaneMsg};
use crate::run::{Control, Cx};
use layout::Body;

/// More things than this say nothing to anybody, and take too long to lay out.
const MOST: usize = 2000;
/// Pairs of things that are asked in one go, before the screen has a turn again.
const SLICE: usize = 4_000_000;
/// With more of them only the one in the hand moves.
const LIVELY: usize = 300;
/// How near a tie the pointer has to be, in pixels.
const REACH: f64 = 7.0;
/// Below it what is chosen is made larger.
const READS: f64 = 0.75;
/// Below this width the card of what is chosen lies at the bottom.
const NARROW: f64 = 640.0;
/// Room the card takes: on the right, or at the bottom.
const CARD: (f64, f64) = (288.0, 232.0);

/// A kind of things, with a colour of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Sort {
    pub id: Str,
    /// Of all of them: `Projekty`, and of one: `Projekt`.
    pub name: Str,
    pub one: Str,
    pub icon: &'static str,
}

impl Sort {
    pub fn new(id: impl Into<Str>, name: impl Into<Str>, one: impl Into<Str>, icon: &'static str) -> Sort {
        Sort { id: id.into(), name: name.into(), one: one.into(), icon }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thing {
    pub id: Str,
    pub name: Str,
    pub sort: Str,
    /// One sentence about it.
    pub about: Str,
    /// Something is wrong with it, or right; otherwise it has the colour of its kind.
    pub tone: Option<Tone>,
    /// Where it lies, for the layout that is not worked out.
    pub at: Option<(f64, f64)>,
}

impl Thing {
    pub fn new(id: impl Into<Str>, name: impl Into<Str>, sort: impl Into<Str>) -> Thing {
        Thing { id: id.into(), name: name.into(), sort: sort.into(), ..Thing::default() }
    }

    pub fn about(mut self, about: impl Into<Str>) -> Thing {
        self.about = about.into();
        self
    }

    pub fn tone(mut self, tone: Tone) -> Thing {
        self.tone = Some(tone);
        self
    }

    pub fn at(mut self, x: f64, y: f64) -> Thing {
        self.at = Some((x, y));
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tie {
    pub from: Str,
    pub to: Str,
    /// What ties them: `wspomina`, `prowadzi`.
    pub says: Str,
    /// 0 to 1; a stronger one is thicker.
    pub weight: f64,
    /// Nobody said so, it only looks like it.
    pub guessed: bool,
    /// It leads one way.
    pub leads: bool,
}

impl Tie {
    pub fn new(from: impl Into<Str>, to: impl Into<Str>, says: impl Into<Str>) -> Tie {
        Tie { from: from.into(), to: to.into(), says: says.into(), weight: 0.4, ..Tie::default() }
    }

    pub fn weight(mut self, weight: f64) -> Tie {
        self.weight = weight;
        self
    }

    pub fn guessed(mut self) -> Tie {
        self.guessed = true;
        self
    }

    pub fn leads(mut self) -> Tie {
        self.leads = true;
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// What belongs together lies together.
    #[default]
    Free,
    Rings,
    Layers,
    /// Where the things say they are.
    Fixed,
}

struct Line {
    from: usize,
    to: usize,
    /// The number of the tie, and how far it bends beside others of the same two.
    tie: usize,
    bend: f64,
}

#[derive(Clone, Debug)]
pub enum RelationsMsg {
    Set(Rc<(Vec<Thing>, Vec<Tie>)>),
    Plane(PlaneMsg),
    /// Goes on with laying out, if nothing else began since.
    Settle(u32),
    Choose(Str),
    /// Of the chosen one: shown by whoever owns the control.
    Open,
    Leave,
    /// The pointer is over a thing, or no longer.
    Over(Option<Str>),
    /// The pointer moves over the empty place.
    Moved { x: f64, y: f64 },
    Away,
    Pressed { x: f64, y: f64 },
    Carry { id: Str, event: Rc<Event> },
    Find(String),
    Next { back: bool },
    /// A kind is put away, or comes back.
    Turn(usize),
    /// How many ties away from the chosen one is still near; 0 is all.
    Near(usize),
    Shape(Shape),
    /// Everything is laid out anew.
    Anew,
    More,
    Shut,
    /// To the next thing that way.
    Step { x: f64, y: f64 },
}

pub struct Relations {
    locale: Locale,
    label: Str,
    sorts: Vec<Sort>,
    off: Vec<bool>,
    things: Vec<Thing>,
    /// `plain` names, for finding.
    names: Vec<String>,
    ties: Vec<Tie>,
    bodies: Vec<Body>,
    /// How far from the middle the rings are, when they stand in rings.
    rings: Vec<f64>,
    lines: Vec<Line>,
    near: Vec<Vec<usize>>,
    /// There were more of them.
    cut: usize,
    shape: Shape,
    heat: f64,
    turn: u32,
    plane: Plane,
    chosen: Option<usize>,
    /// Ties from the chosen one.
    far: Vec<Option<usize>>,
    reach: usize,
    over: Option<usize>,
    over_tie: Option<usize>,
    carried: Option<(usize, f64, f64)>,
    find: String,
    /// They come one after another, not only into sight.
    fresh: bool,
    more: bool,
    /// Where the bodies were before they were carried away from each other: a
    /// layout that is still going on is not shown.
    shown: bool,
}

impl Relations {
    pub fn new(locale: Locale, label: impl Into<Str>, sorts: impl IntoIterator<Item = Sort>) -> Relations {
        let sorts: Vec<Sort> = sorts.into_iter().collect();
        Relations {
            locale,
            label: label.into(),
            off: vec![false; sorts.len()],
            sorts,
            things: Vec::new(),
            names: Vec::new(),
            ties: Vec::new(),
            bodies: Vec::new(),
            rings: Vec::new(),
            lines: Vec::new(),
            near: Vec::new(),
            cut: 0,
            shape: Shape::Free,
            heat: 0.0,
            turn: 0,
            plane: Plane::new(0.32, 1.25),
            chosen: None,
            far: Vec::new(),
            reach: 1,
            over: None,
            over_tie: None,
            carried: None,
            find: String::new(),
            fresh: true,
            more: false,
            shown: false,
        }
    }

    pub fn shape(mut self, shape: Shape) -> Relations {
        self.shape = shape;
        self
    }

    pub fn chosen(&self) -> Option<&Thing> {
        self.chosen.map(|own| &self.things[own])
    }

    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn nth(&self, id: &str) -> Option<usize> {
        self.things.iter().position(|own| *own.id == *id)
    }

    fn sort_of(&self, nth: usize) -> Option<usize> {
        self.sorts.iter().position(|own| own.id == self.things[nth].sort)
    }

    fn is_off(&self, nth: usize) -> bool {
        self.sort_of(nth).is_some_and(|own| self.off[own])
    }

    fn tone(&self, nth: usize) -> Tone {
        self.things[nth].tone.unwrap_or_else(|| self.sort_of(nth).filter(|own| *own < 5).map_or(Tone::Plain, |own| Tone::Data(own as u8 + 1)))
    }

    /// Things the search finds; all of them when nothing is searched for.
    fn hits(&self) -> Vec<usize> {
        let find = plain(self.find.trim());
        (0..self.things.len()).filter(|own| !self.is_off(*own) && (find.is_empty() || self.names[*own].contains(&find))).collect()
    }

    fn set(&mut self, things: &[Thing], ties: &[Tie]) {
        let had: HashMap<Str, Body> = self.things.iter().map(|own| own.id.clone()).zip(std::mem::take(&mut self.bodies)).collect();
        let chosen = self.chosen().map(|own| own.id.clone());
        self.cut = things.len().saturating_sub(MOST);
        let mut place: HashMap<&str, usize> = HashMap::new();
        self.things.clear();
        for own in things.iter().take(MOST) {
            if !place.contains_key(own.id.as_ref()) {
                place.insert(&own.id, self.things.len());
                self.things.push(own.clone());
            }
        }
        self.names = self.things.iter().map(|own| plain(&own.name)).collect();
        self.ties.clear();
        self.lines.clear();
        self.near = vec![Vec::new(); self.things.len()];
        let mut pairs: HashMap<(usize, usize), usize> = HashMap::new();
        for own in ties {
            let (Some(from), Some(to)) = (place.get(own.from.as_ref()).copied(), place.get(own.to.as_ref()).copied()) else { continue };
            if from == to {
                continue;
            }
            let nth = pairs.entry((from.min(to), from.max(to))).or_default();
            if *nth == 0 {
                self.near[from].push(to);
                self.near[to].push(from);
            }
            // The second one of the same two bends to one side, the third to the other.
            let bend = if *nth % 2 == 0 { -1.0 } else { 1.0 } * (*nth as f64 / 2.0).ceil() * if from < to { 30.0 } else { -30.0 };
            *nth += 1;
            self.lines.push(Line { from, to, tie: self.ties.len(), bend });
            self.ties.push(own.clone());
        }
        let r = |own: usize| (8.5 + 2.4 * (self.near[own].len() as f64).sqrt()).min(23.0);
        let many = self.things.len();
        self.bodies = (0..many)
            .map(|own| {
                let name = &self.things[own].id;
                let r = r(own);
                match had.get(name) {
                    Some(body) => body.clone().sized(r),
                    None => {
                        let beside = self.near[own].iter().find_map(|other| had.get(&self.things[*other].id));
                        beside.map_or_else(|| Body::new(name, many, r), |other| Body::beside(name, other, r))
                    }
                }
            })
            .collect();
        self.chosen = chosen.and_then(|id| self.nth(&id));
        (self.over, self.over_tie, self.carried) = (None, None, None);
        self.reckon();
        // A few new ones find a place among the others; a new map begins anew.
        let known = self.things.iter().filter(|own| had.contains_key(&own.id)).count();
        let same = known * 2 > many;
        self.heat = if same { 0.45 } else { 1.0 };
        self.shown &= same;
        if !same {
            self.plane.update(PlaneMsg::Fit);
        }
    }

    fn reckon(&mut self) {
        self.far = self.chosen.map_or_else(Vec::new, |own| layout::ways(own, &self.near));
    }

    /// Lays them out, as far as one go allows.
    fn settle(&mut self, cx: &mut Cx<RelationsMsg>) {
        match self.shape {
            Shape::Free => {
                let ties: Vec<(usize, usize)> = self.lines.iter().filter(|own| own.bend == 0.0).map(|own| (own.from, own.to)).collect();
                let (wide, high) = self.plane.size();
                let flat = if high > 0.0 { (wide / high).clamp(0.6, 2.2) } else { 1.4 };
                let many = self.things.len();
                for _ in 0..(SLICE / (many * many / 2).max(1)).max(1) {
                    if self.heat == 0.0 {
                        break;
                    }
                    layout::step(&mut self.bodies, &ties, &mut self.heat, flat);
                }
            }
            Shape::Rings => self.rings = layout::rings(&mut self.bodies, &self.near),
            Shape::Layers => {
                // Those that lead say who is above. When hardly any does, whoever
                // was tied to something stands above it.
                let led = self.lines.iter().filter(|own| self.ties[own.tie].leads).count();
                let led: Vec<(usize, usize)> = self.lines.iter().filter(|own| led * 2 < self.lines.len() || self.ties[own.tie].leads).map(|own| (own.from, own.to)).collect();
                layout::layers(&mut self.bodies, &self.near, &led);
            }
            Shape::Fixed => {
                for (own, thing) in self.bodies.iter_mut().zip(&self.things) {
                    if let Some((x, y)) = thing.at.filter(|_| !own.held) {
                        (own.x, own.y) = (x, y);
                    }
                }
            }
        }
        if self.shape != Shape::Free {
            self.heat = 0.0;
        }
        if self.heat > 0.0 {
            cx.after(0, RelationsMsg::Settle(self.turn));
            return;
        }
        self.shown = true;
        self.measure();
    }

    fn measure(&mut self) {
        let all = self.bodies.iter().map(|own| Area::new(own.x - own.r - 26.0, own.y - own.r - 6.0, own.r * 2.0 + 52.0, own.r * 2.0 + 30.0)).fold(Area::NONE, Area::join);
        self.plane.lay(all, None);
    }

    fn begin(&mut self, heat: f64, cx: &mut Cx<RelationsMsg>) {
        self.heat = heat;
        self.turn += 1;
        self.settle(cx);
    }

    /// Room for the card of what is chosen.
    fn cover(&mut self) {
        let (wide, _) = self.plane.size();
        let room = if self.chosen.is_none() {
            (0.0, 0.0)
        } else if wide < NARROW {
            (0.0, CARD.1)
        } else {
            (CARD.0, 0.0)
        };
        self.plane.cover(room.0, room.1);
    }

    fn choose(&mut self, own: usize, cx: &mut Cx<RelationsMsg>) {
        if self.chosen != Some(own) {
            self.chosen = Some(own);
            self.reckon();
            cx.emit("choose", vec![("id".into(), Value::Text(self.things[own].id.clone()))]);
        }
        self.cover();
        let body = &self.bodies[own];
        let room = body.r + 34.0 / self.plane.zoom();
        self.plane.bring(Area::new(body.x - room, body.y - room, room * 2.0, room * 2.0), READS);
    }

    fn leave(&mut self, cx: &mut Cx<RelationsMsg>) {
        if self.chosen.take().is_some() {
            self.reckon();
            self.cover();
            cx.emit("leave", Vec::new());
        }
    }

    /// The tie under a point of the window.
    fn tie_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) = self.plane.under(x, y);
        let reach = REACH / self.plane.zoom();
        let far = |own: &Line| {
            let (a, b) = (&self.bodies[own.from], &self.bodies[own.to]);
            let middle = view::middle(a, b, own.bend);
            let part = |ax: f64, ay: f64, bx: f64, by: f64| {
                let (dx, dy) = (bx - ax, by - ay);
                let share = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.0, 1.0);
                (x - ax - dx * share).hypot(y - ay - dy * share)
            };
            part(a.x, a.y, middle.0, middle.1).min(part(middle.0, middle.1, b.x, b.y))
        };
        let seen = |own: &Line| !self.is_off(own.from) && !self.is_off(own.to);
        self.lines.iter().enumerate().filter(|own| seen(own.1)).map(|(nth, own)| (nth, far(own))).filter(|own| own.1 <= reach).min_by(|a, b| a.1.total_cmp(&b.1)).map(|own| own.0)
    }

    fn carry(&mut self, own: usize, event: &Event, cx: &mut Cx<RelationsMsg>) {
        match event.phase {
            Phase::Start => {
                self.carried = Some((own, self.bodies[own].x, self.bodies[own].y));
                self.plane.stay();
                self.bodies[own].held = true;
                self.over = Some(own);
            }
            Phase::Move => {
                let Some((own, x, y)) = self.carried else { return };
                let zoom = self.plane.zoom();
                (self.bodies[own].x, self.bodies[own].y) = (x + event.dx / zoom, y + event.dy / zoom);
                self.nudge(2);
            }
            Phase::End | Phase::Cancel => {
                let Some((own, x, y)) = self.carried.take() else { return };
                if event.phase == Phase::Cancel {
                    let body = &mut self.bodies[own];
                    (body.x, body.y, body.held) = (x, y, false);
                }
                self.over = None;
                self.nudge(24);
                self.measure();
                cx.emit("moved", vec![("id".into(), Value::Text(self.things[own].id.clone())), ("x".into(), Value::Number(self.bodies[own].x.round())), ("y".into(), Value::Number(self.bodies[own].y.round()))]);
            }
        }
    }

    /// The others make room for what a hand moves.
    fn nudge(&mut self, steps: usize) {
        if self.shape != Shape::Free || self.things.len() > LIVELY {
            return;
        }
        let ties: Vec<(usize, usize)> = self.lines.iter().filter(|own| own.bend == 0.0).map(|own| (own.from, own.to)).collect();
        for _ in 0..steps {
            let mut heat = 0.22;
            layout::step(&mut self.bodies, &ties, &mut heat, 1.0);
        }
    }

    /// The nearest thing in that direction; one that lies a bit aside is further.
    fn beside(&self, x: f64, y: f64) -> Option<usize> {
        let Some(own) = self.chosen else { return self.hits().into_iter().max_by_key(|own| (self.near[*own].len(), std::cmp::Reverse(*own))) };
        let from = &self.bodies[own];
        let cost = |other: usize| {
            let (dx, dy) = (self.bodies[other].x - from.x, self.bodies[other].y - from.y);
            let (ahead, aside) = (dx * x + dy * y, (dx * y - dy * x).abs());
            (ahead > 1.0 && aside < ahead * 2.0).then_some(ahead + aside * 1.6)
        };
        (0..self.things.len()).filter(|other| *other != own && !self.is_off(*other)).filter_map(|other| cost(other).map(|cost| (other, cost))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|own| own.0)
    }
}

impl Control for Relations {
    type Msg = RelationsMsg;

    fn view(&self) -> Node<RelationsMsg> {
        self.draw()
    }

    fn update(&mut self, message: RelationsMsg, cx: &mut Cx<RelationsMsg>) {
        match message {
            RelationsMsg::Set(all) => {
                self.set(&all.0, &all.1);
                self.cover();
                self.fresh = true;
                // How it lies depends on the window, which is not known at first.
                if self.plane.size().0 > 0.0 {
                    self.begin(self.heat, cx);
                }
            }
            RelationsMsg::Plane(message) => {
                let first = self.plane.size().0 == 0.0;
                cx.draw = self.plane.update(message);
                if cx.draw {
                    self.cover();
                    if first && !self.things.is_empty() {
                        self.begin(self.heat, cx);
                    } else {
                        self.fresh = false;
                    }
                }
            }
            RelationsMsg::Settle(turn) => {
                if turn != self.turn || self.heat == 0.0 {
                    cx.draw = false;
                    return;
                }
                self.settle(cx);
                cx.draw = self.heat == 0.0;
            }
            RelationsMsg::Choose(id) => match self.nth(&id) {
                Some(own) => {
                    self.fresh = false;
                    // From the card the keyboard goes to the thing itself.
                    if self.chosen.is_some() && self.chosen != Some(own) {
                        cx.focus(view::key(&id));
                    }
                    self.choose(own, cx);
                }
                None => cx.draw = false,
            },
            RelationsMsg::Open => {
                cx.draw = false;
                if let Some(own) = self.chosen() {
                    cx.emit("open", vec![("id".into(), Value::Text(own.id.clone()))]);
                }
            }
            RelationsMsg::Leave => self.leave(cx),
            RelationsMsg::Over(id) => {
                let own = id.and_then(|id| self.nth(&id));
                cx.draw = self.carried.is_none() && (own != self.over || self.over_tie.is_some());
                if cx.draw {
                    (self.over, self.over_tie) = (own, None);
                }
            }
            RelationsMsg::Moved { x, y } => {
                let tie = if self.over.is_none() && self.carried.is_none() && !self.plane.is_held() { self.tie_at(x, y) } else { None };
                cx.draw = tie != self.over_tie;
                self.over_tie = tie;
            }
            RelationsMsg::Away => cx.draw = self.over_tie.take().is_some(),
            RelationsMsg::Pressed { x, y } => match self.tie_at(x, y) {
                Some(line) => {
                    let tie = &self.ties[self.lines[line].tie];
                    cx.emit("tie", vec![("from".into(), Value::Text(tie.from.clone())), ("to".into(), Value::Text(tie.to.clone()))]);
                    self.over_tie = Some(line);
                }
                None => self.leave(cx),
            },
            RelationsMsg::Carry { id, event } => match self.nth(&id) {
                Some(own) => {
                    self.fresh = false;
                    self.carry(own, &event, cx);
                }
                None => cx.draw = false,
            },
            RelationsMsg::Find(says) => {
                self.find = says;
                self.fresh = false;
                if self.hits().is_empty() || self.find.trim().is_empty() {
                    return;
                }
                // All that is found comes into sight, no larger than it was.
                let found = self.hits().iter().map(|own| (self.bodies[*own].x, self.bodies[*own].y)).fold(Area::NONE, |all, (x, y)| all.join(Area::new(x - 60.0, y - 40.0, 120.0, 90.0)));
                if self.hits().len() < 12 {
                    self.plane.bring(found, 0.0);
                }
            }
            RelationsMsg::Next { back } => {
                let hits = self.hits();
                if hits.is_empty() || self.find.trim().is_empty() {
                    cx.draw = false;
                    return;
                }
                let next = match self.chosen.and_then(|own| hits.iter().position(|hit| *hit == own)) {
                    Some(at) => (at + if back { hits.len() - 1 } else { 1 }) % hits.len(),
                    None => 0,
                };
                self.choose(hits[next], cx);
            }
            RelationsMsg::Turn(sort) => {
                if let Some(off) = self.off.get_mut(sort) {
                    *off = !*off;
                }
                self.fresh = true;
                if self.chosen.is_some_and(|own| self.is_off(own)) {
                    self.leave(cx);
                }
            }
            RelationsMsg::Near(reach) => self.reach = reach,
            RelationsMsg::Shape(shape) => {
                self.more = false;
                if self.shape != shape {
                    self.shape = shape;
                    self.anew(cx);
                }
            }
            RelationsMsg::Anew => {
                self.more = false;
                self.anew(cx);
            }
            RelationsMsg::More => self.more = !self.more,
            RelationsMsg::Shut => self.more = false,
            RelationsMsg::Step { x, y } => match self.beside(x, y) {
                Some(own) => {
                    self.fresh = false;
                    cx.focus(view::key(&self.things[own].id));
                    self.choose(own, cx);
                }
                None => cx.draw = false,
            },
        }
    }
}

impl Relations {
    fn anew(&mut self, cx: &mut Cx<RelationsMsg>) {
        for own in &mut self.bodies {
            own.held = false;
        }
        self.plane.update(PlaneMsg::Fit);
        self.begin(1.0, cx);
    }
}
