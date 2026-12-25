// =============================================================================
// File: tentaflow-view/src/editor/mod.rs
// Purpose: A place to write code: lines with numbers and colours, folding,
//          finding and replacing, brackets that close themselves. Only the lines
//          on the screen are drawn, so a long file is as fast as a short one.
//          The owner gets `changed` when the hand rests and `save` on Ctrl+S,
//          asks `text()`, and answers with `EditorMsg::Saved`.
// =============================================================================

mod text;
mod view;

use std::collections::BTreeSet;

use crate::code::{self, Tongue};
use crate::data::{Tone, Value};
use crate::find::{Find, FindMsg};
use crate::locale::Locale;
use crate::node::{Caret, Does, Phase, Str, Written};
use crate::parts::Kept;
use crate::run::{Control, Cx};

use text::{end_of, Sheet};

/// The owner is told that something changed when nothing was written for so long.
const REST_MS: u32 = 400;
const SETTLE_MS: u32 = 220;
/// Rows drawn above and below what is seen, for a fast wheel.
const OVER: usize = 14;
/// States that can be brought back.
const PAST: usize = 1000;

/// Something is wrong in a line, or worth a look.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub line: usize,
    /// Letters of the line; the same twice means all of it.
    pub from: usize,
    pub to: usize,
    pub tone: Tone,
    pub says: Str,
}

#[derive(Clone, Debug)]
pub enum EditorMsg {
    Write { own: Written, phase: Phase, touch: bool },
    /// Pressed twice: the word under the pointer is wanted.
    Word,
    Key { name: String, shift: bool, command: bool, alt: bool },
    Scrolled(f64),
    Sized(f64, f64),
    /// How big one letter is.
    Letter(f64, f64),
    Fold(usize),
    FoldAll(bool),
    Find(FindMsg),
    Wrap,
    More,
    Shut,
    AskLine,
    LineSays(String),
    /// To the line, counted from one.
    Line(usize),
    LineDone,
    CopyAll,
    Undo,
    Redo,
    /// A letter from the row over the keyboard of a phone.
    Type(&'static str),
    Indent(bool),
    NextProblem,
    Problems(Vec<Problem>),
    Load(String),
    Language(Str),
    Rest(u32),
    Save,
    Saved(Result<(), Str>),
    Settled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typing {
    Letters,
    Erasing,
}

struct Edit {
    from: Caret,
    had: String,
    put: String,
}

/// What one "back" takes away.
struct Step {
    id: u64,
    edits: Vec<Edit>,
    before: (Caret, Caret),
    after: (Caret, Caret),
}

#[derive(Clone, Debug, PartialEq)]
enum Open {
    More,
    Line(String),
}

pub struct Editor {
    locale: Locale,
    name: Option<Str>,
    language: Str,
    tongue: Tongue,
    sheet: Sheet,
    from: Caret,
    to: Caret,
    /// Where the cursor stood last with nothing marked.
    stood: Caret,
    /// The column the cursor wants to be in while it goes up and down.
    wish: Option<usize>,
    reads: bool,
    wraps: bool,
    /// Rows it is high, when it grows with what is in it.
    grows: Option<(usize, usize)>,
    folded: BTreeSet<usize>,
    problems: Vec<Problem>,
    find: Find,
    past: Vec<Step>,
    future: Vec<Step>,
    run: Option<(Typing, Caret)>,
    steps: u64,
    /// The step that is safe with the owner, and the last one that cannot be taken
    /// back any more.
    safe: u64,
    bottom: u64,
    kept: Kept,
    turn: u32,
    waits: bool,
    open: Option<Open>,
    /// Escape was pressed, so Tab goes out of here.
    lets_out: bool,
    settles: bool,
    /// Lines that are not folded away, and the row each begins in; one more at the
    /// end says how many rows there are.
    lines: Vec<usize>,
    rows: Vec<usize>,
    /// Columns of the longest line.
    widest: usize,
    top: f64,
    wide: f64,
    high: f64,
    letter: (f64, f64),
    pair: Option<(Caret, Caret)>,
}

const OPENS: [(char, char); 6] = [('(', ')'), ('[', ']'), ('{', '}'), ('"', '"'), ('\'', '\''), ('`', '`')];

impl Editor {
    pub fn new(locale: Locale, language: &str, says: &str) -> Editor {
        let mut own = Editor {
            locale,
            name: None,
            language: language.into(),
            tongue: code::tongue(language),
            sheet: Sheet::new(says),
            from: Caret::default(),
            to: Caret::default(),
            stood: Caret::default(),
            wish: None,
            reads: false,
            wraps: false,
            grows: None,
            folded: BTreeSet::new(),
            problems: Vec::new(),
            find: Find::default(),
            past: Vec::new(),
            future: Vec::new(),
            run: None,
            steps: 0,
            safe: 0,
            bottom: 0,
            kept: Kept::Quiet,
            turn: 0,
            waits: false,
            open: None,
            lets_out: false,
            settles: false,
            lines: Vec::new(),
            rows: Vec::new(),
            widest: 0,
            top: 0.0,
            wide: 0.0,
            high: 0.0,
            letter: (7.2, 20.0),
            pair: None,
        };
        own.lay();
        own.after();
        own
    }

    /// With a head that says what file it is.
    pub fn named(mut self, name: &str) -> Editor {
        self.name = Some(name.into());
        self
    }

    pub fn read_only(mut self) -> Editor {
        self.reads = true;
        self
    }

    pub fn wrapped(mut self) -> Editor {
        self.wraps = true;
        self
    }

    /// As high as its text, between so many rows.
    pub fn grows(mut self, least: usize, most: usize) -> Editor {
        self.grows = Some((least, most));
        self
    }

    pub fn problems(mut self, problems: Vec<Problem>) -> Editor {
        self.problems = problems;
        self
    }

    pub fn text(&self) -> String {
        self.sheet.says()
    }

    /// What is marked, or nothing.
    pub fn marked(&self) -> String {
        let (from, to) = self.ends();
        self.sheet.between(from, to)
    }

    pub fn is_changed(&self) -> bool {
        self.state() != self.safe
    }

    fn state(&self) -> u64 {
        self.past.last().map_or(self.bottom, |step| step.id)
    }

    // ---- places -----------------------------------------------------------------

    fn ends(&self) -> (Caret, Caret) {
        (self.from.min(self.to), self.from.max(self.to))
    }

    fn is_marked(&self) -> bool {
        self.from != self.to
    }

    fn put_at(&mut self, at: Caret) {
        (self.from, self.to) = (at, at);
    }

    fn step(&self) -> usize {
        self.tongue.step
    }

    /// One step in, the way this file has it.
    fn unit(&self) -> String {
        let tabs = (0..self.sheet.len().min(400)).find_map(|nth| self.sheet.line(nth).chars().next().filter(|letter| matches!(letter, ' ' | '\t'))) == Some('\t');
        if tabs { "\t".into() } else { " ".repeat(self.step()) }
    }

    fn column(&self, spot: Caret) -> usize {
        let step = self.step();
        self.sheet.line(spot.line).chars().take(spot.at).fold(0, |wide, letter| if letter == '\t' { wide + step - wide % step } else { wide + 1 })
    }

    /// The letter nearest to the column.
    fn at_column(&self, line: usize, column: usize) -> usize {
        let step = self.step();
        let mut wide = 0;
        for (nth, letter) in self.sheet.line(line).chars().enumerate() {
            let next = if letter == '\t' { wide + step - wide % step } else { wide + 1 };
            if next > column {
                return nth + usize::from(column - wide > next - column);
            }
            wide = next;
        }
        self.sheet.long(line)
    }

    /// Letters that fit in a row; everything does without wrapping.
    fn columns(&self) -> usize {
        if !self.wraps || self.wide == 0.0 {
            return usize::MAX;
        }
        (((self.wide - self.gutter() - 28.0) / self.letter.0).floor() as usize).max(8)
    }

    fn gutter(&self) -> f64 {
        let digits = self.sheet.len().to_string().len().max(2);
        (digits as f64 * self.letter.0 + 30.0).ceil()
    }

    // ---- rows -----------------------------------------------------------------------

    fn lay(&mut self) {
        let columns = self.columns();
        let step = self.step();
        let fold: Vec<usize> = self.folded.iter().copied().filter(|nth| self.sheet.hangs(*nth, step).is_some()).collect();
        self.folded = fold.into_iter().collect();
        self.lines.clear();
        self.rows.clear();
        self.widest = 0;
        let (mut line, mut row) = (0, 0);
        while line < self.sheet.len() {
            let own = self.sheet.line(line);
            let wide = if own.is_ascii() && !own.contains('\t') { own.len() } else { self.column(Caret { line, at: usize::MAX }) };
            self.widest = self.widest.max(wide);
            self.lines.push(line);
            self.rows.push(row);
            row += wide.div_ceil(columns).max(1);
            line = if self.folded.contains(&line) { self.sheet.hangs(line, step).unwrap_or(line) + 1 } else { line + 1 };
        }
        self.rows.push(row);
    }

    fn many_rows(&self) -> usize {
        self.rows.last().copied().unwrap_or(1)
    }

    /// Lines to draw: what is seen and a little more, and those the cursor and the
    /// beginning of what is marked are in, wherever they are.
    fn drawn(&self) -> Vec<usize> {
        let first = ((self.top / self.letter.1) as usize).saturating_sub(OVER);
        let seen = if self.high == 0.0 { 40 } else { (self.high / self.letter.1).ceil() as usize };
        let last = first + seen + 2 * OVER;
        let begin = self.rows.partition_point(|row| *row <= first).saturating_sub(1).min(self.lines.len());
        let end = self.rows.partition_point(|row| *row < last).min(self.lines.len());
        let mut all: Vec<usize> = (begin..end).collect();
        for line in [self.from.line, self.to.line] {
            if let Ok(nth) = self.lines.binary_search(&line) {
                if let Err(at) = all.binary_search(&nth) {
                    all.insert(at, nth);
                }
            }
        }
        all
    }

    /// Unfolds what hides the line.
    fn reveal(&mut self, line: usize) {
        if self.lines.binary_search(&line).is_err() {
            let step = self.step();
            let hides: Vec<usize> = self.folded.iter().copied().filter(|own| *own < line && self.sheet.hangs(*own, step).is_some_and(|last| last >= line)).collect();
            hides.iter().for_each(|own| {
                self.folded.remove(own);
            });
            self.lay();
        }
    }

    /// The row a place is in, and the column in that row.
    fn row(&self, spot: Caret) -> (usize, usize) {
        let nth = self.lines.partition_point(|line| *line <= spot.line).saturating_sub(1);
        let (columns, column) = (self.columns(), self.column(spot));
        let last = self.rows[nth + 1] - self.rows[nth] - 1;
        let under = (column / columns).min(last);
        (self.rows[nth] + under, column - under * columns.min(column.max(1)))
    }

    fn at_row(&self, row: usize, column: usize) -> Caret {
        let nth = self.rows.partition_point(|own| *own <= row).saturating_sub(1).min(self.lines.len() - 1);
        let (columns, line) = (self.columns(), self.lines[nth]);
        let under = row - self.rows[nth];
        Caret { line, at: self.at_column(line, (under * if under > 0 { columns } else { 0 }) + column.min(columns - 1)) }
    }

    // ---- going around ------------------------------------------------------------------

    fn go(&mut self, to: Caret, marks: bool) {
        self.to = self.sheet.inside(to);
        if !marks {
            self.from = self.to;
        }
        self.reveal(self.to.line);
        self.run = None;
        self.wish = None;
    }

    fn up_or_down(&mut self, rows: isize, marks: bool) {
        let (row, column) = self.row(self.to);
        let wish = self.wish.unwrap_or(column);
        let next = row as isize + rows;
        let to = if next < 0 {
            Caret::default()
        } else if next as usize >= self.many_rows() {
            self.sheet.end()
        } else {
            self.at_row(next as usize, wish)
        };
        self.go(to, marks);
        self.wish = Some(wish);
    }

    fn mark(&mut self, from: Caret, to: Caret) {
        self.reveal(from.line);
        self.go(to, true);
        self.from = from;
    }

    // ---- changing ------------------------------------------------------------------------

    /// Something else is done now, unless the hand only goes on.
    fn begin(&mut self, typing: Option<Typing>) {
        let goes_on = typing.is_some_and(|typing| self.run == Some((typing, self.to))) && !self.is_marked() && !self.past.is_empty();
        let before = self.to.at.checked_sub(1).and_then(|at| self.sheet.line(self.to.line).chars().nth(at));
        let new_word = typing == Some(Typing::Letters) && before.is_some_and(char::is_whitespace);
        if goes_on && !new_word {
            return;
        }
        self.steps += 1;
        let here = (self.from, self.to);
        self.past.push(Step { id: self.steps, edits: Vec::new(), before: here, after: here });
        if self.past.len() > PAST {
            self.bottom = self.past.remove(0).id;
        }
        self.future.clear();
        self.run = None;
    }

    /// Lines moved, and what is known about them moves too.
    fn shift(&mut self, from: Caret, to: Caret, end: Caret) {
        // A problem is gone when its own letters are written anew.
        self.problems.retain_mut(|own| {
            let (a, b) = (Caret { line: own.line, at: own.from }, Caret { line: own.line, at: own.to });
            let whole = own.from == own.to;
            if if whole { own.line < from.line || own.line == from.line && from.at > 0 } else { b <= from } {
                return true;
            }
            if a < to {
                return whole && own.line == from.line && from.line == to.line;
            }
            let moved = |spot: Caret| if spot.line == to.line { end.at + spot.at - to.at } else { spot.at };
            if !whole {
                (own.from, own.to) = (moved(a), moved(b));
            }
            own.line = own.line + end.line - to.line;
            true
        });
        let gone = to.line - from.line;
        let come = end.line - from.line;
        if gone == 0 && come == 0 {
            return;
        }
        let place = |line: usize| if line <= from.line { Some(line) } else if line <= to.line { None } else { Some(line + come - gone) };
        self.folded = self.folded.iter().filter_map(|line| place(*line)).collect();
    }

    fn put(&mut self, from: Caret, to: Caret, says: &str) -> Caret {
        self.reveal(from.line);
        self.reveal(to.line);
        let end = self.set(from, to, says);
        self.lay();
        end
    }

    /// One of many changes; the rows are counted after all of them.
    fn set(&mut self, from: Caret, to: Caret, says: &str) -> Caret {
        let had = self.sheet.replace(from, to, says);
        let end = end_of(from, says);
        self.shift(from, to, end);
        if let Some(step) = self.past.last_mut() {
            step.edits.push(Edit { from, had, put: says.to_owned() });
        }
        end
    }

    fn travel(&mut self, back: bool, cx: &mut Cx<EditorMsg>) {
        let Some(step) = (if back { self.past.pop() } else { self.future.pop() }) else {
            cx.draw = false;
            return;
        };
        let turn = |own: &mut Editor, from: Caret, had: &str, put: &str| {
            let to = end_of(from, had);
            own.sheet.replace(from, to, put);
            own.shift(from, to, end_of(from, put));
        };
        if back {
            step.edits.iter().rev().for_each(|edit| turn(self, edit.from, &edit.put, &edit.had));
        } else {
            step.edits.iter().for_each(|edit| turn(self, edit.from, &edit.had, &edit.put));
        }
        self.lay();
        (self.from, self.to) = if back { step.before } else { step.after };
        self.reveal(self.from.line);
        self.reveal(self.to.line);
        self.run = None;
        if back { &mut self.future } else { &mut self.past }.push(step);
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Cx<EditorMsg>) {
        if let Some(step) = self.past.last_mut() {
            step.after = (self.from, self.to);
        }
        self.turn = self.turn.wrapping_add(1);
        self.kept = if self.is_changed() { Kept::Changed } else { Kept::Quiet };
        self.look();
        self.wish = None;
        if !self.waits {
            self.waits = true;
            cx.after(REST_MS, EditorMsg::Rest(self.turn));
        }
    }

    /// The letters around a place.
    fn beside(&self, at: Caret) -> (Option<char>, Option<char>) {
        let line = self.sheet.line(at.line);
        (at.at.checked_sub(1).and_then(|nth| line.chars().nth(nth)), line.chars().nth(at.at))
    }

    /// The letter that closes this one, when this language has it.
    fn closer(&self, letter: char) -> Option<char> {
        let knows = !matches!(&*self.language, "" | "text" | "txt" | "log" | "plain") && !(letter == '\'' && matches!(&*self.language, "rust" | "rs" | "markdown" | "md" | "html"));
        OPENS.iter().find(|(open, _)| *open == letter && knows).map(|(_, shut)| *shut)
    }

    fn typed(&mut self, from: Caret, to: Caret, says: &str, cx: &mut Cx<EditorMsg>) {
        (self.from, self.to) = (from, to);
        let mut letters = says.chars();
        let letter = letters.next().filter(|_| letters.next().is_none());
        let (before, after) = self.beside(to);
        if let Some(letter) = letter {
            // The one that closes is there already.
            if from == to && after == Some(letter) && OPENS.iter().any(|(_, shut)| *shut == letter) && self.closer(letter).is_none_or(|_| before != Some('\\')) {
                self.go(Caret { at: to.at + 1, ..to }, false);
                return;
            }
            if let Some(shut) = self.closer(letter) {
                if from != to {
                    self.begin(None);
                    self.put(to, to, &shut.to_string());
                    self.put(from, from, &letter.to_string());
                    let to = if from.line == to.line { Caret { at: to.at + 1, ..to } } else { to };
                    (self.from, self.to) = (Caret { at: from.at + 1, ..from }, to);
                    self.changed(cx);
                    return;
                }
                let free = after.is_none_or(|own| own.is_whitespace() || ")]},;:".contains(own));
                let quote = letter == shut;
                if free && !(quote && before.is_some_and(|own| own.is_alphanumeric() || own == letter || own == '_')) {
                    self.begin(Some(Typing::Letters));
                    let end = self.put(from, to, &letter.to_string());
                    self.put(end, end, &shut.to_string());
                    self.put_at(end);
                    self.run = Some((Typing::Letters, end));
                    self.changed(cx);
                    return;
                }
            }
        }
        self.begin(letter.map(|_| Typing::Letters));
        // A bracket that closes goes back to where its line began.
        let margin = self.sheet.line(from.line).chars().take(from.at).all(char::is_whitespace);
        let from = if margin && from.line == to.line && from.at > 0 && letter.is_some_and(|own| ")]}".contains(own)) { Caret { at: from.at - self.step_back(from), ..from } } else { from };
        let end = self.put(from, to, says);
        self.put_at(end);
        self.run = letter.map(|_| (Typing::Letters, end));
        self.changed(cx);
    }

    /// Letters of one step back from a place in the margin.
    fn step_back(&self, at: Caret) -> usize {
        let line = self.sheet.line(at.line);
        if line.chars().nth(at.at.wrapping_sub(1)) == Some('\t') {
            return 1;
        }
        let gap = line.chars().take(at.at).collect::<Vec<_>>().into_iter().rev().take_while(|letter| *letter == ' ').count();
        let step = self.step();
        ((at.at - 1) % step + 1).min(gap).max(1)
    }

    fn enter(&mut self, from: Caret, to: Caret, cx: &mut Cx<EditorMsg>) {
        (self.from, self.to) = (from, to);
        self.begin(None);
        let line = self.sheet.line(from.line);
        let margin: String = line.chars().take(from.at).take_while(|letter| matches!(letter, ' ' | '\t')).collect();
        let before = line.chars().take(from.at).collect::<String>().trim_end().chars().next_back();
        let after = self.beside(to).1;
        let deeper = before.is_some_and(|own| "([{".contains(own) || own == ':' && matches!(&*self.language, "python" | "py" | "yaml" | "yml"));
        let unit = if deeper { self.unit() } else { String::new() };
        let end = self.put(from, to, &format!("\n{margin}{unit}"));
        if deeper && before.and_then(|own| OPENS.iter().find(|(open, _)| *open == own)).is_some_and(|(_, shut)| after == Some(*shut)) {
            self.put(end, end, &format!("\n{margin}"));
        }
        self.put_at(end);
        self.changed(cx);
    }

    fn erase(&mut self, from: Caret, to: Caret, cx: &mut Cx<EditorMsg>) {
        // A letter in front of the cursor; the one behind it goes alone.
        let one = from.line == to.line && to.at - from.at == 1 && (self.from, self.to) != (from, from);
        (self.from, self.to) = if one { (to, to) } else { (from, to) };
        let goes_on = one && self.run == Some((Typing::Erasing, to));
        let (mut from, mut to) = (from, to);
        if one && !goes_on {
            // Two that came together go together.
            let shut = self.beside(to).0.and_then(|own| self.closer(own));
            if shut.is_some() && shut == self.beside(to).1 {
                to.at += 1;
            }
        }
        if one && self.sheet.margin(from.line).is_none_or(|margin| to.at <= margin) && self.beside(to).0 == Some(' ') {
            from.at = to.at - self.step_back(to);
        }
        self.begin(one.then_some(Typing::Erasing));
        let at = self.put(from, to, "");
        self.put_at(at);
        self.run = one.then_some((Typing::Erasing, at));
        self.changed(cx);
    }

    /// Lines that are marked; one the mark only touches with its end is not.
    fn marked_lines(&self) -> (usize, usize) {
        let (from, to) = self.ends();
        (from.line, if to.at == 0 && to.line > from.line { to.line - 1 } else { to.line })
    }

    /// Every marked line is made anew; the cursor stays with its letters.
    fn remake(&mut self, change: impl Fn(&str) -> String, cx: &mut Cx<EditorMsg>) {
        let (first, last) = self.marked_lines();
        let (mut from, mut to) = (self.from, self.to);
        self.begin(None);
        for line in first..=last {
            let had = self.sheet.line(line).to_owned();
            let now = change(&had);
            if had == now {
                continue;
            }
            // Only the beginning of a line changes, so what is behind it stays.
            let same = had.chars().rev().zip(now.chars().rev()).take_while(|(a, b)| a == b).count();
            let (long, new) = (text::letters(&had), text::letters(&now));
            let put: String = now.chars().take(new - same).collect();
            self.set(Caret { line, at: 0 }, Caret { line, at: long - same }, &put);
            for spot in [&mut from, &mut to] {
                if spot.line == line && spot.at > 0 {
                    spot.at = (spot.at + new).saturating_sub(long);
                }
            }
        }
        self.lay();
        (self.from, self.to) = (from, to);
        self.changed(cx);
    }

    fn indent(&mut self, deeper: bool, cx: &mut Cx<EditorMsg>) {
        let (from, to) = self.ends();
        let unit = self.unit();
        if deeper && from.line == to.line {
            let gap = if unit == "\t" { unit } else { " ".repeat(self.step() - self.column(from) % self.step()) };
            self.begin(None);
            let end = self.put(from, to, &gap);
            self.put_at(end);
            self.changed(cx);
            return;
        }
        let step = self.step();
        if deeper {
            self.remake(|line| if line.trim().is_empty() { line.to_owned() } else { format!("{unit}{line}") }, cx);
        } else {
            self.remake(|line| line.strip_prefix('\t').map_or_else(|| line[line.bytes().take(step).take_while(|own| *own == b' ').count()..].to_owned(), str::to_owned), cx);
        }
    }

    fn remark(&mut self, cx: &mut Cx<EditorMsg>) {
        let (open, shut) = match (self.tongue.remarks.first(), self.tongue.long) {
            (Some(open), _) => (*open, ""),
            (None, Some((open, shut))) => (open, shut),
            (None, None) => return,
        };
        let (first, last) = self.marked_lines();
        let lines: Vec<&str> = (first..=last).map(|nth| self.sheet.line(nth)).filter(|line| !line.trim().is_empty()).collect();
        let all = !lines.is_empty() && lines.iter().all(|line| line.trim_start().starts_with(open));
        let margin = lines.iter().map(|line| line.len() - line.trim_start().len()).min().unwrap_or(0);
        self.remake(
            |line| {
                if line.trim().is_empty() {
                    return line.to_owned();
                }
                if all {
                    let gap = line.len() - line.trim_start().len();
                    let own = &line[gap + open.len()..];
                    let own = own.strip_prefix(' ').unwrap_or(own);
                    let own = if shut.is_empty() { own } else { own.trim_end().strip_suffix(shut).map_or(own, str::trim_end) };
                    return format!("{}{own}", &line[..gap]);
                }
                let end = if shut.is_empty() { String::new() } else { format!(" {shut}") };
                format!("{}{open} {}{end}", &line[..margin], &line[margin..])
            },
            cx,
        );
    }

    /// The marked lines go over the one above them or under the one below.
    fn carry(&mut self, down: bool, cx: &mut Cx<EditorMsg>) {
        let (first, last) = self.marked_lines();
        if if down { last + 1 >= self.sheet.len() } else { first == 0 } {
            cx.draw = false;
            return;
        }
        let (mut from, mut to) = (self.from, self.to);
        self.begin(None);
        let own = self.sheet.between(Caret { line: first, at: 0 }, Caret { line: last, at: usize::MAX });
        let beside = self.sheet.line(if down { last + 1 } else { first - 1 }).to_owned();
        if down {
            self.put(Caret { line: first, at: 0 }, Caret { line: last + 1, at: self.sheet.long(last + 1) }, &format!("{beside}\n{own}"));
        } else {
            self.put(Caret { line: first - 1, at: 0 }, Caret { line: last, at: self.sheet.long(last) }, &format!("{own}\n{beside}"));
        }
        for spot in [&mut from, &mut to] {
            spot.line = if down { spot.line + 1 } else { spot.line - 1 };
        }
        (self.from, self.to) = (self.sheet.inside(from), self.sheet.inside(to));
        self.changed(cx);
    }

    fn double(&mut self, cx: &mut Cx<EditorMsg>) {
        let (first, last) = self.marked_lines();
        let (from, to) = (self.from, self.to);
        self.begin(None);
        let own = self.sheet.between(Caret { line: first, at: 0 }, Caret { line: last, at: usize::MAX });
        let end = Caret { line: last, at: self.sheet.long(last) };
        self.put(end, end, &format!("\n{own}"));
        let many = last - first + 1;
        (self.from, self.to) = (Caret { line: from.line + many, ..from }, self.sheet.inside(Caret { line: to.line + many, ..to }));
        self.changed(cx);
    }

    fn remove_lines(&mut self, cx: &mut Cx<EditorMsg>) {
        let (first, last) = self.marked_lines();
        let at = self.to.at;
        self.begin(None);
        if last + 1 < self.sheet.len() {
            self.put(Caret { line: first, at: 0 }, Caret { line: last + 1, at: 0 }, "");
        } else {
            let from = if first > 0 { Caret { line: first - 1, at: self.sheet.long(first - 1) } } else { Caret::default() };
            self.put(from, self.sheet.end(), "");
        }
        let spot = self.sheet.inside(Caret { line: first, at });
        self.put_at(if spot.line == first { spot } else { self.sheet.inside(Caret { line: spot.line, at }) });
        self.changed(cx);
    }

    /// Safari marks `patients.name` as one word; in a code these are two.
    fn word(&mut self, cx: &mut Cx<EditorMsg>) {
        let (spot, (from, to)) = (self.stood, self.ends());
        let letters: Vec<char> = self.sheet.line(spot.line).chars().collect();
        let own = |at: usize| letters.get(at).is_some_and(|letter| letter.is_alphanumeric() || *letter == '_');
        let back = (0..spot.at.min(letters.len())).rev().take_while(|at| own(*at)).count();
        let ahead = (spot.at..).take_while(|at| own(*at)).count();
        let word = (Caret { at: spot.at - back, ..spot }, Caret { at: spot.at + ahead, ..spot });
        if self.reads || back + ahead == 0 || spot < from || spot > to || word == (from, to) {
            cx.draw = false;
            return;
        }
        (self.from, self.to) = word;
    }

    // ---- what the browser saw ------------------------------------------------------------------

    fn write(&mut self, own: Written, phase: Phase, cx: &mut Cx<EditorMsg>) {
        let (from, to) = (self.sheet.inside(own.from), self.sheet.inside(own.to));
        if self.reads && !matches!(own.does, Does::Go | Does::Copy) {
            cx.draw = false;
            return;
        }
        match own.does {
            Does::Go => {
                let drawn = self.drawn();
                let all = drawn.len() > 3 && {
                    let (first, last) = (self.lines[drawn[0]], self.lines[drawn[drawn.len() - 1]]);
                    from.min(to) == Caret { line: first, at: 0 } && from.max(to) == Caret { line: last, at: self.sheet.long(last) }
                };
                (self.from, self.to) = if all && phase != Phase::Move {
                    // "Select all" of a phone marks what is drawn, and means everything.
                    (Caret::default(), self.sheet.end())
                } else {
                    (from, to)
                };
                if from == to {
                    self.stood = to;
                }
                self.wish = None;
                self.run = self.run.filter(|(_, at)| *at == self.to && from == to);
            }
            Does::Type => self.typed(from, to, &own.text, cx),
            Does::Line => self.reread(own.to, &own.text, cx),
            Does::Break | Does::Newline => self.enter(from, to, cx),
            Does::Erase => self.erase(from, to, cx),
            Does::Back => {
                if to.line > 0 {
                    self.erase(Caret { line: to.line - 1, at: self.sheet.long(to.line - 1) }, to, cx);
                }
            }
            Does::Ahead => {
                if to.line + 1 < self.sheet.len() {
                    self.erase(to, Caret { line: to.line + 1, at: 0 }, cx);
                }
            }
            Does::Look => cx.draw = false,
            // An empty clipboard leaves what is marked where it is.
            Does::Paste if own.text.is_empty() => {}
            Does::Paste => {
                (self.from, self.to) = (from, to);
                self.begin(None);
                let end = self.put(from, to, &own.text);
                self.put_at(end);
                self.changed(cx);
            }
            Does::Copy | Does::Cut => {
                // What the browser marks is only what is drawn.
                let (from, to) = self.ends();
                if from == to {
                    return;
                }
                let says = self.sheet.between(from, to);
                cx.effects.push(crate::Effect::Clip { text: says, html: String::new(), marks: String::new() });
                if own.does == Does::Cut {
                    self.begin(None);
                    let at = self.put(from, to, "");
                    self.put_at(at);
                    self.changed(cx);
                }
            }
            Does::Undo => self.travel(true, cx),
            Does::Redo => self.travel(false, cx),
        }
    }

    /// A line written by somebody else, a keyboard on the screen or a dictionary:
    /// what is new in it counts as typed.
    fn reread(&mut self, at: Caret, says: &str, cx: &mut Cx<EditorMsg>) {
        let had: Vec<char> = self.sheet.line(at.line).chars().collect();
        let now: Vec<char> = says.chars().collect();
        let behind = now.len().saturating_sub(at.at).min(had.len());
        let same_end = had.iter().rev().zip(now.iter().rev()).take(behind).take_while(|(a, b)| a == b).count();
        let room = had.len().min(now.len()) - same_end;
        let same = had.iter().zip(&now).take(room).take_while(|(a, b)| a == b).count();
        let place = |nth| Caret { line: at.line, at: nth };
        let new: String = now[same..now.len() - same_end].iter().collect();
        let (from, to) = (place(same), place(had.len() - same_end));
        match (new.is_empty(), from == to) {
            (true, true) => self.put_at(self.sheet.inside(at)),
            (true, false) => self.erase(from, to, cx),
            _ => self.typed(from, to, &new, cx),
        }
    }

    /// Keys the browser does not know what to do with.
    fn key(&mut self, name: &str, shift: bool, command: bool, alt: bool, cx: &mut Cx<EditorMsg>) {
        self.lets_out = false;
        let page = ((self.high / self.letter.1) as isize - 2).max(1);
        match (name, command, alt) {
            ("arrowup", true, _) | ("home", true, _) => self.go(Caret::default(), shift),
            ("arrowdown", true, _) | ("end", true, _) => self.go(self.sheet.end(), shift),
            ("arrowup" | "arrowdown", _, true) if self.reads => {}
            ("arrowup" | "arrowdown", _, true) if shift => self.double(cx),
            ("arrowup" | "arrowdown", _, true) => self.carry(name == "arrowdown", cx),
            ("arrowup", ..) => self.up_or_down(-1, shift),
            ("arrowdown", ..) => self.up_or_down(1, shift),
            ("pageup", ..) => self.up_or_down(-page, shift),
            ("pagedown", ..) => self.up_or_down(page, shift),
            ("home", ..) => {
                // First to the first letter, then to the edge.
                let margin = self.sheet.margin(self.to.line).unwrap_or(0);
                self.go(Caret { at: if self.to.at == margin { 0 } else { margin }, ..self.to }, shift);
            }
            ("end", ..) => self.go(Caret { at: self.sheet.long(self.to.line), ..self.to }, shift),
            ("a", true, _) => (self.from, self.to) = (Caret::default(), self.sheet.end()),
            ("escape", ..) if self.is_marked() => self.put_at(self.to),
            ("escape", ..) => self.lets_out = true,
            _ if self.reads => {}
            ("tab", ..) => self.indent(!shift, cx),
            ("[", true, _) => self.indent(false, cx),
            ("]", true, _) => {
                let unit = self.unit();
                self.remake(|line| format!("{unit}{line}"), cx);
            }
            ("/", true, _) => self.remark(cx),
            ("k", true, _) => self.remove_lines(cx),
            ("enter", true, _) => {
                // A line below this one, or above it, wherever the cursor is.
                let line = self.to.line;
                let margin: String = self.sheet.line(line).chars().take_while(|letter| matches!(letter, ' ' | '\t')).collect();
                self.begin(None);
                if shift {
                    self.put(Caret { line, at: 0 }, Caret { line, at: 0 }, &format!("{margin}\n"));
                    self.put_at(Caret { line, at: text::letters(&margin) });
                } else {
                    let end = Caret { line, at: self.sheet.long(line) };
                    let end = self.put(end, end, &format!("\n{margin}"));
                    self.put_at(end);
                }
                self.changed(cx);
            }
            _ => cx.draw = false,
        }
    }

    // ---- finding --------------------------------------------------------------------------------

    fn look(&mut self) {
        self.find.look(0, self.sheet.len(), |nth| self.sheet.line(nth));
    }

    fn finds(&mut self, message: FindMsg, cx: &mut Cx<EditorMsg>) {
        match message {
            FindMsg::Open { replaces } => {
                self.open = None;
                let marked = self.marked();
                self.find.opens(marked, self.ends(), replaces && !self.reads, cx);
                self.look();
            }
            FindMsg::Says(says) => {
                self.find.says = says;
                self.asked();
            }
            FindMsg::With(says) => self.find.with = says,
            FindMsg::How(how) => {
                self.find.turn(how);
                self.asked();
            }
            FindMsg::Next { back } => {
                if !self.find.open && !self.find.says.is_empty() {
                    self.find.open = true;
                    self.look();
                }
                self.find_next(back);
            }
            FindMsg::Put { all } => {
                let many = self.find.hits.len();
                self.find_put(all, cx);
                if all && many > 0 {
                    cx.say(crate::Say::good(self.locale.with("code.replaced", &[&self.locale.number(many as f64, 0)])));
                }
            }
            FindMsg::Shut => {
                self.find.open = false;
                self.look();
                cx.focus("lines");
            }
        }
    }

    fn find_next(&mut self, back: bool) {
        let (from, to) = self.ends();
        if let Some(hit) = self.find.next(from, to, back) {
            let (line, from, to) = (hit.line, hit.from, hit.to);
            self.mark(Caret { line, at: from }, Caret { line, at: to });
        }
    }

    /// The nearest one is marked while the question is written.
    fn asked(&mut self) {
        self.look();
        let at = self.ends().0;
        if let Some(hit) = self.find.next(at, at, false) {
            let (line, from, to) = (hit.line, hit.from, hit.to);
            self.mark(Caret { line, at: from }, Caret { line, at: to });
        } else {
            self.put_at(at);
        }
    }

    fn find_put(&mut self, all: bool, cx: &mut Cx<EditorMsg>) {
        if self.reads {
            return;
        }
        let (from, to) = self.ends();
        let hits: Vec<(Caret, Caret, String)> = if all { 0..self.find.hits.len() } else { self.find.at(from, to).map_or(0..0, |nth| nth..nth + 1) }
            .map(|nth| {
                let hit = &self.find.hits[nth];
                (Caret { line: hit.line, at: hit.from }, Caret { line: hit.line, at: hit.to }, self.find.put(hit, self.sheet.line(hit.line)))
            })
            .collect();
        if hits.is_empty() {
            self.find_next(false);
            return;
        }
        self.begin(None);
        let mut end = from;
        // From the end, so that the places before stay where they are.
        for (from, to, with) in hits.iter().rev() {
            end = self.set(*from, *to, with);
        }
        self.lay();
        self.put_at(end);
        self.reveal(end.line);
        self.changed(cx);
        if !all {
            self.find_next(false);
        }
    }

    fn after(&mut self) {
        let last = self.drawn().last().map_or(0, |nth| self.lines[*nth]);
        self.sheet.reach(&self.tongue, last.max(self.to.line));
        self.pair = if self.is_marked() { None } else { self.sheet.pair(&self.tongue, self.to) };
    }
}

impl Control for Editor {
    type Msg = EditorMsg;

    fn view(&self) -> crate::Node<EditorMsg> {
        self.draw()
    }

    fn update(&mut self, message: EditorMsg, cx: &mut Cx<EditorMsg>) {
        match message {
            EditorMsg::Write { own, phase, .. } => self.write(own, phase, cx),
            EditorMsg::Word => self.word(cx),
            EditorMsg::Key { name, shift, command, alt } => self.key(&name, shift, command, alt, cx),
            EditorMsg::Scrolled(top) => {
                let had = self.drawn();
                self.top = top;
                cx.draw = had != self.drawn();
            }
            EditorMsg::Sized(wide, high) => {
                if (wide, high) == (self.wide, self.high) {
                    cx.draw = false;
                    return;
                }
                (self.wide, self.high) = (wide, high);
                self.lay();
            }
            EditorMsg::Letter(wide, high) => {
                if wide <= 0.0 || (wide, high) == self.letter {
                    cx.draw = false;
                    return;
                }
                self.letter = (wide, high);
                self.lay();
            }
            EditorMsg::Fold(line) => {
                if !self.folded.remove(&line) {
                    self.folded.insert(line);
                }
                self.lay();
                // The cursor does not stay in what cannot be seen.
                let long = self.sheet.long(line);
                for spot in [&mut self.from, &mut self.to] {
                    if self.lines.binary_search(&spot.line).is_err() {
                        *spot = Caret { line, at: long };
                    }
                }
                self.settles = true;
                cx.after(SETTLE_MS, EditorMsg::Settled);
            }
            EditorMsg::FoldAll(folds) => {
                self.open = None;
                let step = self.step();
                self.folded = if folds { (0..self.sheet.len()).filter(|nth| self.sheet.depth(*nth, step) == Some(0) && self.sheet.hangs(*nth, step).is_some()).collect() } else { BTreeSet::new() };
                self.lay();
                for line in [self.from.line, self.to.line] {
                    if self.lines.binary_search(&line).is_err() {
                        self.put_at(Caret::default());
                    }
                }
                self.settles = true;
                cx.after(SETTLE_MS, EditorMsg::Settled);
                cx.focus("lines");
            }
            EditorMsg::Settled => self.settles = false,
            EditorMsg::Find(message) => self.finds(message, cx),
            EditorMsg::Wrap => {
                self.wraps = !self.wraps;
                self.lay();
            }
            EditorMsg::More => self.open = if self.open == Some(Open::More) { None } else { Some(Open::More) },
            EditorMsg::Shut => self.open = None,
            EditorMsg::AskLine => {
                self.open = Some(Open::Line(String::new()));
                cx.effects.push(crate::Effect::Focus { key: "asked-line".into(), select: true });
            }
            EditorMsg::LineSays(says) => {
                if let Some(Open::Line(own)) = &mut self.open {
                    *own = says;
                }
            }
            EditorMsg::LineDone => {
                let Some(Open::Line(says)) = &self.open else { return };
                let Some(line) = says.trim().parse::<usize>().ok().filter(|line| *line > 0) else { return };
                self.open = None;
                self.go(Caret { line: line - 1, at: 0 }, false);
                cx.focus("lines");
            }
            EditorMsg::Line(line) => {
                self.go(Caret { line: line.saturating_sub(1), at: 0 }, false);
                cx.focus("lines");
            }
            EditorMsg::CopyAll => {
                self.open = None;
                cx.effects.push(crate::Effect::Copy(self.sheet.says()));
                cx.say(crate::Say::good(self.locale.t("note.copied")));
            }
            EditorMsg::Undo => self.travel(true, cx),
            EditorMsg::Redo => self.travel(false, cx),
            EditorMsg::Type(says) => {
                let (from, to) = self.ends();
                self.typed(from, to, says, cx);
            }
            EditorMsg::Indent(deeper) => self.indent(deeper, cx),
            EditorMsg::NextProblem => {
                let here = (self.to.line, self.ends().0.at);
                let mut all: Vec<(usize, usize, usize)> = self.problems.iter().map(|own| (own.line, own.from, own.to)).collect();
                all.sort_unstable();
                if let Some((line, from, _)) = all.iter().find(|own| (own.0, own.1) > here).or(all.first()).copied() {
                    self.go(Caret { line, at: from }, false);
                    cx.focus("lines");
                }
            }
            EditorMsg::Problems(problems) => self.problems = problems,
            EditorMsg::Load(says) => {
                self.sheet = Sheet::new(&says);
                (self.past, self.future) = (Vec::new(), Vec::new());
                (self.run, self.safe, self.bottom, self.kept) = (None, 0, 0, Kept::Quiet);
                self.folded.clear();
                self.problems.clear();
                self.lay();
                (self.from, self.to) = (self.sheet.inside(self.from), self.sheet.inside(self.to));
                self.look();
            }
            EditorMsg::Language(language) => {
                self.tongue = code::tongue(&language);
                self.language = language;
                self.sheet.forget();
                self.lay();
            }
            EditorMsg::Rest(turn) => {
                self.waits = turn != self.turn;
                cx.draw = false;
                if self.waits {
                    cx.after(REST_MS, EditorMsg::Rest(self.turn));
                } else {
                    cx.emit("changed", Vec::new());
                }
            }
            EditorMsg::Save => {
                if self.reads {
                    return;
                }
                self.kept = Kept::Saving;
                self.run = None;
                cx.emit("save", vec![("text".into(), Value::Text(self.sheet.says().into()))]);
            }
            EditorMsg::Saved(answer) => {
                // It says something only when nothing changed since.
                if self.kept == Kept::Saving {
                    self.kept = match answer {
                        Ok(()) => {
                            self.safe = self.state();
                            Kept::Saved
                        }
                        Err(why) => Kept::Failed(why),
                    };
                }
            }
        }
        self.after();
    }
}
