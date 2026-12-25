// =============================================================================
// File: tentaflow-view-web/src/drafts/events/mod.rs
// Purpose: What the program did and for whom, all of it in one place: a time
//          with every function that was called, and a tree of the talks, flows,
//          processes and calls from outside with their steps. Whatever is chosen
//          in one of them is shown in the other, with its details beside.
// =============================================================================

mod about;
mod data;

use std::rc::Rc;

use tentaflow_view::chart::spans::{Span, Spans, SpansMsg};
use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Action, Column, Grid, Look, Options, Role, Select, View};
use tentaflow_view::head::{page, Head};
use tentaflow_view::node::{boxed, On};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::windows::{beside, menu, Size, Window};
use tentaflow_view::{Control, Cx, Effect, Locale, Nested, Node, Say, Str, Told};

use about::{About, AboutMsg};
use data::{Run, Step, DAY, HOUR, MINUTE};

/// Numbers of the steps of one run; the run itself has the first of them.
const STEPS: u64 = 1_000;

/// How far back; the last one has no beginning.
const PERIODS: [(&str, i64); 5] = [("Ostatnie 15 minut", 15 * MINUTE), ("Ostatnia godzina", HOUR), ("Ostatnie 24 godziny", DAY), ("Ostatnie 7 dni", 7 * DAY), ("Wszystko", i64::MAX)];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    Nothing,
    Periods,
    Range,
}

/// What part of the list is shown because something led here.
#[derive(Clone, Debug, PartialEq)]
enum Only {
    Who(Str),
    Linked(Str),
}

#[derive(Clone, Debug)]
pub enum EventsMsg {
    Grid(grid::Msg),
    Time(SpansMsg),
    About(AboutMsg),
    /// The time is shown, or folded away.
    Fold,
    Sized(f64),
    Unchoose,
    Periods,
    Period(usize),
    Range,
    Ranged(FormMsg),
    Between,
    Everything,
    Close,
    Toasts(ToastsMsg),
}

pub struct Events {
    locale: Locale,
    now: i64,
    all: Vec<(u64, Run, i64)>,
    /// All, those that go on, or those that failed.
    turn: Str,
    period: usize,
    /// Days chosen by hand, from and to.
    between: Option<(i64, i64)>,
    only: Option<Only>,
    /// Somebody who sees only their own.
    mine: bool,
    empty: bool,
    open: Open,
    range: Form,
    grid: Nested<Grid>,
    time: Nested<Spans>,
    folded: bool,
    wide: f64,
    about: Option<About>,
    toasts: Toasts<EventsMsg>,
}

impl Events {
    /// `state` names what is open: `periods`, `linked`, `run-2`, `run-2-11`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Events {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let day = |id: &str, label: &str| Field::new(id, label, FieldKind::Time { clock: true }).required();
        let all = data::everything(now);
        let mut events = Events {
            turn: if has("failed") { "bad" } else if has("running") { "run" } else { "all" }.into(),
            period: if has("week") { 3 } else if has("hour") { 1 } else { 2 },
            between: None,
            only: if has("linked") { Some(Only::Linked("wpis w Dzienniku audytu".into())) } else if has("who") { Some(Only::Who("Marek Nowak".into())) } else { None },
            mine: has("mine"),
            empty: has("empty"),
            open: if has("periods") { Open::Periods } else if has("range") { Open::Range } else { Open::Nothing },
            range: Form::new("range", vec![day("from", "Od"), day("to", "Do")].into(), locale.clone()).with("from", Value::Time(now - 2 * DAY)).with("to", Value::Time(now - DAY)),
            grid: Nested::new("events", table(Memory::new(Vec::new()), "all", 0, 0, false, &locale)),
            time: Nested::new("time", Spans::new(&[], Vec::new(), locale.clone())),
            folded: has("folded"),
            wide: 0.0,
            about: None,
            toasts: Toasts::new(locale.clone()),
            all,
            now,
            locale,
        };
        events.again();
        for word in state.split(',') {
            let Some(id) = word.strip_prefix("run-") else { continue };
            let mut parts = id.split('-').filter_map(|own| own.parse::<u64>().ok());
            let (run, step) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
            let above = events.above(run, step);
            events.grid.feed().open_at_first(above.iter().cloned().chain([Id::Number(run * STEPS)]));
            if !has("open") {
                events.grid.show_at_first(above, &Id::Number(run * STEPS + step));
                events.takes(run, step, state);
            }
        }
        events
    }

    fn run(&self, id: u64) -> Option<(&Run, i64)> {
        self.all.iter().find(|own| own.0 == id).map(|(_, run, when)| (run, *when))
    }

    /// The rows over a step, from the nearest one.
    fn above(&self, run: u64, step: u64) -> Vec<Id> {
        let steps: &[Step] = self.run(run).map_or(&[], |(own, _)| own.steps);
        let over = |id: u64| steps.iter().find(|own| own.id == id).map(|own| own.under);
        std::iter::successors(over(step), |id| over(*id)).map(|id| Id::Number(run * STEPS + id)).collect()
    }

    /// The chosen one stands in the time and beside the tree.
    fn takes(&mut self, run: u64, step: u64, state: &str) {
        if let Some((own, when)) = self.run(run) {
            self.about = Some(About::new(*own, when, step, state, self.locale.clone()));
            self.time.choose(Some(&(run * STEPS + step).to_string()));
        }
    }

    /// Chosen somewhere else than in the tree, so the tree opens to it.
    fn shows(&mut self, id: u64, cx: &mut Cx<EventsMsg>) {
        let (run, step) = (id / STEPS, id % STEPS);
        let above = self.above(run, step);
        self.takes(run, step, "");
        self.grid.change(cx, EventsMsg::Grid, |grid, cx| grid.show(above, &Id::Number(id), cx));
    }

    fn unchoose(&mut self, cx: &mut Cx<EventsMsg>) {
        self.about = None;
        self.time.choose(None);
        self.grid.update(grid::Msg::Unpick, cx, EventsMsg::Grid);
    }

    /// The rows of the chosen time and part, and the same ones in the time.
    fn again(&mut self) {
        let since = self.now.saturating_sub(PERIODS[self.period].1);
        let (from, to) = self.between.unwrap_or((since, i64::MAX));
        let shown: Vec<&(u64, Run, i64)> = self
            .all
            .iter()
            .filter(|(_, run, when)| {
                let ours = match &self.only {
                    Some(Only::Who(who)) => *run.who == **who,
                    Some(Only::Linked(_)) => matches!(run.id, 5 | 3) && *when > self.now - HOUR,
                    None => true,
                };
                ours && (from..=to).contains(when) && (!self.mine || run.who == "Anna Kowalska")
            })
            .collect();
        let many = |state: &str| shown.iter().filter(|(_, run, _)| run.state == state).count();
        let (goes, bad) = (many("run"), many("bad"));
        let states = data::STATES.map(|(id, name, tone)| Choice::new(id, name, tone));
        let sources = data::SOURCES.map(|(id, name, icon, tone)| Choice::new(id, name, Tone::Data(tone)).icon(icon));
        let kinds = data::KINDS.map(|(id, name, icon, tone)| Choice::new(id, name, Tone::Data(tone)).icon(icon));
        let mut memory = Memory::new(vec![
            Field::new("name", "Co się działo", FieldKind::Text),
            Field::new("about", "Szczegóły", FieldKind::Text),
            Field::new("source", "Skąd", FieldKind::Choice(sources.to_vec().into())),
            Field::new("who", "Kto", FieldKind::Person),
            Field::new("state", "Stan", FieldKind::Choice(states.to_vec().into())),
            Field::new("when", "Kiedy", FieldKind::Time { clock: true }),
            Field::new("took", "Czas", FieldKind::Length),
            Field::new("kind", "Rodzaj", FieldKind::Choice(sources.into_iter().chain(kinds).collect())),
        ])
        .tree()
        .read_only();
        let shown: Vec<&(u64, Run, i64)> = shown.into_iter().filter(|(_, run, _)| &*self.turn == "all" || run.state == &*self.turn).collect();
        let first = shown.iter().map(|(_, _, when)| *when).min().unwrap_or(self.now);
        let began = if self.between.is_some() || since == i64::MIN || PERIODS[self.period].1 == i64::MAX { first } else { since };
        let (mut spans, mut opened) = (Vec::new(), Vec::new());
        for (id, run, when) in shown {
            let text = |says: &str| if says.is_empty() { Value::Missing } else { Value::Text(says.into()) };
            let top = Id::Number(id * STEPS);
            let lasts = |state: &str, took: f64| if matches!(state, "run" | "skip") { Value::Missing } else { Value::Number(took) };
            memory.push(top.clone(), vec![text(run.name), text(run.about), text(run.source), text(run.who), text(run.state), Value::Time(*when), lasts(run.state, run.took), text(run.source)]);
            let from = (when - began) as f64;
            let root = Span::new(&top.to_string(), 0, run.name, from, from + run.took, if run.state == "bad" { Tone::Bad } else { Tone::Plain }).says(run.who);
            spans.push(if run.state == "run" { root.goes_on() } else { root });
            for step in run.steps {
                let own = Id::Number(id * STEPS + step.id);
                // Opened with the run: the only question of a talk, and the way to a fault.
                let only = step.under == 0 && run.steps.iter().filter(|own| own.under == 0).count() == 1;
                if only {
                    opened.push(own.clone());
                }
                if !step.fault.is_empty() {
                    let over = |id: u64| run.steps.iter().find(|own| own.id == id).map(|own| own.under).filter(|id| *id != 0);
                    opened.extend(std::iter::successors(over(step.id), |id| over(*id)).map(|id| Id::Number((run.id * STEPS) + id)));
                }
                let says = info(step, &self.locale);
                // What went well needs no word.
                let state = if step.state == "ok" { Value::Missing } else { text(step.state) };
                let row = vec![text(step.name), text(&says), Value::Missing, Value::Missing, state, Value::Time(when + step.at as i64), lasts(step.state, step.took), text(step.kind)];
                memory.push_under(&Id::Number(id * STEPS + step.under), own.clone(), row);
                if step.state == "skip" {
                    continue;
                }
                let tone = if step.fault.is_empty() { Tone::Data(data::kind_of(step.kind).3) } else { Tone::Bad };
                // A model says more with its own name.
                let name = step.model.map_or(step.name, |model| model.0);
                let span = Span::new(&own.to_string(), 0, name, from + step.at, from + step.at + step.took, tone)
                    .under(&(id * STEPS + step.under).to_string())
                    .says(&says)
                    .waits(step.model.map_or(0.0, |model| model.4));
                spans.push(if step.state == "run" { span.goes_on() } else { span });
            }
        }
        let kinds = [("ask", "Pytanie"), ("check", "Ochrona danych"), ("block", "Blok przepływu"), ("model", "Model"), ("tool", "Narzędzie i funkcja")].map(|(id, name)| (Tone::Data(data::kind_of(id).3), name));
        let kinds: Vec<(Tone, &str)> = kinds.into_iter().chain([(Tone::Bad, "Błąd")]).collect();
        let end = if self.between.is_some() { 0.0 } else { (self.now - began) as f64 };
        self.time = Nested::new("time", Spans::new(&[], spans, self.locale.clone()).clock(began, end).kinds(&kinds).takes_wheel());
        self.grid = Nested::new("events", table(memory, &self.turn, goes, bad, self.mine, &self.locale));
        self.grid.feed().open_at_first(opened);
        self.about = None;
    }

    fn period_says(&self) -> Str {
        match self.between {
            Some((from, to)) => self.locale.days_short(self.locale.day_of(from), self.locale.day_of(to)).into(),
            None => PERIODS[self.period].0.into(),
        }
    }

    fn window(&self) -> Option<Node<EventsMsg>> {
        Some(match self.open {
            Open::Nothing => return None,
            Open::Periods => menu("periods", "Okres", EventsMsg::Close)
                .all(PERIODS.iter().enumerate().map(|(at, (says, _))| {
                    let on = self.between.is_none() && at == self.period;
                    parts::item(Some(if on { "check" } else { "clock" }), *says, if on { "is-on" } else { "" }).sends(On::Press, EventsMsg::Period(at))
                }))
                .child(parts::item(Some(if self.between.is_some() { "check" } else { "calendar" }), "Od dnia do dnia…", if self.between.is_some() { "is-on" } else { "" }).sends(On::Press, EventsMsg::Range)),
            Open::Range => Window::new("range", "Od dnia do dnia")
                .icon("calendar")
                .size(Size::Small)
                .child(self.range.view(None).map(EventsMsg::Ranged))
                .foot([Button::new("Anuluj").weight(Weight::Quiet).sends(EventsMsg::Close), Button::new("Pokaż").weight(Weight::Main).sends(EventsMsg::Between)])
                .enter(EventsMsg::Between)
                .node(&self.locale, EventsMsg::Close),
        })
    }

    fn follow(&mut self, told: Vec<Told>, cx: &mut Cx<EventsMsg>) {
        for (name, data) in told {
            let id: Str = data.first().and_then(|(_, value)| value.text()).unwrap_or("").into();
            match name {
                "pick" => {
                    let ids = data.iter().find_map(|(_, value)| if let Value::Many(ids) = value { ids.first().cloned() } else { None });
                    match ids.and_then(|id| id.parse::<u64>().ok()) {
                        Some(id) => self.takes(id / STEPS, id % STEPS, ""),
                        None => {
                            self.about = None;
                            self.time.choose(None);
                        }
                    }
                }
                "open" => self.shows(id.parse().unwrap_or(0), cx),
                "step" => {
                    let step = data.first().and_then(|(_, value)| value.number()).unwrap_or(0.0) as u64;
                    if let Some(run) = self.about.as_ref().map(|about| about.run.id) {
                        self.shows(run * STEPS + step, cx);
                    }
                }
                "turn" => {
                    self.turn = id;
                    self.again();
                }
                "act" => {
                    let row = data.iter().find(|(name, _)| &**name == "id").and_then(|(_, value)| value.text()).and_then(|id| id.parse::<u64>().ok()).unwrap_or(0);
                    let Some((run, _)) = self.run(row / STEPS) else { continue };
                    match &*id {
                        "who" => self.only = Some(Only::Who(run.who.into())),
                        "linked" => self.only = Some(Only::Linked(run.name.into())),
                        _ => {
                            cx.effects.push(Effect::Copy(format!("https://szpital.example/#/events?run={}", run.id)));
                            cx.say(Say::good("Skopiowano odnośnik"));
                            continue;
                        }
                    }
                    self.turn = "all".into();
                    self.again();
                }
                "go" => cx.emit("go", data),
                _ => {}
            }
        }
    }
}

/// What a step was called with, in a few words.
fn info(step: &Step, locale: &Locale) -> String {
    match step.model {
        _ if !step.fault.is_empty() => step.fault.into(),
        Some((asked, _, given, came, _)) if came > 0 => format!("{asked}, {} → {} tokenów", locale.number(f64::from(given), 0), locale.number(f64::from(came), 0)),
        Some((asked, ..)) => asked.into(),
        None => step.with.into(),
    }
}

fn table(source: Memory, turn: &str, goes: usize, bad: usize, mine: bool, locale: &Locale) -> Grid {
    let mut columns = vec![
        Column::new("name", 330.0).grow(1.2).role(Role::Title),
        Column::new("about", 230.0).grow(1.0).blank().aside().role(Role::Note),
        Column::new("state", 112.0).blank().role(Role::State),
        Column::new("when", 124.0).look(Look::When).role(Role::Extra).aside(),
        Column::new("took", 104.0).blank(),
        Column::new("who", 170.0).blank().aside().role(Role::Extra),
        Column::new("source", 130.0).blank().aside().role(Role::Extra),
    ];
    if mine {
        columns.remove(5);
    }
    let turns = [("all", "Wszystkie".to_owned()), ("run", format!("Trwają: {goes}")), ("bad", format!("Błędy: {bad}"))];
    let options = Options {
        label: "Zdarzenia".into(),
        on_phone: Some(View::Tree),
        search: true,
        sort: true,
        filter: true,
        resize: true,
        choose: true,
        dense: true,
        select: Select::One,
        icon: Some("kind".into()),
        actions: vec![
            Action::new("link", "Kopiuj odnośnik", "link"),
            Action::new("who", "Pokaż wszystko tej osoby", "user"),
            Action::new("linked", "Pokaż powiązane wpisy", "network"),
        ],
        noun: Some("wpis|wpisy|wpisów".into()),
        turns: (turns.iter().map(|(id, says)| (Str::from(*id), Str::from(says.as_str()))).collect(), turns.iter().position(|own| own.0 == turn).unwrap_or(0)),
        ..Options::default()
    };
    Grid::new(Rc::new(source), columns, options, locale.clone())
}

impl Control for Events {
    type Msg = EventsMsg;

    fn view(&self) -> Node<EventsMsg> {
        let head = Head::new("Zdarzenia").icon("activity", Family::Flows).wide().tall();
        let head = if self.mine { head.about("Widzisz tylko swoje wpisy.") } else { head };
        if self.empty {
            return page(head, [parts::nothing("activity", "Nie ma jeszcze zdarzeń".into(), "Pojawią się tu po pierwszej rozmowie, przepływie albo procesie.".into(), None)]);
        }
        let only = self.only.as_ref().map(|only| {
            let says = match only {
                Only::Who(who) => format!("Tylko wpisy: {who}"),
                Only::Linked(what) => format!("Tylko powiązane z: {what}"),
            };
            parts::noted(Some("filter"), Tone::Info, says.into(), "".into(), Some(Button::new("Pokaż wszystkie").small().sends(EventsMsg::Everything))).key("only")
        });
        let time = Button::new("Oś czasu").icon("trending-up").on(!self.folded).sends(EventsMsg::Fold);
        let period = Button::new(self.period_says()).icon("clock").after("chevron-down").sends(EventsMsg::Periods).key("periods").attr("aria-haspopup", "menu");
        let list = self.grid.view(EventsMsg::Grid);
        let about = self.about.as_ref().map(|about| about.panel().map(EventsMsg::About));
        let (list, over) = beside(&self.locale, self.wide, list, None, about, EventsMsg::Sized, EventsMsg::Unchoose);
        let time_ = (!self.folded).then(|| parts::framed([self.time.view(EventsMsg::Time)]).key("time"));
        let whole = self.about.as_ref().and_then(About::over).map(|own| own.map(EventsMsg::About));
        boxed("").child(page(head.does([time, period]), only.into_iter().chain(time_).chain([list]))).maybe(over).maybe(whole).maybe(self.window()).child(self.toasts.view(EventsMsg::Toasts))
    }

    fn update(&mut self, message: EventsMsg, cx: &mut Cx<EventsMsg>) {
        let told = match message {
            EventsMsg::Grid(message) => self.grid.update(message, cx, EventsMsg::Grid),
            EventsMsg::Time(message) => self.time.update(message, cx, EventsMsg::Time),
            EventsMsg::About(message) => {
                let Some(about) = &mut self.about else { return };
                cx.inside(EventsMsg::About, |cx| about.update(message, cx));
                cx.told()
            }
            EventsMsg::Fold => return self.folded = !self.folded,
            EventsMsg::Sized(wide) => {
                cx.draw = wide != self.wide;
                return self.wide = wide;
            }
            EventsMsg::Unchoose => return self.unchoose(cx),
            EventsMsg::Periods => return self.open = Open::Periods,
            EventsMsg::Range => return self.open = Open::Range,
            EventsMsg::Close => return self.open = Open::Nothing,
            EventsMsg::Period(at) => {
                (self.period, self.between, self.open) = (at, None, Open::Nothing);
                return self.again();
            }
            EventsMsg::Ranged(message) => return cx.inside(EventsMsg::Ranged, |cx| self.range.update(message, cx)),
            EventsMsg::Between => {
                let day = |id: &str| self.range.field(id).and_then(|field| self.range.value(field).ok()).and_then(|value| value.number());
                if let (Some(from), Some(to)) = (day("from"), day("to")) {
                    self.between = Some((from.min(to) as i64, from.max(to) as i64));
                }
                self.open = Open::Nothing;
                return self.again();
            }
            EventsMsg::Everything => {
                self.only = None;
                return self.again();
            }
            EventsMsg::Toasts(message) => {
                if let Some(message) = self.toasts.update(message, cx, EventsMsg::Toasts) {
                    self.update(message, cx);
                }
                return;
            }
        };
        self.follow(told, cx);
        self.toasts.gather(cx, EventsMsg::Toasts);
    }
}
