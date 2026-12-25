// =============================================================================
// File: tentaflow-view-web/src/drafts/account/voice.rs
// Purpose: Whom the person talks to, chosen by the face and the voice, and
//          whether what they say may teach the program to hear better.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::agents::Mood;
use tentaflow_view::data::{Choice, Field, FieldKind, Tone, Value};
use tentaflow_view::face::{round, Face, Portrait, Sound};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Node, Say, Str};

use super::picked;
use crate::calls::{sound, TICK_MS};

/// A letter takes so long.
const LETTER_MS: f64 = 62.0;
const NEW: &str = "new";

struct One {
    name: &'static str,
    about: &'static str,
    says: &'static str,
    face: Rc<Face>,
}

#[derive(Clone, Debug)]
pub enum VoiceMsg {
    Choose(usize),
    Play(usize),
    Tick(u32),
    /// The sentences of the chat, or the meetings, are kept for learning.
    Turn(usize),
    Project,
    Form(FormMsg),
    Save,
    Close,
}

pub struct Voice {
    locale: Locale,
    /// There is ML Studio on this server.
    studio: bool,
    all: [One; 2],
    chosen: usize,
    /// Who speaks, and for how long already.
    plays: Option<(usize, f64)>,
    turn: u32,
    keeps: [bool; 2],
    project: Option<Str>,
    /// The window for the project, and what is turned on with it.
    asks: Option<Option<usize>>,
    form: Form,
}

impl Voice {
    pub fn new(locale: Locale, studio: bool) -> Voice {
        let one = |name, about, says, seed| One { name, about, says, face: Face::new(seed) };
        let all = [
            one("Jarvis", "Głos męski, spokojny i rzeczowy", "Dzień dobry, jestem Jarvis. W czym mogę dziś pomóc?", 7),
            one("Doris", "Głos kobiecy, ciepły i pogodny", "Dzień dobry, jestem Doris. Od czego zaczynamy?", 19),
        ];
        // The program fetches it; the catalogue is one file.
        all[1].face.becomes(Portrait::read(include_bytes!("../../../../tentaflow-view/data/portrait.mesh")));
        let form = Form::new("project", Vec::new().into(), locale.clone());
        Voice { locale, studio, all, chosen: 1, plays: None, turn: 0, keeps: [false; 2], project: None, asks: None, form }
    }

    fn asks(&mut self, turns: Option<usize>) {
        let projects = [("rtg", "Rozpoznawanie mowy, radiologia"), ("dictation", "Dyktowanie opisów"), (NEW, "Nowy projekt")].map(|(id, name)| Choice::new(id, name, Tone::Plain));
        let fields = vec![Field::new("project", "Projekt w ML Studio", FieldKind::Choice(projects.into())).required(), Field::new("name", "Nazwa projektu", FieldKind::Text).required()];
        self.form = Form::new("project", fields.into(), self.locale.clone()).with("project", Value::Text(self.project.clone().unwrap_or_else(|| "rtg".into())));
        self.asks = Some(turns);
    }

    /// The fields that are wanted: a new project has a name.
    fn fields(&self) -> Vec<Str> {
        let new = picked(&self.form, "project").is_some_and(|own| &*own == NEW);
        ["project", "name"][..if new { 2 } else { 1 }].iter().map(|id| Str::from(*id)).collect()
    }

    fn project_name(&self) -> Str {
        match self.project.as_deref() {
            Some("rtg") => "Rozpoznawanie mowy, radiologia".into(),
            Some("dictation") => "Dyktowanie opisów".into(),
            own => own.unwrap_or("").into(),
        }
    }

    fn pick(&self, at: usize) -> Node<VoiceMsg> {
        let one = &self.all[at];
        let speaks = self.plays.is_some_and(|(own, _)| own == at);
        let play = if speaks { Button::new("Zatrzymaj").icon("pause") } else { Button::new("Posłuchaj").icon("play") };
        let says = if speaks { format!("„{}”", one.says) } else { one.about.into() };
        parts::pick(at == self.chosen, round(&one.face, if speaks { Mood::Speaks } else { Mood::Idle }), one.name, says, VoiceMsg::Choose(at), [play.small().sends(VoiceMsg::Play(at))])
    }

    fn learning(&self) -> Node<VoiceMsg> {
        let line = |at: usize, key: &'static str, glyph, name: &'static str, says: &'static str| Thing::new(key, parts::tile(glyph, Tone::Accent, ""), name, says).does([parts::toggle(self.keeps[at], name, VoiceMsg::Turn(at))]);
        let mut all = vec![
            line(0, "chat", "mic", "Moje wypowiedzi w czacie audio", "Nagranie i to, co program z niego zrozumiał"),
            line(1, "meetings", "video", "Spotkania, na które zapraszam bota", "Uczestnicy muszą o tym wiedzieć i się zgodzić"),
        ];
        if self.keeps.contains(&true) {
            all.push(Thing::new("project", parts::tile("flask", Tone::Accent, ""), "Nagrania trafiają do", self.project_name()).does([Button::new("Zmień").small().sends(VoiceMsg::Project)]));
        }
        parts::card("Nagrania do nauki rozpoznawania mowy".into(), None).child(things("Nagrania do nauki rozpoznawania mowy", all))
    }

    fn window(&self, turns: Option<usize>) -> Node<VoiceMsg> {
        let mut window = Window::new("project", "Gdzie zapisywać nagrania").icon("flask").size(Size::Small).child(self.form.view(Some(&self.fields())).map(VoiceMsg::Form));
        if turns == Some(1) {
            window = window.child(parts::note(Tone::Warn, "Uprzedź uczestników".into(), "Powiedz na początku spotkania, że nagranie posłuży do nauki programu.".into(), None));
        }
        window
            .child(text("tv-hint", "Nagrania zostają na tym serwerze. Możesz je przejrzeć i usunąć w ML Studio."))
            .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(VoiceMsg::Close), Button::new(if turns.is_some() { "Włącz" } else { "Zapisz" }).weight(Weight::Main).sends(VoiceMsg::Save)])
            .enter(VoiceMsg::Save)
            .node(&self.locale, VoiceMsg::Close)
    }

    fn quiet(&mut self) {
        if let Some((at, _)) = self.plays.take() {
            self.all[at].face.sounds(Sound::default());
        }
        self.turn += 1;
    }
}

impl Control for Voice {
    type Msg = VoiceMsg;

    fn view(&self) -> Node<VoiceMsg> {
        let who = parts::card("Z kim rozmawiasz".into(), None).child(boxed("tv-personas").attr("role", "radiogroup").attr("aria-label", "Z kim rozmawiasz").all((0..self.all.len()).map(|at| self.pick(at))));
        parts::stack([who]).maybe(self.studio.then(|| self.learning())).maybe(self.asks.map(|turns| self.window(turns)))
    }

    fn update(&mut self, message: VoiceMsg, cx: &mut Cx<VoiceMsg>) {
        match message {
            VoiceMsg::Choose(at) => self.chosen = at,
            VoiceMsg::Play(at) => {
                let stops = self.plays.is_some_and(|(own, _)| own == at);
                self.quiet();
                if !stops {
                    self.plays = Some((at, 0.0));
                    cx.after(TICK_MS, VoiceMsg::Tick(self.turn));
                }
            }
            VoiceMsg::Tick(turn) if turn == self.turn => {
                let Some((at, ms)) = &mut self.plays else { return };
                *ms += f64::from(TICK_MS);
                let one = &self.all[*at];
                match one.says.chars().nth((*ms / LETTER_MS) as usize) {
                    Some(letter) => {
                        one.face.sounds(sound(letter));
                        cx.after(TICK_MS, VoiceMsg::Tick(turn));
                        cx.draw = false;
                    }
                    None => self.quiet(),
                }
            }
            VoiceMsg::Tick(_) => cx.draw = false,
            VoiceMsg::Turn(at) if self.keeps[at] => self.keeps[at] = false,
            VoiceMsg::Turn(at) => self.asks(Some(at)),
            VoiceMsg::Project => self.asks(None),
            VoiceMsg::Form(message) => cx.inside(VoiceMsg::Form, |cx| self.form.update(message, cx)),
            VoiceMsg::Save => {
                let fields = self.fields();
                if self.form.read(Some(&fields), cx).is_none() {
                    return;
                }
                self.project = picked(&self.form, if fields.len() > 1 { "name" } else { "project" });
                if let Some(Some(at)) = self.asks.take() {
                    self.keeps[at] = true;
                }
                cx.say(Say::good("Zapisano"));
            }
            VoiceMsg::Close => self.asks = None,
        }
    }
}
