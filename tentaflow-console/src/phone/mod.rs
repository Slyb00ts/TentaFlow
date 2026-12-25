// =============================================================================
// File: tentaflow-console/src/phone/mod.rs
// Purpose: A conversation by voice as it goes: hears when a person speaks and
//          stops, plays the answer, and is silent when it is interrupted. What
//          is said to whom only the owner knows. It is told `say` (the speech
//          lies in `sent`), `stop` (nobody wants the rest of the answer), `ready`
//          (nobody speaks, it listens) and `end`.
// =============================================================================

mod ear;
mod mouth;

use std::rc::Rc;

use tentaflow_view::agents::Mood;
use tentaflow_view::call::{Call, CallMsg, Mic, Said, Spoken};
use tentaflow_view::data::Tone;
use tentaflow_view::face::{Portrait, Sound};
use tentaflow_view::run::Told;
use tentaflow_view::{Control, Cx, Given, Locale, Nested, Node, Say, Str, Task};

use self::ear::{Ear, Edge, LOUD};
use self::mouth::{level, Mouth, Speaks};
use crate::place::{Audio, Deaf, Place};

pub use self::mouth::Voice;

/// Somebody who speaks so long while an answer is heard wants it to stop.
const INTERRUPTS_MS: f64 = 250.0;
/// So much louder than the room he has to be, and than what of the loudspeaker
/// comes back through the microphone.
const LOUDER: f64 = 3.0;
const ECHO: f64 = 0.6;

#[derive(Clone, Debug)]
pub enum PhoneMsg {
    Call(CallMsg),
    /// A piece of what the microphone hears. They come all the time, and the time
    /// here goes by them.
    Hears(Vec<f32>),
    Deaf(Deaf),
}

/// What is there from the moment the microphone was asked for.
struct Open {
    audio: Rc<dyn Audio>,
    ear: Ear,
    _hears: Task,
}

pub struct Phone {
    place: Rc<dyn Place>,
    locale: Locale,
    call: Nested<Call>,
    open: Option<Open>,
    mouth: Mouth,
    /// The microphone gives sound already.
    is_on: bool,
    muted: bool,
    loud: bool,
    /// The server cannot be reached, so nobody listens.
    away: bool,
    /// How long somebody speaks over the answer.
    over_ms: f64,
    /// It was said already that a sound could not be read.
    said_broken: bool,
    /// What was said last, `audio/wav`, and its samples in a second.
    pub sent: Vec<u8>,
    pub rate: u32,
}

impl Phone {
    pub fn new(place: Rc<dyn Place>, locale: Locale, who: impl Into<Str>) -> Phone {
        let seed = place.random() as u64;
        Phone { call: Nested::new("call", Call::new(locale.clone(), who, seed)), place, locale, open: None, mouth: Mouth::default(), is_on: false, muted: false, loud: true, away: false, over_ms: 0.0, said_broken: false, sent: Vec::new(), rate: 0 }
    }

    /// Somebody is in the middle of it, though no key is pressed.
    pub fn is_on(&self) -> bool {
        self.is_on
    }

    /// Reads files with sound.
    pub fn audio(&self) -> Option<Rc<dyn Audio>> {
        self.open.as_ref().map(|open| open.audio.clone())
    }

    fn shows(&mut self, message: CallMsg, cx: &mut Cx<PhoneMsg>) {
        let draw = cx.draw;
        self.call.update(message, cx, PhoneMsg::Call);
        cx.draw |= draw;
    }

    // ---- what the owner does --------------------------------------------------------

    pub fn set(&mut self, all: Vec<Said>) {
        self.call.set(all);
    }

    pub fn put(&mut self, said: Said) {
        self.call.put(said);
    }

    pub fn becomes(&self, portrait: Option<Rc<Portrait>>) {
        self.call.becomes(portrait);
    }

    /// An answer nobody asked for here is made. `false` when it is no time for one.
    pub fn thinks(&mut self, cx: &mut Cx<PhoneMsg>) -> bool {
        let is_free = self.is_on && !self.away && self.call.mood() == Mood::Listens && self.open.as_ref().is_some_and(|open| !open.ear.speaks());
        if is_free {
            self.waits(cx);
        }
        is_free
    }

    /// A piece of the answer with this name.
    pub fn plays(&mut self, voice: Option<Voice>, cx: &mut Cx<PhoneMsg>) {
        let Some(open) = &self.open else { return };
        match voice {
            Some(voice) => self.mouth.takes(voice, &*open.audio),
            // Every other piece of it cannot be read either.
            None if !std::mem::replace(&mut self.said_broken, true) => cx.say(Say::bad(self.locale.t("phone.sound"))),
            None => {}
        }
    }

    /// All of the answer is there.
    pub fn finishes(&mut self) {
        if let Some(open) = &self.open {
            self.mouth.ends(&*open.audio);
        }
    }

    /// There will be no answer, or nobody wants it any more.
    pub fn hushes(&mut self, cx: &mut Cx<PhoneMsg>) {
        if let Some(open) = &self.open {
            open.audio.hush();
        }
        self.mouth.begins();
        self.over_ms = 0.0;
        self.shows(CallMsg::Sounds(Sound::default()), cx);
        self.shows(CallMsg::Quiet, cx);
        if self.is_on {
            self.shows(CallMsg::Now(Mood::Listens), cx);
        }
    }

    pub fn away(&mut self, away: bool, cx: &mut Cx<PhoneMsg>) {
        self.away = away;
        if away {
            self.hushes(cx);
            self.forgets(cx);
        }
    }

    // ---- what happens -----------------------------------------------------------------

    fn begins(&mut self, cx: &mut Cx<PhoneMsg>) {
        if self.open.is_some() {
            return;
        }
        let audio = self.place.audio();
        // Asked here and not later, while the press still counts.
        let opens = audio.microphone();
        let hears = cx.run(|tell| async move {
            match opens.await {
                Ok(mut pieces) => {
                    while let Ok(piece) = pieces.recv().await {
                        tell.say(PhoneMsg::Hears(piece));
                    }
                }
                Err(why) => tell.say(PhoneMsg::Deaf(why)),
            }
        });
        self.open = Some(Open { ear: Ear::new(audio.rate()), audio, _hears: hears });
    }

    /// The answer is made, and nothing of it is heard yet.
    fn waits(&mut self, cx: &mut Cx<PhoneMsg>) {
        self.mouth.begins();
        self.shows(CallMsg::Now(Mood::Thinks), cx);
    }

    /// What the microphone heard so far does not matter.
    fn forgets(&mut self, cx: &mut Cx<PhoneMsg>) {
        if let Some(open) = &mut self.open {
            open.ear.rests();
        }
        self.shows(CallMsg::Level(0.0), cx);
        self.shows(CallMsg::Hears(false), cx);
    }

    fn are(&mut self, cx: &mut Cx<PhoneMsg>) {
        let mic = match () {
            () if !self.is_on => Mic::Off,
            () if self.muted => Mic::Muted,
            () => Mic::On,
        };
        self.shows(CallMsg::Are { mic, loud: self.loud }, cx);
    }

    /// Somebody begins to speak, or is done.
    fn turns(&mut self, edge: Option<Edge>, cx: &mut Cx<PhoneMsg>) {
        let Some(edge) = edge else { return };
        self.shows(CallMsg::Hears(edge == Edge::Begins), cx);
        match edge {
            Edge::Begins => {}
            Edge::Nothing => cx.emit("ready", Vec::new()),
            Edge::Ends => {
                let Some(open) = &mut self.open else { return };
                (self.sent, self.rate) = (open.ear.gives(), open.ear.rate());
                self.waits(cx);
                cx.emit("say", Vec::new());
            }
        }
    }

    fn hears(&mut self, piece: &[f32], cx: &mut Cx<PhoneMsg>) {
        if !self.is_on {
            self.is_on = true;
            self.are(cx);
            self.shows(CallMsg::Now(Mood::Listens), cx);
        }
        self.speaks(cx);
        if self.away || self.muted {
            return;
        }
        let Some(open) = &mut self.open else { return };
        let (level, ms) = (level(piece), piece.len() as f64 * 1000.0 / open.audio.rate());
        open.ear.takes(piece);
        match self.call.mood() {
            Mood::Listens => {
                let edge = open.ear.hears(level, ms);
                self.shows(CallMsg::Level((level * 4.0).min(1.0)), cx);
                self.turns(edge, cx);
            }
            Mood::Speaks => {
                let answer = if self.loud { self.mouth.sounds(open.audio.now()).0 } else { 0.0 };
                self.over_ms = if level >= LOUD * LOUDER + answer * ECHO { self.over_ms + ms } else { (self.over_ms - ms * 0.5).max(0.0) };
                if self.over_ms >= INTERRUPTS_MS {
                    // What he said until now belongs to what he says.
                    let edge = open.ear.begins();
                    self.hushes(cx);
                    self.turns(Some(edge), cx);
                    cx.emit("stop", Vec::new());
                }
            }
            Mood::Idle | Mood::Thinks => {}
        }
    }

    /// The answer goes on, and the face and the words with it.
    fn speaks(&mut self, cx: &mut Cx<PhoneMsg>) {
        let Some(open) = self.open.as_ref().filter(|_| matches!(self.call.mood(), Mood::Thinks | Mood::Speaks)) else { return };
        let speaks = self.mouth.speaks(&*open.audio);
        let now = open.audio.now();
        match speaks {
            Speaks::Waits => {}
            Speaks::Now => {
                let (_, sound) = self.mouth.sounds(now);
                let own = self.mouth.now(now).map(|(nth, says, part)| Spoken { nth, says, part });
                self.shows(CallMsg::Now(Mood::Speaks), cx);
                self.shows(CallMsg::Sounds(if self.loud { sound } else { Sound::default() }), cx);
                if let Some(own) = own {
                    self.shows(CallMsg::Speaks(own), cx);
                }
            }
            Speaks::Stalls => {
                self.shows(CallMsg::Sounds(Sound::default()), cx);
                self.shows(CallMsg::Quiet, cx);
                self.shows(CallMsg::Now(Mood::Thinks), cx);
            }
            Speaks::Done => {
                self.hushes(cx);
                cx.emit("ready", Vec::new());
            }
        }
    }

    fn told(&mut self, told: Vec<Told>, cx: &mut Cx<PhoneMsg>) {
        for (name, data) in told {
            match name {
                "begin" => self.begins(cx),
                "mic" => {
                    self.muted = !data.is("on");
                    if let Some(open) = &self.open {
                        open.audio.hears(!self.muted);
                    }
                    if self.muted {
                        self.forgets(cx);
                    }
                    self.are(cx);
                }
                "loud" => {
                    self.loud = data.is("on");
                    if let Some(open) = &self.open {
                        open.audio.loud(self.loud);
                    }
                    if !self.loud {
                        cx.say(Say::new(Tone::Info, self.locale.t("phone.quiet")));
                    }
                    self.are(cx);
                }
                "hold" => {
                    let is_free = self.is_on && !self.away && !self.muted && self.call.mood() == Mood::Listens;
                    let edge = self.open.as_mut().filter(|_| is_free).and_then(|open| open.ear.holds(data.is("on")));
                    self.turns(edge, cx);
                }
                // What is said or made is cut; it goes on listening.
                "stop" => {
                    self.hushes(cx);
                    self.forgets(cx);
                    cx.emit("stop", Vec::new());
                }
                "end" => cx.emit("end", Vec::new()),
                _ => {}
            }
        }
    }
}

impl Control for Phone {
    type Msg = PhoneMsg;

    fn view(&self) -> Node<PhoneMsg> {
        self.call.view(PhoneMsg::Call)
    }

    fn update(&mut self, message: PhoneMsg, cx: &mut Cx<PhoneMsg>) {
        match message {
            PhoneMsg::Call(message) => {
                let told = self.call.update(message, cx, PhoneMsg::Call);
                self.told(told, cx);
            }
            PhoneMsg::Hears(piece) => {
                cx.draw = false;
                self.hears(&piece, cx);
            }
            PhoneMsg::Deaf(why) => {
                self.open = None;
                cx.say(Say::bad(self.locale.t(match why {
                    Deaf::Refused => "phone.refused",
                    Deaf::Missing => "phone.missing",
                    Deaf::Taken => "phone.taken",
                    Deaf::Unsafe => "phone.unsafe",
                    Deaf::Unknown => "phone.unknown",
                    Deaf::Unable => "phone.unable",
                    Deaf::Unloaded => "phone.unloaded",
                    Deaf::Broken => "phone.broken",
                })));
            }
        }
    }
}
