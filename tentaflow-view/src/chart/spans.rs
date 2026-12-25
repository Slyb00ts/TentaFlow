// =============================================================================
// File: tentaflow-view/src/chart/spans.rs
// Purpose: What happened when: things that took time, in lanes, one over the
//          other when they went on together, and what a thing called hangs under
//          it. Under them the whole time with the part that is shown; dragging it
//          goes along, dragging its end shows more or less.
// =============================================================================

use std::collections::HashMap;
use std::rc::Rc;

use crate::data::{Field, FieldKind, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};

use super::scale;

const ROW: f64 = 24.0;
/// Without lanes the boxes stand close, as calls of each other.
const CLOSE: f64 = 22.0;
const LETTER: f64 = 6.6;
/// The thinnest box that can still be seen and hit.
const THIN: f64 = 3.0;
/// Something chosen has to take this share of the width, or it is brought closer.
const CLEAR: f64 = 0.1;
const STAY_MS: u32 = 2600;

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub id: Str,
    pub lane: usize,
    pub name: Str,
    /// Milliseconds from the beginning.
    pub from: f64,
    pub to: f64,
    /// It is not over; `to` is how far it got.
    pub on: bool,
    /// Its first part, spent waiting.
    pub waits: f64,
    pub tone: Tone,
    /// The one that called it.
    pub under: Option<Str>,
    /// With what it was called, or what became of it.
    pub says: Str,
}

impl Span {
    pub fn new(id: &str, lane: usize, name: &str, from: f64, to: f64, tone: Tone) -> Span {
        Span { id: id.into(), lane, name: name.into(), from, to, on: false, waits: 0.0, tone, under: None, says: "".into() }
    }

    pub fn under(mut self, id: &str) -> Span {
        self.under = Some(id.into());
        self
    }

    pub fn says(mut self, says: &str) -> Span {
        self.says = says.into();
        self
    }

    pub fn waits(mut self, ms: f64) -> Span {
        self.waits = ms;
        self
    }

    pub fn goes_on(mut self) -> Span {
        self.on = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    Whole,
    From,
    To,
}

pub struct Spans {
    lanes: Vec<Str>,
    spans: Rc<[Span]>,
    /// Moments with a name: a question, a turn of the talk.
    turns: Vec<(f64, Str)>,
    locale: Locale,
    /// The row of every span, and the first row of every lane.
    rows: Vec<usize>,
    begins: Vec<usize>,
    end: f64,
    /// Every step is as wide as every other, however long it took.
    even: bool,
    /// Ends of all spans, for the even way.
    knots: Vec<f64>,
    /// The part that is shown, 0 to 1.
    shown: (f64, f64),
    held: (f64, f64),
    wide: f64,
    here: Option<usize>,
    turn: u32,
    /// What the colours mean.
    kinds: Vec<(Tone, Str)>,
    /// The moment the time is counted from; the marks are then hours of the day.
    began: Option<f64>,
    chosen: Option<usize>,
    /// The part that is shown changes on its own and not with a hand.
    glides: bool,
    /// The wheel alone brings closer; otherwise it moves the page.
    wheel: bool,
}

#[derive(Clone, Debug)]
pub enum SpansMsg {
    Size(f64),
    Over(Option<usize>),
    Touch(usize),
    Fade(u32),
    Step(i32),
    Open(usize),
    Close,
    Even(bool),
    /// Closer, or further away.
    Near(bool),
    Whole,
    Drag { grip: Grip, phase: Phase, by: f64 },
    /// The field itself goes along with the hand.
    Pull { phase: Phase, by: f64 },
    /// So many times closer around `x`, and along by `by`.
    Zoom { grow: f64, x: f64, by: f64 },
}

/// Rows of all spans, and where every lane begins. What a span called stands
/// under it as one block, and a block goes to the first rows that are free.
fn lay(spans: &[Span], lanes: usize) -> (Vec<usize>, Vec<usize>) {
    let places: HashMap<&Str, usize> = spans.iter().enumerate().map(|(at, span)| (&span.id, at)).collect();
    let over: Vec<Option<usize>> = spans.iter().enumerate().map(|(at, span)| span.under.as_ref().and_then(|id| places.get(id)).copied().filter(|over| *over < at)).collect();
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); spans.len()];
    let mut tops: Vec<Vec<usize>> = vec![Vec::new(); lanes];
    for (at, over) in over.iter().enumerate() {
        match over {
            Some(over) => kids[*over].push(at),
            None => tops[spans[at].lane.min(lanes - 1)].push(at),
        }
    }
    let (mut high, mut rows) = (vec![1; spans.len()], vec![0; spans.len()]);
    let mut ends: Vec<f64> = spans.iter().map(|span| if span.on { f64::INFINITY } else { span.to }).collect();
    let stack = |list: &[usize], high: &[usize], ends: &[f64], rows: &mut [usize]| {
        let mut busy: Vec<usize> = Vec::new();
        let mut most = 0;
        for &at in list {
            busy.retain(|own| ends[*own] > spans[at].from);
            let mut row = 0;
            while let Some(own) = busy.iter().find(|own| rows[**own] < row + high[at] && row < rows[**own] + high[**own]) {
                row = rows[*own] + high[*own];
            }
            rows[at] = row;
            busy.push(at);
            most = most.max(row + high[at]);
        }
        most
    };
    // What was called stands after what called it, so its height is known first.
    for at in (0..spans.len()).rev() {
        high[at] += stack(&kids[at], &high, &ends, &mut rows);
        ends[at] = kids[at].iter().map(|kid| ends[*kid]).fold(ends[at], f64::max);
    }
    let mut begins = vec![0];
    for list in &tops {
        let most = stack(list, &high, &ends, &mut rows);
        begins.push(begins[begins.len() - 1] + most.max(1));
    }
    for at in 0..spans.len() {
        rows[at] += match over[at] {
            Some(over) => rows[over] + 1,
            None => begins[spans[at].lane.min(lanes - 1)],
        };
    }
    (rows, begins)
}

impl Spans {
    /// Without `lanes` there is one, and it has no name.
    pub fn new(lanes: &[&str], mut spans: Vec<Span>, locale: Locale) -> Spans {
        // Of two that began together the longer one called the other.
        spans.sort_by(|a, b| a.from.total_cmp(&b.from).then(b.to.total_cmp(&a.to)));
        let end = spans.iter().map(|span| span.to).fold(1.0, f64::max);
        let mut knots: Vec<f64> = spans.iter().flat_map(|span| [span.from, span.to]).chain([0.0, end]).collect();
        knots.sort_by(f64::total_cmp);
        knots.dedup();
        let (rows, begins) = lay(&spans, lanes.len().max(1));
        Spans { lanes: lanes.iter().map(|name| (*name).into()).collect(), spans: spans.into(), turns: Vec::new(), locale, rows, begins, end, even: false, knots, shown: (0.0, 1.0), held: (0.0, 1.0), wide: 0.0, here: None, turn: 0, kinds: Vec::new(), began: None, chosen: None, glides: false, wheel: false }
    }

    pub fn kinds(mut self, kinds: &[(Tone, &str)]) -> Spans {
        self.kinds = kinds.iter().map(|(tone, name)| (*tone, (*name).into())).collect();
        self
    }

    /// Time of the day under the field. `end` is how long the whole is, when it
    /// goes on after the last thing.
    pub fn clock(mut self, began: i64, end: f64) -> Spans {
        self.began = Some(began as f64);
        self.end = self.end.max(end);
        self.knots.push(self.end);
        self.knots.dedup();
        self
    }

    pub fn takes_wheel(mut self) -> Spans {
        self.wheel = true;
        self
    }

    pub fn is_whole(&self) -> bool {
        self.shown == (0.0, 1.0)
    }

    /// Shows which one is meant, and brings it closer when it is far away: with
    /// everything it called, or inside the one that called it.
    pub fn choose(&mut self, id: Option<&str>) {
        self.chosen = id.and_then(|id| self.spans.iter().position(|span| &*span.id == id));
        self.here = None;
        if let Some(at) = self.chosen {
            self.bring(at, false);
        }
    }

    /// `all` of the width is for it, or it only has to be seen well.
    fn bring(&mut self, at: usize, all: bool) {
        let (from, to) = (self.share(self.spans[at].from), self.share(self.spans[at].to));
        let seen = from >= self.shown.0 - 1e-9 && to <= self.shown.1 + 1e-9 && to - from >= (self.shown.1 - self.shown.0) * CLEAR;
        if seen && !all {
            return;
        }
        let leaf = !self.spans.iter().any(|span| span.under.as_ref() == Some(&self.spans[at].id));
        let whole = self.spans[at].under.as_ref().filter(|_| leaf).and_then(|id| self.spans.iter().find(|span| span.id == *id)).unwrap_or(&self.spans[at]);
        let (from, to) = (self.share(whole.from), self.share(whole.to));
        let room = (to - from) * 0.04;
        self.glides = true;
        self.look(from - room, to + room);
    }

    pub fn turns(mut self, turns: &[(f64, &str)]) -> Spans {
        self.turns = turns.iter().map(|(at, name)| (*at, (*name).into())).collect();
        self
    }

    /// Where a moment is, 0 to 1 of the whole.
    fn share(&self, at: f64) -> f64 {
        if !self.even {
            return at / self.end;
        }
        let steps = (self.knots.len() - 1).max(1) as f64;
        let next = self.knots.partition_point(|knot| *knot <= at).clamp(1, self.knots.len() - 1);
        let (from, to) = (self.knots[next - 1], self.knots[next]);
        ((next - 1) as f64 + ((at - from) / (to - from)).clamp(0.0, 1.0)) / steps
    }

    fn x(&self, at: f64) -> f64 {
        (self.share(at) - self.shown.0) / (self.shown.1 - self.shown.0) * self.wide
    }

    /// Room over the lanes for the names of the turns.
    fn above(&self) -> f64 {
        if self.turns.is_empty() { 0.0 } else { 20.0 }
    }

    fn row(&self) -> f64 {
        if self.lanes.is_empty() { CLOSE } else { ROW }
    }

    fn length(&self, ms: f64) -> String {
        self.locale.length(ms)
    }

    /// The closest a person can look: some hundredths of a second in a day, and
    /// a part of the whole when the whole is short.
    fn least(&self) -> f64 {
        if self.even { 1.0 / 400.0 } else { (20.0 / self.end).min(1.0 / 400.0) }
    }

    fn look(&mut self, from: f64, to: f64) {
        let long = (to - from).clamp(self.least(), 1.0);
        let from = from.clamp(0.0, 1.0 - long);
        self.shown = (from, from + long);
    }

    fn overview(&self) -> Node<SpansMsg> {
        let rows = self.begins[self.begins.len() - 1].max(1);
        let percent = |share: f64| format!("{:.4}%", share * 100.0);
        // Those that would lie on the same dots are drawn as one.
        let dot = 1.0 / self.wide.max(100.0);
        let mut bits: Vec<(f64, f64, usize, Tone)> = Vec::new();
        let mut last: Vec<Option<usize>> = vec![None; rows];
        for (span, row) in self.spans.iter().zip(&self.rows) {
            let (from, to) = (self.share(span.from).min(1.0 - 2.0 * dot), self.share(span.to));
            match last[*row].map(|at| &mut bits[at]) {
                Some(bit) if bit.3 == span.tone && from <= bit.1.max(bit.0 + 2.0 * dot) + dot => bit.1 = bit.1.max(to),
                _ => {
                    last[*row] = Some(bits.len());
                    bits.push((from, to, *row, span.tone));
                }
            }
        }
        let bits = bits.into_iter().enumerate().map(|(at, (from, to, row, tone))| {
            boxed("tv-overview__bit")
                .key(at as u64)
                .attr("data-tone", tone.name())
                .place(Place::Var("--from", percent(from)))
                .place(Place::Var("--long", percent(to - from)))
                .place(Place::Var("--row", percent(row as f64 / rows as f64)))
                .place(Place::Var("--high", percent(1.0 / rows as f64)))
        });
        let drag = |grip: Grip| move |event: &crate::Event| Some(SpansMsg::Drag { grip, phase: event.phase, by: event.dx });
        let (from, to) = self.shown;
        let part = boxed("tv-overview__part")
            .key("part")
            .place(Place::Var("--from", percent(from)))
            .place(Place::Var("--long", percent(to - from)))
            .on(On::Drag, drag(Grip::Whole))
            .child(boxed("tv-overview__grip").on(On::Drag, drag(Grip::From)))
            .child(boxed("tv-overview__grip is-end").on(On::Drag, drag(Grip::To)));
        boxed("tv-overview").key("overview").attr("aria-hidden", "true").all(bits).child(part)
    }

    fn card(&self, at: usize) -> Node<SpansMsg> {
        let span = &self.spans[at];
        let row = |name: Str, value: String| boxed("tv-read__row is-plain").child(text("tv-read__name", name)).child(text("tv-read__value", value));
        let mut took = self.length(span.to - span.from);
        if span.on {
            took = format!("{took}, {}", self.locale.t("spans.on"));
        }
        let (from, to) = (self.x(span.from).max(0.0), self.x(span.to).min(self.wide));
        let middle = (from + to) / 2.0;
        let after = match self.began {
            Some(began) => row(self.locale.t("spans.at").into(), self.locale.hour(began + span.from, 1.0)),
            None => row(self.locale.t("spans.after").into(), self.length(span.from)),
        };
        boxed(if middle > self.wide / 2.0 { "tv-spans__card is-left" } else { "tv-spans__card" })
            .key("card")
            .attr("aria-hidden", "true")
            .place(Place::X(if middle > self.wide / 2.0 { to.round() } else { from.round() }))
            .place(Place::Y(self.above() + (self.rows[at] + 1) as f64 * self.row() + 4.0))
            .child(
                boxed("tv-read")
                    .child(text("tv-read__title", span.name.clone()))
                    .maybe((!span.says.is_empty()).then(|| text("tv-spans__says", span.says.clone())))
                    .child(row(self.locale.t("spans.took").into(), took))
                    .maybe((span.waits > 0.0).then(|| row(self.locale.t("spans.waited").into(), self.length(span.waits))))
                    .child(after),
            )
    }

    fn marks(&self) -> Vec<(f64, String)> {
        let (from, to) = (self.shown.0 * self.end, self.shown.1 * self.end);
        if self.even || self.wide <= 0.0 {
            Vec::new()
        } else if let Some(began) = self.began {
            scale::moments(&self.locale, began + from, began + to, (self.wide / 96.0).max(1.0) as usize).into_iter().map(|(at, says)| (at - began, says)).collect()
        } else {
            let scale = scale::Scale::around(&Field::new("", "", FieldKind::Length), from, to, (self.wide / 90.0).max(1.0) as usize);
            scale.marks().into_iter().filter(|at| *at >= from && *at <= to).map(|at| (at, if at == 0.0 { "0".into() } else { self.length(at) })).collect()
        }
    }

    fn field(&self, marks: &[(f64, String)]) -> Node<SpansMsg> {
        let rows = self.begins[self.begins.len() - 1];
        // How far every row is covered: what would lie on the same dots is not drawn.
        let mut covered = vec![f64::NEG_INFINITY; rows];
        let bars = self.spans.iter().enumerate().filter_map(|(at, span)| {
            let (from, to) = (self.x(span.from), self.x(span.to));
            if self.wide <= 0.0 || to < -2.0 || from > self.wide + 2.0 {
                return None;
            }
            // Its name stays in sight while only its end can be seen, and what has
            // just begun is not lost behind the edge.
            let left = if from <= self.wide { from.clamp(-6.0, self.wide - THIN) } else { from };
            let long = (to.min(self.wide + 6.0) - left).max(THIN);
            let end = &mut covered[self.rows[at]];
            if left + long <= *end + 0.5 && span.tone != Tone::Bad && self.chosen != Some(at) {
                return None;
            }
            *end = end.max(left + long);
            let waits = if span.waits > 0.0 { (self.x(span.from + span.waits) - left).clamp(0.0, long) } else { 0.0 };
            // A few letters say nothing, but a name without its end does.
            let bad = span.tone == Tone::Bad;
            let fits = (span.name.chars().count() as f64).min(5.0) * LETTER + if bad { 31.0 } else { 14.0 } <= long - waits;
            let mut class = String::from("tv-lap");
            for (is, name) in [(from < 0.0, " is-cut"), (self.here == Some(at), " is-here"), (self.chosen == Some(at), " is-chosen"), (span.on, " is-on")] {
                if is {
                    class.push_str(name);
                }
            }
            Some(
                Node::new(Kind::Button, class)
                    .key(span.id.clone())
                    .attr("tabindex", "-1")
                    .attr("data-tone", span.tone.name())
                    .attr("aria-label", format!("{}, {}", span.name, self.length(span.to - span.from)))
                    .place(Place::X(left))
                    .place(Place::Y(self.above() + self.rows[at] as f64 * self.row()))
                    .place(Place::W(long))
                    .maybe((waits > 0.0).then(|| boxed("tv-span__waits").place(Place::W(waits))))
                    .maybe((bad && long > 22.0).then(|| icon("alert")))
                    .maybe(fits.then(|| text("tv-lap__name", span.name.clone())))
                    .on(On::Hover, move |event| Some(SpansMsg::Over((event.phase == Phase::Start).then_some(at))))
                    .on(On::Press, move |_| Some(SpansMsg::Open(at)))
                    .on(On::Move, move |event| (event.touch && event.phase == Phase::Move).then_some(SpansMsg::Touch(at))),
            )
        });
        let turns = self.turns.iter().enumerate().filter_map(|(nth, (at, name))| {
            let x = self.x(*at);
            (self.wide > 0.0 && x >= -1.0 && x <= self.wide).then(|| boxed("tv-spans__turn").key(nth as u64).place(Place::X(x.round())).child(text("", name.clone())))
        });
        boxed("tv-spans__field")
            .key("field")
            .attr("role", "group")
            .attr("tabindex", "0")
            .attr("aria-label", self.lanes.join(", "))
            .place(Place::H(self.above() + rows as f64 * self.row()))
            .child(boxed("tv-spans__lines").all(marks.iter().enumerate().map(|(nth, (at, _))| boxed("").key(nth as u64).place(Place::X(self.x(*at).round())))))
            .child(boxed("tv-spans__lanes").all(self.begins.iter().enumerate().skip(1).take(self.begins.len() - 2).map(|(nth, row)| boxed("").key(nth as u64).place(Place::Y(self.above() + *row as f64 * ROW)))))
            .child(boxed("tv-spans__clip").child(boxed("tv-spans__turns").all(turns)).all(bars))
            .maybe(self.here.map(|at| self.card(at)))
            .attr_if(!self.wheel, "wheel", "page")
            .on(On::Resize, |event| Some(SpansMsg::Size(event.width)))
            .on(On::Double, |event| event.own.then_some(SpansMsg::Whole))
            .on(On::Drag, |event| Some(SpansMsg::Pull { phase: event.phase, by: event.dx }))
            // A wheel that is turned brings closer, one that is tilted goes along.
            .on(On::Zoom, |event| Some(SpansMsg::Zoom { grow: event.grow * if event.touch { 1.0 } else { (event.dy.clamp(-60.0, 60.0) * 0.004).exp() }, x: event.in_x, by: event.dx }))
            .sends(On::Blur, SpansMsg::Close)
            .on(On::Key, {
                let here = self.here;
                move |event| {
                    Some(match event.text.as_str() {
                        "ArrowLeft" | "ArrowUp" => SpansMsg::Step(-1),
                        "ArrowRight" | "ArrowDown" => SpansMsg::Step(1),
                        "+" | "=" => SpansMsg::Near(true),
                        "-" => SpansMsg::Near(false),
                        "Enter" => SpansMsg::Open(here?),
                        "Escape" => SpansMsg::Close,
                        _ => return None,
                    })
                }
            })
    }

    /// The times under the field; one that would hang out of it is left out.
    fn times(&self, marks: Vec<(f64, String)>) -> Node<SpansMsg> {
        let fits = |x: f64, says: &str| {
            let half = says.chars().count() as f64 * 3.2 - 12.0;
            x >= half && x <= self.wide - half
        };
        let times = marks.into_iter().enumerate().map(|(nth, (at, says))| (nth, self.x(at).round(), says)).filter(|(_, x, says)| fits(*x, says));
        boxed("tv-spans__marks").attr("aria-hidden", "true").all(times.map(|(nth, x, says)| text("", says).key(nth as u64).place(Place::X(x))))
    }
}

impl Control for Spans {
    type Msg = SpansMsg;

    fn view(&self) -> Node<SpansMsg> {
        let t = |key| Str::from(self.locale.t(key));
        let (whole, marks) = (self.is_whole(), self.marks());
        let kinds = self.kinds.iter().map(|(tone, name)| boxed("tv-flame__kind").child(boxed("tv-square").attr("data-tone", tone.name())).child(text("", name.clone())));
        let tool = |key, glyph, off, message| Button::new(self.locale.t(key)).icon(glyph).weight(Weight::Quiet).small().bare().off(off).sends(message);
        let top = boxed("tv-spans__top")
            .maybe((!self.kinds.is_empty()).then(|| boxed("tv-flame__key").all(kinds)))
            .child(parts::switcher(t("spans.way"), [(None, t("spans.real"), !self.even, SpansMsg::Even(false)), (None, t("spans.even"), self.even, SpansMsg::Even(true))]))
            .child(boxed("tv-spans__tools").child(tool("spans.far", "minus", whole, SpansMsg::Near(false))).child(tool("spans.near", "plus", self.shown.1 - self.shown.0 <= self.least() * 1.01, SpansMsg::Near(true))).child(tool("spans.whole", "fit", whole, SpansMsg::Whole)));
        let names = self.lanes.iter().zip(self.begins.windows(2)).map(|(name, rows)| text("", name.clone()).place(Place::H((rows[1] - rows[0]) as f64 * ROW)));
        let aloud = self.here.map_or_else(String::new, |at| format!("{}: {}", self.spans[at].name, self.length(self.spans[at].to - self.spans[at].from)));
        let names = (!self.lanes.is_empty()).then(|| boxed("tv-spans__names").attr("aria-hidden", "true").child(boxed("").place(Place::H(self.above()))).all(names));
        let mut class = String::from("tv-spans");
        for (is, name) in [(self.lanes.is_empty(), " is-one"), (self.glides, " is-gliding")] {
            if is {
                class.push_str(name);
            }
        }
        boxed(class).child(top).maybe(names).child(boxed("tv-spans__room").child(self.field(&marks))).child(self.times(marks)).child(self.overview()).child(text("tv-aloud", aloud).attr("role", "status"))
    }

    fn update(&mut self, message: SpansMsg, cx: &mut Cx<SpansMsg>) {
        match message {
            SpansMsg::Size(wide) => {
                cx.draw = wide != self.wide;
                (self.wide, self.glides) = (wide, false);
            }
            SpansMsg::Over(here) => {
                cx.draw = here != self.here;
                self.here = here;
            }
            SpansMsg::Touch(at) => {
                self.here = Some(at);
                self.turn += 1;
                cx.after(STAY_MS, SpansMsg::Fade(self.turn));
            }
            SpansMsg::Fade(turn) if turn != self.turn => cx.draw = false,
            SpansMsg::Fade(_) | SpansMsg::Close => self.here = None,
            SpansMsg::Step(by) => {
                let last = self.spans.len().saturating_sub(1);
                let at = self.here.map_or(if by > 0 { 0 } else { last }, |at| at.saturating_add_signed(by as isize).min(last));
                if let Some(span) = self.spans.get(at) {
                    self.here = Some(at);
                    let (from, to) = (self.share(span.from), self.share(span.to));
                    let long = self.shown.1 - self.shown.0;
                    if to < self.shown.0 || from > self.shown.1 {
                        self.look((from + to) / 2.0 - long / 2.0, (from + to) / 2.0 + long / 2.0);
                    }
                }
            }
            SpansMsg::Open(at) => {
                // Pressed once more it takes the whole width.
                cx.draw = self.chosen == Some(at);
                if cx.draw {
                    self.bring(at, true);
                }
                if let Some(span) = self.spans.get(at) {
                    cx.emit("open", vec![("id".into(), Value::Text(span.id.clone()))]);
                }
            }
            SpansMsg::Even(even) => {
                (self.even, self.glides) = (even, true);
                self.shown = (0.0, 1.0);
                self.here = None;
                if let Some(at) = self.chosen {
                    self.bring(at, false);
                }
            }
            SpansMsg::Near(near) => {
                let (from, to) = self.shown;
                let (middle, half) = ((from + to) / 2.0, (to - from) / if near { 4.0 } else { 1.0 });
                self.glides = true;
                self.look(middle - half, middle + half);
            }
            SpansMsg::Whole => (self.shown, self.glides) = ((0.0, 1.0), true),
            SpansMsg::Drag { phase: Phase::Start, .. } | SpansMsg::Pull { phase: Phase::Start, .. } => {
                self.held = self.shown;
                (self.here, self.glides) = (None, false);
            }
            SpansMsg::Drag { phase: Phase::Cancel, .. } | SpansMsg::Pull { phase: Phase::Cancel, .. } => self.shown = self.held,
            SpansMsg::Pull { by, .. } => {
                let by = if self.wide > 0.0 { by / self.wide * (self.held.1 - self.held.0) } else { 0.0 };
                self.look(self.held.0 - by, self.held.1 - by);
            }
            SpansMsg::Zoom { grow, x, by } if self.wide > 0.0 => {
                let long = self.shown.1 - self.shown.0;
                let (at, new) = (x / self.wide, (long / grow).clamp(self.least(), 1.0));
                let from = self.shown.0 + long * at - new * at - by / self.wide * new;
                (self.here, self.glides) = (None, false);
                self.look(from, from + new);
            }
            SpansMsg::Zoom { .. } => cx.draw = false,
            SpansMsg::Drag { grip, by, .. } => {
                let by = if self.wide > 0.0 { by / self.wide } else { 0.0 };
                let (from, to) = self.held;
                match grip {
                    Grip::Whole => self.look(from + by, to + by),
                    Grip::From => self.shown = ((from + by).clamp(0.0, to - self.least()), to),
                    Grip::To => self.shown = (from, (to + by).clamp(from + self.least(), 1.0)),
                }
            }
        }
    }
}
