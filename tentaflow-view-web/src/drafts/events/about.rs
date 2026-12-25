// =============================================================================
// File: tentaflow-view-web/src/drafts/events/about.rs
// Purpose: The chosen run, step or function: who asked, what it was given, what
//          came out of it and what went wrong.
// =============================================================================

use tentaflow_view::data::{Tone, Value};
use tentaflow_view::editor::{Editor, EditorMsg};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::prose::{self, Block, Prose};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Cx, Effect, Locale, Nested, Node, Say, Str};

use super::data::{self, From, Run, Step};

/// Rows of a code before it scrolls: beside the list, and in its window.
const PEEK: usize = 9;
const WHOLE: (usize, usize) = (6, 26);

#[derive(Clone, Debug)]
pub enum AboutMsg {
    /// The step that is to be blamed.
    Fault(u64),
    Given(EditorMsg),
    Came(EditorMsg),
    /// The whole text in a window: what was given, or what came out.
    Whole(Option<bool>),
    Read(EditorMsg),
    Technical,
    CopyRecord,
    CopyCode(Str),
    Go(&'static str),
}

pub struct About {
    locale: Locale,
    pub run: Run,
    began: i64,
    /// Without one it is about the whole run.
    pub step: Option<&'static Step>,
    /// What the step was given and what came out.
    texts: [Option<Shown>; 2],
    whole: Option<(bool, Shown)>,
    technical: bool,
}

/// A text of a step: words as in the chat, and code as in the editor.
enum Shown {
    Words(Vec<Block>),
    Code(Nested<Editor>),
}

impl Shown {
    fn new(key: &'static str, says: &str, (least, most): (usize, usize), locale: &Locale) -> Shown {
        let code = |language| Shown::Code(Nested::new(key, Editor::new(locale.clone(), language, says).read_only().wrapped().grows(least, most)));
        match says.trim_start() {
            own if own.starts_with("{") || own.starts_with("[{") => code("json"),
            own if own.starts_with("SELECT") => code("sql"),
            _ => Shown::Words(prose::read(says, false)),
        }
    }

    fn view(&self, locale: &Locale, wrap: fn(EditorMsg) -> AboutMsg) -> Node<AboutMsg> {
        match self {
            Shown::Words(blocks) => Prose::new(locale, AboutMsg::CopyCode).node(blocks, false),
            Shown::Code(editor) => editor.view(wrap),
        }
    }

    fn update(&mut self, message: EditorMsg, cx: &mut Cx<AboutMsg>, wrap: fn(EditorMsg) -> AboutMsg) {
        if let Shown::Code(editor) = self {
            editor.update(message, cx, wrap);
        }
    }
}

fn link(says: impl Into<Str>, to: &'static str) -> Node<AboutMsg> {
    Button::new(says).small().weight(Weight::Quiet).sends(AboutMsg::Go(to))
}

impl About {
    /// `state` names what is open: `whole`, `technical`.
    pub fn new(run: Run, began: i64, step: u64, state: &str, locale: Locale) -> About {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let step = run.steps.iter().find(|own| own.id == step);
        let kept = step.filter(|_| !run.closed);
        let text = |key, says: &str| (!says.is_empty()).then(|| Shown::new(key, says, (1, PEEK), &locale));
        let texts = [kept.and_then(|step| text("given", step.given)), kept.and_then(|step| text("came", step.came))];
        let mut about = About { run, began, step, texts, whole: None, technical: has("technical"), locale };
        if has("whole") {
            about.reads(false);
        }
        about
    }

    fn reads(&mut self, came: bool) {
        if let Some(step) = self.step {
            let says = if came { step.came } else { step.given };
            self.whole = Some((came, Shown::new("whole", says, WHOLE, &self.locale)));
        }
    }

    fn when(&self, at: f64) -> String {
        let at = self.began + at as i64;
        format!("{}:{:02}", self.locale.when(at, true), (at / 1000).rem_euclid(60))
    }

    fn state(&self, id: &str) -> Node<AboutMsg> {
        let (says, tone) = data::state_of(id);
        parts::state(tone, says.into())
    }

    /// What it read, each with a way to the catalogue.
    fn read(&self, all: &[(&'static str, &'static str)]) -> Option<Node<AboutMsg>> {
        (!all.is_empty()).then(|| parts::part("Użyte dane", "", things("Użyte dane", all.iter().map(|(name, says)| Thing::new(*name, parts::tile("catalog", Tone::Data(2), ""), *name, *says).opens(AboutMsg::Go("assets"))))))
    }

    /// Identifiers, for whoever looks for them.
    fn technical(&self, step: Option<&Step>) -> Node<AboutMsg> {
        let mono = |says: String| text("tv-mono", says);
        let mut rows = vec![(Str::from("Przebieg"), mono(format!("7f3a10c2-{:04}", self.run.id))), ("Korelacja".into(), mono(format!("c-58e1-{:04}", self.run.id)))];
        if let Some(step) = step {
            rows.extend([(Str::from("Krok"), mono(format!("blok-{:02}", step.id))), ("Numer zapisu".into(), mono(self.locale.number((step.id * 4 + 1) as f64, 0).to_string()))]);
        }
        let inside = boxed("tv-stack").child(parts::facts(rows)).child(parts::line([Button::new("Kopiuj cały zapis").icon("copy").small().sends(AboutMsg::CopyRecord)]));
        parts::fold("Dane techniczne".into(), "".into(), self.technical, AboutMsg::Technical, inside)
    }

    fn text_of(&self, came: bool) -> Option<Node<AboutMsg>> {
        let title = if came { "Co zwrócił" } else { "Co dostał" };
        let shown = self.texts[usize::from(came)].as_ref()?;
        let all = Button::new("Pokaż całość").icon("maximize").bare().small().weight(Weight::Quiet).sends(AboutMsg::Whole(Some(came)));
        Some(parts::card(title.into(), Some(all)).child(parts::peek(shown.view(&self.locale, if came { AboutMsg::Came } else { AboutMsg::Given }))))
    }

    /// What failed under a step, and in the whole run under 0.
    fn faults(&self, under: u64) -> impl Iterator<Item = &'static Step> + '_ {
        let over = |id: u64| self.run.steps.iter().find(|step| step.id == id).map(|step| step.under);
        self.run.steps.iter().filter(move |step| !step.fault.is_empty() && std::iter::successors(over(step.id), |id| over(*id)).any(|id| id == under))
    }

    fn blames(&self, step: &Step) -> Node<AboutMsg> {
        parts::note(Tone::Bad, format!("Nie udało się: {}", step.name).into(), step.fault.into(), Some(Button::new("Pokaż").small().sends(AboutMsg::Fault(step.id))))
    }

    fn about_step(&self, step: &'static Step) -> Window<AboutMsg> {
        let l = &self.locale;
        let (_, kind, glyph, _) = data::kind_of(step.kind);
        let mut rows: Vec<(Str, Node<AboutMsg>)> = Vec::new();
        if step.name != kind {
            rows.push(("Rodzaj".into(), text("", kind)));
        }
        if !step.with.is_empty() {
            rows.push(("Z czym".into(), text("", step.with)));
        }
        rows.push(("Stan".into(), self.state(step.state)));
        if let Some((asked, served, given, came, first)) = step.model {
            rows.push(("Model".into(), link(asked, "models")));
            if !served.is_empty() {
                rows.push(("Odpowiedział".into(), text("", served)));
            }
            if came > 0 {
                rows.push(("Tokeny".into(), text("", format!("{} na wejściu, {} w odpowiedzi", l.number(f64::from(given), 0), l.number(f64::from(came), 0)))));
            }
            if first > 0.0 {
                rows.push(("Pierwsze słowo".into(), text("", format!("po {}", l.length(first)))));
            }
        }
        rows.push(("Początek".into(), text("", self.when(step.at))));
        if step.state != "cut" && step.state != "skip" {
            rows.push(("Czas".into(), text("", if step.state == "run" { format!("{}, jeszcze trwa", l.length(step.took)) } else { l.length(step.took) })));
        }
        // The fault itself, or the way to the one that is to be blamed.
        let fault = if step.fault.is_empty() { self.faults(step.id).next().map(|own| self.blames(own)) } else { Some(parts::note(Tone::Bad, "To się nie udało".into(), step.fault.into(), None)) };
        let closed = (self.run.closed && !step.given.is_empty()).then(|| parts::note(Tone::Info, "Treści nie zapisano".into(), format!("Tak ustawiono w Ochronie danych. Krok dostał {} i zwrócił {}.", step.given, step.came).into(), None));
        if step.kind == "ask" && step.state != "off" {
            rows.push(("Zadanie AI".into(), link("Odpowiedź na pytanie", "governance")));
        }
        Window::new("step", step.name)
            .icon(glyph)
            .maybe(fault)
            .child(parts::facts(rows))
            .maybe(closed)
            .maybe(self.text_of(false))
            .maybe(self.text_of(true))
            .maybe(self.read(step.read))
            .child(self.technical(Some(step)))
    }

    fn about_run(&self) -> Window<AboutMsg> {
        let l = &self.locale;
        let run = &self.run;
        let (_, source, glyph, _) = data::source_of(run.source);
        let mut models: Vec<&str> = run.steps.iter().filter_map(|step| step.model.map(|model| model.0)).collect();
        models.dedup();
        models.truncate(2);
        let mut read: Vec<(&str, &str)> = run.steps.iter().flat_map(|step| step.read).copied().collect();
        read.dedup();
        let who = match run.from {
            From::Person => vec![("Kto".into(), link(run.who, "users"))],
            From::Key("") => vec![("Klucz API".into(), link(run.who, "access")), ("Należy do".into(), parts::state(Tone::Warn, "nikogo".into()))],
            From::Key(owner) => vec![("Klucz API".into(), link(run.who, "access")), ("Należy do".into(), link(owner, "users"))],
            From::Bus { .. } => vec![("Konto".into(), text("", format!("{}, konto usługi", run.who)))],
        };
        let mut rows: Vec<(Str, Node<AboutMsg>)> = who;
        rows.push(("Skąd".into(), text("", source)));
        if !run.flow.is_empty() {
            rows.push((if run.source == "process" { "Proces" } else { "Przepływ" }.into(), link(run.flow, "flows")));
        }
        if !models.is_empty() {
            rows.push(("Modele".into(), boxed("tv-about__value").all(models.iter().map(|model| link(*model, "models")))));
        }
        rows.push(("Początek".into(), text("", self.when(0.0))));
        rows.push(("Czas".into(), text("", if run.state == "run" { "jeszcze trwa".to_owned() } else { l.length(run.took) })));
        let fault = self.faults(0).next().map(|own| self.blames(own));
        let key = (run.from == From::Key("")).then(|| parts::note(Tone::Warn, "Klucz bez właściciela".into(), "Nie wiadomo, kto pytał. Przypisz klucz do osoby w „Dostęp i klucze API”.".into(), None));
        let bus = match run.from {
            From::Bus { topic, part, number } => Some(parts::part("Zapis, który to uruchomił", "", boxed("tv-stack").child(parts::facts([("Topik".into(), text("tv-mono", topic)), ("Partycja i numer".into(), text("tv-mono", format!("{part} / {}", l.number(f64::from(number), 0))))])).child(parts::line([Button::new("Otwórz w TentaBus").icon("bus").small().sends(AboutMsg::Go("tentabus"))])))),
            _ => None,
        };
        Window::new("run", run.name).icon(glyph).maybe(fault).maybe(key).child(parts::facts(rows)).maybe(bus).maybe(self.read(&read)).child(self.technical(None))
    }

    pub fn panel(&self) -> Window<AboutMsg> {
        self.step.map_or_else(|| self.about_run(), |step| self.about_step(step))
    }

    /// The whole text, in a window over everything.
    pub fn over(&self) -> Option<Node<AboutMsg>> {
        let (came, shown) = self.whole.as_ref()?;
        let turn = |came| AboutMsg::Whole(Some(came));
        let both = self.texts.iter().all(Option::is_some);
        Some(
            Window::new("whole", self.step.map_or("", |step| step.name))
                .size(Size::Wide)
                .maybe(both.then(|| parts::switcher("Treść".into(), [(None, "Co dostał".into(), !came, turn(false)), (None, "Co zwrócił".into(), *came, turn(true))])))
                .child(shown.view(&self.locale, AboutMsg::Read).key(if *came { "came" } else { "given" }))
                .foot([Button::new("Kopiuj").icon("copy").sends(AboutMsg::CopyRecord)])
                .node(&self.locale, AboutMsg::Whole(None)),
        )
    }

    pub fn update(&mut self, message: AboutMsg, cx: &mut Cx<AboutMsg>) {
        match message {
            AboutMsg::Fault(id) => cx.emit("step", vec![("id".into(), Value::Number(id as f64))]),
            AboutMsg::Given(message) => {
                if let [Some(shown), _] = &mut self.texts {
                    shown.update(message, cx, AboutMsg::Given);
                }
            }
            AboutMsg::Came(message) => {
                if let [_, Some(shown)] = &mut self.texts {
                    shown.update(message, cx, AboutMsg::Came);
                }
            }
            AboutMsg::Whole(None) => self.whole = None,
            AboutMsg::Whole(Some(came)) => self.reads(came),
            AboutMsg::Read(message) => {
                if let Some((_, shown)) = &mut self.whole {
                    shown.update(message, cx, AboutMsg::Read);
                }
            }
            AboutMsg::Technical => self.technical = !self.technical,
            AboutMsg::CopyCode(says) => {
                cx.effects.push(Effect::Copy(says.to_string()));
                cx.say(Say::good("Skopiowano"));
            }
            AboutMsg::CopyRecord => {
                let says = match (&self.whole, self.step) {
                    (Some((true, _)), Some(step)) => step.came,
                    (Some(_), Some(step)) => step.given,
                    _ => self.run.name,
                };
                cx.effects.push(Effect::Copy(says.into()));
                cx.say(Say::good("Skopiowano"));
            }
            AboutMsg::Go(to) => cx.emit("go", vec![("id".into(), Value::Text(to.into()))]),
        }
    }
}
