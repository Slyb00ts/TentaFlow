// =============================================================================
// File: tentaflow-view/src/terminal/mod.rs
// Purpose: The screen of a shell that runs somewhere else. The owner gives it lines
//          with a number of the state they come from (`Shown`, `Changed`) and gets
//          `keys` with what was typed, `size` with how much fits, `resync` when a
//          state was missed, and `again` when a new shell is wanted. Nothing typed is
//          drawn before the shell says so.
// =============================================================================

pub mod keys;
mod view;

use crate::data::Value;
use crate::ink::Line;
use crate::locale::Locale;
use crate::node::{Caret, Does, Phase, Str, Written};
use crate::run::{Control, Cx};

use keys::Held;

/// The size is told when nobody changed it for so long.
const REST_MS: u32 = 120;
/// Lines above the screen that are kept.
const PAST: usize = 5000;
/// Lines drawn above and below what is seen.
const OVER: usize = 14;
/// Around the letters: from the left and the right together, and from above and below.
const EDGE: (f64, f64) = (24.0, 16.0);
const SIZES: (u8, u8) = (10, 20);

/// The screen, or the lines of it that changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grid {
    /// Every state has the next number.
    pub revision: u64,
    pub rows: usize,
    pub columns: usize,
    /// Row and column, unless the program hides it.
    pub cursor: Option<(usize, usize)>,
    pub lines: Vec<(usize, Line)>,
    /// The program asked for the other way of saying arrows.
    pub program: bool,
    /// The program knows what was pasted from what was typed.
    pub knows_paste: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shell {
    Opens,
    Runs,
    /// The connection is gone, and is being made again.
    Lost,
    /// It ended itself, with a number when that is not zero.
    Ended(i32),
    Failed(Str),
}

#[derive(Clone, Debug)]
pub enum TerminalMsg {
    Shown(Grid),
    Changed(Grid),
    /// Lines that went over the top edge.
    Past(Vec<Line>),
    Shell(Shell),
    Write { own: Written, phase: Phase },
    Key { name: String, held: Held },
    /// A key from the row over the keyboard of a phone.
    Tap(&'static str),
    Hold,
    Scrolled { top: f64, under: f64 },
    Sized(f64, f64),
    Letter(f64, f64),
    Rest(u32),
    Bigger(bool),
    Paste(bool),
    CopyMarked,
    CopyAll,
    MarkAll,
    Clear,
    Stop,
    More,
    Shut,
    Leave,
    End,
    Again,
}

pub struct Terminal {
    locale: Locale,
    name: Str,
    /// Something about it worth knowing: whose, where.
    says: Option<Str>,
    reads: bool,
    shell: Shell,
    revision: Option<u64>,
    past: Vec<Line>,
    lines: Vec<Line>,
    columns: usize,
    cursor: Option<(usize, usize)>,
    program: bool,
    knows_paste: bool,
    /// What is marked, counted from the first line of the past.
    marked: Option<(Caret, Caret)>,
    /// Many lines wait for a yes before they are pasted.
    asks: Option<String>,
    /// The next letter is with Ctrl.
    holds: bool,
    beat: bool,
    more: bool,
    size: Option<u8>,
    letter: (f64, f64),
    wide: f64,
    high: f64,
    top: f64,
    away: bool,
    told: Option<(usize, usize)>,
    turn: u32,
}

impl Terminal {
    pub fn new(locale: Locale, name: &str) -> Terminal {
        Terminal {
            locale,
            name: name.into(),
            says: None,
            reads: false,
            shell: Shell::Opens,
            revision: None,
            past: Vec::new(),
            lines: Vec::new(),
            columns: 80,
            cursor: None,
            program: false,
            knows_paste: false,
            marked: None,
            asks: None,
            holds: false,
            beat: false,
            more: false,
            size: None,
            letter: (7.2, 20.0),
            wide: 0.0,
            high: 0.0,
            top: 0.0,
            away: false,
            told: None,
            turn: 0,
        }
    }

    pub fn says(mut self, says: &str) -> Terminal {
        self.says = Some(says.into());
        self
    }

    /// Somebody else works in it.
    pub fn read_only(mut self) -> Terminal {
        self.reads = true;
        self
    }

    /// Rows and columns that fit.
    pub fn fits(&self) -> Option<(usize, usize)> {
        let (wide, high) = (self.wide - EDGE.0, self.high - EDGE.1);
        (wide > self.letter.0 && high > self.letter.1).then(|| (((high / self.letter.1) as usize).clamp(2, 300), ((wide / self.letter.0) as usize).clamp(10, 500)))
    }

    fn takes(&self) -> bool {
        !self.reads && self.shell == Shell::Runs
    }

    fn many(&self) -> usize {
        self.past.len() + self.lines.len()
    }

    fn line(&self, nth: usize) -> Option<&Line> {
        if nth < self.past.len() { self.past.get(nth) } else { self.lines.get(nth - self.past.len()) }
    }

    /// The place of the cursor in the letters of its line.
    fn caret(&self) -> Caret {
        let Some((row, column)) = self.cursor.filter(|own| own.0 < self.lines.len()) else { return Caret { line: self.shown().saturating_sub(1), at: 0 } };
        Caret { line: self.past.len() + row, at: self.lines[row].at_column(column) }
    }

    fn text(&self, from: Caret, to: Caret) -> String {
        let all = (from.line..=to.line).filter_map(|nth| {
            let line = self.line(nth)?;
            let a = if nth == from.line { from.at.min(line.long()) } else { 0 };
            let b = if nth == to.line { to.at.min(line.long()) } else { line.long() };
            Some(line.slice(a, b.max(a)).trim_end())
        });
        all.collect::<Vec<_>>().join("\n")
    }

    /// Rows of the screen that have something in them.
    fn used(&self) -> usize {
        let last = self.lines.iter().rposition(|line| line.long() > 0).map_or(1, |nth| nth + 1);
        last.max(self.cursor.map_or(1, |own| own.0 + 1)).min(self.lines.len().max(1))
    }

    /// Where the screen begins under the past, and how high all of it is. A screen that
    /// fits fills the whole place, so nothing of the past looks out above it.
    fn lies(&self) -> (f64, f64) {
        let base = if self.past.is_empty() { 0.0 } else { EDGE.1 / 2.0 + self.past.len() as f64 * self.letter.1 };
        (base, base + if self.fills() { self.high.floor() } else { self.used() as f64 * self.letter.1 + EDGE.1 })
    }

    fn fills(&self) -> bool {
        self.lines.len() as f64 * self.letter.1 + EDGE.1 <= self.high
    }

    /// Lines there is a place for: empty ones under the last do not make it higher.
    fn shown(&self) -> usize {
        self.past.len() + if self.fills() { self.lines.len() } else { self.used().min(self.lines.len()) }
    }

    fn y(&self, nth: usize) -> f64 {
        let (from, nth) = if nth < self.past.len() { (0.0, nth) } else { (self.lies().0, nth - self.past.len()) };
        from + EDGE.1 / 2.0 + nth as f64 * self.letter.1
    }

    /// Lines to draw.
    fn drawn(&self) -> Vec<usize> {
        let first = ((self.top / self.letter.1) as usize).saturating_sub(OVER).min(self.past.len());
        let last = if self.high == 0.0 { self.shown() } else { first + (self.high / self.letter.1).ceil() as usize + 2 * OVER };
        let mut all: Vec<usize> = (first..last.min(self.shown())).collect();
        let ends = self.marked.map_or([self.caret(); 2], |(from, to)| [from, to]);
        for own in ends {
            if let (Err(at), true) = (all.binary_search(&own.line), own.line < self.shown()) {
                all.insert(at, own.line);
            }
        }
        all
    }

    fn take(&mut self, grid: Grid, whole: bool) {
        if whole {
            self.lines.clear();
        }
        self.lines.resize(grid.rows.max(1), Line::default());
        for (row, line) in grid.lines {
            if let Some(own) = self.lines.get_mut(row) {
                *own = line.trimmed();
            }
        }
        self.beat ^= self.cursor != grid.cursor;
        (self.revision, self.columns, self.cursor) = (Some(grid.revision), grid.columns, grid.cursor);
        (self.program, self.knows_paste) = (grid.program, grid.knows_paste);
        let last = self.many() - 1;
        if let Some((from, to)) = &mut self.marked {
            (from.line, to.line) = (from.line.min(last), to.line.min(last));
        }
    }

    fn sends(&mut self, says: impl Into<String>, cx: &mut Cx<TerminalMsg>) {
        let says = says.into();
        if says.is_empty() || !self.takes() {
            return;
        }
        self.marked = None;
        if self.away {
            self.end(cx);
        }
        cx.emit("keys", vec![("text".into(), Value::Text(says.into()))]);
    }

    fn end(&mut self, cx: &mut Cx<TerminalMsg>) {
        self.away = false;
        cx.effects.push(crate::Effect::Scroll { key: "scroll".into(), x: None, y: Some(f64::INFINITY) });
    }

    /// Letters somebody typed; the first one may be with Ctrl.
    fn typed(&mut self, says: &str, cx: &mut Cx<TerminalMsg>) {
        let held = std::mem::take(&mut self.holds);
        let mut letters = says.chars();
        let says = match letters.next().filter(|_| held).and_then(keys::with_control) {
            Some(own) => format!("{own}{}", letters.as_str()),
            None => says.to_owned(),
        };
        self.sends(says, cx);
    }

    fn paste(&mut self, says: &str, cx: &mut Cx<TerminalMsg>) {
        // What is pasted cannot pretend that it was typed.
        let says: String = says.replace("\r\n", "\n").chars().filter(|letter| matches!(letter, '\n' | '\t') || !letter.is_control()).collect();
        if self.knows_paste {
            self.sends(format!("\x1b[200~{}\x1b[201~", says.replace('\n', "\r")), cx);
        } else if says.trim_end().contains('\n') {
            if self.takes() {
                self.asks = Some(says);
                cx.focus("paste");
            }
        } else {
            self.sends(says.replace('\n', "\r"), cx);
        }
    }

    fn write(&mut self, own: Written, phase: Phase, cx: &mut Cx<TerminalMsg>) {
        match own.does {
            Does::Go => {
                self.marked = (own.from != own.to).then_some((own.from, own.to));
                // The page marks by itself while the hand still moves.
                cx.draw = phase != Phase::Move;
            }
            Does::Type => self.typed(&own.text, cx),
            // A keyboard on the screen writes in the page: what is new in the line
            // was typed, what is gone was erased.
            Does::Line => {
                let mut had: Vec<char> = self.line(own.to.line).map(|line| line.says().chars().collect()).unwrap_or_default();
                // The gap before the cursor is drawn, though the line does not have it.
                let here = self.caret();
                if own.to.line == here.line && had.len() < here.at {
                    had.resize(here.at, ' ');
                }
                let now: Vec<char> = own.text.chars().collect();
                let after = now.len() - own.to.at.min(now.len());
                let same = had.iter().zip(&now[..now.len() - after]).take_while(|(a, b)| a == b).count().min(had.len().saturating_sub(after));
                let gone = had.len().saturating_sub(after).saturating_sub(same);
                let came: String = now[same..(now.len() - after).max(same)].iter().map(|own| if *own == '\u{a0}' { ' ' } else { *own }).collect();
                if gone > 0 {
                    self.sends("\x7f".repeat(gone), cx);
                }
                self.typed(&came, cx);
            }
            Does::Break | Does::Newline => self.sends("\r", cx),
            Does::Erase if self.marked.is_some() => self.sends("\x7f", cx),
            Does::Erase => self.sends("\x7f".repeat(own.to.at.saturating_sub(own.from.at).max(1)), cx),
            Does::Back => self.sends("\x7f", cx),
            Does::Ahead => self.sends("\x1b[3~", cx),
            Does::Paste => self.paste(&own.text, cx),
            Does::Copy | Does::Cut => {
                cx.effects.push(crate::Effect::Clip { text: self.text(own.from, own.to), html: String::new(), marks: String::new() });
                self.marked = None;
            }
            _ => cx.draw = false,
        }
    }
}

impl Control for Terminal {
    type Msg = TerminalMsg;

    fn view(&self) -> crate::Node<TerminalMsg> {
        self.draw()
    }

    fn update(&mut self, message: TerminalMsg, cx: &mut Cx<TerminalMsg>) {
        match message {
            TerminalMsg::Shown(grid) => {
                // A late answer never brings an older screen back.
                if self.revision.is_some_and(|own| grid.revision < own) {
                    cx.draw = false;
                    return;
                }
                self.take(grid, true);
            }
            TerminalMsg::Changed(grid) => match self.revision {
                Some(own) if grid.revision <= own => cx.draw = false,
                Some(own) if grid.revision == own + 1 => self.take(grid, false),
                own => {
                    cx.draw = false;
                    cx.emit("resync", vec![("have".into(), Value::Number(own.unwrap_or(0) as f64))]);
                }
            },
            TerminalMsg::Past(lines) => {
                self.past.extend(lines.into_iter().map(Line::trimmed));
                let gone = self.past.len().saturating_sub(PAST);
                if gone > 0 {
                    self.past.drain(..gone);
                    self.marked = self.marked.filter(|(from, to)| from.line.min(to.line) >= gone).map(|(from, to)| (Caret { line: from.line - gone, ..from }, Caret { line: to.line - gone, ..to }));
                }
            }
            TerminalMsg::Shell(shell) => {
                if shell == Shell::Opens {
                    // Numbers of a new shell begin again.
                    (self.revision, self.told, self.asks, self.marked) = (None, None, None, None);
                    self.rest(cx);
                }
                self.holds = false;
                self.shell = shell;
            }
            TerminalMsg::Write { own, phase } => self.write(own, phase, cx),
            TerminalMsg::Key { name, held } => {
                let held = Held { control: held.control || std::mem::take(&mut self.holds), ..held };
                match keys::code(&name, held, self.program) {
                    Some(says) => self.sends(says, cx),
                    None => cx.draw = false,
                }
            }
            TerminalMsg::Tap(name) => match name {
                "^C" => self.sends("\x03", cx),
                name if name.chars().count() == 1 => self.typed(name, cx),
                name => {
                    let held = Held { control: std::mem::take(&mut self.holds), ..Held::default() };
                    self.sends(keys::code(name, held, self.program).unwrap_or_default(), cx);
                }
            },
            TerminalMsg::Hold => self.holds = !self.holds,
            TerminalMsg::Scrolled { top, under } => {
                let had = (self.drawn(), self.away);
                self.top = top;
                self.away = under > self.letter.1;
                cx.draw = had != (self.drawn(), self.away);
            }
            TerminalMsg::Sized(wide, high) => {
                cx.draw = (wide, high) != (self.wide, self.high);
                (self.wide, self.high) = (wide, high);
                self.rest(cx);
            }
            TerminalMsg::Letter(wide, high) => {
                cx.draw = wide > 0.0 && (wide, high) != self.letter;
                if cx.draw {
                    self.letter = (wide, high);
                    self.rest(cx);
                }
            }
            TerminalMsg::Rest(turn) => {
                cx.draw = false;
                let fits = self.fits();
                if turn == self.turn && fits != self.told && !self.reads {
                    if let Some((rows, columns)) = fits {
                        self.told = fits;
                        cx.emit("size", vec![("rows".into(), Value::Number(rows as f64)), ("columns".into(), Value::Number(columns as f64))]);
                    }
                }
            }
            TerminalMsg::Bigger(bigger) => {
                let now = self.size.unwrap_or(if self.letter.1 > 21.0 { 14 } else { 12 });
                self.size = Some(if bigger { now + 1 } else { now - 1 }.clamp(SIZES.0, SIZES.1));
            }
            TerminalMsg::Paste(yes) => {
                if let Some(says) = self.asks.take().filter(|_| yes) {
                    self.sends(says.replace('\n', "\r"), cx);
                }
                cx.focus("lines");
            }
            TerminalMsg::CopyMarked => {
                if let Some((from, to)) = self.marked.take() {
                    cx.effects.push(crate::Effect::Copy(self.text(from.min(to), from.max(to))));
                }
            }
            TerminalMsg::CopyAll => {
                self.more = false;
                let end = Caret { line: self.many().saturating_sub(1), at: usize::MAX };
                cx.effects.push(crate::Effect::Copy(self.text(Caret::default(), end).trim_end().to_owned()));
                cx.say(crate::Say::good(self.locale.t("note.copied")));
            }
            TerminalMsg::MarkAll => {
                let line = self.many().saturating_sub(1);
                self.marked = Some((Caret::default(), Caret { line, at: self.line(line).map_or(0, Line::long) }));
            }
            TerminalMsg::Clear => {
                self.more = false;
                self.past.clear();
                self.sends("\x0c", cx);
                cx.focus("lines");
            }
            TerminalMsg::Stop => {
                self.sends("\x03", cx);
                cx.focus("lines");
            }
            TerminalMsg::More => self.more = !self.more,
            TerminalMsg::Shut => self.more = false,
            TerminalMsg::Leave => {
                self.more = false;
                cx.focus("more");
            }
            TerminalMsg::End => self.end(cx),
            TerminalMsg::Again => cx.emit("again", Vec::new()),
        }
    }
}

impl Terminal {
    fn rest(&mut self, cx: &mut Cx<TerminalMsg>) {
        self.turn += 1;
        cx.after(REST_MS, TerminalMsg::Rest(self.turn));
    }
}
