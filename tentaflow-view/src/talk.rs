// =============================================================================
// File: tentaflow-view/src/talk.rs
// Purpose: A conversation: what was said, the answer while it is written, a
//          question of an agent, and the place to write. The owner gets `say`
//          with the number of the answer it is to write, and writes it with
//          `Doing`, `More` and `Over`; besides that `stop`, `again`, `answer`,
//          `open`, and everything `Compose` tells.
// =============================================================================

use std::collections::HashSet;
use std::rc::Rc;

use crate::agents::{asked, Ask, LEAVES};
use crate::compose::{Compose, ComposeMsg};
use crate::data::{Taken, Tone, Value};
use crate::files::{self, FilesMsg};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Str};
use crate::parts::{self, Button, Weight};
use crate::prose::{self, Block, Prose};
use crate::run::{Control, Cx, Effect, Nested};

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

#[derive(Clone, Debug)]
pub struct Speech {
    pub id: u64,
    pub mine: bool,
    pub who: Str,
    pub at: Option<i64>,
    text: String,
    blocks: Vec<Block>,
    files: Vec<Rc<Taken>>,
    /// What the agent did on the way, the last one being done now.
    steps: Vec<Str>,
    end: Option<End>,
    from: Vec<Source>,
    /// Short things about the answer: the model, the time.
    facts: Vec<Str>,
}

impl Speech {
    fn new(id: u64, mine: bool, who: Str, at: Option<i64>, text: &str) -> Speech {
        let blocks = if mine { Vec::new() } else { prose::read(text, false) };
        Speech { id, mine, who, at, text: text.to_owned(), blocks, files: Vec::new(), steps: Vec::new(), end: Some(End::Done), from: Vec::new(), facts: Vec::new() }
    }

    pub fn from(mut self, id: &str, label: &str) -> Speech {
        self.from.push(Source { id: id.into(), label: label.into() });
        self
    }

    pub fn fact(mut self, says: &str) -> Speech {
        self.facts.push(says.into());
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

    fn writes(&self) -> bool {
        self.end.is_none()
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
    Steps(u64),
    Open(Str),
    /// A message that was offered to begin with.
    Begin(Str),
    Scrolled { y: f64, left: f64 },
    ToEnd,
}

/// What to begin with when nothing was said yet.
#[derive(Clone, Debug)]
pub struct Offer {
    pub glyph: &'static str,
    pub about: Str,
    pub says: Str,
}

pub struct Talk {
    locale: Locale,
    me: Str,
    agent: Str,
    all: Vec<Speech>,
    next: u64,
    shown: usize,
    pub compose: Nested<Compose>,
    ask: Option<Ask>,
    offers: Vec<Offer>,
    away: bool,
    /// Something was said while the end was out of sight.
    missed: bool,
    copied: Option<u64>,
    turn: u32,
    steps: HashSet<u64>,
}

impl Talk {
    pub fn new(me: &str, agent: &str, locale: Locale) -> Talk {
        let compose = Nested::new("write", Compose::new(locale.clone()));
        Talk { locale, me: me.into(), agent: agent.into(), all: Vec::new(), next: 0, shown: PAGE, compose, ask: None, offers: Vec::new(), away: false, missed: false, copied: None, turn: 0, steps: HashSet::new() }
    }

    pub fn compose(mut self, change: impl FnOnce(Compose) -> Compose) -> Talk {
        let own = self.compose.control;
        self.compose = Nested::new("write", change(own));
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

    /// The number of the answer that is being written.
    pub fn writing(&self) -> Option<u64> {
        self.all.last().filter(|speech| speech.writes()).map(|speech| speech.id)
    }

    fn begin_answer(&mut self, at: Option<i64>) {
        let mut answer = Speech::new(self.next, false, self.agent.clone(), at, "");
        answer.end = None;
        self.all.push(answer);
        self.compose.control.answers = true;
    }

    fn set_ask(&mut self, ask: Option<Ask>) {
        // Leave to do something is given with a button, not in words.
        let in_words = ask.as_ref().is_some_and(|ask| ask.leave.is_none());
        self.compose.control.asked = in_words;
        self.compose.control.answers = self.writing().is_some() && !in_words;
        self.ask = ask;
    }

    fn at(&mut self, id: u64) -> Option<&mut Speech> {
        self.all.iter_mut().rev().find(|speech| speech.id == id)
    }

    fn compose_told(&mut self, message: ComposeMsg, cx: &mut Cx<TalkMsg>) {
        for (name, data) in self.compose.update(message, cx, TalkMsg::Compose) {
            let word = |field: &str| data.iter().find(|(own, _)| &**own == field).map(|(_, value)| value.clone());
            match name {
                "say" => {
                    let text = word("text").and_then(|text| text.text().map(str::to_owned)).unwrap_or_default();
                    if self.ask.is_some() {
                        self.answer(&text, cx);
                    } else {
                        let sent = std::mem::take(&mut self.compose.control.sent);
                        self.say(&text, word("files").unwrap_or(Value::Missing), sent, cx);
                    }
                }
                "stop" => {
                    if let Some(id) = self.writing() {
                        cx.emit("stop", vec![("answer".into(), Value::Number(id as f64))]);
                        self.over(id, End::Stopped);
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
            speech.blocks = prose::read(&speech.text, end != End::Done);
            speech.end = Some(end);
        }
        self.compose.control.answers = self.writing().is_some();
    }

    fn to_end(&mut self, cx: &mut Cx<TalkMsg>) {
        (self.away, self.missed) = (false, false);
        cx.effects.push(Effect::Scroll { key: "all".into(), x: None, y: Some(f64::INFINITY) });
    }

    // ---- view -----------------------------------------------------------------

    /// `Anna Kowalska · 14:32`
    fn who(&self, speech: &Speech) -> Node<TalkMsg> {
        let clock = speech.at.map(|at| self.locale.day_and_clock(at).1);
        boxed("tv-said__who").child(text("tv-said__name", speech.who.clone())).maybe(clock.map(|clock| text("tv-said__time", clock)))
    }

    fn mine(&self, speech: &Speech) -> Node<TalkMsg> {
        let files = (!speech.files.is_empty()).then(|| {
            boxed("tv-said__files").all(speech.files.iter().map(|file| {
                if file.picture.is_some() {
                    return boxed("tv-said__picture").attr("title", file.name.clone()).child(Node::new(Kind::Picture, "").attr("src", file.picture.clone().unwrap_or_default()).attr("alt", file.name.clone()));
                }
                boxed("tv-piece__in").child(files::face(file, Tone::Accent)).child(boxed("tv-words").child(text("tv-piece__name", file.name.clone())).child(text("tv-piece__says", self.locale.bytes(file.size))))
            }))
        });
        boxed("tv-said is-mine")
            .key(speech.id)
            .attr("role", "article")
            .child(
                boxed("tv-said__body")
                    .child(self.who(speech))
                    .maybe(files)
                    .maybe((!speech.text.is_empty()).then(|| boxed("tv-said__own").child(self.copy_button(speech.id)).child(boxed("tv-said__bubble").child(text("", speech.text.as_str()))))),
            )
            .child(parts::face(&speech.who))
    }

    fn copy_button(&self, id: u64) -> Node<TalkMsg> {
        let done = self.copied == Some(id);
        Button::new(self.locale.t(if done { "copied.it" } else { "copy" })).icon(if done { "check" } else { "copy" }).bare().small().weight(Weight::Quiet).sends(TalkMsg::Copy(id))
    }

    /// The way the answer was made: now, or folded into one line when it is over.
    fn way(&self, speech: &Speech) -> Option<Node<TalkMsg>> {
        if speech.writes() {
            let says = speech.steps.last().cloned().or_else(|| speech.text.is_empty().then(|| self.locale.t("talk.thinks").into()))?;
            return Some(boxed("tv-way is-live").attr("role", "status").child(boxed("tv-way__dot").attr("aria-hidden", "true")).child(text("tv-way__says", says)));
        }
        if speech.steps.is_empty() {
            return None;
        }
        let open = self.steps.contains(&speech.id);
        Some(
            boxed(if open { "tv-way is-open" } else { "tv-way" })
                .child(
                    Node::new(Kind::Button, "tv-way__head")
                        .attr("aria-expanded", if open { "true" } else { "false" })
                        .child(icon("check"))
                        .child(text("", self.locale.count("talk.steps", speech.steps.len())))
                        .child(icon("chevron-right"))
                        .sends(On::Press, TalkMsg::Steps(speech.id)),
                )
                .child(boxed("tv-way__fold").child(boxed("tv-way__in").all(speech.steps.iter().map(|says| boxed("tv-way__one").child(text("", says.clone())))))),
        )
    }

    fn theirs(&self, speech: &Speech, is_last: bool) -> Node<TalkMsg> {
        let t = |key| self.locale.t(key);
        let id = speech.id;
        let writes = speech.writes();
        let from = (!speech.from.is_empty()).then(|| {
            boxed("tv-said__from").child(text("tv-said__label", t("talk.from"))).all(speech.from.iter().enumerate().map(|(at, source)| {
                Node::new(Kind::Button, "tv-from").child(text("tv-from__nth", (at + 1).to_string())).child(text("tv-from__label", source.label.clone())).sends(On::Press, TalkMsg::Open(source.id.clone()))
            }))
        });
        let again = |weight| Button::new(t("talk.again")).icon("refresh").small().weight(weight);
        let trouble = match &speech.end {
            Some(End::Failed(why)) => Some(parts::note(Tone::Bad, t("talk.failed").into(), why.clone(), Some(again(Weight::Plain).sends(TalkMsg::Again(id))))),
            Some(End::Stopped) => Some(boxed("tv-said__note").child(icon("stop")).child(text("", t("talk.stopped")))),
            _ => None,
        };
        let failed = matches!(speech.end, Some(End::Failed(_)));
        let has_does = !speech.text.is_empty() || is_last || !speech.facts.is_empty();
        let does = (!writes && !failed && has_does).then(|| {
            boxed("tv-said__does")
                .maybe((!speech.text.is_empty()).then(|| self.copy_button(id)))
                // Only the last answer can be written once more; the others were
                // answered already.
                .maybe(is_last.then(|| again(Weight::Quiet).bare().sends(TalkMsg::Again(id))))
                .maybe((!speech.facts.is_empty()).then(|| text("tv-said__facts", speech.facts.iter().map(|says| &**says).collect::<Vec<_>>().join(" · "))))
        });
        let body = Prose::new(&self.locale, TalkMsg::CopyCode);
        boxed(if writes { "tv-said is-live" } else { "tv-said" })
            .key(id)
            .attr("role", "article")
            .attr_if(writes, "aria-busy", "true")
            .child(boxed("tv-agent").attr("aria-hidden", "true").child(icon("sparkles")))
            .child(
                boxed("tv-said__body")
                    .child(self.who(speech))
                    .maybe(self.way(speech))
                    .maybe((!speech.blocks.is_empty()).then(|| body.node(&speech.blocks, writes)))
                    .maybe(trouble)
                    .maybe(from)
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
            if own.is_some() && own != day {
                if day.is_some() || at > 0 {
                    nodes.push(boxed("tv-daybreak").key(format!("day {}", own.unwrap_or(0)).as_str()).child(text("", self.locale.when(speech.at.unwrap_or(0), false))));
                }
                day = own;
            }
            nodes.push(if speech.mine { self.mine(speech) } else { self.theirs(speech, at == last) });
        }
        boxed("tv-talk__list").all(nodes)
    }

    fn empty(&self) -> Node<TalkMsg> {
        let offers = self.offers.iter().map(|offer| {
            Node::new(Kind::Button, "tv-offer is-start")
                .child(boxed("tv-offer__title").child(icon(offer.glyph)).child(text("", offer.about.clone())))
                .child(text("tv-offer__about", offer.says.clone()))
                .sends(On::Press, TalkMsg::Begin(offer.says.clone()))
        });
        boxed("tv-talk__none")
            .child(boxed("tv-agent is-big").attr("aria-hidden", "true").child(icon("sparkles")))
            .child(text("tv-talk__hello", self.agent.clone()))
            .child(text("tv-talk__what", self.locale.t("talk.none")))
            .maybe((!self.offers.is_empty()).then(|| boxed("tv-talk__offers").all(offers)))
    }
}

impl Control for Talk {
    type Msg = TalkMsg;

    fn view(&self) -> Node<TalkMsg> {
        let t = |key| self.locale.t(key);
        let compose = &self.compose.control;
        let digits = self.ask.as_ref().filter(|_| compose.is_empty()).map_or(0, |ask| if ask.leave.is_some() { LEAVES.len() } else { ask.choices.len() });
        let scroll = boxed("tv-talk__all")
            .key("all")
            // The end stays in sight while the answer grows.
            .attr_if(!self.all.is_empty(), "follows", "end")
            .attr("role", "log")
            .attr("tabindex", "0")
            .attr("aria-label", t("talk"))
            .on(On::Scroll, |event| Some(TalkMsg::Scrolled { y: event.y, left: event.dy }))
            .child(if self.all.is_empty() { self.empty() } else { boxed("tv-talk__frame").child(self.list()) });
        let end = Button::new(t(if self.missed { "talk.new" } else { "talk.end" })).icon("arrow-down").small().sends(TalkMsg::ToEnd);
        let foot = boxed("tv-talk__foot")
            .on(On::Key, move |event| event.text.parse::<usize>().ok().filter(|nth| (1..=digits).contains(nth) && !event.command && !event.alt).map(|nth| TalkMsg::Choose(nth - 1)))
            .child(boxed(if self.away { "tv-talk__end is-on" } else { "tv-talk__end" }).attr_if(!self.away, "inert", "").child(end))
            .maybe(self.ask.as_ref().map(|ask| asked(&self.locale, ask, TalkMsg::Choose, None)))
            .child(self.compose.view(TalkMsg::Compose));
        let node = boxed("tv-talk").child(scroll).child(foot);
        match compose.wanted() {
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
                if let Some(speech) = self.at(id).filter(|speech| speech.writes()) {
                    if speech.steps.last() != Some(&says) {
                        speech.steps.push(says);
                    }
                }
            }
            TalkMsg::More(id, more) => {
                let away = self.away;
                match self.at(id).filter(|speech| speech.writes()) {
                    Some(speech) => {
                        speech.text.push_str(&more);
                        speech.blocks = prose::read(&speech.text, true);
                        self.missed |= away;
                    }
                    // It was stopped; what is still on the way does not matter.
                    None => cx.draw = false,
                }
            }
            TalkMsg::Over(id, end) => {
                if self.at(id).is_some_and(|speech| speech.writes()) {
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
                    speech.facts = facts;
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
                if let Some(text) = self.at(id).map(|speech| speech.text.clone()) {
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
                    self.steps.remove(&id);
                    self.compose.control.answers = true;
                    cx.emit("again", vec![("answer".into(), Value::Number(id as f64))]);
                    self.to_end(cx);
                }
            }
            TalkMsg::Steps(id) => {
                if !self.steps.remove(&id) {
                    self.steps.insert(id);
                }
            }
            TalkMsg::Open(id) => cx.emit("open", vec![("source".into(), Value::Text(id))]),
            TalkMsg::Begin(says) => {
                self.say(&says, Value::Many(Vec::new().into()), Vec::new(), cx);
                cx.focus("write/text");
            }
            TalkMsg::Scrolled { y, left } => {
                let away = left > AWAY;
                let more = y < NEAR_TOP && self.shown < self.all.len();
                cx.draw = away != self.away || more;
                if more {
                    self.shown += PAGE;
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
