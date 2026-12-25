// =============================================================================
// File: tentaflow-view-web/src/drafts/events/mod.rs
// Purpose: What the program did and for whom: one row for every talk, flow,
//          process and call from outside. A row opens the run with its steps.
// =============================================================================

mod data;
mod one;

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::frame::Family;
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, View};
use tentaflow_view::head::{page, Head};
use tentaflow_view::node::{boxed, On};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::toasts::{Toasts, ToastsMsg};
use tentaflow_view::windows::{menu, Size, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Str, Told};

use data::{Run, DAY, HOUR, MINUTE};
use one::{One, OneMsg};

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
    One(OneMsg),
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
    one: Option<Nested<One>>,
    toasts: Toasts<EventsMsg>,
}

impl Events {
    /// `state` names what is open: `periods`, `linked`, `talk,fault`, `api`.
    pub fn new(locale: Locale, now: i64, state: &str) -> Events {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let day = |id: &str, label: &str| Field::new(id, label, FieldKind::Time { clock: true }).required();
        let mut events = Events {
            all: data::everything(now),
            turn: if has("failed") { "bad" } else if has("running") { "run" } else { "all" }.into(),
            period: 2,
            between: None,
            only: if has("linked") { Some(Only::Linked("wpis w Dzienniku audytu".into())) } else if has("who") { Some(Only::Who("Marek Nowak".into())) } else { None },
            mine: has("mine"),
            empty: has("empty"),
            open: if has("periods") { Open::Periods } else if has("range") { Open::Range } else { Open::Nothing },
            range: Form::new("range", vec![day("from", "Od"), day("to", "Do")].into(), locale.clone()).with("from", Value::Time(now - 2 * DAY)).with("to", Value::Time(now - DAY)),
            grid: Nested::new("events", table(Memory::new(Vec::new()), "all", 0, 0, false, &locale)),
            one: None,
            toasts: Toasts::new(locale.clone()),
            now,
            locale,
        };
        events.again();
        let words = [("goes", 1), ("talk", 2), ("flow", 3), ("bus", 4), ("process", 5), ("api", 6), ("night", 8)];
        if let Some((_, id)) = words.into_iter().find(|(word, _)| has(word)) {
            events.opens(id, state);
        }
        events
    }

    fn opens(&mut self, id: u64, state: &str) {
        if let Some((_, run, when)) = self.all.iter().find(|own| own.0 == id) {
            self.one = Some(Nested::new("one", One::new(*run, *when, state, self.locale.clone())));
        }
    }

    /// The rows of the chosen time and part.
    fn again(&mut self) {
        let (from, to) = self.between.unwrap_or((self.now.saturating_sub(PERIODS[self.period].1), i64::MAX));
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
        let mut memory = Memory::new(vec![
            Field::new("name", "Co się działo", FieldKind::Text),
            Field::new("about", "Szczegóły", FieldKind::Text),
            Field::new("source", "Skąd", FieldKind::Choice(sources.to_vec().into())),
            Field::new("who", "Kto", FieldKind::Person),
            Field::new("state", "Stan", FieldKind::Choice(states.to_vec().into())),
            Field::new("when", "Kiedy", FieldKind::Time { clock: true }),
            Field::new("took", "Czas", FieldKind::Length),
        ])
        .read_only();
        for (id, run, when) in shown.iter().filter(|(_, run, _)| &*self.turn == "all" || run.state == &*self.turn) {
            let text = |says: &str| Value::Text(says.into());
            memory.push(Id::Number(*id), vec![text(run.name), text(run.about), text(run.source), text(run.who), text(run.state), Value::Time(*when), if run.state == "run" { Value::Missing } else { Value::Number(run.took) }]);
        }
        self.grid = Nested::new("events", table(memory, &self.turn, goes, bad, self.mine, &self.locale));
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
                "open" => self.opens(id.parse().unwrap_or(0), ""),
                "turn" => {
                    self.turn = id;
                    self.again();
                }
                "back" => self.one = None,
                "who" | "linked" => {
                    self.only = Some(if name == "who" { Only::Who(id) } else { Only::Linked(id) });
                    (self.one, self.turn) = (None, "all".into());
                    self.again();
                }
                "go" => cx.emit("go", data),
                _ => {}
            }
        }
    }
}

fn table(source: Memory, turn: &str, goes: usize, bad: usize, mine: bool, locale: &Locale) -> Grid {
    let mut columns = vec![
        Column::new("name", 280.0).grow(1.4).look(Look::Over { note: "about".into() }).role(Role::Title),
        Column::new("source", 140.0).role(Role::Extra),
        Column::new("who", 180.0).role(Role::Note),
        Column::new("state", 140.0).role(Role::State),
        Column::new("when", 160.0),
        Column::new("took", 100.0).blank(),
    ];
    if mine {
        columns.remove(2);
    }
    let turns = [("all", "Wszystkie".to_owned()), ("run", format!("Trwają: {goes}")), ("bad", format!("Błędy: {bad}"))];
    let options = Options {
        label: "Zdarzenia".into(),
        on_phone: Some(View::List),
        search: true,
        sort: true,
        filter: true,
        resize: true,
        choose: true,
        icon: Some("source".into()),
        noun: Some("wpis|wpisy|wpisów".into()),
        turns: (turns.iter().map(|(id, says)| (Str::from(*id), Str::from(says.as_str()))).collect(), turns.iter().position(|own| own.0 == turn).unwrap_or(0)),
        ..Options::default()
    };
    Grid::new(Rc::new(source), columns, options, locale.clone())
}

impl Control for Events {
    type Msg = EventsMsg;

    fn view(&self) -> Node<EventsMsg> {
        if let Some(one) = &self.one {
            return boxed("").child(one.view(EventsMsg::One).key("one")).child(self.toasts.view(EventsMsg::Toasts));
        }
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
        let period = Button::new(self.period_says()).icon("clock").after("chevron-down").sends(EventsMsg::Periods).key("periods").attr("aria-haspopup", "menu");
        boxed("").child(page(head.does([period]), only.into_iter().chain([self.grid.view(EventsMsg::Grid).key("grid")]))).maybe(self.window()).child(self.toasts.view(EventsMsg::Toasts))
    }

    fn update(&mut self, message: EventsMsg, cx: &mut Cx<EventsMsg>) {
        let told = match message {
            EventsMsg::Grid(message) => self.grid.update(message, cx, EventsMsg::Grid),
            EventsMsg::One(message) => match &mut self.one {
                Some(one) => one.update(message, cx, EventsMsg::One),
                None => return,
            },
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
