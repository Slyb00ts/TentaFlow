// =============================================================================
// File: tentaflow-view/src/writer/mod.rs
// Purpose: A place to write a note: a title and blocks of text, lists, tasks,
//          tables, code and pictures. The hand writes on what it sees; marks of
//          Markdown work while they are typed. The owner gets `save` with the
//          title and the text and answers with `WriterMsg::Saved`; `picture` for
//          every picture put in, answered with `Placed`; `speak` and `hush`.
// =============================================================================

mod doc;
pub mod marks;
mod text;
mod view;

use std::rc::Rc;

pub use doc::{Block, Cells, Doc, Shape};
pub use text::{Look, Piece, Text};

use crate::data::{Taken, Value, Wants};
use crate::locale::Locale;
use crate::node::{Caret, Does, Phase, Str, Written};
use crate::parts::Kept;
use crate::prose;
use crate::run::{Control, Cx, Nested};
use crate::voice::{Dictation, VoiceMsg};

/// Saved when nothing was written for this long.
const SAVE_MS: u32 = 1200;
/// How long a carried block goes to its place.
const SETTLE_MS: u32 = 420;
/// States that can be brought back.
const PAST: usize = 400;

/// How the note is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Write,
    /// As Markdown.
    Marks,
    Read,
}

/// What is open over the note.
#[derive(Clone, Debug, PartialEq)]
enum Open {
    Shapes,
    More,
    Block(u64),
    Languages(u64),
    Cells,
    Link { address: String, had: bool },
    /// The list for `/`, typed at this place; `nth` is the one Enter takes.
    Slash { from: Caret, nth: usize },
}

/// A block on its way to another place.
#[derive(Clone, Debug)]
struct Hand {
    id: u64,
    x: f64,
    y: f64,
    /// Between which blocks it lands.
    to: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typing {
    Letters,
    Erasing,
}

struct Moment {
    doc: Doc,
    from: Caret,
    to: Caret,
}

/// Something that can be put in.
#[derive(Clone, Debug, PartialEq)]
pub enum Put {
    Shape(Shape),
    Table,
    Rule,
    Picture,
}

#[derive(Clone, Debug)]
pub enum WriterMsg {
    Title(String),
    /// From the title to the text.
    Begin,
    Write { own: Written, phase: Phase, touch: bool },
    Wide(f64),
    Undo,
    Redo,
    Look(Look),
    Put(Put),
    Indent(bool),
    /// Tab inside of a table: the next cell, or the one before.
    Cell(bool),
    Cells(Cells),
    Tick(u64),
    TickHere,
    /// Tab inside of a code.
    Tabbed,
    Shapes,
    More,
    Menu(u64),
    Languages(u64),
    Language(u64, Str),
    CellMenu,
    Shut,
    Slash(i32),
    SlashTake(Option<usize>),
    Link,
    Address(String),
    LinkDone,
    LinkOff,
    Pick(u64, Phase, f64, f64),
    Over(Option<usize>),
    Settled,
    /// The block goes one place up or down.
    Step(Option<u64>, bool),
    Stepped(u64, bool),
    Double(u64),
    Remove(u64),
    Copy(Str),
    Take(Vec<Taken>),
    Held(bool),
    /// The picture is there now.
    Placed(Str, Str),
    Mode(Mode),
    Source(String),
    Speak,
    Voice(VoiceMsg),
    Said(String),
    Save(u32),
    SaveNow,
    Saved(Result<(), Str>),
}

pub struct Writer {
    locale: Locale,
    title: String,
    doc: Doc,
    /// Where marking began, and where the cursor is.
    from: Caret,
    to: Caret,
    /// The look of what is typed next, when it was chosen with nothing marked.
    next: Option<Look>,
    past: Vec<Moment>,
    future: Vec<Moment>,
    /// What the hand does without a pause, and where it goes on.
    run: Option<(Typing, Caret)>,
    open: Option<Open>,
    mode: Mode,
    source: String,
    hand: Option<Hand>,
    settles: bool,
    /// Files are held over it.
    held: bool,
    wide: f64,
    /// The hand let go of what it marked, so the small bar may come.
    marked: bool,
    touch: bool,
    voice: Option<Nested<Dictation>>,
    speaks: bool,
    /// Sentences that can be taken back by the voice.
    heard: usize,
    kept: Kept,
    turn: u32,
    waits: bool,
    words: usize,
    wants: Wants,
}

impl Writer {
    pub fn new(locale: Locale, title: &str, source: &str) -> Writer {
        let doc = Doc::new(marks::read(source));
        let words = doc.words();
        Writer {
            locale,
            title: title.to_owned(),
            doc,
            from: Caret::default(),
            to: Caret::default(),
            next: None,
            past: Vec::new(),
            future: Vec::new(),
            run: None,
            open: None,
            mode: Mode::Write,
            source: String::new(),
            hand: None,
            settles: false,
            held: false,
            wide: 0.0,
            marked: false,
            touch: false,
            voice: None,
            speaks: false,
            heard: 0,
            kept: Kept::Quiet,
            turn: 0,
            waits: false,
            words,
            wants: Wants::pictures(),
        }
    }

    /// It can be spoken to.
    pub fn spoken(mut self) -> Writer {
        self.speaks = true;
        self
    }

    pub fn mode(mut self, mode: Mode) -> Writer {
        self.turn_to(mode);
        self
    }

    pub fn blocks(&self) -> &[Rc<Block>] {
        self.doc.blocks()
    }

    /// The note as Markdown.
    pub fn source(&self) -> String {
        if self.mode == Mode::Marks { self.source.clone() } else { marks::write(self.doc.blocks().iter().map(Rc::as_ref)) }
    }

    fn turn_to(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        if mode == Mode::Marks {
            self.source = self.source();
        } else if self.mode == Mode::Marks && self.source != marks::write(self.doc.blocks().iter().map(Rc::as_ref)) {
            self.keep(None);
            self.doc = Doc::new(marks::read(&self.source));
            self.put_at(Caret::default());
        }
        self.mode = mode;
        self.open = None;
    }

    // ---- the cursor -------------------------------------------------------------

    fn ends(&self) -> (Caret, Caret) {
        (self.from.min(self.to), self.from.max(self.to))
    }

    fn is_marked(&self) -> bool {
        self.from != self.to
    }

    fn put_at(&mut self, at: Caret) {
        let at = self.doc.inside(at);
        self.from = at;
        self.to = at;
        self.next = None;
    }

    fn here(&self) -> Option<&Rc<Block>> {
        self.doc.block_at(self.to.line)
    }

    fn in_code(&self) -> bool {
        self.here().is_some_and(|block| matches!(block.shape, Shape::Code(_)))
    }

    /// The letters of the line before the cursor.
    fn before(&self) -> String {
        self.doc.text(self.to.line).map(|text| text.part(0, self.to.at).says()).unwrap_or_default()
    }

    /// What the next letter looks like.
    fn look(&self) -> Look {
        self.next.unwrap_or_else(|| self.doc.text(self.to.line).map_or(Look::default(), |text| text.look_for(self.to.at).0))
    }

    /// The cursor or what is marked has this look.
    fn has(&self, look: Look) -> bool {
        if self.is_marked() {
            let (from, to) = self.ends();
            self.doc.every(from, to, look)
        } else {
            self.look().has(look)
        }
    }

    // ---- going back ---------------------------------------------------------------

    /// Remembers the present state, unless the hand only goes on with what it did.
    fn keep(&mut self, typing: Option<Typing>) {
        let goes_on = typing.is_some_and(|typing| self.run == Some((typing, self.to))) && !self.is_marked();
        // Words are taken back one by one.
        let new_word = typing == Some(Typing::Letters) && self.before().ends_with(char::is_whitespace);
        if goes_on && !new_word {
            return;
        }
        self.past.push(Moment { doc: self.doc.clone(), from: self.from, to: self.to });
        if self.past.len() > PAST {
            self.past.remove(0);
        }
        self.future.clear();
        self.run = None;
    }

    fn travel(&mut self, back: bool, cx: &mut Cx<WriterMsg>) {
        let Some(moment) = (if back { self.past.pop() } else { self.future.pop() }) else {
            cx.draw = false;
            return;
        };
        let now = Moment { doc: std::mem::replace(&mut self.doc, moment.doc), from: self.from, to: self.to };
        if back { &mut self.future } else { &mut self.past }.push(now);
        self.from = self.doc.inside(moment.from);
        self.to = self.doc.inside(moment.to);
        self.next = None;
        self.run = None;
        self.open = None;
        self.changed(cx);
    }

    // ---- saving ---------------------------------------------------------------------

    fn changed(&mut self, cx: &mut Cx<WriterMsg>) {
        self.words = self.doc.words();
        self.turn = self.turn.wrapping_add(1);
        self.kept = Kept::Changed;
        if !self.waits {
            self.waits = true;
            cx.after(SAVE_MS, WriterMsg::Save(self.turn));
        }
    }

    fn save(&mut self, cx: &mut Cx<WriterMsg>) {
        self.kept = Kept::Saving;
        cx.emit("save", vec![("title".into(), Value::Text(self.title.as_str().into())), ("text".into(), Value::Text(self.source().into()))]);
    }

    // ---- writing ----------------------------------------------------------------------

    fn erase_marked(&mut self) -> Caret {
        let (from, to) = self.ends();
        let at = self.doc.erase(from, to);
        self.from = at;
        self.to = at;
        at
    }

    fn type_in(&mut self, from: Caret, to: Caret, says: &str, cx: &mut Cx<WriterMsg>) {
        (self.from, self.to) = (from, to);
        let one = says.chars().count() == 1;
        self.keep(if one { Some(Typing::Letters) } else { None });
        let text = if self.in_code() {
            Text::plain(says)
        } else {
            let (look, link) = self.doc.text(from.line).map(|text| text.look_for(if from < to { from.at + 1 } else { from.at })).unwrap_or_default();
            Text::looking(says, self.next.unwrap_or(look), link)
        };
        let end = self.doc.put(from, to, text);
        self.put_at(end);
        self.run = one.then_some((Typing::Letters, end));
        if one && !self.in_code() {
            self.understand(says);
        }
        self.changed(cx);
    }

    /// Marks that work while they are typed. Undo brings back the letters.
    fn understand(&mut self, letter: &str) {
        let before = self.before();
        let at = self.to;
        let shape = self.here().map(|block| block.shape.clone());
        let is_plain = shape == Some(Shape::Plain);
        match letter {
            " " => {
                if let Some((shape, letters)) = marks::begins(&before).filter(|(shape, _)| is_plain || matches!(shape, Shape::Task(_))) {
                    if self.here().is_some_and(|block| block.shape.flows()) {
                        self.keep(None);
                        self.doc.become_shape(at.line, shape, letters);
                        self.put_at(Caret { line: at.line, at: 0 });
                        return;
                    }
                }
                self.link_word(1);
            }
            "-" if is_plain && self.doc.text(at.line).is_some_and(|text| text.says() == "---") => {
                self.keep(None);
                self.doc.become_shape(at.line, Shape::Plain, 3);
                let next = self.doc.place(at.line, Block::new(Shape::Rule, Text::default()));
                self.put_at(next);
            }
            "/" if before.chars().rev().nth(1).is_none_or(char::is_whitespace) => {
                self.open = Some(Open::Slash { from: Caret { at: at.at - 1, ..at }, nth: 0 });
            }
            "*" | "_" | "~" | "=" | "`" => {
                let Some((open, long, look)) = marks::closes(&before) else { return };
                let Some(text) = self.doc.text(at.line).filter(|text| !text.part(open, at.at).pieces().iter().any(|piece| piece.look.has(Look::CODE))) else { return };
                let after = text.look_for(open).0;
                self.keep(None);
                let line = |at_letter: usize| Caret { line: at.line, at: at_letter };
                self.doc.erase(line(at.at - long), at);
                self.doc.erase(line(open), line(open + long));
                let end = line(at.at - 2 * long);
                self.doc.paint(line(open), end, look);
                self.put_at(end);
                // What comes next is not a part of it.
                self.next = Some(after);
            }
            _ => {}
        }
    }

    /// An address that was just finished opens from now on.
    fn link_word(&mut self, after: usize) {
        let before = self.before();
        let letters: Vec<char> = before.chars().collect();
        let end = letters.len().saturating_sub(after);
        let begin = letters[..end].iter().rposition(|letter| letter.is_whitespace()).map_or(0, |at| at + 1);
        let word: String = letters[begin..end].iter().collect();
        let word = word.trim_end_matches(['.', ',', ';', ')', '!', '?']);
        if word.starts_with("http") && word.len() > 10 && prose::is_safe(word) {
            let line = |at| Caret { line: self.to.line, at };
            self.doc.link(line(begin), line(begin + word.chars().count()), Some(word.into()));
        }
    }

    fn enter(&mut self, cx: &mut Cx<WriterMsg>) {
        self.keep(None);
        let at = self.erase_marked();
        let whole = self.doc.text(at.line).map(Text::says).unwrap_or_default();
        let is_plain = self.here().is_some_and(|block| block.shape == Shape::Plain);
        let code = marks::begins(&format!("{whole} ")).filter(|(shape, _)| matches!(shape, Shape::Code(_)) && is_plain && at.at == whole.chars().count());
        if let Some((shape, _)) = code {
            self.doc.become_shape(at.line, shape, at.at);
            self.put_at(Caret { line: at.line, at: 0 });
        } else {
            if !self.in_code() {
                self.link_word(0);
            }
            let next = self.doc.split(at);
            self.put_at(next);
        }
        self.changed(cx);
    }

    fn write(&mut self, own: Written, touch: bool, phase: Phase, cx: &mut Cx<WriterMsg>) {
        self.touch = touch;
        let (from, to) = (self.doc.inside(own.from), self.doc.inside(own.to));
        let slash = matches!(self.open, Some(Open::Slash { .. }));
        if own.does != Does::Go && self.mode != Mode::Write && own.does != Does::Copy {
            cx.draw = false;
            return;
        }
        match own.does {
            Does::Go => {
                let still = (self.from, self.to) == (from, to);
                if !still {
                    self.next = None;
                }
                (self.from, self.to) = (from, to);
                self.marked = from != to && phase != Phase::Move;
            }
            Does::Type => self.type_in(from, to, &own.text, cx),
            Does::Line => self.reread(own.to, &own.text, cx),
            Does::Break if slash => {
                self.take_slash(None, cx);
            }
            Does::Break => {
                (self.from, self.to) = (from, to);
                self.enter(cx);
            }
            Does::Newline => self.type_in(from, to, "\n", cx),
            Does::Erase => {
                (self.from, self.to) = (from, to);
                let one = from.line == to.line && to.at - from.at == 1;
                // Erasing goes on from where it ended, which is where it begins now.
                if one && self.run == Some((Typing::Erasing, to)) {
                    self.run = Some((Typing::Erasing, from));
                } else {
                    self.keep(None);
                }
                let at = self.erase_marked();
                self.put_at(at);
                self.run = one.then_some((Typing::Erasing, at));
                self.changed(cx);
            }
            Does::Back | Does::Ahead => {
                (self.from, self.to) = (to, to);
                let mut next = self.doc.clone();
                let at = if own.does == Does::Back {
                    next.back(to.line)
                } else {
                    next.ahead(to.line);
                    to
                };
                // At the very beginning there is nothing to take back later.
                if next.blocks() != self.doc.blocks() {
                    self.keep(None);
                    self.doc = next;
                    self.changed(cx);
                }
                self.put_at(at);
            }
            Does::Look => {
                (self.from, self.to) = (from, to);
                let look = match own.text.as_str() {
                    "bold" => Look::STRONG,
                    "italic" => Look::SOFT,
                    "underline" => Look::UNDER,
                    _ => Look::GONE,
                };
                self.paint(look, cx);
            }
            Does::Paste => {
                (self.from, self.to) = (from, to);
                self.paste(own, cx);
            }
            Does::Copy | Does::Cut => {
                let (from, to) = (from.min(to), from.max(to));
                if from == to {
                    return;
                }
                let blocks = self.doc.taken(from, to);
                let text = blocks.iter().map(|block| block.texts.iter().map(Text::says).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n");
                cx.effects.push(crate::Effect::Clip { text, html: marks::html(&blocks), marks: marks::write(&blocks) });
                if own.does == Does::Cut {
                    (self.from, self.to) = (from, to);
                    self.keep(None);
                    self.erase_marked();
                    self.changed(cx);
                }
            }
            Does::Undo => self.travel(true, cx),
            Does::Redo => self.travel(false, cx),
        }
        self.slash_stays();
    }

    /// A line written by somebody else, a keyboard on the screen or a dictionary:
    /// what is new in it counts as typed.
    fn reread(&mut self, at: Caret, says: &str, cx: &mut Cx<WriterMsg>) {
        let had: Vec<char> = self.doc.text(at.line).map(Text::says).unwrap_or_default().chars().collect();
        let now: Vec<char> = says.chars().collect();
        // The change ends at the cursor, so what is behind it is the same.
        let behind = now.len().saturating_sub(at.at).min(had.len());
        let same_end = had.iter().rev().zip(now.iter().rev()).take(behind).take_while(|(a, b)| a == b).count();
        let room = had.len().min(now.len()) - same_end;
        let same = had.iter().zip(&now).take(room).take_while(|(a, b)| a == b).count();
        let line = |at_letter| Caret { line: at.line, at: at_letter };
        let new: String = now[same..now.len() - same_end].iter().collect();
        let (from, to) = (line(same), line(had.len() - same_end));
        if new.is_empty() && from == to {
            self.put_at(at);
        } else if new.is_empty() {
            self.write(Written { does: Does::Erase, from, to, ..Written::default() }, self.touch, Phase::End, cx);
        } else {
            self.type_in(from, to, &new, cx);
        }
    }

    fn paste(&mut self, own: Written, cx: &mut Cx<WriterMsg>) {
        // An empty clipboard leaves what is marked where it is.
        if own.text.is_empty() && own.blocks.is_empty() {
            return;
        }
        let address = own.text.trim();
        self.keep(None);
        if self.is_marked() && prose::is_safe(address) && !address.contains(char::is_whitespace) {
            let (from, to) = self.ends();
            self.doc.link(from, to, Some(address.into()));
        } else {
            let at = self.erase_marked();
            let code = self.in_code();
            let blocks = if code { vec![Block::new(Shape::Plain, Text::plain(&own.text))] } else if own.blocks.is_empty() { marks::read(&own.text) } else { own.blocks };
            // Markdown makes no block of spaces alone.
            let blocks = if blocks.is_empty() { vec![Block::new(Shape::Plain, Text::plain(&own.text.replace('\n', " ")))] } else { blocks };
            let end = self.doc.insert(at, blocks);
            self.put_at(end);
        }
        self.changed(cx);
    }

    fn paint(&mut self, look: Look, cx: &mut Cx<WriterMsg>) {
        if self.in_code() {
            return;
        }
        if self.is_marked() {
            let (from, to) = self.ends();
            self.keep(None);
            self.doc.paint(from, to, look);
            self.changed(cx);
        } else {
            let now = self.look();
            self.next = Some(now.with(look, !now.has(look)));
        }
    }

    fn put(&mut self, put: Put, cx: &mut Cx<WriterMsg>) {
        // Nothing is put in before the file is there.
        if put == Put::Picture {
            cx.effects.push(crate::Effect::Choose("picture".into()));
            return;
        }
        self.keep(None);
        let (from, to) = self.ends();
        match put {
            Put::Shape(shape) => {
                let (a, b) = self.doc.shape(from, to, &shape);
                (self.from, self.to) = if self.from <= self.to { (a, b) } else { (b, a) };
            }
            Put::Table => {
                let at = self.doc.place(to.line, Block::table(3, 3));
                self.put_at(at);
            }
            Put::Rule => {
                let at = self.doc.place(to.line, Block::new(Shape::Rule, Text::default()));
                self.put_at(at);
            }
            Put::Picture => {}
        }
        self.changed(cx);
    }

    fn take(&mut self, files: Vec<Taken>, cx: &mut Cx<WriterMsg>) {
        let shown: Vec<(Str, Str, u32)> = files.into_iter().filter_map(|file| Some((file.picture?, file.name, file.ticket))).collect();
        self.held = false;
        if shown.is_empty() {
            return;
        }
        self.keep(None);
        for (src, name, ticket) in shown {
            cx.emit("picture", vec![("file".into(), Value::Number(f64::from(ticket))), ("src".into(), Value::Text(src.clone())), ("name".into(), Value::Text(name.clone()))]);
            let at = self.doc.place(self.to.line, Block::new(Shape::Picture { src, name }, Text::default()));
            self.put_at(at);
        }
        self.changed(cx);
    }

    // ---- the list for `/` ----------------------------------------------------------------

    /// What stands behind `/`.
    fn slash_word(&self) -> Option<String> {
        let Some(Open::Slash { from, .. }) = &self.open else { return None };
        let own = self.doc.text(from.line)?;
        (from.line == self.to.line && self.to.at > from.at && own.part(from.at, from.at + 1).says() == "/").then(|| own.part(from.at + 1, self.to.at).says())
    }

    fn slash_stays(&mut self) {
        if matches!(self.open, Some(Open::Slash { .. })) && (self.is_marked() || self.slash_word().is_none_or(|word| word.contains(' ') || word.chars().count() > 20)) {
            self.open = None;
        }
        let many = self.slash_items().len();
        if let Some(Open::Slash { nth, .. }) = &mut self.open {
            *nth = (*nth).min(many.saturating_sub(1));
        }
    }

    fn take_slash(&mut self, nth: Option<usize>, cx: &mut Cx<WriterMsg>) {
        let Some(Open::Slash { from, nth: now }) = self.open.clone() else { return };
        let Some(put) = self.slash_items().get(nth.unwrap_or(now)).map(|item| item.put.clone()) else { return };
        self.open = None;
        self.keep(None);
        let at = self.doc.erase(from, self.to);
        self.put_at(at);
        self.put(put, cx);
        cx.focus("body");
    }

    // ---- links -----------------------------------------------------------------------------

    fn open_link(&mut self) {
        let mut address = String::new();
        let mut had = false;
        let (from, to) = self.ends();
        if let Some((link, a, b)) = self.doc.text(to.line).and_then(|text| text.link_at(to.at)).filter(|(_, a, b)| from.line == to.line && from.at >= *a && to.at <= *b) {
            // The whole link is changed, not a piece of it.
            (self.from, self.to) = (Caret { line: to.line, at: a }, Caret { line: to.line, at: b });
            address = link.to_string();
            had = true;
        }
        self.open = Some(Open::Link { address, had });
    }

    /// The address as it is saved; `nerw.pl` is a page too.
    fn address(says: &str) -> Option<Str> {
        let says = says.trim();
        let full = if prose::is_safe(says) { says.to_owned() } else if says.contains('@') && !says.contains('/') { format!("mailto:{says}") } else { format!("https://{says}") };
        let host = full.split_once(':').map_or("", |(_, rest)| rest.trim_start_matches('/'));
        (host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !full.contains(char::is_whitespace) && says.matches("://").count() <= 1).then(|| full.into())
    }

    fn link_done(&mut self, cx: &mut Cx<WriterMsg>) {
        let Some(Open::Link { address, .. }) = &self.open else { return };
        let says = address.trim().to_owned();
        let Some(address) = Self::address(&says) else { return };
        self.open = None;
        self.keep(None);
        let (from, to) = self.ends();
        if from == to {
            let end = self.doc.put(from, to, Text::looking(&says, self.look(), Some(address)));
            self.put_at(end);
        } else {
            self.doc.link(from, to, Some(address));
            self.put_at(to);
        }
        cx.focus("body");
        self.changed(cx);
    }

    // ---- whole blocks --------------------------------------------------------------------------

    fn this(&self) -> u64 {
        self.here().map_or(0, |block| block.id)
    }

    fn step(&mut self, id: u64, down: bool, cx: &mut Cx<WriterMsg>) {
        let Some(nth) = self.doc.nth(id) else { return };
        let to = if down { nth + 1 } else { nth.wrapping_sub(1) };
        if to >= self.doc.blocks().len() {
            return;
        }
        self.carry(id, to, cx);
    }

    /// Changes the order of blocks; the cursor stays with its letters.
    fn order(&mut self, change: impl FnOnce(&mut Doc), cx: &mut Cx<WriterMsg>) {
        let own = |writer: &Writer, at: Caret| writer.doc.at(at.line).map(|(nth, part)| (writer.doc.blocks()[nth].id, part));
        let ends = (own(self, self.from), own(self, self.to));
        self.keep(None);
        change(&mut self.doc);
        let line = |doc: &Doc, had: Option<(u64, usize)>, at: Caret| match had.and_then(|(id, part)| Some(doc.first_line(doc.nth(id)?) + part)) {
            Some(line) => Caret { line, ..at },
            None => doc.inside(at),
        };
        (self.from, self.to) = (line(&self.doc, ends.0, self.from), line(&self.doc, ends.1, self.to));
        self.changed(cx);
    }

    fn carry(&mut self, id: u64, to: usize, cx: &mut Cx<WriterMsg>) {
        if self.doc.nth(id) != Some(to) {
            self.order(|doc| doc.carry(id, to), cx);
        }
    }

    fn pick(&mut self, id: u64, phase: Phase, x: f64, y: f64, cx: &mut Cx<WriterMsg>) {
        let Some(nth) = self.doc.nth(id) else { return };
        match phase {
            Phase::Start => {
                self.open = None;
                self.hand = Some(Hand { id, x, y, to: nth });
            }
            Phase::Move => {
                if let Some(hand) = &mut self.hand {
                    (hand.x, hand.y) = (x, y);
                }
            }
            Phase::End => {
                if let Some(hand) = self.hand.take() {
                    self.settles = true;
                    cx.after(SETTLE_MS, WriterMsg::Settled);
                    self.carry(id, if hand.to > nth { hand.to - 1 } else { hand.to }, cx);
                    cx.focus("body");
                }
            }
            Phase::Cancel => self.hand = None,
        }
    }

    // ---- speaking --------------------------------------------------------------------------------

    fn can_undo_voice(&mut self, cx: &mut Cx<WriterMsg>) {
        let can = self.heard > 0;
        if let Some(voice) = &mut self.voice {
            voice.update(VoiceMsg::CanUndo(can), cx, WriterMsg::Voice);
        }
    }

    fn voice_told(&mut self, message: VoiceMsg, cx: &mut Cx<WriterMsg>) {
        let Some(voice) = &mut self.voice else { return };
        for (name, _) in voice.update(message, cx, WriterMsg::Voice) {
            match name {
                "stop" | "close" => {
                    self.voice = None;
                    cx.emit("hush", Vec::new());
                    cx.focus("body");
                }
                "undo" if self.heard > 0 => {
                    let left = self.heard - 1;
                    self.travel(true, cx);
                    self.heard = left;
                    self.can_undo_voice(cx);
                }
                "undo" => {}
                name => cx.emit(name, Vec::new()),
            }
        }
    }
}

impl Control for Writer {
    type Msg = WriterMsg;

    fn view(&self) -> crate::Node<WriterMsg> {
        self.draw()
    }

    fn update(&mut self, message: WriterMsg, cx: &mut Cx<WriterMsg>) {
        let turn = self.turn;
        let spoken = matches!(message, WriterMsg::Said(_) | WriterMsg::Voice(_));
        match message {
            WriterMsg::Title(title) => {
                self.title = title;
                self.changed(cx);
            }
            WriterMsg::Begin => {
                self.put_at(Caret::default());
                cx.focus("body");
            }
            WriterMsg::Write { own, phase, touch } => self.write(own, touch, phase, cx),
            WriterMsg::Wide(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
            }
            WriterMsg::Undo => self.travel(true, cx),
            WriterMsg::Redo => self.travel(false, cx),
            WriterMsg::Look(look) => {
                self.paint(look, cx);
                cx.focus("body");
            }
            WriterMsg::Put(put) => {
                self.open = None;
                self.put(put, cx);
                cx.focus("body");
            }
            WriterMsg::Indent(deeper) => {
                let (from, to) = self.ends();
                let was = Moment { doc: self.doc.clone(), from: self.from, to: self.to };
                self.open = None;
                if self.doc.indent(from, to, deeper) {
                    self.past.push(was);
                    self.future.clear();
                    self.changed(cx);
                }
                cx.focus("body");
            }
            WriterMsg::Cell(back) => {
                let Some((nth, row, col)) = self.doc.cell(self.to.line) else { return };
                let block = &self.doc.blocks()[nth];
                let Shape::Table { wide, .. } = block.shape else { return };
                let (at, many) = (row * wide + col, block.texts.len());
                let first = self.doc.first_line(nth);
                if back && at == 0 {
                    cx.draw = false;
                    return;
                }
                if !back && at + 1 == many {
                    self.keep(None);
                    let to = self.doc.table(self.to.line, Cells::AddRow);
                    self.put_at(to);
                    self.changed(cx);
                    return;
                }
                // The whole cell is marked, as in any table.
                let line = first + if back { at - 1 } else { at + 1 };
                self.put_at(Caret { line, at: usize::MAX });
                self.from.at = 0;
                self.marked = false;
            }
            WriterMsg::Cells(change) => {
                self.open = None;
                self.keep(None);
                let at = self.doc.table(self.to.line, change);
                self.put_at(at);
                self.changed(cx);
                cx.focus("body");
            }
            WriterMsg::Tick(id) => {
                self.keep(None);
                self.doc.tick(id);
                self.changed(cx);
            }
            WriterMsg::TickHere => {
                self.keep(None);
                self.doc.tick(self.this());
                self.changed(cx);
            }
            WriterMsg::Tabbed => {
                let (from, to) = self.ends();
                self.type_in(from, to, "    ", cx);
            }
            WriterMsg::Shapes => self.turn_open(Open::Shapes),
            WriterMsg::More => self.turn_open(Open::More),
            WriterMsg::CellMenu => self.turn_open(Open::Cells),
            WriterMsg::Menu(id) => {
                if let Some(nth) = self.doc.nth(id) {
                    if self.doc.at(self.to.line).map(|(own, _)| own) != Some(nth) && !self.doc.blocks()[nth].texts.is_empty() {
                        self.put_at(Caret { line: self.doc.first_line(nth), at: 0 });
                    }
                }
                self.turn_open(Open::Block(id));
            }
            WriterMsg::Languages(id) => self.turn_open(Open::Languages(id)),
            WriterMsg::Language(id, language) => {
                self.open = None;
                if let Some(nth) = self.doc.nth(id) {
                    self.keep(None);
                    let line = self.doc.first_line(nth);
                    self.doc.become_shape(line, Shape::Code(language), 0);
                    self.changed(cx);
                }
            }
            WriterMsg::Shut => self.open = None,
            WriterMsg::Slash(by) => {
                let many = self.slash_items().len() as i32;
                if let (Some(Open::Slash { nth, .. }), true) = (&mut self.open, many > 0) {
                    *nth = (*nth as i32 + by).rem_euclid(many) as usize;
                }
                if let Some(Open::Slash { nth, .. }) = &self.open {
                    cx.effects.push(crate::Effect::Reveal(format!("slash/{nth}").into()));
                }
            }
            WriterMsg::SlashTake(nth) => self.take_slash(nth, cx),
            WriterMsg::Link => {
                self.open_link();
                cx.effects.push(crate::Effect::Focus { key: "address".into(), select: true });
            }
            WriterMsg::Address(says) => {
                if let Some(Open::Link { address, .. }) = &mut self.open {
                    *address = says;
                }
            }
            WriterMsg::LinkDone => self.link_done(cx),
            WriterMsg::LinkOff => {
                if !matches!(self.open, Some(Open::Link { .. })) {
                    self.open_link();
                }
                self.open = None;
                self.keep(None);
                let (from, to) = self.ends();
                self.doc.link(from, to, None);
                self.put_at(to);
                self.changed(cx);
                cx.focus("body");
            }
            WriterMsg::Pick(id, phase, x, y) => self.pick(id, phase, x, y, cx),
            WriterMsg::Over(to) => {
                let home = self.hand.as_ref().and_then(|hand| self.doc.nth(hand.id));
                if let (Some(hand), Some(home)) = (&mut self.hand, home) {
                    hand.to = to.unwrap_or(home);
                }
            }
            WriterMsg::Settled => self.settles = false,
            WriterMsg::Step(id, down) => {
                // The blocks have to be known by their places before they change them.
                self.open = None;
                self.settles = true;
                cx.after(0, WriterMsg::Stepped(id.unwrap_or(self.this()), down));
                cx.after(SETTLE_MS, WriterMsg::Settled);
                cx.focus("body");
            }
            WriterMsg::Stepped(id, down) => self.step(id, down, cx),
            WriterMsg::Double(id) => {
                self.open = None;
                self.order(|doc| doc.double(id), cx);
                cx.focus("body");
            }
            WriterMsg::Remove(id) => {
                self.open = None;
                self.keep(None);
                let at = self.doc.remove(id);
                self.put_at(at);
                self.changed(cx);
                cx.focus("body");
            }
            WriterMsg::Copy(says) => {
                cx.effects.push(crate::Effect::Copy(says.to_string()));
                cx.say(crate::Say::good(self.locale.t("note.copied")));
                cx.draw = false;
            }
            WriterMsg::Take(files) => {
                self.open = None;
                self.take(files, cx);
                cx.focus("body");
            }
            WriterMsg::Held(held) => self.held = held,
            WriterMsg::Placed(had, now) => {
                self.doc.readdress(&had, &now);
                self.changed(cx);
            }
            WriterMsg::Mode(mode) => {
                // What is spoken goes to the cursor, and only writing has one.
                if mode != Mode::Write && self.voice.take().is_some() {
                    cx.emit("hush", Vec::new());
                }
                self.turn_to(mode);
                self.words = self.doc.words();
            }
            WriterMsg::Source(says) => {
                self.source = says;
                self.changed(cx);
                self.words = self.source.split_whitespace().filter(|word| word.contains(char::is_alphanumeric)).count();
            }
            WriterMsg::Speak => {
                if self.voice.take().is_some() {
                    cx.emit("hush", Vec::new());
                } else {
                    self.voice = Some(Nested::new("voice", Dictation::new(self.locale.clone()).small()));
                    self.heard = 0;
                    cx.emit("speak", Vec::new());
                }
                cx.focus("body");
            }
            WriterMsg::Voice(message) => self.voice_told(message, cx),
            WriterMsg::Said(says) => {
                let gap = if self.before().ends_with(|letter: char| !letter.is_whitespace()) { " " } else { "" };
                let (from, to) = self.ends();
                self.keep(None);
                let end = self.doc.put(from, to, Text::looking(&format!("{gap}{says}"), self.look(), None));
                self.put_at(end);
                self.heard += 1;
                self.can_undo_voice(cx);
                self.changed(cx);
            }
            WriterMsg::Save(turn) => {
                self.waits = false;
                if turn == self.turn {
                    self.save(cx);
                } else {
                    // Somebody still writes.
                    self.waits = true;
                    cx.after(SAVE_MS, WriterMsg::Save(self.turn));
                }
            }
            WriterMsg::SaveNow => self.save(cx),
            WriterMsg::Saved(answer) => {
                // It says something about the note only when nothing changed since.
                if self.kept == Kept::Saving {
                    self.kept = match answer {
                        Ok(()) => Kept::Saved,
                        Err(why) => Kept::Failed(why),
                    };
                }
            }
        }
        // What was spoken cannot be told from what was typed any more.
        if self.turn != turn && !spoken && self.heard > 0 {
            self.heard = 0;
            self.can_undo_voice(cx);
        }
    }
}

impl Writer {
    fn turn_open(&mut self, open: Open) {
        self.open = if self.open.as_ref() == Some(&open) { None } else { Some(open) };
    }
}
