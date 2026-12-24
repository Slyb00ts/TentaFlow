// =============================================================================
// File: tentaflow-view/src/voice.rs
// Purpose: Speaking instead of typing: whether the program listens, how loud it
//          hears, and the way to pause, take a sentence back or end. The owner
//          has the microphone and the recognition; it says what it hears with
//          `Heard` and `Now`, and is told `pause`, `resume`, `stop`, `undo`,
//          `retry` and `close`.
// =============================================================================

use std::collections::VecDeque;

use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Place, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx};

/// Bars of the wave; one comes with every `Heard`.
pub const BARS: usize = 48;
/// How long a command that was understood stays lit.
const LIT_MS: u32 = 1_700;
/// Commands that are named when the owner names no others.
const COMMANDS: [(&str, &str); 5] = [("newline", "voice.newline"), ("paragraph", "voice.paragraph"), ("heading", "voice.heading"), ("list", "voice.list"), ("stop", "voice.end")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hears {
    /// The browser asks for the microphone.
    Starting,
    Listening,
    /// A sentence ended, its text is on the way.
    Recognizing,
    Paused,
    /// Nobody may listen, or there is nothing to listen with.
    Denied,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceMsg {
    /// Pause, or go on.
    Pause,
    Stop,
    Undo,
    Retry,
    Close,
    /// Loudness from 0 to 1, and how long it has been listening.
    Heard { level: f32, ms: f64 },
    Now(Hears),
    /// There is a sentence that can be taken back.
    CanUndo(bool),
    /// A command was understood.
    Command(Str),
    Unlit(u32),
}

#[derive(Clone)]
pub struct Dictation {
    locale: Locale,
    now: Hears,
    wave: VecDeque<f32>,
    ms: f64,
    can_undo: bool,
    commands: Vec<(Str, Str)>,
    lit: Option<Str>,
    turn: u32,
    /// Under one field: only what is needed.
    small: bool,
}

impl Dictation {
    pub fn new(locale: Locale) -> Dictation {
        let commands = COMMANDS.iter().map(|(id, key)| (Str::from(*id), Str::from(locale.t(key)))).collect();
        Dictation { locale, now: Hears::Starting, wave: VecDeque::from(vec![0.0; BARS]), ms: 0.0, can_undo: false, commands, lit: None, turn: 0, small: false }
    }

    pub fn small(mut self) -> Dictation {
        self.small = true;
        self.commands = Vec::new();
        self
    }

    /// What can be said besides the text: a name for the owner and the words.
    pub fn commands(mut self, commands: &[(&str, &str)]) -> Dictation {
        self.commands = commands.iter().map(|(id, says)| (Str::from(*id), Str::from(*says))).collect();
        self
    }

    pub fn now(&self) -> Hears {
        self.now
    }

    fn clock(&self) -> String {
        let seconds = (self.ms / 1000.0) as u64;
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }

    fn wave(&self) -> Node<VoiceMsg> {
        boxed("tv-wave").attr("aria-hidden", "true").all(self.wave.iter().map(|level| boxed("tv-wave__bar").place(Place::Var("--h", format!("{level:.2}")))))
    }

    fn denied(&self) -> Node<VoiceMsg> {
        let t = |key| self.locale.t(key);
        boxed("tv-voice is-denied")
            .attr("role", "alert")
            .child(boxed("tv-voice__mic is-off").attr("aria-hidden", "true").child(icon("mic-off")))
            .child(boxed("tv-words").child(text("tv-notice__title", t("voice.denied"))).child(text("tv-notice__says", t("voice.denied.says"))))
            .child(
                boxed("tv-voice__does")
                    .child(Button::new(t("voice.close")).small().weight(Weight::Quiet).sends(VoiceMsg::Close))
                    .child(Button::new(t("files.again")).icon("refresh").small().weight(Weight::Main).sends(VoiceMsg::Retry)),
            )
    }
}

impl Control for Dictation {
    type Msg = VoiceMsg;

    fn view(&self) -> Node<VoiceMsg> {
        if self.now == Hears::Denied {
            return self.denied();
        }
        let t = |key| self.locale.t(key);
        let paused = self.now == Hears::Paused;
        let hears = matches!(self.now, Hears::Listening | Hears::Recognizing);
        let (says, tone): (Str, _) = match (&self.lit, self.now) {
            (Some(name), _) => {
                let words = self.commands.iter().find(|(id, _)| id == name).map_or("", |(_, says)| says);
                (self.locale.with("voice.command", &[words]).into(), "accent")
            }
            (_, Hears::Starting) => (t("voice.starting").into(), "plain"),
            (_, Hears::Recognizing) => (t("voice.recognizing").into(), "accent"),
            (_, Hears::Paused) => (t("voice.paused").into(), "warn"),
            _ => (t("voice.listening").into(), "good"),
        };
        let level = if hears { self.wave.back().copied().unwrap_or(0.0) } else { 0.0 };
        let go_on = t(if paused { "voice.resume" } else { "voice.pause" });
        let mic = Node::new(Kind::Button, if hears { "tv-voice__mic is-on" } else { "tv-voice__mic" })
            .attr("aria-label", go_on)
            .attr("title", go_on)
            .place(Place::Var("--level", format!("{level:.2}")))
            .child(if self.now == Hears::Starting { parts::spinner() } else { icon("mic") })
            .sends(On::Press, VoiceMsg::Pause);
        let state = boxed("tv-voice__state")
            .child(boxed("tv-state").attr("data-tone", tone).attr("role", "status").child(boxed("tv-dot")).child(text("", says)))
            .child(text("tv-voice__time", self.clock()));
        let button = |button: Button| if self.small { button.bare().small() } else { button.small() };
        let does = boxed("tv-voice__does")
            // Where there is little room it comes when there is something to undo.
            .maybe((!self.small || self.can_undo).then(|| button(Button::new(t("voice.undo")).icon("undo").weight(Weight::Quiet)).off(!self.can_undo).sends(VoiceMsg::Undo)))
            .child(button(Button::new(go_on).icon(if paused { "play" } else { "pause" }).weight(if self.small { Weight::Quiet } else { Weight::Plain })).sends(VoiceMsg::Pause))
            .child(button(Button::new(t("voice.stop")).icon("stop").weight(if self.small { Weight::Plain } else { Weight::Main })).sends(VoiceMsg::Stop));
        let hints = (!self.commands.is_empty()).then(|| {
            boxed("tv-voice__hints")
                .child(text("tv-voice__say", t("voice.say")))
                .all(self.commands.iter().map(|(id, says)| text(if self.lit.as_ref() == Some(id) { "tv-voice__word is-on" } else { "tv-voice__word" }, says.clone())))
                .child(boxed("tv-voice__private").attr("title", t("voice.private.says")).child(icon("lock")).child(text("", t("voice.private"))))
        });
        let class = format!("tv-voice{}{}", if self.small { " is-small" } else { "" }, if paused { " is-paused" } else { "" });
        boxed(class)
            .attr("role", "region")
            .attr("aria-label", t("voice"))
            // A press here leaves the cursor where the text goes.
            .attr("keeps", "cursor")
            .on(On::Key, |event| (event.text == "Escape").then_some(VoiceMsg::Stop))
            .child(boxed("tv-voice__line").child(mic).child(state).child(self.wave()).child(does))
            .maybe(hints)
    }

    fn update(&mut self, message: VoiceMsg, cx: &mut Cx<VoiceMsg>) {
        match message {
            VoiceMsg::Pause => {
                let paused = self.now == Hears::Paused;
                if self.now == Hears::Starting {
                    return;
                }
                self.now = if paused { Hears::Listening } else { Hears::Paused };
                cx.emit(if paused { "resume" } else { "pause" }, Vec::new());
            }
            VoiceMsg::Stop => cx.emit("stop", Vec::new()),
            VoiceMsg::Undo => cx.emit("undo", Vec::new()),
            VoiceMsg::Retry => {
                self.now = Hears::Starting;
                cx.emit("retry", Vec::new());
            }
            VoiceMsg::Close => cx.emit("close", Vec::new()),
            VoiceMsg::Heard { level, ms } => {
                if matches!(self.now, Hears::Paused | Hears::Denied) {
                    cx.draw = false;
                    return;
                }
                self.ms = ms;
                self.wave.pop_front();
                self.wave.push_back(level.clamp(0.0, 1.0));
            }
            // A pause was the wish of the person; news from the microphone does
            // not end it.
            VoiceMsg::Now(now) => {
                if self.now != Hears::Paused || now == Hears::Denied {
                    self.now = now;
                }
            }
            VoiceMsg::CanUndo(can) => self.can_undo = can,
            VoiceMsg::Command(name) => {
                self.lit = Some(name);
                self.turn += 1;
                cx.after(LIT_MS, VoiceMsg::Unlit(self.turn));
            }
            VoiceMsg::Unlit(turn) => {
                if turn == self.turn {
                    self.lit = None;
                }
            }
        }
    }
}
