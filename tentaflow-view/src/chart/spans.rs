// =============================================================================
// File: tentaflow-view/src/chart/spans.rs
// Purpose: What happened when: things that took time, in lanes, one over the
//          other when they went on together. Under them the whole time with the
//          part that is shown; dragging it goes along, dragging its end shows
//          more or less.
// =============================================================================

use std::rc::Rc;

use crate::data::{Field, FieldKind, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};

use super::scale;

const ROW: f64 = 24.0;
const LETTER: f64 = 6.6;
/// The closest a person can look.
const LEAST: f64 = 1.0 / 400.0;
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
}

impl Span {
    pub fn new(id: &str, lane: usize, name: &str, from: f64, to: f64, tone: Tone) -> Span {
        Span { id: id.into(), lane, name: name.into(), from, to, on: false, waits: 0.0, tone }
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
}

impl Spans {
    pub fn new(lanes: &[&str], mut spans: Vec<Span>, locale: Locale) -> Spans {
        spans.sort_by(|a, b| a.from.total_cmp(&b.from));
        let end = spans.iter().map(|span| span.to).fold(1.0, f64::max);
        let mut knots: Vec<f64> = spans.iter().flat_map(|span| [span.from, span.to]).chain([0.0, end]).collect();
        knots.sort_by(f64::total_cmp);
        knots.dedup();
        // Each goes to the first row of its lane that is free again.
        let mut busy: Vec<Vec<f64>> = vec![Vec::new(); lanes.len()];
        let own: Vec<usize> = spans
            .iter()
            .map(|span| {
                let rows = &mut busy[span.lane.min(lanes.len() - 1)];
                let at = rows.iter().position(|until| *until <= span.from).unwrap_or(rows.len());
                if at == rows.len() {
                    rows.push(0.0);
                }
                rows[at] = if span.on { f64::INFINITY } else { span.to };
                at
            })
            .collect();
        let mut begins = vec![0];
        for rows in &busy {
            begins.push(begins[begins.len() - 1] + rows.len().max(1));
        }
        let rows = spans.iter().zip(own).map(|(span, own)| begins[span.lane.min(lanes.len() - 1)] + own).collect();
        Spans { lanes: lanes.iter().map(|name| (*name).into()).collect(), spans: spans.into(), turns: Vec::new(), locale, rows, begins, end, even: false, knots, shown: (0.0, 1.0), held: (0.0, 1.0), wide: 0.0, here: None, turn: 0 }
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

    fn length(&self, ms: f64) -> String {
        self.locale.length(ms)
    }

    fn look(&mut self, from: f64, to: f64) {
        let long = (to - from).clamp(LEAST, 1.0);
        let from = from.clamp(0.0, 1.0 - long);
        self.shown = (from, from + long);
    }

    fn overview(&self) -> Node<SpansMsg> {
        let rows = self.begins[self.lanes.len()].max(1) as f64;
        let percent = |share: f64| format!("{:.3}%", share * 100.0);
        let bits = self.spans.iter().zip(&self.rows).enumerate().map(|(at, (span, row))| {
            let (from, to) = (self.share(span.from), self.share(span.to));
            boxed("tv-overview__bit")
                .key(at as u64)
                .attr("data-tone", span.tone.name())
                .place(Place::Var("--from", percent(from)))
                .place(Place::Var("--long", percent(to - from)))
                .place(Place::Var("--row", percent(*row as f64 / rows)))
                .place(Place::Var("--high", percent(1.0 / rows)))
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
        boxed(if middle > self.wide / 2.0 { "tv-spans__card is-left" } else { "tv-spans__card" })
            .key("card")
            .attr("aria-hidden", "true")
            .place(Place::X(if middle > self.wide / 2.0 { to.round() } else { from.round() }))
            .place(Place::Y(self.above() + (self.rows[at] + 1) as f64 * ROW + 4.0))
            .child(
                boxed("tv-read")
                    .child(text("tv-read__title", span.name.clone()))
                    .child(row(self.locale.t("spans.took").into(), took))
                    .maybe((span.waits > 0.0).then(|| row(self.locale.t("spans.waited").into(), self.length(span.waits))))
                    .child(row(self.locale.t("spans.after").into(), self.length(span.from))),
            )
    }

    fn field(&self) -> Node<SpansMsg> {
        let rows = self.begins[self.lanes.len()];
        let marks: Vec<(f64, String)> = if self.even || self.wide <= 0.0 {
            Vec::new()
        } else {
            let (from, to) = (self.shown.0 * self.end, self.shown.1 * self.end);
            let scale = scale::Scale::around(&Field::new("", "", FieldKind::Length), from, to, (self.wide / 90.0).max(1.0) as usize);
            scale.marks().into_iter().filter(|at| *at >= from && *at <= to).map(|at| (at, if at == 0.0 { "0".into() } else { self.length(at) })).collect()
        };
        let bars = self.spans.iter().enumerate().filter_map(|(at, span)| {
            let (from, to) = (self.x(span.from), self.x(span.to));
            if self.wide <= 0.0 || to < -2.0 || from > self.wide + 2.0 {
                return None;
            }
            // Its name stays in sight while only its end can be seen.
            let left = from.max(-6.0);
            let long = (to.min(self.wide + 6.0) - left).max(3.0);
            let waits = if span.waits > 0.0 { (self.x(span.from + span.waits) - left).clamp(0.0, long) } else { 0.0 };
            let fits = span.name.chars().count() as f64 * LETTER + 14.0 <= long - waits;
            let class = format!("tv-lap{}{}", if self.here == Some(at) { " is-here" } else { "" }, if span.on { " is-on" } else { "" });
            Some(
                Node::new(Kind::Button, class)
                    .key(span.id.clone())
                    .attr("tabindex", "-1")
                    .attr("data-tone", span.tone.name())
                    .attr("aria-label", format!("{}, {}", span.name, self.length(span.to - span.from)))
                    .place(Place::X(left))
                    .place(Place::Y(self.above() + self.rows[at] as f64 * ROW))
                    .place(Place::W(long))
                    .maybe((waits > 0.0).then(|| boxed("tv-span__waits").place(Place::W(waits))))
                    .maybe((span.tone == Tone::Bad && long > 22.0).then(|| icon("alert")))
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
            .place(Place::H(self.above() + rows as f64 * ROW))
            .child(boxed("tv-spans__lines").all(marks.iter().enumerate().map(|(nth, (at, _))| boxed("").key(nth as u64).place(Place::X(self.x(*at).round())))))
            .child(boxed("tv-spans__lanes").all(self.begins.iter().enumerate().skip(1).take(self.lanes.len() - 1).map(|(nth, row)| boxed("").key(nth as u64).place(Place::Y(self.above() + *row as f64 * ROW)))))
            .child(boxed("tv-spans__clip").child(boxed("tv-spans__turns").all(turns)).all(bars))
            .maybe(self.here.map(|at| self.card(at)))
            .on(On::Resize, |event| Some(SpansMsg::Size(event.width)))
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
            .child(boxed("tv-spans__marks").attr("aria-hidden", "true").all(marks.into_iter().enumerate().map(|(nth, (at, says))| text("", says).key(nth as u64).place(Place::X(self.x(at).round())))))
    }
}

impl Control for Spans {
    type Msg = SpansMsg;

    fn view(&self) -> Node<SpansMsg> {
        let t = |key| Str::from(self.locale.t(key));
        let whole = self.shown == (0.0, 1.0);
        let tool = |key, glyph, off, message| Button::new(self.locale.t(key)).icon(glyph).weight(Weight::Quiet).small().bare().off(off).sends(message);
        let top = boxed("tv-spans__top")
            .child(parts::switcher(t("spans.way"), [(None, t("spans.real"), !self.even, SpansMsg::Even(false)), (None, t("spans.even"), self.even, SpansMsg::Even(true))]))
            .child(boxed("tv-spans__tools").child(tool("spans.far", "minus", whole, SpansMsg::Near(false))).child(tool("spans.near", "plus", self.shown.1 - self.shown.0 <= LEAST * 1.01, SpansMsg::Near(true))).child(tool("spans.whole", "fit", whole, SpansMsg::Whole)));
        let names = self.lanes.iter().zip(self.begins.windows(2)).map(|(name, rows)| text("", name.clone()).place(Place::H((rows[1] - rows[0]) as f64 * ROW)));
        let aloud = self.here.map_or_else(String::new, |at| format!("{}: {}", self.spans[at].name, self.length(self.spans[at].to - self.spans[at].from)));
        boxed("tv-spans").child(top).child(boxed("tv-spans__names").attr("aria-hidden", "true").child(boxed("").place(Place::H(self.above()))).all(names)).child(self.field()).child(self.overview()).child(text("tv-aloud", aloud).attr("role", "status"))
    }

    fn update(&mut self, message: SpansMsg, cx: &mut Cx<SpansMsg>) {
        match message {
            SpansMsg::Size(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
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
                cx.draw = false;
                if let Some(span) = self.spans.get(at) {
                    cx.emit("open", vec![("id".into(), Value::Text(span.id.clone()))]);
                }
            }
            SpansMsg::Even(even) => {
                self.even = even;
                self.shown = (0.0, 1.0);
                self.here = None;
            }
            SpansMsg::Near(near) => {
                let (from, to) = self.shown;
                let (middle, half) = ((from + to) / 2.0, (to - from) / if near { 4.0 } else { 1.0 });
                self.look(middle - half, middle + half);
            }
            SpansMsg::Whole => self.shown = (0.0, 1.0),
            SpansMsg::Drag { phase: Phase::Start, .. } => {
                self.held = self.shown;
                self.here = None;
            }
            SpansMsg::Drag { phase: Phase::Cancel, .. } => self.shown = self.held,
            SpansMsg::Drag { grip, by, .. } => {
                let by = if self.wide > 0.0 { by / self.wide } else { 0.0 };
                let (from, to) = self.held;
                match grip {
                    Grip::Whole => self.look(from + by, to + by),
                    Grip::From => self.shown = ((from + by).clamp(0.0, to - LEAST), to),
                    Grip::To => self.shown = (from, (to + by).clamp(from + LEAST, 1.0)),
                }
            }
        }
    }
}
