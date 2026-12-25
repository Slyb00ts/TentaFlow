// =============================================================================
// File: tentaflow-view/src/org/mod.rs
// Purpose: Who answers to whom: people or units as cards under each other. A
//          branch is folded with its number of people, somebody is found by name,
//          and a card is given to somebody else by a hand or from its card. Where
//          there is little room the same is a list.
// =============================================================================

mod layout;
mod view;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::data::{Tone, Value};
use crate::locale::{plain, Locale};
use crate::node::{Event, Node, Phase, Str};
use crate::plane::{Area, Plane, PlaneMsg};
use crate::run::{Control, Cx, Effect};
use crate::toasts::Say;
use layout::{Card, Laid};

const WIDE: f64 = 214.0;
const HIGH: f64 = 52.0;
/// More of them than this begin folded below the second row.
const FOLDS: usize = 40;
const READS: f64 = 0.7;
const NARROW: f64 = 640.0;
/// Room the card of the chosen one takes: on the right, or at the bottom.
const CARD: (f64, f64) = (288.0, 232.0);
/// The small map in the corner, with what is around it.
const SMALL: f64 = 108.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Post {
    pub id: Str,
    /// Whom they answer to; nobody is at the top.
    pub under: Option<Str>,
    /// Empty: nobody is there yet.
    pub name: Str,
    pub role: Str,
    /// The unit; it gives the colour.
    pub unit: Str,
    /// Helps the one above and leads nobody: a secretary, an adviser.
    pub helps: bool,
    /// What is to be known at first sight: `Nieobecna do 3 stycznia`.
    pub marks: Vec<(Tone, Str)>,
    /// A unit instead of a person, with so many people, those further down too.
    pub people: Option<usize>,
    pub team: Option<Team>,
    /// Not yet as it was: a plan or a draft changed it.
    pub changed: bool,
}

/// What a card of a unit shows besides its name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Team {
    /// Who leads it and as whom; without a name nobody does.
    pub lead: (Str, Str),
    /// Those who are in it, the first of them at least.
    pub faces: Vec<Str>,
    pub vacant: usize,
}

impl Team {
    /// Empty places besides the one of the lead.
    fn empty(&self) -> usize {
        self.vacant.saturating_sub(usize::from(self.lead.0.is_empty()))
    }

    fn has_faces(&self) -> bool {
        !self.faces.is_empty() || self.empty() > 0
    }
}

/// What can be done with a card. The owner hears `act` with its name.
#[derive(Clone, Debug, PartialEq)]
pub struct Act {
    pub id: Str,
    pub label: Str,
    pub icon: &'static str,
}

impl Act {
    pub fn new(id: impl Into<Str>, label: impl Into<Str>, icon: &'static str) -> Act {
        Act { id: id.into(), label: label.into(), icon }
    }
}

impl Post {
    pub fn new(id: impl Into<Str>, under: Option<&str>, name: impl Into<Str>, role: impl Into<Str>, unit: impl Into<Str>) -> Post {
        Post { id: id.into(), under: under.map(Into::into), name: name.into(), role: role.into(), unit: unit.into(), ..Post::default() }
    }

    pub fn helps(mut self) -> Post {
        self.helps = true;
        self
    }

    pub fn mark(mut self, tone: Tone, says: impl Into<Str>) -> Post {
        self.marks.push((tone, says.into()));
        self
    }

    pub fn people(mut self, many: usize) -> Post {
        self.people = Some(many);
        self
    }

    pub fn team(mut self, team: Team) -> Post {
        self.team = Some(team);
        self
    }

    pub fn changed(mut self, changed: bool) -> Post {
        self.changed = changed;
        self
    }
}

/// Says why a card cannot go under another one.
pub type Rule = Rc<dyn Fn(&Post, &Post) -> Result<(), Str>>;
/// What can be done with this card, what is needed most often first.
pub type Acts = Rc<dyn Fn(&Post) -> Vec<Act>>;

#[derive(Clone, Debug)]
pub enum OrgMsg {
    Set(Rc<Vec<Post>>),
    Plane(PlaneMsg),
    Choose(Str),
    Open,
    Leave,
    Turn(Str),
    TurnAll(bool),
    Find(String),
    Next { back: bool },
    /// The drawing, or the list.
    List(bool),
    More,
    /// The same people another way: units, or everybody. The owner has them.
    Other(Str),
    /// Units with their names only.
    Brief,
    Shut,
    /// What else can be done with the chosen one.
    Acts,
    Act(Str),
    /// Along the branches: up, down, or to the ones beside.
    Step { x: i32, y: i32 },
    Drag { id: Str, event: Rc<Event> },
    Over(Option<Str>),
    /// The next chosen card is the new place of this one.
    Moves,
    Stays,
    /// Whoever owns the data does not agree.
    Back(Str),
}

struct Hand {
    own: usize,
    x: f64,
    y: f64,
    grip: (f64, f64),
}

pub struct Org {
    locale: Locale,
    label: Str,
    posts: Vec<Post>,
    names: Vec<String>,
    under: Vec<Vec<usize>>,
    over: Vec<Option<usize>>,
    /// Everybody below, not only those directly.
    below: Vec<usize>,
    units: Vec<Str>,
    shut: HashSet<Str>,
    laid: Laid,
    plane: Plane,
    chosen: Option<usize>,
    find: String,
    list: Option<bool>,
    brief: bool,
    more: bool,
    changes: bool,
    turns: (Vec<(Str, Str)>, usize),
    rule: Option<Rule>,
    can: Option<Acts>,
    quiet: bool,
    acts: bool,
    hand: Option<Hand>,
    /// The card something is held over, and what stands against it.
    target: Option<(usize, Result<(), Str>)>,
    moves: Option<usize>,
    had: Option<(Str, Option<Str>)>,
}

impl Org {
    pub fn new(locale: Locale, label: impl Into<Str>) -> Org {
        Org {
            locale,
            label: label.into(),
            posts: Vec::new(),
            names: Vec::new(),
            under: Vec::new(),
            over: Vec::new(),
            below: Vec::new(),
            units: Vec::new(),
            shut: HashSet::new(),
            laid: Laid { places: Vec::new(), ways: Vec::new() },
            plane: Plane::new(0.62, 1.0),
            chosen: None,
            find: String::new(),
            list: None,
            brief: false,
            more: false,
            changes: false,
            turns: (Vec::new(), 0),
            rule: None,
            can: None,
            quiet: false,
            acts: false,
            hand: None,
            target: None,
            moves: None,
            had: None,
        }
    }

    /// With these from the beginning.
    pub fn with(mut self, posts: &[Post]) -> Org {
        self.set(posts);
        self
    }

    /// Cards may be given to somebody else.
    pub fn changes(mut self) -> Org {
        self.changes = true;
        self
    }

    pub fn rule(mut self, rule: impl Fn(&Post, &Post) -> Result<(), Str> + 'static) -> Org {
        self.rule = Some(Rc::new(rule));
        self
    }

    pub fn can(mut self, can: impl Fn(&Post) -> Vec<Act> + 'static) -> Org {
        self.can = Some(Rc::new(can));
        self
    }

    /// The owner says beside the drawing who was chosen and what can be done.
    pub fn quiet(mut self) -> Org {
        self.quiet = true;
        self
    }

    /// Other ways to see the same, by their names, and which of them this is.
    pub fn turns(mut self, all: &[(&str, &str)], now: usize) -> Org {
        self.turns = (all.iter().map(|(id, says)| (Str::from(*id), Str::from(*says))).collect(), now);
        self
    }

    pub fn chosen(&self) -> Option<&Post> {
        self.chosen.map(|own| &self.posts[own])
    }

    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn nth(&self, id: &str) -> Option<usize> {
        self.posts.iter().position(|own| *own.id == *id)
    }

    fn is_narrow(&self) -> bool {
        let wide = self.plane.size().0;
        wide > 0.0 && wide < NARROW
    }

    fn is_list(&self) -> bool {
        self.list.unwrap_or_else(|| self.is_narrow())
    }

    fn is_shut(&self, own: usize) -> bool {
        !self.under[own].is_empty() && self.shut.contains(&self.posts[own].id)
    }

    fn tone(&self, own: usize) -> Tone {
        let unit = &self.posts[own].unit;
        self.units.iter().position(|other| other == unit).map_or(Tone::Plain, |nth| Tone::Data((nth % 5) as u8 + 1))
    }

    fn name(&self, own: usize) -> Str {
        let post = &self.posts[own];
        if post.name.is_empty() { self.t("org.nobody").into() } else { post.name.clone() }
    }

    /// Everybody above, from the nearest.
    fn way_up(&self, own: usize) -> Vec<usize> {
        std::iter::successors(self.over[own], |own| self.over[*own]).take(self.posts.len()).collect()
    }

    fn tops(&self) -> Vec<usize> {
        (0..self.posts.len()).filter(|own| self.over[*own].is_none()).collect()
    }

    fn hits(&self) -> Vec<usize> {
        let find = plain(self.find.trim());
        if find.is_empty() {
            return Vec::new();
        }
        self.in_order(false).into_iter().filter(|own| self.names[*own].contains(&find)).collect()
    }

    /// From the top down, each branch after the other.
    fn in_order(&self, seen: bool) -> Vec<usize> {
        let mut all = Vec::with_capacity(self.posts.len());
        let mut left: Vec<usize> = self.tops();
        left.reverse();
        while let Some(own) = left.pop() {
            all.push(own);
            if !(seen && self.is_shut(own)) {
                left.extend(self.under[own].iter().rev());
            }
        }
        all
    }

    fn set(&mut self, posts: &[Post]) {
        // Another company altogether starts anew.
        let known: HashSet<&Str> = self.posts.iter().map(|own| &own.id).collect();
        let first = posts.iter().filter(|own| known.contains(&own.id)).count() * 2 < posts.len();
        let chosen = self.chosen().map(|own| own.id.clone());
        self.posts = posts.to_vec();
        let nobody = self.t("org.nobody");
        // A place nobody has is found by the word for it.
        self.names = self.posts.iter().map(|own| plain(&format!("{}\u{1}{}\u{1}{}\u{1}{}", own.name, own.role, own.unit, if vacant(own) > 0 { nobody } else { "" }))).collect();
        self.tie();
        self.chosen = chosen.and_then(|id| self.nth(&id));
        (self.hand, self.target, self.moves) = (None, None, None);
        if first {
            self.plane.update(PlaneMsg::Fit);
            self.shut.clear();
        }
        if first && self.posts.len() > FOLDS {
            self.shut = (0..self.posts.len()).filter(|own| !self.under[*own].is_empty() && self.way_up(*own).len() >= 2).map(|own| self.posts[own].id.clone()).collect();
        }
        self.lay(None);
    }

    fn tie(&mut self) {
        let place: HashMap<Str, usize> = self.posts.iter().enumerate().map(|(nth, own)| (own.id.clone(), nth)).collect();
        let over: Vec<Option<usize>> = self.posts.iter().enumerate().map(|(nth, own)| own.under.as_ref().and_then(|id| place.get(id).copied()).filter(|over| *over != nth)).collect();
        // Two who answer to each other hang on nothing; the first of them is let go.
        self.over = over;
        for own in 0..self.posts.len() {
            let mut at = self.over[own];
            for _ in 0..self.posts.len() {
                match at {
                    Some(next) if next == own => {
                        self.over[own] = None;
                        break;
                    }
                    Some(next) => at = self.over[next],
                    None => break,
                }
            }
        }
        self.under = vec![Vec::new(); self.posts.len()];
        self.below = vec![0; self.posts.len()];
        self.units.clear();
        for own in 0..self.posts.len() {
            if let Some(over) = self.over[own] {
                self.under[over].push(own);
            }
            for over in self.way_up(own) {
                self.below[over] += 1;
            }
            let unit = &self.posts[own].unit;
            if !unit.is_empty() && !self.units.contains(unit) {
                self.units.push(unit.clone());
            }
        }
        for row in &mut self.under {
            row.sort_by_key(|own| !self.posts[*own].helps);
        }
    }

    fn high_of(&self, own: usize) -> f64 {
        let post = &self.posts[own];
        let two = |says: &Str, line: f64| if says.chars().count() > 26 { line } else { 0.0 };
        match self.team(own) {
            // What it is, its name, who leads it and the faces, with what is between them.
            Some(team) => 80.0 + two(&post.name, 16.0) + if team.has_faces() { 28.0 } else { 0.0 },
            // What they do takes a second line when it is long.
            None => HIGH + two(&post.role, 14.0),
        }
    }

    /// What is shown of a unit now.
    fn team(&self, own: usize) -> Option<&Team> {
        self.posts[own].team.as_ref().filter(|_| !self.brief)
    }

    /// `stays` does not move, whatever happens around it.
    fn lay(&mut self, stays: Option<usize>) {
        let had = stays.and_then(|own| self.laid.places.get(own).copied().flatten());
        if had.is_some() {
            self.plane.stay();
        }
        let cards: Vec<Card> = (0..self.posts.len())
            .map(|own| {
                let shown: &[usize] = if self.is_shut(own) { &[] } else { &self.under[own] };
                let helps = |own: &usize| self.posts[*own].helps && self.under[*own].is_empty();
                Card { wide: WIDE, high: self.high_of(own), after: if self.under[own].is_empty() { 10.0 } else { 20.0 }, under: shown.iter().copied().filter(|own| !helps(own)).collect(), aside: shown.iter().copied().filter(helps).collect() }
            })
            .collect();
        let tops = self.tops();
        self.laid = layout::lay(&tops, &cards);
        if let (Some((x, y)), Some(own)) = (had, stays) {
            if let Some((now_x, now_y)) = self.laid.places[own] {
                self.laid.shift(x - now_x, y - now_y);
            }
        }
        let all = (0..self.posts.len()).filter_map(|own| self.area(own)).fold(Area::NONE, Area::join);
        let start = tops.first().and_then(|own| self.laid.places[*own]);
        self.plane.lay(Area { y1: all.y1 + 14.0, ..all }, start);
    }

    fn area(&self, own: usize) -> Option<Area> {
        self.laid.places[own].map(|(x, y)| Area::new(x - WIDE / 2.0, y, WIDE, self.high_of(own)))
    }

    /// Everything above is unfolded, so that it can be seen.
    fn reveal(&mut self, own: usize) {
        let above = self.way_up(own);
        let had = self.shut.len();
        for over in above {
            self.shut.remove(&self.posts[over].id);
        }
        if self.shut.len() != had {
            self.lay(self.chosen.filter(|own| self.laid.places[*own].is_some()));
        }
    }

    fn cover(&mut self) {
        let room = if self.chosen.is_none() || self.is_list() {
            (0.0, 0.0)
        } else if self.quiet {
            // Only the small map lies over the drawing.
            (0.0, SMALL)
        } else if self.is_narrow() {
            (0.0, CARD.1)
        } else {
            (CARD.0, 0.0)
        };
        self.plane.cover(room.0, room.1);
    }

    fn choose(&mut self, own: usize, cx: &mut Cx<OrgMsg>) {
        self.reveal(own);
        if self.chosen != Some(own) {
            (self.chosen, self.acts) = (Some(own), false);
            cx.emit("choose", vec![("id".into(), Value::Text(self.posts[own].id.clone()))]);
        }
        self.cover();
        if self.is_list() {
            cx.effects.push(Effect::Reveal(view::key(&self.posts[own].id)));
        } else {
            self.bring(own);
        }
    }

    fn bring(&mut self, own: usize) {
        if let Some(area) = self.area(own) {
            self.plane.bring(area.grown(6.0), READS);
        }
    }

    fn turn(&mut self, own: usize) {
        let id = self.posts[own].id.clone();
        let opens = self.shut.remove(&id);
        if !opens {
            self.shut.insert(id);
            // Whoever was chosen in it is not seen any more.
            if self.chosen.is_some_and(|chosen| self.way_up(chosen).contains(&own)) {
                self.chosen = Some(own);
                self.cover();
            }
        }
        self.lay(Some(own));
        if opens {
            self.show(own);
        }
    }

    /// Brings somebody into the window with everybody directly below.
    fn show(&mut self, own: usize) {
        if self.is_list() {
            return;
        }
        let part = self.under[own].iter().filter_map(|own| self.area(*own)).fold(self.area(own).unwrap_or(Area::NONE), Area::join);
        // What cannot be seen whole is not chased.
        let (wide, high) = self.plane.size();
        if part.wide() * self.plane.zoom() < wide - 60.0 && part.high() * self.plane.zoom() < high - 60.0 {
            self.plane.bring(part, 0.0);
        }
    }

    /// Whether the first may answer to the second.
    fn may(&self, own: usize, to: usize) -> Result<(), Str> {
        if own == to || self.way_up(to).contains(&own) {
            return Err(self.t("org.own").into());
        }
        if self.over[own] == Some(to) {
            return Err(self.t("org.same").into());
        }
        self.rule.as_ref().map_or(Ok(()), |rule| rule(&self.posts[own], &self.posts[to]))
    }

    fn give(&mut self, own: usize, to: usize, cx: &mut Cx<OrgMsg>) {
        if let Err(why) = self.may(own, to) {
            cx.say(Say::new(Tone::Warn, why));
            return;
        }
        let (id, under) = (self.posts[own].id.clone(), self.posts[to].id.clone());
        cx.emit("move", vec![("id".into(), Value::Text(id.clone())), ("under".into(), Value::Text(under.clone()))]);
        self.had = Some((id, self.posts[own].under.replace(under)));
        self.again(to);
    }

    /// Somebody answers to somebody else now.
    fn again(&mut self, stays: usize) {
        let id = self.posts[stays].id.clone();
        self.shut.remove(&id);
        self.tie();
        self.lay(Some(stays));
        self.show(stays);
    }
}

/// How many places of this card nobody has.
fn vacant(post: &Post) -> usize {
    post.team.as_ref().map_or(usize::from(post.name.is_empty() && post.people.is_none()), |team| team.vacant)
}

impl Control for Org {
    type Msg = OrgMsg;

    fn view(&self) -> Node<OrgMsg> {
        self.draw()
    }

    fn update(&mut self, message: OrgMsg, cx: &mut Cx<OrgMsg>) {
        match message {
            OrgMsg::Set(posts) => self.set(&posts),
            OrgMsg::Plane(message) => {
                let (had, sized) = (self.is_list(), matches!(message, PlaneMsg::Sized(..)));
                cx.draw = self.plane.update(message);
                if had != self.is_list() {
                    self.cover();
                }
                // The window became smaller, for instance by what stands beside it now.
                if let Some(own) = self.chosen.filter(|_| sized && cx.draw && !self.is_list()) {
                    self.bring(own);
                }
            }
            OrgMsg::Choose(id) => {
                let Some(own) = self.nth(&id) else {
                    cx.draw = false;
                    return;
                };
                match self.moves.take() {
                    Some(moved) if moved != own => {
                        self.give(moved, own, cx);
                        self.choose(moved, cx);
                    }
                    Some(_) => {}
                    None if self.chosen == Some(own) && self.is_list() && !self.quiet => self.leave(cx),
                    None => self.choose(own, cx),
                }
            }
            OrgMsg::Open => {
                cx.draw = false;
                if let Some(own) = self.chosen() {
                    cx.emit("open", vec![("id".into(), Value::Text(own.id.clone()))]);
                }
            }
            OrgMsg::Leave => {
                if self.moves.take().is_none() {
                    self.leave(cx);
                }
            }
            OrgMsg::Turn(id) => match self.nth(&id) {
                Some(own) => self.turn(own),
                None => cx.draw = false,
            },
            OrgMsg::TurnAll(shut) => {
                self.more = false;
                self.shut = if shut { (0..self.posts.len()).filter(|own| !self.under[*own].is_empty() && self.over[*own].is_some()).map(|own| self.posts[own].id.clone()).collect() } else { HashSet::new() };
                self.plane.update(PlaneMsg::Fit);
                self.lay(None);
            }
            OrgMsg::Find(says) => self.find = says,
            OrgMsg::Next { back } => {
                let hits = self.hits();
                if hits.is_empty() {
                    cx.draw = false;
                    return;
                }
                let next = match self.chosen.and_then(|own| hits.iter().position(|hit| *hit == own)) {
                    Some(at) => (at + if back { hits.len() - 1 } else { 1 }) % hits.len(),
                    None => 0,
                };
                self.choose(hits[next], cx);
            }
            OrgMsg::List(list) => {
                self.list = Some(list);
                self.cover();
                if !list {
                    self.plane.update(PlaneMsg::Fit);
                    if let Some(area) = self.chosen.and_then(|own| self.area(own)) {
                        self.plane.bring(area.grown(6.0), READS);
                    }
                }
            }
            OrgMsg::More => self.more = !self.more,
            OrgMsg::Other(id) => {
                cx.draw = false;
                cx.emit("turn", vec![("id".into(), Value::Text(id))]);
            }
            OrgMsg::Brief => {
                (self.brief, self.more) = (!self.brief, false);
                self.plane.update(PlaneMsg::Fit);
                self.lay(None);
            }
            OrgMsg::Shut => (self.more, self.acts) = (false, false),
            OrgMsg::Acts => self.acts = !self.acts,
            OrgMsg::Act(what) => {
                self.acts = false;
                if let Some(own) = self.chosen() {
                    cx.emit("act", vec![("id".into(), Value::Text(own.id.clone())), ("what".into(), Value::Text(what))]);
                }
            }
            OrgMsg::Step { x, y } => self.step(x, y, cx),
            OrgMsg::Drag { id, event } => match self.nth(&id) {
                Some(own) => self.dragged(own, &event, cx),
                None => cx.draw = false,
            },
            OrgMsg::Over(id) => {
                let Some(hand) = &self.hand else {
                    cx.draw = false;
                    return;
                };
                let to = id.and_then(|id| self.nth(&id)).filter(|to| *to != hand.own);
                cx.draw = to != self.target.as_ref().map(|own| own.0);
                if cx.draw {
                    self.target = to.map(|to| (to, self.may(hand.own, to)));
                }
            }
            OrgMsg::Moves => (self.moves, self.acts) = (self.chosen, false),
            OrgMsg::Stays => self.moves = None,
            OrgMsg::Back(why) => {
                cx.say(Say::new(Tone::Warn, why));
                if let Some((own, under)) = self.had.take().and_then(|(id, under)| self.nth(&id).map(|own| (own, under))) {
                    self.posts[own].under = under;
                    self.again(self.over[own].unwrap_or(own));
                }
            }
        }
    }
}

impl Org {
    fn leave(&mut self, cx: &mut Cx<OrgMsg>) {
        if self.chosen.take().is_some() {
            self.cover();
            cx.emit("leave", Vec::new());
        }
    }

    /// In the drawing up is whoever stands above; in the list it is the row above.
    fn step(&mut self, x: i32, y: i32, cx: &mut Cx<OrgMsg>) {
        let next = match self.chosen {
            None => self.tops().first().copied(),
            Some(own) if self.is_list() => {
                let row = self.in_order(true);
                let at = row.iter().position(|other| *other == own).unwrap_or(0) as i32;
                match (x, y) {
                    (0, _) => row.get((at + y).clamp(0, row.len() as i32 - 1) as usize).copied(),
                    (1, _) if self.is_shut(own) => {
                        self.turn(own);
                        return;
                    }
                    (1, _) => self.under[own].first().copied(),
                    _ if !self.under[own].is_empty() && !self.is_shut(own) => {
                        self.turn(own);
                        return;
                    }
                    _ => self.over[own],
                }
            }
            Some(own) if y < 0 => self.over[own],
            Some(own) if y > 0 => {
                if self.is_shut(own) {
                    self.turn(own);
                    return;
                }
                self.under[own].first().copied()
            }
            Some(own) => {
                let tops = self.tops();
                let row = self.over[own].map_or(&tops, |over| &self.under[over]);
                row.iter().position(|other| *other == own).and_then(|at| row.get((at as i32 + x).max(0) as usize)).copied()
            }
        };
        match next.filter(|next| Some(*next) != self.chosen) {
            Some(next) => {
                self.choose(next, cx);
                cx.focus(view::key(&self.posts[next].id));
            }
            None => cx.draw = false,
        }
    }

    fn dragged(&mut self, own: usize, event: &Event, cx: &mut Cx<OrgMsg>) {
        match event.phase {
            Phase::Start => self.hand = Some(Hand { own, x: event.x - event.in_x, y: event.y - event.in_y, grip: (event.in_x, event.in_y) }),
            Phase::Move => {
                if let Some(hand) = &mut self.hand {
                    (hand.x, hand.y) = (event.x - hand.grip.0, event.y - hand.grip.1);
                }
            }
            Phase::End | Phase::Cancel => {
                let (hand, target) = (self.hand.take(), self.target.take());
                if let (Some(hand), Some((to, _)), Phase::End) = (hand, target, event.phase) {
                    self.give(hand.own, to, cx);
                }
            }
        }
    }
}
