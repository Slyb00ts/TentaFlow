// =============================================================================
// File: tentaflow-view/src/quantum/wires.rs
// Purpose: The circuit as lines with gates on them. Gates are carried from the
//          palette and from place to place, or put down with a press; the way
//          through it is walked step by step.
// =============================================================================

use std::rc::Rc;

use super::circuit::{angle, angle_says, Circuit, Does, Gate, Look, Mark, Op, Seat, GATES};
use crate::data::Value;
use crate::locale::Locale;
use crate::node::{boxed, text, Event, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Effect};

const LEFT: f64 = 50.0;
const COLUMN: f64 = 50.0;
const ROW: f64 = 46.0;
const SIZE: f64 = 34.0;
const TOP: f64 = 8.0;
/// From the last wire's row down to the bits.
const BITS: f64 = 16.0;
/// Room for what is carried after the last column.
const LEAST: usize = 6;
const KEPT: usize = 100;
/// One step, at the usual pace.
const STEP_MS: f64 = 900.0;

/// What a hand holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Held {
    /// A new one, from the palette.
    New(Does),
    /// One that stands there already.
    Old(u32),
}

#[derive(Clone, Debug)]
pub enum WiresMsg {
    Set(Rc<Circuit>),
    Pick(Does),
    /// A place on the sheet was pressed.
    Press { x: f64, y: f64 },
    Choose { id: u32, more: bool },
    Close,
    Drag { held: Held, event: Rc<Event> },
    Over(Option<(f64, f64)>),
    Hover(Option<(f64, f64)>),
    Key { name: Str, command: bool, shift: bool },
    Remove,
    Copy,
    Undo,
    Redo,
    /// One more wire, or one less.
    Wire(bool),
    Clear,
    Angle { nth: usize, says: Str },
    Slide { nth: usize, value: f64 },
    On { nth: usize, wire: usize },
    Swap,
    Bit(usize),
    /// So many columns are done.
    Step(usize),
    Play,
    Tick(u32),
    Pace(f64),
}

struct Hand {
    held: Held,
    x: f64,
    y: f64,
    grip: (f64, f64),
    /// The wire it was taken by.
    row: usize,
}

pub struct Wires {
    locale: Locale,
    label: Str,
    circuit: Circuit,
    seats: Vec<Seat>,
    columns: usize,
    changes: bool,
    walks: bool,
    had: Vec<Circuit>,
    ahead: Vec<Circuit>,
    /// What was changed last, so that one long pull of an angle is one step back.
    last: Option<(u32, usize)>,
    picked: Option<Does>,
    chosen: Vec<u32>,
    opened: bool,
    typed: Option<(usize, Str)>,
    hand: Option<Hand>,
    /// Row and column something is held over, or the pointer is at.
    over: Option<(usize, usize)>,
    /// Row and column of the keyboard.
    at: Option<(usize, usize)>,
    step: usize,
    plays: bool,
    turn: u32,
    pace: f64,
}

impl Wires {
    pub fn new(locale: Locale, label: impl Into<Str>) -> Wires {
        Wires {
            locale,
            label: label.into(),
            circuit: Circuit::default(),
            seats: Vec::new(),
            columns: 0,
            changes: false,
            walks: false,
            had: Vec::new(),
            ahead: Vec::new(),
            last: None,
            picked: None,
            chosen: Vec::new(),
            opened: false,
            typed: None,
            hand: None,
            over: None,
            at: None,
            step: 0,
            plays: false,
            turn: 0,
            pace: 1.0,
        }
    }

    /// A person may build it.
    pub fn changes(mut self) -> Wires {
        self.changes = true;
        self
    }

    /// It can be walked step by step.
    pub fn walks(mut self) -> Wires {
        self.walks = true;
        self
    }

    pub fn circuit(&self) -> &Circuit {
        &self.circuit
    }

    /// The operations of the first `step` columns, as they are done.
    pub fn done(&self) -> Vec<&Op> {
        let mut all: Vec<&Seat> = self.seats.iter().filter(|own| !self.walks || own.column < self.step).collect();
        all.sort_by_key(|own| (own.column, own.op));
        all.into_iter().map(|own| &self.circuit.ops[own.op]).collect()
    }

    fn t(&self, key: &'static str) -> &'static str {
        self.locale.t(key)
    }

    fn wide(&self) -> usize {
        if self.changes { (self.columns + 1).max(LEAST) } else { self.columns.max(1) }
    }

    /// Row and column under a point of the sheet.
    fn cell(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        let (row, column) = ((y - TOP) / ROW, (x - LEFT) / COLUMN);
        (row >= 0.0 && row < self.circuit.wires as f64 && column >= 0.0).then(|| (row as usize, (column as usize).min(self.columns)))
    }

    fn in_cell(&self, row: usize, column: usize) -> Option<&Seat> {
        self.seats.iter().find(|own| own.column == column && (own.top..=own.low).contains(&row))
    }

    fn one(&self) -> Option<&Op> {
        match self.chosen[..] {
            [id] => self.circuit.nth(id).map(|nth| &self.circuit.ops[nth]),
            _ => None,
        }
    }

    pub fn says(&self, op: &Op) -> String {
        let mut says = match op.does {
            Does::Gate(own) => own.name().to_string(),
            Does::Measure => self.t("q.measure").to_owned(),
            Does::Reset => self.t("q.reset").to_owned(),
            Does::Barrier => self.t("q.barrier").to_owned(),
            Does::Phase => self.t("q.phase.all").to_owned(),
        };
        if !op.angles.is_empty() {
            says.push_str(&format!(" ({})", op.angles.iter().map(|own| angle_says(*own)).collect::<Vec<_>>().join("; ")));
        }
        match (op.does, &op.on[..]) {
            (Does::Gate(gate), [one, two]) if gate.decides() => says.push_str(&format!(" q{one} → q{two}")),
            (Does::Barrier | Does::Phase, _) => {}
            (_, on) => says.push_str(&on.iter().fold(String::new(), |all, wire| format!("{all} q{wire}"))),
        }
        if let Some(bit) = op.bit {
            says.push_str(&format!(" → c{bit}"));
        }
        if let Some((_, when)) = &op.when {
            says.push_str(&format!(", {} {when}", self.t("q.when")));
        }
        says
    }

    // ---- changes -----------------------------------------------------------------

    fn seat(&mut self) {
        (self.seats, self.columns) = self.circuit.seats();
        self.step = self.step.min(self.columns);
        let there: Vec<u32> = self.chosen.iter().copied().filter(|id| self.circuit.nth(*id).is_some()).collect();
        self.chosen = there;
        self.opened &= self.chosen.len() == 1;
    }

    /// Everything that changes it goes through here, so all of it can be taken back.
    fn change(&mut self, same: Option<(u32, usize)>, cx: &mut Cx<WiresMsg>, does: impl FnOnce(&mut Circuit) -> bool) -> bool {
        if !self.changes {
            return false;
        }
        let had = self.circuit.clone();
        if !does(&mut self.circuit) {
            self.circuit = had;
            return false;
        }
        if same.is_none() || same != self.last {
            self.had.push(had);
            if self.had.len() > KEPT {
                self.had.remove(0);
            }
        }
        self.ahead.clear();
        self.last = same;
        self.plays = false;
        self.seat();
        cx.emit("change", Vec::new());
        true
    }

    fn back(&mut self, ahead: bool, cx: &mut Cx<WiresMsg>) {
        let (from, to) = if ahead { (&mut self.ahead, &mut self.had) } else { (&mut self.had, &mut self.ahead) };
        let Some(own) = from.pop() else {
            cx.draw = false;
            return;
        };
        to.push(std::mem::replace(&mut self.circuit, own));
        (self.last, self.typed, self.plays) = (None, None, false);
        self.seat();
        cx.emit("change", Vec::new());
    }

    fn put(&mut self, does: Does, row: usize, column: usize, cx: &mut Cx<WiresMsg>) {
        let mut id = None;
        self.change(None, cx, |circuit| {
            id = circuit.add(does, row, column);
            id.is_some()
        });
        if let Some(id) = id {
            // What still has something to be said about it is opened at once.
            let asks = !does.angles().is_empty();
            (self.chosen, self.opened, self.typed) = (if asks { vec![id] } else { Vec::new() }, asks, None);
            if let Some(seat) = self.circuit.nth(id).and_then(|nth| self.seats.iter().find(|own| own.op == nth)) {
                self.at = Some((row, seat.column));
            }
        }
    }

    fn remove(&mut self, cx: &mut Cx<WiresMsg>) {
        if !self.changes {
            cx.draw = false;
            return;
        }
        let mut all = self.chosen.clone();
        if all.is_empty() {
            all.extend(self.at.and_then(|(row, column)| self.in_cell(row, column)).map(|own| self.circuit.ops[own.op].id));
        }
        self.opened = false;
        if all.is_empty() || !self.change(None, cx, |circuit| {
            circuit.remove(&all);
            true
        }) {
            cx.draw = false;
        }
    }

    /// The chosen one with something changed in it.
    fn edit(&mut self, same: Option<usize>, cx: &mut Cx<WiresMsg>, does: impl FnOnce(&mut Op)) {
        let Some(mut op) = self.one().cloned() else { return };
        does(&mut op);
        let same = same.map(|nth| (op.id, nth));
        self.change(same, cx, |circuit| circuit.change(op));
    }

    fn choose(&mut self, id: u32, more: bool, cx: &mut Cx<WiresMsg>) {
        (self.typed, self.last) = (None, None);
        if more {
            match self.chosen.iter().position(|own| *own == id) {
                Some(at) => drop(self.chosen.remove(at)),
                None => self.chosen.push(id),
            }
            self.opened = false;
        } else {
            self.opened = !(self.opened && self.chosen == [id]);
            self.chosen = vec![id];
        }
        if let Some(own) = self.circuit.nth(id).and_then(|nth| self.seats.iter().find(|own| own.op == nth)) {
            self.at = Some((own.top, own.column));
        }
        cx.emit("choose", vec![("id".into(), Value::Number(f64::from(id)))]);
    }

    fn dragged(&mut self, held: Held, event: &Event, cx: &mut Cx<WiresMsg>) {
        match event.phase {
            Phase::Start => {
                let top = match held {
                    Held::New(_) => 0,
                    Held::Old(id) => self.circuit.nth(id).and_then(|nth| self.seats.iter().find(|own| own.op == nth)).map_or(0, |own| own.top),
                };
                let row = top + if matches!(held, Held::Old(_)) { (event.in_y / ROW).max(0.0) as usize } else { 0 };
                (self.opened, self.picked) = (false, None);
                // On the wire it is taken by, whatever is above it.
                self.hand = Some(Hand { held, x: event.x - event.in_x, y: event.y - event.in_y, grip: (event.in_x, event.in_y), row });
            }
            Phase::Move => {
                if let Some(hand) = &mut self.hand {
                    (hand.x, hand.y) = (event.x - hand.grip.0, event.y - hand.grip.1);
                }
            }
            Phase::End | Phase::Cancel => {
                let (hand, over) = (self.hand.take(), self.over.take());
                let (Some(hand), Some((row, column)), Phase::End) = (hand, over, event.phase) else { return };
                match hand.held {
                    Held::New(does) => self.put(does, row, column, cx),
                    Held::Old(id) => {
                        self.change(None, cx, |circuit| circuit.shift(id, hand.row, row, column));
                    }
                }
            }
        }
    }

    fn walk(&mut self, step: usize, cx: &mut Cx<WiresMsg>) {
        let step = step.min(self.columns);
        if step != self.step {
            self.step = step;
            cx.emit("step", vec![("step".into(), Value::Number(step as f64))]);
        }
        cx.effects.push(Effect::Reveal("now".into()));
    }

    fn tick(&mut self, cx: &mut Cx<WiresMsg>) {
        self.turn += 1;
        cx.after((STEP_MS / self.pace) as u32, WiresMsg::Tick(self.turn));
    }

    fn key(&mut self, name: &str, command: bool, shift: bool, cx: &mut Cx<WiresMsg>) {
        let (row, column) = self.at.unwrap_or((0, 0));
        let last = self.circuit.wires.saturating_sub(1);
        match (name, command) {
            ("ArrowLeft", _) => self.at = Some((row, column.saturating_sub(1))),
            ("ArrowRight", _) => self.at = Some((row, (column + 1).min(self.wide() - 1))),
            ("ArrowUp", _) => self.at = Some((row.saturating_sub(1), column)),
            ("ArrowDown", _) => self.at = Some(((row + 1).min(last), column)),
            ("Home", _) => self.at = Some((row, 0)),
            ("End", _) => self.at = Some((row, self.columns.saturating_sub(1))),
            ("z" | "Z", true) => self.back(shift, cx),
            ("y", true) => self.back(true, cx),
            ("d", true) => self.copy(cx),
            ("Delete" | "Backspace", _) => self.remove(cx),
            ("Enter" | " ", _) => match (self.in_cell(row, column).map(|own| self.circuit.ops[own.op].id), self.picked) {
                (Some(id), _) => self.choose(id, shift, cx),
                (None, Some(does)) => self.put(does, row, column, cx),
                _ => cx.draw = false,
            },
            ("Escape", _) => (self.picked, self.opened, self.chosen) = (None, false, Vec::new()),
            // A letter puts down the gate of that name where the keyboard is.
            (letter, false) if self.changes => match GATES.iter().find(|own| own.wires == 1 && own.letter.eq_ignore_ascii_case(letter)) {
                Some(own) => self.put(Does::Gate(own), row, column, cx),
                None if letter.eq_ignore_ascii_case("m") => self.put(Does::Measure, row, column, cx),
                None if letter.eq_ignore_ascii_case("c") => self.put(Does::Gate(Gate::of("Cx").expect("is a gate")), row, column, cx),
                None => cx.draw = false,
            },
            _ => cx.draw = false,
        }
        cx.effects.push(Effect::Reveal("at".into()));
    }

    fn copy(&mut self, cx: &mut Cx<WiresMsg>) {
        let Some(id) = self.one().map(|own| own.id) else { return };
        let mut new = None;
        self.change(None, cx, |circuit| {
            new = circuit.copy(id);
            new.is_some()
        });
        self.chosen = new.into_iter().collect();
    }

    // ---- what is seen --------------------------------------------------------------

    /// A gate as it stands on the wires `on`, from the first of them down.
    fn shape(&self, op: &Op) -> Vec<Node<WiresMsg>> {
        let top = op.on.iter().copied().min().unwrap_or(0);
        let y = |wire: usize| (wire - top) as f64 * ROW;
        let mut all = Vec::new();
        let letter = |says: Str, look: Look, at: f64| {
            let node = boxed("tv-gate__box").attr("data-look", look.name()).place(Place::Y(at)).child(text(if says.chars().count() > 2 { "tv-gate__letter is-long" } else { "tv-gate__letter" }, says));
            node.maybe((!op.angles.is_empty()).then(|| text("tv-gate__angle", if op.angles.len() > 1 { "…".into() } else { angle_says(op.angles[0]) })))
        };
        match (op.does, &op.on[..]) {
            (Does::Gate(gate), [one, two]) => {
                let (high, low) = (*one.min(two), *one.max(two));
                all.push(boxed("tv-gate__link").place(Place::Y(y(high) + SIZE / 2.0)).place(Place::H((low - high) as f64 * ROW)));
                let mark = |mark: Mark, wire: usize| match mark {
                    Mark::Letter => letter(gate.letter.into(), gate.look, y(wire)),
                    Mark::Plus => boxed("tv-gate__plus").place(Place::Y(y(wire))),
                    Mark::Dot => boxed("tv-gate__dot").place(Place::Y(y(wire))),
                    Mark::Cross => boxed("tv-gate__cross").place(Place::Y(y(wire))),
                };
                all.push(mark(if gate.decides() { Mark::Dot } else { Mark::Cross }, *one));
                all.push(mark(gate.mark, *two));
            }
            (Does::Gate(gate), _) => all.push(letter(gate.letter.into(), gate.look, 0.0)),
            (Does::Measure, _) => all.push(boxed("tv-gate__box").attr("data-look", "quiet").child(boxed("tv-gate__gauge"))),
            (Does::Reset, _) => all.push(letter("|0⟩".into(), Look::Quiet, 0.0)),
            (Does::Barrier, _) => all.push(boxed("tv-gate__barrier")),
            (Does::Phase, _) => all.push(letter("φ".into(), Look::Turn, 0.0)),
        }
        all
    }

    fn gate(&self, seat: &Seat) -> Node<WiresMsg> {
        let op = &self.circuit.ops[seat.op];
        let id = op.id;
        let mut class = String::from("tv-gate");
        let mut is = |when: bool, name: &str| {
            if when {
                class.push_str(name);
            }
        };
        is(self.chosen.contains(&id), " is-chosen");
        is(self.walks && self.step > 0 && seat.column >= self.step, " is-later");
        is(self.hand.as_ref().is_some_and(|hand| hand.held == Held::Old(id)), " is-moved");
        is(op.does == Does::Barrier, " is-barrier");
        // Down to the bits: where it is written, and what it waits for.
        let below = (self.circuit.wires - seat.low) as f64 * ROW + BITS - (ROW + SIZE) / 2.0;
        let bit = op.bit.map(|bit| boxed("tv-gate__wire").place(Place::H(below)).child(text("tv-gate__bit", format!("c{bit}"))));
        let when = op.when.as_ref().map(|(_, says)| boxed("tv-gate__when").place(Place::H(below)).child(text("tv-gate__if", says.clone())));
        let node = Node::new(Kind::Button, class)
            .key(format!("op-{id}"))
            .attr("aria-label", self.says(op))
            .attr("aria-pressed", if self.chosen.contains(&id) { "true" } else { "false" })
            .attr("tabindex", "-1")
            .place(Place::X(LEFT + seat.column as f64 * COLUMN + (COLUMN - SIZE) / 2.0))
            .place(Place::Y(TOP + seat.top as f64 * ROW + (ROW - SIZE) / 2.0))
            .place(Place::H((seat.low - seat.top) as f64 * ROW + SIZE))
            .leaves(160)
            .maybe(when)
            .maybe(bit)
            .all(self.shape(op))
            .on(On::Press, move |event| Some(WiresMsg::Choose { id, more: event.shift || event.command }));
        if !self.changes {
            return node;
        }
        node.attr("lifts", "").on(On::Drag, move |event| Some(WiresMsg::Drag { held: Held::Old(id), event: Rc::new(event.clone()) }))
    }

    /// Where what is held, or what was picked, would come to stand.
    fn lands(&self) -> Option<Node<WiresMsg>> {
        let (row, column) = self.over?;
        let mut circuit = self.circuit.clone();
        let id = match (&self.hand, self.picked) {
            (Some(Hand { held: Held::Old(id), row: from, .. }), _) => circuit.shift(*id, *from, row, column).then_some(*id)?,
            (Some(Hand { held: Held::New(does), .. }), _) => circuit.add(*does, row, column)?,
            (None, Some(does)) => circuit.add(does, row, column)?,
            _ => return None,
        };
        let nth = circuit.nth(id)?;
        let seat = circuit.seats().0.into_iter().find(|own| own.op == nth)?;
        Some(
            boxed("tv-wires__lands")
                .key("lands")
                .place(Place::X(LEFT + seat.column as f64 * COLUMN + (COLUMN - SIZE) / 2.0 - 3.0))
                .place(Place::Y(TOP + seat.top as f64 * ROW + (ROW - SIZE) / 2.0 - 3.0))
                .place(Place::H((seat.low - seat.top) as f64 * ROW + SIZE + 6.0))
                .leaves(100),
        )
    }

    fn sheet(&self) -> Node<WiresMsg> {
        let wires = self.circuit.wires;
        let high = TOP * 2.0 + wires as f64 * ROW + if self.circuit.bits > 0 { BITS + 22.0 } else { 0.0 };
        let rows = (0..wires).map(|wire| (TOP + (wire as f64 + 0.5) * ROW, format!("q{wire}"))).chain((self.circuit.bits > 0).then(|| (TOP + wires as f64 * ROW + BITS, format!("c[{}]", self.circuit.bits))));
        // They stay while the rest is scrolled.
        let names = boxed("tv-wires__names").key("names").all(rows.map(|(y, name)| text("tv-wires__name", name.clone()).key(name).place(Place::Y(y))));
        let step = (self.walks && self.step > 0).then(|| (LEFT + (self.step - 1) as f64 * COLUMN, self.step));
        // Where it is at once, while what is seen is still on its way.
        let here = |key: &'static str, x: f64| boxed("tv-wires__here").key(key).attr("within", "60").place(Place::X(x));
        let at = self.at.map(|(row, column)| boxed("tv-wires__at").key("cursor").place(Place::X(LEFT + column as f64 * COLUMN)).place(Place::Y(TOP + row as f64 * ROW)));
        let says = self.at.map(|(row, column)| {
            let there = self.in_cell(row, column).map_or(self.t("q.free").to_owned(), |own| self.says(&self.circuit.ops[own.op]));
            self.locale.with("q.at", &[&row.to_string(), &(column + 1).to_string(), &there])
        });
        let mut class = String::from("tv-wires__sheet");
        if self.hand.is_some() {
            class.push_str(" is-carrying");
        }
        if self.picked.is_some() {
            class.push_str(" is-putting");
        }
        let sheet = boxed(class)
            .key("sheet")
            .attr("tabindex", "0")
            .attr("role", "group")
            .attr("aria-label", self.label.clone())
            .place(Place::Var("--wide", format!("{:.0}px", LEFT + self.wide() as f64 * COLUMN + 14.0)))
            .place(Place::H(high))
            .maybe(step.map(|(x, _)| boxed("tv-wires__done").key("done").place(Place::X(x)).leaves(160)))
            .maybe(step.map(|(x, _)| boxed("tv-wires__mark").key("mark").place(Place::X(x))))
            .maybe(self.walks.then(|| here("now", LEFT + self.step.saturating_sub(1) as f64 * COLUMN)))
            .maybe(self.at.map(|(_, column)| here("at", LEFT + column as f64 * COLUMN)))
            .child(names)
            .all((0..wires).map(|wire| boxed("tv-wires__line").key(format!("line-{wire}")).place(Place::Y(TOP + (wire as f64 + 0.5) * ROW)).leaves(160)))
            .maybe((self.circuit.bits > 0).then(|| boxed("tv-wires__line is-bits").key("line-bits").place(Place::Y(TOP + wires as f64 * ROW + BITS))))
            .maybe(at)
            .maybe(self.lands())
            .all(self.seats.iter().map(|own| self.gate(own)))
            .maybe(says.map(|says| text("tv-wires__says", says).key("says").attr("role", "status")))
            .on(On::Press, |event| event.own.then_some(WiresMsg::Press { x: event.in_x, y: event.in_y }))
            .on(On::Move, |event| Some(WiresMsg::Hover((event.phase == Phase::Move && !event.touch).then_some((event.in_x, event.in_y)))))
            .on(On::Over, |event| Some(WiresMsg::Over((event.phase == Phase::Move).then_some((event.in_x, event.in_y)))))
            .on(On::Key, |event| (event.text != "Tab").then(|| WiresMsg::Key { name: event.text.as_str().into(), command: event.command, shift: event.shift }));
        boxed("tv-wires__scroll").child(sheet)
    }

    fn palette(&self) -> Node<WiresMsg> {
        let one = |does: Does| {
            let (says, look) = match does {
                Does::Gate(own) => (own.name(), own.look),
                Does::Reset => ("|0⟩".into(), Look::Quiet),
                _ => ("".into(), Look::Quiet),
            };
            let name = match does {
                Does::Gate(own) => own.name(),
                Does::Measure => self.t("q.measure").into(),
                Does::Reset => self.t("q.reset").into(),
                _ => self.t("q.barrier").into(),
            };
            let inside = match does {
                Does::Measure => boxed("tv-gate__gauge"),
                Does::Barrier => boxed("tv-gate__barrier"),
                _ => text(if says.chars().count() > 2 { "tv-gate__letter is-long" } else { "tv-gate__letter" }, says.clone()),
            };
            Node::new(Kind::Button, if self.picked == Some(does) { "tv-gate-pick is-on" } else { "tv-gate-pick" })
                .key(does.id())
                .attr("data-look", look.name())
                .attr("aria-pressed", if self.picked == Some(does) { "true" } else { "false" })
                .attr("aria-label", format!("{name}: {}", self.t(does.says())))
                .attr("title", self.t(does.says()))
                .attr("lifts", "")
                .child(inside)
                .sends(On::Press, WiresMsg::Pick(does))
                .on(On::Drag, move |event| Some(WiresMsg::Drag { held: Held::New(does), event: Rc::new(event.clone()) }))
        };
        let group = |key: &'static str, all: Vec<Does>| boxed("tv-gate-picks").attr("role", "group").attr("aria-label", self.t(key)).child(text("tv-gate-picks__name", self.t(key))).child(boxed("tv-gate-picks__in").all(all.into_iter().map(one)));
        let gates = |which: fn(&Gate) -> bool| GATES.iter().filter(|own| which(own)).map(Does::Gate).collect::<Vec<_>>();
        boxed("tv-wires__palette")
            .child(group("q.group.one", gates(|own| own.wires == 1 && own.angles.is_empty())))
            .child(group("q.group.turn", gates(|own| own.wires == 1 && !own.angles.is_empty())))
            .child(group("q.group.two", gates(|own| own.wires == 2)))
            .child(group("q.group.rest", vec![Does::Measure, Does::Reset, Does::Barrier]))
    }

    fn bar(&self) -> Node<WiresMsg> {
        let tool = |glyph: &'static str, key: &'static str, off: bool, message: WiresMsg| Button::new(self.t(key)).icon(glyph).bare().small().weight(Weight::Quiet).off(off).sends(message);
        let picked = self.picked.map(|does| text("tv-wires__hint", self.locale.with("q.put", &[self.t(does.says())])).key("hint").attr("role", "status").leaves(120));
        boxed("tv-wires__bar")
            .child(tool("undo", "note.undo", self.had.is_empty(), WiresMsg::Undo))
            .child(tool("redo", "note.redo", self.ahead.is_empty(), WiresMsg::Redo))
            .child(boxed("tv-wires__gap"))
            .child(tool("minus", "q.less", !self.circuit.shrinks(), WiresMsg::Wire(false)))
            .child(text("tv-wires__many", self.locale.count("q.wires", self.circuit.wires)))
            .child(tool("add", "q.more", self.circuit.wires >= 24, WiresMsg::Wire(true)))
            .child(boxed("tv-space").maybe(picked))
            .maybe((self.chosen.len() > 1).then(|| text("tv-wires__many", self.locale.count("q.chosen", self.chosen.len()))))
            .child(tool("trash", if self.chosen.is_empty() { "q.clear" } else { "q.remove" }, self.circuit.ops.is_empty(), if self.chosen.is_empty() { WiresMsg::Clear } else { WiresMsg::Remove }))
    }

    fn walker(&self) -> Node<WiresMsg> {
        let done: Vec<String> = self.seats.iter().filter(|own| own.column + 1 == self.step).map(|own| self.says(&self.circuit.ops[own.op])).collect();
        let what = if self.step == 0 { self.t("q.begin").to_owned() } else { done.join(", ") };
        let step = |by: i64| WiresMsg::Step((self.step as i64 + by).max(0) as usize);
        let pace = |pace: f64, says: &'static str| (None, says.into(), self.pace == pace, WiresMsg::Pace(pace));
        let last = self.columns;
        boxed("tv-walk")
            .child(Button::new(self.t("q.prev")).icon("chevron-left").bare().off(self.step == 0).sends(step(-1)))
            .child(Button::new(self.t(if self.plays { "q.pause" } else { "q.play" })).icon(if self.plays { "pause" } else { "play" }).bare().weight(Weight::Main).off(last == 0).sends(WiresMsg::Play))
            .child(Button::new(self.t("q.next")).icon("chevron-right").bare().off(self.step >= last).sends(step(1)))
            .child(parts::slider(self.t("q.step").into(), self.locale.with("q.step.of", &[&self.step.to_string(), &last.to_string()]), self.step as f64, (0.0, last.max(1) as f64), 1.0, |to| WiresMsg::Step(to as usize)))
            .child(text("tv-walk__step", format!("{} / {last}", self.step)))
            .child(parts::switcher(self.t("q.pace").into(), [pace(0.5, "0,5×"), pace(1.0, "1×"), pace(2.0, "2×")]))
            .child(text("tv-walk__what", what).attr("role", "status"))
    }

    fn asks(&self) -> Option<Node<WiresMsg>> {
        let op = self.one().filter(|_| self.opened)?;
        let wire = |nth: usize, key: &'static str| {
            let all = (0..self.circuit.wires).map(|own| {
                Node::new(Kind::Button, if op.on[nth] == own { "tv-gate-asks__chip is-on" } else { "tv-gate-asks__chip" }).key(own as u64).attr("aria-pressed", if op.on[nth] == own { "true" } else { "false" }).child(text("", format!("q{own}"))).sends(On::Press, WiresMsg::On { nth, wire: own })
            });
            boxed("tv-gate-asks__row").attr("role", "group").attr("aria-label", self.t(key)).child(text("tv-gate-asks__name", self.t(key))).child(boxed("tv-gate-asks__chips").all(all))
        };
        let angles = op.does.angles().iter().zip(&op.angles).enumerate().map(|(nth, (name, value))| {
            let typed = self.typed.as_ref().filter(|own| own.0 == nth).map(|own| own.1.clone());
            let wrong = typed.as_ref().is_some_and(|own| angle(own).is_none());
            let quick = ["π/4", "π/2", "π", "−π/2"].map(|says| {
                let on = angle(says).is_some_and(|own| (own - value).abs() < 1e-9);
                Node::new(Kind::Button, if on { "tv-gate-asks__chip is-on" } else { "tv-gate-asks__chip" }).key(says).child(text("", says)).sends(On::Press, WiresMsg::Angle { nth, says: says.into() })
            });
            boxed("tv-gate-asks__angle")
                .key(format!("angle-{nth}"))
                .child(boxed("tv-gate-asks__row").child(text("tv-gate-asks__name", *name)).child(parts::Field::new(self.locale.with("q.angle", &[name]), typed.unwrap_or_else(|| angle_says(*value).into())).hint("π/2").wrong(wrong).node(Some(if nth == 0 { "angle" } else { "angle-more" }), move |says| WiresMsg::Angle { nth, says: says.into() }, None)).all((op.angles.len() == 1).then(|| boxed("tv-gate-asks__chips").all(quick))))
                .child(parts::slider(self.locale.with("q.angle", &[name]).into(), angle_says(*value), value.rem_euclid(std::f64::consts::TAU), (0.0, std::f64::consts::TAU), std::f64::consts::PI / 16.0, move |value| WiresMsg::Slide { nth, value }))
                .maybe(wrong.then(|| text("tv-gate-asks__wrong", self.t("q.angle.wrong")).key("wrong").leaves(120)))
        });
        let rows: Vec<Node<WiresMsg>> = match op.does {
            Does::Gate(gate) if gate.decides() => vec![wire(0, "q.decides"), wire(1, "q.on")],
            Does::Gate(gate) if gate.wires == 2 => vec![wire(0, "q.first"), wire(1, "q.second")],
            Does::Barrier | Does::Phase => Vec::new(),
            _ => vec![wire(0, "q.on")],
        };
        let bit = op.bit.map(|now| {
            let all = (0..self.circuit.bits).map(|own| Node::new(Kind::Button, if now == own { "tv-gate-asks__chip is-on" } else { "tv-gate-asks__chip" }).key(own as u64).attr("aria-pressed", if now == own { "true" } else { "false" }).child(text("", format!("c{own}"))).sends(On::Press, WiresMsg::Bit(own)));
            boxed("tv-gate-asks__row").attr("role", "group").attr("aria-label", self.t("q.bit")).child(text("tv-gate-asks__name", self.t("q.bit"))).child(boxed("tv-gate-asks__chips").all(all))
        });
        let name = match op.does {
            Does::Gate(own) => own.name(),
            Does::Measure => self.t("q.measure").into(),
            Does::Reset => self.t("q.reset").into(),
            Does::Barrier => self.t("q.barrier").into(),
            Does::Phase => self.t("q.phase.all").into(),
        };
        let swaps = matches!(op.does, Does::Gate(gate) if gate.decides());
        Some(
            Node::new(Kind::Overlay, "tv-pop tv-gate-asks")
                .key(format!("asks-{}", op.id))
                .attr("anchor", format!("op-{}", op.id))
                .attr("role", "dialog")
                .attr("aria-label", name.clone())
                .leaves(120)
                .sends(On::Dismiss, WiresMsg::Close)
                .child(boxed("tv-gate-asks__head").child(text("tv-gate-asks__title", name)).child(text("tv-gate-asks__does", self.t(op.does.says()))))
                .maybe(self.changes.then(|| {
                    boxed("tv-gate-asks__in").all(angles).all(rows).maybe(bit).child(
                        boxed("tv-gate-asks__foot")
                            .child(Button::new(self.t("q.remove")).icon("trash").small().weight(Weight::Danger).sends(WiresMsg::Remove))
                            .child(boxed("tv-space"))
                            .maybe(swaps.then(|| Button::new(self.t("q.swap")).icon("refresh").small().bare().weight(Weight::Quiet).sends(WiresMsg::Swap)))
                            .child(Button::new(self.t("q.copy")).icon("copy").small().sends(WiresMsg::Copy)),
                    )
                })),
        )
    }

    fn ghost(&self) -> Option<Node<WiresMsg>> {
        let hand = self.hand.as_ref()?;
        let op = match hand.held {
            Held::New(does) => {
                let on = if matches!(does, Does::Gate(own) if own.wires == 2) { vec![0, 1] } else { vec![0] };
                Op::new(does, on)
            }
            Held::Old(id) => self.circuit.ops[self.circuit.nth(id)?].clone(),
        };
        Some(Node::new(Kind::Float, "tv-carried").key("carried").place(Place::X(hand.x)).place(Place::Y(hand.y)).child(boxed("tv-gate is-carried").all(self.shape(&op))))
    }
}

impl Control for Wires {
    type Msg = WiresMsg;

    fn view(&self) -> Node<WiresMsg> {
        boxed("tv-wires")
            .key("wires")
            .maybe(self.changes.then(|| self.palette()))
            .maybe(self.changes.then(|| self.bar()))
            .child(self.sheet())
            .maybe(self.walks.then(|| self.walker()))
            .maybe(self.asks())
            .maybe(self.ghost())
    }

    fn update(&mut self, message: WiresMsg, cx: &mut Cx<WiresMsg>) {
        match message {
            WiresMsg::Set(circuit) => {
                self.circuit = (*circuit).clone();
                (self.had, self.ahead, self.last) = (Vec::new(), Vec::new(), None);
                (self.chosen, self.opened, self.at, self.over, self.hand) = (Vec::new(), false, None, None, None);
                (self.step, self.plays) = (0, false);
                self.seat();
            }
            WiresMsg::Pick(does) => {
                self.picked = if self.picked == Some(does) { None } else { Some(does) };
                (self.opened, self.chosen) = (false, Vec::new());
            }
            WiresMsg::Press { x, y } => {
                let cell = self.cell(x, y);
                self.at = cell.or(self.at);
                match (cell, self.picked) {
                    (Some((row, column)), Some(does)) => self.put(does, row, column, cx),
                    // A press on a column walks to it.
                    (_, _) if self.walks && !self.changes && x > LEFT => self.walk(((x - LEFT) / COLUMN) as usize + 1, cx),
                    _ => (self.chosen, self.opened) = (Vec::new(), false),
                }
            }
            WiresMsg::Choose { id, more } => self.choose(id, more && self.changes, cx),
            WiresMsg::Close => (self.opened, self.typed) = (false, None),
            WiresMsg::Drag { held, event } => self.dragged(held, &event, cx),
            WiresMsg::Over(at) => {
                let over = at.and_then(|(x, y)| self.cell(x, y));
                cx.draw = over != self.over;
                self.over = over;
            }
            WiresMsg::Hover(at) => {
                if self.picked.is_none() || self.hand.is_some() {
                    cx.draw = false;
                    return;
                }
                let over = at.and_then(|(x, y)| self.cell(x, y));
                cx.draw = over != self.over;
                self.over = over;
            }
            WiresMsg::Key { name, command, shift } => self.key(&name, command, shift, cx),
            WiresMsg::Remove => self.remove(cx),
            WiresMsg::Copy => self.copy(cx),
            WiresMsg::Undo => self.back(false, cx),
            WiresMsg::Redo => self.back(true, cx),
            WiresMsg::Wire(more) => {
                self.change(None, cx, |circuit| {
                    if more {
                        circuit.grow();
                    } else if circuit.shrinks() {
                        circuit.shrink();
                    }
                    true
                });
            }
            WiresMsg::Clear => {
                self.change(None, cx, |circuit| {
                    circuit.ops.clear();
                    true
                });
            }
            WiresMsg::Angle { nth, says } => {
                self.typed = Some((nth, says.clone()));
                if let Some(value) = angle(&says) {
                    self.edit(None, cx, |op| op.angles[nth] = value);
                }
            }
            WiresMsg::Slide { nth, value } => {
                self.typed = None;
                self.edit(Some(nth), cx, |op| op.angles[nth] = value);
            }
            WiresMsg::On { nth, wire } => self.edit(None, cx, |op| {
                // The other one goes where this one was, when they would meet.
                if let Some(other) = op.on.iter().position(|own| *own == wire) {
                    op.on[other] = op.on[nth];
                }
                op.on[nth] = wire;
            }),
            WiresMsg::Swap => self.edit(None, cx, |op| op.on.reverse()),
            WiresMsg::Bit(bit) => self.edit(None, cx, |op| op.bit = Some(bit)),
            WiresMsg::Step(step) => {
                self.plays = false;
                self.walk(step, cx);
            }
            WiresMsg::Play => {
                self.plays = !self.plays;
                if self.plays {
                    if self.step >= self.columns {
                        self.walk(0, cx);
                    }
                    self.tick(cx);
                }
            }
            WiresMsg::Tick(turn) => {
                if !self.plays || turn != self.turn {
                    cx.draw = false;
                    return;
                }
                self.walk(self.step + 1, cx);
                if self.step < self.columns {
                    self.tick(cx);
                } else {
                    self.plays = false;
                }
            }
            WiresMsg::Pace(pace) => self.pace = pace,
        }
    }
}
