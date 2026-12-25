// =============================================================================
// File: tentaflow-view-web/src/calls.rs
// Purpose: A conversation by voice in the catalogue. Nobody listens here and
//          nothing is heard: both sides are played, and the lips go with the
//          letters.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::agents::Mood;
use tentaflow_view::call::{Call, CallMsg, Mic, Said, Spoken};
use tentaflow_view::face::{round, Face, Portrait, Sound, LEAVES_MS};
use tentaflow_view::node::{boxed, text, Place};
use tentaflow_view::run::Given;
use tentaflow_view::parts::{self, Button};
use tentaflow_view::{Cx, Locale, Nested, Node, Str};

pub(crate) const TICK_MS: u32 = 33;

const TALKS: [(&str, &str); 4] = [
    ("Ile badań tomografii zrobiliśmy w grudniu?", "W grudniu zrobiono **1284 badania**, o sześć procent więcej niż w listopadzie. Najwięcej było w środy. Pracownia trzecia stała przez dwa dni z powodu przeglądu."),
    ("Kto dziś czeka najdłużej na opis?", "Najdłużej czekają dwa badania z oddziału ratunkowego, już trzy godziny. Mogę przypomnieć o nich lekarzowi dyżurnemu."),
    ("Tak, przypomnij. I uśmiechnij się.", "Dziękuję! Wysłałam przypomnienie. Dam znać, gdy opisy będą gotowe."),
    ("Zatańcz, skoro już kończymy.", "Ha ha! Tylko chwilkę, bo pacjenci czekają."),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Off,
    Waits,
    Asks,
    Recognizes,
    Thinks,
    Answers,
}

#[derive(Clone, Debug)]
pub enum CallsMsg {
    Call(CallMsg),
    Tick(u32),
    Portrait(bool),
    Refuse,
    Leave,
    Back,
}

pub struct Calls {
    call: Nested<Call>,
    portrait: Option<Rc<Portrait>>,
    is_portrait: bool,
    moods: Vec<(Mood, &'static str, Rc<Face>)>,
    door: Rc<Face>,
    gone: bool,
    step: Step,
    /// How long the step lasts already.
    ms: f64,
    nth: usize,
    /// Sentences of the answer: the text, and how long they last.
    pieces: Vec<(&'static str, u32)>,
    turn: u32,
    began: bool,
    loud: bool,
    clock: Box<dyn Fn() -> i64>,
}

/// How a letter sounds.
pub(crate) fn sound(letter: char) -> Sound {
    let own = |level, round, wide, hiss| Sound { level, round, wide, hiss };
    match letter.to_lowercase().next().unwrap_or(' ') {
        'a' | 'ą' => own(0.95, 0.0, 0.0, 0.0),
        'o' | 'ó' | 'u' => own(0.8, 0.95, 0.0, 0.0),
        'e' | 'ę' => own(0.8, 0.0, 0.5, 0.0),
        'i' | 'y' | 'j' => own(0.62, 0.0, 0.95, 0.0),
        's' | 'z' | 'ś' | 'ż' | 'ź' | 'c' | 'ć' | 'f' | 'h' => own(0.42, 0.0, 0.2, 0.9),
        'm' | 'b' | 'p' => own(0.12, 0.0, 0.0, 0.0),
        own_letter if own_letter.is_alphanumeric() => own(0.45, 0.0, 0.2, 0.2),
        _ => own(0.03, 0.0, 0.0, 0.0),
    }
}

fn sentences(says: &'static str) -> Vec<(&'static str, u32)> {
    says.split_inclusive(". ").flat_map(|own| own.split_inclusive("! ")).map(|own| (own.trim_end(), own.chars().count() as u32 * 62)).collect()
}

impl Calls {
    pub fn new(locale: Locale, now: impl Fn() -> i64 + 'static) -> Calls {
        let face = |mood, says, seed| {
            let own = Face::new(seed);
            own.feels(mood);
            (mood, says, own)
        };
        Calls {
            call: Nested::new("call", Call::new(locale, "Asystent", 7)),
            portrait: None,
            is_portrait: false,
            moods: vec![face(Mood::Idle, "Spokojna", 11), face(Mood::Listens, "Słucha", 23), face(Mood::Thinks, "Myśli", 37), face(Mood::Speaks, "Mówi", 41)],
            door: Face::new(53),
            gone: false,
            step: Step::Off,
            ms: 0.0,
            nth: 0,
            pieces: Vec::new(),
            turn: 0,
            began: false,
            loud: true,
            clock: Box::new(now),
        }
    }

    pub fn begin(&mut self, cx: &mut Cx<CallsMsg>) {
        self.turn += 1;
        cx.after(TICK_MS, CallsMsg::Tick(self.turn));
        cx.draw = false;
        self.began = true;
    }

    fn tell(&mut self, message: CallMsg, cx: &mut Cx<CallsMsg>) {
        let draw = cx.draw;
        self.call.update(message, cx, CallsMsg::Call);
        cx.draw |= draw;
    }

    fn put(&mut self, mine: bool, says: &str, waits: bool, cx: &mut Cx<CallsMsg>) {
        let id: Str = format!("{}-{}", self.nth, if mine { "me" } else { "it" }).into();
        self.call.put(Said { id, mine, says: says.into(), at: Some((self.clock)()), waits, about: None });
        cx.draw = true;
    }

    fn goes(&mut self, step: Step, cx: &mut Cx<CallsMsg>) {
        (self.step, self.ms) = (step, 0.0);
        let (asks, answers) = TALKS[self.nth % TALKS.len()];
        match step {
            Step::Off => {
                self.nth = 0;
                self.call.set(Vec::new());
                self.tell(CallMsg::Now(Mood::Idle), cx);
                self.tell(CallMsg::Are { mic: Mic::Off, loud: true }, cx);
            }
            Step::Waits => self.tell(CallMsg::Now(Mood::Listens), cx),
            Step::Asks => self.tell(CallMsg::Hears(true), cx),
            Step::Recognizes => {
                self.tell(CallMsg::Hears(false), cx);
                self.put(true, "", true, cx);
            }
            Step::Thinks => {
                self.put(true, asks, false, cx);
                self.tell(CallMsg::Now(Mood::Thinks), cx);
                self.put(false, "", true, cx);
            }
            Step::Answers => {
                self.put(false, answers, false, cx);
                self.tell(CallMsg::Now(Mood::Speaks), cx);
                self.pieces = sentences(answers);
            }
        }
    }

    fn tick(&mut self, cx: &mut Cx<CallsMsg>) {
        cx.draw = false;
        self.ms += f64::from(TICK_MS);
        let letter = |says: &str, part: f64| says.chars().nth((says.chars().count() as f64 * part) as usize).unwrap_or(' ');
        let (asks, _) = TALKS[self.nth % TALKS.len()];
        let ms = self.ms;
        match self.step {
            Step::Off => {}
            Step::Waits if ms > 1300.0 && self.call.mic() == Mic::On => self.goes(Step::Asks, cx),
            Step::Waits => self.tell(CallMsg::Level(0.02), cx),
            Step::Asks => {
                let part = ms / (asks.chars().count() as f64 * 58.0);
                self.tell(CallMsg::Level(sound(letter(asks, part)).level * 0.9), cx);
                if part >= 1.0 {
                    self.goes(Step::Recognizes, cx);
                }
            }
            Step::Recognizes if ms > 650.0 => self.goes(Step::Thinks, cx),
            Step::Thinks if ms > 2100.0 => self.goes(Step::Answers, cx),
            Step::Recognizes | Step::Thinks => {}
            Step::Answers => {
                let mut left = ms;
                let now = self.pieces.iter().enumerate().find_map(|(nth, (says, lasts))| {
                    let (lasts, had) = (f64::from(*lasts), left);
                    left -= lasts + 180.0;
                    (left < 0.0).then_some((nth as u32, *says, had / lasts))
                });
                match now {
                    Some((nth, says, part)) => {
                        self.tell(CallMsg::Sounds(if part < 1.0 { sound(letter(says, part)) } else { Sound::default() }), cx);
                        self.tell(CallMsg::Speaks(Spoken { nth, says: says.into(), part }), cx);
                    }
                    None => {
                        self.tell(CallMsg::Quiet, cx);
                        self.nth += 1;
                        self.goes(Step::Waits, cx);
                    }
                }
            }
        }
        // The small one speaks all the time.
        let says = TALKS[0].1;
        let at = (js_sys::Date::now() / 62.0) % says.chars().count() as f64;
        self.moods[3].2.sounds(sound(letter(says, at / says.chars().count() as f64)));
    }

    pub fn view(&self) -> Node<CallsMsg> {
        let faces = parts::switcher("Twarz".into(), [(None, "Jarvis".into(), !self.is_portrait, CallsMsg::Portrait(false)), (None, "Doris".into(), self.is_portrait, CallsMsg::Portrait(true))]);
        let moods = self.moods.iter().map(|(mood, says, face)| boxed("").child(round(face, *mood)).child(text("", *says)));
        let door = boxed("").child(round(&self.door, Mood::Idle)).child(
            parts::line([Button::new("Złe hasło").small().off(self.gone).sends(CallsMsg::Refuse), Button::new("Zaloguj").small().off(self.gone).sends(CallsMsg::Leave)]),
        );
        parts::stack([
            parts::line([faces]),
            boxed("tv-visages__call").place(Place::H(620.0)).child(self.call.view(CallsMsg::Call)),
            parts::named_card("user", "Twarz osobno".into(), None).child(boxed("tv-visages").all(moods).child(door)),
        ])
    }

    pub fn update(&mut self, message: CallsMsg, cx: &mut Cx<CallsMsg>) {
        match message {
            CallsMsg::Call(message) => {
                for (name, data) in self.call.update(message, cx, CallsMsg::Call) {
                    match name {
                        "begin" => {
                            self.tell(CallMsg::Are { mic: Mic::On, loud: true }, cx);
                            self.goes(Step::Waits, cx);
                        }
                        "mic" => {
                            let mic = if data.is("on") { Mic::On } else { Mic::Muted };
                            self.tell(CallMsg::Are { mic, loud: self.loud }, cx);
                        }
                        "loud" => {
                            self.loud = data.is("on");
                            self.tell(CallMsg::Are { mic: self.call.mic(), loud: self.loud }, cx);
                        }
                        "stop" => {
                            self.tell(CallMsg::Quiet, cx);
                            self.nth += 1;
                            self.goes(Step::Waits, cx);
                        }
                        "end" => self.goes(Step::Off, cx),
                        _ => {}
                    }
                }
            }
            CallsMsg::Tick(turn) if turn == self.turn => {
                self.tick(cx);
                cx.after(TICK_MS, CallsMsg::Tick(turn));
            }
            CallsMsg::Tick(_) => cx.draw = false,
            CallsMsg::Portrait(on) => {
                self.is_portrait = on;
                if on && self.portrait.is_none() {
                    // The program fetches it; the catalogue is one file.
                    self.portrait = Portrait::read(include_bytes!("../../tentaflow-view/data/portrait.mesh"));
                }
                self.call.becomes(self.portrait.clone().filter(|_| on));
            }
            CallsMsg::Refuse => {
                self.door.shakes();
                cx.draw = false;
            }
            CallsMsg::Leave => {
                self.door.leaves();
                self.gone = true;
                cx.after(LEAVES_MS + 700, CallsMsg::Back);
            }
            CallsMsg::Back => {
                self.door.comes_back();
                self.gone = false;
            }
        }
    }
}
