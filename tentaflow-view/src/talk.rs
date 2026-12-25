// =============================================================================
// File: tentaflow-view/src/talk.rs
// Purpose: A conversation: what was said, the answer while it is written, a
//          question of an agent, and the place to write. It goes one of two ways.
//          On its own it puts the messages in itself: the owner gets `say` with
//          the number of the answer it is to write, and writes it with `Doing`,
//          `More` and `Over`. `led` it shows only what the owner gives with `set`,
//          `put` and `cut`. Besides `say` the owner gets `stop`, `again`,
//          `answer`, `open`, `act` with what was pressed beside a message,
//          `run-cancel` and `run-open` of an agent that works behind, and
//          everything `Compose` tells.
// =============================================================================

use std::collections::HashMap;
use std::rc::Rc;

use crate::agents::{asked, Ask, Runs, RunsMsg, LEAVES};
use crate::compose::{Compose, ComposeMsg};
use crate::data::{Taken, Tone, Value};
use crate::files::{self, FilesMsg};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Look, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::prose::{self, Block, Prose, Reading};
use crate::run::{Control, Cx, Effect, Given, Nested};

/// Messages in the tree at first, and how many more come when somebody scrolls
/// up to the oldest of them.
const PAGE: usize = 40;
/// So near to the oldest message that more are brought.
const NEAR_TOP: f64 = 400.0;
/// Farther from the end than this, the way back to it is offered.
const AWAY: f64 = 120.0;
const COPIED_MS: u32 = 1_600;

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Done,
    /// A person stopped it; what came so far stays.
    Stopped,
    Failed(Str),
}

/// Where a part of the answer comes from.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: Str,
    pub label: Str,
}

/// A short thing about an answer: how fast it was, how long.
#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub glyph: Option<&'static str>,
    pub tone: Tone,
    pub says: Str,
}

/// Something a person can do about a message. The owner gets `act` with the
/// number of the message (`said`) and the `id` of what was pressed.
#[derive(Clone, Debug, PartialEq)]
pub struct Act {
    pub id: Str,
    pub glyph: &'static str,
    pub label: Str,
    /// More about it, for the pointer that rests on it.
    pub why: Str,
    /// Only the picture is seen.
    pub bare: bool,
    pub off: bool,
    pub main: bool,
}

impl Act {
    pub fn new(id: &str, glyph: &'static str, label: &str) -> Act {
        Act { id: id.into(), glyph, label: label.into(), why: "".into(), bare: false, off: false, main: false }
    }

    pub fn why(mut self, why: &str) -> Act {
        self.why = why.into();
        self
    }

    pub fn bare(mut self) -> Act {
        self.bare = true;
        self
    }

    pub fn off(mut self) -> Act {
        self.off = true;
        self
    }

    pub fn main(mut self) -> Act {
        self.main = true;
        self
    }

    fn node(&self, said: u64, weight: Weight) -> Node<TalkMsg> {
        let button = Button::new(self.label.clone()).icon(self.glyph).small().weight(if self.main { Weight::Main } else { weight }).off(self.off);
        let node = (if self.bare { button.bare() } else { button }).sends(TalkMsg::Act(said, self.id.clone()));
        if self.why.is_empty() {
            return node;
        }
        if !self.off {
            return node.attr("title", self.why.clone());
        }
        // Nobody can point at a button that is off; what is around it can say why.
        boxed("tv-said__off").attr("title", self.why.clone()).attr("tabindex", "0").attr("role", "note").attr("aria-label", self.why.clone()).child(node)
    }
}

/// Something to know about an answer that is not simply there.
#[derive(Clone, Debug, PartialEq)]
pub struct Remark {
    pub tone: Tone,
    pub glyph: Option<&'static str>,
    pub title: Str,
    pub says: Str,
    pub acts: Vec<Act>,
}

impl Remark {
    pub fn new(tone: Tone, title: &str, says: &str) -> Remark {
        Remark { tone, glyph: None, title: title.into(), says: says.into(), acts: Vec::new() }
    }

    pub fn glyph(mut self, glyph: &'static str) -> Remark {
        self.glyph = Some(glyph);
        self
    }

    pub fn act(mut self, act: Act) -> Remark {
        self.acts.push(act);
        self
    }

    fn node(&self, said: u64) -> Node<TalkMsg> {
        let does = (!self.acts.is_empty()).then(|| boxed("tv-said__do").all(self.acts.iter().map(|act| act.node(said, Weight::Plain))));
        parts::noted(self.glyph, self.tone, self.title.clone(), self.says.clone(), does)
    }
}

/// A text that belongs to the answer and is folded away: tools a model wrote down.
#[derive(Clone, Debug, PartialEq)]
pub struct Aside {
    pub id: Str,
    pub title: Str,
    pub about: Str,
    pub text: Str,
    /// Until somebody folds it himself.
    pub open: bool,
}

/// A file the answer made.
#[derive(Clone, Debug, PartialEq)]
pub struct Paper {
    /// The end of its name: `pdf`.
    pub kind: Str,
    pub name: Str,
    pub about: Str,
    pub acts: Vec<Act>,
}

#[derive(Clone, Debug)]
pub struct Speech {
    pub id: u64,
    pub mine: bool,
    pub who: Str,
    pub at: Option<i64>,
    text: String,
    /// The text as it is shown, once somebody has to see it.
    read: Reading<TalkMsg>,
    is_read: bool,
    /// Of the last message, and while its text was just copied, it is another one.
    look: Look<TalkMsg, (bool, bool)>,
    /// All of it, when the text on the screen is only a part.
    whole: Option<String>,
    files: Vec<Rc<Taken>>,
    /// What was done on the way, the last one being done now.
    steps: Vec<Str>,
    end: Option<End>,
    from: Vec<Source>,
    chips: Vec<Chip>,
    asides: Vec<Aside>,
    /// What to know before the files the answer made, and after them.
    before: Vec<Remark>,
    after: Vec<Remark>,
    papers: Vec<Paper>,
    /// Beside the short things on the left, and at the right edge.
    leads: Vec<Act>,
    acts: Vec<Act>,
    /// One quiet line under a message, and what can be done about it.
    under: Option<(Str, Vec<Act>)>,
    /// Short words right under the text.
    tags: Vec<Str>,
    /// What is being found out about it; until then there is nothing else to say.
    asks: Option<Str>,
}

impl Speech {
    fn new(id: u64, mine: bool, who: Str, at: Option<i64>, text: &str) -> Speech {
        Speech {
            id,
            mine,
            who,
            at,
            text: text.to_owned(),
            read: Reading::default(),
            is_read: mine || text.is_empty(),
            look: Look::default(),
            whole: None,
            files: Vec::new(),
            steps: Vec::new(),
            end: Some(End::Done),
            from: Vec::new(),
            chips: Vec::new(),
            asides: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            papers: Vec::new(),
            leads: Vec::new(),
            acts: Vec::new(),
            under: None,
            tags: Vec::new(),
            asks: None,
        }
    }

    /// Something the person here said. The number names it for ever: no other
    /// message, in any conversation shown in the same place, may have it.
    pub fn mine(id: u64, who: &str, at: i64, text: &str) -> Speech {
        Speech::new(id, true, who.into(), Some(at), text)
    }

    pub fn theirs(id: u64, who: &str, at: i64, text: &str) -> Speech {
        Speech::new(id, false, who.into(), Some(at), text)
    }

    /// More of it is coming. `now` says what is being done; it may be empty.
    pub fn writes(mut self, now: &str) -> Speech {
        self.end = None;
        if !now.is_empty() {
            self.steps.push(now.into());
        }
        self
    }

    /// What the button that copies takes, when that is more than is shown.
    pub fn whole(mut self, text: &str) -> Speech {
        self.whole = (text != self.text).then(|| text.to_owned());
        self
    }

    pub fn from(mut self, id: &str, label: &str) -> Speech {
        self.from.push(Source { id: id.into(), label: label.into() });
        self
    }

    pub fn fact(self, says: &str) -> Speech {
        self.chip(None, Tone::Plain, says)
    }

    pub fn chip(mut self, glyph: Option<&'static str>, tone: Tone, says: &str) -> Speech {
        self.chips.push(Chip { glyph, tone, says: says.into() });
        self
    }

    pub fn step(mut self, says: &str) -> Speech {
        self.steps.push(says.into());
        self
    }

    pub fn file(mut self, file: Taken) -> Speech {
        self.files.push(Rc::new(file));
        self
    }

    pub fn aside(mut self, aside: Aside) -> Speech {
        self.asides.push(aside);
        self
    }

    /// Under the words, before the files it made.
    pub fn hint(mut self, remark: Remark) -> Speech {
        self.before.push(remark);
        self
    }

    pub fn remark(mut self, remark: Remark) -> Speech {
        self.after.push(remark);
        self
    }

    pub fn paper(mut self, paper: Paper) -> Speech {
        self.papers.push(paper);
        self
    }

    /// Beside the short things about it.
    pub fn lead(mut self, act: Act) -> Speech {
        self.leads.push(act);
        self
    }

    pub fn tag(mut self, says: &str) -> Speech {
        self.tags.push(says.into());
        self
    }

    /// It is over, but nobody knows yet how; `says` is what is done to find out.
    pub fn asks(mut self, says: &str) -> Speech {
        self.asks = Some(says.into());
        self
    }

    /// At the right edge, after the button that copies.
    pub fn act(mut self, act: Act) -> Speech {
        self.acts.push(act);
        self
    }

    pub fn under(mut self, says: &str, acts: Vec<Act>) -> Speech {
        self.under = Some((says.into(), acts));
        self
    }

    fn is_writing(&self) -> bool {
        self.end.is_none()
    }

    fn read(&mut self) {
        if !self.is_read {
            self.read_as(self.is_writing());
        }
    }

    fn read_as(&mut self, writes: bool) {
        self.read.on(&self.text, writes);
        self.is_read = true;
        self.look.touch();
    }
}

#[derive(Clone, Debug)]
pub enum TalkMsg {
    Compose(ComposeMsg),
    /// The answer with this number does this now.
    Doing(u64, Str),
    /// More of its text came.
    More(u64, String),
    Over(u64, End),
    /// Where it comes from, and short things about it.
    From(u64, Vec<Source>),
    Facts(u64, Vec<Str>),
    Ask(Option<Ask>),
    Choose(usize),
    Copy(u64),
    CopyCode(Str),
    Uncopied(u32),
    Again(u64),
    /// Something beside a message was pressed.
    Act(u64, Str),
    /// A file of a message, by its place.
    File(u64, usize),
    /// A part of a message that folds; whether it is open now.
    Fold(u64, Str, bool),
    Open(Str),
    /// Agents that work behind the conversation.
    Runs(RunsMsg),
    /// An offer to begin with, by its place.
    Begin(usize),
    Scrolled { y: f64, left: f64 },
    ToEnd,
}

/// What to begin with when nothing was said yet.
#[derive(Clone, Debug)]
pub struct Offer {
    pub glyph: &'static str,
    pub about: Str,
    pub says: Str,
    /// It is not said but done: the owner gets `begin` with this name.
    pub does: Option<Str>,
}

impl Offer {
    pub fn new(glyph: &'static str, about: &str, says: &str) -> Offer {
        Offer { glyph, about: about.into(), says: says.into(), does: None }
    }

    pub fn does(mut self, id: &str) -> Offer {
        self.does = Some(id.into());
        self
    }
}

pub struct Talk {
    locale: Locale,
    me: Str,
    agent: Str,
    /// The first letters of the person, when the name does not say them.
    letters: Option<Str>,
    hello: Str,
    about: Str,
    all: Vec<Speech>,
    next: u64,
    shown: usize,
    /// What is said comes only from the owner.
    led: bool,
    pub compose: Nested<Compose>,
    pub runs: Nested<Runs>,
    ask: Option<Ask>,
    offers: Vec<Offer>,
    away: bool,
    /// Something was said while the end was out of sight.
    missed: bool,
    copied: Option<u64>,
    turn: u32,
    /// Folds somebody turned himself, by the number of the message and the name.
    folds: HashMap<(u64, Str), bool>,
}

impl Talk {
    pub fn new(me: &str, agent: &str, locale: Locale) -> Talk {
        let compose = Nested::new("write", Compose::new(locale.clone()));
        Talk {
            me: me.into(),
            agent: agent.into(),
            letters: None,
            hello: agent.into(),
            about: locale.t("talk.none").into(),
            all: Vec::new(),
            next: 0,
            shown: PAGE,
            led: false,
            compose,
            runs: Nested::new("runs", Runs::new(locale.clone())),
            ask: None,
            offers: Vec::new(),
            away: false,
            missed: false,
            copied: None,
            turn: 0,
            folds: HashMap::new(),
            locale,
        }
    }

    pub fn compose(mut self, change: impl FnOnce(Compose) -> Compose) -> Talk {
        let own = self.compose;
        self.compose = own.with(change);
        self
    }

    /// The owner keeps the conversation and says what stands in it. What a person
    /// writes is told with `say` and is not shown until the owner puts it here.
    pub fn led(mut self) -> Talk {
        self.led = true;
        self
    }

    /// The letters on the round picture of the person.
    pub fn letters(&mut self, letters: &str) {
        self.letters = Some(letters.into());
        self.all.iter_mut().for_each(|speech| speech.look.touch());
    }

    /// What stands in a conversation where nothing was said yet.
    pub fn hello(mut self, title: &str, about: &str) -> Talk {
        (self.hello, self.about) = (title.into(), about.into());
        self
    }

    pub fn offers(mut self, offers: Vec<Offer>) -> Talk {
        self.offers = offers;
        self
    }

    /// Something that was said before.
    pub fn said(mut self, mine: bool, at: Option<i64>, says: &str, more: impl FnOnce(Speech) -> Speech) -> Talk {
        self.next += 1;
        let who = if mine { self.me.clone() } else { self.agent.clone() };
        self.all.push(more(Speech::new(self.next, mine, who, at, says)));
        self.read();
        self
    }

    /// An answer that is being written when the conversation is opened.
    pub fn writes(mut self, at: Option<i64>) -> Talk {
        self.next += 1;
        self.begin_answer(at);
        self
    }

    pub fn asks(mut self, ask: Ask) -> Talk {
        self.set_ask(Some(ask));
        self
    }

    // ---- what the owner of a led conversation says ----------------------------

    /// Another conversation: all of it, seen from its end.
    pub fn set(&mut self, all: Vec<Speech>, cx: &mut Cx<TalkMsg>) {
        self.all = all;
        self.shown = PAGE;
        self.folds.clear();
        self.read();
        self.goes();
        self.to_end(cx);
    }

    /// The message with this number is like this now; one that is not here yet
    /// comes at the end.
    pub fn put(&mut self, mut speech: Speech) {
        let more = match self.at(speech.id) {
            Some(own) => {
                if own.read.fits(&own.text, &speech.text) {
                    speech.is_read = own.is_read && own.text == speech.text && own.is_writing() == speech.is_writing();
                    speech.read = std::mem::take(&mut own.read);
                }
                let more = speech.text.len() > own.text.len() || (own.is_writing() && !speech.is_writing());
                *own = speech;
                more
            }
            None => {
                self.all.push(speech);
                true
            }
        };
        self.missed |= more && self.away;
        self.read();
        self.goes();
    }

    /// Takes a message away.
    pub fn cut(&mut self, id: u64) {
        self.all.retain(|speech| speech.id != id);
        self.goes();
    }

    /// Reads what is seen; the older messages wait until somebody gets to them.
    fn read(&mut self) {
        let from = self.all.len().saturating_sub(self.shown);
        self.all[from..].iter_mut().for_each(Speech::read);
    }

    /// The number of the answer that is being written.
    pub fn writing(&self) -> Option<u64> {
        self.all.last().filter(|speech| speech.is_writing()).map(|speech| speech.id)
    }

    fn begin_answer(&mut self, at: Option<i64>) {
        let mut answer = Speech::new(self.next, false, self.agent.clone(), at, "");
        answer.end = None;
        self.all.push(answer);
        self.compose.answers = true;
    }

    /// What an agent waits for.
    pub fn asked(&self) -> Option<&Ask> {
        self.ask.as_ref()
    }

    pub fn set_ask(&mut self, ask: Option<Ask>) {
        // Leave to do something is given with a button, not in words.
        let in_words = ask.as_ref().filter(|ask| ask.leave.is_none());
        self.compose.asked = in_words.is_some();
        self.compose.asked_hint = in_words.map_or("", |ask| self.locale.t(if ask.choices.is_empty() { "agent.write" } else { "agent.own" })).into();
        self.ask = ask;
        self.goes();
    }

    /// One button sends, stops or answers.
    fn goes(&mut self) {
        let answers = self.writing().is_some() && !self.compose.asked;
        if self.compose.answers != answers {
            self.compose.answers = answers;
        }
    }

    /// The message, to be changed.
    fn at(&mut self, id: u64) -> Option<&mut Speech> {
        let speech = self.all.iter_mut().rev().find(|speech| speech.id == id)?;
        speech.look.touch();
        Some(speech)
    }

    fn compose_told(&mut self, message: ComposeMsg, cx: &mut Cx<TalkMsg>) {
        for (name, data) in self.compose.update(message, cx, TalkMsg::Compose) {
            match name {
                "say" => {
                    let text = data.text("text").to_owned();
                    // Leave to do something is not given in words.
                    if self.compose.asked {
                        self.answer(&text, cx);
                    } else if self.led {
                        cx.emit(name, data);
                    } else {
                        let sent = std::mem::take(&mut self.compose.sent);
                        self.say(&text, data.given("files").clone(), sent, cx);
                    }
                }
                "stop" => {
                    if let Some(id) = self.writing() {
                        cx.emit("stop", vec![("answer".into(), Value::Number(id as f64))]);
                        if !self.led {
                            self.over(id, End::Stopped);
                        }
                    }
                }
                name => cx.emit(name, data),
            }
        }
    }

    fn say(&mut self, says: &str, files: Value, sent: Vec<Rc<Taken>>, cx: &mut Cx<TalkMsg>) {
        let now = self.locale.present();
        self.next += 1;
        let mut mine = Speech::new(self.next, true, self.me.clone(), now, says);
        mine.files = sent;
        self.all.push(mine);
        self.next += 1;
        self.begin_answer(now);
        cx.emit("say", vec![("answer".into(), Value::Number(self.next as f64)), ("text".into(), Value::Text(says.into())), ("files".into(), files)]);
        self.to_end(cx);
    }

    fn answer(&mut self, says: &str, cx: &mut Cx<TalkMsg>) {
        let Some(ask) = self.ask.take() else { return };
        cx.emit("answer", vec![("ask".into(), Value::Text(ask.id)), ("text".into(), Value::Text(says.into()))]);
        self.set_ask(None);
        cx.focus("write/text");
    }

    fn over(&mut self, id: u64, end: End) {
        if let Some(speech) = self.at(id) {
            // What broke off in the middle of a bold word has no other end.
            speech.read_as(end != End::Done);
            speech.end = Some(end);
        }
        self.goes();
    }

    pub fn to_end(&mut self, cx: &mut Cx<TalkMsg>) {
        (self.away, self.missed) = (false, false);
        cx.effects.push(Effect::Scroll { key: "all".into(), x: None, y: Some(f64::INFINITY) });
    }

    // ---- view -----------------------------------------------------------------

    /// `Anna Kowalska · 14:32`
    fn who(&self, speech: &Speech) -> Node<TalkMsg> {
        let says = match speech.at {
            Some(at) => format!("{} · {}", speech.who, self.locale.day_and_clock(at).1).into(),
            None => speech.who.clone(),
        };
        text("tv-said__who", says)
    }

    fn mine(&self, speech: &Speech) -> Node<TalkMsg> {
        let id = speech.id;
        let pictures = speech.files.iter().filter_map(|file| file.picture.as_ref().map(|address| (file, address))).map(|(file, address)| {
            boxed("tv-said__picture").attr("title", file.name.clone()).child(Node::new(Kind::Picture, "").attr("src", address.clone()).attr("alt", file.name.clone()))
        });
        let files: Vec<Node<TalkMsg>> = speech.files.iter().enumerate().filter(|(_, file)| file.picture.is_none()).map(|(nth, file)| {
            // Of a picture without its copy only the name is left.
            if file.looks_like_picture() {
                return boxed("tv-filed").attr("title", file.name.clone()).child(icon("image")).child(files::clipped(&file.name));
            }
            Node::new(Kind::Button, "tv-filed")
                .attr("title", self.locale.with("talk.file.show", &[&file.name]))
                .child(icon(files::glyph(&file.name)))
                .child(files::clipped(&file.name))
                .sends(On::Press, TalkMsg::File(id, nth))
        }).collect();
        let under = speech.under.as_ref().map(|(says, acts)| boxed("tv-said__under").child(text("", says.clone())).all(acts.iter().map(|act| act.node(id, Weight::Quiet))));
        let face = match &self.letters {
            Some(letters) => text("tv-face", letters.clone()).attr("aria-hidden", "true"),
            None => parts::face(&speech.who),
        };
        boxed("tv-said is-mine")
            .key(id)
            .attr("role", "article")
            .child(
                boxed("tv-said__body")
                    .child(self.who(speech))
                    .all(pictures)
                    .maybe((!files.is_empty()).then(|| boxed("tv-said__files").all(files)))
                    .maybe((!speech.text.is_empty()).then(|| boxed("tv-said__own").child(self.copy_button(id)).child(boxed("tv-said__bubble").child(text("", speech.text.as_str())))))
                    .maybe(under),
            )
            .child(face)
    }

    fn copy_button(&self, id: u64) -> Node<TalkMsg> {
        let done = self.copied == Some(id);
        Button::new(self.locale.t(if done { "copied.it" } else { "copy" })).icon(if done { "check" } else { "copy" }).bare().small().weight(Weight::Quiet).sends(TalkMsg::Copy(id))
    }

    fn is_open(&self, id: u64, name: &str, else_: bool) -> bool {
        self.folds.get(&(id, Str::from(name))).copied().unwrap_or(else_)
    }

    /// The way the answer was made, folded into one line when it is over.
    fn way(&self, speech: &Speech) -> Option<Node<TalkMsg>> {
        if speech.is_writing() || speech.steps.is_empty() {
            return None;
        }
        let open = self.is_open(speech.id, "steps", false);
        Some(
            boxed(if open { "tv-way is-open" } else { "tv-way" })
                .child(
                    Node::new(Kind::Button, "tv-way__head")
                        .attr("aria-expanded", if open { "true" } else { "false" })
                        .child(icon("check"))
                        .child(text("", self.locale.count("talk.steps", speech.steps.len())))
                        .child(icon("chevron-right"))
                        .sends(On::Press, TalkMsg::Fold(speech.id, "steps".into(), !open)),
                )
                .child(boxed("tv-way__fold").child(boxed("tv-way__in").all(speech.steps.iter().map(|says| boxed("tv-way__one").child(text("", says.clone())))))),
        )
    }

    /// What the answer waits for: dots until its first word, and beside them what
    /// is being done.
    fn waits(&self, speech: &Speech) -> Option<Node<TalkMsg>> {
        if let Some(says) = &speech.asks {
            return Some(boxed("tv-said__now").attr("role", "status").child(text("tv-said__doing", says.clone())));
        }
        let has_words = speech.read.blocks.iter().any(|block| !matches!(block, Block::Thought(_)));
        let now = speech.steps.last();
        if !speech.is_writing() || (has_words && now.is_none()) {
            return None;
        }
        let dots = (!has_words).then(parts::typing);
        let says = now.cloned().or_else(|| (!self.led).then(|| self.locale.t("talk.thinks").into()));
        Some(boxed("tv-said__now").attr("role", "status").maybe(dots).maybe(says.map(|says| text("tv-said__doing", says))))
    }

    fn aside(&self, id: u64, aside: &Aside) -> Node<TalkMsg> {
        let open = self.is_open(id, &aside.id, aside.open);
        boxed(if open { "tv-aside is-open" } else { "tv-aside" })
            .child(
                Node::new(Kind::Button, "tv-aside__head")
                    .attr("aria-expanded", if open { "true" } else { "false" })
                    .child(icon("chevron-right"))
                    .child(text("", aside.title.clone()))
                    .sends(On::Press, TalkMsg::Fold(id, aside.id.clone(), !open)),
            )
            .child(
                boxed("tv-aside__fold").child(
                    boxed("tv-aside__in").attr_if(!open, "inert", "")
                        .maybe((!aside.about.is_empty()).then(|| text("tv-aside__about", aside.about.clone())))
                        .child(text("tv-aside__text", aside.text.clone())),
                ),
            )
    }

    fn paper(id: u64, paper: &Paper) -> Node<TalkMsg> {
        boxed("tv-made")
            .child(
                boxed("tv-made__what")
                    .child(boxed("tv-made__name").child(text("tv-made__kind", paper.kind.clone()).attr("data-kind", paper.kind.clone())).child(text("", paper.name.clone())))
                    .maybe((!paper.about.is_empty()).then(|| text("tv-made__about", paper.about.clone()))),
            )
            .child(boxed("tv-made__does").all(paper.acts.iter().map(|act| act.node(id, Weight::Plain))))
    }

    fn theirs(&self, speech: &Speech, is_last: bool) -> Node<TalkMsg> {
        let t = |key| self.locale.t(key);
        let id = speech.id;
        let writes = speech.is_writing();
        let from = (!speech.from.is_empty()).then(|| {
            boxed("tv-said__from").child(text("tv-said__label", t("talk.from"))).all(speech.from.iter().enumerate().map(|(at, source)| {
                Node::new(Kind::Button, "tv-from").child(text("tv-from__nth", (at + 1).to_string())).child(text("tv-from__label", source.label.clone())).sends(On::Press, TalkMsg::Open(source.id.clone()))
            }))
        });
        let again = || Button::new(t("talk.again")).icon("refresh").small();
        let trouble = match &speech.end {
            Some(End::Failed(why)) => {
                let does = boxed("tv-said__do").child(again().sends(TalkMsg::Again(id)));
                Some(parts::note(Tone::Bad, t("talk.failed").into(), why.clone(), Some(does)))
            }
            Some(End::Stopped) => Some(parts::note(Tone::Info, t("talk.stopped").into(), "".into(), None)),
            _ => None,
        };
        let has_words = !speech.text.is_empty();
        // Only the last answer can be written once more; the others were answered
        // already. In a led conversation the owner knows what can be done.
        let once_more = (!self.led && is_last && !matches!(speech.end, Some(End::Failed(_)))).then(|| again().bare().weight(Weight::Quiet).sends(TalkMsg::Again(id)));
        let does = (!writes && speech.asks.is_none() && (has_words || once_more.is_some() || !speech.chips.is_empty() || !speech.leads.is_empty() || !speech.acts.is_empty())).then(|| {
            let acts: Vec<Node<TalkMsg>> = once_more.into_iter().chain(speech.acts.iter().map(|act| act.node(id, Weight::Quiet))).collect();
            boxed("tv-said__about")
                .all(speech.chips.iter().map(|chip| boxed("tv-gist").attr("data-tone", chip.tone.name()).maybe(chip.glyph.map(icon)).child(text("", chip.says.clone()))))
                .all(speech.leads.iter().map(|act| act.node(id, Weight::Quiet)))
                // With nothing after it, the button that copies still stands where it
                // does in the answers that have more.
                .child(boxed(if acts.is_empty() { "tv-said__does is-alone" } else { "tv-said__does" }).maybe(has_words.then(|| self.copy_button(id))).all(acts))
        });
        let folds: HashMap<usize, bool> = self.folds.iter().filter(|((own, _), _)| *own == id).filter_map(|((_, name), open)| name.strip_prefix("thought ").and_then(|nth| nth.parse().ok()).map(|nth| (nth, *open))).collect();
        let body = Prose::new(&self.locale, TalkMsg::CopyCode).thoughts(folds, move |nth, open| TalkMsg::Fold(id, format!("thought {nth}").into(), open));
        boxed(if writes { "tv-said is-live" } else { "tv-said" })
            .key(id)
            .attr("role", "article")
            .attr_if(writes, "aria-busy", "true")
            .child(boxed("tv-agent").attr("aria-hidden", "true").child(icon("sparkles")))
            .child(
                boxed("tv-said__body")
                    .child(self.who(speech))
                    .maybe(self.way(speech))
                    .all(speech.asides.iter().map(|aside| self.aside(id, aside)))
                    .maybe((!speech.read.blocks.is_empty()).then(|| body.read(&speech.read, writes)))
                    .maybe(self.waits(speech))
                    .maybe((!speech.tags.is_empty()).then(|| boxed("tv-said__tags").all(speech.tags.iter().map(|says| boxed("tv-gist").child(text("", says.clone()))))))
                    .all(speech.before.iter().map(|remark| remark.node(id)))
                    .maybe(from)
                    .maybe((!speech.papers.is_empty()).then(|| boxed("tv-said__made").all(speech.papers.iter().map(|paper| Talk::paper(id, paper)))))
                    .maybe(trouble)
                    .all(speech.after.iter().map(|remark| remark.node(id)))
                    .maybe(does),
            )
    }

    fn list(&self) -> Node<TalkMsg> {
        let from = self.all.len().saturating_sub(self.shown);
        let last = self.all.len().wrapping_sub(1);
        let mut day = None;
        let mut nodes = Vec::new();
        for (at, speech) in self.all.iter().enumerate().skip(from) {
            let own = speech.at.map(|at| self.locale.day_of(at));
            // The day is named only when there is more than one.
            if !self.led && own.is_some() && own != day {
                if day.is_some() || at > 0 {
                    nodes.push(boxed("tv-daybreak").key(format!("day {}", own.unwrap_or(0)).as_str()).child(text("", self.locale.when(speech.at.unwrap_or(0), false))));
                }
                day = own;
            }
            nodes.push(speech.look.of((at == last, self.copied == Some(speech.id)), || if speech.mine { self.mine(speech) } else { self.theirs(speech, at == last) }.still()));
        }
        boxed("tv-talk__list").all(nodes)
    }

    fn empty(&self) -> Node<TalkMsg> {
        let offers = self.offers.iter().enumerate().map(|(nth, offer)| {
            Node::new(Kind::Button, "tv-start")
                .child(boxed("tv-start__about").child(icon(offer.glyph)).child(text("", offer.about.clone())))
                .child(text("tv-start__says", offer.says.clone()))
                .sends(On::Press, TalkMsg::Begin(nth))
        });
        boxed("tv-talk__none")
            .child(boxed("tv-talk__sign").attr("aria-hidden", "true").child(icon("sparkles")))
            .child(text("tv-talk__hello", self.hello.clone()))
            .child(text("tv-talk__what", self.about.clone()))
            .maybe((!self.offers.is_empty()).then(|| boxed("tv-talk__offers").all(offers)))
    }
}

impl Talk {
    /// What agents do and ask, for a screen where the conversation itself is had
    /// in another way: aloud. A place to write is there only when one of them
    /// waits for words.
    pub fn below(&self) -> Node<TalkMsg> {
        let foot = boxed("tv-talk__foot is-alone");
        if self.ask.is_none() && self.runs.is_quiet() { foot } else { self.foot(foot, self.ask.as_ref().is_some_and(|ask| ask.leave.is_none())) }
    }

    fn foot(&self, foot: Node<TalkMsg>, writes: bool) -> Node<TalkMsg> {
        let digits = self.ask.as_ref().filter(|_| self.compose.is_empty()).map_or(0, |ask| if ask.leave.is_some() { LEAVES.len() } else { ask.choices.len() });
        foot.on(On::Key, move |event| event.text.parse::<usize>().ok().filter(|nth| (1..=digits).contains(nth) && !event.command && !event.alt).map(|nth| TalkMsg::Choose(nth - 1)))
            .child(self.runs.view(TalkMsg::Runs))
            .maybe(self.ask.as_ref().map(|ask| asked(&self.locale, ask, TalkMsg::Choose, None)))
            .maybe(writes.then(|| self.compose.view(TalkMsg::Compose)))
    }
}

impl Control for Talk {
    type Msg = TalkMsg;

    fn view(&self) -> Node<TalkMsg> {
        let t = |key| self.locale.t(key);
        // The way back to the end is offered when something came there; where the
        // conversation is on its own, also when the end is only far away.
        let calls = self.missed || (self.away && !self.led);
        let scroll = boxed(if calls { "tv-talk__all is-called" } else { "tv-talk__all" })
            .key("all")
            // The end stays in sight while the answer grows.
            .attr_if(!self.all.is_empty(), "follows", "end")
            .attr("role", "log")
            .attr("tabindex", "0")
            .attr("aria-label", t("talk"))
            .on(On::Scroll, |event| Some(TalkMsg::Scrolled { y: event.y, left: event.dy }))
            .child(if self.all.is_empty() { self.empty() } else { boxed("tv-talk__frame").child(self.list()) });
        let end = Button::new(t(if self.missed { "talk.new" } else { "talk.end" })).icon("chevron-down").sends(TalkMsg::ToEnd);
        let foot = boxed("tv-talk__foot").child(boxed(if calls { "tv-talk__end is-on" } else { "tv-talk__end" }).attr_if(!calls, "inert", "").child(end));
        let node = boxed("tv-talk").child(scroll).child(self.foot(foot, true));
        match self.compose.wanted() {
            None => node,
            // Files may be dropped anywhere on the conversation.
            Some((wants, held)) => files::taking(node, wants, |held| TalkMsg::Compose(ComposeMsg::Files(FilesMsg::Held(held))), |files| TalkMsg::Compose(ComposeMsg::Files(FilesMsg::Take(files))))
                .maybe(held.then(|| boxed("tv-talk__let").child(icon("paperclip")).child(text("", t("talk.let"))))),
        }
    }

    fn update(&mut self, message: TalkMsg, cx: &mut Cx<TalkMsg>) {
        match message {
            TalkMsg::Compose(message) => self.compose_told(message, cx),
            TalkMsg::Doing(id, says) => {
                if let Some(speech) = self.at(id).filter(|speech| speech.is_writing()) {
                    if speech.steps.last() != Some(&says) {
                        speech.steps.push(says);
                    }
                }
            }
            TalkMsg::More(id, more) => {
                let away = self.away;
                match self.at(id).filter(|speech| speech.is_writing()) {
                    Some(speech) => {
                        speech.text.push_str(&more);
                        speech.read_as(true);
                        self.missed |= away;
                    }
                    // It was stopped; what is still on the way does not matter.
                    None => cx.draw = false,
                }
            }
            TalkMsg::Over(id, end) => {
                if self.at(id).is_some_and(|speech| speech.is_writing()) {
                    self.over(id, end);
                }
            }
            TalkMsg::From(id, from) => {
                if let Some(speech) = self.at(id) {
                    speech.from = from;
                }
            }
            TalkMsg::Facts(id, facts) => {
                if let Some(speech) = self.at(id) {
                    speech.chips = facts.into_iter().map(|says| Chip { glyph: None, tone: Tone::Plain, says }).collect();
                }
            }
            TalkMsg::Ask(ask) => self.set_ask(ask),
            TalkMsg::Choose(at) => {
                let says = self.ask.as_ref().and_then(|ask| if ask.leave.is_some() { LEAVES.get(at).map(|(id, _)| Str::from(*id)) } else { ask.choices.get(at).cloned() });
                if let Some(says) = says {
                    self.answer(&says, cx);
                }
            }
            TalkMsg::Copy(id) => {
                // What a model thinks on the way is not a part of what it says.
                let text = self.at(id).map(|speech| if speech.mine { speech.text.clone() } else { prose::spoken(speech.whole.as_ref().unwrap_or(&speech.text)) });
                if let Some(text) = text {
                    cx.effects.push(Effect::Copy(text));
                    self.copied = Some(id);
                    self.turn += 1;
                    cx.after(COPIED_MS, TalkMsg::Uncopied(self.turn));
                }
            }
            TalkMsg::CopyCode(code) => {
                cx.effects.push(Effect::Copy(code.to_string()));
                cx.say(crate::Say::good(self.locale.t("copied.it")));
            }
            TalkMsg::Uncopied(turn) => {
                if turn == self.turn {
                    self.copied = None;
                }
            }
            TalkMsg::Again(id) => {
                let at = self.locale.present();
                // An answer is written while another one is: that one comes first.
                if self.writing().is_some() {
                    return;
                }
                if let Some(speech) = self.all.last_mut().filter(|speech| speech.id == id && !speech.mine) {
                    let who = speech.who.clone();
                    *speech = Speech::new(id, false, who, at, "");
                    speech.end = None;
                    self.folds.retain(|(own, _), _| *own != id);
                    self.compose.answers = true;
                    cx.emit("again", vec![("answer".into(), Value::Number(id as f64))]);
                    self.to_end(cx);
                }
            }
            TalkMsg::Act(id, act) => cx.emit("act", vec![("said".into(), Value::Number(id as f64)), ("id".into(), Value::Text(act))]),
            TalkMsg::File(id, nth) => cx.emit("file-open", vec![("said".into(), Value::Number(id as f64)), ("nth".into(), Value::Number(nth as f64))]),
            TalkMsg::Fold(id, name, open) => {
                self.folds.insert((id, name), open);
                self.at(id);
            }
            TalkMsg::Open(id) => cx.emit("open", vec![("source".into(), Value::Text(id))]),
            TalkMsg::Runs(message) => {
                for (name, data) in self.runs.update(message, cx, TalkMsg::Runs) {
                    cx.emit(if name == "cancel" { "run-cancel" } else { "run-open" }, data);
                }
            }
            TalkMsg::Begin(nth) => {
                let Some(offer) = self.offers.get(nth).cloned() else { return };
                match offer.does {
                    Some(id) => cx.emit("begin", vec![("id".into(), Value::Text(id))]),
                    // The owner says what goes; here the words are only put in place.
                    None if self.led => {
                        let words = ComposeMsg::Type(offer.says.to_string());
                        self.compose.update(words, cx, TalkMsg::Compose);
                    }
                    None => self.say(&offer.says, Value::Many(Vec::new().into()), Vec::new(), cx),
                }
                cx.focus("write/text");
            }
            TalkMsg::Scrolled { y, left } => {
                let away = left > AWAY;
                let more = y < NEAR_TOP && self.shown < self.all.len();
                cx.draw = away != self.away || more;
                if more {
                    self.shown += PAGE;
                    self.read();
                }
                self.away = away;
                self.missed &= away;
            }
            TalkMsg::ToEnd => {
                self.to_end(cx);
                cx.focus("write/text");
            }
        }
    }
}

/// A conversation beside the work: its name, how the agent is, and a way out.
pub fn docked<M: Clone + 'static>(locale: &Locale, title: Str, face: Node<M>, state: Option<Node<M>>, close: M, inside: Node<M>) -> Node<M> {
    boxed("tv-dock")
        .attr("role", "complementary")
        .attr("aria-label", title.clone())
        .child(
            boxed("tv-dock__head")
                .child(face)
                .child(text("tv-dock__title", title))
                .maybe(state)
                .child(Button::new(locale.t("close")).icon("x").bare().small().weight(Weight::Quiet).sends(close)),
        )
        .child(inside)
}
