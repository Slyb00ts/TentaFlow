// =============================================================================
// File: tentaflow-view/src/output/mod.rs
// Purpose: What a job says while it works: lines that come by themselves, in steps
//          that fold when they are done, with the end in sight until somebody goes up
//          to read. The owner gives it text (`Came`), steps and the end, and gets
//          `save` when somebody wants it as a file.
// =============================================================================

mod view;

use std::collections::BTreeSet;

use crate::data::{Tone, Value};
use crate::find::{Find, FindMsg};
use crate::ink::{Line, Reader};
use crate::locale::Locale;
use crate::node::{Caret, Does, Phase, Str, Written};
use crate::run::{Control, Cx};

const SETTLE_MS: u32 = 220;
const TICK_MS: u32 = 1000;
/// How long a new line can be told from the others.
const FRESH_MS: u32 = 260;
/// Drawn above and below what is seen, in rows.
const OVER: f64 = 14.0;
/// Lines that are kept, and how many go at once when there are more.
const MOST: usize = 50_000;
const GO: usize = 5_000;
/// How much higher than a line the name of a step is.
const HEAD: f64 = 14.0;
/// Narrower than this long lines are broken, unless somebody wants them whole.
const NARROW: f64 = 560.0;

/// How a job, or a step of it, stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stand {
    #[default]
    Waits,
    Runs,
    Done,
    /// It never began: something before it went wrong.
    Skipped,
    Stopped,
    Failed(Str),
}

impl Stand {
    fn is_over(&self) -> bool {
        !matches!(self, Stand::Waits | Stand::Runs)
    }

    fn tone(&self) -> Tone {
        match self {
            Stand::Waits | Stand::Skipped => Tone::Plain,
            Stand::Runs => Tone::Accent,
            Stand::Done => Tone::Good,
            Stand::Stopped => Tone::Warn,
            Stand::Failed(_) => Tone::Bad,
        }
    }
}

#[derive(Clone, Debug)]
pub enum OutputMsg {
    /// More text; `at` when it was written, in milliseconds, if that is not now.
    Came { says: String, at: Option<i64> },
    /// The next step begins, and the one before it is done.
    Step { name: Str, at: Option<i64> },
    Over { how: Stand, at: Option<i64> },
    /// Everything from the beginning.
    Fresh,
    Write { own: Written, phase: Phase },
    Scrolled { top: f64, under: f64 },
    Sized(f64, f64),
    Letter(f64, f64),
    /// Down or up by so many rows, or as far as it goes.
    Go(f64),
    MarkAll,
    Fold(usize),
    FoldAll(bool),
    Settled,
    Tick(u32),
    Seen(usize),
    End,
    Find(FindMsg),
    NextProblem,
    Wrap,
    Clock,
    CopyAll,
    Save,
    More,
    Shut,
}

struct Row {
    at: i64,
    tone: Option<Tone>,
}

struct Step {
    name: Str,
    /// Its first line.
    first: usize,
    stand: Stand,
    began: i64,
    ended: i64,
    shut: bool,
    /// Somebody opened or folded it; it does not fold by itself any more.
    held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Step(usize),
    Line(usize),
}

pub struct Output {
    locale: Locale,
    name: Option<Str>,
    stand: Stand,
    began: Option<i64>,
    ended: i64,
    lines: Vec<Line>,
    rows: Vec<Row>,
    /// Lines that were here before the first one there is.
    gone: usize,
    steps: Vec<Step>,
    /// Steps up to here began.
    begun: usize,
    /// It is known how many steps there will be.
    planned: bool,
    reader: Reader,
    problems: BTreeSet<usize>,
    items: Vec<Item>,
    /// Where each item begins; one more at the end says how high all of it is.
    tops: Vec<f64>,
    widest: usize,
    marked: Option<(Caret, Caret)>,
    find: Find,
    wraps: Option<bool>,
    clock: bool,
    settles: bool,
    more: bool,
    top: f64,
    wide: f64,
    high: f64,
    letter: (f64, f64),
    away: bool,
    /// Lines that came while somebody read above.
    unseen: usize,
    /// Lines from here on have just come.
    fresh: usize,
    turn: u32,
}

impl Output {
    pub fn new(locale: Locale) -> Output {
        Output {
            locale,
            name: None,
            stand: Stand::Waits,
            began: None,
            ended: 0,
            lines: Vec::new(),
            rows: Vec::new(),
            gone: 0,
            steps: Vec::new(),
            begun: 0,
            planned: false,
            reader: Reader::default(),
            problems: BTreeSet::new(),
            items: Vec::new(),
            tops: vec![0.0],
            widest: 0,
            marked: None,
            find: Find::default(),
            wraps: None,
            clock: false,
            settles: false,
            more: false,
            top: 0.0,
            wide: 0.0,
            high: 0.0,
            letter: (7.2, 20.0),
            away: false,
            unseen: 0,
            fresh: usize::MAX,
            turn: 0,
        }
    }

    pub fn named(mut self, name: &str) -> Output {
        self.name = Some(name.into());
        self
    }

    /// Steps that are known before they begin.
    pub fn planned<'a>(mut self, names: impl IntoIterator<Item = &'a str>) -> Output {
        self.steps = names.into_iter().map(|name| Step { name: name.into(), first: 0, stand: Stand::Waits, began: 0, ended: 0, shut: false, held: false }).collect();
        self.planned = !self.steps.is_empty();
        self.lay(0);
        self
    }

    pub fn stand(&self) -> &Stand {
        &self.stand
    }

    pub fn text(&self) -> String {
        self.lines.iter().map(Line::says).collect::<Vec<_>>().join("\n")
    }

    fn now(&self, at: Option<i64>) -> i64 {
        at.or_else(|| self.locale.present()).unwrap_or(0)
    }

    // ---- places -----------------------------------------------------------------

    fn is_wrapped(&self) -> bool {
        self.wraps.unwrap_or(self.wide > 0.0 && self.wide < NARROW)
    }

    fn is_narrow(&self) -> bool {
        self.wide > 0.0 && self.wide < NARROW
    }

    fn gutter(&self) -> f64 {
        if self.is_narrow() && !self.clock {
            return 14.0;
        }
        let digits = if self.clock { 8 } else { (self.gone + self.lines.len()).to_string().len().max(3) };
        (digits as f64 * self.letter.0 + 26.0).ceil()
    }

    fn columns(&self) -> usize {
        if !self.is_wrapped() || self.wide == 0.0 {
            return usize::MAX;
        }
        (((self.wide - self.gutter() - 28.0) / self.letter.0) as usize).max(8)
    }

    /// The step the line belongs to.
    fn step_of(&self, line: usize) -> Option<usize> {
        self.steps[..self.begun].partition_point(|step| step.first <= line).checked_sub(1)
    }

    /// One more than the last line of the step.
    fn last_of(&self, step: usize) -> usize {
        if step + 1 < self.begun { self.steps[step + 1].first } else { self.lines.len() }
    }

    fn high_of(&self, item: Item, columns: usize) -> f64 {
        match item {
            Item::Step(_) => self.letter.1 + HEAD,
            Item::Line(nth) => self.letter.1 * if columns == usize::MAX { 1.0 } else { self.lines[nth].rows(columns) as f64 },
        }
    }

    /// Works out again where everything from this line on stands.
    fn lay(&mut self, from: usize) {
        let from = if from == 0 { 0 } else { from.min(self.lines.len()) };
        let keep = if from == 0 { 0 } else { self.items.partition_point(|item| matches!(item, Item::Line(own) if *own < from) || matches!(item, Item::Step(own) if *own < self.begun && self.steps[*own].first < from)) };
        self.items.truncate(keep);
        self.tops.truncate(keep + 1);
        if keep == 0 {
            self.widest = 0;
        }
        let columns = self.columns();
        let mut all = Vec::new();
        let mut line = from;
        let mut step = self.steps[..self.begun].partition_point(|own| own.first < from);
        let mut shut = step.checked_sub(1).is_some_and(|own| self.steps[own].shut);
        loop {
            while step < self.begun && self.steps[step].first <= line {
                all.push(Item::Step(step));
                shut = self.steps[step].shut;
                step += 1;
            }
            if line >= self.lines.len() {
                break;
            }
            if shut {
                line = self.steps.get(step).filter(|_| step < self.begun).map_or(self.lines.len(), |own| own.first);
                continue;
            }
            all.push(Item::Line(line));
            line += 1;
        }
        all.extend((self.begun..self.steps.len()).map(Item::Step));
        for item in all {
            if let Item::Line(nth) = item {
                self.widest = self.widest.max(self.lines[nth].columns(self.lines[nth].long()));
            }
            let end = self.tops[self.items.len()] + self.high_of(item, columns);
            self.items.push(item);
            self.tops.push(end);
        }
        // The page moves up when there is less to scroll, and says so only later.
        self.top = self.top.min((self.tops[self.items.len()] - self.high).max(0.0));
    }

    fn item_of(&self, line: usize) -> Option<usize> {
        let step = self.step_of(line);
        let shut = step.is_some_and(|own| self.steps[own].shut);
        // A step stands before its lines, wherever it begins.
        let at = self.items.partition_point(|item| match item {
            Item::Line(own) => *own < line,
            Item::Step(own) => *own < self.begun && self.steps[*own].first <= line,
        });
        (!shut && self.items.get(at) == Some(&Item::Line(line))).then_some(at)
    }

    /// Items to draw: what is seen and a little more, and the ends of what is marked.
    fn drawn(&self) -> Vec<usize> {
        let over = OVER * self.letter.1;
        let end = self.top + if self.high == 0.0 { 800.0 } else { self.high } + over;
        let from = self.tops.partition_point(|top| *top <= self.top - over).saturating_sub(1).min(self.items.len());
        let to = self.tops.partition_point(|top| *top < end).min(self.items.len());
        let mut all: Vec<usize> = (from..to).collect();
        let first = Caret { line: self.first_shown(), at: 0 };
        let (a, b) = self.marked.unwrap_or((first, first));
        for own in [a.line, b.line] {
            if let Some(at) = self.item_of(own) {
                if let Err(place) = all.binary_search(&at) {
                    all.insert(place, at);
                }
            }
        }
        all
    }

    /// The cursor nobody sees rests in the first line there is.
    fn first_shown(&self) -> usize {
        self.items.iter().find_map(|item| if let Item::Line(own) = item { Some(*own) } else { None }).unwrap_or(0)
    }

    /// The step whose name went over the top edge while its lines are still seen.
    fn pinned(&self) -> Option<usize> {
        let at = self.tops.partition_point(|top| *top <= self.top).checked_sub(1)?;
        match self.items.get(at)? {
            Item::Line(line) if self.top > 0.0 => self.step_of(*line),
            Item::Step(own) if self.top > self.tops[at] && *own < self.begun && !self.steps[*own].shut => Some(*own),
            _ => None,
        }
    }

    // ---- what comes -----------------------------------------------------------------

    fn came(&mut self, says: &str, at: Option<i64>, cx: &mut Cx<OutputMsg>) {
        let at = self.now(at);
        self.starts(at, cx);
        let had = self.lines.len();
        let from = self.begun.checked_sub(1).map_or(0, |own| self.steps[own].first);
        let touched = self.reader.read(says, from, &mut self.lines);
        if touched == usize::MAX {
            cx.draw = false;
            return;
        }
        self.rows.truncate(self.lines.len());
        self.rows.resize_with(self.lines.len(), || Row { at, tone: None });
        for nth in touched..self.lines.len() {
            self.rows[nth].tone = tone(self.lines[nth].says());
            if self.rows[nth].tone.is_some() { self.problems.insert(nth) } else { self.problems.remove(&nth) };
        }
        self.problems.split_off(&self.lines.len());
        let came = self.lines.len().saturating_sub(had);
        if self.away {
            self.unseen += came;
        } else if came > 0 {
            if self.fresh == usize::MAX {
                self.fresh = had;
            }
            cx.after(FRESH_MS, OutputMsg::Seen(self.gone + self.lines.len()));
        }
        if self.lines.len() > MOST {
            self.forget(GO);
            self.lay(0);
            self.look(0);
        } else {
            self.lay(touched);
            self.look(touched);
        }
        let last = self.lines.len() - 1;
        if let Some((from, to)) = &mut self.marked {
            (from.line, to.line) = (from.line.min(last), to.line.min(last));
        }
    }

    /// The oldest lines go.
    fn forget(&mut self, many: usize) {
        self.lines.drain(..many);
        self.rows.drain(..many);
        self.gone += many;
        self.reader.forget(many);
        self.problems = self.problems.iter().filter_map(|own| own.checked_sub(many)).collect();
        self.fresh = if self.fresh == usize::MAX { usize::MAX } else { self.fresh.saturating_sub(many) };
        for step in &mut self.steps {
            step.first = step.first.saturating_sub(many);
        }
        self.marked = self.marked.filter(|(from, to)| from.line.min(to.line) >= many).map(|(from, to)| (Caret { line: from.line - many, ..from }, Caret { line: to.line - many, ..to }));
    }

    fn starts(&mut self, at: i64, cx: &mut Cx<OutputMsg>) {
        if self.stand == Stand::Waits {
            self.stand = Stand::Runs;
            self.began = Some(at);
            self.turn += 1;
            cx.after(TICK_MS, OutputMsg::Tick(self.turn));
        }
    }

    /// The step that goes on now is over.
    fn ends(&mut self, how: Stand, at: i64) -> bool {
        let follows = !self.away;
        let Some(step) = self.begun.checked_sub(1).map(|nth| &mut self.steps[nth]).filter(|own| own.stand == Stand::Runs) else { return false };
        // A step that is done has nothing more to say.
        let folds = how == Stand::Done && follows && !step.held;
        (step.stand, step.ended) = (how, at);
        step.shut |= folds;
        folds
    }

    fn step(&mut self, name: Str, at: Option<i64>, cx: &mut Cx<OutputMsg>) {
        let at = self.now(at);
        self.starts(at, cx);
        let folds = self.ends(Stand::Done, at);
        let first = self.lines.len();
        let own = Step { name: name.clone(), first, stand: Stand::Runs, began: at, ended: 0, shut: false, held: false };
        match (self.begun..self.steps.len()).find(|nth| self.steps[*nth].name == name) {
            Some(nth) => {
                for step in &mut self.steps[self.begun..nth] {
                    (step.stand, step.first) = (Stand::Skipped, first);
                }
                self.steps[nth] = own;
                self.begun = nth + 1;
            }
            None => {
                self.steps.insert(self.begun, own);
                self.begun += 1;
            }
        }
        self.reader.begin(first);
        self.lay(0);
        self.settle(folds, cx);
    }

    fn over(&mut self, how: Stand, at: Option<i64>, cx: &mut Cx<OutputMsg>) {
        let at = self.now(at);
        self.starts(at, cx);
        self.ends(how.clone(), at);
        for step in &mut self.steps[self.begun..] {
            step.stand = Stand::Skipped;
        }
        (self.stand, self.ended) = (how, at);
        self.turn += 1;
        self.lay(0);
        self.settle(true, cx);
    }

    fn settle(&mut self, moves: bool, cx: &mut Cx<OutputMsg>) {
        if moves {
            self.settles = true;
            cx.after(SETTLE_MS, OutputMsg::Settled);
        }
    }

    // ---- finding ----------------------------------------------------------------------

    fn look(&mut self, from: usize) {
        if self.find.open || !self.find.hits.is_empty() {
            self.find.look(from, self.lines.len(), |nth| self.lines[nth].says());
        }
    }

    fn ends_of(&self) -> (Caret, Caret) {
        self.marked.map_or_else(|| (Caret { line: self.first_shown(), at: 0 }, Caret { line: self.first_shown(), at: 0 }), |(from, to)| (from.min(to), from.max(to)))
    }

    /// Marks it, and brings it into sight.
    fn show(&mut self, line: usize, from: usize, to: usize, cx: &mut Cx<OutputMsg>) {
        if let Some(step) = self.step_of(line).filter(|own| self.steps[*own].shut) {
            (self.steps[step].shut, self.steps[step].held) = (false, true);
            self.lay(0);
            self.settle(true, cx);
        }
        self.marked = Some((Caret { line, at: from }, Caret { line, at: to }));
        let Some(at) = self.item_of(line) else { return };
        let (top, head) = (self.tops[at], self.letter.1 + HEAD);
        if top < self.top + head || self.tops[at + 1] > self.top + self.high - self.letter.1 {
            let y = (top - self.high / 3.0).clamp(0.0, (self.tops[self.items.len()] - self.high).max(0.0));
            // What is seen is not the end any more, even before the page says so.
            self.top = y;
            cx.effects.push(crate::Effect::Scroll { key: "scroll".into(), x: None, y: Some(y) });
        }
    }

    fn finds(&mut self, message: FindMsg, cx: &mut Cx<OutputMsg>) {
        let (from, to) = self.ends_of();
        let mut next = None;
        match message {
            FindMsg::Open { .. } => {
                self.more = false;
                let marked = self.marked.map_or(String::new(), |_| self.copy(from, to));
                self.find.opens(marked, (from, to), false, cx);
                self.look(0);
            }
            FindMsg::Says(says) => {
                self.find.says = says;
                self.look(0);
                next = Some((from, from, false));
            }
            FindMsg::How(how) => {
                self.find.turn(how);
                self.look(0);
                next = Some((from, from, false));
            }
            FindMsg::Next { back } => {
                if !self.find.open && !self.find.says.is_empty() {
                    self.find.open = true;
                    self.look(0);
                }
                next = Some((from, to, back));
            }
            FindMsg::Shut => {
                self.find.open = false;
                self.find.hits.clear();
                cx.focus("lines");
            }
            FindMsg::With(_) | FindMsg::Put { .. } => cx.draw = false,
        }
        if let Some((from, to, back)) = next {
            if let Some((line, from, to)) = self.find.next(from, to, back).map(|hit| (hit.line, hit.from, hit.to)) {
                self.show(line, from, to, cx);
            }
        }
    }

    fn copy(&self, from: Caret, to: Caret) -> String {
        let all = (from.line..=to.line).filter_map(|nth| {
            let line = self.lines.get(nth)?;
            let a = if nth == from.line { from.at.min(line.long()) } else { 0 };
            let b = if nth == to.line { to.at.min(line.long()) } else { line.long() };
            Some(line.slice(a, b.max(a)))
        });
        all.collect::<Vec<_>>().join("\n")
    }
}

impl Control for Output {
    type Msg = OutputMsg;

    fn view(&self) -> crate::Node<OutputMsg> {
        self.draw()
    }

    fn update(&mut self, message: OutputMsg, cx: &mut Cx<OutputMsg>) {
        match message {
            OutputMsg::Came { says, at } => self.came(&says, at, cx),
            OutputMsg::Step { name, at } => self.step(name, at, cx),
            OutputMsg::Over { how, at } => self.over(how, at, cx),
            OutputMsg::Fresh => {
                let steps: Vec<Str> = self.steps.iter().map(|own| own.name.clone()).collect();
                let new = Output::new(self.locale.clone()).planned(steps.iter().map(|own| &**own));
                *self = Output { name: self.name.take(), wraps: self.wraps, clock: self.clock, wide: self.wide, high: self.high, letter: self.letter, turn: self.turn + 1, ..new };
                self.lay(0);
            }
            OutputMsg::Write { own, phase } => match own.does {
                Does::Go => {
                    self.marked = (own.from != own.to).then_some((own.from, own.to));
                    cx.draw = phase != Phase::Move;
                }
                Does::Copy | Does::Cut => cx.effects.push(crate::Effect::Clip { text: self.copy(own.from, own.to), html: String::new(), marks: String::new() }),
                _ => cx.draw = false,
            },
            OutputMsg::Scrolled { top, under } => {
                let had = (self.drawn(), self.pinned(), self.away);
                self.top = top;
                self.away = under > self.letter.1;
                if !self.away {
                    self.unseen = 0;
                }
                cx.draw = had != (self.drawn(), self.pinned(), self.away);
            }
            OutputMsg::Sized(wide, high) => {
                if (wide, high) == (self.wide, self.high) {
                    cx.draw = false;
                    return;
                }
                let had = (self.columns(), self.gutter());
                (self.wide, self.high) = (wide, high);
                if had != (self.columns(), self.gutter()) {
                    self.lay(0);
                }
            }
            OutputMsg::Letter(wide, high) => {
                if wide <= 0.0 || (wide, high) == self.letter {
                    cx.draw = false;
                    return;
                }
                self.letter = (wide, high);
                self.lay(0);
            }
            OutputMsg::Go(rows) => {
                cx.draw = false;
                let y = if rows.is_infinite() && rows > 0.0 { rows } else { (self.top + if rows.abs() < 1.0 { rows * self.high } else { rows * self.letter.1 }).max(0.0) };
                cx.effects.push(crate::Effect::Scroll { key: "scroll".into(), x: None, y: Some(y) });
            }
            OutputMsg::MarkAll => {
                let line = self.lines.len().saturating_sub(1);
                self.marked = Some((Caret::default(), Caret { line, at: self.lines.last().map_or(0, Line::long) }));
            }
            OutputMsg::Fold(nth) => {
                (self.steps[nth].shut, self.steps[nth].held) = (!self.steps[nth].shut, true);
                self.unmark();
                // The name of the step stays where the hand is.
                if self.steps[nth].shut {
                    if let Some(at) = self.items.iter().position(|item| *item == Item::Step(nth)).filter(|at| self.tops[*at] < self.top) {
                        cx.effects.push(crate::Effect::Scroll { key: "scroll".into(), x: None, y: Some(self.tops[at]) });
                    }
                }
                self.lay(0);
                self.settle(true, cx);
            }
            OutputMsg::FoldAll(shut) => {
                self.more = false;
                for step in &mut self.steps[..self.begun] {
                    (step.shut, step.held) = (shut, true);
                }
                self.unmark();
                self.lay(0);
                self.settle(true, cx);
            }
            OutputMsg::Settled => self.settles = false,
            OutputMsg::Seen(many) => {
                if many == self.gone + self.lines.len() {
                    self.fresh = usize::MAX;
                }
                cx.draw = self.fresh == usize::MAX;
            }
            OutputMsg::Tick(turn) => {
                cx.draw = turn == self.turn && self.stand == Stand::Runs;
                if cx.draw {
                    cx.after(TICK_MS, OutputMsg::Tick(turn));
                }
            }
            OutputMsg::End => {
                (self.away, self.unseen) = (false, 0);
                cx.effects.push(crate::Effect::Scroll { key: "scroll".into(), x: None, y: Some(f64::INFINITY) });
            }
            OutputMsg::Find(message) => self.finds(message, cx),
            OutputMsg::NextProblem => {
                let here = self.marked.map(|own| own.0.line);
                let own = here.and_then(|here| self.problems.range(here + 1..).next()).or(self.problems.first()).copied();
                if let Some(line) = own {
                    self.show(line, 0, self.lines[line].long(), cx);
                }
                cx.focus("lines");
            }
            OutputMsg::Wrap => {
                self.wraps = Some(!self.is_wrapped());
                self.lay(0);
            }
            OutputMsg::Clock => {
                self.clock = !self.clock;
                self.more = false;
                self.lay(0);
            }
            OutputMsg::CopyAll => {
                self.more = false;
                cx.effects.push(crate::Effect::Copy(self.text()));
                cx.say(crate::Say::good(self.locale.t("note.copied")));
            }
            OutputMsg::Save => {
                self.more = false;
                cx.emit("save", vec![("text".into(), Value::Text(self.text().into()))]);
            }
            OutputMsg::More => self.more = !self.more,
            OutputMsg::Shut => self.more = false,
        }
    }
}

impl Output {
    /// Nothing is marked in what cannot be seen.
    fn unmark(&mut self) {
        let hidden = |line: usize| self.step_of(line).is_some_and(|own| self.steps[own].shut);
        if self.marked.is_some_and(|(from, to)| hidden(from.line) || hidden(to.line)) {
            self.marked = None;
        }
    }
}

/// What a line is about, when it says so at its beginning.
fn tone(says: &str) -> Option<Tone> {
    let begin: String = says.chars().take(72).flat_map(char::to_lowercase).collect();
    let mut before = "";
    for word in begin.split(|own: char| !own.is_alphanumeric()).filter(|own| !own.is_empty()) {
        let found = match word {
            "error" | "err" | "fatal" | "failed" | "panicked" | "critical" | "błąd" | "exception" => Some(Tone::Bad),
            "warning" | "warn" | "uwaga" | "ostrzeżenie" => Some(Tone::Warn),
            _ => None,
        };
        if found.is_some() && !matches!(before, "0" | "no" | "bez" | "without") {
            return found;
        }
        before = word;
    }
    None
}
