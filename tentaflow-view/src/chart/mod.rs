// =============================================================================
// File: tentaflow-view/src/chart/mod.rs
// Purpose: A chart over one axis: lines, areas or bars. It takes the fields and
//          values every other control takes, so a number is said here the same
//          way as in a grid. One chart has one scale; two measures are two
//          charts. The same numbers can be read as a table.
// =============================================================================

pub mod flame;
pub mod heat;
pub mod outline;
pub mod scale;
pub mod shares;
pub mod small;
pub mod spans;

use std::rc::Rc;

use crate::busy;
use crate::data::{Answer, Field, FieldKind, Page, Query, Reply, Source, Ticket, Tone, Value};
use crate::locale::Locale;
use crate::node::{boxed, text, Kind, Node, On, Phase, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};

use outline::Spot;
use scale::Scale;

/// Colours a person can still tell apart; what comes after them is one grey.
const COLOURS: usize = 5;
const BAR_MOST: f64 = 24.0;
/// Between things that would touch.
const GAP: f64 = 2.0;
/// Width of a letter of an axis, a little more than it is.
const LETTER: f64 = 5.8;
/// Rows a chart reads from a source. More points than pixels say nothing more.
const ROWS: usize = 2000;
/// Room of the numbers on the left of the plot, about.
const RULER: f64 = 34.0;
/// How long the numbers stay after the finger is gone.
const STAY_MS: u32 = 2600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Line,
    Area,
    Bars,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub id: Str,
    pub name: Str,
    pub tone: Tone,
    /// One for every place of the axis.
    pub values: Vec<Option<f64>>,
}

/// A line nobody measured: a goal, the end of the room on a disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    pub value: f64,
    pub name: Str,
}

#[derive(Clone, Debug)]
pub struct Plot {
    shape: Shape,
    stacked: bool,
    axis: Field,
    at: Vec<Value>,
    measure: Field,
    series: Vec<Series>,
    limits: Vec<Limit>,
    high: f64,
    window: Option<f64>,
}

impl Plot {
    /// What stands under the chart, and what is measured.
    pub fn new(shape: Shape, axis: Field, measure: Field) -> Plot {
        Plot { shape, stacked: false, axis, at: Vec::new(), measure, series: Vec::new(), limits: Vec::new(), high: 180.0, window: None }
    }

    pub fn at(mut self, at: impl IntoIterator<Item = Value>) -> Plot {
        self.at = at.into_iter().collect();
        self
    }

    /// Parts of one whole on top of each other.
    pub fn stacked(mut self) -> Plot {
        self.stacked = true;
        self
    }

    pub fn high(mut self, high: f64) -> Plot {
        self.high = high;
        self
    }

    pub fn limit(mut self, value: f64, name: &str) -> Plot {
        self.limits.push(Limit { value, name: name.into() });
        self
    }

    /// Shows the last `ms` and moves with the time; `ChartMsg::Add` brings news.
    pub fn live(mut self, ms: f64) -> Plot {
        self.window = Some(ms);
        self
    }

    /// The colour belongs to the place in the row, so it does not change when
    /// another series is hidden.
    pub fn series(mut self, id: &str, name: &str, values: impl IntoIterator<Item = Option<f64>>) -> Plot {
        let tone = if self.series.len() < COLOURS { Tone::Data(self.series.len() as u8 + 1) } else { Tone::Plain };
        self.series.push(Series { id: id.into(), name: name.into(), tone, values: values.into_iter().collect() });
        self
    }

    /// The parts beyond the colours become one part; a sum hides nothing.
    fn joined(mut self, locale: &Locale) -> Plot {
        if self.shape == Shape::Line || self.series.len() <= COLOURS {
            return self;
        }
        let rest = self.series.split_off(COLOURS - 1);
        let values = (0..self.at.len())
            .map(|at| rest.iter().filter_map(|one| one.values.get(at).copied().flatten()).fold(None, |sum: Option<f64>, value| Some(sum.unwrap_or(0.0) + value)))
            .collect();
        self.series.push(Series { id: "rest".into(), name: locale.t("chart.rest").into(), tone: Tone::Plain, values });
        self
    }

    /// The axis is a distance, not a row of names.
    fn is_real(&self) -> bool {
        self.shape != Shape::Bars && self.at.len() > 1 && matches!(self.axis.kind, FieldKind::Time { .. } | FieldKind::Number { .. } | FieldKind::Length)
    }

    fn real(&self, at: usize) -> f64 {
        self.at[at].number().unwrap_or(at as f64)
    }
}

/// Where the rows of a chart come from, when it reads them itself.
struct Reads {
    source: Rc<dyn Source>,
    axis: Str,
    measures: Vec<Str>,
    asked: u64,
    waits: bool,
    /// Why they could not be read.
    wrong: Option<Str>,
}

pub struct Chart {
    plot: Plot,
    locale: Locale,
    reads: Option<Reads>,
    wide: f64,
    here: Option<usize>,
    /// The person came with the keyboard, so the numbers are read out.
    aloud: bool,
    /// The one the others are quiet for.
    loud: Option<usize>,
    off: Vec<Str>,
    as_table: bool,
    /// What changes now is seen to change.
    seen: bool,
    turn: u32,
    /// The first moment of a live chart, and the time between the last two.
    epoch: f64,
    beat: f64,
    /// The scale of a live chart does not jump with every number.
    held: Option<Scale>,
}

#[derive(Clone, Debug)]
pub enum ChartMsg {
    Size(f64),
    /// Pointer from the left edge of the plot.
    At { x: f64, touch: bool },
    Leave { touch: bool },
    Fade(u32),
    /// To the next place, by this many.
    Step(i32),
    Edge { last: bool },
    Close,
    /// Shows a series or hides it.
    Turn(Str),
    Loud(Option<usize>),
    Table,
    /// Other data in the same chart.
    Put(Box<Plot>),
    /// The next moment of a live chart.
    Add { at: f64, values: Vec<Option<f64>> },
    Data(Ticket, Answer),
    /// Asks once more for what could not be read.
    Retry,
}

impl Chart {
    pub fn new(plot: Plot, locale: Locale) -> Chart {
        let plot = plot.joined(&locale);
        let epoch = if plot.window.is_some() && !plot.at.is_empty() { plot.real(0) } else { 0.0 };
        let mut chart = Chart { plot, locale, reads: None, wide: 0.0, here: None, aloud: false, loud: None, off: Vec::new(), as_table: false, seen: true, turn: 0, epoch, beat: 1000.0, held: None };
        chart.held = chart.plot.window.map(|_| chart.scale());
        chart
    }

    /// The rows of a source: one field under the chart, the others above it. A
    /// field with another unit than the first one is left out.
    pub fn of(source: Rc<dyn Source>, shape: Shape, axis: &str, measures: &[&str], locale: Locale) -> Chart {
        let fields = source.fields();
        let field = |id: &str| fields.iter().find(|field| &*field.id == id).cloned().unwrap_or_else(|| Field::new(id, id, FieldKind::Text));
        let first = field(measures.first().copied().unwrap_or(""));
        let measures = measures.iter().map(|id| field(id)).filter(|own| own.kind == first.kind).map(|own| own.id).collect();
        let mut chart = Chart::new(Plot::new(shape, field(axis), first), locale);
        chart.reads = Some(Reads { source, axis: axis.into(), measures, asked: 0, waits: false, wrong: None });
        chart.read();
        chart
    }

    fn read(&mut self) {
        let Some(reads) = &mut self.reads else { return };
        reads.asked += 1;
        reads.wrong = None;
        let query = Query { parent: None, start: 0, count: ROWS, sort: Rc::new([]), filters: Rc::new([]), search: "".into(), sums: Rc::new([]) };
        match reads.source.load(&query, Ticket(reads.asked)) {
            Reply::Now(page) => self.rows(page),
            Reply::Later => reads.waits = true,
        }
    }

    fn rows(&mut self, page: Page) {
        let Some(reads) = &mut self.reads else { return };
        reads.waits = false;
        let fields = reads.source.fields();
        let place = |id: &Str| fields.iter().position(|field| field.id == *id);
        let Some(axis) = place(&reads.axis) else { return };
        let old = self.plot.clone();
        let mut plot = Plot { series: Vec::new(), ..old }.at(page.rows.iter().map(|row| row.values[axis].clone()));
        for id in &reads.measures {
            if let Some(at) = place(id) {
                plot = plot.series(id, &fields[at].label, page.rows.iter().map(|row| row.values[at].number()));
            }
        }
        self.plot = plot.joined(&self.locale);
        self.here = None;
        self.seen = true;
    }

    fn is_shown(&self, series: &Series) -> bool {
        !self.off.contains(&series.id)
    }

    fn shown(&self) -> impl Iterator<Item = (usize, &Series)> {
        self.plot.series.iter().enumerate().filter(|(_, own)| self.is_shown(own))
    }

    fn stacks(&self) -> bool {
        self.plot.stacked && self.plot.shape != Shape::Line
    }

    fn scale(&self) -> Scale {
        let plot = &self.plot;
        let (mut least, mut most) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut look = |value: f64| (least, most) = (least.min(value), most.max(value));
        if self.stacks() {
            for at in 0..plot.at.len() {
                let (mut under, mut over) = (0.0, 0.0);
                for value in self.shown().filter_map(|(_, own)| own.values.get(at).copied().flatten()) {
                    *(if value < 0.0 { &mut under } else { &mut over }) += value;
                }
                look(under);
                look(over);
            }
        } else {
            self.shown().flat_map(|(_, own)| own.values.iter().flatten()).for_each(|value| look(*value));
        }
        plot.limits.iter().for_each(|limit| look(limit.value));
        if least > most {
            (least, most) = (0.0, 1.0);
        }
        // A bar is as long as its number, so it begins at nothing. A line may
        // begin higher when what matters would be flat otherwise, but not a live
        // one: its ground would go up and down with every number.
        if plot.shape != Shape::Line || plot.window.is_some() || (least > 0.0 && least < most * 0.75) {
            least = least.min(0.0);
            most = most.max(0.0);
        }
        Scale::around(&plot.measure, least, most, (plot.high / 44.0).floor().max(2.0) as usize)
    }

    fn scale_now(&self) -> Scale {
        self.held.unwrap_or_else(|| self.scale())
    }

    /// Pixels of one unit of the axis, and the value at the left edge.
    fn reach(&self) -> (f64, f64) {
        let plot = &self.plot;
        match plot.window {
            Some(window) => (self.wide / window, self.epoch),
            None => {
                let (from, to) = (plot.real(0), plot.real(plot.at.len() - 1));
                (self.wide / (to - from).max(1e-9), from)
            }
        }
    }

    fn x(&self, at: usize) -> f64 {
        if self.plot.is_real() {
            let (unit, from) = self.reach();
            (self.plot.real(at) - from) * unit
        } else {
            (at as f64 + 0.5) * self.wide / self.plot.at.len() as f64
        }
    }

    /// How far a live chart has gone since its first moment.
    fn gone(&self) -> f64 {
        match (self.plot.window, self.plot.at.len()) {
            (Some(window), many) if many > 0 => (self.plot.real(many - 1) - window - self.epoch) * self.wide / window,
            _ => 0.0,
        }
    }

    fn nearest(&self, x: f64) -> Option<usize> {
        let many = self.plot.at.len();
        if many == 0 || self.wide <= 0.0 {
            return None;
        }
        if !self.plot.is_real() {
            return Some(((x / self.wide * many as f64).max(0.0) as usize).min(many - 1));
        }
        let x = x + self.gone();
        (0..many).min_by(|a, b| (self.x(*a) - x).abs().total_cmp(&(self.x(*b) - x).abs()))
    }

    /// The lower and the upper end of every value, stacked when they are.
    fn spans(&self) -> Vec<(usize, Vec<Option<(f64, f64)>>)> {
        let many = self.plot.at.len();
        let mut heaps = vec![(0.0f64, 0.0f64); many];
        self.shown()
            .map(|(index, own)| {
                let ends = (0..many)
                    .map(|at| {
                        let value = own.values.get(at).copied().flatten()?;
                        if !self.stacks() {
                            return Some((0.0, value));
                        }
                        let heap = if value < 0.0 { &mut heaps[at].0 } else { &mut heaps[at].1 };
                        let from = *heap;
                        *heap += value;
                        Some((from, *heap))
                    })
                    .collect();
                (index, ends)
            })
            .collect()
    }

    // ---- words ----------------------------------------------------------------

    /// The place of the axis in full, over its numbers.
    fn title(&self, at: usize) -> Str {
        match (&self.plot.at[at], self.plot.window) {
            (Value::Time(ms), Some(_)) => {
                let seconds = ms.div_euclid(1000).rem_euclid(60);
                format!("{}:{seconds:02}", self.locale.day_and_clock(*ms).1).into()
            }
            (value, _) => self.locale.brief(&self.plot.axis, value),
        }
    }

    fn says(&self, value: Option<f64>) -> Str {
        value.map_or_else(|| self.locale.t("chart.none").into(), |value| self.locale.show(&self.plot.measure, &Value::Number(value)))
    }

    /// A short name of a place, for a chart whose axis is a row of names.
    fn short(&self, at: usize) -> Str {
        match &self.plot.at[at] {
            Value::Time(ms) => {
                let step = if self.plot.at.len() > 1 { (self.plot.real(1) - self.plot.real(0)).abs() } else { 864e5 };
                let day = self.locale.day_of(*ms);
                if step >= 27.0 * 864e5 {
                    self.locale.short_month(self.locale.month(*ms)).into()
                } else if step >= 20.0 * 36e5 {
                    self.locale.short_day(day).into()
                } else {
                    self.locale.day_and_clock(*ms).1.into()
                }
            }
            value => self.locale.show(&self.plot.axis, value),
        }
    }

    /// Names under the chart and where they stand; as many as fit.
    fn names(&self) -> Vec<(f64, Str)> {
        let plot = &self.plot;
        if let Some(window) = plot.window {
            let most = (self.wide / 76.0).floor().max(1.0) as usize;
            return scale::ago(window, most)
                .into_iter()
                .map(|back| (self.wide - back * self.wide / window, if back == 0.0 { self.locale.t("chart.now").into() } else { format!("\u{2212}{}", self.locale.length(back)).into() }))
                .collect();
        }
        if plot.is_real() {
            let (from, to) = (plot.real(0), plot.real(plot.at.len() - 1));
            let (unit, _) = self.reach();
            let most = (self.wide / 64.0).floor().max(1.0) as usize;
            if matches!(plot.axis.kind, FieldKind::Time { .. }) {
                return scale::moments(&self.locale, from, to, most).into_iter().map(|(at, name)| ((at - from) * unit, name.into())).collect();
            }
            let scale = Scale::around(&plot.axis, from, to, most);
            return scale.marks().into_iter().filter(|at| *at >= from - 1e-9 && *at <= to + 1e-9).map(|at| ((at - from) * unit, scale::mark(&self.locale, &plot.axis, &scale, at).into())).collect();
        }
        let names: Vec<Str> = (0..plot.at.len()).map(|at| self.short(at)).collect();
        let longest = names.iter().map(|name| name.chars().count()).max().unwrap_or(0) as f64 * LETTER + 10.0;
        let every = (longest * names.len() as f64 / self.wide.max(1.0)).ceil().max(1.0) as usize;
        names.into_iter().enumerate().step_by(every).map(|(at, name)| (self.x(at), name)).collect()
    }

    // ---- view -----------------------------------------------------------------

    fn top(&self) -> Node<ChartMsg> {
        let many = self.plot.series.len() > 1;
        let legend = if many {
            boxed("tv-legend").all(self.plot.series.iter().enumerate().map(|(at, own)| {
                let on = self.is_shown(own);
                let id = own.id.clone();
                Node::new(Kind::Button, if on { "tv-legend__one" } else { "tv-legend__one is-off" })
                    .key(own.id.clone())
                    .attr("data-tone", own.tone.name())
                    .attr("aria-pressed", if on { "true" } else { "false" })
                    .child(boxed("tv-square"))
                    .child(text("", own.name.clone()))
                    .on(On::Press, move |_| Some(ChartMsg::Turn(id.clone())))
                    .on(On::Hover, move |event| Some(ChartMsg::Loud((event.phase == Phase::Start).then_some(at))))
            }))
        } else {
            text("tv-legend__what", self.plot.measure.label.clone())
        };
        let table = Button::new(self.locale.t(if self.as_table { "chart.chart" } else { "chart.table" })).icon(if self.as_table { "bar-chart" } else { "table" }).weight(Weight::Quiet).small().bare().sends(ChartMsg::Table);
        boxed("tv-chart__top").child(legend).child(table)
    }

    fn table(&self) -> Node<ChartMsg> {
        let cell = |class: &'static str, role: &'static str, says: Str| text(class, says).attr("role", role);
        let head = boxed("tv-numbers__row is-head").attr("role", "row").child(cell("", "columnheader", self.plot.axis.label.clone())).all(self.shown().map(|(_, own)| cell("", "columnheader", own.name.clone())));
        let rows = (0..self.plot.at.len()).map(|at| {
            boxed("tv-numbers__row")
                .key(at as u64)
                .attr("role", "row")
                .child(cell("", "rowheader", self.title(at)))
                .all(self.shown().map(|(_, own)| cell("", "cell", self.says(own.values.get(at).copied().flatten()))))
        });
        boxed("tv-numbers").attr("role", "table").attr("tabindex", "0").place(Place::H(self.plot.high + 28.0)).place(Place::Var("--columns", (self.shown().count() + 1).to_string())).child(head).all(rows)
    }

    /// Every layer with the class of the place it is cut to.
    fn lines(&self, y: &impl Fn(f64) -> f64) -> Vec<(&'static str, Node<ChartMsg>)> {
        let base = y(0.0f64.max(self.scale_now().from));
        let draws = |path: String| Place::Shape { path, seen: self.seen };
        let spans = self.spans();
        let class = |name: &str, index: usize| if self.loud.is_some_and(|loud| loud != index) { format!("{name} is-hushed") } else { name.to_owned() };
        let tone = |index: usize| self.plot.series[index].tone.name();
        let spots = |ends: &[Option<(f64, f64)>]| -> Vec<Option<Spot>> { ends.iter().enumerate().map(|(at, ends)| ends.map(|(_, to)| (self.x(at), y(to)))).collect() };
        let mut nodes = Vec::new();
        if self.plot.shape == Shape::Area {
            let areas = spans.iter().map(|(index, ends)| {
                let floor: Vec<f64> = ends.iter().map(|ends| ends.map_or(base, |(from, _)| if self.stacks() { y(from) } else { base })).collect();
                Node::new(Kind::Path, class("tv-ground", *index)).key(*index as u64).attr("data-tone", tone(*index)).place(draws(outline::area(&spots(ends), &floor)))
            });
            // The wash is thinner towards the ground of the chart, wherever a live
            // line has got to, so its place has the look and not the drawing.
            nodes.push((if self.stacks() { "is-heap" } else { "is-wash" }, Node::new(Kind::Drawing, "tv-draw").all(areas)));
        }
        let lines = spans.iter().map(|(index, ends)| Node::new(Kind::Path, class("tv-line-of", *index)).key(*index as u64).attr("data-tone", tone(*index)).attr("pathLength", "1").place(draws(outline::line(&spots(ends)))));
        nodes.push(("is-lines", Node::new(Kind::Drawing, "tv-draw").all(lines)));
        nodes
    }

    fn bars(&self, y: &impl Fn(f64) -> f64) -> Node<ChartMsg> {
        let spans = self.spans();
        let band = self.wide / self.plot.at.len().max(1) as f64;
        let side = if self.stacks() { 1 } else { spans.len().max(1) };
        let room = band * 0.72 - GAP * (side - 1) as f64;
        let thick = (room / side as f64).clamp(1.0, BAR_MOST).floor();
        let all = thick * side as f64 + GAP * (side - 1) as f64;
        // The last one of a heap has the round end.
        let mut ends: Vec<(Option<usize>, Option<usize>)> = vec![(None, None); self.plot.at.len()];
        for (nth, (_, own)) in spans.iter().enumerate() {
            for (at, span) in own.iter().enumerate() {
                match span {
                    Some((from, to)) if to > from => ends[at].1 = Some(nth),
                    Some((from, to)) if to < from => ends[at].0 = Some(nth),
                    _ => {}
                }
            }
        }
        let many = self.plot.at.len() as u64;
        let bars = spans.iter().enumerate().flat_map(|(nth, (index, own))| {
            let ends = &ends;
            own.iter().enumerate().filter_map(move |(at, span)| {
                let (from, to) = (*span)?;
                let left = ((at as f64 + 0.5) * band - all / 2.0 + if self.stacks() { 0.0 } else { nth as f64 * (thick + GAP) }).round();
                let (top, low) = (y(from.max(to)), y(from.min(to)));
                let mut high = low - top;
                // The heap is cut, not painted between.
                if from != 0.0 && high > GAP + 1.0 {
                    high -= GAP;
                }
                let last = if self.stacks() { ends[at].1 == Some(nth) || ends[at].0 == Some(nth) } else { true };
                let class = format!("tv-rod{}{}{}", if last { " is-end" } else { "" }, if to < from { " is-under" } else { "" }, if self.loud.is_some_and(|loud| loud != *index) { " is-hushed" } else { "" });
                let node = boxed(class).key(*index as u64 * many + at as u64).attr("data-tone", self.plot.series[*index].tone.name());
                Some(node.place(Place::X(left)).place(Place::Y(if to < from && from != 0.0 { low - high } else { top })).place(Place::W(thick)).place(Place::H(if to == from { 0.0 } else { high.max(1.0) })).place(Place::Var("--nth", at.to_string())))
            })
        });
        boxed("tv-rods").key("rods").all(bars)
    }

    /// The numbers of one place: a rule or a band, a dot on every line, a card.
    fn numbers(&self, at: usize, y: &impl Fn(f64) -> f64) -> Vec<Node<ChartMsg>> {
        let x = self.x(at);
        let spans = self.spans();
        let is_bars = self.plot.shape == Shape::Bars;
        let mut nodes = Vec::new();
        if is_bars {
            let band = self.wide / self.plot.at.len() as f64;
            nodes.push(boxed("tv-chart__band").key("band").place(Place::X(x - band / 2.0)).place(Place::W(band)));
        } else {
            nodes.push(boxed("tv-chart__rule").key("rule").place(Place::X(x.round())));
            nodes.extend(spans.iter().filter_map(|(index, own)| {
                let (_, to) = own[at]?;
                Some(boxed("tv-chart__spot").key(100 + *index as u64).attr("data-tone", self.plot.series[*index].tone.name()).place(Place::X(x)).place(Place::Y(y(to))))
            }));
        }
        let total = (self.stacks() && spans.len() > 1).then(|| self.shown().filter_map(|(_, own)| own.values.get(at).copied().flatten()).sum::<f64>());
        let row = |tone: Option<Tone>, name: Str, says: Str| {
            let mark = tone.map(|tone| boxed("tv-square").attr("data-tone", tone.name()));
            boxed(if mark.is_some() { "tv-read__row" } else { "tv-read__row is-total" }).maybe(mark).child(text("tv-read__name", name)).child(text("tv-read__value", says))
        };
        let names = self.plot.series.len() > 1;
        let card = boxed("tv-read")
            .child(text("tv-read__title", self.title(at)))
            .all(self.shown().map(|(_, own)| row(Some(own.tone), if names { own.name.clone() } else { self.plot.measure.label.clone() }, self.says(own.values.get(at).copied().flatten()))))
            .maybe(total.map(|total| row(None, self.locale.t("chart.total").into(), self.says(Some(total)))));
        let seen = x - self.gone();
        nodes.push(boxed(if seen > self.wide / 2.0 { "tv-chart__card is-left" } else { "tv-chart__card" }).key("card").attr("aria-hidden", "true").place(Place::X(x.round())).child(card));
        nodes
    }

    fn summary(&self) -> String {
        let names: Vec<&str> = self.shown().map(|(_, own)| &*own.name).collect();
        match self.plot.at.len() {
            0 => format!("{}: {}", self.plot.measure.label, self.locale.t("chart.none")),
            many => format!("{}: {}. {} \u{2013} {}", self.plot.measure.label, names.join(", "), self.title(0), self.title(many - 1)),
        }
    }

    fn plotted(&self) -> Node<ChartMsg> {
        let scale = self.scale_now();
        let high = self.plot.high;
        let y = move |value: f64| high * (1.0 - scale.share(value));
        let ready = self.wide > 0.0;
        let empty = self.plot.at.is_empty() || self.shown().all(|(_, own)| own.values.iter().all(Option::is_none));
        let waits = self.reads.as_ref().is_some_and(|reads| reads.waits);
        let marks = scale.marks();
        let labels = boxed("tv-chart__y").attr("aria-hidden", "true").place(Place::H(high)).all(marks.iter().enumerate().filter(|_| !empty).map(|(nth, value)| text("", scale::mark(&self.locale, &self.plot.measure, &scale, *value)).key(nth as u64).place(Place::Y(y(*value).round()))));
        let grid = boxed("tv-chart__lines").all(marks.iter().enumerate().map(|(nth, value)| boxed(if *value == 0.0 { "is-zero" } else { "" }).key(nth as u64).place(Place::Y(y(*value).round()))));
        let limits = self.plot.limits.iter().enumerate().map(|(nth, limit)| boxed("tv-chart__limit").key(nth as u64).place(Place::Y(y(limit.value).round())).child(text("", format!("{} {}", limit.name, self.says(Some(limit.value))))));
        let moves = |class: &'static str| {
            let node = boxed(class);
            if self.plot.window.is_some() { node.place(Place::X(-self.gone())).place(Place::Var("--beat", format!("{:.0}ms", self.beat.clamp(50.0, 5000.0)))) } else { node }
        };
        let drawn = (ready && !empty).then(|| {
            let shapes = if self.plot.shape == Shape::Bars { vec![("is-bars", self.bars(&y))] } else { self.lines(&y) };
            shapes.into_iter().map(|(class, shape)| boxed(format!("tv-chart__clip {class}{}", if self.plot.window.is_some() { " is-live" } else { "" })).key(class).child(moves("tv-chart__moves").child(shape))).collect::<Vec<_>>()
        });
        let here = self.here.filter(|at| ready && !empty && *at < self.plot.at.len());
        let plot = boxed(if self.seen { "tv-chart__plot" } else { "tv-chart__plot is-still" })
            .key("plot")
            .attr("role", "img")
            .attr("tabindex", "0")
            .attr("aria-label", self.summary())
            .place(Place::H(high))
            .child(grid)
            .maybe(here.filter(|_| self.plot.shape == Shape::Bars).map(|at| boxed("tv-chart__moves is-behind").key("behind").all(self.numbers(at, &y).into_iter().take(1))))
            .all(drawn.into_iter().flatten())
            .child(boxed("tv-chart__limits").all(limits.filter(|_| ready)))
            .maybe(here.map(|at| moves("tv-chart__moves is-over").key("over").all(self.numbers(at, &y).into_iter().skip(usize::from(self.plot.shape == Shape::Bars)))))
            .maybe(waits.then(|| boxed("tv-chart__none").key("waits").child(parts::spinner())))
            .maybe((empty && !waits).then(|| match self.reads.as_ref().and_then(|reads| reads.wrong.clone()) {
                Some(why) => boxed("tv-chart__none").key("wrong").child(busy::failed(&self.locale, self.locale.t("busy.failed").into(), why, ChartMsg::Retry)),
                None => text("tv-chart__none", self.locale.t("chart.none")).key("none"),
            }))
            .on(On::Resize, |event| Some(ChartMsg::Size(event.width)))
            .on(On::Move, |event| Some(if event.phase == Phase::Cancel { ChartMsg::Leave { touch: event.touch } } else { ChartMsg::At { x: event.in_x, touch: event.touch } }))
            .sends(On::Blur, ChartMsg::Close)
            .on(On::Key, |event| {
                Some(match event.text.as_str() {
                    "ArrowLeft" => ChartMsg::Step(-1),
                    "ArrowRight" => ChartMsg::Step(1),
                    "Home" => ChartMsg::Edge { last: false },
                    "End" => ChartMsg::Edge { last: true },
                    "Escape" => ChartMsg::Close,
                    _ => return None,
                })
            });
        let names = boxed("tv-chart__x").attr("aria-hidden", "true").all(if ready && !empty { self.names() } else { Vec::new() }.into_iter().enumerate().map(|(nth, (x, name))| {
            let half = name.chars().count() as f64 * LETTER / 2.0;
            let (class, x) = if x + half > self.wide + 6.0 { ("tv-chart__name is-last", self.wide) } else { ("tv-chart__name", x) };
            boxed(class).key(nth as u64).place(Place::X(x.round())).child(text("", name))
        }));
        let aloud = here.filter(|_| self.aloud).map_or_else(String::new, |at| {
            let all: Vec<String> = self.shown().map(|(_, own)| format!("{} {}", own.name, self.says(own.values.get(at).copied().flatten()))).collect();
            format!("{}: {}", self.title(at), all.join(", "))
        });
        boxed("tv-chart__frame").key("frame").child(labels).child(plot).child(names).child(text("tv-aloud", aloud).attr("role", "status"))
    }

    /// Names under the bars do not fit, and a name may not be left out: the bars
    /// lie down, each beside its name and with its number at the end.
    fn lies(&self) -> bool {
        let plot = &self.plot;
        let longest = || (0..plot.at.len()).map(|at| self.short(at).chars().count()).max().unwrap_or(0) as f64 * LETTER + 6.0;
        plot.shape == Shape::Bars && matches!(plot.axis.kind, FieldKind::Text | FieldKind::Choice(_) | FieldKind::Person) && self.wide > 0.0 && longest() > self.wide / plot.at.len().max(1) as f64
    }

    fn lying(&self) -> Node<ChartMsg> {
        let scale = self.scale_now();
        let percent = |from: f64, to: f64| format!("{:.2}%", (scale.share(to) - scale.share(from)).abs() * 100.0);
        let spans = self.spans();
        let zero = percent(scale.from, 0.0f64.clamp(scale.from, scale.to));
        let rows = (0..self.plot.at.len()).map(|at| {
            let bit = |index: usize, from: f64, to: f64| {
                let own = &self.plot.series[index];
                let hushed = self.loud.is_some_and(|loud| loud != index);
                boxed(if hushed { "tv-rank__bit is-hushed" } else { "tv-rank__bit" })
                    .key(index as u64)
                    .attr("data-tone", own.tone.name())
                    .attr("title", format!("{}: {}", own.name, self.says(Some((to - from).abs()))))
                    .place(Place::Var("--long", percent(from, to)))
            };
            // The noun of a count is said once, over the chart, not at every bar.
            let is_count = matches!(&self.plot.measure.kind, FieldKind::Number { unit, .. } if unit.contains('|'));
            let number = |value: Option<f64>| {
                let says = value.filter(|_| is_count).map_or_else(|| self.says(value), |value| self.locale.bare(&self.plot.measure, &Value::Number(value)));
                text("tv-rank__value", says).key("value")
            };
            let known = spans.iter().filter_map(|(index, own)| own[at].map(|(from, to)| (*index, from, to)));
            let bars: Vec<Node<ChartMsg>> = if self.stacks() {
                let all: Vec<_> = known.collect();
                let total = (!all.is_empty()).then(|| all.iter().map(|(_, from, to)| to - from).sum());
                vec![boxed("tv-rank__bar").all(all.into_iter().map(|(index, from, to)| bit(index, from, to))).child(number(total))]
            } else {
                spans.iter().map(|(index, own)| boxed(if own[at].is_some_and(|(_, to)| to < 0.0) { "tv-rank__bar is-under" } else { "tv-rank__bar" }).key(*index as u64).maybe(own[at].map(|(from, to)| bit(*index, from, to))).child(number(own[at].map(|(_, to)| to)))).collect()
            };
            boxed("tv-rank").key(at as u64).attr("role", "listitem").child(text("tv-rank__name", self.title(at))).child(boxed("tv-rank__bars").all(bars))
        });
        boxed("tv-ranks")
            .key("ranks")
            .attr("role", "list")
            .attr("aria-label", self.plot.measure.label.clone())
            .place(Place::Var("--zero", zero))
            // It stands up again when there is room.
            .on(On::Resize, |event| Some(ChartMsg::Size(event.width - RULER)))
            .all(rows)
    }

    fn leave(&mut self) {
        self.here = None;
        self.aloud = false;
    }
}

impl Control for Chart {
    type Msg = ChartMsg;

    fn view(&self) -> Node<ChartMsg> {
        boxed("tv-chart").child(self.top()).child(if self.as_table { self.table().key("table") } else if self.lies() { self.lying() } else { self.plotted() })
    }

    fn update(&mut self, message: ChartMsg, cx: &mut Cx<ChartMsg>) {
        match message {
            ChartMsg::Size(wide) => {
                cx.draw = (wide - self.wide).abs() >= 0.5;
                // The first size is not a change of anything.
                self.seen = self.wide == 0.0;
                self.wide = wide;
            }
            ChartMsg::At { x, touch } => {
                let here = self.nearest(x);
                cx.draw = here != self.here || self.aloud;
                self.aloud = false;
                self.here = here;
                if touch {
                    self.turn += 1;
                }
            }
            ChartMsg::Leave { touch: true } => {
                self.turn += 1;
                cx.after(STAY_MS, ChartMsg::Fade(self.turn));
                cx.draw = false;
            }
            ChartMsg::Leave { touch: false } | ChartMsg::Close => {
                cx.draw = self.here.is_some();
                self.leave();
            }
            ChartMsg::Fade(turn) => {
                cx.draw = turn == self.turn && self.here.is_some();
                if cx.draw {
                    self.leave();
                }
            }
            ChartMsg::Step(by) => {
                let last = self.plot.at.len().saturating_sub(1);
                let begin = if by > 0 { 0 } else { last };
                self.here = (!self.plot.at.is_empty()).then(|| self.here.map_or(begin, |at| at.saturating_add_signed(by as isize).min(last)));
                self.aloud = true;
            }
            ChartMsg::Edge { last } => {
                self.here = self.plot.at.len().checked_sub(1).map(|end| if last { end } else { 0 });
                self.aloud = true;
            }
            ChartMsg::Turn(id) => {
                if self.off.contains(&id) {
                    self.off.retain(|own| *own != id);
                } else if self.shown().count() > 1 {
                    self.off.push(id);
                    self.loud = None;
                }
                self.seen = true;
                self.held = self.plot.window.map(|_| self.scale());
            }
            ChartMsg::Loud(loud) => {
                let loud = loud.filter(|at| self.plot.series.get(*at).is_some_and(|own| self.is_shown(own)));
                cx.draw = loud != self.loud;
                self.loud = loud;
            }
            ChartMsg::Table => {
                self.as_table = !self.as_table;
                self.leave();
                self.seen = true;
            }
            ChartMsg::Put(plot) => {
                self.plot = plot.joined(&self.locale);
                self.leave();
                self.seen = true;
                self.held = self.plot.window.map(|_| self.scale());
            }
            ChartMsg::Add { at, values } => self.add(at, values),
            ChartMsg::Data(ticket, Answer::Page(page)) if self.reads.as_ref().is_some_and(|reads| reads.asked == ticket.0) => self.rows(page),
            ChartMsg::Data(ticket, Answer::Refused(why)) if self.reads.as_ref().is_some_and(|reads| reads.asked == ticket.0) => {
                if !self.plot.at.is_empty() {
                    cx.say(busy::lost_says(&self.locale, why.clone(), ChartMsg::Retry));
                }
                if let Some(reads) = &mut self.reads {
                    reads.waits = false;
                    reads.wrong = Some(why);
                }
            }
            ChartMsg::Data(_, Answer::Changed) | ChartMsg::Retry => self.read(),
            ChartMsg::Data(..) => cx.draw = false,
        }
    }
}

impl Chart {
    fn add(&mut self, at: f64, values: Vec<Option<f64>>) {
        let many = self.plot.at.len();
        if many == 0 {
            self.epoch = at;
        } else {
            self.beat = at - self.plot.real(many - 1);
        }
        self.plot.at.push(Value::Time(at as i64));
        for (own, value) in self.plot.series.iter_mut().zip(values.into_iter().chain(std::iter::repeat(None))) {
            own.values.push(value);
        }
        // One more on the left than can be seen: the line comes from beyond.
        let from = at - self.plot.window.unwrap_or(f64::INFINITY) - 2.0 * self.beat;
        let old = (0..self.plot.at.len()).take_while(|own| self.plot.real(*own) < from).count();
        self.plot.at.drain(..old);
        for own in &mut self.plot.series {
            own.values.drain(..old);
        }
        self.here = self.here.and_then(|here| here.checked_sub(old));
        let new = self.scale();
        let stays = self.held.is_some_and(|held| held.from <= new.from && held.to >= new.to && new.to - new.from > (held.to - held.from) * 0.45);
        self.seen = !stays;
        if !stays {
            self.held = Some(new);
        }
    }
}
