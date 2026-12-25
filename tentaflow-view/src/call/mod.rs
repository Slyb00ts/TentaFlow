// =============================================================================
// File: tentaflow-view/src/call/mod.rs
// Purpose: A conversation by voice: the face, how loud it is, the buttons, and
//          what was said, lit word by word while it is spoken. The owner has the
//          microphone, the recognition and the loudspeaker; it says what they do,
//          and is told `begin`, `mic`, `loud`, `hold`, `stop` and `end`.
// =============================================================================

mod view;

use std::rc::Rc;

use crate::agents::Mood;
use crate::data::Value;
use crate::face::{Face, Portrait, Sound};
use crate::locale::Locale;
use crate::node::{Node, Str};
use crate::prose;
use crate::run::{Control, Cx};

/// Older sentences belong in the written conversation.
const SEEN: usize = 30;
/// Narrower than this there is no place for the words beside the face, and
/// narrower than that they get less of it.
const NARROW: f64 = 720.0;
const CLOSE: f64 = 1000.0;

/// Something one of them said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Said {
    pub id: Str,
    pub mine: bool,
    pub says: Str,
    pub at: Option<i64>,
    /// It is not all there yet: still recognized, or still written.
    pub waits: bool,
    /// Something to know about it, under the words: a title and the rest, which may
    /// be empty.
    pub about: Option<(Str, Str)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mic {
    /// Nobody turned it on.
    Off,
    On,
    Muted,
}

/// A piece of an answer while it is spoken.
#[derive(Clone, Debug)]
pub struct Spoken {
    /// Which of the pieces this is.
    pub nth: u32,
    /// What it says, cut out of the last answer as it was written.
    pub says: Rc<str>,
    /// How much of it was heard already, 0 to 1.
    pub part: f64,
}

#[derive(Clone, Debug)]
pub enum CallMsg {
    /// The assistant does something else now.
    Now(Mood),
    /// The person speaks, or stopped.
    Hears(bool),
    /// How loud the person is, 0 to 1; as often as it is known.
    Level(f64),
    /// How the assistant sounds.
    Sounds(Sound),
    /// What is heard now; as often as it is known.
    Speaks(Spoken),
    /// Nothing is spoken any more.
    Quiet,
    /// The microphone and the loudspeaker as they are.
    Are { mic: Mic, loud: bool },

    Mic,
    Loud,
    /// The key that is held while a person speaks.
    Hold(bool),
    Stop,
    End,
    Look(Option<(f64, f64)>),
    Wide(f64, f64),
}

struct Line {
    said: Said,
    /// Of an answer: its words, without the marks around them.
    words: Vec<Box<str>>,
}

impl Line {
    fn new(said: Said) -> Line {
        Line { words: if said.mine { Vec::new() } else { words(&said.says) }, said }
    }
}

/// The piece that is spoken: words `from` to `to` of the last answer, and which now.
struct Now {
    nth: u32,
    from: usize,
    to: usize,
    word: usize,
    /// Where every word of it ends, as a part of the whole.
    ends: Vec<f64>,
    /// Where in the answer the next piece is looked for.
    until: usize,
}

pub struct Call {
    locale: Locale,
    who: Str,
    face: Rc<Face>,
    mood: Mood,
    said: Vec<Line>,
    hears: bool,
    mic: Mic,
    loud: bool,
    now: Option<Now>,
    wide: f64,
    high: f64,
}

/// The words of a text as they are shown.
fn words(says: &str) -> Vec<Box<str>> {
    prose::bare(&prose::read(says, false)).split_whitespace().map(Box::from).collect()
}

/// Where every word ends: a longer one takes longer, and each costs a breath.
fn ends(words: &[Box<str>]) -> Vec<f64> {
    let mut at = 0;
    let all: Vec<usize> = words
        .iter()
        .map(|own| {
            at += own.chars().count() + 2;
            at
        })
        .collect();
    all.into_iter().map(|own| own as f64 / at as f64).collect()
}

impl Call {
    /// `who` is the name of the assistant; `seed` any number for its face.
    pub fn new(locale: Locale, who: impl Into<Str>, seed: u64) -> Call {
        Call { locale, who: who.into(), face: Face::new(seed), mood: Mood::Idle, said: Vec::new(), hears: false, mic: Mic::Off, loud: true, now: None, wide: 0.0, high: 0.0 }
    }

    pub fn mood(&self) -> Mood {
        self.mood
    }

    pub fn mic(&self) -> Mic {
        self.mic
    }

    /// All that was said until now.
    pub fn set(&mut self, said: Vec<Said>) {
        self.said = said.into_iter().map(Line::new).collect();
    }

    /// One of them is new, or says something else.
    pub fn put(&mut self, said: Said) {
        let Some(own) = self.said.iter_mut().rev().find(|own| own.said.id == said.id) else { return self.said.push(Line::new(said)) };
        // A portrait does what it is asked for, once it is understood.
        if said.mine && own.said.waits && !said.waits {
            self.face.takes_part(&said.says, false, 0.0);
        }
        *own = Line::new(said);
    }

    /// The face of the assistant; `None` is the head.
    pub fn becomes(&self, portrait: Option<Rc<Portrait>>) {
        self.face.becomes(portrait);
        self.stand();
    }

    /// Which of what was said is the last answer.
    fn answer(&self) -> Option<usize> {
        self.said.iter().rposition(|own| !own.said.mine)
    }

    fn is_narrow(&self) -> bool {
        self.wide > 0.0 && self.wide < NARROW
    }

    /// The mood that is seen: who turned the microphone off is not listened to.
    fn seen(&self) -> Mood {
        if self.mood == Mood::Listens && self.mic != Mic::On { Mood::Idle } else { self.mood }
    }

    /// Which words of the answer a piece speaks. A piece is cut out of the answer as
    /// it is written, so it is found there; when the text is late, its words come
    /// after those that are there.
    fn piece(&self, own: &Spoken) -> Option<Now> {
        let line = &self.said[self.answer()?];
        let whole = &*line.said.says;
        let after = self.now.as_ref().map_or(0, |now| now.until);
        let piece = words(&own.says);
        let (from, until) = match whole.get(after..).and_then(|rest| rest.find(&*own.says)) {
            Some(at) => (words(&whole[..after + at]).len(), after + at + own.says.len()),
            None => (line.words.len(), after),
        };
        Some(Now { nth: own.nth, from, to: from + piece.len(), word: from, ends: ends(&piece), until })
    }
}

impl Control for Call {
    type Msg = CallMsg;

    fn view(&self) -> Node<CallMsg> {
        self.draw()
    }

    fn update(&mut self, message: CallMsg, cx: &mut Cx<CallMsg>) {
        match message {
            CallMsg::Now(mood) => {
                cx.draw = self.mood != mood;
                self.mood = mood;
                self.face.feels(self.seen());
            }
            CallMsg::Hears(hears) => {
                cx.draw = self.hears != hears;
                self.hears = hears;
            }
            CallMsg::Level(level) => {
                self.face.hears(level);
                cx.draw = false;
            }
            CallMsg::Sounds(sound) => {
                self.face.sounds(sound);
                cx.draw = false;
            }
            CallMsg::Speaks(own) => {
                cx.draw = false;
                if self.now.as_ref().is_none_or(|now| now.nth != own.nth) {
                    self.face.takes_part(&own.says, true, 0.0);
                    let Some(now) = self.piece(&own) else { return };
                    self.now = Some(now);
                    cx.draw = true;
                }
                if let Some(now) = &mut self.now {
                    let word = now.from + now.ends.partition_point(|end| *end <= own.part).min(now.ends.len().saturating_sub(1));
                    cx.draw |= now.word != word;
                    now.word = word;
                }
            }
            CallMsg::Quiet => cx.draw = self.now.take().is_some(),
            CallMsg::Are { mic, loud } => {
                (self.mic, self.loud) = (mic, loud);
                self.face.feels(self.seen());
            }
            CallMsg::Mic if self.mic == Mic::Off => cx.emit("begin", Vec::new()),
            CallMsg::Mic => cx.emit("mic", vec![("on".into(), Value::Bool(self.mic == Mic::Muted))]),
            CallMsg::Loud => cx.emit("loud", vec![("on".into(), Value::Bool(!self.loud))]),
            CallMsg::Hold(on) => cx.emit("hold", vec![("on".into(), Value::Bool(on))]),
            CallMsg::Stop => cx.emit("stop", Vec::new()),
            CallMsg::End => cx.emit("end", Vec::new()),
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
