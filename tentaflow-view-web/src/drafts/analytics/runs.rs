// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/runs.rs
// Purpose: Measurements of a server: the one that goes on, the ones that were
//          made, starting a new one and comparing two of them.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::busy::Doing;
use tentaflow_view::chart::{Chart, ChartMsg, Plot, Shape};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::grid::{self, Action, Column, Grid, Look, Options, Role, Rows, Select, View};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::windows::{Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::numbers::{chance, number, DAY, HOUR};
use super::start::{Start, StartMsg};

const BEAT_MS: u32 = 1000;

#[derive(Clone, Debug)]
pub enum RunsMsg {
    New,
    Start(StartMsg),
    Grid(grid::Msg),
    Chart(ChartMsg),
    Tick,
    Stop,
    Saved,
    Settings,
    Set(FormMsg),
    SaveSettings,
    Close,
}

/// The measurement that goes on.
struct Going {
    name: Str,
    server: Str,
    /// 0 goes on until somebody stops it.
    whole: f64,
    past: f64,
    saves: bool,
    chart: Nested<Chart>,
}

pub struct Runs {
    locale: Locale,
    now: i64,
    grid: Nested<Grid>,
    empty: bool,
    start: Option<Nested<Start>>,
    going: Option<Going>,
    settings: Option<Form>,
}

type Row = (u64, &'static str, &'static str, i64, f64, &'static str, &'static str, f64, &'static str);

const MADE: [Row; 7] = [
    (1, "Po zmianie sterownika kart", "szpital-gpu", 3 * HOUR, 60_000.0, "Podstawy, funkcje, liczniki, karty", "Anna Kowalska", 41e6, "ok"),
    (2, "Przed zmianą sterownika kart", "szpital-gpu", 5 * HOUR, 60_000.0, "Podstawy, funkcje, liczniki, karty", "Anna Kowalska", 38e6, "ok"),
    (3, "Wolne odpowiedzi w Chacie", "szpital-02", DAY + 2 * HOUR, 300_000.0, "Podstawy", "Marek Nowak", 3.1e6, "part"),
    (4, "Nocne streszczenia", "szpital-01", 2 * DAY, 612_000.0, "Podstawy, funkcje, karty", "Anna Kowalska", 118e6, "ok"),
    (5, "Pomiar gabinet-mac", "gabinet-mac", 3 * DAY, 30_000.0, "Podstawy, funkcje", "Anna Kowalska", 6.4e6, "ok"),
    (6, "Wczytywanie zdjęć z PACS", "szpital-01", 6 * DAY, 60_000.0, "Podstawy, liczniki", "Marek Nowak", 9.7e6, "ok"),
    (7, "Pierwsza próba", "szpital-gpu", 8 * DAY, 11_000.0, "Podstawy", "Anna Kowalska", 0.4e6, "cut"),
];

fn memory(now: i64, new: Option<(&str, &str, f64)>, none: bool) -> Memory {
    let states = [Choice::new("ok", "gotowy", Tone::Good), Choice::new("part", "bez części danych", Tone::Warn), Choice::new("cut", "przerwany", Tone::Plain)];
    let mut memory = Memory::new(vec![
        Field::new("name", "Pomiar", FieldKind::Text),
        Field::new("server", "Serwer", FieldKind::Text),
        Field::new("when", "Kiedy", FieldKind::Time { clock: true }),
        Field::new("long", "Jak długo", FieldKind::Length),
        Field::new("what", "Co zmierzono", FieldKind::Text),
        Field::new("who", "Kto", FieldKind::Person),
        Field::new("size", "Rozmiar", FieldKind::Bytes),
        Field::new("state", "Stan", FieldKind::Choice(states.into())),
    ])
    .read_only();
    let text = |says: &str| Value::Text(says.into());
    if let Some((name, server, long)) = new {
        memory.push(Id::Number(0), vec![text(name), text(server), Value::Time(now), Value::Number(long), text("Podstawy, funkcje"), text("Anna Kowalska"), Value::Number(22e6), text("ok")]);
    }
    for (id, name, server, ago, long, what, who, size, state) in MADE.into_iter().filter(|_| !none) {
        memory.push(Id::Number(id), vec![text(name), text(server), Value::Time(now - ago), Value::Number(long), text(what), text(who), Value::Number(size), text(state)]);
    }
    memory
}

fn table(source: Memory, locale: &Locale) -> Grid {
    let columns = vec![
        Column::new("name", 260.0).grow(1.3).look(Look::Over { note: "what".into() }).role(Role::Title),
        Column::new("server", 120.0).role(Role::Note),
        Column::new("when", 130.0).look(Look::Moment),
        Column::new("long", 110.0),
        Column::new("who", 170.0).role(Role::Extra),
        Column::new("size", 100.0).role(Role::Extra),
        Column::new("state", 190.0).role(Role::State),
    ];
    let options = Options {
        label: "Pomiary".into(),
        on_phone: Some(View::List),
        search: true,
        sort: true,
        filter: true,
        select: Select::Many,
        noun: Some("pomiar|pomiary|pomiarów".into()),
        actions: vec![Action::new("again", "Powtórz", "refresh"), Action::new("compare", "Porównaj dwa", "columns").on(Rows::Just(2)), Action::new("save", "Pobierz", "download").on(Rows::Any), Action::new("remove", "Usuń", "trash").danger().on(Rows::Any)],
        ..Options::default()
    };
    Grid::new(Rc::new(source), columns, options, locale.clone())
}

fn busy_at(at: usize) -> f64 {
    let way = at as f64;
    (38.0 + 14.0 * (way / 6.0).sin() + 9.0 * (way / 2.1).sin() + 12.0 * chance(at, 61)).clamp(2.0, 100.0).round()
}

impl Runs {
    pub fn new(state: &str, now: i64, locale: Locale) -> Runs {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let mut runs = Runs { grid: Nested::new("runs", table(memory(now, None, has("empty")), &locale)), empty: has("empty"), start: None, going: None, settings: None, now, locale };
        if has("new") {
            runs.start = Some(Nested::new("start", Start::new(state, runs.locale.clone())));
        }
        if has("going") || has("saves") {
            runs.begins("Po zmianie modelu".into(), "szpital-gpu".into(), 60.0);
            if let Some(going) = &mut runs.going {
                (going.past, going.saves) = if has("saves") { (60.0, true) } else { (23.0, false) };
            }
        }
        if has("settings") {
            runs.settings = Some(runs.rules());
        }
        runs
    }

    pub fn is_running(&self) -> bool {
        self.going.is_some()
    }

    fn rules(&self) -> Form {
        let fields = vec![
            Field::new("keep", "Ile pomiarów trzymać", FieldKind::Number { decimals: 0, unit: "".into() }).required().about("Najstarsze znikają same."),
            Field::new("most", "Największy pomiar", FieldKind::Bytes).required().about("Dłuższe zapisy są przycinane do tego rozmiaru."),
        ];
        Form::new("rules", fields.into(), self.locale.clone()).with("keep", Value::Number(20.0)).with("most", Value::Number(256e6))
    }

    fn begins(&mut self, name: Str, server: Str, whole: f64) {
        let from = 40;
        let present = self.now as f64;
        let plot = Plot::new(Shape::Area, Field::new("at", "Czas", FieldKind::Time { clock: true }), number("busy", "Procesor", 0, "%"))
            .live(60_000.0)
            .high(120.0)
            .at((0..from).map(|at| Value::Time((present - f64::from(from - 1 - at) * f64::from(BEAT_MS)) as i64)))
            .series("busy", "Procesor", (0..from).map(|at| Some(busy_at(at as usize))));
        self.going = Some(Going { name, server, whole, past: 0.0, saves: false, chart: Nested::new("live", Chart::new(plot, self.locale.clone())) });
    }

    fn card(&self, going: &Going) -> Node<RunsMsg> {
        let l = &self.locale;
        if going.saves {
            return parts::card(going.name.clone(), None).child(Doing::new("Zapisywanie pomiaru", None).says("zwykle do minuty").node()).child(text("tv-hint", "Pomiar się skończył, programy oddają wyniki. Można iść na inny ekran."));
        }
        let past = l.length(going.past * 1000.0);
        let stop = Button::new("Zatrzymaj").icon("pause").small().sends(RunsMsg::Stop);
        let doing = if going.whole > 0.0 {
            Doing::new(format!("{}, trwa {past}", going.server), Some(going.past / going.whole)).says(format!("zostało {}", l.length((going.whole - going.past).max(0.0) * 1000.0)))
        } else {
            Doing::new(format!("{}, trwa {past}", going.server), None).says("aż ktoś zatrzyma")
        };
        parts::card(going.name.clone(), Some(stop)).child(doing.node()).child(going.chart.view(RunsMsg::Chart))
    }
}

impl Control for Runs {
    type Msg = RunsMsg;

    fn view(&self) -> Node<RunsMsg> {
        let list = if self.empty {
            parts::nothing("gauge", "Nie ma jeszcze pomiarów".into(), "Pomiar pokazuje, co zajmuje procesor, karty, pamięć i dyski serwera.".into(), Some(Button::new("Nowy pomiar").icon("plus").sends(RunsMsg::New)))
        } else {
            self.grid.view(RunsMsg::Grid)
        };
        let rules = self.settings.as_ref().map(|form| {
            Window::new("rules", "Ustawienia pomiarów")
                .icon("settings")
                .size(Size::Small)
                .child(form.view(None).map(RunsMsg::Set))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(RunsMsg::Close), Button::new("Zapisz").weight(Weight::Main).off(!form.touched()).sends(RunsMsg::SaveSettings)])
                .node(&self.locale, RunsMsg::Close)
        });
        boxed("").child(parts::stack(self.going.as_ref().map(|going| self.card(going).key("going")).into_iter().chain([list]))).maybe(self.start.as_ref().map(|start| start.view(RunsMsg::Start))).maybe(rules)
    }

    fn update(&mut self, message: RunsMsg, cx: &mut Cx<RunsMsg>) {
        match message {
            RunsMsg::New => self.start = Some(Nested::new("start", Start::new("", self.locale.clone()))),
            RunsMsg::Start(message) => {
                let Some(start) = &mut self.start else { return };
                for (name, data) in start.update(message, cx, RunsMsg::Start) {
                    let word = |id: &str| data.iter().find(|(own, _)| &**own == id).map(|(_, value)| value.clone()).unwrap_or(Value::Missing);
                    let says = |id: &str| Str::from(word(id).text().unwrap_or(""));
                    self.start = None;
                    if name == "begin" {
                        self.begins(says("name"), says("server"), word("seconds").number().unwrap_or(0.0));
                        cx.after(BEAT_MS, RunsMsg::Tick);
                    }
                    break;
                }
            }
            RunsMsg::Grid(message) => {
                for (name, data) in self.grid.update(message, cx, RunsMsg::Grid) {
                    match name {
                        "open" => cx.emit("report", Vec::new()),
                        "act" => match data.first().and_then(|(_, value)| value.text()) {
                            Some("again") => self.start = Some(Nested::new("start", Start::new("", self.locale.clone()))),
                            Some("compare") => cx.emit("compare", Vec::new()),
                            Some("save") => cx.say(Say::good("Pobrano pomiar")),
                            _ => cx.say(Say::good("Usunięto pomiar")),
                        },
                        _ => {}
                    }
                }
            }
            RunsMsg::Chart(message) => {
                if let Some(going) = &mut self.going {
                    going.chart.update(message, cx, RunsMsg::Chart);
                }
            }
            RunsMsg::Tick => {
                let Some(going) = self.going.as_mut().filter(|going| !going.saves) else { return };
                going.past += 1.0;
                self.now += i64::from(BEAT_MS);
                let add = ChartMsg::Add { at: self.now as f64, values: vec![Some(busy_at(40 + going.past as usize))] };
                going.chart.update(add, cx, RunsMsg::Chart);
                if going.whole > 0.0 && going.past >= going.whole {
                    return self.update(RunsMsg::Stop, cx);
                }
                cx.after(BEAT_MS, RunsMsg::Tick);
            }
            RunsMsg::Stop => {
                if let Some(going) = &mut self.going {
                    going.saves = true;
                    cx.after(3200, RunsMsg::Saved);
                }
            }
            RunsMsg::Saved => {
                if let Some(going) = self.going.take() {
                    self.grid = Nested::new("runs", table(memory(self.now, Some((&going.name, &going.server, going.past * 1000.0)), self.empty), &self.locale));
                    self.empty = false;
                    cx.say(Say::good(format!("Pomiar gotowy: {}", going.name)));
                }
            }
            RunsMsg::Settings => self.settings = Some(self.rules()),
            RunsMsg::Set(message) => {
                if let Some(form) = &mut self.settings {
                    cx.inside(RunsMsg::Set, |cx| form.update(message, cx));
                }
            }
            RunsMsg::SaveSettings => {
                self.settings = None;
                cx.say(Say::good("Zapisano"));
            }
            RunsMsg::Close => self.settings = None,
        }
    }
}
