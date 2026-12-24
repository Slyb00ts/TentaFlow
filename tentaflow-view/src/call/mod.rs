// =============================================================================
// File: tentaflow-view/src/call/mod.rs
// Purpose: A conversation by voice: the face, how loud it is, the buttons, and
//          what was said, lit word by word while it is spoken. The owner has the
//          microphone, the recognition and the loudspeaker; it says what they do,
//          and is told `begin`, `mic`, `loud`, `stop` and `end`.
// =============================================================================

mod view;
mod wave;

use std::rc::Rc;

use crate::agents::Mood;
use crate::data::Value;
use crate::face::{Face, Portrait, Sound};
use crate::locale::Locale;
use crate::node::{Node, Str};
use crate::prose;
use crate::run::{Control, Cx};
use wave::Wave;

/// Older sentences belong in the written conversation.
const SEEN: usize = 30;
/// Narrower than this there is no place for the words beside the face.
const NARROW: f64 = 720.0;
/// Letters spoken in a second, until it is known how long a piece lasts.
const LETTERS: f64 = 17.0;

/// Something one of them said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub id: Str,
    pub mine: bool,
    pub says: Str,
    pub at: Option<i64>,
    /// It is not all there yet: still recognized, or still written.
    pub waits: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mic {
    /// Nobody turned it on.
    Off,
    On,
    Muted,
}

#[derive(Clone, Debug)]
pub enum CallMsg {
    /// All that was said until now.
    Set(Vec<Said>),
    /// The assistant does something else now; words in place of the usual ones.
    Now(Mood, Option<Str>),
    /// The person speaks, or stopped.
    Hears(bool),
    /// How loud the person is, 0 to 1; as often as it is known.
    Level(f64),
    /// How the assistant sounds.
    Sounds(Sound),
    /// In a while a piece of an answer is spoken, and lasts so long.
    Speaks { id: Str, says: Str, after_ms: u32, lasts_ms: Option<u32> },
    /// Nothing is spoken any more.
    Quiet,
    /// The microphone and the loudspeaker as they are.
    Are { mic: Mic, loud: bool },
    /// The face of the assistant; `None` is the head.
    Becomes(Option<Rc<Portrait>>),

    Begin(u32),
    Word(u32),
    Mic,
    Loud,
    Stop,
    End,
    /// The words over the face, where there is little room.
    Words,
    Look(Option<(f64, f64)>),
    Wide(f64, f64),
}

/// A piece that is spoken: words `from` to `to` of what was said, and which now.
#[derive(Clone, Debug)]
struct Now {
    id: Str,
    from: usize,
    to: usize,
    word: usize,
    /// When every word of it begins, from its beginning.
    begins: Vec<u32>,
}

pub struct Call {
    locale: Locale,
    who: Str,
    face: Rc<Face>,
    wave: Rc<Wave>,
    mood: Mood,
    says: Option<Str>,
    said: Vec<Said>,
    hears: bool,
    mic: Mic,
    loud: bool,
    now: Option<Now>,
    /// Pieces that wait for their time, by their number.
    next: Vec<(u32, Now)>,
    pieces: u32,
    /// The one that is spoken; what an older one asked for is late.
    turn: u32,
    /// Where in the answer the next piece is looked for.
    until: (Str, usize),
    open: bool,
    wide: f64,
    high: f64,
}

/// The words of a text as they are shown, without the marks around them.
fn words(says: &str) -> Vec<String> {
    prose::bare(&prose::read(says, false)).split_whitespace().map(str::to_owned).collect()
}

/// When every word of a piece begins: a longer word takes longer, and each costs a
/// breath.
fn begins(words: &[String], lasts: f64) -> Vec<u32> {
    let weigh = |own: &String| own.chars().count() as f64 + 2.0;
    let whole: f64 = words.iter().map(weigh).sum();
    let mut at = 0.0;
    words
        .iter()
        .map(|own| {
            let begins = at;
            at += lasts * weigh(own) / whole;
            begins as u32
        })
        .collect()
}

impl Call {
    /// `who` is the name of the assistant; `seed` any number for its face.
    pub fn new(locale: Locale, who: impl Into<Str>, seed: u64) -> Call {
        Call { locale, who: who.into(), face: Face::new(seed), wave: Wave::new(), mood: Mood::Idle, says: None, said: Vec::new(), hears: false, mic: Mic::Off, loud: true, now: None, next: Vec::new(), pieces: 0, turn: 0, until: ("".into(), 0), open: false, wide: 0.0, high: 0.0 }
    }

    pub fn mood(&self) -> Mood {
        self.mood
    }

    pub fn mic(&self) -> Mic {
        self.mic
    }

    fn is_narrow(&self) -> bool {
        self.wide > 0.0 && self.wide < NARROW
    }

    /// The mood that is seen: who turned the microphone off is not listened to.
    fn seen(&self) -> Mood {
        if self.mood == Mood::Listens && self.mic != Mic::On { Mood::Idle } else { self.mood }
    }

    fn shows(&self) {
        self.face.feels(self.seen());
        self.wave.feels(self.seen());
    }

    fn quiet(&mut self) {
        self.turn = 0;
        self.now = None;
        self.next.clear();
        self.until = ("".into(), 0);
    }

    /// Which words of the answer a piece speaks. A piece is cut out of the answer as
    /// it is written, so it is found there; when the text is late, its words come
    /// after those that are there.
    fn piece(&mut self, id: Str, says: &str, lasts: Option<u32>) -> Option<Now> {
        let whole = self.said.iter().find(|own| own.id == id)?.says.clone();
        if self.until.0 != id {
            self.until = (id.clone(), 0);
        }
        let piece = words(says);
        let from = match whole.get(self.until.1..).and_then(|rest| rest.find(says)) {
            Some(at) => {
                let at = at + self.until.1;
                self.until.1 = at + says.len();
                words(&whole[..at]).len()
            }
            None => words(&whole).len(),
        };
        if piece.is_empty() {
            return None;
        }
        let lasts = lasts.map_or(says.chars().count() as f64 * 1000.0 / LETTERS, f64::from);
        Some(Now { id, from, to: from + piece.len(), word: from, begins: begins(&piece, lasts) })
    }

    fn begin(&mut self, turn: u32, cx: &mut Cx<CallMsg>) {
        let Some(at) = self.next.iter().position(|own| own.0 == turn) else {
            cx.draw = false;
            return;
        };
        // What should have begun before it is over.
        let now = self.next.drain(..=at).next_back().expect("was found").1;
        if let Some(next) = now.begins.get(1) {
            cx.after(*next, CallMsg::Word(turn));
        }
        self.now = Some(now);
        self.turn = turn;
    }
}

impl Control for Call {
    type Msg = CallMsg;

    fn view(&self) -> Node<CallMsg> {
        self.draw()
    }

    fn update(&mut self, message: CallMsg, cx: &mut Cx<CallMsg>) {
        match message {
            CallMsg::Set(said) => {
                // A portrait does what it is asked for, once; what was said before the
                // microphone was on is only read.
                let whole = |all: &[Said], id: &Str| all.iter().any(|own| own.id == *id && own.mine && !own.waits);
                if let Some(own) = said.last().filter(|own| self.mic == Mic::On && whole(&said, &own.id) && !whole(&self.said, &own.id)) {
                    self.face.takes_part(&own.says, false, 0.0);
                }
                self.said = said;
            }
            CallMsg::Now(mood, says) => {
                (self.mood, self.says) = (mood, says);
                self.shows();
            }
            CallMsg::Hears(hears) => {
                cx.draw = self.hears != hears;
                self.hears = hears;
            }
            CallMsg::Level(level) => {
                self.face.hears(level);
                if self.mic == Mic::On && self.mood != Mood::Speaks {
                    self.wave.level(level);
                }
                cx.draw = false;
            }
            CallMsg::Sounds(sound) => {
                self.face.sounds(sound);
                self.wave.level(sound.level);
                cx.draw = false;
            }
            CallMsg::Speaks { id, says, after_ms, lasts_ms } => {
                cx.draw = false;
                self.face.takes_part(&says, true, f64::from(after_ms));
                if let Some(now) = self.piece(id, &says, lasts_ms) {
                    self.pieces += 1;
                    let turn = self.pieces;
                    self.next.push((turn, now));
                    if after_ms == 0 {
                        cx.draw = true;
                        self.begin(turn, cx);
                    } else {
                        cx.after(after_ms, CallMsg::Begin(turn));
                    }
                }
            }
            CallMsg::Begin(turn) => self.begin(turn, cx),
            CallMsg::Word(turn) => {
                let Some(now) = self.now.as_mut().filter(|_| self.turn == turn) else {
                    cx.draw = false;
                    return;
                };
                now.word += 1;
                let at = now.word - now.from;
                if let (Some(had), Some(next)) = (now.begins.get(at), now.begins.get(at + 1)) {
                    cx.after(next - had, CallMsg::Word(turn));
                }
            }
            CallMsg::Quiet => self.quiet(),
            CallMsg::Are { mic, loud } => {
                (self.mic, self.loud) = (mic, loud);
                self.shows();
            }
            CallMsg::Becomes(portrait) => {
                self.face.becomes(portrait);
                self.stand();
                cx.draw = false;
            }
            CallMsg::Mic => {
                let begins = self.mic == Mic::Off;
                self.mic = if self.mic == Mic::On { Mic::Muted } else { Mic::On };
                self.shows();
                if begins {
                    cx.emit("begin", Vec::new());
                } else {
                    cx.emit("mic", vec![("on".into(), Value::Bool(self.mic == Mic::On))]);
                }
            }
            CallMsg::Loud => {
                self.loud = !self.loud;
                cx.emit("loud", vec![("on".into(), Value::Bool(self.loud))]);
            }
            CallMsg::Stop => {
                self.quiet();
                cx.emit("stop", Vec::new());
            }
            CallMsg::End => {
                self.quiet();
                cx.emit("end", Vec::new());
            }
            CallMsg::Words => self.open = !self.open,
            CallMsg::Look(at) => {
                self.face.looks_at(at);
                cx.draw = false;
            }
            CallMsg::Wide(wide, high) => {
                cx.draw = (self.wide, self.high) != (wide, high);
                (self.wide, self.high) = (wide, high);
                self.stand();
            }
        }
    }
}
