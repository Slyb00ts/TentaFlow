// =============================================================================
// File: tentaflow-view-web/src/drafts/analytics/limits.rs
// Purpose: How many tokens a person, a group or an account may use, how much of
//          it is gone, and a window that sets it.
// =============================================================================

use std::rc::Rc;

use tentaflow_view::data::{Choice, Field, FieldKind, Id, Memory, Tone, Value};
use tentaflow_view::form::{Form, FormMsg};
use tentaflow_view::grid::{self, Column, Grid, Look, Options, Role, View};
use tentaflow_view::node::{boxed, text};
use tentaflow_view::parts::{self, Button, Weight};
use tentaflow_view::people::{People, PeopleMsg, Sort, Who};
use tentaflow_view::things::{things, Thing};
use tentaflow_view::windows::{question, Window};
use tentaflow_view::{Control, Cx, Locale, Nested, Node, Say, Str};

use super::super::picked;
use super::numbers::{number, ACCOUNTS, EVERY, MODELS, PEOPLE};

#[derive(Clone, Debug)]
struct Limit {
    who: Str,
    sort: &'static str,
    model: Str,
    monthly: bool,
    used: f64,
    most: f64,
    on: bool,
}

#[derive(Clone, Debug)]
pub enum LimitsMsg {
    New,
    Grid(grid::Msg),
    Form(FormMsg),
    Who(PeopleMsg),
    Shared,
    Save,
    Remove,
    Yes,
    No,
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Nothing,
    New,
    One(usize),
}

pub struct Limits {
    locale: Locale,
    all: Vec<Limit>,
    grid: Nested<Grid>,
    open: Open,
    form: Form,
    /// Whom a new one is about.
    who: Nested<People>,
    /// How the limit is split between the servers is shown.
    shared: bool,
    asks: bool,
}

fn table(all: &[Limit], locale: &Locale) -> Grid {
    let states = [Choice::new("ok", "w normie", Tone::Good), Choice::new("near", "kończy się", Tone::Warn), Choice::new("full", "wyczerpany", Tone::Bad), Choice::new("off", "wyłączony", Tone::Plain)];
    let mut memory = Memory::new(vec![
        Field::new("who", "Kogo dotyczy", FieldKind::Text),
        Field::new("about", "Czego", FieldKind::Text),
        Field::new("model", "Model", FieldKind::Text),
        number("used", "Zużyte", 0, ""),
        number("most", "Limit", 0, ""),
        Field::new("period", "Na", FieldKind::Text),
        Field::new("state", "Stan", FieldKind::Choice(states.into())),
    ])
    .read_only();
    for (at, one) in all.iter().enumerate() {
        let share = one.used / one.most;
        let state = if !one.on { "off" } else if share >= 1.0 { "full" } else if share >= 0.8 { "near" } else { "ok" };
        memory.push(Id::Number(at as u64), vec![
            Value::Text(one.who.clone()),
            Value::Text(one.sort.into()),
            Value::Text(one.model.clone()),
            Value::Number(one.used),
            Value::Number(one.most),
            Value::Text(if one.monthly { "miesiąc" } else { "dzień" }.into()),
            Value::Text(state.into()),
        ]);
    }
    let columns = vec![
        Column::new("who", 230.0).grow(1.0).look(Look::Over { note: "about".into() }).role(Role::Title),
        Column::new("model", 150.0).role(Role::Note),
        Column::new("used", 240.0).grow(1.0).look(Look::Of { whole: "most".into() }),
        Column::new("most", 120.0),
        Column::new("period", 100.0),
        Column::new("state", 130.0).role(Role::State),
    ];
    let options = Options { label: "Limity".into(), on_phone: Some(View::List), search: true, sort: true, filter: true, noun: Some("limit|limity|limitów".into()), ..Options::default() };
    Grid::new(Rc::new(memory), columns, options, locale.clone())
}

impl Limits {
    pub fn new(state: &str, locale: Locale) -> Limits {
        let has = |word: &str| state.split(',').any(|own| own == word);
        let one = |who: &str, sort, model: &str, monthly, used, most| Limit { who: who.into(), sort, model: model.into(), monthly, used, most, on: true };
        let all = if has("empty") { Vec::new() } else {
            vec![
                one("Cały szpital", "Wszyscy razem", EVERY, true, 64_200_000.0, 100_000_000.0),
                one("Opisy zdjęć dla systemu HIS", "Konto techniczne", EVERY, true, 11_560_000.0, 12_000_000.0),
                one("Radiologia", "Grupa", EVERY, true, 19_260_000.0, 30_000_000.0),
                one("Marek Nowak", "Osoba", "Qwen3-VL 30B", false, 500_000.0, 500_000.0),
                one("Anna Kowalska", "Osoba", EVERY, true, 10_914_000.0, 15_000_000.0),
                one("Lekarze", "Grupa", EVERY, false, 412_000.0, 1_500_000.0),
                Limit { on: false, ..one("Nocne streszczenia", "Konto techniczne", "Qwen3 32B", false, 262_000.0, 400_000.0) },
            ]
        };
        let mut limits = Limits { grid: Nested::new("limits", table(&all, &locale)), all, open: Open::Nothing, form: Form::new("limit", Vec::new().into(), locale.clone()), who: Nested::new("who", People::new("", Vec::new(), locale.clone())), shared: has("shared"), asks: false, locale };
        if has("new") {
            limits.opens(Open::New);
        } else if has("one") {
            limits.opens(Open::One(2));
        }
        limits
    }

    fn opens(&mut self, open: Open) {
        let models = std::iter::once(EVERY).chain(MODELS.iter().map(|one| one.name)).map(|name| Choice::new(name, name, Tone::Plain));
        let periods = [Choice::new("day", "Dzień", Tone::Plain), Choice::new("month", "Miesiąc", Tone::Plain)];
        let fields = vec![
            Field::new("model", "Model", FieldKind::Choice(models.collect::<Vec<_>>().into())).required(),
            number("most", "Ile tokenów", 0, "").required().short().about("Milion tokenów to około 700 stron tekstu."),
            Field::new("period", "Na jaki czas", FieldKind::Choice(periods.into())).required().short(),
            Field::new("on", "Włączony", FieldKind::Bool),
        ];
        if open == Open::New {
            let all = std::iter::once(("Cały szpital", "Wszyscy razem", Sort::Group))
                .chain(["Radiologia", "Lekarze", "Administracja", "Rejestracja", "Technicy"].map(|group| (group, "Grupa", Sort::Group)))
                .chain(PEOPLE.iter().map(|one| (one.0, "Osoba", Sort::Person)))
                .chain(ACCOUNTS.iter().map(|one| (one.0, "Konto techniczne", Sort::Group)));
            self.who = Nested::new("who", People::new("Kogo dotyczy", all.map(|(name, about, sort)| Who::new(name, name, about).sort(sort)).collect(), self.locale.clone()));
        }
        let form = Form::new("limit", fields.into(), self.locale.clone());
        self.form = match open {
            Open::One(at) => {
                let own = &self.all[at];
                form.with("model", Value::Text(own.model.clone())).with("most", Value::Number(own.most)).with("period", Value::Text(if own.monthly { "month" } else { "day" }.into())).with("on", Value::Bool(own.on))
            }
            _ => form.with("model", Value::Text(EVERY.into())).with("period", Value::Text("month".into())).with("on", Value::Bool(true)),
        };
        self.open = open;
    }

    fn window(&self) -> Option<Node<LimitsMsg>> {
        let l = &self.locale;
        let cancel = || Button::new("Anuluj").weight(Weight::Quiet).sends(LimitsMsg::Close);
        let form = || self.form.view(None).map(LimitsMsg::Form);
        Some(match self.open {
            Open::Nothing => return None,
            Open::New => Window::new("limit", "Nowy limit")
                .icon("gauge")
                .child(parts::labelled("Kogo dotyczy", "", self.who.view(LimitsMsg::Who)))
                .child(form())
                .child(text("tv-hint", "Gdy limit się wyczerpie, pytania są odrzucane do końca okresu, a w Chacie widać, kiedy będzie można pisać dalej."))
                .foot([cancel(), Button::new("Dodaj").weight(Weight::Main).off(self.who.chosen().is_empty()).sends(LimitsMsg::Save)])
                .keeps(self.form.touched())
                .node(l, LimitsMsg::Close),
            Open::One(at) => {
                let one = &self.all[at];
                let share = one.used / one.most;
                let tone = if share >= 0.95 { Tone::Bad } else if share >= 0.8 { Tone::Warn } else { Tone::Accent };
                let part = |name: &'static str, share: f64| Thing::new(name, parts::tile("host", Tone::Plain, ""), name, format!("użył {}", l.about((one.used * share).round()))).state(text("tv-hint", format!("ma jeszcze {}", l.about(((one.most - one.used).max(0.0) * share).round()))));
                Window::new("limit", one.who.clone())
                    .icon("gauge")
                    .child(parts::part("Zużycie", format!("{} z {}, zostało {}", l.about(one.used), l.about(one.most), l.about((one.most - one.used).max(0.0))), parts::progress(share, tone, "Zużycie".into())))
                    .child(form())
                    .child(parts::fold("Podział między serwery".into(), "3".into(), self.shared, LimitsMsg::Shared, boxed("").child(things("Podział między serwery", [part("szpital-gpu", 0.55), part("szpital-01", 0.37), part("szpital-02", 0.08)])).child(text("tv-hint", "Każdy serwer dostaje część limitu na zapas, więc działa też wtedy, gdy straci łączność z resztą."))))
                    .apart(Button::new("Usuń").icon("trash").weight(Weight::Quiet).sends(LimitsMsg::Remove))
                    .foot([cancel(), Button::new("Zapisz").weight(Weight::Main).off(!self.form.touched()).sends(LimitsMsg::Save)])
                    .keeps(self.form.touched())
                    .node(l, LimitsMsg::Close)
            }
        })
    }
}

impl Control for Limits {
    type Msg = LimitsMsg;

    fn view(&self) -> Node<LimitsMsg> {
        let body = if self.all.is_empty() {
            parts::nothing("gauge", "Nie ma żadnych limitów".into(), "Każdy może używać modeli bez ograniczeń.".into(), Some(Button::new("Nowy limit").icon("plus").sends(LimitsMsg::New)))
        } else {
            self.grid.view(LimitsMsg::Grid)
        };
        let asks = self.asks.then(|| question(&self.locale, "Usunąć ten limit?", "Od razu przestanie obowiązywać.", "Usuń", true, LimitsMsg::Yes, LimitsMsg::No));
        boxed("").child(body).maybe(if self.asks { None } else { self.window() }).maybe(asks)
    }

    fn update(&mut self, message: LimitsMsg, cx: &mut Cx<LimitsMsg>) {
        match message {
            LimitsMsg::New => self.opens(Open::New),
            LimitsMsg::Grid(message) => {
                for (name, data) in self.grid.update(message, cx, LimitsMsg::Grid) {
                    if let ("open", Some(at)) = (name, data.first().and_then(|(_, value)| value.text()?.parse().ok())) {
                        self.opens(Open::One(at));
                    }
                }
            }
            LimitsMsg::Form(message) => cx.inside(LimitsMsg::Form, |cx| self.form.update(message, cx)),
            LimitsMsg::Who(message) => drop(self.who.update(message, cx, LimitsMsg::Who)),
            LimitsMsg::Shared => self.shared = !self.shared,
            LimitsMsg::Save => {
                let Some(values) = self.form.read(None, cx) else { return };
                let value = |id: &str| values.iter().find(|(own, _)| &**own == id).map(|(_, value)| value.clone()).unwrap_or(Value::Missing);
                let new = Limit { who: "".into(), sort: "", model: picked(&self.form, "model").unwrap_or_default(), monthly: value("period").text() == Some("month"), used: 0.0, most: value("most").number().unwrap_or(1.0), on: value("on") != Value::Bool(false) };
                match self.open {
                    Open::One(at) => self.all[at] = Limit { who: self.all[at].who.clone(), sort: self.all[at].sort, used: self.all[at].used, ..new },
                    _ => {
                        let Some(who) = self.who.chosen().first().map(|who| who.name.clone()) else { return };
                        let known = |all: &[(&str, &str, f64, f64)]| all.iter().any(|one| one.0 == &*who);
                        let sort = if known(&PEOPLE) { "Osoba" } else if known(&ACCOUNTS) { "Konto techniczne" } else if &*who == "Cały szpital" { "Wszyscy razem" } else { "Grupa" };
                        self.all.push(Limit { who, sort, ..new });
                    }
                }
                self.grid = Nested::new("limits", table(&self.all, &self.locale));
                self.open = Open::Nothing;
                cx.say(Say::good("Zapisano limit"));
            }
            LimitsMsg::Remove => self.asks = true,
            LimitsMsg::No => self.asks = false,
            LimitsMsg::Yes => {
                if let Open::One(at) = self.open {
                    self.all.remove(at);
                    self.grid = Nested::new("limits", table(&self.all, &self.locale));
                }
                (self.open, self.asks) = (Open::Nothing, false);
                cx.say(Say::good("Usunięto limit"));
            }
            LimitsMsg::Close => self.open = Open::Nothing,
        }
    }
}
