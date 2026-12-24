// =============================================================================
// File: tentaflow-view/src/outcome/mod.rs
// Purpose: What came out of a piece of a notebook. The same outcome comes in many
//          shapes at once; the one that says most is shown, and a person may look
//          at any other.
// =============================================================================

mod failure;
pub mod html;
mod view;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::chart::{Chart, ChartMsg, Plot, Shape};
use crate::data::json::Json;
use crate::data::{Field, FieldKind, Value};
use crate::ink::{Line, Reader};
use crate::locale::Locale;
use crate::node::Str;
use crate::prose::{self, Block};
use crate::quantum::balls::Part;
use crate::quantum::{amplitudes, Balls, BallsMsg, Circuit, Share, Tied, Wires, WiresMsg};
use crate::run::{Control, Cx, Effect};
use crate::Nested;
use failure::Failure;

pub const CIRCUIT: &str = "application/x-tentaquant-circuit+json";
pub const STATE: &str = "application/x-tentaquant-state+json";
pub const COUNTS: &str = "application/x-tentaquant-counts+json";
pub const CHANCES: &str = "application/x-tentaquant-probs+json";
pub const FAILURE: &str = "text/x-traceback";

/// The one that says most stands first.
const ORDER: [&str; 11] = [CIRCUIT, STATE, COUNTS, CHANCES, FAILURE, "image/png", "image/jpeg", "text/html", "text/markdown", "application/json", "text/plain"];
/// So many lines are seen before somebody asks for all.
const LINES: usize = 24;
/// And so many at most: a longer text belongs in a file.
const MOST: usize = 2000;
const BARS: usize = 32;
const ROWS: usize = 12;

/// What is read once from what came.
enum Shown {
    Circuit(Nested<Wires>),
    State { wires: usize, parts: Vec<Part>, balls: Option<Nested<Balls>>, ties: Vec<Tied> },
    /// The bars, how many there are of them, and how many times it was measured.
    Shares { all: Vec<Share>, times: Option<u64> },
    /// More than one measurement of the same.
    Many(Nested<Chart>, Option<u64>),
    Failure(Failure),
    Picture(Str),
    Prose(Vec<Block>),
    Data(Json),
    Lines { lines: Vec<Line>, left: usize },
    /// It came broken; as it is written.
    Broken,
}

#[derive(Clone, Debug)]
pub enum OutcomeMsg {
    /// What came: a name of a shape, and the outcome in it.
    Set(Rc<Json>),
    Show(usize),
    /// All of a long one, or only its beginning.
    All,
    Fold(Str),
    More(Str),
    /// The way to a failure.
    Trace,
    Copy,
    CopyOf(Str),
    Wires(WiresMsg),
    Balls(BallsMsg),
    Chart(ChartMsg),
}

pub struct Outcome {
    locale: Locale,
    label: Str,
    all: Vec<(&'static str, Json)>,
    at: usize,
    shown: Shown,
    whole: bool,
    /// Parts of the data that were opened or closed by hand.
    turned: HashSet<Str>,
    more: HashMap<Str, usize>,
    trace: bool,
}

/// One text, or a list of its lines as notebooks keep it.
fn text_of(own: &Json) -> String {
    match own {
        Json::Text(own) => own.to_string(),
        Json::List(all) => {
            let lines: Vec<&str> = all.iter().filter_map(|own| own.text().map(|own| &**own)).collect();
            // The file of a notebook keeps the ends of lines, a traceback does not.
            lines.join(if lines.iter().rev().skip(1).any(|own| own.ends_with('\n')) { "" } else { "\n" })
        }
        Json::Nothing => String::new(),
        own => own.write(),
    }
}

fn lines_of(says: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    Reader::default().read(says.trim_end_matches(['\n', '\r']), 0, &mut lines);
    lines
}

/// The place of a state among all of them; letters between registers do not count.
fn place_of(name: &str) -> usize {
    name.chars().filter(|own| matches!(own, '0' | '1')).take(63).fold(0, |all, own| all << 1 | usize::from(own == '1'))
}

impl Outcome {
    pub fn new(locale: Locale, label: impl Into<Str>) -> Outcome {
        Outcome { locale, label: label.into(), all: Vec::new(), at: 0, shown: Shown::Broken, whole: false, turned: HashSet::new(), more: HashMap::new(), trace: false }
    }

    /// The shape that is seen now.
    pub fn shape(&self) -> Option<&'static str> {
        self.all.get(self.at).map(|own| own.0)
    }

    fn show(&mut self, at: usize, cx: &mut Cx<OutcomeMsg>) {
        (self.at, self.whole, self.trace) = (at, false, false);
        let Some((shape, own)) = self.all.get(at) else {
            self.shown = Shown::Broken;
            return;
        };
        self.shown = match *shape {
            CIRCUIT => match Circuit::read(own.get("circuit").unwrap_or(own)) {
                Some(circuit) => {
                    let mut wires = Nested::new("wires", Wires::new(self.locale.clone(), self.label.clone()).walks());
                    wires.update(WiresMsg::Set(Rc::new(circuit)), cx, OutcomeMsg::Wires);
                    if let Some(step) = own.get("step").and_then(Json::count) {
                        wires.update(WiresMsg::Step(step), cx, OutcomeMsg::Wires);
                    }
                    Shown::Circuit(wires)
                }
                None => Shown::Broken,
            },
            STATE => self.state(own, cx),
            COUNTS => self.counts(own),
            CHANCES => {
                let wires = own.get("numQubits").and_then(Json::count);
                let all: Vec<f64> = own.get("probabilities").unwrap_or(own).list().iter().filter_map(Json::number).collect();
                let wires = wires.unwrap_or(all.len().max(2).ilog2() as usize);
                let all: Vec<Share> = all.iter().enumerate().filter(|own| *own.1 > 0.0 || all.len() <= 16).map(|(at, share)| Share::new(at, crate::quantum::state(at, wires), *share)).collect();
                if all.is_empty() { Shown::Broken } else { Shown::Shares { all, times: None } }
            }
            FAILURE => Shown::Failure(Failure::read(&text_of(own))),
            "image/png" | "image/jpeg" => {
                let says: String = text_of(own).split_whitespace().collect();
                let is_whole = says.len() > 20 && says.bytes().all(|own| own.is_ascii_alphanumeric() || matches!(own, b'+' | b'/' | b'='));
                match says.starts_with(&format!("data:{shape};base64,")) {
                    true => Shown::Picture(says.into()),
                    false if is_whole => Shown::Picture(format!("data:{shape};base64,{says}").into()),
                    false => Shown::Broken,
                }
            }
            "text/html" => Shown::Prose(html::read(&text_of(own))),
            "text/markdown" => Shown::Prose(prose::read(&text_of(own), false)),
            "application/json" => Shown::Data(own.clone()),
            _ => {
                let mut lines = lines_of(&text_of(own));
                let left = lines.len().saturating_sub(MOST);
                lines.truncate(MOST);
                Shown::Lines { lines, left }
            }
        };
    }

    fn state(&self, own: &Json, cx: &mut Cx<OutcomeMsg>) -> Shown {
        let two = |own: &Json| Some((own.list().first()?.number()?, own.list().get(1)?.number()?));
        let mut parts: Vec<Part> = match own.get("amplitudes") {
            Some(all) => {
                let all: Vec<f64> = all.list().iter().filter_map(Json::number).collect();
                all.chunks_exact(2).enumerate().map(|(at, own)| Part { at, re: own[0], im: own[1] }).collect()
            }
            None => own.get("top").map(Json::list).unwrap_or_default().iter().filter_map(|own| two(own.get("amplitude")?).and_then(|(re, im)| Some(Part { at: own.get("index")?.count()?, re, im }))).collect(),
        };
        let points = own.get("bloch").map(Json::list).unwrap_or_default();
        let mut balls: Vec<[f64; 3]> = if points.first().is_some_and(|own| own.number().is_some()) {
            points.chunks_exact(3).filter_map(|own| Some([own[0].number()?, own[1].number()?, own[2].number()?])).collect()
        } else {
            points.iter().filter_map(|own| Some([own.list().first()?.number()?, own.list().get(1)?.number()?, own.list().get(2)?.number()?])).collect()
        };
        let most = parts.iter().map(|own| own.at).max().unwrap_or(0);
        let wires = own.get("numQubits").and_then(Json::count).unwrap_or(if balls.is_empty() { (usize::BITS - most.leading_zeros()).max(1) as usize } else { balls.len() }).min(63);
        parts = amplitudes::largest(&parts);
        // All of them came, so the balls are known too.
        if balls.is_empty() && (parts.iter().map(Part::share).sum::<f64>() - 1.0).abs() < 1e-6 {
            balls = amplitudes::balls(wires, &parts);
        }
        if parts.is_empty() && balls.is_empty() {
            return Shown::Broken;
        }
        let ties = own.get("pairs").map(Json::list).unwrap_or_default().iter().filter_map(|own| {
            let (one, two) = two(own.get("qubits")?)?;
            Some(Tied { one: one as usize, two: two as usize, knows: own.get("mutualInformation")?.number()?, tied: own.get("concurrence")?.number()? })
        });
        let ties = ties.filter(|own| own.one < wires && own.two < wires).collect();
        let balls = (!balls.is_empty()).then(|| {
            let mut own = Nested::new("balls", Balls::new(self.locale.clone()));
            own.update(BallsMsg::Set(Rc::new(balls)), cx, OutcomeMsg::Balls);
            own
        });
        Shown::State { wires, parts, balls, ties }
    }

    fn counts(&self, own: &Json) -> Shown {
        let read = |own: &Json| own.named().iter().filter_map(|(name, own)| Some((name.clone(), own.number()?))).collect::<Vec<_>>();
        let mut all: Vec<(Str, Vec<(Str, f64)>)> = match own.get("series") {
            Some(series) => series.list().iter().filter_map(|own| Some((own.get("name").or(own.get("id")).and_then(Json::text).cloned().unwrap_or_default(), read(own.get("counts")?)))).collect(),
            None => own.get("counts").map(|own| vec![(Str::from(""), read(own))]).unwrap_or_default(),
        };
        all.retain(|own| own.1.iter().any(|own| own.1 > 0.0));
        let times = own.get("shots").and_then(Json::count).map(|own| own as u64);
        let sum = |own: &[(Str, f64)]| own.iter().map(|own| own.1).sum::<f64>();
        let ideal = all.iter().position(|own| own.0.to_lowercase().contains("ideal")).filter(|_| all.len() == 2);
        if let Some(ideal) = ideal.or((all.len() == 1).then_some(1)) {
            let exact = (all.len() == 2).then(|| all.remove(ideal).1);
            let own = all.remove(0).1;
            let (whole, exact_whole) = (sum(&own), exact.as_ref().map_or(1.0, |own| sum(own)));
            let mut names: Vec<Str> = own.iter().chain(exact.iter().flatten()).map(|own| own.0.clone()).collect();
            names.sort();
            names.dedup();
            let find = |all: &[(Str, f64)], name: &str| all.iter().find(|own| &*own.0 == name).map_or(0.0, |own| own.1);
            let all = names
                .into_iter()
                .map(|name| {
                    let count = find(&own, &name);
                    // Numbers below one are shares already, nobody counted them.
                    let times = (whole > 1.5).then_some(count.round() as u64);
                    Share { ideal: exact.as_ref().map(|own| find(own, &name) / exact_whole), times, ..Share::new(place_of(&name), name, count / whole) }
                })
                .collect();
            return Shown::Shares { all, times: times.or((whole > 1.5).then_some(whole.round() as u64)) };
        }
        if all.is_empty() {
            return Shown::Broken;
        }
        // The states that matter in any of them, in their order.
        let mut names: Vec<(Str, f64)> = Vec::new();
        for (_, own) in &all {
            let whole = sum(own);
            for (name, count) in own {
                match names.iter_mut().find(|own| own.0 == *name) {
                    Some(had) => had.1 = had.1.max(count / whole),
                    None => names.push((name.clone(), count / whole)),
                }
            }
        }
        names.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        names.truncate(16);
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let mut plot = Plot::new(Shape::Bars, Field::new("state", self.locale.t("q.state"), FieldKind::Text), Field::new("share", self.locale.t("q.chance"), FieldKind::Number { decimals: 1, unit: "%".into() })).at(names.iter().map(|own| Value::Text(own.0.clone())));
        for (nth, (name, own)) in all.iter().enumerate() {
            let whole = sum(own);
            plot = plot.series(&nth.to_string(), name, names.iter().map(|(state, _)| Some(own.iter().find(|own| own.0 == *state).map_or(0.0, |own| own.1 / whole * 100.0))));
        }
        Shown::Many(Nested::new("chart", Chart::new(plot, self.locale.clone())), times)
    }

    /// What goes to another program: the words, or the data as they are written.
    fn plain(&self) -> String {
        match (&self.shown, self.all.get(self.at)) {
            (Shown::Prose(blocks), _) => prose::bare(blocks),
            (Shown::Lines { .. } | Shown::Failure(_), Some((_, own))) => lines_of(&text_of(own)).iter().map(Line::says).collect::<Vec<_>>().join("\n"),
            (_, Some((_, own))) => own.write(),
            _ => String::new(),
        }
    }

    /// How much of it there is, in lines or in bars.
    fn size(&self) -> usize {
        match &self.shown {
            Shown::Prose(blocks) => html::size(blocks),
            Shown::Lines { lines, .. } => lines.len(),
            Shown::Shares { all, .. } => all.len(),
            Shown::State { parts, .. } => parts.len(),
            _ => 0,
        }
    }

    /// How much of it is seen at first.
    fn first(&self) -> usize {
        match &self.shown {
            Shown::Shares { .. } => BARS,
            Shown::State { .. } => ROWS,
            _ => LINES,
        }
    }

    fn is_long(&self) -> bool {
        // Nobody asks for two more lines.
        self.size() > self.first() + self.first() / 6
    }

    fn is_open(&self, path: &str, deep: usize, many: usize) -> bool {
        // The first step is open, and what is in it when it is short.
        let open = deep == 0 || (deep == 1 && many <= 6);
        open != self.turned.contains(path)
    }
}

impl Control for Outcome {
    type Msg = OutcomeMsg;

    fn view(&self) -> crate::Node<OutcomeMsg> {
        self.draw()
    }

    fn update(&mut self, message: OutcomeMsg, cx: &mut Cx<OutcomeMsg>) {
        match message {
            OutcomeMsg::Set(own) => {
                let (had, was) = (self.shape(), std::mem::take(&mut self.all));
                self.all = ORDER.into_iter().filter_map(|shape| own.get(shape).filter(|own| **own != Json::Nothing).map(|own| (shape, own.clone()))).collect();
                if was == self.all && !was.is_empty() {
                    cx.draw = false;
                    return;
                }
                self.turned.clear();
                self.more.clear();
                // The one a person looked at stays when the same piece runs again.
                let at = self.all.iter().position(|own| Some(own.0) == had && was.iter().map(|own| own.0).eq(self.all.iter().map(|own| own.0)));
                self.show(at.unwrap_or(0), cx);
            }
            OutcomeMsg::Show(at) => self.show(at, cx),
            OutcomeMsg::All => self.whole = !self.whole,
            OutcomeMsg::Fold(path) => {
                if !self.turned.remove(&path) {
                    self.turned.insert(path);
                }
            }
            OutcomeMsg::More(path) => *self.more.entry(path).or_insert(1) += 1,
            OutcomeMsg::Trace => self.trace = !self.trace,
            OutcomeMsg::Copy => {
                cx.effects.push(Effect::Copy(self.plain()));
                cx.draw = false;
            }
            OutcomeMsg::CopyOf(says) => {
                cx.effects.push(Effect::Copy(says.to_string()));
                cx.draw = false;
            }
            OutcomeMsg::Wires(message) => {
                if let Shown::Circuit(own) = &mut self.shown {
                    own.update(message, cx, OutcomeMsg::Wires);
                }
            }
            OutcomeMsg::Balls(message) => {
                if let Shown::State { balls: Some(own), .. } = &mut self.shown {
                    own.update(message, cx, OutcomeMsg::Balls);
                }
            }
            OutcomeMsg::Chart(message) => {
                if let Shown::Many(own, _) = &mut self.shown {
                    own.update(message, cx, OutcomeMsg::Chart);
                }
            }
        }
    }
}
