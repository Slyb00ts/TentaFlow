// =============================================================================
// File: tentaflow-view-web/src/drafts/events/one.rs
// Purpose: One run: its steps with the time each took, and beside them what the
//          chosen step was given, what came out of it and what went wrong.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Id, Tone, Value};
use tentaflow_view::editor::{Editor, EditorMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, Select, View};
use tentaflow_view::head::{page, trail, Head};
use tentaflow_view::node::{boxed, text, On};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::prose::{self, Block, Prose};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{beside, menu, Size, Window};
use tentaflow_view::{Control, Cx, Effect, Locale, Nested, Node, Say, Str};

use super::data::{self, From, Run, Step};

/// Rows of a code before it scrolls: beside the list, and in its window.
const PEEK: usize = 9;
const WHOLE: (usize, usize) = (6, 26);
/// From so many steps on they can be searched.
const MANY: usize = 12;

#[derive(Clone, Debug)]
pub enum OneMsg {
    Grid(grid::Msg),
    Sized(f64),
    Unchoose,
    More(bool),
    NextBad,
    Given(EditorMsg),
    Came(EditorMsg),
    /// The whole text in a window: what was given, or what came out.
    Whole(Option<bool>),
    Read(EditorMsg),
    Technical,
    CopyLink,
    CopyRecord,
    CopyCode(Str),
    /// Only what this person did, or what belongs together with this run.
    Only(&'static str),
    Go(&'static str),
    Back,
}

pub struct One {
    locale: Locale,
    run: Run,
    began: i64,
    grid: Nested<Grid>,
    wide: f64,
    chosen: Option<u64>,
    /// What the chosen step was given and what came out.
    texts: [Option<Shown>; 2],
    whole: Option<(bool, Shown)>,
    technical: bool,
    more: bool,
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

    fn view(&self, locale: &Locale, wrap: fn(EditorMsg) -> OneMsg) -> Node<OneMsg> {
        match self {
            Shown::Words(blocks) => Prose::new(locale, OneMsg::CopyCode).node(blocks, false),
            Shown::Code(editor) => editor.view(wrap),
        }
    }

    fn update(&mut self, message: EditorMsg, cx: &mut Cx<OneMsg>, wrap: fn(EditorMsg) -> OneMsg) {
        if let Shown::Code(editor) = self {
            editor.update(message, cx, wrap);
        }
    }
}

fn link(says: impl Into<Str>, to: &'static str) -> Node<OneMsg> {
    Button::new(says).small().weight(Weight::Quiet).sends(OneMsg::Go(to))
}

impl One {
    pub fn new(run: Run, began: i64, state: &str, locale: Locale) -> One {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let mut one = One { grid: Nested::new("steps", table(&run, began, &locale)), run, began, wide: 0.0, chosen: None, texts: [None, None], whole: None, technical: has("technical"), more: has("more"), locale };
        if has("step") || has("whole") {
            let wanted = one.run.steps.iter().rev().find(|step| step.model.is_some_and(|model| model.2 > 0) && step.state == "ok").or(one.run.steps.last());
            if let Some(step) = wanted {
                one.choose(step.id);
            }
        }
        if has("fault") {
            one.next_bad();
        }
        if has("whole") {
            one.reads(false);
        }
        one
    }

    fn step(&self) -> Option<&'static Step> {
        self.run.steps.iter().find(|step| Some(step.id) == self.chosen)
    }

    fn faults(&self) -> impl Iterator<Item = u64> {
        self.run.steps.iter().filter(|step| !step.fault.is_empty()).map(|step| step.id)
    }

    fn above(&self, id: u64) -> Vec<Id> {
        let over = |id: u64| self.run.steps.iter().find(|step| step.id == id).map(|step| step.under).filter(|over| *over != 0);
        std::iter::successors(over(id), |id| over(*id)).map(Id::Number).collect()
    }

    fn choose(&mut self, id: u64) {
        self.chosen = Some(id);
        self.grid.choose(&Id::Number(id));
        let above = self.above(id);
        self.grid.feed().open_at_first(above);
        self.takes();
    }

    /// The texts of the chosen step.
    fn takes(&mut self) {
        let step = self.step().filter(|_| !self.run.closed);
        let text = |key, says: &str| (!says.is_empty()).then(|| Shown::new(key, says, (1, PEEK), &self.locale));
        self.texts = [step.and_then(|step| text("given", step.given)), step.and_then(|step| text("came", step.came))];
    }

    fn next_bad(&mut self) {
        let all: Vec<u64> = self.faults().collect();
        let next = self.chosen.and_then(|own| all.iter().position(|id| *id == own)).map_or(0, |at| (at + 1) % all.len());
        if let Some(id) = all.get(next) {
            self.choose(*id);
        }
    }

    fn reads(&mut self, came: bool) {
        if let Some(step) = self.step() {
            let says = if came { step.came } else { step.given };
            self.whole = Some((came, Shown::new("whole", says, WHOLE, &self.locale)));
        }
    }

    fn when(&self, at: f64) -> String {
        self.locale.when(self.began + at as i64, true)
    }

    fn state(&self, id: &str) -> Node<OneMsg> {
        let (says, tone) = data::state_of(id);
        parts::state(tone, says.into())
    }

    /// What it read, each with a way to the catalogue.
    fn read(&self, all: &[(&'static str, &'static str)]) -> Option<Node<OneMsg>> {
        (!all.is_empty()).then(|| parts::part("Użyte dane", "", things("Użyte dane", all.iter().map(|(name, says)| Thing::new(*name, parts::tile("catalog", Tone::Data(2), ""), *name, *says).opens(OneMsg::Go("assets"))))))
    }

    /// Identifiers, for whoever looks for them.
    fn technical(&self, step: Option<&Step>) -> Node<OneMsg> {
        let mono = |says: String| text("tv-mono", says);
        let mut rows = vec![(Str::from("Przebieg"), mono(format!("7f3a10c2-{:04}", self.run.id))), ("Korelacja".into(), mono(format!("c-58e1-{:04}", self.run.id)))];
        if let Some(step) = step {
            rows.extend([(Str::from("Krok"), mono(format!("blok-{:02}", step.id))), ("Numer zapisu".into(), mono(self.locale.number((step.id * 4 + 1) as f64, 0).to_string()))]);
        }
        let inside = boxed("tv-stack").child(parts::facts(rows)).child(parts::line([Button::new("Kopiuj cały zapis").icon("copy").small().sends(OneMsg::CopyRecord)]));
        parts::fold("Dane techniczne".into(), "".into(), self.technical, OneMsg::Technical, inside)
    }

    fn text_of(&self, came: bool) -> Option<Node<OneMsg>> {
        let title = if came { "Co zwrócił" } else { "Co dostał" };
        let shown = self.texts[usize::from(came)].as_ref()?;
        let all = Button::new("Pokaż całość").icon("maximize").bare().small().weight(Weight::Quiet).sends(OneMsg::Whole(Some(came)));
        Some(parts::card(title.into(), Some(all)).child(parts::peek(shown.view(&self.locale, if came { OneMsg::Came } else { OneMsg::Given }))))
    }

    fn about_step(&self, step: &'static Step) -> Window<OneMsg> {
        let l = &self.locale;
        let (_, kind, glyph, _) = data::kind_of(step.kind);
        let mut rows: Vec<(Str, Node<OneMsg>)> = Vec::new();
        if step.name != kind {
            rows.push(("Rodzaj".into(), text("", kind)));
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
        let fault = (!step.fault.is_empty()).then(|| parts::note(Tone::Bad, "Ten krok się nie udał".into(), step.fault.into(), None));
        let closed = (self.run.closed && !step.given.is_empty()).then(|| parts::note(Tone::Info, "Treści nie zapisano".into(), format!("Tak ustawiono w Ochronie danych. Krok dostał {} i zwrócił {}.", step.given, step.came).into(), None));
        let inside = match step.kind {
            "ask" | "again" => self.run.steps.iter().filter(|own| own.under == step.id).count(),
            _ => 0,
        };
        let task = (inside > 0 && step.state != "off").then(|| (Str::from("Zadanie AI"), link("Odpowiedź na pytanie", "governance")));
        rows.extend(task);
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

    fn about_run(&self) -> Window<OneMsg> {
        let l = &self.locale;
        let run = &self.run;
        let (_, source, _, _) = data::source_of(run.source);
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
        let mut rows: Vec<(Str, Node<OneMsg>)> = who;
        rows.push(("Skąd".into(), text("", source)));
        if !run.flow.is_empty() {
            rows.push((if run.source == "process" { "Proces" } else { "Przepływ" }.into(), link(run.flow, "flows")));
        }
        if !models.is_empty() {
            rows.push(("Modele".into(), boxed("tv-about__value").all(models.iter().map(|model| link(*model, "models")))));
        }
        rows.push(("Początek".into(), text("", self.when(0.0))));
        rows.push(("Czas".into(), text("", if run.state == "run" { "jeszcze trwa".to_owned() } else { l.length(run.took) })));
        let key = (run.from == From::Key("")).then(|| parts::note(Tone::Warn, "Klucz bez właściciela".into(), "Nie wiadomo, kto pytał. Przypisz klucz do osoby w „Dostęp i klucze API”.".into(), None));
        let bus = match run.from {
            From::Bus { topic, part, number } => Some(parts::part("Zapis, który to uruchomił", "", boxed("tv-stack").child(parts::facts([("Topik".into(), text("tv-mono", topic)), ("Partycja i numer".into(), text("tv-mono", format!("{part} / {}", l.number(f64::from(number), 0))))])).child(parts::line([Button::new("Otwórz w TentaBus").icon("bus").small().sends(OneMsg::Go("tentabus"))])))),
            _ => None,
        };
        Window::new("run", if run.source == "chat" { "O rozmowie" } else { "O przebiegu" }).icon("info").maybe(key).child(parts::facts(rows)).maybe(bus).maybe(self.read(&read)).child(self.technical(None))
    }

    fn window(&self) -> Option<Node<OneMsg>> {
        if let Some((came, shown)) = &self.whole {
            let title = self.step().map_or("", |step| step.name);
            let turn = |came_| OneMsg::Whole(Some(came_));
            let both = self.texts.iter().all(Option::is_some);
            return Some(
                Window::new("whole", title)
                    .size(Size::Wide)
                    .maybe(both.then(|| parts::switcher("Treść".into(), [(None, "Co dostał".into(), !came, turn(false)), (None, "Co zwrócił".into(), *came, turn(true))])))
                    .child(shown.view(&self.locale, OneMsg::Read).key(if *came { "came" } else { "given" }))
                    .foot([Button::new("Kopiuj").icon("copy").sends(OneMsg::CopyRecord)])
                    .node(&self.locale, OneMsg::Whole(None)),
            );
        }
        self.more.then(|| {
            menu("run-more", "Więcej", OneMsg::More(false))
                .child(parts::item(Some("link"), "Kopiuj odnośnik", "").sends(On::Press, OneMsg::CopyLink))
                .child(parts::item(Some("user"), if self.run.from == From::Person { "Pokaż wszystko tej osoby" } else { "Pokaż wszystko tego klucza" }, "").sends(On::Press, OneMsg::Only("who")))
                .child(parts::item(Some("network"), "Pokaż powiązane wpisy", "").sends(On::Press, OneMsg::Only("linked")))
        })
    }
}

fn table(run: &Run, began: i64, locale: &Locale) -> Grid {
    // Questions of a talk stand far apart, so each has a time of its own.
    let whole = (run.source != "chat").then_some(run.took);
    let columns = vec![
        Column::new("name", 260.0).grow(1.0).look(Look::Over { note: "info".into() }).role(Role::Title),
        Column::new("state", 116.0).blank().role(Role::State),
        Column::new("took", 250.0).look(Look::Span { from: "at".into(), whole }).blank(),
        Column::new("began", 150.0).hidden().role(Role::Extra),
        Column::new("kind", 150.0).hidden().role(Role::Extra),
    ];
    let many = run.steps.len() > MANY;
    let options = Options { label: "Kroki".into(), on_phone: Some(View::Tree), search: many, filter: many, choose: many, resize: true, select: Select::One, icon: Some("kind".into()), noun: Some(if run.source == "chat" { "pytanie|pytania|pytań" } else { "krok|kroki|kroków" }.into()), ..Options::default() };
    let mut grid = Grid::new(Rc::new(data::tree(run, began)), columns, options, locale.clone());
    // The first branch and those that failed are open from the beginning.
    let first = run.steps.first().map_or(0, |step| step.id);
    let mut open = vec![first];
    for step in run.steps {
        let bad = step.state == "bad" || step.state == "run" || step.state == "cut";
        if bad || open.contains(&step.under) || run.steps.len() < 8 {
            open.push(step.id);
        }
    }
    grid.feed().open_at_first(open.into_iter().map(Id::Number));
    grid
}

impl Control for One {
    type Msg = OneMsg;

    fn view(&self) -> Node<OneMsg> {
        let (run, l) = (&self.run, &self.locale);
        let (_, _, glyph, _) = data::source_of(run.source);
        let faults = self.faults().count();
        let head = Head::new(run.name)
            .icon(glyph, Family::Flows)
            .state(self.state(run.state))
            .about(format!("{}, {}, {}", run.about, run.who, l.when(self.began, true)))
            .trail(trail("Zdarzenia", &[("Zdarzenia".into(), OneMsg::Back)], run.name.into()))
            .does([
                Some(Button::new(l.count_of("błąd|błędy|błędów", faults)).icon("alert").sends(OneMsg::NextBad)).filter(|_| faults > 0),
                Some(Button::new("Więcej").icon("more").bare().on(self.more).sends(OneMsg::More(true)).key("run-more").attr("aria-haspopup", "menu")),
            ].into_iter().flatten())
            .wide()
            .tall();
        let about = self.step().map_or_else(|| self.about_run(), |step| self.about_step(step));
        let (body, over) = beside(l, self.wide, self.grid.view(OneMsg::Grid), about, self.chosen.is_some(), OneMsg::Sized, OneMsg::Unchoose);
        boxed("").child(page(head, [body])).maybe(over).maybe(self.window())
    }

    fn update(&mut self, message: OneMsg, cx: &mut Cx<OneMsg>) {
        match message {
            OneMsg::Grid(message) => {
                for (name, data) in self.grid.update(message, cx, OneMsg::Grid) {
                    if name == "pick" {
                        let ids = data.iter().find_map(|(_, value)| if let Value::Many(ids) = value { ids.first().cloned() } else { None });
                        self.chosen = ids.and_then(|id| id.parse().ok());
                        self.takes();
                    }
                }
            }
            OneMsg::Sized(wide) => {
                cx.draw = wide != self.wide;
                self.wide = wide;
            }
            OneMsg::Unchoose => {
                self.chosen = None;
                self.grid.update(grid::Msg::Unpick, cx, OneMsg::Grid);
            }
            OneMsg::More(open) => self.more = open,
            OneMsg::NextBad => self.next_bad(),
            OneMsg::Given(message) => {
                if let [Some(shown), _] = &mut self.texts {
                    shown.update(message, cx, OneMsg::Given);
                }
            }
            OneMsg::Came(message) => {
                if let [_, Some(shown)] = &mut self.texts {
                    shown.update(message, cx, OneMsg::Came);
                }
            }
            OneMsg::Whole(None) => self.whole = None,
            OneMsg::Whole(Some(came)) => self.reads(came),
            OneMsg::Read(message) => {
                if let Some((_, shown)) = &mut self.whole {
                    shown.update(message, cx, OneMsg::Read);
                }
            }
            OneMsg::Technical => self.technical = !self.technical,
            OneMsg::CopyCode(says) => {
                cx.effects.push(Effect::Copy(says.to_string()));
                cx.say(Say::good("Skopiowano"));
            }
            OneMsg::CopyLink => {
                self.more = false;
                cx.effects.push(Effect::Copy(format!("https://szpital.example/#/events?run={}", self.run.id)));
                cx.say(Say::good("Skopiowano odnośnik"));
            }
            OneMsg::CopyRecord => {
                let says = match (&self.whole, self.step()) {
                    (Some((true, _)), Some(step)) => step.came,
                    (Some(_), Some(step)) => step.given,
                    _ => self.run.name,
                };
                cx.effects.push(Effect::Copy(says.into()));
                cx.say(Say::good("Skopiowano"));
            }
            OneMsg::Only(what) => cx.emit(what, vec![("name".into(), Value::Text(if what == "who" { self.run.who } else { self.run.name }.into()))]),
            OneMsg::Go(to) => cx.emit("go", vec![("id".into(), Value::Text(to.into()))]),
            OneMsg::Back => cx.emit("back", Vec::new()),
        }
    }
}
